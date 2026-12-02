use super::*;

fn ok() -> Conditions {
    Conditions {
        enabled: true,
        finding_open: true,
        expected_outage: Some(false),
        registered: Some(true),
        sim_stable: true,
        change_pending: false,
        esim_busy: false,
        searching: false,
        apn_busy: false,
        human_recent: false,
    }
}

type Change = fn(&mut Conditions);

#[test]
fn every_condition_blocks_a_round() {
    assert_eq!(blocked(&ok()), None);
    let cases: [(Change, Block); 12] = [
        (|c| c.enabled = false, Block::Off),
        (|c| c.finding_open = false, Block::NoFinding),
        // data off, airplane, no SIM, roaming switched off
        (|c| c.expected_outage = Some(true), Block::ExpectedOutage),
        (|c| c.expected_outage = None, Block::OutageUnknown),
        (|c| c.registered = Some(false), Block::NotRegistered),
        (|c| c.registered = None, Block::NotRegistered),
        (|c| c.sim_stable = false, Block::SimChanging),
        (|c| c.change_pending = true, Block::ChangePending),
        (|c| c.esim_busy = true, Block::EsimBusy),
        (|c| c.searching = true, Block::Searching),
        (|c| c.apn_busy = true, Block::ApnBusy),
        (|c| c.human_recent = true, Block::HumanRecent),
    ];
    for (change, want) in cases {
        let mut c = ok();
        change(&mut c);
        assert_eq!(blocked(&c), Some(want));
    }
}

#[test]
fn a_running_round_is_not_stopped_by_its_own_effects() {
    let c = Conditions {
        finding_open: false,
        registered: Some(false),
        expected_outage: None,
        ..ok()
    };
    assert_eq!(abort(&c), None);
    let c = Conditions {
        human_recent: true,
        ..ok()
    };
    assert_eq!(abort(&c), Some(Block::HumanRecent));
}

fn at(unix: u64, boot: &str, ms: u64) -> Stamp {
    Stamp {
        unix,
        boot_id: boot.into(),
        boot_ms: ms,
    }
}

#[test]
fn one_round_per_half_hour_and_three_a_day_per_network() {
    let mut b = Budget::default();
    let t = |s: u64| at(1_000_000 + s, "b", 1000 + s * 1000);
    assert_eq!(b.check("k", &t(0)), Ok(()));
    b.start("k", &t(0));
    assert_eq!(b.check("k", &t(COOLDOWN_S - 1)), Err(Over::Cooldown));
    // another network (a new country) may start at once
    assert_eq!(b.check("other", &t(1)), Ok(()));
    assert_eq!(b.check("k", &t(COOLDOWN_S)), Ok(()));
    b.start("k", &t(COOLDOWN_S));
    b.start("k", &t(2 * COOLDOWN_S));
    assert_eq!(b.check("k", &t(10 * COOLDOWN_S)), Err(Over::DailyLimit));
    // the first one leaves the day
    assert_eq!(b.check("k", &t(24 * 3600)), Ok(()));
}

#[test]
fn success_and_a_round_that_wrote_nothing_free_the_budget() {
    let mut b = Budget::default();
    let t = at(1_000_000, "b", 1000);
    b.start("k", &t);
    b.refund("k");
    assert_eq!(b.check("k", &t), Ok(()));
    for _ in 0..3 {
        b.start("k", &t);
    }
    b.start("other", &t);
    b.clear("k");
    assert_eq!(b.check("k", &t), Ok(()));
    assert_eq!(b.rounds.len(), 1, "the other network's round stays");
}

#[test]
fn the_boot_clock_counts_within_a_boot_and_a_clock_going_back_is_recent() {
    // the time zone moved the device clock 8 h back: the boot clock still says 100 s
    let was = at(1_000_000, "b", 1_000);
    assert_eq!(was.age(&at(1_000_000 - 8 * 3600, "b", 101_000)), 100);
    // forward by a day, same boot: still 100 s
    assert_eq!(was.age(&at(1_000_000 + 86_400, "b", 101_000)), 100);
    // another boot: the device clock, never negative
    assert_eq!(was.age(&at(1_000_500, "c", 5_000)), 500);
    assert_eq!(was.age(&at(900_000, "c", 5_000)), 0);
}

