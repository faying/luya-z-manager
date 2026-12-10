//! Lost & Found phase 2, the doing (lost-found.md §5): the SMS commands in the queue
//! (`LZ WHERE`, `LZ OFF`), and what a stranger's card sets off. The decisions are in `lz.rs`
//! (commands) and `lz_swap.rs` (cards); this is the part that locates, texts and writes events.
//!
//! - A reply SMS is not sent while the card roams (D7): the event carries it instead, for the
//!   agent to pass on. For a command that is the `abroad`/roaming flags the alert SMS use
//!   (`away_from_home`); for a stranger's card only the roaming flag (the owner being abroad
//!   says nothing about a thief's local card).
//! - A stranger's card that has the data connection is not judged for roaming before it is online
//!   (the flag is the old card's until then), for at most [`ONLINE_WAIT`].
//! - Lost mode (phase 3) is `lost.rs` (state) and `lost_run.rs` (timer); a warning left standing
//!   starts it from [`dispatch`], `LZ LOST/FLASH/OFF` from [`command`].

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::locate::{self, Source, Stamp, Trigger};
use crate::lz::{self, Queued};
use crate::lz_swap::{Act, Stranger};

const ONLINE_WAIT: Duration = Duration::from_secs(180);
/// A stranger's card without data is watched this long for it to come online.
const FOLLOW_MAX: Duration = Duration::from_secs(30 * 60);
const WAIT_JOB: Duration = Duration::from_secs(65);

static TX: OnceLock<UnboundedSender<Stranger>> = OnceLock::new();

fn stamp() -> Stamp {
    Stamp::now(0)
}

/// What the card table and the alert hook decided: `sim-changed` goes out at once, a stranger
/// goes to the runner.
pub fn dispatch(acts: Vec<Act>) {
    for a in acts {
        match a {
            Act::Changed { epoch, unconfirmed } => {
                crate::sim_alerts::raise_changed(epoch, unconfirmed)
            }
            Act::EnterLost => {
                // no warning exists unless Lost & Found is set up; checked again all the same
                if lz::global().configured() {
                    crate::lost::switch(true, "sim_swap");
                }
            }
            Act::Stranger(s) => match TX.get() {
                Some(tx) => {
                    let _ = tx.send(s);
                }
                None => eprintln!("[lz] stranger card in slot {} (runner not started)", s.slot),
            },
        }
    }
}

/// The card table, each round (called from `card_watch::round`).
pub fn cards_round(rows: &[crate::cards::Row], up: u64) {
    // not set up: no cards are learned or judged, nothing touches the alerts
    if !lz::global().configured() {
        return;
    }
    let acts = crate::lz_swap::global().round(rows, up, &stamp());
    dispatch(acts);
}

pub async fn run() {
    let (tx, mut rx) = unbounded_channel::<Stranger>();
    let _ = TX.set(tx);
    loop {
        drain_commands().await;
        tokio::select! {
            _ = lz::WAKE.notified() => {}
            s = rx.recv() => {
                if let Some(s) = s {
                    tokio::spawn(stranger(s));
                }
            }
            // a claimed-by-restart command, or a missed wake: look now and then
            _ = tokio::time::sleep(Duration::from_secs(60)) => {}
        }
    }
}

async fn drain_commands() {
    while let Some(q) = lz::global().claim(&stamp()) {
        let out = command(&q).await;
        lz::global().finish(&q.key, out);
    }
}

// ── events, texts ───────────────────────────────────────────────────────────────────────────

/// An alert-queue event (`valid_event_id`: digits, at most 12 after the boot id); the counter
/// keeps two in one second apart.
pub fn event(kind: &str, code: u8, text: &str) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 1000;
    let up = crate::cards::uptime_now() % 10_000_000;
    crate::sim_alerts::note(&format!("{code}{n:03}{up:07}"), kind, text);
}

fn alerts() -> luyaz_api::alerts::Alerts {
    luyaz_api::alerts::Alerts::at(std::path::Path::new(&crate::state::host_path(
        luyaz_api::alerts::DIR,
    )))
}

fn away_from_home() -> bool {
    alerts().away_from_home()
}

pub fn card_roaming() -> bool {
    alerts().exists(luyaz_api::alerts::sms::ROAMING_FLAG)
}

pub async fn send_sms(to: &str, text: &str) -> bool {
    crate::plug::sms::send(&json!({"to": to, "text": text}))
        .await
        .is_ok()
}

