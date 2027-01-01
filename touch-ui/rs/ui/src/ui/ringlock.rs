//! The lock (2026-12-16: in a bag the screen woke and the cloth pressed CHILL and the power
//! modes). Every screen that comes back from dark shows this layer first: the status bar stays
//! on top, under it a sheet in the page's own look (theme bg, a card, the theme's tones) with the
//! time large, a status card (the home verdict in its tone, then a row each for the scenario and
//! the exits: where and the IP) and a handle at its foot. The thumb lifts the sheet by the handle
//! (logic::Lift): the first [`UNLATCH`] px light the handle up in the accent, then the sheet
//! follows the finger 1:1; let go past [`logic::LIFT_DONE`] or flung up, it flies off with the
//! finger's speed; short of that it falls back with a bounce and the handle goes quiet again.
//! A verification code that arrived in the last 10 minutes has its own block under the verdict,
//! in large digits with the sender and how long ago; the rows below give way to it (ui.conf
//! lock_code=0 leaves it out).
//! While the finger moves the sheet it is one picture (lv_snapshot, taken at the press), so a
//! frame is a copy, not a redraw. No touch reaches the page under it while it shows or flies
//! (Ui::touch_filter), and nobody lifting for [`logic::LOCK_SHOW_MS`] puts the screen out again;
//! three of those in two minutes rest the double tap for ten minutes (logic::Bag).
//!
//! After [`AWAY_MIN_S`] without the screen in use, one grey line under the verdict says what
//! happened meanwhile (「离开 2 小时：短信 1 条，切到外出」, 1217-P2); nothing happened, no line.
//!
//! Left alone: the USB 插线用法 sheet and the pairing card (someone plugged a cable in or is
//! pairing next to it), the way back from the fast power-off, the power menu (a long press on
//! the key), 「正在关机…」 and the lost screen are all over it and take taps. At rest the layer
//! redraws only when the minute, the verdict, the scenario or the exits change.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::home::geo_short;
use super::Ui;
use crate::clock;
use crate::data::away::{Ask, AWAY_MIN_S};
use crate::kit::{self, BAR_H, H, W};
use crate::lang::{self, tr};
use crate::logic::{self, LiftEv, LIFT_DONE, NET_BAD, NET_WARN};
use crate::lv::{self, sys, Obj};
use crate::theme::{t, uf};
use std::cell::Cell;
use std::mem::MaybeUninit;
use ui_model::Model;

/// the clock's top edge and the status card (screen y): a head with the verdict, then a row
/// each for the scenario, the operator, the exits and today's data (at most five)
const CLOCK_Y: i32 = 36;
const CARD_Y: i32 = 142;
const CARD_HEAD: i32 = 48;
/// the head with the 「离开」 line under the verdict (five rows still end above the handle)
const CARD_HEAD_AWAY: i32 = 66;
const AWAY_Y: i32 = 40;
/// a battery change smaller than this is not worth a word
const AWAY_PCT: i32 = 10;
const ROW_H: i32 = 34;
const ROWS: usize = 5;
/// the code block between the head and the rows, and how long a code stays
const CODE_H: i32 = 58;
const CODE_FRESH_S: i64 = 600;
/// the code's sender and age, at the block's right
const CODE_META_W: i32 = 104;
/// the handle at the sheet's foot (screen top edge; logic::LIFT_* is its touch zone)
const HANDLE_W: i32 = 184;
const HANDLE_H: i32 = 48;
const HANDLE_Y: i32 = 388;
/// the first px of a lift light the handle up (the chevron rises this far); the sheet moves after
const UNLATCH: i32 = 36;
const CHEV_DY: i32 = 5;
/// pulled down: the door gives a third of it, at most this much
const PULL_MAX: i32 = 12;
/// short of the line: the door falls back (bounce), then the bolts shoot home
const FALL_MS: u32 = 340;
const RELOCK_MS: u32 = 150;
/// a press off the handle: the door hops to show it lifts
const NUDGE_DY: i32 = 14;
const NUDGE_MS: u32 = 140;
/// open: the door flies off at the finger's speed (at least this), within these times
const FLY_V_MIN: i32 = 1400;
const FLY_MIN_MS: i32 = 140;
const FLY_MAX_MS: i32 = 300;

/// What the animation callbacks move (they get only their own object, never the Ui).
#[derive(Default, Clone, Copy)]
struct Parts {
    panel: Obj,
    /// the door as one picture while a finger moves it
    shot: Obj,
    /// the handle, its chevron and its words
    pill: Obj,
    chev: Obj,
    word: Obj,
}

thread_local! {
    static PARTS: Cell<Parts> = Cell::new(Parts::default());
    /// the picture of the door, unlatched (null: none, the door moves live)
    static SHOT: Cell<*mut sys::lv_draw_buf_t> = const { Cell::new(std::ptr::null_mut()) };
    /// how far the handle is lit (0..UNLATCH) and the sheet's offset (px, up < 0)
    static LATCH: Cell<i32> = const { Cell::new(0) };
    static OFF: Cell<i32> = const { Cell::new(0) };
    /// the door is flying off
    static OPENING: Cell<bool> = const { Cell::new(false) };
    /// frames drawn since the press: (count, first ms, last ms, slowest gap ms); 0 = not counting
    static FRAMES: Cell<(u32, u32, u32, u32)> = const { Cell::new((0, 0, 0, 0)) };
    /// where the counted frames' time went: (refresh µs incl. the push, push+copy at the start,
    /// the refresh that is under way started at)
    static SPENT: Cell<(u64, [u64; 5], Option<std::time::Instant>)> = const { Cell::new((0, [0; 5], None)) };
}

/// The door is still flying off: no touch goes to the page yet.
pub fn opening() -> bool {
    OPENING.with(Cell::get)
}

