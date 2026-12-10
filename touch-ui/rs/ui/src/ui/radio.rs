//! 射频模式 on the Wi-Fi page: the 热点 card's row, the sheet that lists the ten modes, the confirm,
//! and the following of the switch to its end (core's `wifi.radio_mode`, a transaction on
//! `wifi.radio`: it restarts Wi-Fi, waits for the new networks and puts the old ones back when they
//! do not start). The rules and the words are in radio_mode.rs.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::Ui;
use super::cellular::nz;
use crate::kit::{self, BtnKind, PAD, Sheet, W};
use crate::lang::{self, tr};
use crate::lv::{self, Obj, sys};
use crate::radio_mode::{self as rm, Follow, Gate, Verdict};
use crate::theme::{t, uf};
use ui_model::core_snapshot_t;

const N: usize = rm::IDS.len();
const ROW: i32 = 36;
const TITLE_H: i32 = 32;
const STATUS_H: i32 = 24;
const PICK_H: i32 = TITLE_H + N as i32 * ROW + STATUS_H;
const CONF_H: i32 = 262;

#[derive(Default, Clone)]
pub struct Radio {
    pick: Sheet,
    row: [Obj; N],
    mark: [Obj; N],
    name: [Obj; N],
    sub: [Obj; N],
    tag: [Obj; N],
    pick_status: Obj,
    conf: Sheet,
    conf_name: Obj,
    conf_body: Obj,
    conf_ok: Obj,
    conf_ok_lbl: Obj,
    conf_status: Obj,
    /// the 热点 card's value
    pub(super) entry: Obj,
    /// the mode the confirm is about
    target: Option<usize>,
    follow: Option<Follow>,
    /// how the last switch ended, and when (lv tick)
    result: Option<(Verdict, u32)>,
    entry_key: String,
    pick_key: String,
}

pub(super) unsafe extern "C" fn rm_entry_cb(_e: *mut sys::lv_event_t) {
    super::with(|u| u.radio_open());
}

unsafe extern "C" fn rm_pick_cancel_cb(_e: *mut sys::lv_event_t) {
    super::with(|u| u.radio_close());
}

unsafe extern "C" fn rm_conf_cancel_cb(_e: *mut sys::lv_event_t) {
    super::with(|u| u.radio_back_to_list());
}

unsafe extern "C" fn rm_row_cb(e: *mut sys::lv_event_t) {
    // SAFETY: LVGL's event
    let i = unsafe { lv::event_user(e) };
    super::with(|u| u.radio_pick(i));
}

unsafe extern "C" fn rm_ok_cb(_e: *mut sys::lv_event_t) {
    super::with(|u| u.radio_send());
}

impl Ui {
    pub fn radio_visible(&self) -> bool {
        kit::sheet_visible(&self.rm.pick) || kit::sheet_visible(&self.rm.conf)
    }

    fn radio_cur(&self) -> &str {
        &self.model.data.wifi_mode
    }

    /// The item of the transaction the core is running, or our own switch not yet in its list.
    fn radio_active(&self) -> Option<String> {
        let a = &self.op.view.active;
        if a.have {
            Some(a.item.clone())
        } else if self.rm.follow.is_some() {
            Some(rm::ITEM.into())
        } else {
            None
        }
    }

    fn radio_gate(&self, id: &str) -> Gate {
        rm::gate(self.radio_cur(), self.model.data.ap_on != 0, self.radio_active().as_deref(), id)
    }

    fn radio_say(&mut self, txt: &str, col: u32) {
        self.rm.pick_status.set_text(txt);
        kit::text_color(self.rm.pick_status, col);
    }

    pub fn radio_open(&mut self) {
        let th = t();
        self.rm.pick_key.clear();
        let g = self.radio_gate("");
        // the list is always shown; what is under way is said at once
        let (txt, col) = if self.radio_active().as_deref() == Some(rm::ITEM) {
            (tr("正在切换，等它做完"), th.warn_t)
        } else if g == Gate::Unknown && self.radio_cur().is_empty() {
            (tr("读不到现在的射频模式，等一下再试"), th.warn_t)
        } else if self.model.data.ap_on == 0 {
            (rm::gate_say(Gate::WifiOff), th.warn_t)
        } else {
            (tr("选一项，再确认"), th.t3)
        };
        self.radio_say(txt, col);
        self.radio_paint_pick();
        kit::sheet_show(&self.rm.pick, true);
        self.update_tabs();
    }

