//! 扫码连接 (playability plan DR1-1, DR1-4, DR2-1, DR3-2, D16, D26, D27): long-press Home's
//! Wi-Fi cell and this drawer rises. It lists the APs the core can share (no password), one row
//! per QR (main 2.4G and 5G under one name and password are one row). 「显示二维码」 twice within
//! 5 s reads that AP's `WIFI:` string and password from the core, and the same drawer shows the QR,
//! the name and the password for 30 s (「再 30 秒」 restarts it). It closes on the countdown, 收起,
//! a tap outside, the screen going dark, or the AP's settings changing (rechecked every 5 s). On
//! close the password and the QR are gone: labels emptied, the QR object deleted, any read out
//! dropped. While they show, the debug captures skip them (D27: [`secret_shown`]).
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::{Ui, W};
use crate::cf;
use crate::data::wifi_share::{Fail, Share, ShareAp, ShareKey, ShareList};
use crate::kit::{self, BtnKind};
use crate::lang::tr;
use crate::logic::Arm;
use crate::lv::{self, sys, Obj};
use crate::theme::{t, uf};
use std::sync::atomic::{AtomicBool, Ordering};

/// tall enough for the QR, the name, a 63-character password on three lines and the countdown
const PANEL_H: i32 = 388;
const PW: i32 = W - 16;
const ROWS: usize = 4;
const ROW_Y: i32 = 46;
const ROW_H: i32 = 52;
const QR: i32 = 220;
/// the two-step confirm's window
pub const ARM_MS: u32 = 5000;
/// shown this long, and again per 「再 30 秒」
pub const SHOW_MS: u32 = 30_000;
/// while shown, the list is read again this often: settings changed = close
pub const CHECK_MS: u32 = 5000;

/// The QR and the password are on screen (device.rs: no fb dump, no `--texts`, no `--png` of them).
static SECRET: AtomicBool = AtomicBool::new(false);

pub fn secret_shown() -> bool {
    SECRET.load(Ordering::Relaxed)
}

/// Objects that may hold the password or the QR: device.rs `--texts` skips them.
pub const SECRET_FLAG: sys::lv_obj_flag_t::Type = sys::lv_obj_flag_t::LV_OBJ_FLAG_USER_1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Closed,
    /// reading the list (正在读取…)
    Loading,
    /// choosing (the first tap arms: `arm`)
    List,
    /// the confirmed AP's key is being read
    Reading,
    /// the QR is up
    Shown,
}

/// One row: the APs that make the same QR (or one AP that cannot be shared).
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// indexes into the list's aps
    pub aps: Vec<usize>,
    pub share: bool,
}

/// Rows from the list: shareable APs with the same `qr` in one row, in the core's order.
pub fn groups(l: &ShareList) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for (i, a) in l.aps.iter().enumerate() {
        if a.share && !a.qr.is_empty()
            && let Some(g) = out.iter_mut().find(|g| g.share && l.aps[g.aps[0]].qr == a.qr)
        {
            g.aps.push(i);
            continue;
        }
        out.push(Group { aps: vec![i], share: a.share });
    }
    out.truncate(ROWS);
    out
}

fn kind_text(a: &ShareAp) -> &'static str {
    if a.kind == "guest" { tr("访客网") } else { tr("主网") }
}

/// Why an AP cannot be shared, as the row says it.
pub fn why_text(why: &str) -> &'static str {
    match why {
        "wifi_off" => tr("Wi-Fi 关着"),
        "radio_off" | "off" => tr("关着"),
        "unsupported_encryption" => tr("加密方式不能扫码"),
        "no_password" => tr("没有设密码"),
        "applying" => tr("正在套用设置"),
        "not_running" => tr("已停"),
        _ => tr("不能分享"),
    }
}

/// The bands of a row: "2.4G+5G".
fn bands(l: &ShareList, g: &Group) -> String {
    g.aps.iter().map(|&i| l.aps[i].band.as_str()).collect::<Vec<_>>().join("+")
}

/// A row's second line: 「主网 2.4G+5G」, 「访客网 2.4G · 状态未确认」, 「主网 5G · 已停」.
pub fn row_sub(l: &ShareList, g: &Group) -> String {
    let a = &l.aps[g.aps[0]];
    let mut s = format!("{} {}", kind_text(a), bands(l, g));
    if !g.share {
        s += " · ";
        s += why_text(&a.why);
    } else {
        if a.open {
            s += " · ";
            s += tr("无密码");
        }
        if g.aps.iter().any(|&i| l.aps[i].running == "unknown") {
            s += " · ";
            s += tr("状态未确认");
        }
    }
    s
}

