//! /router/adblock (去广告): whole-home ad blocking at the router's DNS, u60d's `/api/adblock`
//! GET / PUT and `/api/adblock/allow` PUT (core `api/adblock.rs`; docs/research/ext-1220-adblock.md).
//!
//! - Tiers: switching on / off and saving the allow-list restart DNS and are confirmed (tier 2, a
//!   dialog over Tailscale); pause, resume and "pull the list now" are direct (tier 1: a pause
//!   ends by itself and resume is one tap).
//! - Readback: the PUT's own reply is the state u60d read back after the script ran.
//! - The buttons are a leaf (they follow the state); the confirm / result area is not patched by
//!   the stream. The allow-list box is the tab's draft (signal `al`, set once at page load).
//! - The count is dnsmasq's "answered here" (blocked names and the router's own names alike), and
//!   is labelled so: not "ads blocked".
//! - Times are the device's clock (local time labelled UTC); luyaz-web runs on the device, so the
//!   UTC digits of an epoch are the local ones.

use std::convert::Infallible;
use std::time::{Duration, SystemTime};

use askama::Template;
use axum::Router;
use axum::extract::{Query, State};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::{Caller, Fail, Polled};
use crate::i18n::Lang;
use crate::pages::{Shared, StreamQuery, split_leaves};
use crate::topbar::Via;
use crate::write;

const PATH: &str = "/router/adblock";
const API: &str = "/api/adblock";
const API_ALLOW: &str = "/api/adblock/allow";
const EVERY: Duration = Duration::from_secs(10);

pub fn routes() -> Router<Shared> {
    Router::new()
        .route(PATH, get(page))
        .route("/router/adblock/events", get(events))
        .route("/router/adblock/refresh", post(refresh))
        .route("/router/adblock/ask", post(ask))
        .route("/router/adblock/set", post(set))
        .route("/router/adblock/cancel", post(cancel))
}

// ---- the data ----

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Adblock {
    /// off | active | paused | norules | safe
    pub state: String,
    pub on: bool,
    pub pause_until: i64,
    pub rules: u64,
    pub updated: i64,
    pub forced_dns: bool,
    pub local_answers: u64,
    pub allow: Vec<String>,
    pub error: Option<String>,
    pub fetching: bool,
    pub away: bool,
    pub now: i64,
}

pub fn parse(v: &Value) -> Option<Adblock> {
    Some(Adblock {
        state: v["state"].as_str()?.to_owned(),
        on: v["on"].as_bool()?,
        pause_until: v["pause_until"].as_i64().unwrap_or(0),
        rules: v["rules"].as_u64().unwrap_or(0),
        updated: v["updated"].as_i64().unwrap_or(0),
        forced_dns: v["forced_dns"].as_bool().unwrap_or(false),
        local_answers: v["local_answers"].as_u64().unwrap_or(0),
        allow: v["allow"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default(),
        error: v["error"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
        fetching: v["fetching"].as_bool().unwrap_or(false),
        away: v["away"].as_bool().unwrap_or(false),
        now: v["now"].as_i64().unwrap_or(0),
    })
}

fn hhmm(epoch: i64) -> String {
    format!("{:02}:{:02}", epoch.rem_euclid(86400) / 3600, epoch.rem_euclid(3600) / 60)
}

fn ago(l: Lang, secs: i64) -> String {
    let (n, en, zh) = match secs.max(0) {
        s if s < 3600 => (s / 60, "min", "分钟"),
        s if s < 86400 => (s / 3600, "h", "小时"),
        s => (s / 86400, "days", "天"),
    };
    match l {
        Lang::En => format!("{n} {en} ago"),
        Lang::Zh => format!("{n} {zh}前"),
    }
}

/// One thing a button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    On,
    Off,
    Resume,
    Pause10,
    Pause60,
    Morning,
    Refresh,
    Allow,
}

impl Do {
    const ALL: [Do; 8] = [Do::On, Do::Off, Do::Resume, Do::Pause10, Do::Pause60, Do::Morning, Do::Refresh, Do::Allow];
    pub fn key(self) -> &'static str {
        match self {
            Do::On => "on",
            Do::Off => "off",
            Do::Resume => "resume",
            Do::Pause10 => "pause10",
            Do::Pause60 => "pause60",
            Do::Morning => "morning",
            Do::Refresh => "update",
            Do::Allow => "allow",
        }
    }
    pub fn of(key: &str) -> Option<Do> {
        Do::ALL.into_iter().find(|d| d.key() == key)
    }
    fn label(self, l: Lang) -> &'static str {
        match self {
            Do::On => l.pick("Turn on ad blocking", "开启去广告"),
            Do::Off => l.pick("Turn off", "关闭去广告"),
            Do::Resume => l.pick("Resume now", "现在恢复"),
            Do::Pause10 => l.pick("Pause 10 min", "暂停 10 分钟"),
            Do::Pause60 => l.pick("Pause 1 h", "暂停 1 小时"),
            Do::Morning => l.pick("Pause until morning", "暂停到明早"),
            Do::Refresh => l.pick("Update the list now", "现在更新规则表"),
            Do::Allow => l.pick("Save the allow-list", "保存白名单"),
        }
    }
    /// The body of `PUT /api/adblock` (the allow-list has its own route and body).
    fn body(self) -> Value {
        match self {
            Do::On => json!({"action": "on"}),
            Do::Off => json!({"action": "off"}),
            Do::Resume => json!({"action": "resume"}),
            Do::Pause10 => json!({"action": "pause", "minutes": 10}),
            Do::Pause60 => json!({"action": "pause", "minutes": 60}),
            Do::Morning => json!({"action": "pause", "until": "morning"}),
            Do::Refresh => json!({"action": "refresh"}),
            Do::Allow => Value::Null,
        }
    }
    /// Does the state read back show it?
    fn holds(self, a: &Adblock) -> bool {
        match self {
            Do::On => a.on,
            Do::Off => !a.on,
            Do::Resume => a.on && a.pause_until == 0,
            Do::Pause10 | Do::Pause60 | Do::Morning => a.state == "paused",
            Do::Refresh | Do::Allow => true,
        }
    }
    fn confirmed(self) -> bool {
        matches!(self, Do::On | Do::Off | Do::Allow)
    }
}

