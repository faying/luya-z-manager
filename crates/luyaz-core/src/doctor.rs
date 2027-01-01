//! Phase 10 X11: `<core> doctor` — the health check (manager docs/designs/u60-phase10.md
//! 「X11 核心接管体检」). touch-ui `scripts/doctor.sh` is a thin shim over it; the old shell body
//! (doctor-legacy.sh) and its parity tests are gone (Luya-Z rename F4).
//!
//! A one-shot subcommand: main.rs dispatches it before anything else (no runtime, no flock, no pid
//! file, no crash markers, no migration, no core log), and the first thing it does is rename the
//! process (`luyaz-doctor`), so nothing that recognises the core by `/proc/<pid>/comm`
//! (`luyaz-core*`) takes it for a second core.
//!
//! Clock rows use shared, fresh, boot-bound evidence (P0-01). Commands and paths take `DOC_*`
//! overrides, so the fixture in `doctor/testdata/setup.sh` drives every row; the expected
//! outputs are the goldens and snapshots beside it.
//!
//! Rows: boot-sync, fota, clock, crashes, disk, svc-*, dup-*, heartbeat, takeover, wifi, screen,
//! alerts, sms, whiteout, phonehome, CHILL, HTTP; modes `--tsv`, `--tsv2`, `--manifest`,
//! `--tree-fp`, `--ledger-selftest`, `--calibrate-standby`, `--report`.

use std::process::Command;
#[cfg(test)]
use std::process::Stdio;
use std::time::Duration;

/// What the process calls itself while it runs doctor (not a core name: `paths::is_core`).
pub const COMM: &str = "luyaz-doctor";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Text,
    Tsv,
    Tsv2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub level: &'static str,
    pub id: &'static str,
    pub label: &'static str,
    pub detail: String,
    pub label_en: &'static str,
    pub detail_en: String,
}

fn row(
    level: &'static str,
    id: &'static str,
    label: &'static str,
    detail: String,
    label_en: &'static str,
    detail_en: String,
) -> Row {
    Row {
        level,
        id,
        label,
        detail,
        label_en,
        detail_en,
    }
}

/// Commands and paths, each `${DOC_X:-default}` (the tests point them into a fixture).
pub struct Cfg {
    ubus: Vec<String>,
    uci: Vec<String>,
    date: Vec<String>,
    df: Vec<String>,
    uptime: String,
    clock_ok: String,
    alerts: String,
    /// `regress-sms-off`: the owner turned regress SMS off (detection goes on)
    regress_off: String,
    /// `/data/luyaz/SAFE`: global safe mode (1209X-J1); the first row says so while it exists
    safe: String,
    crash: String,
    data_dir: String,
    tmp_dir: String,
    device_id: String,
    initd: String,
    rc: String,
    ps: Vec<String>,
    wget: Vec<String>,
    /// `iw`, for each AP's actual channel width
    iw: Vec<String>,
    proc_dir: String,
    heartbeat: String,
    marker: String,
    uid_state: String,
    uid_want: String,
    /// the touch UI's main-loop heartbeat, `<pid> <CLOCK_MONOTONIC ms>` (1209X-G3)
    ui_beat: String,
    lweb_bin: String,
    overlay_rcd: String,
    /// FOTA 封锁（`# u60-cloud-fota` 行）所在的 hosts；`cloud_dir` 在才算机主封过
    hosts: String,
    cloud_dir: String,
    /// 原厂下载升级包的地方、正在安装的标记
    cache_dir: String,
    fota_busy: String,
    /// 防火墙层的 FOTA 封锁（`U60_FOTA` 链，按 SNI/Host 里的 ztems.com 拒绝）
    iptables: Vec<String>,
    daemon_conf: String,
    core_url: String,
    ip: Vec<String>,
    manifest: String,
    ship_txn: String,
    ship_hb: String,
    md5_cache: String,
    /// DOC_MD5SUM: hash with that command; unset: in-process (the same hex as busybox md5sum)
    md5sum: Option<Vec<String>>,
    ts_dir: String,
    ts_tuning: String,
    /// the touch UI's fonts, beside the program
    ui_fonts: String,
    /// its operator logos (Luya-Z D5: with the program)
    ui_logos: String,
    u60d_plugins: String,
    boot_id_file: String,
    fp: String,
    fp_changed: String,
    standby_stat: String,
    standby_base: String,
    ledger_dir: String,
    ledger_tmp: String,
    crashcap_dir: String,
    keylog: String,
    mss_recovery: String,
    kmsg: String,
    jsonfilter: Vec<String>,
    wan_if: String,
    /// The IPA netdev's tx queues (`tx-*/tx_timeout`, ext-1210 IPA §E4).
    ipa_queues: String,
    /// `battery_zte` and `qcom-battery` (the battery-health row, 1213-P1)
    battery_zte: String,
    qcom_battery: String,
    route: String,
    selftest_wait: i64,
    scorecard_url: String,
    calib_url: String,
    chill: chill::Cfg,
    /// whole-home ad blocking: its state dir and the rule file in dnsmasq's conf-dir
    adblock_dir: String,
    adblock_runtime: String,
    core_env: String,
    netrec_dir: String,
    /// the eSIM bundle (lpac) and the card lock luyaz-esim takes (esim-card-guard.md §3)
    esim_dir: String,
    esim_lock: String,
}

impl Cfg {
    pub fn from(get: &dyn Fn(&str) -> Option<String>) -> Cfg {
        let s = |k: &str, d: &str| {
            get(k)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| d.to_owned())
        };
        // unquoted in sh: word-split
        let w = |k: &str, d: &str| {
            s(k, d)
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        // GUARD_TMP=/tmp/luyaz, U60D_PLUGINS=/data/luyaz/core/plugins, UID_STATE=/data/luyaz/screen:
        // literal paths, no root (Luya-Z rename E3: the old trees are gone, no luyaz_dir)
        let data_dir = "/data/luyaz/core";
        let uid_state = "/data/luyaz/screen";
        let guard_tmp = "/tmp/luyaz";
        Cfg {
            ubus: w("DOC_UBUS", "ubus"),
            uci: w("DOC_UCI", "uci"),
            date: w("DOC_DATE", "date"),
            df: w("DOC_DF", "df"),
            uptime: s("DOC_UPTIME", "/proc/uptime"),
            clock_ok: s("DOC_CLOCK_OK", &format!("{guard_tmp}/clock-ok")),
            alerts: s("DOC_ALERTS", "/data/alerts"),
            regress_off: s("DOC_REGRESS_SMS_OFF", luyaz_api::alerts::REGRESS_SMS_OFF),
            safe: s("DOC_SAFE", "/data/luyaz/SAFE"),
            crash: s("DOC_CRASH", "/data/crashlog"),
            data_dir: s("DOC_DATA", "/data"),
            tmp_dir: s("DOC_TMP", "/tmp"),
            device_id: s("DOC_DEVICE_ID", "/data/luyaz/web-device-id"),
            initd: s("DOC_INITD", "/etc/init.d"),
            rc: s("DOC_RC", "/etc/rc.local"),
            ps: w("DOC_PS", "ps w"),
            wget: w("DOC_WGET", "wget"),
            iw: w("DOC_IW", "/usr/sbin/iw"),
            proc_dir: s("DOC_PROC", "/proc"),
            heartbeat: s("DOC_HEARTBEAT", "/tmp/scenario.heartbeat"),
            marker: s("DOC_MARKER", "/tmp/luyaz/wifiguard.took-over"),
            uid_state: s("DOC_UID_STATE", uid_state),
            uid_want: s("DOC_UID_WANT", "/tmp/luyaz/screen.want"),
            ui_beat: s("DOC_UI_BEAT", "/tmp/luyaz/ui.beat"),
            lweb_bin: s("DOC_LWEB_BIN", "/data/luyaz/luyaz-web"),
            overlay_rcd: s("DOC_OVERLAY_RCD", "/zteoverlay/etc-upper_a/rc.d"),
            hosts: s("DOC_HOSTS", "/etc/hosts"),
            cloud_dir: s("DOC_CLOUD_DIR", "/data/u60-cloud"),
            cache_dir: s("DOC_CACHE_DIR", "/cache"),
            fota_busy: s("DOC_FOTA_BUSY", "/tmp/fota_install_processing"),
            iptables: w("DOC_IPTABLES", "iptables"),
            daemon_conf: s("DOC_DAEMON_CONF", "/etc/config/zte_topsw_daemon.conf"),
            core_url: s("DOC_DATAD_URL", "http://127.0.0.1:9460/v2/state"),
            ip: w("DOC_IP", "ip"),
            manifest: s("DOC_MANIFEST", crate::paths::MANIFEST),
            ship_txn: s("DOC_SHIP_TXN", "/data/luyaz/ship/txn"),
            ship_hb: s("DOC_SHIP_HB", "/tmp/luyaz/ship/heartbeat"),
            md5_cache: s("DOC_MD5_CACHE", "/tmp/luyaz/doctor/md5"),
            md5sum: get("DOC_MD5SUM")
                .filter(|v| !v.is_empty())
                .map(|v| v.split_whitespace().map(str::to_owned).collect()),
            ts_dir: s("DOC_TS_DIR", "/data/tailscale"),
            ts_tuning: s("DOC_TS_TUNING", "/data/tailscale/tuning.env"),
            ui_fonts: s("DOC_UI_FONTS", "/data/luyaz/ui/fonts"),
            ui_logos: s("DOC_UI_LOGOS", "/data/luyaz/ui/operator-logos"),
            u60d_plugins: s("DOC_U60D_PLUGINS", &format!("{data_dir}/plugins")),
            boot_id_file: s("DOC_BOOT_ID_FILE", "/proc/sys/kernel/random/boot_id"),
            fp: s("DOC_FP", &format!("{guard_tmp}/ledger/fp")),
            fp_changed: s("DOC_FP_CHANGED", &format!("{guard_tmp}/ledger/fp-changed")),
            standby_stat: s("DOC_STANDBY_STAT", "/tmp/standby.stat"),
            standby_base: s("DOC_STANDBY_BASE", "/data/luyaz/scripts/standby.baseline"),
            ledger_dir: s("DOC_LEDGER_DIR", crate::longterm::DIR),
            ledger_tmp: s("DOC_LEDGER_TMP", &format!("{guard_tmp}/ledger")),
            crashcap_dir: s("DOC_CRASHCAP_DIR", "/data/crashcap"),
            keylog: s("DOC_KEYLOG", "/data/logfs/key.log"),
            mss_recovery: s(
                "DOC_MSS_RECOVERY",
                "/sys/class/remoteproc/remoteproc0/recovery",
            ),
            kmsg: s("DOC_KMSG", "/dev/kmsg"),
            jsonfilter: w("DOC_JSONFILTER", "jsonfilter"),
            wan_if: s("DOC_WAN_IF", "rmnet_data0"),
            ipa_queues: s("DOC_IPA_QUEUES", "/sys/class/net/rmnet_ipa0/queues"),
            battery_zte: s("DOC_BATTERY_ZTE", "/sys/class/power_supply/battery_zte"),
            qcom_battery: s("DOC_QCOM_BATTERY", "/sys/class/qcom-battery"),
            route: s("DOC_ROUTE", "/proc/net/route"),
            selftest_wait: digits(&s("DOC_SELFTEST_WAIT", "6")).unwrap_or(6),
            scorecard_url: s("DOC_SCORECARD_URL", "http://127.0.0.1:9460/v2/scorecard"),
            calib_url: s("DOC_CALIB_URL", "http://127.0.0.1:9460/v2/longterm/calib"),
            chill: chill::Cfg {
                env: s("DOC_CHILL_ENV", "/data/chill/chill.env"),
                state: s("DOC_CHILL_STATE", "/tmp/chill.state"),
                ip: w("DOC_IP", "ip"),
                template: s("DOC_CHILL_TEMPLATE", "/data/chill/template.yaml"),
                dir: s("DOC_CHILL_DIR", "/data/chill"),
                dhcp: s("DOC_CHILL_DHCP", "/etc/config/dhcp"),
                pidfile: s("DOC_CHILL_PID", "/tmp/chill.core.pid"),
                lan_v6_flag: s("DOC_LAN_V6_FLAG", "/data/luyaz/scripts/lan-ipv6-off"),
                lan_v6_sys: s(
                    "DOC_LAN_V6_SYS",
                    "/proc/sys/net/ipv6/conf/br-lan/disable_ipv6",
                ),
            },
            adblock_dir: s("DOC_ADBLOCK_DIR", crate::engines::adblock::DIR),
            adblock_runtime: s("DOC_ADBLOCK_RUNTIME", crate::engines::adblock::RUNTIME),
            core_env: s("DOC_CORE_ENV", &format!("{data_dir}/core.env")),
            netrec_dir: s("DOC_NETREC_DIR", crate::netrec::DIR),
            esim_dir: s("DOC_ESIM_DIR", "/data/esim"),
            esim_lock: s("DOC_ESIM_LOCK", luyaz_esim::CARD_FLOCK),
        }
    }
}

