//! The engine on a fake device: scans, the SIM, the Wi-Fi switch, the routes and both clocks are
//! the test's, files live under a temporary root, and every wait advances the fake clock instead
//! of sleeping. The decisions themselves are u60-policy's and tested there.

use super::*;
use crate::testing::*;

/// The device's own three scenarios (home by BSSID, away, abroad with CHILL DIRECT).
fn config() -> Config {
    let mut cfg = sc::template();
    if let Some(home) = cfg.scenarios.iter_mut().find(|s| s.id == "home") {
        home.detect = sc::Detect::Ssid {
            entries: vec![sc::SsidEntry { ssid: "Home".into(), bssid: Some("02:00:00:00:00:01".into()) }],
        };
    }
    cfg
}

fn home_net() -> Network {
    net("Home", "02:00:00:00:00:01", -40.0)
}

/// Step the fake clock past the scan interval and tick once.
fn tick_after(f: &Fake, e: &Engine, secs: i64) {
    f.d().now += secs;
    e.tick();
}

#[test]
fn a_trip_home_away_abroad_and_back() {
    let f = Fake::new("trip");
    f.write_config(&config());
    f.d().gets.insert(sc::CHILL_STATUS.into(), json!({"ok": true, "data": {"region": {"active": "JP"}}}));
    let e = Engine::new(f.clone());

    // boot: Wi-Fi up, nothing to repair, state cleared
    e.bootsafe();
    assert!(f.log().contains("[bootsafe] Wi-Fi already up"));
    assert_eq!(e.run_state().current, "");
    f.calls();

    // home seen twice: the first scan is a candidate, the second switches (fresh boot: no exit
    // threshold), Wi-Fi off and sleep held first
    f.scan_returns(vec![home_net()]);
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().candidate, "home");
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "home");
    let calls = f.calls();
    assert!(calls.contains(&"auto-sleep false".to_string()), "{calls:?}");
    assert!(calls.contains(&"wifi false false".to_string()), "{calls:?}");
    assert_eq!(fs::read_to_string(f.file(RTC_WAKEALARM)).unwrap(), (1000 + 60 + 30).to_string());
    let st: RunState = read_json(&f.file(STATE_FILE));
    assert_eq!(st.current, "home");
    assert_eq!(st.applied.get(luyaz_wifi::AP_2G).map(String::as_str), Some("1"));
    let recs = f.records();
    assert_eq!(recs.iter().filter(|r| r["kind"] == "scan").count(), 2);
    let applied = recs.iter().find(|r| r["kind"] == "applied").unwrap();
    assert_eq!(applied["to"], "home");
    assert_eq!(applied["ok"], true);
    assert_eq!(recs.last().unwrap()["seq"], 3);

    // not due yet: only the sleep defences are refreshed
    tick_after(&f, &e, 10);
    assert_eq!(f.calls(), vec!["auto-sleep false"]);

    // home gone (past the blip hold since it was last seen on entering): a recheck before
    // believing it, then two misses to leave
    f.scan_returns(vec![net("Cafe", "02:00:00:00:00:09", -50.0)]);
    tick_after(&f, &e, 300);
    let calls = f.calls();
    assert_eq!(calls.iter().filter(|c| *c == "scan").count(), 2, "{calls:?}");
    assert!(f.log().contains("\"home\" not seen: scans saw 1+1 networks; Home 02:00:00:00:00:01 absent"));
    let rec = f.records().pop().unwrap();
    assert_eq!(rec["rechecked"], true);
    assert_eq!(rec["first"], 1);
    assert_eq!(rec["nets"].as_array().unwrap().len(), 2);
    assert_eq!(rec["detected"], "away");
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "away");
    let calls = f.calls();
    assert!(calls.contains(&"wifi true true".to_string()), "{calls:?}");
    assert_eq!(f.d().auto_sleep, Some(true));

    // a foreign SIM: abroad. Wi-Fi is already fully on (not torn down again); CHILL goes DIRECT
    // best effort, verified, and what it was (JP) is saved to come back
    f.d().mcc = Some("440".into());
    tick_after(&f, &e, 300);
    tick_after(&f, &e, 300);
    assert_eq!(e.run_state().current, "abroad");
    let calls = f.calls();
    assert!(!calls.iter().any(|c| c.starts_with("wifi ")), "{calls:?}");
    assert!(calls.iter().any(|c| c.contains("PUT /api/services/chill/regions") && c.contains("DIRECT")), "{calls:?}");
    let pending: Vec<PendingRestore> = read_json(&f.file(RESTORE_FILE));
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].action.action.body.as_ref().map(Value::from).unwrap()["member"], "JP");
    let flag = fs::read_to_string(f.file("/data/alerts/abroad")).ok();
    assert!(flag.is_some(), "the abroad flag for the alert SMS hold");

    // home again (local SIM back, home Wi-Fi): leaving abroad puts JP back before home applies
    f.d().mcc = Some("460".into());
    f.scan_returns(vec![home_net()]);
    tick_after(&f, &e, 300);
    tick_after(&f, &e, 300);
    assert_eq!(e.run_state().current, "home");
    let calls = f.calls();
    let restore = calls.iter().position(|c| c.contains("\"member\":\"JP\"") && c.ends_with("(restore)")).expect("restore ran");
    let off = calls.iter().position(|c| c == "wifi false false").expect("Wi-Fi off");
    assert!(restore < off, "{calls:?}");
    assert!(read_json::<Vec<PendingRestore>>(&f.file(RESTORE_FILE)).is_empty());
    assert!(!Path::new(&f.file("/data/alerts/abroad")).exists() || fs::read_to_string(f.file("/data/alerts/abroad")).is_err());
}

#[test]
fn a_failed_apply_rolls_back_and_lands_on_away() {
    let f = Fake::new("rollback");
    f.write_config(&config());
    let e = Engine::new(f.clone());
    f.scan_returns(vec![home_net()]);
    f.d().wifi_fails = true;
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    let st = e.run_state();
    assert_eq!(st.current, "away");
    assert!(st.last_error.as_deref().unwrap_or("").contains("not observable"));
    let calls = f.calls();
    assert!(calls.iter().any(|c| c.starts_with("put-back ")), "{calls:?}");
    assert!(calls.contains(&"wifi-locked true true".to_string()), "{calls:?}");
    let applied = f.records().into_iter().find(|r| r["kind"] == "applied").unwrap();
    assert_eq!(applied["ok"], false);
    assert_eq!(applied["after"]["current"], "away");
}

