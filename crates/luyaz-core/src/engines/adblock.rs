//! Whole-home ad blocking at the router's DNS (docs/research/ext-1220-adblock.md). Off by default.
//!
//! The work is `touch-ui/scripts/adblock.sh` (`/data/luyaz/scripts/adblock.sh`): it owns the rule list
//! (`/data/luyaz/adblock/rules.conf`, sanitised, never the download itself), the two conf-dir files
//! dnsmasq reads (`luyaz-adblock.conf`: `address=/d/`, `luyaz-adblock-allow.conf`: `server=/d/#`), the
//! forced-DNS nft table `ip luyaz_adblock` (prerouting only, never an output hook) and every dnsmasq
//! restart it takes (the same lock as chill.sh's). The core is the switchboard around it:
//!
//! - the API ([`crate::api::adblock`]) turns a request into one script verb and reads the state back;
//! - this loop ([`spawn`], every [`TICK_S`]) puts the RAM state back after a boot (`/tmp` is gone),
//!   ends a pause when it runs out, heals the nft table now and then, takes both pieces out the
//!   moment SAFE mode shows up, and pulls the rule lists: only while the switch is on, only at home
//!   (not roaming or abroad), the first time at once and then weekly. A failed pull is the script's
//!   to back off; this loop also keeps [`TRY_S`] between tries.
//! - the count shown is `dns_local_answered` from `ubus call dnsmasq metrics` (no `log-queries`),
//!   added up here since the core started and only while the blocking is in place. It is every answer
//!   dnsmasq gives itself — blocked names and the router's own host names alike — so it is an upper
//!   bound on what was blocked, and it cannot say which names or which devices.
//!
//! What it cannot block, and says so on screen: encrypted DNS (iCloud Private Relay, a browser's or
//! Android's private DNS, an app's own DoH) never reaches dnsmasq, IPv6 DNS to a server of the
//! client's own choice (the redirect is IPv4 only: dnsmasq listens on 192.168.0.1 only), and ads served
//! from the same name as the content.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

pub const DIR: &str = "/data/luyaz/adblock";
pub const SCRIPT: &str = "/data/luyaz/scripts/adblock.sh";
pub const SAFE: &str = "/data/luyaz/SAFE";
pub const RUNTIME: &str = "/tmp/dnsmasq.d/luyaz-adblock.conf";
const CONF_DIR: &str = "/tmp/dnsmasq.d";
const CHILL_STATE: &str = "/tmp/chill.state";

pub const TICK_S: u64 = 60;
const FIRST_TICK_S: u64 = 30;
/// the rule lists are pulled again after this long
pub const WEEK_S: i64 = 7 * 86400;
/// a healing `apply` (the nft table, a lost conf file) at most this often
const HEAL_S: i64 = 600;
/// between two tries to pull the lists (the script adds its own back-off on top)
const TRY_S: i64 = 1800;
pub const MAX_ALLOW: usize = 200;

/// A refresh is running (the API's "update now", or the weekly one).
pub static FETCHING: AtomicBool = AtomicBool::new(false);

// ---- pure parts ----

/// What the state files on `/data` (and the RAM copy) say right now.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Files {
    pub on: bool,
    /// 0 = not paused; otherwise the epoch the pause ends (a pause that is over reads as 0)
    pub pause_until: i64,
    pub has_rules: bool,
    pub count: u64,
    /// 0 = never
    pub updated: i64,
    pub safe: bool,
    /// the conf-dir rule file is in place
    pub runtime: bool,
    /// the owner's extra allow-list
    pub allow: Vec<String>,
    /// the script's last complaint, if any
    pub error: Option<String>,
}

fn first_num(p: &Path) -> i64 {
    std::fs::read_to_string(p)
        .ok()
        .and_then(|s| {
            s.lines()
                .next()
                .map(|l| l.chars().filter(char::is_ascii_digit).collect::<String>())
        })
        .and_then(|d| d.parse().ok())
        .unwrap_or(0)
}

fn meta_num(text: &str, key: &str) -> i64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

