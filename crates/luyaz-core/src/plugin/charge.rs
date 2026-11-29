//! The charge limit as its owner holds it, for battery_eta and charge_policy.
//!
//! While the agent owns the `charge` part (shadow), this mirrors it:
//! - The limit: the agent's `/data/local/tmp/charge_limit.json` (`enabled`, `limit`, `hysteresis`),
//!   read the way `ChargeLimitEnforcer::new` reads it.
//! - The manual override: in the agent's memory only. The agent sets it to the requested state
//!   when the web stops or resumes charging by hand (`charge_control_set`: a
//!   `power.direct_supply.set` with source web/screen), and clears it when the limit settings are
//!   saved (`set`, which rewrites the file). u60d sees both: the write comes through `/control`
//!   (`observe_control`), the save changes the file's mtime. Saving the settings with the limit
//!   on makes the agent enforce at once under the same web source; a web/screen charge write
//!   within 2 s of a file change is taken as that, not as a manual stop. (A manual stop sent in
//!   the same request as new settings comes first, then the save clears it, as in the agent.)
//!   Shadow mode only ever sees [`Override::None`] and [`Override::Stop`], and saves nothing.
//! - Restarts: the agent starts with the override off, so does u60d.
//!
//! Once u60d owns it ([`set_owned`]) nothing is guessed: the touch layer's
//! `/api/device/charge-control` sets the override ([`swap_override`], the file with
//! [`save_stop`] / [`drop_saved`]) and saves the settings ([`save`]). The override is one of three (`docs/designs/touch-battery-charging-core.md`):
//! none, a manual stop (④, saved to [`OVERRIDE_FILE`] until unplugged, restored at start when
//! the stop flag says it is the same plug-in) or "this time to 100 %" (③, memory only: a restart
//! ends it). Unplugging clears it. Of the `/control` writes, only one thing is looked at: a resume
//! from outside this route (not marked [`ROUTE_MARK`]) ends a manual stop, so the override never
//! says stopped while it charges. Taking the part over or giving it back drops the override in
//! memory (the file stays for [`restore`]).

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

const CHARGE_LIMIT: &str = luyaz_api::charge::FILE;
/// A web/screen charge write this soon after the limit file changed belongs to the settings save.
const SAVE_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);
/// The saved manual stop (④): `{"override":"stop"}`, there only while one is on (owner only).
pub const OVERRIDE_FILE: &str = "/data/luyaz/core/charge-override.json";
/// A top-level field on every charge write of the owner's route (charge-control and the
/// executor): `observe_control` leaves such a write alone, so none of them counts as a manual
/// resume of the heat pause, nor as an outside resume that ends a manual stop.
pub const ROUTE_MARK: &str = "charge_route";

pub type Limit = luyaz_api::charge::Settings;

/// What holds the limit off: nothing, a manual stop (④) or "this time to 100 %" (③).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Override {
    #[default]
    None,
    Stop,
    FullOnce,
}

impl Override {
    pub fn as_str(self) -> &'static str {
        match self {
            Override::None => "none",
            Override::Stop => "stop",
            Override::FullOnce => "full_once",
        }
    }

    /// Any override: the limit is not enforced.
    pub fn is_on(self) -> bool {
        self != Override::None
    }
}

struct Mirror {
    /// u60d owns the part
    owned: bool,
    /// owned: the settings, held here as the agent holds them (loaded at takeover, then saved)
    settings: Limit,
    ovr: Override,
    /// the file's mtime when last looked at; `None` = not looked yet / no file
    seen: Option<Option<SystemTime>>,
    /// owned: where a manual stop is saved ([`OVERRIDE_FILE`] under the root; tests elsewhere)
    override_file: Option<PathBuf>,
    /// a saved stop was taken back at start without knowing the stop flag (ubus silent): the first
    /// fresh charger read decides ([`settle_pending`])
    restore_pending: bool,
}

