//! The battery estimate's line: luyaz-core works it out
//! (battery_eta.rs); this reads GET /api/screen's battery every 10 s while 系统, Home or
//! 电池与充电 is up and words it; nothing read for 30 s: 「—」, not the old line as new.
//!
//! And 电池与充电's data (docs/designs/touch-battery-charging.md): the core's `charge` block and
//! charge-control replies, what each write sends, how it is confirmed, and what the page says.
//! The core decides why charging is stopped and whether it is plugged in; the screen words it.
//! [`glance`] is that decision as Home's battery cell, the status bar and 系统 read it.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::core_api::CoreApi;
use super::util::{self, bytes_cap, mono_ms};
use crate::cf;
use crate::json;
use crate::lang::{pick, tr};
use ui_model::{charge_t, charge_write_t, data_notice_t};

pub const EST_UNKNOWN: i32 = 0;
pub const EST_CHARGING: i32 = 1;
pub const EST_DISCHARGING: i32 = 2;
pub const EST_REACHED: i32 = 3;
pub const EST_PAUSED: i32 = 4;

const BE_POLL_MS: i64 = 10000;
const BE_STALE_MS: i64 = 30000;
const BE_IO_MS: i32 = 800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Est {
    pub kind: i32,
    /// only for charging / discharging
    pub minutes: i64,
}

fn dur(m: i64) -> Vec<u8> {
    if m < 60 {
        cf!(tr("%ld 分钟"), m)
    } else if m % 60 == 0 {
        cf!(tr("%ld 小时"), m / 60)
    } else {
        cf!(tr("%ld 小时 %ld 分"), m / 60, m % 60)
    }
}

/// The line (est_text), at most cap - 1 bytes.
pub fn est_text(e: Est, target: i32, cap: usize) -> String {
    let d = || bytes_cap(&dur(e.minutes), 48);
    let v = match e.kind {
        EST_CHARGING => {
            if target >= 100 {
                cf!(tr("约 %s充满"), &d())
            } else {
                cf!(tr("约 %s充到 %d%%"), &d(), target)
            }
        }
        EST_DISCHARGING => cf!(tr("约可用 %s"), &d()),
        EST_REACHED => {
            if target >= 100 {
                tr("已充满").as_bytes().to_vec()
            } else {
                cf!(tr("已到上限 %d%%"), target)
            }
        }
        EST_PAUSED => tr("已到上限，暂停充电").as_bytes().to_vec(),
        _ => "—".as_bytes().to_vec(),
    };
    bytes_cap(&v, cap)
}

fn kind_of(name: &[u8]) -> i32 {
    match name {
        b"charging_eta" => EST_CHARGING,
        b"discharging_eta" => EST_DISCHARGING,
        b"reached_target" => EST_REACHED,
        b"paused_at_limit" => EST_PAUSED,
        _ => EST_UNKNOWN,
    }
}

/// /api/screen's battery object (est_from_report): (state was ok, the estimate, the target %;
/// 100 when unreadable).
pub fn est_from_report(obj: Option<&[u8]>) -> (bool, Est, i32) {
    let mut e = Est { kind: EST_UNKNOWN, minutes: 0 };
    let mut target = 100;
    let Some(obj) = obj else { return (false, e, target) };
    let t = json::get_int(obj, "target_pct", 100);
    if (1..=100).contains(&t) {
        target = t as i32;
    }
    if json::get(obj, "state", 16).is_none_or(|s| s != b"ok") {
        return (false, e, target);
    }
    let Some(kind) = json::get(obj, "kind", 24) else { return (true, e, target) };
    e.kind = kind_of(&kind);
    if e.kind == EST_CHARGING || e.kind == EST_DISCHARGING {
        e.minutes = json::get_int(obj, "minutes", -1);
        if e.minutes < 0 {
            e.kind = EST_UNKNOWN; // null / missing
        }
    }
    (true, e, target)
}

#[derive(Clone)]
pub struct BatteryEst {
    text: String,
    /// the estimate behind the line (Home's battery cell words it short)
    est: Est,
    was_active: bool,
    last_try: i64,
    last_ok: i64,
}

impl Default for BatteryEst {
    fn default() -> Self {
        BatteryEst { text: "—".into(), est: Est { kind: EST_UNKNOWN, minutes: 0 }, was_active: false, last_try: 0, last_ok: 0 }
    }
}

impl BatteryEst {
    fn set(&mut self, t: String) -> bool {
        if t == self.text {
            return false;
        }
        self.text = t;
        true
    }

    /// active = the line is on a lit screen. true = it changed.
    pub fn poll(&mut self, agent: &mut CoreApi, active: bool) -> bool {
        let t = mono_ms();
        let came_back = active && !self.was_active;
        self.was_active = active;
        if !active {
            return false;
        }
        if !came_back && self.last_try != 0 && t - self.last_try < BE_POLL_MS {
            // gone stale: no old line as new
            if self.last_ok != 0 && t - self.last_ok > BE_STALE_MS {
                self.est = Est { kind: EST_UNKNOWN, minutes: 0 };
                return self.set("—".into());
            }
            return false;
        }
        self.last_try = t;
        let (code, b) = agent.api_ms("GET", "/api/screen", None, 4096, BE_IO_MS);
        let bat = b.filter(|_| code == 200).and_then(|b| json::get(&b, "data", 1024)).and_then(|d| json::get(&d, "battery", 512));
        let Some(bat) = bat else {
            if self.last_ok != 0 && t - self.last_ok <= BE_STALE_MS {
                return false;
            }
            self.est = Est { kind: EST_UNKNOWN, minutes: 0 };
            return self.set("—".into());
        };
        self.last_ok = t;
        let (_, e, target) = est_from_report(Some(&bat));
        let changed = e != self.est;
        self.est = e;
        self.set(est_text(e, target, 96)) | changed
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn est(&self) -> Est {
        self.est
    }
}

// ---- 电池与充电：the charge block, the writes, the words ----

/// The core's charge route (CoreApi adds /v2). The screen sends no GET: the PUT's reply and the
/// `charge` block say everything.
pub const CHARGE_PATH: &str = "/api/device/charge-control";
/// The /control action of the direct stop (an older core, or one with the charge rules off).
pub const DIRECT_ACTION: &str = "power.direct_supply.set";
/// A write not confirmed this long after its answer was lost (or the direct one was sent, or a
/// reply the block never caught up with).
pub const CONFIRM_MS: i64 = 10000;

/// charge_write_t.state
pub const W_NONE: i32 = 0;
pub const W_SENT: i32 = 1;
pub const W_ANSWERED: i32 = 2;
pub const W_WAIT: i32 = 3;
pub const W_FAILED: i32 = 4;
pub const W_UNKNOWN: i32 = 5;

/// charge_write_t.item
pub const IT_LIMIT: i32 = 0;
pub const IT_LEVEL: i32 = 1;
pub const IT_FULL: i32 = 2;
pub const IT_STOP: i32 = 3;
pub const IT_DIRECT: i32 = 4;

/// One tap on 电池与充电.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// ② the limit's switch
    Limit(bool),
    /// ② a level of the segment: the limit on, at this %
    Level(i32),
    /// ③ 这次充到 100%
    Full(bool),
    /// ④ 暂停充电到拔电
    Stop(bool),
    /// ④ without the charge rules: the stop written straight to /control
    Direct(bool),
}