#[derive(Default)]
pub struct Drawer {
    pub sheet: kit::Sheet,
    title: Obj,
    rows: [Obj; ROWS],
    row_t: [Obj; ROWS],
    row_s: [Obj; ROWS],
    msg: Obj,
    btn: Obj,
    btn_l: Obj,
    qr_box: Obj,
    /// the lv_qrcode: made when shown, deleted on close (its bitmap is the password too)
    qr: Obj,
    qr_none: Obj,
    name: Obj,
    pw: Obj,
    count: Obj,
    more: Obj,

    pub stage: Stage,
    list: Option<ShareList>,
    fail: Option<Fail>,
    /// the row chosen (an index into groups())
    sel: Option<usize>,
    arm: Arm,
    /// the warning over the button (▲ 读不到密码…), cleared by the next choice
    note: String,
    /// the ask whose answer counts (a later ask or a close voids it)
    ask: Option<u32>,
    /// shown: which AP and its fingerprint
    shown_id: String,
    shown_rev: String,
    until: u32,
    checked: u32,
}

unsafe extern "C" fn share_cancel_cb(_e: *mut sys::lv_event_t) {
    super::with(|u| u.share_close());
}

unsafe extern "C" fn share_row_cb(e: *mut sys::lv_event_t) {
    // SAFETY: LVGL's event
    let i = unsafe { lv::event_user(e) };
    super::with(|u| u.share_pick(i));
}

unsafe extern "C" fn share_btn_cb(_e: *mut sys::lv_event_t) {
    super::with(|u| u.share_button());
}

unsafe extern "C" fn share_more_cb(_e: *mut sys::lv_event_t) {
    super::with(|u| {
        u.sh.until = lv::tick_get().wrapping_add(SHOW_MS);
        u.share_count_paint();
    });
}

/// Home's Wi-Fi cell, held (kit::long_press).
pub(super) fn share_long(_user: usize) {
    super::with(|u| u.share_open());
}

impl Ui {
    pub(super) fn build_share(&mut self) {
        let th = t();
        let f = uf();
        let s = kit::sheet(PANEL_H, Some(share_cancel_cb));
        let sh = &mut self.sh;
        sh.title = kit::label(s.panel, f.cj17b, th.t1, 16, 14, tr("扫码连接"));
        for i in 0..ROWS {
            let r = kit::bx(s.panel, 8, ROW_Y + i as i32 * ROW_H, PW - 16, ROW_H - 4, th.track, kit::R_OPT);
            kit::tappable(r, Some(share_row_cb), i);
            sh.row_t[i] = kit::label_w(r, f.cj15b, th.t1, 12, 4, PW - 40, false, "");
            sh.row_s[i] = kit::label_w(r, f.cj12, th.t2, 12, 26, PW - 40, false, "");
            sh.rows[i] = r;
        }
        sh.msg = kit::label_w(s.panel, f.cj13, th.t2, 16, ROW_Y + ROWS as i32 * ROW_H + 2, PW - 32, false, "");
        sh.msg.set_long_mode(lv::LV_LABEL_LONG_MODE_DOTS);
        let (b, bl) = kit::button(s.panel, 16, PANEL_H - 14 - 44, PW - 32, 44, tr("显示二维码"), BtnKind::Primary, Some(share_btn_cb), 0);
        (sh.btn, sh.btn_l) = (b, bl);

        // shown: white under the QR whatever the theme (CEO review)
        sh.qr_box = kit::bx(s.panel, (PW - QR) / 2, 12, QR, QR, 0xffffff, 12);
        sh.qr_box.add_flag(SECRET_FLAG);
        sh.qr_none = kit::label_w(s.panel, f.cj15, th.warn_t, 16, 20, PW - 32, true, tr("名称或密码太长，只能手动输入"));
        sh.name = kit::label_w(s.panel, f.cj17b, th.t1, 16, QR + 18, PW - 32, false, "");
        sh.name.set_long_mode(lv::LV_LABEL_LONG_MODE_DOTS);
        sh.pw = kit::label_w(s.panel, f.cj15, th.t1, 16, QR + 44, PW - 32, true, "");
        sh.pw.add_flag(SECRET_FLAG);
        sh.count = kit::label_w(s.panel, f.cj13, th.t2, 16, PANEL_H - 14 - 30, PW - 32 - 90, false, "");
        let more = kit::bx(s.panel, PW - 16 - 88, PANEL_H - 14 - 40, 88, 40, th.glass, 12);
        more.set_style_bg_opa(lv::OPA_TRANSP, 0);
        let ml = kit::label(more, f.cj15b, th.acc_t, 0, 0, tr("再 30 秒"));
        ml.align(lv::LV_ALIGN_RIGHT_MID, 0, 0);
        kit::tappable(more, Some(share_more_cb), 0);
        sh.more = more;
        sh.sheet = s;
        self.share_layout(false);
    }

