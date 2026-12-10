//! Scenario decision tests: bodies are `Json`, times are seconds, and
//! `simulated_trip_abroad_and_back` drives `in_abroad_scenario` directly. Picker and
//! presentation text is tested where it lives.

use super::*;
use serde_json::json;

fn j(v: serde_json::Value) -> Json {
    Json::from(v)
}

/// A3: the scenario engine can't touch the home exit.
#[test]
fn home_exit_not_scenario_reachable() {
    assert!(!ALLOWED_PATHS.iter().any(|p| p.contains("/chill/home")));
}

fn net(ssid: &str, bssid: &str, signal: f64) -> Network {
    Network {
        ssid: ssid.into(),
        bssid: bssid.into(),
        signal,
    }
}

fn cfg_with(entries: Vec<SsidEntry>) -> Config {
    let mut c = template();
    if let Some(home) = c.scenarios.iter_mut().find(|s| s.id == "home") {
        home.detect = Detect::Ssid { entries };
    }
    c
}

#[test]
fn ssid_entries_only_for_wifi_scenarios() {
    let cfg = cfg_with(vec![SsidEntry {
        ssid: "MyHome".into(),
        bssid: None,
    }]);
    assert_eq!(ssid_entries(&cfg, "home").map(|e| e.len()), Some(1));
    assert!(
        ssid_entries(&cfg, AWAY_ID).is_none(),
        "fallback is not Wi-Fi detected"
    );
    assert!(ssid_entries(&cfg, "nope").is_none());
    let empty = cfg_with(Vec::new());
    assert!(
        ssid_entries(&empty, "home").is_none(),
        "no entries, nothing to recheck"
    );
}

#[test]
fn miss_summary_names_each_entry() {
    let entries = vec![
        SsidEntry {
            ssid: "Home".into(),
            bssid: Some("02:00:00:00:00:aa".into()),
        },
        SsidEntry {
            ssid: "Home_IoT".into(),
            bssid: Some("02:00:00:00:00:BB".into()),
        },
        SsidEntry {
            ssid: "Attic".into(),
            bssid: None,
        },
    ];
    let nets = [
        net("Other", "02:00:00:00:00:01", -50.0),
        net("Home_IoT", "02:00:00:00:00:bb", -80.0),
        net("Attic", "02:00:00:00:00:02", -75.0),
        net("Attic", "02:00:00:00:00:03", -72.0),
    ];
    let got = miss_summary(&entries, &nets, 1, -70.0);
    assert_eq!(
        got,
        "scans saw 1+3 networks; Home 02:00:00:00:00:aa absent, \
         Home_IoT 02:00:00:00:00:BB -80 dBm, Attic -72 dBm (below -70)"
    );
}

#[test]
fn unconfigured_engine_matches_nothing_but_fallback() {
    let cfg = cfg_with(Vec::new());
    let got = detect(&cfg, &[net("Someone", "02:00:00:00:00:aa", -30.0)], None);
    assert_eq!(got.as_deref(), Some(AWAY_ID));
}

#[test]
fn weak_signal_does_not_count_as_home() {
    let cfg = cfg_with(vec![SsidEntry {
        ssid: "MyHome".into(),
        bssid: None,
    }]);
    let got = detect(&cfg, &[net("MyHome", "02:00:00:00:00:aa", -85.0)], None);
    assert_eq!(got.as_deref(), Some(AWAY_ID));
}

#[test]
fn strong_signal_counts_as_home_when_no_bssid_pinned() {
    let cfg = cfg_with(vec![SsidEntry {
        ssid: "MyHome".into(),
        bssid: None,
    }]);
    let got = detect(&cfg, &[net("MyHome", "02:00:00:00:00:aa", -45.0)], None);
    assert_eq!(got.as_deref(), Some("home"));
}

#[test]
fn pinned_bssid_beats_a_strong_impostor() {
    let cfg = cfg_with(vec![SsidEntry {
        ssid: "MyHome".into(),
        bssid: Some("02:00:00:00:00:AA".into()),
    }]);
    let got = detect(&cfg, &[net("MyHome", "02:00:00:00:00:bb", -20.0)], None);
    assert_eq!(got.as_deref(), Some(AWAY_ID));
    let got = detect(&cfg, &[net("MyHome", "02:00:00:00:00:aa", -88.0)], None);
    assert_eq!(got.as_deref(), Some("home"));
}

#[test]
fn hysteresis_needs_two_consistent_readings_to_enter() {
    let p = Params::default();
    let mut st = RunState::default();
    assert_eq!(decide(&mut st, "home", &p), None);
    assert_eq!(decide(&mut st, "home", &p).as_deref(), Some("home"));
}

#[test]
fn a_single_stray_reading_does_not_move_the_device() {
    let p = Params::default();
    let mut st = RunState {
        current: "home".into(),
        ..Default::default()
    };
    assert_eq!(decide(&mut st, "away", &p), None);
    assert_eq!(decide(&mut st, "home", &p), None);
    assert_eq!(st.hits, 0, "a confirming reading resets the candidate");
    assert_eq!(decide(&mut st, "away", &p), None);
}

#[test]
fn leaving_home_takes_two_consecutive_misses_then_switches() {
    let p = Params::default();
    let mut st = RunState {
        current: "home".into(),
        ..Default::default()
    };
    assert_eq!(decide(&mut st, "away", &p), None);
    assert_eq!(decide(&mut st, "away", &p).as_deref(), Some("away"));
}

#[test]
fn rejects_paths_outside_the_allow_list() {
    let mut c = template();
    c.scenarios[0].actions[0].action.path = "/api/device/reboot".into();
    let err = validate(&c).unwrap_err();
    assert!(err.contains("not allowed"), "{err}");
    // no longer allowed: a config that still has it is reported, not silently run
    c.scenarios[0].actions[0].action.path = "/api/device/thermal".into();
    assert!(validate(&c).unwrap_err().contains("not allowed"));
}

#[test]
fn rejects_two_fallback_scenarios() {
    let mut c = template();
    c.scenarios[0].detect = Detect::Fallback;
    assert!(validate(&c).is_err());
}

#[test]
fn template_is_valid_and_inert() {
    let c = template();
    validate(&c).unwrap();
    match &c.scenarios[0].detect {
        Detect::Ssid { entries } => assert!(entries.is_empty()),
        _ => panic!("first scenario should detect by ssid"),
    }
}

#[test]
fn home_network_beats_a_foreign_sim() {
    let cfg = cfg_with(vec![SsidEntry {
        ssid: "MyHome".into(),
        bssid: Some("02:00:00:00:00:aa".into()),
    }]);
    let nets = [net("MyHome", "02:00:00:00:00:aa", -40.0)];
    assert_eq!(detect(&cfg, &nets, Some("440")).as_deref(), Some("home"));
}

fn mcc_scenario(id: &str, mccs: &[&str]) -> Scenario {
    Scenario {
        id: id.into(),
        name: id.into(),
        detect: Detect::Mcc {
            mccs: mccs.iter().map(|m| m.to_string()).collect(),
        },
        inhibit_sleep: false,
        actions: vec![wifi_action(true)],
    }
}

#[test]
fn any_foreign_sim_is_abroad() {
    let cfg = template();
    assert_eq!(detect(&cfg, &[], Some("440")).as_deref(), Some("abroad"));
    assert_eq!(detect(&cfg, &[], Some("520")).as_deref(), Some("abroad"));
}

#[test]
fn a_hand_added_mcc_scenario_beats_the_catch_all() {
    let mut cfg = template();
    cfg.scenarios
        .insert(0, mcc_scenario("japan", &["440", "441"]));
    let i = cfg.scenarios.iter().position(|s| s.id == "abroad").unwrap();
    let catch_all = cfg.scenarios.remove(i);
    cfg.scenarios.insert(0, catch_all);
    validate(&cfg).unwrap();
    assert_eq!(detect(&cfg, &[], Some("441")).as_deref(), Some("japan"));
    assert_eq!(detect(&cfg, &[], Some("520")).as_deref(), Some("abroad"));
}

