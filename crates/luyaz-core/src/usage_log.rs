//! Per-day, per-card data usage (E3 travel assistant; docs/designs/travel-assist.md §4).
//!
//! The firmware keeps one counter set for the data connection and does not split it by card
//! (`get_wwandst` ignores `subid`: both slots read the same numbers, u60g 10-21). So we split it
//! ourselves: every [`EVERY`] the session counters of the snapshot (`traffic.rx_bytes/tx_bytes/
//! session_time` = `get_wwandst type 1`, read each round anyway) are diffed against the last
//! reading, and the delta goes to the card that is the data card now (`sim.iccid`). A card is
//! keyed by the first 16 hex of sha256(ICCID), as `verified.rs`; the number itself is never
//! written, only its last 4 digits for display.
//!
//! - Session counters going down (or `session_time` going down): a new session, the delta is
//!   the new reading itself (it counted from zero).
//! - A card change inside one interval: the whole delta goes to the card seen at the end.
//! - Days are device dates (`dsds_log::date`), gated on the sentinel's clock evidence.
//!
//! Files in [`DIR`]: `today.json` (the open day + the baseline, rewritten at most every
//! [`SAVE_EVERY`] and at a day change) and `days.jsonl` (one closed line per day per card,
//! appended at a day change, older than [`KEEP_DAYS`] dropped then). A core restart picks the
//! baseline up from `today.json`, so the traffic in between is not lost.
//!
//! Landing (§5, the travel card): `landing.json` in the same dir keeps the serving country
//! (`net.serving_mcc`) of the last arrival, its time and the bytes used since (all cards). A new
//! country seen [`LAND_AFTER`] rounds in a row starts a new record with the old one's country as
//! `from`; the very first record has no `from` (installing at home is not a landing).
//! The country check does not need traffic counters or a trusted clock (a round without them
//! still counts; only its bytes do not); a round with no country, or with no new collection since
//! the last one (the same old data read again, D24), breaks the run. A landing asks the passport
//! (`longterm::passport`) whether it is a first visit and keeps the answer as `first`.
//!
//! Counters that did not read (`traffic_ok` false: the firmware call failed and the snapshot has
//! zeros) are no reading at all: the baseline stays, so the next good reading is not counted from
//! zero (D28: 100 MB, a failed read, 110 MB → 10 MB).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, Once};
use std::time::Duration;

pub const DIR: &str = "/data/luyaz/core/usage";
pub const EVERY: Duration = Duration::from_secs(60);
pub const SAVE_EVERY: i64 = 3600;
pub const KEEP_DAYS: i64 = 400;
/// Rounds in a row in the new country before it counts (a border cell flicker is not a landing).
pub const LAND_AFTER: u32 = 3;

/// The last landing (`landing.json`, `GET /v2/usage/landing`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Landing {
    /// Serving MCC now (0: no record yet).
    pub mcc: i64,
    /// The country before (`None`: the first record, not a landing).
    #[serde(default)]
    pub from: Option<i64>,
    /// Device time of the landing.
    pub at: i64,
    pub rx: u64,
    pub tx: u64,
    /// The landing's country was never visited before (the passport's answer, 12-05; absent in
    /// files written before it = false).
    #[serde(default)]
    pub first: bool,
    /// A different country seen this many rounds in a row (not saved).
    #[serde(skip)]
    pub seen: Option<(i64, u32)>,
}

/// The serving MCC (`signal.serving_mcc`; the old `net` block has only the raw `mcc`, used when
/// it names a country). `None`: not registered or unknown.
pub fn serving_mcc(fields: &serde_json::Map<String, Value>) -> Option<i64> {
    let known = |m: &i64| {
        u16::try_from(*m)
            .ok()
            .and_then(luyaz_api::netinfo::mcc_iso)
            .is_some()
    };
    fields
        .get("signal")
        .and_then(|n| n["serving_mcc"].as_i64())
        .or_else(|| fields.get("net").and_then(|n| n["mcc"].as_i64()))
        .filter(known)
}

/// One country (310–316 are all the US, 440/441 Japan, …).
fn same_country(a: i64, b: i64) -> bool {
    let iso = |m: i64| u16::try_from(m).ok().and_then(luyaz_api::netinfo::mcc_iso);
    a == b || iso(a).is_some_and(|x| iso(b) == Some(x))
}

