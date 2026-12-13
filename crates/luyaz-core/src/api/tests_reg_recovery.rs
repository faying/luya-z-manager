//! The registration recovery's rounds against a fake modem: every way out of a try ends with the
//! selection automatic and the owner's preference back (or the owner told), the gates, the
//! budget, the switch, and a restart in the middle.

use super::*;
use luyaz_policy::reg_recovery::Reject;
use std::sync::Mutex;

const BASE: u64 = 1_000_000;
const IDENT: &str = "89000000000000000001|45501";
const BOOT: &str = "b1";
/// the owner's preference, and what a manual COPS leaves behind
const ORIG: &str = "WL_AND_5G";
const LEFT: &str = "TCHGWL_5G";

#[derive(Clone, Copy)]
enum Cops {
    /// OK; registers on the network asked for (or not)
    Accept(bool),
    Reject,
    Unanswered,
    Fail,
}

type Event = (u64, fn(&mut Dev));

struct Dev {
    mono: u64,
    pref: String,
    manual: bool,
    serving: String,
    sample: Sample,
    in_call: bool,
    esim_busy: bool,
    apn_busy: bool,
    searching: bool,
    /// no SIM / airplane / data off / roaming off (None = unreadable)
    outage: Option<bool>,
    identity: String,
    /// the last operator search's PLMNs
    seen: Vec<String>,
    writes: Option<u64>,
    cops: Cops,
    at_auto_fails: bool,
    /// when the selection reads automatic again
    auto_at: Option<u64>,
    /// the stock selection drops writes
    stale: bool,
    select_unreadable: bool,
    /// nwinfo shows a manual COPS's change this many seconds late (None = at once)
    lag: Option<u64>,
    /// (at mono, what happens)
    events: Vec<Event>,
    log: Vec<String>,
    notices: Vec<(String, bool)>,
}

struct Fake(Mutex<Dev>);

impl Fake {
    fn new() -> Fake {
        Fake(Mutex::new(Dev {
            mono: 10_000,
            pref: ORIG.into(),
            manual: false,
            serving: "46011".into(),
            sample: Sample::Weak,
            in_call: false,
            esim_busy: false,
            apn_busy: false,
            searching: false,
            outage: Some(false),
            identity: IDENT.into(),
            seen: Vec::new(),
            writes: Some(0),
            cops: Cops::Accept(true),
            at_auto_fails: false,
            auto_at: None,
            stale: false,
            select_unreadable: false,
            lag: None,
            events: Vec::new(),
            log: Vec::new(),
            notices: Vec::new(),
        }))
    }

    fn set(&self, f: impl FnOnce(&mut Dev)) {
        f(&mut self.0.lock().unwrap());
    }

    fn get<T>(&self, f: impl FnOnce(&Dev) -> T) -> T {
        f(&self.0.lock().unwrap())
    }

    fn advance(&self, secs: u64) {
        let mut d = self.0.lock().unwrap();
        d.mono += secs;
        d.settle();
    }

    fn count(&self, what: &str) -> usize {
        self.get(|d| d.log.iter().filter(|l| l.starts_with(what)).count())
    }
}

impl Dev {
    /// time passes: the events due, the selection coming back to automatic
    fn settle(&mut self) {
        let now = self.mono;
        let due: Vec<_> = self.events.iter().filter(|e| e.0 <= now).copied().collect();
        self.events.retain(|e| e.0 > now);
        for (_, f) in due {
            f(self);
        }
        if self.auto_at.is_some_and(|t| now >= t) {
            self.auto_at = None;
            self.manual = false;
        }
    }
}

