//! 去广告 (opened from 系统): the state, switch, pause and resume, and what it cannot block. Every
//! write restarts DNS, so each takes two taps (DESIGN.md §4). Every tap answers at once on the
//! page; the write itself runs off the screen thread.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::cellular::nz;
use super::{Sub, Ui};
use crate::cf;
use crate::data::adblock::Info;
use crate::kit::{self, BtnKind, CARD_W, MARGIN, PAD, ROW_H, TAB_PAD};
use crate::lang::{n_, tr};
use crate::lv::{self, sys, Obj};
use crate::theme::{t, uf};
use crate::trc;

const ARM_MS: u32 = 5000;
const BTN_H: i32 = 44;
const HEAD_H: i32 = 76;
const FACTS: [&str; 4] = [n_("规则表"), n_("更新于"), n_("路由器直接回答"), n_("写死的 DNS")];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tap {
    Main,
    Off,
    Pause10,
    Pause60,
    Morning,
}

const TAPS: [Tap; 5] = [Tap::Main, Tap::Off, Tap::Pause10, Tap::Pause60, Tap::Morning];

/// What the main button does in this state: (label, the body).
pub fn main_button(i: &Info) -> Option<(&'static str, &'static str)> {
    match i.state.as_str() {
        "off" => Some((n_("开启去广告"), r#"{"action":"on"}"#)),
        "paused" => Some((n_("现在恢复"), r#"{"action":"resume"}"#)),
        "norules" if !i.away && !i.fetching => Some((n_("现在下载规则表"), r#"{"action":"refresh"}"#)),
        _ => None,
    }
}

fn hhmm(epoch: i64) -> String {
    format!("{:02}:{:02}", epoch.rem_euclid(86400) / 3600, epoch.rem_euclid(3600) / 60)
}

/// The big line and the one under it.
pub fn head(i: &Info) -> (String, String) {
    let (a, b): (String, &str) = match i.state.as_str() {
        "active" => (tr("正在拦截广告").into(), tr("全屋设备都生效")),
        "paused" => (cf_str(tr("暂停到 %s"), &hhmm(i.pause_until)), tr("到点自动恢复")),
        "norules" => (
            tr("规则表未下载").into(),
            if i.away {
                tr("漫游或境外时不下载")
            } else if i.fetching {
                tr("正在下载，大约一分钟")
            } else {
                tr("下载好之前不拦任何东西")
            },
        ),
        "safe" => (tr("安全模式下停用").into(), ""),
        _ => (trc!("去广告", "未开启").into(), tr("在路由器上拦广告和追踪")),
    };
    (a, b.into())
}

fn cf_str(fmt: &str, v: &str) -> String {
    fmt.replacen("%s", v, 1)
}

fn age(secs: i64) -> String {
    let s = secs.max(0);
    if s < 3600 {
        String::from_utf8_lossy(&cf!(tr("%ld 分钟前"), s / 60)).into_owned()
    } else if s < 86400 {
        String::from_utf8_lossy(&cf!(tr("%ld 小时前"), s / 3600)).into_owned()
    } else {
        String::from_utf8_lossy(&cf!(tr("%ld 天前"), s / 86400)).into_owned()
    }
}

/// The four fact rows.
pub fn facts(i: &Info) -> [String; 4] {
    let dash = || "—".to_owned();
    [
        if i.rules > 0 { String::from_utf8_lossy(&cf!(tr("%ld 个域名"), i.rules)).into_owned() } else { tr("未下载").into() },
        if i.updated > 0 { age(i.now - i.updated) } else { dash() },
        // an upper bound on what was blocked: dnsmasq's own answers, blocked or not
        if i.on { String::from_utf8_lossy(&cf!(tr("%ld 次"), i.local_answers)).into_owned() } else { dash() },
        if i.on { if i.forced_dns { tr("已转给路由器") } else { tr("没有转") }.into() } else { dash() },
    ]
}

/// The 系统 page's one word beside the entry.
pub fn entry_word(i: Option<&Info>) -> &'static str {
    match i.map(|i| i.state.as_str()) {
        Some("active") => trc!("去广告", "开"),
        Some("off") => trc!("去广告", "关"),
        Some("paused") => tr("暂停中"),
        Some("norules") => tr("等规则表"),
        Some("safe") => tr("停用"),
        _ => "",
    }
}

#[derive(Default)]
pub struct AdPage {
    state: Obj,
    sub: Obj,
    btn: [(Obj, Obj); 5],
    facts: [Obj; 4],
    armed: Option<(u32, Tap)>,
    /// a line that stays a few seconds (why a tap did nothing)
    note: Option<(u32, &'static str)>,
    key: String,
}

unsafe extern "C" fn tap_cb(e: *mut sys::lv_event_t) {
    // SAFETY: LVGL's event
    let i = unsafe { lv::event_user(e) };
    super::with(|u| u.adblock_tap(TAPS[i]));
}

impl Ui {
    pub(super) fn build_sub_adblock(&mut self, p: Obj) {
        let th = t();
        let f = uf();
        let sc = kit::scroll(p, 0, super::SUB_VIEW, super::SUB_VIEW);
        let mut a = AdPage::default();
        let mut y = 6;
        let c = kit::card(sc, MARGIN, y, CARD_W, HEAD_H);
        a.state = kit::label_w(c, f.cj17b, th.t1, PAD, 14, CARD_W - 2 * PAD, false, "");
        a.sub = kit::label_w(c, f.cj12, th.t3, PAD, 46, CARD_W - 2 * PAD, false, "");
        y += HEAD_H + 10;
        // the main button and the three pauses share one row: one or the other shows
        let third = (CARD_W - 16) / 3;
        a.btn[Tap::Main as usize] = kit::button(sc, MARGIN, y, CARD_W, BTN_H, "", BtnKind::Primary, Some(tap_cb), Tap::Main as usize);
        for (n, (tap, text)) in [(Tap::Pause10, tr("停 10 分钟")), (Tap::Pause60, tr("停 1 小时")), (Tap::Morning, tr("停到明早"))].into_iter().enumerate() {
            let x = MARGIN + n as i32 * (third + 8);
            a.btn[tap as usize] = kit::button(sc, x, y, third, BTN_H, text, BtnKind::Plain, Some(tap_cb), tap as usize);
        }
        y += BTN_H + 10;
        a.btn[Tap::Off as usize] = kit::button(sc, MARGIN, y, CARD_W, BTN_H, "", BtnKind::Plain, Some(tap_cb), Tap::Off as usize);
        y += BTN_H + 10;
        for (b, _) in a.btn {
            kit::show(b, false);
        }
        let c = kit::card(sc, MARGIN, y, CARD_W, FACTS.len() as i32 * ROW_H);
        for (n, k) in FACTS.into_iter().enumerate() {
            a.facts[n] = kit::row(c, n as i32 * ROW_H, tr(k), n == 0);
            a.facts[n].set_style_text_font(f.cj14, 0);
        }
        y += FACTS.len() as i32 * ROW_H + 10;
        kit::section(sc, y, tr("拦不到的情况"));
        y += 20;
        let note = kit::card(sc, MARGIN, y, CARD_W, 112);
        kit::label_w(
            note,
            f.cj12,
            th.t2,
            PAD,
            10,
            CARD_W - 2 * PAD,
            true,
            tr("加密 DNS（私密中继、私人 DNS、DoH），和内容同一个域名的广告，以及走 IPv6 发给自选服务器的查询。"),
        );
        y += 112;
        kit::scroll_extent(sc, y + TAB_PAD / 4);
        self.adblock = a;
    }

    fn adblock_tap(&mut self, tap: Tap) {
        let now = lv::tick_get();
        let v = self.src.adblock();
        if v.busy {
            self.adblock.note = Some((nz(now), n_("上一步还在进行")));
            self.adblock_paint();
            return;
        }
        let Some(i) = v.info else { return };
        let body = match tap {
            Tap::Main => match main_button(i) {
                Some((_, body)) => body,
                None => return,
            },
            Tap::Off => r#"{"action":"off"}"#,
            Tap::Pause10 => r#"{"action":"pause","minutes":10}"#,
            Tap::Pause60 => r#"{"action":"pause","minutes":60}"#,
            Tap::Morning => r#"{"action":"pause","until":"morning"}"#,
        };
        self.adblock.note = None;
        if !self.adblock.armed.is_some_and(|(at, t)| t == tap && now.wrapping_sub(at) < ARM_MS) {
            self.adblock.armed = Some((nz(now), tap));
        } else {
            self.adblock.armed = None;
            if !self.src.adblock_ask(body) {
                self.adblock.note = Some((nz(now), n_("没发出去，再点一次")));
            }
        }
        self.adblock_paint();
    }

    /// Each refresh while the page is up, and after a tap.
    pub(super) fn adblock_paint(&mut self) {
        let th = t();
        let now = lv::tick_get();
        let a = &mut self.adblock;
        if a.armed.is_some_and(|(at, _)| now.wrapping_sub(at) >= ARM_MS) {
            a.armed = None;
        }
        if a.note.is_some_and(|(at, _)| now.wrapping_sub(at) >= ARM_MS) {
            a.note = None;
        }
        let v = self.src.adblock();
        let a = &self.adblock;
        let (title, mut sub) = match v.info {
            Some(i) => head(i),
            None if v.read => (tr("读不到去广告").to_owned(), tr("核心版本太旧或没有回应").to_owned()),
            None => (tr("正在读取…").to_owned(), String::new()),
        };
        let mut col = th.t3;
        if let Some((_, n)) = a.note {
            (sub, col) = (tr(n).into(), th.warn_t);
        } else if v.busy {
            (sub, col) = (tr("正在应用，DNS 会停几秒").into(), th.acc_t);
        } else if let Some((_, tap)) = a.armed {
            let what = match tap {
                Tap::Off => tr("关掉后不再拦广告，DNS 会停几秒"),
                Tap::Main => tr("DNS 会停几秒"),
                _ => tr("暂停期间不拦广告，DNS 会停几秒"),
            };
            (sub, col) = (what.into(), th.warn_t);
        } else if v.failed {
            (sub, col) = (tr("没改成，再点一次试试").into(), th.bad_t);
        }
        let main = v.info.and_then(main_button);
        let active = v.info.is_some_and(|i| i.state == "active");
        let on = v.info.is_some_and(|i| i.on && i.state != "safe");
        let armed = a.armed.map(|(_, t)| t);
        let lines = v.info.map(facts);
        let key = format!("{title}|{sub}|{col}|{}|{active}|{on}|{armed:?}|{}|{lines:?}", main.map_or("", |m| m.0), v.busy);
        if key == a.key {
            return;
        }
        a.state.set_text(&title);
        a.sub.set_text(&sub);
        kit::text_color(a.sub, col);
        let (mb, ml) = a.btn[Tap::Main as usize];
        kit::show(mb, main.is_some());
        if let Some((label, _)) = main {
            let arm = armed == Some(Tap::Main);
            kit::button_kind(mb, ml, if arm { BtnKind::Armed } else { BtnKind::Primary });
            ml.set_text(if v.busy { tr("正在应用…") } else if arm { tr("再点一次确认") } else { tr(label) });
        }
        for (tap, text) in [(Tap::Pause10, n_("停 10 分钟")), (Tap::Pause60, n_("停 1 小时")), (Tap::Morning, n_("停到明早"))] {
            let (b, l) = a.btn[tap as usize];
            kit::show(b, active);
            let arm = armed == Some(tap);
            kit::button_kind(b, l, if arm { BtnKind::Armed } else { BtnKind::Plain });
            l.set_text(if arm { tr("再点确认") } else { tr(text) });
        }
        let (ob, ol) = a.btn[Tap::Off as usize];
        kit::show(ob, on);
        let arm = armed == Some(Tap::Off);
        kit::button_kind(ob, ol, if arm { BtnKind::Armed } else { BtnKind::Plain });
        ol.set_text(if arm { tr("再点一次确认关闭") } else { tr("关闭去广告") });
        for (n, l) in a.facts.into_iter().enumerate() {
            l.set_text(lines.as_ref().map_or("—", |x| x[n].as_str()));
        }
        self.adblock.key = key;
    }

    /// The 系统 page's entry word.
    pub(super) fn adblock_entry_paint(&mut self) {
        let word = entry_word(self.src.adblock().info);
        self.set(self.tile_sub[Sub::Adblock as usize], word);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn i(state: &str) -> Info {
        Info { state: state.into(), on: state != "off", pause_until: 8 * 3600 + 5 * 60, rules: 166_376, updated: 100, now: 100 + 2 * 86400, local_answers: 7, forced_dns: true, ..Info::default() }
    }

    #[test]
    fn each_state_says_itself_and_offers_one_main_thing() {
        crate::lang::set_en(false);
        assert_eq!(head(&i("norules")).0, "规则表未下载");
        assert_eq!(head(&i("paused")).0, "暂停到 08:05");
        assert_eq!(main_button(&i("off")).map(|m| m.0), Some("开启去广告"));
        assert_eq!(main_button(&i("paused")).map(|m| m.0), Some("现在恢复"));
        assert_eq!(main_button(&i("active")), None);
        assert_eq!(main_button(&Info { away: true, ..i("norules") }), None);
        assert_eq!(facts(&i("active"))[1], "2 天前");
        assert_eq!(facts(&i("off"))[2], "—");
    }

    #[test]
    fn english_has_every_line() {
        crate::lang::set_en(true);
        let cjk = |s: &str| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        for s in ["off", "active", "paused", "norules", "safe"] {
            let x = i(s);
            let (a, b) = head(&x);
            assert!(!cjk(&a) && !cjk(&b), "{s}: {a} {b}");
            assert!(facts(&x).iter().all(|l| !cjk(l)), "{s}");
            assert!(main_button(&x).is_none_or(|m| !cjk(tr(m.0))), "{s}");
            assert!(!cjk(entry_word(Some(&x))), "{s}");
        }
        for f in FACTS {
            assert!(!cjk(tr(f)), "{f}");
        }
        crate::lang::set_en(false);
    }
}
