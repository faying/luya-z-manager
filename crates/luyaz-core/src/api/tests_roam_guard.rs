//! The roaming guard's rounds against a fake device: when nothing may happen, redial first,
//! the APN trial's order, success, "none worked" putting the settings back, a person stepping
//! in, a round cut short, the budget. (The loop and engine path a step takes on the device is
//! `ops/engine/tests/loop_exec.rs`.)

use super::*;
use std::sync::Mutex;

// Fake ICCID: these repos sync to a public mirror.
const CARD: &str = "89000000000000000001";

fn net(mcc: &str) -> NetId {
    NetId {
        iccid: CARD.into(),
        hplmn: "45501".into(),
        mcc: mcc.into(),
    }
}

fn state(manual: bool, sel: &str) -> ApnState {
    ApnState {
        manual,
        selected: (!sel.is_empty()).then(|| sel.to_string()),
    }
}

fn cand(apn: &str) -> Candidate {
    Candidate {
        apn: apn.into(),
        username: String::new(),
        from: From::Vendor,
        manual_id: None,
        auto_id: None,
    }
}

struct Dev {
    c: Conditions,
    id: NetId,
    writes: Option<u64>,
    unix: u64,
    address: Option<bool>,
    check: Option<bool>,
    redial_ready: bool,
    redial: Step,
    apn: ApnState,
    store: Store,
    apns: Vec<Candidate>,
    current: Option<(String, String)>,
    /// the APN that reaches the internet here
    good: Option<String>,
    refuse_switch: bool,
    put_back_ok: bool,
    /// during the n-th switch a person writes; `Some(sel)`: they also select this profile
    person: Option<(usize, Option<String>)>,
    switches: usize,
    /// manual id → APN, as `prepare` made them
    made: Vec<(String, String)>,
    log: Vec<String>,
    notices: Vec<(String, bool)>,
}

struct Fake(Mutex<Dev>);

impl Fake {
    fn new() -> Fake {
        Fake(Mutex::new(Dev {
            c: Conditions {
                enabled: false,
                finding_open: true,
                expected_outage: Some(false),
                registered: Some(true),
                sim_stable: true,
                change_pending: false,
                esim_busy: false,
                searching: false,
                apn_busy: false,
                human_recent: true,
            },
            id: net("310"),
            writes: Some(0),
            unix: 1_000_000,
            address: Some(false),
            check: Some(false),
            redial_ready: true,
            redial: Step::Done(Health::Broken),
            apn: state(false, "manu2"),
            store: Store::default(),
            apns: vec![
                cand("one.example"),
                cand("two.example"),
                cand("three.example"),
            ],
            current: Some(("dialled.example".into(), String::new())),
            good: None,
            refuse_switch: false,
            put_back_ok: true,
            person: None,
            switches: 0,
            made: Vec::new(),
            log: Vec::new(),
            notices: Vec::new(),
        }))
    }

    fn set(&self, f: impl FnOnce(&mut Dev)) {
        f(&mut self.0.lock().unwrap());
    }

    fn log(&self) -> Vec<String> {
        self.0.lock().unwrap().log.clone()
    }

    fn apn(&self) -> ApnState {
        self.0.lock().unwrap().apn.clone()
    }

    fn last_notice(&self) -> Option<(String, bool)> {
        self.0.lock().unwrap().notices.last().cloned()
    }
}

