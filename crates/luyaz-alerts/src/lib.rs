//! The alert files under `/data/alerts`:
//! reading the queue and SMS log, the read cursor, the flags, appending an event the way
//! `alert-lib.sh` does, the summary the web and the touch screen show, and the kind labels.
//! luyaz-web, the core (touch compatibility layer) and luyaz-sentinel all use this one
//! copy; its own crate since Phase 5 (u60-sentinel.md D9, was `luyaz_api::alerts`, still re-exported
//! there).
//!
//! [`Alerts::summary`] takes the clock offset as an argument; the caller reads it from uci
//! (u60d through its own ubus).

/// A log line that cannot be written is dropped instead of panicking (std's `eprintln!` panics,
/// and the core's device build aborts on any panic: a full /tmp stopped it on 10-26). Same as
/// luyaz-core's `main.rs` (P-7); defined before every `mod`, so the whole crate uses it.
#[allow(unused_macros)]
macro_rules! eprintln {
    ($($t:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr(), $($t)*);
    }};
}

/// [`eprintln!`] without the newline.
#[allow(unused_macros)]
macro_rules! eprint {
    ($($t:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::write!(::std::io::stderr(), $($t)*);
    }};
}

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub mod clock;
pub mod deadline;
pub mod detail;
pub use detail::detail_zh;
pub mod sms;
pub mod utc;

pub const DIR: &str = "/data/alerts";

/// Wall-clock seconds below this are "clock not set yet" — the RTC comes up
/// around 1971 until the network provides the time.
const CLOCK_SANE_AFTER: i64 = 1_704_067_200; // 2024-01-01

const EVENTS_SHOWN: usize = 50;
/// Queue trimming, as touch-ui `scripts/alert-lib.sh` (ALERT_TRIM_AT / ALERT_KEEP).
const QUEUE_TRIM_AT: usize = 300;
const QUEUE_KEEP: usize = 200;
const SMS_LOG_SHOWN: usize = 10;
/// The cursor read (`since`): default and largest page (u60-mcp.md R4).
pub const CURSOR_LIMIT: usize = 20;
pub const CURSOR_LIMIT_MAX: usize = 50;

/// The clock offset new events are recorded with (u60-mcp.md R9/R10), set by whoever knows it (the
/// core, each time it reads uci). `i64::MIN` = not known yet: events then get no `offsets` line.
static CURRENT_OFFSET: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(i64::MIN);

pub fn set_current_offset(offset: i64) {
    CURRENT_OFFSET.store(offset, std::sync::atomic::Ordering::Relaxed);
}

pub fn current_offset() -> Option<i64> {
    Some(CURRENT_OFFSET.load(std::sync::atomic::Ordering::Relaxed)).filter(|&o| o != i64::MIN)
}

/// `offsets`: `seq\toffset` per line. A side file, so the queue keeps its 5 columns for every
/// other reader (`alert-lib.sh`, older binaries kept for rollback).
pub fn parse_offsets(text: &str) -> std::collections::HashMap<u64, i64> {
    text.lines()
        .filter_map(|line| {
            let (s, o) = line.split_once('\t')?;
            Some((s.parse().ok()?, o.parse().ok()?))
        })
        .collect()
}

#[derive(Debug, PartialEq)]
pub struct Event {
    pub seq: u64,
    pub wall: i64,
    pub uptime: u64,
    pub kind: String,
    pub text: String,
}

#[derive(Debug, PartialEq)]
pub struct SmsRecord {
    pub wall: i64,
    pub seq: u64,
    pub kind: String,
    pub result: String,
}

/// A sentinel event id: the boot id's first 8 hex digits, `-`, a decimal sequence number; or a
/// regress transition id ([`valid_regress_id`]).
pub fn valid_event_id(id: &str) -> bool {
    valid_regress_id(id)
        || id.split_once('-').is_some_and(|(b, n)| {
            b.len() == 8
                && b.bytes().all(|c| c.is_ascii_hexdigit())
                && !n.is_empty()
                && n.len() <= 12
                && n.bytes().all(|c| c.is_ascii_digit())
        })
}

/// A regress transition id (eng review R8): `rg-<incident id>-<open|esc<n>|close|ask>`, lowercase
/// letters, digits and `-`, at most 64 characters.
pub fn valid_regress_id(id: &str) -> bool {
    id.len() <= 64
        && id.strip_prefix("rg-").is_some_and(|r| {
            !r.is_empty()
                && r.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// The id an event's text starts with (`[<id>] …`, [`Alerts::add_once`]), if any.
pub fn text_id(text: &str) -> Option<&str> {
    let r = text.strip_prefix('[')?;
    let (id, _) = r.split_once("] ")?;
    valid_event_id(id).then_some(id)
}

/// The text after its `[<id>] ` (all of it when there is none).
pub fn text_body(text: &str) -> &str {
    match text_id(text) {
        Some(id) => &text[id.len() + 3..],
        None => text,
    }
}

/// The kinds of the regress layer ("tell me when it gets worse", 10-24): the core's detectors and
/// the sentinel's three (`regress-recorder`, `regress-core-down`, `regress-disk`).
pub fn is_regress(kind: &str) -> bool {
    kind.starts_with("regress-")
}

/// Point events (eng review R4): a crash or give-up that happens and is over. The SMS sender sends
/// the 1st, 2nd, 4th and 8th in a row (each within an hour of the one before), the core merges a
/// row into one incident.
pub const POINT_KINDS: &[&str] = &[
    "core-crash",
    "ui-crash",
    "web-crash",
    "sentinel-crash",
    "ui-gave-up",
    "sentinel-silent",
];

pub fn is_point(kind: &str) -> bool {
    POINT_KINDS.contains(&kind)
}

/// A point event's row: the next one within this long of the one before is the same row.
pub const POINT_WINDOW_S: i64 = 3600;

/// The owner's switch for regress SMS (CEO review OV-C4): when this file exists, regress kinds are
/// recorded, not texted, by either sender. `tools/luyaz regress sms on|off` writes it.
pub const REGRESS_SMS_OFF: &str = "/data/luyaz/core/regress-sms-off";

pub fn valid_kind(k: &str) -> bool {
    !k.is_empty()
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Parse `queue`. Lines that do not have the exact shape are skipped: a writer
/// may be mid-append, and one bad line must not hide the rest.
pub fn parse_queue(text: &str) -> Vec<Event> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 5 || !valid_kind(f[3]) {
                return None;
            }
            Some(Event {
                seq: f[0].parse().ok()?,
                wall: f[1].parse().ok()?,
                uptime: f[2].parse().ok()?,
                kind: f[3].to_string(),
                text: f[4].to_string(),
            })
        })
        .collect()
}

pub fn parse_sms_log(text: &str) -> Vec<SmsRecord> {
    text.lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 4 || !valid_kind(f[2]) || f[3].is_empty() {
                return None;
            }
            Some(SmsRecord {
                wall: f[0].parse().ok()?,
                seq: f[1].parse().ok()?,
                kind: f[2].to_string(),
                result: f[3].to_string(),
            })
        })
        .collect()
}

