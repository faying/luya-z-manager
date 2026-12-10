//! The cellular passport (playability P3, 12-05; eng review D18, D19, D23, CX2, CX11, E5, O3,
//! O5, O7): the countries the device has been in, the networks it used there and the bands it
//! saw, kept for good in one small file (`places.json` forgets a network after a year).
//!
//! One owner (D18): this module holds the only copy in memory and is the only writer of
//! [`FILE`]. Two threads feed it:
//! - [`arrive`]: the usage log, when a landing is confirmed (`usage_log::land`). Whether it is a
//!   new stamp is decided here, once, from the confirmed arrivals only (O3: a network seen near a
//!   border before the landing is confirmed does not make the country "visited"). The answer is
//!   kept with the arrival, so a replay of the same landing (power cut between this write and
//!   `landing.json`) answers the same (CX2).
//! - [`observe`]: the long-term thread on every message it folds (block or heartbeat, CX11), with
//!   the serving network, its name and the primary serving cell's band (`B3`, `n78`; SA → NR,
//!   anything else → the LTE/WCDMA band; NSA's NR leg is not it, E5/O5). Only for a country with
//!   a confirmed arrival.
//!
//! Dates are device wall times (`*_t`), written only when the clock is trusted. A first arrival
//! under an untrusted clock stays "unknown" for good (O7); "last here" moves on with any later
//! trusted reading.
//!
//! The file (D19, D23): it carries the device's mark (the first 12 hex of sha256(IMEI), never the
//! IMEI). Until the IMEI is known nothing is written. A file with another device's mark is moved
//! to `passport.json.other-device` and the passport is rebuilt from `places.json`. A restore
//! (`config-backup.sh`) writes `passport.json.incoming` and never the file itself: it is taken
//! (the old one kept as `.prev`) only when its mark is this device's, otherwise deleted.
//! Unreadable → moved aside by luyaz-persist and rebuilt; written by a newer program or not
//! readable for an I/O reason → run in memory and never written over.
//!
//! Prefill: a new (or rebuilt) passport starts from `places.json`: those countries count as
//! visited (no stamp), first date unknown, "last here" from the place's trusted `last_t`.
//! Caps: [`MAX_COUNTRIES`], [`MAX_OPS`], [`MAX_BANDS`] per network; at a cap nothing new is
//! added, nothing is dropped, `full` is set and said once in the log.

use super::places::Places;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const FILE: &str = "/data/luyaz/core/passport.json";
pub const VERSION: u32 = 1;
pub const MAX_COUNTRIES: usize = 300;
pub const MAX_OPS: usize = 500;
pub const MAX_BANDS: usize = 32;
const NAME_MAX: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Country {
    /// A confirmed arrival, or known from history: what a new stamp is decided on (O3).
    pub arrived: bool,
    /// The first confirmed arrival (`None`: from history, or the clock was not trusted then).
    pub first_t: Option<i64>,
    pub last_t: Option<i64>,
}

/// One serving network (MCC-MNC, as `places.json` keys it).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Op {
    /// ISO country code.
    pub country: String,
    /// The name the network gave last (`signal.operator`), empty when never seen.
    pub name: String,
    pub bands: BTreeSet<String>,
    pub first_t: Option<i64>,
    pub last_t: Option<i64>,
}

/// The last confirmed landing and the answer given for it (CX2).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Arrival {
    pub country: String,
    pub first: bool,
}

/// The newest stamp (a first arrival).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stamp {
    pub country: String,
    pub t: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Doc {
    pub v: u32,
    /// The device's mark: first 12 hex of sha256(IMEI); empty until the IMEI is known.
    pub dev: String,
    /// When this passport started (trusted wall), `None` while not known.
    pub since: Option<i64>,
    /// Started from `places.json` entries (their first dates are unknown).
    pub history: bool,
    /// Started again from `places.json` because the file did not read or was another device's.
    pub rebuilt: bool,
    /// A cap was reached: new countries, networks or bands are no longer added.
    pub full: bool,
    pub countries: BTreeMap<String, Country>,
    pub ops: BTreeMap<String, Op>,
    pub last_arrival: Option<Arrival>,
    pub stamp: Option<Stamp>,
}

