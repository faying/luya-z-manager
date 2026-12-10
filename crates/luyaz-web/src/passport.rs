//! /passport (护照, playability E-T4, design review DR1-2 / DR2-2): the countries the device has
//! been in, the networks it used there and the bands it saw. The core keeps the passport
//! (`GET /v2/passport`, longterm/passport.rs: `{since, history, rebuilt, full, stored, stamp,
//! countries: [{country, first_t, last_t, ops: [{net, name, bands, first_t, last_t, secs,
//! drops}]}]}`, newest country first); the page opens as a skeleton and one GET of
//! `/passport/body` fills it. A read that fails after a good one shows the good one, grey and
//! with its age (DESIGN §5, never zeroed).
//!
//! Dates are device wall times ("local time labelled UTC"): shown as they are, no zone.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::State;
use axum::response::{IntoResponse, Response, Sse};
use serde_json::Value;

use crate::agent::{self, Fail, esc};
use crate::chill_page::data::date;
use crate::i18n::Lang;
use crate::pages::Shared;

pub const PATH: &str = "/passport";
const BODY: &str = "/passport/body";

/// The last good reply and when it came.
static LAST: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

#[derive(Template)]
#[template(path = "passport.html")]
struct Page {
    shell: crate::shell::Shell,
    main: String,
}

pub async fn page(State(app): State<Shared>, req: axum::extract::Request) -> Response {
    let headers = req.headers().clone();
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let shell = app.hub.read(|st| crate::shell::Shell::new(&headers, PATH).live(st, &ctx, None));
    let html = Page { shell, main: skeleton() }.render().unwrap();
    crate::assets::maybe_gzip(&headers, "text/html; charset=utf-8", html.into_bytes(), "no-store")
}

/// What the core said.
pub enum Read<'a> {
    Ok(&'a Value),
    /// A core without the route.
    Old,
    Fail(String),
    /// The read failed; the last good one and its age in seconds.
    Stale(&'a Value, i64),
}

/// The body for the skeleton's `data-init` (and the retry button): one SSE patch.
pub async fn body(State(app): State<Shared>, req: axum::extract::Request) -> Response {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let who = agent::Caller::of(&app, &req);
    let l = ctx.lang;
    let got = tokio::time::timeout(Duration::from_secs(5), agent::get(&app, &who, "/passport")).await;
    let got = got.unwrap_or(Err(Fail::Unreachable));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let html = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        match got {
            Ok(v) => {
                *last = Some((Instant::now(), v.clone()));
                main(Read::Ok(&v), l, now)
            }
            Err(Fail::Refused(404 | 501, ..)) => main(Read::Old, l, now),
            Err(f) => match last.as_ref() {
                Some((at, v)) => main(Read::Stale(v, at.elapsed().as_secs() as i64), l, now),
                None => main(Read::Fail(f.text(l)), l, now),
            },
        }
    };
    Sse::new(futures_util::stream::once(async move {
        Ok::<_, std::convert::Infallible>(crate::pages::patch(&html))
    }))
    .into_response()
}

fn skeleton() -> String {
    format!(
        "<div id=\"pp-body\" class=\"pp-col\" aria-busy=\"true\" data-init=\"@get('{BODY}')\">\
<div class=\"sb-wrap\"><section class=\"nd-status nd-status--neutral\"><div class=\"nd-status__main\"><span class=\"nd-skel\" style=\"width:20ch\"></span></div></section></div>\
<div class=\"nd-group\"><div class=\"nd-row\"><span class=\"nd-skel\" style=\"width:16ch\"></span></div><div class=\"nd-row\"><span class=\"nd-skel\" style=\"width:22ch\"></span></div></div></div>"
    )
}

fn wrap(inner: &str) -> String {
    format!("<div id=\"pp-body\" class=\"pp-col\">{inner}</div>")
}

fn mark(tone: &str, text: &str) -> String {
    format!(
        "<span class=\"nd-mark nd-mark--{tone}\"><span class=\"nd-mark__sym\" aria-hidden=\"true\">{}</span><span>{}</span></span>",
        crate::status_block::symbol(tone),
        esc(text)
    )
}

fn retry(l: Lang) -> String {
    format!(
        "<button type=\"button\" class=\"nd-btn nd-btn--secondary nd-btn--sm\" data-on:click=\"@get('{BODY}')\">{}</button>",
        l.pick("Retry", "重试")
    )
}

/// An ISO code that is safe in an id and has a flag.
fn safe_iso(c: &str) -> bool {
    c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase())
}

/// The country's flag emoji (two regional indicators).
fn flag(iso: &str) -> String {
    iso.bytes().filter_map(|b| char::from_u32(0x1F1E6 + u32::from(b - b'A'))).collect()
}

