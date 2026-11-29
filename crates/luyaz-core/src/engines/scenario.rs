//! The scenario engine in u60d.
//!
//! The engine is the agent's own (`crates/luyaz-scenario`); u60d runs it with its writes on,
//! on a system thread of its own: an apply can block for minutes (the Wi-Fi lock's 150 s, then
//! the APs coming up), which the single runtime thread must never do.
//!
//! How it reaches the device ([`U60dIo`]): the Wi-Fi switch (`luyaz_wifi`) writes through u60d's
//! own `/control` (its Wi-Fi lock sees the caller is the lock's holder, D3); the other actions and
//! the reads after them (`verify_field`, `verify_job`, a restore's `read_path`) go to these routes
//! on u60d's own loopback listener (`/v2/api/...`), as source `scenario` (and `X-U60-Restore` inside a
//! restore). uci reads are `uci get`, the SIM and the charger come from u60d's blocks.
//!
//! u60d holds the lease `/tmp/scenario.owner` while its engine runs. Starting runs the engine's
//! bootsafe first, so a switch u60d was killed in the middle of is repaired.
//!
//! A wedged engine (no heartbeat for `luyaz_scenario::WEDGED`, on the monotonic clock: a device that
//! slept is not wedged) makes u60d exit, so procd starts it again: the Wi-Fi lock is a flock and
//! goes only with the process.

use luyaz_scenario::policy::Reading;
use luyaz_scenario::{Engine as ScenarioEngine, Io};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use crate::api::Compat;

/// The watchdog's look: the first one starts the engine; after that only a wedge
/// ([`luyaz_scenario::WEDGED`], 15 min) or an ended thread is looked for (R18-P1-04: was 2 s).
const LOOK_SECS: u64 = 30;

// ── how the engine reaches the device from u60d ────────────────────────────

