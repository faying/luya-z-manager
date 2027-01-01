//! The early redial against a fake device: one redial for a stall nobody answers, none for
//! quiet counters alone, every reason to leave it, the budget over a restart, and the readers
//! on the shapes the device gives.

use super::*;
use std::sync::Mutex;

struct Dev {
    ms: u64,
    rx: u64,
    tx: u64,
    conn: String,
    up: bool,
    seen: Seen,
    enabled: bool,
    writes: Option<u64>,
    key: Option<String>,
    probe: Option<bool>,
    refuse: bool,
    stock: Option<Stock>,
    /// the delete does nothing
    stuck: bool,
    /// what the redial does to the probe
    after: Option<bool>,
    redials: usize,
    /// the rows on disk when the redial started
    logged_before: usize,
    held: bool,
    held_in_redial: bool,
    rows: Vec<Value>,
    notices: usize,
}

struct Fake(Arc<Mutex<Dev>>);
struct FakeHold(Arc<Mutex<Dev>>);
impl Drop for FakeHold {
    fn drop(&mut self) {
        self.0.lock().unwrap().held = false;
    }
}

impl Fake {
    fn new() -> Fake {
        let on = Some(true);
        Fake(Arc::new(Mutex::new(Dev {
            ms: 1_000_000,
            rx: 100,
            tx: 100,
            conn: "a".into(),
            up: true,
            seen: Seen {
                switches: Switches {
                    roaming: on,
                    registered: on,
                    data_on: on,
                    roam_allowed: on,
                },
                call: false,
                busy: false,
            },
            enabled: true,
            writes: Some(3),
            key: Some("card|45501|334".into()),
            probe: Some(false),
            refuse: false,
            stock: Some(Stock::default()),
            stuck: false,
            after: Some(true),
            redials: 0,
            logged_before: 0,
            held: false,
            held_in_redial: false,
            rows: Vec::new(),
            notices: 0,
        })))
    }
    fn set(&self, f: impl FnOnce(&mut Dev)) {
        f(&mut self.0.lock().unwrap());
    }
    fn get<T>(&self, f: impl FnOnce(&Dev) -> T) -> T {
        f(&self.0.lock().unwrap())
    }
    fn why(&self) -> Value {
        self.get(|d| d.rows.last().map_or(Value::Null, |r| r["why"].clone()))
    }
}

