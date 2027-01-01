//! The early redial (`docs/designs/stall-redial.md`): abroad, when the data session says
//! connected but nothing comes back, redial it once before the stock cutoff guard gets to its
//! own steps (a re-registration ~95 s in, then a reboot, code 1155). The rules are
//! `luyaz_policy::stall`; this is the host side, in the shape of `roam_guard` (a [`Host`] with
//! a fake device in the tests).
//!
//! While roaming the data interface's packet counters are read from `/proc` every 10 s, every
//! 3 s once uplink goes unanswered. After 15 s of that, three bound TCP connections: only when
//! none is answered is it a stall. Then one redial, if nothing forbids it.
//!
//! No finding is open that early (it takes at least 90 s), so this can't be a proposal of the
//! decision loop: it goes to the engine the way the roaming guard's restore does, with a check
//! under the engine's lock. The write itself is `ops::reconnect`'s: a core killed while the
//! session is down brings it back at its next start.
//!
//! The other half keeps the stock guard from a reboot that can't help: it has re-registered, the
//! new connection is being judged and the registration goes again. Then its mark for "already
//! re-registered" is deleted (`zwrt_router.tmp_router`, staged like its own writes, never
//! committed), and a failed check makes it re-register once more instead. At most
//! [`st::MAX_HOLDS`] times without data in between.
//!
//! The stock guard's program and settings are left as they are, and nothing here reboots. Every stall goes in [`LOG`],
//! also with the switch off or the redial blocked. It is on `/data`: the reboot it may end in
//! empties `/tmp`.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use luyaz_api::netinfo as ni;
use luyaz_policy::roam_guard::Stamp;
use luyaz_policy::stall::{self as st, Budget, Detector, Gate, Hold, Look, Sample, Stock};
use serde_json::{Value, json};

use super::finding::Switches;
use super::roam_guard::{self, POLICY};
use super::{Compat, approve, propose};
use crate::ops::UbusDevice;
use crate::ops::engine::{Engine, Request, Submit};

/// The redials of the last day.
pub const STATE: &str = "/data/luyaz/core/stall-redial.json";
/// One line per stall, and one for how it ended (the last 200).
pub const LOG: &str = "/data/luyaz/core/stall.jsonl";

const HOME_TICK_S: u64 = 30;
const TICK_S: u64 = 10;
const PENDING_TICK_S: u64 = 3;
const PROBE: Duration = Duration::from_secs(4);
/// After the redial: this long for the first answer.
const BACK_WAIT_S: u64 = 45;
const BACK_POLL_S: u64 = 3;
const MARK: &str = "cutoff_protect_reregister";
/// This much downlink on a connection that outlived the stock guard's check: data works.
const WORKS_PKTS: u64 = 50;

// ── the device ─────────────────────────────────────────────────────────────

/// The data interface now.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// its addresses and routes: another text is another connection
    pub conn: String,
    pub sample: Sample,
}

/// What [`Gate`] needs from the device.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Seen {
    pub switches: Switches,
    pub call: bool,
    pub busy: bool,
}