#[test]
fn home_mcc_or_unknown_sim_is_away() {
    let cfg = template();
    assert_eq!(detect(&cfg, &[], Some("460")).as_deref(), Some(AWAY_ID));
    assert_eq!(detect(&cfg, &[], None).as_deref(), Some(AWAY_ID));
}

#[test]
fn empty_or_unready_sim_has_no_mcc() {
    let ok = j(json!({"sim_states": "sim ready", "sim_imsi": "440101234567890"}));
    assert_eq!(mcc_from_sim_info(&ok).as_deref(), Some("440"));
    let empty = j(json!({"sim_states": "sim ready", "sim_imsi": ""}));
    assert_eq!(mcc_from_sim_info(&empty), None);
    let not_ready = j(json!({"sim_states": "sim absent", "sim_imsi": "440101234567890"}));
    assert_eq!(mcc_from_sim_info(&not_ready), None);
    let junk = j(json!({"sim_states": "sim ready", "sim_imsi": "44x10"}));
    assert_eq!(mcc_from_sim_info(&junk), None);
}

#[test]
fn core_sim_block_maps_like_the_ubus_reply() {
    let ok = j(json!({"state": "sim ready", "imsi": "440101234567890", "iccid": "8981"}));
    assert_eq!(mcc_from_core_sim(&ok).as_deref(), Some("440"));
    for bad in [
        json!({"state": "sim ready", "imsi": ""}),
        json!({"state": "sim absent", "imsi": "440101234567890"}),
        json!({"state": "", "imsi": "440101234567890"}),
        json!({"state": "sim ready", "imsi": "44x10"}),
        json!({"state": "sim ready", "imsi": "4401"}),
        json!({"state": "sim ready"}),
        json!({}),
    ] {
        assert_eq!(mcc_from_core_sim(&j(bad.clone())), None, "{bad}");
    }
}

#[test]
fn fresh_block_wins_and_stale_falls_back_to_ubus() {
    let ready = j(json!({"state": "sim ready", "imsi": "460001234567890"}));
    assert_eq!(
        sim_mcc_from(Some(ready), || panic!("no ubus read with a fresh block")).as_deref(),
        Some("460")
    );
    let switching = j(json!({"state": "sim ready", "imsi": ""}));
    assert_eq!(
        sim_mcc_from(Some(switching), || panic!(
            "no ubus read with a fresh block"
        )),
        None
    );
    let direct = j(json!({"sim_states": "sim ready", "sim_imsi": "440101234567890"}));
    assert_eq!(sim_mcc_from(None, || Some(direct)).as_deref(), Some("440"));
    assert_eq!(
        sim_mcc_from(None, || None),
        None,
        "read failed: unknown, never abroad"
    );
}

#[test]
fn abroad_goes_direct_best_effort_and_remembers_the_old_value() {
    let cfg = template();
    let abroad = cfg.scenarios.iter().find(|s| s.id == "abroad").unwrap();
    assert_eq!(abroad.actions[0].action.path, "/api/wifi/radio");
    assert!(!abroad.actions[0].best_effort);
    let group = &abroad.actions[1];
    assert_eq!(group.action.path, "/api/services/chill/regions");
    assert_eq!(
        group.action.body.as_ref().unwrap().get("member"),
        Some(&Json::from("DIRECT"))
    );
    assert!(group.best_effort);
    assert!(group.verify_job.is_none(), "a region switch starts no job");
    assert_eq!(
        group.verify_field.as_ref().unwrap().equals,
        Json::from("DIRECT")
    );
    assert!(group.restore_on_exit.is_some());
}

#[test]
fn restore_puts_the_saved_member_back_and_verifies_it() {
    let a = chill_main_group_action("DIRECT");
    let back = restore_action(&a, j(json!("🇹🇼 台湾"))).unwrap();
    let body = back.action.body.as_ref().unwrap();
    assert_eq!(body.get("member"), Some(&Json::from("🇹🇼 台湾")));
    assert_eq!(body.get("group"), Some(&Json::from(CHILL_MAIN_GROUP)));
    assert_eq!(
        back.verify_field.as_ref().unwrap().equals,
        Json::from("🇹🇼 台湾")
    );
    assert!(
        back.restore_on_exit.is_none(),
        "a restore must not save again"
    );
    assert!(back.best_effort);
}

#[test]
fn same_group_different_member_shares_a_restore_key() {
    let k1 = restore_key(&chill_main_group_action("DIRECT"));
    let k2 = restore_key(&chill_main_group_action("🇯🇵 日本"));
    assert!(k1.is_some());
    assert_eq!(k1, k2);
    assert_eq!(restore_key(&wifi_action(true)), None);
    // Byte for byte the key saved in restore.json (serde_json's text).
    let agent = format!(
        "/api/services/chill/regions {}",
        json!({"group": CHILL_MAIN_GROUP})
    );
    assert_eq!(k1.as_deref(), Some(agent.as_str()));
}

#[test]
fn restore_is_due_on_leaving_abroad_but_not_while_in_it() {
    let cfg = template();
    let a = chill_main_group_action("DIRECT");
    let pending = vec![PendingRestore {
        key: restore_key(&a).unwrap(),
        action: restore_action(&a, j(json!("🇹🇼 台湾"))).unwrap(),
        saved_at: 0,
        while_abroad: false,
    }];
    let by = |id: &str| cfg.scenarios.iter().find(|s| s.id == id);
    assert!(due_restores(&pending, by("abroad")).is_empty());
    assert_eq!(due_restores(&pending, by("away")).len(), 1);
    assert_eq!(due_restores(&pending, by("home")).len(), 1);
    assert_eq!(
        due_restores(&pending, None).len(),
        1,
        "engine off restores too"
    );
}

#[test]
fn chill_switched_off_abroad_comes_back_only_when_home_and_first() {
    let cfg = template();
    let by = |id: &str| cfg.scenarios.iter().find(|s| s.id == id);
    let a = chill_main_group_action("DIRECT");
    let pending = vec![
        PendingRestore {
            key: restore_key(&a).unwrap(),
            action: restore_action(&a, j(json!("🇹🇼 台湾"))).unwrap(),
            saved_at: 0,
            while_abroad: false,
        },
        chill_on_restore(0),
    ];
    assert!(
        due_restores(&pending, by("abroad")).is_empty(),
        "still abroad: CHILL stays off"
    );
    let due = due_restores(&pending, by("away"));
    assert_eq!(due.len(), 2);
    assert_eq!(due[0], CHILL_ON_KEY, "CHILL on before its group is set");
    assert_eq!(due_restores(&pending, by("home"))[0], CHILL_ON_KEY);
    assert_eq!(
        due_restores(&pending, None)[0],
        CHILL_ON_KEY,
        "engine off restores too"
    );
    let mut with_exit = pending.clone();
    with_exit.insert(0, chill_exit_restore(0));
    let due = due_restores(&with_exit, by("away"));
    assert_eq!(due.first().map(String::as_str), Some(CHILL_ON_KEY));
    assert_eq!(
        due.last().map(String::as_str),
        Some(CHILL_EXIT_KEY),
        "mode last, after the node"
    );
    assert!(due_restores(&with_exit, by("abroad")).is_empty());
    let mcc = Scenario {
        id: "jp".into(),
        name: "日本".into(),
        detect: Detect::Mcc {
            mccs: vec!["440".into()],
        },
        actions: Vec::new(),
        inhibit_sleep: false,
    };
    assert_eq!(
        due_restores(&pending, Some(&mcc)),
        vec![restore_key(&a).unwrap()]
    );
}