impl Mirror {
    const fn new() -> Mirror {
        Mirror {
            owned: false,
            settings: Limit {
                enabled: false,
                limit: 100,
                hysteresis: luyaz_api::charge::DEFAULT_HYSTERESIS,
            },
            ovr: Override::None,
            seen: None,
            override_file: None,
            restore_pending: false,
        }
    }

    /// The override now, saved as such: a stop is written to the file, anything else removes it.
    /// Always ends a pending restore (a new choice wins over the old one). A file that could not
    /// be written or removed is logged; memory follows the request either way.
    fn set(&mut self, o: Override) {
        self.ovr = o;
        self.restore_pending = false;
        let Some(path) = self.override_file.clone() else {
            return;
        };
        let res = if o == Override::Stop {
            write_stop(&path)
        } else {
            remove_saved(&path)
        };
        if let Err(e) = res {
            eprintln!(
                "[compat] charge: override {}: {}: {e}",
                o.as_str(),
                path.display()
            );
        }
    }

    /// The override in memory only (the route saves or removes the file itself, in its own order):
    /// ends a pending restore too. Returns the one before, for a rollback.
    fn swap(&mut self, o: Override) -> Override {
        self.restore_pending = false;
        std::mem::replace(&mut self.ovr, o)
    }

    /// Takes the part over (`on`, the settings read from `file`) or gives it back. The override
    /// starts off in memory either way; the saved stop stays for [`restore`], and given back
    /// nothing is saved any more (no file path). Returns whether it changed.
    fn take(&mut self, on: bool, file: &Path, override_file: &Path) -> bool {
        if self.owned == on {
            return false;
        }
        self.owned = on;
        if on {
            self.settings = parse(std::fs::read_to_string(file).ok().as_deref());
        }
        self.override_file = on.then(|| override_file.to_path_buf());
        self.ovr = Override::None;
        self.restore_pending = false;
        self.seen = None;
        true
    }

    /// A fresh charger read while a restore is pending: still stopped keeps the stop, resumed
    /// (the device was unplugged while we were down) ends it. Unknown waits.
    fn settle(&mut self, stopped: Option<bool>) {
        if !self.restore_pending {
            return;
        }
        let Some(stopped) = stopped else {
            return;
        };
        self.restore_pending = false;
        if !stopped && self.ovr == Override::Stop {
            eprintln!("[compat] charge: saved stop not on the device, dropped");
            self.set(Override::None);
        }
    }

    /// A successful `power.direct_supply.set` from outside the route (owned): a resume ends a
    /// manual stop, whoever sent it (old screen, agent, scheduler, no source at all).
    fn outside_write(&mut self, body: &Value) {
        if self.owned && self.ovr == Override::Stop && !route_marked(body) && resumes(body) {
            let who = body.get("source").and_then(Value::as_str).unwrap_or("?");
            eprintln!("[compat] charge: resumed outside charge-control ({who}): manual stop ended");
            self.set(Override::None);
        }
    }

    /// At start (owned): take back a saved stop as [`restore_decision`] says, now.
    fn restore(&mut self, flag: Option<bool>) -> Restore {
        let Some(path) = self.override_file.clone() else {
            return Restore::Nothing;
        };
        let r = restore_decision(read_saved(&path), flag, self.ovr);
        match r {
            Restore::Nothing => {}
            Restore::Delete => {
                if let Err(e) = remove_saved(&path) {
                    eprintln!("[compat] charge: removing {}: {e}", path.display());
                }
            }
            Restore::Stop | Restore::StopPending => {
                // memory only: the file is already there
                self.ovr = Override::Stop;
                self.restore_pending = r == Restore::StopPending;
            }
        }
        r
    }
}

static MIRROR: Mutex<Mirror> = Mutex::new(Mirror::new());

fn lock() -> std::sync::MutexGuard<'static, Mirror> {
    MIRROR.lock().unwrap_or_else(|e| e.into_inner())
}

