//! Device location on the device (lost-found.md §3–4, phase 1): the core scans, asks Google,
//! keeps the history, and every entry (admin web, MCP; later SMS, SIM swap, lost mode) reads
//! the same result.
//!
//! This file is the logic: one job at a time (a second caller joins it), a result under a minute
//! old is reused, each source has its own hourly allowance, one 55 s deadline split per step,
//! Google's answers classified, WGS-84 → GCJ-02 for mainland China, the history ring, and the
//! key. The time, the scan and the network come in from outside so all of it is testable; the
//! HTTP side and the job runner are in `api/location.rs`.
//!
//! What leaves the device: Wi-Fi BSSIDs + signal or the serving cell (never `considerIp`: through
//! CHILL that would locate the proxy node), and the coordinates for the address. The full list
//! of what was sent is kept only in memory for the job (the page's "details"); the history keeps
//! counts and the serving cell.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use luyaz_api::clock::BootTime;
use serde_json::{Value, json};

/// The core's state directory: the key and the history live here.
pub const DIR: &str = "/data/luyaz/core";
const KEY_NAME: &str = "location.key";
const HISTORY_NAME: &str = "locate-history.jsonl";
/// Where luyaz-web 1.67 kept the key. Read once (copied in) and left for an lweb rollback;
/// removing the key removes both.
pub const OLD_KEY_FILE: &str = "/data/luyaz/web-location.key";

pub const HISTORY_MAX: usize = 200;
/// One job, everything included (Eng Review R3/D4, OV4).
pub const DEADLINE: Duration = Duration::from_secs(55);
pub const WIFI_MAX: Duration = Duration::from_secs(25);
pub const CELL_MAX: Duration = Duration::from_secs(5);
/// One Google call at most (and never more than what is left).
const CALL_MAX: Duration = Duration::from_secs(10);
/// Less than this left after the location: no address lookup.
const ADDRESS_MIN_LEFT: Duration = Duration::from_secs(8);
/// A result younger than this is the answer; nothing is scanned or asked (§3).
pub const REUSE_S: u64 = 60;
/// New lookups per source per hour (web 5 + MCP 5, Eng Review R6/D10).
pub const PER_HOUR: usize = 5;
const HOUR: Duration = Duration::from_secs(3600);
/// Accuracy above this: the address only to the district (Design Review DR 6A).
pub const COARSE_M: f64 = 1000.0;

/// Who asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Web,
    Mcp,
    /// An `LZ WHERE` text (lz_run.rs): the command's own checks and reply cap bound it.
    Sms,
    /// A stranger's card (lz_swap.rs). Neither is ever parsed from a request.
    SimSwap,
    /// Lost mode's own timer (lost.rs): not counted against the web/MCP allowance.
    Lost,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Web => "web",
            Source::Mcp => "mcp",
            Source::Sms => "sms",
            Source::SimSwap => "sim_swap",
            Source::Lost => "lost",
        }
    }
    /// Web and MCP asks count against the hourly allowance; the device's own do not.
    pub fn counted(self) -> bool {
        matches!(self, Source::Web | Source::Mcp)
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "web" => Some(Source::Web),
            "mcp" => Some(Source::Mcp),
            _ => None,
        }
    }
}

/// Why a job ended without a location. The same words on every entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fail {
    NoKey,
    NoData,
    NotFound,
    KeyRejected,
    Quota,
    Unusable,
    NoGoogle,
    /// In the mainland Google is only reachable through CHILL, and CHILL could not be started.
    ChillOff,
    /// In the mainland, CHILL ran but nothing came back through it (its nodes are down).
    ChillNodes,
    Clock,
    Timeout,
}

impl Fail {
    pub fn code(self) -> &'static str {
        match self {
            Fail::NoKey => "no_key",
            Fail::NoData => "no_data",
            Fail::NotFound => "not_found",
            Fail::KeyRejected => "key_rejected",
            Fail::Quota => "quota",
            Fail::Unusable => "unusable",
            Fail::NoGoogle => "no_google",
            Fail::ChillOff => "chill_off",
            Fail::ChillNodes => "chill_nodes",
            Fail::Clock => "clock",
            Fail::Timeout => "timeout",
        }
    }
    pub fn zh(self) -> &'static str {
        match self {
            Fail::NoKey => "还没设 Google 密钥",
            Fail::NoData => "这里扫不到 Wi-Fi 也没有基站",
            Fail::NotFound => "查不到位置",
            Fail::KeyRejected => "Google 拒绝了密钥",
            Fail::Quota => "Google 配额用完",
            Fail::Unusable => "Google 没有返回可用的定位结果",
            Fail::NoGoogle => "连不到 Google",
            Fail::ChillOff => "在大陆要经 CHILL 才连得到 Google，但 CHILL 开不起来",
            Fail::ChillNodes => "CHILL 的节点都连不上，连不到 Google",
            Fail::Clock => "设备时间未校准",
            Fail::Timeout => "定位超时",
        }
    }
    pub fn en(self) -> &'static str {
        match self {
            Fail::NoKey => "No Google API key is set",
            Fail::NoData => "No Wi-Fi or serving cell to locate from here",
            Fail::NotFound => "Location not found",
            Fail::KeyRejected => "Google rejected the key",
            Fail::Quota => "Google quota used up",
            Fail::Unusable => "Google did not return a usable location",
            Fail::NoGoogle => "Could not reach Google",
            Fail::ChillOff => "In the mainland Google is only reachable through CHILL, and CHILL would not start",
            Fail::ChillNodes => "None of CHILL's nodes answer, so Google is out of reach",
            Fail::Clock => "The device clock is not set yet",
            Fail::Timeout => "Location timed out",
        }
    }
}

