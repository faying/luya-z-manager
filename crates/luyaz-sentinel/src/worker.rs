//! The worker thread (u60-sentinel.md §3, §4): what must go on when the
//! core is dead — G1 modem crash recovery, G2 ship recover-live, G3 the clock verdict, G4 the Wi-Fi
//! fallback (+ the RTC alarm), G7 log caps — plus F5 (dropbear) and the core health verdict (§4). One
//! round every 60 s; everything that may block (locks, the Wi-Fi restore) is here,
//! never in the screen thread (O3).
//!
//! All device access is through [`WorkerIo`], so the tests
//! run on a fake and shadow mode ([`crate::shadow`]) can record instead of act. The deliberate
//! changes (approved in the eng review): D3 — the direct Wi-Fi write takes the write lock before the
//! Wi-Fi lock and never kills a lock holder (`wifi.rs`); a ship transaction of the sentinel itself is
//! the one not finished here (was: the guard's own).
//!
//! Time: everything shared with another program stays in that program's clock base — the scenario
//! heartbeat, ship's heartbeat and `t_phase`, `clock-ok` and the backoff are `/proc/uptime` seconds
//! (counts through suspend), exactly as the guard compares them, sleep detection included (WAKE_GAP).
//! Only this process's own timers (dropbear's hourly limit) use the monotonic clock.

pub use luyaz_alerts::clock::CLOCK_YEAR_MIN;
use luyaz_alerts::clock::{BootTime, ClockEvidence, ClockSource, WALL_STEP_TOLERANCE_S};

pub const INTERVAL_S: u64 = 60;
/// The touch UI's main loop standing still this long is recorded (1209X-G3).
pub const UI_STILL_S: i64 = 30;
/// After boot: judge nothing.
pub const GRACE_S: u64 = 300;
/// No heartbeat at all this long after boot = the scenario engine never came up.
pub const NEVER_SEEN_S: u64 = 900;
/// Heartbeat older than this = the scenario engine is gone.
pub const STALE_S: u64 = 300;
/// Rounds this far apart = the device was asleep.
pub const WAKE_GAP_S: u64 = 2 * INTERVAL_S + 30;
/// Restore retries: 60, 120, 240, 480, 480, …
pub const BACKOFF_MAX_S: u64 = 480;
/// Executor heartbeat older than this = dead or stuck.
pub const SHIP_STALE_S: u64 = 30;
/// Staged and never started for this long = the Mac went away.
pub const SHIP_STAGED_S: u64 = 300;
/// A promoted build proved itself: this long after the promote in the boot it went live in, or
/// this long into any later boot.
const WATCH_SAME_BOOT_S: u64 = 3600;
const WATCH_OTHER_BOOT_S: u64 = 1800;
/// Procd gave up on it, or someone stopped it: rounds (60 s) before it counts as gone.
const WATCH_ABSENT_ROUNDS: u32 = 3;
/// A wall step up to this size is a correction (11-12: the wall moved back 7 s, source unknown; the
/// clock stayed revoked for two days, holding every alert SMS). Larger steps stay latched until the
/// old offset returns or the device reboots, except the first network time below.
pub const RESTEP_MAX_S: u64 = 600;
/// Rounds (60 s each) the stepped offset must hold, the step's own round included, before it is
/// trusted again.
pub const RESTEP_ROUNDS: u32 = 3;
/// The first time the clock is set after boot can be hours off the boot wall (the firmware's time
/// mode is NITZ and its SNTP state never reports done; 10-26 the wall moved +8 h at 122 s, why the
/// boot wall was behind is not established). Seen in this window, once a boot, a step up to
/// [`FIRST_SYNC_MAX_S`] either way (every time zone) is trusted after the same [`RESTEP_ROUNDS`];
/// later hour-scale steps stay latched.
pub const FIRST_SYNC_WINDOW_S: u64 = 900;
pub const FIRST_SYNC_MAX_S: u64 = 26 * 3600;
/// The firmware follows NITZ abroad: `time_from_utc` and the wall change together (12-17, Mexico:
/// +8 -> -6 and the wall moved -14 h; also a local DST change, +-1 h). A step over
/// [`RESTEP_MAX_S`] that equals the zone change (within [`TZ_STEP_TOLERANCE_S`]), the step first
/// seen within [`TZ_LINK_S`] of the zone change, is trusted after the same [`RESTEP_ROUNDS`].
/// A step that does not match the zone change stays latched; an unreadable zone never matches.
pub const TZ_STEP_TOLERANCE_S: u64 = 90;
pub const TZ_LINK_S: u64 = 1800;
/// A way in down this long after a promote goes back; nobody is waiting, so far longer than the
/// ship's own 60 s.
const WATCH_CONN_S: u64 = 600;
/// The core's `/healthz` may say `starting` this long after boot without counting against it.
pub const CORE_BOOT_S: u64 = 180;
pub const DROPBEAR_PER_HOUR: usize = 3;
pub const LOGCAP_RETRY_S: u64 = 3600;

/// Paths, all as the guard has them (D13 spirit: nothing a reader looks at moves before Phase 10).
#[derive(Clone, Debug)]
pub struct Paths {
    /// This sentinel's own state (tmpfs: a reboot starts clean, as the guard's `$STATE`).
    pub state: String,
    pub heartbeat: String,
    pub marker: String,
    /// The /tmp tree the sentinel alone writes (`/tmp/luyaz`): `clock-ok`, `recovery-set`.
    pub tmp: String,
    /// The duties handed to the core.
    pub handover: String,
    pub wall_last: String,
    pub rtc: String,
    pub mss_recovery: String,
    pub ship: String,
    pub ship_txn: String,
    pub ship_hb: String,
    /// One file per promoted build not yet proved (deleting it ends `luyaz-recover.sh`'s count).
    pub watch_dir: String,
    pub prev_check_dir: String,
    pub watch_boots: String,
    pub watch_rolled: String,
    pub watch_conn_rolled: String,
    pub ui_gave_up: String,
    /// The touch UI's main-loop heartbeat, `<pid> <CLOCK_MONOTONIC ms>` (1209X-G3).
    pub ui_beat: String,
    /// 1209X-J1 global safe mode (`luyaz-recover.sh`): present = the core is down on purpose.
    pub safe: String,
    /// The core's long-term layer's per-check file (the recorder is alive while it changes).
    pub long_open: String,
    /// The open low-space incidents again, on /data: a full /tmp can't take the state file, and
    /// the reboot a full /tmp ends in wipes it (10-29 u60g: two opens, never closed).
    pub disk_open: String,
    pub cap_logs: Vec<String>,
    pub cap_bytes: u64,
    pub cap_tmp_logs: Vec<String>,
    pub cap_tmp_bytes: u64,
}

