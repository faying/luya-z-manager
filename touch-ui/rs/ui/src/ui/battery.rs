//! 电池与充电 (docs/designs/touch-battery-charging.md): the conclusion, the charge limit, the
//! two exceptions that end at unplug, and the battery's readings. Without the core's charge
//! rules (an older core, or `not_owner`): only the stop, written straight to /control. The words
//! and which controls show are data::battery::page; this draws them.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::Ui;
use super::cellular::sw_apply;
use super::network::NetFlash;
use crate::cf;
use crate::data::battery::{self as data, Ask, Est, LEVELS, Line, Page, PageIn, Switch};
use crate::kit::{self, CARD_W, HERO_H, Hero, MARGIN, PAD, ROW_H, Seg, TAB_PAD};
use crate::lang::{n_, tr};
use crate::lv::{self, Obj, sys};
use crate::theme::{t, uf};

const GAP: i32 = 8;
/// ②: the switch row, the segment and the first line of the message
const LIMIT_LINE_Y: i32 = ROW_H + 38;
/// the direct card's row: its long words, the state word under them
const DIRECT_H: i32 = 54;
/// a tap that could not be taken says why this long
const FLASH_MS: u32 = 3000;
const READS: [&str; 4] = [n_("电池"), n_("预估"), n_("充电器"), n_("温度")];

/// a row's switch (`ask` index in the callbacks)
const SW_LIMIT: usize = 0;
const SW_FULL: usize = 1;
const SW_STOP: usize = 2;
const SW_DIRECT: usize = 3;

#[derive(Default, Clone, Copy)]
struct Row {
    bx: Obj,
    sw: Obj,
    word: Obj,
}

#[derive(Default, Clone)]
pub struct BatteryPage {
    scroll: Obj,
    now: Hero,
    limit: Obj,
    seg: Seg,
    except: Obj,
    direct: Obj,
    rows: [Row; 4],
    /// the cards' message lines: ②, ③④, direct
    line: [Obj; 3],
    reads_cap: Obj,
    reads: Obj,
    val: [Obj; 4],
    /// why the last tap did nothing, on the card it was on
    flash: NetFlash,
    flash_card: usize,
    /// what was last drawn (a repaint only on a change: the quiet loop)
    shown: Option<Page>,
}

unsafe extern "C" fn sw_cb(e: *mut sys::lv_event_t) {
    // SAFETY: LVGL's event
    let (i, on) = unsafe {
        (
            lv::event_user(e),
            lv::event_target(e).has_state(lv::LV_STATE_CHECKED),
        )
    };
    super::with(|u| u.battery_switch(i, on));
}

unsafe extern "C" fn level_cb(e: *mut sys::lv_event_t) {
    // SAFETY: LVGL's event
    let i = unsafe { lv::event_user(e) };
    super::with(|u| u.battery_level(i));
}

/// A switch row inside `card`: the words, the small state word, the switch. A 40 px row has the
/// word beside the switch, the taller one under its words.
fn switch_row(card: Obj, y: i32, h: i32, text: &str, i: usize) -> Row {
    let th = t();
    let f = uf();
    let b = kit::bx(card, 0, y, CARD_W, h, th.card, 0);
    b.set_style_bg_opa(lv::OPA_TRANSP, 0);
    let tall = h > ROW_H;
    kit::label(b, f.cj14, th.t1, PAD, if tall { 9 } else { 11 }, text);
    let word = if tall {
        kit::label(b, f.cj12, th.t2, PAD, 32, "")
    } else {
        kit::label_r(b, f.cj12, th.t2, CARD_W - PAD - 52, 13, "")
    };
    let sw = kit::toggle(b, CARD_W - PAD, (h - 26) / 2, Some(sw_cb), i);
    Row { bx: b, sw, word }
}