/// The buttons the state offers: (action, primary).
fn actions(a: &Adblock) -> Vec<(Do, bool)> {
    let mut v = Vec::new();
    match a.state.as_str() {
        "off" => v.push((Do::On, true)),
        "active" => v.extend([(Do::Pause10, false), (Do::Pause60, false), (Do::Morning, false)]),
        "paused" => v.push((Do::Resume, true)),
        _ => {}
    }
    if a.on && a.state != "safe" {
        if !a.fetching && !a.away {
            v.push((Do::Refresh, a.state == "norules"));
        }
        v.push((Do::Off, false));
    }
    v
}

// ---- the view ----

#[derive(Default)]
pub struct Got {
    pub data: Option<Adblock>,
    pub err: Option<Fail>,
    pub at: Option<SystemTime>,
}

pub struct View {
    pub l: Lang,
    pub tone: &'static str,
    pub state: String,
    pub reason: Option<String>,
    pub meta: Option<String>,
    pub retry: bool,
    /// (label, value)
    pub facts: Vec<(&'static str, String)>,
    /// (key, label, primary)
    pub buttons: Vec<(&'static str, &'static str, bool)>,
    pub note: Option<String>,
}

impl View {
    pub fn symbol(&self) -> &'static str {
        match self.tone {
            "bad" => "■",
            "stale" | "warn" => "▲",
            _ => "●",
        }
    }
}