/// The device's mark for an IMEI (`None`: not an IMEI).
pub fn mark(imei: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let imei = imei.trim();
    if imei.len() < 14 || imei.len() > 17 || !imei.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h = Sha256::digest(imei.as_bytes());
    Some(h.iter().take(6).map(|b| format!("{b:02x}")).collect())
}

/// The ISO country of a `MCC-MNC` key.
pub fn country_of_net(net: &str) -> Option<&'static str> {
    let mcc: u16 = net.split('-').next()?.trim().parse().ok()?;
    luyaz_api::netinfo::mcc_iso(mcc)
}

fn later(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

fn day(t: Option<i64>) -> Option<i64> {
    t.map(|v| v.div_euclid(86_400))
}

/// The first trusted time in the guard's ledger (its `hour` lines' `tt`): where `places.json`'s
/// history starts on a device that had the guard (9-28 on the main device).
pub fn ledger_start(ledger: &Path) -> Option<i64> {
    let first = crate::scorecard::replay::segments(ledger)
        .into_iter()
        .next()?;
    let text = std::fs::read_to_string(first).ok()?;
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|e| e["tt"].as_i64().filter(|t| *t > 0))
}

/// A new passport from what `places.json` knows (no stamps, first dates unknown). `since` is the
/// earliest trusted time known: the ledger's start, a place's "last here", or now.
pub fn prefill(places: &Places, now: Option<i64>, rebuilt: bool, ledger: Option<i64>) -> Doc {
    prefill_capped(places, now, rebuilt, ledger, MAX_COUNTRIES)
}

/// [`prefill`] with the country cap given (tests: there are fewer real MCC countries than the cap).
/// At the cap a new country is skipped, not the rest: operators of countries already in still go in.
pub(crate) fn prefill_capped(
    places: &Places,
    now: Option<i64>,
    rebuilt: bool,
    ledger: Option<i64>,
    max_countries: usize,
) -> Doc {
    let earliest = places
        .places
        .values()
        .filter_map(|p| p.last_t)
        .chain(now)
        .chain(ledger)
        .min();
    let mut d = Doc {
        v: VERSION,
        since: earliest,
        rebuilt,
        ..Doc::default()
    };
    for (net, p) in &places.places {
        let Some(iso) = country_of_net(net) else {
            continue;
        };
        if d.ops.len() >= MAX_OPS {
            d.full = true;
            break;
        }
        if !d.countries.contains_key(iso) && d.countries.len() >= max_countries {
            d.full = true;
            continue;
        }
        let c = d.countries.entry(iso.to_owned()).or_default();
        c.arrived = true;
        c.last_t = later(c.last_t, p.last_t);
        d.ops.insert(
            net.clone(),
            Op {
                country: iso.to_owned(),
                last_t: p.last_t,
                ..Op::default()
            },
        );
    }
    d.history = !d.countries.is_empty();
    d
}