impl Ask {
    /// The PUT's body; None for the direct write.
    pub fn body(self) -> Option<String> {
        Some(match self {
            Ask::Limit(on) => format!("{{\"charge_limit_enabled\":{on}}}"),
            Ask::Level(n) => format!("{{\"charge_limit_enabled\":true,\"charge_limit\":{n}}}"),
            Ask::Full(true) => "{\"charging_stopped\":false,\"full_once\":true}".into(),
            Ask::Stop(true) => "{\"charging_stopped\":true}".into(),
            Ask::Full(false) | Ask::Stop(false) => "{\"clear_override\":true}".into(),
            Ask::Direct(_) => return None,
        })
    }

    pub fn item(self) -> i32 {
        match self {
            Ask::Limit(_) => IT_LIMIT,
            Ask::Level(_) => IT_LEVEL,
            Ask::Full(_) => IT_FULL,
            Ask::Stop(_) => IT_STOP,
            Ask::Direct(_) => IT_DIRECT,
        }
    }

    pub fn want(self) -> i32 {
        match self {
            Ask::Limit(on) | Ask::Full(on) | Ask::Stop(on) | Ask::Direct(on) => on as i32,
            Ask::Level(n) => n,
        }
    }
}

/// Whether the device reads as the write wanted: the block's settings or override (not its
/// `reason`: a stop under a heat pause reads `heat` before and after), the stop mode for the
/// direct write.
pub fn confirmed(item: i32, want: i32, charge: Option<&charge_t>, dps_mode: i32) -> bool {
    if item == IT_DIRECT {
        return dps_mode == want;
    }
    let Some(c) = charge.filter(|c| c.owned >= 0) else { return false };
    let on = want != 0;
    match item {
        IT_LIMIT => (c.limit_enabled != 0) == on,
        IT_LEVEL => c.limit_enabled != 0 && c.limit == want,
        IT_FULL => c.ovr == if on { "full_once" } else { "none" },
        IT_STOP => c.ovr == if on { "stop" } else { "none" },
        _ => false,
    }
}

fn flag(obj: &[u8], key: &str) -> i32 {
    match json::get(obj, key, 8).as_deref() {
        Some(b"true") => 1,
        Some(b"false") => 0,
        _ => -1,
    }
}

/// The `charge` block's data, or a reply's `data`. `{}` (the block gone stale) reads as not
/// known, never as a core without the block.
pub fn charge_of(obj: &[u8]) -> charge_t {
    let word = |k: &str| json::get_str(obj, k, 16).unwrap_or_default();
    charge_t {
        owned: flag(obj, "owned"),
        plugged: flag(obj, "plugged"),
        ovr: word("override"),
        reason: word("reason"),
        // a reply names it charge_limit_enabled / charge_limit
        limit_enabled: (flag(obj, "limit_enabled") == 1 || flag(obj, "charge_limit_enabled") == 1) as i32,
        limit: json::get_int(obj, "limit", json::get_int(obj, "charge_limit", 0)) as i32,
        hysteresis: json::get_int(obj, "hysteresis", 0) as i32,
    }
}

/// A 2xx reply's state (`owned`: the route answers only while it is); None when it has none.
fn reply_state(body: &[u8]) -> Option<charge_t> {
    let data = json::get(body, "data", 1024)?;
    let c = charge_of(&data);
    (!c.ovr.is_empty() && !c.reason.is_empty()).then_some(charge_t { owned: 1, ..c })
}

/// The write under way, kept by the data side (the page only draws it).
#[derive(Clone, Debug, Default)]
pub struct ChargeCtl {
    w: charge_write_t,
    /// when this state began (mono ms)
    since: i64,
    /// the direct write: when it went out (core's refusals carry mono_ms32)
    sent: u32,
    /// the block that was there when a reply said otherwise: it is older than that reply
    /// (any other block is newer). While set it confirms nothing, and the reply stands in for it
    older: Option<Option<charge_t>>,
    /// when that reply came (mono ms): it stands in for [`CONFIRM_MS`] at most
    held_since: i64,
}

impl ChargeCtl {
    /// For the model; None = nothing to show.
    pub fn view(&self) -> Option<charge_write_t> {
        (self.w.state != W_NONE || self.w.not_owner != 0 || self.w.reply.is_some()).then(|| self.w.clone())
    }

    /// A write is out and not confirmed: no second one.
    pub fn busy(&self) -> bool {
        matches!(self.w.state, W_SENT | W_WAIT)
    }

    fn to(&mut self, state: i32, now: i64) {
        self.w.state = state;
        self.since = now;
    }

    /// The write is over. A reply the block has not reached yet stays: it is what the device is on.
    fn clear(&mut self) {
        self.w = charge_write_t { not_owner: self.w.not_owner, reply: self.w.reply.take(), ..Default::default() };
    }

    /// A new write goes out (the caller sends it). false = one is still out.
    pub fn send(&mut self, ask: Ask, now: i64) -> bool {
        if self.busy() {
            return false;
        }
        self.clear();
        (self.w.item, self.w.want) = (ask.item(), ask.want());
        self.to(W_SENT, now);
        true
    }

    /// The direct write after core took it (`ok`) or could not be reached (the emergency script
    /// may have written it: wait and see).
    pub fn direct_sent(&mut self, ok: bool, now: i64, now32: u32) {
        self.sent = now32;
        self.to(if ok { W_SENT } else { W_WAIT }, now);
    }

    /// The PUT's answer. status 0 = no reply (it may still be done), as is core saying its own
    /// write went unanswered: wait for the block. Any other 3xx–5xx: not changed, with core's
    /// reason; only `not_owner:true` switches to the direct stop.
    pub fn answered(&mut self, status: i32, body: Option<&[u8]>, block: Option<&charge_t>, now: i64) {
        if self.w.state != W_SENT || self.w.item == IT_DIRECT {
            return;
        }
        let body = body.unwrap_or_default();
        match status {
            // core's own write got no answer (503, `core:"down"`): it may have been done
            s if s >= 300 && json::get(body, "core", 8).as_deref() == Some(b"down") => self.to(W_WAIT, now),
            200..=299 => match reply_state(body) {
                Some(r) => {
                    // the block already says it: nothing to hold
                    let behind = block != Some(&r);
                    self.older = behind.then(|| block.cloned());
                    self.w.reply = behind.then_some(r);
                    self.held_since = now;
                    self.to(W_ANSWERED, now);
                }
                None => self.to(W_WAIT, now),
            },
            s if s >= 300 => {
                let say = |k: &str| json::get_str(body, k, 160).unwrap_or_default();
                (self.w.why_zh, self.w.why_en) = (say("error"), say("error_en"));
                if self.w.why_en.is_empty() {
                    self.w.why_en.clone_from(&self.w.why_zh);
                }
                self.w.http = s;
                if flag(body, "not_owner") == 1 {
                    self.w.not_owner = 1;
                    // no rules: an earlier reply's state says nothing any more
                    self.w.reply = None;
                }
                self.to(W_FAILED, now);
            }
            _ => self.to(W_WAIT, now),
        }
        self.tick(block, -1, None, now);
    }