/// Fold one round into the landing record: the bytes of this round (`rx`, `tx`) count towards
/// the record in force; a new country confirmed [`LAND_AFTER`] times starts a new one at `t`.
/// Returns true when the record changed in a way worth saving now (a new landing).
pub fn land(l: &mut Landing, mcc: Option<i64>, t: i64, rx: u64, tx: u64) -> bool {
    if l.mcc != 0 {
        l.rx += rx;
        l.tx += tx;
    }
    let Some(m) = mcc else {
        // no country this round (not registered, an unknown code, no new data): the run is broken
        l.seen = None;
        return false;
    };
    if l.mcc == 0 {
        *l = Landing {
            mcc: m,
            from: None,
            at: t,
            ..Landing::default()
        };
        return true;
    }
    if same_country(m, l.mcc) {
        l.seen = None;
        return false;
    }
    let n = match l.seen {
        Some((s, n)) if same_country(s, m) => n + 1,
        _ => 1,
    };
    if n < LAND_AFTER {
        l.seen = Some((m, n));
        return false;
    }
    *l = Landing {
        mcc: m,
        from: Some(l.mcc),
        at: t,
        ..Landing::default()
    };
    true
}

fn country(mcc: i64) -> Option<&'static str> {
    u16::try_from(mcc).ok().and_then(luyaz_api::netinfo::mcc_iso)
}

/// One round of the landing check: the country (only from a new collection, `fresh`), this
/// round's bytes, and on a new record the passport's answer (`arrive(iso, landing)`: `landing`
/// false for the very first record) kept as `first`. Returns true on a new record.
pub fn round(
    l: &mut Landing,
    fields: &serde_json::Map<String, Value>,
    fresh: bool,
    t: i64,
    rx: u64,
    tx: u64,
    arrive: &mut dyn FnMut(&str, bool) -> bool,
) -> bool {
    let mcc = if fresh { serving_mcc(fields) } else { None };
    if !land(l, mcc, t, rx, tx) {
        return false;
    }
    if let Some(iso) = country(l.mcc) {
        l.first = arrive(iso, l.from.is_some()) && l.from.is_some();
    }
    true
}

/// The landing side of one `run()` round: the reading (none without counters or a trusted
/// clock), its bytes since `base`, and [`round`] with `fresh` = a new collection since the last
/// one. The country check goes on either way (D21). Returns (new record, the reading).
pub fn tick(
    l: &mut Landing,
    o: &Offered,
    last_seq: &mut u64,
    t: i64,
    clock: bool,
    base: Option<&Base>,
    arrive: &mut dyn FnMut(&str, bool) -> bool,
) -> (bool, Option<Reading>) {
    let r = o.reading(t, clock);
    let (rx, tx) = match (&r, base) {
        (Some(r), Some(b)) => delta(b, r),
        _ => (0, 0),
    };
    let fresh = o.seq != *last_seq;
    *last_seq = o.seq;
    (round(l, &o.fields, fresh, t, rx, tx, arrive), r)
}

/// One reading taken from the snapshot's fields.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub t: i64,
    pub rx: u64,
    pub tx: u64,
    pub session: u64,
    /// `None` when no ICCID is known (no SIM, SIM not ready).
    pub card: Option<Card>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub tail: String,
    pub op: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bytes {
    pub tail: String,
    pub op: String,
    pub rx: u64,
    pub tx: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Base {
    pub rx: u64,
    pub tx: u64,
    pub session: u64,
}

/// The open day: what `today.json` holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Today {
    pub day: String,
    pub cards: BTreeMap<String, Bytes>,
    #[serde(default)]
    pub base: Option<Base>,
}