#[test]
fn health_and_the_first_step() {
    assert_eq!(health(Some(false), Some(true)), Health::Broken);
    assert_eq!(health(Some(true), Some(true)), Health::Works);
    assert_eq!(health(Some(true), Some(false)), Health::Broken);
    assert_eq!(health(Some(true), None), Health::Unknown);
    assert_eq!(health(None, Some(false)), Health::Unknown);
    assert_eq!(first(Some(false), true), First::Redial);
    assert_eq!(first(Some(false), false), First::Wait);
    assert_eq!(first(Some(true), false), First::Check);
    assert_eq!(first(None, true), First::Wait);
}

fn c(apn: &str, from: From) -> Candidate {
    Candidate {
        apn: apn.into(),
        username: String::new(),
        from,
        manual_id: None,
        auto_id: None,
    }
}

#[test]
fn candidates_keep_their_order_without_repeats_iot_or_the_one_in_use() {
    let got = candidates(
        [
            c("mem.apn", From::Remembered),
            c("MEM.APN", From::Network),
            c("", From::Network),
            c("ctiot", From::Vendor),
            c("current", From::Vendor),
            c("net.apn", From::Network),
            c("v1", From::Vendor),
            c("v2", From::Vendor),
            c("v3", From::Vendor),
        ],
        Some(("Current", "")),
    );
    let names: Vec<&str> = got.iter().map(|c| c.apn.as_str()).collect();
    assert_eq!(names, ["mem.apn", "net.apn", "v1", "v2"]);
    assert_eq!(got.len(), MAX_CANDIDATES);
    assert_eq!(got[0].from, From::Remembered);
    // the same name with another user name is another profile
    let mut with_user = c("v1", From::Vendor);
    with_user.username = "u".into();
    assert_eq!(
        candidates([c("v1", From::Vendor), with_user], None).len(),
        2
    );
}

#[test]
fn bearer_apn_from_the_modem() {
    let answer = "AT+CGCONTRDP\r\n+CGCONTRDP: 1,5,\"ctm-mobile.mnc001.mcc455.gprs\",\"10.1.2.3.255.255.255.0\"\r\n+CGCONTRDP: 2,6,\"ims\",\"\"\r\nOK\r\n";
    assert_eq!(bearer_apn(answer, 1).as_deref(), Some("ctm-mobile"));
    assert_eq!(bearer_apn(answer, 2), None, "IMS");
    assert_eq!(bearer_apn(answer, 3), None);
    assert_eq!(
        bearer_apn("+CGCONTRDP: 1,5,fast.t-mobile.com,x", 1).as_deref(),
        Some("fast.t-mobile.com")
    );
    for bad in [
        "",
        "ERROR",
        "+CGCONTRDP: 1,5,\"\"",
        "+CGCONTRDP: 1,5,\"a b\"",
        "+CGCONTRDP: 1",
    ] {
        assert_eq!(bearer_apn(bad, 1), None, "{bad}");
    }
}

fn state(manual: bool, sel: &str) -> ApnState {
    ApnState {
        manual,
        selected: (!sel.is_empty()).then(|| sel.to_string()),
    }
}

#[test]
fn the_settings_go_back_unless_someone_else_moved_them() {
    let original = state(false, "manu2");
    let touched = vec!["manu8".to_string(), "manu9".to_string()];
    assert!(!restore(&original, &original, &touched, false));
    assert!(
        !restore(&state(true, "manu9"), &original, &[], false),
        "nothing was switched"
    );
    // our own failed round: whatever it left, back it goes
    assert!(restore(&state(true, "manu9"), &original, &touched, false));
    assert!(restore(&state(false, "manu9"), &original, &touched, false));
    // a person (or a restart in between): only while our candidate is still dialled
    assert!(restore(&state(true, "manu9"), &original, &touched, true));
    assert!(restore(&state(true, "manu8"), &original, &touched, true));
    assert!(
        !restore(&state(true, "manu3"), &original, &touched, true),
        "they chose another"
    );
    assert!(
        !restore(&state(false, "manu9"), &original, &touched, true),
        "they chose automatic"
    );
}
