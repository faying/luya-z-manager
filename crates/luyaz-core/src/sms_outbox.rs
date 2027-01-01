//! The firmware's own SMS store, kept from filling up (1214-S1, S2).
//!
//! The firmware (`zwrt_wms`, sqlite `sms.db`) keeps at most 100 messages in NV and 40/10 on the SIM
//! and refuses new ones past that (Cause 22). Every send leaves a row of ours in it: tag 2 (the sent
//! copy) when it went out, tag 3 (failed send) when it did not. Nothing cleaned the tag-3 rows, and
//! 76 of them once took a device to 95/100. Two jobs here:
//!
//! * [`after_send`]: right after a send, delete the row that send left (newest outbox row to that
//!   number, tag 2 or 3);
//! * [`run`]: at boot and then hourly, delete failed-send rows (tag 3) older than [`STALE_S`] and
//!   tell the inbox once when NV is nearly full. Reading the capacity is one ubus read; the list is
//!   only read when the firmware says the draft/outbox box is not empty.
//!
//! Only tags 2 and 3 are ever deleted, decided per row by its tag, never by number alone: received
//! messages (0 read, 1 unread) and drafts (4) are not touched. The capacity field
//! `sms_nvused_total` is always 0 on this firmware; the per-box totals are the real counts.

use serde_json::{Value, json};
use std::time::Duration;

/// Tag 2 = the copy of a sent message, tag 3 = a send that failed.
const SENT_COPY: i64 = 2;
const FAILED: i64 = 3;

/// A failed-send row is swept once it is this old (an in-flight retry is never this old).
pub const STALE_S: i64 = 3600;
/// NV used at or above this share (percent) tells the inbox.
pub const NEARLY_FULL_PCT: i64 = 90;
/// Below this share the next time it passes the line is told again.
const RESET_PCT: i64 = 80;
/// At most this many rows are deleted in one sweep.
const SWEEP_MAX: usize = 50;
/// Rows read per page and pages per box in a sweep (150 rows: more than the box holds).
const PAGE: u64 = 50;
const PAGES: u64 = 3;
/// First sweep after start, then this often.
const FIRST_AFTER: Duration = Duration::from_secs(120);
const EVERY: Duration = Duration::from_secs(3600);
/// A repeat reminder while it stays full.
const REMIND_S: i64 = 24 * 3600;
/// Every ubus call here (the executor has its own, this one bounds the whole call).
const CALL_LIMIT: Duration = Duration::from_secs(15);
/// The `sqlite3` fallback.
const SQL_LIMIT: Duration = Duration::from_secs(5);
/// Inbox marker (alerts dir): the wall time the inbox was last told.
const TOLD_FILE: &str = "sms-nearly-full";

// ── pure ────────────────────────────────────────────────────────────────