#[derive(Default, Clone)]
pub struct RingLock {
    /// the layer's frame under the status bar (it clips the door as it goes)
    pub root: Obj,
    panel: Obj,
    time: Obj,
    date: Obj,
    /// the status card, its head (wash, dot, verdict) and rows (label, value, rule)
    card: Obj,
    wash: [Obj; 2],
    dot: Obj,
    verdict: Obj,
    away: Obj,
    rows: [(Obj, Obj, Obj); ROWS],
    /// the code block: its rule, the digits, the sender, how long ago
    code: [Obj; 4],
    /// the setting (ui.conf lock_code)
    show_code: bool,
    c_code: Option<(String, String, String)>,
    c_head: i32,
    hint: Obj,
    /// the setting (ui.conf ring_lock)
    pub enabled: bool,
    /// the layer is up (or comes up with the screen)
    pub locked: bool,
    pub lift: logic::Lift,
    pub bag: logic::Bag,
    /// lit and locked since (tick ms; 0 = not counting)
    shown_ms: i64,
    /// went dark at (tick ms), and by itself (not the key)
    dark_ms: i64,
    dark_auto: bool,
    /// it went dark unlocked (a lock that timed out gets no grace: the bag again)
    dark_open: bool,
    /// the screen was last in use at (boot s; 0 = not known: this process never saw it), and the
    /// unread SMS and the battery then. A lock that came and went unopened does not count as use.
    away_boot: i64,
    away_sms: i32,
    away_pct: i32,
    /// this lit spell came from a double tap (only those count towards the bag: the double
    /// tap is what the bag rests)
    pub woke_dtap: bool,
    /// the last touch that went to what is over the lock was down
    cov_was: bool,
    /// the lift finished: no touch goes anywhere until the finger lifts
    pub swallow: bool,
    /// the last height the finger had the door at
    last_dy: i32,
    /// what the layer shows: minute, verdict, tone, scenario and exits, hint shown after a miss
    c_min: i64,
    c_verdict: String,
    c_tone: i32,
    c_info: String,
    c_away: String,
    c_help: bool,
}

impl RingLock {
    pub fn new(enabled: bool, locked: bool, dark_auto: bool) -> RingLock {
        // dark since long before this process: no grace on the first wake
        RingLock { enabled, locked, dark_auto, dark_ms: i64::MIN / 4, c_tone: -1, ..Default::default() }
    }

    pub fn with_code(self, show_code: bool) -> RingLock {
        RingLock { show_code, ..self }
    }
}

/// a → b by k/1000, per RGB channel
fn mix(a: u32, b: u32, k: i32) -> u32 {
    let k = k.clamp(0, 1000) as u32;
    let ch = |s: u32| {
        let (x, y) = ((a >> s) & 0xff, (b >> s) & 0xff);
        ((x * (1000 - k) + y * k) / 1000) << s
    };
    ch(16) | ch(8) | ch(0)
}

fn ease_out(x: i32, span: i32) -> i32 {
    // 1 - (1-x)^3, in thousandths
    let r = 1000 - x.clamp(0, span) * 1000 / span;
    1000 - r * r / 1000 * r / 1000
}

/// The scenario, the operator, the exits and today's data, a row each (label, value; CHILL's
/// only when it leaves somewhere else).
fn lock_rows(m: &Model, op: &str) -> Vec<(String, String)> {
    let sc = &m.scenario;
    let mut rows = Vec::new();
    if sc.available != 0 && sc.enabled != 0 && !sc.name.is_empty() {
        let name = if sc.pin.is_empty() { sc.name.clone() } else { format!("{} · {}", sc.name, tr("已固定")) };
        rows.push((tr("情景模式").to_string(), name));
    }
    if !op.is_empty() {
        rows.push((tr("运营商").to_string(), op.to_string()));
    }
    let exit = |e: &ui_model::ni_exit_t| -> String {
        if e.ip.is_empty() {
            (if e.err.is_empty() { tr("查询中…") } else { "—" }).to_string()
        } else if e.geo.is_empty() {
            e.ip.clone()
        } else {
            format!("{} · {}", geo_short(&e.geo), e.ip)
        }
    };
    if let Some(n) = m.netinfo.as_ref() {
        let two = n.proxy.present != 0 && !n.proxy.ip.is_empty() && n.proxy.ip != n.direct.ip;
        rows.push(((if two { tr("直连") } else { tr("出口") }).to_string(), exit(&n.direct)));
        if two {
            rows.push(("CHILL".to_string(), exit(&n.proxy)));
        }
    }
    let d = &m.data;
    // down and up apart (the total is Home's): 「↓ 850MB  ↑ 47MB」
    let fb = |n: i64| String::from_utf8_lossy(&super::home::fmt_bytes_total(n)).into_owned();
    let day = format!("↓ {}  ↑ {}", fb(d.day_rx_bytes), fb(d.day_tx_bytes));
    rows.push((tr("今日已用").to_string(), day));
    rows.truncate(ROWS);
    rows
}

/// 「10 分钟」「2 小时」「3 天」: the largest unit only, the room is for what happened
fn span_text(s: i64, en: bool) -> String {
    let (n, zh, e) = match s {
        86400.. => (s / 86400, "天", "d"),
        3600.. => (s / 3600, "小时", "h"),
        _ => (s / 60, "分钟", "min"),
    };
    format!("{n} {}", if en { e } else { zh })
}

/// The 「离开」 line: what went wrong first, then the SMS, then the rest, then the battery; at
/// most three that fit, the others counted. Empty = nothing to say.
fn away_line(span: i64, items: &[ui_model::away_item_t], sms: i32, pct: (i32, i32), en: bool, fits: impl Fn(&str) -> bool) -> String {
    if span < AWAY_MIN_S {
        return String::new();
    }
    let wrong = |i: &&ui_model::away_item_t| i.tone == NET_BAD || i.tone == NET_WARN;
    let mut v: Vec<String> = items.iter().filter(wrong).map(|i| i.text.clone()).collect();
    if sms > 0 {
        v.push(if en { format!("{sms} SMS") } else { format!("短信 {sms} 条") });
    }
    v.extend(items.iter().filter(|i| !wrong(i)).map(|i| i.text.clone()));
    if pct.0 > 0 && pct.1 > 0 && (pct.0 - pct.1).abs() >= AWAY_PCT {
        v.push(if en { format!("battery {}→{}%", pct.0, pct.1) } else { format!("电量 {}→{}%", pct.0, pct.1) });
    }
    if v.is_empty() {
        return String::new();
    }
    let head = if en { format!("Away {}: ", span_text(span, en)) } else { format!("离开 {}：", span_text(span, en)) };
    let mut line = String::new();
    for n in (1..=v.len().min(3)).rev() {
        line = format!("{head}{}", v[..n].join(if en { ", " } else { "，" }));
        let rest = v.len() - n;
        if rest > 0 {
            line += &if en { format!(", {rest} more") } else { format!("，另 {rest} 件") };
        }
        if fits(&line) {
            break;
        }
    }
    line
}