#[test]
fn scans_that_keep_failing_with_wifi_off_fail_open() {
    let f = Fake::new("failopen");
    f.write_config(&config());
    let e = Engine::new(f.clone());
    f.scan_returns(vec![home_net()]);
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "home");
    f.records();
    f.calls();
    {
        let mut d = f.d();
        d.scans.clear();
        d.last_scan = Some(Err("no wiphy present".into()));
    }
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "home");
    assert_eq!(e.run_state().scan_failures, 2);
    let rec = f.records().pop().unwrap();
    assert_eq!(rec["kind"], "scan_failed");
    assert_eq!(rec["beaconing"], Value::Null, "only looked at from the third failure");
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "away");
    let recs = f.records();
    assert_eq!(recs[0]["beaconing"], false);
    assert_eq!(recs[0]["switch_to"], "away");
    assert!(f.calls().contains(&"wifi true true".to_string()));
    assert!(f.log().contains("failing open to the away scenario"));
}

#[test]
fn a_guard_takeover_returns_to_away_and_is_released_after_ten_minutes() {
    let f = Fake::new("takeover");
    f.write_config(&config());
    let e = Engine::new(f.clone());
    f.scan_returns(vec![home_net()]);
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "home");
    let _ = fs::create_dir_all(std::path::Path::new(&f.file(TAKEOVER_FILE)).parent().unwrap());
    fs::write(f.file(TAKEOVER_FILE), "1234\n").unwrap();
    f.records();
    e.tick();
    assert_eq!(e.run_state().current, "away");
    let recs = f.records();
    assert_eq!(recs[0]["kind"], "takeover");
    assert_eq!(recs[0]["switch_to"], "away");
    // held: no detection, though home is in sight
    f.d().mono += 300.0;
    tick_after(&f, &e, 120);
    assert_eq!(e.run_state().current, "away");
    assert!(e.takeover_marked());
    // released after the hold: the marker goes and detection resumes
    f.d().mono += 301.0;
    tick_after(&f, &e, 120);
    assert!(!e.takeover_marked());
    assert!(f.log().contains("takeover released"));
}

#[test]
fn a_pin_switches_and_retries_restores_without_scanning() {
    let f = Fake::new("pin");
    f.write_config(&config());
    let e = Engine::new(f.clone());
    let (status, _) = e.http_pin(br#"{"id":"nowhere"}"#);
    assert_eq!(status, 400);
    assert_eq!(e.http_pin(br#"{"id":"home"}"#).0, 200);
    e.tick();
    assert_eq!(e.run_state().current, "home");
    let calls = f.calls();
    assert!(!calls.contains(&"scan".to_string()), "{calls:?}");
    let rec = &f.records()[0];
    assert_eq!(rec["kind"], "pin");
    assert_eq!(rec["switch_to"], "home");
    assert_eq!(e.http_pin(br#"{"id":null}"#).0, 200);
    assert!(e.pin().is_none());
}

#[test]
fn disabling_restores_away_and_puts_everything_back() {
    let f = Fake::new("disable");
    f.write_config(&config());
    f.d().gets.insert(sc::CHILL_STATUS.into(), json!({"ok": true, "data": {"region": {"active": "JP"}}}));
    f.d().mcc = Some("440".into());
    let e = Engine::new(f.clone());
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "abroad");
    // Wi-Fi was turned off by hand meanwhile: bootsafe has to repair it
    f.d().uci.insert(luyaz_wifi::AP_2G.into(), "1".into());
    f.d().uci.insert(luyaz_wifi::AP_5G.into(), "1".into());
    f.calls();
    let (status, body) = e.http_enabled(br#"{"enabled":false}"#);
    assert_eq!(status, 200);
    assert_eq!(body["data"]["enabled"], false);
    assert_eq!(e.run_state().current, "");
    let calls = f.calls();
    assert!(calls.contains(&"wifi true true".to_string()), "{calls:?}");
    assert!(calls.iter().any(|c| c.contains("\"member\":\"JP\"") && c.ends_with("(restore)")), "{calls:?}");
    // disabled: ticks do nothing but retry restores
    tick_after(&f, &e, 600);
    assert!(!f.calls().contains(&"scan".to_string()));
    assert_eq!(e.http_enabled(br#"{"enabled":true}"#).0, 200);
    assert!(e.enabled());
}

#[test]
fn config_routes_validate_and_persist() {
    let f = Fake::new("config");
    let e = Engine::new(f.clone());
    assert_eq!(e.http_get().1["data"]["config"]["scenarios"], json!([]));
    let mut cfg = config();
    cfg.scenarios[0].actions.push(ScenarioAction {
        action: sc::Action { method: "GET".into(), path: "/api/device/reboot".into(), body: None },
        snapshot: vec![],
        verify_job: None,
        verify_field: None,
        best_effort: false,
        restore_on_exit: None,
    });
    let (status, body) = e.http_put(&serde_json::to_vec(&cfg).unwrap());
    assert_eq!(status, 400);
    assert!(body["error"].as_str().unwrap().contains("not allowed"));
    let (status, body) = e.http_put(&serde_json::to_vec(&config()).unwrap());
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["names_en"]["home"], "Home");
    let on_disk: Config = read_json(&f.file(CONFIG_FILE));
    assert_eq!(on_disk, config());
    assert!(e.http_log().1["data"]["log"].as_str().unwrap().contains("configuration replaced"));
    assert_eq!(e.http_template().1["data"], serde_json::to_value(sc::template()).unwrap());
    f.scan_returns(vec![home_net()]);
    assert_eq!(e.http_scan().1["data"]["networks"][0]["bssid"], "02:00:00:00:00:01");
}

#[test]
fn a_config_that_does_not_read_at_start_is_kept_aside_and_said() {
    let f = Fake::new("badcfg");
    std::fs::write(f.file(CONFIG_FILE), "{\"scenarios\": [").unwrap();
    std::fs::write(f.file(RESTORE_FILE), "not json").unwrap();
    let e = Engine::new(f.clone());
    assert_eq!(e.http_get().1["data"]["config"]["scenarios"], json!([]));
    let dir = std::path::Path::new(&f.file(CONFIG_FILE)).parent().unwrap().to_owned();
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|d| d.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n.starts_with("scenarios.json.corrupt-")), "{names:?}");
    let aside = names.iter().find(|n| n.starts_with("scenarios.json.corrupt-")).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join(aside)).unwrap(), "{\"scenarios\": [", "the owner's text kept");
    assert!(e.http_log().1["data"]["log"].as_str().unwrap().contains("does not read"));
    assert!(e.pending().is_empty());
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|d| d.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n.starts_with("restore.json.corrupt-")), "{names:?}");
    assert!(e.http_log().1["data"]["log"].as_str().unwrap().contains("pending restores"));
}

