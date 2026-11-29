//! The charge limit and the battery estimate (the agent's until
//! Phase 10). They go together (the estimate reads the limit's settings and override).
//!
//! u60d runs them while its writes and the policies (`LUYAZ_POLICIES`) are on:
//! - `/api/device/charge-control` is served here (with the caller's source): settings and the
//!   manual override are u60d's (`plugin::charge`), saved to the agent's file in its format.
//! - The charge policy loop (`plugin::charge_policy`, on every battery/charger read) hands its
//!   actions to [`execute`], which reads the stop flag from ubus first and writes
//!   `power.direct_supply.set` through u60d's own `/control`, source auto. An unknown stop flag
//!   (ubus not answering) writes nothing.
//! - The agent's three habits stay: turning the limit off resumes charging (a manual stop too;
//!   not while the heat pause wants it stopped), turning it on enforces at once, both under the
//!   caller's source; a plug-in waits 500 ms.
//! - Every charge write here carries the route's mark (`charge::ROUTE_MARK`): `/control` then
//!   takes none of them for a manual resume of the heat pause (the web's resume calls it itself).
//! - Unplugging ends the override (and removes a saved stop); at start a saved stop is taken back
//!   when the stop flag says it is the same plug-in ([`restore`]).
//! - One lock ([`CHARGE_LOCK`]) runs charge-control's PUT, each executor job and the start's
//!   restore one at a time, each from reading the override to its last write: a job already on
//!   its way can no longer write what a new manual stop just ruled out
//!   (`docs/designs/touch-battery-charging-core.md` §1).
//!
//! Policies off: charge-control answers 409 `not_owner` (nobody enforces the limit then).

use axum::{
    extract::{ConnectInfo, Request, State},
    middleware::Next,
    response::Response,
};
use luyaz_api::charge::{self as shared, Settings};
use luyaz_policy::charge_policy::Battery;
use serde_json::{Value, json};
use std::net::SocketAddr;

use super::{Compat, reply};
use crate::plugin::charge::{self, Override};
use crate::plugin::charge_policy as policy;

/// Needs the policies on (`LUYAZ_POLICIES=0` installs no loop: serving the route then would never
/// enforce).
pub(super) fn owns(c: &Compat) -> bool {
    c.writes && crate::plugin::enabled()
}

/// In front of charge-control: 409 with the policies off.
pub(super) async fn owned(State(c): State<Compat>, req: Request, next: Next) -> Response {
    if owns(&c) {
        return next.run(req).await;
    }
    reply(
        409,
        json!({"ok": false, "error": "充电策略没开（LUYAZ_POLICIES=0）", "error_en": "the charge policies are off",
            "not_owner": true}),
    )
}

/// Who a write is for: the source luyaz-web or the scheduler names (loopback only), else the
/// screen (the only other caller on loopback).
pub(super) fn source(req: &Request) -> &'static str {
    let loopback = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_none_or(|ci| ci.0.ip().is_loopback());
    let named = req
        .headers()
        .get(luyaz_api::headers::SOURCE_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(crate::ops::Source::parse);
    match named {
        Some(s) if loopback => s.as_str(),
        _ => "screen",
    }
}

/// PUT, executor jobs and restore, one at a time (never taken inside them: not reentrant). Held
/// over ubus reads and `/control` writes only; `/control` never waits for a job, and neither
/// `observe_control` nor the policy tick takes it.
static CHARGE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// One `zwrt_bsp.charger list`: the stop flag and `charger_connect` (each None when ubus does not
/// answer or the reply does not say).
#[derive(Clone, Copy, Debug, Default)]
struct Charger {
    stopped: Option<bool>,
    connect: Option<i64>,
}

async fn charger_now(c: &Compat) -> Charger {
    match c.ubus_res("zwrt_bsp.charger", "list", json!({})).await {
        Ok(v) => Charger {
            stopped: shared::stopped_in(&v),
            connect: shared::connect_in(&v),
        },
        Err(_) => Charger::default(),
    }
}

/// "Plugged in" now (`charge::plugged_of`): `charger_connect` from that same charger read and the
/// usb input voltage read now, not the battery block (5 s old: a charger plugged in a moment ago
/// would read as not plugged).
fn plugged_now(c: &Compat, ch: &Charger) -> Option<bool> {
    let uv = std::fs::read_to_string(c.path("/sys/class/power_supply/usb/voltage_now"))
        .ok()
        .and_then(|t| t.trim().parse().ok());
    charge::plugged_of(ch.connect, uv)
}

