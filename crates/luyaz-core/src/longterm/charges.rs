//! One record per time on the charger: when, battery % from → to, mAh into the battery, average
//! and peak power, highest battery temperature, whether it reached full, how it ended. The last
//! [`KEEP`] under the long-term directory; off with the rest of the layer (`LUYAZ_LONGTERM`).
//!
//! No sampling of its own: [`tick`] runs after each battery block read (5 s when nobody is
//! watching, the hook `plugin.rs` installs, so also off with `LUYAZ_POLICIES=0`) and reads the
//! battery's sysfs numbers there. The files are written on this module's own thread.
//!
//! - **Plugged** is `charge::plugged_of` (charger_connect and a real input voltage). Unknown
//!   changes nothing: it never counts as unplugged.
//! - **mAh** is `current_now` integrated over CLOCK_BOOTTIME, positive (into the battery) only.
//!   Not the `charge_counter` difference: a rise in that counter cannot be told apart from a
//!   recalibration (docs/research/power-measurement.md). An interval over [`MAX_GAP_S`] (asleep,
//!   reads failing) is left out and the record marked `gaps`: its mAh is then a lower bound.
//! - **Average power** is energy into the battery over the seconds it was actually taking charge
//!   (not the plugged time: a device held at a charge limit stays plugged for days).
//! - **Full** = the battery read 100 % while plugged.
//! - **Jitter**: an unplug is held for [`GRACE_S`]; back within it, the same record goes on.
//!   A record shorter than [`MIN_S`] is dropped.
//! - **Restart**: the open record is saved every [`SAVE_S`]; a new process closes what it finds as
//!   `interrupted`, ending at that save, and starts a new one if still plugged.
//! - Times are the device clock (local wall time labelled UTC, `luyaz_api::clock`), null while it
//!   is not trusted; durations come from the boot clock.

use luyaz_persist::{Load, Parsed, Tier};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const FILE: &str = "charges.json";
pub const OPEN_FILE: &str = "charges_open.json";
pub const KEEP: usize = 100;
/// Back on the charger within this: the same time on the charger.
pub const GRACE_S: i64 = 30;
/// Shorter than this: not worth a record.
pub const MIN_S: i64 = 30;
/// A longer interval between two readings is not integrated.
pub const MAX_GAP_S: i64 = 30;
/// How often the open record is saved (as the long-term fold's `open.json`).
pub const SAVE_S: i64 = 60;
const VERSION: u32 = 1;

/// One battery reading.
#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub boot: String,
    /// CLOCK_BOOTTIME s.
    pub up: i64,
    /// Device clock, when trusted.
    pub wall: Option<i64>,
    pub plugged: Option<bool>,
    pub soc: Option<i64>,
    /// Positive = into the battery.
    pub bat_ua: Option<i64>,
    pub bat_uv: Option<i64>,
    /// Tenths of °C.
    pub temp_dc: Option<i64>,
}

/// A finished (or, in the API's `current`, running) time on the charger.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// Boot id prefix and boot second it began: the same record is never added twice.
    pub id: String,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub duration_s: i64,
    pub charging_s: i64,
    pub soc_from: Option<i64>,
    pub soc_to: Option<i64>,
    pub mah: i64,
    pub avg_mw: Option<i64>,
    pub peak_mw: Option<i64>,
    pub temp_max_dc: Option<i64>,
    pub full: bool,
    /// `unplugged` or `interrupted`; empty while running.
    pub end_reason: String,
    pub gaps: bool,
}

/// The record being made.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    boot: String,
    from_up: i64,
    /// Device clock at `from_up`, from the first trusted reading.
    start: Option<i64>,
    /// The last reading taken as plugged.
    last_up: i64,
    /// Boot second the charger went away, while the grace runs.
    off_up: Option<i64>,
    charging_s: i64,
    /// µA·s and µW·s into the battery.
    ua_s: i64,
    uw_s: i64,
    /// µW·s and seconds of the readings that had a voltage too (the average's own base).
    power_s: i64,
    peak_uw: Option<i64>,
    soc_from: Option<i64>,
    soc_to: Option<i64>,
    temp_max_dc: Option<i64>,
    full: bool,
    gaps: bool,
}

impl Session {
    fn begin(s: &Sample) -> Session {
        let mut x = Session {
            boot: s.boot.clone(),
            from_up: s.up,
            last_up: s.up,
            ..Default::default()
        };
        x.note(s);
        x
    }

    /// The facts of one plugged reading (no time added).
    fn note(&mut self, s: &Sample) {
        if self.start.is_none() {
            self.start = s.wall.map(|w| w - (s.up - self.from_up));
        }
        self.soc_from = self.soc_from.or(s.soc);
        self.soc_to = s.soc.or(self.soc_to);
        if let Some(t) = s.temp_dc {
            self.temp_max_dc = Some(self.temp_max_dc.map_or(t, |m| m.max(t)));
        }
        self.full |= s.soc.is_some_and(|v| v >= 100);
    }