/// The code to show now (code, sender, how long ago): the core's latest while it is under
/// 10 minutes old by the device's clock (the snapshot may be older than that).
fn lock_code(latest: Option<&ui_model::sms_code_t>, now: i64) -> Option<(String, String, String)> {
    let c = latest?;
    let age = now - c.at;
    if !(-120..=CODE_FRESH_S).contains(&age) {
        return None;
    }
    let ago = match age / 60 {
        ..=0 => tr("刚刚").to_string(),
        n => String::from_utf8_lossy(&crate::cf!(tr("%ld 分钟前"), n)).into_owned(),
    };
    Some((c.code.clone(), c.from.clone(), ago))
}

/// The handle lit for a lift `k` px into [`UNLATCH`]: its fill goes to the accent, its words
/// white, the chevron rises.
fn set_latch(p: &Parts, k: i32) {
    let k = k.clamp(0, UNLATCH);
    LATCH.with(|c| c.set(k));
    let th = t();
    let m = k * 1000 / UNLATCH;
    p.pill.set_style_bg_color(mix(th.card, th.fill_blue, m), 0);
    p.pill.set_style_border_opa((255 * (1000 - m) / 1000) as u8, 0);
    kit::text_color(p.chev, mix(th.acc_t, 0xffffff, m));
    kit::text_color(p.word, mix(th.t1, 0xffffff, m));
    p.chev.set_style_translate_y(-CHEV_DY * k / UNLATCH, 0);
}

fn shot_shown(p: &Parts) -> bool {
    !SHOT.with(Cell::get).is_null() && !p.shot.hidden()
}

/// The door `off` px from shut (up < 0), on the picture when it shows, else live.
fn door_y(p: &Parts, off: i32) {
    OFF.with(|c| c.set(off));
    if shot_shown(p) {
        p.shot.set_style_translate_y(off, 0);
    } else {
        p.panel.set_style_translate_y(off, 0);
    }
}

/// The picture instead of the live door (or back), where the door is now.
fn show_shot(p: &Parts, on: bool) {
    if SHOT.with(Cell::get).is_null() || shot_shown(p) == on {
        return;
    }
    let off = OFF.with(Cell::get);
    kit::show(p.shot, on);
    kit::show(p.panel, !on);
    p.shot.set_style_translate_y(if on { off } else { 0 }, 0);
    p.panel.set_style_translate_y(if on { 0 } else { off }, 0);
}

/// Draw the door, unlatched, once into a picture (at the press, before anything moves: the
/// time it takes is not seen).
fn take_shot(p: &Parts) {
    drop_shot(p);
    let k = LATCH.with(Cell::get);
    set_latch(p, UNLATCH);
    // SAFETY: the panel is live; the buffer is ours until drop_shot
    let buf = unsafe { sys::lv_snapshot_take(p.panel.0, sys::lv_color_format_t::LV_COLOR_FORMAT_RGB565) };
    set_latch(p, k);
    if buf.is_null() {
        eprintln!("ui: ring lock: no picture of the door (out of memory?): it moves live");
        return;
    }
    SHOT.with(|c| c.set(buf));
    // SAFETY: the image shows the buffer until drop_shot takes it back
    unsafe { sys::lv_image_set_src(p.shot.0, buf.cast()) };
}

fn drop_shot(p: &Parts) {
    let buf = SHOT.with(|c| c.replace(std::ptr::null_mut()));
    kit::show(p.shot, false);
    kit::show(p.panel, true);
    if !buf.is_null() {
        // SAFETY: the image lets go of the buffer first, then it is freed once
        unsafe {
            sys::lv_image_set_src(p.shot.0, std::ptr::null());
            sys::lv_draw_buf_destroy(buf);
        }
    }
}

/// The door back as it was (shut, latched, no picture, nothing moving).
fn reset_door(p: &Parts) {
    // SAFETY: the parts are live
    unsafe {
        for o in [p.panel, p.shot] {
            sys::lv_anim_delete(o.0.cast(), Some(anim_ty));
        }
        sys::lv_anim_delete(p.panel.0.cast(), Some(anim_latch));
    }
    OPENING.with(|o| o.set(false));
    frames_take();
    drop_shot(p);
    set_latch(p, 0);
    OFF.with(|c| c.set(0));
    p.panel.set_style_translate_y(0, 0);
    p.shot.set_style_translate_y(0, 0);
}

unsafe extern "C" fn anim_ty(o: *mut std::ffi::c_void, v: i32) {
    OFF.with(|c| c.set(v));
    Obj(o.cast()).set_style_translate_y(v, 0);
}

unsafe extern "C" fn anim_latch(_o: *mut std::ffi::c_void, v: i32) {
    set_latch(&PARTS.with(Cell::get), v);
}

/// Fallen back shut: the live sheet again, and the handle goes quiet.
unsafe extern "C" fn fall_done(_a: *mut sys::lv_anim_t) {
    let p = PARTS.with(Cell::get);
    drop_shot(&p);
    OFF.with(|c| c.set(0));
    p.panel.set_style_translate_y(0, 0);
    let k = LATCH.with(Cell::get);
    run(p.panel, anim_latch, k, 0, sys::lv_anim_path_ease_in, RELOCK_MS, 0, 0, None);
}

unsafe extern "C" fn open_done(_a: *mut sys::lv_anim_t) {
    let (n, ms, slow) = frames_take();
    eprintln!("ui: ring lock: door gone ({n} frames in {ms} ms, slowest {slow} ms; {})", frames_spent());
    let p = PARTS.with(Cell::get);
    kit::show(p.panel.parent(), false);
    reset_door(&p);
}

/// Every frame the display draws, while a lift is being counted.
unsafe extern "C" fn refr_start(_e: *mut sys::lv_event_t) {
    SPENT.with(|s| {
        let (us, base, _) = s.get();
        s.set((us, base, Some(std::time::Instant::now())));
    });
}

unsafe extern "C" fn frame_drawn(_e: *mut sys::lv_event_t) {
    SPENT.with(|s| {
        let (us, base, at) = s.get();
        let add = at.map_or(0, |t| t.elapsed().as_micros() as u64);
        s.set((us + add, base, None));
    });
    FRAMES.with(|f| {
        let (n, first, last, slow) = f.get();
        if n == 0 {
            return;
        }
        let now = lv::tick_get();
        f.set((n + 1, first, now, slow.max(now.wrapping_sub(last))));
    });
}

