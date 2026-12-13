//! The registration rejects ledger (`docs/designs/reg-recovery.md` §1): the vendor's
//! `reject info:` lines in `/data/logfs/key.log` (and its rotated `.0`) read as they come,
//! kept per identity (ICCID | home network) × network × radio in [`FILE`]. Read only: nothing
//! here writes to the modem. The rules are `luyaz_policy::reg_recovery`.
//!
//! The log's timestamps can't be trusted (the clock is unset at boot), so lines are placed by
//! where they are in the file: a byte anchor (the live file's inode and offset) is kept with the
//! ledger. The first scan ever only sets the anchor (what is already in the log is of unknown
//! age); the first scan of a new boot files what it finds under the boot that wrote the anchor
//! (those lines came before the core of this boot was up to read them).

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use axum::extract::State;
use axum::response::Response;
use luyaz_policy::apn_pick as ap;
use luyaz_policy::reg_recovery::{self as rr, Kind, Ledger, Tried};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Compat, reply};

pub const FILE: &str = "/data/luyaz/core/reg-rejects.json";
const LIVE: &str = "/data/logfs/key.log";
const OLDER: &str = "/data/logfs/key.log.0";
/// At most this much of a file is read in one scan (key.log grows 1–8 MB a day).
const WINDOW: u64 = 2 << 20;
const TICK_S: u64 = 60;
const NEEDLE: &[u8] = b"reject info:";

/// Where the last scan stopped.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    /// the live file's inode then
    pub ino: u64,
    /// bytes of it read
    pub off: u64,
    /// the boot that read them
    pub boot: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default)]
    pub anchor: Option<Anchor>,
    #[serde(default)]
    pub ledger: Ledger,
    /// the recovery's own tries (budget), newest last
    #[serde(default)]
    pub tried: Vec<Tried>,
    /// how the latest try ended (`super::reg_recovery`)
    #[serde(default)]
    pub last_try: Option<LastTry>,
}

/// The latest recovery try, for the pages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastTry {
    pub plmn: String,
    /// host unix seconds at its start
    pub at: u64,
    /// `registered` | `rejected` | `timeout` | `at_failed` | `interrupted` | `lost`
    pub result: String,
    /// the mode preference and automatic selection were put back (false until they are)
    pub restored: bool,
}

/// The file has two writers (the scanner and the recovery's budget): one at a time.
static IO: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn io() -> std::sync::MutexGuard<'static, ()> {
    IO.lock().unwrap_or_else(|e| e.into_inner())
}

/// Read, change and save under the file's lock; `None` when it could not be saved.
pub fn update<T>(path: &Path, f: impl FnOnce(&mut Saved) -> T) -> Option<T> {
    let _g = io();
    let mut s = read(path);
    let r = f(&mut s);
    save(path, &s).then_some(r)
}

pub fn read(path: &Path) -> Saved {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(path: &Path, s: &Saved) -> bool {
    serde_json::to_vec(s)
        .ok()
        .is_some_and(|b| super::ops::atomic_write(path, &b).is_ok())
}

/// The `reject info:` lines of `path` from byte `from` (at most the last [`WINDOW`] of it; a
/// read that starts mid-line drops that partial line), and the length read up to. A last line
/// still being written (no line break yet) is left for the next scan.
fn lines_from(path: &Path, from: u64) -> Option<(Vec<String>, u64)> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = from.max(len.saturating_sub(WINDOW)).min(len);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut r = BufReader::new(f.take(len - start));
    let mut out = Vec::new();
    let mut at = start;
    let mut line = Vec::new();
    // an anchor sits on a line start; a window cut lands anywhere
    let mut first = start > from;
    loop {
        line.clear();
        let n = r.read_until(b'\n', &mut line).ok()?;
        if n == 0 || line.last() != Some(&b'\n') {
            return Some((out, at));
        }
        at += n as u64;
        if std::mem::take(&mut first) {
            continue;
        }
        if line.windows(NEEDLE.len()).any(|w| w == NEEDLE) {
            out.push(String::from_utf8_lossy(&line).trim_end().to_string());
        }
    }
}

fn ino(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.ino())
}

/// The new `reject info:` lines since `anchor` (oldest first) and where this scan stopped.
/// `None` lines = the first scan ever: only the anchor is set.
pub fn scan_files(
    anchor: Option<&Anchor>,
    live: &Path,
    older: &Path,
    boot: &str,
) -> (Option<Vec<String>>, Option<Anchor>) {
    let Some(live_ino) = ino(live) else {
        return (Some(Vec::new()), anchor.cloned());
    };
    let here = |off: u64| Anchor {
        ino: live_ino,
        off,
        boot: boot.into(),
    };
    let Some(a) = anchor else {
        let len = std::fs::metadata(live).map(|m| m.len()).unwrap_or(0);
        return (None, Some(here(len)));
    };
    let mut lines = Vec::new();
    let from_live = if a.ino == live_ino {
        // the same file; shorter than the anchor = it was cut, read it all
        let len = std::fs::metadata(live).map(|m| m.len()).unwrap_or(0);
        if len >= a.off { a.off } else { 0 }
    } else {
        // rotated: the rest of the anchor's file (now `.0` if it was one rotation), then all of
        // the live one; two rotations and more = all that is left is newer than the anchor
        if ino(older) == Some(a.ino) {
            if let Some((l, _)) = lines_from(older, a.off) {
                lines.extend(l);
            }
        } else if let Some((l, _)) = lines_from(older, 0) {
            lines.extend(l);
        }
        0
    };
    match lines_from(live, from_live) {
        Some((l, at)) => {
            lines.extend(l);
            (Some(lines), Some(here(at)))
        }
        None => (Some(lines), anchor.cloned()),
    }
}

