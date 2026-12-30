//! The screen's writes against a mock `/control` that also plays the modem: what goes to
//! `/control` (action, source, session), what the screen gets back, and what GET /api/netinfo shows.

use super::*;
use std::fs;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The modem and the APN lists as the fake ubus answers them; `/control` writes change them.
#[derive(Default)]
pub(super) struct Dev {
    pub(super) serving: (u16, u16),
    pub(super) manual_mode: bool,
    result: String,
    connected: bool,
    /// what netselect.register does: Some(true) takes, Some(false) fails, None hangs
    register_takes: Option<bool>,
    scan_polls: u32,
    pub(super) manual_apns: Vec<Value>,
    /// action → the replies it gets first (then ok)
    script: std::collections::HashMap<String, Vec<(u16, Value)>>,
    pub(super) log: Vec<Value>,
    pub(super) apn_mode: i64,
    /// how an `apn.use` transaction ends (None: confirmed)
    pub(super) txn_end: Option<String>,
}

pub(super) type Shared = Arc<Mutex<Dev>>;

fn ok(result: Value) -> (u16, Value) {
    (200, json!({"ok": true, "result": result}))
}

/// One `/control` request: logged, scripted or played.
fn control(d: &Shared, req: &Value) -> (u16, Value) {
    let mut d = d.lock().unwrap();
    d.log.push(req.clone());
    let action = req["action"].as_str().unwrap_or("").to_string();
    if let Some(r) = d.script.get_mut(&action).filter(|v| !v.is_empty()) {
        return r.remove(0);
    }
    match action.as_str() {
        "netselect.session.open" => ok(json!({"session": "s1"})),
        "netselect.register" => {
            let t = req["params"]["mcc_mnc"].as_str().unwrap_or("").to_string();
            match d.register_takes {
                Some(true) => {
                    d.serving = (t[..3].parse().unwrap(), t[3..].parse().unwrap());
                    d.manual_mode = true;
                    d.result = "manual_success".into();
                }
                Some(false) => {
                    d.manual_mode = true;
                    d.result = "manual_fail".into();
                }
                None => {}
            }
            ok(json!({}))
        }
        "netselect.auto" => {
            d.manual_mode = false;
            ok(json!({}))
        }
        "cellular.redial" => {
            d.connected = true;
            ok(json!({}))
        }
        "netselect.scan" => {
            d.scan_polls = 2;
            d.connected = false;
            ok(json!({}))
        }
        // the switch as one transaction (second phase D3): played as taken, then how it ends
        "apn.use" => {
            let p = &req["params"];
            if p["auto"] == true {
                d.apn_mode = 0;
            } else {
                d.apn_mode = 1;
                let id = p["profile_id"].as_str().unwrap_or("").to_string();
                for a in d.manual_apns.iter_mut() {
                    a["isEnable"] = json!(a["profileId"] == id.as_str());
                }
            }
            (200, json!({"ok": true, "result": {}, "op": {"op_id": req["op_id"], "phase": "verifying"}}))
        }
        "op.status" => ok(json!({"op_id": req["params"]["op_id"], "phase": d.txn_end.clone().unwrap_or_else(|| "confirmed".into())})),
        "apn.add" => {
            let mut p = req["params"].clone();
            let n = d.manual_apns.len() + 1;
            d.manual_apns.push(
                json!({"profileId": format!("manu{n}"), "profilename": p["name"].take(),
                "wanapn": p["apn"].take(), "pdpType": p["pdp_type"].take(), "isEnable": false}),
            );
            ok(json!({}))
        }
        _ => ok(json!({})),
    }
}

pub(super) fn ubus(d: &Shared, obj: &str, m: &str) -> Result<Value, String> {
    let mut d = d.lock().unwrap();
    Ok(match (obj, m) {
        ("zte_nwinfo_api", "nwinfo_get_netinfo") => json!({
            "rmcc": d.serving.0, "rmnc": d.serving.1, "simcard_roam": "Roaming", "network_type": "SA",
            "net_select_mode": if d.manual_mode { "manual_select" } else { "auto_select" }}),
        ("zte_nwinfo_api", "nwinfo_m_netselect_result") => json!({"result": d.result}),
        ("zte_nwinfo_api", "nwinfo_m_netselect_status") => {
            if d.scan_polls > 0 {
                d.scan_polls -= 1;
                json!({"m_netselect_status": "manual_selecting"})
            } else {
                json!({"m_netselect_status": "manual_selected"})
            }
        }
        ("zte_nwinfo_api", "nwinfo_m_netselect_contents") => json!({"m_netselect_contents":
            "2,NTT DOCOMO,DOCOMO,44010,7;1,SoftBank,SoftBank,44020,7"}),
        ("zwrt_data", "get_wwaniface") => json!({"connect_status":
            if d.connected { "ipv4_ipv6_connected" } else { "disconnected" }}),
        ("zwrt_zte_mdm.api", "get_sim_info") => {
            json!({"sim_states": "modem_init_complete", "sim_iccid": "8981000000000000001F",
                "sim_imsi": "440100000000001"})
        }
        ("zwrt_apn_object", "get_apn_mode") => json!({"apn_mode": d.apn_mode}),
        ("zwrt_apn_object", "get_auto_apn_list") => json!({"apnListArray": [
            {"profilename": "Docomo", "wanapn": "spmode.ne.jp", "pdpType": 3, "profileId": "auto1", "isEnable": true},
            {"profilename": "Other", "wanapn": "other.example", "pdpType": 3, "profileId": "auto2", "isEnable": false}]}),
        ("zwrt_apn_object", "get_manu_apn_list") => json!({"apnListArray": d.manual_apns}),
        _ => return Err(format!("{obj} {m}: not faked")),
    })
}

/// A mock `/control` on loopback.
pub(super) async fn control_server(d: Shared) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = axum::Router::new()
        .route(
            "/control",
            post(|State(d): State<Shared>, body: Bytes| async move {
                let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let (s, v) = control(&d, &req);
                reply(s, v)
            }),
        )
        .with_state(d);
    tokio::spawn(async move { axum::serve(l, app).await });
    format!("http://{addr}/control")
}

async fn setup(name: &str, dev: Dev) -> (std::path::PathBuf, Shared, Compat) {
    let root = std::env::temp_dir().join(format!("u60d-ops-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let d: Shared = Arc::new(Mutex::new(dev));
    let url = control_server(d.clone()).await;
    let d2 = d.clone();
    let src = Sources {
        ubus: Arc::new(move |o, m, _a| {
            let r = ubus(&d2, o, m);
            Box::pin(async move { r })
        }),
        control: Arc::new(control::Client::new(url, None)),
        ..Sources::none()
    };
    let c = Compat::new(root.to_str().unwrap(), src)
        .with_writes(true)
        .with_clock(1000);
    (root, d, c)
}

pub(super) async fn start(c: Compat) -> std::net::SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(serve(l, c));
    addr
}

pub(super) async fn call(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    body: &str,
) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let status = out[9..12].parse().unwrap();
    let json = out.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    (status, serde_json::from_str(json).unwrap_or(Value::Null))
}

/// [`call`] with `X-U60-Source` (luyaz-web's `web`, the agent's `mcp`).
async fn call_as(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    body: &str,
    source: &str,
) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{}: {source}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        luyaz_api::headers::SOURCE_HEADER,
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let status = out[9..12].parse().unwrap();
    let json = out.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    (status, serde_json::from_str(json).unwrap_or(Value::Null))
}