impl Ui {
    pub(super) fn build_sub_battery(&mut self, p: Obj) {
        let th = t();
        let f = uf();
        let sc = kit::scroll(p, 0, super::SUB_VIEW, super::SUB_VIEW);
        let b = &mut self.bat;
        b.scroll = sc;

        let top = kit::card(sc, MARGIN, 4, CARD_W, HERO_H);
        b.now = kit::hero(top, f.n32);
        b.now.st.set_text(crate::trc!("充电", "当前"));
        b.now.unit.set_text("%");
        // the detail takes what the percentage leaves
        b.now.r2.set_width(180);
        b.now.r2.set_x(CARD_W - PAD - 180);

        b.limit = kit::card(sc, MARGIN, 0, CARD_W, LIMIT_LINE_Y);
        b.rows[SW_LIMIT] = switch_row(b.limit, 0, ROW_H, tr("充电上限"), SW_LIMIT);
        b.seg = kit::seg(
            b.limit,
            PAD,
            ROW_H + 2,
            CARD_W - 2 * PAD,
            &["60%", "70%", "80%", "90%"],
            Some(level_cb),
        );

        b.except = kit::card(sc, MARGIN, 0, CARD_W, 2 * ROW_H);
        b.rows[SW_FULL] = switch_row(b.except, 0, ROW_H, tr("这次充到 100%"), SW_FULL);
        b.rows[SW_STOP] = switch_row(b.except, ROW_H, ROW_H, tr("暂停充电到拔电"), SW_STOP);

        b.direct = kit::card(sc, MARGIN, 0, CARD_W, DIRECT_H);
        b.rows[SW_DIRECT] = switch_row(
            b.direct,
            0,
            DIRECT_H,
            tr("停止充电（直到手动关闭）"),
            SW_DIRECT,
        );

        for (i, card) in [b.limit, b.except, b.direct].into_iter().enumerate() {
            b.line[i] = kit::label_w(card, f.cj12, th.t3, PAD, 0, CARD_W - 2 * PAD, true, "");
        }

        b.reads_cap = kit::section(sc, 0, tr("读数"));
        b.reads = kit::card(sc, MARGIN, 0, CARD_W, READS.len() as i32 * ROW_H);
        for (i, name) in READS.iter().enumerate() {
            b.val[i] = kit::row(b.reads, i as i32 * ROW_H, tr(name), i == 0);
        }
        b.val[1].set_style_text_font(f.cj14, 0);
        b.val[2].set_style_text_font(f.cj14, 0);
        self.battery_paint();
    }

    /// The page's controls that write: greyed with the others while core is stuck.
    pub(super) fn battery_writes(&self) -> Vec<Obj> {
        let mut o: Vec<Obj> = self.bat.rows.iter().map(|r| r.sw).collect();
        o.extend(self.bat.seg.item.iter().copied());
        o
    }

    /// The page opened: ended messages go, then draw.
    pub(super) fn battery_on_open(&mut self) {
        self.src.charge_dismiss();
        self.bat.flash.until = 0;
        self.sync();
        self.battery_paint();
    }

    fn battery_view(&self) -> Page {
        let m = &self.model;
        data::page(&PageIn {
            read: m.data.populated != 0,
            charge: m.data.charge.as_ref(),
            write: m.charge_write.as_ref(),
            dps_mode: m.data.dps_mode,
            pct: m.data.batt_pct,
            est: Est {
                kind: m.battery_kind,
                minutes: m.battery_min,
            },
            est_line: m.battery_est.as_deref().unwrap_or("—"),
        })
    }

    pub(super) fn battery_paint(&mut self) {
        let mut v = self.battery_view();
        // a tap that was not taken says why on its card for a moment
        if self.bat.flash.on() {
            let text = String::from_utf8_lossy(&self.bat.flash.txt).into_owned();
            let said = Line { text, bad: false };
            match self.bat.flash_card {
                0 => {
                    if let Some(c) = &mut v.limit {
                        c.line = said;
                    }
                }
                1 => {
                    if let Some(c) = &mut v.except {
                        c.line = said;
                    }
                }
                _ => {
                    if let Some(c) = &mut v.direct {
                        c.1 = said;
                    }
                }
            }
        }

        // the readings: written through set(), which writes only a change
        let m = self.model.clone();
        let d = &m.data;
        let val = self.bat.val;
        let (pct, big) = (d.batt_pct, self.bat.now.big);
        let charger = if d.chg_volt_uv > 1000000 {
            cf!(
                "%d.%02ldV %ldmA",
                (d.chg_volt_uv / 1000000) as i32,
                (d.chg_volt_uv / 10000) % 100,
                d.chg_cur_ua / 1000
            )
        } else {
            tr("未接入").into()
        };
        if d.populated != 0 {
            self.set(
                val[0],
                cf!(
                    "%d.%02ldV %ldmA",
                    (d.batt_volt_uv / 1000000) as i32,
                    (d.batt_volt_uv / 10000) % 100,
                    d.batt_cur_ua / 1000
                ),
            );
            self.set(val[2], &charger);
            self.set(val[3], cf!("%d°C", d.batt_temp));
            self.set(self.bat.now.rtop, cf!(tr("充电器 %s"), &charger));
        } else {
            for l in [val[0], val[2], val[3], self.bat.now.rtop] {
                self.set(l, "—");
            }
        }
        self.set(val[1], m.battery_est.as_deref().unwrap_or("—"));
        let number = if d.populated != 0 {
            cf!("%d", pct)
        } else {
            "—".into()
        };
        let moved = self.bat.shown.is_none() || big.text() != number;
        if moved {
            big.set_text(&number);
            kit::hero_layout(&self.bat.now);
        }

        if self.bat.shown.as_ref() == Some(&v) {
            return;
        }
        self.bat.shown = Some(v.clone());
        self.battery_draw(&v);
    }

