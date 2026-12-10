//! Wi-Fi sharing for the screen's 「扫码连接」 drawer (playability P2, 12-05; eng review D15, D16,
//! D20, D26, CX5, CX6, CX9, E8).
//!
//! - `GET /api/wifi/share`: the four APs (main and guest, per band) with what a QR needs to know
//!   but no password: name, encryption kind, hidden, configured on, running, shareable and why
//!   not, and `rev`, an opaque fingerprint of the AP's settings *including* the password (salted
//!   per process, never the password itself), so a drawer showing a QR can tell a password change,
//!   and `qr`: the same value for APs that give the same QR (one name and password on both
//!   bands), so the drawer can show them as one row.
//! - `GET /api/wifi/share?ap=<id>`: asked only after the owner confirmed on the screen. Reads the
//!   settings and what is running again and answers `{uri, ssid, password, hidden, rev}`; `uri` is
//!   the `WIFI:` string built here (D20), the only place that sees uci's encryption values. An open
//!   network answers no password even when an old one is still in uci (CX6); a key with no
//!   encryption named is not taken for open.
//! - Loopback only, checked on the peer, not on the listener (E8): the listener may be bound to a
//!   LAN address with a token. luyaz-web forwards only its exact `ON_U60D` list (this path is not
//!   on it) and the MCP side goes through luyaz-web.
//! - Running: from `iw dev` (one read), on the interface uci names (`wireless.<id>.ifname`;
//!   `wlan0`/`wlan2` for the main APs when it does not say). A main AP must be seen broadcasting
//!   the name uci holds, else not shareable (5G stopped for radar, not up yet). A guest seen on
//!   no interface is shareable, marked unconfirmed (D26); seen with its interface up under
//!   another name (or none), not running.
//! - Settings just changed (D26): the vendor reload lands ~40 s after the write, the old network
//!   is still on the air meanwhile. Within [`APPLY_WINDOW`] of the last change of the `wireless`
//!   config (its file or uncommitted delta), nothing is shareable (`applying`).
//! - The log never has a password: one line per key given, the AP only.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use axum::{
    extract::{ConnectInfo, Request, State},
    response::Response,
};
use serde_json::{Value, json};

use super::{Compat, reply};

pub const APPLY_WINDOW: Duration = Duration::from_secs(60);
const DEADLINE: Duration = Duration::from_secs(3);

/// (id, kind, band, radio section, interface when uci does not say: `wireless.<id>.ifname` has it
/// on B31, `wlan1`/`wlan3` for the guests on u60g 12-05)
const APS: [(&str, &str, &str, &str, Option<&str>); 4] = [
    ("main_2g", "main", "2g", "wifi0", Some("wlan0")),
    ("main_5g", "main", "5g", "wifi1", Some("wlan2")),
    ("guest_2g", "guest", "2g", "wifi0", None),
    ("guest_5g", "guest", "5g", "wifi1", None),
];

/// How a QR names the encryption: `WPA` (WPA2, WPA3, mixed), `nopass`, or `None` (not one a
/// phone can join from a QR: WEP, enterprise, OWE, anything not known) (CX9: uci's real values
/// are `psk2+ccmp`, `psk3+ccmp`, `psk2+psk3+ccmp`, `none`). For an AP use [`qr_type_with`].
#[cfg(test)]
pub fn qr_type(enc: &str) -> Option<&'static str> {
    qr_type_with(enc, "")
}

/// The QR's `T:` for an AP's encryption and key: as [`qr_type`], and no encryption named but a
/// key set is not taken for open.
pub fn qr_type_with(enc: &str, key: &str) -> Option<&'static str> {
    if enc.trim().is_empty() && !key.is_empty() {
        return None;
    }
    let e = enc.trim().to_ascii_lowercase();
    if e.is_empty() || e == "none" {
        return Some("nopass");
    }
    const KEY: [&str; 7] = [
        "psk",
        "psk2",
        "psk3",
        "sae",
        "sae-mixed",
        "psk-mixed",
        "wpa3",
    ];
    const CIPHER: [&str; 6] = ["ccmp", "tkip", "aes", "gcmp", "ccmp256", "gcmp256"];
    let mut has_key = false;
    for t in e.split('+') {
        if KEY.contains(&t) {
            has_key = true;
        } else if !CIPHER.contains(&t) {
            return None;
        }
    }
    has_key.then_some("WPA")
}