fn http(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(secs)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// One `/control` write as source `scenario`, blocking (the engine's thread).
fn control(
    url: &str,
    token: Option<&str>,
    action: &str,
    params: &Value,
    secs: u64,
) -> luyaz_api::control::Reply {
    control_as("scenario", url, token, action, params, secs)
}

/// [`control`] as another source (the 5 GHz channel guard writes as `auto`).
pub(crate) fn control_as(
    source: &str,
    url: &str,
    token: Option<&str>,
    action: &str,
    params: &Value,
    secs: u64,
) -> luyaz_api::control::Reply {
    let body = json!({"action": action, "source": source, "params": params});
    let mut req = http(secs)
        .post(url)
        .header("Content-Type", "application/json");
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    match req.send(body.to_string()) {
        Ok(mut r) => {
            let status = r.status().as_u16();
            let v: Value = r.body_mut().read_json().unwrap_or(Value::Null);
            luyaz_api::control::parse(status, &v)
        }
        Err(e) => luyaz_api::control::Reply::Unreachable {
            error: e.to_string(),
            maybe_done: true,
        },
    }
}

/// The Wi-Fi switch's writes through u60d's own `/control`.
pub struct WifiHost {
    pub control: String,
    pub token: Option<String>,
}

impl luyaz_wifi::Host for WifiHost {
    fn uci_get(&self, key: &str) -> Option<String> {
        let out = luyaz_wifi::output_within(
            std::process::Command::new("uci").args(["-q", "get", key]),
            Duration::from_secs(5),
        )
        .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn write_aps(&self, ap_2g: bool, ap_5g: bool) -> Result<Option<String>, String> {
        let flag = |on: bool| if on { "0" } else { "1" };
        let mut set = json!({luyaz_wifi::AP_2G: flag(ap_2g), luyaz_wifi::AP_5G: flag(ap_5g)});
        if !ap_2g && !ap_5g {
            // both off: guests too — a guest left on alone is a layout the firmware cannot run, and the
            // core refuses it (luyaz_wifi::layout). best_effort: a firmware may lack a guest section.
            set["wireless.guest_2g.disabled"] = json!("1");
            set["wireless.guest_5g.disabled"] = json!("1");
        }
        let params = json!({"set": set, "reload": true, "best_effort": !ap_2g && !ap_5g});
        // the lock's wait (150 s) is outside /control's queue; this covers it and the reload
        match control(
            &self.control,
            self.token.as_deref(),
            "wifi.apply",
            &params,
            240,
        ) {
            luyaz_api::control::Reply::Done { result, .. } => {
                Ok(result["reload_error"].as_str().map(str::to_string))
            }
            r => Err(r.into_result().err().unwrap_or_default()),
        }
    }

    fn vendor_on(&self) -> Result<(), String> {
        control(
            &self.control,
            self.token.as_deref(),
            "wifi.set_module",
            &json!({"enabled": 1}),
            240,
        )
        .into_result()
        .map(|_| ())
    }

    fn reload(&self) -> Result<Value, String> {
        control(
            &self.control,
            self.token.as_deref(),
            "wifi.reload",
            &json!({}),
            240,
        )
        .into_result()
    }
}

pub struct U60dIo {
    root: String,
    /// the agent-shaped routes (`http://127.0.0.1:<port>/v2`)
    base: String,
    /// sent when set (u60d's listener with a token)
    token: Option<String>,
    hub: Option<Arc<crate::block::Hub>>,
    wifi: WifiHost,
    active: Arc<AtomicBool>,
}

impl U60dIo {
    /// A call to the agent-shaped routes, as source `scenario`.
    fn call(&self, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
        let url = format!("{}{path}", self.base);
        let a = http(60);
        let auth = self.token.as_ref().map(|t| format!("Bearer {t}"));
        let restore = luyaz_scenario::in_restore();
        let r = if method == "GET" {
            let mut q = a
                .get(&url)
                .header(luyaz_api::headers::SOURCE_HEADER, "scenario");
            if let Some(h) = &auth {
                q = q.header("Authorization", h);
            }
            if restore {
                q = q.header(luyaz_api::headers::RESTORE_HEADER, "1");
            }
            q.call()
        } else {
            let q = match method {
                "PUT" => a.put(&url),
                "DELETE" => a.delete(&url).force_send_body(),
                _ => a.post(&url),
            };
            let mut q = q
                .header("Content-Type", "application/json")
                .header(luyaz_api::headers::SOURCE_HEADER, "scenario");
            if let Some(h) = &auth {
                q = q.header("Authorization", h);
            }
            if restore {
                q = q.header(luyaz_api::headers::RESTORE_HEADER, "1");
            }
            q.send(body)
        };
        match r {
            Ok(mut resp) => (
                resp.status().as_u16(),
                resp.body_mut().read_json().unwrap_or(Value::Null),
            ),
            Err(e) => (
                502,
                json!({"ok": false, "error": format!("luyaz-core: {e}")}),
            ),
        }
    }
}

impl Io for U60dIo {
    fn path(&self, p: &str) -> String {
        format!("{}{p}", self.root)
    }

    /// The home timeline's scenario switches (`long/events.jsonl`, kind `scenario`); `why` is
    /// set when the engine's Tailscale hold made the switch.
    fn switched(&self, from: &str, to: &str, name: &str, ok: bool, why: Option<&str>) {
        let mut ev = json!({"from": from, "to": to, "name": name, "ok": ok});
        if let Some(w) = why {
            ev["why"] = json!(w);
        }
        crate::longterm::note("scenario", ev);
    }

    fn tailnet(&self) -> Reading {
        use crate::longterm::power;
        let h = |p: &str| std::path::PathBuf::from(self.path(p));
        tailnet_reading(
            h(TS_DISABLED).exists(),
            std::fs::read_to_string(h(power::RC_LOCAL)).is_ok_and(|t| t.contains(power::TS_START)),
            || power::ts_get(&h(power::TS_SOCK), "/localapi/v0/status?peers=false"),
        )
    }

    fn active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// In short steps: taken back, the loop ends at once instead of after the 15 s tick.
    fn idle(&self, d: Duration) {
        let end = std::time::Instant::now() + d;
        while self.active() {
            let left = end.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return;
            }
            std::thread::sleep(left.min(Duration::from_millis(200)));
        }
    }

    fn wifi(&self) -> &dyn luyaz_wifi::Host {
        &self.wifi
    }

    fn wifi_lock(&self, wait: Duration) -> Result<luyaz_wifi::WifiLock, String> {
        luyaz_wifi::lock_at(&self.path(luyaz_wifi::LOCK_FILE), wait)
    }

    fn wifi_apply(&self, ap_2g: bool, ap_5g: bool) -> Result<(), String> {
        let lk = self.wifi_lock(luyaz_wifi::ENGINE_WAIT)?;
        luyaz_wifi::apply_locked(&self.wifi, &lk, ap_2g, ap_5g).map(|_| ())
    }

    fn wifi_put_back(&self, set: serde_json::Map<String, Value>) {
        let _ = control(
            &self.wifi.control,
            self.wifi.token.as_deref(),
            "wifi.apply",
            &json!({"set": set, "reload": false, "best_effort": true}),
            240,
        );
    }

    fn exec(&self, method: &str, path: &str, body: &[u8]) -> Result<(), String> {
        let (status, resp) = self.call(method, path, body);
        if status >= 400 {
            return Err(resp
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {status}")));
        }
        Ok(())
    }

    fn get(&self, path: &str) -> (u16, Value) {
        self.call("GET", path, b"")
    }

    fn set_auto_sleep(&self, enabled: bool) {
        let _ = control(
            &self.wifi.control,
            self.wifi.token.as_deref(),
            "vendor.call",
            &json!({"object": luyaz_scenario::SLEEP_UBUS_OBJ, "method": "enableAutoSleep", "args": {"switch": enabled}}),
            30,
        );
    }

    /// u60d's charger and battery blocks (the agent's `charger_connected`).
    fn charging(&self) -> Option<bool> {
        let hub = self.hub.as_ref()?;
        hub.view("charger").filter(|v| !v.stale)?;
        let b = hub.view("battery").filter(|v| !v.stale)?;
        b.data
            .get("charger_connect")
            .and_then(Value::as_i64)
            .map(|v| v != 0)
    }

    /// u60d's SIM block (its last value when stale: a SIM does not change its country unseen).
    fn sim_mcc(&self) -> Option<String> {
        let sim = self.hub.as_ref()?.view("sim")?;
        luyaz_scenario::policy::mcc_from_core_sim(&luyaz_scenario::Json::from(sim.data.clone()))
    }
}

/// `start.sh disable` creates it and leaves rc.local as it is: Tailscale is off on purpose.
const TS_DISABLED: &str = "/data/tailscale/disabled";

/// Tailscale for the scenario engine's hold (1128-W3): switched off by its start script, or
/// not started by rc.local, is `Off` (the socket is not asked); else tailscaled's LocalAPI
/// status without peers (`ask`, 2 s: `Err` = no answer at all, `Ok(None)` = not HTTP).
/// An unknown query parameter is ignored by tailscaled, so an older one answers in full.
pub(crate) fn tailnet_reading(
    disabled: bool,
    rc_starts: bool,
    ask: impl FnOnce() -> Result<Option<(u16, String)>, ()>,
) -> Reading {
    if disabled || !rc_starts {
        return Reading::Off;
    }
    let body = match ask() {
        Err(()) => return Reading::NoAnswer,
        Ok(Some((200, body))) => body,
        Ok(Some((500..=599, _))) => return Reading::NoAnswer,
        Ok(_) => return Reading::Unknown,
    };
    let Ok(v) = serde_json::from_str::<Value>(&body) else {
        return Reading::Unknown;
    };
    match v["BackendState"].as_str() {
        Some("Running") => match v["Self"]["Online"].as_bool() {
            Some(true) => Reading::Up,
            Some(false) => Reading::Down,
            None => Reading::Unknown,
        },
        Some("Starting") => Reading::Down,
        Some("NeedsLogin" | "NeedsMachineAuth" | "Stopped") => Reading::Off,
        _ => Reading::Unknown,
    }
}

/// The owner's home country: `home_mcc` of a saved scenario config, else the data SIM's country
/// (`signal.home_mcc`). No country is assumed.
pub fn home_mcc_or(sim: Option<i64>) -> Option<i64> {
    configured_home(std::fs::read(luyaz_scenario::CONFIG_FILE).ok().as_deref()).or(sim)
}

fn configured_home(file: Option<&[u8]>) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_slice(file?).ok()?;
    v.get("home_mcc")?.as_str()?.parse().ok()
}

// ── running it ──────────────────────────────────────────────────────────────

/// The engine u60d runs, if any.
#[derive(Default)]
pub struct Running {
    now: Mutex<Option<Live>>,
}

struct Live {
    engine: Arc<ScenarioEngine>,
    thread: std::thread::JoinHandle<()>,
}

impl Running {
    /// The engine once it runs.
    pub(crate) fn engine(&self) -> Option<Arc<ScenarioEngine>> {
        self.now
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.engine.clone())
    }
}

