//! Offscreen render (--render): replay one run of the C render test
//! on the Rust screen, so the two can be compared shot for shot (manager
//! docs/designs/u60-touch-rewrite.md §4).
//!
//! The C test's --dump-model=DIR writes the run log DIR/index-<name>.txt (its header has the
//! grammar) and the view models DIR/<hash>.json. This harness sets up LVGL as the C test does
//! (DIRECT render mode into one 320×480 RGB565 buffer, a tick that only moves in settle(), 20 ms
//! per lv_timer_handler call, ui.conf with the theme, autooff=0 and the language), feeds the
//! models at the same refreshes, makes the same taps with a real pointer indev, shoots the same
//! pages and runs the same text/glyph/geometry checks. Each shot's pixel hash is compared with
//! the C one in the log; the checks' outcome with C's.
//!
//!   luyaz-ui --render --models=DIR --name=SCENE-THEME[-en] [--pages=home,…] [--png=DIR]
//!                [--expect=FILE] [--keep-going] [--dump]
//!
//! --pages: report only these pages (all steps still run). --png: PNGs of the reported shots,
//! DIR/<name>-<page>.<k>.png (the C test's names). The run stops at the first step the Rust
//! screen does not have yet (a page or a control from a later milestone): what came before
//! counts, nothing after it is reported. --keep-going skips such steps instead and marks every
//! later result "(after a skipped step)".
//!
//! Output, one line each: "SAME <shot>", "DIFF <shot>", "  FAIL [scene/theme(/en)] <check>"
//! (as C prints it), "CHECKS <page> same|differ …", "TIMELINE …" (the run drifted from C's),
//! "STOP <line>: <step>", and a summary.
//!
//! --still: after the run, each tab is left on the last model for a few refreshes and every area
//! invalidated meanwhile is printed ("STILL <tab> <n> x1,y1-x2,y2 …"). A refresh that finds
//! nothing changed must invalidate nothing, else the device's quiet loop wakes every second.
//! LUYAZ_STILL_WHO=1 names the object in each area; LUYAZ_STILL_BT=1 prints who invalidated it (needs
//! a build with symbols: CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_DEBUG=1).
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

mod checks;

use crate::conf::Conf;
use crate::logic::{self, Launch};
use crate::source::{self, Activity, NiAct, Polled, Source};
use crate::lv::{self, sys, Obj};
use crate::ui::{self, Sub, SUBS, TABS};
use checks::Checks;
use ui_model::Model;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

const W: usize = 320;
const H: usize = 480;

static TICK: AtomicU32 = AtomicU32::new(0);
/// LVGL wants its draw buffer aligned (LV_DRAW_BUF_ALIGN)
#[repr(C, align(64))]
struct Fb([u16; W * H]);
static mut FB: Fb = Fb([0; W * H]);

unsafe extern "C" fn tick_cb() -> u32 {
    TICK.load(Ordering::Relaxed)
}

unsafe extern "C" fn flush_cb(d: *mut sys::lv_display_t, _a: *const sys::lv_area_t, _px: *mut u8) {
    // SAFETY: LVGL's display; DIRECT mode drew into FB already
    unsafe { sys::lv_display_flush_ready(d) };
}

/// The virtual finger (render_test finger_cb): taps go through LVGL's real hit-testing, behind
/// the same gate the device puts in front of the touchscreen.
static FX: AtomicI32 = AtomicI32::new(0);
static FY: AtomicI32 = AtomicI32::new(0);
static FDOWN: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn finger_cb(_in: *mut sys::lv_indev_t, d: *mut sys::lv_indev_data_t) {
    let (x, y, down) = (FX.load(Ordering::Relaxed), FY.load(Ordering::Relaxed), FDOWN.load(Ordering::Relaxed));
    let pressed = ui::with(|u| u.touch_filter(down, x, y));
    // SAFETY: LVGL's read buffer for this call
    unsafe {
        (*d).point = sys::lv_point_t { x, y };
        (*d).state = if pressed { sys::lv_indev_state_t::LV_INDEV_STATE_PRESSED } else { sys::lv_indev_state_t::LV_INDEV_STATE_RELEASED };
    }
}

fn settle(ms: u32) {
    let mut t = 0;
    while t < ms {
        TICK.fetch_add(20, Ordering::Relaxed);
        // SAFETY: LVGL is initialised; one thread
        unsafe { sys::lv_timer_handler() };
        t += 20;
    }
}

