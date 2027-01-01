//! The executor's choice between Hold and Cut, step order and fallbacks, against a temp device
//! root and a fake `/control` that notes what `restrict_chg` said at the moment of each Cut write.
//! The Hold engine is per test thread here, so these do not touch the process-wide charge tests.

use super::*;
use crate::api::{Sources, control};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// (Cut written on?, `restrict_chg` read at that moment)
type Events = Arc<Mutex<Vec<(bool, String)>>>;

struct Rig {
    root: PathBuf,
    c: Compat,
    cut: Arc<Mutex<bool>>,
    events: Events,
}

fn node(root: &Path, n: &str) -> String {
    fs::read_to_string(root.join("sys/class/qcom-battery").join(n))
        .unwrap_or_default()
        .trim()
        .to_string()
}

async fn rig(name: &str, type_word: &str, cur: u64) -> Rig {
    let root = std::env::temp_dir().join(format!("u60d-hrig-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for d in [
        "sys/class/qcom-battery",
        "sys/class/power_supply/usb",
        "sys/class/power_supply/battery",
        "data/luyaz/core",
    ] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    let w = |p: &str, v: &str| fs::write(root.join(p), v).unwrap();
    w("sys/class/qcom-battery/restrict_cur", &format!("{cur}\n"));
    w("sys/class/qcom-battery/restrict_chg", "0\n");
    w("sys/class/power_supply/usb/online", "1\n");
    w("sys/class/power_supply/usb/voltage_now", "9000000\n");
    w("sys/class/power_supply/battery/capacity", "85\n");
    w("sys/class/power_supply/battery/status", "Charging\n");
    set_battery_ua(&root, 4_500_000);
    set_type(&root, type_word);
    let cut = Arc::new(Mutex::new(false));
    let events: Events = Arc::default();
    let url = fake_control(root.clone(), cut.clone(), events.clone()).await;
    let cut2 = cut.clone();
    let src = Sources {
        ubus: Arc::new(move |o, m, _a| {
            let r = match (o, m) {
                ("zwrt_bsp.charger", "list") => Ok(json!({
                    "direct_power_supply_mode": if *cut2.lock().unwrap() { "enable" } else { "disable" },
                    "charger_connect": 1})),
                _ => Err("not faked".to_string()),
            };
            Box::pin(async move { r })
        }),
        control: Arc::new(control::Client::new(url, None)),
        ..Sources::none()
    };
    let c = Compat::new(root.to_str().unwrap(), src)
        .with_writes(true)
        .with_clock(1000);
    Rig {
        root,
        c,
        cut,
        events,
    }
}

fn set_type(root: &Path, word: &str) {
    fs::write(
        root.join("sys/class/power_supply/usb/usb_type"),
        format!("Unknown SDP DCP CDP ACA C [{word}] PD_DRP BrickID\n"),
    )
    .unwrap();
}

fn set_battery_ua(root: &Path, ua: i64) {
    fs::write(
        root.join("sys/class/power_supply/battery/current_now"),
        format!("{ua}\n"),
    )
    .unwrap();
}

async fn fake_control(root: PathBuf, cut: Arc<Mutex<bool>>, events: Events) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = axum::Router::new().route(
        "/control",
        axum::routing::post(move |body: axum::body::Bytes| {
            let (root, cut, events) = (root.clone(), cut.clone(), events.clone());
            async move {
                let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                if req["action"] == "power.direct_supply.set" {
                    let on = req["params"]["enabled"].as_bool().unwrap();
                    *cut.lock().unwrap() = on;
                    events.lock().unwrap().push((on, node(&root, "restrict_chg")));
                }
                reply(200, json!({"ok": true, "result": {}}))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(l, app).await });
    format!("http://{addr}/control")
}

fn nodes(r: &Rig) -> (String, String) {
    (node(&r.root, "restrict_chg"), node(&r.root, "restrict_cur"))
}

fn cut_events(r: &Rig) -> Vec<(bool, String)> {
    r.events.lock().unwrap().clone()
}

#[tokio::test]
async fn a_pd_charger_is_held_not_cut_and_released_to_the_saved_cap() {
    let r = rig("pd", "PD", 640_000).await;
    assert!(set_charging(&r.c, "auto", false, "limit", 90).await);
    assert_eq!(nodes(&r), ("1".into(), "0".into()));
    assert!(cut_events(&r).is_empty(), "no Cut write at all");
    assert!(hold::engaged());
    // "stopped" for the limit and the reply: a Hold counts, the vendor flag stays off
    let ch = charger_now(&r.c).await;
    assert_eq!((ch.stopped, ch.cut), (Some(true), Some(false)));
    let (_, v) = current_reply(&r.c).await;
    assert_eq!(v["data"]["stop_mode"], "hold");
    assert_eq!(v["data"]["charging_stopped"], true);
    // resume: both nodes back, the saved value (not a constant), and no Cut write for a flag that
    // was never on
    assert!(set_charging(&r.c, "auto", true, "limit", 90).await);
    assert_eq!(nodes(&r), ("0".into(), "640000".into()));
    assert!(cut_events(&r).is_empty());
    assert!(!hold::engaged());
}

#[tokio::test]
async fn pps_and_unproven_chargers_are_cut() {
    for word in ["PD_PPS", "DCP", "SDP", "Unknown"] {
        let r = rig(&format!("cut-{word}"), word, 1_000_000).await;
        assert!(set_charging(&r.c, "auto", false, "limit", 90).await);
        assert_eq!(cut_events(&r), vec![(true, "0".into())], "{word}");
        assert_eq!(nodes(&r), ("0".into(), "1000000".into()), "{word}: untouched");
        assert!(!hold::engaged());
        let (_, v) = current_reply(&r.c).await;
        assert_eq!(v["data"]["stop_mode"], "cut", "{word}");
        assert_eq!(v["data"]["hold_allowed"], false, "{word}");
    }
}

#[tokio::test]
async fn heat_always_cuts_and_takes_a_hold_over_cut_first() {
    // nothing engaged, a PD charger: the heat stop is a Cut, the nodes never touched
    let r = rig("heat-cold", "PD", 1_000_000).await;
    assert!(set_charging(&r.c, "auto", false, "heat", 90).await);
    assert_eq!(cut_events(&r), vec![(true, "0".into())]);
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
    assert!(!hold::engaged());

    // a Hold engaged by the limit, then the heat wants a pause: Cut on while the Hold is still
    // on, then the Hold released (no charging window between)
    let r = rig("heat-hold", "PD", 1_000_000).await;
    assert!(set_charging(&r.c, "auto", false, "limit", 90).await);
    assert!(hold::engaged());
    assert!(set_charging(&r.c, "auto", false, "heat", 90).await);
    assert_eq!(cut_events(&r), vec![(true, "1".into())], "engage Cut before releasing Hold");
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
    assert!(!hold::engaged() && *r.cut.lock().unwrap());
    // the limit's own pass while the heat holds: stays Cut, never goes back to Hold
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 90, true, Instant::now()).await;
    assert_eq!(nodes(&r).0, "0");
    assert_eq!(cut_events(&r).len(), 1);
    // the heat is over, the limit still stops: Cut → Hold, engaged before the Cut is released
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 90, false, Instant::now()).await;
    assert_eq!(nodes(&r).0, "1");
    assert_eq!(
        cut_events(&r),
        vec![(true, "1".into()), (false, "1".into())],
        "Hold on before the Cut goes off"
    );
    assert!(hold::engaged() && !*r.cut.lock().unwrap());
}