impl Host for Fake {
    type Hold = ();
    fn hold(&self) {}
    fn stamp(&self) -> Stamp {
        let unix = self.0.lock().unwrap().unix;
        Stamp {
            unix,
            boot_id: "b".into(),
            boot_ms: unix * 1000,
        }
    }
    async fn observe(&self) -> (Conditions, NetId) {
        let d = self.0.lock().unwrap();
        (d.c, d.id.clone())
    }
    fn user_writes(&self) -> Option<u64> {
        self.0.lock().unwrap().writes
    }
    async fn address(&self) -> Option<bool> {
        self.0.lock().unwrap().address
    }
    async fn check(&self) -> Option<bool> {
        let mut d = self.0.lock().unwrap();
        d.log.push("check".into());
        d.check
    }
    fn redial_ready(&self) -> bool {
        self.0.lock().unwrap().redial_ready
    }
    async fn redial(&self) -> Step {
        let mut d = self.0.lock().unwrap();
        d.log.push("redial".into());
        d.redial.clone()
    }
    async fn apn_state(&self) -> Option<ApnState> {
        Some(self.0.lock().unwrap().apn.clone())
    }
    fn store(&self) -> Store {
        self.0.lock().unwrap().store.clone()
    }
    async fn sources(&self, _: &NetId, _: &Store) -> (Vec<Candidate>, Option<(String, String)>) {
        let d = self.0.lock().unwrap();
        (d.apns.clone(), d.current.clone())
    }
    async fn prepare(&self, c: &Candidate) -> Result<(String, bool), String> {
        let mut d = self.0.lock().unwrap();
        if let Some(id) = &c.manual_id {
            return Ok((id.clone(), false));
        }
        let id = format!("manu{}", 10 + d.made.len());
        d.made.push((id.clone(), c.apn.clone()));
        d.log.push(format!("add {id} {}", c.apn));
        Ok((id, true))
    }
    async fn switch(&self, manual_id: &str) -> Step {
        let mut d = self.0.lock().unwrap();
        if d.refuse_switch {
            return Step::Refused("busy".into());
        }
        d.switches += 1;
        d.log.push(format!("switch {manual_id}"));
        d.apn = state(true, manual_id);
        if let Some((n, chosen)) = d.person.clone()
            && n == d.switches
        {
            // u64::MAX: a change the engine's count does not see
            d.writes = d.writes.map(|w| w.saturating_add(1));
            if let Some(sel) = chosen {
                d.apn = state(true, &sel);
            }
        }
        let apn = d
            .made
            .iter()
            .find(|(i, _)| i == manual_id)
            .map(|(_, a)| a.clone());
        Step::Done(if apn.is_some() && apn == d.good {
            Health::Works
        } else {
            Health::Broken
        })
    }
    async fn put_back(&self, original: &ApnState) -> bool {
        let mut d = self.0.lock().unwrap();
        d.log.push("put_back".into());
        if d.put_back_ok {
            d.apn = original.clone();
        }
        d.put_back_ok
    }
    async fn remove(&self, manual_id: &str) {
        self.0
            .lock()
            .unwrap()
            .log
            .push(format!("remove {manual_id}"));
    }
    fn remember(&self, key: &str, pick: NetPick) {
        self.0
            .lock()
            .unwrap()
            .log
            .push(format!("remember {key} {} {}", pick.manual_id, pick.apn));
    }
    fn recovered(&self) {
        self.0.lock().unwrap().log.push("recovered".into());
    }
    fn notice(&self, zh: String, _: String, sticky: bool) {
        self.0.lock().unwrap().notices.push((zh, sticky));
    }
    fn clear_notice(&self) {
        self.0.lock().unwrap().log.push("clear_notice".into());
    }
}