// ── time ────────────────────────────────────────────────────────────────────────────────────

/// One reading of the clocks: the wall clock (local time labelled UTC, CLAUDE.md), whether it can
/// be believed, its offset from real UTC, and the boot clock that ages a result honestly.
#[derive(Debug, Clone, PartialEq)]
pub struct Stamp {
    pub wall: i64,
    pub trusted: bool,
    pub utc_offset: i64,
    pub boot: Option<BootTime>,
}

impl Stamp {
    /// Now on the device (`utc_offset` from the caller: it is read from uci, async).
    pub fn now(utc_offset: i64) -> Self {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        Stamp {
            wall,
            trusted: crate::dsds_log::clock_ok(wall),
            utc_offset,
            boot: BootTime::read(),
        }
    }
}

/// Seconds since `fix` was taken. Same boot: the boot clock (true even when the wall clock is
/// not). Another boot: only when both wall clocks were trusted. Otherwise unknown, which every
/// caller treats as old.
pub fn age_s(fix: &Value, now: &Stamp) -> Option<u64> {
    if let (Some(b), Some(id), Some(secs)) = (
        now.boot.as_ref(),
        fix["boot_id"].as_str(),
        fix["boot_s"].as_u64(),
    ) && b.boot_id == id
    {
        return Some(b.seconds.saturating_sub(secs));
    }
    (now.trusted && fix["clock_trusted"] == true)
        .then(|| fix["t"].as_i64())
        .flatten()
        .map(|t| now.wall.saturating_sub(t).max(0) as u64)
}

// ── the network ─────────────────────────────────────────────────────────────────────────────

/// How a request leaves the device (R1/D6): through CHILL's mixed port while CHILL runs, then
/// bound to the cellular interface with the operator DNS; with CHILL off, plainly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Proxy,
    Bound,
    Direct,
}

/// No answer at all: the clock broke TLS, or the route is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetErr {
    Clock,
    Down,
}

/// An HTTP answer. A body that is not JSON is `Null`.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

/// One outbound HTTPS request. `body` None = GET. Errors carry no text (a URL can hold the key).
pub trait Net: Send + Sync {
    fn chill(&self) -> bool;
    /// Bring CHILL up for this job (idle-paused, switched off or paused by hand) and wait at
    /// most `budget` for its mixed port. true = it answers.
    fn wake_chill(&self, _budget: Duration) -> bool {
        false
    }
    /// The job is over: undo [`Net::wake_chill`] (CHILL back to how the owner left it).
    fn release_chill(&self) {}
    fn call(
        &self,
        route: Route,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Reply, NetErr>;
}

/// The routes of one job: the first that answers is kept for the rest of the job, so a dead
/// proxy costs its timeout once, not on every request.
struct Session<'a> {
    net: &'a dyn Net,
    routes: Vec<Route>,
    deadline: Instant,
    /// Serving cell in the mainland (MCC 460): Google only through CHILL.
    mainland: bool,
    woke: bool,
}

/// How long a job waits for a woken CHILL's mixed port.
pub const WAKE_MAX: Duration = Duration::from_secs(20);

impl<'a> Session<'a> {
    /// The routes for where the device is. Abroad: CHILL's proxy then the cellular interface
    /// when CHILL runs, else plainly. In the mainland only CHILL reaches Google, so CHILL is
    /// woken when it is not running (owner's call 12-05: in the mainland it must be on).
    fn new(net: &'a dyn Net, deadline: Instant, mainland: bool) -> Result<Self, Fail> {
        let mut woke = false;
        let routes = if mainland {
            if !net.chill() {
                let budget = WAKE_MAX.min(deadline.saturating_duration_since(Instant::now()));
                woke = true;
                if !net.wake_chill(budget) {
                    net.release_chill();
                    return Err(Fail::ChillOff);
                }
            }
            vec![Route::Proxy]
        } else if net.chill() {
            vec![Route::Proxy, Route::Bound]
        } else {
            vec![Route::Direct]
        };
        Ok(Session {
            net,
            routes,
            deadline,
            mainland,
            woke,
        })
    }