impl Default for Paths {
    fn default() -> Self {
        let s = |x: &str| x.to_string();
        Paths {
            state: s("/tmp/luyaz-sentinel"),
            heartbeat: s("/tmp/scenario.heartbeat"),
            marker: s("/tmp/luyaz/wifiguard.took-over"),
            tmp: s("/tmp/luyaz"),
            handover: s("/tmp/luyaz/handover"),
            wall_last: s("/data/ledger/state/wall.last"),
            rtc: s("/sys/class/rtc/rtc0"),
            mss_recovery: s("/sys/class/remoteproc/remoteproc0/recovery"),
            ship: s("/data/luyaz/scripts/luyaz-ship.sh"),
            ship_txn: s("/data/luyaz/ship/txn"),
            ship_hb: s("/tmp/luyaz/ship/heartbeat"),
            watch_dir: s("/data/luyaz/ship/watch"),
            prev_check_dir: s("/data/luyaz/ship/prev-check"),
            watch_boots: s("/data/luyaz/ship/watch-boots"),
            watch_rolled: s("/data/luyaz/ship/watch-rolled"),
            watch_conn_rolled: s("/data/luyaz/ship/watch-conn-rolled"),
            ui_gave_up: s("/data/luyaz/screen/gave-up"),
            ui_beat: s("/tmp/luyaz/ui.beat"),
            safe: s("/data/luyaz/SAFE"),
            long_open: s("/data/luyaz/core/long/open.json"),
            disk_open: s("/data/luyaz/screen/disk-open"),
            // tailscaled writes ~7.5 MB/day and nothing rotates it; start.sh opens it for append.
            cap_logs: vec![s("/data/tailscaled.log")],
            cap_bytes: 1_048_576,
            // RAM logs trimmed otherwise only when their writer starts (the .old copy is RAM too).
            cap_tmp_logs: vec![
                s("/tmp/luyaz-core.log"),
                s("/tmp/luyaz-ui.log"),
                s("/tmp/luyaz-screen.log"),
                s("/tmp/luyaz-sentinel.log"),
                s("/tmp/luyaz-sentinel.out"),
                s("/tmp/luyaz-web.log"),
            ],
            cap_tmp_bytes: 262_144,
        }
    }
}

/// A cmdline needle both executor names have (`luyaz-ship.sh`, `luyaz-ship.sh`).
pub const SHIP_CMDLINE: &str = "-ship.sh";

/// The core's `/healthz`.
#[derive(Clone, Debug, PartialEq)]
pub enum Health {
    Ok,
    /// 503 `starting` (first collection round not done yet).
    Starting,
    /// Answered, not 200 (503 `stalled`, …).
    Bad(String),
    /// No answer (refused, timeout).
    Down(String),
}

/// Everything the worker reads or changes on the device.
pub trait WorkerIo {
    /// BOOTTIME plus boot identity; unknown must not become a wall-clock fallback.
    fn boot_time(&mut self) -> Option<BootTime>;
    /// Trusted root-owned, non-symlink UTC attestation; adapters must validate file access.
    fn utc_anchor(&mut self) -> Option<String> {
        None
    }
    /// The firmware's zone offset in seconds (`zwrt_zte_sntp.settings.time_from_utc` x 3600);
    /// None = unreadable.
    fn tz_offset_s(&mut self) -> Option<i64> {
        None
    }
    /// Whole seconds of `/proc/uptime` (0 when unreadable).
    fn uptime(&mut self) -> u64;
    /// The device's wall clock (local time labelled UTC).
    fn wall(&mut self) -> i64;
    /// Monotonic seconds (stops in suspend).
    fn mono_s(&mut self) -> i64;
    fn read(&mut self, path: &str) -> Option<String>;
    fn exists(&mut self, path: &str) -> bool;
    fn size(&mut self, path: &str) -> Option<u64>;
    /// Is any running process's `/proc/<pid>/cmdline` containing `needle`, for this pid?
    fn cmdline_has(&mut self, pid: i32, needle: &str) -> bool;
    /// Every writer of `path` opened it with O_APPEND (the guard's `appenders_only`).
    fn appenders_only(&mut self, path: &str) -> bool;
    fn beaconing(&mut self) -> bool;
    fn healthz(&mut self) -> Health;
    fn dropbear_listening(&mut self) -> bool;

    // ── changes (shadow mode records these instead) ─────────────────────────
    /// Whole-file atomic write (tmp + rename).
    fn write(&mut self, path: &str, content: &str);
    /// [`WorkerIo::write`], synced to flash (a file that must survive a power cut).
    fn persist(&mut self, path: &str, content: &str) {
        self.write(path, content)
    }
    /// In-place write (sysfs). False when it failed.
    fn poke(&mut self, path: &str, content: &str) -> bool;
    fn remove(&mut self, path: &str);
    fn log(&mut self, msg: &str);
    fn alert(&mut self, kind: &str, text: &str);
    /// The whole Wi-Fi-on procedure (`wifi.rs`, D3).
    fn restore_wifi(&mut self) -> Result<(), String>;
    fn set_autosleep(&mut self, on: bool);
    /// Start `luyaz-ship.sh recover-live` in the background unless the previous one we started still
    /// runs. False = not started.
    fn recover_live(&mut self) -> bool;
    /// Start `luyaz-ship.sh auto-rollback <txn> <why>` in the same background slot.
    fn auto_rollback(&mut self, txn: &str, why: &str) -> bool;
    /// Start `luyaz-ship.sh verify-prev` in the same background slot.
    fn verify_prev(&mut self) -> bool;
    /// A process of this name runs; None = cannot tell.
    fn comm_running(&mut self, comm: &str) -> Option<bool>;
    /// `ssh`, `lan` or `tailscale`, by the same rules as luyaz-ship.sh `conn_probe`.
    fn conn_ok(&mut self, item: &str) -> Option<bool>;
    /// A directory's file names, sorted; empty when it is not there.
    fn list_dir(&mut self, path: &str) -> Vec<String>;
    /// Copy to `<path>.old`, then truncate. False when it failed.
    fn cap_log(&mut self, path: &str) -> bool;
    fn start_dropbear(&mut self) -> bool;
    /// A core ship transaction with a live executor (D6).
    fn core_being_replaced(&mut self) -> bool;
    /// One alert SMS round as the sender `sentinel` (`u60-alerts::sms`).
    fn alert_sms(&mut self);
    /// `/proc` cannot be read, so no process can be told alive.
    fn proc_blind(&mut self) -> bool;
    /// `name:wchan` of each thread of `pid`, for the record of a UI that stopped looping.
    fn thread_wchans(&mut self, _pid: i32) -> String {
        String::new()
    }
    /// A normal boot, not power-off charging.
    fn boot_is_normal(&mut self) -> bool;
    /// A file's modification time (any clock: only compared with itself); None = unreadable.
    fn mtime(&mut self, _path: &str) -> Option<i64> {
        None
    }
    /// Queue an alert under a regress transition id (`rg-…`, `u60-alerts` `add_once`): once,
    /// whoever adds it first.
    fn alert_id(&mut self, id: &str, kind: &str, text: &str);
    /// A filesystem's space and inodes (`statvfs`); None = cannot tell.
    fn disk_free(&mut self, _path: &str) -> Option<Disk> {
        None
    }
    /// The largest entries under `path` (same filesystem), biggest first, for the record.
    fn largest(&mut self, _path: &str) -> String {
        String::new()
    }
    /// `/etc/init.d/luyaz-core restart` (procd gives up after its respawn limit).
    fn restart_core(&mut self) -> Result<(), String>;
}

/// The regress layer's two sentinel checks (design 2026-10-24; eng review F1, O1, CEO R3-5):
/// the core down 10 min (`regress-core-down`), its long-term recorder stalled 10 min
/// (`regress-recorder`). Kept in tmpfs: a reboot starts over (`regress-reboot` takes over).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegressState {
    /// BOOTTIME s of the round the core turned unhealthy (outside a ship's replacement).
    pub down_since: Option<u64>,
    pub down_open: Option<String>,
    /// `open.json`'s last mtime seen, and BOOTTIME s when it last changed (or was first seen).
    pub rec_mtime: Option<i64>,
    pub rec_changed: Option<u64>,
    pub rec_open: Option<String>,
    /// The previous round's BOOTTIME s (a replacement pauses the recorder's clock).
    pub last_up: Option<u64>,
    /// Restarts of the core in this outage, and BOOTTIME s from when the next one may go.
    pub revives: u32,
    pub revive_at: Option<u64>,
    /// The open low-space incident per filesystem ([`DISKS`] name → id).
    pub disk_open: std::collections::BTreeMap<String, String>,
}