/// `$(cmd args)`: stdout, trailing newlines dropped; a command that is not there gives "".
fn sh_out(cmd: &[String], args: &[&str], quiet: bool) -> String {
    strip_nl(sh_raw(cmd, args, quiet))
}

/// The command's stdout as it is (a pipe's input).
fn sh_raw(cmd: &[String], args: &[&str], quiet: bool) -> String {
    let Some((prog, pre)) = cmd.split_first() else {
        return String::new();
    };
    let Some(o) = within(Command::new(prog).args(pre).args(args)) else {
        return String::new();
    };
    if !quiet {
        use std::io::Write;
        let _ = std::io::stderr().write_all(&o.stderr);
    }
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// One command's deadline (`DOC_CMD_LIMIT_MS` overrides). doctor run from a shell has no outer
/// limit (the health runner's is for the whole run), so a hung `ubus` or `uci` must not hang it.
fn cmd_limit() -> Duration {
    std::env::var("DOC_CMD_LIMIT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(Duration::from_secs(10), Duration::from_millis)
}

/// Run under [`cmd_limit`] in its own process group; a timeout says so on stderr and counts as a
/// command that gave nothing.
fn within(cmd: &mut Command) -> Option<std::process::Output> {
    let prog = cmd.get_program().to_string_lossy().into_owned();
    let limit = cmd_limit();
    match luyaz_wifi::output_within(cmd, limit) {
        Ok(o) => Some(o),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            eprintln!("doctor: {prog} timed out after {} ms", limit.as_millis());
            let mut t = TIMED_OUT.lock().unwrap_or_else(|e| e.into_inner());
            if !t.contains(&prog) {
                t.push(prog);
            }
            None
        }
        Err(_) => None,
    }
}

/// The commands that ran out of time in this run: one `timeout` row says which (their own rows
/// read as "gave nothing").
static TIMED_OUT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn timeout_row() -> Option<Row> {
    let t = std::mem::take(&mut *TIMED_OUT.lock().unwrap_or_else(|e| e.into_inner()));
    (!t.is_empty()).then(|| {
        let names = t.join(", ");
        row(
            "warn",
            "timeout",
            "命令超时",
            format!(
                "{names} 超过 {} 秒没回，相关行按没读到判",
                cmd_limit().as_secs()
            ),
            "Command timeout",
            format!(
                "{names} gave no answer in {} s; rows from it read as unknown",
                cmd_limit().as_secs()
            ),
        )
    })
}

/// `within(..)` exited 0.
fn ok_within(cmd: &mut Command) -> bool {
    within(cmd).is_some_and(|o| o.status.success())
}

fn strip_nl(mut s: String) -> String {
    while s.ends_with('\n') {
        s.pop();
    }
    s
}

/// `case "$x" in '' | *[!0-9]*) x=<fallback>`
fn digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn cat(path: &str) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|b| strip_nl(String::from_utf8_lossy(&b).into_owned()))
}

/// The whole check, in doctor.sh's order. `None` slots are rows of later batches.
pub fn run(c: &Cfg, mode: Mode) -> Vec<Row> {
    let mut rows = Vec::new();
    // global safe mode first: while it is on, the rows below (core, web, phone … down) follow from it
    rows.extend(safe_mode(c));
    // the manifest: first line for people, last row for --tsv (R9)
    TIMED_OUT.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let m = manifest::state(c, false);
    let mrow = row(m.level, "manifest", "清单", m.text, "Manifest", m.text_en);
    if mode == Mode::Text {
        rows.push(mrow.clone());
    }
    rows.push(boot_sync(c));
    rows.push(fota(c));
    rows.extend(whiteout(c));
    rows.push(phonehome(c));
    rows.push(rpc_acl(c));
    rows.push(clock(c));
    rows.extend(services(c));
    rows.extend(chill::rows(c));
    rows.extend(adblock::rows(c));
    rows.extend(http(c));
    rows.extend(lanid(c));
    rows.push(heartbeat(c));
    rows.extend(takeover(c));
    rows.push(wifi(c));
    rows.push(screen(c));
    let unread = unread_alerts(c);
    rows.push(alerts(unread));
    rows.push(sms(c));
    rows.extend(sms_capacity(c));
    rows.extend(sms_journal());
    rows.extend(at_stranded());
    rows.extend(heat(c));
    rows.extend(usb_link(c));
    rows.extend(battery_health(c));
    rows.extend(cards(c));
    rows.extend(esim_lock(c));
    rows.push(crashes(c, unread));
    rows.extend(ipa_txq(c));
    rows.push(disk(c));
    rows.extend(tmp_disk(c));
    rows.extend(netrec(c));
    rows.extend(device_id(c));
    let (lv, d) = standby::check(c, false);
    let de = if mode == Mode::Tsv2 {
        standby::check(c, true).1
    } else {
        String::new()
    };
    rows.push(row(lv, "standby", "待机", d, "Standby", de));
    rows.extend(timeout_row());
    if mode != Mode::Text {
        rows.push(mrow);
    }
    rows
}

/// 1209X-J1: `/data/luyaz/SAFE` exists = the luyaz inits start nothing (the owner's switch, or
/// luyaz-recover.sh after 3 short unasked boots). No row at all when it is off.
fn safe_mode(c: &Cfg) -> Option<Row> {
    // the inits test `[ -e ]`: a directory or an unreadable SAFE counts as on too
    std::fs::metadata(&c.safe).ok()?;
    let t = std::fs::read(&c.safe).unwrap_or_default();
    let line = String::from_utf8_lossy(&t);
    let line = line.lines().next().unwrap_or("").trim();
    let line: String = line.chars().take(120).collect();
    Some(row(
        "warn",
        "safe",
        "安全模式",
        format!("SAFE 开着（{line}）：luyaz-core/web/phone/audio/chill 不会启动，原厂、SSH、Tailscale、哨兵照常；删 /data/luyaz/SAFE（tools/luyaz safe off）后下次开机恢复"),
        "Safe mode",
        format!("SAFE is on ({line}): luyaz-core/web/phone/audio/chill do not start; stock services, SSH, Tailscale and the sentinel run as usual; delete /data/luyaz/SAFE (tools/luyaz safe off), normal from the next boot"),
    ))
}

/// 1212-M2: our own AT commands left behind and still holding the AT lock or a port (the core writes
/// the file while one is out). No row when none is.
fn at_stranded() -> Option<Row> {
    let path =
        std::env::var("DOC_AT_STRANDED").unwrap_or_else(|_| crate::at::STRANDED_FILE.to_string());
    let raw = std::fs::read_to_string(path).ok()?;
    let (zh, en) = at_stranded_text(&raw, uptime_secs()?)?;
    Some(row("warn", "at", "AT 口", zh, "AT port", en))
}

fn uptime_secs() -> Option<u64> {
    std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split('.')
        .next()?
        .parse()
        .ok()
}

pub(crate) fn at_stranded_text(raw: &str, up: u64) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let rows = v.as_array().filter(|a| !a.is_empty())?;
    let secs = rows
        .iter()
        .filter_map(|r| r["since_uptime"].as_u64())
        .map(|t| up.saturating_sub(t))
        .max()
        .unwrap_or(0);
    let names: Vec<&str> = rows.iter().filter_map(|r| r["command"].as_str()).collect();
    let names = names.join("、");
    Some((
        format!(
            "core 自己的 AT 命令卡住 {secs} 秒没返回（{names}），握着 AT 锁：接听、挂断、通话查询都会失败；超过 5 分钟且没在通话时 core 会自己重启释放，不碰基带"
        ),
        format!(
            "the core's own AT command has been stuck {secs} s ({}), holding the AT lock: answer, hang up and call checks fail; past 5 min with no call the core restarts itself to free it, the modem untouched",
            names.replace('、', ", ")
        ),
    ))
}