#[test]
fn the_run_loop_beats_and_stops_once_taken_back() {
    struct Stopping(Arc<Fake>, std::sync::atomic::AtomicU32);
    impl luyaz_wifi::Host for Stopping {
        fn uci_get(&self, key: &str) -> Option<String> {
            luyaz_wifi::Host::uci_get(&*self.0, key)
        }
        fn write_aps(&self, _: bool, _: bool) -> Result<Option<String>, String> {
            unreachable!()
        }
        fn vendor_on(&self) -> Result<(), String> {
            unreachable!()
        }
        fn reload(&self) -> Result<Value, String> {
            unreachable!()
        }
    }
    impl Io for Stopping {
        fn path(&self, p: &str) -> String {
            self.0.path(p)
        }
        fn sleep(&self, d: Duration) {
            self.0.sleep(d)
        }
        fn active(&self) -> bool {
            self.1.fetch_add(1, Ordering::SeqCst) < 3
        }
        fn uptime_secs(&self) -> Option<u64> {
            self.0.uptime_secs()
        }
        fn wifi(&self) -> &dyn luyaz_wifi::Host {
            self
        }
        fn beaconing(&self) -> bool {
            true
        }
        fn wifi_put_back(&self, _: serde_json::Map<String, Value>) {}
        fn exec(&self, _: &str, _: &str, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn get(&self, _: &str) -> (u16, Value) {
            (404, Value::Null)
        }
        fn set_auto_sleep(&self, _: bool) {}
        fn charging(&self) -> Option<bool> {
            None
        }
        fn sim_mcc(&self) -> Option<String> {
            None
        }
    }
    let f = Fake::new("run");
    let s = Arc::new(Stopping(f.clone(), std::sync::atomic::AtomicU32::new(0)));
    let e = Engine::new(s.clone());
    e.run();
    assert_eq!(s.1.load(Ordering::SeqCst), 4, "three ticks, then the fourth look ends it");
    let hb = fs::read_to_string(f.file(HEARTBEAT_FILE)).unwrap();
    assert!(hb.trim().parse::<u64>().is_ok(), "{hb:?}");
}

#[test]
fn tick_file_keeps_the_last_eight_records_newest_last() {
    let mut ring = TickRing::default();
    let mut text = String::new();
    for i in 1..=10 {
        text = ring.push(json!({"kind": "scan", "i": i}), 100 + i);
    }
    let v: Value = serde_json::from_str(&text).unwrap();
    let a = v.as_array().unwrap();
    assert_eq!(a.len(), 8);
    assert_eq!(a[0]["seq"], 3);
    assert_eq!(a[7]["seq"], 10);
    assert_eq!(a[7]["at"], 110);
}

#[test]
fn uptime_is_whole_seconds_of_the_first_field() {
    assert_eq!(uptime_secs("12345.67 54321.00\n"), Some(12345));
    assert_eq!(uptime_secs("7 1"), Some(7));
    assert_eq!(uptime_secs(""), None);
    assert_eq!(uptime_secs("x.5 1"), None);
}

#[test]
fn chill_switched_off_abroad_comes_back_when_home() {
    let f = Fake::new("chill-hooks");
    f.write_config(&config());
    f.d().gets.insert(sc::CHILL_STATUS.into(), json!({"ok": true, "data": {"region": {"active": "JP"}}}));
    let e = Engine::new(f.clone());
    // not abroad: nothing is recorded
    e.chill_toggled(false, true);
    assert!(read_json::<Vec<PendingRestore>>(&f.file(RESTORE_FILE)).is_empty());
    f.d().mcc = Some("440".into());
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "abroad");
    e.chill_toggled(false, true);
    e.chill_exit_changed();
    let keys: Vec<String> = read_json::<Vec<PendingRestore>>(&f.file(RESTORE_FILE)).into_iter().map(|p| p.key).collect();
    assert!(keys.contains(&sc::CHILL_ON_KEY.to_string()) && keys.contains(&sc::CHILL_EXIT_KEY.to_string()), "{keys:?}");
    // switched on by hand: no longer switched on when home
    e.chill_toggled(true, false);
    let keys: Vec<String> = read_json::<Vec<PendingRestore>>(&f.file(RESTORE_FILE)).into_iter().map(|p| p.key).collect();
    assert!(!keys.contains(&sc::CHILL_ON_KEY.to_string()));
    // a restore's own "on" does not count as by hand
    e.chill_toggled(false, true);
    set_in_restore(true);
    e.chill_toggled(true, false);
    set_in_restore(false);
    let keys: Vec<String> = read_json::<Vec<PendingRestore>>(&f.file(RESTORE_FILE)).into_iter().map(|p| p.key).collect();
    assert!(keys.contains(&sc::CHILL_ON_KEY.to_string()));
}

#[test]
fn chill_back_on_is_waited_for_before_the_main_group() {
    let f = Fake::new("chill-wait");
    f.write_config(&config());
    f.d().gets.insert(sc::CHILL_STATUS.into(), json!({"ok": true, "data": {"region": {"active": "JP"}}}));
    f.d().gets.insert("/api/services/chill/job".into(), json!({"ok": true, "data": {"status": "done"}}));
    f.d().mcc = Some("440".into());
    let e = Engine::new(f.clone());
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    e.chill_toggled(false, true);
    // mihomo answers again only some seconds after CHILL is back on
    f.d().exec_fails.push("/api/services/chill/regions".into());
    f.d().mcc = Some("460".into());
    f.calls();
    let t0 = f.d().mono;
    // the regions restore keeps failing; it is retried for 20 s, then left for later
    tick_after(&f, &e, 300);
    tick_after(&f, &e, 300);
    let calls = f.calls();
    let on = calls.iter().position(|c| c.contains("/api/services/chill/enable")).expect("CHILL on");
    let regions = calls.iter().filter(|c| c.contains("/api/services/chill/regions")).count();
    assert!(on < calls.iter().position(|c| c.contains("/api/services/chill/regions")).unwrap());
    assert!(regions > 3, "retried while waiting for mihomo: {calls:?}");
    assert!(f.d().mono - t0 >= 20.0);
    let keys: Vec<String> = read_json::<Vec<PendingRestore>>(&f.file(RESTORE_FILE)).into_iter().map(|p| p.key).collect();
    assert!(!keys.contains(&sc::CHILL_ON_KEY.to_string()));
    assert_eq!(keys.len(), 1, "the main group waits for the next scan: {keys:?}");
}