#[test]
fn simulated_trip_abroad_and_back() {
    let cfg = template();
    let by = |id: &str| cfg.scenarios.iter().find(|s| s.id == id);
    assert!(!in_abroad_scenario(&cfg, true, "away"));
    assert!(!in_abroad_scenario(&cfg, true, "home"));
    assert!(
        !in_abroad_scenario(&cfg, true, ""),
        "just booted, nothing decided yet"
    );
    assert!(!in_abroad_scenario(&cfg, false, "abroad"), "engine off");
    assert!(in_abroad_scenario(&cfg, true, "abroad"));
    let abroad = by("abroad").unwrap();
    let group = abroad
        .actions
        .iter()
        .find(|a| a.restore_on_exit.is_some())
        .unwrap();
    assert_eq!(
        group.action.body.as_ref().unwrap().get("member"),
        Some(&Json::from("DIRECT"))
    );
    let mut pending = vec![PendingRestore {
        key: restore_key(group).unwrap(),
        action: restore_action(group, j(json!("🇹🇼 台湾"))).unwrap(),
        saved_at: 1,
        while_abroad: false,
    }];
    pending.push(chill_exit_restore(2));
    pending.push(chill_on_restore(3));
    assert!(due_restores(&pending, Some(abroad)).is_empty());
    for back in ["away", "home"] {
        let due = due_restores(&pending, by(back));
        assert_eq!(due.len(), 3, "{back}");
        assert_eq!(due[0], CHILL_ON_KEY);
        let node = pending.iter().find(|p| p.key == due[1]).unwrap();
        assert_eq!(
            node.action.action.body.as_ref().unwrap().get("member"),
            Some(&Json::from("🇹🇼 台湾"))
        );
        let exit = pending.iter().find(|p| p.key == due[2]).unwrap();
        assert_eq!(exit.action.action.path, "/api/services/chill/exit");
        assert_eq!(
            exit.action.action.body.as_ref().unwrap().get("state"),
            Some(&Json::from("proxy"))
        );
        assert!(
            pending.iter().all(|p| p.action.best_effort),
            "a failed restore is retried, never rolls back Wi-Fi"
        );
    }
}

#[test]
fn chill_on_restore_waits_for_the_job_and_survives_a_round_trip() {
    let r = chill_on_restore(5);
    assert_eq!(r.action.action.path, "/api/services/chill/enable");
    assert!(ALLOWED_PATHS.contains(&r.action.action.path.as_str()));
    assert_eq!(
        r.action.verify_job.as_deref(),
        Some("/api/services/chill/job")
    );
    assert!(r.action.best_effort);
    #[cfg(feature = "serde")]
    {
        let text = serde_json::to_string(&vec![r]).unwrap();
        let back: Vec<PendingRestore> = serde_json::from_str(&text).unwrap();
        assert!(back[0].while_abroad);
        let old: Vec<PendingRestore> =
            serde_json::from_str(&text.replace(",\"while_abroad\":true", "")).unwrap();
        assert!(!old[0].while_abroad);
    }
}

#[test]
fn rejects_best_effort_wifi() {
    let mut c = template();
    c.scenarios[0].actions[0].best_effort = true;
    assert!(validate(&c).unwrap_err().contains("best_effort"));
}

#[test]
fn rejects_an_mcc_scenario_that_includes_home() {
    let mut c = template();
    c.scenarios.push(Scenario {
        id: "oops".into(),
        name: "oops".into(),
        detect: Detect::Mcc {
            mccs: vec!["460".into()],
        },
        inhibit_sleep: false,
        actions: Vec::new(),
    });
    assert!(validate(&c).unwrap_err().contains("home MCC"));
}

/// The English picker list is checked with the picker.
#[cfg(feature = "serde")]
#[test]
fn config_written_before_abroad_support_still_loads() {
    let old = r#"{
      "version": 1,
      "params": {"scan_interval_home_secs": 60, "scan_interval_away_battery_secs": 300,
                 "scan_interval_away_charging_secs": 60, "enter_hits": 2,
                 "exit_misses": 2, "min_rssi_dbm": -70.0},
      "scenarios": [
        {"id": "home", "name": "在家", "inhibit_sleep": true,
         "detect": {"type": "ssid", "entries": [{"ssid": "MyHome", "bssid": "02:00:00:00:00:aa"}]},
         "actions": [{"method": "PUT", "path": "/api/wifi/radio",
                      "body": {"ap_2g": false, "ap_5g": false},
                      "snapshot": ["wireless.main_2g.disabled", "wireless.main_5g.disabled"]}]},
        {"id": "away", "name": "外出", "inhibit_sleep": false,
         "detect": {"type": "fallback"},
         "actions": [{"method": "PUT", "path": "/api/wifi/radio",
                      "body": {"ap_2g": true, "ap_5g": true},
                      "snapshot": ["wireless.main_2g.disabled", "wireless.main_5g.disabled"]}]}
      ]
    }"#;
    let cfg: Config = serde_json::from_str(old).unwrap();
    validate(&cfg).unwrap();
    assert_eq!(cfg.home_mcc, "460");
    assert_eq!(cfg.scenarios.len(), 2);
    assert!(!cfg.scenarios[0].actions[0].best_effort);
    assert_eq!(detect(&cfg, &[], Some("440")).as_deref(), Some(AWAY_ID));
    // and it writes back the shape the engine writes
    let again: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
    assert_eq!(again, cfg);
    assert_eq!(cfg.scenarios[0].actions[0], wifi_action(false));
}

#[test]
fn takeover_holds_for_the_full_period_then_releases_once() {
    let hold = 600.0;
    let t0 = 1000.0;
    let mut seen = None;

    assert_eq!(takeover_state(None, &mut seen, t0, hold), Takeover::None);
    assert!(seen.is_none());

    assert_eq!(
        takeover_state(Some("100"), &mut seen, t0, hold),
        Takeover::Active
    );
    assert_eq!(
        takeover_state(Some("100"), &mut seen, t0 + 599.0, hold),
        Takeover::Active
    );
    let done = t0 + hold;
    assert_eq!(
        takeover_state(Some("100"), &mut seen, done, hold),
        Takeover::Release
    );
    assert_eq!(
        takeover_state(Some("100"), &mut seen, done, hold),
        Takeover::Active
    );
}

#[test]
fn a_new_takeover_restarts_the_clock() {
    let hold = 600.0;
    let t0 = 1000.0;
    let mut seen = None;
    takeover_state(Some("100"), &mut seen, t0, hold);
    let t1 = t0 + 500.0;
    assert_eq!(
        takeover_state(Some("900"), &mut seen, t1, hold),
        Takeover::Active
    );
    assert_eq!(
        takeover_state(Some("900"), &mut seen, t0 + hold, hold),
        Takeover::Active
    );
    assert_eq!(
        takeover_state(Some("900"), &mut seen, t1 + hold, hold),
        Takeover::Release
    );
}

#[test]
fn marker_removed_by_hand_ends_the_takeover() {
    let hold = 600.0;
    let t0 = 1000.0;
    let mut seen = None;
    takeover_state(Some("100"), &mut seen, t0, hold);
    assert_eq!(takeover_state(None, &mut seen, t0, hold), Takeover::None);
    assert!(seen.is_none());
}

#[test]
fn fallback_may_not_turn_wifi_off() {
    let mut c = template();
    let away = c.scenarios.iter_mut().find(|s| s.id == AWAY_ID).unwrap();
    away.actions = vec![wifi_action(false)];
    assert!(validate(&c).unwrap_err().contains("fallback"));
}

// ── new: scan_interval, step, after_switch ──────────────────────────────────

const HOME_BSSID: &str = "02:00:00:00:00:aa";

fn home_cfg() -> Config {
    cfg_with(vec![SsidEntry {
        ssid: "MyHome".into(),
        bssid: Some(HOME_BSSID.into()),
    }])
}

fn home_nets() -> Vec<Network> {
    vec![net("MyHome", HOME_BSSID, -40.0)]
}

fn input<'a>(cfg: &'a Config, st: &'a RunState, now: i64, scan: Scan<'a>) -> TickInput<'a> {
    TickInput {
        cfg,
        state: st,
        enabled: true,
        takeover: false,
        pin: None,
        now,
        pin_retry_at: 0,
        charging: false,
        scan,
        recheck: None,
        mcc: Some("460"),
        beaconing: true,
    }
}

fn in_scenario(current: &str, last_scan: i64) -> RunState {
    RunState {
        current: current.into(),
        last_scan,
        ..Default::default()
    }
}