/// The limit and the override in force.
pub fn current() -> (Limit, Override) {
    {
        let m = lock();
        if m.owned {
            return (m.settings, m.ovr);
        }
    }
    let path = crate::state::host_path(CHARGE_LIMIT);
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let limit = parse(std::fs::read_to_string(&path).ok().as_deref());
    let mut m = lock();
    if let Some(prev) = m.seen
        && prev != mtime
    {
        // the agent saved the settings: it cleared the override
        m.ovr = Override::None;
    }
    m.seen = Some(mtime);
    (limit, m.ovr)
}

/// The agent's file format (u60-api `charge`).
pub fn parse(text: Option<&str>) -> Limit {
    luyaz_api::charge::parse(text)
}

/// Whether u60d owns the part now.
pub fn owned() -> bool {
    lock().owned
}

/// u60d takes the part over (the settings read from `file`, as the agent reads them at start; a
/// manual stop saved to `override_file`) or gives it back: the override starts off in memory
/// either way, the saved stop stays for [`restore`]. Returns whether it changed.
pub fn set_owned(on: bool, file: &Path, override_file: &Path) -> bool {
    lock().take(on, file, override_file)
}

/// A test's own override file: the mirror is process-wide, another test may have taken it over
/// first with its own root.
#[cfg(test)]
pub fn use_override_file(path: &Path) {
    lock().override_file = Some(path.to_path_buf());
}

/// A manual stop, "to 100 % this time" or neither (owner only): the policy leaves charging alone
/// while one is on. A stop is saved until unplugged; the others remove the saved one.
pub fn set_override(o: Override) {
    lock().set(o);
}

/// The override in memory only, for charge-control's own order (file first or after the write,
/// a rollback on a failed write): ends a pending restore. Returns the one before.
pub fn swap_override(o: Override) -> Override {
    lock().swap(o)
}

/// Saves a manual stop to the override file (owner; nothing to do without one).
pub fn save_stop() -> std::io::Result<()> {
    let path = lock().override_file.clone();
    path.map_or(Ok(()), |p| write_stop(&p))
}

/// Removes the saved override (owner; already gone is fine).
pub fn drop_saved() -> std::io::Result<()> {
    let path = lock().override_file.clone();
    path.map_or(Ok(()), |p| remove_saved(&p))
}

/// New settings (owner only), saved to `file` as the agent saves them (atomically, same bytes).
/// Only once saved: taken and the override cleared in memory, as the agent's `set()` (the caller
/// removes a saved stop first, design D8). A failed save changes nothing in memory.
pub fn save(s: &Limit, file: &Path) -> std::io::Result<()> {
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, luyaz_api::charge::file_text(s))
        .and_then(|_| std::fs::rename(&tmp, file))?;
    let mut m = lock();
    m.swap(Override::None);
    m.settings = *s;
    Ok(())
}

/// Unplugged (owner): whatever override was on ends with this plug-in, a pending restore too.
pub fn unplugged() {
    lock().set(Override::None);
}

/// Every charge policy tick, with the stop flag of a fresh charger block (`None` when the block
/// is stale or says nothing): settles a restore that could not read the flag at start.
pub fn settle_pending(stopped: Option<bool>) {
    lock().settle(stopped);
}

/// At start, right after taking over: a saved stop is taken back when the stop flag (`flag`, from
/// ubus; `None` when it did not answer) says it is still the same plug-in. Returns what was done.
pub fn restore(flag: Option<bool>) -> Restore {
    lock().restore(flag)
}

/// Whether a saved stop needs the stop flag read before [`restore`] (only a stop does).
pub fn saved_stop() -> bool {
    lock()
        .override_file
        .as_deref()
        .is_some_and(|p| read_saved(p) == Saved::Stop)
}