    pub fn share_open_now(&self) -> bool {
        self.sh.stage != Stage::Closed
    }

    /// The long press: the drawer up, the list being read (D16 正在读取…).
    pub fn share_open(&mut self) {
        if self.sh.sheet.scrim.is_null() || self.sh.stage != Stage::Closed {
            return;
        }
        if self.power_menu_visible() {
            self.power_menu_set(false);
        }
        self.exit_menu_set(false);
        let sh = &mut self.sh;
        sh.stage = Stage::Loading;
        sh.list = None;
        sh.fail = None;
        sh.sel = None;
        sh.arm.clear();
        sh.note.clear();
        self.share_ask(None);
        self.share_layout(false);
        self.share_list_paint();
        kit::sheet_show(&self.sh.sheet, true);
        self.update_tabs();
    }

    /// Close and forget: the password, the QR and any read out (every way out comes here).
    pub fn share_close(&mut self) {
        if self.sh.stage == Stage::Closed {
            return;
        }
        self.src.wifi_share_drop();
        let sh = &mut self.sh;
        sh.stage = Stage::Closed;
        sh.ask = None;
        sh.list = None;
        sh.arm.clear();
        sh.shown_id.clear();
        sh.shown_rev.clear();
        self.share_forget();
        kit::sheet_show(&self.sh.sheet, false);
        self.update_tabs();
    }

    /// The QR deleted and the labels emptied (never through set(): no cached copy).
    fn share_forget(&mut self) {
        let sh = &mut self.sh;
        if !sh.qr.is_null() {
            // SAFETY: our lv_qrcode, on the LVGL thread
            unsafe { sys::lv_obj_delete(sh.qr.0) };
            sh.qr = Obj::default();
        }
        sh.pw.set_text("");
        sh.name.set_text("");
        SECRET.store(false, Ordering::Relaxed);
    }

    fn share_ask(&mut self, ap: Option<&str>) {
        let n = self.src.wifi_share_ask(ap);
        self.sh.ask = n;
        if n.is_none() {
            // no worker: the same as no answer
            self.share_answer(match ap {
                None => Share::List(Err(Fail::Unreachable)),
                Some(_) => Share::Key(Err(Fail::Unreachable)),
            });
        }
    }

    pub fn share_pick(&mut self, i: usize) {
        let ok = self.sh.list.as_ref().is_some_and(|l| groups(l).get(i).is_some_and(|g| g.share));
        if !ok || !matches!(self.sh.stage, Stage::List) {
            return;
        }
        self.sh.sel = Some(i);
        self.sh.arm.clear();
        self.sh.note.clear();
        self.share_list_paint();
    }

    pub fn share_button(&mut self) {
        let now = lv::tick_get();
        match self.sh.stage {
            Stage::List => {}
            _ => return,
        }
        // a failed read: the button reads again
        if self.sh.list.is_none() {
            self.sh.stage = Stage::Loading;
            self.sh.fail = None;
            self.share_ask(None);
            self.share_list_paint();
            return;
        }
        let Some(id) = self.share_sel_id() else { return };
        if !self.sh.arm.tap(0, now, ARM_MS) {
            self.sh.note.clear();
            self.share_list_paint();
            return;
        }
        self.sh.stage = Stage::Reading;
        self.share_ask(Some(&id));
        self.share_list_paint();
    }

    fn share_sel_id(&self) -> Option<String> {
        let l = self.sh.list.as_ref()?;
        let g = groups(l).into_iter().nth(self.sh.sel?)?;
        g.share.then(|| l.aps[g.aps[0]].id.clone())
    }