    /// One more plugged reading: its interval since the last one, then its facts.
    fn add(&mut self, s: &Sample) {
        let dt = s.up - self.last_up;
        if dt > MAX_GAP_S {
            self.gaps = true;
        } else if dt > 0 {
            match s.bat_ua {
                Some(ua) if ua > 0 => {
                    self.ua_s = self.ua_s.saturating_add(ua.saturating_mul(dt));
                    self.charging_s += dt;
                    if let Some(uv) = s.bat_uv.filter(|v| *v > 0) {
                        let uw = (i128::from(ua) * i128::from(uv) / 1_000_000) as i64;
                        self.uw_s = self.uw_s.saturating_add(uw.saturating_mul(dt));
                        self.power_s += dt;
                        self.peak_uw = Some(self.peak_uw.map_or(uw, |p| p.max(uw)));
                    }
                }
                Some(_) => {}
                None => self.gaps = true,
            }
        }
        self.last_up = s.up;
        self.note(s);
    }

    pub fn record(&self, end_reason: &str) -> Record {
        let end_up = self.off_up.unwrap_or(self.last_up);
        let duration_s = (end_up - self.from_up).max(0);
        Record {
            id: format!(
                "{}-{}",
                self.boot.chars().take(8).collect::<String>(),
                self.from_up
            ),
            start: self.start,
            end: self.start.map(|t| t + duration_s),
            duration_s,
            charging_s: self.charging_s,
            soc_from: self.soc_from,
            soc_to: self.soc_to,
            mah: (self.ua_s + 1_800_000) / 3_600_000,
            avg_mw: (self.power_s > 0).then(|| self.uw_s / self.power_s / 1000),
            peak_mw: self.peak_uw.map(|p| p / 1000),
            temp_max_dc: self.temp_max_dc,
            full: self.full,
            end_reason: end_reason.to_string(),
            gaps: self.gaps,
        }
    }

    /// The finished record, unless it is too short to keep.
    fn close(&self, end_reason: &str) -> Option<Record> {
        let r = self.record(end_reason);
        (r.duration_s >= MIN_S).then_some(r)
    }
}

/// The cutting of readings into records.
#[derive(Debug, Default)]
pub struct Tracker {
    pub open: Option<Session>,
}

impl Tracker {
    /// One reading; the record it finished, if any.
    pub fn feed(&mut self, s: &Sample) -> Option<Record> {
        let mut done = None;
        // the grace ran out, whatever this reading says
        if let Some(x) = &self.open
            && x.off_up.is_some_and(|off| s.up - off >= GRACE_S)
        {
            done = x.close("unplugged");
            self.open = None;
        }
        match s.plugged {
            Some(true) => match &mut self.open {
                Some(x) => {
                    if x.off_up.take().is_some() {
                        // the time off the charger is not integrated
                        x.last_up = s.up;
                        x.note(s);
                    } else {
                        x.add(s);
                    }
                }
                None => self.open = Some(Session::begin(s)),
            },
            Some(false) => {
                if let Some(x) = &mut self.open {
                    x.off_up.get_or_insert(s.up);
                }
            }
            None => {}
        }
        done
    }
}

#[derive(Serialize, Deserialize)]
struct Doc<T> {
    v: u32,
    data: T,
}

fn parse<T: serde::de::DeserializeOwned>(b: &[u8]) -> Parsed<T> {
    #[derive(Deserialize)]
    struct Head {
        v: u32,
    }
    match serde_json::from_slice::<Head>(b) {
        Ok(h) if h.v > VERSION => Parsed::Newer(format!("version {}", h.v)),
        _ => match serde_json::from_slice::<Doc<T>>(b) {
            Ok(d) => Parsed::Ok(d.data),
            Err(e) => Parsed::Corrupt(e.to_string()),
        },
    }
}

/// The tracker with its two files.
pub struct Log {
    dir: PathBuf,
    pub tracker: Tracker,
    /// Oldest first.
    list: Vec<Record>,
    /// False when a file is a newer version's or could not be read: nothing is written over it.
    save_list: bool,
    save_open: bool,
    /// (boot s, SOC, unplug pending) at the last save of the open record.
    saved: Option<(i64, Option<i64>, bool)>,
}

fn load<T: serde::de::DeserializeOwned>(path: &Path, now: i64) -> (Option<T>, bool) {
    match luyaz_persist::load_at(path, parse::<T>, now.max(0) as u64) {
        Load::Ok(d) => (Some(d), true),
        Load::Missing => (None, true),
        Load::Corrupt { why, moved_to } => {
            eprintln!(
                "[charges] {}: {why}; moved to {}",
                path.display(),
                moved_to.display()
            );
            (None, true)
        }
        Load::Newer(why) => {
            eprintln!("[charges] {}: {why}, left alone", path.display());
            (None, false)
        }
        Load::Io(e) => {
            eprintln!("[charges] {}: {e}", path.display());
            (None, false)
        }
    }
}

