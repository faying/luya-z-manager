//! Charge hold, the writing side: `luyaz_policy::charge_hold` decides, this touches the nodes.
//!
//! Hold = `/sys/class/qcom-battery/restrict_cur=0` then `restrict_chg=1` (battery charge cap 0,
//! the input stays on, the system runs from the charger, battery ≈ 0 mA). It is the executor's
//! (`api/charge.rs`) alternative to the vendor Cut at the limit, and only these two nodes are ever
//! written here: not `zte_adsp_chg_state_debug` (ext-1213-pmic.md), not any other power node.
//!
//! Measured on u60g (2026-12-22, ext-1221-beacon.md §13): on a fixed-PD charger (`usb_type` shows
//! `[PD]`) the two writes bring the battery to −1…−5 mA; on PPS (`[PD_PPS]`) the battery still
//! charges at +2.3 A (the cap only limits). `status` keeps saying Charging, so whether it works is
//! judged from the battery current alone ([`luyaz_policy::charge_hold::Window::level`]).
//!
//! State lives in one process-wide [`Engine`]; every function takes the device root ([`Fs`]) so
//! tests run against a temp directory. The value written back to `restrict_cur` is the one read
//! (or journaled) before the first write, never a constant.

use luyaz_policy::charge_hold::{self as h, Journal, Level, Recovery, Supervisor, Verdict, Window};
use std::collections::VecDeque;
use std::path::PathBuf;
#[cfg(not(test))]
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// `usb_type` words (the one in brackets) where Hold is proven to stop the battery. Measured:
/// fixed PD 9 V (`[PD]`, u60g 12-22: −1…−5 mA, restore +4.5 A at once). Not here, so Cut:
/// `PD_PPS` (measured: still +2.3 A, 12-13 and 12-22), and DCP / SDP / CDP / Unknown / anything
/// not measured yet. Add a word only after a run on that charger type shows ≈ 0 mA.
pub const HOLD_TYPES: &[&str] = &["PD"];

pub const CUR: &str = "/sys/class/qcom-battery/restrict_cur";
pub const CHG: &str = "/sys/class/qcom-battery/restrict_chg";
pub const JOURNAL: &str = "/data/luyaz/core/charge-hold.json";
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const USB_TYPE: &str = "/sys/class/power_supply/usb/usb_type";
const BAT_CURRENT: &str = "/sys/class/power_supply/battery/current_now";
const USB_ONLINE: &str = "/sys/class/power_supply/usb/online";
const USB_VOLTAGE: &str = "/sys/class/power_supply/usb/voltage_now";
/// Samples this soon after a write are left out (the driver is still settling).
const SETTLE: Duration = Duration::from_secs(10);
/// Most samples kept for a window.
const KEEP: usize = 30;

/// A device root (`Compat::root`, a temp directory in tests).
#[derive(Clone, Debug)]
pub struct Fs {
    root: String,
}

impl Fs {
    pub fn new(root: &str) -> Self {
        Self { root: root.into() }
    }

    fn p(&self, path: &str) -> PathBuf {
        format!("{}{path}", self.root).into()
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.p(path))
            .ok()
            .map(|s| s.trim().to_string())
    }

    fn write(&self, path: &str, v: &str) -> std::io::Result<()> {
        std::fs::write(self.p(path), v)
    }

    fn num<T: std::str::FromStr>(&self, path: &str) -> Option<T> {
        self.read(path)?.parse().ok()
    }

    /// Both nodes exist (a firmware without them cannot Hold).
    pub fn has_nodes(&self) -> bool {
        self.p(CUR).exists() && self.p(CHG).exists()
    }

    /// The charger type in `usb_type`'s brackets (`[PD]` → `PD`); `None` when unreadable.
    pub fn usb_type(&self) -> Option<String> {
        let t = self.read(USB_TYPE)?;
        let (_, rest) = t.split_once('[')?;
        let (word, _) = rest.split_once(']')?;
        Some(word.trim().to_string())
    }

    /// The nodes as the driver reports them.
    fn nodes(&self) -> (Option<u8>, Option<u64>) {
        (self.num(CHG), self.num(CUR))
    }
}