/// `MM-DD HH:MM` of a device wall time (already local time labelled UTC).
pub fn local_time(t: i64) -> String {
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{m:02}-{d:02} {:02}:{:02}", secs / 3600, secs % 3600 / 60)
}

pub fn clip(s: &str, n: usize) -> String {
    let mut c: Vec<char> = s.chars().collect();
    if c.len() > n {
        c.truncate(n);
        c.push('…');
    }
    c.into_iter().collect()
}

/// A fix as one SMS paragraph: address (clipped), error, local time, map link.
pub fn fix_text(fix: &Value) -> String {
    let (lat, lng) = (
        fix["road_lat"]
            .as_f64()
            .or(fix["lat"].as_f64())
            .unwrap_or(0.0),
        fix["road_lng"]
            .as_f64()
            .or(fix["lng"].as_f64())
            .unwrap_or(0.0),
    );
    let place = fix["address"]
        .as_str()
        .filter(|a| !a.is_empty())
        .map_or_else(|| format!("{lat:.5},{lng:.5}"), |a| clip(a, 40));
    let acc = fix["accuracy_m"]
        .as_f64()
        .map_or(String::new(), |a| format!("，误差约{}米", a.round() as i64));
    format!(
        "{place}{acc}，{}\nhttps://maps.google.com/?q={lat:.6},{lng:.6}",
        local_time(fix["t"].as_i64().unwrap_or(0))
    )
}

/// The serving cell alone, when Google cannot be asked.
pub async fn raw_cell_text() -> String {
    let net = crate::state::ubus("zte_nwinfo_api", "nwinfo_get_netinfo", json!({}))
        .await
        .ok();
    let cell = net.as_ref().and_then(crate::api::location::serving_cell);
    match cell {
        Some(c) => {
            let t = &c["cellTowers"][0];
            let id = t
                .get("cellId")
                .or(t.get("newRadioCellId"))
                .cloned()
                .unwrap_or(Value::Null);
            format!(
                "基站 {}-{} cell {}",
                t["mobileCountryCode"], t["mobileNetworkCode"], id
            )
        }
        None => "没有读到服务小区".to_string(),
    }
}

// ── locating ────────────────────────────────────────────────────────────────────────────────

/// One locate for `source` and its result: the history entry, or why not (`Fail` code).
pub async fn locate_wait(source: Source) -> Result<Value, String> {
    let at = Stamp::now(crate::api::utc_offset().await);
    let t = locate::DEVICE.trigger(source, Instant::now(), &at);
    let job = match t {
        Trigger::Started(id) => {
            tokio::spawn(crate::api::location::run(id, "zh"));
            id
        }
        Trigger::Joined(id) => id,
        Trigger::Reused { .. } => return fix_of(&at),
        Trigger::NoKey => return Err("no_key".into()),
        Trigger::RateLimited { .. } => return Err("rate_limited".into()),
    };
    let until = Instant::now() + WAIT_JOB;
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let at = Stamp::now(0);
        let last = locate::DEVICE.last(Instant::now(), &at, false);
        let j = &last["job"];
        if j["id"].as_u64() == Some(job) && j["state"] == "done" {
            return match j["outcome"].as_str() {
                Some("ok") => fix_of(&at),
                Some(code) => Err(code.to_string()),
                None => Err("unknown".into()),
            };
        }
    }
    Err("timeout".into())
}

fn fix_of(at: &Stamp) -> Result<Value, String> {
    let last = locate::DEVICE.last(Instant::now(), at, false);
    match &last["fix"] {
        fix if fix.is_object() => Ok(fix.clone()),
        _ => Err("no_fix".to_string()),
    }
}

pub fn fail_zh(code: &str) -> &'static str {
    match code {
        "no_key" => "还没设 Google 密钥",
        "rate_limited" => "定位次数已满",
        "quota" => "Google 配额用完",
        "key_rejected" => "Google 拒绝了密钥",
        "no_google" | "chill_off" | "chill_nodes" => "连不到 Google",
        "timeout" => "定位超时",
        _ => "查不到位置",
    }
}

// ── the commands ────────────────────────────────────────────────────────────────────────────

/// The number to answer: the white-list entry the sender matches (it keeps its `+`).
fn reply_number(sender: &str) -> String {
    lz::global()
        .whitelist()
        .into_iter()
        .find(|n| lz::same_number(n, sender))
        .unwrap_or_else(|| sender.to_string())
}

