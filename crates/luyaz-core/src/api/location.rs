//! Device location over HTTP (lost-found.md §4): `POST /api/locate` starts or joins a job and
//! answers at once, `GET /api/locate/last` is the job and the newest result, `/history` the
//! ring, `/key` the Google key (the logic is `crate::locate`). `POST /api/location/scan`, the
//! raw scan luyaz-web 1.67 asked for, stays while that page can still come back by rollback.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::Query;
use axum::http::header;
use axum::response::Response;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use crate::locate::{self, Fail, Outcome, Scan, Source, Stamp, Trigger};

static SCAN: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(1)));
const WIFI_WAIT: Duration = Duration::from_secs(30);
const CELL_WAIT: Duration = Duration::from_secs(8);

pub async fn scan() -> Response {
    let Ok(permit) = SCAN.clone().try_acquire_owned() else {
        return no_store(
            409,
            json!({
                "ok": false,
                "error": "已有定位扫描在进行",
                "error_en": "A location scan is already running"
            }),
        );
    };
    let scan = tokio::task::spawn_blocking(move || {
        // Keep the slot until iw finishes, including when the caller has timed out.
        let _permit = permit;
        luyaz_wifi::scan::location_access_points()
    });
    let (wifi, wifi_unavailable) = match tokio::time::timeout(WIFI_WAIT, scan).await {
        Ok(Ok(Ok(points))) => (points, false),
        _ => (vec![], true),
    };
    let wifi_sampled_at = unix_ms();
    let cell = match tokio::time::timeout(
        CELL_WAIT,
        crate::state::ubus("zte_nwinfo_api", "nwinfo_get_netinfo", json!({})),
    )
    .await
    {
        Ok(Ok(net)) => serving_cell(&net),
        _ => None,
    };
    no_store(200, json!({"ok": true, "data": {
        "wifi": wifi, "wifiUnavailable": wifi_unavailable, "wifiSampledAt": wifi_sampled_at,
        "cell": cell, "cellSampledAt": unix_ms()
    }}))
}

async fn stamp() -> Stamp {
    Stamp::now(super::utc_offset().await)
}

/// `POST /api/locate` `{"source": "web"|"mcp", "lang": "zh"|"en"}`: started / joined / reused /
/// rate_limited / no_key, at once; the result comes through `/api/locate/last`.
pub async fn locate_post(body: Bytes) -> Response {
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(source) = Source::parse(v["source"].as_str().unwrap_or("web")) else {
        return no_store(400, json!({"ok": false, "error": "unknown source"}));
    };
    let lang = if v["lang"] == "en" { "en" } else { "zh" };
    let at = stamp().await;
    let t = locate::DEVICE.trigger(source, Instant::now(), &at);
    if let Trigger::Started(id) = t {
        tokio::spawn(run(id, lang));
    }
    no_store(200, json!({"ok": true, "data": t.json()}))
}

/// One job, within [`locate::DEADLINE`]: scan, ask Google, record. The serving cell is read
/// first: in the mainland a CHILL that is not running is woken while Wi-Fi is scanned, so its
/// start-up does not come out of Google's time.
pub(crate) async fn run(id: u64, lang: &'static str) {
    let loc = locate::DEVICE.clone();
    let deadline = Instant::now() + locate::DEADLINE;
    let left = || deadline.saturating_duration_since(Instant::now());
    let cell = serving_cell_for_locate(left()).await;
    let mainland = cell.as_ref().and_then(|c| c["cellTowers"][0]["mobileCountryCode"].as_i64()) == Some(460);
    let key = loc.key();
    let waking = (key.is_some() && mainland && !loc.net.chill()).then(|| {
        let net = loc.net.clone();
        tokio::task::spawn_blocking(move || net.wake_chill(locate::WAKE_MAX))
    });
    let wifi = wifi_for_locate(left()).await;
    if let Some(w) = waking {
        let _ = tokio::time::timeout(left(), w).await;
    }
    let scan = Scan { wifi, cell };
    let outcome = match key {
        None => Outcome { result: Err(Fail::NoKey), sent: vec![] },
        Some(key) => {
            let (s, net) = (scan.clone(), loc.net.clone());
            let ask = tokio::task::spawn_blocking(move || {
                locate::lookup(&s, &key, &*net, deadline, lang)
            });
            let left = left() + Duration::from_secs(2);
            match tokio::time::timeout(left, ask).await {
                Ok(Ok(o)) => o,
                _ => Outcome { result: Err(Fail::Timeout), sent: vec![] },
            }
        }
    };
    // CHILL back to how the owner left it (nothing to undo when it was not woken)
    let net = loc.net.clone();
    let _ = tokio::task::spawn_blocking(move || net.release_chill()).await;
    let at = stamp().await;
    loc.finish(id, &scan, outcome, Instant::now(), &at);
}

/// Wi-Fi: ≤25 s, never a second `iw` while one still runs.
async fn wifi_for_locate(left: Duration) -> Option<Vec<Value>> {
    let permit = SCAN.clone().try_acquire_owned().ok()?;
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        luyaz_wifi::scan::location_access_points()
    });
    match tokio::time::timeout(left.min(locate::WIFI_MAX), job).await {
        Ok(Ok(Ok(points))) => Some(points),
        _ => None,
    }
}

/// The serving cell: ≤5 s.
async fn serving_cell_for_locate(left: Duration) -> Option<Value> {
    match tokio::time::timeout(
        left.min(locate::CELL_MAX),
        crate::state::ubus("zte_nwinfo_api", "nwinfo_get_netinfo", json!({})),
    )
    .await
    {
        Ok(Ok(net)) => serving_cell(&net),
        _ => None,
    }
}

