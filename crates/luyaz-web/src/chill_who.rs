//! /services/chill/who (1214-D1): who is going through the proxy right now, read-only.
//!
//! One GET of mihomo's `/connections` (its own table of current connections: reading it sends
//! nothing) each time the page is opened or 刷新 is pressed. No poll, no stream, no timer: the
//! page is a skeleton and one GET of `/services/chill/who/body` fills it (as /passport does).
//! The rows are the connections grouped by target host and exit node, bytes summed.
//!
//! mihomo's `chains` run from the exit node to the outermost group (`["HK 01", "🚀 节点选择"]`);
//! `DIRECT` / `REJECT` as the exit mean the connection does not use the proxy.

use std::collections::HashMap;
use std::time::Duration;

use askama::Template;
use axum::extract::State;
use axum::response::{IntoResponse, Response, Sse};
use serde_json::Value;

use crate::agent::esc;
use crate::i18n::Lang;
use crate::pages::Shared;

pub const PATH: &str = "/services/chill/who";
pub const BODY: &str = "/services/chill/who/body";
/// Rows shown; the rest is counted.
const MAX_ROWS: usize = 100;
/// A snapshot bigger than this is not read.
const MAX_BYTES: usize = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(4);

/// One target and the node it goes out through.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub host: String,
    /// The exit node (`chains[0]`).
    pub node: String,
    /// The outermost group (`chains.last()`), empty when it is the node itself.
    pub group: String,
    pub conns: u64,
    pub up: u64,
    pub down: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    /// Through the proxy, busiest first.
    pub lines: Vec<Line>,
    /// Connections that do not use the proxy (DIRECT / REJECT / no chain).
    pub direct: u64,
    pub total: u64,
}

fn is_proxy(node: &str) -> bool {
    !node.is_empty() && !node.eq_ignore_ascii_case("DIRECT") && !node.eq_ignore_ascii_case("REJECT")
}