fn fnv64(b: &[u8]) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for &c in b {
        h ^= c as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// The view models of one run, loaded once per hash.
struct Models {
    dir: String,
    cache: HashMap<String, Rc<Model>>,
}

impl Models {
    fn get(&mut self, hash: &str) -> Result<Rc<Model>, String> {
        if let Some(m) = self.cache.get(hash) {
            return Ok(m.clone());
        }
        let path = format!("{}/{hash}.json", self.dir);
        let s = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
        let m = Rc::new(Model::from_json(&s).map_err(|e| format!("{path}: {e}"))?);
        self.cache.insert(hash.to_string(), m.clone());
        Ok(m)
    }
}

/// A C subpage name (SUB_SMS …) as the Rust one.
fn sub_by_name(n: &str) -> Option<Sub> {
    let want: String = n.strip_prefix("SUB_")?.split('_').map(|w| w[..1].to_string() + &w[1..].to_lowercase()).collect();
    SUBS.iter().copied().find(|s| format!("{s:?}") == want)
}

/// An object by its path from the C log ("scr/0/1/3"), if this tree has it.
fn resolve(path: &str) -> Option<Obj> {
    let mut it = path.split('/');
    // SAFETY: LVGL is initialised
    let mut o = match it.next()? {
        "scr" => Obj::screen_active(),
        "top" => Obj::layer_top(),
        "sys" => Obj(unsafe { sys::lv_display_get_layer_sys(std::ptr::null_mut()) }),
        // Stable overlay roots for motion replays; children are panel (0), cancel (1).
        "power" => ui::with(|u| u.pw.sheet.scrim),
        "lost" => ui::with(|u| u.lo.root),
        "usb" => ui::with(|u| u.um.sheet.scrim),
        "exit" => ui::with(|u| u.ex.xm.scrim),
        _ => return None,
    };
    for k in it {
        let i: u32 = k.parse().ok()?;
        if i >= o.child_count() {
            return None;
        }
        o = o.child(i as i32);
    }
    Some(o)
}

/// The scroll body of a page: the first scrollable descendant that has overflow.
fn find_scroller(o: Obj) -> Option<Obj> {
    if o.is_null() || o.hidden() {
        return None;
    }
    if o.has_flag(lv::LV_OBJ_FLAG_SCROLLABLE) && o.scroll_dir() & sys::lv_dir_t::LV_DIR_VER != 0 {
        o.update_layout();
        if o.scroll_bottom() > 0 || o.scroll_y() > 0 {
            return Some(o);
        }
    }
    (0..o.child_count() as i32).find_map(|i| find_scroller(o.child(i)))
}

/// The model an action in the current step leaves, by hash.
type Pending = Rc<RefCell<Option<(String, Rc<Model>)>>>;

/// The data side as the C render test's fixtures answer: every model
/// comes from the run log (one per refresh where it changed, one after each step that changed
/// it), the polls say what the fixtures' polls say, the actions answer what theirs answer, and
/// what C reads live is read from the model.
struct Replay {
    /// the model of refresh n
    feed: BTreeMap<u32, (String, Rc<Model>)>,
    /// the model the current step leaves (the log's model line after it)
    step: Pending,
    /// the hash of the model last handed out
    cur: Rc<RefCell<String>>,
    next: Option<Rc<Model>>,
    /// real sysfs backlight for --brightcheck; None in fixture replays
    bl: Option<plat::backlight::Backlight>,
}

impl Replay {
    /// An action: what it changed is the model line that follows the step.
    fn acted(&mut self) {
        if let Some((h, m)) = self.step.borrow_mut().take() {
            *self.cur.borrow_mut() = h;
            self.next = Some(m);
        }
    }
}

impl Source for Replay {
    fn pump(&mut self, _now_ms: u32) -> bool {
        false
    }
    fn data_fd(&self) -> i32 {
        -1
    }
    fn poll(&mut self, n: u32, a: &Activity) -> Polled {
        if let Some((h, m)) = self.feed.remove(&n) {
            *self.cur.borrow_mut() = h;
            self.next = Some(m);
        }
        // the fixtures' polls: most say "changed" every time, these never, diagnose when active
        Polled {
            scenario: true,
            netinfo: true,
            screen: false,
            tailscale: true,
            chill: true,
            chill_home: false,
            esim: true,
            speedtest: true,
            servers: true,
            ladder: false,
            battery: false,
            versions: false,
            landing: false,
            direct_lat: false,
            today: false,
            away: false,
            usage: false,
            adblock: false,
            alerts: true,
            lost: false,
            diagnose: a.diag,
        }
    }
    fn take_model(&mut self) -> Option<Rc<Model>> {
        self.next.take()
    }
    fn now(&self, m: &Model) -> i64 {
        m.now
    }
    fn boot_s(&self, m: &Model) -> i64 {
        m.boot_s
    }
    fn bl_is_on(&self, m: &Model) -> bool {
        self.bl.as_ref().map_or(m.bl_is_on != 0, |b| b.is_on())
    }
    fn bl_panel_lit(&self, m: &Model) -> bool {
        self.bl.as_ref().map_or(m.bl_panel_lit != 0, |b| b.panel_lit())
    }
    fn bl_is_lit(&mut self, m: &Model) -> bool {
        self.bl.as_mut().map_or(m.bl_is_lit != 0, |b| b.is_lit())
    }
    fn bl_get(&self, m: &Model) -> i32 {
        self.bl.as_ref().map_or(m.bl_get, |b| b.get())
    }
    fn bl_max(&self, m: &Model) -> i32 {
        self.bl.as_ref().map_or(m.bl_max, |b| b.max())
    }
    fn frames(&self, m: &Model) -> u64 {
        m.frames
    }
    fn touch_reports(&self, m: &Model) -> u64 {
        m.touch_reports
    }
    fn core_version(&self, m: &Model) -> u64 {
        m.core_version
    }
    fn health_count(&self, m: &Model) -> i32 {
        m.health_n
    }
    fn sms_delete_armed(&self, m: &Model, i: usize) -> bool {
        m.sms_armed == i as i32
    }
    // the backlight's effect comes as the model line after the step
    fn bl_on(&mut self) {
        if let Some(b) = &mut self.bl {
            b.on();
        }
        self.acted();
    }
    fn bl_off(&mut self) {
        if let Some(b) = &mut self.bl {
            b.off();
        }
        self.acted();
    }
    fn bl_set(&mut self, level: i32) {
        if let Some(b) = &mut self.bl {
            b.set(level);
        }
        self.acted();
    }
    fn bl_remember(&mut self, level: i32) {
        if let Some(b) = &mut self.bl {
            b.remember(level);
        }
    }
    fn bl_release(&mut self, why: &str) {
        if let Some(b) = &mut self.bl {
            b.release(why);
        }
    }
    fn bl_held(&self) -> bool {
        self.bl.as_ref().is_some_and(plat::backlight::Backlight::is_held)
    }
    fn key_poll(&mut self, _now_ms: u32) -> i32 {
        source::KEY_EV_NONE
    }
    fn key_fd(&self) -> i32 {
        -1
    }
    fn key_held(&self) -> bool {
        false
    }
    fn charge_ask(&mut self, _ask: crate::data::battery::Ask) -> bool {
        self.acted();
        true
    }
    fn data_set_pace(&mut self, _panel_lit: bool) {}
    fn data_release_pace(&mut self) {}
    fn data_control_fb(&mut self, _a: &str, _p: &str, _fa: &str, _fb: Option<&str>) -> bool {
        self.acted();
        true
    }
    fn data_control_undo(&mut self, _a: &str, _p: &str) -> bool {
        self.acted();
        true
    }
    fn journal_list(&mut self, m: &Model) -> Option<String> {
        m.journal.clone()
    }
    fn sms_mark_read_id(&mut self, _id: i64) {
        self.acted();
    }
    fn sms_mark_all_read(&mut self) {
        self.acted();
    }
    fn sms_delete_id(&mut self, _id: i64) {
        self.acted();
    }
    fn sms_delete_tap(&mut self, _i: usize) -> bool {
        self.acted();
        false
    }
    fn alerts_mark_all_read(&mut self) {
        self.acted();
    }
    fn versions_check(&mut self) {
        self.acted();
    }
    /// profile 0 is the one in use (on each card); another arms
    fn esim_select(&mut self, _card: usize, i: usize) -> i32 {
        self.acted();
        if i == 0 { source::ESIM_SEL_CURRENT } else { source::ESIM_SEL_ARMED }
    }
    /// the core said yes at once (LUYAZ_RENDER_REREAD=<error code> says no with it)
    fn sim_reread(&mut self, _slot: i32) -> bool {
        self.acted();
        REREAD_FIX.with(|r| r.set(true));
        true
    }
    fn sim_reread_take(&mut self) -> Option<(i32, String)> {
        REREAD_FIX.with(|r| r.replace(false)).then(|| match std::env::var("LUYAZ_RENDER_REREAD") {
            Ok(e) if !e.is_empty() => (409, e),
            _ => (200, String::new()),
        })
    }
    /// 扫码连接 in the harness: SHARE_FIX's answers (none set: no worker)
    fn wifi_share_ask(&mut self, ap: Option<&str>) -> Option<u32> {
        SHARE_FIX.with(|f| {
            let mut f = f.borrow_mut();
            let r = if ap.is_some() { f.key.clone() } else { f.list.clone() }?;
            f.n += 1;
            f.out = (!f.hold).then_some((f.n, r));
            Some(f.n)
        })
    }
    fn wifi_share_take(&mut self) -> Option<(u32, crate::data::wifi_share::Share)> {
        SHARE_FIX.with(|f| f.borrow_mut().out.take())
    }
    fn wifi_share_drop(&mut self) {
        SHARE_FIX.with(|f| f.borrow_mut().out = None);
    }
    fn sms_delete_arm(&mut self, _i: usize) {
        SMS_ARMS.with(|c| c.set(c.get() + 1));
        self.acted();
    }
    fn speedtest_start(&mut self, _chill: bool, _roaming_ok: bool) -> bool {
        self.acted();
        true
    }
    fn ladder_start(&mut self, _busy_ok: bool, _roaming_ok: bool) {
        self.acted();
    }
    fn ladder_stop(&mut self) {
        self.acted();
    }
    fn ladder_dismiss(&mut self) {
        self.acted();
    }
    fn ladder_browse(&mut self, _open: bool) {
        self.acted();
    }
    fn ladder_open(&mut self, _i: usize) {
        self.acted();
    }
    fn speedtest_stop(&mut self) -> bool {
        self.acted();
        true
    }
    fn speedtest_select_server(&mut self, _i: i32) {
        self.acted();
    }
    fn scenario_kick(&mut self) {
        self.acted();
    }
    fn netinfo_act(&mut self, _a: NiAct) {
        self.acted();
    }
    fn netinfo_pin(&mut self, _id: &str) {
        self.acted();
    }
    fn netinfo_apn_use(&mut self, _id: &str) {
        self.acted();
    }
    fn netinfo_hurry(&mut self, _secs: i32) {}
    fn diagnose_kick(&mut self) {}
    fn diagnose_poll(&mut self, active: bool) -> bool {
        self.acted();
        active
    }
    fn diagnose_start(&mut self) -> bool {
        self.acted();
        true
    }
    fn diagnose_speed(&mut self) -> bool {
        self.acted();
        true
    }
    fn diagnose_feedback(&mut self, _right: bool) -> bool {
        self.acted();
        true
    }
    fn scenario_chill_set(&mut self, _on: bool) -> bool {
        self.acted();
        true
    }
    fn chill_set_exit(&mut self, _state: &str) -> bool {
        self.acted();
        true
    }
    fn chill_select_node(&mut self, _i: usize) -> bool {
        self.acted();
        true
    }
    fn chill_select_group(&mut self, _i: usize) -> bool {
        self.acted();
        true
    }
    fn chill_set_profile(&mut self, _p: &str) -> bool {
        self.acted();
        true
    }
    fn chill_test_delay(&mut self) -> i32 {
        println!("ACTION chill_test_delay");
        self.acted();
        1
    }
    fn chill_home_set(&mut self, _item: usize, _on: bool) -> (i32, String) {
        self.acted();
        (202, String::new())
    }
    /// two hours from now
    fn chill_home_extend(&mut self, m: &Model) -> Option<i64> {
        self.acted();
        Some(m.now + 7200)
    }
    fn chill_home_read(&mut self) {
        self.acted();
    }
    /// the harness stays in this process
    fn exec(&mut self, _l: &Launch) -> i32 {
        self.acted();
        -1
    }
    fn request_vendor(&mut self) -> bool {
        true
    }
    fn vendor_fallback(&mut self) {}
    fn power_fallback(&mut self, _reboot: bool) {}
    fn power_last_resort(&mut self) {}
    fn power_mode(&mut self) -> String {
        String::new()
    }
    fn lang_hold(&mut self) {}
    fn alert_theme_paused(&mut self) {}
    /// None, as C's render test had it (the switches read off); LUYAZ_RENDER_AUX="w24,w5,psm"
    /// (e.g. "1,1,0", the screenshots) gives the radios and power save instead.
    fn aux_read(&mut self) -> Option<(i32, i32, i32)> {
        let v = std::env::var("LUYAZ_RENDER_AUX").ok()?;
        let n: Vec<i32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        match n[..] {
            [a, b, c] => Some((a, b, c)),
            _ => None,
        }
    }
}

/// 扫码连接 in the harness: what the core answers to a list read and a key read.
#[derive(Default)]
struct ShareFix {
    list: Option<crate::data::wifi_share::Share>,
    key: Option<crate::data::wifi_share::Share>,
    n: u32,
    out: Option<(u32, crate::data::wifi_share::Share)>,
    /// answers held back (the drawer stays at 正在读取…)
    hold: bool,
}

thread_local! {
    static SHARE_FIX: RefCell<ShareFix> = RefCell::new(ShareFix::default());
    /// SMS rows armed by a long press, in the harness
    static SMS_ARMS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// 重新读取卡槽 in the harness: a request is out
    static REREAD_FIX: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}


struct Shot {
    name: String,
    refreshes: u32,
    tick: u32,
    model: String,
    px: u64,
}

struct Run {
    disp: *mut sys::lv_display_t,
    name: String,
    /// "[scene/theme(/en)]" as C prints it
    tag: String,
    png: Option<String>,
    pages: Option<Vec<String>>,
    checks: Checks,
    shots: Vec<Shot>,
    /// this page's shots not yet matched with the C log's shot lines (by index into shots)
    pending: Vec<usize>,
    /// a step was skipped (--keep-going): what follows may not be what C drew
    skipped: bool,
    /// the model the screen has now (hash)
    cur: Rc<RefCell<String>>,
    n_same: usize,
    n_diff: usize,
    n_checked: usize,
    n_checks_differ: usize,
    timeline: usize,
}

impl Run {
    fn wanted(&self, page: &str) -> bool {
        self.pages.as_ref().is_none_or(|p| p.iter().any(|x| x == page))
    }

    fn shot(&mut self, page: &str, k: usize) {
        self.capture(page, k, true);
    }

    /// Motion frames intentionally clip moving content. Check geometry on settled shots.
    fn capture(&mut self, page: &str, k: usize, check_geometry: bool) {
        Obj::screen_active().invalidate();
        Obj::layer_top().invalidate();
        // SAFETY: the display this harness created
        unsafe { sys::lv_refr_now(self.disp) };
        if check_geometry {
            self.checks.geo_walk(Obj::screen_active());
            self.checks.geo_walk(Obj::layer_top());
        }
        // SAFETY: rendering is done; FB is not touched until the next lv call
        let fb = unsafe { std::slice::from_raw_parts((&raw const FB).cast::<u16>(), W * H) };
        // SAFETY: the same memory as bytes
        let px = fnv64(unsafe { std::slice::from_raw_parts(fb.as_ptr().cast::<u8>(), W * H * 2) });
        let name = format!("{page}.{k}");
        if self.wanted(page)
            && let Some(dir) = &self.png
        {
            let path = format!("{dir}/{}-{name}.png", self.name);
            if let Err(e) = std::fs::write(&path, plat::png_rgb565(W as u32, H as u32, fb)) {
                eprintln!("render: {path}: {e}");
            }
        }
        let refreshes = ui::with(|u| u.refreshes);
        self.shots.push(Shot { name, refreshes, tick: TICK.load(Ordering::Relaxed), model: self.cur.borrow().clone(), px });
        self.pending.push(self.shots.len() - 1);
    }

    /// Before the next page: shots Rust took that C did not.
    fn unmatched(&mut self) {
        for i in std::mem::take(&mut self.pending) {
            let s = &self.shots[i];
            let page = s.name.rsplit_once('.').map_or(s.name.as_str(), |p| p.0);
            if self.wanted(page) {
                println!("TIMELINE {} {}: Rust shot it, C did not", self.tag, s.name);
                self.timeline += 1;
            }
        }
    }

    /// Shoot a page top to bottom; collect its texts (render_test shoot_page).
    fn shoot_page(&mut self, page: &str, root: Obj) {
        self.unmatched();
        self.checks.texts_clear();
        self.checks.collect(root);
        self.checks.collect(Obj::layer_top());
        let Some(sc) = find_scroller(root) else {
            self.shot(page, 0);
            return;
        };
        sc.scroll_to_y(0);
        let step = (sc.height() - 60).max(60);
        let mut y = 0;
        for k in 0..12 {
            sc.scroll_to_y(y);
            sc.update_layout();
            self.shot(page, k);
            if sc.scroll_bottom() <= 0 {
                break;
            }
            y += step;
        }
        sc.scroll_to_y(0);
    }

    /// A C shot line: the next Rust shot must be the same one, drawn at the same moment from
    /// the same model, with the same pixels.
    fn c_shot(&mut self, f: &[&str]) {
        let [name, model, refreshes, tick, px] = f[..] else { return };
        let page = name.rsplit_once('.').map_or(name, |p| p.0);
        let Some(k) = self.pending.iter().position(|&i| self.shots[i].name == name) else {
            if self.wanted(page) {
                println!("TIMELINE {} {name}: C shot it, Rust did not", self.tag);
                self.timeline += 1;
            }
            return;
        };
        let s = &self.shots[self.pending.remove(k)];
        if s.refreshes.to_string() != refreshes || s.tick.to_string() != tick || s.model != model {
            println!(
                "TIMELINE {} C {name} refresh {refreshes} tick {tick} model {model}, Rust {} refresh {} tick {} model {}",
                self.tag, s.name, s.refreshes, s.tick, s.model
            );
            self.timeline += 1;
        }
        if !self.wanted(page) {
            return;
        }
        let note = if self.skipped { " (after a skipped step)" } else { "" };
        if format!("{:016x}", s.px) == px {
            println!("SAME {}-{name}{note}", self.name);
            self.n_same += 1;
        } else {
            println!("DIFF {}-{name}{note}", self.name);
            self.n_diff += 1;
        }
    }

    /// page_done, then C's outcome of the same checks (the cfail lines and the checked line).
    fn page_done(&mut self, page: &str, c_fails: &[&[u8]], c_checked: &[&str]) {
        self.checks.page_done(page);
        if !self.wanted(page) {
            return;
        }
        self.n_checked += 1;
        let mut o = std::io::stdout().lock();
        for f in &self.checks.fails {
            let _ = o.write_all(format!("  FAIL {} ", self.tag).as_bytes());
            let _ = o.write_all(f);
            let _ = o.write_all(b"\n");
        }
        let rust = format!("{} {} {}", self.checks.pass, self.checks.fails.len(), self.checks.ntrunc);
        let c = c_checked.get(1..).map(|v| v.join(" ")).unwrap_or_default();
        let same_fails = c_fails.len() == self.checks.fails.len() && c_fails.iter().zip(&self.checks.fails).all(|(a, b)| a == &b.as_slice());
        if c == rust && same_fails {
            let _ = writeln!(o, "CHECKS {} {page} same (pass fail trunc {rust})", self.tag);
        } else {
            self.n_checks_differ += 1;
            let _ = writeln!(o, "CHECKS {} {page} differ: C pass fail trunc {c}, Rust {rust}", self.tag);
            for f in c_fails {
                let _ = o.write_all(b"  C:    ");
                let _ = o.write_all(f);
                let _ = o.write_all(b"\n");
            }
        }
    }
}

fn arg(args: &[String], k: &str) -> Option<String> {
    args.iter().find_map(|a| a.strip_prefix(k).map(String::from))
}

/// `luyaz-ui --hitcheck` (eng review round 3 D5): Home, every tab and every subpage with the ▲
/// shown (an open incident can keep it lit for days): nothing tappable may sit under its 44×44
/// box. One line per page, "HIT ok <page>" or "HIT FAIL <page>: <what> at x,y w×h"; exit 1 on any.
/// At boot the vendor UI leaves sysfs `led:lcd/brightness` at preset index `3` (which the aw9x-led
/// kernel driver maps to PWM 64), while `ui.conf` holds the user's saved PWM level (`bright=`,
/// 10..=255). Starting with a lit panel must apply `conf.bright` to the panel and build the system
/// tab slider at that level (issue #10). `--hold`: the same start held dark until the first frame
/// (issue #11, as a fresh start on the device does): the panel stays dark through `ui::create`, the
/// marker keeps the vendor's 3 (what the sentinel would hand back), and the release lights 232.
/// Prints BRIGHT ok / BRIGHT FAIL lines; exit 1 on failure.
pub fn brightcheck(args: &[String]) -> i32 {
    let held = args.iter().any(|a| a == "--hold");
    // SAFETY: LVGL is set up once, on this thread; FB outlives it
    unsafe {
        sys::lv_init();
        sys::lv_tick_set_cb(Some(tick_cb));
        let disp = sys::lv_display_create(W as i32, H as i32);
        sys::lv_display_set_flush_cb(disp, Some(flush_cb));
        sys::lv_display_set_buffers(
            disp,
            (&raw mut FB).cast(),
            std::ptr::null_mut(),
            (W * H * 2) as u32,
            sys::lv_display_render_mode_t::LV_DISPLAY_RENDER_MODE_DIRECT,
        );
    }
    let dir = std::env::temp_dir().join(format!("ui-brightcheck-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("brightness"), "3\n").unwrap();
    std::fs::write(dir.join("max_brightness"), "255\n").unwrap();
    let marker = dir.join("ui-bl-hold");
    let _ = std::fs::remove_file(&marker);
    // SAFETY: single-threaded startup before Backlight::init (the hold's timer thread only
    // starts inside hold_dark, after the variables are read)
    unsafe {
        std::env::set_var("LUYAZ_UI_BACKLIGHT_DIR", &dir);
        std::env::set_var("LUYAZ_UI_BL_HOLD", &marker);
    }
    let hold = if held { plat::backlight::hold_dark() } else { None };
    let mut bl = plat::backlight::Backlight::init();
    unsafe {
        std::env::remove_var("LUYAZ_UI_BACKLIGHT_DIR");
        std::env::remove_var("LUYAZ_UI_BL_HOLD");
    }
    let mut bad = 0;
    if held {
        match hold {
            Some(h) => bl.hold(h),
            None => {
                println!("BRIGHT FAIL --hold: no hold taken from a panel at 3");
                bad += 1;
            }
        }
    }
    let src = Box::new(Replay {
        feed: BTreeMap::new(),
        step: Rc::new(RefCell::new(None)),
        cur: Rc::new(RefCell::new(String::new())),
        next: None,
        bl: Some(bl),
    });
    ui::create(
        Conf::parse("appearance=light\nautooff=0\nbright=232\n"),
        logic::launch_parse(&["luyaz-ui"]),
        Rc::new(Model::default()),
        src,
        "luyaz-ui",
    );
    settle(200);
    let read = || -> i32 { std::fs::read_to_string(dir.join("brightness")).unwrap().trim().parse().unwrap() };
    let mark = || std::fs::read_to_string(&marker).ok().map(|s| s.trim().to_string());
    if held {
        let (sysfs, m, still) = (read(), mark(), ui::with(|u| u.src.bl_held()));
        if sysfs == 0 && m.as_deref() == Some("3") && still {
            println!("BRIGHT ok --hold: dark through ui::create (sysfs 0), marker keeps the vendor's 3");
        } else {
            println!("BRIGHT FAIL --hold before the first frame: sysfs {sysfs}, marker {m:?}, held {still}; want 0, \"3\", true");
            bad += 1;
        }
        ui::with(|u| u.src.bl_release("after first frame"));
    }
    let sysfs = read();
    let m = mark();
    let _ = std::fs::remove_dir_all(&dir);
    let got = ui::with(|u| u.bright_probe());
    if held && m.is_some() {
        println!("BRIGHT FAIL --hold: marker {m:?} left after the release");
        bad += 1;
    }
    if sysfs == 232 && got.0 == 232 && got.1 == "90%" {
        println!("BRIGHT ok boot preset 3 replaced by ui.conf bright=232: sysfs {sysfs}, slider {} \"{}\"", got.0, got.1);
    } else {
        println!("BRIGHT FAIL boot preset 3 with ui.conf bright=232: sysfs {sysfs}, slider {} \"{}\", want 232 \"90%\"", got.0, got.1);
        bad += 1;
    }
    println!("BRIGHTCHECK {bad} failures");
    (bad > 0) as i32
}

pub fn hitcheck(args: &[String]) -> i32 {
    let dark = args.iter().any(|a| a == "--dark");
    // SAFETY: LVGL is set up once, on this thread; FB outlives it
    unsafe {
        sys::lv_init();
        sys::lv_tick_set_cb(Some(tick_cb));
        let disp = sys::lv_display_create(W as i32, H as i32);
        sys::lv_display_set_flush_cb(disp, Some(flush_cb));
        sys::lv_display_set_buffers(
            disp,
            (&raw mut FB).cast(),
            std::ptr::null_mut(),
            (W * H * 2) as u32,
            sys::lv_display_render_mode_t::LV_DISPLAY_RENDER_MODE_DIRECT,
        );
    }
    let conf = Conf::parse(if dark { "appearance=dark\nautooff=0\n" } else { "appearance=light\nautooff=0\n" });
    let src = Box::new(Replay {
        feed: BTreeMap::new(),
        step: Rc::new(RefCell::new(None)),
        cur: Rc::new(RefCell::new(String::new())),
        next: None,
        bl: None,
    });
    ui::create(conf, logic::launch_parse(&["luyaz-ui"]), Rc::new(Model::default()), src, "luyaz-ui");
    settle(200);
    fn tappable_under(o: Obj, box_: &sys::lv_area_t, skip: Obj, out: &mut Vec<String>) {
        if o.is_null() || o.hidden() {
            return;
        }
        if o != skip && o.has_flag(lv::LV_OBJ_FLAG_CLICKABLE) && o.event_count() > 0 {
            let a = o.coords();
            let (w, h) = (a.x2 - a.x1 + 1, a.y2 - a.y1 + 1);
            // a page-sized container (gestures, swipes) is not a control; a control counts when
            // the box covers a fifth of it or more (a card's corner strip still taps)
            let ix = (a.x2.min(box_.x2) - a.x1.max(box_.x1) + 1).max(0);
            let iy = (a.y2.min(box_.y2) - a.y1.max(box_.y1) + 1).max(0);
            let page = w >= W as i32 / 2 && h >= 200;
            if !page && ix * iy * 5 >= w * h {
                let mut t: Vec<u8> = Vec::new();
                for i in 0..o.child_count() as i32 {
                    let c = o.child(i);
                    if !c.hidden() && checks::is_label(c) && !c.text().is_empty() {
                        t = c.text();
                        break;
                    }
                }
                out.push(format!(
                    "\"{}\" at {},{} {}x{}",
                    String::from_utf8_lossy(&t[..t.len().min(40)]),
                    a.x1,
                    a.y1,
                    w,
                    h
                ));
            }
        }
        for i in 0..o.child_count() as i32 {
            tappable_under(o.child(i), box_, skip, out);
        }
    }
    let check = |page: &str| -> usize {
        let hit = ui::with(|u| u.alert_probe());
        settle(60);
        let b = hit.coords();
        let mut out = Vec::new();
        tappable_under(Obj::screen_active(), &b, hit, &mut out);
        tappable_under(Obj::layer_top(), &b, hit, &mut out);
        if out.is_empty() {
            println!("HIT ok {page} (box {},{} {}x{})", b.x1, b.y1, b.x2 - b.x1 + 1, b.y2 - b.y1 + 1);
        }
        for o in &out {
            println!("HIT FAIL {page}: {o}");
        }
        out.len()
    };
    let mut bad = 0;
    for tab in 0..TABS {
        ui::with(|u| {
            u.sub_close();
            u.tab_go(tab);
        });
        settle(400);
        bad += check(&format!("tab{tab}"));
    }
    for &s in SUBS {
        ui::with(|u| {
            u.sub_close();
            u.sub_open(s);
        });
        settle(400);
        bad += check(&format!("{s:?}"));
    }
    println!("HITCHECK {} pages, {bad} under the ▲", TABS + SUBS.len());
    // a long press and its drawer (D22): the fake finger through LVGL's real input
    bad += presscheck();
    if let Some(dir) = arg(args, "--shareshots=") {
        shareshots(&dir, dark);
    }
    if let Some(dir) = arg(args, "--incshots=") {
        incshots(&dir, dark);
    }
    i32::from(bad > 0)
}



/// `--hitcheck --incshots=DIR [--dark]`: the alerts subpage's 事故 section in each state (design
/// review 4A/11A/14A), one PNG each: inc-<state>-<light|dark>.png.
fn incshots(dir: &str, dark: bool) {
    use ui_model::{regress_item_t, regress_t};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let it = |id: &str, kind: &str, name: &str, sub: &str, from: i64, to: i64, end: &str, count: i32, obs: &str| regress_item_t {
        id: id.into(),
        kind: kind.into(),
        name: name.into(),
        sub: sub.into(),
        from,
        to,
        end: end.into(),
        count,
        observed: obs.into(),
    };
    let open = vec![
        it("mem-abs-1", "regress-mem-abs", "内存超标", "", now - 7800, 0, "", 1, ""),
        it("egress-chill-1", "regress-egress", "出口不通", "chill", now - 1900, 0, "", 1, "症状：出口不通；原厂动作：redial"),
    ];
    let closed = vec![
        it("q3", "core-crash", "数据服务崩溃", "", now - 9000, now - 5000, "quiet", 3, ""),
        it("cell-1", "regress-cellular", "蜂窝断线", "", now - 20_000, now - 19_000, "recovered", 1, "原厂动作：lpm_cycle"),
    ];
    let reg = |fresh: i32, has: i32, open: Vec<regress_item_t>, total: i32, closed: Vec<regress_item_t>| regress_t {
        fresh,
        has,
        at: now - 1500,
        open_total: total,
        open,
        closed,
    };
    let many: Vec<regress_item_t> = (0..5)
        .map(|k| it(&format!("p{k}"), "regress-egress", "出口不通", if k % 2 == 0 { "chill" } else { "tailscale" }, now - 600 * (k + 1) as i64, 0, "", 1, ""))
        .collect();
    let states: Vec<(&str, Option<regress_t>)> = vec![
        ("open", Some(reg(1, 1, open.clone(), 2, closed.clone()))),
        ("many", Some(reg(1, 1, many, 7, vec![]))),
        ("stale", Some(reg(0, 1, open, 2, closed))),
        ("never", Some(reg(0, 0, vec![], 0, vec![]))),
        ("old", None),
        ("empty", Some(reg(1, 1, vec![], 0, vec![]))),
    ];
    for (name, r) in states {
        // a lit screen at this moment (the replay source reads these from the model)
        let m = Model {
            data_ok: 1,
            data: ui_model::core_snapshot_t { populated: 1, regress: r, ..Default::default() },
            bl_is_on: 1,
            bl_panel_lit: 1,
            now,
            ..Default::default()
        };
        ui::set_model(Rc::new(m));
        ui::with(|u| {
            u.sub_close();
            u.sub_open(Sub::Alerts);
        });
        settle(1500);
        Obj::screen_active().invalidate();
        Obj::layer_top().invalidate();
        // SAFETY: the default display, created above
        unsafe { sys::lv_refr_now(std::ptr::null_mut()) };
        // SAFETY: rendering is done; FB is not touched until the next lv call
        let fb = unsafe { std::slice::from_raw_parts((&raw const FB).cast::<u16>(), W * H) };
        let path = format!("{dir}/inc-{name}-{}.png", if dark { "dark" } else { "light" });
        if let Err(e) = std::fs::write(&path, plat::png_rgb565(W as u32, H as u32, fb)) {
            eprintln!("incshots: {path}: {e}");
        } else {
            println!("SHOT {path}");
        }
    }
}

/// The 扫码连接 fixtures: Fake-Net on 2.4G and 5G (one QR), the guest network off.
fn share_fixture(on: bool) -> crate::data::wifi_share::ShareList {
    use crate::data::wifi_share::{ShareAp, ShareList};
    let ap = |id: &str, kind: &str, band: &str, ssid: &str, share: bool, why: &str, qr: &str| ShareAp {
        id: id.into(),
        kind: kind.into(),
        band: band.into(),
        ssid: ssid.into(),
        share,
        why: why.into(),
        qr: qr.into(),
        running: if share { "yes".into() } else { "no".into() },
        rev: format!("r-{id}"),
        ..Default::default()
    };
    let why = |w: &str| if on { w.to_string() } else { "wifi_off".into() };
    ShareList {
        on,
        applying: false,
        aps: vec![
            ap("main_2g", "main", "2.4G", "Fake-Net", on, &why(""), if on { "q1" } else { "" }),
            ap("main_5g", "main", "5G", "Fake-Net", on, &why(""), if on { "q1" } else { "" }),
            ap("guest_2g", "guest", "2.4G", "Fake_Guest", false, &why("off"), ""),
            ap("guest_5g", "guest", "5G", "Fake_Guest", false, &why("off"), ""),
        ],
    }
}

fn share_key(ssid: &str, pw: &str) -> crate::data::wifi_share::ShareKey {
    crate::data::wifi_share::ShareKey {
        uri: format!("WIFI:T:{};S:{ssid};{}", if pw.is_empty() { "nopass" } else { "WPA" }, if pw.is_empty() { ";".into() } else { format!("P:{pw};;") }),
        ssid: ssid.into(),
        password: pw.into(),
        hidden: false,
        rev: "r-main_2g".into(),
    }
}

fn share_fix(list: Option<Result<crate::data::wifi_share::ShareList, crate::data::wifi_share::Fail>>, key: Option<Result<crate::data::wifi_share::ShareKey, crate::data::wifi_share::Fail>>, hold: bool) {
    use crate::data::wifi_share::Share;
    SHARE_FIX.with(|f| {
        let mut f = f.borrow_mut();
        f.list = list.map(Share::List);
        f.key = key.map(Share::Key);
        f.hold = hold;
        f.out = None;
    });
}

/// A lit screen, now (the replay source reads these from the model); SMS rows when asked.
fn lit_model(sms: usize) -> Rc<Model> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let inbox: Vec<ui_model::sms_entry_t> = (0..sms)
        .map(|k| ui_model::sms_entry_t { id: 100 + k as i64, num: "10086".into(), date: "12-05 10:00".into(), text: "fake".into(), code: String::new(), unread: 0 })
        .collect();
    Rc::new(Model {
        data_ok: 1,
        data: ui_model::core_snapshot_t { populated: 1, inbox_n: sms as i32, inbox, ..Default::default() },
        bl_is_on: 1,
        bl_panel_lit: 1,
        now,
        ..Default::default()
    })
}

/// The finger: down at x, y for ms (moved by dx after 100 ms when dx != 0), then up.
fn press(x: i32, y: i32, ms: u32, dx: i32) {
    FX.store(x, Ordering::Relaxed);
    FY.store(y, Ordering::Relaxed);
    FDOWN.store(true, Ordering::Relaxed);
    if dx != 0 {
        settle(100);
        FX.store(x + dx, Ordering::Relaxed);
        settle(ms.saturating_sub(100));
    } else {
        settle(ms);
    }
    FDOWN.store(false, Ordering::Relaxed);
    settle(200);
}

fn center(o: Obj) -> (i32, i32) {
    let a = o.coords();
    ((a.x1 + a.x2) / 2, (a.y1 + a.y2) / 2)
}

/// Home with the Wi-Fi cell on screen.
fn home_with_cell() -> Obj {
    ui::with(|u| u.to_tab(ui::TAB_HOME));
    settle(300);
    let cell = ui::with(|u| u.wifi_cell());
    // SAFETY: a live object, on the render thread
    unsafe { sys::lv_obj_scroll_to_view_recursive(cell.0, false) };
    settle(300);
    cell
}

/// `--hitcheck`'s press checks (eng review D22, RG-TAP): the Wi-Fi cell and an SMS row pressed by
/// the fake finger, and the drawer's confirm and close (D27 included). PRESS ok/FAIL lines.
fn presscheck() -> usize {
    // SAFETY: LVGL is set up; the finger lives for the process
    unsafe {
        let finger = sys::lv_indev_create();
        sys::lv_indev_set_type(finger, sys::lv_indev_type_t::LV_INDEV_TYPE_POINTER);
        sys::lv_indev_set_read_cb(finger, Some(finger_cb));
        crate::kit::long_press_time(finger);
    }
    ui::set_model(lit_model(3));
    settle(1200);
    let mut bad = 0;
    let mut check = |ok: bool, what: &str| {
        println!("PRESS {} {what}", if ok { "ok" } else { "FAIL" });
        bad += usize::from(!ok);
    };
    share_fix(Some(Ok(share_fixture(true))), Some(Ok(share_key("Fake-Net", "fake-secret-1"))), false);
    let open = || ui::with(|u| u.share_open_now());
    let tab = || ui::with(|u| u.cur_tab());

    // a tap: the Wi-Fi tab, no drawer
    let (x, y) = center(home_with_cell());
    press(x, y, 120, 0);
    check(tab() == ui::TAB_WIFI && !open(), "Wi-Fi cell tapped: the Wi-Fi tab");

    // held 0.4 s: still a tap (the long press is 0.5 s for the whole screen)
    let (x, y) = center(home_with_cell());
    press(x, y, 400, 0);
    check(tab() == ui::TAB_WIFI && !open(), "Wi-Fi cell held 0.4 s: a tap");

    // held 0.7 s: the drawer, and letting go neither taps the cell nor closes it
    let (x, y) = center(home_with_cell());
    press(x, y, 700, 0);
    check(open() && tab() == ui::TAB_HOME, "Wi-Fi cell held 0.7 s: 扫码连接 up, still on Home");

    // a tap outside the drawer closes it
    press(160, 12, 100, 0);
    check(!open(), "a tap outside closes the drawer");

    // moved 11 px while held: neither
    let (x, y) = center(home_with_cell());
    press(x, y, 700, 11);
    check(!open() && tab() == ui::TAB_HOME, "Wi-Fi cell held and moved 11 px: nothing");

    // the confirm: once arms, twice shows; the password never reaches --texts, the fb dump waits
    let (x, y) = center(home_with_cell());
    press(x, y, 700, 0);
    settle(1100);
    let (btn, t1, _) = ui::with(|u| u.share_probe());
    let (bx, by) = center(btn);
    press(bx, by, 100, 0);
    let (_, t2, qr0) = ui::with(|u| u.share_probe());
    check(t1 == crate::lang::tr("显示二维码").as_bytes() && t2 == crate::lang::tr("再按一次显示").as_bytes() && !qr0, "first tap arms, nothing read");
    press(bx, by, 100, 0);
    settle(1100);
    let (_, _, qr) = ui::with(|u| u.share_probe());
    let mut t = Vec::new();
    crate::device::texts(Obj::layer_top(), &mut t);
    let leaked = t.iter().any(|s| s.contains("fake-secret-1"));
    check(qr && ui::secret_shown() && !crate::device::capture_allowed() && !leaked, "second tap: QR up, --texts and the fb dump skip it");
    crate::device::before_capture();
    let mut t = Vec::new();
    crate::device::texts(Obj::layer_top(), &mut t);
    let (_, _, qr) = ui::with(|u| u.share_probe());
    check(!open() && !qr && !ui::secret_shown() && !t.iter().any(|s| s.contains("fake-secret-1")), "before a capture: closed, QR and password gone");

    // the settings changed while shown: the 5 s recheck closes it
    let (x, y) = center(home_with_cell());
    press(x, y, 700, 0);
    settle(1100);
    press(bx, by, 100, 0);
    press(bx, by, 100, 0);
    settle(1100);
    let up = ui::with(|u| u.sh.stage == crate::ui::ShareStage::Shown);
    let mut changed = share_fixture(true);
    changed.aps[0].rev = "r-new".into();
    share_fix(Some(Ok(changed)), None, false);
    settle(6500);
    check(up && !open(), "settings changed while shown: closed within 5 s");

    // the countdown closes it
    share_fix(Some(Ok(share_fixture(true))), Some(Ok(share_key("Fake-Net", "fake-secret-1"))), false);
    let (x, y) = center(home_with_cell());
    press(x, y, 700, 0);
    settle(1100);
    press(bx, by, 100, 0);
    press(bx, by, 100, 0);
    settle(31_000);
    check(!open(), "30 s: closed by itself");

    // an answer to an ask the drawer no longer waits for is dropped (CX10)
    share_fix(Some(Ok(share_fixture(true))), None, true);
    let (x, y) = center(home_with_cell());
    press(x, y, 700, 0);
    SHARE_FIX.with(|f| {
        let mut f = f.borrow_mut();
        let stale = f.n.wrapping_sub(1);
        f.out = f.list.clone().map(|l| (stale, l));
    });
    settle(1100);
    let st = ui::with(|u| u.sh.stage);
    check(st == crate::ui::ShareStage::Loading, "an answer to an older ask is not read");
    ui::with(|u| u.share_close());
    share_fix(None, None, false);

    // SMS: a tap opens the message; held, the row arms and its release does not open it
    ui::with(|u| {
        u.sub_close();
        u.sub_open(Sub::Sms);
    });
    settle(1200);
    let (x, y) = center(ui::with(|u| u.sms_row(0)));
    let arms = SMS_ARMS.with(|c| c.get());
    press(x, y, 700, 0);
    let held = SMS_ARMS.with(|c| c.get()) == arms + 1 && ui::with(|u| u.sub_cur) == Some(Sub::Sms);
    check(held, "SMS row held 0.7 s: armed, not opened");
    press(x, y, 120, 0);
    check(ui::with(|u| u.sub_cur) == Some(Sub::SmsDetail), "SMS row tapped: the message opens");
    ui::with(|u| u.sub_close());
    settle(300);
    println!("PRESSCHECK {bad} failures");
    bad
}

/// `--hitcheck --shareshots=DIR [--dark]`: the 扫码连接 drawer in each state over Home, one PNG
/// each: share-<state>-<light|dark>.png (fake names and passwords only).
fn shareshots(dir: &str, dark: bool) {
    use crate::data::wifi_share::{Fail, ShareKey, ShareList};
    ui::set_model(lit_model(0));
    let long_ssid = "长长长长长长长长长网"; // 30 bytes
    let long_pw = "Fake-63-chars-0123456789-abcdefghijklmnopqrstuvwxyz-ABCDEFGHIJK";
    let mut stopped = share_fixture(true);
    stopped.aps[1].share = false;
    stopped.aps[1].why = "not_running".into();
    stopped.aps[1].qr.clear();
    let mut unknown = share_fixture(true);
    unknown.aps[2].share = true;
    unknown.aps[2].why.clear();
    unknown.aps[2].qr = "q2".into();
    unknown.aps[2].running = "unknown".into();
    unknown.aps[2].open = true;
    type Shot<'a> = (&'a str, Option<Result<ShareList, Fail>>, Option<Result<ShareKey, Fail>>, bool, u8);
    let states: Vec<Shot> = vec![
        // (name, list, key, hold, taps on the button)
        ("loading", Some(Ok(share_fixture(true))), None, true, 0),
        ("list", Some(Ok(share_fixture(true))), None, false, 0),
        ("guest-unknown", Some(Ok(unknown)), None, false, 0),
        ("armed", Some(Ok(share_fixture(true))), None, false, 1),
        ("off", Some(Ok(share_fixture(false))), None, false, 0),
        ("stopped", Some(Ok(stopped.clone())), Some(Err(Fail::Code("not_running".into()))), false, 2),
        ("readfail", Some(Ok(share_fixture(true))), Some(Err(Fail::Unreachable)), false, 2),
        ("nosettings", Some(Err(Fail::Code("no_settings".into()))), None, false, 0),
        ("oldcore", Some(Err(Fail::Old)), None, false, 0),
        ("shown", Some(Ok(share_fixture(true))), Some(Ok(share_key("Fake-Net", "fake-secret-1"))), false, 2),
        ("shown-long", Some(Ok(share_fixture(true))), Some(Ok(share_key(long_ssid, long_pw))), false, 2),
        ("shown-open", Some(Ok(share_fixture(true))), Some(Ok(share_key("Fake_Guest", ""))), false, 2),
        ("toolong", Some(Ok(share_fixture(true))), Some(Ok(share_key(&"x".repeat(32), &"y".repeat(3000)))), false, 2),
    ];
    for (name, list, key, hold, taps) in states {
        ui::with(|u| u.share_close());
        // the stopped AP reads as stopped on the re-read
        let relist = if name == "stopped" { Some(Ok(stopped.clone())) } else { list.clone() };
        share_fix(list, key, hold);
        ui::with(|u| u.to_tab(ui::TAB_HOME));
        ui::with(|u| u.share_open());
        settle(1100);
        for _ in 0..taps {
            ui::with(|u| u.share_button());
            settle(100);
        }
        if taps == 2 {
            SHARE_FIX.with(|f| f.borrow_mut().list = relist.map(crate::data::wifi_share::Share::List));
        }
        settle(2500);
        Obj::screen_active().invalidate();
        Obj::layer_top().invalidate();
        // SAFETY: the default display, created above
        unsafe { sys::lv_refr_now(std::ptr::null_mut()) };
        // SAFETY: rendering is done; FB is not touched until the next lv call
        let fb = unsafe { std::slice::from_raw_parts((&raw const FB).cast::<u16>(), W * H) };
        let path = format!("{dir}/share-{name}-{}.png", if dark { "dark" } else { "light" });
        if let Err(e) = std::fs::write(&path, plat::png_rgb565(W as u32, H as u32, fb)) {
            eprintln!("shareshots: {path}: {e}");
        } else {
            println!("SHOT {path}");
        }
    }
    ui::with(|u| u.share_close());
    share_fix(None, None, false);
}

pub fn run(args: &[String]) -> i32 {
    let (Some(dir), Some(name)) = (arg(args, "--models="), arg(args, "--name=")) else {
        eprintln!("render: --models=DIR --name=SCENE-THEME[-en] (see render/mod.rs)");
        return 2;
    };
    let en = name.ends_with("-en");
    let base = name.strip_suffix("-en").unwrap_or(&name);
    let Some((scene, theme)) = base.rsplit_once('-').filter(|(_, t)| *t == "light" || *t == "dark") else {
        eprintln!("render: --name={name}: SCENE-light|dark[-en]");
        return 2;
    };
    let log_path = format!("{dir}/index-{name}.txt");
    let log = match std::fs::read(&log_path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("render: {log_path}: {e}");
            return 2;
        }
    };
    let lines: Vec<&[u8]> = log.split(|&b| b == b'\n').filter(|l| !l.is_empty()).collect();
    let mut models = Models { dir: dir.clone(), cache: HashMap::new() };

    // the models C's refreshes saw, by refresh number
    let mut timeline: BTreeMap<u32, String> = BTreeMap::new();
    for l in &lines {
        let f: Vec<&str> = std::str::from_utf8(l).unwrap_or("").split(' ').collect();
        if f[0] == "refresh"
            && f.len() == 4
            && let Ok(n) = f[1].parse()
        {
            timeline.insert(n, f[3].to_string());
        }
    }
    let Some(first) = timeline.values().next().cloned() else {
        eprintln!("render: {log_path}: no refresh line (an old log? run render.sh --model again)");
        return 2;
    };
    let mut first_model = match models.get(&first) {
        Ok(m) => Some(m),
        Err(e) => {
            eprintln!("render: {e}");
            return 2;
        }
    };
    let cur = Rc::new(RefCell::new(first.clone()));
    let mut feed_models: BTreeMap<u32, (String, Rc<Model>)> = BTreeMap::new();
    for (n, h) in &timeline {
        match models.get(h) {
            Ok(m) => {
                feed_models.insert(*n, (h.clone(), m));
            }
            Err(e) => {
                eprintln!("render: {e}");
                return 2;
            }
        }
    }
    // the model an action inside the current step leaves (the C log's model line right after it)
    let pending: Pending = Rc::new(RefCell::new(None));
    let mut replay = Some(Box::new(Replay { feed: feed_models, step: pending.clone(), cur: cur.clone(), next: None, bl: None }));

    let mut checks = Checks::default();
    checks.dump = args.iter().any(|a| a == "--dump");
    if let Some(e) = arg(args, "--expect=")
        && let Err(e) = checks.load_expect(&e, scene)
    {
        eprintln!("render: {e}");
        return 2;
    }

    // SAFETY: LVGL is set up once, on this thread; FB outlives it
    let disp = unsafe {
        sys::lv_init();
        sys::lv_tick_set_cb(Some(tick_cb));
        let disp = sys::lv_display_create(W as i32, H as i32);
        sys::lv_display_set_flush_cb(disp, Some(flush_cb));
        sys::lv_display_set_buffers(
            disp,
            (&raw mut FB).cast(),
            std::ptr::null_mut(),
            (W * H * 2) as u32,
            sys::lv_display_render_mode_t::LV_DISPLAY_RENDER_MODE_DIRECT,
        );
        let finger = sys::lv_indev_create();
        sys::lv_indev_set_type(finger, sys::lv_indev_type_t::LV_INDEV_TYPE_POINTER);
        sys::lv_indev_set_read_cb(finger, Some(finger_cb));
        crate::kit::long_press_time(finger);
        disp
    };

    let mut r = Run {
        disp,
        name: name.clone(),
        tag: format!("[{scene}/{theme}{}]", if en { "/en" } else { "" }),
        png: arg(args, "--png="),
        pages: arg(args, "--pages=").map(|p| p.split(',').map(String::from).collect()),
        checks,
        shots: Vec::new(),
        pending: Vec::new(),
        skipped: false,
        cur: cur.clone(),
        n_same: 0,
        n_diff: 0,
        n_checked: 0,
        n_checks_differ: 0,
        timeline: 0,
    };

    let keep_going = args.iter().any(|a| a == "--keep-going");
    let mut stop: Option<String> = None;
    let mut created = false;
    let mut i = 0;
    while i < lines.len() {
        let line = String::from_utf8_lossy(lines[i]).into_owned();
        let f: Vec<&str> = line.split(' ').collect();
        *pending.borrow_mut() = None;
        if matches!(f[0], "click" | "settle" | "call" | "finger" | "state_add" | "state_remove")
            && let Some(n) = lines.get(i + 1).and_then(|l| l.strip_prefix(b"model "))
        {
            let h = String::from_utf8_lossy(n).into_owned();
            match models.get(&h) {
                Ok(m) => *pending.borrow_mut() = Some((h, m)),
                Err(e) => {
                    eprintln!("render: {e}");
                    return 2;
                }
            }
        }
        let num = |k: usize| f.get(k).and_then(|v| v.parse::<i32>().ok());
        let ok = match f[0] {
            "refresh" => true,
            "create" => {
                // ui.conf: autooff=0 keeps the screen lit however long it runs
                let conf = Conf::parse(&format!("appearance={theme}\nautooff=0\n{}", if en { "lang=en\n" } else { "" }));
                match first_model.take() {
                    Some(m) => match replay.take() {
                        Some(src) => {
                            ui::create(conf, logic::launch_parse(&["luyaz-ui"]), m, src, "luyaz-ui");
                            created = true;
                            true
                        }
                        None => false,
                    },
                    None => false,
                }
            }
            "model" if f.len() == 2 => match models.get(f[1]) {
                Ok(m) => {
                    *cur.borrow_mut() = f[1].to_string();
                    if created {
                        ui::set_model(m);
                    } else {
                        first_model = Some(m);
                    }
                    true
                }
                Err(e) => {
                    eprintln!("render: {e}");
                    return 2;
                }
            },
            "settle" => num(1).map(|ms| settle(ms as u32)).is_some(),
            // Deterministic motion evidence: no tick advance and no production UI hooks.
            "motion_probe" => match (f.get(1), f.get(2).and_then(|p| resolve(p))) {
                (Some(name), Some(o)) => {
                    // SAFETY: resolve returned a live LVGL object, on the render thread.
                    let (active, x, y) = unsafe {
                        (sys::lv_anim_count_running(),
                         sys::lv_obj_get_style_translate_x(o.0, lv::LV_PART_MAIN),
                         sys::lv_obj_get_style_translate_y(o.0, lv::LV_PART_MAIN))
                    };
                    println!("MOTION {name} active={active} x={x} y={y} hidden={} pressed={}",
                             o.hidden(), o.has_state(lv::LV_STATE_PRESSED));
                    true
                }
                _ => false,
            },
            "motion_frame" => match f.get(1) {
                Some(name) => {
                    r.unmatched();
                    r.capture(name, 0, false);
                    true
                }
                None => false,
            },
            "to_tab" => num(1).filter(|&t| (0..TABS as i32).contains(&t)).map(|t| ui::with(|u| u.to_tab(t as usize))).is_some(),
            "sub_open" => f.get(1).and_then(|n| sub_by_name(n)).map(|s| ui::with(|u| u.sub_open(s))).is_some(),
            "sub_open_child" => match (f.get(1).and_then(|n| sub_by_name(n)), f.get(2).and_then(|n| sub_by_name(n))) {
                (Some(s), Some(p)) => {
                    ui::with(|u| u.sub_open_child(s, p));
                    true
                }
                _ => false,
            },
            "sub_close" => {
                ui::with(|u| u.sub_close());
                true
            }
            "sub_back" => {
                ui::with(|u| u.sub_back());
                true
            }
            // an object without a handler here has one in C that is not ported yet: not the same step
            "click" => f
                .get(1)
                .and_then(|p| resolve(p))
                .filter(|o| o.event_count() > 0)
                .map(|o| o.send_event(sys::lv_event_code_t::LV_EVENT_CLICKED))
                .is_some(),
            "finger" => match (num(1), num(2), num(3)) {
                (Some(x), Some(y), Some(d)) => {
                    FX.store(x, Ordering::Relaxed);
                    FY.store(y, Ordering::Relaxed);
                    FDOWN.store(d != 0, Ordering::Relaxed);
                    true
                }
                _ => false,
            },
            "state_add" | "state_remove" => f.get(1).and_then(|p| resolve(p)).map(|o| {
                if f[0] == "state_add" {
                    o.add_state(sys::lv_state_t::LV_STATE_PRESSED)
                } else {
                    o.remove_state(sys::lv_state_t::LV_STATE_PRESSED)
                }
            }).is_some(),
            "scroll_to_y" => match (f.get(1).and_then(|p| resolve(p)), num(2)) {
                (Some(o), Some(y)) => {
                    o.scroll_to_y(y);
                    true
                }
                _ => false,
            },
            // the backlight is the data side's: its effect comes as a model line
            "call" => match (f.get(1).copied(), num(2)) {
                (Some("refresh_data()"), _) => {
                    ui::with(|u| u.refresh_data());
                    true
                }
                (Some("refresh()"), _) => {
                    ui::with(|u| u.refresh());
                    true
                }
                (Some("backlight_on()" | "backlight_off()"), _) => true,
                (Some("net_clear_arms()"), _) => {
                    ui::with(|u| u.net_clear_arms());
                    true
                }
                (Some("net_paint"), Some(v)) => {
                    ui::with(|u| u.net_paint(v != 0));
                    true
                }
                // the status card's footer action, as a tap on it would (fixtures of story.fix)
                (Some("home_act()"), _) => {
                    ui::with(|u| u.home_act());
                    true
                }
                (Some("diag_paint()"), _) => {
                    ui::with(|u| u.diag_paint());
                    true
                }
                (Some("lang_frame_show"), Some(v)) => {
                    ui::with(|u| u.lang_frame_show(v != 0));
                    true
                }
                (Some("lang_frame_hide()"), _) => {
                    ui::with(|u| u.lang_frame_hide());
                    true
                }
                (Some("lang_note_reset_cb(NULL)"), _) => {
                    ui::with(|u| u.lang_note_reset());
                    true
                }
                (Some("ui_arm_clear(&s_hx_arm)"), _) => {
                    ui::with(|u| u.cp.hx_arm.clear());
                    true
                }
                // the lock as it shows lit, its door lifted v px (0 = at rest)
                (Some("lock_lift"), Some(v)) => {
                    ui::with(|u| u.rl_show_for_test(v));
                    true
                }
                // the unlock (the dial snaps home, clicks, the bolts draw, the door slides) t ms in
                (Some("lock_open"), Some(t)) => {
                    ui::with(|u| u.rl_open_for_test(t));
                    true
                }
                (Some("ring_unlock()"), _) => {
                    ui::with(|u| u.rl_clear_for_test());
                    true
                }
                (Some("power_menu_set"), Some(v)) => {
                    ui::with(|u| u.power_menu_set(v != 0));
                    true
                }
                // 射频模式: the sheets, as taps on the 热点 row, a mode and 确认 would
                (Some("radio_open()"), _) => {
                    ui::with(|u| u.radio_open());
                    true
                }
                (Some("radio_pick"), Some(v)) if (0..10).contains(&v) => {
                    ui::with(|u| u.radio_pick(v as usize));
                    true
                }
                (Some("radio_send()"), _) => {
                    ui::with(|u| u.radio_send());
                    true
                }
                (Some("exit_menu_set"), Some(v)) => {
                    ui::with(|u| u.exit_menu_set(v != 0));
                    true
                }
                _ => false,
            },
            "poke" => match (f.get(1).copied(), f.get(2).and_then(|v| v.parse::<i64>().ok())) {
                (Some("s_lk_mode_pending"), Some(v)) => {
                    ui::with(|u| u.lk.mode_pending = v as i32);
                    true
                }
                (Some("s_lk_mode_want"), Some(v)) => {
                    ui::with(|u| u.lk.mode_want = v as i32);
                    true
                }
                (Some("s_lk_mode_sent"), Some(v)) => {
                    ui::with(|u| u.lk.mode_sent = v as u32);
                    true
                }
                (Some(k), Some(v)) => ui::with(|u| u.poke(k, v)),
                _ => false,
            },
            "shoot_page" => match (f.get(1), f.get(2).and_then(|p| resolve(p))) {
                (Some(page), Some(root)) => {
                    r.shoot_page(page, root);
                    true
                }
                _ => false,
            },
            "overlay" => match (f.get(1), f.get(2).and_then(|p| resolve(p))) {
                (Some(page), Some(root)) => {
                    r.unmatched();
                    r.checks.texts_clear();
                    r.checks.collect(root);
                    r.shot(page, 0);
                    true
                }
                _ => false,
            },
            "shot" => {
                r.c_shot(&f[1..]);
                true
            }
            "page_done" => {
                // C's outcome follows: cfail lines, then "checked PAGE PASS FAIL TRUNC"
                let mut c_fails: Vec<&[u8]> = Vec::new();
                let mut c_checked: Vec<String> = Vec::new();
                while i + 1 < lines.len() {
                    let n = lines[i + 1];
                    if let Some(m) = n.strip_prefix(b"cfail ") {
                        c_fails.push(m);
                    } else if n.starts_with(b"checked ") {
                        c_checked = String::from_utf8_lossy(n).split(' ').skip(1).map(String::from).collect();
                        i += 1;
                        break;
                    } else {
                        break;
                    }
                    i += 1;
                }
                let cc: Vec<&str> = c_checked.iter().map(String::as_str).collect();
                match f.get(1) {
                    Some(page) => {
                        r.page_done(page, &c_fails, &cc);
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        };
        if !ok && keep_going {
            println!("SKIP {} line {}: {line}", r.tag, i + 1);
            r.skipped = true;
        } else if !ok {
            stop = Some(format!("{}: {line}", i + 1));
            break;
        }
        i += 1;
    }
    r.unmatched();
    if args.iter().any(|a| a == "--still") && created {
        still_check(&r.tag);
    }
    // the shots C took of the reported pages, and the ones this run never got to
    let shot_name = |l: &[u8]| l.strip_prefix(b"shot ").map(|t| String::from_utf8_lossy(t).split(' ').next().unwrap_or("").to_string());
    let page_of = |n: &str| n.rsplit_once('.').map_or(n.to_string(), |p| p.0.to_string());
    let c_wanted = lines.iter().filter_map(|l| shot_name(l)).filter(|n| r.wanted(&page_of(n))).count();
    let mut not_reached = 0;
    if let Some(s) = &stop {
        println!("STOP {} line {s}", r.tag);
        for n in lines[i..].iter().filter_map(|l| shot_name(l)).filter(|n| r.wanted(&page_of(n))) {
            println!("NOTREACHED {}-{n}", r.name);
            not_reached += 1;
        }
    }
    println!(
        "{} rust: {} shots, C shots reported {}, same {}, differ {}, not reached {}, checked pages {} (differ {}), timeline drifts {}{}",
        r.tag,
        r.shots.len(),
        c_wanted,
        r.n_same,
        r.n_diff,
        not_reached,
        r.n_checked,
        r.n_checks_differ,
        r.timeline,
        if stop.is_some() { ", stopped early" } else { "" }
    );
    i32::from(r.n_diff > 0 || r.n_checks_differ > 0 || r.timeline > 0 || not_reached > 0)
}

static STILL: std::sync::Mutex<Vec<sys::lv_area_t>> = std::sync::Mutex::new(Vec::new());

unsafe extern "C" fn still_cb(e: *mut sys::lv_event_t) {
    // SAFETY: LV_EVENT_INVALIDATE_AREA's parameter is the area
    let a = unsafe { *(sys::lv_event_get_param(e) as *const sys::lv_area_t) };
    if std::env::var_os("LUYAZ_STILL_BT").is_some() {
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let f: Vec<&str> = bt.lines().filter(|l| l.contains("luyaz_ui::") && !l.contains("still")).take(4).map(str::trim).collect();
        println!("  BT {},{}-{},{} {}", a.x1, a.y1, a.x2, a.y2, f.join(" < "));
    }
    STILL.lock().unwrap().push(a);
}

/// --still: nothing changes, so nothing may be invalidated (the device's quiet loop): each tab,
/// then each subpage (they refresh too while open, e.g. the eSIM page's 双卡 and 分卡来电).
fn still_check(tag: &str) {
    let views = (0..TABS).map(|t| (format!("tab{t}"), None)).chain(SUBS.iter().map(|s| (format!("sub{s:?}"), Some(*s))));
    for (name, sub) in views {
        match sub {
            None => ui::with(|u| u.to_tab(name[3..].parse().unwrap_or(0))),
            Some(s) => ui::with(|u| {
                u.sub_close();
                u.sub_open(s)
            }),
        }
        settle(3000);
        STILL.lock().unwrap().clear();
        // SAFETY: LVGL is initialised; one thread
        let disp = unsafe { sys::lv_display_get_default() };
        unsafe { sys::lv_display_add_event_cb(disp, Some(still_cb), sys::lv_event_code_t::LV_EVENT_INVALIDATE_AREA, std::ptr::null_mut()) };
        settle(5000);
        unsafe { sys::lv_display_remove_event_cb_with_user_data(disp, Some(still_cb), std::ptr::null_mut()) };
        let v = STILL.lock().unwrap();
        let mut areas: Vec<String> = v.iter().map(|a| format!("{},{}-{},{}", a.x1, a.y1, a.x2, a.y2)).collect();
        areas.sort();
        areas.dedup();
        if std::env::var_os("LUYAZ_STILL_WHO").is_some() {
            for a in v.iter() {
                let mut best = None;
                who(Obj::screen_active(), a, &mut best);
                who(Obj::layer_top(), a, &mut best);
                if let Some((o, _)) = best {
                    let o: Obj = o;
                    let t = if o.check_type_label() { String::from_utf8_lossy(&o.text()).into_owned() } else { String::new() };
                    println!("  {},{}-{},{} {:?} {t:?}", a.x1, a.y1, a.x2, a.y2, o.0);
                }
            }
        }
        println!("STILL {tag} {name} {} {}", v.len(), areas.join(" "));
    }
    ui::with(|u| u.sub_close());
}

/// The smallest visible object inside an invalidated area (--still, LUYAZ_STILL_WHO=1).
fn who(o: Obj, a: &sys::lv_area_t, best: &mut Option<(Obj, i64)>) {
    if o.is_null() || o.hidden() {
        return;
    }
    let c = o.coords();
    if c.x1 >= a.x1 - 8 && c.y1 >= a.y1 - 8 && c.x2 <= a.x2 + 8 && c.y2 <= a.y2 + 8 {
        let area = i64::from(c.x2 - c.x1 + 1) * i64::from(c.y2 - c.y1 + 1);
        if best.is_none_or(|b| area >= b.1) {
            *best = Some((o, area));
        }
    }
    for i in 0..o.child_count() as i32 {
        who(o.child(i), a, best);
    }
}