/// A core restart (up past RESTART_MIN_UPTIME) at home, APs off by the home scenario: bootsafe
/// keeps the state and touches nothing. The same at boot (up < 300 s) still repairs.
#[test]
fn bootsafe_keeps_home_off_after_a_core_restart_not_after_a_boot() {
    for (mono, kept) in [(600.0, true), (0.0, false)] {
        let f = Fake::new(if kept { "restart-home" } else { "boot-home" });
        f.write_config(&config());
        f.d().mono = mono;
        f.d().uci.insert(luyaz_wifi::AP_2G.into(), "1".into());
        f.d().uci.insert(luyaz_wifi::AP_5G.into(), "1".into());
        let prev = json!({"current": "home", "candidate": "", "hits": 0, "misses": 0,
            "applied": {luyaz_wifi::AP_2G: "1", luyaz_wifi::AP_5G: "1"},
            "last_switch": 1, "last_error": null, "last_scan": 1, "scan_failures": 0});
        fs::write(f.file(STATE_FILE), prev.to_string()).unwrap();
        let e = Engine::new(f.clone());
        f.calls();
        e.bootsafe();
        let calls = f.calls();
        if kept {
            assert!(f.log().contains("[bootsafe] Wi-Fi off by scenario \"home\""), "{}", f.log());
            assert_eq!(e.run_state().current, "home");
            assert!(!calls.iter().any(|c| c.starts_with("wifi ")), "{calls:?}");
        } else {
            assert!(f.log().contains("[bootsafe] Wi-Fi was down"), "{}", f.log());
            assert!(calls.iter().any(|c| c.starts_with("wifi ")), "{calls:?}");
        }
    }
}

/// 10-20: a scenarios.json copied in by hand sat unread until the core restarted. Now the next
/// tick takes it; a broken or missing file keeps the loaded config; the web's own write is not
/// mistaken for a hand edit.
#[test]
fn a_hand_edited_config_is_picked_up() {
    let f = Fake::new("reload");
    let e = Engine::new(f.clone());
    assert!(e.config().scenarios.is_empty());

    f.write_config(&config());
    e.tick();
    assert_eq!(e.config(), config());
    assert!(f.log().contains("configuration file changed; reloaded"));

    // the same file again: nothing said
    e.tick();
    assert_eq!(f.log().matches("reloaded").count(), 1);

    // broken: kept, said once
    fs::write(f.file(CONFIG_FILE), "{ not json").unwrap();
    e.tick();
    e.tick();
    assert_eq!(e.config(), config());
    assert_eq!(f.log().matches("does not read").count(), 1);

    // gone: kept
    fs::remove_file(f.file(CONFIG_FILE)).unwrap();
    e.tick();
    assert_eq!(e.config(), config());
    assert!(f.log().contains("configuration file is gone; keeping the one loaded"));

    // the web's PUT writes the file itself: not a hand edit afterwards
    let mut c2 = config();
    c2.scenarios.retain(|s| s.id != "abroad");
    let (code, _) = e.http_put(serde_json::to_string(&c2).unwrap().as_bytes());
    assert_eq!(code, 200);
    e.tick();
    assert_eq!(e.config(), c2);
    assert_eq!(f.log().matches("reloaded").count(), 1);
}

#[test]
fn leaving_follows_the_signal_and_says_why() {
    let f = Fake::new("leave-signal");
    f.write_config(&config());
    let e = Engine::new(f.clone());
    e.bootsafe();
    f.scan_returns(vec![home_net()]);
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "home");
    assert_eq!(e.run_state().last_seen_dbm, Some(-40.0));

    // the router blips: held (counted, no switch)
    f.scan_returns(vec![]);
    tick_after(&f, &e, 60);
    assert!(f.log().contains("\"home\" not seen, held as a blip: last seen -40 dBm 1m"), "{}", f.log());
    assert_eq!((e.run_state().current.as_str(), e.run_state().misses), ("home", 1));

    // back strong: the count starts over
    f.scan_returns(vec![home_net()]);
    tick_after(&f, &e, 20);
    assert_eq!((e.run_state().current.as_str(), e.run_state().misses), ("home", 0));

    // fading: two weak scans leave
    f.scan_returns(vec![net("Home", "02:00:00:00:00:01", -75.0)]);
    tick_after(&f, &e, 60);
    assert!(f.log().contains("\"home\" weak: best -75 dBm (leave below -72)"), "{}", f.log());
    assert_eq!(e.run_state().misses, 1);
    tick_after(&f, &e, 20);
    assert_eq!(e.run_state().current, "away");
}

// ── the Tailscale hold (1128-W3) ────────────────────────────────────────────

use sc::Reading;

/// Both clocks on by `secs`, then one tick (the hold reads on the monotonic clock).
fn step(f: &Fake, e: &Engine, secs: i64) {
    {
        let mut d = f.d();
        d.now += secs;
        d.mono += secs as f64;
    }
    e.tick();
}

fn reading(f: &Fake, r: Reading) {
    let mut d = f.d();
    d.tailnet.clear();
    d.last_tailnet = Some(r);
}

/// Booted with `cfg`, home seen twice: in home with the APs off (the engine's write).
fn at_home_with(name: &str, cfg: &Config) -> (Arc<Fake>, Engine) {
    let f = Fake::new(name);
    f.write_config(cfg);
    f.d().gets.insert(sc::CHILL_STATUS.into(), json!({"ok": true, "data": {"region": {"active": "JP"}}}));
    let e = Engine::new(f.clone());
    e.bootsafe();
    f.scan_returns(vec![home_net()]);
    step(&f, &e, 60);
    step(&f, &e, 60);
    assert_eq!(e.run_state().current, "home");
    assert!(!f.beaconing());
    f.calls();
    (f, e)
}

fn at_home(name: &str) -> (Arc<Fake>, Engine) {
    at_home_with(name, &config())
}

fn marker(f: &Fake) -> Option<String> {
    fs::read_to_string(f.file(TAILNET_HOLD_FILE)).ok()
}

/// Down for the full 600 s: readings at 0, 60, …, 540 count, the one at 600 triggers.
fn down_until_trigger(f: &Fake, e: &Engine) {
    reading(f, Reading::Down);
    for _ in 0..10 {
        step(f, e, 60);
        assert!(!e.tailnet_held(), "{}", f.log());
    }
    step(f, e, 60);
}

/// In the hold, Wi-Fi back on.
fn held(name: &str) -> (Arc<Fake>, Engine) {
    let (f, e) = at_home(name);
    down_until_trigger(&f, &e);
    assert!(e.tailnet_held());
    (f, e)
}