fn frames_start() {
    let now = lv::tick_get();
    FRAMES.with(|f| f.set((1, now, now, 0)));
    SPENT.with(|s| s.set((0, crate::device::loop_totals(), None)));
}

/// Stop counting: (frames, ms, slowest gap ms).
fn frames_take() -> (u32, u32, u32) {
    let (n, first, last, slow) = FRAMES.with(|f| f.replace((0, 0, 0, 0)));
    (n.saturating_sub(1), last.wrapping_sub(first), slow)
}

/// Where the counted frames' time went, for the log: drawing, copying, pushing, sleeping and
/// the data pump (ms), and the main loop's passes.
fn frames_spent() -> String {
    let (refr, t0, _) = SPENT.with(|s| s.replace((0, [0; 5], None)));
    let t1 = crate::device::loop_totals();
    let d: Vec<u64> = t1.iter().zip(t0).map(|(a, b)| a.saturating_sub(b)).collect();
    let draw = refr.saturating_sub(d[0] + d[1]);
    format!("draw {} ms, copy {} ms, push {} ms, sleep {} ms, pump {} ms, {} passes", draw / 1000, d[1] / 1000, d[0] / 1000, d[2] / 1000, d[3] / 1000, d[4])
}

type Path = unsafe extern "C" fn(*const sys::lv_anim_t) -> i32;

/// One animation of `o`'s `cb` from `from` to `to` along `path` (replacing one already
/// running); `back_ms` > 0 plays it back again. UI_ANIM=0: straight to where it ends.
#[allow(clippy::too_many_arguments)]
fn run(o: Obj, cb: unsafe extern "C" fn(*mut std::ffi::c_void, i32), from: i32, to: i32, path: Path, ms: u32, back_ms: u32, delay: u32, done: Option<unsafe extern "C" fn(*mut sys::lv_anim_t)>) {
    // SAFETY: o is live; the callback is the one started below
    unsafe { sys::lv_anim_delete(o.0.cast(), Some(cb)) };
    if !kit::anim_enabled() {
        // SAFETY: o is live
        unsafe { cb(o.0.cast(), if back_ms > 0 { from } else { to }) };
        if let Some(d) = done {
            let mut a = MaybeUninit::<sys::lv_anim_t>::zeroed();
            // SAFETY: a descriptor only to carry var to the callback
            unsafe {
                sys::lv_anim_init(a.as_mut_ptr());
                sys::lv_anim_set_var(a.as_mut_ptr(), o.0.cast());
                d(a.as_mut_ptr());
            }
        }
        return;
    }
    let mut a = MaybeUninit::<sys::lv_anim_t>::zeroed();
    // SAFETY: lv_anim_init fills the descriptor; lv_anim_start copies it. The callbacks touch
    // only the door's parts, never the Ui (an early apply runs inside the caller's with()).
    unsafe {
        sys::lv_anim_init(a.as_mut_ptr());
        let a = a.as_mut_ptr();
        sys::lv_anim_set_var(a, o.0.cast());
        sys::lv_anim_set_exec_cb(a, Some(cb));
        sys::lv_anim_set_values(a, from, to);
        sys::lv_anim_set_duration(a, ms);
        sys::lv_anim_set_delay(a, delay);
        if back_ms > 0 {
            sys::lv_anim_set_reverse_duration(a, back_ms);
        }
        sys::lv_anim_set_path_cb(a, Some(path));
        if done.is_some() {
            sys::lv_anim_set_completed_cb(a, done);
        }
        sys::lv_anim_start(a);
    }
}

fn weekday(now: i64) -> usize {
    // 1970-01-01 was a Thursday
    (now.div_euclid(86400) + 4).rem_euclid(7) as usize
}