fn sysfs(c: &Compat, f: &str) -> String {
    std::fs::read_to_string(c.path(&format!("/sys/class/power_supply/battery/{f}")))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// A writer for this route's charge writes: marked, so `/control` knows them as ours.
fn route_writer(c: &Compat, source: &'static str) -> super::control::Writer {
    let mut w = c.writer(source);
    w.extra = Some(json!({ charge::ROUTE_MARK: true }));
    w
}

/// One `power.direct_supply.set`; `allow` false = stop charging.
async fn set_charging(c: &Compat, source: &'static str, allow: bool, why: &'static str) -> bool {
    let r = route_writer(c, source)
        .send("power.direct_supply.set", &json!({"enabled": !allow}))
        .await;
    let ok = r.ok();
    if ok {
        policy::owner_wrote(allow, why);
    } else {
        eprintln!("[compat] charge: set charging {allow} ({why}): {r:?}");
    }
    ok
}

/// The agent's `enforce`: stop at the limit, resume at the band's bottom; nothing when the stop
/// flag is unknown.
async fn enforce(c: &Compat, source: &'static str, s: &Settings, why: &'static str) {
    let Some(stopped) = charger_now(c).await.stopped else {
        eprintln!("[compat] charge: stop flag unknown, not enforcing ({why})");
        return;
    };
    let b = Battery {
        capacity: sysfs(c, "capacity").parse().unwrap_or(0),
        discharging: sysfs(c, "status") == "Discharging",
        stopped,
        limit: s.limit,
        hysteresis: s.hysteresis,
    };
    match policy::decide_now(policy::Ask::Enforce(b)) {
        // the limit's resume waits while the heat pause wants charging stopped
        Some(true) if crate::heat::wants_pause() => {}
        Some(allow) => {
            set_charging(c, source, allow, why).await;
        }
        None => {}
    }
}

/// What the heat pause does with the charger: `Some(allow)` to write, and whether the heat holds
/// charging after it (design thermal-care §4.2). While it wants a pause: stop, or take over an
/// existing stop. When it no longer does: give back what it held, unless the active limit wants
/// charging stopped (`capacity` at or over it) or the owner's stop until unplugged (④,
/// `manual_stop`) is on: that stop outlives the pause (D4).
pub(super) fn heat_step(
    want: bool,
    held: bool,
    stopped: bool,
    limit_stops: bool,
    manual_stop: bool,
) -> (Option<bool>, bool) {
    match (want, held) {
        (true, _) if stopped => (None, true),
        (true, _) => (Some(false), true),
        (false, false) => (None, false),
        (false, true) if stopped && !limit_stops && !manual_stop => (Some(true), false),
        (false, true) => (None, false),
    }
}

async fn heat(c: &Compat, s: &Settings, active: bool, manual_stop: bool) {
    let Some(stopped) = charger_now(c).await.stopped else {
        eprintln!("[compat] charge: stop flag unknown, heat pause waits");
        return;
    };
    let capacity: u8 = sysfs(c, "capacity").parse().unwrap_or(0);
    let limit_stops = active && capacity >= s.limit;
    let (write, held) = heat_step(
        crate::heat::wants_pause(),
        crate::heat::held(),
        stopped,
        limit_stops,
        manual_stop,
    );
    let why = if held { "heat" } else { "heat_over" };
    if let Some(allow) = write
        && !set_charging(c, "auto", allow, why).await
    {
        return;
    }
    crate::heat::set_held(held);
}

/// One action of the policy loop (owned), under [`CHARGE_LOCK`] from reading the override on.
pub(super) async fn execute(c: &Compat, job: policy::Job) {
    if matches!(job, policy::Job::PluggedIn) {
        // the agent waited 500 ms after a plug-in before enforcing; what it does is read after
        // (D6): a manual stop sent meanwhile wins
        tokio::time::sleep(c.clock.secs(1) / 2).await;
    }
    let _one = CHARGE_LOCK.lock().await;
    let (s, ovr) = charge::current();
    let active = s.enabled && !ovr.is_on();
    match job {
        policy::Job::PluggedIn => {
            if active {
                enforce(c, "auto", &s, "plugged_in").await;
            }
        }
        policy::Job::Limit if active => enforce(c, "auto", &s, "limit").await,
        policy::Job::Limit => {}
        policy::Job::Unplugged => {
            // first, whatever the flag says: the override (and a saved stop) end with the plug-in
            charge::unplugged();
            crate::heat::set_held(false);
            if charger_now(c).await.stopped == Some(true) {
                set_charging(c, "auto", true, "unplugged").await;
            }
        }
        policy::Job::Heat => heat(c, &s, active, ovr == Override::Stop).await,
    }
}

/// Applies the policies' switch once (the writes and `LUYAZ_POLICIES` are fixed for the process's
/// life, so no timer looks again: R18-P1-04), then runs the policy loop's actions.
pub async fn run(c: Compat, mut jobs: tokio::sync::mpsc::UnboundedReceiver<policy::Job>) {
    if owns(&c) {
        if policy::set_owned(true, &c.path(shared::FILE), &c.path(charge::OVERRIDE_FILE)) {
            restore(&c).await;
        }
        eprintln!("[compat] charge: u60d enforces the limit");
    }
    while let Some(job) = jobs.recv().await {
        if charge::owned() {
            execute(&c, job).await;
        }
    }
}

/// At start, just taken over, before any job: a saved manual stop is taken back when the stop
/// flag is still on (the firmware turns it off on unplug: T1 #4), dropped when it is off, and
/// kept as pending when ubus does not answer in 3 tries a second apart (the first fresh charger
/// read then decides). Anything but a stop in the file is removed.
pub(crate) async fn restore(c: &Compat) {
    let _one = CHARGE_LOCK.lock().await;
    let mut flag = None;
    if charge::saved_stop() {
        for i in 0..3 {
            flag = charger_now(c).await.stopped;
            if flag.is_some() || i == 2 {
                break;
            }
            tokio::time::sleep(c.clock.secs(1)).await;
        }
    }
    let r = charge::restore(flag);
    if r != charge::Restore::Nothing {
        eprintln!("[compat] charge: saved override at start: {r:?} (stop flag {flag:?})");
    }
}

/// GET /api/device/charge-control (the agent's `charge_control_get`)
pub async fn get(State(c): State<Compat>) -> Response {
    let (s, v) = current_reply(&c).await;
    reply(s, v)
}

/// The state now: one charger read for the stop flag and "plugged in". `reason` gets the stop
/// flag and the battery % as unknown when they are; the two older fields stay false / 0 then.
async fn current_reply(c: &Compat) -> (u16, Value) {
    let ch = charger_now(c).await;
    let (s, ovr) = charge::current();
    let capacity = sysfs(c, "capacity");
    let plugged = plugged_now(c, &ch);
    let state = charge::state_of(&charge::In {
        plugged,
        stopped: ch.stopped,
        capacity: capacity.parse().ok(),
        limit: s,
        ovr,
        heat_wants: crate::heat::wants_pause(),
    });
    (
        200,
        shared::reply(
            ch.stopped.unwrap_or(false),
            &sysfs(c, "status"),
            capacity.parse().unwrap_or(0),
            &s,
            ovr.as_str(),
            plugged,
            state.as_str(),
        ),
    )
}

/// PUT /api/device/charge-control (the agent's `charge_control_set`): a manual stop/resume (or
/// ③ / clearing the override) first, then new settings; answers the state after. Settings that
/// fail the checks are a 400 before anything is done.
pub async fn put(State(c): State<Compat>, req: Request) -> Response {
    let src = source(&req);
    let Ok(body) = axum::body::to_bytes(req.into_body(), 64 * 1024).await else {
        return reply(400, json!({"ok": false, "error": "invalid JSON"}));
    };
    let r = match shared::parse_request(&body) {
        Ok(r) => r,
        Err((s, v)) => return reply(s, v),
    };
    // its own task: a caller that gives up (the screen waits 1.5 s) must not leave it half done
    let (s, v) = tokio::spawn(async move {
        let _one = CHARGE_LOCK.lock().await;
        match apply(&c, src, r).await {
            Ok(()) => current_reply(&c).await,
            Err(e) => e,
        }
    })
    .await
    .unwrap_or_else(|e| {
        (
            500,
            json!({"ok": false, "error": format!("charge-control: {e}")}),
        )
    });
    reply(s, v)
}

type Refusal = (u16, Value);

/// 409: ③④ mean nothing unplugged, and an override set then would wait for the next plug-in.
fn unplugged_refusal(zh: &str) -> Refusal {
    (
        409,
        json!({"ok": false, "error": zh, "error_en": "not plugged in", "unplugged": true}),
    )
}

/// 500: a file under /data could not be written or removed.
fn disk_refusal(what: &str, e: &std::io::Error) -> Refusal {
    eprintln!("[compat] charge: {what}: {e}");
    (
        500,
        json!({"ok": false, "error": "没存上", "error_en": format!("could not save: {what}: {e}")}),
    )
}

/// What one PUT asks, in order (under the lock). `Err` = the reply to send instead of the state.
async fn apply(c: &Compat, src: &'static str, r: shared::Request) -> Result<(), Refusal> {
    let new = match r.settings {
        Some(change) => {
            let new = change.apply(&charge::current().0);
            if let Err(e) = shared::validate(&new) {
                return Err((400, json!({"ok": false, "error": e})));
            }
            Some(new)
        }
        None => None,
    };
    if r.clear_override {
        return clear_override(c, src).await;
    }
    match (r.charging_stopped, r.full_once) {
        (Some(true), _) => manual_stop(c, src).await?,
        (Some(false), true) => full_once(c, src).await?,
        (Some(false), false) => manual_resume(c, src).await?,
        (None, _) => {}
    }
    if let Some(new) = new {
        settings(c, src, &new).await?;
    }
    Ok(())
}

/// A `/control` reply that failed, as the PUT answers it.
fn write_refusal(res: luyaz_api::control::Reply) -> Refusal {
    res.into_http()
}

/// ④: not plugged → 409. The file first (failing: 500, nothing done), then the override, then
/// the stop; a failed stop puts the override back (and the file, unless a stop was on before).
async fn manual_stop(c: &Compat, src: &'static str) -> Result<(), Refusal> {
    if plugged_now(c, &charger_now(c).await) == Some(false) {
        return Err(unplugged_refusal("没插电，不用停充"));
    }
    if let Err(e) = charge::save_stop() {
        return Err(disk_refusal("charge override", &e));
    }
    let old = charge::swap_override(Override::Stop);
    let res = route_writer(c, src)
        .send("power.direct_supply.set", &json!({"enabled": true}))
        .await;
    if !res.ok() {
        charge::swap_override(old);
        if old != Override::Stop
            && let Err(e) = charge::drop_saved()
        {
            eprintln!("[compat] charge: removing the override after a failed stop: {e}");
        }
        return Err(write_refusal(res));
    }
    policy::owner_wrote(false, "manual");
    Ok(())
}

/// ③: not plugged → 409, the limit off → 400. The override first; then a resume, unless the heat
/// pause wants charging stopped (③ does not beat it: it waits for it). A failed resume puts the
/// override back and leaves the file; the file goes only after (or with no write at all).
async fn full_once(c: &Compat, src: &'static str) -> Result<(), Refusal> {
    if plugged_now(c, &charger_now(c).await) == Some(false) {
        return Err(unplugged_refusal("没插电，不用充到 100%"));
    }
    if !charge::current().0.enabled {
        return Err((
            400,
            json!({"ok": false, "error": "充电上限没开", "error_en": "the charge limit is off",
                "limit_off": true}),
        ));
    }
    let old = charge::swap_override(Override::FullOnce);
    if !crate::heat::wants_pause() {
        let res = route_writer(c, src)
            .send("power.direct_supply.set", &json!({"enabled": false}))
            .await;
        if !res.ok() {
            charge::swap_override(old);
            return Err(write_refusal(res));
        }
        policy::owner_wrote(true, "full_once");
    }
    if let Err(e) = charge::drop_saved() {
        // a stop left saved meets a resumed flag at the next start and goes then
        eprintln!("[compat] charge: removing the override for ③: {e}");
    }
    Ok(())
}

/// The web's resume (as before): the resume, then no override, then it beats the heat pause until
/// unplugged (owner 10-29).
async fn manual_resume(c: &Compat, src: &'static str) -> Result<(), Refusal> {
    let res = route_writer(c, src)
        .send("power.direct_supply.set", &json!({"enabled": false}))
        .await;
    if !res.ok() {
        return Err(write_refusal(res));
    }
    policy::owner_wrote(true, "manual");
    charge::set_override(Override::None);
    crate::heat::manual_resume();
    Ok(())
}

/// ③ or ④ off: the file first (failing: 500, nothing done), then no override; the limit on
/// enforces, off resumes unless the heat pause wants charging stopped.
async fn clear_override(c: &Compat, src: &'static str) -> Result<(), Refusal> {
    if let Err(e) = charge::drop_saved() {
        return Err(disk_refusal("charge override", &e));
    }
    charge::swap_override(Override::None);
    let (s, _) = charge::current();
    without_override(c, src, &s, "clear").await;
    Ok(())
}

/// New settings: the saved stop removed, then the settings saved (either failing: 500, memory
/// unchanged, D8), which ends the override; then as with no override.
async fn settings(c: &Compat, src: &'static str, new: &Settings) -> Result<(), Refusal> {
    if let Err(e) = charge::drop_saved() {
        return Err(disk_refusal("charge override", &e));
    }
    if let Err(e) = charge::save(new, &c.path(shared::FILE)) {
        return Err(disk_refusal("charge limit settings", &e));
    }
    without_override(c, src, new, "settings").await;
    Ok(())
}

/// No override any more: the limit on enforces at once; off, charging resumes (the agent's
/// habit), but not while the heat pause wants it stopped (R3-6: that would end the pause, and the
/// heat would think it still holds it).
async fn without_override(c: &Compat, src: &'static str, s: &Settings, why: &'static str) {
    if s.enabled {
        enforce(c, src, s, why).await;
    } else if !crate::heat::wants_pause() {
        set_charging(c, src, true, why).await;
    }
}