/// `WIFI:` field escaping: `\ ; , : "` get a backslash.
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | ';' | ',' | ':' | '"') {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// The `WIFI:` string (ZXing's format). `t` from [`qr_type`].
pub fn uri(t: &str, ssid: &str, password: &str, hidden: bool) -> String {
    let mut u = format!("WIFI:T:{t};S:{};", escape(ssid));
    if t != "nopass" {
        u.push_str(&format!("P:{};", escape(password)));
    }
    if hidden {
        u.push_str("H:true;");
    }
    u.push(';');
    u
}

/// `iw dev` → (interface, broadcast name; "" when it broadcasts none). iw escapes a name's
/// non-printable bytes (and so every byte of a Chinese name) as `\xNN`.
pub fn parse_iw_dev(out: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for l in out.lines() {
        let t = l.trim();
        if let Some(i) = t.strip_prefix("Interface ") {
            v.push((i.trim().to_owned(), String::new()));
        } else if let (Some(last), Some(s)) = (v.last_mut(), t.strip_prefix("ssid ")) {
            last.1 = unescape_iw(s);
        }
    }
    v
}

fn unescape_iw(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'\\'
            && i + 4 <= b.len()
            && b[i + 1] == b'x'
            && let (Some(h), Some(l)) = (hex(b[i + 2]), hex(b[i + 3]))
        {
            out.push((h * 16 + l) as u8);
            i += 4;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the endpoint reads of the device, for one answer.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub uci: BTreeMap<String, String>,
    /// `iw dev`'s (interface, name); `None` when it could not be read.
    pub on_air: Option<Vec<(String, String)>>,
    /// Inside the window after a settings change.
    pub applying: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ap {
    pub id: &'static str,
    pub kind: &'static str,
    pub band: &'static str,
    pub ssid: String,
    pub enc: String,
    pub key: String,
    pub hidden: bool,
    pub on: bool,
    /// "yes" | "no" | "unknown"
    pub running: &'static str,
    /// `None`: shareable; else why not.
    pub why: Option<&'static str>,
}

fn get<'a>(m: &'a BTreeMap<String, String>, k: &str) -> &'a str {
    m.get(&format!("wireless.{k}")).map_or("", String::as_str)
}

pub fn aps(s: &Seen) -> Vec<Ap> {
    let u = &s.uci;
    let master = get(u, "zte_mbb.wifi_onoff") != "0";
    APS.iter()
        .map(|&(id, kind, band, radio, default_if)| {
            let ifname = get(u, &format!("{id}.ifname"));
            let iface = (!ifname.is_empty()).then_some(ifname).or(default_if);
            let main = kind == "main";
            // a radio mode (luyaz_wifi::modes) can put 5 or 6 GHz on either radio
            let band = luyaz_wifi::modes::radio_band(u, radio).map_or(band, |b| b.id());
            let ssid = get(u, &format!("{id}.ssid")).to_owned();
            let enc = get(u, &format!("{id}.encryption")).to_owned();
            let key = get(u, &format!("{id}.key")).to_owned();
            let on = !ssid.is_empty() && get(u, &format!("{id}.disabled")) != "1";
            let radio_on = get(u, &format!("{radio}.disabled")) != "1";
            let running = match &s.on_air {
                None => "unknown",
                Some(air) => {
                    let mains: Vec<&str> = APS
                        .iter()
                        .filter(|a| a.1 == "main")
                        .filter_map(|a| {
                            let n = get(u, &format!("{}.ifname", a.0));
                            if n.is_empty() { a.4 } else { Some(n) }
                        })
                        .collect();
                    let on_if = |i: &str| air.iter().any(|(n, x)| n == i && *x == ssid);
                    if !ssid.is_empty() && iface.is_some_and(on_if) {
                        "yes"
                    } else if !main
                        && !ssid.is_empty()
                        && air
                            .iter()
                            .any(|(n, x)| !mains.contains(&n.as_str()) && *x == ssid)
                    {
                        // a guest under another name than uci says
                        "yes"
                    } else if main || iface.is_some_and(|i| air.iter().any(|(n, _)| n == i)) {
                        // a main AP must be seen broadcasting its name; a guest whose interface is
                        // up with another name (or none) is not running either
                        "no"
                    } else {
                        "unknown"
                    }
                }
            };
            let t = qr_type_with(&enc, &key);
            let why = if !master {
                Some("wifi_off")
            } else if !radio_on {
                Some("radio_off")
            } else if !on {
                Some("off")
            } else if t.is_none() {
                Some("unsupported_encryption")
            } else if t == Some("WPA") && key.is_empty() {
                Some("no_password")
            } else if s.applying {
                Some("applying")
            } else if running == "no" || (main && running != "yes") {
                // 5G stopped for radar, not up yet; a guest only when seen not running (D26:
                // not found = unconfirmed, still shareable)
                Some("not_running")
            } else {
                None
            };
            Ap {
                id,
                kind,
                band,
                ssid,
                enc,
                key,
                hidden: get(u, &format!("{id}.hidden")) == "1",
                on,
                running,
                why,
            }
        })
        .collect()
}

/// The settings fingerprint (D26): salted per process, the password inside, never shown.
pub fn rev(a: &Ap, salt: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(salt);
    for part in [&a.ssid, &a.enc, &a.key] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    h.update([u8::from(a.hidden), u8::from(a.on)]);
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn salt() -> &'static [u8] {
    static SALT: OnceLock<Vec<u8>> = OnceLock::new();
    SALT.get_or_init(|| {
        std::fs::read("/proc/sys/kernel/random/uuid")
            .ok()
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| {
                format!("{:?}{}", SystemTime::now(), std::process::id()).into_bytes()
            })
    })
}

