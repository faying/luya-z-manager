//! 射频工作模式 on /router/wifi: which band each of the U60's two radios carries.
//!
//! The value is u60d's `wifi.radio_mode` (`luyaz_wifi::modes` ids; empty = a core that has no
//! such thing, and the section is not shown). The write is `/control {"action":"wifi.radio_mode",
//! "params":{"mode"}}`, a transaction on item `wifi.radio`: u60d restarts Wi-Fi, waits for the new
//! networks and puts the old ones back when they do not start. Tier 3, on the LAN too. The two MLO
//! modes are listed but cannot be picked (measured: the vendor Wi-Fi stack does not start them).

use std::time::Duration;

use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::response::sse::Sse;
use serde_json::{Value, json};

use crate::i18n::Lang;
use crate::pages::{Shared, async_stream, patch};
use crate::topbar::Via;
use crate::wifi_main::{self, CancelOp, Wifi};
use crate::write;

pub const ITEM: &str = "wifi.radio";
const ACTION: &str = "wifi.radio_mode";
/// A switch takes about 30 s; one that fails and goes back, a couple of minutes.
const FOLLOW: Duration = Duration::from_secs(240);

/// (id, English, 中文), in the owner's order.
pub const MODES: [(&str, &str, &str); 10] = [
    ("2g_5g", "2.4 + 5 GHz, one name (recommended)", "2.4G+5G 多频合一（推荐）"),
    ("2g_5g_mlo", "2.4 + 5 GHz Wi-Fi 7 MLO (one name)", "2.4G+5G Wi-Fi 7 MLO（同名称）"),
    ("2g_5g_split", "2.4 + 5 GHz, separate names", "2.4G+5G 分频独立名称"),
    ("2g_6g", "2.4 + 6 GHz, one name", "2.4G+6G 多频合一"),
    ("2g_6g_mlo", "2.4 + 6 GHz Wi-Fi 7 MLO (one name)", "2.4G+6G Wi-Fi 7 MLO（同名称）"),
    ("2g_6g_split", "2.4 + 6 GHz, separate names", "2.4G+6G 分频独立名称"),
    ("5g_6g", "5 + 6 GHz together", "5G+6G 高频并发"),
    ("5g", "5 GHz only", "5 GHz 单频"),
    ("6g", "6 GHz only, 320 MHz", "6 GHz 320M 单频"),
    ("2g", "2.4 GHz only", "2.4 GHz 单频"),
];

pub fn supported(id: &str) -> bool {
    !id.ends_with("_mlo")
}

fn known(id: &str) -> bool {
    MODES.iter().any(|m| m.0 == id)
}

pub fn label(l: Lang, id: &str) -> String {
    match MODES.iter().find(|m| m.0 == id) {
        Some((_, en, zh)) => l.pick(en, zh).into(),
        None => l.pick("Custom", "自定义").into(),
    }
}

fn uses_6g(id: &str) -> bool {
    id.contains("6g")
}

fn has_2g(id: &str) -> bool {
    id.starts_with("2g")
}

/// What to know before picking `id`.
pub fn note(l: Lang, id: &str) -> String {
    let mut s: Vec<&str> = Vec::new();
    match id {
        "2g_5g" => s.push(l.pick("The factory layout: devices pick the band by themselves.", "出厂的样子：设备自己挑频段。")),
        "2g_5g_split" | "2g_6g_split" => s.push(l.pick("The two bands get different names, so you choose which one a device joins.", "两个频段用不同的名称，由你决定设备连哪一个。")),
        "2g_6g" => s.push(l.pick("6 GHz runs at up to 320 MHz.", "6 GHz 最宽 320 MHz。")),
        "5g_6g" => s.push(l.pick("6 GHz only gets 160 MHz next to 5 GHz.", "和 5 GHz 一起开时，6 GHz 只有 160 MHz。")),
        "6g" => s.push(l.pick("6 GHz runs at up to 320 MHz.", "6 GHz 最宽 320 MHz。")),
        _ => {}
    }
    if uses_6g(id) {
        s.push(l.pick("6 GHz uses WPA3 only; devices without 6 GHz don't see it.", "6 GHz 只用 WPA3；不支持 6 GHz 的设备看不到它。"));
    }
    if !has_2g(id) {
        s.push(l.pick("Devices that only have 2.4 GHz can't connect.", "只支持 2.4 GHz 的设备连不上。"));
    }
    s.join(l.pick(" ", ""))
}