pub fn card_id(iccid: &str) -> String {
    let h = Sha256::digest(iccid.as_bytes());
    h.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The reading in `fields`, `None` when the traffic counters are missing.
pub fn reading(fields: &serde_json::Map<String, Value>, t: i64) -> Option<Reading> {
    let tr = fields.get("traffic")?;
    let n = |k: &str| tr[k].as_i64().filter(|v| *v >= 0).map(|v| v as u64);
    let (rx, tx, session) = (
        n("rx_bytes")?,
        n("tx_bytes")?,
        n("session_time").unwrap_or(0),
    );
    let iccid = fields
        .get("sim")
        .and_then(|s| s["iccid"].as_str())
        .unwrap_or("")
        .trim();
    let card = (!iccid.is_empty()).then(|| Card {
        id: card_id(iccid),
        tail: iccid
            .chars()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect(),
        op: fields
            .get("net")
            .and_then(|n| n["operator"].as_str())
            .unwrap_or("")
            .to_owned(),
    });
    Some(Reading {
        t,
        rx,
        tx,
        session,
        card,
    })
}

/// Bytes since `base` (a new session when anything went down).
pub fn delta(base: &Base, r: &Reading) -> (u64, u64) {
    if r.rx < base.rx || r.tx < base.tx || r.session < base.session {
        (r.rx, r.tx)
    } else {
        (r.rx - base.rx, r.tx - base.tx)
    }
}

/// Fold one reading into the open day. Returns the closed day when the date moved on (its
/// cards are the lines for `days.jsonl`). The delta of the interval that crosses midnight goes
/// to the new day.
pub fn step(today: &mut Today, r: &Reading, day: &str) -> Option<Today> {
    // The zone moved west (12-17: +8 -> -6, the wall back 14 h): the date may go back a day. The
    // open day then stays open until the date catches up, so no day is closed twice (a second
    // `days.jsonl` block for it, and a closed block the open day hides in the read).
    let went_back = today.day.as_str() > day
        && today.day.as_str() <= crate::dsds_log::date(r.t + 2 * 86_400).as_str();
    let closed = if today.day != day && !went_back {
        let base = today.base.take();
        let old = std::mem::replace(
            today,
            Today {
                day: day.to_owned(),
                cards: BTreeMap::new(),
                base,
            },
        );
        (!old.day.is_empty() && !old.cards.is_empty()).then_some(old)
    } else {
        None
    };
    if let (Some(base), Some(card)) = (&today.base, &r.card) {
        let (rx, tx) = delta(base, r);
        if rx > 0 || tx > 0 {
            let e = today.cards.entry(card.id.clone()).or_default();
            e.rx += rx;
            e.tx += tx;
            e.tail.clone_from(&card.tail);
            if !card.op.is_empty() {
                e.op.clone_from(&card.op);
            }
        }
    }
    today.base = Some(Base {
        rx: r.rx,
        tx: r.tx,
        session: r.session,
    });
    closed
}

/// The `days.jsonl` lines of a closed day.
pub fn lines(d: &Today) -> Vec<Value> {
    d.cards
        .iter()
        .map(|(id, b)| json!({"day": d.day, "card": id, "tail": b.tail, "op": b.op, "rx": b.rx, "tx": b.tx}))
        .collect()
}

/// `days.jsonl` text without the lines older than [`KEEP_DAYS`] at `t`.
pub fn pruned(text: &str, t: i64) -> String {
    let oldest = crate::dsds_log::date(t - (KEEP_DAYS - 1) * 86_400);
    text.lines()
        .filter(|l| {
            serde_json::from_str::<Value>(l)
                .ok()
                .and_then(|v| v["day"].as_str().map(|d| d >= oldest.as_str()))
                .unwrap_or(false)
        })
        .map(|l| format!("{l}\n"))
        .collect()
}

// ---- IO ----

static START: Once = Once::new();

/// The latest collection round's `key` block (`signal`, `sim`, ...); `None` before the first round.
/// Free: no device read, just the copy kept here.
pub fn latest(key: &str) -> Option<Value> {
    LATEST.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.fields.get(key).cloned()
}

/// One collection round as the thread sees it.
#[derive(Clone, Debug, Default)]
pub struct Offered {
    /// Counts the rounds: the same number twice is the same old data (D24).
    pub seq: u64,
    pub fields: serde_json::Map<String, Value>,
    /// The traffic counters read this round (false: the snapshot's zeros are not a reading).
    pub traffic_ok: bool,
}

impl Offered {
    /// This round's reading: none when the counters did not read (D28) or the clock is not
    /// trusted (days are device dates).
    pub fn reading(&self, t: i64, clock_ok: bool) -> Option<Reading> {
        if clock_ok && self.traffic_ok {
            reading(&self.fields, t)
        } else {
            None
        }
    }
}

static LATEST: Mutex<Option<Offered>> = Mutex::new(None);

/// Called from each collection round with the snapshot's fields and whether the traffic counters
/// read; starts the thread once.
pub fn offer(fields: &serde_json::Map<String, Value>, traffic_ok: bool) {
    let keep: serde_json::Map<String, Value> = ["traffic", "sim", "net", "signal"]
        .iter()
        .filter_map(|k| fields.get(*k).map(|v| ((*k).to_owned(), v.clone())))
        .collect();
    if let Some(imei) = fields
        .get("system")
        .and_then(|s| s["imei"].as_str())
        .filter(|s| !s.is_empty())
    {
        crate::longterm::passport::set_imei(imei);
    }
    {
        let mut g = LATEST.lock().unwrap_or_else(|e| e.into_inner());
        let seq = g.as_ref().map_or(0, |o| o.seq) + 1;
        *g = Some(Offered {
            seq,
            fields: keep,
            traffic_ok,
        });
    }
    if cfg!(not(test)) {
        START.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("usage-log".into())
                .spawn(|| run(Path::new(DIR)));
        });
    }
}

fn load(dir: &Path) -> Today {
    match std::fs::read_to_string(dir.join("today.json")) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => Default::default(),
    }
}

fn save(dir: &Path, today: &Today) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join("today.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(today).unwrap_or_default())?;
    std::fs::rename(tmp, dir.join("today.json"))
}