#[test]
fn scan_interval_follows_the_scenario_and_the_charger() {
    let cfg = template();
    assert_eq!(scan_interval(&cfg, "home", "", false), 60, "APs down");
    assert_eq!(
        scan_interval(&cfg, "", "", false),
        60,
        "nothing decided yet"
    );
    assert_eq!(
        scan_interval(&cfg, AWAY_ID, "home", false),
        60,
        "switch in the making"
    );
    assert_eq!(
        scan_interval(&cfg, AWAY_ID, "", false),
        300,
        "away on battery"
    );
    assert_eq!(
        scan_interval(&cfg, AWAY_ID, "", true),
        60,
        "away on charger"
    );
    assert_eq!(
        scan_interval(&cfg, "abroad", "", false),
        300,
        "abroad scans like away"
    );
}

#[test]
fn step_asks_for_a_scan_only_when_due() {
    let cfg = home_cfg();
    let st = in_scenario(AWAY_ID, 1000);
    let o = step(&input(&cfg, &st, 1299, Scan::NotScanned));
    assert_eq!((o.branch, &o.intent), (Branch::NotDue, &Intent::None));
    assert!(!o.keep_awake);
    assert_eq!(o.state, st);
    let o = step(&input(&cfg, &st, 1300, Scan::NotScanned));
    assert_eq!((o.branch, &o.intent), (Branch::Due, &Intent::NeedScan));
    assert_eq!(
        o.restores,
        Some(Restores {
            next: Some(AWAY_ID.into())
        })
    );
    // at home, not due: refresh the sleep defences
    let st = in_scenario("home", 1000);
    let o = step(&input(&cfg, &st, 1010, Scan::NotScanned));
    assert!(o.branch == Branch::NotDue && o.keep_awake);
    // just booted: no restores before the first decision
    let st = RunState::default();
    let o = step(&input(&cfg, &st, 1000, Scan::NotScanned));
    assert_eq!((o.intent, o.restores), (Intent::NeedScan, None));
}

#[test]
fn step_stays_when_the_scan_agrees() {
    let cfg = home_cfg();
    let nets = home_nets();
    let st = RunState {
        candidate: AWAY_ID.into(),
        hits: 1,
        misses: 1,
        scan_failures: 2,
        last_error: Some("scan: busy".into()),
        ..in_scenario("home", 1000)
    };
    let o = step(&input(
        &cfg,
        &st,
        1060,
        Scan::Networks {
            at: 1062,
            networks: &nets,
        },
    ));
    assert_eq!((o.branch, &o.intent), (Branch::Scanned, &Intent::None));
    assert_eq!(o.state.last_scan, 1062);
    assert_eq!(
        (o.state.hits, o.state.misses, o.state.candidate.as_str()),
        (0, 0, "")
    );
    assert_eq!(o.state.scan_failures, 0);
    assert_eq!(
        o.state.last_error, st.last_error,
        "a good scan does not clear last_error"
    );
}

#[test]
fn step_builds_a_candidate_up_to_a_switch() {
    let cfg = home_cfg();
    let nets = home_nets();
    let mut st = in_scenario(AWAY_ID, 0);
    let mut now = 1000;
    let o = step(&input(
        &cfg,
        &st,
        now,
        Scan::Networks {
            at: now,
            networks: &nets,
        },
    ));
    assert_eq!(o.intent, Intent::None);
    assert_eq!((o.state.candidate.as_str(), o.state.hits), ("home", 1));
    st = o.state;
    // the candidate shortens the interval to the charging one
    now += 60;
    let o = step(&input(
        &cfg,
        &st,
        now,
        Scan::Networks {
            at: now,
            networks: &nets,
        },
    ));
    assert_eq!(o.intent, Intent::Switch { to: "home".into() });
    assert_eq!(o.state.hits, 2);
    let after = after_switch(&o.state, &cfg, "home", now + 20, Ok(()));
    assert_eq!(after.current, "home");
    assert_eq!(after.last_switch, Some(now + 20));
    assert_eq!(
        (after.candidate.as_str(), after.hits, after.misses),
        ("", 0, 0)
    );
}

#[test]
fn step_fails_open_after_three_scan_failures() {
    let cfg = home_cfg();
    let mut st = in_scenario("home", 0);
    for n in 1..=3 {
        let now = n * 60;
        let o = step(&TickInput {
            beaconing: false,
            ..input(
                &cfg,
                &st,
                now,
                Scan::Failed {
                    at: now,
                    error: "busy",
                },
            )
        });
        assert_eq!(o.branch, Branch::ScanFailed);
        assert_eq!(o.state.scan_failures, n as u32);
        assert_eq!(o.state.last_error.as_deref(), Some("scan: busy"));
        assert_eq!(o.state.last_scan, now);
        let want = if n == 3 {
            Intent::Switch { to: AWAY_ID.into() }
        } else {
            Intent::None
        };
        assert_eq!(o.intent, want, "failure {n}");
        st = o.state;
    }
    // Wi-Fi is beaconing anyway: nothing to rescue
    let o = step(&input(
        &cfg,
        &st,
        240,
        Scan::Failed {
            at: 240,
            error: "busy",
        },
    ));
    assert_eq!(o.intent, Intent::None);
    // already away: nothing to do either
    let away = RunState {
        scan_failures: 5,
        ..in_scenario(AWAY_ID, 0)
    };
    let o = step(&TickInput {
        beaconing: false,
        ..input(
            &cfg,
            &away,
            1000,
            Scan::Failed {
                at: 1000,
                error: "busy",
            },
        )
    });
    assert_eq!(o.intent, Intent::None);
    // a failed apply of away lands on away with the error
    let after = after_switch(&st, &cfg, AWAY_ID, 300, Err("wifi: timeout"));
    assert_eq!(
        (after.current.as_str(), after.last_error.as_deref()),
        (AWAY_ID, Some("wifi: timeout"))
    );
}

#[test]
fn step_recheck_saves_home() {
    let cfg = home_cfg();
    let empty: Vec<Network> = Vec::new();
    let nets = home_nets();
    let st = in_scenario("home", 1000);
    let first = Scan::Networks {
        at: 1061,
        networks: &empty,
    };
    let o = step(&input(&cfg, &st, 1060, first));
    assert_eq!(o.intent, Intent::NeedRecheck);
    assert_eq!(o.state, st, "nothing written before the recheck");
    // seen on the recheck: stays home, no miss counted
    let o = step(&TickInput {
        recheck: Some(Recheck {
            at: 1065,
            networks: &nets,
        }),
        ..input(&cfg, &st, 1060, first)
    });
    assert_eq!((o.branch, &o.intent), (Branch::Scanned, &Intent::None));
    assert_eq!((o.state.misses, o.state.last_scan), (0, 1065));
    // unseen twice (the recheck scan failed: no networks): a miss
    let o = step(&TickInput {
        recheck: Some(Recheck {
            at: 1065,
            networks: &empty,
        }),
        ..input(&cfg, &st, 1060, first)
    });
    assert_eq!((o.state.candidate.as_str(), o.state.misses), (AWAY_ID, 1));
    assert_eq!(o.intent, Intent::None);
    // leaving away for home needs no recheck: away is not Wi-Fi detected
    let away = in_scenario(AWAY_ID, 0);
    let o = step(&input(
        &cfg,
        &away,
        1000,
        Scan::Networks {
            at: 1000,
            networks: &nets,
        },
    ));
    assert_eq!(o.state.candidate, "home");
}

#[test]
fn clock_stepping_back_does_not_stop_scans() {
    let cfg = home_cfg();
    let t = 1_800_000_000;
    // roaming: 12 h back; boot before the time sync: the RTC's 1971
    for now in [t - 12 * 3600, 40_000_000] {
        let st = in_scenario(AWAY_ID, t);
        let o = step(&input(&cfg, &st, now, Scan::NotScanned));
        assert_ne!(o.branch, Branch::NotDue, "now {now}");
    }
    // the next scan restamps, so the clock's new value paces it again
    let st = in_scenario(AWAY_ID, t);
    let o = step(&input(&cfg, &st, t + 1, Scan::NotScanned));
    assert_eq!(o.branch, Branch::NotDue);
    // same for the pin retry
    let home = in_scenario("home", 0);
    let o = step(&TickInput {
        pin: Some("home"),
        pin_retry_at: t,
        ..input(&cfg, &home, t - 12 * 3600, Scan::NotScanned)
    });
    assert_eq!(o.pin_retry_at, t - 12 * 3600);
    assert!(o.restores.is_some());
}