    /// The refresh tick (only while open): answers in, the confirm's and the countdown's time,
    /// the 5 s recheck, and close on a dark screen.
    pub(super) fn share_refresh(&mut self) {
        if self.sh.stage == Stage::Closed {
            return;
        }
        if !self.bl_is_on() {
            self.share_close();
            return;
        }
        while let Some((n, r)) = self.src.wifi_share_take() {
            if Some(n) == self.sh.ask {
                self.sh.ask = None;
                self.share_answer(r);
            }
            // anything else: an ask this drawer no longer waits for (CX10)
        }
        let now = lv::tick_get();
        match self.sh.stage {
            Stage::List => {
                if self.sh.arm.expire(now, ARM_MS) {
                    self.share_list_paint();
                }
            }
            Stage::Shown => {
                if now.wrapping_sub(self.sh.until) < u32::MAX / 2 {
                    self.share_close();
                    return;
                }
                if self.sh.ask.is_none() && now.wrapping_sub(self.sh.checked) >= CHECK_MS {
                    self.sh.checked = now;
                    self.share_ask(None);
                }
                self.share_count_paint();
            }
            _ => {}
        }
    }

    fn share_answer(&mut self, r: Share) {
        match (self.sh.stage, r) {
            (Stage::Loading | Stage::List, Share::List(r)) => {
                match r {
                    Ok(l) => {
                        let gs = groups(&l);
                        // keep the choice when it is still shareable, else the first that is
                        let keep = self.sh.sel.filter(|&i| gs.get(i).is_some_and(|g| g.share));
                        self.sh.sel = keep.or_else(|| gs.iter().position(|g| g.share));
                        self.sh.list = Some(l);
                        self.sh.fail = None;
                    }
                    Err(e) => {
                        self.sh.list = None;
                        self.sh.fail = Some(e);
                        self.sh.sel = None;
                    }
                }
                self.sh.stage = Stage::List;
                self.share_list_paint();
            }
            (Stage::Reading, Share::Key(Ok(k))) => self.share_show(k),
            (Stage::Reading, r) => {
                let stopped = matches!(&r, Share::Key(Err(Fail::Code(c))) if c == "not_running" || c == "off" || c == "radio_off");
                let what = self
                    .sh
                    .list
                    .as_ref()
                    .zip(self.sh.sel)
                    .and_then(|(l, i)| groups(l).get(i).map(|g| bands(l, g)))
                    .unwrap_or_default();
                self.sh.note = if stopped {
                    String::from_utf8_lossy(&cf!(tr("▲ %s 刚停了，换一个"), &what)).into_owned()
                } else {
                    tr("▲ 读不到密码，再试一次").to_string()
                };
                self.sh.arm.clear();
                // read the list again: what stopped shows as stopped
                self.sh.stage = Stage::Loading;
                self.share_ask(None);
                if self.sh.stage == Stage::Loading {
                    self.share_list_paint();
                }
            }
            (Stage::Shown, Share::List(Ok(l))) => {
                // settings changed or the AP stopped: close without a word (DR2-1)
                let same = l.aps.iter().any(|a| a.id == self.sh.shown_id && a.share && a.rev == self.sh.shown_rev);
                if !same {
                    self.share_close();
                }
            }
            // a recheck that failed keeps it up; anything else is not for this stage
            _ => {}
        }
    }

