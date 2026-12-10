//! 扫码连接 (playability plan E-T2/E-T3): the core's `GET /v2/api/wifi/share` — every AP without
//! its password — and, after the drawer's two-step confirm, `?ap=<id>`: that AP's `WIFI:` string
//! (built in the core, escapes and all) and its password. The core answers loopback only.
//! Nothing here is kept: the drawer holds the password while it shows it, and drops it on close.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::core_api::{CoreApi, Reply};
use super::util::{jstr, jtrue};
use crate::json;

pub const PATH: &str = "/api/wifi/share";
const IO_MS: i32 = 2000;
/// the list: four APs, a few hundred bytes each
const LIST_MAX: usize = 8192;
/// one AP: a 32-byte SSID and a 63-character password escaped are ~220 bytes
const KEY_MAX: usize = 2048;
/// a field longer than this is cut by the reader: refused, not shown shorter
const FIELD_MAX: usize = 1024;

/// One AP as the list gives it (no password).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShareAp {
    pub id: String,
    /// "main" | "guest"
    pub kind: String,
    /// "2.4G" | "5G" (the core says `2g` / `5g`: [`band_name`])
    pub band: String,
    pub ssid: String,
    pub open: bool,
    pub hidden: bool,
    /// "yes" | "no" | "unknown" (a guest not found on the air: shareable, 状态未确认)
    pub running: String,
    pub share: bool,
    /// why not: wifi_off radio_off off unsupported_encryption no_password applying not_running
    pub why: String,
    /// the AP's settings fingerprint: changed while shown = the drawer closes
    pub rev: String,
    /// the same QR as another AP (same name, password, type, hidden): one row
    pub qr: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShareList {
    /// Wi-Fi master switch on
    pub on: bool,
    /// settings written in the last minute (still applying)
    pub applying: bool,
    pub aps: Vec<ShareAp>,
}

/// One AP's answer. Never logged, never put in the view model.
#[derive(Clone, Default, PartialEq)]
pub struct ShareKey {
    pub uri: String,
    pub ssid: String,
    /// "" for an open network
    pub password: String,
    pub hidden: bool,
    pub rev: String,
}

impl std::fmt::Debug for ShareKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ShareKey { .. }")
    }
}

/// Why a read gave nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    /// no answer (core down, timeout)
    Unreachable,
    /// the core has no such endpoint (older than this screen)
    Old,
    /// the core's error code (`no_settings`, `not_running`, `no_such_ap`, …)
    Code(String),
    /// an answer this screen cannot read
    Bad,
}

/// What came back for one ask.
#[derive(Clone, Debug, PartialEq)]
pub enum Share {
    List(Result<ShareList, Fail>),
    Key(Result<ShareKey, Fail>),
}

/// The core's band (`2g`, `5g`) as the screen writes it: `2.4G`, `5G`.
pub fn band_name(b: &str) -> String {
    match b {
        "2g" | "2.4g" | "2.4G" => "2.4G".into(),
        "5g" | "5G" => "5G".into(),
        "6g" | "6G" => "6G".into(),
        other => other.to_uppercase(),
    }
}

fn field(o: &[u8], key: &str) -> Option<String> {
    let v = jstr(o, key, FIELD_MAX);
    // the reader keeps cap - 1 bytes: a value that long may have been cut
    (v.len() < FIELD_MAX - 1).then_some(v)
}

fn fail(code: i32, body: Option<&[u8]>) -> Fail {
    if code == 0 {
        return Fail::Unreachable;
    }
    let err = body.map(|b| jstr(b, "error", 64)).unwrap_or_default();
    match (code, err.as_str()) {
        (404, "") => Fail::Old,
        (_, "") => Fail::Bad,
        _ => Fail::Code(err),
    }
}

