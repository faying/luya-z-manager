//! 1207-S1: `sms.send_raw` (the admin web's compose page) end to end through `/control`, on the
//! CLI ubus backend the device uses, with `mock_ubus.sh` answering in B31's shape (`result` 3,
//! then command status 3). Before 1207-S1 the mock answered `{"result":"success"}`, which
//! `send_accepted` reads as a refusal: no test had ever gone down this path.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

fn post(port: u16, body: &str) -> Option<String> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    let req = format!(
        "POST /control HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    Some(out)
}

#[test]
fn send_raw_over_the_cli_backend_reports_sent() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let root = std::env::temp_dir().join(format!("luyaz-sms-send-raw-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data/luyaz/core")).unwrap();
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_luyaz-core"))
        .args(["-p", &port.to_string(), "--data-dir"])
        .arg(root.join("core"))
        .env("LUYAZ_HOST_ROOT", &root)
        .env("LUYAZ_PID_FILE", "")
        .env("LUYAZ_UBUS", "cli")
        .env(
            "LUYAZ_UBUS_BIN",
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/mock_ubus.sh"),
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let body = r#"{"action":"sms.send_raw","source":"web","op_id":"t-1207-s1","params":{"number":"10086","message_hex":"6D4B8BD5","sms_time":"26;08;27;04;00;00;+;0"}}"#;
    let t0 = Instant::now();
    let mut reply = None;
    while t0.elapsed() < Duration::from_secs(20) {
        // until the first round is done /control answers 503 busy (server.rs); nothing was sent
        if let Some(r) = post(port, body).filter(|r| !r.starts_with("HTTP/1.1 503")) {
            reply = Some(r);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = c.kill();
    let _ = c.wait();
    let _ = std::fs::remove_dir_all(&root);
    let reply = reply.expect("the core never answered");
    let json = reply.split("\r\n\r\n").nth(1).unwrap_or("");
    let v: serde_json::Value =
        serde_json::from_str(json.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {reply}"));
    assert_eq!(v["ok"], true, "{reply}");
    assert_eq!(v["result"]["status"], 3, "{reply}");
}