#[test]
fn tailnet_hold_turns_wifi_back_on() {
    let (f, e) = at_home("tn-on");
    reading(&f, Reading::Down);
    for _ in 0..10 {
        step(&f, &e, 60);
    }
    assert_eq!(e.run_state().current, "home");
    assert!(marker(&f).is_none());
    step(&f, &e, 60);
    assert!(e.tailnet_held());
    assert_eq!(e.run_state().current, "away");
    assert!(f.beaconing());
    // marker before the switch (its log line comes first), restored once Wi-Fi was seen on
    let log = f.log();
    let said = log.find("Tailscale unreachable for 600 s while scenario \"home\" had Wi-Fi off").unwrap();
    assert!(said < log.find("entering scenario \"外出\" (away)").unwrap(), "{log}");
    assert!(marker(&f).unwrap().contains("restored=1"));
    assert_eq!(e.run_state().applied.get(luyaz_wifi::AP_2G).map(String::as_str), Some("0"));
    // sleep held after the switch gave it back
    let calls = f.calls();
    let on = calls.iter().position(|c| c == "wifi true true").unwrap();
    let held = calls.iter().rposition(|c| c == "auto-sleep false").unwrap();
    assert!(on < held && calls.iter().rposition(|c| c == "auto-sleep true").unwrap() < held, "{calls:?}");
    assert_eq!(fs::read_to_string(f.file(RTC_WAKEALARM)).unwrap(), (1000 + 60 + 30).to_string());
    assert!(e.state_json()["tailnet_hold"].as_bool().unwrap());
    assert_eq!(f.d().switched.last().cloned(), Some(("away".into(), true, Some(WHY_TAILNET.into()))));

    // an AP switched on by hand at home: left alone
    let (f, e) = at_home("tn-by-hand");
    f.d().uci.insert(luyaz_wifi::AP_2G.into(), "0".into());
    down_until_trigger(&f, &e);
    assert!(!e.tailnet_held());
    assert_eq!(e.run_state().current, "home");
    assert!(f.log().contains("an AP is up (switched on by hand)"));
    assert!(!f.calls().iter().any(|c| c.starts_with("wifi")));
}

#[test]
fn tailnet_hold_retries_failed_restore() {
    let (f, e) = at_home("tn-retry");
    {
        let mut d = f.d();
        d.wifi_fails = true;
        d.locked_fails = true;
    }
    down_until_trigger(&f, &e);
    assert!(e.tailnet_held());
    assert_eq!(e.run_state().current, "away");
    assert!(!f.beaconing());
    assert!(marker(&f).unwrap().contains("restored=0"));
    assert_eq!(f.d().switched.last().cloned(), Some(("away".into(), false, Some(WHY_TAILNET.into()))));
    f.calls();
    // not before the next reading
    step(&f, &e, 15);
    assert!(!f.calls().iter().any(|c| c.starts_with("wifi")));
    step(&f, &e, 45);
    assert_eq!(f.calls().iter().filter(|c| *c == "wifi true true").count(), 1);
    assert!(f.log().contains("Tailscale hold: turning Wi-Fi on failed"));
    // it works again: on, latched, then left alone
    {
        let mut d = f.d();
        d.wifi_fails = false;
        d.locked_fails = false;
    }
    step(&f, &e, 60);
    assert!(f.beaconing());
    assert!(marker(&f).unwrap().contains("restored=1"));
    assert_eq!(e.run_state().applied.get(luyaz_wifi::AP_5G).map(String::as_str), Some("0"));
    f.calls();
    step(&f, &e, 60);
    // switched off by hand afterwards: not touched
    f.d().uci.insert(luyaz_wifi::AP_2G.into(), "1".into());
    f.d().uci.insert(luyaz_wifi::AP_5G.into(), "1".into());
    for _ in 0..3 {
        step(&f, &e, 60);
    }
    assert!(!f.calls().iter().any(|c| c.starts_with("wifi")));
    assert!(e.tailnet_held());
}

#[test]
fn tailnet_hold_vetoes_home_and_pin() {
    let (f, e) = held("tn-veto");
    for _ in 0..20 {
        step(&f, &e, 60);
        let st = e.run_state();
        assert_eq!(st.current, "away");
        assert!(!(st.candidate == "home" && st.hits >= 2), "{st:?}");
    }
    assert_eq!(f.log().matches("Tailscale hold: not entering \"home\"").count(), 1);
    assert!(f.beaconing());
    // the pin is held off too
    fs::write(f.file(PIN_FILE), "home").unwrap();
    for _ in 0..3 {
        step(&f, &e, 15);
    }
    assert_eq!(e.run_state().current, "away");
    // a scenario that keeps Wi-Fi on is entered as usual
    fs::write(f.file(PIN_FILE), "abroad").unwrap();
    step(&f, &e, 15);
    assert_eq!(e.run_state().current, "abroad");
    assert!(e.tailnet_held());
    assert_eq!(f.d().auto_sleep, Some(false));
}

#[test]
fn tailnet_hold_after_core_restart() {
    let (f, e) = held("tn-restart");
    drop(e);
    let e = Engine::new(f.clone());
    assert!(e.tailnet_held());
    e.bootsafe();
    assert_eq!(e.run_state().current, "");
    assert_eq!(f.d().auto_sleep, Some(true));
    f.calls();
    step(&f, &e, 15);
    assert_eq!(e.run_state().current, "away");
    assert_eq!(f.d().auto_sleep, Some(false));
    assert_eq!(f.d().switched.last().cloned(), Some(("away".into(), true, None)));
    // the APs were on already: nothing rebuilt
    assert!(!f.calls().iter().any(|c| c.starts_with("wifi")));
}

#[test]
fn tailnet_hold_after_kept_restart() {
    // the core died between the marker and the switch, well after boot
    let (f, e) = at_home("tn-kept");
    drop(e);
    f.d().mono += 300.0;
    fs::create_dir_all(std::path::Path::new(&f.file(TAILNET_HOLD_FILE)).parent().unwrap()).unwrap();
    fs::write(f.file(TAILNET_HOLD_FILE), "since=1\nrestored=0\n").unwrap();
    let e = Engine::new(f.clone());
    e.bootsafe();
    assert!(f.log().contains("core restart"), "{}", f.log());
    assert_eq!(e.run_state().current, "home");
    reading(&f, Reading::Down);
    step(&f, &e, 15);
    assert_eq!(e.run_state().current, "away");
    assert!(f.beaconing());
    assert!(marker(&f).unwrap().contains("restored=1"));
}

#[test]
fn tailnet_hold_release_then_home() {
    let (f, e) = held("tn-release");
    reading(&f, Reading::Up);
    let mut n = 0;
    while e.tailnet_held() {
        // home one scan short of entering, every time
        {
            let mut st = lk(&e.state);
            st.candidate = "home".into();
            st.hits = 1;
        }
        step(&f, &e, 60);
        n += 1;
        assert!(n <= 11, "{}", f.log());
    }
    assert_eq!(n, 11);
    assert!(marker(&f).is_none());
    assert!(f.log().contains("Tailscale hold ended (Tailscale has been up for 10 min)"));
    assert_eq!(f.d().auto_sleep, Some(true));
    // the release cleared the candidate: the scan on that tick was the first of enter_hits again
    let st = e.run_state();
    assert_eq!(st.current, "away");
    assert!(st.hits <= 1, "{st:?}");
    f.calls();
    for _ in 0..12 {
        if e.run_state().current == "home" {
            break;
        }
        step(&f, &e, 60);
    }
    assert_eq!(e.run_state().current, "home");
    assert!(!f.beaconing());
    // enter_hits whole scans before the switch (the one on the release tick, if any, was the first)
    let calls = f.calls();
    let off = calls.iter().position(|c| c == "wifi false false").unwrap();
    assert!(calls[..off].iter().filter(|c| *c == "scan").count() + usize::from(st.hits == 1) >= 2, "{calls:?}");
}