#[test]
fn step_pin_overrides_detection() {
    let cfg = home_cfg();
    let st = in_scenario(AWAY_ID, 0);
    let pinned = |pin, st: &RunState, now, retry| {
        step(&TickInput {
            pin: Some(pin),
            pin_retry_at: retry,
            ..input(&cfg, st, now, Scan::NotScanned)
        })
    };
    let o = pinned("home", &st, 1000, 0);
    assert_eq!(
        (o.branch, &o.intent),
        (Branch::Pinned, &Intent::Switch { to: "home".into() })
    );
    let home = in_scenario("home", 0);
    let o = pinned("home", &home, 1000, 0);
    assert_eq!(o.intent, Intent::None);
    assert_eq!(
        (o.pin_retry_at, o.restores),
        (
            1000,
            Some(Restores {
                next: Some("home".into())
            })
        )
    );
    let o = pinned("home", &home, 1059, 1000);
    assert_eq!(
        (o.pin_retry_at, o.restores),
        (1000, None),
        "retry once a minute"
    );
    // a pin to a scenario that is not configured: switch_to would do nothing
    let o = pinned("office", &home, 1000, 0);
    assert_eq!((o.branch, o.intent), (Branch::Pinned, Intent::None));
    // a takeover beats the pin
    let o = step(&TickInput {
        pin: Some("home"),
        takeover: true,
        ..input(&cfg, &home, 1000, Scan::NotScanned)
    });
    assert_eq!(
        (o.branch, o.intent),
        (Branch::Takeover, Intent::Switch { to: AWAY_ID.into() })
    );
}

#[test]
fn step_disabled_goes_back_to_away_and_restores_everything() {
    let cfg = home_cfg();
    let home = RunState {
        hits: 1,
        ..in_scenario("home", 500)
    };
    let off = |st| {
        step(&TickInput {
            enabled: false,
            ..input(&cfg, st, 1000, Scan::NotScanned)
        })
    };
    let o = off(&home);
    assert_eq!((o.branch, &o.intent), (Branch::Disabled, &Intent::Bootsafe));
    assert_eq!(
        o.state,
        RunState::default(),
        "bootsafe clears the run state"
    );
    assert_eq!(o.restores, Some(Restores { next: None }));
    let away = in_scenario(AWAY_ID, 500);
    let o = off(&away);
    assert_eq!((o.intent, o.state), (Intent::None, away.clone()));
    assert_eq!(o.restores, Some(Restores { next: None }));
    // disabled during a takeover: the takeover branch does nothing
    let o = step(&TickInput {
        enabled: false,
        takeover: true,
        ..input(&cfg, &home, 1000, Scan::NotScanned)
    });
    assert_eq!((o.branch, o.intent), (Branch::Takeover, Intent::None));
    // unconfigured: nothing at all
    let empty = Config::default();
    let o = step(&input(&empty, &home, 1000, Scan::NotScanned));
    assert_eq!(
        (o.branch, o.intent, o.restores),
        (Branch::Unconfigured, Intent::None, None)
    );
}

#[test]
fn step_detects_abroad_by_the_sim() {
    let cfg = home_cfg();
    let st = in_scenario(AWAY_ID, 0);
    let o = step(&TickInput {
        mcc: Some("440"),
        ..input(
            &cfg,
            &st,
            1000,
            Scan::Networks {
                at: 1000,
                networks: &[],
            },
        )
    });
    assert_eq!(o.state.candidate, "abroad");
}

#[test]
fn after_switch_ignores_an_unknown_scenario() {
    let cfg = home_cfg();
    let st = RunState {
        candidate: "x".into(),
        hits: 3,
        ..in_scenario(AWAY_ID, 0)
    };
    assert_eq!(after_switch(&st, &cfg, "office", 5, Ok(())), st);
}

#[test]
fn matched_names_the_network_and_keeps_its_streak() {
    let cfg = home_cfg();
    let nets = home_nets();
    let scan = |st: &RunState, at: i64| {
        step(&input(
            &cfg,
            st,
            at,
            Scan::Networks {
                at,
                networks: &nets,
            },
        ))
        .state
    };
    // away, home seen: the candidate's network, since this scan
    let st = scan(&in_scenario(AWAY_ID, 0), 1000);
    let m = st.matched.clone().unwrap();
    assert_eq!(
        (m.id.as_str(), m.ssid.as_str(), m.since),
        ("home", "MyHome", 1000)
    );
    assert_eq!((st.candidate.as_str(), st.hits), ("home", 1));
    // seen again: the streak keeps its start
    let st = scan(&st, 1060);
    assert_eq!(st.matched.as_ref().map(|m| m.since), Some(1000));
    // not seen: no Wi-Fi match, cleared
    let empty: Vec<Network> = Vec::new();
    let o = step(&input(
        &cfg,
        &st,
        1120,
        Scan::Networks {
            at: 1120,
            networks: &empty,
        },
    ));
    assert_eq!(o.state.matched, None);
    // seen after the gap (the away interval later): a new streak
    let st = scan(&o.state, 1500);
    assert_eq!(st.matched.as_ref().map(|m| m.since), Some(1500));
}

#[test]
fn detect_match_says_which_network_and_none_for_mcc() {
    let cfg = home_cfg();
    let d = detect_match(&cfg, &home_nets(), Some("460")).unwrap();
    assert_eq!((d.id.as_str(), d.ssid.as_deref()), ("home", Some("MyHome")));
    let d = detect_match(&cfg, &[], Some("440")).unwrap();
    assert_eq!(d.ssid, None);
    assert_eq!(
        detect(&cfg, &home_nets(), Some("460")).as_deref(),
        Some("home")
    );
}

#[cfg(feature = "serde")]
#[test]
fn state_files_without_matched_still_load() {
    let st: RunState = serde_json::from_str(
        r#"{"current":"home","candidate":"","hits":0,"misses":0,"applied":{},"last_switch":null,"last_error":null,"last_scan":5}"#,
    )
    .unwrap();
    assert_eq!((st.current.as_str(), st.matched), ("home", None));
}

// ── leaving by signal strength ──────────────────────────────────────────────

/// One full tick (scan + recheck with the same networks) at `at`, then the switch if any.
fn tick_with(cfg: &Config, st: &RunState, at: i64, nets: &[Network]) -> RunState {
    let o = step(&TickInput {
        recheck: Some(Recheck { at, networks: nets }),
        ..input(cfg, st, at, Scan::Networks { at, networks: nets })
    });
    match &o.intent {
        Intent::Switch { to } => after_switch(&o.state, cfg, to, at, Ok(())),
        _ => o.state,
    }
}

fn at_home(dbm: f64) -> Vec<Network> {
    vec![net("MyHome", HOME_BSSID, dbm)]
}

#[test]
fn strong_signal_that_vanishes_within_the_hold_is_a_blip() {
    let cfg = home_cfg();
    let mut st = tick_with(&cfg, &in_scenario("home", 0), 60, &at_home(-38.0));
    assert_eq!((st.last_seen_at, st.last_seen_dbm), (Some(60), Some(-38.0)));
    for (t, misses) in [(120, 1), (135, 2), (150, 3), (165, 4)] {
        st = tick_with(&cfg, &st, t, &[]);
        // held: counted, but no switch
        assert_eq!((st.current.as_str(), st.misses), ("home", misses), "at {t}");
        assert_eq!(
            scan_interval(&cfg, &st.current, &st.candidate, false),
            15,
            "at {t}"
        );
    }
    assert_eq!(
        leave_reading(&cfg, &st, &[], 160),
        Some(Leave::Blip {
            dbm: -38.0,
            ago: 100,
            neighbours: None
        })
    );
    st = tick_with(&cfg, &st, 180, &at_home(-40.0));
    assert_eq!((st.current.as_str(), st.last_seen_at), ("home", Some(180)));
    assert_eq!((st.misses, st.candidate.as_str()), (0, ""));
    assert_eq!(scan_interval(&cfg, &st.current, &st.candidate, false), 60);
}

