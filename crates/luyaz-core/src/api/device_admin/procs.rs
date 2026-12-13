//! The process monitor (the agent's `system.rs` `ProcessTracker` and `kill_bloat`): GET
//! `/api/system/top` (a read: CPU is the delta since the previous call, as `/api/cpu`) and POST
//! `/api/system/kill-bloat` (only the vendor daemons on [`BLOAT`] that the boot gate does not wait
//! for: `<init script> stop` where there is one, else SIGTERM; reported killed only once gone and
//! not started again).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::{body::Bytes, extract::State, response::Response};
use serde_json::{Value, json};

use super::super::{Compat, reply};
use super::Host;

/// zte_topsw_daemon waits for every `sync` line here before it releases boot (CLAUDE.md "Boot
/// gate"). Read each time: the two devices' files differ (the global one also lists
/// `zte_topsw_tr069_sub`).
pub(crate) const DAEMON_CONF: &str = "/etc/config/zte_topsw_daemon.conf";
const INIT_D: &str = "/etc/init.d";

/// The process names on daemon.conf's `sync` lines; None when there are none (unreadable).
pub(crate) fn sync_names(conf: &str) -> Option<HashSet<String>> {
    let names: HashSet<String> = conf
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            if w.next() != Some("sync") {
                return None;
            }
            w.nth(1).map(str::to_string)
        })
        .collect();
    (!names.is_empty()).then_some(names)
}

/// Vendor daemons that may be killed, unless daemon.conf lists one ([`sync_names`]).
pub(crate) const BLOAT: &[&str] = &[
    // remote management and phone-home
    "zte_dua",
    "zte_mqtt_sdk_st",
    "zte-topsw-tunnel",
    "zte_topsw_tr069",
    "zte_topsw_tr069_sub",
    // features this device does not use
    "zte_topsw_diag",
    "zte_topsw_get_brand",
    "zte_topsw_jwxk_query",
    "zte_topsw_nfc",
    "zte_topsw_samba",
];

/// `/proc/<pid>/stat`'s one-letter state as the page shows it.
fn state_word(letter: &str) -> &'static str {
    const WORDS: [(&str, &str); 5] = [
        ("D", "disk"),
        ("R", "running"),
        ("S", "sleeping"),
        ("T", "stopped"),
        ("Z", "zombie"),
    ];
    WORDS
        .iter()
        .find(|(l, _)| *l == letter)
        .map_or("other", |(_, w)| w)
}

/// On [`BLOAT`] and not one the boot gate waits for; nothing is, with daemon.conf unreadable.
fn is_bloat(name: &str, sync: Option<&HashSet<String>>) -> bool {
    sync.is_some_and(|s| BLOAT.contains(&name) && !s.contains(name))
}

/// Per-pid CPU ticks and the total at the previous call, per `/proc` (one on the device; tests
/// each have their own).
type Ticks = (HashMap<u32, u64>, u64);
static PREV: LazyLock<Mutex<HashMap<std::path::PathBuf, Ticks>>> = LazyLock::new(Mutex::default);

fn total_ticks(proc: &Path) -> u64 {
    fs::read_to_string(proc.join("stat"))
        .ok()
        .and_then(|s| {
            s.lines().find(|l| l.starts_with("cpu ")).map(|l| {
                l.split_whitespace()
                    .skip(1)
                    .filter_map(|v| v.parse::<u64>().ok())
                    .sum()
            })
        })
        .unwrap_or(0)
}

/// The basename of argv[0], else None.
fn cmdline_name(proc: &Path, pid: u32) -> Option<String> {
    let s = fs::read_to_string(proc.join(format!("{pid}/cmdline"))).ok()?;
    let clean = s.replace('\0', " ");
    let first = clean.split_whitespace().next()?;
    let base = first.rsplit('/').next().unwrap_or(first);
    (!base.is_empty()).then(|| base.to_string())
}

/// `(comm, state, utime + stime, rss kB)` from /proc/PID/stat.
fn stat(proc: &Path, pid: u32) -> Option<(String, String, u64, u64)> {
    let s = fs::read_to_string(proc.join(format!("{pid}/stat"))).ok()?;
    let (start, end) = (s.find('(')? + 1, s.rfind(')')?);
    let comm = s.get(start..end)?.to_string();
    let f: Vec<&str> = s.get(end + 2..)?.split_whitespace().collect();
    if f.len() < 22 {
        return None;
    }
    let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
    Some((comm, f[0].to_string(), n(11) + n(12), n(21) * 4))
}