pub trait Host {
    /// Held while the redial runs: the finding is left as it is, the other guards keep off.
    type Hold: Send;
    fn hold(&self) -> Self::Hold;
    fn stamp(&self) -> Stamp;
    /// `None` = no connection, or unreadable.
    fn link(&self) -> Option<Link>;
    /// Roaming, registered.
    fn radio(&self) -> (Option<bool>, Option<bool>);
    /// The stock guard's marks; `None` = unreadable.
    fn stock(&self) -> impl Future<Output = Option<Stock>> + Send;
    /// Delete its "already re-registered" mark. Ok = read back as gone.
    fn drop_mark(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn observe(&self) -> Seen;
    fn enabled(&self) -> bool;
    /// The engine's count of writes a person made; None = unknown.
    fn user_writes(&self) -> Option<u64>;
    /// When a person last wrote, as saved before this start.
    fn human(&self) -> Option<Stamp>;
    /// The card × network now, and its country code (the only part that may be logged).
    fn network(&self) -> impl Future<Output = (Option<String>, String)> + Send;
    fn probe(&self) -> impl Future<Output = Option<bool>> + Send;
    /// `writes`: the count this was decided on. Err = nothing was written.
    fn redial(&self, writes: u64) -> impl Future<Output = Result<(), String>> + Send;
    fn sleep(&self, secs: u64) -> impl Future<Output = ()> + Send;
    fn log(&self, row: Value);
    /// The internet is back after the redial.
    fn notice(&self);
}

// ── one look ───────────────────────────────────────────────────────────────

/// What a look did (the tests, and the log on `/tmp`).
#[derive(Clone, Debug, PartialEq)]
pub enum Tick {
    Home,
    Fine,
    Pending,
    /// the counters stood still but something answered
    Answered,
    /// a stall, left alone: why
    Left(&'static str),
    /// refused before anything was written
    Refused(String),
    Helped,
    DidNotHelp,
    /// a stall that was left alone ended by itself
    Resumed,
}

impl Tick {
    fn next_s(&self) -> u64 {
        match self {
            Tick::Home => HOME_TICK_S,
            Tick::Pending => PENDING_TICK_S,
            _ => TICK_S,
        }
    }
}

pub struct Guard {
    state: PathBuf,
    detector: Detector,
    /// this connection, and since when (boot-clock ms) as far as this start has seen
    conn: Option<(String, u64)>,
    /// downlink packets when it came up
    conn_rx: u64,
    /// the registration went during this connection
    lost: bool,
    /// [`Hold`] was acted on for this connection
    held: bool,
    /// reboots held off since data last worked
    holds: u32,
    /// roaming, as last read while registered: without service the reading is empty, and that
    /// is when this has to go on looking
    abroad: bool,
    writes_seen: Option<u64>,
    human: Option<Stamp>,
    /// a stall in [`LOG`] without its end yet
    open: Option<u64>,
}

impl Guard {
    pub fn new(state: PathBuf) -> Guard {
        Guard {
            state,
            detector: Detector::default(),
            conn: None,
            conn_rx: 0,
            lost: false,
            held: false,
            holds: 0,
            abroad: false,
            writes_seen: None,
            human: None,
            open: None,
        }
    }

    /// No file = nothing yet; a file that can't be read = no redial.
    fn budget(&self) -> Option<Budget> {
        match std::fs::read(&self.state) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Budget::default()),
            Err(_) => None,
            Ok(b) => serde_json::from_slice(&b).ok(),
        }
    }

    fn save(&self, b: &Budget) -> bool {
        serde_json::to_vec(b)
            .ok()
            .is_some_and(|b| super::ops::atomic_write(&self.state, &b).is_ok())
    }

    /// Seconds since a person's last write; an unknown count counts as "just now".
    fn human_ago<H: Host>(&mut self, h: &H) -> Option<u64> {
        let now = h.stamp();
        let Some(n) = h.user_writes() else {
            return Some(0);
        };
        if self.writes_seen.replace(n).is_some_and(|was| was != n) {
            self.human = Some(now.clone());
        }
        [self.human.clone(), h.human()]
            .iter()
            .flatten()
            .map(|t| t.age(&now))
            .min()
    }

    /// The connection's age in seconds.
    fn track(&mut self, link: Option<&Link>, now_ms: u64) -> u64 {
        match link {
            None => self.conn = None,
            Some(l) if self.conn.as_ref().is_none_or(|(c, _)| *c != l.conn) => {
                self.conn = Some((l.conn.clone(), now_ms));
                self.conn_rx = l.sample.rx;
                self.lost = false;
                self.held = false;
            }
            Some(_) => {}
        }
        self.conn
            .as_ref()
            .map_or(0, |(_, since)| now_ms.saturating_sub(*since) / 1000)
    }

    /// The connection now, and the reboot held off when it is due.
    async fn watch<H: Host>(&mut self, h: &H) -> Option<Link> {
        let link = h.link();
        let age_s = self.track(link.as_ref(), h.stamp().boot_ms);
        let (roaming, registered) = h.radio();
        if registered == Some(true)
            && let Some(r) = roaming
        {
            self.abroad = r;
        }
        let l = link.as_ref()?;
        if age_s > st::YOUNG_S && l.sample.rx.saturating_sub(self.conn_rx) >= WORKS_PKTS {
            self.holds = 0;
        }
        self.lost |= registered == Some(false) && age_s >= st::LOST_FROM_S;
        if self.abroad && self.lost && !self.held && age_s <= st::YOUNG_S && h.enabled() {
            let mut row = json!({"at": h.stamp().unix, "event": "hold", "connected_s": age_s});
            match st::hold(h.stock().await, self.lost, age_s, self.holds) {
                Hold::No => return link,
                Hold::Limit => {
                    self.held = true;
                    row["action"] = "none".into();
                    row["why"] = "limit".into();
                }
                Hold::Drop => match h.drop_mark().await {
                    Ok(()) => {
                        self.held = true;
                        self.holds += 1;
                        row["action"] = "drop_mark".into();
                        row["n"] = self.holds.into();
                    }
                    // the next look tries again
                    Err(e) => {
                        row["action"] = "failed".into();
                        row["why"] = e.into();
                    }
                },
            }
            h.log(row);
        }
        link
    }