/// How the engine's [`Io`] is made (the device's, or a test's fake).
pub type MakeIo = Arc<dyn Fn(&Compat, Arc<AtomicBool>) -> Arc<dyn Io> + Send + Sync>;

/// The device's: this touch layer on `port`, `/control` as configured.
/// `base`: where the agent-shaped routes are, `http://127.0.0.1:<u60d's port>/v2` on the device.
/// The token sent: `/control`'s, when u60d's listener wants one (none on the device's loopback).
pub fn device_io(base: String) -> MakeIo {
    Arc::new(move |c: &Compat, active: Arc<AtomicBool>| {
        let (control_url, control_token) = c.src.control.target();
        Arc::new(U60dIo {
            root: c.root.to_string(),
            base: base.clone(),
            token: control_token.clone(),
            hub: c.src.hub.clone(),
            wifi: WifiHost {
                control: control_url,
                token: control_token,
            },
            active,
        }) as Arc<dyn Io>
    })
}

/// Wedged: the engine's last heartbeat (monotonic, suspend not counted) is older than the longest
/// legitimate gap. Before its first one (just started): not judged.
pub(crate) fn wedged(since_beat: Option<Duration>) -> bool {
    since_beat.is_some_and(|d| d > luyaz_scenario::WEDGED)
}