/// u60d's refusals (`luyaz_wifi::modes`) in the page's language.
pub const WORDS: [(&str, &str, &str); 8] = [
    ("this device's Wi-Fi software cannot start a multi-link", "Not applied: MLO is not verified on this device yet (the one try did not bring the second link up)", "没有生效：MLO 在本机尚未验证（试过一次，第二条链路没起来）"),
    ("turn Wi-Fi on before changing the radio mode", "Not applied: turn Wi-Fi on before changing the radio mode", "没有生效：先打开 Wi-Fi 再换射频模式"),
    ("6 GHz needs WPA3 with a password", "Not applied: 6 GHz needs WPA3 with a password of 8 to 63 characters", "没有生效：6 GHz 要用 WPA3，密码 8–63 个字符"),
    ("turn mesh off before changing the radio mode", "Not applied: turn mesh off before changing the radio mode", "没有生效：先关掉 Mesh 再换射频模式"),
    ("6 GHz only takes WPA3", "Not applied: 6 GHz only takes WPA3", "没有生效：6 GHz 只能用 WPA3"),
    ("not a 6 GHz channel width", "Not applied: not a 6 GHz channel width", "没有生效：6 GHz 没有这个带宽"),
    ("not a 6 GHz channel", "Not applied: not a 6 GHz channel", "没有生效：不是 6 GHz 的信道"),
    ("320 MHz needs 6 GHz", "Not applied: 320 MHz needs 6 GHz", "没有生效：320 MHz 只有 6 GHz 能用"),
];

pub struct Choice {
    pub id: &'static str,
    pub label: String,
    pub sel: bool,
    pub ok: bool,
}

/// The ten modes with the current one picked.
pub fn choices(l: Lang, cur: &str) -> Vec<Choice> {
    MODES
        .iter()
        .map(|(id, en, zh)| {
            let ok = supported(id);
            let mut label = l.pick(en, zh).to_string();
            if !ok {
                label.push_str(l.pick(" — not verified yet", "（尚未验证）"));
            }
            Choice { id, label, sel: *id == cur, ok }
        })
        .collect()
}

/// The dialog for switching to `id`.
pub fn confirm(id: &str, w: &Wifi, l: Lang) -> write::Confirm {
    let name = label(l, id);
    let mut what = vec![match l {
        Lang::En => format!("Radio mode becomes {name}."),
        Lang::Zh => format!("射频模式改为「{name}」。"),
    }];
    let note = note(l, id);
    if !note.is_empty() {
        what.push(note);
    }
    if id.ends_with("_split") {
        what.push(l.pick("The second network gets its own name (ending in _5G or _6G unless it already has one).", "第二个网络用自己的名称（原来同名的话加 _5G 或 _6G）。").into());
    }
    if w.guest.as_ref().is_some_and(|g| g.on) {
        what.push(l.pick("The guest network is switched off.", "访客网络会关掉。").into());
    }
    let mut recovery = vec![l
        .pick(
            "If the new mode does not start, the device puts the old one back by itself.",
            "新模式起不来时，设备会自己改回原来的。",
        )
        .to_string()];
    if id == "6g" {
        recovery.push(l.pick(
            "Only devices with 6 GHz and WPA3 will be able to connect. If you have none, nothing reverts it: change back on the touchscreen (Wi-Fi, Radio mode), or open this page over a cable, USB or Tailscale.",
            "之后只有支持 6 GHz 和 WPA3 的设备连得上。手边没有这种设备的话不会自动退回：在触屏 Wi-Fi 页的「射频模式」改回来，或经网线、USB 或 Tailscale 打开这个页面。",
        ).into());
    } else {
        recovery.push(l.pick(
            "A device that can't join the new networks can open this page over a cable, USB or Tailscale.",
            "连不上新网络的设备，可以经网线、USB 或 Tailscale 打开这个页面。",
        ).into());
    }
    write::Confirm {
        tier: write::Tier::Dialog,
        title: l.pick("Change the radio mode?", "切换射频工作模式？").into(),
        what: what.join(l.pick(" ", "")),
        downtime: Some(l.pick(
            "Wi-Fi restarts: devices on it drop for about 20–60 seconds.",
            "Wi-Fi 会重启：连着它的设备断开约 20–60 秒。",
        ).into()),
        recovery: Some(recovery.join(l.pick(" ", ""))),
        action: l.pick("Confirm: change the radio mode", "确认：切换射频模式").into(),
        cuts_uplink: false,
        word: None,
        danger: false,
        revert: write::Revert::No,
    }
}

fn area(l: Lang, remote: Via, set: &str, op: &str, phase: &write::Phase) -> String {
    wifi_main::area("wf-radio", l, remote, set, op, phase)
}

fn done(l: Lang, o: write::Outcome) -> String {
    area(l, Via::Local, "", "", &write::Phase::Done(o))
}