pub fn view(got: &Got, l: Lang) -> View {
    let (mut tone, state, reason) = match (&got.data, &got.err) {
        (None, Some(e)) => ("bad", l.pick("Can't read ad blocking", "读不到去广告状态").to_owned(), Some(e.text(l))),
        (None, None) => ("neutral", l.pick("Reading…", "正在读取…").to_owned(), None),
        (Some(a), _) => match a.state.as_str() {
            "active" => ("ok", l.pick("Blocking ads", "正在拦截广告").to_owned(), None),
            "paused" => (
                "warn",
                match l {
                    Lang::En => format!("Paused until {}", hhmm(a.pause_until)),
                    Lang::Zh => format!("暂停中，{} 恢复", hhmm(a.pause_until)),
                },
                None,
            ),
            "norules" => (
                "warn",
                l.pick("Rule list not downloaded", "规则表未下载").to_owned(),
                Some(if a.away {
                    l.pick("On, but not downloading while roaming or abroad.", "已开启，但漫游或在境外时不下载。").to_owned()
                } else if a.fetching {
                    l.pick("Downloading now…", "正在下载…").to_owned()
                } else {
                    l.pick("On; nothing is blocked until the list is here.", "已开启；下载好之前不拦任何东西。").to_owned()
                }),
            ),
            "safe" => (
                "warn",
                l.pick("Stopped by safe mode", "安全模式下停用").to_owned(),
                None,
            ),
            _ => ("neutral", l.pick("Off", "未开启").to_owned(), None),
        },
    };
    let reason = got.data.as_ref().and_then(|a| a.error.clone()).filter(|_| reason.is_none()).or(reason);
    let stale = got.data.is_some() && got.err.is_some();
    if stale {
        tone = "stale";
    }
    let mut facts = Vec::new();
    let mut buttons = Vec::new();
    let mut note = None;
    if let Some(a) = &got.data {
        facts.push((
            l.pick("Rule list", "规则表"),
            if a.rules == 0 {
                l.pick("Not downloaded", "未下载").to_owned()
            } else {
                match l {
                    Lang::En => format!("{} domains", a.rules),
                    Lang::Zh => format!("{} 个域名", a.rules),
                }
            },
        ));
        if a.updated > 0 {
            facts.push((l.pick("Updated", "更新于"), ago(l, a.now - a.updated)));
        }
        if a.on {
            facts.push((
                l.pick("Answered by the router", "路由器直接回答"),
                match l {
                    Lang::En => format!("{} (at most this many blocked)", a.local_answers),
                    Lang::Zh => format!("{} 次（拦截数不超过它）", a.local_answers),
                },
            ));
            facts.push((
                l.pick("Devices with their own DNS", "自己写死 DNS 的设备"),
                if a.forced_dns {
                    l.pick("Redirected to the router", "已转给路由器").to_owned()
                } else {
                    l.pick("Not redirected", "没有转").to_owned()
                },
            ));
        }
        buttons = actions(a).into_iter().map(|(d, p)| (d.key(), d.label(l), p)).collect();
        if a.fetching && a.state != "norules" {
            note = Some(l.pick("Downloading the rule list…", "正在下载规则表…").to_owned());
        }
    }
    View {
        l,
        tone,
        state,
        reason,
        meta: stale.then(|| crate::agent::stopped(l, "Settings", "设置", got.at)),
        retry: got.err.is_some(),
        facts,
        buttons,
        note,
    }
}

#[derive(Template)]
#[template(path = "adblock_leaves.html")]
struct Leaves<'a> {
    v: &'a View,
}

pub struct Poll {
    who: Caller,
    l: Lang,
    got: Got,
}

impl Poll {
    async fn fetch(&mut self, app: &Shared) {
        match crate::agent::get(app, &self.who, API).await {
            Ok(v) => match parse(&v) {
                Some(d) => {
                    self.got.data = Some(d);
                    self.got.err = None;
                    self.got.at = Some(SystemTime::now());
                }
                None => {
                    self.got.err =
                        Some(Fail::Refused(200, "unexpected reply".into(), "unexpected reply".into()))
                }
            },
            Err(e) => self.got.err = Some(e),
        }
    }
    fn leaves(&self) -> Vec<(String, String)> {
        let v = view(&self.got, self.l);
        split_leaves(&Leaves { v: &v }.render().unwrap())
    }
}

impl Polled for Poll {
    async fn step(&mut self, app: &Shared) -> (Vec<(String, String)>, Duration) {
        self.fetch(app).await;
        (self.leaves(), EVERY)
    }
}

// ---- the page ----

#[derive(Template)]
#[template(path = "adblock.html")]
struct Page {
    shell: crate::shell::Shell,
    l: Lang,
    leaves: Vec<(String, String)>,
    /// `data-signals` object: the allow-list as it is on the device.
    sigs: String,
    op: String,
}

impl Page {
    fn leaf(&self, id: &str) -> &str {
        self.leaves
            .iter()
            .find(|(k, _)| k == id)
            .map_or("", |(_, h)| h.as_str())
    }
}

fn area(l: Lang, remote: Via, set: &str, phase: &write::Phase) -> String {
    write::Area {
        id: "adblock-w",
        l,
        remote,
        set,
        cancel: "/router/adblock/cancel",
        phase,
    }
    .html()
}

pub async fn page(State(app): State<Shared>, req: axum::extract::Request) -> Response {
    let headers = req.headers().clone();
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let mut p = Poll { who: Caller::of(&app, &req), l: ctx.lang, got: Got::default() };
    p.fetch(&app).await;
    let allow = p.got.data.as_ref().map(|a| a.allow.join("\n")).unwrap_or_default();
    let shell = app.hub.read(|st| {
        crate::shell::Shell::new(&headers, PATH).live(
            st,
            &ctx,
            Some(format!("{PATH}/events?g={}", st.generation)),
        )
    });
    let html = Page {
        shell,
        l: ctx.lang,
        leaves: p.leaves(),
        sigs: json!({"al": allow}).to_string(),
        op: area(ctx.lang, ctx.remote, "", &write::Phase::Idle),
    }
    .render()
    .unwrap();
    crate::assets::maybe_gzip(&headers, "text/html; charset=utf-8", html.into_bytes(), "no-store")
}