fn store<T: Serialize>(path: &Path, data: T, tier: Tier) {
    let r = serde_json::to_vec(&Doc { v: VERSION, data })
        .map_err(std::io::Error::other)
        .and_then(|b| luyaz_persist::write(path, &b, tier));
    if let Err(e) = r {
        eprintln!("[charges] {}: {e}", path.display());
    }
}

impl Log {
    /// Reads the files; an open record left by an earlier process is closed.
    pub fn open(dir: &Path, now: i64) -> Log {
        let _ = std::fs::create_dir_all(dir);
        let (list, save_list) = load::<Vec<Record>>(&dir.join(FILE), now);
        let (left, save_open) = load::<Session>(&dir.join(OPEN_FILE), now);
        let mut log = Log {
            dir: dir.to_path_buf(),
            tracker: Tracker::default(),
            list: list.unwrap_or_default(),
            save_list,
            save_open,
            saved: None,
        };
        if let Some(x) = left {
            // already off the charger when last saved: it ended by unplugging
            let why = if x.off_up.is_some() {
                "unplugged"
            } else {
                "interrupted"
            };
            if let Some(r) = x.close(why) {
                log.push(r);
            }
            log.drop_open();
        }
        log
    }

    fn push(&mut self, r: Record) {
        // a stop between writing the list and removing the open file finds the record twice
        if self.list.iter().any(|x| x.id == r.id) {
            return;
        }
        self.list.push(r);
        let over = self.list.len().saturating_sub(KEEP);
        self.list.drain(..over);
        if self.save_list {
            store(&self.dir.join(FILE), &self.list, Tier::Durable);
        }
    }

    fn drop_open(&mut self) {
        self.saved = None;
        if self.save_open {
            let _ = std::fs::remove_file(self.dir.join(OPEN_FILE));
        }
    }

    pub fn feed(&mut self, s: &Sample) {
        let was = self.tracker.open.as_ref().map(|x| x.from_up);
        if let Some(r) = self.tracker.feed(s) {
            self.push(r);
        }
        let Some(x) = &self.tracker.open else {
            if was.is_some() {
                self.drop_open();
            }
            return;
        };
        let now = (x.soc_to, x.off_up.is_some());
        let due = was != Some(x.from_up)
            || self
                .saved
                .is_none_or(|(at, soc, off)| s.up - at >= SAVE_S || (soc, off) != now);
        if due && self.save_open {
            store(&self.dir.join(OPEN_FILE), x, Tier::Cheap);
            self.saved = Some((s.up, now.0, now.1));
        }
    }
}

/// `GET /v2/battery/charges`'s `data` (blocking: reads the two files, never writes): the finished
/// records newest first and the running one as last saved.
pub fn report(dir: &Path) -> Value {
    fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Result<Option<T>, ()> {
        match std::fs::read(p) {
            Ok(b) => match parse::<T>(&b) {
                Parsed::Ok(d) => Ok(Some(d)),
                _ => Err(()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(()),
        }
    }
    let list = read::<Vec<Record>>(&dir.join(FILE));
    let open = read::<Session>(&dir.join(OPEN_FILE));
    let readable = list.is_ok() && open.is_ok();
    let mut list = list.ok().flatten().unwrap_or_default();
    list.reverse();
    let current = open.ok().flatten().map(|x| x.record(""));
    json!({"available": true, "readable": readable, "current": current, "sessions": list})
}

static TX: std::sync::OnceLock<std::sync::mpsc::Sender<Sample>> = std::sync::OnceLock::new();

/// Start the recorder's thread (serve mode, with the long-term layer on).
pub fn start(dir: PathBuf) {
    let (tx, rx) = std::sync::mpsc::channel::<Sample>();
    if TX.set(tx).is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("charges".into())
        .spawn(move || {
            let mut log = Log::open(&dir, super::clock_now(&crate::evlog::boot_id()).wall);
            for s in rx {
                log.feed(&s);
            }
        });
}

/// After a battery block read: one sample from the hub's plug state and the battery's sysfs.
pub fn tick(hub: &crate::block::Hub) {
    let Some(tx) = TX.get() else {
        return;
    };
    let boot = crate::evlog::boot_id();
    let c = super::clock_now(&boot);
    let num = |f: &str| {
        std::fs::read_to_string(crate::state::host_path(&format!(
            "/sys/class/power_supply/battery/{f}"
        )))
        .ok()?
        .trim()
        .parse::<i64>()
        .ok()
    };
    let plugged = crate::plugin::charge_policy::hub_inputs(hub)
        .plug
        .and_then(|(connect, uv)| crate::plugin::charge::plugged_of(connect, uv));
    let _ = tx.send(Sample {
        boot,
        up: c.boottime,
        wall: c.wall_ok.then_some(c.wall),
        plugged,
        soc: num("capacity"),
        bat_ua: num("current_now"),
        bat_uv: num("voltage_now"),
        temp_dc: num("temp"),
    });
}

#[cfg(test)]
#[path = "charges_tests.rs"]
mod tests;