/// `GET /api/locate/last` (`?full=1`: with what was sent and the serving cell on a failure).
pub async fn locate_last(Query(q): Query<HashMap<String, String>>) -> Response {
    let at = stamp().await;
    let full = q.get("full").is_some_and(|v| v == "1");
    let mut data = locate::DEVICE.last(Instant::now(), &at, full);
    // lost mode (§6): the page draws a track only while it runs, of that segment's points
    let lost = crate::lost::global();
    data["lost"] = json!({"on": lost.is_on(), "segment": lost.segment()});
    no_store(200, json!({"ok": true, "data": data}))
}

/// `GET /api/locate/history?limit=` (1–200, default 50), newest first.
pub async fn locate_history(Query(q): Query<HashMap<String, String>>) -> Response {
    let at = stamp().await;
    let limit = q
        .get("limit")
        .and_then(|l| l.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, locate::HISTORY_MAX);
    // `seg=N`: only the points of lost-mode segment N, oldest first (the track)
    if let Some(seg) = q.get("seg").and_then(|s| s.parse::<u64>().ok()) {
        return no_store(200, json!({"ok": true, "data": locate::DEVICE.track(seg, &at)}));
    }
    no_store(200, json!({"ok": true, "data": locate::DEVICE.history(limit, &at)}))
}

/// `GET /api/locate/key`: `{saved, hint, key}` (loopback only; luyaz-web passes it to the
/// signed-in page for the map, the agent API never).
pub async fn key_get() -> Response {
    no_store(200, json!({"ok": true, "data": locate::DEVICE.key_state()}))
}

/// `POST /api/locate/key` `{"key": "…"}`: kept only after Google accepts it, then read back;
/// `{"key": ""}` removes it.
pub async fn key_post(body: Bytes) -> Response {
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(key) = v["key"].as_str().map(str::trim) else {
        return no_store(400, json!({"ok": false, "error": "invalid key", "code": "invalid"}));
    };
    let loc = locate::DEVICE.clone();
    if key.is_empty() {
        return match loc.clear_key() {
            Ok(st) => no_store(200, json!({"ok": true, "data": st})),
            Err(e) => no_store(500, json!({"ok": false, "error": e, "code": "write"})),
        };
    }
    if !locate::valid_key(key) {
        return no_store(400, json!({"ok": false, "error": "invalid key", "code": "invalid"}));
    }
    let cell = match tokio::time::timeout(
        locate::CELL_MAX,
        crate::state::ubus("zte_nwinfo_api", "nwinfo_get_netinfo", json!({})),
    )
    .await
    {
        Ok(Ok(net)) => serving_cell(&net),
        _ => None,
    };
    let (k, net) = (key.to_string(), loc.net.clone());
    let checked = tokio::task::spawn_blocking(move || locate::check_key(&k, cell.as_ref(), &*net))
        .await
        .unwrap_or(Err(Fail::NoGoogle));
    if let Err(f) = checked {
        return no_store(
            422,
            json!({"ok": false, "error": f.zh(), "error_en": f.en(), "code": f.code()}),
        );
    }
    match loc.save_key(key) {
        Ok(st) => no_store(200, json!({"ok": true, "data": st})),
        Err(e) => no_store(500, json!({"ok": false, "error": e, "code": "write"})),
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn no_store(status: u16, body: Value) -> Response {
    let mut response = super::reply(status, body);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response
}

pub(crate) fn serving_cell(net: &Value) -> Option<Value> {
    use crate::project::snapshot::integer_or;
    let read = |key| integer_or(net, key, -1);
    let mcc = read("rmcc");
    let mnc = read("rmnc");
    if !(1..=999).contains(&mcc) || !(0..=999).contains(&mnc) || read("signalbar") <= 0 {
        return None;
    }
    // Only fields from the same modem read. Older UCI values can survive cell changes.
    // Google accepts LTE/NR without TAC, so we do not guess from an ambiguous lac_code.
    let (radio, key, limit, field) = match net["network_type"].as_str()? {
        "LTE" | "ENDC" | "NSA" => ("lte", "cellId", 1_i64 << 28, "cell_id"),
        "SA" | "NR" => ("nr", "newRadioCellId", 1_i64 << 36, "nr5g_cell_id"),
        _ => return None,
    };
    let id = read(field);
    (1..limit).contains(&id).then(|| json!({
        "radioType": radio,
        "cellTowers": [{(key): id, "mobileCountryCode": mcc, "mobileNetworkCode": mnc}]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nsa_uses_the_lte_anchor_and_preserves_mnc_zero() {
        let net = json!({"network_type":"ENDC", "rmcc":460, "rmnc":0, "signalbar":"4",
            "nr5g_cell_id":23994463360_i64, "cell_id":130441740, "lac_code":59556});
        assert_eq!(serving_cell(&net), Some(json!({"radioType":"lte","cellTowers":[
            {"cellId":130441740, "mobileCountryCode":460, "mobileNetworkCode":0}
        ]})));
    }

    #[test]
    fn sa_keeps_the_full_nr_cell_id_and_rejects_unavailable_ids() {
        let mut net = json!({"network_type":"SA", "rmcc":"310", "rmnc":"260",
            "signalbar":5, "nr5g_cell_id":23994463360_i64});
        assert_eq!(serving_cell(&net).unwrap()["cellTowers"][0]["newRadioCellId"], 23994463360_i64);
        for id in [0, 1_i64 << 36] {
            net["nr5g_cell_id"] = json!(id);
            assert!(serving_cell(&net).is_none());
        }
        net["nr5g_cell_id"] = json!(23994463360_i64);
        net["signalbar"] = json!(0);
        assert!(serving_cell(&net).is_none());
    }
}
