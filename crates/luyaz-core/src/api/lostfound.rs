//! Lost & Found phase 2 over HTTP (lost-found.md §5): the SMS passphrase's settings and the
//! stranger's-card state. Loopback like the rest of `/api`; luyaz-web's settings page and the
//! agent API pass requests on. The PIN comes in on `POST /api/lostfound/config` and is never
//! returned, logged or sent through `/control` (whose parameters the ops journal keeps).

use axum::body::Bytes;
use axum::http::header;
use axum::response::Response;
use serde_json::{Value, json};

use crate::locate::Stamp;
use crate::{lz, lz_swap};

fn no_store(status: u16, body: Value) -> Response {
    let mut r = super::reply(status, body);
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    r
}

fn state() -> Value {
    let at = Stamp::now(0);
    json!({"cmd": lz::global().view(&at), "swap": lz_swap::global().status(&at),
        "lost": crate::lost::global().status(&at, std::time::Instant::now())})
}

/// `GET /api/lostfound`: `{cmd: {whitelist, pin_set, locked, …}, swap: {known, stranger_alert,
/// lost_pending, travel_left_s, …}}`.
pub async fn get() -> Response {
    no_store(200, json!({"ok": true, "data": state()}))
}

/// `POST /api/lostfound/config` `{"whitelist": ["+86…", …]?, "pin": "…"?}`: either or both;
/// a missing or empty `pin` leaves the PIN as it is.
pub async fn config(body: Bytes) -> Response {
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let list: Option<Vec<String>> = v["whitelist"].as_array().map(|a| {
        a.iter()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect()
    });
    let pin = v["pin"].as_str().map(str::trim).filter(|p| !p.is_empty());
    match lz::global().set(list.as_deref(), pin) {
        Ok(()) => no_store(200, json!({"ok": true, "data": state()})),
        Err(code) => no_store(400, json!({"ok": false, "error": code, "code": code})),
    }
}

/// `POST /api/lostfound/accept`: the cards in the slots now are the owner's; a standing
/// stranger alert is dismissed (the page's 「这是我的卡」, the agent's accept tool).
pub async fn accept() -> Response {
    let rows = crate::cards::current().rows;
    let n = lz_swap::global().accept_current(&rows);
    crate::lz_run::note_accepted(n);
    no_store(200, json!({"ok": true, "data": state(), "accepted": n}))
}

/// `POST /api/lostfound/lost` `{"on": true|false, "by": "web"|"mcp"}`: lost mode on or off
/// (`by` is only a label for the event and the history; anything else is `web`). Off needs the
/// page's password or the agent's token, both checked in luyaz-web; the touch screen's route
/// is [`screen`] and only reads.
pub async fn lost(body: Bytes) -> Response {
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(on) = v["on"].as_bool() else {
        return no_store(
            400,
            json!({"ok": false, "error": "on must be true or false", "code": "invalid"}),
        );
    };
    let by = match v["by"].as_str() {
        Some("mcp") => "mcp",
        _ => "web",
    };
    if on && !lz::global().configured() {
        return no_store(
            409,
            json!({"ok": false, "error": "set the PIN and a number first", "code": "not_set_up"}),
        );
    }
    let changed = crate::lost::switch(on, by);
    no_store(200, json!({"ok": true, "data": state(), "changed": changed}))
}

/// `POST /api/lostfound/contact` `{"text": "…"}`: the owner's words for the lost screen
/// (empty clears them).
pub async fn contact(body: Bytes) -> Response {
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(text) = v["text"].as_str() else {
        return no_store(
            400,
            json!({"ok": false, "error": "text is required", "code": "invalid"}),
        );
    };
    match crate::lost::global().set_contact(text) {
        Ok(_) => no_store(200, json!({"ok": true, "data": state()})),
        Err(code) => no_store(400, json!({"ok": false, "error": code, "code": code})),
    }
}

/// `GET /api/lostfound/screen`: what the touch screen shows, `{on, contact, flash_left_s}`.
/// The touch screen reads only this; it has no way to switch lost mode off.
pub async fn screen() -> Response {
    no_store(
        200,
        json!({"ok": true, "data": crate::lost::global().screen(std::time::Instant::now())}),
    )
}

/// `POST /api/lostfound/travel` `{"on": true|false}`: cards inserted in the next 30 minutes
/// are accepted (a local card bought abroad).
pub async fn travel(body: Bytes) -> Response {
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(on) = v["on"].as_bool() else {
        return no_store(
            400,
            json!({"ok": false, "error": "on must be true or false", "code": "invalid"}),
        );
    };
    lz_swap::global().set_travel(on, &Stamp::now(0));
    no_store(200, json!({"ok": true, "data": state()}))
}
