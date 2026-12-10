//! Tests for wifi_share.rs (playability P2: D16, D20, D26, CX6, CX9, E8).

use super::wifi_share::*;
use super::{Compat, Sources};
use axum::extract::{ConnectInfo, Request, State};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{Duration, SystemTime};

const SALT: &[u8] = b"test-salt";

fn uci(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (format!("wireless.{k}"), (*v).to_owned()))
        .collect()
}

/// The device's layout (B31, u60g 12-05; names and keys made up): one name on both bands, guests
/// off, each AP's interface in uci.
fn home() -> Vec<(&'static str, &'static str)> {
    vec![
        ("zte_mbb.wifi_onoff", "1"),
        ("wifi0.disabled", "0"),
        ("wifi1.disabled", "0"),
        ("main_2g.ssid", "Fake-Net"),
        ("main_2g.encryption", "psk2+ccmp"),
        ("main_2g.key", "fake-secret-1"),
        ("main_2g.disabled", "0"),
        ("main_5g.ssid", "Fake-Net"),
        ("main_5g.encryption", "psk2+psk3+ccmp"),
        ("main_5g.key", "fake-secret-1"),
        ("main_5g.disabled", "0"),
        ("guest_2g.ssid", "Fake_Guest"),
        ("guest_2g.encryption", "psk3+ccmp"),
        ("guest_2g.key", "fake-secret-2"),
        ("guest_2g.disabled", "1"),
        ("guest_2g.ifname", "wlan1"),
        ("guest_5g.ssid", "Fake_Guest"),
        ("guest_5g.encryption", "psk3+ccmp"),
        ("guest_5g.key", "fake-secret-2"),
        ("guest_5g.disabled", "1"),
        ("guest_5g.ifname", "wlan3"),
    ]
}

const IW: &str = "phy#1\n\tInterface wlan2\n\t\tifindex 9\n\t\tssid Fake-Net\n\t\ttype AP\nphy#0\n\tInterface wlan0\n\t\tifindex 7\n\t\tssid Fake-Net\n\t\ttype AP\n";

fn seen(pairs: &[(&str, &str)], iw: Option<&str>, applying: bool) -> Seen {
    Seen {
        uci: uci(pairs),
        on_air: iw.map(parse_iw_dev),
        applying,
    }
}

fn set(
    mut v: Vec<(&'static str, &'static str)>,
    k: &'static str,
    val: &'static str,
) -> Vec<(&'static str, &'static str)> {
    v.retain(|(x, _)| *x != k);
    v.push((k, val));
    v
}

#[test]
fn qr_types_from_real_uci_values() {
    for e in [
        "psk2+ccmp",
        "psk3+ccmp",
        "psk2+psk3+ccmp",
        "psk2",
        "psk",
        "sae",
        "sae-mixed",
        "psk-mixed+tkip+ccmp",
    ] {
        assert_eq!(qr_type(e), Some("WPA"), "{e}");
        assert_eq!(qr_type_with(e, "k"), Some("WPA"), "{e}");
    }
    assert_eq!(qr_type("none"), Some("nopass"));
    assert_eq!(qr_type(""), Some("nopass"));
    // a key with no encryption named is not taken for open
    assert_eq!(qr_type_with("", "some-key"), None);
    assert_eq!(qr_type_with("none", "old-key"), Some("nopass"));
    for e in ["wep-open", "wpa2+ccmp", "owe", "ccmp", "psk2+weird"] {
        assert_eq!(qr_type(e), None, "{e}");
    }
}