    fn radio_close(&mut self) {
        kit::sheet_show(&self.rm.pick, false);
        kit::sheet_show(&self.rm.conf, false);
        self.rm.target = None;
        self.update_tabs();
    }

    fn radio_back_to_list(&mut self) {
        kit::sheet_show(&self.rm.conf, false);
        self.rm.target = None;
        self.radio_open();
    }

    /// A tap on a mode in the list.
    pub fn radio_pick(&mut self, i: usize) {
        let th = t();
        let id = rm::IDS[i];
        let g = self.radio_gate(id);
        if g != Gate::Go {
            let col = if g == Gate::Same { th.t2 } else { th.warn_t };
            self.radio_say(rm::gate_say(g), col);
            return;
        }
        self.rm.target = Some(i);
        self.rm.conf_name.set_text(rm::name(id));
        self.rm.conf_body.set_text(rm::confirm_lines(id).join("\n"));
        self.rm.conf_status.set_text("");
        kit::sheet_show(&self.rm.pick, false);
        kit::sheet_show(&self.rm.conf, true);
        self.update_tabs();
    }

    /// 确认: send it. Checked again here: what was true when the list was opened may not be.
    pub fn radio_send(&mut self) {
        let th = t();
        let Some(i) = self.rm.target else { return };
        let id = rm::IDS[i];
        let g = self.radio_gate(id);
        if g != Gate::Go {
            self.rm.conf_status.set_text(rm::gate_say(g));
            kit::text_color(self.rm.conf_status, th.warn_t);
            return;
        }
        let params = format!("{{\"mode\":\"{id}\"}}");
        if !self.data_control(rm::ACTION, &params, None) {
            self.rm.conf_status.set_text(tr("数据服务不可用 · 没切"));
            kit::text_color(self.rm.conf_status, th.bad_t);
            return;
        }
        self.rm.follow = Some(Follow::new(id, self.radio_cur(), nz(lv::tick_get())));
        self.rm.result = None;
        self.rm.target = None;
        kit::sheet_show(&self.rm.conf, false);
        self.update_tabs();
        // answered on the row at once, not at the next refresh
        self.rm.entry_key.clear();
        let m = self.model.data.clone();
        self.radio_tick(&m);
    }

    /// Every refresh with fresh data: follow the switch, paint the row (and the list when it is up).
    pub(super) fn radio_tick(&mut self, d: &core_snapshot_t) {
        let th = t();
        let now = lv::tick_get();
        if let Some(f) = self.rm.follow.as_mut() {
            let running = self.op.view.active.have && self.op.view.active.item == rm::ITEM;
            let n = &self.model.notice;
            let refused = self.model.notice_ok != 0 && n.action == rm::ACTION && n.at.wrapping_sub(f.sent) as i32 >= 0;
            let v = f.step(now, &d.wifi_mode, running, refused);
            if v != Verdict::Pending {
                self.rm.follow = None;
                // its clock starts when the panel is lit: a rollback takes minutes, the screen sleeps sooner
                self.rm.result = Some((v, if self.bl_is_on() { nz(now) } else { 0 }));
                if v == Verdict::Refused && !n.say_zh.is_empty() {
                    let say = lang::pick(&n.say_zh, &n.say_en).to_string();
                    self.rm.pick_status.set_text(say);
                }
            }
        }
        if let Some((v, at)) = self.rm.result {
            self.rm.result = rm::result_clock(v, at, now, self.bl_is_on()).map(|at| (v, at));
        }
        // the row: what is going on, else the result, else the mode
        let (txt, col) = if self.rm.follow.is_some() {
            (rm::verdict_say(Verdict::Pending).to_string(), th.warn_t)
        } else if let Some((v, _)) = self.rm.result {
            (rm::verdict_say(v).to_string(), if v == Verdict::Done { th.ok_t } else { th.bad_t })
        } else {
            (rm::name(&d.wifi_mode).to_string(), th.t2)
        };
        let key = format!("{txt}|{col}");
        if key != self.rm.entry_key {
            self.rm.entry_key = key;
            self.rm.entry.set_text(&txt);
            kit::text_color(self.rm.entry, col);
        }
        if self.radio_visible() {
            self.radio_paint_pick();
        }
    }