/// This charger type may be Held ([`HOLD_TYPES`]).
pub fn type_allows_hold(t: Option<&str>) -> bool {
    t.is_some_and(|t| HOLD_TYPES.contains(&t))
}

fn read_journal(fs: &Fs) -> Option<Journal> {
    let v: serde_json::Value = serde_json::from_str(&fs.read(JOURNAL)?).ok()?;
    Some(Journal {
        boot_id: v["boot_id"].as_str()?.to_string(),
        orig_restrict_cur_ua: v["orig_restrict_cur_ua"].as_u64()?,
        orig_restrict_chg: v["orig_restrict_chg"].as_u64()? as u8,
        pending: v["pending"].as_bool()?,
    })
}

/// Replaced whole, never rewritten in place: a write that fails (full /data) or a kill in the
/// middle leaves the previous journal. An emptied one would make our own Hold look
/// [`Cleaned::Foreign`] at the next start, and the battery would not charge until a reboot.
/// (No fsync: after a power cut the driver is at its defaults anyway.)
fn write_journal(fs: &Fs, j: &Journal) -> std::io::Result<()> {
    let v = serde_json::json!({
        "boot_id": j.boot_id,
        "orig_restrict_cur_ua": j.orig_restrict_cur_ua,
        "orig_restrict_chg": j.orig_restrict_chg,
        "pending": j.pending,
    });
    crate::api::ops::atomic_write(&fs.p(JOURNAL), v.to_string().as_bytes())
}

fn drop_journal(fs: &Fs) {
    let _ = std::fs::remove_file(fs.p(JOURNAL));
}

fn boot_id(fs: &Fs) -> String {
    fs.read(BOOT_ID).unwrap_or_default()
}

/// What the driver is holding right now, and what the supervisor thinks of it.
#[derive(Debug, Default)]
pub struct Engine {
    hold: bool,
    /// (`restrict_cur` µA, `restrict_chg`) read before the first write
    orig: Option<(u64, u8)>,
    sup: Supervisor,
    samples: VecDeque<i32>,
    last_write: Option<Instant>,
    level: Option<Level>,
}

impl Engine {
    /// A Hold is engaged (as far as the last confirmed write goes).
    pub fn engaged(&self) -> bool {
        self.hold
    }

    pub fn level(&self) -> Option<Level> {
        self.level
    }

    pub fn given_up(&self) -> bool {
        self.sup.given_up
    }

    /// A new charger: a Hold that did not take on the last one may take on this one.
    pub fn new_charger(&mut self) {
        self.sup = Supervisor::default();
    }

    /// Hold may be used now: both nodes there, the charger type proven ([`HOLD_TYPES`]), and not
    /// given up since the last new charger.
    pub fn hold_ok(&self, fs: &Fs) -> bool {
        self.sup
            .hold_ok(fs.has_nodes() && type_allows_hold(fs.usb_type().as_deref()))
    }

    /// Give Hold up for this charger (a write failed or it did not take).
    pub fn give_up(&mut self) {
        self.sup.given_up = true;
    }