/// `[ -c ]` names in the overlay's rc.d (`ls -la | awk '/^c/ {print $NF}'`), in ls order
fn char_devs(dir: &str) -> Vec<String> {
    use std::os::unix::fs::FileTypeExt;
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_char_device()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn whiteout(c: &Cfg) -> Option<Row> {
    if !std::path::Path::new(&c.overlay_rcd).is_dir() {
        return None;
    }
    let wo = char_devs(&c.overlay_rcd);
    let mut hit = String::new();
    for w in &wo {
        // sed 's/^[SK][0-9]*//'
        let n = match w.strip_prefix(['S', 'K']) {
            Some(r) => r.trim_start_matches(|ch: char| ch.is_ascii_digit()),
            None => w.as_str(),
        };
        if grep_q_e(&format!("^[^#]*[[:space:]]{n}$"), &c.daemon_conf) {
            hit.push(' ');
            hit.push_str(w);
        }
    }
    let d = &c.overlay_rcd;
    Some(if !hit.is_empty() {
        row(
            "bad",
            "whiteout",
            "开机链接",
            format!("被屏蔽的原厂服务:{hit}（删掉 {d} 里对应的字符设备）"),
            "Boot links",
            format!("Stock services masked:{hit} (delete their character devices in {d})"),
        )
    } else {
        let (z, e) = if wo.is_empty() {
            (String::new(), String::new())
        } else {
            // `$(echo $wo | tr '\n' ' ')` keeps a trailing blank; `$(echo $wo)` does not
            let n = wo.len();
            (
                format!("（另有 {n} 个无关的：{} ）", wo.join(" ")),
                format!(" ({n} unrelated: {})", wo.join(" ")),
            )
        };
        row(
            "ok",
            "whiteout",
            "开机链接",
            format!("开机同步名单里的服务没有被屏蔽{z}"),
            "Boot links",
            format!("No boot-sync service is masked{e}"),
        )
    })
}

fn grep_q_e(pattern: &str, file: &str) -> bool {
    ok_within(Command::new("grep").args(["-qE", pattern, file]))
}

/// `sed -n "s/^<key>='*\([^']*\)'*\$/\1/p"` over uci show output, one value per matching line
fn uci_val(out: &str, key: &str) -> String {
    let mut v = Vec::new();
    for l in out.split('\n') {
        if let Some(r) = l.strip_prefix(key).and_then(|r| r.strip_prefix('=')) {
            let r = r.trim_start_matches('\'');
            let end = r.find('\'').unwrap_or(r.len());
            if r[end..].bytes().all(|b| b == b'\'') {
                v.push(&r[..end]);
            }
        }
    }
    v.join("\n")
}

/// first lines of `$PROC/[0-9]*/comm` (`read -r`)
fn comms(c: &Cfg) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(&c.proc_dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.as_bytes().first().is_some_and(u8::is_ascii_digit))
        })
        .filter_map(|e| std::fs::read(e.path().join("comm")).ok())
        .map(|b| {
            String::from_utf8_lossy(&b)
                .split('\n')
                .next()
                .unwrap_or("")
                .trim_matches([' ', '\t'])
                .to_owned()
        })
        .collect()
}

fn phonehome(c: &Cfg) -> Row {
    let (mut pmq, mut ptr, mut psm) = (false, false, false);
    for comm in comms(c) {
        match comm.as_str() {
            "zte_mqtt_sdk_st" => pmq = true,
            "zte_topsw_tr069" => ptr = true,
            x if x.starts_with("zte_smart_manag") => psm = true,
            _ => {}
        }
    }
    let run = |b: bool| if b { "在跑" } else { "没在跑" };
    let run_en = |b: bool| if b { "running" } else { "not running" };
    let mq = uci_val(
        &sh_raw(&c.uci, &["-q", "show", "zwrt_mqtt.config"], true),
        "zwrt_mqtt.config.mqttOnreportEnable",
    );
    let (mqz, mqe) = match mq.as_str() {
        "1" => (
            format!("MQTT 上报开着（{}）", run(pmq)),
            format!("MQTT reporting on ({})", run_en(pmq)),
        ),
        "0" => ("MQTT 上报关着".to_owned(), "MQTT reporting off".to_owned()),
        _ => ("MQTT 读不到".to_owned(), "MQTT unreadable".to_owned()),
    };
    let trs = sh_out(&c.uci, &["-q", "show", "zwrt_tr069.ManagementServer"], true);
    let tre = uci_val(&trs, "zwrt_tr069.ManagementServer.EnableCWMP");
    let tru = uci_val(&trs, "zwrt_tr069.ManagementServer.URL");
    let (trz, tren) = match tre.as_str() {
        "1" if !tru.is_empty() => (
            format!("TR-069 开着（{}），配了服务器", run(ptr)),
            format!("TR-069 on ({}), server set", run_en(ptr)),
        ),
        "1" => (
            format!("TR-069 开着（{}），没配服务器", run(ptr)),
            format!("TR-069 on ({}), no server set", run_en(ptr)),
        ),
        "0" => ("TR-069 关着".to_owned(), "TR-069 off".to_owned()),
        _ => ("TR-069 读不到".to_owned(), "TR-069 unreadable".to_owned()),
    };
    // grep -c "\.switch='*1'*\$"
    let dd = sh_raw(&c.uci, &["-q", "show", "zwrt_zte_dadian_debug"], true);
    let ddn = dd
        .split('\n')
        .filter(|l| {
            l.match_indices(".switch=").any(|(i, k)| {
                let r = l[i + k.len()..].trim_start_matches('\'');
                r.strip_prefix('1')
                    .is_some_and(|t| t.bytes().all(|b| b == b'\''))
            })
        })
        .count();
    // a live channel back to ZTE is a warning: TR-069 on with an ACS set (remote config and
    // firmware), or MQTT reporting on and its client running; on-but-idle is the stock state
    let level = if (tre == "1" && !tru.is_empty()) || (mq == "1" && pmq) {
        "warn"
    } else {
        "ok"
    };
    row(
        level,
        "phonehome",
        "原厂外联上报",
        format!(
            "{mqz}；{trz}；打点开关 {ddn} 个开着；应用库更新（smart_manage）{}",
            run(psm)
        ),
        "Stock phone-home",
        format!(
            "{mqe}; {tren}; {ddn} analytics switches on; app catalog updates (smart_manage) {}",
            run_en(psm)
        ),
    )
}

/// `$WGET -q -T 5 -O /dev/null URL` succeeded
fn wget_ok(c: &Cfg, url: &str) -> bool {
    let Some((prog, pre)) = c.wget.split_first() else {
        return false;
    };
    ok_within(
        Command::new(prog)
            .args(pre)
            .args(["-q", "-T", "5", "-O", "/dev/null", url]),
    )
}

fn http(c: &Cfg) -> [Row; 2] {
    [
        if wget_ok(c, "http://127.0.0.1:9090/health") {
            row(
                "ok",
                "web-http",
                "管理网页 :9090",
                "能访问".into(),
                "Web admin :9090",
                "Reachable".into(),
            )
        } else {
            row(
                "bad",
                "web-http",
                "管理网页 :9090",
                "打不开".into(),
                "Web admin :9090",
                "Not reachable".into(),
            )
        },
        if wget_ok(c, &c.core_url) {
            row(
                "ok",
                "core-http",
                "数据服务 :9460",
                "能访问".into(),
                "Data service :9460",
                "Reachable".into(),
            )
        } else {
            row(
                "bad",
                "core-http",
                "数据服务 :9460",
                "读不到 /v2/state（屏幕会没有数据）".into(),
                "Data service :9460",
                "Can't read /v2/state (the screen will have no data)".into(),
            )
        },
    ]
}

/// lan-client-id.md §4a 状态: the lanid thread as the core's `clients` block reports it. No row
/// when the core can't be read (the core-http row says so) or is older than lanid.
fn lanid(c: &Cfg) -> Option<Row> {
    let out = sh_raw(&c.wget, &["-q", "-T", "2", "-O", "-", &c.core_url], true);
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    let s = &v["blocks"]["clients"]["data"]["lanid"];
    if !s.is_object() {
        return None;
    }
    let n = |k: &str| s[k].as_u64().unwrap_or(0);
    let why = s["why"].as_str().unwrap_or_default();
    let on: Vec<&str> = [
        ("dhcp", "DHCP"),
        ("mdns", "mDNS"),
        ("ssdp", "SSDP"),
        ("netbios", "NetBIOS"),
    ]
    .into_iter()
    .filter(|(k, _)| s["sources"][*k].as_bool() == Some(true))
    .map(|(_, l)| l)
    .collect();
    let counts = format!(
        "{} 批 {} 包，组件出错 {}，丢 {}，封锁 {}，记录 {}",
        n("batches"),
        n("frames"),
        n("traps"),
        n("dropped"),
        n("blocked"),
        n("records")
    );
    let counts_en = format!(
        "{} batches {} frames, {} traps, {} dropped, {} blocked, {} records",
        n("batches"),
        n("frames"),
        n("traps"),
        n("dropped"),
        n("blocked"),
        n("records")
    );
    Some(if !on.is_empty() {
        row(
            "ok",
            "lanid",
            "设备识别",
            format!("{}：{counts}", on.join("/")),
            "Client identification",
            format!("{}: {counts_en}", on.join("/")),
        )
    } else if s["loaded"].as_bool() != Some(true) {
        row(
            "warn",
            "lanid",
            "设备识别",
            format!("没开（{why}）：已连设备只显示 DHCP 名字"),
            "Client identification",
            format!("Off ({why}): clients show DHCP names only"),
        )
    } else {
        row(
            "warn",
            "lanid",
            "设备识别",
            format!("组件已加载，但没在收包（{why}）"),
            "Client identification",
            format!("Component loaded but not receiving ({why})"),
        )
    })
}

/// The sed in doctor.sh: the last `"noSyncModuleName": "…"` on each line, one per line.
fn no_sync_name(out: &str) -> String {
    const KEY: &str = "\"noSyncModuleName\":";
    let mut found = Vec::new();
    for line in out.split('\n') {
        let mut hit = None;
        for (i, _) in line.rmatch_indices(KEY) {
            let rest = line[i + KEY.len()..].trim_start_matches(' ');
            if let Some(r) = rest.strip_prefix('"')
                && let Some(end) = r.find('"')
            {
                hit = Some(r[..end].to_owned());
                break;
            }
        }
        found.extend(hit);
    }
    found.join("\n")
}

fn boot_sync(c: &Cfg) -> Row {
    let sync = no_sync_name(&sh_out(
        &c.ubus,
        &["call", "zwrt_topsw_daemon.sync", "get_sync_info", "{}"],
        true,
    ));
    if sync == "sync success" {
        row(
            "ok",
            "boot-sync",
            "开机同步",
            "原厂服务都已登记，开机已放行".into(),
            "Boot sync",
            "All stock services registered (sync success)".into(),
        )
    } else {
        let z = if sync.is_empty() { "读不到" } else { &sync };
        let e = if sync.is_empty() { "Unreadable" } else { &sync };
        row(
            "bad",
            "boot-sync",
            "开机同步",
            format!("{z}（有原厂服务没注册：屏幕卡 logo / 不拨号的根源）"),
            "Boot sync",
            format!(
                "{e} (a stock service did not register: why the screen sticks on the logo or nothing dials)"
            ),
        )
    }
}

/// The `zwrt_mc.device.manager` methods the anonymous session must not reach (rpc-acl.sh's
/// METHODS, same order). The first six are anonymous in the stock B31 ACL; the rest are not
/// (2026-12-09, web.json.b31) but are as dangerous, so a firmware that opens them shows here too.
pub(crate) const RPC_ACL_FNS: [&str; 11] = [
    "fac_open",
    "fac_close",
    "fac_reset",
    "fac_reboot",
    "fac_query_key",
    "adb_switch",
    "adb_switch_no_login",
    "device_reset",
    "set_device_info",
    "device_restore_proc",
    "device_resest_backuprestore_proc",
];