/// Same `qr` = the same QR (both bands of one network): the drawer shows them as one row. Salted
/// like [`rev`]; only for a shareable AP.
pub fn qr_id(a: &Ap, salt: &[u8]) -> Option<String> {
    use sha2::{Digest, Sha256};
    if a.why.is_some() {
        return None;
    }
    let t = qr_type_with(&a.enc, &a.key)?;
    let pw = if t == "nopass" { "" } else { a.key.as_str() };
    let mut h = Sha256::new();
    h.update(salt);
    h.update(b"qr");
    h.update(uri(t, &a.ssid, pw, a.hidden).as_bytes());
    Some(
        h.finalize()
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// The list's JSON (no password, no key-derived value but `rev` and `qr`).
pub fn list_data(s: &Seen, salt: &[u8]) -> Value {
    let master = get(&s.uci, "zte_mbb.wifi_onoff") != "0";
    let aps: Vec<Value> = aps(s)
        .iter()
        .map(|a| {
            json!({"id": a.id, "kind": a.kind, "band": a.band, "ssid": a.ssid,
                "encryption": match qr_type_with(&a.enc, &a.key) { Some("nopass") => "open", Some(_) => "wpa", None => "unsupported" },
                "hidden": a.hidden, "on": a.on, "running": a.running,
                "share": a.why.is_none(), "why": a.why, "rev": rev(a, salt), "qr": qr_id(a, salt)})
        })
        .collect();
    json!({"on": master, "applying": s.applying, "aps": aps})
}

/// One AP's answer: `Ok(data)` or `Err((status, code))`.
pub fn key_data(s: &Seen, id: &str, salt: &[u8]) -> Result<Value, (u16, &'static str)> {
    let all = aps(s);
    let a = all.iter().find(|a| a.id == id).ok_or((404, "no_such_ap"))?;
    if let Some(w) = a.why {
        return Err((409, w));
    }
    let t = qr_type_with(&a.enc, &a.key).ok_or((409, "unsupported_encryption"))?;
    let password = if t == "nopass" { "" } else { a.key.as_str() };
    Ok(
        json!({"uri": uri(t, &a.ssid, password, a.hidden), "ssid": a.ssid,
        "password": password, "hidden": a.hidden, "rev": rev(a, salt)}),
    )
}

/// The log line for a key given out (the AP, never the password).
pub fn log_line(id: &str, ssid_len: usize) -> String {
    format!("[wifi-share] {id}: key given to a loopback caller (name {ssid_len} bytes)")
}

/// The files whose last change is the last settings change: the committed config and uci's
/// uncommitted delta (both unchanged for hours on the device when nothing is written, 12-05).
fn config_files() -> [std::path::PathBuf; 2] {
    [
        crate::state::uci_config_dir().join("wireless"),
        crate::state::uci_save_dir().join("wireless"),
    ]
}

/// A file written less than `window` ago. One dated ahead of now (the clock went back after the
/// write) counts as just written while it is at most [`CLOCK_BACK_MAX`] ahead: safer to wait
/// than to share a password that may be changing; further ahead is a clock reset, not a write.
fn changed_within(paths: &[std::path::PathBuf], window: Duration, now: SystemTime) -> bool {
    paths.iter().any(|p| {
        let Ok(t) = std::fs::metadata(p).and_then(|m| m.modified()) else {
            return false;
        };
        match now.duration_since(t) {
            Ok(age) => age < window,
            Err(e) => e.duration() <= CLOCK_BACK_MAX,
        }
    })
}

/// How far ahead of the clock a settings file may be and still count as just written.
const CLOCK_BACK_MAX: Duration = Duration::from_secs(3600);

fn iw_bin() -> String {
    std::env::var("LUYAZ_IW_BIN").unwrap_or_else(|_| "/usr/sbin/iw".into())
}

async fn seen() -> Seen {
    let uci = crate::state::uci_show("wireless").await;
    let on_air = crate::command::run(&iw_bin(), &["dev"], DEADLINE)
        .await
        .ok()
        .map(|o| parse_iw_dev(&String::from_utf8_lossy(&o)));
    let applying = changed_within(&config_files(), APPLY_WINDOW, SystemTime::now());
    Seen {
        uci,
        on_air,
        applying,
    }
}

pub(super) fn loopback(req: &Request) -> bool {
    // fail closed: no peer address is not loopback
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|ci| ci.0.ip().is_loopback())
}

/// GET /api/wifi/share[?ap=<id>]
pub async fn share(State(_c): State<Compat>, req: Request) -> Response {
    if !loopback(&req) {
        return reply(403, json!({"ok": false, "error": "loopback only"}));
    }
    let ap = req.uri().query().and_then(|q| {
        q.split('&')
            .find_map(|kv| kv.strip_prefix("ap="))
            .map(str::to_owned)
    });
    let s = seen().await;
    if s.uci.is_empty() {
        return reply(503, json!({"ok": false, "error": "no_settings"}));
    }
    match ap {
        None => reply(200, json!({"ok": true, "data": list_data(&s, salt())})),
        Some(id) => match key_data(&s, &id, salt()) {
            Ok(d) => {
                eprintln!("{}", log_line(&id, d["ssid"].as_str().map_or(0, str::len)));
                reply(200, json!({"ok": true, "data": d}))
            }
            Err((code, why)) => reply(code, json!({"ok": false, "error": why})),
        },
    }
}

#[cfg(test)]
pub(crate) fn changed_within_for_test(
    paths: &[std::path::PathBuf],
    window: Duration,
    now: SystemTime,
) -> bool {
    changed_within(paths, window, now)
}