    pub async fn tick<H: Host>(&mut self, h: &H) -> Tick {
        self.human_ago(h);
        let before = self.conn.as_ref().map(|(_, since)| *since);
        let link = self.watch(h).await;
        if link.is_some() && self.conn.as_ref().map(|(_, since)| *since) != before {
            self.detector.renew();
        }
        let look = self.detector.look(link.as_ref().map(|l| l.sample));
        if look == Look::Resumed
            && let Some(since) = self.open.take()
        {
            h.log(json!({
                "at": h.stamp().unix, "event": "resumed",
                "after_s": h.stamp().boot_ms.saturating_sub(since) / 1000,
            }));
            return Tick::Resumed;
        }
        if !self.abroad {
            return Tick::Home;
        }
        match (look, link) {
            (Look::Pending, _) => Tick::Pending,
            (Look::Stalled { age_s, uplink }, Some(l)) => self.stalled(h, age_s, uplink, l).await,
            _ => Tick::Fine,
        }
    }

    async fn stalled<H: Host>(&mut self, h: &H, age_s: u64, uplink: u64, was: Link) -> Tick {
        let answer = h.probe().await;
        let link = h.link();
        // quiet counters are only a reason to ask; an answer, or anything that came in
        // meanwhile, settles it
        let moved = link
            .as_ref()
            .is_some_and(|l| l.conn == was.conn && l.sample.rx > was.sample.rx + 1);
        if answer == Some(true) || moved {
            h.log(json!({"at": h.stamp().unix, "event": "answered", "uplink": uplink}));
            return Tick::Answered;
        }
        let (key, mcc) = h.network().await;
        let now = h.stamp();
        let stalled_s = age_s + now.boot_ms.saturating_sub(was.sample.ms) / 1000;
        self.open = Some(now.boot_ms.saturating_sub(stalled_s * 1000));
        let row = |action: &str, why: Value| {
            json!({
                "at": now.unix, "event": "stall", "stalled_s": stalled_s, "uplink": uplink,
                "mcc": mcc, "action": action, "why": why,
            })
        };
        let left = |why: &'static str| {
            h.log(row("none", why.into()));
            Tick::Left(why)
        };
        if answer.is_none() {
            return left("probe_unknown");
        }
        if link.as_ref().is_none_or(|l| l.conn != was.conn) {
            return left("connection_changed");
        }
        // the count first: a write from here on makes the engine's check refuse
        let writes = h.user_writes();
        let human_ago_s = self.human_ago(h);
        let seen = h.observe();
        let stock = h.stock().await;
        let gate = Gate {
            enabled: h.enabled(),
            roaming: seen.switches.roaming,
            data_on: seen.switches.data_on,
            roam_allowed: seen.switches.roam_allowed,
            registered: seen.switches.registered,
            call: seen.call,
            busy: seen.busy,
            stock,
            human_ago_s,
            connected_s: self.track(link.as_ref(), now.boot_ms),
            stalled_s,
        };
        if let Some(w) = st::blocked(&gate) {
            return left(w.word());
        }
        let (Some(key), Some(writes)) = (key, writes) else {
            return left("network_unknown");
        };
        let Some(mut budget) = self.budget() else {
            return left("state_unreadable");
        };
        if let Err(w) = budget.check(&key, &now) {
            return left(w.word());
        }
        // both on disk before anything is cut: a reboot in the middle counts as not helped
        budget.start(&key, &now);
        if !self.save(&budget) {
            return left("cannot_save");
        }
        h.log(row("redial", Value::Null));
        let _hold = h.hold();
        if let Err(why) = h.redial(writes).await {
            budget.refund();
            self.save(&budget);
            h.log(json!({"at": h.stamp().unix, "event": "refused", "why": why}));
            return Tick::Refused(why);
        }
        let done = h.stamp().boot_ms;
        let mut helped = false;
        while h.stamp().boot_ms.saturating_sub(done) < BACK_WAIT_S * 1000 {
            if h.probe().await == Some(true) {
                helped = true;
                break;
            }
            // the stock guard may have re-registered meanwhile, and its check goes on
            self.watch(h).await;
            h.sleep(BACK_POLL_S).await;
        }
        if helped {
            budget.helped();
            self.save(&budget);
            self.open = None;
        }
        // "helped" is only that something answered: the stock guard may still be at it
        let stock = h.stock().await;
        let end = h.stamp();
        h.log(json!({
            "at": end.unix, "event": "redialled", "helped": helped,
            "stock_reregistered": stock.map(|s| s.reregistered),
            "stock_checking": stock.map(|s| s.checking),
            "took_s": end.boot_ms.saturating_sub(now.boot_ms) / 1000,
        }));
        if helped {
            h.notice();
            Tick::Helped
        } else {
            Tick::DidNotHelp
        }
    }
}