    /// Every refresh: follow the block (the direct write: the stop mode and core's refusal).
    pub fn tick(&mut self, block: Option<&charge_t>, dps_mode: i32, notice: Option<&data_notice_t>, now: i64) {
        if self.older.as_ref().is_some_and(|o| o.as_ref() != block) {
            // the block moved on: it is the truth from here
            (self.older, self.w.reply) = (None, None);
        }
        if now - self.held_since >= CONFIRM_MS {
            self.w.reply = None;
        }
        let late = now - self.since >= CONFIRM_MS;
        let (item, want) = (self.w.item, self.w.want);
        // a block older than a reply may read as wanted from before that reply: it confirms nothing
        let newer = if self.older.is_some() { None } else { block };
        match self.w.state {
            W_SENT if item == IT_DIRECT => {
                let refused = notice.filter(|n| n.action == DIRECT_ACTION && n.at.wrapping_sub(self.sent) as i32 >= 0);
                if confirmed(item, want, block, dps_mode) {
                    self.clear();
                } else if let Some(n) = refused {
                    (self.w.why_zh, self.w.why_en) = refusal_words(n);
                    self.to(W_FAILED, now);
                } else if late {
                    self.to(W_UNKNOWN, now);
                }
            }
            W_ANSWERED if self.w.reply.is_none() => self.clear(),
            W_WAIT if confirmed(item, want, newer, dps_mode) => self.clear(),
            W_WAIT if late => self.to(W_UNKNOWN, now),
            W_UNKNOWN if confirmed(item, want, newer, dps_mode) => self.clear(),
            _ => {}
        }
    }

    /// The page was opened: ended messages go, and the `not_owner` answer is asked again. A
    /// write still out stays as it is, with the layout it was made on.
    pub fn dismiss(&mut self) {
        if !self.busy() {
            self.w.not_owner = 0;
            self.clear();
        }
    }
}

/// Core's refusal of the direct write, in both languages (its own sentence, else the banner's).
fn refusal_words(n: &data_notice_t) -> (String, String) {
    if !n.say_zh.is_empty() {
        let en = if n.say_en.is_empty() { &n.say_zh } else { &n.say_en };
        return (n.say_zh.clone(), en.clone());
    }
    let word = match n.kind {
        crate::logic::CTL_BUSY => tr("正在改别的设置，稍等"),
        crate::logic::CTL_FULL => tr("数据服务忙 · 没改，稍后再试"),
        _ => tr("数据服务回了错误"),
    };
    (word.into(), word.into())
}

/// What the page is drawn from.
#[derive(Clone, Copy, Debug)]
pub struct PageIn<'a> {
    /// core has answered at all (else nothing is known, not even whether it is an older core)
    pub read: bool,
    pub charge: Option<&'a charge_t>,
    pub write: Option<&'a charge_write_t>,
    /// the charger block's stop mode: 1 stopped, 0 not, -1 not read
    pub dps_mode: i32,
    pub pct: i32,
    /// the estimate behind the line and the line itself
    pub est: Est,
    pub est_line: &'a str,
}

/// The conclusion card's colour (kit::hero_tone).
pub const TONE_GOOD: i32 = 0;
pub const TONE_WARN: i32 = 1;
pub const TONE_NONE: i32 = 3;
pub const TONE_PLAIN: i32 = 4;

/// A row's switch and the small word beside it (「切换中…」「等待确认」).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Switch {
    pub shown: bool,
    pub on: bool,
    pub word: String,
}

/// A card's message line; `bad` = a refusal (the warning colour).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub bad: bool,
}

/// Everything 电池与充电 shows that comes from the charge state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub tone: i32,
    pub headline: String,
    pub detail: String,
    /// ② the limit card: None = hidden
    pub limit: Option<LimitCard>,
    /// ③④ (core's rules): None = hidden
    pub except: Option<ExceptCard>,
    /// ④ without the rules (an older core, or `not_owner`): None = hidden
    pub direct: Option<(Switch, Line)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LimitCard {
    pub sw: Switch,
    /// the segment's choice, -1 none (off, or a level of the web's)
    pub sel: i32,
    pub line: Line,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExceptCard {
    /// ③ (only with a limit), ④; neither shown = just the line (unplugged with a message)
    pub full: Switch,
    pub stop: Switch,
    pub line: Line,
}

/// The segment's levels (the web page sets any 50–100).
pub const LEVELS: [i32; 4] = [60, 70, 80, 90];

/// The state in force: a reply the block has not reached yet stands in for it.
fn in_force<'a>(charge: Option<&'a charge_t>, write: Option<&'a charge_write_t>) -> Option<&'a charge_t> {
    write.and_then(|w| w.reply.as_ref()).or(charge)
}

/// What it charges to: the limit while it is on and ③ is not, else 100.
fn target_of(c: &charge_t) -> i32 {
    if c.limit_enabled != 0 && c.ovr != "full_once" { c.limit } else { 100 }
}

/// 「充电状态」 outside the page: Home's battery cell, the status bar, 系统 and the low-battery
/// banner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glance {
    pub plugged: bool,
    /// being charged, or sitting full on the charger: the charging colour
    pub charging: bool,
    /// the core's reason ("unknown" when it cannot say); None = no `charge` block (an older
    /// core): the lines from before it
    pub reason: Option<String>,
    pub target: i32,
}

/// An older core: plugged in and charging are one thing, a charger with voltage (charger_connect
/// alone can read 1 with nothing plugged in). Also stands in while the core does not say whether
/// it is plugged in.
pub fn glance(charge: Option<&charge_t>, write: Option<&charge_write_t>, charger_in: i32, chg_volt_uv: i64) -> Glance {
    let wired = charger_in != 0 && chg_volt_uv > 1000000;
    let Some(c) = in_force(charge, write) else {
        return Glance { plugged: wired, charging: wired, reason: None, target: 100 };
    };
    let rules = c.owned > 0;
    let reason = match c.reason.as_str() {
        _ if c.owned < 0 => "unknown",
        "" => "unknown",
        // no limit is kept with the rules off: it is just stopped
        "limit" if !rules => "other",
        r => r,
    };
    Glance {
        plugged: if c.plugged >= 0 && c.owned >= 0 { c.plugged == 1 } else { wired },
        charging: matches!(reason, "none" | "full_once"),
        reason: Some(reason.to_string()),
        target: if rules { target_of(c) } else { 100 },
    }
}

/// 系统's 电池与充电 row: 「78% · 保持在 80%」. An older core: only a stop is said (its
/// `dps_mode`); `read` = core has answered at all.
pub fn entry_line(g: &Glance, read: bool, pct: i32, dps_mode: i32) -> String {
    if !read {
        return "—".into();
    }
    let state = match &g.reason {
        Some(r) => state_words(r, pct >= 100, Est { kind: EST_UNKNOWN, minutes: 0 }, g.target).1,
        None if dps_mode == 1 => tr("已停充").into(),
        None => return format!("{pct}%"),
    };
    format!("{pct}% · {state}")
}

/// The row of 「充电状态」: (colour, the headline, the detail under it). `full` = the battery
/// reads 100 % (the block carries no charger status: design row 7, R3-3).
pub fn state_words(reason: &str, full: bool, est: Est, target: i32) -> (i32, String, String) {
    let eta = |kind: i32| if est.kind == kind { est_text(est, target, 96) } else { String::new() };
    let say = |tone: i32, head: &str, detail: String| (tone, head.to_string(), detail);
    match reason {
        "unplugged" => say(TONE_PLAIN, tr("未接电源"), eta(EST_DISCHARGING)),
        "heat" => say(TONE_WARN, tr("因为热暂停"), String::new()),
        "manual" => say(TONE_WARN, tr("暂停到拔电"), String::new()),
        "limit" => say(TONE_GOOD, &util::text(&cf!(tr("保持在 %d%%"), target)), String::new()),
        "other" => say(TONE_WARN, tr("已停充"), String::new()),
        "full_once" | "none" if full => say(TONE_GOOD, tr("已充满"), String::new()),
        "full_once" => say(TONE_GOOD, tr("这次充到 100%"), eta(EST_CHARGING)),
        "none" => say(TONE_GOOD, tr("充电中"), eta(EST_CHARGING)),
        // "unknown", and a word from a newer core
        _ => say(TONE_NONE, tr("读不到充电状态"), String::new()),
    }
}