fn loose(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// A row's tag.
pub fn row_tag(row: &Value) -> Option<i64> {
    loose(&row["tag"])
}

fn row_id(row: &Value) -> Option<u64> {
    let id = loose(&row["id"])?;
    u64::try_from(id).ok()
}

fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// The same number written with or without `+` and country code: one is the tail of the other
/// (at least 7 digits).
fn same_number(a: &str, b: &str) -> bool {
    let (a, b) = (digits(a), digits(b));
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    short.len() >= 7 && long.ends_with(short.as_str())
}

/// The id of the newest of our outbox rows (tag 2 or 3) to `number` in `rows` (newest first).
/// A row of any other tag, or without one, is never picked.
pub fn newest_outbox_id(rows: &[Value], number: &str, key: Option<&[u8; 32]>) -> Option<u64> {
    rows.iter()
        .filter(|r| matches!(row_tag(r), Some(SENT_COPY | FAILED)))
        .find(|r| {
            let raw = r["number"]
                .as_str()
                .or_else(|| r["num"].as_str())
                .unwrap_or("");
            same_number(&crate::sms::plain_number(key, raw), number)
        })
        .and_then(row_id)
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The firmware's `yy,MM,dd,hh,mm,ss,…` (device local time) as seconds on the device's wall
/// clock (local time marked UTC), `None` if it does not parse.
pub fn row_wall(date: &str) -> Option<i64> {
    let mut f = date.split(',').map(|p| p.trim().parse::<i64>());
    let mut next = || f.next()?.ok();
    let (yy, mo, d, h, mi, s) = (next()?, next()?, next()?, next()?, next()?, next()?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || !(0..24).contains(&h) {
        return None;
    }
    Some(days_from_civil(2000 + yy, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
}

/// Ids of failed-send rows (tag 3 only) that are stale: older than [`STALE_S`] on the wall clock,
/// or with a date that cannot be read (a row with no date is not one a send in flight made).
pub fn stale_failed_ids(rows: &[Value], now: i64) -> Vec<u64> {
    rows.iter()
        .filter(|r| row_tag(r) == Some(FAILED))
        .filter(|r| {
            let date = r["date"].as_str().unwrap_or("");
            row_wall(date).is_none_or(|t| now - t >= STALE_S)
        })
        .filter_map(row_id)
        .collect()
}

/// Used and total of one store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fill {
    pub used: i64,
    pub total: i64,
}

/// `zwrt_wms_get_wms_capacity`, the two stores. Used = received + sent + draft/failed boxes (the
/// firmware's own `sms_nvused_total` is always 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    pub nv: Fill,
    pub sim: Fill,
}

pub fn capacity(v: &Value) -> Capacity {
    let n = |name: &str| loose(&v[name]).unwrap_or(0);
    let fill = |store: &str| Fill {
        used: ["rev", "send", "draftbox"]
            .iter()
            .map(|k| n(&format!("sms_{store}_{k}_total")))
            .sum(),
        total: n(&format!("sms_{store}_total")),
    };
    Capacity {
        nv: fill("nv"),
        sim: fill("sim"),
    }
}

/// The share of NV in use, percent (0 when the total is unknown).
fn nv_pct(c: &Capacity) -> i64 {
    if c.nv.total > 0 {
        c.nv.used * 100 / c.nv.total
    } else {
        0
    }
}

pub fn nearly_full(c: &Capacity) -> bool {
    c.nv.total > 0 && c.nv.used * 100 >= c.nv.total * NEARLY_FULL_PCT
}

/// The doctor row's text: `sms: NV 19/100 (failed 0), SIM 8/40`; `failed` unknown → no bracket.
pub fn capacity_line(c: &Capacity, failed: Option<i64>) -> (String, String) {
    let f_zh = failed.map_or(String::new(), |f| format!("（发送失败 {f}）"));
    let f_en = failed.map_or(String::new(), |f| format!(" (failed {f})"));
    (
        format!(
            "NV {}/{}{f_zh}，SIM {}/{}",
            c.nv.used, c.nv.total, c.sim.used, c.sim.total
        ),
        format!(
            "NV {}/{}{f_en}, SIM {}/{}",
            c.nv.used, c.nv.total, c.sim.used, c.sim.total
        ),
    )
}

/// Tell the inbox now? Once when NV passes the line, again after [`REMIND_S`] while it stays over,
/// and once more after it went under [`RESET_PCT`] and came back. `last` = when it was told.
/// Returns (tell, forget): forget = clear the marker (it is back under the reset line).
pub fn tell_decision(c: &Capacity, last: Option<i64>, now: i64) -> (bool, bool) {
    if nearly_full(c) {
        let due = last.is_none_or(|t| now < t || now - t >= REMIND_S);
        (due, false)
    } else {
        (false, last.is_some() && nv_pct(c) < RESET_PCT)
    }
}

// ── on the device ───────────────────────────────────────────────────────

fn sms_db() -> String {
    std::env::var("LUYAZ_SMS_DB").unwrap_or_else(|_| "/etc_rw/ztembb/ztesms/sms_db/sms.db".into())
}

fn sqlite_bin() -> String {
    std::env::var("LUYAZ_SQLITE_BIN").unwrap_or_else(|_| "/usr/bin/sqlite3".into())
}

async fn ubus(method: &str, args: Value) -> Result<Value, String> {
    match tokio::time::timeout(CALL_LIMIT, crate::state::ubus("zwrt_wms", method, args)).await {
        Ok(r) => r,
        Err(_) => Err(format!("{method}: timed out")),
    }
}

/// One page of one store, newest first, every tag (the caller picks rows by tag).
async fn list(store: u64, page: u64, per: u64) -> Result<Vec<Value>, String> {
    let r = ubus(
        "zte_libwms_get_sms_data",
        json!({"page": page, "data_per_page": per, "mem_store": store, "tags": 10,
               "order_by": "order by id desc"}),
    )
    .await?;
    Ok(r.get("messages")
        .or_else(|| r.get("list"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

/// Delete outbox rows: the firmware's `zwrt_wms_delete_sms` first; what is still in `sms.db`
/// after that (the firmware does not delete rows held on the SIM) goes by a direct `DELETE`
/// that is itself limited to tags 2 and 3. Returns how many ids are gone.
async fn delete_ids(ids: &[u64]) -> Result<usize, String> {
    if ids.is_empty() {
        return Ok(0);
    }
    for id in ids {
        if let Err(e) = ubus("zwrt_wms_delete_sms", json!({"id": id.to_string()})).await {
            eprintln!("[sms-outbox] delete {id}: {e}");
        }
    }
    let list = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let left = sql(&format!(
        "SELECT id FROM sms WHERE id IN ({list}) AND Tag IN ({SENT_COPY},{FAILED});"
    ))
    .await?;
    let left: Vec<&str> = left
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if left.is_empty() {
        return Ok(ids.len());
    }
    sql(&format!(
        "DELETE FROM sms WHERE id IN ({}) AND Tag IN ({SENT_COPY},{FAILED});",
        left.join(",")
    ))
    .await?;
    Ok(ids.len())
}

async fn sql(statement: &str) -> Result<String, String> {
    crate::command::run(
        &sqlite_bin(),
        [
            "-cmd".to_string(),
            ".timeout 2000".to_string(),
            sms_db(),
            statement.to_string(),
        ],
        SQL_LIMIT,
    )
    .await
    .map(|o| String::from_utf8_lossy(&o).into_owned())
    .map_err(|e| format!("sqlite3: {e}"))
}

/// After a send (it went out or it failed): delete the outbox row it left to `number`. Best
/// effort and quiet: a send's result never depends on it, and the sweep catches what this misses.
pub async fn after_send(number: &str) {
    // the firmware files the row a moment after the command finishes
    tokio::time::sleep(Duration::from_secs(1)).await;
    let key = crate::sms::session_key().await;
    for store in [1_u64, 0] {
        let Ok(rows) = list(store, 0, 10).await else {
            continue;
        };
        let Some(id) = newest_outbox_id(&rows, number, key.as_ref()) else {
            continue;
        };
        match delete_ids(&[id]).await {
            Ok(_) => eprintln!("[sms-outbox] deleted the outbox row {id}"),
            Err(e) => eprintln!("[sms-outbox] could not delete the outbox row {id}: {e}"),
        }
        return;
    }
}

/// What a sweep found and did.
#[derive(Debug, Default, PartialEq)]
pub struct Swept {
    pub deleted: usize,
    /// Failed-send rows still there (not stale yet, or past [`SWEEP_MAX`]).
    pub failed_left: i64,
}

async fn read_capacity() -> Result<Capacity, String> {
    Ok(capacity(
        &ubus("zwrt_wms_get_wms_capacity", json!({})).await?,
    ))
}

/// One sweep: delete the stale failed-send rows. Idempotent; reads the lists only when the
/// capacity says the draft/outbox box has something in it.
pub async fn sweep(now: i64) -> Result<(Capacity, Swept), String> {
    let reply = ubus("zwrt_wms_get_wms_capacity", json!({})).await?;
    let mut cap = capacity(&reply);
    let mut out = Swept::default();
    let boxes: i64 = ["nv", "sim"]
        .iter()
        .map(|s| loose(&reply[format!("sms_{s}_draftbox_total")]).unwrap_or(0))
        .sum();
    if boxes == 0 {
        return Ok((cap, out));
    }
    let mut stale = Vec::new();
    let mut failed_seen = 0_i64;
    for store in [1_u64, 0] {
        for page in 0..PAGES {
            let rows = list(store, page, PAGE).await?;
            failed_seen += rows.iter().filter(|r| row_tag(r) == Some(FAILED)).count() as i64;
            stale.extend(stale_failed_ids(&rows, now));
            if (rows.len() as u64) < PAGE {
                break;
            }
        }
    }
    stale.sort_unstable();
    stale.dedup();
    stale.truncate(SWEEP_MAX);
    if !stale.is_empty() {
        out.deleted = delete_ids(&stale).await?;
        eprintln!("[sms-outbox] swept {} stale failed-send rows", out.deleted);
        cap = read_capacity().await.unwrap_or(cap);
    }
    out.failed_left = (failed_seen - out.deleted as i64).max(0);
    Ok((cap, out))
}

fn told_path() -> std::path::PathBuf {
    std::path::Path::new(&crate::state::host_path(luyaz_api::alerts::DIR)).join(TOLD_FILE)
}

/// Tell the inbox when NV is nearly full (once, a reminder per day while it stays; see
/// [`tell_decision`]). No SMS: this kind is inbox-only, a full store cannot take the message.
fn note_capacity(cap: &Capacity, failed: i64, now: i64) {
    let path = told_path();
    let last = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.trim().parse::<i64>().ok());
    let (tell, forget) = tell_decision(cap, last, now);
    if forget {
        let _ = std::fs::remove_file(&path);
    }
    if tell {
        crate::ops::agent::alert(
            "sms-nearly-full",
            &format!(
                "SMS storage {} of {} used ({failed} failed sends); delete old messages",
                cap.nv.used, cap.nv.total
            ),
        );
        let _ = std::fs::write(&path, format!("{now}\n"));
    }
}

/// Background: a sweep a couple of minutes after start, then hourly.
pub async fn run() {
    tokio::time::sleep(FIRST_AFTER).await;
    loop {
        let now = luyaz_api::alerts::now();
        match sweep(now).await {
            Ok((cap, swept)) => note_capacity(&cap, swept.failed_left, now),
            Err(e) => eprintln!("[sms-outbox] sweep: {e}"),
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, number: &str, tag: Value, date: &str) -> Value {
        json!({"id": id.to_string(), "number": number, "tag": tag, "date": date})
    }

    #[test]
    fn only_outbox_rows_are_picked_for_the_number() {
        let rows = vec![
            row(9, "+8613912345678", json!(0), "26,12,14,10,00,00,+8"),
            row(8, "+8613912345678", json!("4"), "26,12,14,10,00,00,+8"),
            row(7, "13912345678", json!("3"), "26,12,14,10,00,00,+8"),
            row(6, "+8613912345678", json!(2), "26,12,14,10,00,00,+8"),
        ];
        // received and draft rows to the same number are skipped; the number matches with or
        // without the country code
        assert_eq!(newest_outbox_id(&rows, "+8613912345678", None), Some(7));
        assert_eq!(newest_outbox_id(&rows[..2], "+8613912345678", None), None);
        assert_eq!(newest_outbox_id(&rows, "+8613900000000", None), None);
        // untagged rows are not ours
        let bare = vec![json!({"id": "5", "number": "+8613912345678"})];
        assert_eq!(newest_outbox_id(&bare, "+8613912345678", None), None);
        // a short tail is no match
        assert!(!same_number("+1234", "+861234"));
    }

    #[test]
    fn a_sealed_number_is_opened_with_the_session_key() {
        use aes_gcm::{
            Aes256Gcm, Nonce,
            aead::{Aead, KeyInit},
        };
        use base64::{Engine, engine::general_purpose::STANDARD};
        let key = [7_u8; 32];
        // the firmware's envelope: nonce, tag, ciphertext, over the UCS-2 hex of the number
        let plain: String = "+8613912345678"
            .encode_utf16()
            .map(|u| format!("{u:04X}"))
            .collect();
        let nonce = [1_u8; 12];
        let sealed = Aes256Gcm::new_from_slice(&key)
            .unwrap()
            .encrypt(Nonce::from_slice(&nonce), plain.as_bytes())
            .unwrap();
        let (body, tag) = sealed.split_at(sealed.len() - 16);
        let env = STANDARD.encode([&nonce[..], tag, body].concat());
        let rows = vec![row(3, &env, json!(3), "26,12,14,10,00,00,+8")];
        assert_eq!(crate::sms::plain_number(Some(&key), &env), "+8613912345678");
        assert_eq!(
            newest_outbox_id(&rows, "+8613912345678", Some(&key)),
            Some(3)
        );
        // without the key it cannot match, and nothing is deleted
        assert_eq!(newest_outbox_id(&rows, "+8613912345678", None), None);
    }

    #[test]
    fn only_old_failed_rows_are_swept() {
        let now = row_wall("26,12,14,12,00,00,+8").unwrap();
        let rows = vec![
            row(1, "+1", json!(3), "26,10,22,09,00,00,+8"), // old, failed
            row(2, "+1", json!(3), "26,12,14,11,30,00,+8"), // 30 min: still in flight
            row(3, "+1", json!(0), "26,10,22,09,00,00,+8"), // old but received
            row(4, "+1", json!(1), "26,10,22,09,00,00,+8"), // old unread
            row(5, "+1", json!(4), "26,10,22,09,00,00,+8"), // old draft
            row(6, "+1", json!(2), "26,10,22,09,00,00,+8"), // old sent copy: not the sweep's
            row(7, "+1", json!("3"), "garbage"),            // failed, date unreadable
            row(8, "+1", json!(null), "26,10,22,09,00,00,+8"), // no tag
        ];
        assert_eq!(stale_failed_ids(&rows, now), vec![1, 7]);
        assert!(stale_failed_ids(&[], now).is_empty());
    }

    #[test]
    fn row_dates_read_as_wall_seconds() {
        assert_eq!(row_wall("26,01,01,00,00,00,+8"), Some(1_767_225_600));
        assert_eq!(row_wall("26,13,01,00,00,00,+8"), None);
        assert_eq!(row_wall("x"), None);
        assert_eq!(row_wall(""), None);
    }

    #[test]
    fn capacity_sums_the_boxes_and_ignores_nvused_total() {
        let v = json!({"sms_nv_total": "100", "sms_sim_total": 40, "sms_nvused_total": 0,
            "sms_nv_rev_total": 19, "sms_nv_send_total": "0", "sms_nv_draftbox_total": 76,
            "sms_sim_rev_total": 8, "sms_sim_send_total": 0, "sms_sim_draftbox_total": 0});
        let c = capacity(&v);
        assert_eq!(
            c.nv,
            Fill {
                used: 95,
                total: 100
            }
        );
        assert_eq!(c.sim, Fill { used: 8, total: 40 });
        assert!(nearly_full(&c));
        let (zh, en) = capacity_line(&c, Some(76));
        assert_eq!(zh, "NV 95/100（发送失败 76），SIM 8/40");
        assert_eq!(en, "NV 95/100 (failed 76), SIM 8/40");
        assert_eq!(capacity_line(&c, None).1, "NV 95/100, SIM 8/40");
        // unreadable → nothing used, never "full"
        assert!(!nearly_full(&capacity(&json!({}))));
    }

    #[test]
    fn the_inbox_is_told_once_then_daily_and_again_after_it_went_down() {
        let at = |used| Capacity {
            nv: Fill { used, total: 100 },
            sim: Fill { used: 0, total: 40 },
        };
        let t = 1_000_000;
        assert_eq!(tell_decision(&at(89), None, t), (false, false));
        assert_eq!(tell_decision(&at(90), None, t), (true, false));
        assert_eq!(tell_decision(&at(95), Some(t), t + 3600), (false, false));
        assert_eq!(tell_decision(&at(95), Some(t), t + REMIND_S), (true, false));
        // a clock that went backwards does not hold the reminder for ever
        assert_eq!(tell_decision(&at(95), Some(t), t - 10), (true, false));
        // 85 is under the line but not under the reset line: stays marked
        assert_eq!(tell_decision(&at(85), Some(t), t + 10), (false, false));
        assert_eq!(tell_decision(&at(79), Some(t), t + 10), (false, true));
        assert_eq!(tell_decision(&at(10), None, t), (false, false));
    }
}