impl Files {
    pub fn read(dir: &Path, runtime: &Path, safe: &Path, now: i64) -> Files {
        let meta = std::fs::read_to_string(dir.join("meta")).unwrap_or_default();
        let until = first_num(&dir.join("pause"));
        Files {
            on: dir.join("on").exists(),
            pause_until: if until > now { until } else { 0 },
            has_rules: std::fs::metadata(dir.join("rules.conf")).is_ok_and(|m| m.len() > 0),
            count: meta_num(&meta, "count").max(0) as u64,
            updated: meta_num(&meta, "updated").max(0),
            safe: safe.exists(),
            runtime: runtime.exists(),
            allow: std::fs::read_to_string(dir.join("allow.txt"))
                .unwrap_or_default()
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
            error: std::fs::read_to_string(dir.join("last.err"))
                .ok()
                .and_then(|s| s.lines().next().map(|l| l.trim().to_owned()))
                .filter(|l| !l.is_empty()),
        }
    }

    pub fn at(root: &str, now: i64) -> Files {
        let p = |s: &str| PathBuf::from(format!("{root}{s}"));
        Files::read(&p(DIR), &p(RUNTIME), &p(SAFE), now)
    }

    /// blocking is what the files ask for
    pub fn want_active(&self) -> bool {
        self.on && !self.safe && self.pause_until == 0 && self.has_rules
    }

    /// The state word the API and the screens use.
    pub fn state(&self) -> &'static str {
        if self.safe {
            "safe"
        } else if !self.on {
            "off"
        } else if self.pause_until > 0 {
            "paused"
        } else if !self.has_rules {
            "norules"
        } else {
            "active"
        }
    }
}

/// `adblock.sh status`: `key=value` lines.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ScriptStatus {
    pub nft: bool,
    pub runtime: bool,
    /// failed pulls in a row
    pub fails: u32,
    pub err: String,
}

pub fn parse_status(text: &str) -> ScriptStatus {
    let get = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('=')))
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    ScriptStatus {
        nft: get("nft") == "1",
        runtime: get("runtime") == "1",
        fails: get("fail")
            .split_whitespace()
            .nth(1)
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
        err: get("err"),
    }
}

/// 06:00 of the next morning, in the device's clock (local time labelled UTC). Before 06:00 it is
/// today's, unless that is under five minutes away.
pub fn next_morning(now: i64) -> i64 {
    let six = now.div_euclid(86400) * 86400 + 6 * 3600;
    if now + 300 <= six { six } else { six + 86400 }
}

/// A domain name the way adblock.sh's `valid_domains` takes it: lower-case, ≤ 253 bytes, at least
/// two labels of 1–63 `[a-z0-9-]` not starting or ending with `-`, the last one starting with a letter.
pub fn clean_domain(s: &str) -> Option<String> {
    let d = s.trim().to_ascii_lowercase();
    if d.is_empty() || d.len() > 253 {
        return None;
    }
    let labels: Vec<&str> = d.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    let ok = labels.iter().all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    let last = labels[labels.len() - 1];
    (ok && last.as_bytes()[0].is_ascii_lowercase()).then_some(d)
}

/// The owner's allow-list as typed (commas, spaces, new lines), checked: `Err` names the first bad entry.
pub fn parse_allow(input: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for t in input.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        if t.is_empty() {
            continue;
        }
        let d = clean_domain(t).ok_or_else(|| t.chars().take(60).collect::<String>())?;
        if !out.contains(&d) {
            out.push(d);
        }
    }
    if out.len() > MAX_ALLOW {
        return Err(format!("more than {MAX_ALLOW} entries"));
    }
    out.sort();
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Apply,
    Teardown,
    Update,
}

/// What the loop knows, for [`decide`].
#[derive(Debug, Clone)]
pub struct Facts {
    pub now: i64,
    pub f: Files,
    pub away: bool,
    /// seconds since the last apply this loop ran (`None` = never since the core started)
    pub since_apply: Option<i64>,
    pub since_try: Option<i64>,
    /// that apply failed: the next one waits [`HEAL_S`] (every try restarts dnsmasq)
    pub failed: bool,
}