#[tokio::test]
async fn a_charger_change_while_stopped_switches_engage_first() {
    let r = rig("swap", "PD", 1_000_000).await;
    assert!(set_charging(&r.c, "auto", false, "limit", 90).await);
    // PD → PPS: Cut on while the Hold is still engaged, then the Hold goes
    set_type(&r.root, "PD_PPS");
    hold::with(|e| e.new_charger());
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 90, false, Instant::now()).await;
    assert_eq!(cut_events(&r), vec![(true, "1".into())]);
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
    assert!(!hold::engaged() && *r.cut.lock().unwrap());
    // PPS → PD: Hold on, then the Cut released
    set_type(&r.root, "PD");
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 90, false, Instant::now()).await;
    assert_eq!(cut_events(&r), vec![(true, "1".into()), (false, "1".into())]);
    assert_eq!(nodes(&r), ("1".into(), "0".into()));
    // unplugged: everything released, the saved cap back
    assert!(set_charging(&r.c, "auto", true, "unplugged", 90).await);
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
}

#[tokio::test]
async fn a_hold_that_does_not_take_is_reasserted_then_becomes_a_cut() {
    let r = rig("lost", "PD", 1_000_000).await;
    assert!(set_charging(&r.c, "auto", false, "limit", 90).await);
    // the battery keeps charging (+2.3 A): the cap did not take
    set_battery_ua(&r.root, 2_300_000);
    let t0 = Instant::now();
    let mut i = 0u64;
    while hold::engaged() && i < 80 {
        let ch = charger_now(&r.c).await;
        maintain(&r.c, "auto", &ch, 90, false, t0 + Duration::from_secs(20 + 5 * i)).await;
        i += 1;
    }
    assert!(!hold::engaged(), "gave up after {i} passes");
    // the Cut went on while the Hold was still on, and nothing ever charged in between
    assert_eq!(cut_events(&r), vec![(true, "1".into())]);
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
    assert!(hold::with(|e| e.given_up()));
    // further passes stay Cut
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 90, false, t0 + Duration::from_secs(900)).await;
    assert_eq!(cut_events(&r).len(), 1);
    assert!(!hold::engaged());
}