    fn left(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Only "no answer" moves on to the next route; an HTTP status is Google's answer and is
    /// never asked again another way (D6: at most two Geolocation calls per location).
    fn call(
        &mut self,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<Reply, Fail> {
        let mut clock = false;
        for route in self.routes.clone() {
            let left = self.left();
            if left.is_zero() {
                return Err(Fail::Timeout);
            }
            match self.net.call(route, url, headers, body, left.min(CALL_MAX)) {
                Ok(r) => {
                    self.routes = vec![route];
                    return Ok(r);
                }
                Err(NetErr::Clock) => clock = true,
                Err(NetErr::Down) => {}
            }
        }
        Err(if clock {
            Fail::Clock
        } else if self.left().is_zero() {
            Fail::Timeout
        } else if self.mainland {
            Fail::ChillNodes
        } else {
            Fail::NoGoogle
        })
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.woke {
            self.net.release_chill();
        }
    }
}

/// Google's endpoints; an environment override points a local test at a stand-in.
pub fn geolocate_url() -> String {
    std::env::var("LUYAZ_LOCATE_GEOLOCATE_URL")
        .unwrap_or_else(|_| "https://www.googleapis.com/geolocation/v1/geolocate".into())
}

pub fn geocode_url() -> String {
    std::env::var("LUYAZ_LOCATE_GEOCODE_URL")
        .unwrap_or_else(|_| "https://maps.googleapis.com/maps/api/geocode/json".into())
}

/// A Geolocation answer that is not a location (lost-found.md R4/D5): 429 or a quota reason is
/// the quota; 401/403 (and a 400 that names the key) is the key; anything else is unusable.
pub fn classify_error(r: &Reply) -> Fail {
    let err = &r.body["error"];
    let reasons: Vec<&str> = err["errors"]
        .as_array()
        .map(|a| a.iter().filter_map(|e| e["reason"].as_str()).collect())
        .unwrap_or_default();
    let detail_reasons = err["details"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| d["reason"].as_str())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let any = |names: &[&str]| {
        reasons
            .iter()
            .chain(detail_reasons.iter())
            .any(|r| names.contains(r))
    };
    if r.status == 429
        || err["status"] == "RESOURCE_EXHAUSTED"
        || any(&["dailyLimitExceeded", "rateLimitExceeded", "userRateLimitExceeded"])
    {
        Fail::Quota
    } else if r.status == 401
        || r.status == 403
        || (r.status == 400 && any(&["keyInvalid", "API_KEY_INVALID"]))
    {
        Fail::KeyRejected
    } else {
        Fail::Unusable
    }
}

/// `(lat, lng, accuracy)` from a 200, when every number is in range.
fn location_of(body: &Value) -> Option<(f64, f64, f64)> {
    let lat = body["location"]["lat"].as_f64()?;
    let lng = body["location"]["lng"].as_f64()?;
    let acc = body["accuracy"].as_f64()?;
    (lat.is_finite()
        && lat.abs() <= 90.0
        && lng.is_finite()
        && lng.abs() <= 180.0
        && acc.is_finite()
        && acc >= 0.0)
        .then_some((lat, lng, acc))
}

// ── mainland China ──────────────────────────────────────────────────────────────────────────

/// Mainland maps (Google's road map there too) are GCJ-02; Google's answer is WGS-84. Only the
/// serving cell's MCC 460 says "mainland": Hong Kong (454), Macau (455) and Taiwan (466) are
/// WGS-84. The box only guards against a wrong MCC.
pub fn in_mainland(mcc: Option<i64>, lat: f64, lng: f64) -> bool {
    mcc == Some(460) && lat > 17.5 && lat < 54.0 && lng > 73.0 && lng < 135.5
}

/// The published WGS-84 → GCJ-02 formula (Krasovsky ellipsoid), ~1–2 m from the official one.
pub fn to_gcj(lat: f64, lng: f64) -> (f64, f64) {
    use std::f64::consts::PI;
    let a = 6378245.0;
    let ee = 0.006_693_421_622_965_943;
    let x = lng - 105.0;
    let y = lat - 35.0;
    let mut d_lat =
        -100.0 + 2.0 * x + 3.0 * y + 0.2 * y * y + 0.1 * x * y + 0.2 * x.abs().sqrt();
    d_lat += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    d_lat += (20.0 * (y * PI).sin() + 40.0 * (y / 3.0 * PI).sin()) * 2.0 / 3.0;
    d_lat += (160.0 * (y / 12.0 * PI).sin() + 320.0 * (y * PI / 30.0).sin()) * 2.0 / 3.0;
    let mut d_lng = 300.0 + x + 2.0 * y + 0.1 * x * x + 0.1 * x * y + 0.1 * x.abs().sqrt();
    d_lng += (20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0 / 3.0;
    d_lng += (20.0 * (x * PI).sin() + 40.0 * (x / 3.0 * PI).sin()) * 2.0 / 3.0;
    d_lng += (150.0 * (x / 12.0 * PI).sin() + 300.0 * (x / 30.0 * PI).sin()) * 2.0 / 3.0;
    let rad_lat = lat / 180.0 * PI;
    let magic = 1.0 - ee * rad_lat.sin() * rad_lat.sin();
    let sqrt_magic = magic.sqrt();
    d_lat = (d_lat * 180.0) / ((a * (1.0 - ee)) / (magic * sqrt_magic) * PI);
    d_lng = (d_lng * 180.0) / (a / sqrt_magic * rad_lat.cos() * PI);
    (lat + d_lat, lng + d_lng)
}

// ── one lookup ──────────────────────────────────────────────────────────────────────────────

/// What the scan found: the Wi-Fi list (None = scanning unavailable) and the serving cell in
/// Google's shape (`api/location.rs` `serving_cell`).
#[derive(Debug, Clone, Default)]
pub struct Scan {
    pub wifi: Option<Vec<Value>>,
    pub cell: Option<Value>,
}

impl Scan {
    fn mcc(&self) -> Option<i64> {
        self.cell.as_ref()?["cellTowers"][0]["mobileCountryCode"].as_i64()
    }
    fn mainland(&self) -> bool {
        self.mcc() == Some(460)
    }
}

/// A location before it is stamped and stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub method: &'static str,
    pub lat: f64,
    pub lng: f64,
    pub accuracy: f64,
    /// GCJ-02 when `gcj`, else the same point: what the road map, the link and the address use.
    pub road: (f64, f64),
    pub gcj: bool,
    pub address: Option<String>,
    /// "street" or, when the accuracy is over [`COARSE_M`], "area".
    pub address_level: &'static str,
}

/// The result of [`lookup`]: the location or why not, and every request body sent to Google.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub result: Result<Found, Fail>,
    pub sent: Vec<Value>,
}

/// Ask Google for `scan` with `key` (Wi-Fi with two or more hotspots first, the serving cell
/// when Wi-Fi is not found or there is none), then the address when time is left.
pub fn lookup(scan: &Scan, key: &str, net: &dyn Net, deadline: Instant, lang: &str) -> Outcome {
    let mut sent = Vec::new();
    let wifi = scan.wifi.as_ref().filter(|w| w.len() >= 2);
    let mut step = match (wifi, &scan.cell) {
        (Some(_), _) => "wifi",
        (None, Some(_)) => "cell",
        (None, None) => {
            return Outcome {
                result: Err(Fail::NoData),
                sent,
            };
        }
    };
    let mut session = match Session::new(net, deadline, scan.mainland()) {
        Ok(s) => s,
        Err(f) => return Outcome { result: Err(f), sent },
    };
    let url = geolocate_url();
    let headers = [("Content-Type", "application/json"), ("X-Goog-Api-Key", key)];
    loop {
        let mut payload = if step == "wifi" {
            json!({"wifiAccessPoints": wifi.cloned().unwrap_or_default()})
        } else {
            scan.cell.clone().unwrap_or_else(|| json!({}))
        };
        payload["considerIp"] = json!(false);
        sent.push(payload.clone());
        let body = serde_json::to_vec(&payload).unwrap_or_default();
        let reply = match session.call(&url, &headers, Some(&body)) {
            Ok(r) => r,
            Err(f) => return Outcome { result: Err(f), sent },
        };
        if reply.status == 404 {
            if step == "wifi" && scan.cell.is_some() {
                step = "cell";
                continue;
            }
            return Outcome {
                result: Err(Fail::NotFound),
                sent,
            };
        }
        if reply.status != 200 {
            return Outcome {
                result: Err(classify_error(&reply)),
                sent,
            };
        }
        let Some((lat, lng, accuracy)) = location_of(&reply.body) else {
            return Outcome {
                result: Err(Fail::Unusable),
                sent,
            };
        };
        let gcj = in_mainland(scan.mcc(), lat, lng);
        let road = if gcj { to_gcj(lat, lng) } else { (lat, lng) };
        let coarse = accuracy > COARSE_M;
        let address = (session.left() >= ADDRESS_MIN_LEFT)
            .then(|| address(&mut session, key, road, coarse, lang))
            .flatten();
        return Outcome {
            result: Ok(Found {
                method: if step == "wifi" { "wifi" } else { "cell" },
                lat,
                lng,
                accuracy,
                road,
                gcj,
                address,
                address_level: if coarse { "area" } else { "street" },
            }),
            sent,
        };
    }
}

/// The address at `road` (GCJ-02 in the mainland, as the page's map asked before). Coarse: only
/// the district or town. No address (Geocoding not enabled for the key, quota, nothing there) is
/// not a failure.
fn address(
    session: &mut Session,
    key: &str,
    road: (f64, f64),
    coarse: bool,
    lang: &str,
) -> Option<String> {
    let language = if lang == "en" { "en" } else { "zh-CN" };
    let mut url = format!(
        "{}?latlng={:.6},{:.6}&language={language}&key={key}",
        geocode_url(),
        road.0,
        road.1
    );
    if coarse {
        url.push_str("&result_type=sublocality|locality|administrative_area_level_3|administrative_area_level_2");
    }
    let r = session.call(&url, &[], None).ok()?;
    if r.status != 200 || r.body["status"] != "OK" {
        return None;
    }
    let raw = r.body["results"][0]["formatted_address"].as_str()?;
    let tidy = tidy_address(raw);
    (!tidy.is_empty()).then_some(tidy)
}

/// "中国上海市徐汇区漕溪北路88号 邮政编码: 200030" → "上海市徐汇区漕溪北路88号".
pub fn tidy_address(raw: &str) -> String {
    let s = raw.trim();
    let s = s.split(" 邮政编码").next().unwrap_or(s);
    let s = s.strip_prefix("中国").unwrap_or(s);
    s.trim().to_string()
}

/// One history entry for a found location.
pub fn entry(found: &Found, scan: &Scan, source: Source, job: u64, at: &Stamp) -> Value {
    let wifi_sent = found.method == "wifi";
    let cell = scan.cell.as_ref().map(|c| {
        let t = &c["cellTowers"][0];
        json!({
            "radio": c["radioType"],
            "mcc": t["mobileCountryCode"],
            "mnc": t["mobileNetworkCode"],
            "cell": t.get("cellId").or(t.get("newRadioCellId")).cloned().unwrap_or(Value::Null),
        })
    });
    let round = |v: f64| (v * 1e6).round() / 1e6;
    json!({
        "job": job,
        "t": at.wall,
        "utc_offset": at.utc_offset,
        "clock_trusted": at.trusted,
        "boot_id": at.boot.as_ref().map(|b| b.boot_id.clone()),
        "boot_s": at.boot.as_ref().map(|b| b.seconds),
        "source": source.as_str(),
        "method": found.method,
        "lat": round(found.lat),
        "lng": round(found.lng),
        "accuracy_m": (found.accuracy * 10.0).round() / 10.0,
        "gcj": found.gcj,
        "road_lat": round(found.road.0),
        "road_lng": round(found.road.1),
        "address": found.address,
        "address_level": found.address_level,
        "mcc": scan.mcc(),
        "sent_summary": {
            "wifi": if wifi_sent { scan.wifi.as_ref().map_or(0, |w| w.len()) } else { 0 },
            "cell": cell,
        },
    })
}

// ── the key ─────────────────────────────────────────────────────────────────────────────────

/// A Google API key: letters, digits, `-` and `_`, 20–200 long (today's keys are 39).
pub fn valid_key(k: &str) -> bool {
    (20..=200).contains(&k.len())
        && k.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn read_key_file(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let k = s.trim();
    valid_key(k).then(|| k.to_string())
}

/// Does Google take `key`? One Geolocation call (the serving cell, or nothing to locate), outside
/// the job and the hourly allowance. A location or "not found" = accepted.
pub fn check_key(key: &str, cell: Option<&Value>, net: &dyn Net) -> Result<(), Fail> {
    let mainland = cell.and_then(|c| c["cellTowers"][0]["mobileCountryCode"].as_i64()) == Some(460);
    // a woken CHILL gets its own time on top (lweb waits 60 s for this one)
    let wait = Duration::from_secs(18) + if mainland { WAKE_MAX } else { Duration::ZERO };
    let mut session = Session::new(net, Instant::now() + wait, mainland)?;
    let mut payload = cell.cloned().unwrap_or_else(|| json!({}));
    payload["considerIp"] = json!(false);
    let body = serde_json::to_vec(&payload).unwrap_or_default();
    let headers = [("Content-Type", "application/json"), ("X-Goog-Api-Key", key)];
    let r = session.call(&geolocate_url(), &headers, Some(&body))?;
    match r.status {
        200 | 404 => Ok(()),
        _ => match classify_error(&r) {
            // a used-up quota still means Google knows the key
            Fail::Quota => Ok(()),
            Fail::KeyRejected => Err(Fail::KeyRejected),
            _ => Err(Fail::Unusable),
        },
    }
}

// ── the state ───────────────────────────────────────────────────────────────────────────────

/// The job running now or the last one.
#[derive(Debug, Clone)]
struct Job {
    id: u64,
    source: Source,
    started: Instant,
    ended: Option<Instant>,
    /// None while running; Ok = a new history entry.
    result: Option<Result<(), Fail>>,
    sent: Vec<Value>,
    /// The serving cell on a failure (raw, for the page; never for the agent API).
    cell: Option<Value>,
}

struct Inner {
    seq: u64,
    job: Option<Job>,
    /// Oldest first.
    history: VecDeque<Value>,
    loaded: bool,
    asked: HashMap<Source, VecDeque<Instant>>,
    /// The lost-mode segment now running (lost.rs); entries made meanwhile carry it as `seg`.
    seg: Option<u64>,
}

/// The device's one locator.
pub struct Locator {
    dir: PathBuf,
    old_key: Option<PathBuf>,
    inner: Mutex<Inner>,
    pub net: Arc<dyn Net>,
}

/// What [`Locator::trigger`] did.
#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    /// A new job: the caller runs it.
    Started(u64),
    Joined(u64),
    /// The last result is under a minute old.
    Reused { job: u64, age_s: u64 },
    /// This source's hourly allowance is used; the next one frees up in `retry_in_s`.
    RateLimited { retry_in_s: u64 },
    NoKey,
}

impl Trigger {
    pub fn json(&self) -> Value {
        match self {
            Trigger::Started(j) => json!({"state": "started", "job": j}),
            Trigger::Joined(j) => json!({"state": "joined", "job": j}),
            Trigger::Reused { job, age_s } => {
                json!({"state": "reused", "job": job, "age_s": age_s})
            }
            Trigger::RateLimited { retry_in_s } => {
                json!({"state": "rate_limited", "retry_in_s": retry_in_s})
            }
            Trigger::NoKey => json!({"state": "no_key"}),
        }
    }
}

impl Locator {
    pub fn new(dir: PathBuf, old_key: Option<PathBuf>, net: Arc<dyn Net>) -> Self {
        Locator {
            dir,
            old_key,
            inner: Mutex::new(Inner {
                seq: 0,
                job: None,
                history: VecDeque::new(),
                loaded: false,
                asked: HashMap::new(),
                seg: None,
            }),
            net,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !g.loaded {
            g.loaded = true;
            g.history = load_history(&self.dir.join(HISTORY_NAME));
            g.seq = g
                .history
                .iter()
                .filter_map(|e| e["job"].as_u64())
                .max()
                .unwrap_or(0);
        }
        g
    }

    // key

    pub fn key_path(&self) -> PathBuf {
        self.dir.join(KEY_NAME)
    }

    /// The key: the core's file, else (once) luyaz-web 1.67's, copied in.
    pub fn key(&self) -> Option<String> {
        if let Some(k) = read_key_file(&self.key_path()) {
            return Some(k);
        }
        let k = read_key_file(self.old_key.as_deref()?)?;
        let _ = luyaz_persist::write_private(
            &self.key_path(),
            format!("{k}\n").as_bytes(),
            luyaz_persist::Tier::Durable,
        );
        Some(k)
    }

    /// `{saved, hint, key}`: the key itself goes only to the signed-in page (to draw the map).
    pub fn key_state(&self) -> Value {
        let key = self.key();
        json!({
            "saved": key.is_some(),
            "hint": key.as_deref().map(|k| k[k.len() - 4..].to_string()),
            "key": key,
        })
    }

    /// Keep `key` (already accepted by Google) and read it back.
    pub fn save_key(&self, key: &str) -> Result<Value, &'static str> {
        if !valid_key(key) {
            return Err("invalid key");
        }
        luyaz_persist::write_private(
            &self.key_path(),
            format!("{key}\n").as_bytes(),
            luyaz_persist::Tier::Durable,
        )
        .map_err(|_| "could not write")?;
        let st = self.key_state();
        if st["key"] == key {
            Ok(st)
        } else {
            Err("could not write")
        }
    }