/// `ICCID|home network`, the ledger's identity ("?" for a part not read).
pub fn identity(iccid: &str, hplmn: &str) -> String {
    let or = |s: &str| {
        if s.is_empty() {
            "?".to_string()
        } else {
            s.to_string()
        }
    };
    format!("{}|{}", or(iccid), or(hplmn))
}

/// One scan into the saved ledger; the number of lines filed.
pub fn scan_into(
    s: &mut Saved,
    live: &Path,
    older: &Path,
    who: &str,
    boot: &str,
    now: u64,
) -> usize {
    let (lines, anchor) = scan_files(s.anchor.as_ref(), live, older, boot);
    // lines found by the first scan of a boot were written before it: the anchor's boot
    let filed_boot = s
        .anchor
        .as_ref()
        .filter(|a| a.boot != boot)
        .map(|a| a.boot.clone())
        .unwrap_or_else(|| boot.to_string());
    let mut n = 0;
    for l in lines.unwrap_or_default() {
        if let Some(r) = rr::parse_line(&l) {
            s.ledger.record(who, &filed_boot, now, &r);
            n += 1;
        }
    }
    if who != "?|?" {
        s.ledger.see_identity(who, boot, now);
    }
    s.anchor = anchor;
    n
}

fn paths() -> (PathBuf, PathBuf) {
    let env = |k: &str, d: &str| PathBuf::from(std::env::var(k).unwrap_or_else(|_| d.into()));
    (
        env("LUYAZ_KEY_LOG", LIVE),
        env("LUYAZ_KEY_LOG_ROTATED", OLDER),
    )
}

/// The scanner's task (once a minute; the core starts it with the writers).
pub async fn run(c: Compat) {
    if !c.writes {
        return;
    }
    let file = c.path(FILE);
    let (live, older) = paths();
    loop {
        let id = super::roam_guard::net_id(&c).await;
        let who = identity(&id.iccid, &id.hplmn);
        let boot = super::propose::boot_id().to_string();
        let now = luyaz_netwatch::now_unix();
        let (file2, live2, older2) = (file.clone(), live.clone(), older.clone());
        let filed = tokio::task::spawn_blocking(move || {
            let _g = io();
            let mut s = read(&file2);
            let before = s.clone();
            let n = scan_into(&mut s, &live2, &older2, &who, &boot, now);
            if s != before && !save(&file2, &s) {
                eprintln!("reg: cannot save {}", file2.display());
            }
            n
        })
        .await
        .unwrap_or(0);
        if filed > 0 {
            eprintln!("reg: {filed} reject line(s) filed");
        }
        c.clock.sleep(TICK_S).await;
    }
}

/// One ledger row for the pages: the ICCID never goes out, only its last four.
pub fn row_view(r: &rr::Row, mine: &str, boot: &str) -> Value {
    let (zh, en) = rr::cause_words(r.cause);
    let (iccid, hplmn) = r.identity.split_once('|').unwrap_or((&r.identity, ""));
    json!({
        "plmn": r.plmn,
        "radio": match r.radio { 4 => "2G", 5 => "3G", 8 => "4G", 12 => "5G", _ => "" },
        "cause": r.cause,
        "text": zh,
        "text_en": en,
        "kind": match r.kind { Kind::Permanent => "permanent", Kind::Area => "area", Kind::Transient => "transient" },
        "count": r.count,
        "last": r.last,
        "this_boot": r.boot == boot,
        "mine": r.identity == mine,
        "sim_tail": ap::tail4(iccid),
        "hplmn": hplmn,
    })
}

/// GET /api/netinfo/reg-rejects: this boot's and older rejects, newest first.
pub async fn get(State(c): State<Compat>) -> Response {
    let id = super::roam_guard::net_id(&c).await;
    let mine = identity(&id.iccid, &id.hplmn);
    let boot = super::propose::boot_id();
    let s = read(&c.path(FILE));
    let mut rows: Vec<&rr::Row> = s.ledger.rows.iter().collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.last));
    let rows: Vec<Value> = rows.into_iter().map(|r| row_view(r, &mine, boot)).collect();
    // 「自动不稳」 networks of this card, this boot (weak-signal tries leave them alone)
    let unstable: Vec<Value> = s
        .ledger
        .unstable
        .iter()
        .filter(|u| u.boot == boot && u.identity == mine)
        .map(|u| json!({"plmn": u.plmn, "at": u.at}))
        .collect();
    let enabled = super::reg_recovery::Files::of(&c).enabled();
    reply(
        200,
        json!({"ok": true, "data": {"rows": rows, "scanning": s.anchor.is_some(), "last_try": s.last_try, "enabled": enabled, "unstable": unstable}}),
    )
}

#[cfg(test)]
#[path = "tests_reg_rejects.rs"]
mod tests;