/// The stock rpcd ACL lets the anonymous session reach the factory/ADB methods (B31,
/// 2026-10-16). Asked with `session access`, never by calling them; a warning, not an error.
fn rpc_acl(c: &Cfg) -> Row {
    let (mut hit, mut no) = (Vec::new(), 0);
    for f in RPC_ACL_FNS {
        let q = format!(
            r#"{{"ubus_rpc_session":"00000000000000000000000000000000","scope":"ubus","object":"zwrt_mc.device.manager","function":"{f}"}}"#
        );
        let a = sh_out(&c.ubus, &["call", "session", "access", &q], true);
        if a.contains(r#""access": true"#) || a.contains(r#""access":true"#) {
            hit.push(f);
        } else if a.contains(r#""access""#) {
            no += 1;
        }
    }
    if !hit.is_empty() {
        let l = format!(" {}", hit.join(" "));
        return row(
            "warn",
            "rpc-acl",
            "匿名权限",
            format!("不登录也能调原厂出厂/ADB 方法:{l}（原厂 ACL，没收紧）"),
            "Anonymous RPC",
            format!(
                "Stock factory/ADB methods callable without login:{l} (stock ACL, not tightened)"
            ),
        );
    }
    let (z, e) = if no == RPC_ACL_FNS.len() {
        (
            "出厂/ADB 方法要登录才能调",
            "Factory/ADB methods need a login",
        )
    } else {
        ("读不到", "Unreadable")
    };
    row(
        "ok",
        "rpc-acl",
        "匿名权限",
        z.into(),
        "Anonymous RPC",
        e.into(),
    )
}

fn fota(c: &Cfg) -> Row {
    let mode = sh_out(
        &c.uci,
        &["-q", "get", "zwrt_zte_dm.dm_update.dm_update_mode"],
        false,
    );
    let poll = sh_out(
        &c.uci,
        &["-q", "get", "zwrt_zte_dm.dm_update.TURNOFFPOLLING"],
        false,
    );
    if mode == "0" && poll == "1" {
        let pkgs: Vec<String> = std::fs::read_dir(&c.cache_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("delta"))
            .collect();
        let hosts = cat(&c.hosts).unwrap_or_default();
        let opted = std::path::Path::new(&c.cloud_dir).is_dir();
        let busy = std::path::Path::new(&c.fota_busy).exists();
        // 机主开过 fota 封锁（标记文件在）才看防火墙层；没开过的设备不查
        let sni = std::path::Path::new(&c.cloud_dir).join("fota").exists().then(|| {
            let hooked = sh_out(&c.iptables, &["-S", "OUTPUT"], true).lines().any(|l| l.ends_with("-j U60_FOTA"));
            hooked && sh_out(&c.iptables, &["-S", "U60_FOTA"], true).contains("ztems.com")
        });
        let (lv, z, e) = fota_off_text(busy, &pkgs, opted, &hosts, sni);
        return row(lv, "fota", "ZTE 自动升级", z, "ZTE auto-update", e);
    }
    let q = |s: &str| {
        if s.is_empty() {
            "?".to_owned()
        } else {
            s.to_owned()
        }
    };
    let (m, p) = (q(&mode), q(&poll));
    row(
        "bad",
        "fota",
        "ZTE 自动升级",
        format!("没有完全关闭（dm_update_mode={m} TURNOFFPOLLING={p}）；升级会覆盖 rc.local"),
        "ZTE auto-update",
        format!(
            "Not fully off (dm_update_mode={m} TURNOFFPOLLING={p}); an update would overwrite rc.local"
        ),
    )
}

/// 必须封住的 FOTA 主机：`dmcn` 是入口、`dl14` 是下载（ztedm.conf 里用的），其余是 zte_dm 里写死的备用。
const FOTA_HOSTS: [&str; 8] = [
    "dmcn.ztems.com",
    "dl14.ztems.com",
    "dms.ztems.com",
    "dms6.ztems.com",
    "dmeu.ztems.com",
    "dmeu6.ztems.com",
    "dmcan.ztems.com",
    "dmcan6.ztems.com",
];

/// 这个主机在 hosts 里指向 0.0.0.0。
fn fota_blocked(hosts: &str, host: &str) -> bool {
    hosts.lines().any(|l| {
        let mut w = l.split('#').next().unwrap_or("").split_whitespace();
        w.next() == Some("0.0.0.0") && w.any(|h| h == host)
    })
}

/// 开关都关着时再看有没有绕过开关的迹象。只报告：不写、不删、不取消（手工升级的包也长这样）。
/// `opted`：机主封过 FOTA 主机；别人的设备没封过不算问题。
/// `sni`：机主开了防火墙层封锁时，它是否还在（`None` = 没开过，不查）。
fn fota_off_text(
    busy: bool,
    pkgs: &[String],
    opted: bool,
    hosts: &str,
    sni: Option<bool>,
) -> (&'static str, String, String) {
    if busy {
        return (
            "bad",
            "开关关着，但正在安装升级；不是你手工升级的话先别断电，马上看".into(),
            "Off, but an update is installing; unless you started it, keep the power on and look now".into(),
        );
    }
    if !pkgs.is_empty() {
        let l = pkgs.join(", ");
        return (
            "bad",
            format!("开关关着，但 /cache 里有升级包（{l}）；不是你手工升级的话马上看"),
            format!("Off, but /cache holds an update package ({l}); unless you started it, look now"),
        );
    }
    let open: Vec<&str> = FOTA_HOSTS.iter().copied().filter(|h| !fota_blocked(hosts, h)).collect();
    if opted && !open.is_empty() {
        let l = open.join(", ");
        return (
            "warn",
            format!("开关关着，但服务器封锁没了（{l}）；手工升级后要重新封"),
            format!("Off, but the server block is gone ({l}); block it again after a manual upgrade"),
        );
    }
    if sni == Some(false) {
        return (
            "warn",
            "开关关着，但防火墙层的服务器封锁没了（防火墙重载后没补上）；重新封一次".into(),
            "Off, but the firewall-level server block is gone (not restored after a firewall reload); block it again"
                .into(),
        );
    }
    ("ok", "已关闭".into(), "Off".into())
}

/// `uptime_s`: `cut -d. -f1 $UPTIME_FILE || echo 0`, then digits or 0.
fn uptime_s(c: &Cfg) -> i64 {
    let Ok(b) = std::fs::read(&c.uptime) else {
        return 0;
    };
    let s = String::from_utf8_lossy(&b);
    let mut lines: Vec<&str> = s.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let cut: Vec<&str> = lines
        .iter()
        .map(|l| l.split('.').next().unwrap_or(""))
        .collect();
    digits(&strip_nl(cut.join("\n"))).unwrap_or(0)
}

fn clock(c: &Cfg) -> Row {
    use luyaz_api::clock::{BootTime, EvidenceStatus, evidence_status};
    let up = uptime_s(c);
    let t = digits(&sh_out(&c.date, &["+%s"], false)).unwrap_or(0);
    let at = BootTime::from_uptime(
        &cat(&c.boot_id_file).unwrap_or_default(),
        &cat(&c.uptime).unwrap_or_default(),
    );
    let status = evidence_status(&cat(&c.clock_ok).unwrap_or_default(), at.as_ref(), t);
    if status.wall_usable() {
        let dt = sh_out(&c.date, &["+%Y-%m-%d %H:%M"], false);
        let (zh, en) = if status == EvidenceStatus::Verified {
            (
                format!("同步证据已验证（{dt} 设备当地时间）"),
                format!("Verified sync evidence ({dt} device local time)"),
            )
        } else {
            (
                format!("时间按开机后续算（{dt} 设备当地时间），还没和网络时间核对"),
                format!("Estimated ({dt} device local time); sync unverified"),
            )
        };
        row("ok", "clock", "时钟", zh, "Clock", en)
    } else if up < 300 {
        row(
            "ok",
            "clock",
            "时钟",
            "刚开机，尚无有效时间证据".into(),
            "Clock",
            "Just booted; no valid clock evidence yet".into(),
        )
    } else {
        let (zh, en) = match status {
            EvidenceStatus::Stale => ("时间证据已过期", "Clock evidence expired"),
            EvidenceStatus::BootMismatch => (
                "时间证据属于另一次开机",
                "Clock evidence belongs to another boot",
            ),
            EvidenceStatus::WallChanged | EvidenceStatus::Revoked => {
                ("检测到时间跳变", "Clock step detected")
            }
            _ => ("缺少有效时间证据", "No valid clock evidence"),
        };
        row(
            "warn",
            "clock",
            "时钟",
            format!("{zh}；告警短信暂缓发送"),
            "Clock",
            format!("{en}; alert SMS held"),
        )
    }
}

/// `[ -x path ]`
fn executable(path: &str) -> bool {
    let Ok(p) = std::ffi::CString::new(path) else {
        return false;
    };
    // SAFETY: a valid NUL-terminated path; access only reads it
    unsafe { libc::access(p.as_ptr(), libc::X_OK) == 0 }
}

/// `grep -q PATTERN FILE` (the shell's own grep: the pattern holds `$INITD`, a regex)
fn grep_q(pattern: &str, file: &str) -> bool {
    ok_within(Command::new("grep").args(["-q", pattern, file]))
}

fn rc_starts(c: &Cfg, svc: &str) -> bool {
    grep_q(&format!("^[^#]*{}/{svc} start", c.initd), &c.rc)
}

/// `count_comm`: processes under `$PROC/[0-9]*` whose comm (first line, `read -r`) starts with `prefix`
fn count_comm(c: &Cfg, prefix: &str) -> usize {
    let Ok(rd) = std::fs::read_dir(&c.proc_dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.as_bytes().first().is_some_and(u8::is_ascii_digit))
        })
        .filter(|e| {
            std::fs::read(e.path().join("comm")).is_ok_and(|b| {
                let s = String::from_utf8_lossy(&b);
                let first = s.split('\n').next().unwrap_or("");
                first.trim_matches([' ', '\t']).starts_with(prefix)
            })
        })
        .count()
}

/// `ubus call service list '{"name":"X"}' | grep -q '"running": *true'`
fn svc_running(c: &Cfg, name: &str) -> bool {
    let out = sh_raw(
        &c.ubus,
        &[
            "call",
            "service",
            "list",
            &format!("{{\"name\":\"{name}\"}}"),
        ],
        true,
    );
    out.match_indices("\"running\":").any(|(i, k)| {
        out[i + k.len()..]
            .trim_start_matches(' ')
            .starts_with("true")
    })
}

