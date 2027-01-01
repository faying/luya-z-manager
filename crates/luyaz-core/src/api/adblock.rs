//! Whole-home ad blocking's routes (`engines/adblock.rs` has the story). Every write is one verb of
//! `adblock.sh`, run as a child; the reply is the state read back afterwards.
//!
//! - `GET /api/adblock`: `{state: off|active|paused|norules|safe, on, pause_until, rules, rules_missing,
//!   updated, runtime, forced_dns, local_answers, allow, error, fetching, away, now}`
//! - `PUT /api/adblock {"action": "on"|"off"|"resume"}`, `{"action":"pause","minutes":10|60|…}`,
//!   `{"action":"pause","until":"morning"}`, `{"action":"refresh"}` (pull the lists now; only while on,
//!   not in SAFE, not roaming; answers at once, `fetching` says it is running)
//! - `PUT /api/adblock/allow {"domains": "a.com\nb.org"}` (or a JSON array): replaces the owner's extra
//!   allow-list; anything that is not a plain domain name refuses the whole request.

use axum::{body::Bytes, extract::State, response::Response};
use serde_json::{Value, json};

use super::{Compat, reply};
use crate::engines::adblock as eng;

/// on / off / pause / allow: dnsmasq restarts once (and is waited for up to ~10 s)
const WRITE_S: u64 = 40;

fn script_error(code: i32, text: &str) -> (u16, String) {
    let last = text.trim().lines().last().unwrap_or("").to_owned();
    (
        if code == 3 { 409 } else { 500 },
        format!("adblock.sh exited {code}: {last}"),
    )
}

async fn read_view(root: String) -> Value {
    tokio::task::spawn_blocking(move || {
        let s = eng::run_script(&root, &["status"], None, 10)
            .ok()
            .filter(|(c, _)| *c == 0)
            .map(|(_, t)| eng::parse_status(&t));
        eng::view(&root, s.as_ref())
    })
    .await
    .unwrap_or_else(|_| json!({"state": "unknown"}))
}

/// GET /api/adblock
pub async fn get(State(c): State<Compat>) -> Response {
    reply(
        200,
        json!({"ok": true, "data": read_view(c.root.to_string()).await}),
    )
}

async fn run(root: &str, args: Vec<String>, stdin: Option<String>) -> Result<(), (u16, String)> {
    let root = root.to_owned();
    let r = tokio::task::spawn_blocking(move || {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        eng::run_script(&root, &a, stdin.as_deref(), WRITE_S)
    })
    .await
    .map_err(|_| (500, "internal".to_owned()))?;
    match r {
        Ok((0, _)) => Ok(()),
        Ok((code, text)) => Err(script_error(code, &text)),
        Err("timeout") => Err((504, "timeout".into())),
        Err("script_missing") => Err((503, "script_missing".into())),
        Err(e) => Err((503, e.to_owned())),
    }
}

async fn answer(root: String, ran: &str, r: Result<(), (u16, String)>) -> Response {
    let data = read_view(root).await;
    match r {
        Ok(()) => reply(200, json!({"ok": true, "ran": ran, "data": data})),
        Err((st, e)) => reply(
            st,
            json!({"ok": false, "error": e, "ran": ran, "data": data}),
        ),
    }
}

/// PUT /api/adblock
pub async fn put(State(c): State<Compat>, body: Bytes) -> Response {
    let root = c.root.to_string();
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let bad = |m: &str| reply(400, json!({"ok": false, "error": m}));
    let Some(action) = v["action"].as_str() else {
        return bad("action required: on, off, pause, resume or refresh");
    };
    match action {
        "on" | "off" | "resume" => {
            let r = run(&root, vec![action.to_owned()], None).await;
            answer(root, action, r).await
        }
        "pause" => {
            let secs = if v["until"].as_str() == Some("morning") {
                let now = eng::now_epoch();
                (eng::next_morning(now) - now).max(60)
            } else {
                match v["minutes"].as_u64() {
                    Some(m) if (1..=2880).contains(&m) => (m * 60) as i64,
                    _ => return bad("minutes (1-2880) or until \"morning\" required"),
                }
            };
            let r = run(&root, vec!["pause".into(), secs.to_string()], None).await;
            answer(root, "pause", r).await
        }
        "refresh" => {
            let f = eng::Files::at(&root, eng::now_epoch());
            let no = |e: &str, e_en: &str| {
                reply(409, json!({"ok": false, "error": e, "error_en": e_en}))
            };
            if f.safe {
                return no("安全模式下不更新规则表", "not updating in safe mode");
            }
            if !f.on {
                return no(
                    "去广告没开，不更新规则表",
                    "ad blocking is off: not updating",
                );
            }
            if eng::away_from_home(&root) {
                return no(
                    "在漫游或境外，不更新规则表",
                    "roaming or abroad: not updating",
                );
            }
            let started = eng::start_update(root.clone(), true);
            let data = read_view(root).await;
            reply(
                200,
                json!({"ok": true, "ran": "refresh", "started": started, "data": data}),
            )
        }
        _ => bad("action must be on, off, pause, resume or refresh"),
    }
}

/// PUT /api/adblock/allow
pub async fn put_allow(State(c): State<Compat>, body: Bytes) -> Response {
    let root = c.root.to_string();
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let text = match &v["domains"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => {
            return reply(
                400,
                json!({"ok": false, "error": "domains (text or array) required"}),
            );
        }
    };
    let list = match eng::parse_allow(&text) {
        Ok(l) => l,
        Err(bad) => {
            return reply(
                400,
                json!({"ok": false, "error": format!("不是域名：{bad}"), "error_en": format!("not a domain name: {bad}"), "bad": bad}),
            );
        }
    };
    let r = run(
        &root,
        vec!["allow-set".into()],
        Some(list.join("\n") + "\n"),
    )
    .await;
    answer(root, "allow", r).await
}