/// The list in a reply.
pub fn parse_list(code: i32, body: Option<&[u8]>) -> Result<ShareList, Fail> {
    if code != 200 {
        return Err(fail(code, body));
    }
    let d = body.and_then(|b| json::get(b, "data", LIST_MAX)).ok_or(Fail::Bad)?;
    let p = json::get(&d, "aps", LIST_MAX).ok_or(Fail::Bad)?;
    let mut aps = Vec::new();
    for o in json::objects(&p) {
        let ap = ShareAp {
            id: jstr(o, "id", 32),
            kind: jstr(o, "kind", 16),
            band: band_name(&jstr(o, "band", 16)),
            ssid: field(o, "ssid").ok_or(Fail::Bad)?,
            open: jstr(o, "encryption", 16) == "open",
            hidden: jtrue(o, "hidden"),
            running: jstr(o, "running", 16),
            share: jtrue(o, "share"),
            why: jstr(o, "why", 40),
            rev: jstr(o, "rev", 80),
            qr: jstr(o, "qr", 80),
        };
        if ap.id.is_empty() {
            return Err(Fail::Bad);
        }
        aps.push(ap);
    }
    Ok(ShareList { on: jtrue(&d, "on"), applying: jtrue(&d, "applying"), aps })
}

/// One AP's key in a reply.
pub fn parse_key(code: i32, body: Option<&[u8]>) -> Result<ShareKey, Fail> {
    if code != 200 {
        return Err(fail(code, body));
    }
    let d = body.and_then(|b| json::get(b, "data", KEY_MAX)).ok_or(Fail::Bad)?;
    let k = ShareKey {
        uri: field(&d, "uri").ok_or(Fail::Bad)?,
        ssid: field(&d, "ssid").ok_or(Fail::Bad)?,
        password: field(&d, "password").ok_or(Fail::Bad)?,
        hidden: jtrue(&d, "hidden"),
        rev: jstr(&d, "rev", 80),
    };
    if !k.uri.starts_with("WIFI:") {
        return Err(Fail::Bad);
    }
    Ok(k)
}