#[test]
fn uri_escapes_and_flags() {
    assert_eq!(
        uri("WPA", "Home", "pass", false),
        "WIFI:T:WPA;S:Home;P:pass;;"
    );
    assert_eq!(
        uri("WPA", r#"a;b,c:d"e\f"#, r#"p;w,:"\"#, true),
        r#"WIFI:T:WPA;S:a\;b\,c\:d\"e\\f;P:p\;w\,\:\"\\;H:true;;"#
    );
    assert_eq!(
        uri("nopass", "Cafe", "ignored", false),
        "WIFI:T:nopass;S:Cafe;;"
    );
    // Chinese name: UTF-8 as is
    assert_eq!(
        uri("WPA", "家里的网", "12345678", false),
        "WIFI:T:WPA;S:家里的网;P:12345678;;"
    );
    // 32-byte name + 63-character password, and a 64-hex PSK, go through whole
    let name = "N".repeat(32);
    let pw63 = "x".repeat(63);
    let u = uri("WPA", &name, &pw63, false);
    assert!(u.contains(&format!("S:{name};")) && u.contains(&format!("P:{pw63};")));
    let hex64 = "0123456789abcdef".repeat(4);
    assert!(uri("WPA", "H", &hex64, false).contains(&format!("P:{hex64};")));
}

#[test]
fn iw_dev_names_are_unescaped() {
    let out = "\tInterface wlan1\n\t\tssid \\xe5\\xae\\xb6 guest\\x5c\n\t\ttype AP\n\tInterface wlan9\n\t\ttype managed\n";
    assert_eq!(
        parse_iw_dev(out),
        vec![
            ("wlan1".to_string(), "家 guest\\".to_string()),
            ("wlan9".to_string(), String::new())
        ]
    );
    // a broken escape stays as it is, never panics
    assert_eq!(parse_iw_dev("Interface w\nssid a\\x\n")[0].1, "a\\x");
    assert_eq!(parse_iw_dev("Interface w\nssid a\\xé9\n")[0].1, "a\\xé9");
}

#[test]
fn list_has_no_password_and_says_why() {
    let v = list_data(&seen(&home(), Some(IW), false), SALT);
    let text = v.to_string();
    assert!(!text.contains("fake-secret") && !text.contains("fake-secret-2"));
    let aps = v["aps"].as_array().unwrap();
    assert_eq!(aps.len(), 4);
    let by = |id: &str| aps.iter().find(|a| a["id"] == id).unwrap().clone();
    assert_eq!(by("main_2g")["share"], true);
    assert_eq!(by("main_5g")["encryption"], "wpa");
    assert_eq!(by("main_5g")["running"], "yes");
    assert_eq!(by("guest_2g")["why"], "off");
    assert_eq!(v["on"], true);
    assert_eq!(v["applying"], false);
}

#[test]
fn band_follows_the_radio_mode() {
    let band = |pairs: &[(&str, &str)]| {
        let v = list_data(&seen(pairs, Some(IW), false), SALT);
        let aps = v["aps"].as_array().unwrap().clone();
        let by = |id: &str| aps.iter().find(|a| a["id"] == id).unwrap()["band"].clone();
        (by("main_2g"), by("main_5g"))
    };
    // no hwmode in uci: the stock bands
    assert_eq!(band(&home()), (json!("2g"), json!("5g")));
    // 2.4 + 6 GHz
    let six = set(set(set(home(), "wifi0.hwmode", "11beg"), "wifi1.hwmode", "11bea"), "wifi1.band", "3");
    assert_eq!(band(&six), (json!("2g"), json!("6g")));
    // 5 + 6 GHz: the first radio on 5 GHz
    let hi = set(six, "wifi0.hwmode", "11bea");
    assert_eq!(band(&hi), (json!("5g"), json!("6g")));
}

#[test]
fn stopped_5g_and_master_off_and_radio_off() {
    // 5G stopped for radar: uci on, nothing broadcasting on wlan2
    let iw2 = "\tInterface wlan0\n\t\tssid Fake-Net\n\t\ttype AP\n\tInterface wlan2\n\t\ttype AP\n";
    let a = aps(&seen(&home(), Some(iw2), false));
    assert_eq!(a[1].why, Some("not_running"));
    assert_eq!(a[0].why, None);
    let off = aps(&seen(
        &set(home(), "zte_mbb.wifi_onoff", "0"),
        Some(IW),
        false,
    ));
    assert!(off.iter().all(|x| x.why == Some("wifi_off")));
    let r5 = aps(&seen(&set(home(), "wifi1.disabled", "1"), Some(IW), false));
    assert_eq!(r5[1].why, Some("radio_off"));
    // iw could not be read: a main AP is not proven running, not shareable
    let blind = aps(&seen(&home(), None, false));
    assert_eq!(blind[0].why, Some("not_running"));
}

#[test]
fn guest_running_by_interface_or_name_or_unconfirmed() {
    let g = set(
        set(home(), "guest_2g.disabled", "0"),
        "guest_5g.disabled",
        "0",
    );
    // its interface not there at all: shareable, unconfirmed (D26)
    let a = aps(&seen(&g, Some(IW), false));
    assert_eq!((a[2].running, a[2].why), ("unknown", None));
    // on its own interface
    let iw3 = format!("{IW}\tInterface wlan1\n\t\tssid Fake_Guest\n\t\ttype AP\n");
    assert_eq!(aps(&seen(&g, Some(&iw3), false))[2].running, "yes");
    // under another interface name than uci says: found by name
    let other = format!("{IW}\tInterface wlan7\n\t\tssid Fake_Guest\n\t\ttype AP\n");
    assert_eq!(aps(&seen(&g, Some(&other), false))[2].running, "yes");
    // its interface up broadcasting nothing: not running
    let silent = format!("{IW}\tInterface wlan1\n\t\ttype AP\n");
    assert_eq!(
        aps(&seen(&g, Some(&silent), false))[2].why,
        Some("not_running")
    );
    // guest with the main network's name: the main interfaces do not count for it
    let same = set(
        set(g.clone(), "guest_2g.ssid", "Fake-Net"),
        "guest_5g.ssid",
        "Fake-Net",
    );
    assert_eq!(aps(&seen(&same, Some(IW), false))[2].running, "unknown");
    // no ifname in uci, nothing seen: unconfirmed
    let noif = set(set(g, "guest_2g.ifname", ""), "guest_5g.ifname", "");
    assert_eq!(aps(&seen(&noif, Some(IW), false))[2].running, "unknown");
}

#[test]
fn same_qr_on_both_bands_groups_into_one_row() {
    let v = list_data(&seen(&home(), Some(IW), false), SALT);
    // main_2g psk2, main_5g psk2+psk3: both `WPA`, same name and key: the same QR
    assert_eq!(v["aps"][0]["qr"], v["aps"][1]["qr"]);
    assert!(v["aps"][0]["qr"].is_string());
    let diff = list_data(
        &seen(&set(home(), "main_5g.key", "other-key"), Some(IW), false),
        SALT,
    );
    assert_ne!(diff["aps"][0]["qr"], diff["aps"][1]["qr"]);
    // not shareable: no `qr`
    assert_eq!(v["aps"][2]["qr"], Value::Null);
}

#[test]
fn applying_window_blocks_every_ap() {
    let a = aps(&seen(&home(), Some(IW), true));
    assert!(a.iter().all(|x| x.why.is_some()));
    assert_eq!(a[0].why, Some("applying"));
    // the window itself, on real files
    let dir = std::env::temp_dir().join(format!("wifi-share-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("wireless");
    std::fs::write(&f, "x").unwrap();
    let now = SystemTime::now();
    assert!(changed_within_for_test(
        std::slice::from_ref(&f),
        Duration::from_secs(60),
        now
    ));
    assert!(!changed_within_for_test(
        std::slice::from_ref(&f),
        Duration::from_secs(60),
        now + Duration::from_secs(61)
    ));
    // the clock went back after the write: still applying, unless it is a reset hours back
    assert!(changed_within_for_test(
        std::slice::from_ref(&f),
        Duration::from_secs(60),
        now - Duration::from_secs(600)
    ));
    assert!(!changed_within_for_test(
        std::slice::from_ref(&f),
        Duration::from_secs(60),
        now - Duration::from_secs(3 * 3600)
    ));
    assert!(!changed_within_for_test(
        &[dir.join("missing")],
        Duration::from_secs(60),
        now
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn key_gives_uri_and_refuses_with_a_reason() {
    let s = seen(&home(), Some(IW), false);
    let d = key_data(&s, "main_5g", SALT).unwrap();
    assert_eq!(d["uri"], "WIFI:T:WPA;S:Fake-Net;P:fake-secret-1;;");
    assert_eq!(d["password"], "fake-secret-1");
    assert_eq!(d["hidden"], false);
    assert_eq!(key_data(&s, "guest_2g", SALT), Err((409, "off")));
    assert_eq!(key_data(&s, "nope", SALT), Err((404, "no_such_ap")));
    assert_eq!(
        key_data(&seen(&home(), Some(IW), true), "main_2g", SALT),
        Err((409, "applying"))
    );
    // hidden
    let h = key_data(
        &seen(&set(home(), "main_2g.hidden", "1"), Some(IW), false),
        "main_2g",
        SALT,
    )
    .unwrap();
    assert!(h["uri"].as_str().unwrap().ends_with("H:true;;"));
    // the list's rev and the key's rev are the same for the same settings
    let list = list_data(&s, SALT);
    assert_eq!(list["aps"][1]["rev"], d["rev"]);
}

#[test]
fn open_network_never_gives_the_old_password() {
    // CX6: the guest was switched to open, its old key is still in uci
    let g = set(
        set(
            set(home(), "guest_2g.disabled", "0"),
            "guest_2g.encryption",
            "none",
        ),
        "guest_5g.disabled",
        "0",
    );
    let d = key_data(&seen(&g, Some(IW), false), "guest_2g", SALT).unwrap();
    assert_eq!(d["uri"], "WIFI:T:nopass;S:Fake_Guest;;");
    assert_eq!(d["password"], "");
    assert!(!d.to_string().contains("fake-secret-2"));
    // WPA without a key is not shareable
    let nokey = set(home(), "main_2g.key", "");
    assert_eq!(
        key_data(&seen(&nokey, Some(IW), false), "main_2g", SALT),
        Err((409, "no_password"))
    );
    // unknown encryption
    let wep = set(home(), "main_2g.encryption", "wep-open");
    assert_eq!(
        key_data(&seen(&wep, Some(IW), false), "main_2g", SALT),
        Err((409, "unsupported_encryption"))
    );
}

#[test]
fn rev_changes_with_the_password_only_salted() {
    let a = aps(&seen(&home(), Some(IW), false));
    let b = aps(&seen(
        &set(home(), "main_2g.key", "another-pass"),
        Some(IW),
        false,
    ));
    assert_ne!(rev(&a[0], SALT), rev(&b[0], SALT));
    assert_eq!(rev(&a[1], SALT), rev(&b[1], SALT));
    assert_ne!(rev(&a[0], SALT), rev(&a[0], b"other"));
    assert!(!rev(&a[0], SALT).contains("fake-secret"));
}

#[test]
fn log_line_has_no_password() {
    let l = log_line("main_5g", 7);
    assert!(l.contains("main_5g") && !l.contains("fake-secret") && !l.contains("Fake-Net"));
}

#[tokio::test]
async fn through_the_router_from_loopback() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let root = std::env::temp_dir().join(format!("wifi-share-route-{}", std::process::id()));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let c = Compat::new(root.to_str().unwrap(), Sources::none());
    tokio::spawn(super::serve(l, c));
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /api/wifi/share HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let status: u16 = out[9..12].parse().unwrap();
    // routed and past the peer check (no wireless config in the test: never 403 or 404)
    assert!(status != 403 && status != 404, "{out}");
}

#[tokio::test]
async fn not_loopback_is_403_before_reading_anything() {
    let mk = |addr: &str| {
        let mut r = Request::builder()
            .uri("/api/wifi/share?ap=main_2g")
            .body(axum::body::Body::empty())
            .unwrap();
        r.extensions_mut()
            .insert(ConnectInfo(addr.parse::<SocketAddr>().unwrap()));
        r
    };
    assert!(loopback(&mk("127.0.0.1:5000")));
    assert!(!loopback(&mk("192.0.2.10:5000")));
    // no peer at all: not loopback
    let bare = Request::builder()
        .uri("/")
        .body(axum::body::Body::empty())
        .unwrap();
    assert!(!loopback(&bare));
    let root = std::env::temp_dir().join(format!("wifi-share-403-{}", std::process::id()));
    let c = Compat::new(root.to_str().unwrap(), Sources::none());
    let resp = share(State(c), mk("192.0.2.10:5000")).await;
    assert_eq!(resp.status().as_u16(), 403);
    let body = axum::body::to_bytes(resp.into_body(), 1 << 16)
        .await
        .unwrap();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v, json!({"ok": false, "error": "loopback only"}));
}