fn files(name: &str) -> Files {
    let d = std::env::temp_dir().join(format!("luyaz-roam-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Files {
        config: d.join("roam-guard.json"),
        state: d.join("roam-guard-state.json"),
        trial: d.join("roam-trial.json"),
    }
}

fn guard(name: &str) -> Guard {
    Guard::new(files(name))
}

type Change = fn(&mut Dev);

/// Nothing written to the device.
fn untouched(h: &Fake) -> bool {
    h.log().iter().all(|l| l == "check" || l == "clear_notice")
}

#[test]
fn the_switch_is_on_unless_saved_off_or_unreadable() {
    let f = files("config");
    assert!(f.enabled());
    f.set_enabled(false).unwrap();
    assert!(!f.enabled());
    f.set_enabled(true).unwrap();
    assert!(f.enabled());
    std::fs::write(&f.config, "{ not json").unwrap();
    assert!(!f.enabled());
    // the registration recovery's switch in the same file survives this one
    std::fs::write(&f.config, r#"{"auto": true, "reg": false}"#).unwrap();
    f.set_enabled(false).unwrap();
    let v: Value = serde_json::from_slice(&std::fs::read(&f.config).unwrap()).unwrap();
    assert_eq!(v, json!({"auto": false, "reg": false}));
}

#[tokio::test(flavor = "current_thread")]
async fn nothing_happens_while_something_forbids_it() {
    let cases: [(&str, Change, Block); 6] = [
        ("sim", |d| d.c.sim_stable = false, Block::SimChanging),
        (
            "pending",
            |d| d.c.change_pending = true,
            Block::ChangePending,
        ),
        ("esim", |d| d.c.esim_busy = true, Block::EsimBusy),
        // data off, roaming off while roaming, airplane, no SIM
        (
            "outage",
            |d| d.c.expected_outage = Some(true),
            Block::ExpectedOutage,
        ),
        ("person", |d| d.writes = Some(1), Block::HumanRecent),
        ("count", |d| d.writes = None, Block::HumanRecent),
    ];
    for (name, change, want) in cases {
        let h = Fake::new();
        h.set(change);
        assert_eq!(guard(name).tick(&h).await, Tick::Blocked(want), "{name}");
        assert!(untouched(&h), "{name}: {:?}", h.log());
    }
    let h = Fake::new();
    let mut g = guard("off");
    g.files.set_enabled(false).unwrap();
    assert_eq!(g.tick(&h).await, Tick::Blocked(Block::Off));
    assert!(untouched(&h));
}

#[tokio::test(flavor = "current_thread")]
async fn a_persons_write_keeps_it_quiet_for_ten_minutes_also_over_a_restart() {
    let h = Fake::new();
    let f = files("quiet");
    let mut g = Guard::new(f.clone());
    h.set(|d| d.writes = Some(1));
    assert_eq!(g.tick(&h).await, Tick::Blocked(Block::HumanRecent));
    // a restarted core: the count starts at 0 again, the time is on disk
    h.set(|d| {
        d.writes = Some(0);
        d.unix += rg::HUMAN_QUIET_S - 1;
    });
    let mut g = Guard::new(f);
    assert_eq!(g.tick(&h).await, Tick::Blocked(Block::HumanRecent));
    assert!(untouched(&h));
    h.set(|d| d.unix += 1);
    assert_eq!(g.tick(&h).await, Tick::GaveUp(3));
}

#[tokio::test(flavor = "current_thread")]
async fn a_redial_that_works_ends_the_round() {
    let h = Fake::new();
    h.set(|d| d.redial = Step::Done(Health::Works));
    let mut g = guard("redial");
    assert_eq!(g.tick(&h).await, Tick::Redialled);
    assert_eq!(h.log(), ["redial", "recovered"]);
    assert_eq!(h.last_notice(), Some(("过境后已自动重拨".into(), false)));
    // success frees the budget at once
    assert_eq!(g.tick(&h).await, Tick::Redialled);
}

#[tokio::test(flavor = "current_thread")]
async fn a_redial_that_works_on_one_of_our_apns_remembers_it_here() {
    let h = Fake::new();
    h.set(|d| {
        d.redial = Step::Done(Health::Works);
        d.apn = state(true, "manu3");
        d.store.picks.insert(
            CARD.into(),
            ap::Pick {
                manual_id: "manu3".into(),
                apn: "card.example".into(),
            },
        );
    });
    assert_eq!(guard("redial-ours").tick(&h).await, Tick::Redialled);
    assert_eq!(
        h.log(),
        [
            "redial",
            &format!("remember {CARD}|45501|310 manu3 card.example"),
            "recovered"
        ]
    );
    // the owner's own manual APN is not remembered
    let h = Fake::new();
    h.set(|d| {
        d.redial = Step::Done(Health::Works);
        d.apn = state(true, "manu4");
    });
    assert_eq!(guard("redial-own").tick(&h).await, Tick::Redialled);
    assert_eq!(h.log(), ["redial", "recovered"]);
}

#[tokio::test(flavor = "current_thread")]
async fn a_change_the_count_does_not_see_also_stops_the_round() {
    // the stock web page: the profile moves, no write is counted
    let h = Fake::new();
    h.set(|d| {
        d.good = Some("one.example".into());
        d.person = Some((1, Some("manu3".into())));
        // the count stays as it is
        d.writes = Some(u64::MAX);
    });
    let f = files("stock");
    let mut g = Guard::new(f);
    // seen once, long ago
    g.writes_seen = u64::MAX;
    h.set(|d| d.unix += rg::HUMAN_QUIET_S);
    assert_eq!(g.tick(&h).await, Tick::Aborted(Block::ApnBusy));
    assert_eq!(h.apn(), state(true, "manu3"), "left as chosen");
}

#[tokio::test(flavor = "current_thread")]
async fn an_unclear_or_refused_redial_tries_no_apn() {
    let h = Fake::new();
    h.set(|d| d.redial = Step::Done(Health::Unknown));
    let mut g = guard("unclear");
    assert_eq!(g.tick(&h).await, Tick::Unclear);
    assert_eq!(g.tick(&h).await, Tick::Over(Over::Cooldown), "it counted");
    assert_eq!(h.log(), ["redial"]);
    let h = Fake::new();
    h.set(|d| d.redial = Step::Refused("busy".into()));
    let mut g = guard("refused");
    assert_eq!(g.tick(&h).await, Tick::Refused("busy".into()));
    assert_eq!(
        g.tick(&h).await,
        Tick::Refused("busy".into()),
        "nothing written, not counted"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_first_apn_that_works_is_kept_and_remembered_for_this_network() {
    let h = Fake::new();
    h.set(|d| {
        d.apns = vec![
            cand("ctiot"),
            cand("one.example"),
            cand("two.example"),
            cand("three.example"),
        ];
        d.good = Some("two.example".into());
    });
    let mut g = guard("works");
    assert_eq!(g.tick(&h).await, Tick::Switched("two.example".into()));
    assert_eq!(
        h.log(),
        [
            "redial",
            "add manu10 one.example",
            "switch manu10",
            "add manu11 two.example",
            "switch manu11",
            &format!("remember {CARD}|45501|310 manu11 two.example"),
            "remove manu10",
            "recovered",
        ]
    );
    assert_eq!(h.apn(), state(true, "manu11"));
    assert_eq!(g.files.marker(), None);
    assert_eq!(
        h.last_notice(),
        Some((
            "已改用 APN two.example（卡…0001 在 310 记住了）".into(),
            false
        ))
    );
    assert!(g.files.read_state().budget.rounds.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn when_none_works_the_settings_go_back_and_it_stops_there() {
    let h = Fake::new();
    let mut g = guard("none");
    assert_eq!(g.tick(&h).await, Tick::GaveUp(3));
    assert_eq!(
        h.apn(),
        state(false, "manu2"),
        "mode and selection as before"
    );
    let log = h.log();
    let back = log.iter().position(|l| l == "put_back").unwrap();
    assert_eq!(
        &log[back + 1..],
        ["remove manu10", "remove manu11", "remove manu12"]
    );
    assert!(
        !log.iter()
            .any(|l| l.starts_with("remember") || l == "recovered")
    );
    assert_eq!(g.files.marker(), None);
    assert_eq!(
        h.last_notice(),
        Some(("这里的网络连不上：已重拨、已试 3 个 APN".into(), true))
    );
    // no loop: half an hour, three a day, and a new network starts at once
    assert_eq!(g.tick(&h).await, Tick::Over(Over::Cooldown));
    for _ in 0..2 {
        h.set(|d| d.unix += rg::COOLDOWN_S);
        assert_eq!(g.tick(&h).await, Tick::GaveUp(3));
    }
    h.set(|d| d.unix += rg::COOLDOWN_S);
    assert_eq!(g.tick(&h).await, Tick::Over(Over::DailyLimit));
    h.set(|d| d.id = net("302"));
    assert_eq!(g.tick(&h).await, Tick::GaveUp(3));
}

#[tokio::test(flavor = "current_thread")]
async fn the_owners_own_manual_apn_is_left_alone() {
    let h = Fake::new();
    h.set(|d| d.apn = state(true, "manu3"));
    let mut g = guard("own");
    assert_eq!(g.tick(&h).await, Tick::OwnApn);
    assert_eq!(h.log(), ["redial"], "the redial is still tried");
    assert!(!h.last_notice().unwrap().1);
    // one the guard (or "use for this SIM") put there is ours
    let h = Fake::new();
    h.set(|d| {
        d.apn = state(true, "manu3");
        d.store.picks.insert(
            CARD.into(),
            ap::Pick {
                manual_id: "manu3".into(),
                apn: "dialled.example".into(),
            },
        );
    });
    assert_eq!(guard("ours").tick(&h).await, Tick::GaveUp(3));
    assert_eq!(h.apn(), state(true, "manu3"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_person_stepping_in_stops_the_round_and_their_choice_stays() {
    // they pick another profile while the second candidate runs
    let h = Fake::new();
    h.set(|d| d.person = Some((2, Some("manu3".into()))));
    let mut g = guard("theirs");
    assert_eq!(g.tick(&h).await, Tick::Aborted(Block::HumanRecent));
    assert_eq!(h.apn(), state(true, "manu3"));
    assert!(
        !h.log()
            .iter()
            .any(|l| l == "put_back" || l == "switch manu12")
    );
    assert_eq!(g.files.marker(), None);
    // they changed something else: ours is still dialled, so it goes back
    let h = Fake::new();
    h.set(|d| d.person = Some((1, None)));
    assert_eq!(
        guard("other").tick(&h).await,
        Tick::Aborted(Block::HumanRecent)
    );
    assert_eq!(h.apn(), state(false, "manu2"));
    // even a candidate that works is not claimed once a person stepped in
    let h = Fake::new();
    h.set(|d| {
        d.good = Some("one.example".into());
        d.person = Some((1, Some("manu3".into())));
    });
    assert_eq!(
        guard("claimed").tick(&h).await,
        Tick::Aborted(Block::HumanRecent)
    );
    assert!(!h.log().iter().any(|l| l.starts_with("remember")));
}

#[tokio::test(flavor = "current_thread")]
async fn a_new_country_mid_round_stops_it_and_puts_the_settings_back() {
    struct Moving(Fake);
    impl Host for Moving {
        type Hold = ();
        fn hold(&self) {}
        fn stamp(&self) -> Stamp {
            self.0.stamp()
        }
        async fn observe(&self) -> (Conditions, NetId) {
            let (c, id) = self.0.observe().await;
            let moved = self.0.0.lock().unwrap().switches > 0;
            (c, if moved { net("302") } else { id })
        }
        fn user_writes(&self) -> Option<u64> {
            self.0.user_writes()
        }
        async fn address(&self) -> Option<bool> {
            self.0.address().await
        }
        async fn check(&self) -> Option<bool> {
            self.0.check().await
        }
        fn redial_ready(&self) -> bool {
            self.0.redial_ready()
        }
        async fn redial(&self) -> Step {
            self.0.redial().await
        }
        async fn apn_state(&self) -> Option<ApnState> {
            self.0.apn_state().await
        }
        fn store(&self) -> Store {
            self.0.store()
        }
        async fn sources(
            &self,
            i: &NetId,
            s: &Store,
        ) -> (Vec<Candidate>, Option<(String, String)>) {
            self.0.sources(i, s).await
        }
        async fn prepare(&self, c: &Candidate) -> Result<(String, bool), String> {
            self.0.prepare(c).await
        }
        async fn switch(&self, id: &str) -> Step {
            self.0.switch(id).await
        }
        async fn put_back(&self, o: &ApnState) -> bool {
            self.0.put_back(o).await
        }
        async fn remove(&self, id: &str) {
            self.0.remove(id).await
        }
        fn remember(&self, k: &str, p: NetPick) {
            self.0.remember(k, p)
        }
        fn recovered(&self) {
            self.0.recovered()
        }
        fn notice(&self, z: String, e: String, s: bool) {
            self.0.notice(z, e, s)
        }
        fn clear_notice(&self) {
            self.0.clear_notice()
        }
    }
    let h = Moving(Fake::new());
    assert_eq!(
        guard("moving").tick(&h).await,
        Tick::Aborted(Block::ChangePending)
    );
    assert_eq!(h.0.apn(), state(false, "manu2"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_round_cut_short_is_put_back_first() {
    let h = Fake::new();
    h.set(|d| {
        d.apn = state(true, "manu10");
        d.put_back_ok = false;
        // the finding is gone by now: the settings still go back
        d.c.finding_open = false;
    });
    let f = files("cut");
    assert!(f.save_marker(&Marker {
        original: state(false, "manu2"),
        touched: vec!["manu10".into()],
        added: vec!["manu10".into()],
    }));
    let mut g = Guard::new(f);
    assert_eq!(g.tick(&h).await, Tick::Restoring);
    assert!(g.files.marker().is_some(), "kept until it is done");
    h.set(|d| d.put_back_ok = true);
    assert_eq!(g.tick(&h).await, Tick::Blocked(Block::NoFinding));
    assert_eq!(h.apn(), state(false, "manu2"));
    assert_eq!(g.files.marker(), None);
    assert!(h.log().contains(&"remove manu10".to_string()));
}

#[tokio::test(flavor = "current_thread")]
async fn with_an_address_only_a_failed_bound_check_starts_it() {
    let h = Fake::new();
    h.set(|d| {
        d.address = Some(true);
        d.redial_ready = false;
        d.check = Some(true);
    });
    let mut g = guard("check");
    assert_eq!(g.tick(&h).await, Tick::Idle);
    // not again for a while on the same network
    h.set(|d| d.check = Some(false));
    assert_eq!(g.tick(&h).await, Tick::Idle);
    assert_eq!(h.log(), ["check"]);
    h.set(|d| {
        d.unix += CHECK_EVERY_S;
        d.check = None;
    });
    assert_eq!(g.tick(&h).await, Tick::Idle, "can't tell: nothing");
    h.set(|d| {
        d.unix += CHECK_EVERY_S;
        d.check = Some(false);
    });
    assert_eq!(g.tick(&h).await, Tick::GaveUp(3));
    assert!(!h.log().contains(&"redial".to_string()));
    assert_eq!(
        h.last_notice(),
        Some(("这里的网络连不上：已试 3 个 APN".into(), true))
    );
    // no address and no proposal yet: wait
    let h = Fake::new();
    h.set(|d| d.redial_ready = false);
    assert_eq!(guard("wait").tick(&h).await, Tick::Idle);
    assert!(untouched(&h));
}

#[tokio::test(flavor = "current_thread")]
async fn without_a_saved_budget_or_a_switch_nothing_counts() {
    let h = Fake::new();
    let mut f = files("unsaved");
    f.state = "/nonexistent-dir/state.json".into();
    // the directory is made on write: a file where the directory should be stops it
    let blocker = f.config.with_file_name("blocker");
    std::fs::write(&blocker, "x").unwrap();
    f.state = blocker.join("state.json");
    assert!(matches!(Guard::new(f).tick(&h).await, Tick::Refused(_)));
    assert!(untouched(&h));
    let h = Fake::new();
    h.set(|d| {
        d.address = Some(true);
        d.redial_ready = false;
        d.refuse_switch = true;
    });
    let mut g = guard("noswitch");
    assert!(matches!(g.tick(&h).await, Tick::Refused(_)));
    assert!(g.files.read_state().budget.rounds.is_empty());
    assert_eq!(h.apn(), state(false, "manu2"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_pinned_notice_goes_once_the_finding_is_gone() {
    let h = Fake::new();
    h.set(|d| d.c.finding_open = false);
    assert_eq!(
        guard("clear").tick(&h).await,
        Tick::Blocked(Block::NoFinding)
    );
    assert_eq!(h.log(), ["clear_notice"]);
}

#[test]
fn candidates_come_remembered_network_then_vendor() {
    let id = net("334");
    let mut store = Store::default();
    let np = |m: &str, a: &str, at| NetPick {
        manual_id: m.into(),
        apn: a.into(),
        at,
    };
    store
        .by_net
        .insert(format!("{CARD}|45501|310"), np("manu5", "us.example", 10));
    store
        .by_net
        .insert(format!("{CARD}|45501|302"), np("manu6", "ca.example", 20));
    store
        .by_net
        .insert(format!("{CARD}|45501|334"), np("manu7", "mx.example", 5));
    store.picks.insert(
        CARD.into(),
        ap::Pick {
            manual_id: "manu9".into(),
            apn: "card.example".into(),
        },
    );
    // manu6 is gone from the manual list, manu9 is another APN now
    let manual = json!({"apnListArray": [
        {"profileId": "manu7", "wanapn": "mx.example", "username": "u"},
        {"profileId": "manu5", "wanapn": "us.example"},
        {"profileId": "manu9", "wanapn": "changed.example"}]});
    let auto = json!({"apnListArray": [
        {"profileId": "auto1", "wanapn": "ctiot"},
        {"profileId": "auto2", "wanapn": "net.example"},
        {"profileId": "auto3", "wanapn": "vendor.example"}]});
    let all = gather(&store, &id, Some("net.example".into()), &auto, &manual);
    let got = rg::candidates(all.clone(), None);
    let apns: Vec<&str> = got.iter().map(|c| c.apn.as_str()).collect();
    assert_eq!(
        apns,
        ["mx.example", "ca.example", "us.example", "card.example"]
    );
    assert_eq!(got[0].manual_id.as_deref(), Some("manu7"));
    assert_eq!(got[0].username, "u");
    assert_eq!(got[1].manual_id, None, "looked up again by name");
    assert_eq!(got[3].manual_id, None);
    // with nothing remembered: the network's, then the firmware's, no IoT, no repeat
    let got = rg::candidates(
        gather(
            &Store::default(),
            &id,
            Some("net.example".into()),
            &auto,
            &manual,
        ),
        None,
    );
    let apns: Vec<(&str, From)> = got.iter().map(|c| (c.apn.as_str(), c.from)).collect();
    assert_eq!(
        apns,
        [
            ("net.example", From::Network),
            ("vendor.example", From::Vendor)
        ]
    );
}