/// GET /api/netinfo's `data` until `done` says so (at most 5 s).
pub(super) async fn until(addr: std::net::SocketAddr, done: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..500 {
        let (_, b) = call(addr, "GET", "/api/netinfo?lite=1&apn=1", "").await;
        if done(&b["data"]) {
            return b["data"].clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never got there");
}

/// (action, source, session) of every `/control` request so far.
pub(super) fn brief(d: &Shared) -> Vec<(String, String, Value)> {
    d.lock()
        .unwrap()
        .log
        .iter()
        .map(|v| {
            (
                v["action"].as_str().unwrap_or("").to_string(),
                v["source"].as_str().unwrap_or("").to_string(),
                v["session"].clone(),
            )
        })
        .collect()
}

fn actions(d: &Shared) -> Vec<String> {
    brief(d).into_iter().map(|b| b.0).collect()
}

#[tokio::test]
async fn writes_are_404_until_step_9() {
    let root = std::env::temp_dir().join(format!("u60d-ops-off-{}", std::process::id()));
    let _ = fs::create_dir_all(&root);
    let addr = start(Compat::new(root.to_str().unwrap(), Sources::none())).await;
    for (m, p) in [
        ("POST", "/api/modem/register"),
        ("POST", "/api/modem/netselect/auto"),
        ("POST", "/api/netinfo/scan"),
        ("POST", "/api/netinfo/apn"),
        ("POST", "/api/scenario/pin"),
        ("PUT", "/api/services/chill/exit"),
        ("POST", "/api/services/chill/enable"),
        ("POST", "/api/services/chill/disable"),
        ("PUT", "/api/services/chill/profile"),
        ("PUT", "/api/services/chill/ai-gate"),
        ("POST", "/api/services/chill/ai-gate/allow"),
        ("DELETE", "/api/services/chill/ai-gate/allow"),
        ("GET", "/api/services/chill/job"),
        ("POST", "/api/alerts/read"),
        ("GET", "/api/speedtest/servers"),
        ("POST", "/api/speedtest/start"),
        ("GET", "/api/speedtest/progress"),
        ("POST", "/api/speedtest/stop"),
        ("POST", "/api/ladder/start"),
        ("GET", "/api/ladder/progress"),
        ("GET", "/api/ladder/result"),
        ("POST", "/api/ladder/cancel"),
        ("GET", "/api/net-tune"),
        ("PUT", "/api/net-tune"),
        ("GET", "/api/esim/profiles"),
        ("GET", "/api/esim/job"),
        ("POST", "/api/esim/switch"),
    ] {
        let (st, b) = call(addr, m, p, "{}").await;
        assert_eq!(
            (st, b["error"].as_str()),
            (404, Some("not_in_compat_yet")),
            "{p}"
        );
    }
}

/// The register takes and the data holds: kept, in the session, as `screen`; marker gone.
#[tokio::test]
async fn a_register_that_takes_is_kept() {
    let dev = Dev {
        serving: (440, 20),
        connected: true,
        register_takes: Some(true),
        ..Dev::default()
    };
    let (root, d, c) = setup("reg-ok", dev).await;
    let addr = start(c).await;
    let (st, b) = call(
        addr,
        "POST",
        "/api/modem/register",
        r#"{"m_mcc_mnc":"44010","m_rat":"7"}"#,
    )
    .await;
    assert_eq!(
        (st, b["guard"]["phase"].as_str()),
        (202, Some("registering")),
        "{b}"
    );
    let g = until(addr, |d| d["guard"]["phase"] == "ok").await;
    assert_eq!(g["guard"]["target"], "44010");
    assert_eq!(g["selection"]["mode"], "manual");
    let s1 = json!("s1");
    // a renew comes by the wall clock (every SESSION_RENEW): a slow run gets one, a fast one not
    let seen: Vec<_> = brief(&d)
        .into_iter()
        .filter(|(a, _, _)| a != "netselect.session.renew")
        .collect();
    assert_eq!(
        seen,
        vec![
            (
                "netselect.session.open".into(),
                "screen".into(),
                Value::Null
            ),
            ("netselect.register".into(), "screen".into(), s1),
            (
                "netselect.session.close".into(),
                "screen".into(),
                Value::Null
            ),
        ]
    );
    assert!(!root.join("data/luyaz/core/netinfo.guard").exists());
    assert!(
        !root.join("data/netinfo.guard").exists(),
        "never the agent's marker"
    );
}

/// While a diagnosis runs (D10), search and register are refused before anything is touched.
#[tokio::test]
async fn the_diagnosis_gate_refuses_search_and_register() {
    let (_root, d, c) = setup("gate", Dev::default()).await;
    c.gate().diag_since = Some(c.clock.now() as u64);
    let addr = start(c).await;
    for (p, b) in [
        ("/api/netinfo/scan", ""),
        (
            "/api/modem/register",
            r#"{"m_mcc_mnc":"44010","m_rat":"7"}"#,
        ),
    ] {
        let (st, v) = call(addr, "POST", p, b).await;
        assert_eq!(
            (st, v["busy"].as_str()),
            (409, Some("diagnose")),
            "{p}: {v}"
        );
    }
    // the register's session was opened and closed again; nothing else
    assert_eq!(
        actions(&d),
        ["netselect.session.open", "netselect.session.close"]
    );
}

/// B31 says connected but the bearer is gone (no default route out of rmnet): not kept.
#[tokio::test]
async fn connected_without_a_bearer_is_not_kept() {
    let dev = Dev {
        serving: (440, 20),
        connected: true,
        register_takes: Some(true),
        ..Dev::default()
    };
    let (root, _d, c) = setup("reg-nobearer", dev).await;
    fs::create_dir_all(root.join("proc/net")).unwrap();
    fs::write(
        root.join("proc/net/route"),
        "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n",
    )
    .unwrap();
    let addr = start(c).await;
    let (st, _) = call(
        addr,
        "POST",
        "/api/modem/register",
        r#"{"m_mcc_mnc":"44010","m_rat":"7"}"#,
    )
    .await;
    assert_eq!(st, 202);
    let g = until(addr, |d| d["guard"]["phase"] == "reverted").await;
    // the revert's redial cannot bring the bearer back either
    assert_eq!(g["guard"]["reason_code"], "auto_no_data", "{}", g["guard"]);
    assert!(g["guard"]["reason"].as_str().unwrap().starts_with("已注册但数据没通"));
}

/// It fails: back to automatic and the data call redialled, all in the session; reason coded.
#[tokio::test]
async fn a_failed_register_goes_back_to_automatic_and_redials() {
    let dev = Dev {
        serving: (440, 20),
        connected: false,
        register_takes: Some(false),
        ..Dev::default()
    };
    let (root, d, c) = setup("reg-fail", dev).await;
    let addr = start(c).await;
    assert_eq!(
        call(
            addr,
            "POST",
            "/api/modem/register",
            r#"{"m_mcc_mnc":"44010","m_rat":"7"}"#
        )
        .await
        .0,
        202
    );
    let g = until(addr, |d| d["guard"]["phase"] == "reverted").await;
    // "reverted" can show a moment before the session's close is sent
    for _ in 0..100 {
        if actions(&d).last().map(String::as_str) == Some("netselect.session.close") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        g["guard"]["reason_code"], "register_failed",
        "{}",
        g["guard"]
    );
    let a = actions(&d);
    assert!(
        a.contains(&"netselect.auto".to_string()) && a.contains(&"cellular.redial".to_string()),
        "{a:?}"
    );
    assert!(
        brief(&d)
            .iter()
            .filter(|b| !b.0.starts_with("netselect.session."))
            .all(|b| b.1 == "screen" && b.2 == "s1")
    );
    assert_eq!(
        a.last().map(String::as_str),
        Some("netselect.session.close")
    );
    assert!(!root.join("data/luyaz/core/netinfo.guard").exists());
}

/// "Back to automatic" while a register is guarded: the guard sees it and reverts.
#[tokio::test]
async fn auto_during_a_register_cancels_it() {
    let dev = Dev {
        serving: (440, 20),
        connected: true,
        register_takes: None,
        ..Dev::default()
    };
    let (_root, d, c) = setup("reg-cancel", dev).await;
    let addr = start(c).await;
    assert_eq!(
        call(
            addr,
            "POST",
            "/api/modem/register",
            r#"{"m_mcc_mnc":"44010","m_rat":"7"}"#
        )
        .await
        .0,
        202
    );
    let (st, _) = call(addr, "POST", "/api/modem/netselect/auto", "").await;
    assert_eq!(st, 202);
    let g = until(addr, |d| d["guard"]["phase"] == "reverted").await;
    assert_eq!(g["guard"]["reason_code"], "manual_auto");
    // already automatic (the register never took): no AT+COPS=0
    assert!(!actions(&d).contains(&"netselect.auto".to_string()));
}

/// The session refused (another change in progress): 409 with u60d's own sentence, nothing claimed.
#[tokio::test]
async fn a_busy_session_is_refused_with_its_sentence() {
    let mut dev = Dev::default();
    dev.script.insert(
        "netselect.session.open".into(),
        vec![(409, json!({"ok": false, "error": {"code": "busy", "message": "busy"},
            "doing": {"action": "network.set_mode", "say_zh": "正在换制式（网页发起，5 秒），稍等", "say_en": "Busy: network mode (Web)"}}))],
    );
    let (_root, _d, c) = setup("busy", dev).await;
    let addr = start(c).await;
    let (st, b) = call(
        addr,
        "POST",
        "/api/modem/register",
        r#"{"m_mcc_mnc":"44010","m_rat":"7"}"#,
    )
    .await;
    assert_eq!(
        (st, b["error"].as_str(), b["error_en"].as_str()),
        (
            409,
            Some("正在换制式（网页发起，5 秒），稍等"),
            Some("Busy: network mode (Web)")
        )
    );
    let g = until(addr, |_| true).await;
    assert_eq!(g["guard"]["phase"], "idle");
}

/// op_busy (a network-mode change confirming): held, not counted, then done.
#[tokio::test]
async fn op_busy_holds_back_to_automatic() {
    let mut dev = Dev {
        serving: (440, 20),
        manual_mode: true,
        connected: true,
        ..Dev::default()
    };
    dev.script.insert(
        "netselect.auto".into(),
        vec![(409, json!({"ok": false, "error": {"code": "op_busy", "message": "network mode is being confirmed"}}))],
    );
    let (_root, d, c) = setup("opbusy", dev).await;
    let addr = start(c).await;
    assert_eq!(
        call(addr, "POST", "/api/modem/netselect/auto", "").await.0,
        202
    );
    let g = until(addr, |d| d["guard"]["phase"] == "reverted").await;
    assert_eq!(g["guard"]["reason_code"], "manual_auto");
    let autos = actions(&d)
        .iter()
        .filter(|a| *a == "netselect.auto")
        .count();
    assert_eq!(autos, 2, "held once, then sent again");
}

/// u60d restarted mid-revert: its own marker is finished as `guard`.
#[tokio::test]
async fn resume_from_u60ds_own_marker() {
    let dev = Dev {
        serving: (440, 20),
        manual_mode: true,
        connected: true,
        ..Dev::default()
    };
    let (root, d, c) = setup("resume", dev).await;
    fs::create_dir_all(root.join("data/luyaz/core")).unwrap();
    fs::write(root.join("data/luyaz/core/netinfo.guard"), "revert 1\n").unwrap();
    // the agent's marker is never read
    fs::write(root.join("data/netinfo.guard"), "register 44010 1\n").unwrap();
    c.resume().await;
    let b = brief(&d);
    assert!(
        b.iter()
            .any(|x| x.0 == "netselect.auto" && x.1 == "guard" && x.2 == "s1"),
        "{b:?}"
    );
    assert!(!b.iter().any(|x| x.0 == "netselect.register"));
    assert!(!root.join("data/luyaz/core/netinfo.guard").exists());
    // writes off: nothing resumed
    fs::write(root.join("data/luyaz/core/netinfo.guard"), "revert 1\n").unwrap();
    let n = d.lock().unwrap().log.len();
    c.clone().with_writes(false).resume().await;
    assert_eq!(d.lock().unwrap().log.len(), n);
}

/// A search: in its session, data back afterwards, operators in GET.
#[tokio::test]
async fn an_operator_search() {
    let dev = Dev {
        serving: (440, 20),
        connected: true,
        ..Dev::default()
    };
    let (_root, d, c) = setup("scan", dev).await;
    let addr = start(c).await;
    assert_eq!(call(addr, "POST", "/api/netinfo/scan", "").await.0, 202);
    // a second press while searching is the same search
    assert_eq!(call(addr, "POST", "/api/netinfo/scan", "").await.0, 202);
    let g = until(addr, |d| d["scan"]["state"] == "done").await;
    let ops = g["scan"]["operators"].as_array().unwrap();
    assert_eq!(
        ops.iter()
            .map(|o| o["plmn"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["44010", "44020"]
    );
    let a = actions(&d);
    assert_eq!(a.iter().filter(|a| *a == "netselect.scan").count(), 1);
    assert!(
        a.contains(&"cellular.redial".to_string()),
        "data back after the search: {a:?}"
    );
    assert_eq!(
        d.lock().unwrap().log.last().unwrap()["params"]["result"],
        "scanned"
    );
}

/// A carrier candidate: copied to the manual list, dialled, remembered for this card.
#[tokio::test]
async fn a_candidate_apn_is_copied_dialled_and_remembered() {
    let (root, d, c) = setup("apn", Dev::default()).await;
    let addr = start(c).await;
    let (st, b) = call(addr, "POST", "/api/netinfo/apn", r#"{"id":"auto9"}"#).await;
    assert_eq!(
        (st, b["error_en"].as_str()),
        (404, Some("No such candidate APN"))
    );
    let (st, _) = call(addr, "POST", "/api/netinfo/apn", r#"{"id":"auto2"}"#).await;
    assert_eq!(st, 202);
    let g = until(addr, |d| d["apn"]["switching"] == false).await;
    assert_eq!(g["apn"]["switch_error"], "");
    // the pick is written once the trial passed (O4)
    let store = until_file(&root.join("data/apn-pick.json")).await;
    let b = brief(&d);
    assert_eq!(
        b.iter()
            .map(|x| x.0.as_str())
            .filter(|a| *a != "op.status")
            .collect::<Vec<_>>(),
        ["apn.add", "apn.use"]
    );
    assert!(b.iter().all(|x| x.1 == "screen" && x.2.is_null()));
    let use_req = d.lock().unwrap().log[1].clone();
    assert_eq!(use_req["params"], json!({"profile_id": "manu1"}));
    assert!(use_req["op_id"].as_str().unwrap().starts_with("apn-"));
    assert!(use_req.get("agent_ticket").is_none());
    assert_eq!(
        store["picks"]["8981000000000000001"],
        json!({"manual_id": "manu1", "apn": "other.example"})
    );
    let g = until(addr, |d| d["apn"]["picked_id"] == "manu1").await;
    assert_eq!(g["apn"]["switch_error"], "");
    // back to automatic forgets it
    assert_eq!(
        call(addr, "POST", "/api/netinfo/apn", r#"{"id":"auto"}"#)
            .await
            .0,
        202
    );
    until(addr, |d| {
        d["apn"]["switching"] == false && d["apn"]["picked_id"].is_null()
    })
    .await;
}

/// The file once it is there (a background task writes it).
async fn until_file(p: &std::path::Path) -> Value {
    for _ in 0..100 {
        if let Some(v) = fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .filter(|v| !v["picks"].as_object().is_none_or(|m| m.is_empty()))
        {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{} never written", p.display());
}

/// O4: a switch the engine rolled back leaves the card's pick as it was, and says why.
#[tokio::test]
async fn a_rolled_back_switch_is_not_remembered() {
    let (root, d, c) = setup("apn-back", Dev::default()).await;
    d.lock().unwrap().txn_end = Some("rolled_back".into());
    let addr = start(c).await;
    let (st, b) = call(addr, "POST", "/api/netinfo/apn", r#"{"id":"auto2"}"#).await;
    assert_eq!(st, 202);
    assert!(b["data"]["op_id"].is_string());
    let g = until(addr, |d| d["apn"]["switch_error"] != "").await;
    assert_eq!(g["apn"]["switch_error"], "新的 APN 没通，已退回原来的");
    assert!(
        fs::read_to_string(root.join("data/apn-pick.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .is_none_or(|v| v["picks"].get("8981000000000000001").is_none())
    );
    // a second press while it is still in its trial is refused, like a running switch
}

/// A person switches again while the first switch is in its trial: taken, and the pick is the
/// second one's (back to automatic: no pick for the card).
#[tokio::test]
async fn a_second_switch_during_the_trial_wins() {
    let (root, _d, c) = setup("apn-twice", Dev::default()).await;
    let addr = start(c).await;
    assert_eq!(call(addr, "POST", "/api/netinfo/apn", r#"{"id":"auto2"}"#).await.0, 202);
    until(addr, |d| d["apn"]["switching"] == false).await;
    assert_eq!(call(addr, "POST", "/api/netinfo/apn", r#"{"id":"auto"}"#).await.0, 202);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let store: Value = fs::read_to_string(root.join("data/apn-pick.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    assert!(store["picks"].get("8981000000000000001").is_none(), "{store}");
}

/// The web's switch is the web's (`X-U60-Source`), the agent's is refused while roaming on a card
/// not marked cheap (the fake netinfo roams), and its card setting is the owner's only.
#[tokio::test]
async fn the_switch_is_written_as_its_caller() {
    let (_root, d, c) = setup("apn-who", Dev::default()).await;
    let addr = start(c).await;
    let (st, _) = call_as(addr, "POST", "/api/netinfo/apn", r#"{"id":"auto"}"#, "web").await;
    assert_eq!(st, 202);
    until(addr, |d| d["apn"]["switching"] == false).await;
    let b = brief(&d);
    assert!(b.iter().any(|x| x.0 == "apn.use" && x.1 == "web"), "{b:?}");
    let n = d.lock().unwrap().log.len();
    let (st, b) = call_as(addr, "POST", "/api/netinfo/apn", r#"{"id":"auto"}"#, "mcp").await;
    assert_eq!((st, b["code"].as_str()), (403, Some("sensitive")), "{b}");
    assert_eq!(b["page"], "apn");
    assert_eq!(d.lock().unwrap().log.len(), n, "nothing written");
    let (st, _) = call_as(
        addr,
        "PUT",
        "/api/agent/roam-cheap",
        r#"{"iccid":"8981000000000000001","cheap":true}"#,
        "mcp",
    )
    .await;
    assert_eq!(st, 403);
}

/// The pin file the engine reads; an unknown scenario is refused.
#[tokio::test]
async fn scenario_pin() {
    let (root, _d, c) = setup("pin", Dev::default()).await;
    fs::create_dir_all(root.join("data/scenario")).unwrap();
    fs::write(
        root.join("data/scenario/scenarios.json"),
        serde_json::to_string(&luyaz_policy::scenario::template()).unwrap(),
    )
    .unwrap();
    let addr = start(c).await;
    assert_eq!(
        call(addr, "POST", "/api/scenario/pin", r#"{"id":"nowhere"}"#)
            .await
            .0,
        400
    );
    assert_eq!(
        call(addr, "POST", "/api/scenario/pin", r#"{"id":"away"}"#)
            .await
            .0,
        200
    );
    assert_eq!(
        fs::read_to_string(root.join("data/scenario/pin")).unwrap(),
        "away"
    );
    assert_eq!(
        call(addr, "POST", "/api/scenario/pin", r#"{"id":null}"#)
            .await
            .0,
        200
    );
    assert!(!root.join("data/scenario/pin").exists());
}

/// mihomo for the exit: the main group and every request it gets.
async fn mihomo(log: Arc<Mutex<Vec<String>>>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = axum::Router::new().fallback(move |req: Request| {
        let log = log.clone();
        async move {
            let (parts, body) = req.into_parts();
            let body = axum::body::to_bytes(body, 1 << 16)
                .await
                .unwrap_or_default();
            log.lock().unwrap().push(format!(
                "{} {} {}",
                parts.method,
                parts.uri.path(),
                String::from_utf8_lossy(&body)
            ));
            if parts.method == axum::http::Method::GET {
                reply(
                    200,
                    json!({"now": "JP 03", "all": ["JP 03", "TW 01", "DIRECT"]}),
                )
            } else {
                axum::http::StatusCode::NO_CONTENT.into_response()
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await });
    format!("http://{addr}")
}

/// direct_keep_ai abroad: DIRECT, the node remembered, rule mode, and "back to proxy when home".
#[tokio::test]
async fn chill_exit_abroad() {
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let root = std::env::temp_dir().join(format!("u60d-ops-exit-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (p, text) in [
        (
            "data/scenario/scenarios.json",
            serde_json::to_string(&luyaz_policy::scenario::template()).unwrap(),
        ),
        (
            "data/scenario/state.json",
            r#"{"current":"abroad","candidate":"","hits":0,"misses":0,"applied":{},"last_switch":1,"last_error":null,"last_scan":0}"#.to_string(),
        ),
        ("data/chill/chill.env", "CHILL_SECRET=''\n".to_string()),
    ] {
        let f = root.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, text).unwrap();
    }
    let src = Sources {
        mihomo: mihomo(log.clone()).await,
        ..Sources::none()
    };
    let addr = start(Compat::new(root.to_str().unwrap(), src).with_writes(true)).await;
    assert_eq!(
        call(addr, "PUT", "/api/services/chill/exit", r#"{"state":"x"}"#)
            .await
            .0,
        400
    );
    let (st, b) = call(
        addr,
        "PUT",
        "/api/services/chill/exit",
        r#"{"state":"direct_keep_ai"}"#,
    )
    .await;
    assert_eq!(
        (st, b["data"]["exit"].as_str()),
        (200, Some("direct_keep_ai")),
        "{b}"
    );
    // the AI gate's mode: kept in a file, the old verdict dropped, shown on the status
    let mode_file = root.join("data/chill/ai-gate-mode");
    let ok_file = root.join("tmp/chill.ai-ok");
    fs::create_dir_all(ok_file.parent().unwrap()).unwrap();
    fs::write(&ok_file, "v2 b 1 2 direct if 10.0.0.1 US\n").unwrap();
    assert_eq!(
        call(addr, "PUT", "/api/services/chill/ai-gate", r#"{"mode":"loose"}"#).await.0,
        400
    );
    assert!(ok_file.exists(), "a bad request changes nothing");
    let (st, b) = call(addr, "PUT", "/api/services/chill/ai-gate", r#"{"mode":"floor"}"#).await;
    assert_eq!((st, b["data"]["mode"].as_str()), (200, Some("floor")), "{b}");
    assert_eq!(fs::read_to_string(&mode_file).unwrap().trim(), "floor");
    assert!(!ok_file.exists(), "the verdict went with the mode");
    let (st, _) = call(addr, "PUT", "/api/services/chill/ai-gate", r#"{"mode":"strict"}"#).await;
    assert_eq!(st, 200);
    assert_eq!(fs::read_to_string(&mode_file).unwrap().trim(), "strict");
    // the manual allow: refused while the gate loop shows nothing (it does not run here); a DELETE
    // takes back only a manual line
    let (st, b) = call(addr, "POST", "/api/services/chill/ai-gate/allow", "").await;
    assert_eq!((st, b["ok"].as_bool()), (409, Some(false)), "{b}");
    assert!(!ok_file.exists(), "a refusal writes nothing");
    fs::write(&ok_file, "v2 b 1 2 direct if 10.0.0.1 US\n").unwrap();
    let (st, b) = call(addr, "DELETE", "/api/services/chill/ai-gate/allow", "").await;
    assert_eq!((st, b["data"]["had"].as_bool()), (200, Some(false)), "{b}");
    assert!(ok_file.exists(), "a lookup's verdict stays");
    fs::write(&ok_file, "v2 b 1 2 manual if 10.0.0.1 -\n").unwrap();
    let (st, b) = call(addr, "DELETE", "/api/services/chill/ai-gate/allow", "").await;
    assert_eq!((st, b["data"]["had"].as_bool()), (200, Some(true)), "{b}");
    assert!(!ok_file.exists());
    let l = log.lock().unwrap().clone();
    assert!(
        l[1].starts_with("PUT /proxies/") && l[1].ends_with(r#"{"name":"DIRECT"}"#),
        "{l:?}"
    );
    assert_eq!(l[2], r#"PATCH /configs {"mode":"rule"}"#);
    assert_eq!(
        fs::read_to_string(root.join("data/chill/last-main")).unwrap(),
        "JP 03"
    );
    assert_eq!(
        fs::read_to_string(root.join("data/chill/mode")).unwrap(),
        "rule\n"
    );
    let r: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(root.join("data/scenario/restore.json")).unwrap())
            .unwrap();
    assert_eq!(
        (
            r.len(),
            r[0]["key"].as_str(),
            r[0]["action"]["body"]["state"].as_str(),
            r[0]["while_abroad"].as_bool()
        ),
        (
            1,
            Some("chill-exit-after-abroad"),
            Some("proxy"),
            Some(true)
        )
    );
    // a second change abroad does not add another
    assert_eq!(
        call(
            addr,
            "PUT",
            "/api/services/chill/exit",
            r#"{"state":"direct_all"}"#
        )
        .await
        .0,
        200
    );
    let r: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(root.join("data/scenario/restore.json")).unwrap())
            .unwrap();
    assert_eq!(r.len(), 1);
    // 全局: GLOBAL (on "JP 03" here, not the main group) is pointed at the main group before the
    // mode, so it goes where the main group goes
    let n = log.lock().unwrap().len();
    let (st, b) = call(addr, "PUT", "/api/services/chill/exit", r#"{"state":"global"}"#).await;
    assert_eq!((st, b["data"]["exit"].as_str()), (200, Some("global")), "{b}");
    let l = log.lock().unwrap()[n..].to_vec();
    let put = l
        .iter()
        .position(|x| x.starts_with("PUT /proxies/GLOBAL "))
        .expect("GLOBAL pointed");
    assert!(l[put].ends_with(&format!(r#"{{"name":"{}"}}"#, luyaz_api::chill::MAIN_GROUP)), "{l:?}");
    let mode = l
        .iter()
        .position(|x| x == r#"PATCH /configs {"mode":"global"}"#)
        .expect("mode set");
    assert!(put < mode, "{l:?}");
    assert_eq!(
        fs::read_to_string(root.join("data/chill/mode")).unwrap(),
        "global\n"
    );
}

/// R7: a wedged chill.sh ends the job as an error at its deadline and frees the slot.
#[tokio::test]
async fn chill_job_times_out_and_frees_the_slot() {
    let root = std::env::temp_dir().join(format!("u60d-ops-chill-hang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let sh = root.join("data/chill/chill.sh");
    fs::create_dir_all(sh.parent().unwrap()).unwrap();
    fs::write(&sh, "#!/bin/sh
[ \"$1\" = start ] && exit 0
sleep 3600
").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&sh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let addr = start(
        Compat::new(root.to_str().unwrap(), Sources::none())
            .with_writes(true)
            .with_chill_limit(Duration::from_millis(300)),
    )
    .await;
    let t0 = std::time::Instant::now();
    assert_eq!(call(addr, "POST", "/api/services/chill/disable", "").await.0, 200);
    let j = loop {
        let j = call(addr, "GET", "/api/services/chill/job", "").await.1["data"].clone();
        if j["status"] != "running" {
            break j;
        }
        assert!(t0.elapsed() < Duration::from_secs(3), "job never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(j["status"], "error");
    assert!(j["message"].as_str().unwrap().contains("timed out"), "{j}");
    // the slot is free again
    assert_eq!(call(addr, "POST", "/api/services/chill/enable", "").await.0, 200);
}

/// CHILL on/off/profile: chill.sh as a job, one at a time; abroad, off adds "switch it on when
/// home", on drops it.
#[tokio::test]
async fn chill_switch_and_profile_as_jobs() {
    let root = std::env::temp_dir().join(format!("u60d-ops-chill-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (p, text) in [
        ("data/scenario/scenarios.json", serde_json::to_string(&luyaz_policy::scenario::template()).unwrap()),
        ("data/scenario/state.json", r#"{"current":"abroad","candidate":"","hits":0,"misses":0,"applied":{},"last_switch":1,"last_error":null,"last_scan":0}"#.to_string()),
        // a chill.sh that logs its arguments; "profile" takes a moment
        ("data/chill/chill.sh", format!("#!/bin/sh\necho \"$@\" >> {}/calls\n[ \"$1\" = profile ] && sleep 0.3\necho line1\necho applied \"$2\"\n", root.display())),
        ("tmp/chill.state", r#"{"state":"running","mem_avail_mb":300,"cpuss_c":50}"#.to_string()),
    ] {
        let f = root.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, text).unwrap();
    }
    let exec = |p: &std::path::Path| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
    };
    exec(&root.join("data/chill/chill.sh"));
    let addr =
        start(Compat::new(root.to_str().unwrap(), Sources::none()).with_writes(true)).await;
    let job =
        || async move { call(addr, "GET", "/api/services/chill/job", "").await.1["data"].clone() };
    let wait = || async move {
        for _ in 0..300 {
            let j = call(addr, "GET", "/api/services/chill/job", "").await.1["data"].clone();
            if j["status"] != "running" {
                return j;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job never ended");
    };
    assert_eq!(job().await["status"], "idle");
    // off abroad (it was on): the restore entry
    let (st, b) = call(addr, "POST", "/api/services/chill/disable", "").await;
    assert_eq!((st, b["data"]["status"].as_str()), (200, Some("running")));
    let j = wait().await;
    assert_eq!(
        (
            j["kind"].as_str(),
            j["status"].as_str(),
            j["message"].as_str()
        ),
        (Some("disable"), Some("done"), Some("chill.sh stop ok"))
    );
    let r: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(root.join("data/scenario/restore.json")).unwrap())
            .unwrap();
    assert_eq!(r[0]["key"], "chill-on-after-abroad");
    // a profile change: one job at a time; message is the output's tail
    assert_eq!(
        call(
            addr,
            "PUT",
            "/api/services/chill/profile",
            r#"{"profile":"turbo"}"#
        )
        .await
        .0,
        400
    );
    assert_eq!(
        call(
            addr,
            "PUT",
            "/api/services/chill/profile",
            r#"{"profile":"eco"}"#
        )
        .await
        .0,
        200
    );
    let (st, b) = call(addr, "POST", "/api/services/chill/enable", "").await;
    assert_eq!(
        (st, b["error"].as_str()),
        (409, Some("operation in progress"))
    );
    let j = wait().await;
    assert_eq!(j["message"], "line1 | applied eco");
    // on: the entry is dropped
    assert_eq!(
        call(addr, "POST", "/api/services/chill/enable", "").await.0,
        200
    );
    wait().await;
    let r: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(root.join("data/scenario/restore.json")).unwrap())
            .unwrap();
    assert!(r.is_empty());
    assert_eq!(
        fs::read_to_string(root.join("calls")).unwrap(),
        "stop\nprofile eco\nstart\n"
    );
    // too hot: refused before chill.sh
    fs::write(root.join("tmp/chill.state"), r#"{"cpuss_c":80}"#).unwrap();
    let (st, b) = call(addr, "POST", "/api/services/chill/enable", "").await;
    assert!(
        st == 409 && b["error"].as_str().unwrap().contains("too hot"),
        "{b}"
    );
    // a failing chill.sh: error with its tail
    fs::write(
        root.join("data/chill/chill.sh"),
        "#!/bin/sh\necho boom\nexit 3\n",
    )
    .unwrap();
    exec(&root.join("data/chill/chill.sh"));
    assert_eq!(
        call(addr, "POST", "/api/services/chill/disable", "")
            .await
            .0,
        200
    );
    let j = wait().await;
    assert_eq!(
        (j["status"].as_str(), j["message"].as_str()),
        (Some("error"), Some("chill.sh stop failed: boom"))
    );
}

/// Step 9f: a scenario restore's "on" keeps its restore entry; the subscription URL goes into
/// chill.env (mode kept) and reloads as the job.
#[tokio::test]
async fn chill_restore_on_and_the_subscription() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let root = std::env::temp_dir().join(format!("u60d-ops-chill9f-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let entry = serde_json::to_string(&vec![luyaz_policy::scenario::chill_on_restore(1)]).unwrap();
    for (p, text) in [
        ("data/scenario/restore.json", entry),
        (
            "data/chill/chill.sh",
            format!("#!/bin/sh\necho \"$@\" >> {}/calls\n", root.display()),
        ),
        (
            "data/chill/chill.env",
            "SUB_URL='https://old.example/s'\nOTHER='x'\n".to_string(),
        ),
        (
            "tmp/chill.state",
            r#"{"state":"running","mem_avail_mb":300,"cpuss_c":50}"#.to_string(),
        ),
    ] {
        let f = root.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, text).unwrap();
    }
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            root.join("data/chill/chill.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fs::set_permissions(
            root.join("data/chill/chill.env"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    let addr =
        start(Compat::new(root.to_str().unwrap(), Sources::none()).with_writes(true)).await;
    let raw = |method: &'static str,
               path: &'static str,
               headers: &'static str,
               body: &'static str| async move {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let status: u16 = out[9..12].parse().unwrap();
        let json = out.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        (
            status,
            serde_json::from_str::<Value>(json).unwrap_or(Value::Null),
        )
    };
    let wait = || async move {
        for _ in 0..300 {
            let j = call(addr, "GET", "/api/services/chill/job", "").await.1["data"].clone();
            if j["status"] != "running" {
                return j;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job never ended");
    };
    let restore = || -> Vec<Value> {
        serde_json::from_str(&fs::read_to_string(root.join("data/scenario/restore.json")).unwrap())
            .unwrap()
    };
    // the restore switching it on: the entry stays (the restore drops it once it worked)
    let (st, _) = raw(
        "POST",
        "/api/services/chill/enable",
        "X-U60-Restore: 1\r\nX-U60-Source: scenario\r\n",
        "",
    )
    .await;
    assert_eq!(st, 200);
    wait().await;
    assert_eq!(restore().len(), 1);
    // the subscription: wrong provider, bad URL, then the real one
    let (st, _) = raw(
        "PUT",
        "/api/services/chill/providers",
        "",
        r#"{"name":"snap1","url":"https://x.example/a"}"#,
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = raw(
        "PUT",
        "/api/services/chill/providers",
        "",
        r#"{"name":"sub","url":"https://x.example/a b"}"#,
    )
    .await;
    assert_eq!(st, 400);
    let (st, b) = raw(
        "PUT",
        "/api/services/chill/providers",
        "",
        r#"{"name":"sub","url":"https://new.example/s"}"#,
    )
    .await;
    assert_eq!(
        (st, b["data"]["status"].as_str()),
        (200, Some("running")),
        "{b}"
    );
    let j = wait().await;
    assert_eq!(
        (j["kind"].as_str(), j["status"].as_str()),
        (Some("reload"), Some("done"))
    );
    let env = fs::read_to_string(root.join("data/chill/chill.env")).unwrap();
    assert!(
        env.contains("SUB_URL='https://new.example/s'") && env.contains("OTHER='x'"),
        "{env}"
    );
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(root.join("data/chill/chill.env"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // a switch by hand drops the entry
    assert_eq!(
        call(addr, "POST", "/api/services/chill/enable", "").await.0,
        200
    );
    wait().await;
    assert!(restore().is_empty());
    assert_eq!(
        fs::read_to_string(root.join("calls")).unwrap(),
        "start\nreload\nstart\n"
    );
    let _ = fs::remove_dir_all(&root);
}

/// A speedtest.net look-alike on loopback: the server list points at itself; the download is slow
/// and long, so a test stays running until stopped.
async fn speed_server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let base = format!("http://{addr}/st/");
    let list = json!([{"id": 7, "name": "Loop", "sponsor": "Test", "country": "JP", "host": addr.to_string(),
        "url": format!("{base}upload.php")}]);
    let app = axum::Router::new()
        .route(
            "/servers",
            get(move || async move { reply(200, list.clone()) }),
        )
        .route(
            "/st/random4000x4000.jpg",
            get(|| async {
                let chunks = tokio_stream::iter(
                    (0..2000).map(|_| Ok::<_, std::io::Error>(vec![0x5au8; 16384])),
                );
                let slow = tokio_stream::StreamExt::throttle(chunks, Duration::from_millis(5));
                axum::body::Body::from_stream(slow)
            }),
        )
        .fallback(|| async { "size=1" });
    tokio::spawn(async move { axum::serve(l, app).await });
    format!("http://{addr}/servers")
}

/// The page's speed test through the agent's engine: one at a time, D10's gate, stop.
#[tokio::test]
async fn speed_test_through_the_agents_engine() {
    let root = std::env::temp_dir().join(format!("u60d-ops-speed-{}", std::process::id()));
    let _ = fs::create_dir_all(&root);
    let src = Sources {
        speed_servers: speed_server().await,
        ..Sources::none()
    };
    let c = Compat::new(root.to_str().unwrap(), src).with_writes(true);
    let gate = c.gate.clone();
    let addr = start(c).await;
    for _ in 0..100 {
        let (st, b) = call(addr, "GET", "/api/speedtest/servers", "").await;
        assert_eq!(st, 200, "{b}");
        if b["data"][0]["id"] == 7 { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // a diagnosis running: refused with its sentence
    gate.lock().unwrap().diag_since = Some(super::home::now_unix());
    let (st, b) = call(addr, "POST", "/api/speedtest/start", "{}").await;
    assert_eq!((st, b["busy"].as_str()), (409, Some("diagnose")));
    gate.lock().unwrap().diag_since = None;
    // Unknown IDs are reported by the accepted background job, not by blocking start.
    assert_eq!(call(addr, "POST", "/api/speedtest/start", r#"{"server_id":9}"#).await.0, 200);
    for _ in 0..100 {
        let (_, b) = call(addr, "GET", "/api/speedtest/progress", "").await;
        if b["data"]["phase"] == "error" { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (st, b) = call(addr, "POST", "/api/speedtest/start", r#"{"server_id":7}"#).await;
    assert_eq!((st, b["data"]["status"].as_str()), (200, Some("started")));
    let (st, b) = call(addr, "POST", "/api/speedtest/start", "{}").await;
    assert_eq!(
        (st, b["error"].as_str()),
        (409, Some("test already running"))
    );
    // The node name lands once the background job has picked it; wait for it under load.
    let mut b = serde_json::Value::Null;
    for _ in 0..200 {
        b = call(addr, "GET", "/api/speedtest/progress", "").await.1;
        if b["data"]["server"] != "" { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(b["data"]["server"], "Ookla · Test (Loop)");
    assert_eq!(
        call(addr, "POST", "/api/speedtest/stop", "{}").await.1["data"]["status"],
        "stopping"
    );
    for _ in 0..300 {
        let (_, b) = call(addr, "GET", "/api/speedtest/progress", "").await;
        if b["data"]["phase"] == "cancelled" {
            assert_eq!(
                call(addr, "POST", "/api/speedtest/stop", "{}").await.1["data"]["status"],
                "not_running"
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never stopped");
}

/// A card that switches and a ZTE stack that follows (IMSI changes after the restart).
#[derive(Default)]
struct Card {
    enabled: Mutex<String>,
    imsi_reads: Mutex<u32>,
    rebooted: std::sync::atomic::AtomicBool,
}

impl luyaz_esim::Host for Card {
    fn installed(&self) -> bool {
        true
    }
    fn lpac(&self, args: &[&str], _t: Duration) -> Result<Value, String> {
        let mut on = self.enabled.lock().unwrap();
        match args {
            ["profile", "list"] => Ok(json!([
                {"iccid": "89852000000000000001", "profileState": if *on == "89852000000000000001" { "enabled" } else { "disabled" }},
                {"iccid": "89852000000000000002", "profileState": if *on == "89852000000000000002" { "enabled" } else { "disabled" }}])),
            ["profile", "enable", i] => {
                *on = i.to_string();
                Ok(Value::Null)
            }
            ["notification", "list"] => Ok(json!([])),
            _ => Ok(Value::Null),
        }
    }
    fn sh(&self, cmd: &str, _limit: std::time::Duration) -> String {
        if cmd.contains("get_sync_info") {
            return r#"{"noSyncModuleName":"sync success"}"#.into();
        }
        if cmd.contains("get_sim_info") {
            let mut n = self.imsi_reads.lock().unwrap();
            *n += 1;
            return json!({"sim_imsi": if *n > 1 { "440100000000002" } else { "440100000000001" }})
                .to_string();
        }
        String::new()
    }
    fn exists(&self, _: &str) -> bool {
        true
    }
    fn reboot(&self) {
        self.rebooted
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn data_up(&self) -> bool {
        true
    }
    fn wake(&self, _: bool) {}
    fn sleep(&self, _: Duration) {}
}

/// The screen's eSIM page through the agent's engine: list, switch (u60d's /control told first,
/// as `screen`), job; no reboot when the stack follows.
#[tokio::test]
async fn esim_switch_through_the_agents_engine() {
    let d: Shared = Arc::default();
    let url = control_server(d.clone()).await;
    let card = Arc::new(Card::default());
    *card.enabled.lock().unwrap() = "89852000000000000001".into();
    let root = std::env::temp_dir().join(format!("u60d-ops-esim-{}", std::process::id()));
    let _ = fs::create_dir_all(&root);
    let src = Sources {
        control: Arc::new(control::Client::new(url, None)),
        esim: card.clone(),
        ..Sources::none()
    };
    let addr = start(Compat::new(root.to_str().unwrap(), src).with_writes(true)).await;
    let (st, b) = call(addr, "GET", "/api/esim/profiles", "").await;
    assert_eq!(
        (st, b["data"]["profiles"][0]["profileState"].as_str()),
        (200, Some("enabled")),
        "{b}"
    );
    assert_eq!(
        call(addr, "POST", "/api/esim/switch", r#"{"iccid":"12"}"#)
            .await
            .0,
        400
    );
    let (st, b) = call(
        addr,
        "POST",
        "/api/esim/switch",
        r#"{"iccid":"89852000000000000002"}"#,
    )
    .await;
    assert_eq!((st, b["data"]["status"].as_str()), (200, Some("running")));
    let mut j = Value::Null;
    for _ in 0..500 {
        j = call(addr, "GET", "/api/esim/job", "").await.1["data"].clone();
        if j["status"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        (j["status"].as_str(), j["rebooting"].as_bool()),
        (Some("done"), Some(false)),
        "{j}"
    );
    assert!(!card.rebooted.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        brief(&d),
        vec![(
            "op.interrupt".to_string(),
            "screen".to_string(),
            Value::Null
        )]
    );
    assert_eq!(d.lock().unwrap().log[0]["params"], json!({"what": "esim"}));
}

/// A blocked/slow provider cannot hold the API reply or prevent stopping discovery.
#[tokio::test]
async fn speedtest_discovery_is_background_and_config_survives_restart() {
    let root = std::env::temp_dir().join(format!("luyaz-speed-background-{}", std::process::id()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/servers", listener.local_addr().unwrap());
    let mock = axum::Router::new().route("/servers", get(|| async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        reply(503, json!({"error":"blocked"}))
    }));
    tokio::spawn(async move { axum::serve(listener, mock).await });
    let c = Compat::new(root.to_str().unwrap(), Sources { speed_servers:url, ..Sources::none() }).with_writes(true);
    let addr = start(c).await;
    let cfg = json!({"librespeed_servers":[{"id":1,"name":"Local","server":"https://example.com/","dlURL":"garbage.php","ulURL":"empty.php","pingURL":"empty.php"}]});
    assert_eq!(call(addr, "PUT", "/api/speedtest/config", &cfg.to_string()).await.0, 200);
    assert_eq!(call(addr, "GET", "/api/speedtest/config", "").await.1["data"]["config"], cfg);
    let restored = Compat::new(root.to_str().unwrap(), Sources::none());
    assert_eq!(restored.speed.config().1["data"]["config"], cfg);
    let t = std::time::Instant::now();
    assert_eq!(call(addr, "POST", "/api/speedtest/start", r#"{"provider":"ookla"}"#).await.0, 200);
    assert!(t.elapsed() < Duration::from_millis(500));
    assert_eq!(call(addr, "POST", "/api/speedtest/start", "{}").await.0, 409);
    assert_eq!(call(addr, "GET", "/api/speedtest/progress", "").await.1["data"]["phase"], "discovering");
    assert_eq!(call(addr, "POST", "/api/speedtest/stop", "{}").await.0, 200);
    for _ in 0..100 {
        if call(addr, "GET", "/api/speedtest/progress", "").await.1["data"]["phase"] == "cancelled" {
            let _ = fs::remove_dir_all(root);
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("discovery did not cancel");
}

/// The speed-test configuration is saved under the writable state dir (`/data/luyaz/core`),
/// not at `/speedtest.json` on the read-only root filesystem (issue #14).
#[tokio::test]
async fn speedtest_config_is_saved_under_the_state_dir() {
    let root = std::env::temp_dir().join(format!("luyaz-speed-config-path-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let c = Compat::new(root.to_str().unwrap(), Sources::none()).with_writes(true);
    let addr = start(c).await;
    let cfg = json!({"librespeed_servers":[{"id":1,"name":"Local","server":"https://example.com/","dlURL":"garbage.php","ulURL":"empty.php","pingURL":"empty.php"}]});
    assert_eq!(call(addr, "PUT", "/api/speedtest/config", &cfg.to_string()).await.0, 200);
    let saved = root.join("data/luyaz/core/speedtest.json");
    assert!(saved.is_file(), "config not saved at {}", saved.display());
    assert!(!root.join("speedtest.json").exists());
    let restored = Compat::new(root.to_str().unwrap(), Sources::none());
    assert_eq!(restored.speed.config().1["data"]["config"], cfg);
    let _ = fs::remove_dir_all(root);
}

/// A signal block as the hub publishes it, with this `roaming`.
fn signal_hub(roaming: &str) -> Arc<crate::block::Hub> {
    let hub = Arc::new(crate::block::Hub::new(
        vec![crate::block::BlockSpec::derived("signal", Box::new(crate::block::SignalPolicy))],
        Box::new(crate::block::tests::Recorder::default()),
    ));
    hub.record(
        "signal",
        Ok(json!({"type": "SA", "roaming": roaming, "nr_band": "78", "nr_snr": "12.5", "nr_cell_id": 7,
                  "nr_rsrp": -95, "bars": 4, "lteca": "", "nrca": "", "ltecasig": ""})),
        tokio::time::Instant::now(),
    );
    hub
}

/// R9: roaming (the signal block's `roaming`, as ship's gate reads it) turns a full start into
/// the capped run at admission, marked `roaming_capped`; home runs the full test. The cell,
/// the radio readings and the tuning's want file reach the engine.
#[tokio::test]
async fn speedtest_downgrades_to_coarse_when_roaming() {
    for (roam, mode, capped) in [("Roaming", "coarse", true), ("Home", "full", false)] {
        let root = std::env::temp_dir().join(format!("u60d-speed-roam-{roam}-{}", std::process::id()));
        let _ = fs::create_dir_all(root.join("data/luyaz"));
        fs::write(root.join("data/luyaz/net-tune.want"), "1\n").unwrap();
        let src = Sources { hub: Some(signal_hub(roam)), speed_servers: speed_server().await, ..Sources::none() };
        let addr = start(Compat::new(root.to_str().unwrap(), src).with_writes(true)).await;
        let (st, b) = call(addr, "POST", "/api/speedtest/start", r#"{"path":"chill"}"#).await;
        assert_eq!(st, 200, "{b}");
        let (_, b) = call(addr, "GET", "/api/speedtest/progress", "").await;
        let d = &b["data"];
        assert_eq!((d["mode"].as_str(), d["roaming_capped"].as_bool()), (Some(mode), Some(capped)), "{roam}: {d}");
        assert_eq!(d["method_version"], 2);
        assert_eq!(d["net_tune"], "on");
        assert_eq!((d["radio"]["sinr_db"].as_f64(), d["radio"]["band"].as_str()), (Some(12.5), Some("n78")));
        // the path asked for, whether or not a pair runs (roaming: none; here nothing on 7894)
        assert_eq!(d["path"], "chill");
        assert_eq!(call(addr, "POST", "/api/speedtest/stop", "{}").await.0, 200);
        for _ in 0..300 {
            let (_, b) = call(addr, "GET", "/api/speedtest/progress", "").await;
            if b["data"]["phase"] == "cancelled" { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = fs::remove_dir_all(&root);
    }
    // no fresh signal block = not known to be home: capped, like ship's gate
    let hub = Arc::new(crate::block::Hub::new(
        vec![crate::block::BlockSpec::derived("signal", Box::new(crate::block::SignalPolicy))],
        Box::new(crate::block::tests::Recorder::default()),
    ));
    assert!(super::speed::roaming(hub.view("signal").as_ref()));
    assert!(!super::speed::roaming(signal_hub("home").view("signal").as_ref()));
    assert!(super::speed::roaming(signal_hub("Roaming").view("signal").as_ref()));
}

/// T9: the tuning's switch writes or deletes the want file and runs net-tune.sh as a child
/// (its output in the reply); a missing script still sets the switch and says so.
#[tokio::test]
async fn net_tune_switch_writes_the_want_file_and_runs_the_script() {
    let root = std::env::temp_dir().join(format!("u60d-net-tune-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/luyaz/scripts")).unwrap();
    let want = root.join("data/luyaz/net-tune.want");
    let addr = start(Compat::new(root.to_str().unwrap(), Sources::none()).with_writes(true)).await;
    // no script yet
    let (st, b) = call(addr, "PUT", "/api/net-tune", r#"{"on":true}"#).await;
    assert_eq!((st, b["error"].as_str()), (503, Some("script_missing")), "{b}");
    assert!(want.exists());
    let (st, b) = call(addr, "GET", "/api/net-tune", "").await;
    assert_eq!((st, b["data"]["on"].as_bool(), b["data"]["error"].as_str()), (200, Some(true), Some("script_missing")));
    fs::write(
        root.join("data/luyaz/scripts/net-tune.sh"),
        "echo \"ran $1\"\n[ \"$1\" = show ] && echo 'rps br-lan on'\n[ \"$1\" = restore ] && { echo 'lock busy' >&2; exit 3; }\nexit 0\n",
    )
    .unwrap();
    let (st, b) = call(addr, "PUT", "/api/net-tune", r#"{"on":true}"#).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!((b["data"]["ran"].as_str(), b["data"]["output"].as_str()), (Some("apply"), Some("ran apply\n")));
    let (_, b) = call(addr, "GET", "/api/net-tune", "").await;
    assert_eq!(b["data"]["on"], true);
    assert!(b["data"]["output"].as_str().unwrap().contains("rps br-lan on"), "{b}");
    let (st, b) = call(addr, "PUT", "/api/net-tune", r#"{"on":false}"#).await;
    assert_eq!((st, b["data"]["exit"].as_i64()), (500, Some(3)), "{b}");
    assert!(b["data"]["output"].as_str().unwrap().contains("lock busy"));
    assert!(!want.exists());
    assert_eq!(call(addr, "PUT", "/api/net-tune", r#"{"on":"yes"}"#).await.0, 400);
    let _ = fs::remove_dir_all(&root);
}

#[tokio::test]
async fn ladder_routes_before_any_run() {
    let root = std::env::temp_dir().join(format!("ladder-routes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("tmp/luyaz-ladder")).unwrap();
    let addr = start(Compat::new(root.to_str().unwrap(), Sources::none()).with_writes(true)).await;
    let (st, b) = call(addr, "GET", "/api/ladder/progress", "").await;
    assert_eq!((st, b["running"].as_bool(), b["unfinished"].as_bool()), (200, Some(false), Some(false)), "{b}");
    assert_eq!(call(addr, "GET", "/api/ladder/result", "").await.0, 404);
    let (st, b) = call(addr, "POST", "/api/ladder/cancel", "").await;
    assert_eq!((st, b["running"].as_bool()), (200, Some(false)));
    assert_eq!(call(addr, "POST", "/api/ladder/start", "not json").await.0, 400);
    // a run the core did not live through
    std::fs::write(root.join("tmp/luyaz-ladder/started"), "1").unwrap();
    let (_, b) = call(addr, "GET", "/api/ladder/progress", "").await;
    assert_eq!(b["unfinished"].as_bool(), Some(true));
    std::fs::write(root.join("tmp/luyaz-ladder/9.json"), r#"{"id":9}"#).unwrap();
    let (st, b) = call(addr, "GET", "/api/ladder/result", "").await;
    assert_eq!((st, b["result"]["id"].as_i64()), (200, Some(9)), "{b}");
    let _ = std::fs::remove_dir_all(&root);
}