/// One read, on a worker thread (the drawer never waits on the LVGL thread: IO_MS is up to 2 s).
pub fn read(api: &mut CoreApi, ap: Option<&str>) -> Share {
    match ap {
        None => {
            let (code, b): Reply = api.api_ms("GET", PATH, None, LIST_MAX, IO_MS);
            Share::List(parse_list(code, b.as_deref()))
        }
        Some(id) => {
            // ids are the core's own (main_2g …): nothing to escape, but never send anything else
            if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                return Share::Key(Err(Fail::Code("no_such_ap".into())));
            }
            let (code, b): Reply = api.api_ms("GET", &format!("{PATH}?ap={id}"), None, KEY_MAX, IO_MS);
            Share::Key(parse_key(code, b.as_deref()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // What the core's serde_json writes for these (crates/luyaz-core/src/api/tests_wifi_share.rs
    // vectors): a backslash in the uri is doubled in JSON, a CJK SSID is raw UTF-8.
    const LIST: &[u8] = br#"{"ok":true,"data":{"on":true,"applying":false,"aps":[
        {"id":"main_2g","kind":"main","band":"2g","ssid":"Fake-Net","encryption":"wpa","hidden":false,"on":true,"running":"yes","share":true,"why":null,"rev":"r1","qr":"q1"},
        {"id":"main_5g","kind":"main","band":"5g","ssid":"Fake-Net","encryption":"wpa","hidden":false,"on":true,"running":"no","share":false,"why":"not_running","rev":"r2","qr":null},
        {"id":"guest_2g","kind":"guest","band":"2g","ssid":"Fake_Guest","encryption":"open","hidden":true,"on":true,"running":"unknown","share":true,"why":null,"rev":"r3","qr":"q3"},
        {"id":"guest_5g","kind":"guest","band":"5g","ssid":"Fake_Guest","encryption":"wpa","hidden":false,"on":false,"running":"no","share":false,"why":"off","rev":"r4","qr":null}]}}"#;

    #[test]
    fn reads_the_list() {
        let l = parse_list(200, Some(LIST)).unwrap();
        assert!(l.on && !l.applying);
        assert_eq!(l.aps.len(), 4);
        let a = &l.aps[0];
        assert_eq!((a.id.as_str(), a.kind.as_str(), a.band.as_str(), a.ssid.as_str()), ("main_2g", "main", "2.4G", "Fake-Net"));
        assert!(a.share && !a.open && !a.hidden && a.why.is_empty());
        assert_eq!((a.rev.as_str(), a.qr.as_str()), ("r1", "q1"));
        assert_eq!((l.aps[1].share, l.aps[1].why.as_str(), l.aps[1].qr.as_str()), (false, "not_running", ""));
        assert!(l.aps[2].open && l.aps[2].hidden && l.aps[2].running == "unknown");
        // the core's `2g` / `5g`, written as the screen shows them
        assert_eq!((l.aps[1].band.as_str(), l.aps[3].band.as_str()), ("5G", "5G"));
    }

    #[test]
    fn the_uri_comes_back_byte_for_byte() {
        // core's uri for SSID `a\;,:"b` and password `p;w`: every special escaped once
        let want = r#"WIFI:T:WPA;S:a\\\;\,\:\"b;P:p\;w;;"#;
        let body = br#"{"ok":true,"data":{"uri":"WIFI:T:WPA;S:a\\\\\\;\\,\\:\\\"b;P:p\\;w;;","ssid":"a\\;,:\"b","password":"p;w","hidden":false,"rev":"r"}}"#;
        let k = parse_key(200, Some(body)).unwrap();
        assert_eq!(k.uri, want);
        assert_eq!((k.ssid.as_str(), k.password.as_str()), (r#"a\;,:"b"#, "p;w"));
        // CJK, 32 bytes, and a 63-character password
        let ssid = "中文网络名称十个字"; // 27 bytes
        let pw = "x".repeat(63);
        let uri = format!("WIFI:T:WPA;S:{ssid};P:{pw};H:true;;");
        let body = format!(r#"{{"ok":true,"data":{{"uri":"{uri}","ssid":"{ssid}","password":"{pw}","hidden":true,"rev":"r"}}}}"#);
        let k = parse_key(200, Some(body.as_bytes())).unwrap();
        assert_eq!((k.uri.as_str(), k.ssid.as_str(), k.password.as_str(), k.hidden), (uri.as_str(), ssid, pw.as_str(), true));
        // an open network: no password
        let k = parse_key(200, Some(br#"{"ok":true,"data":{"uri":"WIFI:T:nopass;S:Fake_Guest;;","ssid":"Fake_Guest","password":"","hidden":false,"rev":"r"}}"#)).unwrap();
        assert!(k.password.is_empty());
    }

    #[test]
    fn a_cut_or_odd_answer_is_refused() {
        let long = "x".repeat(FIELD_MAX + 10);
        let body = format!(r#"{{"ok":true,"data":{{"uri":"WIFI:T:WPA;S:{long};;","ssid":"s","password":"p","hidden":false,"rev":"r"}}}}"#);
        assert_eq!(parse_key(200, Some(body.as_bytes())), Err(Fail::Bad));
        assert_eq!(parse_key(200, Some(br#"{"ok":true,"data":{"uri":"http://x","ssid":"s","password":"p"}}"#)), Err(Fail::Bad));
        assert_eq!(parse_list(200, Some(b"{}")), Err(Fail::Bad));
    }

    #[test]
    fn failures_say_why() {
        assert_eq!(parse_list(0, None), Err(Fail::Unreachable));
        assert_eq!(parse_list(404, Some(b"Not Found")), Err(Fail::Old));
        assert_eq!(parse_list(503, Some(br#"{"ok":false,"error":"no_settings"}"#)), Err(Fail::Code("no_settings".into())));
        assert_eq!(parse_key(409, Some(br#"{"ok":false,"error":"not_running"}"#)), Err(Fail::Code("not_running".into())));
        assert_eq!(parse_key(404, Some(br#"{"ok":false,"error":"no_such_ap"}"#)), Err(Fail::Code("no_such_ap".into())));
        assert_eq!(parse_key(500, Some(b"oops")), Err(Fail::Bad));
    }

    #[test]
    fn only_the_cores_ids_are_sent() {
        let mut api = CoreApi::default();
        api.config(1); // nothing listens: an id that passes would come back Unreachable
        assert_eq!(read(&mut api, Some("x&y=1")), Share::Key(Err(Fail::Code("no_such_ap".into()))));
        assert_eq!(read(&mut api, Some("")), Share::Key(Err(Fail::Code("no_such_ap".into()))));
    }

    #[test]
    fn the_key_never_prints() {
        let k = ShareKey { password: "fake-secret-1".into(), uri: "WIFI:T:WPA;S:s;P:fake-secret-1;;".into(), ..Default::default() };
        assert!(!format!("{k:?}").contains("fake-secret"));
        assert!(!format!("{:?}", Share::Key(Ok(k))).contains("fake-secret"));
    }
}