    /// Remove the key, luyaz-web 1.67's copy too.
    pub fn clear_key(&self) -> Result<Value, &'static str> {
        for p in std::iter::once(self.key_path()).chain(self.old_key.clone()) {
            match std::fs::remove_file(&p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err("could not remove"),
                _ => {}
            }
        }
        Ok(self.key_state())
    }

    /// Lost mode began (`Some(segment)`) or ended (`None`): what the entries made from now on
    /// are tagged with, so the page can draw only the points of one stretch of lost mode.
    pub fn set_segment(&self, seg: Option<u64>) {
        self.lock().seg = seg;
    }

    // jobs

    /// Start a job for `source`, join the running one, reuse a fresh result, or say why not.
    pub fn trigger(&self, source: Source, now: Instant, at: &Stamp) -> Trigger {
        if self.key().is_none() {
            return Trigger::NoKey;
        }
        let mut g = self.lock();
        if let Some(j) = g.job.as_ref().filter(|j| j.result.is_none()) {
            return Trigger::Joined(j.id);
        }
        if let Some(last) = g.history.back()
            && let Some(age) = age_s(last, at).filter(|a| *a < REUSE_S)
        {
            return Trigger::Reused {
                job: last["job"].as_u64().unwrap_or(0),
                age_s: age,
            };
        }
        if source.counted() {
            let asked = g.asked.entry(source).or_default();
            while asked.front().is_some_and(|t| now.saturating_duration_since(*t) >= HOUR) {
                asked.pop_front();
            }
            if asked.len() >= PER_HOUR {
                let oldest = *asked.front().expect("non-empty");
                let wait = HOUR.saturating_sub(now.saturating_duration_since(oldest));
                return Trigger::RateLimited {
                    retry_in_s: wait.as_secs().max(1),
                };
            }
            asked.push_back(now);
        }
        g.seq += 1;
        let id = g.seq;
        g.job = Some(Job {
            id,
            source,
            started: now,
            ended: None,
            result: None,
            sent: vec![],
            cell: None,
        });
        Trigger::Started(id)
    }