#[test]
fn tailnet_hold_exit_paths_restore_sleep() {
    let check = |f: &Fake, e: &Engine, why: &str| {
        assert!(!e.tailnet_held(), "{why}");
        assert!(marker(f).is_none(), "{why}");
        assert_eq!(f.d().auto_sleep, Some(true), "{why}");
        assert!(f.log().contains(&format!("Tailscale hold ended ({why})")), "{}", f.log());
    };
    let (f, e) = held("tn-exit-off");
    fs::write(f.file(DISABLED_FLAG), "").unwrap();
    step(&f, &e, 15);
    check(&f, &e, "the engine was switched off");

    let (f, e) = held("tn-exit-zero");
    let mut cfg = config();
    cfg.params.tailnet_restore_secs = 0;
    f.write_config(&cfg);
    step(&f, &e, 15);
    check(&f, &e, "tailnet_restore_secs is 0");

    let (f, e) = held("tn-exit-rm");
    fs::remove_file(f.file(TAILNET_HOLD_FILE)).unwrap();
    step(&f, &e, 15);
    check(&f, &e, "its marker was removed");

    let (f, e) = held("tn-exit-http");
    let (code, body) = e.http_enabled(br#"{"enabled": false}"#);
    assert_eq!(code, 200);
    assert_eq!(body["data"]["tailnet_hold"], false);
    check(&f, &e, "the engine was switched off");
}

#[test]
fn tailnet_hold_marker_write_fails() {
    let (f, e) = at_home("tn-nomarker");
    // a file where the marker's directory should be
    fs::write(f.file("/tmp/luyaz"), "").unwrap();
    down_until_trigger(&f, &e);
    assert!(e.tailnet_held());
    assert_eq!(e.run_state().current, "away");
    assert!(f.beaconing());
    assert!(f.log().contains("holding Wi-Fi on anyway"));
    // no marker to miss: the hold goes on
    step(&f, &e, 60);
    assert!(e.tailnet_held());
    // the engine off and on again ends it all the same
    let (_, body) = e.http_enabled(br#"{"enabled": false}"#);
    assert_eq!(body["data"]["tailnet_hold"], false);
    e.http_enabled(br#"{"enabled": true}"#);
    step(&f, &e, 60);
    assert!(!e.tailnet_held());
}

#[test]
fn tailnet_hold_battery_cap() {
    let (f, e) = held("tn-battery");
    for _ in 0..29 {
        step(&f, &e, 60);
        assert_eq!(f.d().auto_sleep, Some(false));
    }
    step(&f, &e, 60);
    step(&f, &e, 60);
    assert_eq!(f.d().auto_sleep, Some(true));
    assert!(e.tailnet_held());
    assert_eq!(f.log().matches("the device may sleep again").count(), 1);
    // on the charger: awake again
    f.d().charging = true;
    step(&f, &e, 60);
    assert_eq!(f.d().auto_sleep, Some(false));
    // off the charger again: given back again
    f.d().charging = false;
    step(&f, &e, 60);
    assert_eq!(f.d().auto_sleep, Some(true));
    assert_eq!(f.log().matches("the device may sleep again").count(), 2);

    // Wi-Fi not back yet: the 30 min do not start
    let (f, e) = at_home("tn-battery-off");
    f.d().wifi_fails = true;
    f.d().locked_fails = true;
    down_until_trigger(&f, &e);
    for _ in 0..40 {
        step(&f, &e, 60);
    }
    assert_eq!(f.d().auto_sleep, Some(false));
}

#[test]
fn tailnet_seen_persists_and_forgets() {
    let (f, e) = at_home("tn-seen");
    let seen = f.file(TAILNET_SEEN_FILE);
    reading(&f, Reading::Up);
    step(&f, &e, 60);
    assert!(Path::new(&seen).exists());
    fs::write(&seen, "x").unwrap();
    step(&f, &e, 60);
    assert_eq!(fs::read_to_string(&seen).unwrap(), "x");
    // a new engine (a core restart): no answer at all counts as down
    drop(e);
    let e = Engine::new(f.clone());
    reading(&f, Reading::NoAnswer);
    for _ in 0..11 {
        step(&f, &e, 60);
    }
    assert!(e.tailnet_held(), "{}", f.log());
    // not in use twice in a row: the mark goes, the hold ends
    reading(&f, Reading::Off);
    step(&f, &e, 60);
    assert!(Path::new(&seen).exists() && e.tailnet_held());
    step(&f, &e, 60);
    assert!(!Path::new(&seen).exists());
    assert!(f.log().contains("Tailscale hold ended (Tailscale is not in use any more)"));

    // without the mark, no answer is "not in use"
    let (f, e) = at_home("tn-unseen");
    reading(&f, Reading::NoAnswer);
    for _ in 0..20 {
        step(&f, &e, 60);
    }
    assert!(!e.tailnet_held());
    assert_eq!(e.run_state().current, "home");
}

#[test]
fn tailnet_off_never_holds() {
    let (f, e) = at_home("tn-off");
    reading(&f, Reading::Off);
    for _ in 0..60 {
        step(&f, &e, 60);
    }
    assert!(!e.tailnet_held());
    assert_eq!(e.run_state().current, "home");
    assert!(!f.calls().iter().any(|c| c.starts_with("wifi")));
}

#[test]
fn tailnet_not_read_when_away() {
    let f = Fake::new("tn-away");
    f.write_config(&config());
    let e = Engine::new(f.clone());
    e.bootsafe();
    reading(&f, Reading::Down);
    f.scan_returns(vec![net("Cafe", "02:00:00:00:00:09", -50.0)]);
    for _ in 0..60 {
        step(&f, &e, 60);
    }
    assert_eq!(e.run_state().current, "away");
    assert_eq!(f.d().tailnet_reads, 0);
}

#[test]
fn tailnet_manual_override_home_not_restored() {
    let f = Fake::new("tn-manual");
    f.write_config(&config());
    let e = Engine::new(f.clone());
    e.bootsafe();
    f.scan_returns(vec![net("Cafe", "02:00:00:00:00:09", -50.0)]);
    step(&f, &e, 60);
    step(&f, &e, 60);
    assert_eq!(e.run_state().current, "away");
    // Wi-Fi switched off by hand in away, then home: the engine keeps the hand-made "off" and
    // does not count it as its own
    f.d().uci.insert(luyaz_wifi::AP_2G.into(), "1".into());
    f.d().uci.insert(luyaz_wifi::AP_5G.into(), "1".into());
    f.scan_returns(vec![home_net()]);
    for _ in 0..6 {
        if e.run_state().current == "home" {
            break;
        }
        step(&f, &e, 300);
    }
    assert_eq!(e.run_state().current, "home");
    assert!(f.log().contains("manual-override kept"));
    reading(&f, Reading::Down);
    for _ in 0..20 {
        step(&f, &e, 60);
    }
    assert!(!e.tailnet_held());
    assert_eq!(e.run_state().current, "home");
    assert_eq!(f.d().tailnet_reads, 0);
}

#[test]
fn tailnet_skipped_during_takeover() {
    let (f, e) = held("tn-takeover");
    fs::write(f.file(TAKEOVER_FILE), "1234\n").unwrap();
    let mut cfg = config();
    cfg.params.tailnet_restore_secs = 0;
    f.write_config(&cfg);
    let reads = f.d().tailnet_reads;
    for _ in 0..3 {
        step(&f, &e, 60);
    }
    assert_eq!(f.d().tailnet_reads, reads);
    assert!(marker(&f).is_some());
    assert!(e.tailnet_held());
}

#[test]
fn tailnet_away_without_wifi_on() {
    let mut cfg = config();
    if let Some(away) = cfg.scenarios.iter_mut().find(|s| s.id == AWAY_ID) {
        away.actions.clear();
    }
    let (f, e) = at_home_with("tn-noaway", &cfg);
    reading(&f, Reading::Down);
    for _ in 0..30 {
        step(&f, &e, 60);
    }
    assert!(!e.tailnet_held());
    assert_eq!(e.run_state().current, "home");
    assert_eq!(f.log().matches("the away scenario turns no AP on").count(), 1);
}

#[test]
fn tailnet_hold_scans_do_not_count_towards_home() {
    let (f, e) = held("tn-scans");
    f.calls();
    let mut scans = Vec::new();
    for i in 0..30 {
        let before = e.state_writes.load(Ordering::SeqCst);
        step(&f, &e, 60);
        let writes = e.state_writes.load(Ordering::SeqCst) - before;
        let scanned = f.calls().iter().any(|c| c == "scan");
        let st = e.run_state();
        assert_eq!((st.current.as_str(), st.candidate.as_str(), st.hits), ("away", "", 0), "tick {i}");
        assert!(writes <= 1, "tick {i}: {writes} writes");
        if scanned {
            scans.push(i);
        }
    }
    // on battery in away: a scan every 300 s, not every 60 s
    assert!(scans.len() >= 4, "{scans:?}");
    assert!(scans.windows(2).all(|w| w[1] - w[0] >= 5), "{scans:?}");
    assert_eq!(f.log().matches("Tailscale hold: not entering \"home\"").count(), 1);
}

#[test]
fn tailnet_next_read_counts_from_the_return() {
    let (f, e) = at_home("tn-slow");
    {
        let mut d = f.d();
        d.wifi_fails = true;
        d.locked_fails = true;
    }
    down_until_trigger(&f, &e);
    assert!(e.tailnet_held());
    // every Wi-Fi attempt now takes 90 s and fails
    f.d().wifi_secs = 90.0;
    f.calls();
    step(&f, &e, 60);
    assert_eq!(f.calls().iter().filter(|c| *c == "wifi true true").count(), 1);
    let returned = f.d().mono;
    // 15 s later, and 45: not yet
    step(&f, &e, 15);
    step(&f, &e, 30);
    assert!(!f.calls().iter().any(|c| c.starts_with("wifi")));
    // a full minute after it returned
    step(&f, &e, 15);
    assert_eq!(f.calls().iter().filter(|c| *c == "wifi true true").count(), 1);
    assert!(f.d().mono - 90.0 - returned >= 60.0);
}

// ── 纯出国 (abroad_direct): a manual scenario ───────────────────────────────

/// CHILL's status as the fake serves it (state, 🚀 node, the AI gate's mode) after the writes the
/// manual scenario makes (the fake follows the main group only).
fn chill_status(state: &str, member: &str, gate: &str) -> Value {
    json!({"ok": true, "data": {"state": state, "region": {"active": member}, "ai_gate_mode": gate}})
}

/// A device abroad (JP SIM) that has settled in the abroad scenario, CHILL running on `JP`.
fn abroad_device(name: &str) -> (Arc<Fake>, Engine) {
    let f = Fake::new(name);
    f.write_config(&config());
    f.d().gets.insert(sc::CHILL_STATUS.into(), chill_status("running", "JP", "strict"));
    f.d().gets.insert("/api/services/chill/job".into(), json!({"ok": true, "data": {"status": "done"}}));
    f.d().mcc = Some("440".into());
    let e = Engine::new(f.clone());
    tick_after(&f, &e, 60);
    tick_after(&f, &e, 60);
    assert_eq!(e.run_state().current, "abroad");
    (f, e)
}

fn pin(e: &Engine, id: &str) -> (u16, Value) {
    e.http_pin(json!({ "id": id }).to_string().as_bytes())
}

fn keys(f: &Fake) -> Vec<String> {
    read_json::<Vec<PendingRestore>>(&f.file(RESTORE_FILE)).into_iter().map(|p| p.key).collect()
}

#[test]
fn the_template_has_the_manual_scenario_and_never_detects_it() {
    let cfg = config();
    let s = cfg.scenario(sc::ABROAD_DIRECT_ID).expect("in the template");
    assert!(sc::is_manual(s) && sc::is_abroad(s));
    assert!(sc::validate(&cfg).is_ok());
    // detection never lands on it: abroad is the abroad one, home is home
    assert_eq!(sc::detect(&cfg, &[], Some("440")).as_deref(), Some("abroad"));
    assert_eq!(sc::detect(&cfg, &[], Some("460")).as_deref(), Some("away"));
    // its actions are what the owner asked for, in the order the gate needs
    let paths: Vec<&str> = s.actions.iter().map(|a| a.action.path.as_str()).collect();
    assert_eq!(
        paths,
        ["/api/wifi/radio", "/api/services/chill/regions", "/api/services/chill/ai-gate", "/api/services/chill/disable"]
    );
}

#[test]
fn pinning_the_manual_scenario_needs_a_foreign_sim() {
    let f = Fake::new("manual-pin-home");
    f.write_config(&config());
    let e = Engine::new(f.clone());
    // no SIM read, and a home SIM: refused, no pin written
    assert_eq!(pin(&e, sc::ABROAD_DIRECT_ID).0, 409);
    f.d().mcc = Some("460".into());
    let (status, body) = pin(&e, sc::ABROAD_DIRECT_ID);
    assert_eq!(status, 409, "{body}");
    assert!(body["error"].as_str().unwrap().contains("abroad"), "{body}");
    assert_eq!(e.pin(), None);
    // other scenarios pin as before
    assert_eq!(pin(&e, "away").0, 200);
    // abroad: allowed
    f.d().mcc = Some("440".into());
    assert_eq!(pin(&e, sc::ABROAD_DIRECT_ID).0, 200);
    assert_eq!(e.pin().as_deref(), Some(sc::ABROAD_DIRECT_ID));
}

#[test]
fn entering_the_manual_scenario_turns_chill_off_and_the_gate_to_floor() {
    let (f, e) = abroad_device("manual-enter");
    f.calls();
    assert_eq!(pin(&e, sc::ABROAD_DIRECT_ID).0, 200);
    tick_after(&f, &e, 5);
    assert_eq!(e.run_state().current, sc::ABROAD_DIRECT_ID);
    let calls = f.calls();
    let at = |p: &str| calls.iter().position(|c| c.contains(p)).unwrap_or_else(|| panic!("{p} not in {calls:?}"));
    assert!(at("/api/services/chill/ai-gate") < at("/api/services/chill/disable"), "gate first: {calls:?}");
    assert!(calls.iter().any(|c| c.contains(r#""mode":"floor""#)), "{calls:?}");
    // abroad → abroad_direct does not run the abroad-only restores, nor undo the pre-trip node
    assert!(!calls.iter().any(|c| c.contains("(restore)")), "{calls:?}");
    let k = keys(&f);
    assert!(k.contains(&sc::CHILL_ON_KEY.to_string()), "back on when it ends: {k:?}");
    assert!(k.iter().any(|k| k.contains("ai-gate")), "gate saved: {k:?}");
    assert!(k.iter().any(|k| k.contains("regions")), "pre-trip node kept: {k:?}");
}

#[test]
fn the_pre_trip_node_survives_abroad_manual_abroad_and_home() {
    let (f, e) = abroad_device("manual-node");
    // abroad set DIRECT and saved "JP" (the fake follows the main group)
    let saved = |f: &Fake| -> Vec<Value> {
        read_json::<Vec<PendingRestore>>(&f.file(RESTORE_FILE))
            .into_iter()
            .filter(|p| p.action.action.path.ends_with("/regions"))
            .map(|p| Value::from(p.action.action.body.as_ref().unwrap()))
            .collect()
    };
    assert_eq!(saved(&f), vec![json!({"group": sc::CHILL_MAIN_GROUP, "member": "JP"})]);
    // into the manual scenario and back out while still abroad
    assert_eq!(pin(&e, sc::ABROAD_DIRECT_ID).0, 200);
    tick_after(&f, &e, 5);
    assert_eq!(saved(&f), vec![json!({"group": sc::CHILL_MAIN_GROUP, "member": "JP"})], "kept, not re-read as DIRECT");
    assert_eq!(pin(&e, "").0, 400, "no such scenario");
    e.http_pin(br#"{"id":null}"#);
    f.calls();
    tick_after(&f, &e, 5);
    assert_eq!(e.run_state().current, "abroad", "still abroad: the abroad scenario");
    let calls = f.calls();
    // CHILL is back on and the gate is strict again; the node is left for the way home
    assert!(calls.iter().any(|c| c.contains("/api/services/chill/enable")), "{calls:?}");
    assert!(calls.iter().any(|c| c.contains(r#""mode":"strict""#)), "{calls:?}");
    assert!(!calls.iter().any(|c| c.contains(r#""member":"JP""#)), "node not restored while abroad: {calls:?}");
    assert_eq!(saved(&f), vec![json!({"group": sc::CHILL_MAIN_GROUP, "member": "JP"})]);
    // home: the node is put back
    f.d().mcc = Some("460".into());
    f.calls();
    tick_after(&f, &e, 300);
    tick_after(&f, &e, 300);
    let calls = f.calls();
    assert!(calls.iter().any(|c| c.contains(r#""member":"JP""#) && c.contains("(restore)")), "{calls:?}");
    assert!(saved(&f).is_empty());
}

#[test]
fn coming_home_ends_the_manual_scenario_and_puts_everything_back() {
    let (f, e) = abroad_device("manual-home");
    assert_eq!(pin(&e, sc::ABROAD_DIRECT_ID).0, 200);
    tick_after(&f, &e, 5);
    assert_eq!(e.run_state().current, sc::ABROAD_DIRECT_ID);
    // the SIM is not read: the pin stays
    f.d().mcc = None;
    tick_after(&f, &e, 5);
    assert_eq!(e.pin().as_deref(), Some(sc::ABROAD_DIRECT_ID), "an unknown MCC is not a trip home");
    assert_eq!(e.run_state().current, sc::ABROAD_DIRECT_ID);
    // home MCC: pin dropped, restores run at once, the engine is out of it
    f.d().mcc = Some("460".into());
    f.calls();
    tick_after(&f, &e, 5);
    assert_eq!(e.pin(), None, "pin dropped");
    assert_ne!(e.run_state().current, sc::ABROAD_DIRECT_ID);
    let calls = f.calls();
    let at = |p: &str| calls.iter().position(|c| c.contains(p)).unwrap_or_else(|| panic!("{p} not in {calls:?}"));
    assert!(at("/api/services/chill/enable") < at("/api/services/chill/ai-gate"), "{calls:?}");
    assert!(calls.iter().any(|c| c.contains(r#""mode":"strict""#) && c.contains("(restore)")), "{calls:?}");
    assert!(calls.iter().any(|c| c.contains(r#""member":"JP""#) && c.contains("(restore)")), "{calls:?}");
    assert!(keys(&f).is_empty(), "nothing left to undo: {:?}", keys(&f));
    assert!(f.log().contains("pin on \"abroad_direct\" dropped"), "{}", f.log());
}

#[test]
fn chill_that_was_already_off_is_not_switched_on_by_leaving() {
    let (f, e) = abroad_device("manual-was-off");
    f.d().gets.insert(sc::CHILL_STATUS.into(), chill_status("stopped", "DIRECT", "strict"));
    assert_eq!(pin(&e, sc::ABROAD_DIRECT_ID).0, 200);
    tick_after(&f, &e, 5);
    assert!(!keys(&f).contains(&sc::CHILL_ON_KEY.to_string()), "{:?}", keys(&f));
}