/// What becomes of a command's answer (D7): roaming → an event only (the reply cap is not
/// used up), over the hourly cap → an event, else the text goes out.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    EventOnly,
    CapReached,
    Text,
}

fn answer_for(away: bool, take_reply: impl FnOnce() -> bool) -> Answer {
    if away {
        Answer::EventOnly
    } else if !take_reply() {
        Answer::CapReached
    } else {
        Answer::Text
    }
}

async fn command(q: &Queued) -> &'static str {
    let away = away_from_home();
    let (body, kind_text) = match q.cmd.as_str() {
        "off" => {
            let rows = crate::cards::current().rows;
            let n = crate::lz_swap::global().accept_current(&rows);
            let was_lost = crate::lost::switch(false, "sms");
            let t = format!(
                "已解除：当前的卡已认可（新增 {n} 张），换卡警示已清除{}",
                if was_lost { "，遗失模式已关闭" } else { "" }
            );
            (t.clone(), t)
        }
        "lost" => {
            let changed = crate::lost::switch(true, "sms");
            let t = if changed {
                "遗失模式已开启：每 15 分钟定位一次，位置变化时短信通知。回复 LZ OFF <PIN> 关闭"
            } else {
                "遗失模式本来就开着"
            }
            .to_string();
            (t.clone(), t)
        }
        "flash" => {
            let t = if crate::lost::global().flash(Instant::now()) {
                "触屏闪屏 10 秒"
            } else {
                "不在遗失模式，闪屏没有执行（先发 LZ LOST <PIN>）"
            }
            .to_string();
            (t.clone(), t)
        }
        _ => match locate_wait(Source::Sms).await {
            Ok(fix) => (fix_text(&fix), format!("LZ WHERE: {}", fix_text(&fix))),
            Err(code) => {
                let t = format!("定位失败：{}。{}", fail_zh(&code), raw_cell_text().await);
                (t.clone(), t)
            }
        },
    };
    match answer_for(away, || lz::global().take_reply(&stamp())) {
        Answer::EventOnly => {
            event(
                "lost-cmd",
                9,
                &format!("{} (roaming, not texted): {kind_text}", q.cmd),
            );
            return "event_only";
        }
        Answer::CapReached => {
            event(
                "lost-cmd",
                9,
                &format!("{}: reply limit reached, not texted", q.cmd),
            );
            return "rate_limited";
        }
        Answer::Text => {}
    }
    let ok = send_sms(&reply_number(&q.sender), &body).await;
    event(
        "lost-cmd",
        9,
        &format!(
            "{} answered by SMS ({})",
            q.cmd,
            if ok { "sent" } else { "not sent" }
        ),
    );
    if ok { "sent" } else { "send_failed" }
}

// ── a stranger's card ───────────────────────────────────────────────────────────────────────

fn tail(card: &str) -> String {
    let d: Vec<char> = card.chars().filter(char::is_ascii_alphanumeric).collect();
    d[d.len().saturating_sub(4)..].iter().collect()
}

fn data_online() -> bool {
    use crate::sim_identity::Phase;
    let s = crate::sim_identity::global()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    matches!(s.phase(), Phase::Online | Phase::Reloaded)
}

pub async fn text_all(body: &str) -> usize {
    let mut sent = 0;
    for n in lz::global().whitelist() {
        if send_sms(&n, body).await {
            sent += 1;
        }
    }
    sent
}

/// The owner has not said "this is my card" (or `LZ OFF`) meanwhile.
fn still_standing(s: &Stranger) -> bool {
    crate::lz_swap::global().is_standing(&s.card)
}

