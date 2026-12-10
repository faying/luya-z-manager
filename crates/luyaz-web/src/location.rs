//! Device Location (`/tools/location`, lost-found.md §4). The core locates (it scans, asks
//! Google, keeps the history and the key: u60d `locate.rs`); this page and its routes only pass
//! the signed-in owner's requests on. The key comes back to the page only to draw the map with
//! the Maps JavaScript API; it is device data, nothing in the source holds a key.

use askama::Template;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use crate::{
    agent::{self, Caller, Fail},
    pages::Shared,
};

const PATH: &str = "/tools/location";

#[derive(Template)]
#[template(path = "location.html")]
struct Page {
    shell: crate::shell::Shell,
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route(PATH, get(page))
        .route("/tools/location/locate", post(locate))
        .route("/tools/location/last", get(last))
        .route("/tools/location/history", get(history))
        .route("/tools/location/key", get(key_get).post(key_set))
}

async fn page(State(app): State<Shared>, req: Request) -> Response {
    let headers = req.headers();
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let shell = app.hub.read(|st| crate::shell::Shell::new(headers, PATH).live(st, &ctx, None));
    let html = Page { shell }.render().unwrap();
    crate::assets::maybe_gzip(
        headers,
        "text/html; charset=utf-8",
        html.into_bytes(),
        "no-store",
    )
}

fn no_store(status: StatusCode, body: Value) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

/// The core's answer, or the reason it gave (`code` passes through: the page words it). A core
/// without the route (older than device location) is `old_core`.
fn answer(r: Result<Value, Fail>, lang: crate::i18n::Lang) -> Response {
    match r {
        Ok(data) => no_store(StatusCode::OK, data),
        Err(Fail::SignedOut) => no_store(StatusCode::UNAUTHORIZED, json!({"error": "signed out"})),
        Err(Fail::Refused(404, ..)) => no_store(
            StatusCode::NOT_FOUND,
            json!({"code": "old_core", "error": Fail::Refused(404, String::new(), String::new()).text(lang)}),
        ),
        Err(err @ Fail::Refused(code, ..)) => no_store(
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
            json!({"error": err.text(lang)}),
        ),
        Err(err) => no_store(StatusCode::BAD_GATEWAY, json!({"error": err.text(lang)})),
    }
}

/// `POST /tools/location/locate`: start or join a job (the source is always `web`).
async fn locate(State(app): State<Shared>, req: Request) -> Response {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let caller = Caller::of(&app, &req);
    let lang = if ctx.lang == crate::i18n::Lang::En { "en" } else { "zh" };
    let body = json!({"source": "web", "lang": lang});
    answer(agent::post(&app, &caller, "/api/locate", &body).await, ctx.lang)
}

/// `GET /tools/location/last`: the job and the newest result, with what was sent.
async fn last(State(app): State<Shared>, req: Request) -> Response {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let caller = Caller::of(&app, &req);
    answer(agent::get(&app, &caller, "/api/locate/last?full=1").await, ctx.lang)
}

/// `GET /tools/location/history?limit=` (the page asks for at most 50).
async fn history(State(app): State<Shared>, req: Request) -> Response {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let caller = Caller::of(&app, &req);
    let limit = req
        .uri()
        .query()
        .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("limit=")))
        .and_then(|l| l.parse::<usize>().ok())
        .unwrap_or(5)
        .clamp(1, 50);
    // `seg=N`: the track of lost-mode segment N (the core keeps at most 200 points)
    let seg = req
        .uri()
        .query()
        .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("seg=")))
        .and_then(|s| s.parse::<u64>().ok());
    let path = match seg {
        Some(n) => format!("/api/locate/history?seg={n}"),
        None => format!("/api/locate/history?limit={limit}"),
    };
    answer(agent::get(&app, &caller, &path).await, ctx.lang)
}

/// `GET /tools/location/key`: `{saved, hint, key}` (behind the login like the page).
async fn key_get(State(app): State<Shared>, req: Request) -> Response {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let caller = Caller::of(&app, &req);
    answer(agent::get(&app, &caller, "/api/locate/key").await, ctx.lang)
}

/// `POST /tools/location/key` `{"key": "…"}`: the core keeps it once Google accepts it and
/// answers with what it read back; `{"key": ""}` removes it.
async fn key_set(State(app): State<Shared>, req: Request) -> Response {
    let ctx = crate::topbar::Ctx::of_request(&req, PATH);
    let caller = Caller::of(&app, &req);
    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 4096).await else {
        return no_store(StatusCode::BAD_REQUEST, json!({"error": "invalid key"}));
    };
    let key = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v["key"].as_str().map(|k| k.trim().to_string()));
    let Some(key) = key else {
        return no_store(StatusCode::BAD_REQUEST, json!({"error": "invalid key"}));
    };
    // the core's own refusal carries a `code` (invalid, key_rejected, no_google…): keep it
    match agent::post_raw(&app, &caller, "/api/locate/key", &json!({"key": key})).await {
        Ok((code, v)) if (200..300).contains(&code) && v["ok"] != false => {
            no_store(StatusCode::OK, v.get("data").cloned().unwrap_or(v))
        }
        Ok((code, v)) => no_store(
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
            json!({
                "code": v["code"],
                "error": if ctx.lang == crate::i18n::Lang::En { v["error_en"].as_str().or(v["error"].as_str()) } else { v["error"].as_str() },
            }),
        ),
        Err(e) => answer(Err(e), ctx.lang),
    }
}