    fn battery_draw(&mut self, v: &Page) {
        let th = t();
        let b = &mut self.bat;
        kit::hero_tone(&b.now, v.tone);
        b.now.r1.set_text(&v.headline);
        b.now.r2.set_text(&v.detail);

        let draw = |row: Row, s: &Switch| {
            kit::show(row.bx, s.shown);
            sw_apply(row.sw, s.on);
            row.word.set_text(&s.word);
        };
        // a card's line under its rows: returns the card's height
        let say = |label: Obj, y: i32, line: &Line| -> i32 {
            kit::show(label, !line.text.is_empty());
            if line.text.is_empty() {
                return y;
            }
            label.set_text(&line.text);
            kit::text_color(label, if line.bad { th.bad_t } else { th.t3 });
            label.set_y(y);
            label.update_layout();
            y + label.height() + 8
        };

        let mut y = 4 + HERO_H + GAP;
        let mut place = |card: Obj, h: Option<i32>| {
            kit::show(card, h.is_some());
            if let Some(h) = h {
                card.set_y(y);
                card.set_height(h);
                y += h + GAP;
            }
        };
        let h = v.limit.as_ref().map(|c| {
            draw(b.rows[SW_LIMIT], &c.sw);
            kit::seg_set(&mut b.seg, c.sel);
            say(b.line[0], LIMIT_LINE_Y, &c.line)
        });
        place(b.limit, h);
        let h = v.except.as_ref().map(|c| {
            draw(b.rows[SW_FULL], &c.full);
            draw(b.rows[SW_STOP], &c.stop);
            let mut rows = 0;
            if c.full.shown {
                rows += ROW_H;
            }
            b.rows[SW_STOP].bx.set_y(rows);
            if c.stop.shown {
                rows += ROW_H;
            }
            say(b.line[1], if rows > 0 { rows + 2 } else { 12 }, &c.line)
        });
        place(b.except, h);
        let h = v.direct.as_ref().map(|(sw, line)| {
            draw(b.rows[SW_DIRECT], sw);
            say(b.line[2], DIRECT_H, line)
        });
        place(b.direct, h);

        b.reads_cap.set_y(y + 2);
        y += 22;
        b.reads.set_y(y);
        y += READS.len() as i32 * ROW_H;
        kit::scroll_extent(b.scroll, y + TAB_PAD / 4);
    }

    /// A tap that is not sent says why where it was made.
    fn battery_say(&mut self, card: usize, text: Vec<u8>) {
        self.bat.flash_card = card;
        self.bat.flash.set(t().t3, FLASH_MS, text);
    }

    /// Send, then draw at once: the pressed control shows what was asked, or snaps back.
    fn battery_ask(&mut self, card: usize, ask: Ask) {
        if !self.src.charge_ask(ask) {
            self.battery_say(card, tr("上一项还没改完，稍等").into());
        } else {
            self.bat.flash.until = 0;
        }
        self.sync();
        // LVGL has already moved the switch: draw it from the state again
        self.bat.shown = None;
        self.battery_paint();
    }

    fn battery_switch(&mut self, i: usize, on: bool) {
        let (card, ask) = match i {
            SW_LIMIT => (0, Ask::Limit(on)),
            SW_FULL => (1, Ask::Full(on)),
            SW_STOP => (1, Ask::Stop(on)),
            _ => (2, Ask::Direct(on)),
        };
        self.battery_ask(card, ask);
    }

    fn battery_level(&mut self, i: usize) {
        let Some(&level) = LEVELS.get(i) else { return };
        // the level already in force: saving it again would end ③④
        if self
            .battery_view()
            .limit
            .is_some_and(|c| c.sw.on && c.sel == i as i32 && c.sw.word.is_empty())
        {
            self.battery_say(0, cf!(tr("现在就是 %d%%"), level));
            self.battery_paint();
            return;
        }
        self.battery_ask(0, Ask::Level(level));
    }
}