/// Append a closed day to `days.jsonl` (kept 400 days). The file is the only copy of that
/// history, so a read that fails is never taken for "empty": missing → start it; bytes that are
/// not UTF-8 → moved aside to `days.jsonl.corrupt-<t>` and started again (said in the log); any
/// other error → nothing written, the caller keeps the day and tries again (11-12: before, one
/// failed read rewrote the file with today's lines only).
fn close(dir: &Path, d: &Today, t: i64) -> std::io::Result<()> {
    use luyaz_persist::{Load, Parsed};
    let p = dir.join("days.jsonl");
    let old = match luyaz_persist::load_at(
        &p,
        |b| match std::str::from_utf8(b) {
            Ok(text) => Parsed::Ok(text.to_owned()),
            Err(e) => Parsed::Corrupt(format!("not text ({e})")),
        },
        t.max(0) as u64,
    ) {
        Load::Ok(text) => text,
        Load::Missing => String::new(),
        Load::Corrupt { why, moved_to } => {
            eprintln!("[usage] days.jsonl is {why}: moved to {}", moved_to.display());
            String::new()
        }
        // a later format is not one of ours yet; nothing to do but leave it
        Load::Newer(why) => return Err(std::io::Error::other(why)),
        Load::Io(e) => return Err(e),
    };
    let mut text = pruned(&old, t);
    for l in lines(d) {
        text.push_str(&format!("{l}\n"));
    }
    // 400 days of history, written once a day: worth the fsync (P-6)
    std::fs::create_dir_all(dir)?;
    luyaz_persist::write(&p, text.as_bytes(), luyaz_persist::Tier::Durable)
}

fn run(dir: &Path) {
    let mut today = load(dir);
    let mut saved = 0i64;
    let mut landing = load_landing(dir);
    let mut landing_saved = 0i64;
    let mut last_seq = 0u64;
    // the country of the record in force counts as visited (an install before the passport,
    // or a power cut before the first record's arrival was written); never a stamp
    if let Some(iso) = country(landing.mcc) {
        let t = crate::qmi_nas::now() as i64;
        crate::longterm::passport::arrive(iso, t, crate::dsds_log::clock_ok(t), false);
    }
    // closed days not in days.jsonl yet (a write that failed); a few at most, kept in memory
    let mut unclosed: Vec<Today> = Vec::new();
    loop {
        std::thread::sleep(EVERY);
        let offered = LATEST.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let fields = offered.as_ref().map(|o| &o.fields);
        let t = crate::qmi_nas::now() as i64;
        // R18-P2-01: the stock-anomaly checks ride this tick instead of a poller of their own
        crate::stock_anomaly::tick(fields, t);
        let Some(o) = offered.as_ref() else {
            continue;
        };
        let clock = crate::dsds_log::clock_ok(t);
        let (landed, r) = tick(
            &mut landing,
            o,
            &mut last_seq,
            t,
            clock,
            today.base.as_ref(),
            &mut |iso, landing| crate::longterm::passport::arrive(iso, t, clock, landing),
        );
        if (landed || t - landing_saved >= SAVE_EVERY) && save_landing(dir, &landing).is_ok() {
            landing_saved = t;
        }
        *LANDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(landing.clone());
        let Some(r) = r else {
            continue;
        };
        let day = crate::dsds_log::date(t);
        let closed = step(&mut today, &r, &day);
        if let Some(d) = closed.clone() {
            unclosed.push(d);
        }
        while let Some(d) = unclosed.first() {
            match close(dir, d, t) {
                Ok(()) => {
                    unclosed.remove(0);
                }
                Err(e) => {
                    eprintln!("[usage] closing {}: {e}; tried again next round", d.day);
                    break;
                }
            }
        }
        if (closed.is_some() || t - saved >= SAVE_EVERY || saved == 0) && save(dir, &today).is_ok()
        {
            saved = t;
        }
        *TODAY.lock().unwrap_or_else(|e| e.into_inner()) = Some(today.clone());
    }
}

static TODAY: Mutex<Option<Today>> = Mutex::new(None);
static LANDING: Mutex<Option<Landing>> = Mutex::new(None);

fn load_landing(dir: &Path) -> Landing {
    match std::fs::read_to_string(dir.join("landing.json")) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => Default::default(),
    }
}

fn save_landing(dir: &Path, l: &Landing) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join("landing.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(l).unwrap_or_default())?;
    std::fs::rename(tmp, dir.join("landing.json"))
}

/// `GET /v2/usage/landing`: `{mcc, from, at, rx, tx, first}` (from memory, or `landing.json` before
/// the first round), `null` before any record.
pub fn landing(dir: &Path) -> Value {
    let l = LANDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| load_landing(dir));
    if l.mcc == 0 {
        return Value::Null;
    }
    json!({"mcc": l.mcc, "from": l.from, "at": l.at, "rx": l.rx, "tx": l.tx, "first": l.first})
}

// ---- the read side (`GET /v2/usage/days`) ----