impl Ui {
    /// Built before the power menu, the sheets and the lost screen: all of them go over it.
    pub(super) fn build_ring_lock(&mut self) {
        let th = t();
        let f = uf();
        let root = kit::bx(Obj::layer_top(), 0, BAR_H, W, H - BAR_H, th.bg, 0);
        root.set_style_bg_opa(lv::OPA_TRANSP, 0);
        root.remove_flag(lv::LV_OBJ_FLAG_SCROLLABLE);
        // the sheet: the page's own background
        let panel = kit::bx(root, 0, 0, W, H - BAR_H, th.bg, 0);
        panel.remove_flag(lv::LV_OBJ_FLAG_SCROLLABLE);
        // the time, large, and the date
        let time = kit::label_w(panel, f.n64, th.t1, 0, CLOCK_Y - BAR_H, W, false, "");
        time.set_style_text_align(lv::LV_TEXT_ALIGN_CENTER, 0);
        let date = kit::label_w(panel, f.cj14, th.t2, 0, CLOCK_Y - BAR_H + f.n64.line_height() - 4, W, false, "");
        date.set_style_text_align(lv::LV_TEXT_ALIGN_CENTER, 0);
        // the status card: the home verdict in its tone on a wash, then the scenario and exits
        let cw = W - 2 * kit::MARGIN;
        let card = kit::card(panel, kit::MARGIN, CARD_Y - BAR_H, cw, CARD_HEAD + ROW_H * ROWS as i32);
        card.remove_flag(lv::LV_OBJ_FLAG_SCROLLABLE);
        card.remove_flag(lv::LV_OBJ_FLAG_CLICKABLE);
        // LVGL has no per-corner radius: a square patch covers the wash's bottom corners
        let wash = [kit::bx(card, 0, 0, cw, CARD_HEAD, th.wash, kit::R_CARD), kit::bx(card, 0, CARD_HEAD - kit::R_CARD, cw, kit::R_CARD, th.wash, 0)];
        let dot = kit::dot(card, kit::PAD, CARD_HEAD / 2 - 4, 8, th.green);
        let verdict = kit::label_w(card, f.cj20b, th.ok_t, kit::PAD + 14, (CARD_HEAD - f.cj20b.line_height()) / 2, cw - kit::PAD * 2 - 14, false, "");
        verdict.set_long_mode(lv::LV_LABEL_LONG_MODE_DOTS);
        let away = kit::label_w(card, f.cj12, th.t2, kit::PAD + 14, AWAY_Y, cw - kit::PAD * 2 - 14, false, "");
        away.set_long_mode(lv::LV_LABEL_LONG_MODE_DOTS);
        kit::show(away, false);
        let rows = std::array::from_fn(|i| {
            let y = CARD_HEAD + ROW_H * i as i32;
            let rule = kit::bx(card, kit::PAD, y, cw - kit::PAD, 1, th.sep, 0);
            let ly = y + (ROW_H - f.cj14.line_height()) / 2;
            let name = kit::label(card, f.cj13, th.t2, kit::PAD, ly + 1, "");
            let value = kit::label_w(card, f.cj14, th.t1, 72, ly, cw - 72 - kit::PAD, false, "");
            value.set_style_text_align(lv::LV_TEXT_ALIGN_RIGHT, 0);
            value.set_long_mode(lv::LV_LABEL_LONG_MODE_DOTS);
            (name, value, rule)
        });
        // a verification code that just arrived
        let code = [
            kit::bx(card, kit::PAD, CARD_HEAD, cw - kit::PAD, 1, th.sep, 0),
            kit::label(card, f.n36, th.acc_t, kit::PAD, CARD_HEAD + (CODE_H - f.n36.line_height()) / 2, ""),
            kit::label_w(card, f.cj13, th.t1, cw - kit::PAD - CODE_META_W, CARD_HEAD + 10, CODE_META_W, false, ""),
            kit::label_w(card, f.cj12, th.t2, cw - kit::PAD - CODE_META_W, CARD_HEAD + 32, CODE_META_W, false, ""),
        ];
        for o in &code[2..] {
            o.set_style_text_align(lv::LV_TEXT_ALIGN_RIGHT, 0);
            o.set_long_mode(lv::LV_LABEL_LONG_MODE_DOTS);
        }
        code[2].set_height(f.cj13.line_height());
        for o in code {
            kit::show(o, false);
        }
        // the handle at the foot: the thumb lifts the sheet by it
        let pill = kit::bx(panel, (W - HANDLE_W) / 2, HANDLE_Y - BAR_H, HANDLE_W, HANDLE_H, th.card, lv::RADIUS_CIRCLE);
        pill.remove_flag(lv::LV_OBJ_FLAG_SCROLLABLE);
        pill.remove_flag(lv::LV_OBJ_FLAG_CLICKABLE);
        pill.set_style_border_color(th.sep, 0);
        pill.set_style_border_width(1, 0);
        // the chevron and the words centred together (the English words are longer)
        let word = kit::label(pill, f.cj15, th.t1, 0, (HANDLE_H - f.cj15.line_height()) / 2 - 1, tr("上推解锁"));
        let chev = kit::label(pill, lv::montserrat(16), th.acc_t, 0, (HANDLE_H - 16) / 2 - 2, "\u{F077}");
        word.update_layout();
        chev.update_layout();
        let x0 = (HANDLE_W - 2 - chev.width() - 8 - word.width()) / 2;
        chev.set_x(x0);
        word.set_x(x0 + chev.width() + 8);
        let hint = kit::label_w(panel, f.cj12, th.t3, 24, HANDLE_Y + HANDLE_H + 10 - BAR_H, W - 48, false, tr("按住把手往上推"));
        hint.set_style_text_align(lv::LV_TEXT_ALIGN_CENTER, 0);
        // the sheet as a picture while a finger moves it, and its shadow on the page
        let shot = Obj::image(root);
        shot.remove_flag(lv::LV_OBJ_FLAG_CLICKABLE);
        shot.set_pos(0, 0);
        shot.add_flag(sys::lv_obj_flag_t::LV_OBJ_FLAG_OVERFLOW_VISIBLE);
        for o in [panel, shot] {
            let shade = kit::bx(o, 0, H - BAR_H, W, 14, 0x000000, 0);
            shade.set_style_bg_grad(0x000000, false, 0);
            shade.set_style_bg_grad_opas(if th.dark { 170 } else { 70 }, 0, 0);
            shade.remove_flag(lv::LV_OBJ_FLAG_CLICKABLE);
        }
        panel.add_flag(sys::lv_obj_flag_t::LV_OBJ_FLAG_OVERFLOW_VISIBLE);
        kit::show(shot, false);
        PARTS.with(|c| c.set(Parts { panel, shot, pill, chev, word }));
        // SAFETY: the display exists before any object; the callbacks only count
        unsafe {
            let d = sys::lv_display_get_default();
            sys::lv_display_add_event_cb(d, Some(refr_start), sys::lv_event_code_t::LV_EVENT_REFR_START, std::ptr::null_mut());
            sys::lv_display_add_event_cb(d, Some(frame_drawn), sys::lv_event_code_t::LV_EVENT_RENDER_READY, std::ptr::null_mut());
        }
        reset_door(&PARTS.with(Cell::get));
        kit::show(root, false);
        let l = &mut self.rl;
        (l.root, l.panel, l.time, l.date, l.card, l.wash, l.dot, l.verdict, l.away, l.rows, l.hint) = (root, panel, time, date, card, wash, dot, verdict, away, rows, hint);
        (l.code, l.c_head) = (code, CARD_HEAD);
        if self.rl.locked {
            self.rl_engage();
        }
    }

    /// Up, covering the pages and every sheet under the ones that stay on top.
    fn rl_engage(&mut self) {
        let l = &mut self.rl;
        l.locked = true;
        l.shown_ms = 0;
        l.lift.reset();
        l.c_help = true; // repaint the hint to its rest text
        reset_door(&PARTS.with(Cell::get));
        kit::show(l.root, true);
        l.root.move_foreground();
        self.rl_paint();
        // what stays over it
        if !self.lo.root.is_null() && !self.lo.root.hidden() {
            self.lo.root.move_foreground();
        }
        if self.powering_down() {
            self.power_cover_front();
        }
    }

    /// Gone at once (USB, pairing, the way back from standby, the setting turned off).
    pub(super) fn rl_clear(&mut self) {
        let l = &mut self.rl;
        l.locked = false;
        l.shown_ms = 0;
        l.lift.reset();
        if !l.root.is_null() {
            reset_door(&PARTS.with(Cell::get));
            kit::show(l.root, false);
        }
    }