impl Host for Fake {
    type Hold = ();
    fn hold(&self) {}
    fn unix(&self) -> u64 {
        BASE + self.0.lock().unwrap().mono - 10_000
    }
    fn mono(&self) -> u64 {
        self.0.lock().unwrap().mono
    }
    async fn observe(&self) -> Obs {
        let d = self.0.lock().unwrap();
        Obs {
            identity: d.identity.clone(),
            boot: BOOT.into(),
            sample: Some(d.sample),
            serving: Some(d.serving.clone()),
            pref: Some(d.pref.clone()),
            manual: Some(d.manual),
            in_call: d.in_call,
            esim_busy: d.esim_busy,
            apn_busy: d.apn_busy,
            searching: d.searching,
            expected_outage: d.outage,
        }
    }
    fn user_writes(&self) -> Option<u64> {
        self.0.lock().unwrap().writes
    }
    fn seen(&self) -> Vec<String> {
        self.0.lock().unwrap().seen.clone()
    }
    async fn select(&self) -> Option<Sel> {
        let d = self.0.lock().unwrap();
        (!d.select_unreadable).then(|| Sel {
            pref: d.pref.clone(),
            manual: d.manual,
        })
    }
    async fn cops_manual(&self, cmd: &str) -> Sent {
        let mut d = self.0.lock().unwrap();
        d.log.push(format!("cops1 {cmd}"));
        // a refused manual COPS still leaves the modem on manual with the wider preference (u60g
        // 12-06); nwinfo may show it late
        // shown late, a COPS=0 sent meanwhile still brings automatic back (auto_at kept)
        let left = |d: &mut Dev| {
            d.manual = true;
            d.pref = LEFT.into();
        };
        match d.cops {
            Cops::Fail => Sent::Failed("AT port busy".into()),
            Cops::Reject => {
                match d.lag {
                    Some(l) => {
                        let at = d.mono + l;
                        d.events.push((at, left));
                    }
                    None => left(&mut d),
                }
                Sent::Rejected("+CME ERROR: no network service".into())
            }
            Cops::Unanswered => Sent::Unanswered,
            Cops::Accept(registers) => {
                d.manual = true;
                d.auto_at = None;
                d.pref = if cmd.ends_with(",7") {
                    "Only_LTE"
                } else {
                    LEFT
                }
                .into();
                if registers {
                    d.serving = cmd.split('"').nth(1).unwrap().to_string();
                    // registered: restricted service is over
                    if d.sample == Sample::None {
                        d.sample = Sample::Good;
                    }
                }
                Sent::Accepted
            }
        }
    }
    async fn cops_auto(&self) -> Result<(), String> {
        let mut d = self.0.lock().unwrap();
        d.log.push("cops0".into());
        if d.in_call {
            return Err("AT port busy: in a voice call".into());
        }
        if d.at_auto_fails {
            return Err("AT+COPS=0: the AT port is still stuck on an earlier command".into());
        }
        // 12-09 u60g: COPS=0 while the selection is already automatic widens the preference
        if !d.manual {
            d.pref = LEFT.into();
        }
        d.auto_at = Some(d.mono + 30);
        Ok(())
    }
    async fn write_pref(&self, pref: &str) -> Result<(), String> {
        let mut d = self.0.lock().unwrap();
        d.log.push(format!("pref {pref}"));
        if !d.stale {
            d.pref = pref.into();
        }
        Ok(())
    }
    async fn sleep(&self, secs: u64) {
        self.advance(secs);
    }
    fn notice(&self, zh: String, _en: String, sticky: bool) {
        self.0.lock().unwrap().notices.push((zh, sticky));
    }
    fn clear_notice(&self) {
        self.0.lock().unwrap().log.push("clear_notice".into());
    }
}