fn parse(b: &[u8]) -> luyaz_persist::Parsed<Doc> {
    use luyaz_persist::Parsed;
    let v: Value = match serde_json::from_slice(b) {
        Ok(v) => v,
        Err(e) => return Parsed::Corrupt(format!("not JSON ({e})")),
    };
    let ver = v["v"].as_u64().unwrap_or(0);
    if ver > u64::from(VERSION) {
        return Parsed::Newer(format!("version {ver}, this program knows {VERSION}"));
    }
    match serde_json::from_value::<Doc>(v) {
        Ok(d) => Parsed::Ok(d),
        Err(e) => Parsed::Corrupt(format!("not a passport ({e})")),
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// The passport and its file (the module's functions use the device one).
pub struct Passport {
    path: PathBuf,
    places_dir: PathBuf,
    ledger: Option<PathBuf>,
    doc: Doc,
    loaded: bool,
    may_save: bool,
    verified: bool,
    dirty: bool,
    err: Option<String>,
    /// After a failed write, the next try waits until then (a change that matters, a stamp,
    /// tries at once).
    retry_at: i64,
}

impl Passport {
    pub fn new(path: PathBuf, places_dir: PathBuf) -> Passport {
        Passport {
            path,
            places_dir,
            ledger: None,
            doc: Doc::default(),
            loaded: false,
            may_save: false,
            verified: false,
            dirty: false,
            err: None,
            retry_at: 0,
        }
    }

    /// Where `places.json`'s history came from (for [`Doc::since`]).
    pub fn with_ledger(mut self, ledger: PathBuf) -> Passport {
        self.ledger = Some(ledger);
        self
    }

    #[cfg(test)]
    pub fn doc(&self) -> &Doc {
        &self.doc
    }

    fn fresh(&mut self, t: Option<i64>, rebuilt: bool) {
        let places = Places::load(&self.places_dir);
        let dev = std::mem::take(&mut self.doc.dev);
        let start = self.ledger.as_deref().and_then(ledger_start);
        self.doc = prefill(&places, t, rebuilt, start);
        // a rebuilt doc is this device's only once the mark is checked again
        if !rebuilt {
            self.doc.dev = dev;
        }
        self.dirty = true;
    }

    fn load(&mut self, t: i64, clock_ok: bool) {
        use luyaz_persist::Load;
        self.loaded = true;
        let now = clock_ok.then_some(t);
        match luyaz_persist::load_at(&self.path, parse, t.max(0) as u64) {
            Load::Ok(d) => {
                self.doc = d;
                self.may_save = true;
            }
            Load::Missing => {
                self.fresh(now, false);
                self.may_save = true;
            }
            Load::Corrupt { why, moved_to } => {
                eprintln!(
                    "[passport] passport.json is {why}: moved to {}; rebuilt from places.json",
                    moved_to.display()
                );
                self.fresh(now, true);
                self.may_save = true;
            }
            Load::Newer(why) => {
                eprintln!("[passport] passport.json is {why}: left alone, kept in memory only");
                self.fresh(now, false);
                self.may_save = false;
            }
            Load::Io(e) => {
                eprintln!("[passport] passport.json: {e}; kept in memory only this run");
                self.fresh(now, false);
                self.may_save = false;
            }
        }
    }

    /// A restore's `passport.json.incoming` (D23): taken when it is this device's.
    fn take_incoming(&mut self, dev: &str) {
        let inc = sibling(&self.path, ".incoming");
        let Ok(bytes) = std::fs::read(&inc) else {
            return;
        };
        match parse(&bytes) {
            luyaz_persist::Parsed::Ok(d) if d.dev == dev => {
                if self.path.exists()
                    && let Err(e) = std::fs::rename(&self.path, sibling(&self.path, ".prev"))
                {
                    eprintln!(
                        "[passport] restore: keeping the current file ({e}); tried again next start"
                    );
                    return;
                }
                if let Err(e) = std::fs::rename(&inc, &self.path) {
                    eprintln!("[passport] restore: {e}");
                    return;
                }
                eprintln!(
                    "[passport] restored from a backup of this device (old file kept as .prev)"
                );
                self.doc = d;
                self.may_save = true;
                self.dirty = false;
            }
            _ => {
                let _ = std::fs::remove_file(&inc);
                eprintln!(
                    "[passport] restore: the backup's passport is another device's or unreadable: dropped"
                );
            }
        }
    }

    /// Load on first use; once the device's mark is known, check the file is this device's.
    fn ensure(&mut self, dev: Option<&str>, t: i64, clock_ok: bool) {
        if !self.loaded {
            self.load(t, clock_ok);
        }
        if self.verified {
            return;
        }
        let Some(dev) = dev else {
            return;
        };
        self.take_incoming(dev);
        if !self.doc.dev.is_empty() && self.doc.dev != dev {
            let aside = sibling(&self.path, ".other-device");
            match std::fs::rename(&self.path, &aside) {
                Ok(()) => eprintln!(
                    "[passport] passport.json is another device's: moved to {}; rebuilt from places.json",
                    aside.display()
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    eprintln!(
                        "[passport] passport.json is another device's and stays ({e}); kept in memory only"
                    );
                    self.may_save = false;
                }
            }
            self.fresh(clock_ok.then_some(t), true);
        }
        if self.doc.dev.is_empty() {
            self.doc.dev = dev.to_owned();
            self.dirty = true;
        }
        self.verified = true;
    }

    fn cap(&mut self, what: &str) {
        if !self.doc.full {
            self.doc.full = true;
            self.dirty = true;
            eprintln!("[passport] {what}: at the cap, nothing new is added");
        }
    }

    /// Write when something changed: `now` true tries even right after a failure.
    fn save_at(&mut self, t: i64, now: bool) {
        if !self.dirty || !self.verified || !self.may_save {
            return;
        }
        if self.err.is_some() && !now && t < self.retry_at {
            return;
        }
        let bytes = match serde_json::to_vec(&self.doc) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("[passport] {e}");
                return;
            }
        };
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match luyaz_persist::write(&self.path, &bytes, luyaz_persist::Tier::Durable) {
            Ok(()) => {
                self.dirty = false;
                self.err = None;
            }
            Err(e) => {
                let m = e.to_string();
                if self.err.as_deref() != Some(m.as_str()) {
                    eprintln!("[passport] writing passport.json: {m}; kept in memory, tried again");
                }
                self.err = Some(m);
                self.retry_at = t + 300;
            }
        }
    }

    /// A confirmed arrival in `iso` at `t`. `landing`: a landing (`from` set) rather than the
    /// first record at install, which is never a stamp. Returns whether it is a new stamp.
    pub fn arrive(
        &mut self,
        dev: Option<&str>,
        iso: &str,
        t: i64,
        clock_ok: bool,
        landing: bool,
    ) -> bool {
        self.ensure(dev, t, clock_ok);
        let tt = clock_ok.then_some(t);
        if landing
            && let Some(a) = &self.doc.last_arrival
            && a.country == iso
        {
            // the same landing again (a restart before landing.json was saved): same answer
            return a.first;
        }
        let known = self.doc.countries.get(iso).is_some_and(|c| c.arrived);
        if !self.doc.countries.contains_key(iso) && self.doc.countries.len() >= MAX_COUNTRIES {
            self.cap("countries");
            self.save_at(t, true);
            return false;
        }
        let first = landing && !known;
        let c = self.doc.countries.entry(iso.to_owned()).or_default();
        if !c.arrived {
            c.arrived = true;
            c.first_t = tt;
        }
        c.last_t = later(c.last_t, tt);
        if landing {
            self.doc.last_arrival = Some(Arrival {
                country: iso.to_owned(),
                first,
            });
            if first {
                self.doc.stamp = Some(Stamp {
                    country: iso.to_owned(),
                    t: tt,
                });
                eprintln!("[passport] new stamp: {iso}");
            }
        }
        if clock_ok && self.doc.since.is_none() {
            self.doc.since = Some(t);
        }
        self.dirty = true;
        self.save_at(t, true);
        first
    }

    /// The device is on `net` (MCC-MNC) now, named `name`, primary serving band `band`.
    pub fn observe(
        &mut self,
        dev: Option<&str>,
        net: &str,
        name: Option<&str>,
        band: Option<&str>,
        t: i64,
        clock_ok: bool,
    ) {
        self.ensure(dev, t, clock_ok);
        let tt = clock_ok.then_some(t);
        if clock_ok && self.doc.since.is_none() {
            self.doc.since = Some(t);
            self.dirty = true;
        }
        let Some(iso) = country_of_net(net) else {
            self.save_at(t, false);
            return;
        };
        let Some(c) = self.doc.countries.get_mut(iso) else {
            self.save_at(t, false);
            return;
        };
        if !c.arrived {
            self.save_at(t, false);
            return;
        }
        if clock_ok {
            if day(c.last_t) != day(tt) {
                self.dirty = true;
            }
            c.last_t = later(c.last_t, tt);
        }
        if !self.doc.ops.contains_key(net) {
            if self.doc.ops.len() >= MAX_OPS {
                self.cap("networks");
            } else {
                self.doc.ops.insert(
                    net.to_owned(),
                    Op {
                        country: iso.to_owned(),
                        first_t: tt,
                        ..Op::default()
                    },
                );
                self.dirty = true;
            }
        }
        let mut band_full = false;
        if let Some(o) = self.doc.ops.get_mut(net) {
            if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
                let n: String = n.chars().take(NAME_MAX).collect();
                if o.name != n {
                    o.name = n;
                    self.dirty = true;
                }
            }
            if let Some(b) = band
                && !o.bands.contains(b)
            {
                if o.bands.len() >= MAX_BANDS {
                    band_full = true;
                } else {
                    o.bands.insert(b.to_owned());
                    self.dirty = true;
                }
            }
            if clock_ok {
                if day(o.last_t) != day(tt) {
                    self.dirty = true;
                }
                o.last_t = later(o.last_t, tt);
            }
        }
        if band_full {
            self.cap("bands");
        }
        self.save_at(t, false);
    }

    /// `GET /v2/passport`: the visited countries, newest "last here" first, each with its
    /// networks; seconds and drops come from `places.json` (counted since its records start).
    pub fn read(&mut self, dev: Option<&str>, places: &Places, t: i64, clock_ok: bool) -> Value {
        self.ensure(dev, t, clock_ok);
        self.save_at(t, false);
        let d = &self.doc;
        let band_key = |b: &String| {
            let n: u32 = b.get(1..).and_then(|x| x.parse().ok()).unwrap_or(0);
            (b.starts_with('n'), n)
        };
        let mut countries: Vec<(&String, &Country)> =
            d.countries.iter().filter(|(_, c)| c.arrived).collect();
        countries.sort_by(|a, b| b.1.last_t.cmp(&a.1.last_t).then(a.0.cmp(b.0)));
        let list: Vec<Value> = countries
            .into_iter()
            .map(|(iso, c)| {
                let mut ops: Vec<(&String, &Op)> =
                    d.ops.iter().filter(|(_, o)| &o.country == iso).collect();
                ops.sort_by(|a, b| b.1.last_t.cmp(&a.1.last_t).then(a.0.cmp(b.0)));
                let ops: Vec<Value> = ops
                    .into_iter()
                    .map(|(net, o)| {
                        let (secs, drops) = places.places.get(net).map_or((0, 0), |p| {
                            p.prefs
                                .values()
                                .fold((0i64, 0u32), |(s, n), x| (s + x.secs, n + x.drops))
                        });
                        let mut bands: Vec<&String> = o.bands.iter().collect();
                        bands.sort_by_key(|b| band_key(b));
                        json!({"net": net, "name": o.name, "bands": bands,
                            "first_t": o.first_t, "last_t": o.last_t,
                            "secs": secs, "drops": drops})
                    })
                    .collect();
                json!({"country": iso, "first_t": c.first_t, "last_t": c.last_t, "ops": ops})
            })
            .collect();
        json!({
            "since": d.since,
            "history": d.history,
            "rebuilt": d.rebuilt,
            "full": d.full,
            // false: kept in memory only (IMEI not read yet, a newer or unreadable file, a write
            // that failed)
            "stored": self.verified && self.may_save && !self.dirty,
            "stamp": d.stamp,
            "countries": list,
        })
    }
}