    /// The screen went dark (Ui::idle): the lock goes up now, so the first lit frame is the lock.
    /// Not while the USB sheet or the pairing card is up (something deliberate under way).
    pub(super) fn rl_dark(&mut self) {
        let now = lv::tick_get() as i64;
        self.rl.dark_ms = now;
        self.rl.dark_auto = self.auto_slept;
        self.rl.dark_open = !self.rl.locked;
        self.rl.woke_dtap = false;
        if self.rl.dark_open {
            self.rl.away_boot = self.src.boot_s(&self.model);
            self.rl.away_sms = self.model.data.sms_new;
            self.rl.away_pct = self.model.data.batt_pct;
        }
        if self.rl.enabled && !self.rl.root.is_null() && !self.usbmode_visible() && !self.rl_pair_up() {
            self.rl_engage();
        }
    }

    /// Lit again (before the first frame goes to the panel, and from Ui::idle): a screen that
    /// only dimmed a moment ago while being read comes back unlocked; otherwise the lock's
    /// timeout starts.
    pub fn rl_wake(&mut self) {
        if !self.rl.locked || self.rl.shown_ms != 0 {
            return;
        }
        let now = lv::tick_get() as i64;
        if !logic::lock_on_wake(self.rl.enabled, self.rl.dark_auto && self.rl.dark_open, now - self.rl.dark_ms) {
            self.rl_clear();
            return;
        }
        self.rl.shown_ms = now.max(1);
        self.rl_paint();
    }

    /// The door where a finger `dy` px up from the press has it: the bolts first, then the
    /// door itself (as the picture), a little give when pulled down.
    fn rl_pose(&mut self, dy: i32) {
        let p = PARTS.with(Cell::get);
        if !shot_shown(&p) {
            set_latch(&p, dy);
        }
        show_shot(&p, dy >= UNLATCH);
        door_y(&p, if dy >= UNLATCH { UNLATCH - dy } else if dy < 0 { (-dy / 3).min(PULL_MAX) } else { 0 });
    }

    /// A pointer sample while the lock is up (pressed/x/y as the gate forwarded them).
    pub(super) fn rl_touch(&mut self, pressed: bool, x: i32, y: i32) {
        let now = lv::tick_get() as i64;
        let ev = self.rl.lift.step(pressed, x, y, now);
        let p = PARTS.with(Cell::get);
        match ev {
            LiftEv::None => {}
            LiftEv::Lift(dy) => {
                if dy == 0 && self.rl.last_dy == 0 && SHOT.with(Cell::get).is_null() {
                    // the press: stop what still moves, draw the picture now, before the finger does
                    reset_door(&p);
                    take_shot(&p);
                    frames_start();
                }
                // a lift that moves keeps the screen up; a contact resting on the handle does not
                if dy != self.rl.last_dy {
                    self.rl.shown_ms = now.max(1);
                }
                self.rl.last_dy = dy;
                self.rl_pose(dy);
            }
            LiftEv::Drop(dy) => {
                self.rl.last_dy = 0;
                let (n, ms, slow) = frames_take();
                eprintln!("ui: ring lock: fell back from {dy} px ({n} frames in {ms} ms, slowest {slow} ms; {})", frames_spent());
                let target = if shot_shown(&p) { p.shot } else { p.panel };
                run(target, anim_ty, OFF.with(Cell::get), 0, sys::lv_anim_path_bounce, FALL_MS, 0, 0, Some(fall_done));
            }
            LiftEv::Miss => {
                self.rl_help(true);
                run(p.panel, anim_ty, 0, -NUDGE_DY, sys::lv_anim_path_ease_out, NUDGE_MS, NUDGE_MS, 0, None);
            }
            LiftEv::Done(dy, v) => self.rl_unlock(dy, v),
        }
    }

    /// Let go high enough or flung: the door flies off at the finger's speed.
    fn rl_unlock(&mut self, dy: i32, v: i32) {
        let l = &mut self.rl;
        l.locked = false;
        l.shown_ms = 0;
        l.swallow = true;
        l.last_dy = 0;
        l.bag.clear();
        // the page under it counts as just touched: its own auto-off starts now
        lv::trigger_activity();
        self.auto_slept = false;
        let p = PARTS.with(Cell::get);
        let (n, ms, slow) = frames_take();
        eprintln!("ui: ring lock: unlocked, lifted {dy} px at {v} px/s ({n} frames in {ms} ms, slowest {slow} ms; {})", frames_spent());
        frames_start();
        self.rl_pose(dy.max(UNLATCH));
        let from = OFF.with(Cell::get);
        let to = -(H - BAR_H) - 20;
        let fly = ((from - to) * 1000 / v.max(FLY_V_MIN)).clamp(FLY_MIN_MS, FLY_MAX_MS);
        OPENING.with(|o| o.set(true));
        let target = if shot_shown(&p) { p.shot } else { p.panel };
        run(target, anim_ty, from, to, sys::lv_anim_path_ease_out, fly as u32, 0, 0, Some(open_done));
    }

    fn rl_help(&mut self, help: bool) {
        if self.rl.c_help == help {
            return;
        }
        self.rl.c_help = help;
        self.rl.hint.set_text(if help { tr("按住下面的把手，往上推开") } else { tr("按住把手往上推") });
        kit::text_color(self.rl.hint, if help { t().t1 } else { t().t3 });
    }

    /// Lock screens are up and lit: nothing lifted.
    fn rl_paint(&mut self) {
        if self.rl.root.is_null() || !self.rl.locked {
            return;
        }
        self.rl_help(false);
        self.rl_tick_paint();
    }