fn services(c: &Cfg) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut svcs: Vec<&str> = vec!["luyaz-core", "luyaz-sentinel"];
    if std::path::Path::new(&c.lweb_bin).exists() || rc_starts(c, "luyaz-web") {
        svcs.push("luyaz-web");
    }
    for s in svcs {
        let (id, label, label_en): (&'static str, &'static str, &'static str) = match s {
            // 「进程」: the :9460 / :9090 rows below are the same programs answering
            "luyaz-core" => ("svc-luyaz-core", "数据服务进程", "Data service process"),
            "luyaz-sentinel" => (
                "svc-luyaz-sentinel",
                "哨兵进程（屏幕和看门狗）",
                "Sentinel process (screen and watchdog)",
            ),
            _ => ("svc-luyaz-web", "管理网页进程", "Admin pages process"),
        };
        rows.push(if !executable(&format!("{}/{s}", c.initd)) {
            row(
                "warn",
                id,
                label,
                "没装 procd 服务（旧装法：崩了没人拉起）".into(),
                label_en,
                "No procd service (old install: nothing restarts it after a crash)".into(),
            )
        } else if svc_running(c, s) {
            if rc_starts(c, s) {
                row(
                    "ok",
                    id,
                    label,
                    "在运行，由 procd 监督（退出会自动拉起）".into(),
                    label_en,
                    "Running, supervised by procd (restarted if it exits)".into(),
                )
            } else {
                row(
                    "warn",
                    id,
                    label,
                    "在跑，但 rc.local 里没有启动它：重启后不会起来".into(),
                    label_en,
                    "Running, but rc.local doesn't start it: it won't come back after a reboot"
                        .into(),
                )
            }
        } else {
            row(
                "bad",
                id,
                label,
                format!("procd 服务没在运行（logread 看原因；/etc/init.d/{s} start）"),
                label_en,
                format!("procd service not running (see logread; /etc/init.d/{s} start)"),
            )
        });
    }
    // a second copy of the core or the touch UI (two owners of card0); comm is a prefix match,
    // so a side-by-side test build (`luyaz-ui.test`) counts too
    for (p, id, label, label_en) in [
        (
            "luyaz-core",
            "dup-luyaz-core",
            "核心实例数",
            "Core instances",
        ),
        (
            "luyaz-ui",
            "dup-luyaz-ui",
            "触屏实例数",
            "Touch UI instances",
        ),
    ] {
        let n = count_comm(c, p);
        if n > 1 {
            rows.push(row(
                "bad",
                id,
                label,
                format!("{n} 份在跑（应当只有 1 份）"),
                label_en,
                format!("{n} running (should be 1)"),
            ));
        }
    }
    rows
}

fn heartbeat(c: &Cfg) -> Row {
    let up = uptime_s(c);
    match cat(&c.heartbeat).and_then(|s| digits(&s)) {
        None => row(
            "bad",
            "heartbeat",
            "后台心跳",
            "没有心跳文件（后台没在运行？）".into(),
            "Admin heartbeat",
            "No heartbeat file (admin backend not running?)".into(),
        ),
        Some(hb) if up - hb <= 120 => {
            let d = up - hb;
            row(
                "ok",
                "heartbeat",
                "后台心跳",
                format!("{d} 秒前"),
                "Admin heartbeat",
                format!("{d} s ago"),
            )
        }
        Some(hb) => {
            let d = up - hb;
            row(
                "bad",
                "heartbeat",
                "后台心跳",
                format!("{d} 秒没更新（情景引擎卡住了？看门狗 5 分钟后会接管 Wi-Fi）"),
                "Admin heartbeat",
                format!(
                    "No update for {d} s (scenario engine stuck? The watchdog takes over Wi-Fi after 5 min)"
                ),
            )
        }
    }
}

fn takeover(c: &Cfg) -> Option<Row> {
    std::path::Path::new(&c.marker).is_file().then(|| {
        row(
            "warn",
            "takeover",
            "Wi-Fi 看门狗",
            "接管中：情景固定暂停，后台稳定 10 分钟后自动交回".into(),
            "Wi-Fi watchdog",
            "In control: scenarios paused; handed back after 10 min of stable admin backend".into(),
        )
    })
}

/// `awk '/\/hostapd( |$)/ && !/awk/ {n++}'` over `$PS`
fn hostapd_count(ps: &str) -> usize {
    ps.split('\n')
        .filter(|l| {
            !l.contains("awk")
                && l.match_indices("/hostapd")
                    .any(|(i, k)| matches!(l[i + k.len()..].chars().next(), None | Some(' ')))
        })
        .count()
}

/// Each AP's band and actual width (" · 2.4G 40 MHz · 6G 320 MHz"), the band and the set width
/// from the core's wifi block (the slots carry whatever band the radio mode put there), the actual
/// one from `iw dev <if> info`; an AP running narrower than set says both (5 GHz's automatic
/// channel can land on 80 when 160 is set: research ext-1209 §12). Informational only: nothing
/// here makes the row a warning. Empty when the core or `iw` does not answer.
fn wifi_widths(c: &Cfg) -> (String, String) {
    let out = sh_raw(&c.wget, &["-q", "-T", "2", "-O", "-", &c.core_url], true);
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&out) else {
        return Default::default();
    };
    let d = &v["blocks"]["wifi"]["data"];
    let mut aps = Vec::new();
    for (slot, ifname) in [("band_2g", "wlan0"), ("band_5g", "wlan2")] {
        let r = &d[slot];
        if r["ap_on"] != true || r["radio_on"] == false {
            continue;
        }
        let Some(actual) = iw_width(&sh_raw(&c.iw, &["dev", ifname, "info"], true)) else {
            continue;
        };
        let band = r["band"].as_str().unwrap_or_default().to_owned();
        let set = r["htmode"].as_str().unwrap_or_default().to_owned();
        aps.push((band, set, actual));
    }
    widths_text(&aps)
}

/// MHz from `iw dev <if> info`'s "width: 80 MHz".
fn iw_width(out: &str) -> Option<u32> {
    let rest = &out[out.find("width:")? + 6..];
    rest.split_whitespace().next()?.parse().ok()
}

/// (band "2g"/"5g"/"6g", uci htmode like "EHT160", actual MHz) → the row's tail.
fn widths_text(aps: &[(String, String, u32)]) -> (String, String) {
    let (mut zh, mut en) = (String::new(), String::new());
    for (band, htmode, actual) in aps {
        let name = match band.as_str() {
            "2g" => "2.4G",
            "5g" => "5G",
            "6g" => "6G",
            _ => continue,
        };
        let digits = htmode.trim_start_matches(|ch: char| !ch.is_ascii_digit());
        match digits.parse::<u32>() {
            Ok(set) if set > *actual => {
                zh.push_str(&format!(" · {name} 设 {set} 实跑 {actual} MHz"));
                en.push_str(&format!(" · {name} set {set}, running {actual} MHz"));
            }
            _ => {
                zh.push_str(&format!(" · {name} {actual} MHz"));
                en.push_str(&format!(" · {name} {actual} MHz"));
            }
        }
    }
    (zh, en)
}

fn wifi(c: &Cfg) -> Row {
    if hostapd_count(&sh_raw(&c.ps, &[], true)) > 0 {
        let (zh, en) = wifi_widths(c);
        return row(
            "ok",
            "wifi",
            "Wi-Fi",
            format!("在广播{zh}"),
            "Wi-Fi",
            format!("Broadcasting{en}"),
        );
    }
    // 情景有意关掉的（在家）不算问题：问后台当前情景是不是关 Wi-Fi 的那种
    let public = sh_out(
        &c.wget,
        &[
            "-q",
            "-T",
            "3",
            "-O",
            "-",
            "http://127.0.0.1:9460/v2/api/public/status",
        ],
        true,
    );
    if public.contains("\"wifi_off\":true") {
        row(
            "ok",
            "wifi",
            "Wi-Fi",
            "当前情景关着 Wi-Fi（按设定）".into(),
            "Wi-Fi",
            "Off by the current scenario (as set)".into(),
        )
    } else {
        row(
            "warn",
            "wifi",
            "Wi-Fi",
            "没有在广播，当前情景也没要求关".into(),
            "Wi-Fi",
            "Not broadcasting, and the current scenario doesn't turn it off".into(),
        )
    }
}

fn screen(c: &Cfg) -> Row {
    if std::path::Path::new(&format!("{}/gave-up", c.uid_state)).is_file() {
        row(
            "bad",
            "screen",
            "触屏界面",
            "反复启动失败，已换回原厂界面（长按屏幕右下角 3 秒，或 echo ui > /tmp/luyaz-screen.ctl）".into(),
            "Screen UI",
            "Kept failing to start; stock UI on (hold bottom-right 3 s, or echo ui > /tmp/luyaz-screen.ctl)".into(),
        )
    } else if cat(&c.uid_want).as_deref() == Some("vendor") {
        row(
            "ok",
            "screen",
            "触屏界面",
            "按要求显示原厂界面".into(),
            "Screen UI",
            "Stock UI on, as asked".into(),
        )
    } else if count_comm(c, "luyaz-ui") >= 1 {
        if let Some(still) = ui_still_s(c, crate::evlog::mono_ms()).filter(|s| *s >= UI_STILL_S) {
            return row(
                "warn",
                "screen",
                "触屏界面",
                format!("在运行，但画面循环 {still} 秒没动（可能卡住；哨兵日志有各线程在等什么）"),
                "Screen UI",
                format!(
                    "Running, but its main loop hasn't moved for {still} s (may be stuck; the sentinel's log has what each thread waits on)"
                ),
            );
        }
        match cat(&format!("{}/attempts", c.uid_state)).as_deref() {
            None | Some("") | Some("0") => row(
                "ok",
                "screen",
                "触屏界面",
                "运行中".into(),
                "Screen UI",
                "Running".into(),
            ),
            _ => row(
                "ok",
                "screen",
                "触屏界面",
                "运行中（刚启动，稳定 10 分钟后确认）".into(),
                "Screen UI",
                "Running (just started; confirmed after 10 min stable)".into(),
            ),
        }
    } else {
        row(
            "bad",
            "screen",
            "触屏界面",
            "没在运行".into(),
            "Screen UI",
            "Not running".into(),
        )
    }
}

/// The touch UI's main loop standing still this long is worth a warning (the sentinel's
/// `UI_STILL_S`): it writes at least every 5 s.
const UI_STILL_S: i64 = 30;

/// Seconds since the running touch UI's main loop last wrote its heartbeat; None without one
/// (an older UI) or when the pid in it is no luyaz-ui. Same clock as the UI (CLOCK_MONOTONIC).
fn ui_still_s(c: &Cfg, now_ms: i64) -> Option<i64> {
    let text = cat(&c.ui_beat)?;
    let mut w = text.split_whitespace();
    let (pid, ms) = (
        w.next()?.parse::<u32>().ok()?,
        w.next()?.parse::<i64>().ok()?,
    );
    let comm = std::fs::read_to_string(format!("{}/{pid}/comm", c.proc_dir)).ok()?;
    comm.trim()
        .starts_with("luyaz-ui")
        .then_some((now_ms - ms).max(0) / 1000)
}