    /// `restrict_cur=0`, then `restrict_chg=1`, read both back. On any failure what was written
    /// is undone (best effort) and the error says why; the caller falls back to Cut.
    pub fn engage_hold(&mut self, fs: &Fs, now: Instant) -> Result<(), String> {
        let (orig_cur, orig_chg) = match self.orig.or_else(|| journaled_orig(fs)) {
            Some(o) => o,
            None => {
                let (chg, cur) = fs.nodes();
                match (chg, cur) {
                    // engaged by someone else: not ours to take over or to undo
                    (Some(1), _) => return Err("restrict_chg is already 1 (not ours)".into()),
                    (Some(c), Some(u)) if u > 0 => (u, c),
                    _ => return Err("restrict_cur / restrict_chg unreadable or 0".into()),
                }
            }
        };
        self.orig = Some((orig_cur, orig_chg));
        let journal = |pending| Journal {
            boot_id: boot_id(fs),
            orig_restrict_cur_ua: orig_cur,
            orig_restrict_chg: orig_chg,
            pending,
        };
        // on disk before the first write: a crash from here on is cleaned at the next start
        write_journal(fs, &journal(true)).map_err(|e| format!("journal: {e}"))?;
        let wrote = fs
            .write(CUR, "0")
            .and_then(|()| fs.write(CHG, "1"))
            .map_err(|e| format!("write: {e}"));
        let (chg, cur) = fs.nodes();
        let took = wrote.is_ok() && chg == Some(1) && cur == Some(0);
        self.last_write = Some(now);
        self.samples.clear();
        if !took {
            // undo, never leave it half done
            let undone = fs.write(CHG, "0").is_ok() && fs.write(CUR, &orig_cur.to_string()).is_ok();
            if undone && fs.nodes() == (Some(0), Some(orig_cur)) {
                drop_journal(fs);
                self.orig = None;
            }
            // still on after the undo: ours to release later, or charging never resumes
            self.hold = fs.num::<u8>(CHG) == Some(1);
            return Err(wrote
                .err()
                .unwrap_or_else(|| format!("read back chg {chg:?} cur {cur:?}")));
        }
        let _ = write_journal(fs, &journal(false));
        self.hold = true;
        self.level = Some(Level::Unknown);
        Ok(())
    }

    /// `restrict_chg=0`, then `restrict_cur` back to the saved value (best effort: charging
    /// resumes from `restrict_chg=0` alone). `Err` only when `restrict_chg` did not go to 0: the
    /// Hold is then still engaged (safe), and the caller reports and retries later.
    pub fn release_hold(&mut self, fs: &Fs) -> Result<(), String> {
        let orig = self
            .orig
            .or_else(|| journaled_orig(fs))
            .map(|(c, _)| c)
            .ok_or("no saved restrict_cur")?;
        fs.write(CHG, "0").map_err(|e| format!("restrict_chg: {e}"))?;
        if fs.num::<u8>(CHG) != Some(0) {
            return Err("restrict_chg did not read back 0".into());
        }
        let cur_back = fs.write(CUR, &orig.to_string()).is_ok() && fs.num::<u64>(CUR) == Some(orig);
        if cur_back {
            drop_journal(fs);
            self.orig = None;
        } else if let Some(mut j) = read_journal(fs) {
            // chg is 0 (charging resumes) but the cap is still 0: the next start writes it back
            j.pending = true;
            let _ = write_journal(fs, &j);
        }
        self.hold = false;
        self.samples.clear();
        self.last_write = None;
        self.level = None;
        Ok(())
    }

    /// One look at the battery while a Hold is engaged (about every 5 s): collects the sample,
    /// judges the window, returns what the supervisor wants. `cut`: the vendor stop flag.
    pub fn observe(&mut self, fs: &Fs, now: Instant, cut: bool) -> Verdict {
        if !self.hold {
            return Verdict::Fine;
        }
        let settled = self
            .last_write
            .is_none_or(|t| now.saturating_duration_since(t) >= SETTLE);
        if settled && let Some(ua) = fs.num::<i64>(BAT_CURRENT) {
            if self.samples.len() == KEEP {
                self.samples.pop_front();
            }
            self.samples.push_back((ua / 1000) as i32);
        }
        let (chg, cur) = fs.nodes();
        let w = Window {
            bat_ma: self.samples.iter().copied().collect(),
            usb_online: fs.read(USB_ONLINE).as_deref() == Some("1"),
            vbus_mv: fs.num::<i64>(USB_VOLTAGE).map_or(0, |uv| (uv / 1000) as i32),
            restrict_chg: chg,
            restrict_cur_ua: cur,
            cut: Some(cut),
        };
        self.level = Some(w.level());
        let v = self.sup.judge(&w);
        if v == Verdict::Reassert {
            // judged on a fresh window next time
            self.samples.clear();
        }
        v
    }
}

fn journaled_orig(fs: &Fs) -> Option<(u64, u8)> {
    let j = read_journal(fs)?;
    (j.boot_id == boot_id(fs)).then_some((j.orig_restrict_cur_ua, j.orig_restrict_chg))
}