fn files(name: &str) -> Files {
    let d = std::env::temp_dir().join(format!("luyaz-reg-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Files {
        config: d.join("roam-guard.json"),
        rejects: d.join("reg-rejects.json"),
        trial: d.join("reg-trial.json"),
        restore: d.join("reg-restore.json"),
    }
}

/// A ledger with one network worth a try: refused with #15 an hour ago, this boot.
fn seed(f: &Files, plmn: &str) {
    seed_at(f, plmn, BASE - 3600);
}

fn seed_at(f: &Files, plmn: &str, last: u64) {
    seed_full(f, plmn, last, 15);
}

/// One refusal an hour ago with this cause (#27 makes the round carry AcT 7).
fn seed_cause(f: &Files, plmn: &str, cause: u16) {
    seed_full(f, plmn, BASE - 3600, cause);
}

fn seed_full(f: &Files, plmn: &str, last: u64, cause: u16) {
    reg_rejects::update(&f.rejects, |s| {
        s.ledger.record(
            IDENT,
            BOOT,
            last,
            &Reject {
                radio: 8,
                domain: 2,
                cause,
                plmn: plmn.into(),
            },
        );
    })
    .unwrap();
}

fn rig(name: &str) -> (Guard, Fake, Files) {
    let f = files(name);
    seed(&f, "46000");
    (Guard::new(f.clone()), Fake::new(), f)
}

/// The first look sees the weak signal; then it lasts as long as a try needs.
async fn weak_long_enough(g: &mut Guard, h: &Fake) {
    assert_eq!(g.tick(h).await, Tick::Fine);
    h.advance(rr::WEAK_HOLD_S);
}

/// Everything back as the owner had it.
fn restored(h: &Fake, f: &Files) {
    h.get(|d| {
        assert!(!d.manual, "selection still manual");
        assert_eq!(d.pref, ORIG, "preference not back");
    });
    assert_eq!(f.marker(), None, "marker still there");
}

fn last_try(f: &Files) -> LastTry {
    reg_rejects::read(&f.rejects).last_try.unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn a_registered_try_goes_back_to_automatic_and_the_owners_mode() {
    let (mut g, h, f) = rig("ok");
    weak_long_enough(&mut g, &h).await;
    let t = g.tick(&h).await;
    assert_eq!(t, Tick::Tried(Result_::Registered, Pass::Done));
    restored(&h, &f);
    assert_eq!(h.count("cops1 AT+COPS=1,2,\"46000\""), 1);
    assert_eq!(h.count("cops0"), 1);
    assert_eq!(h.count("pref WL_AND_5G"), 1);
    let l = last_try(&f);
    assert_eq!(
        (l.plmn.as_str(), l.result.as_str(), l.restored),
        ("46000", "registered", true)
    );
    // a success still counts against the budget
    assert_eq!(reg_rejects::read(&f.rejects).tried.len(), 1);
    assert!(!h.get(|d| d.notices[0].1));
}

#[tokio::test(flavor = "current_thread")]
async fn a_refused_try_is_put_back_and_counted() {
    let (mut g, h, f) = rig("refused");
    h.set(|d| d.cops = Cops::Reject);
    weak_long_enough(&mut g, &h).await;
    assert_eq!(g.tick(&h).await, Tick::Tried(Result_::Rejected, Pass::Done));
    restored(&h, &f);
    assert_eq!(last_try(&f).result, "rejected");
    assert_eq!(reg_rejects::read(&f.rejects).tried.len(), 1);
    assert_eq!(h.count("pref WL_AND_5G"), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn a_refusal_the_stock_side_shows_late_is_still_put_back() {
    let (mut g, h, f) = rig("late");
    h.set(|d| {
        d.cops = Cops::Reject;
        d.lag = Some(10);
    });
    weak_long_enough(&mut g, &h).await;
    assert_eq!(g.tick(&h).await, Tick::Tried(Result_::Rejected, Pass::Done));
    restored(&h, &f);
    // COPS=0 went out although the selection still read automatic
    assert_eq!(h.count("cops0"), 1);
    assert_eq!(h.count("pref WL_AND_5G"), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn no_registration_in_time_is_put_back() {
    let (mut g, h, f) = rig("timeout");
    h.set(|d| d.cops = Cops::Accept(false));
    weak_long_enough(&mut g, &h).await;
    let before = h.mono();
    assert_eq!(g.tick(&h).await, Tick::Tried(Result_::Timeout, Pass::Done));
    assert!(h.mono() - before >= REGISTER_WAIT_S);
    restored(&h, &f);
    // an unanswered command that never registers ends the same way
    let (mut g, h, f) = rig("unanswered");
    h.set(|d| d.cops = Cops::Unanswered);
    weak_long_enough(&mut g, &h).await;
    assert_eq!(g.tick(&h).await, Tick::Tried(Result_::Timeout, Pass::Done));
    restored(&h, &f);
}

#[tokio::test(flavor = "current_thread")]
async fn a_command_that_may_not_have_been_sent_still_gets_cops0() {
    let (mut g, h, f) = rig("failed");
    h.set(|d| d.cops = Cops::Fail);
    weak_long_enough(&mut g, &h).await;
    assert_eq!(g.tick(&h).await, Tick::Tried(Result_::AtFailed, Pass::Done));
    restored(&h, &f);
    // not known whether the modem got it: COPS=0 once anyway; on an automatic selection that
    // widens the preference, so it is written back
    assert_eq!(h.count("cops0"), 1);
    assert_eq!(h.count("pref WL_AND_5G"), 1);
}

/// 12-09 u60g: a `COPS=1 …,7` the modem never took leaves it automatic, and the `COPS=0` the
/// pass sends anyway widens the preference to `TCHGWL_5G`, not the `Only_LTE` an AcT 7 round
/// leaves; it is still the round's doing and goes back.
#[tokio::test(flavor = "current_thread")]
async fn an_act7_round_the_modem_never_took_still_puts_the_widened_mode_back() {
    let f = files("act7-unsent");
    seed_cause(&f, "46000", 27);
    let (mut g, h) = (Guard::new(f.clone()), Fake::new());
    h.set(|d| d.cops = Cops::Fail);
    weak_long_enough(&mut g, &h).await;
    assert_eq!(g.tick(&h).await, Tick::Tried(Result_::AtFailed, Pass::Done));
    assert_eq!(h.count("cops1 AT+COPS=1,2,\"46000\",7"), 1);
    restored(&h, &f);
    assert_eq!(h.count("pref WL_AND_5G"), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn an_act7_round_puts_only_lte_back() {
    let f = files("act7-ok");
    seed_cause(&f, "46000", 27);
    let (mut g, h) = (Guard::new(f.clone()), Fake::new());
    weak_long_enough(&mut g, &h).await;
    assert_eq!(
        g.tick(&h).await,
        Tick::Tried(Result_::Registered, Pass::Done)
    );
    assert_eq!(h.count("cops1 AT+COPS=1,2,\"46000\",7"), 1);
    restored(&h, &f);
    assert_eq!(h.count("pref WL_AND_5G"), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn a_stuck_port_is_tried_again_by_every_look_until_it_is_back() {
    let (mut g, h, f) = rig("stuck");
    h.set(|d| d.at_auto_fails = true);
    weak_long_enough(&mut g, &h).await;
    assert_eq!(
        g.tick(&h).await,
        Tick::Tried(Result_::Registered, Pass::Retry)
    );
    assert!(f.marker().is_some());
    // no new round while the marker is there
    for _ in 0..3 {
        assert_eq!(g.tick(&h).await, Tick::PutBack(Pass::Retry));
        h.advance(30);
    }
    assert_eq!(h.count("cops1"), 1);
    h.set(|d| d.at_auto_fails = false);
    assert_eq!(g.tick(&h).await, Tick::PutBack(Pass::Done));
    restored(&h, &f);
    assert_eq!(last_try(&f).result, "registered");
    assert!(last_try(&f).restored);
}

#[tokio::test(flavor = "current_thread")]
async fn the_owner_is_told_when_automatic_does_not_come_back() {
    let (mut g, h, _f) = rig("tell");
    h.set(|d| d.at_auto_fails = true);
    weak_long_enough(&mut g, &h).await;
    g.tick(&h).await;
    for _ in 0..TELL_AFTER {
        g.tick(&h).await;
    }
    assert!(h.get(|d| d.notices.iter().any(|n| n.1)));
}

#[tokio::test(flavor = "current_thread")]
async fn a_call_in_the_middle_ends_the_wait_and_is_put_back_after_the_call() {
    let (mut g, h, f) = rig("call");
    weak_long_enough(&mut g, &h).await;
    let at = h.mono() + 30;
    h.set(|d| d.events.push((at, |d| d.in_call = true)));
    assert_eq!(
        g.tick(&h).await,
        Tick::Tried(Result_::Interrupted, Pass::Retry)
    );
    assert!(f.marker().is_some());
    assert_eq!(g.tick(&h).await, Tick::PutBack(Pass::Retry));
    h.set(|d| d.in_call = false);
    assert_eq!(g.tick(&h).await, Tick::PutBack(Pass::Done));
    restored(&h, &f);
}

#[tokio::test(flavor = "current_thread")]
async fn a_restart_in_the_middle_is_put_back_by_the_next_look() {
    let f = files("restart");
    seed(&f, "46000");
    // what the dead core left: a marker, a manual selection, the changed preference
    assert!(f.save_marker(&Marker {
        original: ORIG.into(),
        plmn: "46000".into(),
        act: None,
        boot: BOOT.into(),
        started: BASE,
        writes: 0,
        result: String::new(),
        auto_sent: false,
    }));
    let h = Fake::new();
    h.set(|d| {
        d.manual = true;
        d.pref = LEFT.into();
        d.serving = "46000".into();
    });
    let mut g = Guard::new(f.clone());
    assert_eq!(g.tick(&h).await, Tick::PutBack(Pass::Done));
    restored(&h, &f);
    // and no round of its own on that look
    assert_eq!(h.count("cops1"), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn a_preference_that_will_not_go_back_is_told_and_kept_for_the_next_boot() {
    let (mut g, h, f) = rig("stale");
    h.set(|d| d.stale = true);
    weak_long_enough(&mut g, &h).await;
    assert_eq!(
        g.tick(&h).await,
        Tick::Tried(Result_::Registered, Pass::Retry)
    );
    assert_eq!(g.tick(&h).await, Tick::PutBack(Pass::Failed));
    assert_eq!(f.marker(), None);
    h.get(|d| {
        assert!(!d.manual);
        assert_eq!(d.pref, LEFT);
        assert!(d.notices.iter().any(|n| n.1 && n.0.contains(ORIG)));
    });
    let r = f.restore().unwrap();
    assert_eq!(
        (r.want.as_str(), r.left.as_str(), r.boot.as_str()),
        (ORIG, LEFT, BOOT)
    );
    assert!(!last_try(&f).restored);
    assert_eq!(h.count("pref"), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn after_a_failed_write_back_a_narrow_preference_is_never_widened_again() {
    let (mut g, h, f) = rig("narrow");
    h.set(|d| {
        d.pref = "WCDMA_AND_LTE".into();
        d.mono += rr::WEAK_HOLD_S;
    });
    assert!(f.save_restore(&Restore {
        want: "WCDMA_AND_LTE".into(),
        left: LEFT.into(),
        boot: BOOT.into(),
    }));
    g.tick(&h).await;
    h.advance(rr::WEAK_HOLD_S);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::CantRestore));
    assert_eq!(h.count("cops1"), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn the_next_boot_puts_the_owners_preference_back_once() {
    let (mut g, h, f) = rig("reapply");
    assert!(f.save_restore(&Restore {
        want: ORIG.into(),
        left: LEFT.into(),
        boot: "b0".into(),
    }));
    h.set(|d| d.pref = LEFT.into());
    assert_eq!(g.tick(&h).await, Tick::Reapplied);
    assert_eq!(h.get(|d| d.pref.clone()), ORIG);
    assert_eq!(f.restore(), None);
    // somebody set something else since: left alone, the file goes
    let (mut g, h, f) = rig("reapply2");
    assert!(f.save_restore(&Restore {
        want: ORIG.into(),
        left: LEFT.into(),
        boot: "b0".into(),
    }));
    h.set(|d| d.pref = "Only_5G".into());
    assert_eq!(g.tick(&h).await, Tick::Reapplied);
    assert_eq!(h.get(|d| d.pref.clone()), "Only_5G");
    assert_eq!(f.restore(), None);
    // the stock selection still drops it: the file stays for the next boot
    let (mut g, h, f) = rig("reapply3");
    assert!(f.save_restore(&Restore {
        want: ORIG.into(),
        left: LEFT.into(),
        boot: "b0".into(),
    }));
    h.set(|d| {
        d.pref = LEFT.into();
        d.stale = true;
    });
    assert_eq!(g.tick(&h).await, Tick::Unknown);
    assert!(f.restore().is_some());
    assert_eq!(g.tick(&h).await, Tick::Fine);
}

#[tokio::test(flavor = "current_thread")]
async fn a_person_changing_the_mode_in_the_middle_is_not_overwritten() {
    let (mut g, h, f) = rig("person");
    weak_long_enough(&mut g, &h).await;
    let at = h.mono() + 30;
    h.set(|d| {
        d.events.push((at, |d| {
            d.pref = "Only_5G".into();
            d.writes = Some(1);
        }))
    });
    assert_eq!(
        g.tick(&h).await,
        Tick::Tried(Result_::Interrupted, Pass::Done)
    );
    assert_eq!(f.marker(), None);
    h.get(|d| {
        assert!(!d.manual);
        assert_eq!(d.pref, "Only_5G");
    });
    assert_eq!(h.count("pref"), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn the_budget_is_one_a_cooldown_and_three_a_day() {
    let (mut g, h, f) = rig("budget");
    h.set(|d| d.cops = Cops::Reject);
    weak_long_enough(&mut g, &h).await;
    assert!(matches!(g.tick(&h).await, Tick::Tried(..)));
    // the same network inside the cooldown
    h.advance(600);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::Budget));
    // other networks are tried in turn; the day's three
    seed_at(&f, "46001", BASE - 3000);
    h.advance(rr::COOLDOWN_S);
    assert!(matches!(g.tick(&h).await, Tick::Tried(..)));
    seed_at(&f, "46003", BASE - 2000);
    h.advance(rr::COOLDOWN_S);
    assert!(matches!(g.tick(&h).await, Tick::Tried(..)));
    seed_at(&f, "46004", BASE - 1000);
    h.advance(rr::COOLDOWN_S);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::Budget));
    assert_eq!(h.count("cops1"), 3);
}

#[tokio::test(flavor = "current_thread")]
async fn the_switch_is_on_without_a_file_and_off_when_unreadable() {
    let f = files("switch");
    assert!(f.enabled());
    let w = |s: &str| std::fs::write(&f.config, s).unwrap();
    w(r#"{"auto": false}"#);
    assert!(f.enabled());
    w(r#"{"auto": true, "reg": false}"#);
    assert!(!f.enabled());
    w(r#"{"reg": true}"#);
    assert!(f.enabled());
    w("not json");
    assert!(!f.enabled());

    let (mut g, h, f) = rig("switch-off");
    std::fs::write(&f.config, r#"{"reg": false}"#).unwrap();
    weak_off(&mut g, &h).await;
    assert_eq!(h.count("cops1"), 0);
}

async fn weak_off(g: &mut Guard, h: &Fake) {
    assert_eq!(g.tick(h).await, Tick::Off);
    h.advance(rr::WEAK_HOLD_S);
    assert_eq!(g.tick(h).await, Tick::Off);
}

#[tokio::test(flavor = "current_thread")]
async fn only_a_weak_network_for_long_enough_starts_a_try() {
    let (mut g, h, _f) = rig("weak");
    assert_eq!(g.tick(&h).await, Tick::Fine);
    h.advance(rr::WEAK_HOLD_S - 30);
    assert_eq!(g.tick(&h).await, Tick::Fine);
    // a good reading in between starts the count again
    h.set(|d| d.sample = Sample::Good);
    assert_eq!(g.tick(&h).await, Tick::Fine);
    h.set(|d| d.sample = Sample::Weak);
    h.advance(60);
    assert_eq!(g.tick(&h).await, Tick::Fine);
    h.advance(rr::WEAK_HOLD_S - 30);
    assert_eq!(g.tick(&h).await, Tick::Fine);
    // no service waits its own, longer, time
    h.set(|d| d.sample = Sample::None);
    assert_eq!(g.tick(&h).await, Tick::NoService);
    h.advance(rr::NONE_HOLD_S - 30);
    assert_eq!(g.tick(&h).await, Tick::NoService);
    // and does not carry the weak time over
    h.set(|d| d.sample = Sample::Weak);
    assert_eq!(g.tick(&h).await, Tick::Fine);
    assert_eq!(h.count("cops1"), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn the_owners_manual_mode_a_call_and_a_person_stop_it() {
    let (mut g, h, _f) = rig("gates");
    weak_long_enough(&mut g, &h).await;
    h.set(|d| d.manual = true);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::UserManual));
    h.set(|d| {
        d.manual = false;
        d.in_call = true;
    });
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::InCall));
    h.set(|d| {
        d.in_call = false;
        d.writes = Some(5);
    });
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::HumanRecent));
    h.advance(luyaz_policy::roam_guard::HUMAN_QUIET_S);
    assert!(matches!(g.tick(&h).await, Tick::Tried(..)));
    // a count that can't be read counts as a person
    let (mut g, h, _f) = rig("gates2");
    h.set(|d| d.writes = None);
    h.advance(rr::WEAK_HOLD_S);
    g.tick(&h).await;
    h.advance(rr::WEAK_HOLD_S);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::HumanRecent));
}

#[tokio::test(flavor = "current_thread")]
async fn nothing_to_try_does_nothing() {
    let f = files("nothing");
    let (mut g, h) = (Guard::new(f.clone()), Fake::new());
    weak_long_enough(&mut g, &h).await;
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::NoCandidate));
    // a refusal this card got for good is not tried again (only an identity change would)
    reg_rejects::update(&f.rejects, |s| {
        s.ledger.record(
            IDENT,
            BOOT,
            BASE - 3600,
            &Reject {
                radio: 8,
                domain: 2,
                cause: 11,
                plmn: "46000".into(),
            },
        )
    })
    .unwrap();
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::NoCandidate));
}

#[test]
fn the_reading_of_the_signal() {
    use Sample::{Good, Weak};
    let s = sample;
    assert_eq!(s("", Some(-90), Some(10.0), None, None), Sample::None);
    assert_eq!(s("No Service", Some(-90), None, None, None), Sample::None);
    assert_eq!(
        s("Limited Service", Some(-90), None, None, None),
        Sample::None
    );
    assert_eq!(s("WCDMA", Some(0), None, None, None), Weak);
    assert_eq!(s("EDGE", None, None, None, None), Weak);
    assert_eq!(s("LTE", Some(-90), Some(12.0), None, None), Good);
    assert_eq!(s("LTE", Some(-115), Some(12.0), None, None), Weak);
    assert_eq!(s("LTE", Some(-100), Some(-5.0), None, None), Weak);
    assert_eq!(s("LTE", Some(-100), Some(-4.0), None, None), Good);
    // SA reads on NR, NSA on its LTE anchor
    assert_eq!(
        s("5G SA", Some(-120), Some(-9.0), Some(-95), Some(8.0)),
        Good
    );
    assert_eq!(
        s("5G NSA", Some(-120), Some(1.0), Some(-95), Some(8.0)),
        Weak
    );
    // a missing or absurd value never makes it weak
    assert_eq!(s("LTE", None, None, None, None), Good);
    assert_eq!(s("LTE", Some(0), Some(f64::NAN), None, None), Good);
    assert_eq!(s("LTE", Some(-300), Some(-99.0), None, None), Good);
}

#[test]
fn plmn_codes_compare_by_number() {
    assert!(same_plmn("46000", "46000"));
    assert!(same_plmn("46000", "460000"));
    assert!(same_plmn("310260", "310260"));
    assert!(!same_plmn("46000", "46001"));
    assert!(!same_plmn("46000", "46100"));
    assert!(!same_plmn("460", "46000"));
    assert!(!same_plmn("", ""));
}

// ── restricted / no service (12-06) ────────────────────────────────────────

/// A card that had service on Movistar (334-03), now camped on Telcel (334-20) with restricted
/// service after Telcel refused its data (#14).
fn mexico(name: &str) -> (Guard, Fake, Files) {
    let f = files(name);
    reg_rejects::update(&f.rejects, |s| {
        s.ledger.see_served(IDENT, "33403", BASE - 7200);
        s.ledger.record(
            IDENT,
            BOOT,
            BASE - 9000,
            &Reject {
                radio: 5,
                domain: 2,
                cause: 14,
                plmn: "33420".into(),
            },
        );
    })
    .unwrap();
    let h = Fake::new();
    h.set(|d| {
        d.serving = "33420".into();
        d.sample = Sample::None;
    });
    (Guard::new(f.clone()), h, f)
}

#[tokio::test(flavor = "current_thread")]
async fn restricted_service_long_enough_tries_the_network_that_served_the_card() {
    let (mut g, h, f) = mexico("restricted");
    assert_eq!(g.tick(&h).await, Tick::NoService);
    h.advance(rr::NONE_HOLD_S - 30);
    assert_eq!(g.tick(&h).await, Tick::NoService);
    h.advance(30);
    assert!(matches!(
        g.tick(&h).await,
        Tick::Tried(Result_::Registered, Pass::Done)
    ));
    assert!(h.get(|d| d.log.iter().any(|l| l.contains("\"33403\""))));
    restored(&h, &f);
    assert_eq!(last_try(&f).plmn, "33403");
}

#[tokio::test(flavor = "current_thread")]
async fn an_expected_outage_an_unread_identity_or_a_good_reading_stop_it() {
    let (mut g, h, _f) = mexico("expected");
    h.set(|d| d.outage = Some(true));
    assert_eq!(g.tick(&h).await, Tick::NoService);
    h.advance(rr::NONE_HOLD_S);
    assert_eq!(g.tick(&h).await, Tick::NoService);
    h.set(|d| d.outage = None);
    assert_eq!(g.tick(&h).await, Tick::NoService);
    h.set(|d| {
        d.outage = Some(false);
        d.identity = "?|33420".into();
    });
    assert_eq!(g.tick(&h).await, Tick::NoService);
    // service in between starts the count again
    h.set(|d| {
        d.identity = IDENT.into();
        d.sample = Sample::Good;
    });
    assert_eq!(g.tick(&h).await, Tick::Fine);
    h.set(|d| d.sample = Sample::None);
    assert_eq!(g.tick(&h).await, Tick::NoService);
    h.advance(rr::NONE_HOLD_S - 30);
    assert_eq!(g.tick(&h).await, Tick::NoService);
    assert_eq!(h.count("cops1"), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn service_is_noted_once_an_hour_and_only_for_a_read_identity() {
    let f = files("served");
    let (mut g, h) = (Guard::new(f.clone()), Fake::new());
    h.set(|d| d.sample = Sample::Good);
    g.tick(&h).await;
    let served = |f: &Files| reg_rejects::read(&f.rejects).ledger.served;
    assert_eq!(served(&f).len(), 1);
    assert_eq!(served(&f)[0].plmn, "46011");
    let t0 = served(&f)[0].last;
    h.advance(600);
    g.tick(&h).await;
    assert_eq!(served(&f)[0].last, t0, "noted again within the hour");
    h.advance(rr::SERVED_REFRESH_S);
    g.tick(&h).await;
    assert!(served(&f)[0].last > t0);
    // a weak network counts as service too; restricted service never does
    h.set(|d| {
        d.serving = "46000".into();
        d.sample = Sample::None;
    });
    g.tick(&h).await;
    assert_eq!(served(&f).len(), 1);
    h.set(|d| d.identity = "?|46000".into());
    h.set(|d| d.sample = Sample::Weak);
    g.tick(&h).await;
    assert_eq!(served(&f).len(), 1, "unread identity noted");
    h.set(|d| d.identity = IDENT.into());
    g.tick(&h).await;
    assert_eq!(served(&f).len(), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn restricted_service_keeps_going_round_every_15_minutes() {
    let (mut g, h, f) = mexico("round");
    h.set(|d| {
        d.seen = vec!["334140".into()];
        // nothing registers: every try times out and is put back
        d.cops = Cops::Accept(false);
    });
    g.tick(&h).await;
    h.advance(rr::NONE_HOLD_S);
    let mut order = Vec::new();
    for _ in 0..3 {
        assert!(matches!(
            g.tick(&h).await,
            Tick::Tried(Result_::Timeout, Pass::Done)
        ));
        restored(&h, &f);
        order.push(last_try(&f).plmn);
        assert_eq!(g.tick(&h).await, Tick::Held(Hold::Budget));
        h.advance(rr::NONE_ROUND_GAP_S);
    }
    // served Movistar, then Altan from the search, then Telcel that refused (#14)
    assert_eq!(order, ["33403", "334140", "33420"]);
}

#[tokio::test(flavor = "current_thread")]
async fn a_network_lost_during_the_stay_is_put_back() {
    let (mut g, h, f) = rig("lost");
    weak_long_enough(&mut g, &h).await;
    // registered, then gone 30 s into the two minutes
    let at = h.mono() + 30;
    h.set(|d| {
        d.events.push((at, |d| {
            d.sample = Sample::None;
            d.serving = "46011".into();
        }))
    });
    assert_eq!(g.tick(&h).await, Tick::Tried(Result_::Lost, Pass::Done));
    restored(&h, &f);
    assert_eq!(last_try(&f).result, "lost");
}

#[tokio::test(flavor = "current_thread")]
async fn an_esim_job_an_apn_trial_or_a_search_hold_it() {
    let (mut g, h, _f) = rig("busy");
    weak_long_enough(&mut g, &h).await;
    h.set(|d| d.esim_busy = true);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::EsimBusy));
    h.set(|d| {
        d.esim_busy = false;
        d.apn_busy = true;
    });
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::ApnBusy));
    h.set(|d| {
        d.apn_busy = false;
        d.searching = true;
    });
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::Searching));
    assert_eq!(h.count("cops1"), 0);
    h.set(|d| d.searching = false);
    assert!(matches!(g.tick(&h).await, Tick::Tried(..)));
}

/// A multi-IMSI card that switched identity after a #11 gets one more try at that network.
#[tokio::test(flavor = "current_thread")]
async fn a_permanent_refusal_is_tried_again_after_the_identity_changes() {
    let f = files("ident11");
    let old = "89000000000000000001|20601";
    reg_rejects::update(&f.rejects, |s| {
        s.ledger.record(
            old,
            BOOT,
            BASE - 3600,
            &Reject {
                radio: 8,
                domain: 2,
                cause: 11,
                plmn: "46000".into(),
            },
        );
    })
    .unwrap();
    // the same identity that was refused: nothing worth a try
    let (mut g, h) = (Guard::new(f.clone()), Fake::new());
    h.set(|d| d.identity = old.into());
    weak_long_enough(&mut g, &h).await;
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::NoCandidate));
    // a new identity since the refusal
    reg_rejects::update(&f.rejects, |s| {
        s.ledger.see_identity(IDENT, BOOT, BASE - 60)
    })
    .unwrap();
    let (mut g, h) = (Guard::new(f.clone()), Fake::new());
    weak_long_enough(&mut g, &h).await;
    assert!(matches!(g.tick(&h).await, Tick::Tried(..)));
    assert_eq!(h.count("cops1 AT+COPS=1,2,\"46000\""), 1);
}

/// Telcel 334-020: key.log and nwinfo give `33420`; the modem registered with `334020`.
#[tokio::test(flavor = "current_thread")]
async fn a_three_digit_mnc_is_sent_as_the_modem_spells_it() {
    let (mut g, h, f) = mexico("mnc3");
    h.set(|d| {
        d.serving = "33403".into();
        d.seen = vec!["334020".into(), "334030".into()];
    });
    reg_rejects::update(&f.rejects, |s| {
        s.ledger.served.clear();
        s.ledger.see_served(IDENT, "33420", BASE - 600);
    })
    .unwrap();
    assert_eq!(g.tick(&h).await, Tick::NoService);
    h.advance(rr::NONE_HOLD_S);
    assert!(matches!(g.tick(&h).await, Tick::Tried(..)));
    assert_eq!(h.count("cops1 AT+COPS=1,2,\"334020\""), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn the_still_not_back_notice_comes_down_once_it_is_back() {
    let (mut g, h, f) = rig("told");
    h.set(|d| d.at_auto_fails = true);
    weak_long_enough(&mut g, &h).await;
    g.tick(&h).await;
    for _ in 0..6 {
        h.advance(30);
        g.tick(&h).await;
    }
    assert!(h.get(|d| d.notices.iter().any(|n| n.1)));
    assert_eq!(h.count("clear_notice"), 0);
    h.set(|d| d.at_auto_fails = false);
    h.advance(30);
    assert_eq!(g.tick(&h).await, Tick::PutBack(Pass::Done));
    restored(&h, &f);
    assert_eq!(h.count("clear_notice"), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn the_next_boot_waits_when_the_selection_cannot_be_read() {
    let f = files("reapply-unread");
    f.save_restore(&Restore {
        want: ORIG.into(),
        left: LEFT.into(),
        boot: "b0".into(),
    });
    let (mut g, h) = (Guard::new(f.clone()), Fake::new());
    h.set(|d| {
        d.pref = LEFT.into();
        d.select_unreadable = true;
    });
    g.tick(&h).await;
    assert_eq!(h.count("pref"), 0);
    h.set(|d| d.select_unreadable = false);
    h.advance(30);
    assert_eq!(g.tick(&h).await, Tick::Reapplied);
    assert_eq!(h.get(|d| d.pref.clone()), ORIG);
    assert_eq!(f.restore(), None);
}

fn unstable(f: &Files) -> Vec<String> {
    reg_rejects::read(&f.rejects)
        .ledger
        .unstable
        .into_iter()
        .map(|u| u.plmn)
        .collect()
}

/// A weak-signal try that registered on 46000 and went back to automatic.
async fn settled(name: &str) -> (Guard, Fake, Files) {
    let (mut g, h, f) = rig(name);
    weak_long_enough(&mut g, &h).await;
    assert_eq!(
        g.tick(&h).await,
        Tick::Tried(Result_::Registered, Pass::Done)
    );
    (g, h, f)
}

#[tokio::test(flavor = "current_thread")]
async fn automatic_falling_back_to_the_weak_network_marks_the_tried_one_unstable() {
    let (mut g, h, f) = settled("unstable").await;
    // automatic selection goes back to the weak network it came from
    h.set(|d| d.serving = "46011".into());
    h.advance(30);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::Budget));
    h.advance(rr::WEAK_HOLD_S - 30);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::Budget));
    assert!(unstable(&f).is_empty(), "marked before the weak spell lasted");
    h.advance(30);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::Unstable));
    assert_eq!(unstable(&f), ["46000"]);
    let told = h.get(|d| d.notices.clone());
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told[1].0.contains("不再自动试 46000") && !told[1].1);
    // past the cooldown it is still left alone, and told once
    h.advance(rr::COOLDOWN_S);
    assert_eq!(g.tick(&h).await, Tick::Held(Hold::Unstable));
    assert_eq!(h.count("cops1"), 1);
    assert_eq!(h.get(|d| d.notices.len()), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn weak_on_the_network_it_tried_or_a_short_weak_spell_is_not_unstable() {
    let (mut g, h, f) = settled("unstable-same").await;
    // still on 46000, weak: the modem kept it, automatic is not unstable
    for _ in 0..3 {
        h.advance(rr::WEAK_HOLD_S / 2);
        g.tick(&h).await;
    }
    assert!(unstable(&f).is_empty());
    // a weak spell on another network that a good reading cuts short starts again
    let (mut g, h, f) = settled("unstable-short").await;
    h.set(|d| d.serving = "46011".into());
    g.tick(&h).await;
    h.advance(rr::WEAK_HOLD_S - 60);
    h.set(|d| d.sample = Sample::Good);
    g.tick(&h).await;
    h.set(|d| d.sample = Sample::Weak);
    h.advance(60);
    g.tick(&h).await;
    assert!(unstable(&f).is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn a_fall_back_long_after_the_try_is_not_unstable() {
    let (mut g, h, f) = settled("unstable-late").await;
    h.set(|d| {
        d.serving = "46011".into();
        d.sample = Sample::Good;
    });
    g.tick(&h).await;
    h.advance(rr::UNSTABLE_WINDOW_S + 30);
    g.tick(&h).await;
    h.set(|d| d.sample = Sample::Weak);
    g.tick(&h).await;
    h.advance(rr::WEAK_HOLD_S);
    g.tick(&h).await;
    assert!(unstable(&f).is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn a_restricted_service_round_is_not_watched_for_unstable() {
    let (mut g, h, f) = mexico("unstable-restricted");
    h.advance(rr::NONE_HOLD_S);
    g.tick(&h).await;
    h.advance(rr::NONE_HOLD_S);
    assert!(matches!(
        g.tick(&h).await,
        Tick::Tried(Result_::Registered, Pass::Done)
    ));
    h.set(|d| {
        d.serving = "33420".into();
        d.sample = Sample::Weak;
    });
    g.tick(&h).await;
    h.advance(rr::WEAK_HOLD_S);
    g.tick(&h).await;
    assert!(unstable(&f).is_empty());
}

#[test]
fn the_switch_write_keeps_the_roaming_guards() {
    let f = files("switch-write");
    std::fs::write(&f.config, r#"{"auto": false}"#).unwrap();
    roam_guard::set_switch(&f.config, "reg", false).unwrap();
    assert!(!f.enabled());
    let v: Value = serde_json::from_slice(&std::fs::read(&f.config).unwrap()).unwrap();
    assert_eq!(v, json!({"auto": false, "reg": false}));
    roam_guard::set_switch(&f.config, "reg", true).unwrap();
    assert!(f.enabled());
    // a file that is not an object is started again
    std::fs::write(&f.config, "[]").unwrap();
    roam_guard::set_switch(&f.config, "reg", true).unwrap();
    assert!(f.enabled());
}