#[tokio::test]
async fn a_hold_that_cannot_be_written_falls_back_to_cut_not_to_charging() {
    let r = rig("nowrite", "PD", 1_000_000).await;
    let chg = r.root.join("sys/class/qcom-battery/restrict_chg");
    fs::remove_file(&chg).unwrap();
    fs::create_dir(&chg).unwrap();
    assert!(set_charging(&r.c, "auto", false, "limit", 90).await);
    assert_eq!(cut_events(&r).len(), 1, "Cut instead");
    assert!(cut_events(&r)[0].0);
    assert!(!hold::engaged());
    assert!(hold::with(|e| e.given_up()), "not retried every pass");
}

#[tokio::test]
async fn a_leftover_hold_is_cleaned_when_the_executor_starts() {
    let r = rig("start", "PD", 1_000_000).await;
    let fs = hold_fs(&r.c);
    hold::with(|e| e.engage_hold(&fs, Instant::now())).unwrap();
    assert_eq!(nodes(&r).0, "1");
    // the process "restarts": a new engine, the nodes and the journal remain
    hold::with(|e| *e = hold::Engine::default());
    assert_eq!(hold::clean_at_start(&fs), hold::Cleaned::Restored);
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
}

fn set_capacity(r: &Rig, n: u8) {
    fs::write(
        r.root.join("sys/class/power_supply/battery/capacity"),
        format!("{n}\n"),
    )
    .unwrap();
}

/// What `owner_wrote` recorded under this test's own `why` (the record is process-wide).
fn recorded(why: &str) -> Vec<bool> {
    policy::debug()["writes"]
        .as_array()
        .map_or(Vec::new(), |w| {
            w.iter()
                .filter(|e| e["why"] == why)
                .map(|e| e["allow"].as_bool().unwrap())
                .collect()
        })
}