/// `+` optional, then digits only, at most 20 characters in all. The number
/// ends up inside a JSON string built by a shell script, so this is also what
/// keeps it from being anything but a number.
pub fn valid_number(n: &str) -> bool {
    let digits = n.strip_prefix('+').unwrap_or(n);
    n.len() <= 20 && digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The device name an alert SMS carries after the signature (10-20, two U60s on one phone):
/// one line, no control characters, at most `NAME_MAX` characters; `None` when empty or bad.
pub const NAME_MAX: usize = 16;
pub fn clean_name(n: &str) -> Option<String> {
    let n = n.trim();
    (!n.is_empty() && n.chars().count() <= NAME_MAX && !n.chars().any(char::is_control))
        .then(|| n.to_string())
}

/// `PUT /api/alerts/sms` (served by u60d): `{"number": "+86…" | "",
/// "abroad": bool, "name": "…" | ""}`, any field may be omitted; an empty number turns SMS
/// alerts off, an empty name drops the device name from the texts.
/// Err = (HTTP status, message).
pub fn set_sms(a: &Alerts, body: &[u8]) -> Result<(), (u16, String)> {
    let parsed: Value =
        serde_json::from_slice(body).map_err(|_| (400, "invalid JSON".to_string()))?;
    if let Some(n) = parsed.get("number") {
        let Some(n) = n.as_str().map(|s| s.trim().replace([' ', '-'], "")) else {
            return Err((400, "number must be a string".into()));
        };
        let res = if n.is_empty() {
            a.set_flag("sms-to", false)
        } else if valid_number(&n) {
            a.write_whole("sms-to", &format!("{n}\n"))
        } else {
            return Err((
                400,
                "number: digits only, optional leading +, at most 20 characters".into(),
            ));
        };
        res.map_err(|e| (500, format!("save number: {e}")))?;
    }
    if let Some(b) = parsed.get("abroad") {
        let Some(b) = b.as_bool() else {
            return Err((400, "abroad must be true or false".into()));
        };
        a.set_flag("sms-abroad", b)
            .map_err(|e| (500, format!("save abroad switch: {e}")))?;
    }
    if let Some(n) = parsed.get("name") {
        let Some(n) = n.as_str() else {
            return Err((400, "name must be a string".into()));
        };
        let res = if n.trim().is_empty() {
            a.set_flag("sms-name", false)
        } else if let Some(n) = clean_name(n) {
            a.write_whole("sms-name", &format!("{n}\n"))
        } else {
            return Err((
                400,
                format!("name: one line, at most {NAME_MAX} characters"),
            ));
        };
        res.map_err(|e| (500, format!("save name: {e}")))?;
    }
    Ok(())
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub struct Alerts {
    pub dir: PathBuf,
    /// Recorded beside each event this handle adds; `at` takes the process's current one.
    pub offset: Option<i64>,
}

impl Alerts {
    pub fn at(dir: &Path) -> Self {
        Alerts {
            dir: dir.to_path_buf(),
            offset: current_offset(),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn read_u64(&self, name: &str) -> u64 {
        fs::read_to_string(self.path(name))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    /// The directory, 0700. Touches nothing when it is already so: a chmod updates the inode's
    /// ctime even when the mode does not change, and callers run this every round (flash writes).
    pub fn ensure_dir(&self) -> std::io::Result<()> {
        if let Ok(m) = fs::metadata(&self.dir)
            && m.is_dir()
            && m.permissions().mode() & 0o7777 == 0o700
        {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
    }

    pub fn write_whole(&self, name: &str, content: &str) -> std::io::Result<()> {
        self.ensure_dir()?;
        let tmp = self.path(&format!(".{name}.tmp"));
        fs::write(&tmp, content)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        fs::rename(&tmp, self.path(name))
    }

    pub fn set_flag(&self, name: &str, on: bool) -> std::io::Result<()> {
        if on {
            self.write_whole(name, "")
        } else {
            match fs::remove_file(self.path(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    /// Append one event the way touch-ui `scripts/alert-lib.sh` does
    /// (RELIABILITY.md §4): under `lock`, bump `seq`, append, trim past
    /// 300 lines to the last 200. `text` is cleaned to printable ASCII, 120
    /// chars. The SMS sender picks it up like any other kind.
    pub fn add(&self, kind: &str, text: &str, wall: i64, uptime: u64) -> std::io::Result<u64> {
        if !valid_kind(kind) {
            return Err(std::io::Error::other("bad kind"));
        }
        let _lock = self.flock()?;
        self.append_locked(kind, text, wall, uptime)
    }

    /// An event with an id (the sentinel's, u60-sentinel.md §6): queued once whoever adds it
    /// first, the core on the sentinel's POST or the sentinel itself when the core did not answer.
    /// The text starts with `[<id>] `. Returns the queue seq and whether this call added it.
    pub fn add_once(
        &self,
        id: &str,
        kind: &str,
        text: &str,
        wall: i64,
        uptime: u64,
    ) -> std::io::Result<(u64, bool)> {
        if !valid_kind(kind) || !valid_event_id(id) {
            return Err(std::io::Error::other("bad kind or id"));
        }
        let _lock = self.flock()?;
        if let Some(seq) = self.find_event(id) {
            return Ok((seq, false));
        }
        Ok((
            self.append_locked(kind, &format!("[{id}] {text}"), wall, uptime)?,
            true,
        ))
    }

    /// The queue seq of the event with this id, if it is (still) in the queue.
    pub fn find_event(&self, id: &str) -> Option<u64> {
        let tag = format!("[{id}] ");
        self.events()
            .into_iter()
            .find(|e| e.text.starts_with(&tag))
            .map(|e| e.seq)
    }

    fn flock(&self) -> std::io::Result<fs::File> {
        use std::os::unix::io::AsRawFd;
        self.ensure_dir()?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path("lock"))?;
        // SAFETY: flock on an open file descriptor.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(lock)
    }

    fn append_locked(
        &self,
        kind: &str,
        text: &str,
        wall: i64,
        uptime: u64,
    ) -> std::io::Result<u64> {
        use std::io::Write;
        let text: String = text
            .chars()
            .filter(|c| c.is_ascii() && !c.is_ascii_control())
            .take(120)
            .collect();
        // Same as alert-lib.sh: a lost or lagging `seq` never reuses a number the queue has (the
        // cursors would skip the event), and a line torn by a killed writer gets its newline first.
        let before = fs::read_to_string(self.path("queue")).unwrap_or_default();
        let queued = parse_queue(&before)
            .iter()
            .map(|e| e.seq)
            .max()
            .unwrap_or(0);
        let seq = self.read_u64("seq").max(queued) + 1;
        self.write_whole("seq", &format!("{seq}\n"))?;
        let mut q = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path("queue"))?;
        let torn = if before.is_empty() || before.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        writeln!(q, "{torn}{seq}\t{wall}\t{uptime}\t{kind}\t{text}")?;
        drop(q);
        let all = fs::read_to_string(self.path("queue")).unwrap_or_default();
        let lines: Vec<&str> = all.lines().collect();
        if lines.len() > QUEUE_TRIM_AT {
            let mut kept = lines[lines.len() - QUEUE_KEEP..].join("\n");
            kept.push('\n');
            self.write_whole("queue", &kept)?;
        }
        if let Some(off) = self.offset {
            self.append_offset(seq, off)?;
        }
        Ok(seq)
    }

    /// One `offsets` line; past the queue's trim size, keep only the seqs the queue still has
    /// (`alert-lib.sh` trims the queue without knowing about this file).
    fn append_offset(&self, seq: u64, off: i64) -> std::io::Result<()> {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path("offsets"))?;
        writeln!(f, "{seq}\t{off}")?;
        drop(f);
        let all = fs::read_to_string(self.path("offsets")).unwrap_or_default();
        if all.lines().count() > QUEUE_TRIM_AT {
            let first = self.events().first().map_or(seq, |e| e.seq);
            let mut kept: String = all
                .lines()
                .filter(|l| {
                    l.split_once('\t')
                        .and_then(|(s, _)| s.parse::<u64>().ok())
                        .is_some_and(|s| s >= first)
                })
                .map(|l| format!("{l}\n"))
                .collect();
            if kept.is_empty() {
                kept = format!("{seq}\t{off}\n");
            }
            self.write_whole("offsets", &kept)?;
        }
        Ok(())
    }

    pub fn offsets(&self) -> std::collections::HashMap<u64, i64> {
        parse_offsets(&fs::read_to_string(self.path("offsets")).unwrap_or_default())
    }

    pub fn events(&self) -> Vec<Event> {
        parse_queue(&fs::read_to_string(self.path("queue")).unwrap_or_default())
    }

    pub fn unread(&self) -> usize {
        let read = self.read_u64("read");
        self.events().iter().filter(|e| e.seq > read).count()
    }

    pub fn number(&self) -> Option<String> {
        fs::read_to_string(self.path("sms-to"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| valid_number(s))
    }

    /// `sms-name`: the device name after the SMS signature, if one is set (`clean_name`).
    pub fn sms_name(&self) -> Option<String> {
        fs::read_to_string(self.path("sms-name"))
            .ok()
            .and_then(|s| clean_name(s.lines().next().unwrap_or("")))
    }

    pub fn summary(&self, now: i64, uptime_now: Option<u64>, utc_offset: i64) -> Value {
        let read = self.read_u64("read");
        let events = self.events();
        let unread = events.iter().filter(|e| e.seq > read).count();
        let shown: Vec<Value> = events
            .iter()
            .rev()
            .take(EVENTS_SHOWN)
            .map(|e| {
                let clock_ok = e.wall >= CLOCK_SANE_AFTER;
                json!({
                    "seq": e.seq,
                    // null when the clock was not set; the UI then shows
                    // "N s after boot" from `uptime` instead.
                    "time": if clock_ok { Some(e.wall) } else { None },
                    "uptime": e.uptime,
                    "kind": e.kind,
                    // the touch screen's wording (it no longer keeps its own table)
                    "label": kind_label(&e.kind),
                    "label_en": kind_label_en(&e.kind),
                    "text": e.text,
                    "unread": e.seq > read,
                })
            })
            .collect();

        let log = parse_sms_log(&fs::read_to_string(self.path("sms-log")).unwrap_or_default());
        let clock_ok = now >= CLOCK_SANE_AFTER;
        let sent_24h = log
            .iter()
            .filter(|r| r.result == "sent" && (!clock_ok || r.wall > now - 86_400))
            .count();
        let recent: Vec<Value> = log
            .iter()
            .rev()
            .take(SMS_LOG_SHOWN)
            .map(|r| {
                json!({
                    "time": r.wall, "seq": r.seq, "kind": r.kind, "result": r.result,
                    "label": kind_label(&r.kind), "label_en": kind_label_en(&r.kind),
                })
            })
            .collect();

        json!({
            "events": shown,
            "unread": unread,
            "read": read,
            "uptime_now": uptime_now,
            "clock_set": clock_ok,
            "utc_offset": utc_offset,
            "sms": {
                "configured": self.number().is_some(),
                "number": self.number(),
                "abroad_allowed": self.exists("sms-abroad"),
                "abroad_now": self.exists("abroad"),
                "processed": self.read_u64("sms-done"),
                "sent_24h": sent_24h,
                "recent": recent,
            },
        })
    }
}

impl Alerts {
    /// `GET /api/alerts?since=<seq>&limit=` (u60-mcp.md R4/R7): events after `since`, oldest
    /// first, at most `limit` (clamped to 1..=[`CURSOR_LIMIT_MAX`]); `next` is the cursor for the
    /// next call. `gap` = events between `since` and the oldest one kept were trimmed away (or the
    /// cursor is past the newest seq, i.e. the files were reset: read again from the start). Each
    /// event carries the offset it was recorded with, `null` when unknown. `sms` is the last
    /// sends as a snapshot, outside the cursor: a send finishes under its event's old seq.
    /// The no-parameter [`Alerts::summary`] is untouched.
    pub fn since(&self, since: u64, limit: usize, now: i64, utc_offset: i64) -> Value {
        let limit = limit.clamp(1, CURSOR_LIMIT_MAX);
        let read = self.read_u64("read");
        let events = self.events();
        let offsets = self.offsets();
        let newest = self.read_u64("seq").max(events.last().map_or(0, |e| e.seq));
        let reset = since > newest;
        let from = if reset { 0 } else { since };
        let gap = reset || events.first().is_some_and(|e| e.seq > from + 1);
        let page: Vec<&Event> = events.iter().filter(|e| e.seq > from).take(limit).collect();
        let next = page.last().map_or(from, |e| e.seq);
        let more = events.iter().any(|e| e.seq > next);
        let shown: Vec<Value> = page
            .iter()
            .map(|e| {
                json!({
                    "seq": e.seq,
                    "time": (e.wall >= CLOCK_SANE_AFTER).then_some(e.wall),
                    "offset": offsets.get(&e.seq),
                    "uptime": e.uptime,
                    "kind": e.kind,
                    "label": kind_label(&e.kind),
                    "label_en": kind_label_en(&e.kind),
                    "text": e.text,
                    "unread": e.seq > read,
                })
            })
            .collect();
        let log = parse_sms_log(&fs::read_to_string(self.path("sms-log")).unwrap_or_default());
        let sms: Vec<Value> = log
            .iter()
            .rev()
            .take(SMS_LOG_SHOWN)
            .map(|r| json!({"time": r.wall, "seq": r.seq, "kind": r.kind, "result": r.result}))
            .collect();
        json!({
            "events": shown,
            "next": next,
            "more": more,
            "gap": gap,
            "unread": events.iter().filter(|e| e.seq > read).count(),
            "clock_set": now >= CLOCK_SANE_AFTER,
            "utc_offset": utc_offset,
            "sms": sms,
        })
    }
}

/// What each kind means, as the touch screen words it. The admin web shows these too (with
/// [`kind_label_en`]), from this one copy (L2 review R8).
pub fn kind_label(kind: &str) -> String {
    const T: &[(&str, &str)] = &[
        ("core-crash", "数据服务意外退出，已自动重启"),
        ("ui-crash", "触屏界面闪退，已自动重新打开"),
        // Phase 10 X9: the core watches these two procd services
        ("web-crash", "管理网页意外退出，已自动重启"),
        ("sentinel-crash", "哨兵意外退出，已自动重启"),
        (
            "ui-gave-up",
            "触屏界面反复打不开，已换回原厂界面（长按屏幕右下角 3 秒重试）",
        ),
        ("ui-theme-paused", "自动切换深浅色已暂停，重启后恢复"),
        ("wifi-takeover", "Wi-Fi 看门狗重新打开了 Wi-Fi"),
        ("wifi-restore-failed", "Wi-Fi 看门狗没能打开 Wi-Fi"),
        ("sms-failed", "告警短信发送失败"),
        ("sms-held", "设备时间跳过，告警短信暂缓发送"),
        ("sms-stuck", "告警短信一直发不出去"),
        ("sms-nearly-full", "设备短信存储快满了"),
        ("sms-test", "测试短信"),
        ("agent-silent", "数据服务没有心跳，Wi-Fi 保持打开"),
        ("agent-change", "Agent 改了一项设置"),
        ("tailscale-gave-up", "Tailscale 反复退出，暂停自动重启"),
        ("sms-forward-stuck", "有短信没能转发，已放弃"),
        ("sms-forward-queue", "短信转发队列损坏，已恢复"),
        // luyaz-sentinel (u60-sentinel.md Phase 5)
        (
            "screen-two-uis",
            "触屏界面刚打开时原厂界面也起来了，已关掉触屏界面、保留原厂界面",
        ),
        ("screen-hold-expired", "上机时暂管屏幕超时，哨兵已收回屏幕"),
        ("dropbear-restarted", "SSH（:2222）没在听，已重新打开"),
        (
            "sentinel-silent",
            "哨兵超过 150 秒没心跳（屏幕照常，只告警）",
        ),
        (
            "screen-empty",
            "屏幕上 1 分钟没有任何界面，核心已打开原厂界面",
        ),
        (
            "dropbear-down",
            "SSH（:2222）一小时内反复掉线，已到重开上限",
        ),
        (
            "home-exit-down",
            "家里出口 15 分钟没回应，「其余都走家里」已关",
        ),
        ("home-exit-check-failed", "家里出口打开后自检没过，已关回去"),
        // luyaz-core poller.rs (tailnet-poller.md)
        (
            "tailnet-poller",
            "有设备经 Tailscale 持续访问管理接口，息屏更耗电",
        ),
        // luyaz-core lanid/watch.rs (lan-client-id.md §2)
        ("lan-new-device", "新设备连上了热点"),
        // luyaz-core sim_alerts.rs (once per SIM identity epoch)
        ("sim-changed", "SIM 卡换了（卡号/IMSI 变了）"),
        ("sim-stalled", "换卡后 3 分钟还没恢复数据"),
        ("lost-sim-swap", "插入了陌生的卡（不在认可清单里）"),
        ("lost-cmd", "收到了找回短信暗号"),
        ("esim-failed", "eSIM 切换没成功"),
        ("esim-rebooted", "eSIM 切换后已自动重启设备"),
        // luyaz-core card_watch.rs (dual-slot D2/D3): inbox only
        ("sim-standby-changed", "另一个卡槽的卡变了（插入、拔出、换卡或换 profile）"),
        ("voice-card-followed", "电话卡换了卡槽，电话设置已跟过去"),
        ("voice-card-missing", "设定的电话卡不在了，请重新设定"),
        // R18-P2-01 stock anomalies (read-only)
        ("wifi-post-stuck", "原厂 Wi-Fi 后台脚本卡住，在空转"),
        // P-9: a change went ahead without its rollback record on /data
        ("ops-unsaved", "设置照改了，但存不了退回记录：重启后不会自动退回"),
        ("no-service-long", "无服务超过 5 分钟，原厂没有恢复动作"),
        // the regress layer (10-24: tell me when it gets worse)
        ("regress-reboot", "设备意外重启（没有计划重启标记）"),
        ("regress-mem", "数据服务内存比平时高很多"),
        ("regress-mem-abs", "数据服务内存超过上限"),
        ("regress-cellular", "蜂窝数据断了 5 分钟以上"),
        ("regress-egress", "出口（CHILL / Tailscale）不通 5 分钟以上"),
        ("regress-heat", "温度过高（电池 ≥55 °C 或芯片 ≥90 °C）"),
        ("heat-protect", "温度偏高，暂停充电 / CHILL 降档"),
        ("wifi-5g-down", "5G Wi-Fi 停了 5 分钟以上"),
        ("wifi-5g-fallback", "5G Wi-Fi 被停掉，已换到 36 信道"),
        ("wifi-mode-2g-only", "切换射频模式没成功，只开回了 2.4G"),
        ("wifi-mode-down", "切换射频模式没成功，Wi-Fi 没有恢复"),
        (
            "chill-direct-kept",
            "CHILL 恢复后仍是「全部直连」（之前被切成直连）",
        ),
        ("ship-auto-rollback", "新版反复出事，已自动换回旧版并隔离"),
        ("ship-conn-rollback", "新版上机后连不上，已自动换回旧版"),
        (
            "ship-prev-damaged",
            "回滚用的旧版副本损坏，当前版本不受影响",
        ),
        ("regress-power", "待机耗电比平时高"),
        ("regress-power-abs", "待机耗电超过上限"),
        ("regress-recorder", "长期记录停了 10 分钟以上"),
        ("regress-core-down", "数据服务停了 10 分钟以上"),
        ("regress-disk", "存储空间快满了（/data 或 /tmp）"),
        ("regress-blind", "有一类情况连续几天看不见"),
        ("safe-mode", "已进入安全模式，Luya-Z 的服务都没启动"),
        ("at-stranded", "AT 口被自己卡住，数据服务已自行重启"),
    ];
    T.iter()
        .find(|t| t.0 == kind)
        .map_or_else(|| format!("其他告警（{kind}）"), |t| t.1.to_string())
}

/// English for [`kind_label`]: the admin web's alert labels, with the glossary's name for the touch
/// screen (docs/ui-glossary.md §3: Screen UI): the web is to read these
/// instead of keeping its own copy (L2 review R8).
pub fn kind_label_en(kind: &str) -> String {
    const T: &[(&str, &str)] = &[
        ("core-crash", "Data service exited unexpectedly"),
        ("ui-crash", "Screen UI exited unexpectedly"),
        ("web-crash", "Admin pages (luyaz-web) exited unexpectedly"),
        (
            "sentinel-crash",
            "Sentinel (luyaz-sentinel) exited unexpectedly",
        ),
        (
            "ui-gave-up",
            "Screen UI kept failing; stock UI is on screen (hold the bottom-right corner 3 s to retry)",
        ),
        (
            "ui-theme-paused",
            "Automatic light/dark switching on the screen paused until reboot",
        ),
        ("wifi-takeover", "Wi-Fi watchdog turned Wi-Fi back on"),
        (
            "wifi-restore-failed",
            "Wi-Fi watchdog could not turn Wi-Fi on",
        ),
        ("sms-failed", "Alert SMS could not be sent"),
        ("sms-held", "Alert SMS held: the device clock jumped"),
        ("sms-stuck", "Alert SMS stuck: the device does not answer"),
        ("sms-nearly-full", "Device SMS storage nearly full"),
        ("sms-test", "Test SMS"),
        ("agent-silent", "Data service heartbeat stopped; Wi-Fi kept on"),
        ("agent-change", "The agent changed a setting"),
        ("tailscale-gave-up", "Tailscale keeps exiting; automatic restarts paused"),
        ("sms-forward-stuck", "An SMS could not be forwarded; given up"),
        ("sms-forward-queue", "SMS forward queue was damaged; recovered"),
        // luyaz-sentinel (u60-sentinel.md Phase 5)
        (
            "screen-two-uis",
            "Stock UI started next to the screen UI; screen UI stopped, stock UI kept",
        ),
        (
            "screen-hold-expired",
            "Screen held for an update past its deadline; the sentinel took it back",
        ),
        (
            "dropbear-restarted",
            "SSH (:2222) was not listening; started it again",
        ),
        (
            "sentinel-silent",
            "Sentinel heartbeat older than 150 s (screen untouched; alert only)",
        ),
        (
            "screen-empty",
            "No UI on screen for 1 min; the core started the stock UI",
        ),
        (
            "dropbear-down",
            "SSH (:2222) keeps going away; restart limit reached",
        ),
        (
            "home-exit-down",
            "Home exit silent 15 min; \"Rest via home\" turned off",
        ),
        (
            "home-exit-check-failed",
            "Home exit failed its check after turning on; turned back off",
        ),
        (
            "tailnet-poller",
            "A device keeps polling the admin ports over Tailscale (more drain with the screen off)",
        ),
        ("lan-new-device", "A new device joined the hotspot"),
        ("sim-changed", "SIM card changed (ICCID/IMSI)"),
        ("sim-stalled", "No data 3 min after a SIM change"),
        ("lost-sim-swap", "An unrecognised SIM card was inserted"),
        ("lost-cmd", "A find-my-device SMS command was received"),
        ("esim-failed", "eSIM switch did not succeed"),
        (
            "esim-rebooted",
            "Rebooted automatically to finish an eSIM switch",
        ),
        (
            "sim-standby-changed",
            "The other slot's card changed (in, out, another card or profile)",
        ),
        (
            "voice-card-followed",
            "The phone SIM moved slots; the phone setting followed it",
        ),
        ("voice-card-missing", "The chosen phone SIM is gone; set it again"),
        (
            "wifi-post-stuck",
            "Stock Wi-Fi setup script is stuck, spinning",
        ),
        (
            "ops-unsaved",
            "A change went ahead, but its rollback record could not be saved: no rollback after a restart",
        ),
        (
            "no-service-long",
            "No service for 5+ min and the stock firmware did nothing",
        ),
        (
            "regress-reboot",
            "Unexpected reboot (no planned-reboot mark)",
        ),
        ("regress-mem", "Data service memory well above normal"),
        ("regress-mem-abs", "Data service memory over the limit"),
        ("regress-cellular", "Cellular data down for 5+ min"),
        (
            "regress-egress",
            "Route (CHILL / Tailscale) down for 5+ min",
        ),
        ("regress-heat", "Too hot (battery ≥55 °C or chip ≥90 °C)"),
        (
            "heat-protect",
            "Running warm: charging paused / CHILL to eco",
        ),
        ("wifi-5g-down", "5 GHz Wi-Fi down for 5+ min"),
        ("wifi-mode-2g-only", "Radio mode switch failed: 2.4 GHz only"),
        ("wifi-mode-down", "Radio mode switch failed: Wi-Fi did not come back"),
        (
            "wifi-5g-fallback",
            "5 GHz Wi-Fi stopped; moved to channel 36",
        ),
        (
            "chill-direct-kept",
            "CHILL came back on still All direct (it was switched to direct earlier)",
        ),
        (
            "ship-auto-rollback",
            "New build kept failing: old version restored, build quarantined",
        ),
        (
            "ship-conn-rollback",
            "Lost a way in after a new build: old version restored",
        ),
        (
            "ship-prev-damaged",
            "Rollback copy damaged; running version not affected",
        ),
        ("regress-power", "Standby power draw above normal"),
        ("regress-power-abs", "Standby power draw over the limit"),
        ("regress-recorder", "Long-term recorder stalled for 10+ min"),
        ("regress-core-down", "Data service down for 10+ min"),
        ("regress-disk", "Storage almost full (/data or /tmp)"),
        ("regress-blind", "One kind of check has been blind for days"),
        ("safe-mode", "Safe mode on: Luya-Z services not started"),
        ("at-stranded", "AT port stuck on our own command: core restarted"),
    ];
    T.iter()
        .find(|t| t.0 == kind)
        .map_or_else(|| format!("Other alert ({kind})"), |t| t.1.to_string())
}

/// `GET /api/alerts?lang=zh` (the touch screen in Chinese, 11-15): each event's `text` becomes
/// its Chinese body where `detail_zh` words it ("" = the label says it all) and `label_en` goes.
/// The screen reads into 32 KB, so this trades bytes instead of adding a field; without `lang`
/// the reply stays byte for byte what older screens read.
pub fn for_zh_screen(summary: &mut Value) {
    let Some(evs) = summary.get_mut("events").and_then(Value::as_array_mut) else {
        return;
    };
    for e in evs {
        let Some(o) = e.as_object_mut() else { continue };
        o.remove("label_en");
        let zh = match (
            o.get("kind").and_then(Value::as_str),
            o.get("text").and_then(Value::as_str),
        ) {
            (Some(k), Some(t)) => detail_zh(k, t),
            _ => None,
        };
        if let Some(zh) = zh {
            o.insert("text".into(), zh.into());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_event_id_is_queued_once() {
        use super::*;
        let d = std::env::temp_dir().join(format!("u60-alerts-once-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let a = Alerts::at(&d);
        assert!(
            valid_event_id("8559f5dc-17")
                && !valid_event_id("8559f5d-1")
                && !valid_event_id("8559f5dc-")
        );
        assert!(a.add_once("x", "ui-gave-up", "t", 1, 1).is_err());
        let (s1, new1) = a
            .add_once("8559f5dc-1", "ui-gave-up", "gave up", 100, 5)
            .unwrap();
        let (s2, new2) = a
            .add_once("8559f5dc-1", "ui-gave-up", "gave up", 101, 6)
            .unwrap();
        assert_eq!((s1, new1, s2, new2), (1, true, 1, false));
        assert_eq!(a.events()[0].text, "[8559f5dc-1] gave up");
        assert_eq!(a.find_event("8559f5dc-1"), Some(1));
        assert_eq!(a.find_event("8559f5dc-2"), None);
        let _ = fs::remove_dir_all(&d);
    }

    /// A writer killed mid-line, and a lost `seq` (docs/designs/fault-injection.md P1–P3).
    #[test]
    fn a_torn_queue_or_lost_seq_loses_no_event() {
        use super::*;
        let d = std::env::temp_dir().join(format!("u60-alerts-torn-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let a = Alerts::at(&d);
        assert_eq!(a.add("core-crash", "one", 100, 5).unwrap(), 1);
        let mut q = fs::OpenOptions::new()
            .append(true)
            .open(d.join("queue"))
            .unwrap();
        std::io::Write::write_all(&mut q, b"2\t101\t6\tcore-cra").unwrap();
        drop(q);
        fs::write(d.join("seq"), "2\n").unwrap();
        assert_eq!(a.add("core-crash", "after torn", 102, 7).unwrap(), 3);
        let seqs: Vec<u64> = a.events().iter().map(|e| e.seq).collect();
        assert_eq!(
            seqs,
            [1, 3],
            "the torn line is skipped, the new one is whole"
        );
        fs::write(d.join("seq"), "").unwrap();
        assert_eq!(a.add("core-crash", "after lost seq", 103, 8).unwrap(), 4);
        fs::write(d.join(".seq.tmp"), "junk").unwrap();
        a.write_whole("seq", "4\n").unwrap();
        assert!(!d.join(".seq.tmp").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn kind_labels_as_the_screen_had_them() {
        use super::{kind_label, kind_label_en};
        assert_eq!(kind_label("core-crash"), "数据服务意外退出，已自动重启");
        assert_eq!(
            kind_label("ui-gave-up"),
            "触屏界面反复打不开，已换回原厂界面（长按屏幕右下角 3 秒重试）"
        );
        assert_eq!(kind_label("sms-test"), "测试短信");
        // dual-slot-removable.md R6/D8 ④: a single-slot card swap reads as before
        assert_eq!(kind_label("sim-changed"), "SIM 卡换了（卡号/IMSI 变了）");
        assert_eq!(kind_label_en("sim-changed"), "SIM card changed (ICCID/IMSI)");
        assert_eq!(kind_label("something-new"), "其他告警（something-new）");
        assert_eq!(kind_label(""), "其他告警（）");
    }

    use super::*;

    #[test]
    fn every_kind_has_english_without_cjk() {
        use super::{kind_label, kind_label_en};

        let kinds = [
            "core-crash",
            "ui-crash",
            "web-crash",
            "sentinel-crash",
            "ui-gave-up",
            "ui-theme-paused",
            "wifi-takeover",
            "wifi-restore-failed",
            "sms-failed",
            "sms-held",
            "sms-stuck",
            "sms-nearly-full",
            "sms-test",
            "sim-changed",
            "sim-stalled",
            "lost-sim-swap",
            "lost-cmd",
            "esim-failed",
            "esim-rebooted",
            "sim-standby-changed",
            "voice-card-followed",
            "voice-card-missing",
            "wifi-post-stuck",
            "wifi-mode-2g-only",
            "wifi-mode-down",
            "no-service-long",
            "ops-unsaved",
            "regress-reboot",
            "regress-mem",
            "regress-mem-abs",
            "regress-cellular",
            "regress-egress",
            "regress-power",
            "regress-power-abs",
            "regress-recorder",
            "regress-core-down",
            "regress-disk",
            "regress-blind",
            "safe-mode",
            "at-stranded",
        ];
        for k in kinds {
            let en = kind_label_en(k);
            assert!(
                !kind_label(k).starts_with("其他告警"),
                "{k} has no Chinese label"
            );
            assert!(!en.starts_with("Other alert"), "{k} has no English label");
            assert!(
                !has_cjk(&en) && !en.ends_with('.') && !en.contains("Please"),
                "{k}: {en}"
            );
        }
        assert_eq!(
            kind_label_en("core-crash"),
            "Data service exited unexpectedly"
        );
        assert_eq!(
            kind_label_en("something-new"),
            "Other alert (something-new)"
        );
    }

    /// The touch screen reads /api/alerts into a 32 KB buffer (luyaz-ui
    /// data/alerts.rs) and truncates silently; 50 events of the longest
    /// label with a full 120-character text must still fit with room to spare.
    #[test]
    fn fifty_longest_events_fit_the_screen_buffer() {
        let a = scratch("size");
        let text = "x".repeat(120);
        let mut q = String::new();
        for i in 1..=60u64 {
            q.push_str(&format!(
                "{i}\t1758600000\t4294967295\tui-gave-up\t{text}\n"
            ));
        }
        fs::write(a.path("queue"), q).unwrap();
        a.write_whole("sms-to", "+12345678901234567890\n").unwrap();
        let sms: String = (1..=20u64)
            .map(|i| format!("1758600000\t{i}\tui-gave-up\tsuppressed-abroad\n"))
            .collect();
        fs::write(a.path("sms-log"), sms).unwrap();
        let body =
            json!({"ok": true, "data": a.summary(1_758_700_000, Some(1), 28800)}).to_string();
        assert_eq!(
            a.summary(1_758_700_000, Some(1), 28800)["events"]
                .as_array()
                .unwrap()
                .len(),
            EVENTS_SHOWN
        );
        let before = body.matches(r#","label_en":""#).count();
        let en_bytes: usize = body
            .split(r#""label_en":""#)
            .skip(1)
            .map(|r| r.find('"').unwrap() + 14)
            .sum();
        eprintln!(
            "alerts: {} bytes before L2, {} after ({before} events)",
            body.len() - en_bytes,
            body.len()
        );
        assert!(body.len() < 24 * 1024, "{} bytes", body.len());
        // the Chinese screen (?lang=zh): Chinese bodies, no label_en; never bigger
        let mut zh = a.summary(1_758_700_000, Some(1), 28800);
        for_zh_screen(&mut zh);
        let zh = json!({"ok": true, "data": zh}).to_string();
        assert!(
            zh.len() < body.len(),
            "{} vs {} bytes",
            zh.len(),
            body.len()
        );
        let _ = fs::remove_dir_all(&a.dir);
    }

    #[test]
    fn add_appends_with_seq_and_trims() {
        let d = std::env::temp_dir().join(format!("u60-alerts-add-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let a = Alerts::at(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("seq"), "41\n").unwrap();
        assert_eq!(
            a.add("sms-forward-stuck", "SMS 7\theld\u{4e2d}", 1_758_600_000, 5)
                .unwrap(),
            42
        );
        let ev = a.events();
        assert_eq!(ev.len(), 1);
        assert_eq!(
            (ev[0].seq, ev[0].kind.as_str(), ev[0].text.as_str()),
            (42, "sms-forward-stuck", "SMS 7held")
        );
        assert!(a.add("Bad Kind", "x", 0, 0).is_err());
        for _ in 0..300 {
            a.add("sms-forward-stuck", "x", 0, 0).unwrap();
        }
        let ev = a.events();
        assert!(ev.len() <= QUEUE_TRIM_AT && ev.len() >= QUEUE_KEEP);
        assert_eq!(ev.last().unwrap().seq, 342);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn queue_parser_keeps_good_lines_and_skips_the_rest() {
        let text = "1\t1758600000\t42\tweb-crash\texit 139 (SIGSEGV)\n\
                    garbage line\n\
                    2\t35392498\t7\twifi-takeover\tagent silent 300s, AP off; forcing Wi-Fi on\n\
                    3\t1758600100\t99\tBad_Kind\tx\n\
                    4\t1758600200\t120\tcore-crash\ttoo\tmany\n\
                    5\t1758600300\t130\tsms-failed\tresult=5\n\
                    6\t17586";
        let ev = parse_queue(text);
        assert_eq!(ev.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2, 5]);
        assert_eq!(ev[1].kind, "wifi-takeover");
        assert_eq!(ev[1].uptime, 7);
    }

    #[test]
    fn sms_log_parser() {
        let log = parse_sms_log("1758600000\t1\tweb-crash\tsent\nbad\n1758600001\t2\tx\t\n");
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].result, "sent");
    }

    #[test]
    fn names() {
        assert_eq!(
            clean_name(" U60Pro全球版 \n").as_deref(),
            Some("U60Pro全球版")
        );
        assert_eq!(clean_name("  "), None);
        assert_eq!(clean_name("a\tb"), None);
        assert_eq!(
            clean_name(&"名".repeat(NAME_MAX)).map(|n| n.chars().count()),
            Some(NAME_MAX)
        );
        assert_eq!(clean_name(&"名".repeat(NAME_MAX + 1)), None);
    }

    #[test]
    fn numbers() {
        assert!(valid_number("+8612300000000"));
        assert!(valid_number("12300000000"));
        assert!(!valid_number(""));
        assert!(!valid_number("+"));
        assert!(!valid_number("138\"},{\"x"));
        assert!(!valid_number("+123456789012345678901"));
        assert!(!valid_number("12a45"));
    }

    fn scratch(name: &str) -> Alerts {
        let dir = std::env::temp_dir().join(format!("u60-alerts-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let a = Alerts::at(&dir);
        a.ensure_dir().unwrap();
        a
    }

    #[test]
    fn unread_follows_the_read_cursor_and_clock_is_flagged() {
        let a = scratch("unread");
        fs::write(
            a.path("queue"),
            "7\t1758600000\t42\tweb-crash\tA\n8\t35392498\t7\twifi-takeover\tB\n",
        )
        .unwrap();
        assert_eq!(a.unread(), 2);
        a.write_whole("read", "7\n").unwrap();
        assert_eq!(a.unread(), 1);

        let s = a.summary(1_758_600_500, Some(500), 28800);
        assert_eq!(s["unread"], 1);
        // Newest first; the pre-NTP event has no wall time.
        assert_eq!(s["events"][0]["seq"], 8);
        assert!(s["events"][0]["time"].is_null());
        assert_eq!(s["events"][1]["time"], 1_758_600_000i64);
        assert_eq!(s["sms"]["configured"], false);
        let _ = fs::remove_dir_all(&a.dir);
    }

    #[test]
    fn sent_in_the_last_day_counts_only_sent() {
        let a = scratch("sent");
        let now = 1_758_700_000i64;
        fs::write(
            a.path("sms-log"),
            format!(
                "{}\t1\ta\tsent\n{}\t2\tb\tsent\n{}\t3\tc\tfailed\n{}\t4\td\tsuppressed-rate\n",
                now - 90_000,
                now - 100,
                now - 50,
                now - 10
            ),
        )
        .unwrap();
        a.write_whole("sms-to", "+8612300000000\n").unwrap();
        let s = a.summary(now, None, 28800);
        assert_eq!(s["sms"]["sent_24h"], 1);
        assert_eq!(s["sms"]["configured"], true);
        assert_eq!(s["sms"]["recent"][0]["result"], "suppressed-rate");
        // the web shows the record by these, not by a table of its own
        assert_eq!(s["sms"]["recent"][0]["label"], kind_label("d"));
        assert_eq!(s["sms"]["recent"][0]["label_en"], "Other alert (d)");
        let _ = fs::remove_dir_all(&a.dir);
    }

    /// The one judgement the alert SMS and the SMS forwarder share: `abroad` or `roaming`.
    #[test]
    fn away_from_home_is_abroad_or_roaming() {
        let a = scratch("away");
        assert!(!a.away_from_home());
        a.set_flag(sms::ROAMING_FLAG, true).unwrap();
        assert!(a.away_from_home());
        a.set_flag(sms::ROAMING_FLAG, false).unwrap();
        a.set_flag("abroad", true).unwrap();
        assert!(a.away_from_home());
        a.set_flag("abroad", false).unwrap();
        assert!(!a.away_from_home());
        let _ = fs::remove_dir_all(&a.dir);
    }

    #[test]
    fn flags_toggle_and_removing_a_missing_flag_is_fine() {
        let a = scratch("flags");
        a.set_flag("abroad", false).unwrap();
        a.set_flag("abroad", true).unwrap();
        assert!(a.exists("abroad"));
        a.set_flag("abroad", false).unwrap();
        assert!(!a.exists("abroad"));
        let _ = fs::remove_dir_all(&a.dir);
    }

    /// Same test as the core's health checks.
    fn has_cjk(s: &str) -> bool {
        s.chars().any(|c| {
            matches!(c as u32,
                0x2E80..=0x2FFF | 0x3000..=0x303F | 0x3040..=0x30FF | 0x3100..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
        })
    }

    #[test]
    fn summary_carries_the_offset_it_is_given() {
        let a = scratch("offset");
        assert_eq!(a.summary(1_758_600_500, None, 19800)["utc_offset"], 19800);
        let _ = fs::remove_dir_all(&a.dir);
    }

    fn cursor_fixture(name: &str) -> Alerts {
        let mut a = scratch(name);
        a.offset = None;
        fs::write(a.path("seq"), "0\n").unwrap();
        a.offset = Some(28800);
        for i in 0..5 {
            a.add("web-crash", &format!("e{i}"), 1_758_600_000 + i, 10)
                .unwrap();
        }
        a
    }

    #[test]
    fn summary_without_since_is_unchanged() {
        // R7: the touch screen, the web and doctor read this; it must stay byte for byte.
        let a = scratch("snapshot");
        fs::write(
            a.path("queue"),
            "1\t1758600000\t42\tweb-crash\tA\n2\t35392498\t7\twifi-takeover\tB\n",
        )
        .unwrap();
        fs::write(a.path("offsets"), "1\t28800\n").unwrap();
        fs::write(a.path("read"), "1\n").unwrap();
        fs::write(a.path("sms-log"), "1758600001\t1\tweb-crash\tsent\n").unwrap();
        let got = a.summary(1_758_600_500, Some(9), 28800).to_string();
        assert_eq!(got, SNAPSHOT, "{got}");
        let _ = fs::remove_dir_all(&a.dir);
    }

    const SNAPSHOT: &str = r#"{"clock_set":true,"events":[{"kind":"wifi-takeover","label":"Wi-Fi 看门狗重新打开了 Wi-Fi","label_en":"Wi-Fi watchdog turned Wi-Fi back on","seq":2,"text":"B","time":null,"unread":true,"uptime":7},{"kind":"web-crash","label":"管理网页意外退出，已自动重启","label_en":"Admin pages (luyaz-web) exited unexpectedly","seq":1,"text":"A","time":1758600000,"unread":false,"uptime":42}],"read":1,"sms":{"abroad_allowed":false,"abroad_now":false,"configured":false,"number":null,"processed":0,"recent":[{"kind":"web-crash","label":"管理网页意外退出，已自动重启","label_en":"Admin pages (luyaz-web) exited unexpectedly","result":"sent","seq":1,"time":1758600001}],"sent_24h":1},"unread":1,"uptime_now":9,"utc_offset":28800}"#;

    #[test]
    fn the_chinese_screen_gets_chinese_bodies_and_fewer_bytes() {
        let a = scratch("zh-screen");
        fs::write(
            a.path("queue"),
            "1\t1758600000\t42\theat-protect\t[34d373b7-9899371]  45 C 54 C\n\
             2\t1758600001\t43\thome-exit-down\t 15 \n\
             3\t1758600002\t44\tweb-crash\tA\n",
        )
        .unwrap();
        let mut s = a.summary(1_758_600_500, Some(9), 28800);
        let plain = s.to_string();
        for_zh_screen(&mut s);
        let body = |seq: u64| {
            let e = s["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["seq"] == seq)
                .unwrap();
            assert!(e.get("label_en").is_none() && e["label"].is_string());
            e["text"].clone()
        };
        assert_eq!(body(1), "电池 45 °C、芯片 54 °C");
        assert_eq!(
            body(2),
            "",
            "a scrap the label already says: nothing to add"
        );
        assert_eq!(body(3), "A", "no wording: the raw text");
        assert!(s.to_string().len() < plain.len());
        let _ = fs::remove_dir_all(&a.dir);
    }

    #[test]
    fn cursor_pages_in_order_with_next() {
        let a = cursor_fixture("cursor");
        let r = a.since(0, 2, 1_758_600_500, 28800);
        let seqs: Vec<u64> = r["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, vec![1, 2]);
        assert_eq!(
            (r["next"].as_u64(), r["more"].as_bool(), r["gap"].as_bool()),
            (Some(2), Some(true), Some(false))
        );
        assert_eq!(r["events"][0]["offset"], 28800);
        let r = a.since(4, 20, 1_758_600_500, 28800);
        assert_eq!(r["events"].as_array().unwrap().len(), 1);
        assert_eq!(
            (r["next"].as_u64(), r["more"].as_bool()),
            (Some(5), Some(false))
        );
        let r = a.since(5, 20, 1_758_600_500, 28800);
        assert!(r["events"].as_array().unwrap().is_empty());
        assert_eq!(
            (r["next"].as_u64(), r["gap"].as_bool()),
            (Some(5), Some(false))
        );
        // limit is clamped
        assert_eq!(a.since(0, 0, 0, 0)["events"].as_array().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&a.dir);
    }

    #[test]
    fn cursor_reports_a_gap_and_a_reset() {
        let a = cursor_fixture("gap");
        let q = fs::read_to_string(a.path("queue")).unwrap();
        fs::write(
            a.path("queue"),
            q.lines()
                .skip(2)
                .map(|l| format!("{l}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let r = a.since(1, 20, 0, 0);
        assert_eq!(
            (r["gap"].as_bool(), r["events"][0]["seq"].as_u64()),
            (Some(true), Some(3))
        );
        assert_eq!(a.since(2, 20, 0, 0)["gap"], false);
        let r = a.since(99, 20, 0, 0);
        assert_eq!(
            (r["gap"].as_bool(), r["events"][0]["seq"].as_u64()),
            (Some(true), Some(3))
        );
        let _ = fs::remove_dir_all(&a.dir);
    }

    #[test]
    fn a_late_sms_result_shows_after_the_cursor_moved() {
        // R6: the result is logged under the old seq; the snapshot still has it.
        let a = cursor_fixture("sms");
        let next = a.since(0, 50, 0, 0)["next"].as_u64().unwrap();
        fs::write(a.path("sms-log"), "1758600009\t2\tweb-crash\tsent\n").unwrap();
        let r = a.since(next, 50, 0, 0);
        assert!(r["events"].as_array().unwrap().is_empty());
        assert_eq!(
            (r["sms"][0]["seq"].as_u64(), r["sms"][0]["result"].as_str()),
            (Some(2), Some("sent"))
        );
        let _ = fs::remove_dir_all(&a.dir);
    }

    #[test]
    fn offsets_are_a_side_file_and_follow_the_trim() {
        let a = cursor_fixture("offsets");
        // queue keeps 5 columns: the parser every old reader uses sees all of them
        let q = fs::read_to_string(a.path("queue")).unwrap();
        assert_eq!(parse_queue(&q).len(), 5);
        assert!(q.lines().all(|l| l.split('\t').count() == 5));
        // a writer without an offset (alert-lib.sh, the sentinel's fallback): unknown
        let mut b = Alerts::at(&a.dir);
        b.offset = None;
        let s = b.add("web-crash", "x", 0, 0).unwrap();
        assert!(a.since(s - 1, 1, 0, 0)["events"][0]["offset"].is_null());
        for _ in 0..400 {
            a.add("web-crash", "x", 0, 0).unwrap();
        }
        let first = a.events()[0].seq;
        let offs = a.offsets();
        assert!(offs.len() <= QUEUE_TRIM_AT);
        assert!(offs.keys().all(|&s| s >= first));
        assert_eq!(offs.get(&a.events().last().unwrap().seq), Some(&28800));
        let _ = fs::remove_dir_all(&a.dir);
    }
}