/// Starts the engine (with the writes on); the watchdog while it runs.
pub async fn run(c: Compat, make: MakeIo) {
    let mut look = tokio::time::interval(c.clock.secs(LOOK_SECS));
    loop {
        look.tick().await;
        let mut g = c.scenario.now.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_ref() {
            None => {
                let active = Arc::new(AtomicBool::new(true));
                let io = make(&c, active.clone());
                let lease = c.path(luyaz_scenario::LEASE_FILE);
                if let Err(e) = luyaz_api::lease::write(&lease, "u60d") {
                    eprintln!("[compat] scenario: could not write the lease: {e}");
                }
                let engine = Arc::new(ScenarioEngine::new(io));
                engine.log("u60d runs the engine");
                let e2 = engine.clone();
                let thread = match std::thread::Builder::new()
                    .name("scenario".into())
                    .spawn(move || e2.run())
                {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("[compat] scenario: could not start the engine thread: {e}");
                        luyaz_api::lease::remove(&lease);
                        continue;
                    }
                };
                *g = Some(Live { engine, thread });
                eprintln!("[compat] scenario: u60d runs it");
            }
            Some(l) if l.thread.is_finished() => {
                // the loop never ends by itself: it panicked (tests; on the device a panic aborts)
                eprintln!("[compat] scenario: the engine thread ended; exiting for procd");
                std::process::exit(70);
            }
            Some(l) => {
                // wedged: a flock goes only with the process, and the guard cannot take over Wi-Fi
                // while it is held
                let since = l.engine.since_beat();
                if wedged(since) {
                    eprintln!(
                        "[compat] scenario: no heartbeat for {}s; exiting so procd starts u60d again",
                        since.map_or(0, |d| d.as_secs())
                    );
                    std::process::exit(70);
                }
            }
        }
    }
}