/// 「切换中…」 / 「等待确认」 beside the control being written.
fn row_word(w: Option<&charge_write_t>) -> &'static str {
    match w.map(|w| w.state) {
        Some(W_SENT) => tr("切换中…"),
        Some(W_WAIT) => tr("等待确认"),
        _ => "",
    }
}

/// The refusal or 状态未知 a card says, if the write ended that way.
fn outcome(w: Option<&charge_write_t>) -> Option<Line> {
    let w = w?;
    match w.state {
        W_FAILED => {
            let why = pick(&w.why_zh, &w.why_en);
            let why = if why.is_empty() { format!("HTTP {}", w.http) } else { why.to_string() };
            Some(Line { text: util::text(&cf!(tr("没改成：%s"), &why)), bad: true })
        }
        W_UNKNOWN => Some(Line { text: tr("状态未知").into(), bad: true }),
        _ => None,
    }
}

pub fn page(i: &PageIn) -> Page {
    if !i.read {
        let (tone, headline, detail) = state_words("unknown", false, i.est, 100);
        return Page { tone, headline, detail, ..Default::default() };
    }
    let w = i.write;
    // a reply stands in for the block until the block catches up, a later write or not
    let charge = in_force(i.charge, w);
    let busy = w.filter(|w| matches!(w.state, W_SENT | W_WAIT));
    let word = row_word(w);
    let full = i.pct >= 100;
    let rules = charge.filter(|c| c.owned != 0 && w.is_none_or(|w| w.not_owner == 0));

    let Some(c) = rules else {
        // an older core (no block), or its charge rules off: today's lines and the direct stop
        let writing = busy.filter(|w| w.item == IT_DIRECT);
        let on = writing.map_or(i.dps_mode == 1, |w| w.want != 0);
        let (tone, headline, detail) = match charge {
            Some(c) if c.reason != "limit" => state_words(&c.reason, full, i.est, 100),
            _ => {
                let (tone, head) = match i.dps_mode {
                    1 => (TONE_WARN, tr("已停充")),
                    0 => (TONE_PLAIN, tr("没有停充")),
                    _ => (TONE_NONE, tr("读不到充电状态")),
                };
                let est = if i.est_line == "—" { "" } else { i.est_line };
                (tone, head.to_string(), est.to_string())
            }
        };
        let sw = Switch { shown: true, on, word: if writing.is_some() { word.into() } else { String::new() } };
        return Page { tone, headline, detail, direct: Some((sw, outcome(w).unwrap_or_default())), ..Default::default() };
    };

    if c.owned < 0 {
        // the block gone stale: nothing to act on
        let (tone, headline, detail) = state_words("unknown", full, i.est, 100);
        return Page { tone, headline, detail, ..Default::default() };
    }
    let limit_on = c.limit_enabled != 0;
    let target = target_of(c);
    let (tone, headline, detail) = state_words(&c.reason, full, i.est, target);

    // ② as the write wants it while it is out
    let (mut shown_on, mut shown_level) = (limit_on, c.limit);
    match busy.map(|w| (w.item, w.want)) {
        Some((IT_LIMIT, v)) => shown_on = v != 0,
        Some((IT_LEVEL, v)) => (shown_on, shown_level) = (true, v),
        _ => {}
    }
    let limit_item = w.is_some_and(|w| matches!(w.item, IT_LIMIT | IT_LEVEL));
    let sel = LEVELS.iter().position(|&l| l == shown_level).filter(|_| shown_on);
    let mine = if busy.is_some() && limit_item { word } else { "" };
    let custom = if shown_on && sel.is_none() { util::text(&cf!(tr("自定义 %d%%"), shown_level)) } else { String::new() };
    let hint = if shown_on {
        util::text(&cf!(tr("到上限后停充，降到 %d%% 再充"), (shown_level - c.hysteresis).max(0)))
    } else {
        tr("没设上限，插着电会一直充到满").to_string()
    };
    let limit = LimitCard {
        sw: Switch { shown: true, on: shown_on, word: if mine.is_empty() { custom } else { mine.into() } },
        sel: sel.map_or(-1, |i| i as i32),
        line: outcome(w).filter(|_| limit_item).unwrap_or(Line { text: hint, bad: false }),
    };

    // ③④ only while core says plugged in
    let plugged = c.plugged == 1;
    let except_item = w.filter(|w| matches!(w.item, IT_FULL | IT_STOP));
    let (mut full_on, mut stop_on) = (c.ovr == "full_once", c.ovr == "stop");
    if let Some(w) = busy.filter(|w| matches!(w.item, IT_FULL | IT_STOP)) {
        // one override: on takes the other off
        let on = w.want != 0;
        (full_on, stop_on) = (on && w.item == IT_FULL, on && w.item == IT_STOP);
    }
    let row = |item: i32, shown: bool, on: bool| Switch {
        shown,
        on,
        word: if busy.is_some_and(|w| w.item == item) { word.into() } else { String::new() },
    };
    let message = outcome(except_item);
    let line = match &message {
        Some(m) => m.clone(),
        None if !plugged => Line { text: word.into(), bad: false },
        None if c.ovr == "full_once" && c.reason == "heat" => {
            Line { text: tr("热保护暂停中，降温后开始充").into(), bad: false }
        }
        None => Line { text: tr("拔电后自动失效").into(), bad: false },
    };
    let except = (plugged || message.is_some() || (busy.is_some() && except_item.is_some())).then(|| ExceptCard {
        full: row(IT_FULL, plugged && limit_on, full_on),
        stop: row(IT_STOP, plugged, stop_on),
        line,
    });
    Page { tone, headline, detail, limit: Some(limit), except, direct: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(obj: &str) -> String {
        let (_, e, t) = est_from_report(Some(obj.as_bytes()));
        est_text(e, t, 96)
    }

    #[test]
    fn words_and_reports() {
        crate::lang::set_en(false);
        assert_eq!(est_text(Est { kind: EST_CHARGING, minutes: 198 }, 80, 96), "约 3 小时 18 分充到 80%");
        assert_eq!(est_text(Est { kind: EST_CHARGING, minutes: 45 }, 100, 96), "约 45 分钟充满");
        assert_eq!(est_text(Est { kind: EST_DISCHARGING, minutes: 120 }, 100, 96), "约可用 2 小时");
        assert_eq!(est_text(Est { kind: EST_REACHED, minutes: 0 }, 100, 96), "已充满");
        assert_eq!(est_text(Est { kind: EST_REACHED, minutes: 0 }, 80, 96), "已到上限 80%");
        assert_eq!(est_text(Est { kind: EST_PAUSED, minutes: 0 }, 80, 96), "已到上限，暂停充电");
        assert_eq!(est_text(Est { kind: EST_UNKNOWN, minutes: 0 }, 100, 96), "—");

        assert_eq!(text_of(r#"{"state":"ok","kind":"discharging_eta","minutes":891,"target_pct":100,"observed_at":1,"samples":36}"#), "约可用 14 小时 51 分");
        assert_eq!(text_of(r#"{"state":"ok","kind":"charging_eta","minutes":198,"target_pct":80}"#), "约 3 小时 18 分充到 80%");
        assert_eq!(text_of(r#"{"state":"ok","kind":"paused_at_limit","minutes":null,"target_pct":80}"#), "已到上限，暂停充电");
        assert_eq!(text_of(r#"{"state":"ok","kind":"reached_target","minutes":null,"target_pct":100}"#), "已充满");

        let r = |s: &str| est_from_report(Some(s.as_bytes()));
        let (ok, e, _) = r(r#"{"state":"stale","kind":"discharging_eta","minutes":300,"target_pct":100}"#);
        assert!(!ok && e.kind == EST_UNKNOWN, "stale is not shown");
        let (ok, e, _) = r(r#"{"state":"estimating","kind":"unknown","minutes":null,"target_pct":100}"#);
        assert!(!ok && e.kind == EST_UNKNOWN);
        let (ok, _, t) = r(r#"{"state":"unavailable","kind":"unknown","minutes":null,"target_pct":80}"#);
        assert!(!ok && t == 80, "unavailable keeps the limit");
        let (ok, e, _) = r(r#"{"state":"ok","kind":"charging_eta","minutes":null,"target_pct":100}"#);
        assert!(ok && e.kind == EST_UNKNOWN, "minutes null on an eta is unknown");
        let (ok, e, _) = r(r#"{"state":"ok","kind":"warp_speed","minutes":5,"target_pct":100}"#);
        assert!(ok && e.kind == EST_UNKNOWN, "a kind from a newer agent");
        let (ok, _, t) = r(r#"{"state":"ok","kind":"unknown","target_pct":500}"#);
        assert!(ok && t == 100, "a bad target reads as 100");
        let (ok, e, t) = est_from_report(None);
        assert!(!ok && e.kind == EST_UNKNOWN && t == 100);
        let (ok, e, _) = r("not json");
        assert!(!ok && e.kind == EST_UNKNOWN);
    }

    // ---- 电池与充电 ----

    const NO_EST: Est = Est { kind: EST_UNKNOWN, minutes: 0 };
    fn est(kind: i32, minutes: i64) -> Est {
        Est { kind, minutes }
    }

    fn block(plugged: bool, ovr: &str, reason: &str, limit_on: bool) -> charge_t {
        charge_t {
            owned: 1,
            plugged: plugged as i32,
            ovr: ovr.into(),
            reason: reason.into(),
            limit_enabled: limit_on as i32,
            limit: 80,
            hysteresis: 5,
        }
    }

    fn reply_of(c: &charge_t) -> Vec<u8> {
        format!(
            r#"{{"ok":true,"data":{{"capacity":78,"battery_status":"Discharging","charging_stopped":true,"manual_override":true,"override":"{}","plugged":{},"reason":"{}","charge_limit":{},"charge_limit_enabled":{},"hysteresis":{}}}}}"#,
            c.ovr,
            c.plugged == 1,
            c.reason,
            c.limit,
            c.limit_enabled == 1,
            c.hysteresis
        )
        .into_bytes()
    }

    fn page_of(charge: Option<&charge_t>, ctl: &ChargeCtl, dps: i32) -> Page {
        let w = ctl.view();
        page(&PageIn { read: true, charge, write: w.as_ref(), dps_mode: dps, pct: 78, est: NO_EST, est_line: "—" })
    }

    /// 「充电状态」: one row of the table per line (design 「充电状态」唯一判断, the core's words).
    #[test]
    fn every_reason_has_its_words() {
        crate::lang::set_en(false);
        let w = |r: &str, full: bool, e: Est, target: i32| {
            let (tone, head, detail) = state_words(r, full, e, target);
            (tone, format!("{head}|{detail}"))
        };
        let table = [
            ("unplugged", false, est(EST_DISCHARGING, 540), 100, TONE_PLAIN, "未接电源|约可用 9 小时"),
            // a stale charging estimate is not said unplugged
            ("unplugged", false, est(EST_CHARGING, 5), 100, TONE_PLAIN, "未接电源|"),
            ("heat", false, NO_EST, 80, TONE_WARN, "因为热暂停|"),
            ("manual", false, NO_EST, 80, TONE_WARN, "暂停到拔电|"),
            ("limit", false, NO_EST, 80, TONE_GOOD, "保持在 80%|"),
            ("other", false, NO_EST, 80, TONE_WARN, "已停充|"),
            ("full_once", false, est(EST_CHARGING, 40), 100, TONE_GOOD, "这次充到 100%|约 40 分钟充满"),
            // R3-3: ③ on and full says so
            ("full_once", true, NO_EST, 100, TONE_GOOD, "已充满|"),
            ("none", true, NO_EST, 100, TONE_GOOD, "已充满|"),
            ("none", false, est(EST_CHARGING, 25), 100, TONE_GOOD, "充电中|约 25 分钟充满"),
            ("none", false, est(EST_CHARGING, 25), 80, TONE_GOOD, "充电中|约 25 分钟充到 80%"),
            ("none", false, est(EST_DISCHARGING, 25), 80, TONE_GOOD, "充电中|"),
            ("unknown", false, NO_EST, 80, TONE_NONE, "读不到充电状态|"),
            ("from_a_newer_core", false, NO_EST, 80, TONE_NONE, "读不到充电状态|"),
        ];
        for (reason, full, e, target, tone, want) in table {
            assert_eq!(w(reason, full, e, target), (tone, want.to_string()), "{reason} full={full}");
        }
    }

    /// What the status bar, Home, 系统 and the banner go by, per reason.
    #[test]
    fn the_glance_follows_the_core() {
        use crate::logic::{BatState, bat_state};
        crate::lang::set_en(false);
        const VOLT: i64 = 5_210_000;
        // reason, plugged (block), → plugged, charging colour, 系统's row
        let table = [
            ("unplugged", false, false, false, "78% · 未接电源"),
            ("heat", true, true, false, "78% · 因为热暂停"),
            ("manual", true, true, false, "78% · 暂停到拔电"),
            ("limit", true, true, false, "78% · 保持在 80%"),
            ("other", true, true, false, "78% · 已停充"),
            ("full_once", true, true, true, "78% · 这次充到 100%"),
            ("none", true, true, true, "78% · 充电中"),
            ("unknown", true, true, false, "78% · 读不到充电状态"),
        ];
        for (reason, in_block, plugged, charging, row) in table {
            let ovr = if reason == "full_once" { "full_once" } else { "none" };
            let b = block(in_block, ovr, reason, true);
            // a stop leaves the charger's voltage up (measured): the old rule would say charging
            let g = glance(Some(&b), None, 1, VOLT);
            assert_eq!((g.plugged, g.charging), (plugged, charging), "{reason}");
            assert_eq!(entry_line(&g, true, 78, 1), row, "{reason}");
            let bar = bat_state(78, g.charging);
            assert_eq!(bar == BatState::Charging, charging, "{reason}");
        }
        let full = glance(Some(&block(true, "none", "none", false)), None, 1, VOLT);
        assert!(full.charging && full.target == 100);
        assert_eq!(entry_line(&full, true, 100, 0), "100% · 已充满");
        assert_eq!(entry_line(&full, false, 0, -1), "—");

        // the core's plugged wins over the charger's numbers; not known = the old rule
        assert!(!glance(Some(&block(false, "none", "unplugged", true)), None, 1, VOLT).plugged);
        let unsure = charge_t { plugged: -1, ..block(true, "none", "unknown", true) };
        assert!(glance(Some(&unsure), None, 1, VOLT).plugged && !glance(Some(&unsure), None, 1, 20_000).plugged);
        // a stale block: nothing claimed, and not an older core's rule
        let stale = glance(Some(&charge_of(b"{}")), None, 1, VOLT);
        assert_eq!((stale.plugged, stale.charging, stale.reason.as_deref()), (true, false, Some("unknown")));
        // the rules off: no limit is kept, so none is named
        let off = glance(Some(&charge_t { owned: 0, ..block(true, "none", "limit", true) }), None, 1, VOLT);
        assert_eq!((off.charging, off.reason.as_deref(), off.target), (false, Some("other"), 100));
        let off = glance(Some(&charge_t { owned: 0, ..block(true, "none", "none", true) }), None, 1, VOLT);
        assert_eq!((off.charging, off.target), (true, 100));

        // a reply the block has not reached stands in, whatever the write's state
        let before = block(true, "none", "none", true);
        let w = charge_write_t { state: W_NONE, reply: Some(block(true, "stop", "manual", true)), ..Default::default() };
        let g = glance(Some(&before), Some(&w), 1, VOLT);
        assert_eq!((g.charging, g.reason.as_deref()), (false, Some("manual")));
    }

    /// No `charge` block: as before it, a charger with voltage.
    #[test]
    fn an_older_core_glances_by_the_charger() {
        crate::lang::set_en(false);
        for (connect, volt, wired) in [(1, 5_210_000, true), (1, 20_000, false), (1, 1_000_000, false), (0, 5_210_000, false)] {
            let g = glance(None, None, connect, volt);
            assert_eq!(g, Glance { plugged: wired, charging: wired, reason: None, target: 100 }, "{connect} {volt}");
        }
        let g = glance(None, None, 1, 5_210_000);
        assert_eq!(entry_line(&g, true, 78, 0), "78%");
        assert_eq!(entry_line(&g, true, 78, -1), "78%");
        assert_eq!(entry_line(&g, true, 78, 1), "78% · 已停充");
    }

    #[test]
    fn bodies_are_the_ones_core_takes() {
        let table = [
            (Ask::Limit(true), r#"{"charge_limit_enabled":true}"#),
            (Ask::Limit(false), r#"{"charge_limit_enabled":false}"#),
            (Ask::Level(70), r#"{"charge_limit_enabled":true,"charge_limit":70}"#),
            (Ask::Full(true), r#"{"charging_stopped":false,"full_once":true}"#),
            (Ask::Full(false), r#"{"clear_override":true}"#),
            (Ask::Stop(true), r#"{"charging_stopped":true}"#),
            (Ask::Stop(false), r#"{"clear_override":true}"#),
        ];
        for (a, want) in table {
            assert_eq!(a.body().as_deref(), Some(want), "{a:?}");
        }
        assert_eq!(Ask::Direct(true).body(), None);
    }

    #[test]
    fn block_and_reply_read_alike() {
        let b = charge_of(br#"{"owned":true,"plugged":null,"override":"none","reason":"unknown","limit_enabled":true,"limit":83,"hysteresis":3}"#);
        assert_eq!((b.owned, b.plugged, b.limit_enabled, b.limit, b.hysteresis), (1, -1, 1, 83, 3));
        let want = block(true, "stop", "manual", true);
        assert_eq!(reply_state(&reply_of(&want)), Some(want));
        assert_eq!(charge_of(b"{}").owned, -1);
        assert_eq!(reply_state(br#"{"ok":true,"data":null}"#), None);
        // an older core's reply has no override / reason
        assert_eq!(reply_state(br#"{"ok":true,"data":{"charging_stopped":true}}"#), None);
    }

    #[test]
    fn a_success_shows_the_reply_until_the_block_catches_up() {
        crate::lang::set_en(false);
        let before = block(true, "none", "none", true);
        let after = block(true, "stop", "manual", true);
        let mut c = ChargeCtl::default();
        assert!(c.send(Ask::Stop(true), 0));
        let p = page_of(Some(&before), &c, 0);
        let e = p.except.unwrap();
        assert!(e.stop.on && e.stop.word == "切换中…" && !e.full.on);
        assert_eq!(p.headline, "充电中", "the conclusion waits for core");
        assert!(!c.send(Ask::Full(true), 1), "one write at a time");

        c.answered(200, Some(&reply_of(&after)), Some(&before), 100);
        // the block is still the old one: the reply stands
        c.tick(Some(&before), 0, None, 1100);
        let p = page_of(Some(&before), &c, 0);
        assert_eq!(p.headline, "暂停到拔电");
        let e = p.except.unwrap();
        assert!(e.stop.on && e.stop.word.is_empty() && !c.busy());
        // the block caught up: nothing held any more
        c.tick(Some(&after), 1, None, 2100);
        assert_eq!(c.view(), None);

        // the block already there when the reply came: nothing to hold
        assert!(c.send(Ask::Stop(false), 3000));
        c.answered(200, Some(&reply_of(&before)), Some(&before), 3100);
        assert_eq!(c.view(), None);

        // a block that never moves: the reply does not stand for ever
        assert!(c.send(Ask::Stop(true), 4000));
        c.answered(200, Some(&reply_of(&after)), Some(&before), 4000);
        c.tick(Some(&before), 0, None, 4000 + CONFIRM_MS - 1);
        assert!(c.view().is_some());
        c.tick(Some(&before), 0, None, 4000 + CONFIRM_MS);
        assert_eq!(c.view(), None);
    }

    #[test]
    fn a_second_write_keeps_the_reply_the_block_has_not_reached() {
        crate::lang::set_en(false);
        let off = block(true, "none", "none", false);
        let on = block(true, "none", "none", true);
        let mut c = ChargeCtl::default();
        // limit off → 80 % saved, the block still the old one → ③ at once
        c.send(Ask::Level(80), 0);
        c.answered(200, Some(&reply_of(&on)), Some(&off), 100);
        assert!(c.send(Ask::Full(true), 200));
        c.tick(Some(&off), 0, None, 300);
        let p = page_of(Some(&off), &c, 0);
        let l = p.limit.unwrap();
        assert!(l.sw.on && l.sel == 2, "② stays as the first reply said");
        let e = p.except.unwrap();
        assert!(e.full.shown && e.full.on, "③ is still there");
        assert_eq!(e.full.word, "切换中…");

        // refused: still on the first reply, with the reason
        c.answered(409, Some(r#"{"error":"没插电，不用充到 100%","unplugged":true}"#.as_bytes()), Some(&off), 400);
        let p = page_of(Some(&off), &c, 0);
        assert!(p.limit.unwrap().sw.on);
        let e = p.except.unwrap();
        assert!(e.full.shown && !e.full.on && e.line.bad);
        // the page opened again: the message goes, the reply is no message
        c.dismiss();
        assert!(page_of(Some(&off), &c, 0).limit.unwrap().sw.on);
        // ten seconds after the reply, the block is all there is
        c.tick(Some(&off), 0, None, 100 + CONFIRM_MS - 1);
        assert!(page_of(Some(&off), &c, 0).limit.unwrap().sw.on);
        c.tick(Some(&off), 0, None, 100 + CONFIRM_MS);
        assert!(!page_of(Some(&off), &c, 0).limit.unwrap().sw.on);
        assert_eq!(c.view(), None);

        // the block catching up while the second write is out ends the hold, not the write
        let mut c = ChargeCtl::default();
        c.send(Ask::Level(80), 0);
        c.answered(200, Some(&reply_of(&on)), Some(&off), 100);
        c.send(Ask::Full(true), 200);
        c.tick(Some(&on), 0, None, 300);
        assert!(c.busy() && c.view().unwrap().reply.is_none());
    }

    #[test]
    fn a_block_older_than_a_reply_confirms_nothing() {
        let off = block(true, "none", "none", false);
        let on = block(true, "none", "none", true);
        let mut c = ChargeCtl::default();
        c.send(Ask::Limit(true), 0);
        c.answered(200, Some(&reply_of(&on)), Some(&off), 100);
        // off again, no answer: the old block reads "off" from before the first write
        c.send(Ask::Limit(false), 200);
        c.answered(0, None, Some(&off), 1700);
        assert_eq!(c.view().unwrap().state, W_WAIT);
        c.tick(Some(&off), 0, None, 100 + CONFIRM_MS);
        assert_eq!(c.view().unwrap().state, W_WAIT, "nor once the held reply is gone");
        c.tick(Some(&off), 0, None, 1700 + CONFIRM_MS);
        assert_eq!(c.view().unwrap().state, W_UNKNOWN);
        // a block that moved does
        c.tick(Some(&charge_t { reason: "full_once".into(), ..off }), 0, None, 20000);
        assert_eq!(c.view(), None);
    }

    #[test]
    fn opening_the_page_again_leaves_a_write_that_is_out() {
        let on = block(true, "none", "none", true);
        let state = |c: &ChargeCtl| c.view().map(|w| (w.state, w.item, w.not_owner));
        let mut c = ChargeCtl::default();
        c.send(Ask::Stop(true), 0);
        c.dismiss();
        assert_eq!(state(&c), Some((W_SENT, IT_STOP, 0)));
        c.answered(0, None, Some(&on), 1);
        c.dismiss();
        assert_eq!(state(&c), Some((W_WAIT, IT_STOP, 0)));

        // the direct write after `not_owner`: its layout stays with it
        for taken in [true, false] {
            let mut c = ChargeCtl::default();
            c.send(Ask::Stop(true), 0);
            c.answered(409, Some(br#"{"error":"x","not_owner":true}"#), Some(&on), 1);
            c.send(Ask::Direct(true), 2);
            c.direct_sent(taken, 2, 2);
            c.dismiss();
            assert_eq!(state(&c), Some((if taken { W_SENT } else { W_WAIT }, IT_DIRECT, 1)));
            assert!(page_of(Some(&on), &c, 0).direct.is_some() && !c.send(Ask::Stop(true), 3));
            // over: the next opening asks core again
            c.tick(Some(&on), 1, None, 4);
            assert_eq!(state(&c), Some((W_NONE, 0, 1)));
            c.dismiss();
            assert_eq!(c.view(), None);
        }
    }

    #[test]
    fn refusals_say_why_and_only_not_owner_falls_back() {
        crate::lang::set_en(false);
        let on = block(true, "none", "none", true);
        // (status, body, the line, falls back to the direct stop)
        let table: [(i32, &str, &str, bool); 7] = [
            (409, r#"{"ok":false,"error":"没插电，不用停充","error_en":"not plugged in","unplugged":true}"#, "没改成：没插电，不用停充", false),
            (409, r#"{"ok":false,"error":"设备正在改别的设置，等它结束再试","busy":"core","doing":null}"#, "没改成：设备正在改别的设置，等它结束再试", false),
            (400, r#"{"ok":false,"error":"充电上限没开","error_en":"the charge limit is off","limit_off":true}"#, "没改成：充电上限没开", false),
            (500, r#"{"ok":false,"error":"没存上","error_en":"could not save: x"}"#, "没改成：没存上", false),
            (503, r#"{"ok":false,"error":"no ubus"}"#, "没改成：no ubus", false),
            (502, "", "没改成：HTTP 502", false),
            (409, r#"{"ok":false,"error":"充电策略没开（LUYAZ_POLICIES=0）","error_en":"the charge policies are off","not_owner":true}"#, "没改成：充电策略没开（LUYAZ_POLICIES=0）", true),
        ];
        for (status, body, line, falls_back) in table {
            let mut c = ChargeCtl::default();
            assert!(c.send(Ask::Stop(true), 0));
            c.answered(status, Some(body.as_bytes()), Some(&on), 50);
            assert!(!c.busy(), "{status} {body}");
            let p = page_of(Some(&on), &c, 0);
            if falls_back {
                assert!(p.limit.is_none() && p.except.is_none(), "②③ hidden");
                let (sw, l) = p.direct.unwrap();
                assert!(!sw.on, "back to what the device is on");
                assert_eq!((l.text.as_str(), l.bad), (line, true));
            } else {
                assert!(p.direct.is_none(), "{status} {body}: no fallback");
                let e = p.except.unwrap();
                assert!(!e.stop.on, "back to the old value");
                assert_eq!((e.line.text.as_str(), e.line.bad), (line, true));
            }
            // it stays until the page is opened again
            c.tick(Some(&on), 0, None, 60000);
            assert!(c.view().is_some());
            c.dismiss();
            assert_eq!(c.view(), None);
        }
        // a missing error_en reads as the Chinese in English
        crate::lang::set_en(true);
        let mut c = ChargeCtl::default();
        c.send(Ask::Stop(true), 0);
        c.answered(503, Some(br#"{"ok":false,"error":"no ubus"}"#), Some(&on), 1);
        assert_eq!(c.view().unwrap().why_en, "no ubus");
    }

    #[test]
    fn unplugged_refusal_stays_on_screen_after_the_rows_go() {
        crate::lang::set_en(false);
        let mut c = ChargeCtl::default();
        c.send(Ask::Full(true), 0);
        c.answered(409, Some(r#"{"ok":false,"error":"没插电，不用充到 100%","unplugged":true}"#.as_bytes()), None, 1);
        let gone = block(false, "none", "unplugged", true);
        let e = page_of(Some(&gone), &c, 0).except.unwrap();
        assert!(!e.full.shown && !e.stop.shown);
        assert_eq!(e.line.text, "没改成：没插电，不用充到 100%");
        c.dismiss();
        assert!(page_of(Some(&gone), &c, 0).except.is_none(), "unplugged: no ③④");
    }

    #[test]
    fn no_reply_waits_for_the_block() {
        crate::lang::set_en(false);
        let before = block(true, "none", "heat", true);
        // ④ under a heat pause reads `heat` before and after: the override confirms, not the word
        let after = block(true, "stop", "heat", true);

        // confirmed by a later block
        let mut c = ChargeCtl::default();
        c.send(Ask::Stop(true), 0);
        c.answered(0, None, Some(&before), 1500);
        let e = page_of(Some(&before), &c, 1).except.unwrap();
        assert!(e.stop.on && e.stop.word == "等待确认" && c.busy());
        c.tick(Some(&before), 1, None, 2500);
        assert!(c.busy());
        c.tick(Some(&after), 1, None, 3500);
        assert_eq!(c.view(), None);

        // 10 s without it: 状态未知, the switch back on what the block says; a later block clears
        c.send(Ask::Stop(true), 0);
        c.answered(0, None, Some(&before), 1500);
        c.tick(Some(&before), 1, None, 1500 + CONFIRM_MS - 1);
        assert_eq!(c.view().unwrap().state, W_WAIT);
        c.tick(Some(&before), 1, None, 1500 + CONFIRM_MS);
        let e = page_of(Some(&before), &c, 1).except.unwrap();
        assert!(!e.stop.on && e.stop.word.is_empty() && !c.busy());
        assert_eq!(e.line.text, "状态未知");
        c.tick(Some(&after), 1, None, 20000);
        assert_eq!(c.view(), None);

        // core's own write unanswered ("may or may not have changed") is not 「没改成」
        c.send(Ask::Stop(true), 0);
        c.answered(503, Some(br#"{"ok":false,"error":"x","core":"down"}"#), Some(&before), 1);
        assert_eq!(c.view().unwrap().state, W_WAIT);
        c.tick(Some(&after), 1, None, 2);
        assert_eq!(c.view(), None);

        // a 2xx that says nothing is not a success
        c.send(Ask::Limit(false), 0);
        c.answered(200, None, Some(&before), 1);
        assert_eq!(c.view().unwrap().state, W_WAIT);
        c.tick(Some(&block(true, "none", "none", false)), 0, None, 2);
        assert_eq!(c.view(), None);
    }

    #[test]
    fn confirmed_is_the_settings_or_the_override() {
        let c = block(true, "full_once", "full_once", true);
        let yes = |item, want| confirmed(item, want, Some(&c), -1);
        assert!(yes(IT_LIMIT, 1) && !yes(IT_LIMIT, 0));
        assert!(yes(IT_LEVEL, 80) && !yes(IT_LEVEL, 70));
        assert!(yes(IT_FULL, 1) && !yes(IT_FULL, 0));
        assert!(!yes(IT_STOP, 1) && !yes(IT_STOP, 0));
        assert!(!confirmed(IT_LEVEL, 80, Some(&block(true, "none", "none", false)), -1), "off is not at 80");
        assert!(!confirmed(IT_STOP, 0, Some(&charge_of(b"{}")), -1), "a stale block confirms nothing");
        assert!(!confirmed(IT_STOP, 0, None, -1));
        assert!(confirmed(IT_DIRECT, 1, None, 1) && !confirmed(IT_DIRECT, 1, None, 0));
    }

    /// O2: no `charge` block (an older core) = only ④, said as it is.
    #[test]
    fn an_older_core_has_only_the_direct_stop() {
        crate::lang::set_en(false);
        let none = PageIn { read: true, charge: None, write: None, dps_mode: 0, pct: 78, est: NO_EST, est_line: "约可用 9 小时" };
        // before core has answered: not an older core, nothing to tap
        let p = page(&PageIn { read: false, ..none });
        assert!(p.limit.is_none() && p.except.is_none() && p.direct.is_none());
        assert_eq!(p.headline, "读不到充电状态");
        let p = page(&none);
        assert!(p.limit.is_none() && p.except.is_none());
        assert_eq!((p.headline.as_str(), p.detail.as_str()), ("没有停充", "约可用 9 小时"));
        let (sw, line) = p.direct.unwrap();
        assert!(sw.shown && !sw.on && line.text.is_empty());
        let c = ChargeCtl::default();
        assert_eq!(page_of(None, &c, 1).headline, "已停充");
        assert_eq!(page_of(None, &c, -1).headline, "读不到充电状态");

        // the same with the core's charge rules off (the block says so)
        let off = charge_t { owned: 0, ..block(true, "none", "limit", true) };
        let p = page_of(Some(&off), &c, 1);
        assert!(p.limit.is_none() && p.except.is_none() && p.direct.is_some());
        assert_eq!(p.headline, "已停充", "no limit is kept with the rules off");
    }

    #[test]
    fn the_direct_stop_is_confirmed_by_the_stop_mode() {
        crate::lang::set_en(false);
        let mut c = ChargeCtl::default();
        assert!(c.send(Ask::Direct(true), 0));
        c.direct_sent(true, 0, 1000);
        let (sw, _) = page_of(None, &c, 0).direct.unwrap();
        assert!(sw.on && sw.word == "切换中…");
        // an older refusal is not this write's
        let old = data_notice_t { kind: 3, action: DIRECT_ACTION.into(), at: 999, ..Default::default() };
        c.tick(None, 0, Some(&old), 10);
        assert!(c.busy());
        c.tick(None, 1, None, 20);
        assert_eq!(c.view(), None);

        // refused: core's sentence
        c.send(Ask::Direct(false), 0);
        c.direct_sent(true, 0, 1000);
        let no = data_notice_t { kind: 1, action: DIRECT_ACTION.into(), say_zh: "正在换卡".into(), at: 1001, ..Default::default() };
        c.tick(None, 1, Some(&no), 10);
        let (sw, l) = page_of(None, &c, 1).direct.unwrap();
        assert!(sw.on, "back on what the device is on");
        assert_eq!(l.text, "没改成：正在换卡");

        // core not reached (the emergency script may have written it): wait, then 状态未知
        c.send(Ask::Direct(false), 100);
        c.direct_sent(false, 100, 2000);
        assert_eq!(page_of(None, &c, 1).direct.unwrap().0.word, "等待确认");
        c.tick(None, 1, None, 100 + CONFIRM_MS);
        assert_eq!(page_of(None, &c, 1).direct.unwrap().1.text, "状态未知");
    }

    #[test]
    fn which_controls_show() {
        crate::lang::set_en(false);
        let c = ChargeCtl::default();
        // plugged in with a limit: ②③④
        let p = page_of(Some(&block(true, "none", "limit", true)), &c, 1);
        let l = p.limit.unwrap();
        assert!(l.sw.on && l.sel == 2 && l.sw.word.is_empty());
        assert_eq!(l.line.text, "到上限后停充，降到 75% 再充");
        let e = p.except.unwrap();
        assert!(e.full.shown && e.stop.shown);
        assert_eq!(e.line.text, "拔电后自动失效");
        // no limit: no ③
        let p = page_of(Some(&block(true, "none", "none", false)), &c, 0);
        let l = p.limit.unwrap();
        assert!(!l.sw.on && l.sel == -1);
        let e = p.except.unwrap();
        assert!(!e.full.shown && e.stop.shown);
        // unplugged or not known: no ③④
        assert!(page_of(Some(&block(false, "none", "unplugged", true)), &c, 0).except.is_none());
        let unsure = charge_t { plugged: -1, ..block(true, "none", "unknown", true) };
        assert!(page_of(Some(&unsure), &c, 0).except.is_none());
        // a level the web page set
        let web = charge_t { limit: 83, ..block(true, "none", "none", true) };
        let l = page_of(Some(&web), &c, 0).limit.unwrap();
        assert_eq!((l.sel, l.sw.word.as_str()), (-1, "自定义 83%"));
        assert_eq!(l.line.text, "到上限后停充，降到 78% 再充");
        // ③ waiting out a heat pause
        let hot = block(true, "full_once", "heat", true);
        let p = page_of(Some(&hot), &c, 1);
        assert_eq!(p.headline, "因为热暂停");
        let e = p.except.unwrap();
        assert!(e.full.on && !e.stop.on);
        assert_eq!(e.line.text, "热保护暂停中，降温后开始充");
        // stale block: nothing to act on, and not an older core's page
        let p = page_of(Some(&charge_of(b"{}")), &c, 1);
        assert!(p.limit.is_none() && p.except.is_none() && p.direct.is_none());
        assert_eq!(p.headline, "读不到充电状态");
    }

    #[test]
    fn a_write_out_shows_what_was_asked() {
        crate::lang::set_en(false);
        let now = block(true, "stop", "manual", true);
        let mut c = ChargeCtl::default();
        // ④ → ③: one override
        c.send(Ask::Full(true), 0);
        let e = page_of(Some(&now), &c, 1).except.unwrap();
        assert!(e.full.on && !e.stop.on && e.full.word == "切换中…" && e.stop.word.is_empty());
        let mut c = ChargeCtl::default();
        c.send(Ask::Level(60), 0);
        let l = page_of(Some(&now), &c, 1).limit.unwrap();
        assert!(l.sw.on && l.sel == 0 && l.sw.word == "切换中…");
        assert_eq!(l.line.text, "到上限后停充，降到 55% 再充");
        c.answered(500, Some(r#"{"error":"没存上"}"#.as_bytes()), Some(&now), 1);
        let p = page_of(Some(&now), &c, 1);
        let l = p.limit.unwrap();
        assert!(l.sel == 2 && l.line.text == "没改成：没存上" && l.line.bad);
        assert_eq!(p.except.unwrap().line.text, "拔电后自动失效", "the message is on its own card");
    }
}
