//! `locate.rs` (lost-found.md phase 1): routes and their fallback, Google's answers, the
//! deadline, GCJ-02, one job at a time, reuse, hourly allowances, history and the key. A fake
//! network answers in place of Google; nothing leaves the machine.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use luyaz_api::clock::BootTime;
use serde_json::{Value, json};

use crate::locate::*;

const KEY: &str = "AIzaSyA-test_key-0123456789abcdefghijk";

/// Answers in order; records (route, url, body) of every call.
struct Fake {
    chill: AtomicBool,
    /// What `wake_chill` does: true = CHILL comes up (and `chill` turns true).
    wakeable: bool,
    wakes: AtomicUsize,
    releases: AtomicUsize,
    answers: Mutex<VecDeque<(Route, Result<Reply, NetErr>)>>,
    calls: Mutex<Vec<(Route, String, Value)>>,
}

impl Fake {
    fn new(chill: bool, answers: Vec<(Route, Result<Reply, NetErr>)>) -> Arc<Self> {
        Self::waking(chill, false, answers)
    }
    fn waking(chill: bool, wakeable: bool, answers: Vec<(Route, Result<Reply, NetErr>)>) -> Arc<Self> {
        Arc::new(Fake {
            chill: AtomicBool::new(chill),
            wakeable,
            wakes: AtomicUsize::new(0),
            releases: AtomicUsize::new(0),
            answers: Mutex::new(answers.into()),
            calls: Mutex::new(vec![]),
        })
    }
    fn calls(&self) -> Vec<(Route, String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Net for Fake {
    fn chill(&self) -> bool {
        self.chill.load(SeqCst)
    }
    fn wake_chill(&self, _budget: Duration) -> bool {
        self.wakes.fetch_add(1, SeqCst);
        if self.wakeable {
            self.chill.store(true, SeqCst);
        }
        self.wakeable
    }
    fn release_chill(&self) {
        self.releases.fetch_add(1, SeqCst);
    }
    fn call(
        &self,
        route: Route,
        url: &str,
        _headers: &[(&str, &str)],
        body: Option<&[u8]>,
        _timeout: Duration,
    ) -> Result<Reply, NetErr> {
        let body = body
            .map(|b| serde_json::from_slice(b).unwrap())
            .unwrap_or(Value::Null);
        self.calls
            .lock()
            .unwrap()
            .push((route, url.to_string(), body));
        let (expect, answer) = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("an unexpected request");
        assert_eq!(expect, route, "asked over the wrong route: {url}");
        answer
    }
}

fn ok(status: u16, body: Value) -> Result<Reply, NetErr> {
    Ok(Reply { status, body })
}

fn found(lat: f64, lng: f64, acc: f64) -> Result<Reply, NetErr> {
    ok(200, json!({"location": {"lat": lat, "lng": lng}, "accuracy": acc}))
}

fn address(text: &str) -> Result<Reply, NetErr> {
    ok(200, json!({"status": "OK", "results": [{"formatted_address": text}]}))
}

fn wifi() -> Vec<Value> {
    vec![
        json!({"macAddress": "04:00:5e:00:53:01", "signalStrength": -40}),
        json!({"macAddress": "14:00:5e:00:53:01", "signalStrength": -67}),
    ]
}

fn cell(mcc: i64) -> Value {
    json!({"radioType": "lte", "cellTowers": [
        {"cellId": 54321, "mobileCountryCode": mcc, "mobileNetworkCode": 260}]})
}

fn scan(mcc: i64) -> Scan {
    Scan {
        wifi: Some(wifi()),
        cell: Some(cell(mcc)),
    }
}

fn soon() -> Instant {
    Instant::now() + DEADLINE
}

#[test]
fn wifi_not_found_asks_the_cell_then_the_address() {
    let net = Fake::new(
        false,
        vec![
            (Route::Direct, ok(404, json!({"error": {"code": 404}}))),
            (Route::Direct, found(1.25, 2.5, 1250.0)),
            (Route::Direct, address("1 Test Road")),
        ],
    );
    let o = lookup(&scan(310), KEY, &*net, soon(), "en");
    let f = o.result.unwrap();
    assert_eq!((f.method, f.lat, f.lng, f.gcj), ("cell", 1.25, 2.5, false));
    assert_eq!(f.address.as_deref(), Some("1 Test Road"));
    assert_eq!(f.address_level, "area", "1.25 km: only the district");
    let mut w = json!({"wifiAccessPoints": wifi()});
    w["considerIp"] = json!(false);
    let mut c = cell(310);
    c["considerIp"] = json!(false);
    assert_eq!(o.sent, vec![w, c], "never considerIp: through CHILL it would be the node");
    let calls = net.calls();
    assert!(calls[2].1.contains("result_type="), "coarse: district-level address");
    assert!(calls[2].1.contains("language=en"));
}

#[test]
fn wifi_found_does_not_ask_the_cell_and_one_hotspot_goes_to_the_cell() {
    let net = Fake::new(
        false,
        vec![(Route::Direct, found(1.0, 2.0, 30.0)), (Route::Direct, address("A"))],
    );
    let o = lookup(&scan(310), KEY, &*net, soon(), "zh");
    assert_eq!(o.result.unwrap().method, "wifi");
    assert_eq!(o.sent.len(), 1);
    assert!(!net.calls()[1].1.contains("result_type="), "30 m: the street address");

    let one = Scan {
        wifi: Some(wifi()[..1].to_vec()),
        cell: Some(cell(310)),
    };
    let net = Fake::new(
        false,
        vec![(Route::Direct, found(1.0, 2.0, 900.0)), (Route::Direct, address("A"))],
    );
    let o = lookup(&one, KEY, &*net, soon(), "zh");
    assert_eq!(o.result.unwrap().method, "cell");
}

#[test]
fn nothing_to_send_and_nothing_found() {
    let net = Fake::new(false, vec![]);
    let o = lookup(&Scan::default(), KEY, &*net, soon(), "zh");
    assert_eq!(o.result, Err(Fail::NoData));
    assert!(net.calls().is_empty());

    let only_wifi = Scan {
        wifi: Some(wifi()),
        cell: None,
    };
    let net = Fake::new(false, vec![(Route::Direct, ok(404, json!({})))]);
    assert_eq!(lookup(&only_wifi, KEY, &*net, soon(), "zh").result, Err(Fail::NotFound));
}

#[test]
fn googles_answers_are_told_apart() {
    let r = |status, body| Reply { status, body };
    assert_eq!(classify_error(&r(429, json!({}))), Fail::Quota);
    assert_eq!(
        classify_error(&r(403, json!({"error": {"errors": [{"reason": "dailyLimitExceeded"}]}}))),
        Fail::Quota
    );
    assert_eq!(
        classify_error(&r(403, json!({"error": {"status": "RESOURCE_EXHAUSTED"}}))),
        Fail::Quota
    );
    assert_eq!(classify_error(&r(403, json!({"error": {"code": 403}}))), Fail::KeyRejected);
    assert_eq!(classify_error(&r(401, Value::Null)), Fail::KeyRejected);
    assert_eq!(
        classify_error(&r(400, json!({"error": {"errors": [{"reason": "keyInvalid"}]}}))),
        Fail::KeyRejected
    );
    assert_eq!(classify_error(&r(400, json!({"error": {}}))), Fail::Unusable);
    assert_eq!(classify_error(&r(500, Value::Null)), Fail::Unusable);

    for bad in [
        json!({"location": {"lat": 91.0, "lng": 0.0}, "accuracy": 10.0}),
        json!({"location": {"lat": 1.0, "lng": 181.0}, "accuracy": 10.0}),
        json!({"location": {"lat": 1.0, "lng": 1.0}, "accuracy": -1.0}),
        json!({"location": {"lat": 1.0}, "accuracy": 10.0}),
    ] {
        let net = Fake::new(false, vec![(Route::Direct, ok(200, bad))]);
        assert_eq!(lookup(&scan(310), KEY, &*net, soon(), "zh").result, Err(Fail::Unusable));
    }
    // a rejected key or a used quota is never asked again (not even for the cell)
    let net = Fake::new(false, vec![(Route::Direct, ok(429, json!({})))]);
    let o = lookup(&scan(310), KEY, &*net, soon(), "zh");
    assert_eq!((o.result, o.sent.len()), (Err(Fail::Quota), 1));
}

#[test]
fn with_chill_the_proxy_then_the_cellular_path_never_the_system_resolver() {
    // the proxy is dead: the bound path answers, and the address goes the same way
    let net = Fake::new(
        true,
        vec![
            (Route::Proxy, Err(NetErr::Down)),
            (Route::Bound, found(1.0, 2.0, 30.0)),
            (Route::Bound, address("A")),
        ],
    );
    assert!(lookup(&scan(310), KEY, &*net, soon(), "zh").result.is_ok());
    assert!(net.calls().iter().all(|c| c.0 != Route::Direct));

    // Google's own "no" through the proxy is the answer: not asked again over the bound path
    let net = Fake::new(true, vec![(Route::Proxy, ok(403, json!({})))]);
    assert_eq!(lookup(&scan(310), KEY, &*net, soon(), "zh").result, Err(Fail::KeyRejected));
    assert_eq!(net.calls().len(), 1);

    // both down: "could not reach Google"
    let net = Fake::new(
        true,
        vec![(Route::Proxy, Err(NetErr::Down)), (Route::Bound, Err(NetErr::Down))],
    );
    assert_eq!(lookup(&scan(310), KEY, &*net, soon(), "zh").result, Err(Fail::NoGoogle));

    // without CHILL: plainly
    let net = Fake::new(false, vec![(Route::Direct, Err(NetErr::Down))]);
    assert_eq!(lookup(&scan(310), KEY, &*net, soon(), "zh").result, Err(Fail::NoGoogle));
}

#[test]
fn a_clock_that_breaks_tls_is_named() {
    let net = Fake::new(
        true,
        vec![(Route::Proxy, Err(NetErr::Clock)), (Route::Bound, Err(NetErr::Clock))],
    );
    assert_eq!(lookup(&scan(310), KEY, &*net, soon(), "zh").result, Err(Fail::Clock));
}

#[test]
fn the_deadline_holds() {
    let net = Fake::new(false, vec![]);
    let past = Instant::now();
    assert_eq!(lookup(&scan(310), KEY, &*net, past, "zh").result, Err(Fail::Timeout));
    assert!(net.calls().is_empty());

    // under 8 s left after the location: no address lookup
    let net = Fake::new(false, vec![(Route::Direct, found(1.0, 2.0, 30.0))]);
    let f = lookup(&scan(310), KEY, &*net, Instant::now() + Duration::from_secs(5), "zh")
        .result
        .unwrap();
    assert_eq!(f.address, None);
    assert_eq!(net.calls().len(), 1);
}

#[test]
fn an_address_that_does_not_come_is_not_a_failure() {
    let net = Fake::new(
        false,
        vec![
            (Route::Direct, found(1.0, 2.0, 30.0)),
            (Route::Direct, ok(200, json!({"status": "REQUEST_DENIED"}))),
        ],
    );
    let f = lookup(&scan(310), KEY, &*net, soon(), "zh").result.unwrap();
    assert_eq!(f.address, None);
}

#[test]
fn mainland_china_is_gcj_and_only_there() {
    // the same numbers the browser check used (location.mjs)
    let net = Fake::waking(
        false,
        true,
        vec![(Route::Proxy, found(39.90872_f64, 116.39748, 30.0)), (Route::Proxy, address("中国北京市东城区 邮政编码: 100006"))],
    );
    let f = lookup(&scan(460), KEY, &*net, soon(), "zh").result.unwrap();
    assert!(f.gcj);
    assert!((f.road.0 - 39.91012).abs() < 1e-4 && (f.road.1 - 116.40372).abs() < 1e-4, "{:?}", f.road);
    assert_eq!((f.lat, f.lng), (39.90872_f64, 116.39748), "GPS kept beside it");
    assert_eq!(f.address.as_deref(), Some("北京市东城区"));
    assert!(net.calls()[1].1.contains("latlng=39.910"), "the address is asked at the road point");

    for mcc in [454, 455, 466, 310] {
        assert!(!in_mainland(Some(mcc), 22.3, 114.2));
    }
    assert!(!in_mainland(Some(460), 1.25, 2.5), "a wrong MCC outside the box");
    assert!(in_mainland(Some(460), 31.2, 121.4));
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "locate-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn stamp(boot: &str, secs: u64, wall: i64, trusted: bool) -> Stamp {
    Stamp {
        wall,
        trusted,
        utc_offset: 28800,
        boot: Some(BootTime {
            boot_id: boot.into(),
            seconds: secs,
        }),
    }
}

fn locator(dir: &std::path::Path) -> Locator {
    let l = Locator::new(dir.to_path_buf(), Some(dir.join("old.key")), Fake::new(false, vec![]));
    std::fs::write(dir.join("location.key"), format!("{KEY}\n")).unwrap();
    l
}

fn done(found_at: f64) -> Outcome {
    Outcome {
        result: Ok(Found {
            method: "wifi",
            lat: found_at,
            lng: 2.0,
            accuracy: 30.0,
            road: (found_at, 2.0),
            gcj: false,
            address: Some("A".into()),
            address_level: "street",
        }),
        sent: vec![json!({"wifiAccessPoints": wifi(), "considerIp": false})],
    }
}

#[test]
fn one_job_at_a_time_then_reuse_for_a_minute() {
    let d = tmp("jobs");
    let l = locator(&d);
    let t0 = Instant::now();
    let at = stamp("b1", 1000, 1_800_000_000, true);
    assert_eq!(l.trigger(Source::Web, t0, &at), Trigger::Started(1));
    assert_eq!(l.trigger(Source::Mcp, t0, &at), Trigger::Joined(1), "a second caller joins");
    assert_eq!(l.last(t0, &at, false)["job"]["state"], "running");
    l.finish(1, &scan(310), done(1.0), t0, &at);
    let later = stamp("b1", 1030, 1_800_000_030, true);
    assert_eq!(
        l.trigger(Source::Web, t0, &later),
        Trigger::Reused { job: 1, age_s: 30 }
    );
    let last = l.last(t0, &later, false);
    assert_eq!(last["job"]["outcome"], "ok");
    assert_eq!(last["fix"]["age_s"], 30);
    assert_eq!(last["fix"]["source"], "web");
    assert!(last["fix"].get("boot_id").is_none());
    assert!(last["job"].get("sent").is_none(), "what was sent only for the page");
    assert_eq!(l.last(t0, &later, true)["job"]["sent"][0]["wifiAccessPoints"][0]["macAddress"], "04:00:5e:00:53:01");
    let h = l.history(50, &later);
    assert_eq!(h["items"][0]["sent_summary"], json!({"wifi": 2, "cell": {"radio": "lte", "mcc": 310, "mnc": 260, "cell": 54321}}));
    assert!(h["items"][0].to_string().find("00:5e:00:53").is_none(), "no BSSID in the history");
}

#[test]
fn each_source_has_five_an_hour() {
    let d = tmp("limits");
    let l = locator(&d);
    let t0 = Instant::now();
    let mut at = stamp("b1", 0, 0, false);
    for i in 0..5u64 {
        let t = t0 + Duration::from_secs(i * 60);
        assert!(matches!(l.trigger(Source::Web, t, &at), Trigger::Started(_)));
        let id = i + 1;
        l.finish(id, &scan(310), Outcome { result: Err(Fail::NotFound), sent: vec![] }, t, &at);
        at.boot.as_mut().unwrap().seconds += 600;
    }
    let t = t0 + Duration::from_secs(300);
    assert_eq!(
        l.trigger(Source::Web, t, &at),
        Trigger::RateLimited { retry_in_s: 3300 }
    );
    assert_eq!(l.allowance(Source::Web, t)["left"], 0);
    assert_eq!(l.allowance(Source::Web, t)["retry_in_s"], 3300);
    assert!(matches!(l.trigger(Source::Mcp, t, &at), Trigger::Started(_)), "MCP has its own five");
    l.finish(6, &scan(310), Outcome { result: Err(Fail::NotFound), sent: vec![] }, t, &at);
    let hour = t0 + Duration::from_secs(3600);
    assert!(matches!(l.trigger(Source::Web, hour, &at), Trigger::Started(_)), "an hour later");
}

#[test]
fn a_failed_job_keeps_the_last_result_apart() {
    let d = tmp("fail");
    let l = locator(&d);
    let t0 = Instant::now();
    let at = stamp("b1", 0, 0, false);
    l.trigger(Source::Web, t0, &at);
    l.finish(1, &scan(310), done(1.0), t0, &at);
    let later = stamp("b1", 400, 0, false);
    assert!(matches!(l.trigger(Source::Web, t0, &later), Trigger::Started(2)));
    l.finish(2, &scan(310), Outcome { result: Err(Fail::Quota), sent: vec![] }, t0, &later);
    let v = l.last(t0, &later, true);
    assert_eq!(v["job"]["id"], 2);
    assert_eq!(v["job"]["outcome"], "quota");
    assert_eq!(v["job"]["error"], "Google 配额用完");
    assert_eq!(v["job"]["cell"]["cellTowers"][0]["cellId"], 54321, "the raw cell for the page");
    assert_eq!(v["fix"]["job"], 1, "the old result, marked by its own job");
    assert_eq!(v["fix"]["age_s"], 400);
    assert!(l.last(t0, &later, false)["job"].get("cell").is_none());
}

#[test]
fn no_key_no_job() {
    let d = tmp("nokey");
    let l = Locator::new(d.clone(), None, Fake::new(false, vec![]));
    assert_eq!(l.trigger(Source::Web, Instant::now(), &stamp("b", 0, 0, false)), Trigger::NoKey);
}

#[test]
fn age_survives_a_restart_and_a_reboot_only_with_a_trusted_clock() {
    let e = json!({"t": 1_800_000_000, "clock_trusted": true, "boot_id": "b1", "boot_s": 100});
    assert_eq!(age_s(&e, &stamp("b1", 160, 0, false)), Some(60), "same boot: the boot clock");
    assert_eq!(age_s(&e, &stamp("b2", 5, 1_800_000_600, true)), Some(600));
    assert_eq!(age_s(&e, &stamp("b2", 5, 1_800_000_600, false)), None);
    let untrusted = json!({"t": 1_800_000_000, "clock_trusted": false, "boot_id": "b1", "boot_s": 100});
    assert_eq!(age_s(&untrusted, &stamp("b2", 5, 1_800_000_600, true)), None);
}

#[test]
fn an_unknown_age_is_never_reused() {
    let d = tmp("unknown-age");
    let l = locator(&d);
    let t0 = Instant::now();
    let at = stamp("b1", 0, 0, false);
    l.trigger(Source::Web, t0, &at);
    l.finish(1, &scan(310), done(1.0), t0, &at);
    let rebooted = stamp("b2", 10, 0, false);
    assert!(matches!(l.trigger(Source::Web, t0, &rebooted), Trigger::Started(2)));
}

#[test]
fn history_is_a_ring_of_200_kept_on_disk() {
    let d = tmp("ring");
    let l = locator(&d);
    let t0 = Instant::now();
    for i in 0..205u64 {
        let at = stamp("b1", i * 100, 0, false);
        let id = match l.trigger(Source::Web, t0 + Duration::from_secs(i * 3600), &at) {
            Trigger::Started(id) => id,
            other => panic!("{other:?}"),
        };
        l.finish(id, &scan(310), done(i as f64 / 1000.0), t0, &at);
    }
    let at = stamp("b1", 205 * 100, 0, false);
    assert_eq!(l.history(500, &at)["total"], 200);
    let again = locator(&d);
    let h = again.history(3, &at);
    assert_eq!(h["total"], 200);
    assert_eq!(h["items"][0]["job"], 205, "newest first");
    assert_eq!(h["items"].as_array().unwrap().len(), 3);
    assert!(matches!(again.trigger(Source::Web, t0, &at), Trigger::Started(206)), "job numbers go on");
}

#[test]
fn keys_are_checked_kept_owner_only_and_removed() {
    use std::os::unix::fs::PermissionsExt;
    assert!(valid_key(KEY));
    assert!(!valid_key("short"));
    assert!(!valid_key("AIzaSyA test key 0123456789abcdefghijk"));
    assert!(!valid_key("AIzaSyA\ntest-key-0123456789abcdefghijk"));
    assert!(!valid_key(&"a".repeat(201)));

    let d = tmp("key");
    let l = Locator::new(d.clone(), Some(d.join("old.key")), Fake::new(false, vec![]));
    assert_eq!(l.key_state()["saved"], false);
    let st = l.save_key(KEY).unwrap();
    assert_eq!((st["hint"].as_str(), st["key"].as_str()), (Some("hijk"), Some(KEY)));
    let mode = std::fs::metadata(l.key_path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(l.save_key("bad key").is_err());
    assert_eq!(l.key().as_deref(), Some(KEY), "a refused key leaves the kept one");
    l.clear_key().unwrap();
    assert_eq!(l.key(), None);
    l.clear_key().unwrap();

    std::fs::write(l.key_path(), "not a key\n").unwrap();
    assert_eq!(l.key_state()["saved"], false, "a damaged file is no key");
}

#[test]
fn the_old_web_key_is_taken_over_and_removed_with_ours() {
    let d = tmp("old-key");
    let old = d.join("web-location.key");
    std::fs::write(&old, format!("{KEY}\n")).unwrap();
    let l = Locator::new(d.clone(), Some(old.clone()), Fake::new(false, vec![]));
    assert_eq!(l.key().as_deref(), Some(KEY));
    assert!(l.key_path().exists(), "copied in");
    assert!(old.exists(), "left for a luyaz-web rollback");
    l.clear_key().unwrap();
    assert!(!old.exists() && !l.key_path().exists());
}

#[test]
fn a_key_is_kept_only_when_google_takes_it() {
    for (answer, expect) in [
        (found(1.0, 2.0, 30.0), Ok(())),
        (ok(404, json!({})), Ok(())),
        (ok(429, json!({})), Ok(())),
        (ok(403, json!({})), Err(Fail::KeyRejected)),
        (ok(500, json!({})), Err(Fail::Unusable)),
        (Err(NetErr::Down), Err(Fail::NoGoogle)),
    ] {
        let net = Fake::new(false, vec![(Route::Direct, answer)]);
        assert_eq!(check_key(KEY, Some(&cell(310)), &*net), expect);
        assert_eq!(net.calls()[0].2["considerIp"], false);
    }
}

#[test]
fn http_replies_are_read_whole() {
    let r = parse_http(b"HTTP/1.1 404 Not Found\r\nContent-Length: 13\r\n\r\n{\"error\":{}}\nextra").unwrap();
    assert_eq!((r.status, r.body.clone()), (404, json!({"error": {}})));
    let r = parse_http(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"a\":\r\n2\r\n1}\r\n0\r\n\r\n").unwrap();
    assert_eq!(r.body, json!({"a": 1}));
    let r = parse_http(b"HTTP/1.0 200 OK\r\n\r\n{\"b\":2}").unwrap();
    assert_eq!(r.body, json!({"b": 2}));
    assert!(parse_http(b"garbage").is_none());
}

#[test]
fn addresses_are_tidied() {
    assert_eq!(tidy_address("中国上海市徐汇区漕溪北路88号 邮政编码: 200030"), "上海市徐汇区漕溪北路88号");
    assert_eq!(tidy_address("1 Test Road, Springfield"), "1 Test Road, Springfield");
}

// ── the mainland: Google only through CHILL (owner 12-05) ───────────────────────────────────

#[test]
fn in_the_mainland_a_stopped_chill_is_woken_and_put_back() {
    let net = Fake::waking(false, true, vec![(Route::Proxy, found(31.2, 121.4, 30.0))]);
    let deadline = Instant::now() + Duration::from_secs(7); // too little for the address
    assert!(lookup(&scan(460), KEY, &*net, deadline, "zh").result.is_ok());
    assert_eq!(net.wakes.load(SeqCst), 1);
    assert_eq!(net.releases.load(SeqCst), 1, "CHILL back to how it was");
}

#[test]
fn in_the_mainland_chill_that_will_not_start_says_so_without_asking_anyone() {
    let net = Fake::waking(false, false, vec![]);
    let o = lookup(&scan(460), KEY, &*net, soon(), "zh");
    assert_eq!(o.result.unwrap_err(), Fail::ChillOff);
    assert!(net.calls().is_empty(), "no plain request the firewall would swallow");
    assert_eq!(net.releases.load(SeqCst), 1);
}

#[test]
fn in_the_mainland_dead_nodes_are_named_and_nothing_goes_around_chill() {
    let net = Fake::new(true, vec![(Route::Proxy, Err(NetErr::Down))]);
    let o = lookup(&scan(460), KEY, &*net, soon(), "zh");
    assert_eq!(o.result.unwrap_err(), Fail::ChillNodes);
    assert_eq!(net.calls().len(), 1, "only CHILL: Bound and Direct cannot reach Google there");
    assert_eq!(net.wakes.load(SeqCst), 0, "a running CHILL is not woken");
    assert_eq!(net.releases.load(SeqCst), 0);
}

#[test]
fn abroad_chill_is_never_woken() {
    let net = Fake::waking(false, true, vec![(Route::Direct, found(19.4, -99.1, 20.0))]);
    let deadline = Instant::now() + Duration::from_secs(7);
    assert!(lookup(&scan(334), KEY, &*net, deadline, "zh").result.is_ok());
    assert_eq!(net.wakes.load(SeqCst), 0);
}

#[test]
fn a_key_check_in_the_mainland_wakes_chill_too() {
    let net = Fake::waking(false, true, vec![(Route::Proxy, ok(404, json!({})))]);
    assert_eq!(check_key(KEY, Some(&cell(460)), &*net), Ok(()));
    assert_eq!((net.wakes.load(SeqCst), net.releases.load(SeqCst)), (1, 1));
}

#[test]
fn the_new_reasons_have_codes_and_words() {
    for f in [Fail::ChillOff, Fail::ChillNodes] {
        assert!(f.code().starts_with("chill_") && f.zh().contains("CHILL") && f.en().contains("CHILL"));
    }
}

#[test]
fn entries_of_a_lost_mode_segment_carry_it_and_lost_fixes_are_not_counted() {
    let d = tmp("seg");
    let l = locator(&d);
    let t0 = Instant::now();
    let at = stamp("b1", 1000, 1_800_000_000, true);
    // no segment: no tag
    assert_eq!(l.trigger(Source::Web, t0, &at), Trigger::Started(1));
    l.finish(1, &scan(310), done(1.0), t0, &at);
    l.set_segment(Some(3));
    // lost mode's own fixes never meet the web/MCP hourly allowance
    for i in 0..(PER_HOUR as u64 + 3) {
        let now = stamp("b1", 1100 + i * 100, 1_800_000_100 + (i as i64) * 100, true);
        let Trigger::Started(id) = l.trigger(Source::Lost, t0, &now) else {
            panic!("lost fix {i} was not started")
        };
        l.finish(id, &scan(310), done(2.0 + i as f64), t0, &now);
    }
    assert_eq!(l.allowance(Source::Web, t0)["left"], PER_HOUR - 1, "only the web fix counted");
    l.set_segment(None);
    let h = l.history(50, &stamp("b1", 5000, 1_800_004_000, true));
    let entries = h["items"].as_array().unwrap();
    let tagged = entries.iter().filter(|e| e["seg"] == 3).count();
    let untagged = entries.iter().filter(|e| e.get("seg").is_none()).count();
    assert_eq!((tagged, untagged), (PER_HOUR + 3, 1));
    assert!(entries.iter().filter(|e| e["seg"] == 3).all(|e| e["source"] == "lost"));
    // the track: that segment's points only, oldest first; another segment has none
    let t = l.track(3, &stamp("b1", 5000, 1_800_004_000, true));
    let jobs: Vec<u64> = t["items"].as_array().unwrap().iter().map(|e| e["job"].as_u64().unwrap()).collect();
    assert_eq!(jobs.len(), PER_HOUR + 3);
    assert!(jobs.windows(2).all(|w| w[0] < w[1]));
    assert!(l.track(4, &stamp("b1", 5000, 1_800_004_000, true))["items"].as_array().unwrap().is_empty());
}