/// "Plugged in", the one rule (T1 #5): `connect` = `charger_connect`, `uv` = the usb input
/// voltage (µV). A stopped or limit-held charger still reads ~5.2 V; unplugged reads ~20 mV, and
/// a failed read gives 0. So: not connected = no; connected and over 1 V = yes; connected and a
/// small voltage = no; anything else (either missing, 0 V) = unknown, never "not plugged".
pub fn plugged_of(connect: Option<i64>, uv: Option<i64>) -> Option<bool> {
    match (connect?, uv) {
        (0, _) => Some(false),
        (1, Some(v)) if v > 1_000_000 => Some(true),
        (1, Some(v)) if v > 0 => Some(false),
        _ => None,
    }
}

/// What [`state_of`] looks at; every reading `None` when it could not be had.
#[derive(Clone, Copy, Debug)]
pub struct In {
    /// [`plugged_of`]
    pub plugged: Option<bool>,
    /// the stop flag
    pub stopped: Option<bool>,
    /// battery %
    pub capacity: Option<u8>,
    pub limit: Limit,
    pub ovr: Override,
    /// the heat pause wants charging stopped (`heat::wants_pause`)
    pub heat_wants: bool,
}

/// Why it is not charging (or `NotStopped`): the one answer charge-control, the `charge` block
/// and battery_eta give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// the stop flag, the battery % or "plugged" could not be read
    Unknown,
    Unplugged,
    /// stopped, the heat pause wants it
    Heat,
    /// stopped by the manual stop (④)
    Manual,
    /// stopped, held by the active limit
    Limit,
    /// stopped by someone else, or about to resume (at or under the band's bottom)
    Other,
    /// not stopped, "to 100 % this time" (③)
    FullOnce,
    /// not stopped: charging, or full (the battery status says which)
    NotStopped,
}

impl State {
    /// The `reason` word.
    pub fn as_str(self) -> &'static str {
        match self {
            State::Unknown => "unknown",
            State::Unplugged => "unplugged",
            State::Heat => "heat",
            State::Manual => "manual",
            State::Limit => "limit",
            State::Other => "other",
            State::FullOnce => "full_once",
            State::NotStopped => "none",
        }
    }
}

/// The first row that applies (`docs/designs/touch-battery-charging-core.md` §1).
pub fn state_of(i: &In) -> State {
    let (Some(stopped), Some(capacity)) = (i.stopped, i.capacity) else {
        return State::Unknown;
    };
    match i.plugged {
        Some(false) => return State::Unplugged,
        None => return State::Unknown,
        Some(true) => {}
    }
    // over the band's bottom only: at it, `enforce` resumes on the next pass
    let held_by_limit = i.limit.enabled
        && !i.ovr.is_on()
        && capacity > i.limit.limit.saturating_sub(i.limit.hysteresis);
    match (stopped, i.ovr) {
        (true, _) if i.heat_wants => State::Heat,
        (true, Override::Stop) => State::Manual,
        (true, _) if held_by_limit => State::Limit,
        (true, _) => State::Other,
        (false, Override::FullOnce) => State::FullOnce,
        (false, _) => State::NotStopped,
    }
}

/// What the override file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    Missing,
    Stop,
    /// anything but a stop (a `full_once` is never saved; junk, empty): removed when met
    Bad,
}

/// The file's bytes for a saved stop.
pub fn stop_text() -> String {
    format!(
        "{}\n",
        serde_json::json!({"override": Override::Stop.as_str()})
    )
}

/// Reads the file's text: only `{"override":"stop"}` is a stop.
pub fn saved_of(text: &str) -> Saved {
    match serde_json::from_str::<Value>(text) {
        Ok(v) if v["override"] == Override::Stop.as_str() => Saved::Stop,
        _ => Saved::Bad,
    }
}

pub fn read_saved(path: &Path) -> Saved {
    match std::fs::read_to_string(path) {
        Ok(t) => saved_of(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::Missing,
        Err(_) => Saved::Bad,
    }
}

/// Saves a stop atomically (tmp + rename), making the directory when it is not there.
pub fn write_stop(path: &Path) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, stop_text())?;
    std::fs::rename(&tmp, path)
}