/// Why `id` can't be asked for now, or the current settings.
fn gate(app: &Shared, id: &str, l: Lang) -> Result<Wifi, write::Outcome> {
    app.hub.read(|st| {
        if crate::follow::running(st, &[wifi_main::ITEM, ITEM], l).is_some() {
            return Err(write::Outcome::NotYet(
                l.pick("A Wi-Fi change is still in progress; wait for it to end", "Wi-Fi 设置还在改，等它结束再改").into(),
            ));
        }
        let Some(w) = wifi_main::current(st).filter(|w| !w.radio_mode.is_empty()) else {
            return Err(wifi_main::not_read(l));
        };
        if !known(id) {
            return Err(write::Outcome::NotYet(l.pick("Pick a mode first", "先选一个模式").into()));
        }
        if !supported(id) {
            return Err(write::Outcome::NotYet(l.pick(WORDS[0].1, WORDS[0].2).into()));
        }
        if w.radio_mode == id {
            return Err(write::Outcome::NotYet(l.pick("The device is already in this mode", "设备现在就是这个模式").into()));
        }
        if !w.on {
            return Err(write::Outcome::NotYet(l.pick(WORDS[1].1, WORDS[1].2).into()));
        }
        Ok(w)
    })
}

pub async fn ask(State(app): State<Shared>, req: axum::extract::Request) -> impl IntoResponse {
    let ctx = crate::topbar::Ctx::of_request(&req, wifi_main::PATH);
    let l = ctx.lang;
    let body = axum::body::to_bytes(req.into_body(), 4 * 1024).await.unwrap_or_default();
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let id = v["_rm"].as_str().unwrap_or("");
    let html = match gate(&app, id, l) {
        Err(o) => area(l, ctx.remote, "", "", &write::Phase::Done(o)),
        Ok(w) => {
            let mut cf = confirm(id, &w, l);
            crate::follow::receipt_note(&mut cf, ctx.remote, l);
            let op_id = write::next_op_id();
            let set = format!("{}/radio/set?mode={id}&op={op_id}", wifi_main::PATH);
            area(l, ctx.remote, &set, &op_id, &write::Phase::Ask(cf))
        }
    };
    wifi_main::one(html)
}

#[derive(serde::Deserialize, Default)]
pub struct SetQuery {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    op: String,
}

pub async fn set(
    State(app): State<Shared>,
    Query(q): Query<SetQuery>,
    req: axum::extract::Request,
) -> impl IntoResponse {
    let ctx = crate::topbar::Ctx::of_request(&req, wifi_main::PATH);
    let (l, receipt) = (ctx.lang, ctx.remote != Via::Local);
    Sse::new(async_stream(move |tx| async move {
        let (id, op) = (q.mode, q.op);
        // checked again at the send
        if !wifi_main::valid_op(&op) {
            let _ = tx.send(patch(&done(l, write::Outcome::Unknown))).await;
            return;
        }
        if let Err(o) = gate(&app, &id, l) {
            let _ = tx.send(patch(&done(l, o))).await;
            return;
        }
        let pending = |t: String| area(l, Via::Local, "", &op, &write::Phase::Pending(t));
        if tx.send(patch(&pending(l.pick("Sending…", "正在发送…").into()))).await.is_err() {
            return;
        }
        let body = json!({"action": ACTION, "params": {"mode": id}, "source": "web", "op_id": op, "receipt": receipt});
        let changes = app.hub.watch();
        let (sent, reply) = match wifi_main::send(&app, &body, l).await {
            Ok(r) => r,
            Err(o) => {
                let _ = tx.send(patch(&done(l, o))).await;
                return;
            }
        };
        if reply["result"]["note"].as_str() == Some("no changes") && !reply["op"].is_object() {
            let o = write::Outcome::Applied(l.pick("The device is already in this mode", "设备现在就是这个模式").into());
            let _ = tx.send(patch(&done(l, o))).await;
            return;
        }
        let want = id.clone();
        let Some(f) = crate::follow::follow(
            &app, &tx, &op, changes, FOLLOW, Duration::ZERO, l, pending,
            move |st| wifi_main::current(st).is_some_and(|w| w.radio_mode == want),
        )
        .await
        else {
            return;
        };
        let o = crate::follow::outcome(&f, sent, applied(l), l);
        let _ = tx.send(patch(&area(l, Via::Local, "", &op, &write::Phase::Done(o)))).await;
    }))
}

fn applied(l: Lang) -> String {
    l.pick("Radio mode changed", "射频模式已切换").into()
}

/// Cancel / Esc, or the reply was lost because this browser was on the Wi-Fi that restarted.
pub async fn cancel(
    State(app): State<Shared>,
    Query(q): Query<CancelOp>,
    req: axum::extract::Request,
) -> impl IntoResponse {
    let ctx = crate::topbar::Ctx::of_request(&req, wifi_main::PATH);
    let l = ctx.lang;
    wifi_main::follow_lost(app, q, l, ctx.remote, "wf-radio", FOLLOW, applied(l))
}

#[cfg(test)]
mod tests;
