//! `/agent-api/lostfound` (read), `POST /agent-api/lostfound/accept` (lost-found.md §5) and
//! `POST /agent-api/lostfound/lost` (§6, lost mode on or off): the stranger's-card and lost-mode
//! state, and the owner's agent telling the device a card is theirs or that it is lost.
//!
//! - The state is rebuilt from a field list: counts and flags only, never a card id, a number
//!   on the list, or anything of the PIN.
//! - `accept` needs an `act` token but not `agent.act-allow` (the owner is away; same reasoning
//!   as `locate`). It changes a trust list and dismisses a warning, nothing else on the device;
//!   the mode is checked here and the body rebuilt, so nothing else the caller sent goes on.

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::response::Response;
use serde_json::{Value, json};

use super::{Perm, admit_perm, core_down, log, read, reply, unavailable};
use crate::pages::Shared;

/// From the core's `GET /api/lostfound`.
pub fn shape(d: &Value) -> Value {
    json!({
        "sms_commands_ready": d["cmd"]["pin_set"] == true && d["cmd"]["whitelist"].as_array().is_some_and(|a| !a.is_empty()),
        "sms_commands_locked": d["cmd"]["locked"],
        "listed_numbers": d["cmd"]["whitelist"].as_array().map(|a| a.len()),
        "cards_learned": d["swap"]["seeded"],
        "known_cards": d["swap"]["known"],
        "stranger_card_warning": d["swap"]["stranger_alert"],
        "warning_age_s": d["swap"]["alert_age_s"],
        "lost_pending": d["swap"]["lost_pending"],
        "accepting_new_cards_for_s": d["swap"]["travel_left_s"],
        "lost_mode": d["lost"]["on"] == true,
        "lost_mode_age_s": d["lost"]["since_age_s"],
        "lost_mode_started_by": d["lost"]["by"],
        "lost_screen_message_set": d["lost"]["contact"].as_str().is_some_and(|c| !c.is_empty()),
    })
}

pub(super) async fn get(State(app): State<Shared>, req: Request) -> Response {
    let name = match super::admit(&req) {
        Ok(n) => n,
        Err(r) => return r,
    };
    log(&name, "lostfound");
    match read(&app, "/api/lostfound").await {
        Err(_) => core_down(),
        Ok(Err(c)) => unavailable("lostfound", c),
        Ok(Ok(d)) => reply(shape(&d)),
    }
}

/// `{"mode": "current" | "next_30_min" | "stop_next_30_min"}` as the core's route and body.
pub fn plan(body: &Value) -> Option<(&'static str, Value)> {
    Some(match body["mode"].as_str()? {
        "current" => ("/v2/api/lostfound/accept", json!({})),
        "next_30_min" => ("/v2/api/lostfound/travel", json!({"on": true})),
        "stop_next_30_min" => ("/v2/api/lostfound/travel", json!({"on": false})),
        _ => return None,
    })
}

pub(super) async fn accept(State(app): State<Shared>, req: Request) -> Response {
    let name = match admit_perm(&req) {
        Ok((n, Perm::Act)) => n,
        Ok((n, Perm::Read)) => {
            eprintln!("[agent-api] {n}: read-only token asked to accept cards");
            let mut r = reply(json!({"state": "refused", "reason": "read_only_token",
                "message": "this token can only read; accept_my_cards needs an act token"}));
            *r.status_mut() = axum::http::StatusCode::FORBIDDEN;
            return r;
        }
        Err(r) => return r,
    };
    let bytes: Bytes = axum::body::to_bytes(req.into_body(), 1024)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let Some((path, send)) = plan(&body) else {
        let mut r = reply(json!({"state": "refused", "reason": "bad_mode",
            "message": "mode is current, next_30_min or stop_next_30_min"}));
        *r.status_mut() = axum::http::StatusCode::BAD_REQUEST;
        return r;
    };
    eprintln!(
        "[agent-api] {name} POST lostfound/accept ({})",
        body["mode"]
    );
    let sent = app
        .http
        .post(format!("{}{path}", app.u60d_url))
        .json(&send)
        .send()
        .await;
    let Ok(r) = sent else {
        return core_down();
    };
    let code = r.status().as_u16();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&code) || v["ok"] == false {
        return unavailable("lostfound", code);
    }
    let mut out = shape(&v["data"]);
    out["state"] = json!("done");
    out["accepted_new"] = v["accepted"].clone();
    reply(out)
}

