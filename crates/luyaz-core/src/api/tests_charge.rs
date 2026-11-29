//! Step 9c: the charge limit and the battery estimate, u60d's with writes on.
//! One test: ownership is process-wide (`plugin::charge`), like the agent's single enforcer.

use super::tests_ops::{Dev, Shared, start};
use super::*;
use crate::plugin::charge::{self as mirror, Override, Saved};
use crate::plugin::charge_policy::Job;
use std::fs;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn call(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &str,
    body: &str,
) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let status = out[9..12].parse().unwrap();
    let json = out.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    (status, serde_json::from_str(json).unwrap_or(Value::Null))
}

async fn wait(what: &str, f: impl Fn() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never got there: {what}");
}

/// The charge writes so far: (source, stopped).
fn writes(d: &Shared) -> Vec<(String, bool)> {
    d.lock()
        .unwrap()
        .log
        .iter()
        .filter(|v| v["action"] == "power.direct_supply.set")
        .map(|v| {
            (
                v["source"].as_str().unwrap_or("").to_string(),
                v["params"]["enabled"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// Every charge write so far carried the route's mark.
fn all_marked(d: &Shared) -> bool {
    d.lock()
        .unwrap()
        .log
        .iter()
        .filter(|v| v["action"] == "power.direct_supply.set")
        .all(|v| v[mirror::ROUTE_MARK] == true)
}

async fn put(addr: std::net::SocketAddr, body: &str) -> (u16, Value) {
    call(addr, "PUT", "/api/device/charge-control", "", body).await
}

/// What the fake charger and `/control` do besides the stop flag.
#[derive(Default)]
struct Knobs {
    /// `charger_connect` in the charger list
    connect: i64,
    /// `zwrt_bsp.charger list` calls so far
    lists: u32,
    /// a resume waits this long before it lands (the interleaving step)
    resume_delay: Duration,
    /// charge writes that arrived and have not landed yet
    in_flight: u32,
    /// the next this many charge writes fail (503, nothing written)
    fail: u32,
}

type Shared2 = Arc<Mutex<Knobs>>;
type Flag = Arc<Mutex<Option<bool>>>;

/// A fake `/control` for the charge writes: a write that lands sets the stop flag ubus reports
/// (unless ubus is "silent", `None`) and is logged; a resume can be held back, a write made to
/// fail.
async fn charge_control(d: Shared, flag: Flag, k: Shared2) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = axum::Router::new().route(
        "/control",
        axum::routing::post(move |body: axum::body::Bytes| {
            let (d, flag, k) = (d.clone(), flag.clone(), k.clone());
            async move {
                let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                if req["action"] == "power.direct_supply.set" {
                    let want = req["params"]["enabled"].as_bool();
                    let delay = {
                        let mut k = k.lock().unwrap();
                        if k.fail > 0 {
                            k.fail -= 1;
                            return reply(
                                503,
                                json!({"ok": false, "error": {"code": "failed", "message": "fake: write failed"}}),
                            );
                        }
                        k.in_flight += 1;
                        if want == Some(false) {
                            k.resume_delay
                        } else {
                            Duration::ZERO
                        }
                    };
                    tokio::time::sleep(delay).await;
                    k.lock().unwrap().in_flight -= 1;
                    let mut f = flag.lock().unwrap();
                    if f.is_some() {
                        *f = want;
                    }
                }
                d.lock().unwrap().log.push(req);
                reply(200, json!({"ok": true, "result": {}}))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(l, app).await });
    format!("http://{addr}/control")
}

/// The usb input voltage (µV) the PUT reads now; `None` removes the file.
fn usb_uv(root: &std::path::Path, uv: Option<i64>) {
    let u = root.join("sys/class/power_supply/usb");
    fs::create_dir_all(&u).unwrap();
    match uv {
        Some(v) => fs::write(u.join("voltage_now"), format!("{v}\n")).unwrap(),
        None => {
            let _ = fs::remove_file(u.join("voltage_now"));
        }
    }
}

fn battery(root: &std::path::Path, capacity: u8, status: &str) {
    let b = root.join("sys/class/power_supply/battery");
    fs::create_dir_all(&b).unwrap();
    fs::write(b.join("capacity"), format!("{capacity}\n")).unwrap();
    fs::write(b.join("status"), format!("{status}\n")).unwrap();
}

#[tokio::test]
async fn charge_control_and_the_limit_with_writes_on() {
    let root = std::env::temp_dir().join(format!("u60d-charge-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/local/tmp")).unwrap();
    fs::write(
        root.join("data/local/tmp/charge_limit.json"),
        r#"{"enabled":true,"limit":80,"hysteresis":5}"#,
    )
    .unwrap();
    battery(&root, 85, "Charging");
    let d: Shared = Arc::new(Mutex::new(Dev::default()));
    // the stop flag ubus reports; None = ubus does not answer
    let stopped: Flag = Arc::new(Mutex::new(Some(false)));
    let knobs: Shared2 = Arc::new(Mutex::new(Knobs {
        connect: 1,
        ..Knobs::default()
    }));
    let url = charge_control(d.clone(), stopped.clone(), knobs.clone()).await;
    let (s2, k2) = (stopped.clone(), knobs.clone());
    let src = Sources {
        ubus: Arc::new(move |o, m, _a| {
            let r = match (o, m) {
                ("zwrt_bsp.charger", "list") => {
                    let mut k = k2.lock().unwrap();
                    k.lists += 1;
                    match *s2.lock().unwrap() {
                        Some(st) => Ok(json!({
                            "direct_power_supply_mode": if st { "enable" } else { "disable" },
                            "charger_connect": k.connect})),
                        None => Err("silent".to_string()),
                    }
                }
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
    let addr = start(c.clone()).await;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(charge::run(c.clone(), rx));

    // writes and policies on: u60d owns it
    wait("owned", crate::plugin::charge::owned).await;
    // The mirror is process-wide: another test's loop may have taken it over first, with its own
    // (missing) file, and then this loop never reads ours. Take this test's settings explicitly.
    let file = root.join("data/local/tmp/charge_limit.json");
    let ovr_file = root.join("data/luyaz/core/charge-override.json");
    mirror::use_override_file(&ovr_file);
    let mine = crate::plugin::charge::parse(fs::read_to_string(&file).ok().as_deref());
    crate::plugin::charge::save(&mine, &file).unwrap();

    // the settings as the agent left them
    let (st, b) = call(addr, "GET", "/api/device/charge-control", "", "").await;
    assert_eq!(st, 200, "{b}");
    let data = &b["data"];
    assert_eq!(
        (
            data["charge_limit_enabled"].clone(),
            data["charge_limit"].clone(),
            data["hysteresis"].clone()
        ),
        (json!(true), json!(80), json!(5))
    );
    assert_eq!(
        (data["capacity"].clone(), data["battery_status"].clone()),
        (json!(85), json!("Charging"))
    );
    assert_eq!(
        (
            data["charging_stopped"].clone(),
            data["manual_override"].clone()
        ),
        (json!(false), json!(false))
    );

    // a scheduled job's manual stop: the agent names the source; the override goes on
    let (st, b) = call(
        addr,
        "PUT",
        "/api/device/charge-control",
        "X-U60-Source: scheduler\r\n",
        r#"{"charging_stopped":true}"#,
    )
    .await;
    assert_eq!(
        (st, b["data"]["manual_override"].clone()),
        (200, json!(true)),
        "{b}"
    );
    assert_eq!(writes(&d), vec![("scheduler".to_string(), true)]);
    *stopped.lock().unwrap() = Some(true);
    // override on: the loop leaves it alone
    tx.send(Job::Limit).unwrap();
    battery(&root, 70, "Not charging");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(writes(&d).len(), 1);

    // bad settings: 400, nothing changes
    let (st, b) = call(
        addr,
        "PUT",
        "/api/device/charge-control",
        "",
        r#"{"charge_limit":300}"#,
    )
    .await;
    assert_eq!(
        (st, b["error"].clone()),
        (400, json!("limit must be 50-100"))
    );
    assert_eq!(writes(&d).len(), 1);

    // the limit off from the web (not warm): resumes (a manual stop too), override cleared, file
    // saved
    let (st, b) = call(
        addr,
        "PUT",
        "/api/device/charge-control",
        "X-U60-Source: web\r\n",
        r#"{"charge_limit_enabled":false}"#,
    )
    .await;
    assert_eq!(
        (st, b["data"]["manual_override"].clone()),
        (200, json!(false)),
        "{b}"
    );
    assert_eq!(writes(&d)[1], ("web".to_string(), false));
    assert_eq!(
        fs::read_to_string(root.join("data/local/tmp/charge_limit.json")).unwrap(),
        r#"{"enabled":false,"limit":80,"hysteresis":5}"#
    );
    *stopped.lock().unwrap() = Some(false);

    // the limit on again from the screen (no source header) at 85 %: enforced at once, as the screen
    battery(&root, 85, "Charging");
    let (st, _) = call(
        addr,
        "PUT",
        "/api/device/charge-control",
        "",
        r#"{"charge_limit_enabled":true}"#,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(writes(&d)[2], ("screen".to_string(), true));
    *stopped.lock().unwrap() = Some(true);

    // the loop: down to the band's bottom resumes, under auto
    battery(&root, 75, "Not charging");
    tx.send(Job::Limit).unwrap();
    wait("resumed", || writes(&d).len() == 4).await;
    assert_eq!(writes(&d)[3], ("auto".to_string(), false));
    *stopped.lock().unwrap() = Some(false);
    // plugged in over the limit: stops (after the agent's half second)
    battery(&root, 81, "Charging");
    tx.send(Job::PluggedIn).unwrap();
    wait("stopped", || writes(&d).len() == 5).await;
    assert_eq!(writes(&d)[4], ("auto".to_string(), true));
    // the stop flag unknown (ubus silent): nothing is written
    *stopped.lock().unwrap() = None;
    battery(&root, 60, "Not charging");
    tx.send(Job::Limit).unwrap();
    tx.send(Job::Unplugged).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(writes(&d).len(), 5);
    // unplugged while stopped: resumes for the next plug-in
    *stopped.lock().unwrap() = Some(true);
    tx.send(Job::Unplugged).unwrap();
    wait("resumed on unplug", || writes(&d).len() == 6).await;
    assert_eq!(writes(&d)[5], ("auto".to_string(), false));
    let dbg = crate::plugin::charge_policy::debug();
    assert_eq!(dbg["owner"], "u60d");
    assert_eq!(dbg["writes"][0]["why"], "unplugged");
    assert!(
        all_marked(&d),
        "every write of the route carries charge_route"
    );

    // T2 (touch-battery-charging-core §4) from here on. The same process-wide mirror and heat.
    let ovr = || mirror::current().1;
    let saved = || mirror::read_saved(&ovr_file);
    *stopped.lock().unwrap() = Some(false);
    battery(&root, 60, "Charging");

    // 1. ④ at 60 % (limit 80): saved; three limit passes write nothing
    let n = writes(&d).len();
    let (st, b) = put(addr, r#"{"charging_stopped":true}"#).await;
    assert_eq!(
        (st, b["data"]["manual_override"].clone()),
        (200, json!(true)),
        "{b}"
    );
    assert_eq!(writes(&d)[n], ("screen".to_string(), true));
    assert_eq!((ovr(), saved()), (Override::Stop, Saved::Stop));
    *stopped.lock().unwrap() = Some(true);
    battery(&root, 60, "Discharging");
    for _ in 0..3 {
        tx.send(Job::Limit).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        writes(&d).len(),
        n + 1,
        "the limit leaves a manual stop alone"
    );

    // the route's own resume through /control is not a manual resume of the heat pause, and
    // leaves the stop alone (u60d's /control reaches observe_control; the fake one does not)
    let manual_before = crate::heat::report(true)["manual_resume"].clone();
    mirror::observe_control(
        "power.direct_supply.set",
        &json!({"source": "web", "params": {"enabled": false}, mirror::ROUTE_MARK: true}),
    );
    assert_eq!(crate::heat::report(true)["manual_resume"], manual_before);
    assert_eq!(manual_before, json!(false));
    assert_eq!(ovr(), Override::Stop);
    // an outside resume (the agent, no mark) ends the stop: memory and file
    mirror::observe_control(
        "power.direct_supply.set",
        &json!({"source": "agent", "params": {"enabled": false}}),
    );
    assert_eq!((ovr(), saved()), (Override::None, Saved::Missing));

    // 3. ④ again, then unplugged: the override and the file go first, then the resume (the flag
    // still on); plugged in again over the limit, the limit acts as usual
    let n = writes(&d).len();
    let (st, _) = put(addr, r#"{"charging_stopped":true}"#).await;
    assert_eq!((st, ovr(), saved()), (200, Override::Stop, Saved::Stop));
    tx.send(Job::Unplugged).unwrap();
    wait("unplugged resumes", || writes(&d).len() == n + 2).await;
    assert_eq!(writes(&d)[n + 1], ("auto".to_string(), false));
    assert_eq!((ovr(), saved()), (Override::None, Saved::Missing));
    *stopped.lock().unwrap() = Some(false);
    battery(&root, 85, "Charging");
    tx.send(Job::PluggedIn).unwrap();
    wait("plugged in: the limit", || writes(&d).len() == n + 3).await;
    assert_eq!(writes(&d)[n + 2], ("auto".to_string(), true));
    // unplugged with the flag unknown (ubus silent): still cleared, nothing written
    mirror::set_override(Override::Stop);
    *stopped.lock().unwrap() = None;
    tx.send(Job::Unplugged).unwrap();
    wait("unplugged clears ④", || ovr() == Override::None).await;
    assert_eq!(saved(), Saved::Missing);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(writes(&d).len(), n + 3);
    // unplugged with the flag already off (T1 #4: the firmware resets it): only the clearing
    mirror::set_override(Override::FullOnce);
    *stopped.lock().unwrap() = Some(false);
    tx.send(Job::Unplugged).unwrap();
    wait("unplugged clears ③", || ovr() == Override::None).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(writes(&d).len(), n + 3);
    assert!(all_marked(&d));

    // 14. restore at start (called directly: another test's loop may own the start)
    let restore_with = |flag: Option<bool>| {
        *stopped.lock().unwrap() = flag;
        mirror::write_stop(&ovr_file).unwrap();
    };
    // still stopped: the same plug-in, the stop is back (memory; the file stays)
    restore_with(Some(true));
    super::charge::restore(&c).await;
    assert_eq!((ovr(), saved()), (Override::Stop, Saved::Stop));
    // resumed while we were down (unplugged since): dropped
    mirror::set_override(Override::None);
    restore_with(Some(false));
    super::charge::restore(&c).await;
    assert_eq!((ovr(), saved()), (Override::None, Saved::Missing));
    // ubus silent three times: kept as pending; the first fresh "not stopped" drops it
    restore_with(None);
    knobs.lock().unwrap().lists = 0;
    super::charge::restore(&c).await;
    assert_eq!(knobs.lock().unwrap().lists, 3, "three tries");
    assert_eq!((ovr(), saved()), (Override::Stop, Saved::Stop));
    mirror::settle_pending(None);
    assert_eq!(ovr(), Override::Stop, "a stale read waits");
    mirror::settle_pending(Some(false));
    assert_eq!((ovr(), saved()), (Override::None, Saved::Missing));
    // set since start (③): memory wins
    mirror::set_override(Override::FullOnce);
    restore_with(Some(true));
    super::charge::restore(&c).await;
    assert_eq!(ovr(), Override::FullOnce);
    // junk in the file: removed
    mirror::set_override(Override::None);
    fs::write(&ovr_file, "full_once\n").unwrap();
    super::charge::restore(&c).await;
    assert_eq!((ovr(), saved()), (Override::None, Saved::Missing));
    // the settings save removes a saved stop
    let (st, _) = put(addr, r#"{"charging_stopped":true}"#).await;
    assert_eq!((st, saved()), (200, Saved::Stop));
    let (st, _) = put(addr, r#"{"hysteresis":5}"#).await;
    assert_eq!((st, ovr(), saved()), (200, Override::None, Saved::Missing));

    // the heat test hook: level and plugged only, cleared at the end
    use luyaz_policy::thermal::Level;
    crate::heat::force(Some((Level::Warm, Some(true))));
    assert!(crate::heat::wants_pause());
    crate::heat::force(Some((Level::Warm, Some(false))));
    assert!(!crate::heat::wants_pause(), "not plugged: no pause");
    crate::heat::force(Some((Level::Normal, Some(true))));
    assert!(!crate::heat::wants_pause());
    // a manual resume beats warm, not critical
    crate::heat::manual_resume();
    crate::heat::force(Some((Level::Warm, Some(true))));
    assert!(!crate::heat::wants_pause(), "warm: the manual resume wins");
    crate::heat::force(Some((Level::Critical, Some(true))));
    assert!(crate::heat::wants_pause(), "critical: it does not");
    crate::heat::clear_manual_resume();

    t3_steps(T3 {
        addr,
        c: &c,
        tx: &tx,
        d: &d,
        stopped: &stopped,
        knobs: &knobs,
        root: &root,
        ovr_file: &ovr_file,
    })
    .await;
    crate::heat::force(None);
}

struct T3<'a> {
    addr: std::net::SocketAddr,
    c: &'a Compat,
    tx: &'a tokio::sync::mpsc::UnboundedSender<Job>,
    d: &'a Shared,
    stopped: &'a Flag,
    knobs: &'a Shared2,
    root: &'a std::path::Path,
    ovr_file: &'a std::path::Path,
}

/// T3 (touch-battery-charging-core §4): the lock, "plugged" read now, ③, clearing the override,
/// the heat checks on the way back to charging, the rollbacks. Same process-wide mirror and heat
/// as the scenario before it; the heat level is always forced here.
async fn t3_steps(t: T3<'_>) {
    use luyaz_policy::thermal::Level;
    let T3 {
        addr,
        c,
        tx,
        d,
        stopped,
        knobs,
        root,
        ovr_file,
    } = t;
    let ovr = || mirror::current().1;
    let saved = || mirror::read_saved(ovr_file);
    let flag = || *stopped.lock().unwrap();
    let set_flag = |v: Option<bool>| *stopped.lock().unwrap() = v;
    let len = || writes(d).len();
    let since = |n: usize| writes(d)[n..].to_vec();
    let w = |s: &str, stop: bool| (s.to_string(), stop);
    let why = || crate::plugin::charge_policy::debug()["writes"][0]["why"].clone();
    let cold = || crate::heat::force(Some((Level::Normal, Some(true))));
    let warm = || crate::heat::force(Some((Level::Warm, Some(true))));
    const STOP: &str = r#"{"charging_stopped":true}"#;
    const FULL: &str = r#"{"charging_stopped":false,"full_once":true}"#;
    const CLEAR: &str = r#"{"clear_override":true}"#;
    let ok = |(st, b): (u16, Value)| {
        assert_eq!(st, 200, "{b}");
        b
    };
    let reason = |b: &Value| b["data"]["reason"].as_str().unwrap().to_string();
    crate::heat::set_held(false);
    crate::heat::clear_manual_resume();
    mirror::set_override(Override::None);
    set_flag(Some(false));
    battery(root, 60, "Charging");
    // plugged in (T5: `reason` needs it), until step 12 sets its own
    usb_uv(root, Some(5_210_000));
    cold();
    ok(put(
        addr,
        r#"{"charge_limit_enabled":true,"charge_limit":80,"hysteresis":5}"#,
    )
    .await);

    // 4. warm, the heat holding a stop: ③ writes nothing (it waits for the pause, the reply says
    // so: `reason` heat); cooled, the heat gives back what it held
    assert_eq!(reason(&ok(put(addr, STOP).await)), "manual");
    warm();
    tx.send(Job::Heat).unwrap();
    wait("the heat holds the stop", crate::heat::held).await;
    let n = len();
    let b = ok(put(addr, FULL).await);
    assert_eq!(b["data"]["override"], "full_once", "{b}");
    assert_eq!(reason(&b), "heat", "{b}");
    assert_eq!(len(), n, "③ waits for the heat pause");
    assert_eq!((ovr(), saved()), (Override::FullOnce, Saved::Missing));
    cold();
    tx.send(Job::Heat).unwrap();
    wait("cooled: resumed", || len() == n + 1).await;
    assert_eq!(
        (since(n), why()),
        (vec![w("auto", false)], json!("heat_over"))
    );

    // 5. cold: ③ resumes at once, marked, and is no manual resume; warm after it still stops
    ok(put(addr, STOP).await);
    let n = len();
    assert_eq!(reason(&ok(put(addr, FULL).await)), "full_once");
    assert_eq!(since(n), vec![w("screen", false)]);
    assert!(all_marked(d));
    assert_eq!(crate::heat::report(true)["manual_resume"], json!(false));
    warm();
    tx.send(Job::Heat).unwrap();
    wait("warm: stopped", || len() == n + 2).await;
    assert_eq!(since(n + 1), vec![w("auto", true)]);
    assert_eq!(ovr(), Override::FullOnce);
    cold();
    tx.send(Job::Heat).unwrap();
    wait("cooled again", || len() == n + 3).await;
    wait("held no more", || !crate::heat::held()).await;

    // 6. ④, then clearing it at 60 % (limit 80): the limit resumes; the file goes first
    ok(put(addr, STOP).await);
    let n = len();
    let b = ok(put(addr, CLEAR).await);
    assert_eq!(b["data"]["override"], "none");
    assert_eq!(since(n), vec![w("screen", false)]);
    assert_eq!((ovr(), saved()), (Override::None, Saved::Missing));

    // 7. warm, the heat holding a stop: the limit off resumes nothing and is no manual resume
    // (R3-6); ④ cleared with the limit off, still warm: nothing either. Cooled, the heat gives
    // back what it held (it did not stay held for nothing).
    ok(put(addr, STOP).await);
    warm();
    tx.send(Job::Heat).unwrap();
    wait("held again", crate::heat::held).await;
    let n = len();
    ok(put(addr, r#"{"charge_limit_enabled":false}"#).await);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(len(), n, "the limit off waits for the heat pause");
    assert!(crate::heat::held());
    assert_eq!(crate::heat::report(true)["manual_resume"], json!(false));
    ok(put(addr, STOP).await);
    ok(put(addr, CLEAR).await);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        since(n),
        vec![w("screen", true)],
        "clear, limit off, warm: no resume"
    );
    assert_eq!(ovr(), Override::None);
    cold();
    tx.send(Job::Heat).unwrap();
    wait("cooled: the heat gives back", || len() == n + 2).await;
    assert_eq!(since(n + 1), vec![w("auto", false)]);
    assert!(!crate::heat::held());
    ok(put(addr, r#"{"charge_limit_enabled":true}"#).await);
    assert_eq!(flag(), Some(false));

    // 7b. ④ outlives a heat pause (D4): warm takes over its stop, cooled gives nothing back; ④
    // stays on, the charger stopped, the heat no longer holding it
    ok(put(addr, STOP).await);
    warm();
    tx.send(Job::Heat).unwrap();
    wait("④ held by the heat", crate::heat::held).await;
    let n = len();
    cold();
    tx.send(Job::Heat).unwrap();
    wait("cooled: held no more", || !crate::heat::held()).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(since(n), vec![], "cooled with ④: no resume");
    assert_eq!(
        (ovr(), saved(), flag()),
        (Override::Stop, Saved::Stop, Some(true))
    );
    assert_eq!(crate::heat::report(true)["manual_resume"], json!(false));
    ok(put(addr, CLEAR).await);
    assert_eq!(since(n), vec![w("screen", false)]);

    // 8. stopped at 60 %, plugged in, ④ during the half second: the job reads the override after
    // it (D6) and does not resume
    set_flag(Some(true));
    let slow = c.clone().with_clock(4);
    let n = len();
    let job = tokio::spawn(async move { super::charge::execute(&slow, Job::PluggedIn).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    ok(put(addr, STOP).await);
    job.await.unwrap();
    assert_eq!(
        since(n),
        vec![w("screen", true)],
        "no resume after the sleep"
    );

    // 9. a job's resume on its way when ④ comes (B1): ④ waits for it and is the last word
    for heat in [false, true] {
        mirror::set_override(Override::None);
        set_flag(Some(true));
        knobs.lock().unwrap().resume_delay = Duration::from_millis(200);
        let n = len();
        if heat {
            // cooled with the heat holding the stop: it gives it back
            crate::heat::set_held(true);
            tx.send(Job::Heat).unwrap();
        } else {
            // at the band's bottom: the limit resumes
            tx.send(Job::Limit).unwrap();
        }
        wait("a resume on its way", || {
            knobs.lock().unwrap().in_flight == 1
        })
        .await;
        ok(put(addr, STOP).await);
        knobs.lock().unwrap().resume_delay = Duration::ZERO;
        assert_eq!(
            since(n),
            vec![w("auto", false), w("screen", true)],
            "heat {heat}"
        );
        assert_eq!((flag(), ovr()), (Some(true), Override::Stop), "heat {heat}");
    }
    assert!(!crate::heat::held());

    // 10. a write that fails puts the override (and the file) back as they were
    mirror::set_override(Override::None);
    let n = len();
    knobs.lock().unwrap().fail = 1;
    let (st, b) = put(addr, STOP).await;
    assert_ne!(st, 200, "{b}");
    assert_eq!((ovr(), saved(), len()), (Override::None, Saved::Missing, n));
    ok(put(addr, STOP).await);
    knobs.lock().unwrap().fail = 1;
    assert_ne!(put(addr, STOP).await.0, 200);
    assert_eq!(
        (ovr(), saved()),
        (Override::Stop, Saved::Stop),
        "Stop → ④ failed"
    );
    knobs.lock().unwrap().fail = 1;
    assert_ne!(put(addr, FULL).await.0, 200);
    assert_eq!(
        (ovr(), saved()),
        (Override::Stop, Saved::Stop),
        "Stop → ③ failed"
    );

    // 11. /data not writable (a directory where the tmp file goes: root is not stopped by modes)
    mirror::set_override(Override::None);
    let limit_file = root.join("data/local/tmp/charge_limit.json");
    let limit_tmp = limit_file.with_extension("json.tmp");
    fs::create_dir_all(&limit_tmp).unwrap();
    let (before, text) = (
        mirror::current().0,
        fs::read_to_string(&limit_file).unwrap(),
    );
    let (st, b) = put(addr, r#"{"charge_limit":90}"#).await;
    assert_eq!((st, b["ok"].clone()), (500, json!(false)), "{b}");
    assert_eq!(mirror::current().0, before, "memory unchanged");
    assert_eq!(fs::read_to_string(&limit_file).unwrap(), text);
    fs::remove_dir_all(&limit_tmp).unwrap();
    // ④ cannot save: 500 and the device is not written
    let ovr_tmp = ovr_file.with_extension("json.tmp");
    fs::create_dir_all(&ovr_tmp).unwrap();
    let n = len();
    assert_eq!(put(addr, STOP).await.0, 500);
    assert_eq!((len(), ovr()), (n, Override::None));
    fs::remove_dir_all(&ovr_tmp).unwrap();
    // clearing cannot remove the file: 500, the override stays
    ok(put(addr, STOP).await);
    fs::remove_file(ovr_file).unwrap();
    fs::create_dir_all(ovr_file.join("x")).unwrap();
    let n = len();
    assert_eq!(put(addr, CLEAR).await.0, 500);
    assert_eq!((len(), ovr()), (n, Override::Stop));
    // new settings cannot remove it either: 500, the settings not saved
    let before = mirror::current().0;
    assert_eq!(put(addr, r#"{"charge_limit":90}"#).await.0, 500);
    assert_eq!(
        (len(), ovr(), mirror::current().0),
        (n, Override::Stop, before)
    );
    fs::remove_dir_all(ovr_file).unwrap();
    mirror::set_override(Override::None);

    // 12. not plugged in: ③④ are 409 and do nothing
    knobs.lock().unwrap().connect = 0;
    let n = len();
    for body in [STOP, FULL] {
        let (st, b) = put(addr, body).await;
        assert_eq!(
            (st, b["unplugged"].clone()),
            (409, json!(true)),
            "{body}: {b}"
        );
        assert!(b["error"].is_string() && b["error_en"] == "not plugged in");
    }
    // connected, but the usb input near 0 V: not plugged either
    knobs.lock().unwrap().connect = 1;
    usb_uv(root, Some(20_000));
    assert_eq!(put(addr, STOP).await.0, 409);
    assert_eq!((len(), ovr()), (n, Override::None));
    // just plugged in: the voltage is read now, not from the battery block (B2)
    usb_uv(root, Some(5_210_000));
    let b = ok(put(addr, STOP).await);
    assert_eq!(b["data"]["plugged"], true);
    // the limit off: ③ is 400 and does nothing
    ok(put(addr, r#"{"charge_limit_enabled":false}"#).await);
    let n = len();
    let (st, b) = put(addr, FULL).await;
    assert_eq!((st, b["limit_off"].clone()), (400, json!(true)), "{b}");
    assert_eq!((len(), ovr()), (n, Override::None));
    ok(put(addr, r#"{"charge_limit_enabled":true}"#).await);
    usb_uv(root, None);

    // the battery % unreadable: `reason` unknown, not worked out from 0 %
    usb_uv(root, Some(5_210_000));
    fs::remove_file(root.join("sys/class/power_supply/battery/capacity")).unwrap();
    let (st, b) = call(addr, "GET", "/api/device/charge-control", "", "").await;
    assert_eq!(
        (st, reason(&b), b["data"]["capacity"].clone()),
        (200, "unknown".to_string(), json!(0)),
        "{b}"
    );
    battery(root, 60, "Charging");
    let b = call(addr, "GET", "/api/device/charge-control", "", "")
        .await
        .1;
    assert_eq!(reason(&b), "none", "{b}");

    // 13. GET with ubus silent: 200, reason unknown, charging_stopped false as the web reads it,
    // plugged unknown
    set_flag(None);
    let (st, b) = call(addr, "GET", "/api/device/charge-control", "", "").await;
    assert_eq!(st, 200);
    assert_eq!(
        (
            b["data"]["charging_stopped"].clone(),
            b["data"]["plugged"].clone()
        ),
        (json!(false), Value::Null)
    );
    assert_eq!(reason(&b), "unknown", "{b}");
    usb_uv(root, None);
    set_flag(Some(false));

    // 15. ④ and new settings at once: whichever goes first, the override and the flag agree
    for _ in 0..5 {
        mirror::set_override(Override::None);
        set_flag(Some(false));
        let (a, b) = tokio::join!(put(addr, STOP), put(addr, r#"{"charge_limit":80}"#));
        ok(a);
        ok(b);
        assert_eq!(
            ovr() == Override::Stop,
            flag() == Some(true),
            "{:?} {:?}",
            ovr(),
            flag()
        );
    }
    mirror::set_override(Override::None);

    // the real /control (`write::handle` → observe_control): the route's marked resume is no
    // manual resume and leaves ④; an outside resume without any source ends ④; the web's
    // unmarked one is a manual resume, as before
    crate::heat::clear_manual_resume();
    let resume = json!({"action": "power.direct_supply.set", "source": "web",
        "params": {"enabled": false}, mirror::ROUTE_MARK: true});
    mirror::set_override(Override::Stop);
    assert_eq!(
        crate::server::charge_write_for_test(resume.clone()).await,
        200
    );
    assert_eq!(crate::heat::report(true)["manual_resume"], json!(false));
    assert_eq!((ovr(), saved()), (Override::Stop, Saved::Stop));
    let mut unmarked = resume.clone();
    unmarked.as_object_mut().unwrap().remove(mirror::ROUTE_MARK);
    let mut no_source = unmarked.clone();
    no_source.as_object_mut().unwrap().remove("source");
    assert_eq!(crate::server::charge_write_for_test(no_source).await, 200);
    assert_eq!((ovr(), saved()), (Override::None, Saved::Missing));
    assert_eq!(crate::heat::report(true)["manual_resume"], json!(false));
    assert_eq!(crate::server::charge_write_for_test(unmarked).await, 200);
    assert_eq!(crate::heat::report(true)["manual_resume"], json!(true));
    crate::heat::clear_manual_resume();

    // a restore pending (ubus silent at start), settled by the real policy tick: a stale charger
    // block waits, the first fresh one saying "not stopped" ends the stop
    use crate::block::{BlockSpec, Hub, NoSink};
    let hub = Hub::new(
        vec![
            BlockSpec::new(
                "battery",
                "zwrt_bsp.battery",
                "list",
                Duration::from_secs(5),
            ),
            BlockSpec::new(
                "charger",
                "zwrt_bsp.charger",
                "list",
                Duration::from_secs(5),
            ),
        ],
        Box::new(NoSink),
    );
    set_flag(None);
    mirror::write_stop(ovr_file).unwrap();
    super::charge::restore(c).await;
    assert_eq!((ovr(), saved()), (Override::Stop, Saved::Stop));
    let now = tokio::time::Instant::now();
    hub.record(
        "battery",
        Ok(json!({"charger_connect": 1, "chg_uv": 5_210_000})),
        now,
    );
    crate::plugin::charge_policy::tick(&hub);
    assert_eq!(ovr(), Override::Stop, "no charger block yet: waits");
    hub.record(
        "charger",
        Ok(json!({"direct_supply": {"enabled": false}})),
        now,
    );
    crate::plugin::charge_policy::tick(&hub);
    assert_eq!((ovr(), saved()), (Override::None, Saved::Missing));
    set_flag(Some(false));
}

/// Heat care's pause (thermal-care §4.2): stops, takes over a stop already there, gives back only
/// what it held, and leaves charging stopped when the active limit wants that.
#[test]
fn heat_pause_writes_only_what_it_owns() {
    use super::charge::heat_step;
    // wants a pause: stop, or hold the stop already there
    assert_eq!(
        heat_step(true, false, false, false, false),
        (Some(false), true)
    );
    assert_eq!(heat_step(true, false, true, false, false), (None, true));
    assert_eq!(heat_step(true, true, true, false, false), (None, true));
    // a pause it held is over: resume
    assert_eq!(
        heat_step(false, true, true, false, false),
        (Some(true), false)
    );
    // ... unless the limit wants it stopped, or something else resumed it already
    assert_eq!(heat_step(false, true, true, true, false), (None, false));
    assert_eq!(heat_step(false, true, false, false, false), (None, false));
    // ... or ④ is on: the owner's stop outlives the pause (D4)
    assert_eq!(heat_step(false, true, true, false, true), (None, false));
    // never held: a stop is the limit's or the owner's, left alone
    assert_eq!(heat_step(false, false, true, false, false), (None, false));
    // warm with ④ on: the heat takes over its stop, writes nothing
    assert_eq!(heat_step(true, false, true, false, true), (None, true));
    assert_eq!(heat_step(true, true, true, false, true), (None, true));
}