async fn stranger(s: Stranger) {
    let tail = tail(&s.card);
    event(
        "lost-sim-swap",
        8,
        &format!("Unrecognised SIM in slot {} (…{tail}); locating", s.slot),
    );
    // a data card is the one that must be online to be asked
    if s.data {
        let until = Instant::now() + ONLINE_WAIT;
        while !data_online() && Instant::now() < until {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }
    if !still_standing(&s) {
        event("lost-sim-swap", 8, "stranger warning dropped: card accepted");
        return;
    }
    let online = !s.data || data_online();
    let head = if online {
        match locate_wait(Source::SimSwap).await {
            Ok(fix) => format!("位置：{}", fix_text(&fix)),
            Err(code) => format!("定位失败：{}。{}", fail_zh(&code), raw_cell_text().await),
        }
    } else {
        // no data on the new card: the serving cell only, Google is not asked
        format!("新卡没有数据，只有基站资料：{}", raw_cell_text().await)
    };
    let body = format!("U60 插入了陌生卡（…{tail}，卡槽 {}）。{head}", s.slot);
    // locating takes a while: the owner may have accepted the card in the meantime
    if !still_standing(&s) {
        event("lost-sim-swap", 8, "stranger warning dropped: card accepted");
        return;
    }
    notify(&s, &body).await;
    // the card had no data: when it gets some, locate once more and add one message
    if !online && s.data {
        let until = Instant::now() + FOLLOW_MAX;
        while Instant::now() < until {
            tokio::time::sleep(Duration::from_secs(30)).await;
            if data_online() {
                if !still_standing(&s) {
                    break;
                }
                if let Ok(fix) = locate_wait(Source::SimSwap).await
                    && still_standing(&s)
                {
                    notify(
                        &s,
                        &format!("陌生卡（…{tail}）现在上线了。位置：{}", fix_text(&fix)),
                    )
                    .await;
                }
                break;
            }
        }
    }
}

/// The stranger warning is texted unless the card roams (D7); a roaming one is an event only.
fn warn_by_sms(roaming: bool) -> bool {
    !roaming
}

async fn notify(s: &Stranger, body: &str) {
    if !warn_by_sms(card_roaming()) {
        event(
            "lost-sim-swap",
            8,
            &format!("slot {} (roaming, not texted): {body}", s.slot),
        );
        return;
    }
    let n = text_all(body).await;
    event(
        "lost-sim-swap",
        8,
        &format!(
            "slot {}: warning texted to {n} number(s): {}",
            s.slot,
            clip(body, 120)
        ),
    );
}

/// The owner accepted the cards in the slots (web, agent): an event, so the Discord side sees it.
pub fn note_accepted(n: usize) {
    event(
        "lost-cmd",
        9,
        &format!("cards in the slots accepted as the owner's ({n} new)"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fix_of_without_a_fix_is_no_fix() {
        assert_eq!(fix_of(&stamp()), Err("no_fix".to_string()));
    }

    #[test]
    fn roaming_sends_no_reply_and_spends_no_allowance() {
        let mut asked = false;
        assert_eq!(
            answer_for(true, || {
                asked = true;
                true
            }),
            Answer::EventOnly
        );
        assert!(!asked, "the hourly allowance is not used while roaming");
        assert_eq!(answer_for(false, || true), Answer::Text);
        assert_eq!(answer_for(false, || false), Answer::CapReached);
    }

    #[test]
    fn without_lost_and_found_no_card_is_learned_or_judged() {
        let row = crate::cards::Row {
            slot: 1,
            present: true,
            plain: true,
            iccid: "8986000000000000001".into(),
            role: "data".into(),
            ..Default::default()
        };
        // the device's own (empty) config: not set up
        assert!(!lz::global().configured());
        cards_round(&[row], 10);
        assert_eq!(crate::lz_swap::global().status(&stamp())["seeded"], false);
    }

    #[test]
    fn a_roaming_card_is_not_warned_by_sms_a_local_one_is() {
        assert!(!warn_by_sms(true));
        assert!(warn_by_sms(false));
    }

    #[test]
    fn the_sms_is_one_short_paragraph_with_a_map_link() {
        let fix = json!({"t": 2_000_000, "address": "上海市徐汇区漕溪北路88号".repeat(5),
            "accuracy_m": 31.4, "road_lat": 51.477912, "road_lng": -0.001523, "lat": 51.48, "lng": -0.0});
        let t = fix_text(&fix);
        assert!(
            t.contains("误差约31米")
                && t.contains("https://maps.google.com/?q=51.477912,-0.001523"),
            "{t}"
        );
        assert!(t.chars().count() < 160, "{t}");
        assert!(t.contains('…'), "a long address is clipped");
        assert_eq!(local_time(2_000_000), "01-24 03:33");
        // no address: the coordinates stand in
        assert!(fix_text(&json!({"t": 0, "lat": 1.5, "lng": 2.5})).starts_with("1.50000,2.50000"));
    }

    #[test]
    fn the_card_tail_is_four_characters() {
        assert_eq!(tail("plain:8986001234567890"), "7890");
        assert_eq!(tail("eid:89049032"), "9032");
        assert_eq!(tail("ab"), "ab");
    }
}