fn alerts(unread: usize) -> Row {
    if unread > 0 {
        row(
            "warn",
            "alerts",
            "告警",
            format!("{unread} 条未读（管理网页「系统 → 告警」）"),
            "Alerts",
            format!("{unread} unread (Alerts in web admin)"),
        )
    } else {
        row(
            "ok",
            "alerts",
            "告警",
            "没有未读".into(),
            "Alerts",
            "None unread".into(),
        )
    }
}

/// The SMS journal's own incidents (a damaged file read from `.prev`, a rebuild, unacknowledged
/// SMS dropped over the cap), last 7 days. Before 11-12 they were only on stderr. No row when
/// there were none.
fn sms_journal() -> Option<Row> {
    let text = std::fs::read_to_string(crate::sms_journal::JOURNAL_PATH).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let (zh, en) = sms_journal_text(&v["incidents"], now)?;
    Some(row("warn", "sms-journal", "短信记录", zh, "SMS journal", en))
}

/// 1214-S1: how full the firmware's SMS store is (`sms: NV 19/100 (failed 0), SIM 8/40`); the
/// failed-send rows (tag 3) counted apart, as they are what filled one device. No row when the
/// capacity cannot be read.
fn sms_capacity(c: &Cfg) -> Option<Row> {
    let out = sh_out(&c.ubus, &["call", "zwrt_wms", "zwrt_wms_get_wms_capacity", "{}"], true);
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    let cap = crate::sms_outbox::capacity(&v);
    if cap.nv.total == 0 {
        return None;
    }
    let sqlite = std::env::var("LUYAZ_SQLITE_BIN").unwrap_or_else(|_| "/usr/bin/sqlite3".into());
    let db = std::env::var("LUYAZ_SMS_DB")
        .unwrap_or_else(|_| "/etc_rw/ztembb/ztesms/sms_db/sms.db".into());
    let failed = sh_out(
        &[sqlite, "-cmd".into(), ".timeout 2000".into()],
        &[&db, "SELECT COUNT(*) FROM sms WHERE Tag=3;"],
        true,
    )
    .trim()
    .parse::<i64>()
    .ok();
    let (zh, en) = crate::sms_outbox::capacity_line(&cap, failed);
    let piled = failed.is_some_and(|f| f >= 5);
    let (level, zh, en) = if crate::sms_outbox::nearly_full(&cap) {
        ("warn", format!("{zh}：快满了，满了就收不到新短信"), format!("{en}: nearly full, new SMS are refused when full"))
    } else if piled {
        ("warn", format!("{zh}：发送失败的堆着，会自动清"), format!("{en}: failed sends piling up (swept automatically)"))
    } else {
        ("ok", zh, en)
    };
    Some(row(level, "sms-capacity", "短信容量", zh, "SMS storage", en))
}

fn sms_journal_text(incidents: &serde_json::Value, now: u64) -> Option<(String, String)> {
    let recent: Vec<&str> = incidents
        .as_array()?
        .iter()
        .filter(|i| i["at"].as_u64().is_some_and(|at| now.saturating_sub(at) <= 7 * 86_400))
        .filter_map(|i| i["what"].as_str())
        .collect();
    let last = recent.last()?;
    Some((
        format!("7 天内出过 {} 次问题，最近一次：{last}", recent.len()),
        format!("{} problem(s) in 7 days, last: {last}", recent.len()),
    ))
}

fn sms(c: &Cfg) -> Row {
    let set = std::fs::metadata(format!("{}/sms-to", c.alerts)).is_ok_and(|m| m.len() > 0);
    if set && std::path::Path::new(&c.regress_off).exists() {
        // 2026-10-24 「变差才通知」X8: off on purpose, but easy to forget
        row(
            "warn",
            "sms",
            "短信告警",
            "已配置，但「变差」类短信关着（只进收件箱；tools/luyaz regress sms on 打开）".into(),
            "Alert SMS",
            "Set up, but regress SMS is off (inbox only; tools/luyaz regress sms on)".into(),
        )
    } else if set {
        // 1212-L1: what waits behind the cursor, and the last result; one the device has not
        // answered for 10 min (the inbox was told, `sms-stuck`) is a warning
        let a = luyaz_api::alerts::Alerts::at(std::path::Path::new(&c.alerts));
        let done = a.read_u64("sms-done");
        let waiting = a.events().iter().filter(|e| e.seq > done).count();
        // `<boot>\t<since>\t<told>\t<seq>`; a marker for an alert already past the cursor is old
        let stuck = std::fs::read_to_string(a.path("sms-stuck")).is_ok_and(|t| {
            let f: Vec<&str> = t.trim_end().split('\t').collect();
            f.get(2) == Some(&"1") && f.get(3).and_then(|n| n.parse::<u64>().ok()) > Some(done)
        });
        let last = luyaz_api::alerts::parse_sms_log(
            &std::fs::read_to_string(a.path("sms-log")).unwrap_or_default(),
        )
        .pop()
        .map(|r| (luyaz_api::alerts::now().saturating_sub(r.wall), r.result));
        let (lv, zh, en) = sms_backlog_text(waiting, stuck, last);
        row(lv, "sms", "短信告警", zh, "Alert SMS", en)
    } else {
        row(
            "warn",
            "sms",
            "短信告警",
            "没配置号码：后台挂了你不会知道".into(),
            "Alert SMS",
            "No number set: you won't hear if the admin backend dies".into(),
        )
    }
}

/// The set-up alert SMS row (1212-L1): how many wait to go and the last result.
fn sms_backlog_text(
    waiting: usize,
    stuck: bool,
    last: Option<(i64, String)>,
) -> (&'static str, String, String) {
    let ago = |s: i64| match s {
        ..120 => ("刚才".to_string(), "just now".to_string()),
        120..7200 => (format!("{} 分钟前", s / 60), format!("{} min ago", s / 60)),
        _ => (
            format!("{} 小时前", s / 3600),
            format!("{} h ago", s / 3600),
        ),
    };
    let (lz, le) = match &last {
        Some((s, r)) => {
            let (z, e) = ago(*s);
            let rz = match r.as_str() {
                "sent" => "已发出",
                "failed" => "被拒",
                "suppressed-abroad" => "在国外没发",
                "suppressed-rate" => "限额内没发",
                "no-number" => "没号码没发",
                "stale-held" => "过期没补发",
                "suppressed-off" => "变差类关着没发",
                "suppressed-repeat" => "重复没发",
                r => r,
            };
            (
                format!("；最近一次{rz}（{z}）"),
                format!("; last {r} ({e})"),
            )
        }
        None => (String::new(), String::new()),
    };
    match (waiting, stuck) {
        (0, _) => ("ok", format!("已配置{lz}"), format!("Set up{le}")),
        (n, true) => (
            "warn",
            format!("{n} 条发不出去：设备 10 分钟以上不回应，一直在重试{lz}"),
            format!("{n} waiting: the device has not answered for 10+ min, still retrying{le}"),
        ),
        (n, false) => (
            "ok",
            format!("已配置，{n} 条在排队{lz}"),
            format!("Set up, {n} queued{le}"),
        ),
    }
}

/// The card table (dual-slot-removable.md R11): a row only when a card has waited too long to be
/// identified (`id` unknown); nothing to say otherwise.
fn cards(c: &Cfg) -> Option<Row> {
    let out = sh_raw(&c.wget, &["-q", "-T", "2", "-O", "-", &c.core_url], true);
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    let (lv, zh, en) = cards_text(&v["blocks"]["cards"]["data"])?;
    Some(row(lv, "cards", "SIM 卡", zh, "SIM cards", en))
}

/// The eSIM card lock (esim-card-guard.md §3): a row only when it cannot be taken. The core
/// then leaves the card alone (fail closed), so every eSIM read and write waits; the core's own
/// flag is in its memory, so the lock is tried here the same way (never waiting, let go at once).
fn esim_lock(c: &Cfg) -> Option<Row> {
    if !std::path::Path::new(&format!("{}/lpac", c.esim_dir)).exists() {
        return None;
    }
    let why = luyaz_esim::probe_card_lock(&c.esim_lock).err()?;
    let (zh, en) = esim_lock_text(&why);
    Some(row(
        "bad",
        "esim-lock",
        "eSIM 卡锁",
        zh,
        "eSIM card lock",
        en,
    ))
}

/// `why` names the path (luyaz-esim says what it could not open or lock).
fn esim_lock_text(why: &str) -> (String, String) {
    (
        format!(
            "不可用（{why}）：eSIM 读写都停了，卡没被动过；重启设备可恢复，那个路径要是个目录就删掉它。双卡机上「SIM 卡」那行认不出卡也是这个原因"
        ),
        format!(
            "unusable ({why}): eSIM reads and writes are stopped, the card was not touched; a restart clears it, and if that path is a directory, remove it. On a dual-slot unit, a 'SIM cards' row not recognising a card has the same cause"
        ),
    )
}

fn cards_text(d: &serde_json::Value) -> Option<(&'static str, String, String)> {
    let slots: Vec<i64> = d["slots"]
        .as_array()?
        .iter()
        .filter(|s| s["id"] == "unknown")
        .filter_map(|s| s["slot"].as_i64())
        .collect();
    if slots.is_empty() {
        return None;
    }
    let n = slots.iter().map(i64::to_string).collect::<Vec<_>>().join("、");
    let ne = slots.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
    Some((
        "warn",
        format!("卡槽 {n} 的卡认不出（读不到 EID，也确认不了是普通卡）；eSIM 操作先不碰它"),
        format!("the card in slot {ne} is not recognised (no EID, not confirmed a plain card); eSIM leaves it alone"),
    ))
}

/// Heat care (thermal-care §4.3), as the core's `heat` block says. No row without the block (an
/// older core, or the core can't be read: the core-http row says so).
fn heat(c: &Cfg) -> Option<Row> {
    let out = sh_raw(&c.wget, &["-q", "-T", "2", "-O", "-", &c.core_url], true);
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    let (lv, zh, en) = heat_text(&v["blocks"]["heat"]["data"])?;
    Some(row(lv, "heat", "温度", zh, "Temperature", en))
}

/// USB link (1217-U3), as the core's `usb_link` block says. No row without the block (an older
/// core, or the core can't be read: the core-http row says so).
fn usb_link(c: &Cfg) -> Option<Row> {
    let out = sh_raw(&c.wget, &["-q", "-T", "2", "-O", "-", &c.core_url], true);
    let v: serde_json::Value = serde_json::from_str(&out).ok()?;
    let (lv, zh, en) = usb_link_text(&v["blocks"]["usb_link"]["data"])?;
    Some(row(lv, "usb-link", "USB 链路", zh, "USB link", en))
}