#[test]
fn gone_longer_than_the_hold_leaves_on_the_first_scan_after_it() {
    let cfg = home_cfg();
    let mut st = tick_with(&cfg, &in_scenario("home", 0), 60, &at_home(-38.0));
    let mut t = 60;
    let mut left = None;
    while left.is_none() && t < 1000 {
        t += scan_interval(&cfg, &st.current, &st.candidate, false) as i64;
        st = tick_with(&cfg, &st, t, &[]);
        if st.current == AWAY_ID {
            left = Some(t);
        }
    }
    // first miss at 120, then every 15 s; the hold ends at 60+120
    assert_eq!(left, Some(180));
    assert_eq!(
        (st.last_seen_at, st.last_seen_dbm, st.neighbours.len()),
        (None, None, 0),
        "cleared on switch"
    );
}

/// `n` networks named `prefix` with BSSIDs `prefix:00` … and signals from -45 down.
fn around(prefix: &str, n: usize) -> Vec<Network> {
    (0..n)
        .map(|i| net(prefix, &format!("{prefix}:{i:02x}"), -45.0 - i as f64))
        .collect()
}

fn with(mut a: Vec<Network>, b: Vec<Network>) -> Vec<Network> {
    a.extend(b);
    a
}

#[test]
fn a_seen_scan_remembers_the_strongest_neighbours() {
    let cfg = home_cfg();
    let nets = with(at_home(-40.0), around("nb", 30));
    let st = tick_with(&cfg, &in_scenario("home", 0), 60, &nets);
    assert_eq!(st.neighbours.len(), NEIGHBOURS_KEPT);
    assert_eq!(st.neighbours[0], "nb:00");
    assert!(
        !st.neighbours.iter().any(|b| b == HOME_BSSID),
        "not the home network itself"
    );
    // weak: keeps the last good surroundings
    let st2 = tick_with(&cfg, &st, 120, &with(at_home(-75.0), around("x", 30)));
    assert_eq!(st2.neighbours, st.neighbours);
}

#[test]
fn walking_out_from_a_strong_signal_leaves_within_two_scans() {
    // 11-08: last seen -52 dBm at the door, then gone with the street around; it took 7 min.
    let cfg = home_cfg();
    let st = tick_with(
        &cfg,
        &in_scenario("home", -100),
        0,
        &with(at_home(-52.0), around("nb", 40)),
    );
    let outside = around("street", 40);
    assert_eq!(
        leave_reading(&cfg, &st, &outside, 71),
        Some(Leave::Moved {
            dbm: -52.0,
            ago: 71,
            kept: 0,
            of: 16
        })
    );
    let st = tick_with(&cfg, &st, 71, &outside);
    assert_eq!((st.current.as_str(), st.misses), ("home", 1));
    let next = 71 + scan_interval(&cfg, &st.current, &st.candidate, false) as i64;
    assert_eq!(next, 86);
    let st = tick_with(&cfg, &st, next, &outside);
    assert_eq!(st.current, AWAY_ID);
}

#[test]
fn a_router_blip_with_the_same_neighbours_is_held() {
    let cfg = home_cfg();
    let st = tick_with(
        &cfg,
        &in_scenario("home", -100),
        0,
        &with(at_home(-40.0), around("nb", 40)),
    );
    // a partial scan: only 10 of the networks, home gone
    let blip: Vec<Network> = around("nb", 40).into_iter().step_by(4).collect();
    assert_eq!(blip.len(), 10);
    let r = leave_reading(&cfg, &st, &blip, 60).unwrap();
    assert_eq!(
        r,
        Leave::Blip {
            dbm: -40.0,
            ago: 60,
            neighbours: Some((4, 16))
        }
    );
    let mut st = st;
    for t in [60, 75, 90] {
        st = tick_with(&cfg, &st, t, &around("nb", 40));
        assert_eq!(st.current, "home", "at {t}");
    }
    st = tick_with(&cfg, &st, 105, &with(at_home(-41.0), around("nb", 40)));
    assert_eq!((st.current.as_str(), st.misses), ("home", 0));
}

#[test]
fn a_lift_says_nothing_and_the_street_after_it_leaves_at_once() {
    let cfg = home_cfg();
    let st = tick_with(
        &cfg,
        &in_scenario("home", -100),
        0,
        &with(at_home(-45.0), around("nb", 40)),
    );
    // in the lift: three networks, too few to judge
    let lift = around("lift", 3);
    let st = tick_with(&cfg, &st, 60, &lift);
    assert_eq!((st.current.as_str(), st.misses), ("home", 1));
    // the street: the held scan already counted, so this one switches
    let st = tick_with(&cfg, &st, 75, &around("street", 30));
    assert_eq!(st.current, AWAY_ID);
}

#[test]
fn neighbours_need_enough_on_both_sides() {
    let few: Vec<String> = (0..5).map(|i| format!("nb:{i:02x}")).collect();
    assert_eq!(neighbours_kept(&few, &around("x", 30)), None);
    let many: Vec<String> = (0..16).map(|i| format!("nb:{i:02x}")).collect();
    assert_eq!(neighbours_kept(&many, &around("nb", 7)), None);
    assert_eq!(neighbours_kept(&many, &around("nb", 8)), Some((8, 16)));
    // upper case from the scan still matches
    let upper: Vec<Network> = around("NB", 10);
    assert_eq!(neighbours_kept(&many, &upper), Some((10, 16)));
}

#[test]
fn weak_signal_twice_leaves() {
    let cfg = home_cfg();
    let st = tick_with(&cfg, &in_scenario("home", 0), 60, &at_home(-75.0));
    assert_eq!((st.current.as_str(), st.misses), ("home", 1));
    assert_eq!(st.last_seen_dbm, Some(-75.0));
    let st = tick_with(&cfg, &st, 120, &at_home(-75.0));
    assert_eq!(st.current, AWAY_ID);
}

#[test]
fn walking_away_leaves_at_the_weak_threshold_before_vanishing() {
    let cfg = home_cfg();
    let mut st = in_scenario("home", 0);
    let mut path = Vec::new();
    for (t, dbm) in [(60, -40.0), (120, -65.0), (180, -74.0), (240, -76.0)] {
        st = tick_with(&cfg, &st, t, &at_home(dbm));
        path.push(st.current.clone());
    }
    assert_eq!(path, ["home", "home", "home", AWAY_ID]);
}

#[test]
fn weak_then_gone_leaves_without_a_hold() {
    let cfg = home_cfg();
    let st = tick_with(&cfg, &in_scenario("home", 0), 60, &at_home(-75.0));
    let st = tick_with(&cfg, &st, 120, &[]);
    assert_eq!(st.current, AWAY_ID);
}

#[test]
fn weak_name_only_network_also_counts_as_a_miss() {
    let mut cfg = cfg_with(vec![SsidEntry {
        ssid: "MyHome".into(),
        bssid: None,
    }]);
    cfg.params.min_rssi_dbm = -80.0;
    let st = tick_with(
        &cfg,
        &in_scenario("home", 0),
        60,
        &[net("MyHome", "x", -75.0)],
    );
    assert_eq!(st.misses, 1);
}

#[test]
fn entering_still_ignores_the_signal_of_a_pinned_network() {
    let cfg = home_cfg();
    // away on battery scans every 300 s
    let st = tick_with(&cfg, &in_scenario(AWAY_ID, 0), 300, &at_home(-85.0));
    assert_eq!(st.candidate, "home");
    let st = tick_with(&cfg, &st, 360, &at_home(-85.0));
    assert_eq!(st.current, "home");
}