/// `{days: [{day, cards: [{card, tail, op, rx, tx}]}]}`, newest first, the open day included
/// (from memory, or `today.json` before the first round), at most `n` (1..=[`KEEP_DAYS`]) days.
pub fn days(dir: &Path, n: i64) -> Value {
    let n = n.clamp(1, KEEP_DAYS) as usize;
    let today = TODAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| load(dir));
    let mut by_day: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for l in std::fs::read_to_string(dir.join("days.jsonl"))
        .unwrap_or_default()
        .lines()
    {
        if let Ok(v) = serde_json::from_str::<Value>(l)
            && let Some(d) = v["day"].as_str()
        {
            let d = d.to_owned();
            let mut c = v;
            if let Some(o) = c.as_object_mut() {
                o.remove("day");
            }
            by_day.entry(d).or_default().push(c);
        }
    }
    if !today.day.is_empty() {
        let mut open = lines(&today);
        for c in &mut open {
            if let Some(o) = c.as_object_mut() {
                o.remove("day");
            }
        }
        by_day.insert(today.day.clone(), open);
    }
    let out: Vec<Value> = by_day
        .into_iter()
        .rev()
        .take(n)
        .map(|(day, cards)| json!({"day": day, "cards": cards}))
        .collect();
    json!({"days": out})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(t: i64, rx: u64, tx: u64, session: u64, card: Option<&str>) -> Reading {
        Reading {
            t,
            rx,
            tx,
            session,
            card: card.map(|c| Card {
                id: c.into(),
                tail: format!("{c}-t"),
                op: "OP".into(),
            }),
        }
    }

    #[test]
    fn reading_from_fields() {
        let f = json!({
            "traffic": {"rx_bytes": 100, "tx_bytes": 20, "session_time": 5},
            "sim": {"iccid": "8986001234567890123"},
            "net": {"operator": "CUCC"},
        });
        let x = reading(f.as_object().unwrap(), 9).unwrap();
        assert_eq!((x.rx, x.tx, x.session), (100, 20, 5));
        let c = x.card.unwrap();
        assert_eq!(
            (c.tail.as_str(), c.op.as_str(), c.id.len()),
            ("0123", "CUCC", 16)
        );
        assert_eq!(c.id, card_id("8986001234567890123"));
        let none = json!({"traffic": {"rx_bytes": 1, "tx_bytes": 1}, "sim": {"iccid": ""}});
        assert!(
            reading(none.as_object().unwrap(), 9)
                .unwrap()
                .card
                .is_none()
        );
        assert!(reading(json!({}).as_object().unwrap(), 9).is_none());
    }

    #[test]
    fn first_reading_is_only_a_baseline() {
        let mut d = Today::default();
        assert!(step(&mut d, &r(0, 500, 50, 10, Some("a")), "2026-10-21").is_none());
        assert!(d.cards.is_empty());
        step(&mut d, &r(60, 800, 70, 70, Some("a")), "2026-10-21");
        assert_eq!((d.cards["a"].rx, d.cards["a"].tx), (300, 20));
    }

    #[test]
    fn new_session_counts_from_zero() {
        let mut d = Today::default();
        step(&mut d, &r(0, 500, 50, 100, Some("a")), "2026-10-21");
        step(&mut d, &r(60, 40, 4, 30, Some("a")), "2026-10-21");
        assert_eq!((d.cards["a"].rx, d.cards["a"].tx), (40, 4));
    }

    #[test]
    fn card_switch_splits() {
        let mut d = Today::default();
        step(&mut d, &r(0, 0, 0, 0, Some("a")), "2026-10-21");
        step(&mut d, &r(60, 100, 10, 60, Some("a")), "2026-10-21");
        // data card moved to b: firmware reconnects, a new session
        step(&mut d, &r(120, 30, 3, 20, Some("b")), "2026-10-21");
        step(&mut d, &r(180, 90, 9, 80, Some("b")), "2026-10-21");
        assert_eq!((d.cards["a"].rx, d.cards["b"].rx), (100, 90));
        assert_eq!(lines(&d).len(), 2);
    }

    #[test]
    fn no_card_keeps_baseline_only() {
        let mut d = Today::default();
        step(&mut d, &r(0, 0, 0, 0, None), "2026-10-21");
        step(&mut d, &r(60, 100, 10, 60, None), "2026-10-21");
        assert!(d.cards.is_empty());
        step(&mut d, &r(120, 150, 15, 120, Some("a")), "2026-10-21");
        assert_eq!(d.cards["a"].rx, 50);
    }

    #[test]
    fn day_change_closes() {
        let mut d = Today::default();
        step(&mut d, &r(0, 0, 0, 0, Some("a")), "2026-10-21");
        step(&mut d, &r(60, 100, 10, 60, Some("a")), "2026-10-21");
        let closed = step(&mut d, &r(120, 130, 13, 120, Some("a")), "2026-10-22").unwrap();
        assert_eq!(
            (closed.day.as_str(), closed.cards["a"].rx),
            ("2026-10-21", 100)
        );
        assert_eq!((d.day.as_str(), d.cards["a"].rx), ("2026-10-22", 30));
        assert_eq!(lines(&closed)[0]["day"], "2026-10-21");
    }

    #[test]
    fn the_date_going_back_after_a_zone_move_keeps_the_day_open() {
        // 2026-12-17 02:00 +8 -> 12:00 on 12-16 at -6; t is the device wall
        let t0 = 1_781_000_000 - 1_781_000_000 % 86_400 + 7_200;
        let (a, b) = (crate::dsds_log::date(t0), crate::dsds_log::date(t0 - 50_400));
        assert!(b.as_str() < a.as_str());
        let mut d = Today::default();
        step(&mut d, &r(t0, 0, 0, 0, Some("a")), &a);
        step(&mut d, &r(t0 + 60, 100, 10, 60, Some("a")), &a);
        // the wall steps back a day's worth of date: nothing is closed, counting goes on
        assert!(step(&mut d, &r(t0 - 50_400, 150, 15, 90, Some("a")), &b).is_none());
        assert_eq!((d.day.as_str(), d.cards["a"].rx), (a.as_str(), 150));
        // a date far in the past of the open day (more than the zone move allows) still closes
        let far = crate::dsds_log::date(t0 - 10 * 86_400);
        assert!(step(&mut d, &r(t0 - 10 * 86_400, 160, 16, 95, Some("a")), &far).is_some());
    }

    #[test]
    fn restart_resumes_from_saved_baseline() {
        let mut d = Today::default();
        step(&mut d, &r(0, 0, 0, 0, Some("a")), "2026-10-21");
        step(&mut d, &r(60, 100, 10, 60, Some("a")), "2026-10-21");
        let mut back: Today = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        step(&mut back, &r(4000, 900, 90, 4000, Some("a")), "2026-10-21");
        assert_eq!(back.cards["a"].rx, 900);
    }

    #[test]
    fn serving_mcc_from_the_snapshot() {
        let f = |v: Value| v.as_object().cloned().unwrap();
        // the real shape: `net` without serving_mcc, `signal` with it
        assert_eq!(
            serving_mcc(&f(
                json!({"net": {"mcc": 460}, "signal": {"mcc": 460, "serving_mcc": 460}})
            )),
            Some(460)
        );
        assert_eq!(serving_mcc(&f(json!({"net": {"mcc": 440}}))), Some(440));
        assert_eq!(
            serving_mcc(&f(
                json!({"net": {"mcc": 0}, "signal": {"serving_mcc": null}})
            )),
            None
        );
    }

    #[test]
    fn landing_needs_three_rounds_and_counts_since() {
        let mut l = Landing::default();
        // first record at home: not a landing, nothing counted before it
        assert!(land(&mut l, Some(460), 100, 5, 5));
        assert_eq!((l.mcc, l.from, l.rx), (460, None, 0));
        assert!(!land(&mut l, None, 160, 10, 1));
        // 310 and 311 are one country: never a landing
        let mut us = Landing {
            mcc: 310,
            from: Some(460),
            at: 1,
            ..Landing::default()
        };
        for t in 0..5 {
            assert!(!land(&mut us, Some(311), t, 0, 0));
        }
        assert_eq!((l.rx, l.tx), (10, 1));
        // a flicker to 440 and back resets
        assert!(!land(&mut l, Some(440), 220, 0, 0));
        assert!(!land(&mut l, Some(460), 280, 0, 0));
        assert!(!land(&mut l, Some(440), 340, 0, 0));
        assert!(!land(&mut l, Some(440), 400, 0, 0));
        assert!(land(&mut l, Some(440), 460, 7, 0));
        assert_eq!((l.mcc, l.from, l.at, l.rx), (440, Some(460), 460, 0));
        assert!(!land(&mut l, Some(440), 520, 3, 2));
        assert_eq!((l.rx, l.tx), (3, 2));
        let dir = std::env::temp_dir().join(format!("usage-land-{}", std::process::id()));
        save_landing(&dir, &l).unwrap();
        assert_eq!(load_landing(&dir).from, Some(460));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The landing contract (eng review D21, D24), one row per behaviour: the country in a round
    /// (`None` = unknown / not registered), whether it is a new collection, and what is expected.
    #[test]
    fn landing_replay_table() {
        let f = |mcc: Option<i64>| {
            json!({"signal": {"serving_mcc": mcc}})
                .as_object()
                .cloned()
                .unwrap()
        };
        // (name, rounds of (mcc, fresh), a landing happened?, record's mcc)
        type Row<'a> = (&'a str, &'a [(Option<i64>, bool)], bool, i64);
        let rows: &[Row] = &[
            ("home first record is no landing", &[(Some(460), true)], false, 460),
            ("310/311 one country", &[(Some(460), true), (Some(310), true), (Some(310), true), (Some(310), true), (Some(311), true), (Some(311), true), (Some(311), true)], true, 310),
            ("3 rounds in a row", &[(Some(460), true), (Some(440), true), (Some(440), true), (Some(440), true)], true, 440),
            ("2 rounds is not enough", &[(Some(460), true), (Some(440), true), (Some(440), true)], false, 460),
            ("JP,?,JP,?,JP is not a landing", &[(Some(460), true), (Some(440), true), (None, true), (Some(440), true), (None, true), (Some(440), true)], false, 460),
            ("one sample, 3 rounds without new data", &[(Some(460), true), (Some(440), true), (Some(440), false), (Some(440), false), (Some(440), false)], false, 460),
            ("back home resets", &[(Some(460), true), (Some(440), true), (Some(460), true), (Some(440), true), (Some(440), true)], false, 460),
        ];
        for (name, rounds, want_landed, want_mcc) in rows {
            let mut l = Landing::default();
            let mut asked = Vec::new();
            for (i, (mcc, fresh)) in rounds.iter().enumerate() {
                round(&mut l, &f(*mcc), *fresh, i as i64 * 60, 0, 0, &mut |iso, landing| {
                    asked.push((iso.to_owned(), landing));
                    landing
                });
            }
            assert_eq!(l.from.is_some(), *want_landed, "{name}");
            assert_eq!(l.mcc, *want_mcc, "{name}");
            // the first record asks the passport as no landing; a landing as one
            assert_eq!(asked.first().map(|a| a.1), Some(false), "{name}");
            assert_eq!(asked.len(), 1 + usize::from(*want_landed), "{name}");
        }
    }

    #[test]
    fn landing_first_comes_from_the_passport_and_is_kept() {
        let f = |mcc: i64| json!({"signal": {"serving_mcc": mcc}}).as_object().cloned().unwrap();
        let mut l = Landing::default();
        // the first record is never `first`, whatever is answered
        assert!(round(&mut l, &f(460), true, 0, 0, 0, &mut |_, _| true));
        assert!(!l.first);
        for t in 1..=3 {
            round(&mut l, &f(440), true, t * 60, 0, 0, &mut |_, landing| landing);
        }
        assert!(l.first && l.from == Some(460));
        // kept in landing.json and served; files from before have no `first` = false
        let back: Landing = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert!(back.first);
        let old: Landing = serde_json::from_str(r#"{"mcc":440,"from":460,"at":1,"rx":0,"tx":0}"#).unwrap();
        assert!(!old.first);
        // second time: the passport says no
        for t in 4..=6 {
            round(&mut l, &f(460), true, t * 60, 0, 0, &mut |_, _| false);
        }
        assert!(!l.first && l.mcc == 460);
    }

    /// D21's two rows that live in `run()`: rounds without counters, and with an untrusted clock,
    /// still move the country check on; their bytes do not count.
    #[test]
    fn landing_goes_on_without_counters_or_a_trusted_clock() {
        let offered = |seq: u64, mcc: i64, ok: bool| Offered {
            seq,
            fields: json!({"signal": {"serving_mcc": mcc},
                "traffic": {"rx_bytes": 0, "tx_bytes": 0, "session_time": 0},
                "sim": {"iccid": "8986001234567890123"}})
            .as_object()
            .cloned()
            .unwrap(),
            traffic_ok: ok,
        };
        let base = Base {
            rx: 100,
            tx: 100,
            session: 9,
        };
        for (name, ok, clock) in [("no counters", false, true), ("untrusted clock", true, false)] {
            let mut l = Landing::default();
            let mut seq = 0;
            let mut asked = Vec::new();
            let mut a = |iso: &str, landing: bool| {
                asked.push((iso.to_owned(), landing));
                landing
            };
            let (_, r) = tick(&mut l, &offered(1, 460, ok), &mut seq, 0, clock, Some(&base), &mut a);
            assert!(r.is_none(), "{name}: no reading");
            for i in 2..=4u64 {
                tick(&mut l, &offered(i, 440, ok), &mut seq, i as i64 * 60, clock, Some(&base), &mut a);
            }
            assert_eq!((l.mcc, l.from, l.first), (440, Some(460), true), "{name}");
            assert_eq!((l.rx, l.tx), (0, 0), "{name}: zeros are not bytes");
        }
        // the same collection read again does not count (D24), a new one does
        let mut l = Landing::default();
        let mut seq = 0;
        let mut a = |_: &str, landing: bool| landing;
        tick(&mut l, &offered(1, 460, true), &mut seq, 0, true, None, &mut a);
        for t in 1..=5 {
            tick(&mut l, &offered(2, 440, true), &mut seq, t * 60, true, None, &mut a);
        }
        assert_eq!(l.mcc, 460);
    }

    #[test]
    fn the_rounds_imei_reaches_the_passport() {
        let f = json!({"system": {"imei": "861234567890123"}, "signal": {}});
        offer(f.as_object().unwrap(), true);
        assert_eq!(
            crate::longterm::passport::device_mark(),
            crate::longterm::passport::mark("861234567890123")
        );
        assert!(latest("signal").is_some());
    }

    #[test]
    fn landing_bytes_only_count_with_a_reading() {
        // a round without counters or with an untrusted clock still moves the country check on
        // (run() passes 0 bytes then); bytes after the landing count
        let f = |mcc: i64| json!({"signal": {"serving_mcc": mcc}}).as_object().cloned().unwrap();
        let mut l = Landing::default();
        round(&mut l, &f(460), true, 0, 5, 5, &mut |_, _| false);
        round(&mut l, &f(440), true, 60, 0, 0, &mut |_, _| false);
        round(&mut l, &f(440), true, 120, 0, 0, &mut |_, _| false);
        assert!(round(&mut l, &f(440), true, 180, 9, 9, &mut |_, _| true));
        assert_eq!((l.rx, l.tx, l.at), (0, 0, 180));
        round(&mut l, &f(440), true, 240, 3, 2, &mut |_, _| true);
        assert_eq!((l.rx, l.tx), (3, 2));
        // a restart: `seen` is not kept
        l.seen = Some((410, 2));
        let back: Landing = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(back.seen, None);
    }

    #[test]
    fn failed_counters_keep_the_baseline() {
        // D28: 100 MB, a failed read (zeros, traffic_ok false → no reading), 110 MB → 10 MB
        let mb = 1_000_000u64;
        let mut d = Today::default();
        step(&mut d, &r(0, 100 * mb, 0, 600, Some("a")), "2026-12-05");
        // the failed round: no reading, step() is not called
        let failed = Offered {
            seq: 2,
            fields: json!({"traffic": {"rx_bytes": 0, "tx_bytes": 0}}).as_object().cloned().unwrap(),
            traffic_ok: false,
        };
        assert!(failed.reading(60, true).is_none());
        let good = Offered { traffic_ok: true, ..failed.clone() };
        assert!(good.reading(60, true).is_some());
        assert!(good.reading(60, false).is_none());
        step(&mut d, &r(120, 110 * mb, 0, 720, Some("a")), "2026-12-05");
        assert_eq!(d.cards["a"].rx, 10 * mb);
        // what used to happen with the zeros taken as a reading
        let mut old = Today::default();
        step(&mut old, &r(0, 100 * mb, 0, 600, Some("a")), "2026-12-05");
        step(&mut old, &r(60, 0, 0, 0, Some("a")), "2026-12-05");
        step(&mut old, &r(120, 110 * mb, 0, 720, Some("a")), "2026-12-05");
        assert_eq!(old.cards["a"].rx, 110 * mb);
    }

    #[test]
    fn prune_and_read() {
        let t = 1_792_584_000; // 2026-10-21 12:00 device clock
        let old = json!({"day": "2025-01-01", "card": "a", "rx": 1, "tx": 1});
        let keep =
            json!({"day": "2026-10-20", "card": "a", "tail": "1", "op": "", "rx": 5, "tx": 1});
        assert_eq!(
            pruned(&format!("{old}\n{keep}\nbad\n"), t),
            format!("{keep}\n")
        );
        let dir = std::env::temp_dir().join(format!("usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut d = Today {
            day: "2026-10-20".into(),
            ..Default::default()
        };
        d.cards.insert(
            "a".into(),
            Bytes {
                tail: "1".into(),
                op: "".into(),
                rx: 5,
                tx: 1,
            },
        );
        close(&dir, &d, t).unwrap();
        // a file that is not text is moved aside, not read as empty and overwritten
        let raw = std::fs::read(dir.join("days.jsonl")).unwrap();
        let mut broken = raw.clone();
        broken.push(0xff);
        std::fs::write(dir.join("days.jsonl"), &broken).unwrap();
        close(&dir, &d, t).unwrap();
        assert_eq!(std::fs::read(dir.join(format!("days.jsonl.corrupt-{t}"))).unwrap(), broken);
        std::fs::write(dir.join("days.jsonl"), &raw).unwrap();
        // any other read error writes nothing (a directory where the file should be)
        let odd = dir.join("odd");
        std::fs::create_dir_all(odd.join("days.jsonl")).unwrap();
        assert!(close(&odd, &d, t).is_err());
        assert!(odd.join("days.jsonl").is_dir());
        let mut open = Today {
            day: "2026-10-21".into(),
            ..Default::default()
        };
        open.cards.insert(
            "b".into(),
            Bytes {
                rx: 7,
                ..Default::default()
            },
        );
        save(&dir, &open).unwrap();
        let v = days(&dir, 30);
        assert_eq!(v["days"][0]["day"], "2026-10-21");
        assert_eq!(v["days"][0]["cards"][0]["rx"], 7);
        assert_eq!(v["days"][1]["cards"][0]["card"], "a");
        assert_eq!(days(&dir, 1)["days"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