// ── the real device ────────────────────────────────────────────────────────

/// `{"stall": bool}` in the roaming guard's file, under its `auto` switch: no file or no field
/// = on, a file that is there and can't be read = off.
fn enabled(c: &Compat) -> bool {
    let files = roam_guard::Files::of(c);
    files.enabled()
        && std::fs::read(&files.config).map_or(true, |b| {
            serde_json::from_slice::<Value>(&b).is_ok_and(|v| v["stall"].as_bool().unwrap_or(true))
        })
}

/// [`Link`] from `/proc/net/{dev,route,if_inet6}`. `None` without an IPv4 route or a global
/// IPv6 address on the interface.
fn link_of(dev: &str, route: &str, if_inet6: &str, ms: u64) -> Option<Link> {
    let iface = crate::ops::reconnect::IFACE;
    let first = |l: &&str| l.split_whitespace().next() == Some(iface);
    let v6 = |l: &&str| {
        let f: Vec<&str> = l.split_whitespace().collect();
        f.len() == 6 && f[3] == "00" && f[5] == iface
    };
    let mut conn: Vec<String> = route
        .lines()
        .filter(first)
        // destination and gateway; the use counters after them move by themselves
        .map(|l| l.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .chain(
            if_inet6
                .lines()
                .filter(v6)
                .map(|l| l.split_whitespace().next().unwrap_or("").to_string()),
        )
        .collect();
    if conn.is_empty() {
        return None;
    }
    conn.sort();
    let d = crate::procfs::net_dev(dev)
        .into_iter()
        .find(|d| d.name == iface)?;
    Some(Link {
        conn: conn.join("\n"),
        sample: Sample {
            ms,
            rx: d.rx_pkts,
            tx: d.tx_pkts,
        },
    })
}

/// The stock guard's marks, from `uci get` of the whole section. A mark that isn't there is
/// off; no section = `None`.
fn stock_of(v: &Value) -> Option<Stock> {
    let marks = v["values"].as_object()?;
    let on = |k: &str| marks.get(k).and_then(Value::as_str).map(str::trim) == Some("1");
    Some(Stock {
        reregistered: on(MARK),
        checking: on("cutoff_protect_checking"),
    })
}

struct Real {
    c: Compat,
    engine: Engine<UbusDevice>,
    hub: Arc<crate::block::Hub>,
}

struct Busy {
    net: Arc<super::netinfo::NetCache>,
    _finding: super::finding::Held,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.net.stall_round.store(false, Ordering::SeqCst);
    }
}

impl Real {
    fn block(&self, name: &str) -> Value {
        self.hub
            .view(name)
            .filter(|v| !v.stale)
            .map_or(Value::Null, |v| v.data)
    }

    fn busy(&self) -> bool {
        use crate::sim_identity::Phase;
        let net = &self.c.net;
        let phase = crate::sim_identity::global()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .phase();
        let on = |f: &std::sync::atomic::AtomicBool| f.load(Ordering::SeqCst);
        on(&net.apn_switching)
            || on(&net.apn_trial)
            || on(&net.roam_round)
            || on(&net.reg_round)
            || net.ops.lock().unwrap_or_else(|e| e.into_inner()).kind != ni::OpKind::Idle
            || self.c.esim.busy()
            || crate::ops::engine::esim_switching()
            || !matches!(phase, Phase::Online | Phase::Reloaded | Phase::Stalled)
    }
}

impl Host for Real {
    type Hold = Busy;

    fn hold(&self) -> Busy {
        self.c.net.stall_round.store(true, Ordering::SeqCst);
        Busy {
            net: self.c.net.clone(),
            _finding: self.c.group.findings.hold(),
        }
    }

    fn stamp(&self) -> Stamp {
        Stamp {
            unix: luyaz_netwatch::now_unix(),
            boot_id: propose::boot_id().into(),
            boot_ms: crate::evlog::boottime_ms(),
        }
    }

    fn link(&self) -> Option<Link> {
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        link_of(
            &read("/proc/net/dev"),
            &read("/proc/net/route"),
            &read("/proc/net/if_inet6"),
            crate::evlog::boottime_ms(),
        )
    }

    fn radio(&self) -> (Option<bool>, Option<bool>) {
        let s = super::finding::switches(&self.block("signal"), &Value::Null);
        (s.roaming, s.registered)
    }

