//! `/agent-api/location`, `/agent-api/location/history` (read) and `POST /agent-api/locate`
//! (lost-found.md §4, Eng Review R2/D7, R3/D8): where the device is, from the core's locator.
//!
//! - Replies are rebuilt from a field list: the address (Google's text, so `untrusted`), the
//!   map point (GCJ-02 in mainland China, as the map link uses), the GPS point, the accuracy,
//!   the method, who asked, the age, the time with its real offset (only when the device clock
//!   is trusted), a Google Maps link. Never what was sent (BSSIDs) and never the serving cell.
//! - `locate` needs an `act` token but not `agent.act-allow` (D7: the owner's agent asks over the
//!   tailnet while the device is away). It is not an `/agent-api/act` change: nothing on the
//!   device changes; the core's hourly allowance for MCP (5) and its one-minute reuse are the
//!   limit. It answers at once (`started` / `joined` / `reused` / `rate_limited` / `no_key`);
//!   the result comes from `/agent-api/location` about 30 s later.

use axum::extract::{Query, Request, State};
use axum::response::Response;
use serde_json::{Value, json};

use super::{Perm, admit_perm, core_down, iso, log, read, reply, unavailable};
use crate::pages::Shared;

/// Addresses are longer than the usual 64-character cut.
const ADDRESS_MAX: usize = 160;
const HISTORY_DEFAULT: usize = 10;
const HISTORY_MAX: usize = 50;

/// A Google Maps link for a point.
pub fn map_url(lat: f64, lng: f64) -> String {
    format!("https://www.google.com/maps/search/?api=1&query={lat:.6},{lng:.6}")
}

/// One result, from the field list.
pub fn shape_fix(f: &Value) -> Value {
    if !f.is_object() {
        return Value::Null;
    }
    let (rl, rg) = (f["road_lat"].as_f64(), f["road_lng"].as_f64());
    let time = (f["clock_trusted"] == true)
        .then(|| Some(iso(f["t"].as_i64()?, f["utc_offset"].as_i64()?)))
        .flatten();
    json!({
        "address": f["address"].as_str().map(|s| json!({"untrusted": s.chars().take(ADDRESS_MAX).collect::<String>()})),
        "address_level": f["address_level"],
        "lat": f["road_lat"],
        "lng": f["road_lng"],
        "gps_lat": f["lat"],
        "gps_lng": f["lng"],
        "gcj02": f["gcj"],
        "accuracy_m": f["accuracy_m"],
        "method": f["method"],
        "asked_by": f["source"],
        "age_s": f["age_s"],
        "time": time,
        "map_url": rl.zip(rg).map(|(a, b)| map_url(a, b)),
    })
}

/// The job, from the field list: its number, running or how it ended (English reason).
pub fn shape_job(j: &Value) -> Value {
    if !j.is_object() {
        return Value::Null;
    }
    json!({
        "id": j["id"],
        "state": j["state"],
        "outcome": j["outcome"],
        "reason": j["error_en"],
        "asked_by": j["source"],
        "elapsed_s": j["elapsed_s"],
    })
}

/// `/agent-api/location` from the core's `/api/locate/last`.
pub fn shape_last(d: &Value) -> Value {
    let fix = shape_fix(&d["fix"]);
    let job = shape_job(&d["job"]);
    // a failed last job: say the result shown is older than that try
    let stale = d["job"]["outcome"].as_str().is_some_and(|o| o != "ok")
        && d["job"]["id"].as_u64() != d["fix"]["job"].as_u64();
    json!({
        "location": fix,
        "last_job": job,
        "last_job_failed": stale,
        "key_set": d["key"]["saved"],
        "mcp_lookups_left": d["limits"]["mcp"]["left"],
        "mcp_retry_in_s": d["limits"]["mcp"]["retry_in_s"],
        "clock_trusted": d["clock"]["trusted"],
    })
}