/// What the start did about a Hold left on by a previous run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cleaned {
    /// nothing engaged, nothing journaled
    Nothing,
    /// our leftover (crash, restart): written back to the saved values
    Restored,
    /// the write-back failed: the journal stays, the next start tries again
    Failed,
    /// `restrict_chg=1` with no journal of ours: shown, not touched
    Foreign,
    /// a journal from an earlier boot (the driver is back at its defaults): dropped
    Stale,
}

/// At core start, before the first job: a Hold engaged while no one in this process holds it is
/// a leftover of a run that died, and is written back to the journaled original.
pub fn clean_at_start(fs: &Fs) -> Cleaned {
    if !fs.has_nodes() {
        return Cleaned::Nothing;
    }
    let journal = read_journal(fs);
    let (chg, cur) = fs.nodes();
    let written = chg == Some(1) && cur == Some(0);
    match h::recover(journal.as_ref(), &boot_id(fs), written) {
        Recovery::Clean => {
            if journal.is_some() {
                drop_journal(fs);
            }
            Cleaned::Nothing
        }
        Recovery::Stale => {
            drop_journal(fs);
            Cleaned::Stale
        }
        Recovery::Foreign => Cleaned::Foreign,
        Recovery::Ours | Recovery::Pending => {
            let Some(j) = journal else {
                return Cleaned::Failed;
            };
            let cur_ua = j.orig_restrict_cur_ua;
            let ok = fs.write(CHG, "0").is_ok()
                && fs.write(CUR, &cur_ua.to_string()).is_ok()
                && fs.nodes() == (Some(0), Some(cur_ua));
            if ok {
                drop_journal(fs);
                Cleaned::Restored
            } else {
                Cleaned::Failed
            }
        }
    }
}

#[cfg(not(test))]
static ENGINE: Mutex<Engine> = Mutex::new(Engine {
    hold: false,
    orig: None,
    sup: Supervisor {
        reasserts: 0,
        given_up: false,
    },
    samples: VecDeque::new(),
    last_write: None,
    level: None,
});

/// The process's engine.
#[cfg(not(test))]
pub fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> R {
    f(&mut ENGINE.lock().unwrap_or_else(|e| e.into_inner()))
}

// Tests: one engine per test thread, so a test that holds does not show in another's reads.
#[cfg(test)]
thread_local! {
    static ENGINE: std::cell::RefCell<Engine> = std::cell::RefCell::new(Engine::default());
}

#[cfg(test)]
pub fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> R {
    ENGINE.with(|e| f(&mut e.borrow_mut()))
}

/// A Hold is engaged now.
pub fn engaged() -> bool {
    with(|e| e.engaged())
}

/// Core is stopping: let go of our Hold. Unlike the vendor Cut it does not end when the charger is
/// unplugged, so with core gone the battery would not charge again until a reboot. After a restart
/// the limit decides afresh (as after a crash, [`clean_at_start`]).
pub fn release_at_stop(fs: &Fs) {
    let r = with(|e| if e.engaged() { e.release_hold(fs) } else { Ok(()) });
    if let Err(e) = r {
        eprintln!("[compat] charge: releasing the hold at stop: {e}");
    }
}

fn level_word(l: Level) -> &'static str {
    match l {
        Level::Unknown => "unknown",
        Level::Charging => "charging",
        Level::Stopped => "stopped",
        Level::Restricted => "restricted",
        Level::NearZero => "near_zero",
        Level::Assisting => "assisting",
        Level::HoldLost => "hold_lost",
    }
}

/// The reply's extra fields: which stop is on (`hold` / `cut` / null), the Hold level, the
/// charger type, and whether Hold is allowed for it.
pub fn status(fs: &Fs, cut: Option<bool>) -> serde_json::Value {
    let ty = fs.usb_type();
    let (hold, level, ok, given_up) =
        with(|e| (e.engaged(), e.level(), e.hold_ok(fs), e.given_up()));
    let mode = if hold {
        Some("hold")
    } else if cut == Some(true) {
        Some("cut")
    } else {
        None
    };
    serde_json::json!({
        "stop_mode": mode,
        "hold_level": hold.then(|| level.map(level_word)).flatten(),
        "charger_type": ty,
        "hold_allowed": ok,
        "hold_given_up": given_up,
    })
}

#[cfg(test)]
mod tests;