    /// Lookups left for `source` this hour, and when the next frees up when none are.
    pub fn allowance(&self, source: Source, now: Instant) -> Value {
        let g = self.lock();
        let recent: Vec<Instant> = g
            .asked
            .get(&source)
            .map(|q| {
                q.iter()
                    .copied()
                    .filter(|t| now.saturating_duration_since(*t) < HOUR)
                    .collect()
            })
            .unwrap_or_default();
        let left = PER_HOUR.saturating_sub(recent.len());
        let retry = (left == 0).then(|| {
            HOUR.saturating_sub(now.saturating_duration_since(recent[0]))
                .as_secs()
                .max(1)
        });
        json!({"left": left, "retry_in_s": retry})
    }

    /// Record how job `id` ended. A location goes into the history (and to disk).
    pub fn finish(&self, id: u64, scan: &Scan, outcome: Outcome, now: Instant, at: &Stamp) {
        let mut g = self.lock();
        let Some(job) = g.job.as_mut().filter(|j| j.id == id) else {
            return;
        };
        job.ended = Some(now);
        job.sent = outcome.sent;
        let source = job.source;
        match outcome.result {
            Ok(found) => {
                job.result = Some(Ok(()));
                job.cell = None;
                let mut e = entry(&found, scan, source, id, at);
                if let Some(seg) = g.seg {
                    e["seg"] = json!(seg);
                }
                g.history.push_back(e);
                while g.history.len() > HISTORY_MAX {
                    g.history.pop_front();
                }
                let text: String = g
                    .history
                    .iter()
                    .map(|e| format!("{e}\n"))
                    .collect();
                // owner-only: where the device has been (ext-1211 P1)
                if let Err(e) = luyaz_persist::write_private(
                    &self.dir.join(HISTORY_NAME),
                    text.as_bytes(),
                    luyaz_persist::Tier::Durable,
                ) {
                    eprintln!("[locate] history not written: {e}");
                }
            }
            Err(f) => {
                job.result = Some(Err(f));
                job.cell = scan.cell.clone();
            }
        }
    }