    async fn stock(&self) -> Option<Stock> {
        let args = json!({"config": "zwrt_router", "section": "tmp_router"});
        let v = super::sys_reads::ubus(&self.c, "uci", "get", args).await;
        stock_of(&v.ok()?)
    }

    async fn drop_mark(&self) -> Result<(), String> {
        let args = json!({"config": "zwrt_router", "section": "tmp_router", "option": MARK});
        super::sys_reads::ubus(&self.c, "uci", "delete", args).await?;
        match self.stock().await {
            Some(s) if !s.reregistered => Ok(()),
            Some(_) => Err("the mark is still there".into()),
            None => Err("can't read it back".into()),
        }
    }

    fn observe(&self) -> Seen {
        Seen {
            switches: super::finding::switches(&self.block("signal"), &self.block("interfaces")),
            call: crate::at::call_may_be_on(),
            busy: self.busy(),
        }
    }

    fn enabled(&self) -> bool {
        enabled(&self.c)
    }

    fn user_writes(&self) -> Option<u64> {
        crate::ops::engine::device_user_writes()
    }

    fn human(&self) -> Option<Stamp> {
        roam_guard::Files::of(&self.c).human()
    }

    async fn network(&self) -> (Option<String>, String) {
        let id = roam_guard::net_id(&self.c).await;
        (id.key(), id.mcc)
    }

    async fn probe(&self) -> Option<bool> {
        tokio::task::spawn_blocking(|| crate::o2::answers(crate::ops::reconnect::IFACE, PROBE))
            .await
            .ok()
            .flatten()
    }

    async fn redial(&self, writes: u64) -> Result<(), String> {
        let params = json!({});
        let spec = crate::ops::spec::find_any("data.reconnect").ok_or("no such action")?;
        let req = Request {
            spec,
            target: spec.target(&params)?,
            params,
            source: POLICY.source,
            approved_by: POLICY.approved_by,
            op_id: None,
            undo: false,
            rollback: None,
            expect_iccid: None,
            receipt: false,
        };
        // under the engine's lock: memory only
        let check = move |held: bool| {
            if !held {
                Err("busy".to_string())
            } else if crate::ops::engine::device_user_writes() != Some(writes) {
                Err("a person wrote".into())
            } else if crate::at::in_call() {
                Err("a call is on".into())
            } else {
                Ok(())
            }
        };
        let r = self.engine.submit_from_loop(req, Box::new(check)).await;
        self.c.net.apn_changed();
        match r {
            Submit::Applied { result, op } => {
                if let Err(e) = result {
                    // it may have been cut: `reconnect`'s guard has enabled it again
                    eprintln!("stall: the redial said {e}");
                }
                if let Some(id) = op["op_id"].as_str() {
                    let (engine, id) = (self.engine.clone(), id.to_string());
                    tokio::spawn(async move {
                        let end = approve::wait_end(&engine, &id, approve::FOLLOW_MAX).await;
                        eprintln!("stall: {id} ended {end:?}");
                    });
                }
                Ok(())
            }
            Submit::Refused(w) | Submit::NoCapture(w) => Err(w),
            Submit::Busy(_) => Err("busy".into()),
            Submit::Plain | Submit::Existing(_) => Err("not a transaction".into()),
        }
    }

    async fn sleep(&self, secs: u64) {
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }

    fn log(&self, row: Value) {
        let p = self.c.path(LOG);
        let old = std::fs::read_to_string(&p).unwrap_or_default();
        let text = crate::stock_anomaly::appended(&old, &row);
        if let Err(e) = super::ops::atomic_write(&p, text.as_bytes()) {
            eprintln!("stall: {LOG}: {e}");
        }
    }

    fn notice(&self) {
        roam_guard::guard_notice(
            &self.c,
            "收不到数据，已自动重拨恢复".into(),
            "Nothing was coming in; redialled automatically and it is back".into(),
            false,
        );
    }
}

/// The task (the core starts it with the roaming guard).
pub async fn run(c: Compat, engine: Engine<UbusDevice>, hub: Arc<crate::block::Hub>) {
    if !c.writes {
        return;
    }
    let mut guard = Guard::new(c.path(STATE));
    let real = Real { c, engine, hub };
    let mut wait = HOME_TICK_S;
    loop {
        real.c.clock.sleep(wait).await;
        let tick = guard.tick(&real).await;
        wait = tick.next_s();
        if !matches!(tick, Tick::Home | Tick::Fine | Tick::Pending) {
            eprintln!("stall: {tick:?}");
        }
    }
}

#[cfg(test)]
#[path = "tests_stall_redial.rs"]
mod tests;