/// Down or stalled this long opens.
pub const REGRESS_AFTER_S: u64 = 600;
/// The longest wait between two restarts of a core that stays down.
pub const REVIVE_MAX_S: u64 = 3600;
/// The filesystems watched for space (10-26: /data filled, the core crash-looped, procd gave up).
pub const DISKS: &[(&str, &str)] = &[("data", "/data"), ("tmp", "/tmp")];
/// Low below the larger of a twentieth of the filesystem and this; clear at twice that.
pub const DISK_LOW_MIN: u64 = 32 << 20;

/// A filesystem's room: bytes and inodes free to an unprivileged writer, and their totals.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Disk {
    pub free: u64,
    pub total: u64,
    pub ifree: u64,
    pub itotal: u64,
}

impl Disk {
    /// Out of either (both end in ENOSPC): below [`disk_low`] bytes or a twentieth of the inodes.
    fn low(&self, times: u64) -> bool {
        self.free < disk_low(self.total) * times || self.ifree < self.itotal / 20 * times
    }
}

/// The free bytes below which `total` counts as low.
pub fn disk_low(total: u64) -> u64 {
    (total / 20).max(DISK_LOW_MIN)
}

impl RegressState {
    fn encode(&self) -> String {
        serde_json::json!({"down_since": self.down_since, "down_open": self.down_open,
            "rec_mtime": self.rec_mtime, "rec_changed": self.rec_changed,
            "rec_open": self.rec_open, "last_up": self.last_up, "revives": self.revives,
            "revive_at": self.revive_at, "disk_open": self.disk_open})
        .to_string()
    }