fn usb_link_text(d: &serde_json::Value) -> Option<(&'static str, String, String)> {
    if !d.is_object() {
        return None;
    }
    let net = &d["netdev"];
    let zombie = net["zombie"] == true;
    let net_zh = net["name"].as_str().map(|n| {
        if zombie {
            format!("{n} 是僵尸网卡（链接还在，设备目录已没了）")
        } else {
            let carrier = match net["carrier"].as_bool() {
                Some(true) => "有载波",
                Some(false) => "无载波",
                None => "载波未知",
            };
            let bridge = match net["bridged"].as_bool() {
                Some(true) => "已入桥",
                Some(false) => "未入桥",
                None => "入桥未知",
            };
            format!("{n} {carrier} {bridge}")
        }
    });
    let net_en = net["name"].as_str().map(|n| {
        if zombie {
            format!("{n} is a zombie netdev (link left, its device directory gone)")
        } else {
            let carrier = match net["carrier"].as_bool() {
                Some(true) => "carrier",
                Some(false) => "no carrier",
                None => "carrier unknown",
            };
            let bridge = match net["bridged"].as_bool() {
                Some(true) => "bridged",
                Some(false) => "not bridged",
                None => "bridge unknown",
            };
            format!("{n} {carrier}, {bridge}")
        }
    });
    let state = d["udc_state"].as_str();
    let pid = d["pid"].as_str();
    let funcs = d["functions"].as_array().map(|a| {
        a.iter()
            .filter_map(|f| f.as_str())
            .collect::<Vec<_>>()
            .join("+")
    });
    let gadget = match (funcs.as_deref().filter(|f| !f.is_empty()), pid) {
        (Some(f), Some(p)) => Some(format!("{f}({p})")),
        (Some(f), None) => Some(f.to_string()),
        (None, Some(p)) => Some(p.to_string()),
        (None, None) => None,
    };
    let (mut lv, mut zh, mut en) = match state {
        None => (
            "warn",
            "读不到 UDC 状态".to_string(),
            "the UDC state can't be read".to_string(),
        ),
        Some("not attached") => ("ok", "未接主机".to_string(), "no host attached".to_string()),
        Some(s) => {
            let sp = d["speed"].as_str().map(|x| format!(" · {x}")).unwrap_or_default();
            let word = if s == "configured" { "已连接" } else { s };
            let word_en = if s == "configured" { "connected" } else { s };
            ("ok", format!("{word}{sp}"), format!("{word_en}{sp}"))
        }
    };
    if state != Some("not attached") && let Some(g) = &gadget {
        zh.push_str(&format!(" · {g}"));
        en.push_str(&format!(" · {g}"));
    }
    if let (Some(z), Some(e)) = (net_zh, net_en) && (state != Some("not attached") || zombie) {
        zh.push_str(&format!(" · {z}"));
        en.push_str(&format!(" · {e}"));
    }
    if zombie {
        lv = "warn";
    }
    Some((lv, zh, en))
}

fn heat_text(d: &serde_json::Value) -> Option<(&'static str, String, String)> {
    let level = d["level"].as_str()?;
    let deg = |k: &str| d[k].as_i64().map_or("?".to_string(), |v| v.to_string());
    let (b, ch) = (deg("battery_c"), deg("chip_c"));
    let mut zh = format!("电池 {b} °C、芯片 {ch} °C");
    let mut en = format!("battery {b} °C, chip {ch} °C");
    if d["charge_paused"] == true {
        zh.push_str("；因为热暂停充电");
        en.push_str("; charging paused for the heat");
    }
    match d["chill_now"].as_str() {
        Some("hot") => {
            zh.push_str("；CHILL 降到省电档");
            en.push_str("; CHILL on eco");
        }
        Some("critical") => {
            zh.push_str("；CHILL 停核直连");
            en.push_str("; CHILL direct");
        }
        _ => {}
    }
    if d["stock_protect"].as_i64().is_some_and(|v| v != 0) {
        zh.push_str("；原厂电池保护也在限流");
        en.push_str("; the stock battery protection is limiting too");
    }
    if let Some(o) = d["test_offset"].as_i64() {
        zh.push_str(&format!("（测试中：读数 {o:+} °C）"));
        en.push_str(&format!(" (test: readings {o:+} °C)"));
    }
    if d["acting"] == false && level != "normal" {
        zh.push_str("（充电归别处管，这里只看）");
        en.push_str(" (charging is not the core's: watching only)");
    }
    let (lv, z, e) = match level {
        "warm" => ("warn", "偏热", "Warm"),
        "hot" => ("warn", "热", "Hot"),
        "critical" => ("bad", "过热", "Too hot"),
        // the level column already says 正常
        _ => return Some(("ok", zh, en)),
    };
    Some((lv, format!("{z}：{zh}"), format!("{e}: {en}")))
}


/// How long ago, in the unit a person would say it: 45 秒前, 12 分钟前, 5 小时前, 2 天前.
pub(crate) fn ago_zh(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} 秒前"),
        60..5_400 => format!("{} 分钟前", secs / 60),
        5_400..172_800 => format!("{} 小时前", secs / 3_600),
        _ => format!("{} 天前", secs / 86_400),
    }
}

/// [`ago_zh`] in English.
pub(crate) fn ago_en(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s ago"),
        60..5_400 => format!("{} min ago", secs / 60),
        5_400..172_800 => format!("{} h ago", secs / 3_600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// awk's `$1 + 0`: the longest leading number, else 0.
fn awk_num(s: &str) -> f64 {
    let s = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut nd = i - ds;
    if i < b.len() && b[i] == b'.' {
        let j = i + 1;
        let mut k = j;
        while k < b.len() && b[k].is_ascii_digit() {
            k += 1;
        }
        nd += k - j;
        if nd > 0 {
            i = k;
        }
    }
    if nd == 0 {
        return 0.0;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut k = i + 1;
        if k < b.len() && (b[k] == b'+' || b[k] == b'-') {
            k += 1;
        }
        let e0 = k;
        while k < b.len() && b[k].is_ascii_digit() {
            k += 1;
        }
        if k > e0 {
            i = k;
        }
    }
    s[..i].parse().unwrap_or(0.0)
}

/// Unread alerts (the alerts row is batch 2; crashes needs the count now):
/// `awk -F'\t' -v r="$read_seq" 'NF == 5 && $1 + 0 > r + 0' "$ALERTS/queue" | wc -l`
fn unread_alerts(c: &Cfg) -> usize {
    let q = format!("{}/queue", c.alerts);
    if !std::path::Path::new(&q).is_file() {
        return 0;
    }
    let r = cat(&format!("{}/read", c.alerts))
        .and_then(|s| digits(&s))
        .unwrap_or(0) as f64;
    let Ok(b) = std::fs::read(&q) else { return 0 };
    let s = String::from_utf8_lossy(&b);
    let mut recs: Vec<&str> = s.split('\n').collect();
    if recs.last() == Some(&"") {
        recs.pop();
    }
    recs.iter()
        .filter(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            !l.is_empty() && f.len() == 5 && awk_num(f[0]) > r
        })
        .count()
}

fn crashes(c: &Cfg, unread: usize) -> Row {
    // the shell's own find (recursive, -mtime in whole days against the real clock)
    let out =
        within(Command::new("find").args([c.crash.as_str(), "-name", "*.log", "-mtime", "-1"]))
            .map(|o| o.stdout)
            .unwrap_or_default();
    let recent = out.iter().filter(|&&b| b == b'\n').count();
    if recent == 0 {
        return row(
            "ok",
            "crashes",
            "崩溃记录",
            "最近 24 小时没有".into(),
            "Crash logs",
            "None in the last 24h".into(),
        );
    }
    if unread > 0 {
        let d = &c.crash;
        row(
            "warn",
            "crashes",
            "崩溃记录",
            format!("最近 24 小时 {recent} 份（{d}）"),
            "Crash logs",
            format!("{recent} in the last 24h ({d})"),
        )
    } else {
        row(
            "ok",
            "crashes",
            "崩溃记录",
            format!("最近 24 小时 {recent} 份，对应告警已读"),
            "Crash logs",
            format!("{recent} in the last 24h; their alerts read"),
        )
    }
}

/// The cellular data path's tx queue stalls this boot: the kernel's netdev watchdog counts each
/// `NETDEV WATCHDOG: rmnet_ipa0 (ipa): transmit queue 0 timed out` in `tx-N/tx_timeout` (12-10:
/// 7 on u60, 1 on u60g). The kernel recovers by itself; the row only says how often it happened,
/// so a slow or stuck upload can be matched to it. No row when there are none or the netdev is
/// not there (another platform).
fn ipa_txq(c: &Cfg) -> Option<Row> {
    let dir = std::fs::read_dir(&c.ipa_queues).ok()?;
    let mut n: u64 = 0;
    for e in dir.flatten() {
        if e.file_name().to_string_lossy().starts_with("tx-") {
            let t = std::fs::read_to_string(e.path().join("tx_timeout")).unwrap_or_default();
            n += t.trim().parse::<u64>().unwrap_or(0);
        }
    }
    (n > 0).then(|| {
        row(
            "ok",
            "ipa-txq",
            "蜂窝数据通道",
            format!("本次开机发送队列卡住 {n} 次（内核自己恢复；上传变慢或断流时对照这个数）"),
            "Cellular data path",
            format!(
                "Tx queue stalled {n} times this boot (the kernel recovers; check against slow or stalled uploads)"
            ),
        )
    })
}

/// The vendor's long-run battery records (1213-P1), informational only (always ●): its state of
/// health, its cycle counter, time at high charge (the driver's "high" band, threshold not
/// published), the long-charge protection mode and the charger type. No row on a unit without
/// those nodes.
fn battery_health(c: &Cfg) -> Option<Row> {
    let p = std::path::Path::new;
    let h = crate::battery_health::read(p(&c.battery_zte), p(&c.qcom_battery));
    let (zh, en) = battery_health_text(&h)?;
    Some(row("ok", "battery-health", "电池健康", zh, "Battery health", en))
}

fn battery_health_text(h: &crate::battery_health::Health) -> Option<(String, String)> {
    use crate::battery_health::{span_en, span_zh};
    if h.is_empty() {
        return None;
    }
    let (mut zh, mut en) = (Vec::new(), Vec::new());
    if let Some(v) = h.soh {
        zh.push(format!("原厂估算 {v}%"));
        en.push(format!("vendor estimate {v}%"));
    }
    if let Some(v) = h.cycles {
        zh.push(format!("原厂记录充电循环 {v} 次"));
        en.push(format!("{v} charge cycles (vendor record)"));
    }
    if let Some(m) = h.high_min {
        let mut z = format!("高电量时间累计 {}", span_zh(m));
        let mut e = format!("{} at high charge", span_en(m));
        if let Some(all) = h.recorded_min.filter(|a| *a > 0) {
            z.push_str(&format!("（共记录 {}", span_zh(all)));
            e.push_str(&format!(" (of {} recorded", span_en(all)));
            // not the warm part: the driver's bands above "Good" start near 38 °C
            // (profile_table_bat_temp_status), not at our 偏热 47 °C
            z.push('）');
            e.push(')');
        }
        zh.push(z);
        en.push(e);
    }
    match h.customer_mode {
        Some(1) => {
            zh.push("原厂长充保护为默认模式".into());
            en.push("stock long-charge protection at its default".into());
        }
        Some(2) => {
            zh.push("原厂长充保护开着".into());
            en.push("stock long-charge protection on".into());
        }
        _ => {}
    }
    if let Some(t) = &h.charger_type {
        zh.push(format!("充电器 {t}"));
        en.push(format!("charger {t}"));
    }
    (!zh.is_empty()).then(|| (zh.join("、"), en.join(", ")))
}

/// `$DF -k "$DATA_DIR" | tail -n 1 | awk '{print $(NF - 2)}'`
fn df_free(out: &str) -> Option<i64> {
    let s = out.strip_suffix('\n').unwrap_or(out);
    let last = s.rsplit('\n').next().unwrap_or("");
    let f: Vec<&str> = last.split([' ', '\t']).filter(|x| !x.is_empty()).collect();
    // NF == 2 prints $0 (has a blank: not digits); NF < 2 is an awk error (nothing)
    if f.len() < 3 {
        return None;
    }
    digits(f[f.len() - 3]).or_else(|| {
        // all digits but beyond i64: sh compares it as a huge number
        let x = f[f.len() - 3];
        (!x.is_empty() && x.bytes().all(|b| b.is_ascii_digit())).then_some(i64::MAX)
    })
}

fn disk(c: &Cfg) -> Row {
    match df_free(&sh_raw(&c.df, &["-k", &c.data_dir], true)) {
        None => row(
            "warn",
            "disk",
            "/data 空间",
            "读不到".into(),
            "/data space",
            "Unreadable".into(),
        ),
        Some(kb) => {
            let mb = kb / 1024;
            if kb < 20480 {
                row(
                    "bad",
                    "disk",
                    "/data 空间",
                    format!("只剩 {mb} MB"),
                    "/data space",
                    format!("Only {mb} MB left"),
                )
            } else if kb < 102400 {
                row(
                    "warn",
                    "disk",
                    "/data 空间",
                    format!("只剩 {mb} MB"),
                    "/data space",
                    format!("Only {mb} MB left"),
                )
            } else {
                row(
                    "ok",
                    "disk",
                    "/data 空间",
                    format!("剩 {mb} MB"),
                    "/data space",
                    format!("{mb} MB free"),
                )
            }
        }
    }
}

/// P-10：/tmp（内存盘）是每个程序的日志所在；满了以前会让它们停下（10-26 core 停 50 分钟）。
/// 只在快满时出现一行（平时不占位置）；读不到也不说（/data 那行已经说过 df 读不到）。
fn tmp_disk(c: &Cfg) -> Option<Row> {
    tmp_row(df_free(&sh_raw(&c.df, &["-k", &c.tmp_dir], true))?)
}

fn tmp_row(kb: i64) -> Option<Row> {
    let mb = kb / 1024;
    let lv = if kb < 16 * 1024 {
        "bad"
    } else if kb < 64 * 1024 {
        "warn"
    } else {
        return None;
    };
    Some(row(
        lv,
        "tmp",
        "/tmp 空间",
        format!("只剩 {mb} MB（日志都在这里）"),
        "/tmp space",
        format!("Only {mb} MB left (every log is here)"),
    ))
}

/// R18-P0-04：管理网页的设备 ID 档（核心的 `/control` 用它核对 `expect_device_id`）。
/// 缺了或读不懂 = 网页带着 ID 的写会全被拒（409 wrong_device）；好的时候不占一行。
/// The recorder (netrec.rs): only on a device that has it on in core.env or has its files.
fn netrec(c: &Cfg) -> Option<Row> {
    let on = cat(&c.core_env).is_some_and(|t| t.lines().any(|l| l.trim() == "LUYAZ_NETREC=1"));
    let dir = std::path::Path::new(&c.netrec_dir);
    if !on && !dir.is_dir() {
        return None;
    }
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (d, de) = crate::netrec::doctor_detail(dir, on, wall);
    Some(row("ok", "netrec", "记录仪", d, "Recorder", de))
}

fn device_id(c: &Cfg) -> Option<Row> {
    let id = cat(&c.device_id).map(|s| s.trim().to_owned()).unwrap_or_default();
    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        None
    } else {
        Some(row(
            "warn",
            "device_id",
            "设备 ID",
            format!("{} 缺失或读不懂：网页的写会被拒", c.device_id),
            "Device ID",
            format!("{} missing or unreadable: web writes will be refused", c.device_id),
        ))
    }
}