fn country_name(iso: &str, l: Lang) -> String {
    match luyaz_api::netinfo::iso_names(iso) {
        Some((zh, en)) => l.pick(en, zh).to_owned(),
        None => iso.to_owned(),
    }
}

/// "11-03" (or "today") of a device time.
fn md(t: i64, today: &str, l: Lang) -> String {
    let d = date(t);
    if d == today {
        return l.pick("today", "今天").into();
    }
    d.get(5..).unwrap_or(&d).to_owned()
}

fn hours(secs: i64) -> String {
    match secs {
        s if s >= 3600 => format!("{}h", s / 3600),
        s if s > 0 => "<1h".into(),
        _ => "0h".into(),
    }
}

fn ago(secs: i64, l: Lang) -> String {
    let m = (secs / 60).max(0);
    match (m, l) {
        (0, Lang::En) => "just now".into(),
        (0, _) => "刚刚".into(),
        (1..=59, Lang::En) => format!("{m} min ago"),
        (1..=59, _) => format!("{m} 分钟前"),
        (_, Lang::En) => format!("{} h ago", m / 60),
        _ => format!("{} 小时前", m / 60),
    }
}

fn op_row(o: &Value, l: Lang) -> String {
    let name = o["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).or(o["net"].as_str()).unwrap_or("—");
    let bands: Vec<&str> = o["bands"].as_array().map_or(vec![], |a| a.iter().filter_map(Value::as_str).collect());
    let sub = if bands.is_empty() {
        String::new()
    } else {
        format!("<span class=\"nd-row__sub\" data-data>{}</span>", esc(&bands.join(" ")))
    };
    let drops = o["drops"].as_i64().unwrap_or(0);
    let value = match l {
        Lang::En => format!("{} · {drops} drops", hours(o["secs"].as_i64().unwrap_or(0))),
        _ => format!("{} · 掉 {drops}", hours(o["secs"].as_i64().unwrap_or(0))),
    };
    format!(
        "<div class=\"nd-row nd-row--two pp-op\"><span class=\"nd-row__text\"><span class=\"nd-row__label\" data-data>{}</span>{sub}</span><span class=\"nd-row__value\" data-data>{}</span></div>",
        esc(name),
        esc(&value)
    )
}

fn country_row(c: &Value, today: &str, l: Lang) -> Option<String> {
    let iso = c["country"].as_str().filter(|i| safe_iso(i))?;
    let ops = c["ops"].as_array().map_or(&[][..], Vec::as_slice);
    let first = match c["first_t"].as_i64() {
        Some(t) => md(t, today, l),
        None => l.pick("date unknown", "日期不详").into(),
    };
    let last = c["last_t"].as_i64().map_or_else(|| l.pick("date unknown", "日期不详").into(), |t| md(t, today, l));
    let mut parts: Vec<String> = Vec::new();
    if !ops.is_empty() {
        parts.push(match l {
            Lang::En => format!("{} network{}", ops.len(), if ops.len() == 1 { "" } else { "s" }),
            _ => format!("{} 家", ops.len()),
        });
    }
    parts.push(match (l, c["first_t"].is_null()) {
        (Lang::En, true) => "first date unknown".into(),
        (Lang::En, false) => format!("first {first}"),
        (_, true) => "首次日期不详".into(),
        (_, false) => format!("首次 {first}"),
    });
    parts.push(match (l, c["last_t"].is_null()) {
        (Lang::En, true) => "last date unknown".into(),
        (Lang::En, false) => format!("last {last}"),
        (_, true) => "最后日期不详".into(),
        (_, false) => format!("最后 {last}"),
    });
    if ops.is_empty() {
        // nothing to open (landed, no operator recorded yet): a plain row, no › and no button
        return Some(format!(
            "<li class=\"pp-c\"><div class=\"nd-row nd-row--two pp-c__row\">\
<span class=\"nd-row__text\"><span class=\"nd-row__label\"><span class=\"pp-flag\" aria-hidden=\"true\">{}</span> <span data-data>{}</span></span><span class=\"nd-row__sub\" data-data>{}</span></span></div></li>",
            flag(iso),
            esc(&country_name(iso, l)),
            esc(&parts.join(" · ")),
        ));
    }
    let open = format!("$_pp === '{iso}'");
    let rows: String = ops.iter().map(|o| op_row(o, l)).collect();
    Some(format!(
        "<li class=\"pp-c\"><button type=\"button\" class=\"nd-row nd-row--two pp-c__row\" aria-expanded=\"false\" aria-controls=\"pp-ops-{iso}\" data-attr:aria-expanded=\"{open} ? 'true' : 'false'\" data-on:click=\"$_pp = {open} ? '' : '{iso}'\">\
<span class=\"nd-row__text\"><span class=\"nd-row__label\"><span class=\"pp-flag\" aria-hidden=\"true\">{}</span> <span data-data>{}</span></span><span class=\"nd-row__sub\" data-data>{}</span></span><span class=\"nd-aux pp-chev\" aria-hidden=\"true\">›</span></button>\
<div id=\"pp-ops-{iso}\" class=\"pp-ops\" style=\"display:none\" data-show=\"{open}\">{rows}</div></li>",
        flag(iso),
        esc(&country_name(iso, l)),
        esc(&parts.join(" · ")),
    ))
}

/// The page body for what the core said.
pub fn main(r: Read, l: Lang, now: i64) -> String {
    let (v, stale) = match r {
        Read::Ok(v) => (v, None),
        Read::Stale(v, s) => (v, Some(s)),
        Read::Old => {
            return wrap(&crate::status_block::html(
                "pp-status",
                "warn",
                l.pick("The core is too old to keep a passport", "core 版本太旧，不支持护照"),
                None,
                None,
            ));
        }
        Read::Fail(why) => {
            return wrap(&crate::status_block::html(
                "pp-status",
                "bad",
                &format!("{}{}", l.pick("Can't read the passport: ", "读不到护照："), why),
                Some(&retry(l)),
                None,
            ));
        }
    };
    let today = date(now);
    let list: Vec<&Value> = v["countries"].as_array().map_or(vec![], |a| a.iter().filter(|c| c["country"].as_str().is_some_and(safe_iso)).collect());
    let nets: usize = list.iter().map(|c| c["ops"].as_array().map_or(0, Vec::len)).sum();
    let mut reason: Vec<String> = Vec::new();
    if let Some(s) = stale {
        let said = match l {
            Lang::En => format!("Can't read it now; showing the record from {}", ago(s, l)),
            _ => format!("现在读不到，显示的是 {} 的记录", ago(s, l)),
        };
        reason.push(format!("{} {}", esc(&said), retry(l)));
    }
    let tone = if stale.is_some() { "stale" } else { "neutral" };
    if list.is_empty() {
        let head = crate::status_block::html(
            "pp-status",
            tone,
            l.pick("Nothing recorded yet", "还没有记录"),
            Some(&format!(
                "<div>{}</div>{}",
                esc(l.pick("Countries, networks and bands are noted automatically once the device connects to a cellular network", "连上蜂窝网络后会自动记下国家、运营商和频段")),
                reason.iter().map(|r| format!("<div>{r}</div>")).collect::<String>()
            )),
            None,
        );
        return wrap(&head);
    }
    let state = match l {
        Lang::En => format!("{} {} · {} {}", list.len(), if list.len() == 1 { "country" } else { "countries" }, nets, if nets == 1 { "network" } else { "networks" }),
        _ => format!("{} 个国家 · {} 家运营商", list.len(), nets),
    };
    if let Some(s) = v["stamp"].as_object().filter(|s| s["country"].as_str().is_some_and(safe_iso)) {
        let iso = s["country"].as_str().unwrap_or("");
        let when = s["t"].as_i64().map(|t| format!(" · {}", md(t, &today, l))).unwrap_or_default();
        let word = l.pick("Latest stamp", "最近一枚");
        reason.insert(0, format!("{}{}{}", esc(word), esc(l.pick(": ", "：")), esc(&format!("{}{when}", country_name(iso, l)))));
    }
    if let Some(t) = v["since"].as_i64() {
        let d = date(t);
        reason.push(match l {
            Lang::En => format!("Recorded since {d}"),
            _ => format!("记录自 {d} 起"),
        });
    }
    if v["rebuilt"].as_bool() == Some(true) {
        reason.push(esc(l.pick(
            "The record was damaged and rebuilt from history; first dates may be unknown",
            "记录曾损坏，已从历史重建，首次日期可能不详",
        )));
    }
    if v["full"].as_bool() == Some(true) {
        reason.push(mark("warn", l.pick("Limit reached, new networks are no longer recorded", "已达上限，新的运营商不再记录")));
    }
    let reason = reason.iter().map(|r| format!("<div>{r}</div>")).collect::<String>();
    let head = crate::status_block::html("pp-status", tone, &state, Some(&reason), None);
    let rows: String = list.iter().filter_map(|c| country_row(c, &today, l)).collect();
    wrap(&format!(
        "{head}<section aria-labelledby=\"pp-list-t\"><h2 id=\"pp-list-t\" class=\"nd-group-title\">{}</h2>\
<ul class=\"nd-group pp-list\" data-signals__ifmissing=\"{{_pp: ''}}\">{rows}</ul></section>\
<p class=\"nd-aux px-1\">{}</p>",
        l.pick("Countries", "国家"),
        l.pick("Time and drops are totals since the record began", "时长与掉线自记录起累计"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // 2026-12-05 00:00 on the device clock
    const NOW: i64 = 1_796_428_800;

    fn full() -> Value {
        json!({"since": 1_790_000_000, "history": true, "rebuilt": false, "full": false, "stored": true,
            "stamp": {"country": "JP", "t": 1_794_000_000},
            "countries": [
              {"country": "CN", "first_t": null, "last_t": NOW, "ops": [
                {"net": "460-01", "name": "", "bands": ["B3", "n78"], "first_t": null, "last_t": NOW, "secs": 90_000, "drops": 5}]},
              {"country": "JP", "first_t": 1_794_000_000, "last_t": 1_795_000_000, "ops": [
                {"net": "440-10", "name": "docomo", "bands": ["B1", "n78"], "first_t": 1, "last_t": 2, "secs": 150_000, "drops": 2},
                {"net": "440-20", "name": "SoftBank", "bands": [], "first_t": 1, "last_t": 2, "secs": 10, "drops": 0}]}]})
    }

    #[test]
    fn the_full_page() {
        let h = main(Read::Ok(&full()), Lang::Zh, NOW);
        assert!(h.contains("2 个国家 · 3 家运营商"), "{h}");
        assert!(h.contains("最近一枚：日本 · 11-"), "{h}");
        assert!(h.contains("记录自 2026-"), "{h}");
        assert!(h.contains("首次日期不详 · 最后 今天"), "{h}");
        assert!(h.contains("B1 n78") && h.contains("41h · 掉 2") && h.contains("&lt;1h · 掉 0"), "{h}");
        assert!(h.contains("🇯🇵") && h.contains("aria-hidden=\"true\">🇯🇵"), "{h}");
        assert!(h.contains("aria-expanded=\"false\" aria-controls=\"pp-ops-JP\""), "{h}");
        assert!(h.contains("时长与掉线自记录起累计"));
        // the unnamed network shows its key
        assert!(h.contains(">460-01<"), "{h}");
        let en = main(Read::Ok(&full()), Lang::En, NOW);
        assert!(en.contains("2 countries · 3 networks") && en.contains("Latest stamp: Japan"), "{en}");
        assert!(en.contains("first date unknown · last today") && en.contains("41h · 2 drops"), "{en}");
    }

    #[test]
    fn states() {
        let mut v = full();
        v["stamp"] = Value::Null;
        v["rebuilt"] = json!(true);
        v["full"] = json!(true);
        let h = main(Read::Ok(&v), Lang::Zh, NOW);
        assert!(!h.contains("最近一枚"), "no stamp, no line");
        assert!(h.contains("记录曾损坏，已从历史重建，首次日期可能不详") && h.contains("已达上限，新的运营商不再记录"), "{h}");
        let empty = json!({"countries": [], "since": null});
        let h = main(Read::Ok(&empty), Lang::Zh, NOW);
        assert!(h.contains("还没有记录") && h.contains("连上蜂窝网络后会自动记下国家、运营商和频段") && !h.contains("pp-list"), "{h}");
        assert!(main(Read::Old, Lang::Zh, NOW).contains("core 版本太旧，不支持护照"));
        let f = main(Read::Fail("x<y".into()), Lang::En, NOW);
        assert!(f.contains("Can&#39;t read the passport: x&lt;y") || f.contains("Can't read the passport: x&lt;y"), "{f}");
        assert!(f.contains("Retry") && f.contains("nd-status--bad"), "{f}");
        let s = main(Read::Stale(&full(), 300), Lang::Zh, NOW);
        assert!(s.contains("nd-stale") && s.contains("5 分钟前") && s.contains("2 个国家"), "{s}");
        // a code that is not two capitals never reaches an id
        let bad = json!({"countries": [{"country": "a'b", "ops": []}]});
        assert!(main(Read::Ok(&bad), Lang::Zh, NOW).contains("还没有记录"));
    }

    #[test]
    fn a_country_without_operators_does_not_open() {
        let v = json!({"since": 1_790_000_000, "countries": [
            {"country": "KR", "first_t": 1_795_000_000, "last_t": 1_795_000_000, "ops": []}]});
        let h = main(Read::Ok(&v), Lang::Zh, NOW);
        assert!(h.contains("韩国") && h.contains("首次 "), "{h}");
        assert!(!h.contains("aria-expanded") && !h.contains("pp-ops-KR") && !h.contains("pp-chev"), "{h}");
    }

    #[test]
    fn flags_and_names() {
        assert_eq!(flag("JP"), "🇯🇵");
        assert_eq!(country_name("JP", Lang::Zh), "日本");
        assert_eq!(country_name("ZZ", Lang::En), "ZZ");
    }
}