#[test]
fn leave_notes_say_why() {
    let p = Params::default();
    assert_eq!(
        leave_note("home", &Leave::Weak { dbm: -75.0 }, &p).unwrap(),
        r#""home" weak: best -75 dBm (leave below -72)"#
    );
    assert_eq!(
        leave_note(
            "home",
            &Leave::Blip {
                dbm: -38.0,
                ago: 100,
                neighbours: None
            },
            &p
        )
        .unwrap(),
        r#""home" not seen, held as a blip: last seen -38 dBm 1m40s ago (hold 2m)"#
    );
    assert_eq!(
        leave_note(
            "home",
            &Leave::Blip {
                dbm: -38.0,
                ago: 75,
                neighbours: Some((12, 16))
            },
            &p
        )
        .unwrap(),
        r#""home" not seen, held as a blip: last seen -38 dBm 1m15s ago (hold 2m); 12/16 neighbours still seen"#
    );
    assert_eq!(
        leave_note(
            "home",
            &Leave::Moved {
                dbm: -52.0,
                ago: 71,
                kept: 1,
                of: 16
            },
            &p
        )
        .unwrap(),
        r#""home" not seen and the surroundings changed: 1/16 neighbours still seen (last seen -52 dBm 1m11s ago), not a blip"#
    );
    assert_eq!(leave_note("home", &Leave::Absent, &p), None);
}

#[test]
fn validate_rejects_nonsense_leave_params() {
    let ok = template();
    assert!(validate(&ok).is_ok());
    let mut c = template();
    c.params.blip_strong_dbm = -80.0;
    assert!(validate(&c).unwrap_err().contains("blip_strong_dbm"));
    let mut c = template();
    c.params.blip_hold_secs = 3601;
    assert!(validate(&c).unwrap_err().contains("blip_hold_secs"));
    let mut c = template();
    c.params.leave_rssi_dbm = f64::NAN;
    assert!(validate(&c).is_err());
    let mut c = template();
    c.params.leave_rssi_dbm = 0.0;
    assert!(validate(&c).is_err());
}

#[cfg(feature = "serde")]
#[test]
fn old_params_and_state_load_with_the_leave_defaults() {
    let p: Params = serde_json::from_str(
        r#"{"scan_interval_home_secs":60,"scan_interval_away_battery_secs":300,"scan_interval_away_charging_secs":60,"enter_hits":2,"exit_misses":2,"min_rssi_dbm":-70.0}"#,
    )
    .unwrap();
    assert_eq!(p, Params::default());
    let st: RunState = serde_json::from_str(
        r#"{"current":"home","candidate":"","hits":0,"misses":0,"applied":{},"last_switch":null,"last_error":null,"last_scan":5}"#,
    )
    .unwrap();
    assert_eq!((st.last_seen_at, st.last_seen_dbm), (None, None));
}

#[test]
fn a_blip_right_after_entering_is_held() {
    let cfg = home_cfg();
    let st = tick_with(&cfg, &in_scenario(AWAY_ID, 0), 300, &at_home(-38.0));
    let st = tick_with(&cfg, &st, 360, &at_home(-38.0));
    assert_eq!(st.current, "home");
    assert_eq!(
        (st.last_seen_at, st.last_seen_dbm),
        (Some(360), Some(-38.0))
    );
    let st = tick_with(&cfg, &st, 420, &[]);
    let st = tick_with(&cfg, &st, 435, &[]);
    assert_eq!(
        (st.current.as_str(), st.misses),
        ("home", 2),
        "held, counted"
    );
}

/// dual-slot T7 (§6): the direct read follows the data card, never slot 1's with data on slot 2
#[test]
fn the_direct_read_follows_the_data_slot() {
    let both = |cur: serde_json::Value| {
        j(json!({"sim_states": "sim ready", "sim_imsi": "460011234567890",
            "sim2_states": "sim ready", "sim2_imsi": "454071234567890", "current_sim_slot": cur}))
    };
    assert_eq!(mcc_from_sim_info(&both(json!("1"))).as_deref(), Some("460"));
    assert_eq!(mcc_from_sim_info(&both(json!("2"))).as_deref(), Some("454"));
    assert_eq!(mcc_from_sim_info(&both(json!(2))).as_deref(), Some("454"));
    let unreported = j(json!({"sim_states": "sim ready", "sim_imsi": "460011234567890",
        "current_sim_slot": "2"}));
    assert_eq!(mcc_from_sim_info(&unreported), None);
}

// ── Tailscale lost while the APs are off (1128-W3) ──

/// Feed `readings` (monotonic second, reading) to a watch; the verdicts.
fn watch(w: &mut TailnetWatch, seen: bool, readings: &[(f64, Reading)]) -> Vec<Verdict> {
    readings
        .iter()
        .map(|&(t, r)| tailnet_watch(w, r, seen, t, true, 600.0, TAILNET_STABLE_SECS).verdict)
        .collect()
}

fn downs(from: f64, to: f64) -> Vec<(f64, Reading)> {
    let mut v = Vec::new();
    let mut t = from;
    while t <= to {
        v.push((t, Reading::Down));
        t += 60.0;
    }
    v
}

#[test]
fn tailnet_watch_triggers_at_n() {
    let mut w = TailnetWatch::default();
    let v = watch(&mut w, true, &downs(0.0, 540.0));
    assert!(v.iter().all(|x| *x == Verdict::Counting), "{v:?}");
    assert_eq!(
        watch(&mut w, true, &[(600.0, Reading::Down)]),
        [Verdict::Trigger]
    );
    // the trigger does not hold by itself: the host does, once its marker is written
    assert!(!w.held);
    w.enter_hold();
    assert!(w.held);
    assert_eq!((w.acc, w.last), (0.0, None));
}

#[test]
fn tailnet_watch_up_or_off_resets() {
    for r in [Reading::Up, Reading::Off] {
        let mut w = TailnetWatch::default();
        watch(&mut w, true, &downs(0.0, 300.0));
        assert_eq!(watch(&mut w, true, &[(360.0, r)]), [Verdict::Idle]);
        assert_eq!(w.acc, 0.0);
        // counting starts again from the next down
        watch(&mut w, true, &downs(420.0, 960.0));
        assert_eq!(
            watch(&mut w, true, &[(1020.0, Reading::Down)]),
            [Verdict::Trigger]
        );
    }
}

#[test]
fn tailnet_watch_unknown_neither_counts_nor_resets() {
    let mut w = TailnetWatch::default();
    watch(
        &mut w,
        true,
        &[
            (0.0, Reading::Down),
            (300.0, Reading::Unknown),
            (360.0, Reading::Down),
        ],
    );
    assert_eq!(w.acc, 60.0);
    // held: an unknown does not move the stable time on either
    let mut w = TailnetWatch::default();
    w.enter_hold();
    watch(
        &mut w,
        true,
        &[
            (0.0, Reading::Up),
            (60.0, Reading::Up),
            (500.0, Reading::Unknown),
            (560.0, Reading::Up),
        ],
    );
    assert_eq!(w.acc, 120.0);
    assert!(w.held);
    // an unknown before anything is counted starts nothing
    let mut w = TailnetWatch::default();
    assert_eq!(
        watch(&mut w, true, &[(0.0, Reading::Unknown)]),
        [Verdict::Idle]
    );
}

#[test]
fn tailnet_watch_gap_capped() {
    let mut w = TailnetWatch::default();
    watch(
        &mut w,
        true,
        &[(0.0, Reading::Down), (3600.0, Reading::Down)],
    );
    assert_eq!(w.acc, TAILNET_GAP_CAP_SECS);
}

#[test]
fn tailnet_watch_needs_wifi_off_by_engine() {
    let mut w = TailnetWatch::default();
    watch(&mut w, true, &downs(0.0, 300.0));
    let s = tailnet_watch(&mut w, Reading::Down, true, 360.0, false, 600.0, 600.0);
    assert_eq!(s.verdict, Verdict::Idle);
    assert_eq!(w, TailnetWatch::default());
    for t in [420.0, 1200.0, 2400.0] {
        assert_eq!(
            tailnet_watch(&mut w, Reading::Down, true, t, false, 600.0, 600.0).verdict,
            Verdict::Idle
        );
    }
}