impl Host for Fake {
    type Hold = FakeHold;
    fn hold(&self) -> FakeHold {
        self.set(|d| d.held = true);
        FakeHold(self.0.clone())
    }
    fn stamp(&self) -> Stamp {
        self.get(|d| Stamp {
            unix: d.ms / 1000,
            boot_id: "b".into(),
            boot_ms: d.ms,
        })
    }
    fn link(&self) -> Option<Link> {
        self.get(|d| {
            d.up.then(|| Link {
                conn: d.conn.clone(),
                sample: Sample {
                    ms: d.ms,
                    rx: d.rx,
                    tx: d.tx,
                },
            })
        })
    }
    fn radio(&self) -> (Option<bool>, Option<bool>) {
        self.get(|d| (d.seen.switches.roaming, d.seen.switches.registered))
    }
    async fn stock(&self) -> Option<Stock> {
        self.get(|d| d.stock)
    }
    async fn drop_mark(&self) -> Result<(), String> {
        if self.get(|d| d.stuck) {
            return Err("the mark is still there".into());
        }
        self.set(|d| d.stock.as_mut().unwrap().reregistered = false);
        Ok(())
    }
    fn observe(&self) -> Seen {
        self.get(|d| d.seen)
    }
    fn enabled(&self) -> bool {
        self.get(|d| d.enabled)
    }
    fn user_writes(&self) -> Option<u64> {
        self.get(|d| d.writes)
    }
    fn human(&self) -> Option<Stamp> {
        None
    }
    async fn network(&self) -> (Option<String>, String) {
        (self.get(|d| d.key.clone()), "334".into())
    }
    async fn probe(&self) -> Option<bool> {
        self.set(|d| d.ms += 4000);
        self.get(|d| d.probe)
    }
    async fn redial(&self, writes: u64) -> Result<(), String> {
        self.set(|d| {
            assert_eq!(Some(writes), d.writes);
            d.logged_before = d.rows.len();
            d.held_in_redial = d.held;
        });
        if self.get(|d| d.refuse) {
            return Err("busy".into());
        }
        self.set(|d| {
            d.redials += 1;
            d.ms += 15_000;
            d.conn = format!("after {}", d.redials);
            d.probe = d.after;
        });
        Ok(())
    }
    async fn sleep(&self, secs: u64) {
        self.set(|d| d.ms += secs * 1000);
    }
    fn log(&self, row: Value) {
        self.set(|d| d.rows.push(row));
    }
    fn notice(&self) {
        self.set(|d| d.notices += 1);
    }
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("luyaz-stall-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.join("stall-redial.json")
}

/// A connection that has worked for a while.
async fn settle(g: &mut Guard, f: &Fake) {
    for _ in 0..20 {
        f.set(|d| {
            d.ms += 10_000;
            d.rx += 50;
            d.tx += 50;
        });
        g.tick(f).await;
    }
}

/// Uplink with nothing back, until the guard has something to say about it.
async fn stall(g: &mut Guard, f: &Fake) -> Tick {
    let mut wait = TICK_S;
    for _ in 0..20 {
        f.set(|d| {
            d.ms += wait * 1000;
            d.tx += 30 * wait;
        });
        let t = g.tick(f).await;
        wait = t.next_s();
        if !matches!(t, Tick::Pending | Tick::Fine) {
            return t;
        }
    }
    Tick::Fine
}

#[tokio::test]
async fn a_stall_nobody_answers_is_redialled_once_and_before_the_stock_guard() {
    let f = Fake::new();
    let mut g = Guard::new(dir("once"));
    settle(&mut g, &f).await;
    let from = f.get(|d| d.ms);
    assert_eq!(stall(&mut g, &f).await, Tick::Helped);
    f.get(|d| {
        assert_eq!((d.redials, d.notices), (1, 1));
        assert!(d.held_in_redial && !d.held);
        assert_eq!(d.logged_before, 1, "on disk before it is cut");
        assert_eq!(d.rows[0]["action"], "redial");
        assert_eq!(d.rows[1]["helped"], true);
        // cut, back and checked well inside the ~95 s the stock guard takes
        assert!(d.ms - from < 70_000, "{}", d.ms - from);
        // the ICCID is in the key; no row has it
        assert!(!d.rows.iter().any(|r| r.to_string().contains("card")));
    });
}

#[tokio::test]
async fn one_that_does_not_help_is_left_to_the_stock_guard() {
    let f = Fake::new();
    f.set(|d| d.after = Some(false));
    let mut g = Guard::new(dir("useless"));
    settle(&mut g, &f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::DidNotHelp);
    // still nothing: the same stall is not said or redialled again
    assert_eq!(stall(&mut g, &f).await, Tick::Fine);
    assert_eq!(f.get(|d| (d.redials, d.rows.len(), d.notices)), (1, 2, 0));
    // it ends: the log says when
    f.set(|d| {
        d.ms += 3000;
        d.rx += 100;
    });
    assert_eq!(g.tick(&f).await, Tick::Resumed);
    // the next one on a settled connection is too soon after
    f.set(|d| d.probe = Some(false));
    settle(&mut g, &f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::Left("too_soon"));
}

#[tokio::test]
async fn quiet_counters_with_an_answer_are_not_a_stall() {
    let f = Fake::new();
    f.set(|d| d.probe = Some(true));
    let mut g = Guard::new(dir("answer"));
    settle(&mut g, &f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::Answered);
    assert_eq!(f.get(|d| (d.redials, d.rows.len())), (0, 1));
    assert_eq!(f.get(|d| d.rows[0]["event"].clone()), "answered");
}

#[tokio::test]
async fn every_reason_to_leave_it_is_logged_and_nothing_is_cut() {
    type Set = fn(&mut Dev);
    let cases: [(&str, Set); 11] = [
        ("off", |d| d.enabled = false),
        ("call", |d| d.seen.call = true),
        ("busy", |d| d.seen.busy = true),
        ("stock_unknown", |d| d.stock = None),
        ("stock_checking", |d| d.stock.as_mut().unwrap().checking = true),
        ("data_off", |d| d.seen.switches.data_on = Some(false)),
        ("data_off", |d| d.seen.switches.roam_allowed = None),
        ("not_registered", |d| d.seen.switches.registered = None),
        ("human_recent", |d| d.writes = Some(4)),
        ("network_unknown", |d| d.key = None),
        ("probe_unknown", |d| d.probe = None),
    ];
    for (i, (why, set)) in cases.into_iter().enumerate() {
        let f = Fake::new();
        let mut g = Guard::new(dir(&format!("why{i}")));
        settle(&mut g, &f).await;
        f.set(set);
        assert_eq!(stall(&mut g, &f).await, Tick::Left(why), "{i}");
        assert_eq!(f.why(), why);
        assert_eq!(f.get(|d| d.redials), 0);
    }
}

#[tokio::test]
async fn at_home_or_unknown_nothing_happens() {
    for r in [None, Some(false)] {
        let f = Fake::new();
        f.set(|d| d.seen.switches.roaming = r);
        let mut g = Guard::new(dir("home"));
        settle(&mut g, &f).await;
        assert_eq!(stall(&mut g, &f).await, Tick::Home);
        assert_eq!(f.get(|d| (d.redials, d.rows.len())), (0, 0));
    }
}

#[tokio::test]
async fn a_new_connection_is_the_stock_guards_to_judge() {
    let f = Fake::new();
    let mut g = Guard::new(dir("young"));
    settle(&mut g, &f).await;
    f.set(|d| {
        d.ms += 10_000;
        d.rx += 5;
        d.conn = "b".into();
        d.stock.as_mut().unwrap().reregistered = true;
    });
    g.tick(&f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::Left("new_connection"));
    assert_eq!(f.get(|d| d.redials), 0);
}

/// 12-24 19:20: a connection that stalled within two minutes, nothing re-registered before it,
/// and the roaming reading empty whenever the registration was gone. There was no row at all.
#[tokio::test]
async fn a_connection_that_stalls_early_with_the_registration_flapping_is_seen() {
    let f = Fake::new();
    let mut g = Guard::new(dir("flap"));
    settle(&mut g, &f).await;
    f.set(|d| {
        d.up = false;
        d.seen.switches.registered = Some(false);
        d.seen.switches.roaming = None;
        d.ms += 10_000;
    });
    assert_eq!(g.tick(&f).await, Tick::Fine, "still looking every 10 s");
    f.set(|d| {
        d.up = true;
        d.conn = "b".into();
        d.ms += 10_000;
    });
    g.tick(&f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::Left("not_roaming"));
    assert_eq!(f.get(|d| (d.redials, d.rows.len())), (0, 1));
}

/// One look every 10 s over a connection judged after a re-registration: `reg` = (second, is
/// it registered from there on). When the mark went.
async fn judged(g: &mut Guard, f: &Fake, name: &str, reg: &[(u64, bool)], secs: u64) -> Option<u64> {
    f.set(|d| {
        d.conn = name.into();
        d.stock = Some(Stock {
            reregistered: true,
            checking: true,
        });
    });
    for t in (0..secs).step_by(10) {
        let on = reg.iter().rev().find(|(from, _)| *from <= t).unwrap().1;
        f.set(|d| {
            d.ms += 10_000;
            d.tx += 5;
            d.seen.switches.registered = Some(on);
            d.seen.switches.roaming = on.then_some(true);
        });
        g.tick(f).await;
        if !f.get(|d| d.stock.unwrap().reregistered) {
            return Some(t);
        }
    }
    None
}

/// The three reboots in the key.log of 12-22 to 12-24, by the second of the connection.
#[tokio::test]
async fn the_reboots_on_record_are_held_off_when_the_registration_went() {
    // the connection, the registration during it, the second of the reboot, held off?
    type Case = (&'static str, &'static [(u64, bool)], u64, bool);
    let cases: [Case; 3] = [
        ("12-23 13:11:53", &[(0, true)], 82, false),
        ("12-24 15:59:38", &[(0, true), (12, false)], 65, true),
        ("12-24 19:28:36", &[(0, false), (1, true), (14, false), (65, true)], 74, true),
    ];
    for (name, reg, reboot, want) in cases {
        let f = Fake::new();
        let mut g = Guard::new(dir("record"));
        settle(&mut g, &f).await;
        let at = judged(&mut g, &f, name, reg, reboot).await;
        assert_eq!(at.is_some(), want, "{name}: {at:?}");
        assert!(at.is_none_or(|t| t + 20 < reboot), "{name}: {at:?}");
        let rows = f.get(|d| d.rows.iter().filter(|r| r["event"] == "hold").count());
        assert_eq!(rows, usize::from(want), "{name}");
        assert_eq!(f.get(|d| d.redials), 0);
    }
}

#[tokio::test]
async fn the_first_seconds_of_a_reregistration_are_not_a_lost_registration() {
    let f = Fake::new();
    let mut g = Guard::new(dir("first"));
    settle(&mut g, &f).await;
    let reg: &[(u64, bool)] = &[(0, false), (6, true)];
    assert_eq!(judged(&mut g, &f, "12-23 13:11:39", reg, 14).await, None);
}

#[tokio::test]
async fn reboots_are_held_off_a_few_times_until_data_works_again() {
    let f = Fake::new();
    let mut g = Guard::new(dir("limit"));
    settle(&mut g, &f).await;
    let reg: &[(u64, bool)] = &[(0, true), (12, false)];
    for i in 0..st::MAX_HOLDS {
        assert!(judged(&mut g, &f, &format!("c{i}"), reg, 65).await.is_some());
    }
    assert_eq!(judged(&mut g, &f, "over", reg, 65).await, None);
    assert_eq!(f.why(), "limit");
    f.set(|d| {
        d.seen.switches.registered = Some(true);
        d.seen.switches.roaming = Some(true);
    });
    settle(&mut g, &f).await;
    assert!(judged(&mut g, &f, "again", reg, 65).await.is_some());
}

#[tokio::test]
async fn off_at_home_or_stuck_the_mark_stays() {
    let reg: &[(u64, bool)] = &[(0, true), (12, false)];
    let f = Fake::new();
    let mut g = Guard::new(dir("hold-off"));
    settle(&mut g, &f).await;
    f.set(|d| d.enabled = false);
    assert_eq!(judged(&mut g, &f, "off", reg, 65).await, None);
    f.set(|d| {
        d.enabled = true;
        d.stuck = true;
    });
    assert_eq!(judged(&mut g, &f, "stuck", reg, 65).await, None);
    assert_eq!(f.get(|d| d.rows.last().unwrap()["action"].clone()), "failed");

    let f = Fake::new();
    f.set(|d| d.seen.switches.roaming = Some(false));
    let mut g = Guard::new(dir("hold-home"));
    settle(&mut g, &f).await;
    assert_eq!(judged(&mut g, &f, "home", &[(0, false)], 65).await, None);
    assert!(f.get(|d| d.rows.is_empty()));
}

/// `ubus call uci get` on the device, 12-25: a mark that isn't set isn't there.
#[test]
fn the_stock_marks_are_read_from_uci() {
    let v = json!({"values": {".type": "zudata_tmp_router", ".name": "tmp_router",
        "cutoff_protect_url_valid": "valid", "dns": ["192.0.2.1"]}});
    assert_eq!(stock_of(&v), Some(Stock::default()));
    let v = json!({"values": {"cutoff_protect_reregister": "1", "cutoff_protect_checking": "1"}});
    let both = Stock {
        reregistered: true,
        checking: true,
    };
    assert_eq!(stock_of(&v), Some(both));
    assert_eq!(stock_of(&json!({})), None);
}

#[tokio::test]
async fn refused_by_the_engine_costs_no_budget() {
    let f = Fake::new();
    f.set(|d| d.refuse = true);
    let state = dir("refused");
    let mut g = Guard::new(state.clone());
    settle(&mut g, &f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::Refused("busy".into()));
    assert_eq!(g.budget(), Some(Budget::default()));
    assert!(!f.get(|d| d.held));
}

/// A reboot (or a killed core) in the middle: the next start finds the redial on disk.
#[tokio::test]
async fn the_budget_outlives_the_core() {
    let f = Fake::new();
    f.set(|d| d.after = Some(false));
    let state = dir("restart");
    let mut g = Guard::new(state.clone());
    settle(&mut g, &f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::DidNotHelp);
    f.set(|d| d.probe = Some(false));
    let mut g = Guard::new(state.clone());
    settle(&mut g, &f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::Left("too_soon"));
    // a state file that can't be read allows nothing
    std::fs::write(&state, b"{").unwrap();
    let mut g = Guard::new(state);
    settle(&mut g, &f).await;
    assert_eq!(stall(&mut g, &f).await, Tick::Left("state_unreadable"));
}

#[test]
fn the_link_is_read_from_proc() {
    let dev = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets\n\
               rmnet_ipa0: 9 9 0 0 0 0 0 0 9 9 0 0 0 0 0 0\n\
               rmnet_data0: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\n";
    let route = |gw: &str, used: u32| {
        format!(
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
             rmnet_data0\t00000000\t{gw}\t0003\t0\t{used}\t0\t00000000\t0\t0\t0\n\
             br-lan\t0042000A\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n"
        )
    };
    let a = link_of(dev, &route("010200C0", 0), "", 5).unwrap();
    assert_eq!(
        a.sample,
        Sample {
            ms: 5,
            rx: 10,
            tx: 20
        }
    );
    assert_eq!(a.conn, link_of(dev, &route("010200C0", 7), "", 9).unwrap().conn);
    assert_ne!(a.conn, link_of(dev, &route("050200C0", 0), "", 9).unwrap().conn);
    // no route and no global address: no connection
    let ll = "fe800000000000000000000000000001 11 40 20 80 rmnet_data0\n";
    assert_eq!(link_of(dev, "Iface\n", ll, 5), None);
    let g6 = "20010db8000000000000000000000001 11 40 00 00 rmnet_data0\n";
    assert!(link_of(dev, "Iface\n", g6, 5).is_some());
    assert_eq!(link_of("", &route("010200C0", 0), "", 5), None);
}

/// The blocks as the core has them: this is what a gate that always read "unknown" would miss.
#[test]
fn the_switches_are_read_from_the_blocks() {
    let read = super::super::finding::switches;
    let signal = json!({"type": "ENDC", "roaming": "International"});
    let up = json!({"cellular": {"enable": 0, "roam_enable": 1, "connect_status": "ipv4_connected"}});
    let on = Some(true);
    assert_eq!(
        read(&signal, &up),
        Switches {
            roaming: on,
            registered: on,
            data_on: on,
            roam_allowed: on
        }
    );
    let off = json!({"cellular": {"enable": "0", "roam_enable": "0", "connect_status": "disconnected"}});
    let s = read(&json!({"type": "LTE", "roaming": "Home"}), &off);
    assert_eq!(
        (s.roaming, s.data_on, s.roam_allowed),
        (Some(false), Some(false), Some(false))
    );
    assert_eq!(read(&Value::Null, &Value::Null), Switches::default());
}