/// Group a `/connections` answer. `None`: not a `/connections` answer (not an object). A
/// `connections` that is null or missing is an empty table (mihomo says null when idle).
pub fn aggregate(v: &Value) -> Option<Summary> {
    let obj = v.as_object()?;
    let list = obj
        .get("connections")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut sum = Summary {
        total: list.len() as u64,
        ..Summary::default()
    };
    let mut idx: HashMap<(String, String), usize> = HashMap::new();
    for c in list {
        let chains: Vec<&str> = c["chains"]
            .as_array()
            .map_or(vec![], |a| a.iter().filter_map(Value::as_str).collect());
        let node = chains.first().copied().unwrap_or("");
        if !is_proxy(node) {
            sum.direct += 1;
            continue;
        }
        let m = &c["metadata"];
        let host = [m["host"].as_str(), m["destinationIP"].as_str()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("?")
            .to_ascii_lowercase();
        let key = (host.clone(), node.to_owned());
        let i = *idx.entry(key).or_insert_with(|| {
            let group = chains.last().copied().filter(|g| *g != node).unwrap_or("");
            sum.lines.push(Line {
                host,
                node: node.to_owned(),
                group: group.to_owned(),
                conns: 0,
                up: 0,
                down: 0,
            });
            sum.lines.len() - 1
        });
        let l = &mut sum.lines[i];
        l.conns += 1;
        l.up = l.up.saturating_add(c["upload"].as_u64().unwrap_or(0));
        l.down = l.down.saturating_add(c["download"].as_u64().unwrap_or(0));
    }
    sum.lines.sort_by(|a, b| {
        (b.up + b.down)
            .cmp(&(a.up + a.down))
            .then_with(|| a.host.cmp(&b.host))
    });
    Some(sum)
}

pub enum Read {
    Ok(Summary),
    /// CHILL is not installed or mihomo does not answer.
    Off,
    Fail(String),
}

/// The one read of `/connections`.
async fn fetch(app: &Shared) -> Read {
    if !crate::chill_proxy::installed() {
        return Read::Off;
    }
    let url = format!("http://{}/connections", crate::chill_proxy::upstream());
    let got = tokio::time::timeout(TIMEOUT, async {
        let r = app.proxy_http.get(&url).send().await?;
        let code = r.status();
        if !code.is_success() {
            return Ok((code.as_u16(), Vec::new()));
        }
        Ok::<_, reqwest::Error>((code.as_u16(), r.bytes().await?.to_vec()))
    })
    .await;
    match got {
        Err(_) => Read::Off,
        Ok(Err(e)) if e.is_connect() => Read::Off,
        Ok(Err(e)) => Read::Fail(e.without_url().to_string()),
        Ok(Ok((200, b))) if b.len() <= MAX_BYTES => match serde_json::from_slice::<Value>(&b)
            .ok()
            .as_ref()
            .and_then(aggregate)
        {
            Some(s) => Read::Ok(s),
            None => Read::Fail("bad reply".into()),
        },
        Ok(Ok((200, _))) => Read::Fail("reply too large".into()),
        Ok(Ok((c, _))) => Read::Fail(format!("HTTP {c}")),
    }
}

#[derive(Template)]
#[template(path = "passport.html")]
struct Page {
    shell: crate::shell::Shell,
    main: String,
}

pub async fn page(State(app): State<Shared>, req: axum::extract::Request) -> Response {
    let headers = req.headers().clone();
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let shell = app
        .hub
        .read(|st| crate::shell::Shell::new(&headers, PATH).live(st, &ctx, None));
    let html = Page {
        shell,
        main: skeleton(),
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

pub async fn body(State(app): State<Shared>, req: axum::extract::Request) -> Response {
    let l = crate::topbar::Ctx::of_request(&req, PATH).lang;
    let html = main(&fetch(&app).await, l);
    Sse::new(futures_util::stream::once(async move {
        Ok::<_, std::convert::Infallible>(crate::pages::patch(&html))
    }))
    .into_response()
}

fn skeleton() -> String {
    format!(
        "<div id=\"cw-body\" class=\"pp-col\" aria-busy=\"true\" data-init=\"@get('{BODY}')\">\
<div class=\"sb-wrap\"><section class=\"nd-status nd-status--neutral\"><div class=\"nd-status__main\"><span class=\"nd-skel\" style=\"width:20ch\"></span></div></section></div>\
<div class=\"nd-group\"><div class=\"nd-row\"><span class=\"nd-skel\" style=\"width:16ch\"></span></div><div class=\"nd-row\"><span class=\"nd-skel\" style=\"width:22ch\"></span></div></div></div>"
    )
}

fn wrap(inner: &str) -> String {
    format!("<div id=\"cw-body\" class=\"pp-col\">{inner}</div>")
}

fn refresh(l: Lang) -> String {
    format!(
        "<button type=\"button\" class=\"nd-btn nd-btn--secondary nd-btn--sm\" data-on:click=\"@get('{BODY}')\">{}</button>",
        l.pick("Refresh", "刷新")
    )
}

fn bytes(n: u64) -> String {
    crate::esim::fmt_bytes(n)
}

fn row(x: &Line, l: Lang) -> String {
    let via = if x.group.is_empty() {
        x.node.clone()
    } else {
        format!("{} · {}", x.node, x.group)
    };
    let n = match l {
        Lang::En => format!(
            "{} connection{}",
            x.conns,
            if x.conns == 1 { "" } else { "s" }
        ),
        _ => format!("{} 条连接", x.conns),
    };
    format!(
        "<li class=\"nd-row nd-row--two\"><span class=\"nd-row__text\"><span class=\"nd-row__label\" data-data>{}</span><span class=\"nd-row__sub\" data-data>{}</span></span><span class=\"nd-row__value\" data-data>↓ {} · ↑ {}</span></li>",
        esc(&x.host),
        esc(&format!("{via} · {n}")),
        esc(&bytes(x.down)),
        esc(&bytes(x.up)),
    )
}

/// The page body for one read.
pub fn main(r: &Read, l: Lang) -> String {
    let s = match r {
        Read::Off => {
            return wrap(&crate::status_block::html(
                "cw-status",
                "neutral",
                l.pick("CHILL is off or not answering", "CHILL 未开，或读不到"),
                Some(&refresh(l)),
                None,
            ));
        }
        Read::Fail(why) => {
            return wrap(&crate::status_block::html(
                "cw-status",
                "bad",
                &format!(
                    "{}{}",
                    l.pick("Can't read the connections: ", "读不到连接："),
                    why
                ),
                Some(&refresh(l)),
                None,
            ));
        }
        Read::Ok(s) => s,
    };
    let proxied: u64 = s.lines.iter().map(|x| x.conns).sum();
    let state = match l {
        Lang::En => format!("{proxied} of {} connections go through the proxy", s.total),
        _ => format!("{} 条连接里 {proxied} 条走代理", s.total),
    };
    let note = l.pick(
        "A snapshot from mihomo's own connection table, read once now. Bytes are totals of the connections open right now.",
        "mihomo 自己的当前连接表，此刻读一次。字节数是现在还开着的连接的累计。",
    );
    let head = crate::status_block::html(
        "cw-status",
        "neutral",
        &state,
        Some(&format!(
            "<div>{}</div><div>{}</div>",
            esc(note),
            refresh(l)
        )),
        None,
    );
    if s.lines.is_empty() {
        return wrap(&head);
    }
    let rows: String = s.lines.iter().take(MAX_ROWS).map(|x| row(x, l)).collect();
    let more = s.lines.len().saturating_sub(MAX_ROWS);
    let more = if more == 0 {
        String::new()
    } else {
        format!(
            "<p class=\"nd-aux px-1\">{}</p>",
            match l {
                Lang::En => format!("{more} more not shown"),
                _ => format!("另有 {more} 项未显示"),
            }
        )
    };
    wrap(&format!(
        "{head}<section aria-labelledby=\"cw-list-t\"><h2 id=\"cw-list-t\" class=\"nd-group-title\">{}</h2><ul class=\"nd-group\">{rows}</ul>{more}</section>",
        l.pick("Through the proxy", "走代理的目标"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conn(host: &str, ip: &str, chains: &[&str], up: u64, down: u64) -> Value {
        json!({"metadata": {"host": host, "destinationIP": ip, "destinationPort": "443", "network": "tcp"},
            "chains": chains, "rule": "Match", "upload": up, "download": down, "start": "2026-12-14T08:00:00Z"})
    }

    fn sample() -> Value {
        json!({"downloadTotal": 1, "uploadTotal": 2, "connections": [
            conn("API.OpenAI.com", "1.1.1.1", &["JP 01", "🤖 AI", "🚀 节点选择"], 10, 100),
            conn("api.openai.com", "1.1.1.1", &["JP 01", "🤖 AI", "🚀 节点选择"], 5, 50),
            conn("api.openai.com", "1.1.1.1", &["US 02", "🤖 AI"], 1, 1),
            conn("", "8.8.8.8", &["HK 03"], 1, 2),
            conn("baidu.com", "2.2.2.2", &["DIRECT"], 9, 9),
            conn("blocked.example", "3.3.3.3", &["REJECT"], 0, 0),
            conn("nochain.example", "4.4.4.4", &[], 0, 0),
        ]})
    }

    #[test]
    fn groups_by_host_and_exit_node() {
        let s = aggregate(&sample()).unwrap();
        assert_eq!(s.total, 7);
        assert_eq!(s.direct, 3, "DIRECT, REJECT and no chain");
        assert_eq!(s.lines.len(), 3);
        // busiest first; host lower-cased, so the two openai spellings join
        assert_eq!(
            s.lines[0],
            Line {
                host: "api.openai.com".into(),
                node: "JP 01".into(),
                group: "🚀 节点选择".into(),
                conns: 2,
                up: 15,
                down: 150
            }
        );
        // empty host falls back to the destination IP; a lone-node chain has no group
        assert_eq!(
            (s.lines[1].host.as_str(), s.lines[1].group.as_str()),
            ("8.8.8.8", "")
        );
        // same host, other node: its own row; group is the last chain element
        assert_eq!(
            (
                s.lines[2].host.as_str(),
                s.lines[2].node.as_str(),
                s.lines[2].group.as_str()
            ),
            ("api.openai.com", "US 02", "🤖 AI")
        );
    }

    #[test]
    fn empty_and_bad_answers() {
        let idle = aggregate(&json!({"connections": null})).unwrap();
        assert_eq!(idle, Summary::default());
        assert_eq!(aggregate(&json!({})).unwrap(), Summary::default());
        assert!(aggregate(&json!([1, 2])).is_none());
        assert!(aggregate(&Value::Null).is_none());
        // a host and an IP both empty is one "?" row, not a crash; missing byte fields count 0
        let s = aggregate(&json!({"connections": [{"metadata": {}, "chains": ["N"]}]})).unwrap();
        assert_eq!((s.lines[0].host.as_str(), s.lines[0].down), ("?", 0));
    }

    #[test]
    fn the_page() {
        let s = aggregate(&sample()).unwrap();
        let h = main(&Read::Ok(s.clone()), Lang::Zh);
        assert!(h.contains("7 条连接里 4 条走代理"), "{h}");
        assert!(
            h.contains("api.openai.com") && h.contains("JP 01 · 🚀 节点选择 · 2 条连接"),
            "{h}"
        );
        assert!(h.contains("↓ 150 B · ↑ 15 B"), "{h}");
        let en = main(&Read::Ok(s), Lang::En);
        assert!(
            en.contains("4 of 7 connections go through the proxy") && en.contains("2 connections"),
            "{en}"
        );
        // an idle table: the line and no list
        let idle = main(&Read::Ok(Summary::default()), Lang::Zh);
        assert!(
            idle.contains("0 条连接里 0 条走代理") && !idle.contains("cw-list-t"),
            "{idle}"
        );
    }

    #[test]
    fn off_and_fail_degrade_in_the_page() {
        let off = main(&Read::Off, Lang::Zh);
        assert!(
            off.contains("CHILL 未开，或读不到") && off.contains("刷新"),
            "{off}"
        );
        let f = main(&Read::Fail("x<y".into()), Lang::En);
        assert!(f.contains("x&lt;y") && f.contains("nd-status--bad"), "{f}");
    }

    #[test]
    fn many_rows_are_capped_and_escaped() {
        let list: Vec<Value> = (0..MAX_ROWS + 5)
            .map(|i| conn(&format!("h{i}.example"), "", &["N"], 0, i as u64))
            .collect();
        let mut v = json!({"connections": list});
        v["connections"][0]["metadata"]["host"] = json!("<b>x</b>");
        v["connections"][0]["download"] = json!(1_000_000_u64);
        let h = main(&Read::Ok(aggregate(&v).unwrap()), Lang::Zh);
        assert!(h.contains("另有 5 项未显示"), "{h}");
        assert!(
            h.contains("&lt;b&gt;x&lt;/b&gt;") && !h.contains("<b>x</b>"),
            "{h}"
        );
    }
}