#[tokio::test]
async fn a_hand_over_is_not_recorded_as_a_resume() {
    let r = rig("rec", "PD", 1_000_000).await;
    set_capacity(&r, 80);
    // Cut → Hold: only the engaging of the Hold is recorded (stop = false), not the Cut's release
    assert!(set_charging(&r.c, "auto", false, "rec_a", 95).await);
    assert!(hold::engaged());
    assert_eq!(recorded("rec_a"), vec![false]);
    let ch = charger_now(&r.c).await;
    assert!(stop_to(&r.c, "auto", "rec_b", Want::OverLimit, &ch).await);
    // Hold → Cut: the Cut is recorded, the Hold's release is not
    assert_eq!(recorded("rec_b"), vec![false]);
    let ch = charger_now(&r.c).await;
    assert!(stop_to(&r.c, "auto", "rec_c", Want::Stop, &ch).await);
    assert_eq!(recorded("rec_c"), vec![false]);
    // a real resume is recorded as one
    assert!(set_charging(&r.c, "auto", true, "rec_d", 95).await);
    assert_eq!(recorded("rec_d"), vec![true]);
}

#[tokio::test]
async fn above_the_limit_cuts_then_holds_at_the_limit_with_a_point_of_slack() {
    let r = rig("over", "PD", 1_000_000).await;
    // 97 % on an 80 % limit, PD charger: Cut (the battery comes down), nodes untouched
    set_capacity(&r, 97);
    assert!(set_charging(&r.c, "auto", false, "plugged_in", 80).await);
    assert_eq!(cut_events(&r), vec![(true, "0".into())]);
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
    let (_, v) = current_reply(&r.c).await;
    assert_eq!(v["data"]["stop_mode"], "cut");
    // still above: stays Cut
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 80, false, Instant::now()).await;
    assert_eq!(cut_events(&r).len(), 1);
    assert!(!hold::engaged());
    // 81 %: still above the limit, not yet
    set_capacity(&r, 81);
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 80, false, Instant::now()).await;
    assert!(!hold::engaged());
    // 80 %: Hold on first, then the Cut released
    set_capacity(&r, 80);
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 80, false, Instant::now()).await;
    assert_eq!(cut_events(&r), vec![(true, "0".into()), (false, "1".into())]);
    assert_eq!(nodes(&r).0, "1");
    assert!(hold::engaged() && !*r.cut.lock().unwrap());
    // Hold at 81 %: stays; at 82 %: Cut on while the Hold is still on, then the Hold released
    set_capacity(&r, 81);
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 80, false, Instant::now()).await;
    assert!(hold::engaged());
    assert_eq!(cut_events(&r).len(), 2);
    set_capacity(&r, 82);
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 80, false, Instant::now()).await;
    assert_eq!(cut_events(&r)[2], (true, "1".into()));
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
    assert!(!hold::engaged());
}

#[tokio::test]
async fn charging_up_to_the_limit_holds_and_pps_is_cut_all_the_way() {
    let r = rig("up", "PD", 1_000_000).await;
    set_capacity(&r, 80);
    assert!(set_charging(&r.c, "auto", false, "limit", 80).await);
    assert_eq!(nodes(&r), ("1".into(), "0".into()));
    assert!(cut_events(&r).is_empty());
    // PPS: Cut at 80 and at 97
    for cap in [80, 97] {
        let r = rig(&format!("pps{cap}"), "PD_PPS", 1_000_000).await;
        set_capacity(&r, cap);
        assert!(set_charging(&r.c, "auto", false, "limit", 80).await);
        assert_eq!(cut_events(&r), vec![(true, "0".into())]);
        assert!(!hold::engaged());
    }
}

#[tokio::test]
async fn a_cut_stays_a_cut_when_the_charger_stops_showing_pd() {
    let r = rig("notpd", "PD", 1_000_000).await;
    set_capacity(&r, 97);
    assert!(set_charging(&r.c, "auto", false, "limit", 80).await);
    set_type(&r.root, "PD_PPS");
    set_capacity(&r, 80);
    let ch = charger_now(&r.c).await;
    maintain(&r.c, "auto", &ch, 80, false, Instant::now()).await;
    assert!(!hold::engaged());
    assert_eq!(nodes(&r), ("0".into(), "1000000".into()));
    assert_eq!(cut_events(&r).len(), 1, "no switch; it resumes at the band's bottom");
}