/// `{"state": "on" | "off"}` as the core's body; anything else is refused. The body is rebuilt,
/// so nothing else the caller sent goes on (the owner's words for the lost screen are the
/// admin web's to set).
pub fn lost_plan(body: &Value) -> Option<Value> {
    let on = match body["state"].as_str()? {
        "on" => true,
        "off" => false,
        _ => return None,
    };
    Some(json!({"on": on, "by": "mcp"}))
}

/// `POST /agent-api/lostfound/lost`: lost mode on or off. Needs an `act` token (not the act
/// source list: the owner is away when it matters).
pub(super) async fn lost(State(app): State<Shared>, req: Request) -> Response {
    let name = match admit_perm(&req) {
        Ok((n, Perm::Act)) => n,
        Ok((n, Perm::Read)) => {
            eprintln!("[agent-api] {n}: read-only token asked to switch lost mode");
            let mut r = reply(json!({"state": "refused", "reason": "read_only_token",
                "message": "this token can only read; set_lost_mode needs an act token"}));
            *r.status_mut() = axum::http::StatusCode::FORBIDDEN;
            return r;
        }
        Err(r) => return r,
    };
    let bytes: Bytes = axum::body::to_bytes(req.into_body(), 1024)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let Some(send) = lost_plan(&body) else {
        let mut r = reply(json!({"state": "refused", "reason": "bad_state",
            "message": "state is on or off"}));
        *r.status_mut() = axum::http::StatusCode::BAD_REQUEST;
        return r;
    };
    eprintln!("[agent-api] {name} POST lostfound/lost ({})", body["state"]);
    let sent = app
        .http
        .post(format!("{}/v2/api/lostfound/lost", app.u60d_url))
        .json(&send)
        .send()
        .await;
    let Ok(r) = sent else {
        return core_down();
    };
    let code = r.status().as_u16();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if code == 409 {
        let mut r = reply(json!({"state": "refused", "reason": "not_set_up",
            "message": "set a PIN and a listed number on the admin web first"}));
        *r.status_mut() = axum::http::StatusCode::CONFLICT;
        return r;
    }
    if !(200..300).contains(&code) || v["ok"] == false {
        return unavailable("lostfound", code);
    }
    let mut out = shape(&v["data"]);
    out["state"] = json!("done");
    out["changed"] = v["changed"].clone();
    reply(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_has_counts_and_flags_only() {
        let d = json!({"cmd": {"whitelist": ["+8613800001111"], "pin_set": true, "locked": false, "denied": 3, "hash": "x"},
            "swap": {"seeded": true, "known": 2, "stranger_alert": true, "alert_age_s": 40, "lost_pending": false, "travel_left_s": null, "card": "eid:SECRET"}});
        let v = shape(&d);
        let text = v.to_string();
        assert!(
            !text.contains("8613800001111") && !text.contains("SECRET") && !text.contains("hash"),
            "{text}"
        );
        assert_eq!(
            (v["listed_numbers"].as_u64(), v["known_cards"].as_u64()),
            (Some(1), Some(2))
        );
        assert_eq!(v["sms_commands_ready"], true);
        assert_eq!(v["stranger_card_warning"], true);
    }

    #[test]
    fn lost_mode_takes_on_or_off_and_nothing_else_goes_on() {
        assert_eq!(lost_plan(&json!({"state": "on", "contact": "x", "by": "web"})), Some(json!({"on": true, "by": "mcp"})));
        assert_eq!(lost_plan(&json!({"state": "off"})), Some(json!({"on": false, "by": "mcp"})));
        assert!(lost_plan(&json!({"state": "maybe"})).is_none());
        assert!(lost_plan(&json!({"on": true})).is_none());
        let d = json!({"cmd": {}, "swap": {}, "lost": {"on": true, "since_age_s": 90, "by": "sms", "contact": "call me"}});
        let v = shape(&d);
        assert_eq!((v["lost_mode"].as_bool(), v["lost_mode_started_by"].as_str()), (Some(true), Some("sms")));
        assert!(!v.to_string().contains("call me"), "the words stay on the device");
    }

    #[test]
    fn only_three_modes_and_nothing_else_goes_on() {
        assert_eq!(
            plan(&json!({"mode": "current", "x": 1})).unwrap().0,
            "/v2/api/lostfound/accept"
        );
        assert_eq!(
            plan(&json!({"mode": "next_30_min"})).unwrap().1,
            json!({"on": true})
        );
        assert_eq!(
            plan(&json!({"mode": "stop_next_30_min"})).unwrap().1,
            json!({"on": false})
        );
        assert!(plan(&json!({"mode": "all"})).is_none());
        assert!(plan(&json!({})).is_none());
    }
}