    /// `GET /api/locate/last`: the job (running or how it ended) and the newest result, apart
    /// (OV5: a failed job must not look like the old result is new). `full`: with what was
    /// sent and the serving cell (the signed-in page only).
    pub fn last(&self, now: Instant, at: &Stamp, full: bool) -> Value {
        let g = self.lock();
        let job = g.job.as_ref().map(|j| {
            let (state, outcome) = match j.result {
                None => ("running", Value::Null),
                Some(Ok(())) => ("done", json!("ok")),
                Some(Err(f)) => ("done", json!(f.code())),
            };
            let fail = j.result.and_then(|r| r.err());
            let mut v = json!({
                "id": j.id,
                "source": j.source.as_str(),
                "state": state,
                "outcome": outcome,
                "error": fail.map(Fail::zh),
                "error_en": fail.map(Fail::en),
                "elapsed_s": j.ended.unwrap_or(now).saturating_duration_since(j.started).as_secs(),
                "ended_ago_s": j.ended.map(|e| now.saturating_duration_since(e).as_secs()),
            });
            if full {
                v["sent"] = json!(j.sent);
                v["cell"] = j.cell.clone().unwrap_or(Value::Null);
            }
            v
        });
        let fix = g.history.back().map(|e| with_age(e, at));
        drop(g);
        json!({
            "job": job,
            "fix": fix,
            "key": {"saved": self.key().is_some()},
            "limits": {
                "web": self.allowance(Source::Web, now),
                "mcp": self.allowance(Source::Mcp, now),
            },
            "clock": {"trusted": at.trusted, "utc_offset": at.utc_offset},
        })
    }