pub(super) async fn last(State(app): State<Shared>, req: Request) -> Response {
    let name = match super::admit(&req) {
        Ok(n) => n,
        Err(r) => return r,
    };
    log(&name, "location");
    match read(&app, "/api/locate/last").await {
        Err(_) => core_down(),
        Ok(Err(c)) => unavailable("locate", c),
        Ok(Ok(d)) => reply(shape_last(&d)),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct HistoryQ {
    limit: Option<usize>,
}

pub(super) async fn history(
    State(app): State<Shared>,
    Query(q): Query<HistoryQ>,
    req: Request,
) -> Response {
    let name = match super::admit(&req) {
        Ok(n) => n,
        Err(r) => return r,
    };
    log(&name, "location/history");
    let limit = q.limit.unwrap_or(HISTORY_DEFAULT).clamp(1, HISTORY_MAX);
    match read(&app, &format!("/api/locate/history?limit={limit}")).await {
        Err(_) => core_down(),
        Ok(Err(c)) => unavailable("locate", c),
        Ok(Ok(d)) => reply(json!({
            "items": d["items"].as_array().map(|a| a.iter().map(shape_fix).collect::<Vec<_>>()).unwrap_or_default(),
            "total": d["total"],
        })),
    }
}

/// The core's trigger answer, from the field list, with what to do next.
pub fn shape_trigger(d: &Value) -> Value {
    let state = d["state"].as_str().unwrap_or("failed");
    let next = match state {
        "started" | "joined" => "call get_location in about 30 seconds",
        "reused" => "the last location is under a minute old: call get_location",
        "rate_limited" => "five lookups an hour from MCP are used: call get_location for the last one",
        "no_key" => "no Google API key on the device: the owner sets it on the admin web Device Location page",
        _ => "",
    };
    json!({
        "state": state,
        "job": d["job"],
        "age_s": d["age_s"],
        "retry_in_s": d["retry_in_s"],
        "next": next,
    })
}

pub(super) async fn locate(State(app): State<Shared>, req: Request) -> Response {
    let name = match admit_perm(&req) {
        Ok((n, Perm::Act)) => n,
        Ok((n, Perm::Read)) => {
            eprintln!("[agent-api] {n}: read-only token asked to locate");
            let mut r = reply(json!({"state": "refused", "reason": "read_only_token",
                "message": "this token can only read; locate_now needs an act token"}));
            *r.status_mut() = axum::http::StatusCode::FORBIDDEN;
            return r;
        }
        Err(r) => return r,
    };
    eprintln!("[agent-api] {name} POST locate");
    // rebuilt: the source is always mcp, nothing the caller sent goes on
    let sent = app
        .http
        .post(format!("{}/v2/api/locate", app.u60d_url))
        .json(&json!({"source": "mcp", "lang": "en"}))
        .send()
        .await;
    let Ok(r) = sent else {
        return core_down();
    };
    let code = r.status().as_u16();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&code) || v["ok"] == false {
        return unavailable("locate", code);
    }
    reply(shape_trigger(&v["data"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix() -> Value {
        json!({"job": 3, "t": 1_800_000_000_i64, "utc_offset": 28800, "clock_trusted": true,
            "source": "web", "method": "wifi", "lat": 39.90872, "lng": 116.39748,
            "road_lat": 51.477912, "road_lng": -0.001523, "gcj": true, "accuracy_m": 30.0,
            "address": "北京市东城区", "address_level": "street", "mcc": 460, "age_s": 120,
            "sent_summary": {"wifi": 7, "cell": {"radio": "lte", "mcc": 460, "mnc": 0, "cell": 130441740}}})
    }

    #[test]
    fn only_listed_fields_and_the_link_uses_the_map_point() {
        let v = shape_fix(&fix());
        let text = v.to_string();
        assert!(!text.contains("130441740") && !text.contains("sent_summary") && !text.contains("mcc"));
        assert_eq!(v["map_url"], "https://www.google.com/maps/search/?api=1&query=51.477912,-0.001523");
        assert_eq!(v["address"], json!({"untrusted": "北京市东城区"}));
        assert_eq!(v["time"], iso(1_800_000_000, 28800));
        assert_eq!((v["lat"].as_f64(), v["gps_lat"].as_f64()), (Some(51.477912), Some(39.90872)));
        let mut untrusted_clock = fix();
        untrusted_clock["clock_trusted"] = json!(false);
        assert_eq!(shape_fix(&untrusted_clock)["time"], Value::Null, "no time from an unset clock");
        assert_eq!(shape_fix(&Value::Null), Value::Null);
    }

    #[test]
    fn a_failed_job_never_passes_its_cell_or_what_was_sent() {
        let d = json!({
            "job": {"id": 4, "source": "mcp", "state": "done", "outcome": "quota", "error": "Google 配额用完",
                    "error_en": "Google quota used up", "elapsed_s": 3,
                    "sent": [{"wifiAccessPoints": [{"macAddress": "04:00:5e:00:53:01"}]}],
                    "cell": {"cellTowers": [{"cellId": 54321}]}},
            "fix": fix(), "key": {"saved": true},
            "limits": {"web": {"left": 5}, "mcp": {"left": 4, "retry_in_s": null}},
            "clock": {"trusted": true, "utc_offset": 28800}});
        let v = shape_last(&d);
        let text = v.to_string();
        assert!(!text.contains("00:5e:00:53") && !text.contains("54321"), "{text}");
        assert_eq!(v["last_job"]["reason"], "Google quota used up");
        assert_eq!(v["last_job_failed"], true, "the location shown is older than the failed try");
        assert_eq!(v["mcp_lookups_left"], 4);
    }

    #[test]
    fn trigger_answers_say_what_next() {
        let v = shape_trigger(&json!({"state": "started", "job": 9, "extra": "x"}));
        assert_eq!((v["state"].as_str(), v["job"].as_u64()), (Some("started"), Some(9)));
        assert!(v.get("extra").is_none());
        assert!(v["next"].as_str().unwrap().contains("30 seconds"));
        assert_eq!(shape_trigger(&json!({"state": "rate_limited", "retry_in_s": 120}))["retry_in_s"], 120);
    }
}