pub fn decide(x: &Facts) -> Vec<Act> {
    let f = &x.f;
    if f.safe {
        // SAFE: both pieces out, once (the core is not normally up in SAFE; this is the owner
        // switching it on under a running core)
        return if f.runtime || x.since_apply.is_none() {
            vec![Act::Teardown]
        } else {
            vec![]
        };
    }
    let mut v = Vec::new();
    let due = x.since_apply.is_none_or(|s| s >= HEAL_S);
    if (f.want_active() != f.runtime && (!x.failed || due)) || ((f.on || f.runtime) && due) {
        v.push(Act::Apply);
    }
    let stale = !f.has_rules || x.now - f.updated >= WEEK_S;
    if f.on && !x.away && stale && x.since_try.is_none_or(|s| s >= TRY_S) {
        v.push(Act::Update);
    }
    v
}

// ---- local answer count ----

#[derive(Default)]
struct Stats {
    prev: Option<u64>,
    total: u64,
}

static STATS: Mutex<Stats> = Mutex::new(Stats {
    prev: None,
    total: 0,
});

/// A new reading of dnsmasq's `dns_local_answered` (it restarts from 0 with every dnsmasq restart:
/// a smaller number is a new count, not a negative one).
fn add_reading(s: &mut Stats, now: u64) {
    let d = match s.prev {
        Some(p) if now >= p => now - p,
        Some(_) => now,
        None => 0,
    };
    s.total += d;
    s.prev = Some(now);
}

pub fn local_answers() -> u64 {
    STATS.lock().map(|s| s.total).unwrap_or(0)
}

fn metrics_local_answered(json_text: &str) -> Option<u64> {
    serde_json::from_str::<Value>(json_text).ok()?["dns_local_answered"].as_u64()
}

fn sample(active: bool) {
    let Ok(mut s) = STATS.lock() else { return };
    if !active {
        // the baseline is only good for as long as the blocking stays in place
        s.prev = None;
        return;
    }
    drop(s);
    let out = Command::new("ubus")
        .args(["call", "dnsmasq", "metrics"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    if let Ok(o) = out
        && let Some(n) = metrics_local_answered(&String::from_utf8_lossy(&o.stdout))
        && let Ok(mut s) = STATS.lock()
    {
        add_reading(&mut s, n);
    }
}

// ---- running the script ----

fn env_for(root: &str) -> Vec<(&'static str, String)> {
    if root.is_empty() {
        return Vec::new();
    }
    vec![
        ("ADB_DIR", format!("{root}{DIR}")),
        ("ADB_CONF_DIR", format!("{root}{CONF_DIR}")),
        ("ADB_SAFE", format!("{root}{SAFE}")),
        ("ADB_CHILL_STATE", format!("{root}{CHILL_STATE}")),
        ("ADB_LOCK", format!("{root}/tmp/adblock.lock")),
        ("ADB_UPD_LOCK", format!("{root}/tmp/adblock.update.lock")),
        (
            "DNSMASQ_RESTART_LOCK",
            format!("{root}/tmp/dnsmasq.restart.lock"),
        ),
    ]
}

/// `sh adblock.sh <args>` as a child (never sourced), killed after `secs`: (exit code, stdout +
/// stderr), or why it did not run. Blocking: call it from `spawn_blocking` or a thread of its own.
pub fn run_script(
    root: &str,
    args: &[&str],
    stdin: Option<&str>,
    secs: u64,
) -> Result<(i32, String), &'static str> {
    use std::io::{Read, Write};
    let script = format!("{root}{SCRIPT}");
    if !Path::new(&script).is_file() {
        return Err("script_missing");
    }
    let mut cmd = Command::new("sh");
    cmd.arg(&script)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env_for(root) {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|_| "spawn_failed")?;
    if let (Some(text), Some(mut w)) = (stdin, child.stdin.take()) {
        let _ = w.write_all(text.as_bytes());
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    let code = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timeout");
            }
            Err(_) => return Err("spawn_failed"),
        }
    };
    let mut text = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut text);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut text);
    }
    text.truncate(text.floor_char_boundary(16 * 1024));
    Ok((code, text))
}