    /// The points of lost-mode segment `seg`, oldest first, with ages (the page's track).
    pub fn track(&self, seg: u64, at: &Stamp) -> Value {
        let g = self.lock();
        let items: Vec<Value> = g
            .history
            .iter()
            .filter(|e| e["seg"].as_u64() == Some(seg))
            .map(|e| with_age(e, at))
            .collect();
        json!({"items": items, "total": g.history.len(), "seg": seg})
    }

    /// Newest first, at most `limit`, with ages; and how many are kept.
    pub fn history(&self, limit: usize, at: &Stamp) -> Value {
        let g = self.lock();
        let items: Vec<Value> = g
            .history
            .iter()
            .rev()
            .take(limit)
            .map(|e| with_age(e, at))
            .collect();
        json!({"items": items, "total": g.history.len()})
    }
}

fn with_age(e: &Value, at: &Stamp) -> Value {
    let mut v = e.clone();
    v["age_s"] = json!(age_s(e, at));
    if let Some(o) = v.as_object_mut() {
        o.remove("boot_id");
        o.remove("boot_s");
    }
    v
}

fn load_history(path: &Path) -> VecDeque<Value> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut h: VecDeque<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["lat"].is_f64() && v["lng"].is_f64())
        .collect();
    while h.len() > HISTORY_MAX {
        h.pop_front();
    }
    h
}

// ── the device's network ────────────────────────────────────────────────────────────────────

/// The real routes: ureq (through CHILL's mixed port, or plainly) and `o2::https_bound`.
#[derive(Default)]
pub struct DeviceNet {
    /// This job wrote CHILL's wake lease.
    woke: std::sync::atomic::AtomicBool,
    /// This job started CHILL's service (it was switched off).
    started: std::sync::atomic::AtomicBool,
}

const CHILL_DIR: &str = "/data/chill";

impl Net for DeviceNet {
    fn chill(&self) -> bool {
        crate::engines::chill_ai_gate::chill_running()
    }