#[test]
fn tailnet_watch_release_after_m_up() {
    let ups = |from: f64, to: f64| -> Vec<(f64, Reading)> {
        let mut v = Vec::new();
        let mut t = from;
        while t <= to {
            v.push((t, Reading::Up));
            t += 60.0;
        }
        v
    };
    let mut w = TailnetWatch::default();
    w.enter_hold();
    assert!(
        watch(&mut w, true, &ups(0.0, 540.0))
            .iter()
            .all(|x| *x == Verdict::Held)
    );
    // one down in between: the stable time starts over
    assert_eq!(
        watch(&mut w, true, &[(560.0, Reading::Down)]),
        [Verdict::Held]
    );
    assert!(
        watch(&mut w, true, &ups(600.0, 1140.0))
            .iter()
            .all(|x| *x == Verdict::Held)
    );
    assert_eq!(
        watch(&mut w, true, &[(1200.0, Reading::Up)]),
        [Verdict::Release]
    );
}

#[test]
fn tailnet_watch_off_twice() {
    let off =
        |w: &mut TailnetWatch, t: f64| tailnet_watch(w, Reading::Off, true, t, false, 600.0, 600.0);
    let mut w = TailnetWatch::default();
    w.enter_hold();
    assert_eq!(
        off(&mut w, 0.0),
        WatchStep {
            verdict: Verdict::Held,
            seen: Seen::Keep
        }
    );
    tailnet_watch(&mut w, Reading::Up, true, 60.0, false, 600.0, 600.0);
    assert_eq!(off(&mut w, 120.0).verdict, Verdict::Held);
    assert_eq!(
        off(&mut w, 180.0),
        WatchStep {
            verdict: Verdict::Release,
            seen: Seen::Forget
        }
    );
    // not held (read while the APs are off): two offs forget the mark too
    let mut w = TailnetWatch::default();
    tailnet_watch(&mut w, Reading::Off, true, 0.0, true, 600.0, 600.0);
    assert_eq!(
        tailnet_watch(&mut w, Reading::Off, true, 60.0, true, 600.0, 600.0).seen,
        Seen::Forget
    );
    // nothing to forget without a mark
    let mut w = TailnetWatch::default();
    tailnet_watch(&mut w, Reading::Off, false, 0.0, true, 600.0, 600.0);
    assert_eq!(
        tailnet_watch(&mut w, Reading::Off, false, 60.0, true, 600.0, 600.0).seen,
        Seen::Keep
    );
}

#[test]
fn tailnet_watch_noanswer_uses_seen() {
    let mut w = TailnetWatch::default();
    let s = tailnet_watch(&mut w, Reading::NoAnswer, true, 0.0, true, 600.0, 600.0);
    assert_eq!(s.verdict, Verdict::Counting);
    let mut w = TailnetWatch::default();
    let s = tailnet_watch(&mut w, Reading::NoAnswer, false, 0.0, true, 600.0, 600.0);
    assert_eq!((s.verdict, w.offs), (Verdict::Idle, 1));
    // first time up: remember it; after that, keep
    assert_eq!(
        tailnet_watch(&mut w, Reading::Up, false, 60.0, true, 600.0, 600.0).seen,
        Seen::Remember
    );
    assert_eq!(
        tailnet_watch(&mut w, Reading::Up, true, 120.0, true, 600.0, 600.0).seen,
        Seen::Keep
    );
}

#[test]
fn turns_wifi_off_matches_fallback_check() {
    let mut c = template();
    let away = c.scenarios.iter().position(|s| s.id == AWAY_ID).unwrap();
    assert!(!turns_wifi_off(&c.scenarios[away]));
    assert!(turns_wifi_off(c.scenario("home").unwrap()));
    c.scenarios[away].actions = vec![wifi_action(false)];
    assert_eq!(
        validate(&c).unwrap_err(),
        "scenario \"away\" is the fallback and must not turn Wi-Fi off"
    );
}

#[test]
fn turns_wifi_on_one_ap_enough() {
    let c = template();
    assert!(turns_wifi_on(c.scenario(AWAY_ID).unwrap()));
    assert!(!turns_wifi_on(c.scenario("home").unwrap()));
    let mut s = c.scenario(AWAY_ID).unwrap().clone();
    s.actions[0].action.body = Some(j(json!({"ap_2g": true})));
    assert!(turns_wifi_on(&s));
    s.actions[0].action.body = Some(j(json!({"ap_5g": false, "ap_2g": true})));
    assert!(turns_wifi_on(&s) && turns_wifi_off(&s));
    s.actions.clear();
    assert!(!turns_wifi_on(&s));
}

#[test]
fn validate_tailnet_restore_secs() {
    let mut c = template();
    for (v, ok) in [
        (0, true),
        (600, true),
        (300, true),
        (299, false),
        (1, false),
    ] {
        c.params.tailnet_restore_secs = v;
        assert_eq!(validate(&c).is_ok(), ok, "{v}");
    }
}

#[cfg(feature = "serde")]
#[test]
fn tailnet_restore_secs_defaults_when_missing() {
    let p: Params = serde_json::from_value(json!({
        "scan_interval_home_secs": 60, "scan_interval_away_battery_secs": 300,
        "scan_interval_away_charging_secs": 60, "enter_hits": 2, "exit_misses": 2,
        "min_rssi_dbm": -70.0
    }))
    .unwrap();
    assert_eq!(p.tailnet_restore_secs, 600);
}

// ── the manual scenario (纯出国) ──────────────────────────────────────────────

#[test]
fn a_manual_scenario_is_abroad_but_never_detected() {
    let cfg = template();
    let m = cfg.scenario(ABROAD_DIRECT_ID).unwrap();
    assert!(is_manual(m) && is_abroad(m));
    assert!(validate(&cfg).is_ok());
    for mcc in [None, Some("460"), Some("440"), Some("310")] {
        assert_ne!(detect(&cfg, &[], mcc).as_deref(), Some(ABROAD_DIRECT_ID), "{mcc:?}");
    }
    // more than one is fine (only abroad and fallback are single)
    let mut two = cfg.clone();
    let mut again = m.clone();
    again.id = "other_manual".into();
    two.scenarios.push(again);
    assert!(validate(&two).is_ok());
}

#[test]
fn the_manual_pin_ends_only_on_a_known_home_mcc() {
    let cfg = template();
    assert!(manual_pin_ends(&cfg, ABROAD_DIRECT_ID, Some("460")));
    assert!(!manual_pin_ends(&cfg, ABROAD_DIRECT_ID, Some("440")));
    assert!(!manual_pin_ends(&cfg, ABROAD_DIRECT_ID, None), "no read is not a trip home");
    assert!(!manual_pin_ends(&cfg, "away", Some("460")), "only a manual one");
    assert!(!manual_pin_ends(&cfg, "gone", Some("460")));
    assert!(sim_abroad(&cfg, Some("440")));
    assert!(!sim_abroad(&cfg, Some("460")) && !sim_abroad(&cfg, None));
}

#[test]
fn leaving_a_manual_scenario_makes_the_abroad_only_restores_due() {
    let cfg = template();
    let abroad = cfg.scenario("abroad").unwrap();
    let pending = vec![chill_on_restore(1), chill_exit_restore(1)];
    assert!(due_restores(&pending, Some(abroad)).is_empty(), "abroad → abroad keeps them");
    assert_eq!(
        due_restores_ex(&pending, Some(abroad), true),
        vec![CHILL_ON_KEY.to_string(), CHILL_EXIT_KEY.to_string()],
        "CHILL on first, the exit last"
    );
}

#[test]
fn the_ai_gate_action_is_allowed_and_comes_back_through_the_status() {
    assert!(ALLOWED_PATHS.contains(&"/api/services/chill/ai-gate"));
    let a = chill_ai_gate_action("floor");
    let back = restore_action(&a, Json::from("strict")).unwrap();
    assert_eq!(back.action.body.as_ref().unwrap().get("mode"), Some(&Json::from("strict")));
    assert_eq!(back.verify_field.as_ref().unwrap().equals, Json::from("strict"));
    assert_eq!(restore_key(&a), restore_key(&chill_ai_gate_action("strict")), "one key whatever the mode");
}