    fn share_show(&mut self, k: ShareKey) {
        let Some(id) = self.share_sel_id() else {
            self.share_close();
            return;
        };
        let now = lv::tick_get();
        let sh = &mut self.sh;
        sh.stage = Stage::Shown;
        sh.shown_id = id;
        sh.shown_rev = k.rev.clone();
        sh.until = now.wrapping_add(SHOW_MS);
        sh.checked = now;
        SECRET.store(true, Ordering::Relaxed);
        // SAFETY: LVGL objects on the LVGL thread; the uri is passed with its length
        let ok = unsafe {
            let q = sys::lv_qrcode_create(sh.qr_box.0);
            sys::lv_qrcode_set_size(q, QR);
            sys::lv_qrcode_set_dark_color(q, lv::color(0x000000));
            sys::lv_qrcode_set_light_color(q, lv::color(0xffffff));
            sys::lv_qrcode_set_quiet_zone(q, true);
            sh.qr = Obj(q);
            sh.qr.add_flag(SECRET_FLAG);
            sys::lv_qrcode_update(q, k.uri.as_ptr().cast(), k.uri.len() as u32) == sys::lv_result_t::LV_RESULT_OK
        };
        if !ok {
            self.share_forget_qr();
        }
        let sh = &mut self.sh;
        sh.name.set_text(&k.ssid);
        let pw = if k.password.is_empty() {
            tr("没有密码，直接连").to_string()
        } else {
            String::from_utf8_lossy(&cf!(tr("密码 %s"), &k.password)).into_owned()
        };
        sh.pw.set_text(&pw);
        // two lines at most: a 63-character password wraps, never cut short
        drop(k);
        self.share_layout(true);
        kit::show(self.sh.qr_box, ok);
        kit::show(self.sh.qr_none, !ok);
        // no QR: the name and the password move up into its place
        let top = if ok { QR + 18 } else { 60 };
        self.sh.name.set_y(top);
        self.sh.pw.set_y(top + 26);
        // only past what WPA allows (63 characters) can it run into the countdown: clipped there
        self.sh.pw.set_height(if ok { lv::SIZE_CONTENT } else { PANEL_H - 14 - 44 - top - 26 });
        self.share_count_paint();
    }

    fn share_forget_qr(&mut self) {
        if !self.sh.qr.is_null() {
            // SAFETY: our lv_qrcode, on the LVGL thread
            unsafe { sys::lv_obj_delete(self.sh.qr.0) };
            self.sh.qr = Obj::default();
        }
    }

    fn share_count_paint(&mut self) {
        let left = self.sh.until.wrapping_sub(lv::tick_get());
        let s = if left > SHOW_MS + 1000 { 0 } else { left.div_ceil(1000) };
        let l = self.sh.count;
        self.set(l, cf!(tr("用相机扫码 · %d 秒后收起"), s as i32));
    }

    /// List or QR: which half of the drawer shows.
    fn share_layout(&mut self, shown: bool) {
        let sh = &self.sh;
        for o in [sh.title, sh.msg, sh.btn] {
            kit::show(o, !shown);
        }
        for o in sh.rows {
            kit::show(o, false);
        }
        for o in [sh.qr_box, sh.qr_none, sh.name, sh.pw, sh.count, sh.more] {
            kit::show(o, shown);
        }
        let c = sh.sheet.cancel_l;
        self.set(c, if shown { tr("收起") } else { tr("取消") });
    }

    /// The list half from the state.
    fn share_list_paint(&mut self) {
        let th = t();
        let now = lv::tick_get();
        let stage = self.sh.stage;
        let gs = self.sh.list.as_ref().map(groups).unwrap_or_default();
        let on = self.sh.list.as_ref().is_some_and(|l| l.on);
        for i in 0..ROWS {
            let (r, rt, rs) = (self.sh.rows[i], self.sh.row_t[i], self.sh.row_s[i]);
            let Some(g) = gs.get(i) else {
                kit::show(r, false);
                continue;
            };
            let l = self.sh.list.as_ref().expect("groups come from the list");
            let a = &l.aps[g.aps[0]];
            let ssid = if a.ssid.is_empty() { tr("（没有名称）").to_string() } else { a.ssid.clone() };
            let sub = row_sub(l, g);
            let sel = self.sh.sel == Some(i) && on;
            self.set(rt, ssid);
            self.set(rs, sub);
            kit::show(r, true);
            kit::bg(r, if sel { th.acc_s } else { th.track });
            if g.share && on {
                r.add_flag(lv::LV_OBJ_FLAG_CLICKABLE);
            } else {
                r.remove_flag(lv::LV_OBJ_FLAG_CLICKABLE);
            }
            kit::text_color(rt, if g.share && on { th.t1 } else { th.t3 });
            kit::text_color(rs, if g.share && on { th.t2 } else { th.t3 });
        }
        let armed = stage == Stage::List && self.sh.arm.live(0, now, ARM_MS);
        let can = stage == Stage::List && on && self.sh.sel.is_some();
        let (msg, warn): (String, bool) = if !self.sh.note.is_empty() {
            (self.sh.note.clone(), true)
        } else if let Some(e) = &self.sh.fail {
            let s = match e {
                Fail::Old => tr("core 版本太旧，不支持扫码连接"),
                _ => tr("读不到网络设置"),
            };
            (s.to_string(), true)
        } else if self.sh.list.is_some() && !on {
            (tr("Wi-Fi 关着，先在 Wi-Fi 页打开").to_string(), false)
        } else if armed {
            (tr("屏幕上会显示密码和二维码").to_string(), false)
        } else if self.sh.list.as_ref().is_some_and(|l| l.applying) && !can {
            (tr("正在套用设置，稍等").to_string(), false)
        } else if self.sh.list.is_some() && self.sh.sel.is_none() {
            (tr("没有能分享的网络").to_string(), false)
        } else {
            (String::new(), false)
        };
        let m = self.sh.msg;
        self.set(m, msg);
        kit::text_color(m, if warn { th.warn_t } else { th.t2 });
        let (b, bl) = (self.sh.btn, self.sh.btn_l);
        let (text, kind, live) = match stage {
            Stage::Loading | Stage::Reading => (tr("正在读取…"), BtnKind::Plain, false),
            _ if self.sh.list.is_none() => (tr("再试一次"), BtnKind::Primary, true),
            _ if armed => (tr("再按一次显示"), BtnKind::Armed, true),
            _ => (tr("显示二维码"), if can { BtnKind::Primary } else { BtnKind::Plain }, can),
        };
        self.set(bl, text);
        kit::button_kind(b, bl, kind);
        if !live {
            kit::text_color(bl, th.t3);
            b.remove_flag(lv::LV_OBJ_FLAG_CLICKABLE);
        } else {
            b.add_flag(lv::LV_OBJ_FLAG_CLICKABLE);
        }
    }