fn pids(proc: &Path) -> Vec<u32> {
    fs::read_dir(proc)
        .map(|d| {
            d.flatten()
                .filter_map(|e| e.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The agent's `ProcessTracker::sample`, `/proc` at `proc`.
pub(super) fn sample(proc: &Path, sync: Option<&HashSet<String>>) -> Value {
    let total = total_ticks(proc);
    let mut all = PREV.lock().unwrap_or_else(|e| e.into_inner());
    let prev = all.entry(proc.to_path_buf()).or_default();
    let dt = total.saturating_sub(prev.1);
    let mut now: HashMap<u32, u64> = HashMap::new();
    let mut rows: Vec<(f64, Value, bool, u64)> = Vec::new();
    for pid in pids(proc) {
        let Some((comm, state, ticks, rss_kb)) = stat(proc, pid) else {
            continue;
        };
        let cpu = if dt > 0 {
            let before = prev.0.get(&pid).copied().unwrap_or(ticks);
            round1(ticks.saturating_sub(before) as f64 / dt as f64 * 100.0)
        } else {
            0.0
        };
        now.insert(pid, ticks);
        let name = cmdline_name(proc, pid).unwrap_or(comm);
        let bloat = is_bloat(&name, sync);
        let state = state_word(&state);
        rows.push((
            cpu,
            json!({"pid": pid, "name": name, "cpu_pct": cpu, "rss_kb": rss_kb, "state": state,
                "is_bloat": bloat}),
            bloat,
            rss_kb,
        ));
    }
    *prev = (now, total);
    rows.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let bloat: Vec<_> = rows.iter().filter(|r| r.2).collect();
    let bloat_cpu = round1(bloat.iter().map(|r| r.0).sum::<f64>());
    let bloat_rss: u64 = bloat.iter().map(|r| r.3).sum();
    let (total_count, bloat_count) = (rows.len(), bloat.len());
    let processes: Vec<Value> = rows.into_iter().take(50).map(|r| r.1).collect();
    json!({"processes": processes, "total_count": total_count, "bloat_count": bloat_count,
        "bloat_cpu_pct": bloat_cpu, "bloat_rss_kb": bloat_rss})
}

/// GET /api/system/top
pub async fn top(State(c): State<Compat>) -> Response {
    let (proc, conf) = (c.path("/proc"), c.path(DAEMON_CONF));
    let job = move || {
        let sync = fs::read_to_string(conf)
            .ok()
            .as_deref()
            .and_then(sync_names);
        sample(&proc, sync.as_ref())
    };
    match tokio::task::spawn_blocking(job).await {
        Ok(v) => reply(200, json!({"ok": true, "data": v})),
        Err(_) => reply(503, json!({"ok": false, "error": "process list failed"})),
    }
}

/// Poll step while the targets go.
const POLL: Duration = Duration::from_millis(100);
/// One `<init script> stop` waits at most this long.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// `(name, rss kB)` of `pid` while it runs; None once gone or a zombie.
fn running(proc: &Path, pid: u32) -> Option<(String, u64)> {
    let (comm, state, _, rss) = stat(proc, pid)?;
    (state != "Z").then(|| (cmdline_name(proc, pid).unwrap_or(comm), rss))
}

/// Every running pid of `name`.
fn pids_of(proc: &Path, name: &str) -> HashSet<u32> {
    pids(proc)
        .into_iter()
        .filter(|&p| running(proc, p).is_some_and(|(n, _)| n == name))
        .collect()
}

/// The agent's `kill_bloat`: `pids_asked` None = every running bloat daemon. A name the boot gate
/// waits for, or one not on [`BLOAT`], is skipped and never touched. A name with an init script is
/// stopped through it (procd starts a signalled one again: they all respawn); the rest get SIGTERM,
/// and SIGKILL halfway through `h.settle` if still there. Each target then ends `killed` (gone, no
/// new instance), or skipped as `restarted` / `still_running`. Err: daemon.conf unreadable, nothing
/// touched.
pub(crate) fn kill(
    proc: &Path,
    init_d: &Path,
    conf: Option<&str>,
    pids_asked: Option<&[u32]>,
    h: &Host,
) -> Result<Value, &'static str> {
    let sync = conf.and_then(sync_names).ok_or("daemon.conf unreadable")?;
    let candidates: Vec<u32> = match pids_asked {
        Some(list) => list.to_vec(),
        None => pids(proc),
    };
    let (mut go, mut skipped) = (Vec::new(), Vec::new());
    for pid in candidates {
        let Some((name, rss)) = running(proc, pid) else {
            continue;
        };
        if !BLOAT.contains(&name.as_str()) {
            if pids_asked.is_some() {
                skipped.push(json!({"pid": pid, "name": name, "reason": "not_listed"}));
            }
        } else if sync.contains(&name) {
            skipped.push(json!({"pid": pid, "name": name, "reason": "protected"}));
        } else {
            go.push((pid, name, rss));
        }
    }
    let names: BTreeSet<String> = go.iter().map(|g| g.1.clone()).collect();
    // every instance now, so one a `{"pids":[..]}` left alone is not taken for a respawn
    let before: HashMap<String, HashSet<u32>> = names
        .iter()
        .map(|n| (n.clone(), pids_of(proc, n)))
        .collect();
    let start = Instant::now();
    let deadline = start + h.settle;
    let mut signalled: Vec<u32> = Vec::new();
    for name in &names {
        let script = init_d.join(name);
        let left = deadline.saturating_duration_since(Instant::now());
        if script.is_file() && (h.stop)(&script, left.min(STOP_WAIT)) {
            continue;
        }
        for (pid, _, _) in go.iter().filter(|g| &g.1 == name) {
            (h.signal)(*pid, libc::SIGTERM);
            signalled.push(*pid);
        }
    }
    let alive = |pid: u32, name: &str| running(proc, pid).is_some_and(|(n, _)| n == name);
    let mut hard = false;
    loop {
        let any_alive = go.iter().any(|(p, n, _)| alive(*p, n));
        // procd starts a signalled daemon again about 5 s later: wait the window out to see it
        if (!any_alive && signalled.is_empty()) || Instant::now() >= deadline {
            break;
        }
        if !hard && Instant::now() >= start + h.settle / 2 {
            for (pid, name, _) in &go {
                if signalled.contains(pid) && alive(*pid, name) {
                    (h.signal)(*pid, libc::SIGKILL);
                }
            }
            hard = true;
        }
        std::thread::sleep(POLL);
    }
    let (mut killed, mut freed) = (Vec::new(), 0u64);
    for (pid, name, rss) in go {
        let reason = if alive(pid, &name) {
            "still_running"
        } else if pids_of(proc, &name)
            .iter()
            .any(|p| !before[&name].contains(p))
        {
            "restarted"
        } else {
            freed += rss;
            killed.push(json!({"pid": pid, "name": name}));
            continue;
        };
        skipped.push(json!({"pid": pid, "name": name, "reason": reason}));
    }
    Ok(json!({"killed": killed, "skipped": skipped, "freed_rss_kb": freed}))
}

/// `signal` to `pid`.
pub(super) fn send_signal(pid: u32, signal: i32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: kill(2) with a positive pid
    pid > 0 && unsafe { libc::kill(pid, signal) } == 0
}

/// `<script> stop`, waited on at most `wait` (then left to finish on its own).
pub(super) fn init_stop(script: &Path, wait: Duration) -> bool {
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new(script)
        .arg("stop")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let until = Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return st.success(),
            Ok(None) if Instant::now() < until => std::thread::sleep(POLL),
            _ => {
                // reaped in the background: no zombie left
                std::thread::spawn(move || child.wait());
                return false;
            }
        }
    }
}

/// POST /api/system/kill-bloat `{"all": true}` or `{"pids": [..]}`
pub async fn kill_bloat(State(c): State<Compat>, body: Bytes) -> Response {
    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return reply(400, json!({"ok": false, "error": "invalid JSON"}));
    };
    let asked: Option<Vec<u32>> = if parsed["all"].as_bool() == Some(true) {
        None
    } else if let Some(arr) = parsed["pids"].as_array() {
        let ids: Vec<u32> = arr
            .iter()
            .filter_map(|v| v.as_u64().map(|n| n as u32))
            .collect();
        if ids.is_empty() {
            return reply(400, json!({"ok": false, "error": "pids array is empty"}));
        }
        Some(ids)
    } else {
        return reply(
            400,
            json!({"ok": false, "error": "say which: all, or a pids list"}),
        );
    };
    let (proc, init_d, conf) = (c.path("/proc"), c.path(INIT_D), c.path(DAEMON_CONF));
    let h = c.admin.clone();
    let job = move || {
        let conf = fs::read_to_string(conf).ok();
        kill(&proc, &init_d, conf.as_deref(), asked.as_deref(), &h)
    };
    match tokio::task::spawn_blocking(job).await {
        Ok(Ok(v)) => reply(200, json!({"ok": true, "data": v})),
        Ok(Err(e)) => reply(
            503,
            json!({"ok": false, "error": format!("{e}: nothing stopped")}),
        ),
        Err(_) => reply(500, json!({"ok": false, "error": "internal"})),
    }
}