/// `tr '\t\n' '  '`
fn flat(s: &str) -> String {
    s.replace(['\t', '\n'], " ")
}

/// doctor.sh's `report`, all rows, plus text mode's closing line; the exit code (0 iff no `bad`).
pub fn render(mode: Mode, rows: &[Row]) -> (String, i32) {
    let mut out = String::new();
    if mode == Mode::Tsv2 {
        out.push_str("#tsv2\n");
    }
    let (mut nbad, mut nwarn) = (0, 0);
    for r in rows {
        match r.level {
            "bad" => nbad += 1,
            "warn" => nwarn += 1,
            _ => {}
        }
        match mode {
            Mode::Tsv => out.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                r.level,
                r.id,
                r.label,
                flat(&r.detail)
            )),
            Mode::Tsv2 => out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                r.level,
                r.id,
                r.label,
                flat(&r.detail),
                flat(r.label_en),
                flat(&r.detail_en)
            )),
            Mode::Text => {
                let s = match r.level {
                    "ok" => '●',
                    "skip" => '○',
                    "warn" => '▲',
                    _ => '■',
                };
                out.push_str(&format!("  {s} {}：{}\n", r.label, r.detail));
            }
        }
    }
    if mode == Mode::Text {
        out.push('\n');
        if nbad == 0 && nwarn == 0 {
            out.push_str("  一切正常\n");
        } else {
            out.push_str(&format!("  {nbad} 项异常，{nwarn} 项需要注意\n"));
        }
    }
    (out, if nbad == 0 { 0 } else { 1 })
}

/// Renames the calling thread (the main thread: the process's comm) to [`COMM`].
pub fn set_comm() {
    #[cfg(target_os = "linux")]
    {
        let name = std::ffi::CString::new(COMM).expect("no NUL");
        // SAFETY: PR_SET_NAME reads a NUL-terminated string of at most 16 bytes
        unsafe {
            libc::prctl(libc::PR_SET_NAME, name.as_ptr() as libc::c_ulong, 0, 0, 0);
        }
    }
}

/// `--report 24h|7d [--summary]`: the scorecard and its exit code.
fn report(c: &Cfg, w: Option<&str>, sum: Option<&str>) -> (String, i32) {
    let w = match w {
        Some("24h") => 86_400.0,
        Some("7d") => 604_800.0,
        _ => return ("用法：doctor.sh --report 24h|7d\n".into(), 2),
    };
    let summary = sum == Some("--summary");
    let (lv, det) = standby::check(c, false);
    let mut body = format!("{lv}\t{det}\n");
    if !summary {
        for r in run(c, Mode::Tsv).iter().filter(|r| r.level != "ok") {
            body.push_str(&format!("{}：{}\n", r.label, r.detail));
        }
    }
    let p = crate::scorecard::live::Paths::host();
    let card = crate::scorecard::live::card(&p, w, summary, Some(&body));
    // the last line is `rc=<n>`
    let body = card.strip_suffix('\n').unwrap_or(&card);
    let (text, last) = body.rsplit_once('\n').map_or(("", body), |(t, l)| (t, l));
    let rc = last
        .strip_prefix("rc=")
        .and_then(|n| n.parse().ok())
        .unwrap_or(2);
    let text = if text.is_empty() {
        String::new()
    } else {
        format!("{text}\n")
    };
    (text, rc)
}

/// `<core> doctor ARGS`: the exit code. Like doctor.sh only the first argument counts.
/// Text mode's last lines: the scorecard's summary, the core's card now (`report_core 7d`, the
/// standby verdict as the body), else nothing.
pub fn footer(c: &Cfg) -> String {
    let (lv, d) = standby::check(c, false);
    let dir = std::env::temp_dir().join(format!("doctor-summary.{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let body = dir.join("body");
    let _ = std::fs::write(&body, format!("{lv}\t{d}\n"));
    let url = format!("{}?w=7d&summary=1", c.scorecard_url);
    let resp = sh_raw(
        &c.wget,
        &[
            "-q",
            "-T",
            "5",
            "--post-file",
            &body.to_string_lossy(),
            "-O",
            "-",
            &url,
        ],
        true,
    );
    let _ = std::fs::remove_dir_all(&dir);
    // `tail -n 1 | sed -n 's/^rc=\([0-9][0-9]*\)$/\1/p'`, then `sed '$d'`
    let r = resp.strip_suffix('\n').unwrap_or(&resp);
    let (head, last) = match r.rfind('\n') {
        Some(i) => (&r[..=i], &r[i + 1..]),
        None => ("", r),
    };
    if !resp.is_empty()
        && last
            .strip_prefix("rc=")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return format!("\n{head}");
    }
    // the guard's ledger summary stopped with the guard (10-19): an old one would mislead
    String::new()
}

/// The whole output of one mode and its exit code.
pub fn full(c: &Cfg, mode: Mode) -> (String, i32) {
    let (mut out, rc) = render(mode, &run(c, mode));
    if mode == Mode::Text {
        out.push_str(&footer(c));
    }
    (out, rc)
}

/// `<core> doctor ARGS`: the exit code. Like doctor.sh only the first argument counts
/// (and the second for --tree-fp).
pub fn main(args: &[String]) -> i32 {
    set_comm();
    let cfg = Cfg::from(&|k| std::env::var(k).ok());
    let (out, rc) = match args.first().map(String::as_str) {
        Some("--tsv") => full(&cfg, Mode::Tsv),
        Some("--tsv2") => full(&cfg, Mode::Tsv2),
        Some("--manifest") => (manifest::report(&cfg), 0),
        Some("--tree-fp") => match manifest::tree_fp(args.get(1).map(String::as_str).unwrap_or(""))
        {
            Some(f) => (format!("{f}\n"), 0),
            None => (String::new(), 1),
        },
        Some("--ledger-selftest") => selftest::run(&cfg),
        Some("--calibrate-standby") => standby::calibrate(&cfg),
        // the core's card, fed as doctor-legacy.sh fed /v2/scorecard: the standby row first,
        // then (without --summary) this run's rows that are not ok
        Some("--report") => report(
            &cfg,
            args.get(1).map(String::as_str),
            args.get(2).map(String::as_str),
        ),
        _ => full(&cfg, Mode::Text),
    };
    use std::io::Write;
    let mut so = std::io::stdout().lock();
    let _ = so.write_all(out.as_bytes());
    let _ = so.flush();
    rc
}

mod adblock;
mod chill;
mod manifest;
mod selftest;
mod standby;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_wifi;