/// The weekly / first pull, on a thread of its own (it can take minutes; it is never overlapped).
/// `force` = the owner asked.
pub fn start_update(root: String, force: bool) -> bool {
    if FETCHING.swap(true, Ordering::SeqCst) {
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name("adblock-update".into())
        .spawn(move || {
            let args: &[&str] = if force {
                &["update", "force"]
            } else {
                &["update"]
            };
            match run_script(&root, args, None, 330) {
                Ok((c, t)) => eprintln!(
                    "[adblock] update: exit {c}: {}",
                    t.trim().lines().last().unwrap_or("")
                ),
                Err(e) => eprintln!("[adblock] update: {e}"),
            }
            FETCHING.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        FETCHING.store(false, Ordering::SeqCst);
        return false;
    }
    true
}

pub fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn away_from_home(root: &str) -> bool {
    luyaz_api::alerts::Alerts::at(Path::new(&format!("{root}{}", luyaz_api::alerts::DIR)))
        .away_from_home()
}

/// What the loop remembers from one tick to the next.
#[derive(Default)]
struct Last {
    apply: Option<i64>,
    failed: bool,
    try_at: Option<i64>,
}

fn tick(root: &str, last: &mut Last) {
    let now = now_epoch();
    let f = Files::at(root, now);
    let safe = f.safe;
    let facts = Facts {
        now,
        away: away_from_home(root),
        since_apply: last.apply.map(|t| now - t),
        since_try: last.try_at.map(|t| now - t),
        failed: last.failed,
        f,
    };
    for act in decide(&facts) {
        match act {
            Act::Teardown | Act::Apply => {
                let verb = if act == Act::Teardown {
                    "teardown"
                } else {
                    "apply"
                };
                let r = run_script(root, &[verb], None, 40);
                last.failed = !matches!(r, Ok((0, _)));
                match r {
                    Ok((0, _)) => {}
                    Ok((c, t)) => eprintln!(
                        "[adblock] {verb}: exit {c}: {}",
                        t.trim().lines().last().unwrap_or("")
                    ),
                    Err(e) => eprintln!("[adblock] {verb}: {e}"),
                }
                last.apply = Some(now);
            }
            Act::Update => {
                last.try_at = Some(now);
                start_update(root.to_owned(), false);
            }
        }
    }
    sample(Files::at(root, now_epoch()).runtime && !safe);
}

/// The loop: a first look [`FIRST_TICK_S`] after the core starts (the boot restore), then every [`TICK_S`].
pub fn spawn() {
    let _ = std::thread::Builder::new()
        .name("adblock".into())
        .spawn(|| {
            let root = crate::state::host_path("");
            std::thread::sleep(Duration::from_secs(FIRST_TICK_S));
            let mut last = Last::default();
            loop {
                tick(&root, &mut last);
                std::thread::sleep(Duration::from_secs(TICK_S));
            }
        });
}

/// The state as the API and the screens read it. `script` is `adblock.sh status` when it could be run.
pub fn view(root: &str, script: Option<&ScriptStatus>) -> Value {
    let now = now_epoch();
    let f = Files::at(root, now);
    let st = f.state();
    let nft = script.is_some_and(|s| s.nft);
    let err = script
        .map(|s| s.err.clone())
        .filter(|e| !e.is_empty())
        .or_else(|| f.error.clone());
    json!({
        "state": st,
        "on": f.on,
        "pause_until": (f.pause_until > 0).then_some(f.pause_until),
        "rules": f.count,
        "rules_missing": f.on && !f.has_rules,
        "updated": (f.updated > 0).then_some(f.updated),
        "runtime": script.map_or(f.runtime, |s| s.runtime),
        "forced_dns": nft,
        "local_answers": local_answers(),
        "allow": f.allow,
        "error": err,
        "fetch_failures": script.map_or(0, |s| s.fails),
        "fetching": FETCHING.load(Ordering::SeqCst),
        "away": away_from_home(root),
        "now": now,
        "script": script.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(f: Files) -> Facts {
        Facts {
            now: 10_000_000,
            f,
            away: false,
            since_apply: Some(5),
            since_try: Some(5),
            failed: false,
        }
    }
    fn on_files() -> Files {
        Files {
            on: true,
            has_rules: true,
            count: 166_000,
            updated: 10_000_000 - 100,
            ..Files::default()
        }
    }

    #[test]
    fn default_is_off_and_does_nothing() {
        let mut x = facts(Files::default());
        assert_eq!(Files::default().state(), "off");
        assert!(decide(&x).is_empty());
        x.since_apply = None;
        assert!(
            decide(&x).is_empty(),
            "nothing on, nothing in place: even the first look leaves it alone"
        );
    }

    #[test]
    fn on_with_rules_applies_until_it_is_in_place() {
        let mut x = facts(on_files());
        assert_eq!(decide(&x), vec![Act::Apply]);
        x.f.runtime = true;
        assert!(decide(&x).is_empty());
        x.since_apply = Some(HEAL_S);
        assert_eq!(decide(&x), vec![Act::Apply], "the heal");
        x.since_apply = None;
        assert_eq!(decide(&x), vec![Act::Apply], "the boot restore");
    }

    #[test]
    fn a_failed_apply_is_not_retried_every_tick() {
        let mut x = facts(on_files());
        x.failed = true;
        assert!(decide(&x).is_empty());
        x.since_apply = Some(HEAL_S);
        assert_eq!(decide(&x), vec![Act::Apply]);
    }

    #[test]
    fn a_pause_takes_it_out_and_its_end_puts_it_back() {
        let mut x = facts(Files {
            runtime: true,
            pause_until: 10_000_600,
            ..on_files()
        });
        assert_eq!(x.f.state(), "paused");
        assert_eq!(decide(&x), vec![Act::Apply]);
        x.f.runtime = false;
        assert!(decide(&x).is_empty());
        // over: Files::read reads an ended pause as 0
        x.f.pause_until = 0;
        assert_eq!(decide(&x), vec![Act::Apply]);
    }

    #[test]
    fn the_switch_off_takes_the_rules_out() {
        let x = facts(Files {
            on: false,
            runtime: true,
            has_rules: true,
            ..Files::default()
        });
        assert_eq!(decide(&x), vec![Act::Apply]);
    }

    #[test]
    fn safe_tears_down_once() {
        let mut x = facts(Files {
            safe: true,
            runtime: true,
            ..on_files()
        });
        assert_eq!(x.f.state(), "safe");
        assert_eq!(decide(&x), vec![Act::Teardown]);
        x.f.runtime = false;
        assert!(decide(&x).is_empty());
        x.since_apply = None;
        assert_eq!(decide(&x), vec![Act::Teardown]);
        // and never a fetch in SAFE
        assert!(!decide(&x).contains(&Act::Update));
    }

    #[test]
    fn first_time_pulls_at_once_then_weekly() {
        let mut x = facts(Files {
            on: true,
            ..Files::default()
        });
        assert_eq!(x.f.state(), "norules");
        x.since_try = None;
        assert_eq!(decide(&x), vec![Act::Update]);
        x.since_try = Some(TRY_S - 1);
        assert!(decide(&x).is_empty(), "not again straight away");
        // rules in place and fresh: no pull; a week old: pull
        let mut y = facts(Files {
            runtime: true,
            ..on_files()
        });
        y.since_try = None;
        assert!(decide(&y).is_empty());
        y.f.updated = y.now - WEEK_S;
        assert_eq!(decide(&y), vec![Act::Update]);
    }

    #[test]
    fn no_pull_while_away_or_off() {
        let mut x = facts(Files {
            on: true,
            ..Files::default()
        });
        x.since_try = None;
        x.away = true;
        assert!(decide(&x).is_empty(), "roaming / abroad: no pull");
        let mut y = facts(Files {
            on: false,
            ..Files::default()
        });
        y.since_try = None;
        assert!(decide(&y).is_empty());
        // a paused one still refreshes its list
        let mut z = facts(Files {
            pause_until: 1,
            ..on_files()
        });
        z.f.updated = 0;
        z.since_try = None;
        assert!(decide(&z).contains(&Act::Update));
    }

    #[test]
    fn files_read_from_a_dir() {
        let d = std::env::temp_dir().join(format!("adblock-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (rt, safe) = (d.join("runtime.conf"), d.join("SAFE"));
        assert_eq!(Files::read(&d, &rt, &safe, 100), Files::default());
        std::fs::write(d.join("on"), "1\n").unwrap();
        std::fs::write(d.join("rules.conf"), "address=/a.com/\n").unwrap();
        std::fs::write(d.join("meta"), "updated=90\ncount=1\n").unwrap();
        std::fs::write(d.join("pause"), "150\n").unwrap();
        std::fs::write(d.join("allow.txt"), "a.example\n\nb.example\n").unwrap();
        std::fs::write(d.join("last.err"), "boom\n").unwrap();
        let f = Files::read(&d, &rt, &safe, 100);
        assert_eq!(
            (
                f.on,
                f.pause_until,
                f.has_rules,
                f.count,
                f.updated,
                f.state()
            ),
            (true, 150, true, 1, 90, "paused")
        );
        assert_eq!((f.allow.len(), f.error.as_deref()), (2, Some("boom")));
        assert_eq!(
            Files::read(&d, &rt, &safe, 200).pause_until,
            0,
            "an ended pause is no pause"
        );
        std::fs::write(&safe, "x").unwrap();
        assert_eq!(Files::read(&d, &rt, &safe, 200).state(), "safe");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn status_lines_parse() {
        let s = parse_status("state=active\nnft=1\nruntime=1\nfail=1700000000 3\nerr=\n");
        assert_eq!(
            s,
            ScriptStatus {
                nft: true,
                runtime: true,
                fails: 3,
                err: String::new()
            }
        );
        assert_eq!(parse_status(""), ScriptStatus::default());
    }

    #[test]
    fn morning_is_six_local() {
        let day = 20_000 * 86400;
        assert_eq!(next_morning(day + 22 * 3600), day + 86400 + 6 * 3600);
        assert_eq!(next_morning(day + 2 * 3600), day + 6 * 3600);
        assert_eq!(
            next_morning(day + 6 * 3600 - 60),
            day + 86400 + 6 * 3600,
            "under five minutes: tomorrow's"
        );
        assert_eq!(next_morning(day + 6 * 3600), day + 86400 + 6 * 3600);
    }

    #[test]
    fn domains_are_checked_like_the_script() {
        for ok in [
            "a.com",
            "A.B.Example.ORG",
            "xn--fiq228c.cn",
            "a-b.c-d.co",
            "x1.y2.io",
        ] {
            assert!(clean_domain(ok).is_some(), "{ok}");
        }
        let long = format!("{}.com", "a".repeat(64));
        let too_long = format!("{}.com", "a.".repeat(130));
        for bad in [
            "",
            "com",
            "a b.com",
            "-a.com",
            "a-.com",
            "a..com",
            ".a.com",
            "1.2.3.4",
            "a.com/",
            "a.com;rm",
            "server=/x/1.1.1.1",
            "a_b.com",
            "a.com\r",
            long.as_str(),
            too_long.as_str(),
            "a.1com",
            "*.a.com",
        ] {
            let r = clean_domain(bad);
            // a trailing newline / CR is whitespace to `trim`; everything else must fail
            if bad == "a.com\r" {
                assert_eq!(r.as_deref(), Some("a.com"));
            } else {
                assert!(r.is_none(), "{bad:?}");
            }
        }
        assert_eq!(
            parse_allow("b.com, a.com\nB.com").unwrap(),
            vec!["a.com", "b.com"]
        );
        assert_eq!(parse_allow("a.com bad_one.com"), Err("bad_one.com".into()));
        assert_eq!(
            parse_allow("a.com\nserver=/x/1.1.1.1"),
            Err("server=/x/1.1.1.1".into())
        );
        assert!(parse_allow("").unwrap().is_empty());
        let many: String = (0..=MAX_ALLOW)
            .map(|i| format!("a{i}.example.com\n"))
            .collect();
        assert!(parse_allow(&many).is_err());
    }

    #[test]
    fn the_counter_survives_a_dnsmasq_restart() {
        let mut s = Stats::default();
        add_reading(&mut s, 100);
        assert_eq!(s.total, 0, "the first reading is a baseline");
        add_reading(&mut s, 130);
        add_reading(&mut s, 5); // restarted: counting again from 0
        add_reading(&mut s, 9);
        assert_eq!(s.total, 30 + 5 + 4);
        assert_eq!(
            metrics_local_answered(r#"{"dns_local_answered": 221, "x": 1}"#),
            Some(221)
        );
        assert_eq!(metrics_local_answered("nope"), None);
    }

    #[test]
    fn next_morning_is_in_the_future_always() {
        for t in (0..3 * 86400).step_by(997) {
            let n = next_morning(t);
            assert!(n >= t + 300 && n <= t + 86400 + 300, "{t} -> {n}");
        }
    }
}