pub async fn events(
    State(app): State<Shared>,
    Query(q): Query<StreamQuery>,
    req: axum::extract::Request,
) -> impl IntoResponse {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let p = Poll { who: Caller::of(&app, &req), l: ctx.lang, got: Got::default() };
    crate::agent::stream(app, ctx, q.g, PATH, p)
}

pub async fn refresh(State(app): State<Shared>) -> axum::http::StatusCode {
    let _ = app.kick.send(PATH);
    axum::http::StatusCode::NO_CONTENT
}

// ---- writing ----

fn one(html: String) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    Sse::new(futures_util::stream::once(async move {
        Ok(crate::pages::patch(&html))
    }))
}

pub fn confirm(d: Do, remote: Via, l: Lang) -> write::Confirm {
    let what = match d {
        Do::On => l.pick(
            "Ad and tracker names stop resolving for every device on this network, and devices with their own DNS server are sent to the router's. DNS restarts.",
            "这个网络里所有设备都解析不到广告和追踪域名；自己写死 DNS 的设备会被转给路由器。DNS 会重启。",
        ),
        Do::Off => l.pick("Ads are no longer blocked. DNS restarts.", "不再拦广告。DNS 会重启。"),
        _ => l.pick("The allow-list is replaced with what is in the box. DNS restarts if it is in use.", "用框里的内容替换白名单。如果正在拦截，DNS 会重启。"),
    };
    write::Confirm {
        tier: if remote.remote() { write::Tier::Dialog } else { write::Tier::Inline },
        title: d.label(l).into(),
        what: what.into(),
        downtime: Some(l.pick("A few seconds while DNS restarts.", "DNS 重启期间的几秒钟。").into()),
        recovery: Some(
            l.pick(
                "If a site stops working, pause or turn ad blocking off here or on the device's screen.",
                "如果某个网站打不开了，在这里或设备屏幕上暂停或关掉去广告。",
            )
            .into(),
        ),
        action: match l {
            Lang::En => format!("Confirm: {}", d.label(l)),
            Lang::Zh => format!("确认：{}", d.label(l)),
        },
        cuts_uplink: true,
        word: None,
        danger: false,
        revert: crate::write::Revert::No,
    }
}

#[derive(Deserialize, Default)]
pub struct DoQ {
    #[serde(default, rename = "do")]
    what: String,
}

#[derive(Deserialize, Default)]
pub struct Draft {
    #[serde(default)]
    pub al: String,
}

pub async fn ask(Query(q): Query<DoQ>, req: axum::extract::Request) -> impl IntoResponse {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let l = ctx.lang;
    one(match Do::of(&q.what).filter(|d| d.confirmed()) {
        None => area(l, ctx.remote, "", &write::Phase::Idle),
        Some(d) => area(
            l,
            ctx.remote,
            &format!("{PATH}/set?do={}", d.key()),
            &write::Phase::Ask(confirm(d, ctx.remote, l)),
        ),
    })
}

fn said(d: Do, a: &Adblock, l: Lang) -> write::Outcome {
    let s = match d {
        Do::On if a.state == "norules" => l.pick("On. The rule list is not downloaded yet.", "已开启，规则表还没下载。").to_owned(),
        Do::On => l.pick("Ad blocking is on", "已开启去广告").to_owned(),
        Do::Off => l.pick("Ad blocking is off", "已关闭去广告").to_owned(),
        Do::Resume => l.pick("Ad blocking resumed", "已恢复拦截").to_owned(),
        Do::Pause10 | Do::Pause60 | Do::Morning => match l {
            Lang::En => format!("Paused until {}", hhmm(a.pause_until)),
            Lang::Zh => format!("已暂停到 {}", hhmm(a.pause_until)),
        },
        Do::Refresh => return write::Outcome::AcceptedSaid(l.pick("Downloading the rule list; it takes a minute or so.", "开始下载规则表，大约要一分钟。").into()),
        Do::Allow => l.pick("Allow-list saved", "白名单已保存").to_owned(),
    };
    write::Outcome::Applied(s)
}

pub async fn apply(app: &Shared, who: &Caller, d: Do, draft: &Draft, l: Lang) -> write::Outcome {
    let (path, body) = match d {
        Do::Allow => (API_ALLOW, json!({"domains": draft.al})),
        _ => (API, d.body()),
    };
    let r = crate::agent::send_json(app, who, reqwest::Method::PUT, path, &body).await;
    let _ = app.kick.send(PATH);
    match r {
        // the reply's data is the state read back after the script ran
        Ok(v) => match parse(&v) {
            Some(a) if d.holds(&a) => said(d, &a, l),
            _ => write::Outcome::Accepted,
        },
        Err(Fail::Unreachable) => write::Outcome::Unknown,
        Err(e) => write::Outcome::Failed(e.text(l)),
    }
}