    /// The ten rows: the current one marked, the MLO ones greyed, the one under way saying so.
    fn radio_paint_pick(&mut self) {
        let th = t();
        let cur = rm::index_of(self.radio_cur());
        let going = self.rm.follow.as_ref().and_then(|f| rm::index_of(&f.want));
        let key = format!("{cur:?}|{going:?}|{}", lang::is_en());
        if key == self.rm.pick_key {
            return;
        }
        self.rm.pick_key = key;
        for i in 0..N {
            let id = rm::IDS[i];
            let ok = rm::supported(id);
            let is_cur = cur == Some(i);
            let m = self.rm.mark[i];
            kit::bg(m, th.fill_blue);
            m.set_style_bg_opa(if is_cur { lv::OPA_COVER } else { lv::OPA_TRANSP }, 0);
            m.set_style_border_color(if is_cur { th.fill_blue } else { th.t3 }, 0);
            self.rm.name[i].set_text(rm::name(id));
            kit::text_color(self.rm.name[i], if ok { th.t1 } else { th.t3 });
            // the MLO rows carry their reason under the name; the others a tag on the right
            let (tag, col) = if going == Some(i) {
                (tr("切换中…"), th.warn_t)
            } else if is_cur {
                (tr("当前"), th.acc_t)
            } else {
                ("", th.t3)
            };
            self.rm.tag[i].set_text(tag);
            kit::text_color(self.rm.tag[i], col);
            // the name gives way to its tag only when it has one
            let room = W - 16 - PAD * 2 - 26;
            self.rm.name[i].set_width(if tag.is_empty() { room } else { room - 64 });
            if ok {
                self.rm.name[i].set_y(8);
                kit::show(self.rm.sub[i], false);
            } else {
                self.rm.name[i].set_y(1);
                self.rm.sub[i].set_text(tr("尚未验证"));
                kit::show(self.rm.sub[i], true);
            }
        }
    }

    pub(super) fn build_radio(&mut self) {
        let th = t();
        let f = uf();
        let w = W - 16;

        // the list
        let s = kit::sheet(PICK_H, Some(rm_pick_cancel_cb));
        let p = s.panel;
        let title = kit::label(p, f.cj15, th.t1, 0, 0, tr("射频模式"));
        title.align(lv::LV_ALIGN_TOP_MID, 0, 8);
        for i in 0..N {
            let y = TITLE_H + i as i32 * ROW;
            let r = kit::bx(p, 0, y, w, ROW, th.glass, 0);
            r.set_style_bg_opa(lv::OPA_TRANSP, 0);
            kit::bx(p, 12, y, w - 24, 1, th.sep, 0);
            let mk = kit::bx(r, PAD, (ROW - 16) / 2, 16, 16, th.card, 8);
            mk.set_style_border_width(2, 0);
            let name = kit::label_w(r, f.cj14, th.t1, PAD + 26, 8, w - PAD * 2 - 26 - 56, false, "");
            let sub = kit::label_w(r, f.cj12, th.t3, PAD + 26, 19, w - PAD * 2 - 26, false, "");
            let tag = kit::label_r(r, f.cj12, th.acc_t, w - PAD, 10, "");
            kit::tappable(r, Some(rm_row_cb), i);
            self.rm.row[i] = r;
            self.rm.mark[i] = mk;
            self.rm.name[i] = name;
            self.rm.sub[i] = sub;
            self.rm.tag[i] = tag;
        }
        self.rm.pick_status = kit::label_w(p, f.cj12, th.t3, PAD, TITLE_H + N as i32 * ROW + 4, w - 2 * PAD, false, "");
        self.rm.pick = s;

        // the confirm
        let c = kit::sheet(CONF_H, Some(rm_conf_cancel_cb));
        let p = c.panel;
        let title = kit::label(p, f.cj15, th.t1, 0, 0, tr("切换射频模式？"));
        title.align(lv::LV_ALIGN_TOP_MID, 0, 12);
        self.rm.conf_name = kit::label_w(p, f.cj15b, th.acc_t, PAD, 42, w - 2 * PAD, true, "");
        self.rm.conf_body = kit::label_w(p, f.cj13, th.t2, PAD, 84, w - 2 * PAD, true, "");
        self.rm.conf_status = kit::label_w(p, f.cj12, th.warn_t, PAD, CONF_H - 40 - 12 - 22, w - 2 * PAD, false, "");
        (self.rm.conf_ok, self.rm.conf_ok_lbl) =
            kit::button(p, PAD, CONF_H - 40 - 10, w - 2 * PAD, 40, tr("确认切换"), BtnKind::Primary, Some(rm_ok_cb), 0);
        self.rm.conf = c;
    }
}