    /// The wake lease ([`crate::engines::chill_idle::WAKE`]) makes chill.sh run mihomo whether it
    /// was idle-paused, paused or switched off (not when it gave up); the service is started
    /// when it was stopped. Waits for the mixed port.
    fn wake_chill(&self, budget: Duration) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        let began = Instant::now();
        let dir = PathBuf::from(crate::state::host_path(CHILL_DIR));
        if !dir.join("chill.sh").exists() || dir.join("gaveup").exists() {
            eprintln!("[locate] CHILL not installed or given up: not woken");
            return false;
        }
        if !crate::engines::chill_idle::write_wake() {
            return false;
        }
        self.woke.store(true, SeqCst);
        let state = std::fs::read_to_string(crate::state::host_path(luyaz_api::chill::CHILL_STATE))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok());
        let stopped = state.as_ref().is_none_or(|v| v["state"] == "stopped" || v["state"] == "unknown");
        if stopped && !self.started.load(SeqCst) {
            let ok = std::process::Command::new("/etc/init.d/chill")
                .arg("start")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            self.started.store(ok, SeqCst);
            eprintln!("[locate] CHILL was off: service start {}", if ok { "ok" } else { "failed" });
        }
        let port = std::net::SocketAddr::from(([127, 0, 0, 1], crate::engines::chill_ai_gate::MIXED_PORT));
        while began.elapsed() < budget {
            if std::net::TcpStream::connect_timeout(&port, Duration::from_secs(1)).is_ok() {
                eprintln!("[locate] CHILL woken in {} ms", began.elapsed().as_millis());
                return true;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        eprintln!("[locate] CHILL did not come up in {} s", budget.as_secs());
        false
    }

    fn release_chill(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        if self.woke.swap(false, SeqCst) {
            crate::engines::chill_idle::remove_wake();
        }
        // switched off before: off again, unless the owner switched it on meanwhile
        let dir = PathBuf::from(crate::state::host_path(CHILL_DIR));
        if self.started.swap(false, SeqCst) && dir.join("disabled").exists() {
            let ok = std::process::Command::new(dir.join("chill.sh"))
                .arg("stop")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            eprintln!("[locate] CHILL switched off again: {}", if ok { "ok" } else { "failed" });
        }
    }

    fn call(
        &self,
        route: Route,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Reply, NetErr> {
        match route {
            Route::Bound => bound_call(url, headers, body, timeout),
            Route::Proxy | Route::Direct => {
                let proxy = (route == Route::Proxy)
                    .then(|| {
                        ureq::Proxy::new(&format!(
                            "http://127.0.0.1:{}",
                            crate::engines::chill_ai_gate::MIXED_PORT
                        ))
                        .ok()
                    })
                    .flatten();
                if route == Route::Proxy && proxy.is_none() {
                    return Err(NetErr::Down);
                }
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .timeout_global(Some(timeout))
                    .http_status_as_error(false)
                    .ip_family(ureq::config::IpFamily::Ipv4Only)
                    .proxy(proxy)
                    .build()
                    .into();
                let res = match body {
                    Some(b) => {
                        let mut req = agent.post(url);
                        for (k, v) in headers {
                            req = req.header(*k, *v);
                        }
                        req.send(b)
                    }
                    None => {
                        let mut req = agent.get(url);
                        for (k, v) in headers {
                            req = req.header(*k, *v);
                        }
                        req.call()
                    }
                };
                let mut resp = res.map_err(|e| {
                    eprintln!("[locate] {route:?}: {}", redact(&e.to_string()));
                    ureq_err(&e)
                })?;
                let status = resp.status().as_u16();
                let bytes = resp
                    .body_mut()
                    .with_config()
                    .limit(256 * 1024)
                    .read_to_vec()
                    .map_err(|e| ureq_err(&e))?;
                Ok(Reply {
                    status,
                    body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                })
            }
        }
    }
}

/// An error text with any `key=` value cut out (the geocoding URL carries the key).
fn redact(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("key=") {
        out.push_str(&rest[..i + 4]);
        out.push_str("***");
        rest = &rest[i + 4..];
        rest = &rest[rest.find(|c: char| c == '&' || c.is_whitespace() || c == '"').unwrap_or(rest.len())..];
    }
    out.push_str(rest);
    out
}

/// `<core> locate-probe`: one Geolocation call (nothing to locate, `considerIp` off) over each
/// route with the kept key; prints the HTTP status or why there was none. For checking the
/// device's paths to Google (lost-found.md L7); spends at most three calls.
pub fn probe() -> i32 {
    let Some(key) = DEVICE.key() else {
        println!("no key");
        return 1;
    };
    let net = DeviceNet::default();
    println!("chill running: {}", net.chill());
    for route in [Route::Proxy, Route::Bound, Route::Direct] {
        let t = Instant::now();
        let r = net.call(
            route,
            &geolocate_url(),
            &[("Content-Type", "application/json"), ("X-Goog-Api-Key", &key)],
            Some(br#"{"considerIp":false}"#),
            CALL_MAX,
        );
        let what = match r {
            Ok(r) => format!("HTTP {}", r.status),
            Err(e) => format!("{e:?}"),
        };
        println!("{route:?}: {what} in {} ms", t.elapsed().as_millis());
    }
    0
}

fn ureq_err(e: &ureq::Error) -> NetErr {
    let rustls = match e {
        ureq::Error::Rustls(r) => Some(r),
        ureq::Error::Io(io) => io.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()),
        _ => None,
    };
    if rustls.is_some_and(crate::o2::cert_dates) {
        NetErr::Clock
    } else {
        NetErr::Down
    }
}

/// One request over the cellular interface (HTTP/1.0, so the reply is never chunked).
fn bound_call(
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<Reply, NetErr> {
    let rest = url.strip_prefix("https://").ok_or(NetErr::Down)?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    // a request line takes no bare `|` (Geocoding's result_type list)
    let path = path.replace('|', "%7C");
    let mut req = format!(
        "{} {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: luyaz-core\r\nAccept: application/json\r\nConnection: close\r\n",
        if body.is_some() { "POST" } else { "GET" }
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    let mut bytes = req.into_bytes();
    if let Some(b) = body {
        bytes.extend_from_slice(b);
    }
    let raw = crate::o2::https_bound(crate::ops::reconnect::IFACE, host, &bytes, timeout)
        .inspect_err(|f| eprintln!("[locate] Bound: {f:?}"))
        .map_err(|f| match f {
            crate::o2::BoundFail::Clock => NetErr::Clock,
            crate::o2::BoundFail::Down => NetErr::Down,
        })?;
    parse_http(&raw).ok_or(NetErr::Down)
}

/// Status and JSON body of a whole HTTP/1.x reply (Content-Length, chunked, or to the end).
pub fn parse_http(raw: &[u8]) -> Option<Reply> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..split]).ok()?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()?
        .strip_prefix("HTTP/1.")?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    let mut chunked = false;
    let mut length = None;
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k.eq_ignore_ascii_case("transfer-encoding") && v.eq_ignore_ascii_case("chunked") {
            chunked = true;
        } else if k.eq_ignore_ascii_case("content-length") {
            length = v.parse::<usize>().ok();
        }
    }
    let rest = &raw[split + 4..];
    let body: Vec<u8> = if chunked {
        let mut out = Vec::new();
        let mut at = rest;
        loop {
            let nl = at.windows(2).position(|w| w == b"\r\n")?;
            let size_text = std::str::from_utf8(&at[..nl]).ok()?;
            let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
            at = &at[nl + 2..];
            if size == 0 {
                break;
            }
            out.extend_from_slice(at.get(..size)?);
            at = at.get(size + 2..).unwrap_or(&[]);
        }
        out
    } else {
        match length {
            Some(n) => rest.get(..n)?.to_vec(),
            None => rest.to_vec(),
        }
    };
    Some(Reply {
        status,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    })
}

/// The device's locator (state in [`DIR`], the real network).
pub static DEVICE: LazyLock<Arc<Locator>> = LazyLock::new(|| {
    let dir = std::env::var("LUYAZ_LOCATE_DIR").map_or_else(|_| PathBuf::from(DIR), PathBuf::from);
    let old = std::env::var("LUYAZ_LOCATE_OLD_KEY")
        .map_or_else(|_| PathBuf::from(OLD_KEY_FILE), PathBuf::from);
    Arc::new(Locator::new(dir, Some(old), Arc::new(DeviceNet::default())))
});