pub async fn set(
    State(app): State<Shared>,
    Query(q): Query<DoQ>,
    req: axum::extract::Request,
) -> impl IntoResponse {
    let l = crate::topbar::Ctx::of_request(&req, PATH).lang;
    let who = Caller::of(&app, &req);
    let draft: Draft = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let what = Do::of(&q.what);
    let pending = area(l, Via::Local, "", &write::Phase::Pending(l.pick("Applying…", "正在应用…").into()));
    write::respond(pending, async move {
        let o = match what {
            None => write::Outcome::Failed(l.pick("unknown action", "不认识的操作").into()),
            Some(d) => apply(&app, &who, d, &draft, l).await,
        };
        area(l, Via::Local, "", &write::Phase::Done(o))
    })
}

pub async fn cancel(Query(q): Query<write::CancelQuery>, req: axum::extract::Request) -> impl IntoResponse {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    one(area(ctx.lang, ctx.remote, "", &write::cancel_phase(&q)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn got(v: Value) -> Got {
        Got { data: parse(&v), ..Default::default() }
    }
    fn st(state: &str, on: bool) -> Value {
        json!({"state": state, "on": on, "rules": if state == "norules" { 0 } else { 166376 }, "updated": 1000, "now": 1000 + 2 * 86400, "pause_until": (state == "paused").then_some(8 * 3600 + 300), "local_answers": 7, "forced_dns": on, "allow": ["a.com"]})
    }
    fn keys(v: &Value) -> Vec<&'static str> {
        actions(&parse(v).unwrap()).into_iter().map(|(d, _)| d.key()).collect()
    }

    #[test]
    fn each_state_offers_its_buttons() {
        assert_eq!(keys(&st("off", false)), ["on"]);
        assert_eq!(keys(&st("active", true)), ["pause10", "pause60", "morning", "update", "off"]);
        assert_eq!(keys(&st("paused", true)), ["resume", "update", "off"]);
        assert_eq!(keys(&st("norules", true)), ["update", "off"]);
        assert!(keys(&st("safe", true)).is_empty());
        let mut away = st("norules", true);
        away["away"] = json!(true);
        assert_eq!(keys(&away), ["off"], "no download while roaming");
        for d in Do::ALL {
            assert_eq!(Do::of(d.key()), Some(d));
        }
    }

    #[test]
    fn the_status_says_what_is_going_on() {
        let v = view(&got(st("norules", true)), Lang::Zh);
        assert_eq!(v.state, "规则表未下载");
        let v = view(&got(st("paused", true)), Lang::Zh);
        assert_eq!(v.state, "暂停中，08:05 恢复");
        let v = view(&got(st("active", true)), Lang::Zh);
        assert_eq!((v.tone, v.facts[1].1.as_str()), ("ok", "2 天前"));
        assert!(v.facts.iter().any(|(_, x)| x.contains("不超过")), "the count is an upper bound");
        let down = Got { err: Some(Fail::Unreachable), ..Default::default() };
        assert_eq!(view(&down, Lang::En).tone, "bad");
    }

    #[test]
    fn switching_is_confirmed_pausing_is_not() {
        assert!(Do::On.confirmed() && Do::Off.confirmed() && Do::Allow.confirmed());
        assert!(!Do::Pause10.confirmed() && !Do::Resume.confirmed() && !Do::Refresh.confirmed());
        assert_eq!(confirm(Do::On, Via::Local, Lang::Zh).tier, write::Tier::Inline);
        assert_eq!(confirm(Do::On, Via::Tailnet, Lang::Zh).tier, write::Tier::Dialog);
        assert_eq!(Do::Morning.body(), json!({"action":"pause","until":"morning"}));
    }

    #[test]
    fn the_english_page_is_english() {
        let cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3000}'..='\u{303f}').contains(&c));
        for g in [got(st("off", false)), got(st("active", true)), got(st("norules", true)), got(st("paused", true)), got(st("safe", true)), Got::default()] {
            let v = view(&g, Lang::En);
            assert!(!cjk(&Leaves { v: &v }.render().unwrap()));
        }
        for d in [Do::On, Do::Off, Do::Allow] {
            let c = confirm(d, Via::Tailnet, Lang::En);
            assert!(!cjk(&c.what) && !cjk(&c.action) && !cjk(&c.title));
        }
    }
}