#[cfg(test)]
mod home_tests {
    use super::{Reading, configured_home, tailnet_reading};

    fn read(answer: Result<Option<(u16, String)>, ()>) -> Reading {
        tailnet_reading(false, true, || answer)
    }

    fn status(state: &str, online: Option<bool>) -> Result<Option<(u16, String)>, ()> {
        let mut v = serde_json::json!({"BackendState": state, "Self": {}});
        if let Some(o) = online {
            v["Self"]["Online"] = serde_json::json!(o);
        }
        Ok(Some((200, v.to_string())))
    }

    /// The device's Io over a test root: rc.local, the start script's switch and tailscaled's
    /// socket are the root's, not the machine's.
    #[test]
    fn u60d_io_reads_tailscale_under_its_root() {
        use luyaz_scenario::Io;
        use std::io::{Read, Write};
        let root = std::env::temp_dir().join(format!("luyaz-tn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["etc", "tmp", "data/tailscale"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let io = super::U60dIo {
            root: root.to_string_lossy().into_owned(),
            base: String::new(),
            token: None,
            hub: None,
            wifi: super::WifiHost {
                control: String::new(),
                token: None,
            },
            active: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        };
        // no rc.local under the root: not installed
        assert_eq!(io.tailnet(), Reading::Off);
        std::fs::write(root.join("etc/rc.local"), "sh /data/tailscale/start.sh &\n").unwrap();
        // installed, nothing listening under the root
        assert_eq!(io.tailnet(), Reading::NoAnswer);
        let sock = root.join("tmp/tailscaled.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 512];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = c.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let body = r#"{"BackendState":"Running","Self":{"Online":true}}"#;
            c.write_all(format!("HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{body}").as_bytes())
                .unwrap();
            String::from_utf8_lossy(&req).lines().next().unwrap_or("").to_string()
        });
        assert_eq!(io.tailnet(), Reading::Up);
        assert_eq!(server.join().unwrap(), "GET /localapi/v0/status?peers=false HTTP/1.0");
        // switched off by its start script: the socket is not asked
        std::fs::write(root.join("data/tailscale/disabled"), "").unwrap();
        assert_eq!(io.tailnet(), Reading::Off);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tailnet_reading_off_without_asking() {
        let asked = std::cell::Cell::new(false);
        let ask = || {
            asked.set(true);
            status("Running", Some(true))
        };
        // start.sh disable leaves rc.local alone
        assert_eq!(tailnet_reading(true, true, ask), Reading::Off);
        assert_eq!(
            tailnet_reading(false, false, || status("Running", Some(true))),
            Reading::Off
        );
        assert!(!asked.get());
    }

    #[test]
    fn tailnet_reading_from_the_status() {
        assert_eq!(read(status("Running", Some(true))), Reading::Up);
        assert_eq!(read(status("Running", Some(false))), Reading::Down);
        assert_eq!(read(status("Running", None)), Reading::Unknown);
        assert_eq!(read(status("Starting", None)), Reading::Down);
        for s in ["NeedsLogin", "NeedsMachineAuth", "Stopped"] {
            assert_eq!(read(status(s, None)), Reading::Off, "{s}");
        }
        assert_eq!(read(status("NoState", None)), Reading::Unknown);
    }

    #[test]
    fn tailnet_reading_without_a_status() {
        assert_eq!(read(Err(())), Reading::NoAnswer);
        assert_eq!(read(Ok(Some((503, String::new())))), Reading::NoAnswer);
        assert_eq!(read(Ok(Some((404, String::new())))), Reading::Unknown);
        assert_eq!(read(Ok(None)), Reading::Unknown);
        assert_eq!(read(Ok(Some((200, "not json".into())))), Reading::Unknown);
    }

    #[test]
    fn home_comes_from_the_saved_config_only() {
        assert_eq!(configured_home(Some(br#"{"home_mcc":"208"}"#)), Some(208));
        assert_eq!(configured_home(Some(b"not json")), None);
        assert_eq!(configured_home(None), None);
    }
}