// ---- the device's passport ----

static DEVICE: Mutex<Option<String>> = Mutex::new(None);
static PASSPORT: Mutex<Option<Passport>> = Mutex::new(None);

/// The IMEI from a collection round (no I/O here: the check runs on the next use).
pub fn set_imei(imei: &str) {
    let Some(m) = mark(imei) else {
        return;
    };
    let mut g = DEVICE.lock().unwrap_or_else(|e| e.into_inner());
    if g.as_deref() != Some(m.as_str()) {
        *g = Some(m);
    }
}

fn with<R>(f: impl FnOnce(&mut Passport, Option<&str>) -> R) -> R {
    let dev = DEVICE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut g = PASSPORT.lock().unwrap_or_else(|e| e.into_inner());
    let p = g.get_or_insert_with(|| {
        Passport::new(
            PathBuf::from(crate::state::host_path(FILE)),
            PathBuf::from(crate::state::host_path(super::DIR)),
        )
        .with_ledger(PathBuf::from(crate::state::host_path(
            super::places::LEDGER,
        )))
    });
    f(p, dev.as_deref())
}

/// The device's mark as last offered (tests: the collection round's IMEI reaches here).
#[cfg(test)]
pub fn device_mark() -> Option<String> {
    DEVICE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// See [`Passport::arrive`].
pub fn arrive(iso: &str, t: i64, clock_ok: bool, landing: bool) -> bool {
    with(|p, dev| p.arrive(dev, iso, t, clock_ok, landing))
}

/// See [`Passport::observe`].
pub fn observe(net: &str, name: Option<&str>, band: Option<&str>, t: i64, clock_ok: bool) {
    with(|p, dev| p.observe(dev, net, name, band, t, clock_ok));
}

/// See [`Passport::read`].
pub fn read() -> Value {
    let places = Places::load(Path::new(&crate::state::host_path(super::DIR)));
    let t = crate::qmi_nas::now() as i64;
    let ok = crate::dsds_log::clock_ok(t);
    with(|p, dev| p.read(dev, &places, t, ok))
}

#[cfg(test)]
#[path = "tests_passport.rs"]
mod tests;