    /// The harness's view: the confirm button and its text, whether a QR object exists.
    pub fn share_probe(&self) -> (Obj, Vec<u8>, bool) {
        (self.sh.btn, self.sh.btn_l.text(), !self.sh.qr.is_null())
    }

    /// Before a capture leaves the process (device.rs `--texts`, `--png`): close the drawer.
    pub fn share_redact(&mut self) {
        self.share_close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ap(id: &str, kind: &str, band: &str, share: bool, why: &str, qr: &str, running: &str) -> ShareAp {
        ShareAp {
            id: id.into(),
            kind: kind.into(),
            band: band.into(),
            ssid: format!("Fake-{kind}"),
            share,
            why: why.into(),
            qr: qr.into(),
            running: running.into(),
            rev: format!("r-{id}"),
            ..Default::default()
        }
    }

    #[test]
    fn one_row_per_qr() {
        let l = ShareList {
            on: true,
            applying: false,
            aps: vec![
                ap("main_2g", "main", "2.4G", true, "", "q1", "yes"),
                ap("main_5g", "main", "5G", true, "", "q1", "yes"),
                ap("guest_2g", "guest", "2.4G", true, "", "q2", "unknown"),
                ap("guest_5g", "guest", "5G", false, "off", "", "no"),
            ],
        };
        let g = groups(&l);
        assert_eq!(g, vec![
            Group { aps: vec![0, 1], share: true },
            Group { aps: vec![2], share: true },
            Group { aps: vec![3], share: false },
        ]);
        assert_eq!(row_sub(&l, &g[0]), "主网 2.4G+5G");
        assert_eq!(row_sub(&l, &g[1]), "访客网 2.4G · 状态未确认");
        assert_eq!(row_sub(&l, &g[2]), "访客网 5G · 关着");
    }

    #[test]
    fn a_stopped_5g_is_its_own_grey_row() {
        let l = ShareList {
            on: true,
            applying: false,
            aps: vec![ap("main_2g", "main", "2.4G", true, "", "q1", "yes"), ap("main_5g", "main", "5G", false, "not_running", "", "no")],
        };
        let g = groups(&l);
        assert_eq!(g.len(), 2);
        assert_eq!(row_sub(&l, &g[1]), "主网 5G · 已停");
        // two unshareable APs never merge (no qr)
        let l = ShareList {
            on: false,
            applying: false,
            aps: vec![ap("main_2g", "main", "2.4G", false, "wifi_off", "", "no"), ap("main_5g", "main", "5G", false, "wifi_off", "", "no")],
        };
        assert_eq!(groups(&l).len(), 2);
    }

    #[test]
    fn every_reason_has_words() {
        for w in ["wifi_off", "radio_off", "off", "unsupported_encryption", "no_password", "applying", "not_running"] {
            assert_ne!(why_text(w), why_text("something new"), "{w}");
        }
    }
}
