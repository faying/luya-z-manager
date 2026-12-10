//! /settings (设置): settings of this browser only, so nothing is
//! read from the device and nothing is written to it (tier 1, no confirm).
//!
//! | old control | now |
//! |---|---|
//! | Appearance (system / light / dark) | three buttons; a Datastar expression writes localStorage `u60.theme` (auto = key removed) and sets `<html data-theme>` (base.html applies it on load) |
//! | Language | two submit buttons of a form: `POST /lang` (cookie), back to this page |
//! | Log out; Clear stored token | one button: `POST /logout` (the old two did the same thing) |
//! | Agent URL, Save, Test connectivity, Clear stored agent URL | dropped: same origin, no address to set |
//! | Polling interval, Save preferences | dropped: nothing ever read the value |
//!
//! One device section (tailnet-poller.md §5): the core's allow list of `power.tailnet_poller`
//! (`GET /api/poller`), each entry with "make permanent" and "delete" (`POST /settings/poller`,
//! a form: `/control` `poller.allow {forever}` / `poller.unallow`, then back here with the result).

use askama::Template;
use axum::Router;
use axum::extract::{Form, FromRequest, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::Caller;
use crate::i18n::Lang;
use crate::pages::Shared;

const PATH: &str = "/settings";

pub fn routes() -> Router<Shared> {
    Router::new()
        .route(PATH, get(page))
        .route("/settings/poller", post(poller_set))
        .route("/settings/lostfound", post(lostfound_set))
}

/// The Lost & Found section as the page shows it (lost-found.md §5). Never the PIN.
pub struct Lf {
    numbers: Vec<String>,
    pin_set: bool,
    locked: bool,
    stranger_alert: bool,
    lost_pending: bool,
    /// Minutes of "accept the cards inserted next" left.
    travel_min: Option<u64>,
    seeded: bool,
    /// Lost mode (§6): on, minutes since it began, the owner's words for the lost screen.
    lost_on: bool,
    lost_min: Option<u64>,
    contact: String,
    /// The inline confirm for turning lost mode on is open (`?ask=lost_on`).
    ask_lost: bool,
}

fn lf_of(v: &Value) -> Lf {
    Lf {
        numbers: v["cmd"]["whitelist"]
            .as_array()
            .map(|a| a.iter().filter_map(|n| n.as_str().map(String::from)).collect())
            .unwrap_or_default(),
        pin_set: v["cmd"]["pin_set"] == true,
        locked: v["cmd"]["locked"] == true,
        stranger_alert: v["swap"]["stranger_alert"] == true,
        lost_pending: v["swap"]["lost_pending"] == true,
        travel_min: v["swap"]["travel_left_s"].as_u64().map(|s| s.div_ceil(60)),
        seeded: v["swap"]["seeded"] == true,
        lost_on: v["lost"]["on"] == true,
        lost_min: v["lost"]["since_age_s"].as_u64().map(|s| s / 60),
        contact: v["lost"]["contact"].as_str().unwrap_or("").to_string(),
        ask_lost: false,
    }
}

/// One allow-list entry as the table shows it.
struct Allow {
    peer: String,
    port: u64,
    label: String,
    /// "MM-DD HH:mm" (device clock), None = for good.
    until: Option<String>,
}

fn allow_rows(v: &Value) -> Vec<Allow> {
    v["allow"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .map(|a| Allow {
            peer: a["peer"].as_str().unwrap_or("").into(),
            port: a["port"].as_u64().unwrap_or(0),
            label: a["label"].as_str().unwrap_or("").into(),
            until: a["until"].as_i64().map(crate::alerts_page::mdhm),
        })
        .collect()
}

#[derive(Template)]
#[template(path = "settings.html")]
struct Page {
    shell: crate::shell::Shell,
    /// None = the core did not answer.
    allow: Option<Vec<Allow>>,
    /// The last poller write's result (`?pm=`).
    note: Option<(&'static str, String)>,
    /// A plugin with settings is installed: its title (None before the core has read it).
    plugin: Option<Option<String>>,
    /// Lost & Found (None = the core did not answer or is older than phase 2).
    lf: Option<Lf>,
    /// The last Lost & Found write's result (`?lf=`).
    lf_note: Option<(&'static str, String)>,
}

#[derive(Deserialize, Default)]
struct PageQuery {
    #[serde(default)]
    pm: String,
    #[serde(default)]
    lf: String,
    #[serde(default)]
    ask: String,
}

fn note_of(l: Lang, pm: &str) -> Option<(&'static str, String)> {
    match pm {
        "forever" => Some(("ok", l.pick("Now allowed for good", "已改成永久").into())),
        "removed" => Some(("ok", l.pick("Removed", "已删除").into())),
        "" => None,
        // the write's own words (write::Outcome::text: "没有生效：…", "设备已接受，还没读回" …)
        e => Some(("bad", e.to_string())),
    }
}

async fn page(
    State(app): State<Shared>,
    Query(q): Query<PageQuery>,
    req: axum::extract::Request,
) -> Response {
    let headers = req.headers().clone();
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let who = Caller::of(&app, &req);
    let (allow, plugin, lf) = tokio::join!(
        crate::agent::get(&app, &who, crate::home::poller::STATUS),
        crate::plugin_settings::entry(&app, std::time::Duration::from_millis(3500)),
        crate::agent::get(&app, &who, "/api/lostfound"),
    );
    let allow = allow.ok().map(|v| allow_rows(&v));
    let lf = lf.ok().map(|v| {
        let mut l = lf_of(&v);
        l.ask_lost = q.ask == "lost_on" && !l.lost_on;
        l
    });
    let shell = app
        .hub
        .read(|st| crate::shell::Shell::new(&headers, PATH).live(st, &ctx, None));
    let html = Page {
        shell,
        allow,
        note: note_of(ctx.lang, &q.pm),
        plugin,
        lf,
        lf_note: lf_note_of(ctx.lang, &q.lf),
    }
    .render()
    .unwrap();
    crate::assets::maybe_gzip(
        &headers,
        "text/html; charset=utf-8",
        html.into_bytes(),
        "no-store",
    )
}

fn lf_note_of(l: Lang, code: &str) -> Option<(&'static str, String)> {
    let ok = |en: &'static str, zh: &'static str| Some(("ok", l.pick(en, zh).to_string()));
    match code {
        "" => None,
        "saved" => ok("Saved", "已保存"),
        "accepted" => ok("The cards in the slots are now yours; the warning is cleared", "现在插着的卡已认可，警示已清除"),
        "travel_on" => ok("Cards inserted in the next 30 minutes will be accepted", "接下来 30 分钟内插入的卡都会认可"),
        "travel_off" => ok("Stopped accepting new cards", "已停止自动认可新卡"),
        "lost_on" => ok("Lost mode is on: the device locates every 15 minutes and texts when it moves", "遗失模式已开启：每 15 分钟定位一次，位置变化会短信通知"),
        "lost_off" => ok("Lost mode is off", "遗失模式已关闭"),
        "contact_saved" => ok("Saved: it shows on the lost screen", "已保存，遗失画面上会显示"),
        "not_set_up" => Some(("bad", l.pick("Set a PIN and a number first", "先设置 PIN 和号码").to_string())),
        "contact_too_long" => Some(("bad", l.pick("At most 120 characters", "最多 120 个字").to_string())),
        "contact_too_many_lines" => Some(("bad", l.pick("At most 3 lines", "最多 3 行").to_string())),
        "invalid number" => Some(("bad", l.pick("A number is not valid (5–20 digits, a leading + is fine)", "有号码格式不对（5–20 位数字，可以以 + 开头）").to_string())),
        "too many numbers" => Some(("bad", l.pick("At most 5 numbers", "最多 5 个号码").to_string())),
        "invalid pin" => Some(("bad", l.pick("The PIN must be 4–16 letters or digits", "PIN 要 4–16 位字母或数字").to_string())),
        _ => Some(("bad", l.pick("The device did not accept it", "设备没有接受").to_string())),
    }
}

#[derive(Deserialize)]
struct LfForm {
    op: String,
    #[serde(default)]
    whitelist: String,
    #[serde(default)]
    pin: String,
    #[serde(default)]
    contact: String,
}

/// POST /settings/lostfound: `op=config` (numbers one per line, a PIN when it is to change),
/// `accept`, `travel_on`, `travel_off`; back to the page with the result. The PIN goes to the
/// core's own route and is not kept here.
async fn lostfound_set(State(app): State<Shared>, req: axum::extract::Request) -> Response {
    let who = Caller::of(&app, &req);
    let Ok(Form(f)) = Form::<LfForm>::from_request(req, &app).await else {
        return Redirect::to(&format!("{PATH}?lf=bad#st-lf-t")).into_response();
    };
    let (path, body, ok) = match f.op.as_str() {
        "config" => {
            let list: Vec<&str> = f.whitelist.split([',', ';', '\n', '\r']).map(str::trim).filter(|n| !n.is_empty()).collect();
            ("/api/lostfound/config", json!({"whitelist": list, "pin": f.pin.trim()}), "saved")
        }
        "accept" => ("/api/lostfound/accept", json!({}), "accepted"),
        "lost_on" => ("/api/lostfound/lost", json!({"on": true, "by": "web"}), "lost_on"),
        "lost_off" => ("/api/lostfound/lost", json!({"on": false, "by": "web"}), "lost_off"),
        "contact" => ("/api/lostfound/contact", json!({"text": f.contact}), "contact_saved"),
        "travel_on" => ("/api/lostfound/travel", json!({"on": true}), "travel_on"),
        _ => ("/api/lostfound/travel", json!({"on": false}), "travel_off"),
    };
    let done = match crate::agent::post_raw(&app, &who, path, &body).await {
        Ok((code, v)) if (200..300).contains(&code) && v["ok"] != false => ok.to_string(),
        Ok((_, v)) => v["code"].as_str().unwrap_or("failed").to_string(),
        Err(_) => "failed".to_string(),
    };
    let enc: String = done
        .bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    Redirect::to(&format!("{PATH}?lf={enc}#st-lf-t")).into_response()
}

#[derive(Deserialize)]
struct PollerForm {
    op: String,
    peer: String,
    port: u16,
    #[serde(default)]
    label: String,
}

/// POST /settings/poller: `op=forever` (the entry for good) or `op=remove`; back to the page.
async fn poller_set(
    State(app): State<Shared>,
    req: axum::extract::Request,
) -> Response {
    let l = crate::topbar::Ctx::of_request(&req, PATH).lang;
    let who = Caller::of(&app, &req);
    let Ok(Form(f)) = Form::<PollerForm>::from_request(req, &app).await else {
        return Redirect::to(&format!("{PATH}?pm=bad+form")).into_response();
    };
    let (action, params, done) = match f.op.as_str() {
        "forever" => (
            "poller.allow",
            json!({"peer": f.peer, "port": f.port, "label": f.label, "forever": true}),
            "forever",
        ),
        _ => (
            "poller.unallow",
            json!({"peer": f.peer, "port": f.port}),
            "removed",
        ),
    };
    let sent = crate::home::poller::send(&app, l, action, params).await;
    // read back: the entry for good, or gone
    let v = crate::agent::get(&app, &who, crate::home::poller::STATUS).await.ok();
    let held = v.as_ref().is_some_and(|v| {
        let e = crate::home::poller::allowed_in(v, &f.peer, f.port.into());
        match done {
            "forever" => e.is_some_and(|e| e["until"].is_null()),
            _ => e.is_none(),
        }
    });
    let pm = match crate::home::poller::outcome(sent, held, done) {
        crate::write::Outcome::Applied(_) => done.to_string(),
        o => o.text(l),
    };
    let enc: String = pm
        .bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    Redirect::to(&format!("{PATH}?pm={enc}#st-pl-t")).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;
    use axum::http::HeaderMap;

    fn render(lang: &str) -> String {
        let mut h = HeaderMap::new();
        h.insert("cookie", format!("u60_lang={lang}").parse().unwrap());
        Page {
            shell: Shell::new(&h, PATH),
            allow: Some(Vec::new()),
            note: None,
            plugin: None,
            lf: None,
            lf_note: None,
        }
        .render()
        .unwrap()
    }

    #[test]
    fn allow_list_rows_with_their_two_buttons() {
        let v = serde_json::json!({"allow": [
            {"peer": "192.168.50.88", "port": 80, "label": "家里", "until": 1_790_000_000},
            {"peer": "100.101.1.2", "port": 9090, "label": "", "until": null},
        ]});
        let mut h = HeaderMap::new();
        h.insert("cookie", "u60_lang=zh".parse().unwrap());
        let html = Page {
            shell: Shell::new(&h, PATH),
            allow: Some(allow_rows(&v)),
            note: note_of(Lang::Zh, "forever"),
            plugin: Some(Some("<i>x</i>".into())),
            lf: None,
            lf_note: None,
        }
        .render()
        .unwrap();
        assert!(html.contains("192.168.50.88") && html.contains(":80") && html.contains("家里"));
        assert!(html.contains("到 ") && html.contains("永久"));
        assert!(html.contains(r#"action="/settings/poller""#));
        assert!(html.contains(r#"name="op" value="forever""#) && html.contains(r#"name="op" value="remove""#));
        assert!(html.contains("已改成永久"));
        // the plugin entry: its title as text, linking to the plugin page
        assert!(html.contains(r#"href="/settings/plugin""#) && html.contains("&#60;i&#62;x&#60;/i&#62;"));
        // an empty list and an unreadable one say so
        let empty = Page { shell: Shell::new(&h, PATH), allow: Some(Vec::new()), note: None, plugin: None, lf: None, lf_note: None }.render().unwrap();
        assert!(empty.contains("还没有放行的设备"));
        let none = Page { shell: Shell::new(&h, PATH), allow: None, note: None, plugin: None, lf: None, lf_note: None }.render().unwrap();
        assert!(none.contains("读不到"));
        assert!(!none.contains("/settings/plugin"), "no plugin, no entry");
    }

    #[test]
    fn theme_and_language_and_logout() {
        let h = render("en");
        assert!(h.contains("localStorage.setItem('u60.theme','dark')"));
        assert!(h.contains("localStorage.removeItem('u60.theme')"));
        assert!(h.contains(r#"action="/logout""#));
        assert!(h.contains(r#"name="back" value="/settings""#));
        // the old agent-address controls are gone
        assert!(!h.contains("Agent URL") && !h.contains("Polling"));
    }

    #[test]
    fn current_language_is_the_checked_one() {
        let zh = render("zh");
        assert!(zh.contains(r#"value="zh" role="radio" class="nd-seg__item" aria-checked="true""#));
        let en = render("en");
        assert!(en.contains(r#"value="en" role="radio" class="nd-seg__item" aria-checked="true""#));
    }

    #[test]
    fn lost_and_found_section_shows_state_and_never_a_pin() {
        let v = serde_json::json!({
            "cmd": {"whitelist": ["+8613800001111"], "pin_set": true, "locked": true},
            "swap": {"seeded": true, "stranger_alert": true, "lost_pending": false, "travel_left_s": 600},
        });
        let mut h = HeaderMap::new();
        h.insert("cookie", "u60_lang=zh".parse().unwrap());
        let html = Page {
            shell: Shell::new(&h, PATH),
            allow: Some(Vec::new()),
            note: None,
            plugin: None,
            lf: Some(lf_of(&v)),
            lf_note: lf_note_of(Lang::Zh, "invalid pin"),
        }
        .render()
        .unwrap();
        assert!(html.contains("+8613800001111") && html.contains("已设置 · 留空不改"));
        assert!(html.contains("已锁定 1 小时") && html.contains("插入过一张不是你的卡"));
        assert!(html.contains("还剩约 10 分钟") && html.contains(r#"name="op" value="travel_off""#));
        assert!(html.contains(r#"name="op" value="accept""#) && html.contains("PIN 要 4–16 位"));
        // the PIN field is never filled in
        assert!(html.contains(r#"name="pin" type="password""#) && !html.contains(r#"name="pin" type="password" value"#));
        // a core that does not answer says so
        let none = Page { shell: Shell::new(&h, PATH), allow: None, note: None, plugin: None, lf: None, lf_note: None }.render().unwrap();
        assert!(none.contains("读不到核心的这项设置"));
        assert_eq!(lf_note_of(Lang::En, "saved").unwrap().1, "Saved");
        assert_eq!(lf_note_of(Lang::Zh, "weird").unwrap().0, "bad");
    }

    fn lf_page(v: &serde_json::Value, ask: bool) -> String {
        let mut h = HeaderMap::new();
        h.insert("cookie", "u60_lang=en".parse().unwrap());
        let mut l = lf_of(v);
        l.ask_lost = ask && !l.lost_on;
        Page { shell: Shell::new(&h, PATH), allow: Some(Vec::new()), note: None, plugin: None, lf: Some(l), lf_note: None }
            .render()
            .unwrap()
    }

    #[test]
    fn lost_mode_switch_asks_inline_first_and_off_is_one_button() {
        let off = serde_json::json!({"cmd": {}, "swap": {}, "lost": {"on": false, "contact": ""}});
        let on = serde_json::json!({"cmd": {}, "swap": {}, "lost": {"on": true, "since_age_s": 125, "contact": ""}});
        // off, not asked: a link that opens the confirm, no submit that turns it on
        let h = lf_page(&off, false);
        assert!(h.contains("?ask=lost_on#st-lost") && !h.contains(r#"value="lost_on""#));
        // off, asked: the confirm group with the one submit that turns it on, and a way back
        let h = lf_page(&off, true);
        assert!(h.contains(r#"id="st-lost-ask""#) && h.contains(r#"name="op" value="lost_on""#));
        assert!(h.contains("Confirm: turn on"));
        assert!(!h.contains("?ask=lost_on#st-lost"), "the link is gone while the confirm is open");
        // on: one direct "Turn off" button, no confirm, whatever the query says
        let h = lf_page(&on, true);
        assert!(h.contains(r#"name="op" value="lost_off""#) && !h.contains(r#"value="lost_on""#));
        assert!(!h.contains("st-lost-ask") && h.contains("Since 2"));
    }

    #[test]
    fn contact_words_are_escaped_on_the_page() {
        let v = serde_json::json!({"cmd": {}, "swap": {}, "lost": {"on": false,
            "contact": "</textarea><script>alert(1)</script> & \"q\""}});
        let h = lf_page(&v, false);
        assert!(!h.contains("<script>alert(1)</script>") && !h.contains("</textarea><script"));
        assert!(h.contains("&#60;/textarea&#62;") || h.contains("&lt;/textarea&gt;"), "{}", h.lines().filter(|l| l.contains("textarea")).collect::<String>());
        assert!(h.contains(r#"name="contact" rows="3" maxlength="120""#));
    }
}