    /// The minute, the verdict, the scenario and the exits, only when they changed.
    fn rl_tick_paint(&mut self) {
        let now = self.now();
        let min = now.div_euclid(60);
        if self.rl.c_min != min {
            self.rl.c_min = min;
            let tm = clock::local(now);
            let (time, date) = if tm.year < 2024 {
                // the clock is not set yet: no made-up time
                ("—".to_string(), String::new())
            } else if lang::is_en() {
                const WD: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
                (clock::strftime("%H:%M", &tm), format!("{} {}", WD[weekday(now)], clock::strftime("%d %b", &tm).trim_start_matches('0')))
            } else {
                const WD: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];
                (clock::strftime("%H:%M", &tm), format!("{}月{}日 周{}", tm.mon, tm.mday, WD[weekday(now)]))
            };
            self.rl.time.set_text(&time);
            self.rl.date.set_text(&date);
        }
        let (verdict, tone) = self.home_verdict();
        if self.rl.c_verdict != verdict || self.rl.c_tone != tone {
            let th = t();
            let k = tone.clamp(0, 3) as usize;
            self.rl.verdict.set_text(&verdict);
            kit::text_color(self.rl.verdict, [th.ok_t, th.warn_t, th.bad_t, th.t3][k]);
            for w in self.rl.wash {
                w.set_style_bg_color([th.wash, th.wash_w, th.wash_b, th.track][k], 0);
            }
            self.rl.dot.set_style_bg_color([th.green, th.orange, th.red, th.t3][k], 0);
            self.rl.c_verdict = verdict;
            self.rl.c_tone = tone;
        }
        let away = self.rl_away_text();
        let mut rows = lock_rows(&self.model, self.home_lock_op());
        let code = if self.rl.show_code { lock_code(self.model.data.latest_code.as_ref(), now) } else { None };
        let head = if away.is_empty() { CARD_HEAD } else { CARD_HEAD_AWAY };
        let code_h = if code.is_some() { CODE_H } else { 0 };
        // the card never grows past its tallest without a code: the last rows give way
        rows.truncate(((CARD_HEAD_AWAY + ROW_H * ROWS as i32 - head - code_h) / ROW_H) as usize);
        let info: String = rows.iter().map(|(a, b)| format!("{a}\t{b}\n")).collect();
        let moved = self.rl.c_head != head || self.rl.c_code.is_some() != code.is_some();
        if self.rl.c_away != away {
            self.rl.away.set_text(&away);
            kit::show(self.rl.away, !away.is_empty());
            self.rl.c_away = away;
        }
        // placed again when the head changes under it (the 「离开」 line comes later than the code)
        if moved || self.rl.c_code != code {
            let [rule, digits, from, ago] = self.rl.code;
            for o in self.rl.code {
                kit::show(o, code.is_some());
            }
            if let Some((c, f, a)) = &code {
                digits.set_text(c);
                from.set_text(f);
                ago.set_text(a);
            }
            rule.set_y(head);
            let top = head + (CODE_H - uf().n36.line_height()) / 2;
            digits.set_y(top);
            from.set_y(head + 10);
            ago.set_y(head + 32);
            self.rl.c_code = code;
        }
        if moved {
            self.rl.c_head = head;
            self.rl.wash[0].set_height(head);
            self.rl.wash[1].set_y(head - kit::R_CARD);
            for (i, &(name, value, rule)) in self.rl.rows.iter().enumerate() {
                let y = head + code_h + ROW_H * i as i32;
                let ly = y + (ROW_H - uf().cj14.line_height()) / 2;
                rule.set_y(y);
                name.set_y(ly + 1);
                value.set_y(ly);
            }
        }
        if moved || self.rl.c_info != info {
            for (i, &(name, value, rule)) in self.rl.rows.iter().enumerate() {
                let r = rows.get(i);
                for o in [name, value, rule] {
                    kit::show(o, r.is_some());
                }
                if let Some((a, b)) = r {
                    name.set_text(a);
                    value.set_text(b);
                }
            }
            self.rl.card.set_height(head + code_h + ROW_H * rows.len() as i32);
            kit::show(self.rl.wash[1], code_h > 0 || !rows.is_empty());
            self.rl.c_info = info;
        }
    }

    /// Seconds the screen has not been in use (0 = not known).
    fn rl_away_span(&self) -> i64 {
        if self.rl.away_boot == 0 { 0 } else { self.src.boot_s(&self.model) - self.rl.away_boot }
    }

    /// What the lock wants to know of the core this wake (data::away): once, after a long dark.
    pub(super) fn rl_away_ask(&self) -> Ask {
        let span = self.rl_away_span();
        if !self.rl.locked || self.rl.shown_ms == 0 || span < AWAY_MIN_S || !self.bl_is_on() {
            return Ask::default();
        }
        Ask { since: self.rl.away_boot, wake: self.rl.shown_ms, span }
    }

    fn rl_away_text(&self) -> String {
        if self.rl.shown_ms == 0 {
            return String::new(); // dark: the next wake says it
        }
        let m = &self.model;
        let items = m.away.as_ref().filter(|a| a.since == self.rl.away_boot).map_or(&[][..], |a| &a.items);
        let room = W - 2 * kit::MARGIN - kit::PAD * 2 - 14;
        away_line(
            self.rl_away_span(),
            items,
            m.data.sms_new - self.rl.away_sms,
            (self.rl.away_pct, m.data.batt_pct),
            lang::is_en(),
            |s| lv::text_w(s.as_bytes(), uf().cj12) <= room,
        )
    }

    /// Something else is over the lock and takes the finger.
    fn rl_covered(&self) -> bool {
        self.power_menu_visible() || self.rl_stays_lit()
    }

    /// Something over the lock that keeps the screen lit (the power menu does not: one opened
    /// by a key held in a bag goes dark with the lock).
    fn rl_stays_lit(&self) -> bool {
        self.powering_down() || self.usbmode_visible() || self.rl_pair_up() || (!self.lo.root.is_null() && !self.lo.root.hidden())
    }

    /// A touch on what is over the lock (the power menu): a new press restarts the timer (a
    /// contact that just stays down, as in a bag, does not).
    pub(super) fn rl_touched(&mut self, pressed: bool) {
        let down = pressed && !self.rl.cov_was;
        self.rl.cov_was = pressed;
        if down && self.rl.locked && self.rl.shown_ms != 0 {
            self.rl.shown_ms = (lv::tick_get() as i64).max(1);
        }
    }

    /// The pairing card is up (only the private build has one).
    fn rl_pair_up(&self) -> bool {
        false
    }

    /// The lock takes this touch (it is up, lit, and nothing is over it).
    pub(super) fn rl_holds(&self) -> bool {
        self.rl.locked && !self.rl_covered()
    }

    /// From the key poll and refresh(): the time on the lock, and nobody turning for
    /// [`logic::LOCK_SHOW_MS`] = dark again, the same kind of dark it came from (a double tap
    /// wakes it again only if it did before, and not while the bag rests the double tap).
    pub(super) fn rl_tick(&mut self) {
        if !self.rl.locked || self.rl.root.is_null() {
            return;
        }
        if !self.bl_is_on() {
            return;
        }
        if self.rl.shown_ms == 0 {
            // lit without going through rl_wake (lit by someone else)
            self.rl_wake();
            if !self.rl.locked {
                return;
            }
        }
        self.rl_tick_paint();
        let now = lv::tick_get() as i64;
        if self.rl_stays_lit() || now - self.rl.shown_ms < logic::LOCK_SHOW_MS {
            return;
        }
        if self.power_menu_visible() {
            self.power_menu_disarm();
            self.power_menu_set(false);
        }
        // the next wake starts at rest (changed now, while it goes dark); a contact still on
        // the knob counts for nothing until it lifts
        self.rl_help(false);
        self.rl.lift.reset();
        reset_door(&PARTS.with(Cell::get));
        let bag = self.rl.woke_dtap && self.rl.bag.strike(now);
        eprintln!("ui: ring lock: nobody turned, dark again{}", if bag { "; in a bag: double tap rests 10 min" } else { "" });
        self.src.bl_off();
        self.sync();
        self.auto_slept = self.rl.dark_auto;
        self.rl.shown_ms = 0;
    }

    /// The setting (系统 › 屏幕).
    pub(super) fn rl_set_enabled(&mut self, on: bool) {
        self.rl.enabled = on;
        if !on {
            self.rl_clear();
        }
    }

    /// The double tap may wake the screen (not while a bag rests it).
    pub(super) fn rl_dtap_ok(&self) -> bool {
        !self.rl.enabled || self.rl.bag.dtap_ok(lv::tick_get() as i64)
    }

    /// The render test: the lock as it shows lit, lifted `dy` px (0 = at rest, nothing taken).
    pub fn rl_show_for_test(&mut self, dy: i32) {
        // a model with what happened meanwhile: the line shows
        self.rl.away_boot = self.model.away.as_ref().map_or(0, |a| a.since);
        (self.rl.away_sms, self.rl.away_pct) = (self.model.data.sms_new, self.model.data.batt_pct);
        self.rl_engage();
        self.rl.shown_ms = (lv::tick_get() as i64).max(1);
        self.rl_paint();
        if dy != 0 {
            take_shot(&PARTS.with(Cell::get));
            self.rl_pose(dy);
        }
    }

    /// The render test: the door flying off `ms` in, let go at the line.
    pub fn rl_open_for_test(&mut self, ms: i32) {
        self.rl_show_for_test(LIFT_DONE);
        let from = OFF.with(Cell::get);
        let to = -(H - BAR_H) - 20;
        door_y(&PARTS.with(Cell::get), from + (to - from) * ease_out(ms, FLY_MAX_MS) / 1000);
    }

    /// The render test: the lock gone at once.
    pub fn rl_clear_for_test(&mut self) {
        self.rl_clear();
    }

    pub fn rl_locked(&self) -> bool {
        self.rl.locked
    }

    /// A finger is lifting the door (LVGL sees no press: the gate keeps it).
    pub fn rl_lifting(&self) -> bool {
        self.rl.lift.lifting
    }
}

