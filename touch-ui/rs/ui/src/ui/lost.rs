//! The lost screen (Lost & Found phase 3, lost-found.md §6): while the core says the device is
//! lost, a full-screen 「此设备已遗失」 covers everything, status bar and tab bar included, with
//! the owner's own words under it. There is **no way out from here**: no button, no gesture is
//! wired to anything; lost mode ends from the admin web, the agent or `LZ OFF` (the model's
//! `lost` is read only, see data/lost.rs).
//!
//! A tap flashes the whole screen for ten seconds (the device has no speaker); an `LZ FLASH`
//! text does the same through `lost.flash_left_s`. The flash is one lv timer that swaps white
//! and black every [`FLASH_MS`]; it is paused the rest of the time, so a lost screen at rest
//! invalidates nothing.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::Ui;
use crate::kit::{self, H, W};
use crate::lang::tr;
use crate::lv::{self, sys, Obj};
use crate::theme::{t, uf};

/// How long a flash lasts.
pub const FLASH_S: u32 = 10;
const FLASH_MS: u32 = 300;
const SIDE: i32 = 24;
/// 120 characters of at most 4 bytes each (the core's `CONTACT_MAX`).
const CONTACT_BYTES: usize = 480;

#[derive(Default, Clone)]
pub struct LostUi {
    pub root: Obj,
    title: Obj,
    contact: Obj,
    hint: Obj,
    timer: lv::Timer,
    /// lv tick the flash ends at (0 = not flashing)
    until: u32,
    /// the flash is in its bright half
    bright: bool,
    shown: bool,
}

unsafe extern "C" fn act_tap(_e: *mut sys::lv_event_t) {
    super::with(|u| u.lost_flash(FLASH_S * 1000));
}

unsafe extern "C" fn flash_cb(_t: *mut sys::lv_timer_t) {
    super::with(|u| u.lost_flash_step());
}

impl Ui {
    pub(super) fn build_lost_screen(&mut self) {
        let th = t();
        let f = uf();
        let root = kit::bx(Obj::layer_top(), 0, 0, W, H, th.bg, 0);
        root.add_flag(lv::LV_OBJ_FLAG_CLICKABLE); // swallows every tap; a tap flashes
        root.add_event_cb(act_tap, lv::LV_EVENT_CLICKED, 0);
        let title = kit::label_w(root, f.cj24b, th.bad_t, SIDE, 120, W - 2 * SIDE, true, tr("此设备已遗失"));
        let contact = kit::label_w(root, f.cj17b, th.t1, SIDE, 176, W - 2 * SIDE, true, "");
        let hint = kit::label_w(root, f.cj13, th.t3, SIDE, H - 72, W - 2 * SIDE, true, tr("点一下屏幕，屏幕会闪烁 10 秒，方便找到它"));
        kit::show(root, false);
        let timer = lv::Timer::create(flash_cb, FLASH_MS);
        timer.pause();
        self.lo = LostUi { root, title, contact, hint, timer, ..Default::default() };
    }

    /// Flash for `ms` from now (only while the lost screen is up). A flash already running is
    /// only extended: the core's countdown (an `LZ FLASH` text) and a tap never restart it.
    pub(super) fn lost_flash(&mut self, ms: u32) {
        if !self.lo.shown {
            return;
        }
        let end = lv::tick_get().wrapping_add(ms).max(1);
        let running = self.lo.until != 0;
        if !running || (end.wrapping_sub(self.lo.until) as i32) > 0 {
            self.lo.until = end;
        }
        if running {
            return;
        }
        self.lo.bright = false;
        self.lo.timer.resume();
        // the screen wakes for a flash asked by text
        if !self.bl_is_on() {
            self.src.bl_on();
            self.sync();
            self.auto_slept = false;
        }
        lv::trigger_activity();
        self.lost_flash_step();
    }

    fn lost_paint(&self, bg: u32, title: u32, text: u32, hint: u32) {
        let l = &self.lo;
        l.root.set_style_bg_color(bg, 0);
        l.title.set_style_text_color(title, 0);
        l.contact.set_style_text_color(text, 0);
        l.hint.set_style_text_color(hint, 0);
    }

    fn lost_flash_step(&mut self) {
        let until = self.lo.until;
        if until != 0 && (until.wrapping_sub(lv::tick_get()) as i32) > 0 {
            self.lo.bright = !self.lo.bright;
            let (bg, fg) = if self.lo.bright { (0xffffff, 0x000000) } else { (0x000000, 0xffffff) };
            self.lost_paint(bg, fg, fg, fg);
        } else {
            self.lost_flash_end();
        }
    }

    fn lost_flash_end(&mut self) {
        self.lo.until = 0;
        self.lo.bright = false;
        if !self.lo.timer.is_null() {
            self.lo.timer.pause();
        }
        let th = t();
        self.lost_paint(th.bg, th.bad_t, th.t1, th.t3);
    }

    /// Every refresh: the lost screen follows the core's `lost` view. An unreadable core keeps
    /// the last view (data/lost.rs), so the screen stays up through a core restart.
    pub(super) fn lost_refresh(&mut self) {
        if self.lo.root.is_null() {
            return;
        }
        let m = self.model.clone();
        let v = m.lost.as_ref().filter(|v| v.on != 0);
        match v {
            Some(v) => {
                if !self.lo.shown {
                    self.lo.shown = true;
                    kit::show(self.lo.root, true);
                    lv::trigger_activity();
                }
                // above everything made later too (a USB sheet, the power menu, a transaction
                // row opened after this was built): a no-op while it is already the top one
                self.lo.root.move_foreground();
                let c = self.lo.contact;
                // the web allows 120 characters, up to 480 bytes
                self.set_max(c, &v.contact, CONTACT_BYTES);
                if v.flash_left_s > 0 {
                    self.lost_flash(v.flash_left_s as u32 * 1000);
                }
            }
            None if self.lo.shown => {
                self.lo.shown = false;
                self.lost_flash_end();
                kit::show(self.lo.root, false);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::clip_utf8;

    #[test]
    fn a_cut_never_lands_inside_a_character() {
        let s = "机主电话".as_bytes(); // 12 bytes, 3 each
        assert_eq!(clip_utf8(s, 255), s);
        assert_eq!(clip_utf8(s, 12), s);
        for max in 0..12 {
            let c = clip_utf8(s, max);
            assert!(std::str::from_utf8(c).is_ok(), "max {max}");
            assert_eq!(c.len(), max / 3 * 3);
        }
        // 4-byte characters, and the old 255 cap on 120 CJK characters (360 bytes)
        let e = "😀😀😀".as_bytes();
        assert_eq!(clip_utf8(e, 6), "😀".as_bytes());
        let long = "找".repeat(120);
        assert_eq!(clip_utf8(long.as_bytes(), super::CONTACT_BYTES), long.as_bytes());
        assert_eq!(clip_utf8(long.as_bytes(), 255).len(), 255);
    }
}