    fn decode(text: &str) -> RegressState {
        let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        let s = |k: &str| v[k].as_str().map(str::to_string);
        RegressState {
            down_since: v["down_since"].as_u64(),
            down_open: s("down_open"),
            rec_mtime: v["rec_mtime"].as_i64(),
            rec_changed: v["rec_changed"].as_u64(),
            rec_open: s("rec_open"),
            last_up: v["last_up"].as_u64(),
            revives: v["revives"].as_u64().unwrap_or(0) as u32,
            revive_at: v["revive_at"].as_u64(),
            disk_open: v["disk_open"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// The guard's handover file (u60d `compat/guard_duties.rs`): the duties the core runs.
/// Once the guard is retired (5f), the core runs all of them: nobody else sends alert SMS while
/// the core is healthy, keeps LAN IPv6 off, writes the kernel log to flash (`crashcap`, G8), the
/// standby records (G10) or the program fingerprints (G11) (u60-sentinel.md §20).
pub const CORE_DUTIES: &str = "sms\nlanv6\ncore\ncrashcap\nstandby\nfp\n";

/// The boot id's first 8 hex digits (empty when unreadable).
/// `safe-mode`'s event id, the same for one SAFE mark across reboots and sentinel restarts:
/// FNV-1a of its content (8 hex) and its mtime (`luyaz_alerts::valid_event_id`).
pub(crate) fn safe_event_id(mark: &str, mtime: Option<i64>) -> String {
    let h = mark.trim().bytes().fold(0x811c_9dc5u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    let t = mtime.unwrap_or(0).clamp(0, 999_999_999_999);
    format!("{h:08x}-{t}")
}

pub(crate) fn boot8(io: &mut dyn WorkerIo) -> String {
    io.read("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn num(s: Option<String>) -> u64 {
    // the guard's `num`: the whole content a plain number, else 0
    s.map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|t| t.parse().ok())
        .unwrap_or(0)
}

fn isint(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// The Wi-Fi watchdog's state (the guard's `$STATE/{seen,episode,…}` files), one file here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WifiState {
    pub seen: bool,
    pub episode: Option<u64>,
    pub took_over: bool,
    pub next_try: u64,
    pub backoff: u64,
    pub sleep_held: bool,
    pub last_round: u64,
    pub woke: u64,
    pub alerted_silent: bool,
    pub alerted_restore: bool,
}

impl WifiState {
    fn encode(&self) -> String {
        let b = |x: bool| if x { 1 } else { 0 };
        format!(
            "seen={}\nepisode={}\ntook_over={}\nnext_try={}\nbackoff={}\nsleep_held={}\nlast_round={}\nwoke={}\nalerted_silent={}\nalerted_restore={}\n",
            b(self.seen),
            self.episode.map(|e| e.to_string()).unwrap_or_default(),
            b(self.took_over),
            self.next_try,
            self.backoff,
            b(self.sleep_held),
            self.last_round,
            self.woke,
            b(self.alerted_silent),
            b(self.alerted_restore)
        )
    }

    fn decode(text: &str) -> WifiState {
        let mut s = WifiState::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let n = isint(v);
            let on = v == "1";
            match k {
                "seen" => s.seen = on,
                "episode" => s.episode = n,
                "took_over" => s.took_over = on,
                "next_try" => s.next_try = n.unwrap_or(0),
                "backoff" => s.backoff = n.unwrap_or(0),
                "sleep_held" => s.sleep_held = on,
                "last_round" => s.last_round = n.unwrap_or(0),
                "woke" => s.woke = n.unwrap_or(0),
                "alerted_silent" => s.alerted_silent = on,
                "alerted_restore" => s.alerted_restore = on,
                _ => {}
            }
        }
        s
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClockState {
    pub boot: String,
    /// Initial wall-minus-boot offset, only used to explain a pre-sync forward leap.
    pub first: Option<i64>,
    /// Last accepted estimate. A later step cannot overwrite it, including across restarts;
    /// only a small step that then holds still ([`RESTEP_MAX_S`], [`RESTEP_ROUNDS`]) moves it.
    pub anchor: Option<i64>,
    /// After a small step: the new offset and how many rounds in a row it has held.
    pub pending: Option<(i64, u32)>,
    /// This boot's first network time set ([`FIRST_SYNC_WINDOW_S`]) was taken. A state written
    /// before the field existed counts as taken.
    pub first_sync_done: bool,
    /// The firmware zone offset in seconds as last read, the one before its last change, and the
    /// BOOTTIME second that change was seen (see [`TZ_STEP_TOLERANCE_S`]).
    pub tz: Option<i64>,
    pub tz_prev: Option<i64>,
    pub tz_changed_at: Option<u64>,
    pub last: Option<ClockEvidence>,
    pub persisted_at: Option<u64>,
}

impl ClockState {
    fn encode(&self) -> String {
        serde_json::json!({"boot": self.boot, "first": self.first, "anchor": self.anchor,
            "last": self.last, "persisted_at": self.persisted_at,
            "pending": self.pending.map(|(o, n)| [o, i64::from(n)]),
            "first_sync_done": self.first_sync_done,
            "tz": self.tz, "tz_prev": self.tz_prev, "tz_changed_at": self.tz_changed_at})
        .to_string()
    }

    fn decode(text: &str) -> ClockState {
        let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        ClockState {
            boot: v["boot"].as_str().unwrap_or_default().into(),
            first: v["first"].as_i64(),
            anchor: v["anchor"].as_i64(),
            last: serde_json::from_value(v["last"].clone()).ok(),
            persisted_at: v["persisted_at"].as_u64(),
            pending: v["pending"][0]
                .as_i64()
                .zip(v["pending"][1].as_u64().and_then(|n| u32::try_from(n).ok())),
            first_sync_done: v["first_sync_done"].as_bool().unwrap_or(true),
            tz: v["tz"].as_i64(),
            tz_prev: v["tz_prev"].as_i64(),
            tz_changed_at: v["tz_changed_at"].as_u64(),
        }
    }
}

/// §4: the core is unhealthy after 2 rounds in a row without a 200 (`starting` in the first
/// [`CORE_BOOT_S`] after boot does not count).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CoreState {
    pub bad_rounds: u32,
    pub unhealthy: bool,
    pub last: Option<String>,
}

#[derive(Debug, Default)]
pub struct Worker {
    pub paths: Paths,
    /// prev-check entries verify-prev was already started for (memory only: a reboot tries again).
    prev_tried: Vec<String>,
    /// Rounds the watched program was not running (memory only: a new boot judges nothing).
    watch_absent: std::collections::HashMap<String, u32>,
    /// Since when (uptime) each watched way in has been down (memory only, like `watch_absent`).
    conn_down: std::collections::HashMap<String, u64>,
    pub wifi: WifiState,
    pub clock: ClockState,
    pub core: CoreState,
    /// Log path → uptime of the refusal (`$STATE/logcap-skip.<name>`).
    logcap_skip: Vec<(String, u64)>,
    dropbear_missing: u32,
    dropbear_starts: Vec<i64>,
    dropbear_limit_said: bool,
    /// Monotonic seconds when the last round began (the heartbeat's 5th field).
    pub last_round_mono: i64,
    pub regress: RegressState,
    boot_checked: bool,
    charging_only: bool,
    /// The UI loop found standing still: its pid and the beat it stopped at (memory only).
    ui_still: Option<(i32, i64)>,
    /// The SAFE mark already queued as `safe-mode` (memory only: `add_once` keeps it once).
    safe_said: Option<String>,
}

impl Worker {
    pub fn new(paths: Paths) -> Worker {
        Worker {
            paths,
            ..Default::default()
        }
    }

    /// Pick up where a previous run of the sentinel left off this boot (tmpfs).
    pub fn load(&mut self, io: &mut dyn WorkerIo) {
        if let Some(t) = io.read(&format!("{}/wifi", self.paths.state)) {
            self.wifi = WifiState::decode(&t);
        }
        if let Some(t) = io.read(&format!("{}/clock", self.paths.state)) {
            self.clock = ClockState::decode(&t);
        }
        if let Some(t) = io.read(&format!("{}/regress", self.paths.state)) {
            self.regress = RegressState::decode(&t);
        }
        // the copy on /data wins: it outlives the boot, and /tmp may have been too full to write
        if let Some(m) = io
            .read(&self.paths.disk_open)
            .and_then(|t| serde_json::from_str::<std::collections::BTreeMap<String, String>>(&t).ok())
        {
            self.regress.disk_open = m;
        }
    }

    fn save(&mut self, io: &mut dyn WorkerIo) {
        io.write(&format!("{}/wifi", self.paths.state), &self.wifi.encode());
        io.write(&format!("{}/clock", self.paths.state), &self.clock.encode());
    }

    /// One round, in the guard's order.
    pub fn round(&mut self, io: &mut dyn WorkerIo) {
        self.last_round_mono = io.mono_s();
        // Power-off charging: the device is "off" to its owner. The screen thread still shows the
        // UI's charging screen, but none of the worker's duties apply: no Wi-Fi switched on in an "off" device, no
        // SMS because the core is (rightly) not running.
        if !self.boot_checked {
            self.boot_checked = true;
            self.charging_only = !io.boot_is_normal();
            if self.charging_only {
                io.log("power-off charging: the worker stays idle (screen only)");
            }
        }
        if self.charging_only {
            return;
        }
        self.mss_recovery_round(io);
        self.ship_round(io);
        self.watch_round(io);
        self.clock_round(io);
        self.core_round(io);
        self.disk_round(io);
        self.guard_round(io);
        self.rtc_round(io);
        self.logcap_round(io);
        self.dropbear_round(io);
        self.handover_round(io);
        self.ui_beat_round(io);
        self.save(io);
    }

    /// u60-sentinel.md §16, the 5f precondition: u60d runs the guard's SMS and LAN IPv6 duties only
    /// while the handover file (`/tmp/luyaz/handover`) names them.
    /// The guard that used to share it is deleted (10c), so the sentinel always writes it.
    pub fn handover_round(&mut self, io: &mut dyn WorkerIo) {
        let h = self.paths.handover.clone();
        if io.read(&h).as_deref() != Some(CORE_DUTIES) {
            io.write(&h, CORE_DUTIES);
            io.log(
                "no old guard running: the core runs sms, lanv6, core, crashcap, standby and fp",
            );
        }
    }

    /// 1209X-G3, first version records only: a luyaz-ui that runs but whose main loop has not
    /// written its heartbeat for [`UI_STILL_S`] gets one log line with its threads' wait channels,
    /// and one more when it moves again. Nothing is stopped. The loop writes at least every 5 s
    /// (dark), and both clocks stop in suspend, so 30 s is far from a normal pass.
    pub fn ui_beat_round(&mut self, io: &mut dyn WorkerIo) {
        let beat = io.read(&self.paths.ui_beat).and_then(|t| {
            let mut w = t.split_whitespace();
            Some((
                w.next()?.parse::<i32>().ok()?,
                w.next()?.parse::<i64>().ok()?,
            ))
        });
        let Some((pid, ms)) = beat.filter(|&(pid, _)| pid > 0 && io.cmdline_has(pid, "luyaz-ui"))
        else {
            // no UI of ours, an older one without the heartbeat, or one that has since exited
            self.ui_still = None;
            return;
        };
        let still_s = io.mono_s() - ms / 1000;
        if still_s >= UI_STILL_S {
            if self.ui_still != Some((pid, ms)) {
                let threads = io.thread_wchans(pid);
                io.log(&format!(
                    "luyaz-ui pid {pid}: main loop has not moved for {still_s} s (recorded only, not stopped); threads: {threads}"
                ));
                self.ui_still = Some((pid, ms));
            }
        } else if let Some((was, at)) = self.ui_still.take()
            && was == pid
        {
            io.log(&format!(
                "luyaz-ui pid {pid}: main loop moving again after about {} s",
                (ms - at) / 1000
            ));
        }
    }

    // ── G1: modem crash recovery (owner's choice, 2026-09-26) ───────────────
    // The firmware boots with remoteproc recovery disabled, so any modem assert reboots the whole
    // device. Enabled, only the modem restarts (~5 s without data).
    pub fn mss_recovery_round(&mut self, io: &mut dyn WorkerIo) {
        let p = self.paths.mss_recovery.clone();
        let v = io
            .read(&p)
            .map(|s| s.lines().next().unwrap_or("").to_string());
        if v.as_deref() != Some("disabled") {
            return;
        }
        if io.poke(&p, "enabled\n") {
            io.log("modem crash recovery was disabled: enabled it");
            let up = io.uptime();
            io.write(
                &format!("{}/recovery-set", self.paths.tmp),
                &format!("{up}\n"),
            );
        }
    }

    // ── G2: a ship transaction whose executor died or hangs (docs/SHIP.md) ──
    // `luyaz-ship.sh recover-live` finishes it; this only notices. A transaction of the sentinel's own
    // component is not ours to finish: its executor's timeouts, the core (5d) and the boot-time
    // luyaz-recover.sh cover it.
    pub fn ship_round(&mut self, io: &mut dyn WorkerIo) {
        let (ship, ship_txn, ship_hb) = (
            self.paths.ship.clone(),
            self.paths.ship_txn.clone(),
            self.paths.ship_hb.clone(),
        );
        let Some(txn) = io.read(&ship_txn) else {
            return;
        };
        let (mut ph, mut comp, mut tp) = (String::new(), String::new(), String::new());
        for l in txn.lines() {
            if let Some(v) = l.strip_prefix("phase=") {
                ph = v.to_string();
            } else if let Some(v) = l.strip_prefix("comp=") {
                comp = v.to_string();
            } else if let Some(v) = l.strip_prefix("t_phase=") {
                tp = v.to_string();
            }
        }
        if !matches!(
            ph.as_str(),
            "staged" | "trial" | "promote" | "check" | "manifest" | "rollback"
        ) {
            return;
        }
        if comp == "sentinel" || !io.exists(&ship) {
            return;
        }
        // recover-live has no lock: with /proc unreadable a live executor looks dead, so never
        // act blind (u60-sentinel.md §22; the guard that used to finish these is gone since 10c)
        if io.proc_blind() {
            return;
        }
        let now = io.uptime();
        let hb = io.read(&ship_hb).unwrap_or_default();
        let mut f = hb.split_whitespace();
        let hu = f.next().and_then(isint);
        let hp = f.next().and_then(isint);
        if let (Some(hu), Some(hp)) = (hu, hp)
            && now.saturating_sub(hu) <= SHIP_STALE_S
            && io.cmdline_has(hp as i32, SHIP_CMDLINE)
        {
            return;
        }
        if ph == "staged" && hu.is_none() {
            // staged, executor not started yet: the Mac starts it seconds later
            if let Some(t) = isint(&tp)
                && now.saturating_sub(t) <= SHIP_STAGED_S
            {
                return;
            }
        }
        let age = match hu {
            Some(h) => format!("{}s old", now.saturating_sub(h)),
            None => "missing".into(),
        };
        io.log(&format!(
            "u60-ship: transaction ({comp}, {ph}) has no live executor (heartbeat {age}); starting recover-live"
        ));
        io.recover_live();
    }

    // ── a promoted build that loops (docs/SHIP.md「转正后自动退回」) ─────────────
    /// In the boot a build went live in, sends one that keeps dying back (the newest of its
    /// component); with nothing failing, ends the watch of those that proved themselves. The
    /// sentinel's own ship and scripts are the boot path's alone: nothing here can judge those.
    pub fn watch_round(&mut self, io: &mut dyn WorkerIo) {
        let up = io.uptime();
        let boot = boot8(io);
        let names = io.list_dir(&self.paths.watch_dir);
        let mut seen: Vec<String> = Vec::new();
        let mut entries = Vec::new();
        let mut conn_entries = Vec::new();
        for name in names.iter().rev() {
            let Some(t) = io.read(&format!("{}/{name}", self.paths.watch_dir)) else {
                continue;
            };
            let kv = |k: &str| {
                t.lines()
                    .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
                    .unwrap_or("")
                    .to_string()
            };
            let same_boot = !boot.is_empty() && kv("act_boot").starts_with(&boot);
            let (comp, act) = (kv("comp"), kv("act_uptime").parse().unwrap_or(up));
            if same_boot && !matches!(comp.as_str(), "sentinel" | "scripts") {
                conn_entries.push((name.clone(), comp.clone(), kv("conn_ok")));
            }
            if same_boot && !seen.contains(&comp) {
                seen.push(comp.clone());
                if let Some(why) = self.watch_failing(io, &comp, up) {
                    io.log(&format!("watch: {name}: {why}; auto-rollback"));
                    if io.auto_rollback(name, &why) && comp == "core" {
                        // the rollback stops and starts the core: no revive racing it
                        self.regress.revive_at = Some(up + REGRESS_AFTER_S);
                    }
                    return; // one at a time, and nothing is "proved" while one is failing
                }
            }
            entries.push((name.clone(), same_boot, act));
        }
        if self.watch_conn(io, &conn_entries, &boot, up) {
            return; // down or just sent back: nothing is "proved" meanwhile
        }
        for (name, same_boot, act) in entries {
            let proved = if same_boot {
                up.saturating_sub(act) >= WATCH_SAME_BOOT_S
            } else {
                up >= WATCH_OTHER_BOOT_S
            };
            if proved {
                // the record has what the rollback copies should be: leave it for verify-prev
                let from = format!("{}/{name}", self.paths.watch_dir);
                if let Some(t) = io.read(&from) {
                    io.write(&format!("{}/{name}", self.paths.prev_check_dir), &t);
                }
                io.remove(&from);
                io.log(&format!("watch: {name} proved itself"));
            }
        }
        // a boot that lasted is the end of any loop
        if up >= WATCH_OTHER_BOOT_S {
            for f in [
                self.paths.watch_boots.clone(),
                self.paths.watch_rolled.clone(),
            ] {
                if io.exists(&f) {
                    io.remove(&f);
                }
            }
        }
        // once per entry per run: an older script that cannot do this must not be started forever
        let waiting = io.list_dir(&self.paths.prev_check_dir);
        if waiting.iter().any(|n| !self.prev_tried.contains(n)) && io.verify_prev() {
            self.prev_tried = waiting;
        }
    }

    /// A way in that this boot's newest builds had and that stays gone sends back the newest
    /// build whose baseline had it, without quarantine: it may not be that build's doing, so once
    /// per boot at most. True while one is down. Newest first in `watched`.
    fn watch_conn(
        &mut self,
        io: &mut dyn WorkerIo,
        watched: &[(String, String, String)],
        boot: &str,
        up: u64,
    ) -> bool {
        let spent = !boot.is_empty()
            && io
                .read(&self.paths.watch_conn_rolled)
                .is_some_and(|t| t.starts_with(boot));
        let items: Vec<String> = if spent {
            Vec::new()
        } else {
            let mut v: Vec<String> = Vec::new();
            for it in watched.iter().flat_map(|e| e.2.split(',')) {
                if !it.is_empty() && !v.iter().any(|x| x == it) {
                    v.push(it.to_string());
                }
            }
            v
        };
        self.conn_down.retain(|k, _| items.contains(k));
        // a ship stops things on purpose: its own checks judge that, and the clock starts over
        let busy = io.read(&self.paths.ship_txn).is_some_and(|t| {
            t.lines().any(|l| {
                matches!(
                    l,
                    "phase=staged"
                        | "phase=trial"
                        | "phase=promote"
                        | "phase=check"
                        | "phase=manifest"
                        | "phase=rollback"
                )
            })
        });
        if busy {
            self.conn_down.clear();
            return false;
        }
        let mut lost: Option<String> = None;
        for it in &items {
            match io.conn_ok(it) {
                Some(true) => {
                    self.conn_down.remove(it);
                }
                Some(false) => {
                    let since = *self.conn_down.entry(it.clone()).or_insert(up);
                    if up.saturating_sub(since) >= WATCH_CONN_S && lost.is_none() {
                        lost = Some(it.clone());
                    }
                }
                None => {}
            }
        }
        let Some(it) = lost else {
            return !self.conn_down.is_empty();
        };
        let blamed = watched
            .iter()
            .find(|e| e.2.split(',').any(|x| x == it))
            .map(|e| (e.0.clone(), e.1.clone()));
        if let Some((name, comp)) = blamed {
            let why = format!("conn lost: {it}");
            io.log(&format!("watch: {name}: {why}; auto-rollback"));
            if io.auto_rollback(&name, &why) && comp == "core" {
                self.regress.revive_at = Some(up + REGRESS_AFTER_S);
            }
        }
        true
    }

    fn watch_failing(&mut self, io: &mut dyn WorkerIo, comp: &str, up: u64) -> Option<String> {
        match comp {
            "core" => self
                .regress
                .down_since
                .filter(|s| up.saturating_sub(*s) >= REGRESS_AFTER_S)
                .map(|_| "core unhealthy 10 min".to_string()),
            "touch" => io
                .exists(&self.paths.ui_gave_up)
                .then(|| "UI launches gave up".to_string()),
            "lweb" | "phone" | "audio" => {
                let comm = match comp {
                    "lweb" => "luyaz-web",
                    "phone" => "luyaz-phone",
                    _ => "luyaz-audio",
                };
                let n = self.watch_absent.entry(comm.to_string()).or_default();
                match io.comm_running(comm) {
                    Some(false) => *n += 1,
                    Some(true) => *n = 0,
                    None => {}
                }
                (*n >= WATCH_ABSENT_ROUNDS).then(|| format!("{comm} gone"))
            }
            _ => None,
        }
    }

    // ── G3: clock trust (docs/LEDGER.md §7) ─────────────────────────────────
    // The first line stays compatible; the second carries versioned, boot-bound evidence.
    // Plausibility/continuity is only an estimated local wall clock, never verified UTC/NTP.
    pub fn clock_round(&mut self, io: &mut dyn WorkerIo) {
        let path = format!("{}/clock-ok", self.paths.tmp);
        let Some(at) = io.boot_time() else {
            io.write(&path, "0 0 0 none\n");
            return;
        };
        let w = io.wall();
        let Some(off) = i64::try_from(at.seconds)
            .ok()
            .and_then(|up| w.checked_sub(up))
        else {
            io.write(&path, "0 0 0 none\n");
            return;
        };
        if self.clock.boot != at.boot_id {
            self.clock = ClockState {
                boot: at.boot_id.clone(),
                ..Default::default()
            };
        }
        let first = *self.clock.first.get_or_insert(off);
        if let Some(tz) = io.tz_offset_s() {
            if self.clock.tz.is_some_and(|old| old != tz) {
                self.clock.tz_prev = self.clock.tz;
                self.clock.tz_changed_at = Some(at.seconds);
            }
            self.clock.tz = Some(tz);
        }
        let last_wall = num(io.read(&self.paths.wall_last));
        self.restep(io, off, at.seconds);
        let source = if self
            .clock
            .anchor
            .is_some_and(|a| off.abs_diff(a) > WALL_STEP_TOLERANCE_S)
        {
            ClockSource::Revoked
        } else if w < CLOCK_YEAR_MIN
            || i64::try_from(last_wall)
                .ok()
                .is_none_or(|last| last > 0 && w < last.saturating_sub(86_400))
        {
            ClockSource::None
        } else if self.clock.anchor.is_some() {
            ClockSource::Continuity
        } else if off.saturating_sub(first) > 86_400 {
            ClockSource::Jump
        } else if last_wall > 0 {
            ClockSource::LastWall
        } else {
            ClockSource::Year
        };
        let mono = u64::try_from(io.mono_s()).ok();
        let mut evidence = ClockEvidence::observation(w, at, mono, source);
        // Root-provisioned, bounded one-shot evidence only. No network calls or periodic
        // upstream query. Re-reading cannot refresh the anchor's original source lifetime.
        if let Some(anchor) = io
            .utc_anchor()
            .filter(|s| s.len() <= 4096)
            .and_then(|s| serde_json::from_str::<luyaz_alerts::utc::UtcAnchor>(&s).ok())
        {
            anchor.apply(&mut evidence);
        }
        if evidence
            .status(Some(&evidence.observed_at), w)
            .wall_usable()
        {
            self.clock.anchor = Some(off);
            // Preserve the existing hourly maximum, now also bounded by elapsed time. A wall
            // step cannot cause extra flash writes. This history remains an estimate.
            let up = evidence.observed_at.seconds;
            if self
                .clock
                .persisted_at
                .is_none_or(|t| up.saturating_sub(t) >= 3600)
                && u64::try_from(w)
                    .ok()
                    .is_some_and(|w| w >= last_wall.saturating_add(3600))
            {
                io.persist(&self.paths.wall_last, &format!("{w}\n"));
                self.clock.persisted_at = Some(up);
            }
        }
        io.write(&path, &evidence.encode());
        self.clock.last = Some(evidence);
    }

    /// A small step, or this boot's first network time set ([`FIRST_SYNC_WINDOW_S`]), that holds
    /// still for [`RESTEP_ROUNDS`] rounds becomes the new anchor (the rounds until then still
    /// report `revoked`, so readers see the step). Anything else clears the count.
    fn restep(&mut self, io: &mut dyn WorkerIo, off: i64, boot_s: u64) {
        let Some(anchor) = self.clock.anchor else {
            self.clock.pending = None;
            return;
        };
        let step = off.abs_diff(anchor);
        let c = &self.clock;
        let zone_move = c
            .tz
            .zip(c.tz_prev)
            .map(|(now, was)| now - was)
            .filter(|_| step > RESTEP_MAX_S && step <= FIRST_SYNC_MAX_S)
            .filter(|moved| (off - anchor).abs_diff(*moved) <= TZ_STEP_TOLERANCE_S)
            .filter(|_| {
                c.tz_changed_at
                    .is_some_and(|t| boot_s.abs_diff(t) <= TZ_LINK_S)
            });
        let held = match self.clock.pending {
            Some((p, n)) if off.abs_diff(p) <= WALL_STEP_TOLERANCE_S => n,
            _ => 0,
        };
        let first_sync = zone_move.is_none()
            && step > RESTEP_MAX_S
            && step <= FIRST_SYNC_MAX_S
            && !self.clock.first_sync_done
            // seen in the window; a hold that began there may finish after it
            && (held > 0 || boot_s <= FIRST_SYNC_WINDOW_S);
        let zone_move = zone_move.is_some();
        if step <= WALL_STEP_TOLERANCE_S || (step > RESTEP_MAX_S && !first_sync && !zone_move) {
            self.clock.pending = None;
            return;
        }
        let n = held + 1;
        if n < RESTEP_ROUNDS {
            self.clock.pending = Some((off, n));
            return;
        }
        io.log(&format!(
            "clock: {}wall stepped {} s and held {n} rounds; trusted again",
            if first_sync {
                "first network time after boot: "
            } else if zone_move {
                "time zone moved: "
            } else {
                ""
            },
            off - anchor
        ));
        if zone_move {
            io.log(&format!(
                "clock: time zone offset {} s -> {} s",
                self.clock.tz_prev.unwrap_or_default(),
                self.clock.tz.unwrap_or_default()
            ));
        }
        self.clock.first_sync_done |= first_sync;
        self.clock.anchor = Some(off);
        self.clock.pending = None;
    }

    // ── §4: is the core healthy ─────────────────────────────────────────────
    pub fn core_round(&mut self, io: &mut dyn WorkerIo) {
        let h = io.healthz();
        let up = io.uptime();
        let (bad, what) = match &h {
            Health::Ok => (false, "200".to_string()),
            Health::Starting => (up >= CORE_BOOT_S, "starting".to_string()),
            Health::Bad(s) => (true, s.clone()),
            Health::Down(s) => (true, format!("no answer: {s}")),
        };
        self.core.bad_rounds = if bad { self.core.bad_rounds + 1 } else { 0 };
        let unhealthy = self.core.bad_rounds >= 2;
        if unhealthy && !self.core.unhealthy {
            io.log(&format!(
                "core unhealthy: /healthz {what} for {} rounds",
                self.core.bad_rounds
            ));
        } else if !unhealthy && self.core.unhealthy {
            io.log(&format!("core healthy again (/healthz {what})"));
        }
        self.core.unhealthy = unhealthy;
        self.core.last = Some(what);
        self.safe_round(io);
        self.regress_round(io);
        // §6: the alert SMS while the core cannot send them, except while it is being replaced
        // (D6: its replacement is expected within the trial)
        if unhealthy && !io.core_being_replaced() {
            io.alert_sms();
        }
    }

    // ── 1212-L2: global safe mode ──────────────────────────────────────────
    /// While `/data/luyaz/SAFE` exists the core is down on purpose: say so once per SAFE mark
    /// (`safe-mode`, sent by this sentinel's SMS round since the core is not running), and
    /// [`Worker::regress_round`] neither opens core-down nor restarts the core.
    fn safe_round(&mut self, io: &mut dyn WorkerIo) {
        let Some(mark) = io.read(&self.paths.safe) else {
            self.safe_said = None;
            return;
        };
        let id = safe_event_id(&mark, io.mtime(&self.paths.safe));
        if self.safe_said.as_deref() == Some(id.as_str()) {
            return;
        }
        let why: String = mark
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .chars()
            .take(120)
            .collect();
        io.alert_id(&id, "safe-mode", &why);
        io.log(&format!(
            "safe mode on ({why}): the core is not started; no core-down, no restart"
        ));
        self.safe_said = Some(id);
    }

    // ── regress: the core down, the recorder stalled ────────────────────────
    pub fn regress_round(&mut self, io: &mut dyn WorkerIo) {
        let before = self.regress.clone();
        let up = io.uptime();
        // SAFE: the inits start no core on purpose; nothing to report or bring back (1212-L2)
        let replacing = io.core_being_replaced() || self.safe_said.is_some();
        let boot = boot8(io);
        let r = &mut self.regress;
        // F1: unhealthy 10 min in a row (BOOTTIME), not while a ship replaces the core
        if self.core.unhealthy && !replacing {
            let since = *r.down_since.get_or_insert(up);
            if r.down_open.is_none() && up.saturating_sub(since) >= REGRESS_AFTER_S {
                let id = format!("core-down-{boot}-{since}");
                let what = self.core.last.clone().unwrap_or_default();
                let text = format!(
                    "/healthz {what} for {} min; attribution unknown",
                    (up - since) / 60
                );
                io.alert_id(&format!("rg-{id}-open"), "regress-core-down", &text);
                io.log(&format!("regress: core down since {since} s: {id}"));
                r.down_open = Some(id);
            }
            // nobody else brings it back once procd has given up (10-26: down 50 min): restart
            // it now, then after 10, 20, 40 min and hourly
            if r.down_open.is_some() && up >= r.revive_at.unwrap_or(0) {
                r.revives += 1;
                let n = r.revives;
                match io.restart_core() {
                    Ok(()) => io.log(&format!("regress: restarted the core (try {n})")),
                    Err(e) => io.log(&format!("regress: core restart {n} failed: {e}")),
                }
                let wait = (REGRESS_AFTER_S << (n - 1).min(4)).min(REVIVE_MAX_S);
                r.revive_at = Some(up + wait);
            }
        } else {
            r.down_since = None;
            if !self.core.unhealthy
                && let Some(id) = r.down_open.take()
            {
                let text = match r.revives {
                    0 => "core healthy again".to_string(),
                    n => format!("core healthy again after {n} sentinel restart(s)"),
                };
                io.alert_id(&format!("rg-{id}-close"), "regress-core-down", &text);
                io.log(&format!("regress: core back: {id}"));
            }
            if !self.core.unhealthy {
                r.revives = 0;
                r.revive_at = None;
            }
        }
        // O1: the recorder's clock runs on open.json alone (a health flap does not reset it); a
        // replacement pauses it
        let m = io.mtime(&self.paths.long_open);
        if let (Some(last), true) = (r.last_up, replacing)
            && let Some(c) = r.rec_changed.as_mut()
        {
            *c += up.saturating_sub(last);
        }
        r.last_up = Some(up);
        if m.is_none() {
            // not there (the layer is off): nothing to judge
        } else if m != r.rec_mtime || r.rec_changed.is_none() {
            r.rec_mtime = m;
            r.rec_changed = Some(up);
            if let Some(id) = r.rec_open.take() {
                io.alert_id(
                    &format!("rg-{id}-close"),
                    "regress-recorder",
                    "open.json written again",
                );
                io.log(&format!("regress: recorder writing again: {id}"));
            }
        } else if let Some(c) = r.rec_changed
            && r.rec_open.is_none()
            && up.saturating_sub(c) >= REGRESS_AFTER_S
            && !self.core.unhealthy
            && r.down_open.is_none()
        {
            // the core answers and still writes nothing (while it is down, core-down says it)
            let id = format!("recorder-{boot}-{c}");
            let text = format!("long/open.json not written for {} min", (up - c) / 60);
            io.alert_id(&format!("rg-{id}-open"), "regress-recorder", &text);
            io.log(&format!("regress: recorder stalled since {c} s: {id}"));
            r.rec_open = Some(id);
        }
        if self.regress != before {
            io.write(
                &format!("{}/regress", self.paths.state),
                &self.regress.encode(),
            );
        }
    }

    // ── regress: a filesystem running out of space ─────────────────────────
    /// Here, not in the core: a full /data is what stops the core (10-26 ENOSPC crash loop).
    pub fn disk_round(&mut self, io: &mut dyn WorkerIo) {
        let before = self.regress.disk_open.clone();
        let up = io.uptime();
        for &(name, path) in DISKS {
            let Some(d) = io.disk_free(path) else {
                continue;
            };
            let open = self.regress.disk_open.get(name).cloned();
            let room = format!(
                "{path} {}/{} MB, {}/{} inodes free",
                d.free >> 20,
                d.total >> 20,
                d.ifree,
                d.itotal
            );
            if open.is_none() && d.low(1) {
                let boot = boot8(io);
                let id = format!("disk-{name}-{boot}-{up}");
                let big = io.largest(path);
                let mut text = room;
                if !big.is_empty() {
                    text.push_str(&format!("; {big}"));
                }
                io.alert_id(&format!("rg-{id}-open"), "regress-disk", &text);
                io.log(&format!("regress: {text}: {id}"));
                self.regress.disk_open.insert(name.into(), id);
            } else if let Some(id) = open
                && !d.low(2)
            {
                let text = format!("{room} again");
                io.alert_id(&format!("rg-{id}-close"), "regress-disk", &text);
                io.log(&format!("regress: {text}: {id}"));
                self.regress.disk_open.remove(name);
            }
        }
        if self.regress.disk_open != before {
            io.write(
                &format!("{}/regress", self.paths.state),
                &self.regress.encode(),
            );
            io.write(
                &self.paths.disk_open,
                &serde_json::to_string(&self.regress.disk_open).unwrap_or_default(),
            );
        }
    }

    // ── G4: the Wi-Fi watchdog ──────────────────────────────────────────────
    fn end_episode(&mut self, io: &mut dyn WorkerIo) {
        io.log("scenario heartbeat is back; outage over");
        // We held sleep off; the engine sits in away until it releases the takeover, and away lets
        // the device sleep — so give that back.
        if self.wifi.sleep_held {
            io.set_autosleep(true);
        }
        let w = &mut self.wifi;
        w.sleep_held = false;
        w.episode = None;
        w.took_over = false;
        w.next_try = 0;
        w.backoff = 0;
        w.alerted_silent = false;
        w.alerted_restore = false;
    }

    fn arm_rtc(&mut self, io: &mut dyn WorkerIo) {
        // Make sure the RTC wakes the device within five minutes so this gets to run. Never pushes an
        // earlier alarm out — the engine arms its own, and whichever is sooner should win.
        let base = num(io.read(&format!("{}/since_epoch", self.paths.rtc)));
        if base == 0 {
            return;
        }
        let want = base + 300;
        let alarm = format!("{}/wakealarm", self.paths.rtc);
        let cur = num(io.read(&alarm));
        if cur <= base || cur > want {
            io.poke(&alarm, "0\n");
            io.poke(&alarm, &format!("{want}\n"));
        }
    }

    pub fn guard_round(&mut self, io: &mut dyn WorkerIo) {
        let now = io.uptime();
        // /proc/uptime counts through suspend, but neither our sleep nor the engine's does. Rounds
        // much further apart than INTERVAL mean we were asleep: the engine then gets a full STALE
        // window before it counts as gone.
        let prev = self.wifi.last_round;
        self.wifi.last_round = now;
        if prev > 0 && now.saturating_sub(prev) > WAKE_GAP_S {
            self.wifi.woke = now;
            io.log(&format!(
                "device was asleep ~{}s; giving the scenario engine {STALE_S}s to check in",
                now - prev
            ));
        }
        if now < GRACE_S {
            return;
        }
        let hb = num(io.read(&self.paths.heartbeat));
        if hb > 0 {
            self.wifi.seen = true;
        }

        let why = if self.wifi.seen {
            if hb > 0 && now.saturating_sub(hb) <= STALE_S {
                if self.wifi.episode.is_some() {
                    self.end_episode(io);
                }
                return;
            }
            // Just woke and no outage already under way: wait, don't judge.
            let woke = self.wifi.woke;
            if self.wifi.episode.is_none() && woke > 0 && now.saturating_sub(woke) <= STALE_S {
                return;
            }
            if hb > 0 {
                format!("no heartbeat for {}s", now.saturating_sub(hb))
            } else {
                "heartbeat file gone".into()
            }
        } else {
            // Never seen one: normal early on; well after boot the engine never started at all.
            if now < NEVER_SEEN_S {
                return;
            }
            "no heartbeat since boot".into()
        };
        if self.wifi.episode.is_none() {
            self.wifi.episode = Some(now);
            io.log(&format!("scenario engine looks gone: {why}"));
        }
        // the engine runs in the core: with the core down, regress-core-down tells it (10-26: two
        // texts for one stop); the rescue below still runs
        if !self.wifi.alerted_silent && !self.core.unhealthy {
            self.wifi.alerted_silent = true;
            io.alert("agent-silent", &why);
        }
        if io.beaconing() {
            return; // Wi-Fi is up; nothing to rescue
        }
        // Engine gone and nothing broadcasting. From here the device must not suspend, and Wi-Fi comes
        // back on — over any "AP off" set by hand: with the engine dead there is no telling the two
        // apart, and a phone stranded without network is the worse mistake.
        io.set_autosleep(false);
        self.wifi.sleep_held = true;
        self.arm_rtc(io);
        if !self.wifi.took_over {
            io.write(&self.paths.marker, &format!("{now}\n"));
            self.wifi.took_over = true;
            io.log("taking over Wi-Fi");
            io.alert(
                "wifi-takeover",
                &format!("agent gone ({why}), Wi-Fi was off; turning it on"),
            );
        }
        if now < self.wifi.next_try {
            return;
        }
        match io.restore_wifi() {
            Ok(()) => {
                io.log("Wi-Fi restored");
                self.wifi.next_try = 0;
                self.wifi.backoff = 0;
            }
            Err(e) => {
                let b = if self.wifi.backoff > 0 {
                    self.wifi.backoff
                } else {
                    60
                };
                self.wifi.next_try = io.uptime() + b;
                self.wifi.backoff = (b * 2).min(BACKOFF_MAX_S);
                io.log(&format!("Wi-Fi restore failed ({e}); next try in {b}s"));
                if !self.wifi.alerted_restore {
                    self.wifi.alerted_restore = true;
                    io.alert("wifi-restore-failed", "could not turn Wi-Fi on; retrying");
                }
            }
        }
    }

    /// Keep an eye on the RTC whenever the APs are down, even with the engine alive: if it dies
    /// while the device is suspended, only a wake gets this running again.
    pub fn rtc_round(&mut self, io: &mut dyn WorkerIo) {
        if !io.beaconing() {
            self.arm_rtc(io);
        }
    }

    // ── G7: log caps ────────────────────────────────────────────────────────
    pub fn logcap_round(&mut self, io: &mut dyn WorkerIo) {
        let (a, ab) = (self.paths.cap_logs.clone(), self.paths.cap_bytes);
        let (b, bb) = (self.paths.cap_tmp_logs.clone(), self.paths.cap_tmp_bytes);
        self.logcap_list(io, ab, &a);
        self.logcap_list(io, bb, &b);
    }

    fn logcap_list(&mut self, io: &mut dyn WorkerIo, cap: u64, logs: &[String]) {
        for f in logs {
            let Some(sz) = io.size(f) else { continue };
            if sz <= cap {
                continue;
            }
            // The fd scan is a walk over every open file on the device, so after a refusal it is not
            // repeated for an hour (per log: one refused log does not hold the others back).
            let skip = self
                .logcap_skip
                .iter()
                .find(|(p, _)| p == f)
                .map(|(_, t)| *t)
                .unwrap_or(0);
            let up = io.uptime();
            if skip > 0 && up.saturating_sub(skip) < LOGCAP_RETRY_S {
                continue;
            }
            if !io.appenders_only(f) {
                // truncating under a non-append writer leaves a hole the size of the old log
                if skip == 0 {
                    io.log(&format!(
                        "not capping {f}: a writer did not open it for append"
                    ));
                }
                self.logcap_skip.retain(|(p, _)| p != f);
                self.logcap_skip.push((f.clone(), up.max(1)));
                continue;
            }
            self.logcap_skip.retain(|(p, _)| p != f);
            if io.cap_log(f) {
                io.log(&format!(
                    "capped {f} at {sz} bytes (previous copy in {f}.old)"
                ));
            }
        }
    }

    // ── F5: dropbear (10-09 audit; the only way in from abroad) ─────────────
    // Judged by a LISTEN socket on :2222, not by a process name: a session child of a dead listener
    // would still be called "dropbear". Only starts it (the kit's start_dropbear.sh); never changes
    // its configuration.
    pub fn dropbear_round(&mut self, io: &mut dyn WorkerIo) {
        if io.uptime() < GRACE_S {
            return;
        }
        if io.dropbear_listening() {
            self.dropbear_missing = 0;
            self.dropbear_limit_said = false;
            return;
        }
        self.dropbear_missing += 1;
        if self.dropbear_missing < 2 {
            return;
        }
        let now = io.mono_s();
        self.dropbear_starts.retain(|t| now - t < 3600);
        if self.dropbear_starts.len() >= DROPBEAR_PER_HOUR {
            if !self.dropbear_limit_said {
                self.dropbear_limit_said = true;
                io.log("dropbear still not listening on :2222; already started 3 times this hour, waiting");
                io.alert(
                    "dropbear-down",
                    "SSH (:2222) keeps going away; restart limit reached",
                );
            }
            return;
        }
        self.dropbear_starts.push(now);
        self.dropbear_missing = 0;
        let ok = io.start_dropbear();
        io.log(&format!(
            "dropbear not listening on :2222 for 2 rounds: started it again{}",
            if ok { "" } else { " (start script failed)" }
        ));
        io.alert(
            "dropbear-restarted",
            "SSH (:2222) was not listening; started it again",
        );
    }
}