#[cfg(test)]
mod tests {
    use super::{away_line, ease_out, lock_code, mix, span_text, weekday};
    use crate::logic::{NET_BAD, NET_NEUTRAL, NET_OK};
    use ui_model::away_item_t;

    #[test]
    fn away_says_the_worst_first_and_only_what_fits() {
        let it = |text: &str, tone| away_item_t { text: text.into(), tone };
        let items = [it("蜂窝断过 1 次", NET_BAD), it("切到外出", NET_NEUTRAL), it("自动修复 1 次", NET_OK)];
        let all = |_: &str| true;
        assert_eq!(away_line(7800, &items[1..2], 1, (80, 75), false, all), "离开 2 小时：短信 1 条，切到外出");
        assert_eq!(away_line(7200, &items, 2, (80, 61), false, all), "离开 2 小时：蜂窝断过 1 次，短信 2 条，切到外出，另 2 件");
        assert_eq!(away_line(7200, &items, 2, (80, 61), false, |s| s.chars().count() < 30), "离开 2 小时：蜂窝断过 1 次，短信 2 条，另 3 件");
        // too long whatever is left out: the first one, cut by the label
        assert_eq!(away_line(7200, &items[..1], 0, (0, 0), false, |_| false), "离开 2 小时：蜂窝断过 1 次");
        assert_eq!(away_line(900, &[], 0, (80, 61), true, all), "Away 15 min: battery 80→61%");
        // nothing happened, SMS read elsewhere, or a short dark: no line
        assert_eq!(away_line(7200, &[], 0, (80, 75), false, all), "");
        assert_eq!(away_line(7200, &[], -1, (0, 50), false, all), "");
        assert_eq!(away_line(599, &items, 2, (80, 61), false, all), "");
    }

    #[test]
    fn spans() {
        let zh: Vec<String> = [600, 3600, 7800, 86400, 97200].iter().map(|s| span_text(*s, false)).collect();
        assert_eq!(zh, ["10 分钟", "1 小时", "2 小时", "1 天", "1 天"]);
        assert_eq!(span_text(97200, true), "1 d");
    }

    #[test]
    fn colour_mix_and_weekday() {
        assert_eq!(mix(0x0000ff, 0x00ff00, 0), 0x0000ff);
        assert_eq!(mix(0x0000ff, 0x00ff00, 1000), 0x00ff00);
        assert_eq!(mix(0x0000ff, 0x00ff00, 5000), 0x00ff00);
        assert_eq!(mix(0x000000, 0xffffff, 500), 0x7f7f7f);
        // 2026-12-16 was a Wednesday; 1970-01-01 a Thursday
        assert_eq!(weekday(1797379200), 3);
        assert_eq!(weekday(0), 4);
    }

    #[test]
    fn easing_ends() {
        for span in [60, 160, 250] {
            assert_eq!((ease_out(0, span), ease_out(span, span), ease_out(-5, span), ease_out(span + 9, span)), (0, 1000, 0, 1000));
        }
        assert!(ease_out(30, 60) > 500);
    }

    #[test]
    fn a_code_stays_ten_minutes() {
        let c = ui_model::sms_code_t { at: 1000, code: "482913".into(), from: "10086".into() };
        assert_eq!(lock_code(Some(&c), 1030).unwrap().2, "刚刚");
        assert_eq!(lock_code(Some(&c), 1185), Some(("482913".into(), "10086".into(), "3 分钟前".into())));
        assert!(lock_code(Some(&c), 1600).is_some());
        assert_eq!(lock_code(Some(&c), 1601), None);
        assert_eq!(lock_code(Some(&c), 800), None);
        assert_eq!(lock_code(None, 1000), None);
    }
}