/// Removes the saved override; already gone is fine.
pub fn remove_saved(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// What [`restore`] does with a saved file at start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restore {
    Nothing,
    /// not a stop, or the stop flag says charging (the firmware resets it on unplug: T1 #4)
    Delete,
    /// still stopped: the same plug-in
    Stop,
    /// the flag unknown: keep the stop for now, the first fresh charger read decides
    StopPending,
}

/// `saved` the file, `flag` the stop flag (`None`: ubus did not answer), `ovr` the override in
/// memory now (anything set since start wins over the file).
pub fn restore_decision(saved: Saved, flag: Option<bool>, ovr: Override) -> Restore {
    match saved {
        Saved::Missing => Restore::Nothing,
        Saved::Bad => Restore::Delete,
        Saved::Stop if ovr.is_on() => Restore::Nothing,
        Saved::Stop => match flag {
            Some(true) => Restore::Stop,
            Some(false) => Restore::Delete,
            None => Restore::StopPending,
        },
    }
}

/// A charge write of the owner's own route ([`ROUTE_MARK`]).
pub(crate) fn route_marked(body: &Value) -> bool {
    body.get(ROUTE_MARK) == Some(&Value::Bool(true))
}

/// A `power.direct_supply.set` body that resumes charging (direct supply off).
fn resumes(body: &Value) -> bool {
    let params = body.get("params").cloned().unwrap_or(Value::Null);
    crate::control::direct_supply_enabled(&params) == Ok(false)
}

/// A web or screen write that resumes charging (direct supply off), not from the owner's route.
pub(crate) fn manual_resume_in(body: &Value) -> bool {
    let by_hand = body
        .get("source")
        .and_then(Value::as_str)
        .and_then(crate::ops::Source::parse)
        .is_some_and(|s| matches!(s, crate::ops::Source::Web | crate::ops::Source::Screen));
    by_hand && !route_marked(body) && resumes(body)
}

/// Every `/control` charge write that succeeded. The owner's route's own writes (marked) are left
/// alone. Owned: an outside resume ends a manual stop. A hand resume (web/screen) beats the heat
/// pause. Shadow: the agent's own writes (source auto) go to the charge_policy comparison, a
/// manual one (web/screen) sets the override mirror.
pub fn observe_control(action: &str, body: &Value) {
    if action != "power.direct_supply.set" || route_marked(body) {
        // the route's writes: the web's resume calls the heat's manual resume itself (put)
        return;
    }
    // before the source is looked at and before the owned return: any outside resume counts
    lock().outside_write(body);
    if manual_resume_in(body) {
        // owner 10-29: a manual resume beats a warm/hot heat pause until unplugged (an old screen
        // writes /control directly)
        crate::heat::manual_resume();
    }
    if !super::enabled() || owned() {
        // owned: the override is what the route set, and the auto writes are u60d's own
        return;
    }
    let Some(source) = body
        .get("source")
        .and_then(Value::as_str)
        .and_then(crate::ops::Source::parse)
    else {
        return;
    };
    let params = body.get("params").cloned().unwrap_or(Value::Null);
    let Ok(stopped) = crate::control::direct_supply_enabled(&params) else {
        return;
    };
    match source {
        crate::ops::Source::Auto => super::charge_policy::agent_wrote(!stopped),
        crate::ops::Source::Web | crate::ops::Source::Screen => {
            // Saving the limit settings rewrites the file and then enforces at once under the same
            // source: a charge write right after the file changed is that, not a manual stop. The
            // save cleared the override (agent `set`), so take the new mtime as seen and clear it.
            let mtime = std::fs::metadata(crate::state::host_path(CHARGE_LIMIT))
                .and_then(|m| m.modified())
                .ok();
            let fresh = mtime
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < SAVE_WINDOW);
            let mut m = lock();
            if fresh {
                m.ovr = Override::None;
                m.seen = Some(mtime);
            } else {
                // shadow: memory only (no override file)
                m.ovr = if stopped {
                    Override::Stop
                } else {
                    Override::None
                };
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
