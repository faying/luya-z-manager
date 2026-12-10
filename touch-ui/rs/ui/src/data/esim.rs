//! The eSIM page. luyaz-core does the work (/api/esim/*: it switches profiles and gets the
//! modem to read the new card); the screen only lists the profiles, shows the core's job and
//! asks for a switch, which takes two taps on the same row.
//!
//! A dual-slot unit (the `cards` block has two rows, manager docs/designs/dual-slot-removable.md
//! §2, §6) has one list per eUICC: each read and switch names its card by its slot (`slot`;
//! the card table gives only an EID's tail). The core's job slot is one for both cards. The
//! single-slot unit asks as it always did (no `slot`, no `eid`).

use super::core_api::CoreApi;
use super::util::{bytes_cap, find, find_byte, jstr, jtrue, mono_ms, objects, text, trunc};
use crate::cf;
use crate::json;
use crate::lang::tr;
use crate::logic::iccid_same;
use crate::source::{ESIM_SEL_ARMED, ESIM_SEL_BUSY, ESIM_SEL_COOLDOWN, ESIM_SEL_CURRENT, ESIM_SEL_FAIL, ESIM_SEL_STARTED};
use ui_model::{cards_t, esim_card_t, esim_profile_t};

/// how often the job is read while the page is open
const ES_IDLE_MS: i64 = 2000;
/// … and while a switch started here is running
const ES_JOB_MS: i64 = 1000;
/// the core did not answer: ask less often
const ES_BACKOFF_MS: i64 = 5000;
/// the second tap has to come within this
const ES_ARM_MS: i64 = 4000;
/// the floor of the wait for a switch: the job's own `deadline_s` (+ `ES_SLACK_MS`) raises it
/// (luyaz-esim `SWITCH_DEADLINE`: busy retries, enable, resync, identity, data); cores that
/// predate the field get this, as the web does
const ES_GIVEUP_MS: i64 = 240000;
const ES_SLACK_MS: i64 = 15000;
const ES_MAX: usize = 16;
/// profiles can carry a base64 icon
const ES_RESP_MAX: usize = 65536;

#[derive(Clone, Default, PartialEq)]
struct Prof {
    iccid: String,
    name: String,
    sub: String,
    enabled: bool,
}

/// One eUICC and its list. The single-slot unit has one with `slot` 0: it is asked without a
/// `slot`, as before the card table.
#[derive(Clone, Default)]
struct Card {
    /// 1 or 2 on a dual-slot unit (the requests name the card with it); 0 = the single-slot
    /// unit's card
    slot: i32,
    /// the card table's EID tail ("" unknown)
    eid_tail: String,
    /// the slot's role (data | voice | standby | off)
    role: String,
    prof: Vec<Prof>,
    loaded: bool,
    err: String,
    /// the core is showing its last list while the card settles (`stale`): listed, not switchable
    settling: bool,
    /// the core is still identifying the cards (503): read again next round
    again: bool,
}

#[derive(Clone)]
pub struct Esim {
    /// a dual-slot unit: one entry per eUICC, in slot order (may be none); else the one card
    cards: Vec<Card>,
    dual: bool,
    /// the table's eUICC slots and tails as last seen (a change reads the lists again)
    cards_key: String,
    offline: bool,
    seen_id: i64,
    seen_status: String,
    busy: bool,
    busy_kind: String,
    /// the job of a switch asked for here that has not finished; 0 = none
    my_job: i64,
    /// how long to wait for `my_job` (`ES_GIVEUP_MS`, or the job's `deadline_s`)
    giveup_ms: i64,
    /// `my_job` is waiting out a busy card
    retrying: bool,
    /// the core's word for our running switch (`Job::say`)
    live_say: String,
    target_slot: i32,
    target_iccid: String,
    target_name: String,
    t0: i64,
    /// the last switch's outcome, said on the block of the card in `msg_slot`
    msg: String,
    msg_slot: i32,
    /// the last switch to this card ended in catBusy: only a restart or reseating the card helps
    busy_slot: i32,
    busy_iccid: String,
    msg_ms: i64,
    arm_slot: i32,
    arm_iccid: String,
    arm_ms: i64,
    was_active: bool,
    poll_ms: i64,
    poll_gap: i64,
    sig: Option<String>,
    prefetched: String,
}

impl Default for Esim {
    fn default() -> Self {
        Esim {
            cards: vec![Card::default()],
            dual: false,
            cards_key: String::new(),
            offline: false,
            seen_id: -1,
            seen_status: String::new(),
            busy: false,
            busy_kind: String::new(),
            my_job: 0,
            giveup_ms: ES_GIVEUP_MS,
            retrying: false,
            live_say: String::new(),
            target_slot: 0,
            target_iccid: String::new(),
            target_name: String::new(),
            t0: 0,
            msg: String::new(),
            msg_slot: 0,
            busy_slot: 0,
            busy_iccid: String::new(),
            msg_ms: 0,
            arm_slot: 0,
            arm_iccid: String::new(),
            arm_ms: 0,
            was_active: false,
            poll_ms: 0,
            poll_gap: ES_IDLE_MS,
            sig: None,
            prefetched: String::new(),
        }
    }
}

impl Prof {
    /// One profile object; None without an ICCID.
    fn read(o: &[u8]) -> Option<Prof> {
        let iccid = jstr(o, "iccid", 24);
        if iccid.is_empty() {
            return None;
        }
        let official = jstr(o, "profileName", 96);
        let nick = jstr(o, "profileNickname", 96);
        let carrier = jstr(o, "serviceProviderName", 64);
        let name = [&nick, &official].into_iter().find(|s| !s.is_empty()).unwrap_or(&iccid);
        // second line: carrier, the real name when a nickname hides it, the last 4 digits
        let mut sub = String::new();
        for part in [&carrier, if nick.is_empty() { &nick } else { &official }] {
            if !part.is_empty() {
                sub += part;
                sub += " · ";
            }
        }
        let sub = trunc(&sub, 192);
        let digits = iccid.as_bytes();
        let last4 = text(&digits[digits.len().saturating_sub(4)..]);
        let room = 192 - sub.len();
        Some(Prof {
            name: trunc(name, 96),
            sub: sub + &bytes_cap(&cf!(tr("尾号 %s"), &last4), room),
            enabled: jstr(o, "profileState", 16) == "enabled",
            iccid,
        })
    }
}

/// The profiles in a list text, at most ES_MAX of those that have an ICCID.
fn parse_profiles(list: &[u8]) -> Vec<Prof> {
    let Some(open) = find_byte(list, b'[', 0) else { return Vec::new() };
    objects(&list[open..]).into_iter().filter_map(Prof::read).take(ES_MAX).collect()
}

/// What GET /api/esim/profiles came back with.
enum Listing {
    Unreachable,
    BadLogin,
    NoCard,
    NotInstalled,
    /// the core is busy with the card and did not read it
    Busy,
    /// a dual-slot unit still identifying its cards (503): ask again shortly
    Identifying,
    /// the list, the core's `stale`, and on a dual-slot unit the slot it is about
    Got(Vec<Prof>, bool, i32),
}

fn listing(code: i32, body: Option<&[u8]>) -> Listing {
    let Some(body) = body.filter(|_| code != 0) else { return Listing::Unreachable };
    if code == 401 {
        return Listing::BadLogin;
    }
    if code == 503 {
        return Listing::Identifying;
    }
    // a 502 is lpac failing to read a card, which mostly means an ordinary SIM
    let Some(data) = json::get(body, "data", ES_RESP_MAX).filter(|_| code == 200) else { return Listing::NoCard };
    if json::get(&data, "installed", 16).is_some_and(|v| v == b"false") {
        return Listing::NotInstalled;
    }
    if jtrue(&data, "busy") {
        return Listing::Busy;
    }
    match json::get(&data, "profiles", ES_RESP_MAX) {
        Some(list) => Listing::Got(
            parse_profiles(&list),
            jtrue(&data, "stale"),
            json::get_int(&data, "slot", 0) as i32,
        ),
        None => Listing::NoCard,
    }
}

/// The core's job slot: one job at a time, the last one stays until the next.
struct Job {
    id: i64,
    status: String,
    message: String,
    kind: String,
    rebooting: bool,
    /// set by cores from 10-04 on; older ones only say it in the message
    reason: String,
    /// seconds the switch may take (cores from 10-22 on; 0 = not said)
    deadline_s: i64,
    /// the core's shared word for a switch (`sim_say`, short form, screen language; core
    /// 1.32.0 on, "" = older core or nothing to say): shown instead of our own words
    say: String,
}

impl Job {
    fn read(data: &[u8]) -> Job {
        Job {
            id: json::get_int(data, "id", 0),
            status: jstr(data, "status", 16),
            message: jstr(data, "message", 256),
            kind: jstr(data, "kind", 16),
            rebooting: jstr(data, "rebooting", 8) == "true",
            reason: jstr(data, "reason", 24),
            deadline_s: json::get_int(data, "deadline_s", 0),
            say: crate::lang::pick(&jstr(data, "say_short", 64), &jstr(data, "say_short_en", 64)).to_string(),
        }
    }
}

impl Esim {
    /// The card table from the core's snapshot. Two rows: one list per eUICC (`id` "eid"; a
    /// plain card, an empty slot or one still being identified has none). Otherwise the one card
    /// as before. A change in the set reads the lists again.
    pub fn set_cards(&mut self, cards: Option<&cards_t>) {
        let rows = cards.map_or(&[][..], |c| c.slots.as_slice());
        let dual = rows.len() >= 2;
        let euicc: Vec<_> = rows.iter().filter(|r| dual && r.present != 0 && r.id == "eid").collect();
        let key = format!(
            "{dual}|{}",
            euicc.iter().map(|r| format!("{}:{}", r.slot, r.eid_tail)).collect::<Vec<_>>().join(",")
        );
        // the roles move without the set changing (a 双卡 switch): no new reads for that
        for c in &mut self.cards {
            if let Some(r) = rows.iter().find(|r| r.slot == c.slot) {
                c.role = r.role.clone();
            }
        }
        if key == self.cards_key {
            return;
        }
        self.cards_key = key;
        self.dual = dual;
        if !dual {
            if self.cards.len() != 1 || self.cards[0].slot != 0 {
                self.cards = vec![Card::default()];
            }
            return;
        }
        let old = std::mem::take(&mut self.cards);
        self.cards = euicc
            .iter()
            .map(|r| match old.iter().find(|c| c.slot == r.slot && c.eid_tail == r.eid_tail) {
                // the same card: keep its list
                Some(c) => Card { role: r.role.clone(), ..c.clone() },
                None => Card { slot: r.slot, eid_tail: r.eid_tail.clone(), role: r.role.clone(), ..Default::default() },
            })
            .collect();
        // a card that came or went: read again (and once more for the prefetch)
        for c in &mut self.cards {
            c.again = true;
        }
        self.prefetched.clear();
    }

    /// The slot a request names card `i` by: None on the single-slot unit (asked as before).
    fn card_slot(&self, i: usize) -> Option<i32> {
        self.dual.then_some(self.cards[i].slot)
    }

    /// Read card i's profile list. false when the core did not answer.
    fn load_list(&mut self, agent: &mut CoreApi, i: usize) -> bool {
        let path = match self.card_slot(i) {
            Some(slot) => format!("/api/esim/profiles?slot={slot}"),
            None => "/api/esim/profiles".to_string(),
        };
        let (code, body) = agent.api("GET", &path, None, ES_RESP_MAX);
        let dual = self.dual;
        let c = &mut self.cards[i];
        c.again = false;
        let problem = match listing(code, body.as_deref()) {
            Listing::Unreachable => {
                c.err = trunc(tr("连不上管理后台"), 96);
                return false;
            }
            Listing::BadLogin => {
                c.err = trunc(tr("登录管理后台失败（密码不对？）"), 96);
                return true;
            }
            // the core will not touch the card now; the old list stands
            Listing::Busy => return true,
            Listing::Identifying => {
                c.again = true;
                c.err = trunc(tr("正在识别卡…"), 96);
                return true;
            }
            // a dual-slot answer about another slot: the cards moved; the table will say so
            Listing::Got(_, _, slot) if dual && slot != c.slot => {
                c.again = true;
                tr("卡刚换过，稍后再读")
            }
            Listing::Got(prof, settling, _) => {
                c.prof = prof;
                c.settling = settling;
                c.err.clear();
                c.loaded = true;
                return true;
            }
            Listing::NoCard => tr("未读到 eSIM 卡"),
            Listing::NotInstalled => tr("未安装 eSIM 组件"),
        };
        c.err = trunc(problem, 96);
        c.prof.clear();
        true
    }

    /// Every card's list; false when the core did not answer.
    fn load_lists(&mut self, agent: &mut CoreApi, only_again: bool) -> bool {
        let mut ok = true;
        for i in 0..self.cards.len() {
            if ok && (!only_again || self.cards[i].again) {
                ok = self.load_list(agent, i);
            }
        }
        ok
    }

    /// How a switch asked for here ended, from the job slot; None while it still runs.
    fn switch_outcome(&mut self, job: &Job) -> Option<String> {
        let own = self.own_outcome(job)?;
        if job.id != self.my_job || job.say.is_empty() || job.rebooting {
            return Some(own);
        }
        // the core's shared word; a switch that worked keeps our "switched to X (N s)" after it
        Some(if job.status == "done" && job.reason.is_empty() {
            bytes_cap(&cf!("%s · %s", &job.say, &own), 160)
        } else {
            trunc(&job.say, 160)
        })
    }

    /// The outcome in our own words (cores before 1.32.0 say nothing else).
    fn own_outcome(&mut self, job: &Job) -> Option<String> {
        let secs = (mono_ms() - self.t0) / 1000;
        let switched = || bytes_cap(&cf!(tr("已切换到 %s（%ld 秒）"), &self.target_name, secs), 160);
        if job.id > self.my_job && job.kind == "notifications" {
            // the slot moved on to the notifications the core sends after a switch that worked
            // without a reboot: so ours worked
            return Some(switched());
        }
        if job.id != self.my_job {
            // the core restarted and our job went with it
            return Some(trunc(tr("切换结果未知，请看当前配置"), 160));
        }
        match job.status.as_str() {
            "done" if job.rebooting => Some(trunc(tr("已切换，设备即将重启"), 160)),
            // card and modem are on the new profile but the data call is not back (no reboot)
            "done" if job.reason == "no_data" => Some(trunc(tr("已切换，数据还没恢复"), 160)),
            // the card moved, the modem did not, and today's automatic reboot is used up
            "done" if job.reason == "identity_stuck" => Some(trunc(tr("卡已换，重启设备完成切换"), 160)),
            // a card not carrying data: switched on the card, the modem reads it later
            "done" if job.reason == "inactive_slot" => Some(trunc(tr("卡上已切换，重启设备后生效"), 160)),
            "done" => Some(switched()),
            "error" if job.reason == "cancelled" => Some(trunc(tr("已停止重试"), 160)),
            // the card's profiles changed elsewhere after this list was read: nothing was sent
            "error" if job.reason == "state_changed" => Some(trunc(tr("配置已在别处换过，没有切换"), 160)),
            "error" if job.reason == "card_busy" || job.message.contains("card is busy") => {
                // catBusy: waiting is no use, the card needs power cycling (its row says so)
                self.busy_slot = self.target_slot;
                self.busy_iccid = self.target_iccid.clone();
                Some(trunc(tr("卡忙没切成"), 160))
            }
            "error" => Some(bytes_cap(&cf!(tr("切换失败：%s"), &job.message), 160)),
            _ => None,
        }
    }

    /// Read the job slot. `reload` is set when a job just ended, since the list may have changed.
    /// false when the core did not answer.
    fn poll_job(&mut self, agent: &mut CoreApi, reload: &mut bool) -> bool {
        let (code, body) = agent.api("GET", "/api/esim/job", None, ES_RESP_MAX);
        let Some(data) = body.filter(|_| code == 200).and_then(|b| json::get(&b, "data", 2048)) else { return false };
        let job = Job::read(&data);
        self.busy_kind = job.kind.clone();
        self.busy = job.status == "running";
        let changed = job.id != self.seen_id || job.status != self.seen_status;
        if !self.busy && self.seen_id >= 0 && changed {
            // whatever ended (a download or delete from the web changes the list too)
            *reload = true;
            // somebody else's job makes our last result old news; the notifications the core
            // sends after our own switch do not
            if job.id != self.my_job && job.kind != "notifications" {
                self.msg.clear();
                self.busy_iccid.clear();
            }
        }
        self.seen_id = job.id;
        self.seen_status = trunc(&job.status, 16);

        if self.my_job == 0 {
            return true;
        }
        if job.id == self.my_job {
            self.giveup_ms = self.giveup_ms.max(job.deadline_s * 1000 + ES_SLACK_MS);
            self.retrying = job.status == "running" && job.message.starts_with("card busy");
            self.live_say = trunc(&job.say, 64);
        }
        let Some(msg) = self.switch_outcome(&job) else { return true };
        let secs = (mono_ms() - self.t0) / 1000;
        eprintln!("esim: job {} {} after {secs} s: {}", self.my_job, job.status, job.message);
        self.msg = msg;
        self.msg_slot = self.target_slot;
        self.msg_ms = mono_ms();
        self.my_job = 0;
        self.live_say.clear();
        *reload = true;
        true
    }

    /// Everything the page draws, to tell whether it needs drawing again.
    fn display_sig(&self, now: i64) -> String {
        let running_s = if self.my_job != 0 { (now - self.t0) / 1000 } else { 0 };
        let armed = !self.arm_iccid.is_empty() && now - self.arm_ms <= ES_ARM_MS;
        let flags = [self.busy, self.offline].map(|f| (f as i32).to_string()).join("/");
        let mut s = format!("{}/{flags}/{}/{running_s}/{}/{}", self.cards.len(), self.my_job, armed as i32, self.msg_slot);
        for line in [&self.msg, &self.busy_kind, &self.arm_iccid] {
            s += "\u{1}";
            s += line;
        }
        for c in &self.cards {
            s += &format!("\u{3}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}", c.slot, c.role, c.err, c.settling as i32, c.loaded as i32);
            for p in &c.prof {
                s += &format!("\u{2}{}\u{1}{}\u{1}{}\u{1}{}", p.iccid, p.name, p.sub, p.enabled as i32);
            }
        }
        s
    }

    /// Opening the page: no armed row, and a result from more than a minute ago is not shown
    /// again.
    fn on_open(&mut self, now: i64) {
        self.arm_iccid.clear();
        if self.my_job == 0 && now - self.msg_ms > 60000 {
            self.msg.clear();
            self.busy_iccid.clear();
        }
    }

    /// active: the eSIM page is on a lit screen. With the page closed only a switch started here
    /// is followed; opening it reads the list straight away. true when what shows changed.
    pub fn poll(&mut self, agent: &mut CoreApi, active: bool) -> bool {
        if !active {
            self.was_active = false;
            if self.my_job == 0 {
                return false;
            }
        }
        let now = mono_ms();
        let opening = active && !self.was_active;
        if active {
            self.was_active = true;
        }
        if opening {
            self.on_open(now);
        }
        let gap = if self.my_job != 0 { ES_JOB_MS } else { self.poll_gap };
        if opening || now - self.poll_ms >= gap {
            self.poll_ms = now;
            let mut reload = false;
            let mut ok = self.poll_job(agent, &mut reload);
            if self.my_job != 0 && now - self.t0 > self.giveup_ms {
                self.my_job = 0;
                self.msg = trunc(tr("切换超时，请看当前配置"), 160);
                self.msg_slot = self.target_slot;
                self.msg_ms = now;
                reload = true;
            }
            // the list costs an lpac run: read it on opening, after a job, or once the core is
            // back, never every round (a plain SIM would be asked every 2 s for nothing); a card
            // the core was still identifying, or one that just came, is read on its own
            if ok && active {
                ok = self.load_lists(agent, !(opening || reload || self.offline));
            }
            if !ok {
                for c in &mut self.cards {
                    c.err = trunc(tr("连不上管理后台"), 96);
                }
                self.busy = false;
            }
            self.offline = !ok;
            self.poll_gap = if ok { ES_IDLE_MS } else { ES_BACKOFF_MS };
        }
        let sig = self.display_sig(now);
        if self.sig.as_deref() == Some(sig.as_str()) {
            return false;
        }
        self.sig = Some(sig);
        true
    }

    /// The card the flat fields (`esim_*`) describe: the one, or on a dual-slot unit the eUICC
    /// in the data slot, else the first eUICC. None: a dual-slot unit without one.
    fn main_card(&self) -> Option<usize> {
        if self.cards.is_empty() {
            return None;
        }
        Some(self.cards.iter().position(|c| c.role == "data").unwrap_or(0))
    }

    pub fn loaded(&self) -> bool {
        self.main_card().is_some_and(|i| self.cards[i].loaded)
    }

    fn enabled(&self) -> Option<&Prof> {
        self.main_card().and_then(|i| self.cards[i].prof.iter().find(|p| p.enabled))
    }

    pub fn enabled_iccid(&self) -> &str {
        self.enabled().map_or("", |p| &p.iccid)
    }

    /// Read the lists once per card with the page closed (key: the modem's ICCID, or its IMSI),
    /// so 蜂窝 can tell a plain SIM from an eSIM. Once only, whatever comes back: lpac holds the
    /// screen up and pokes the card.
    pub fn prefetch(&mut self, agent: &mut CoreApi, key: &str) -> bool {
        let key = trunc(key, 32);
        if key.is_empty() || key == self.prefetched || self.my_job != 0 {
            return false;
        }
        self.prefetched = key;
        self.load_lists(agent, false)
    }

    pub fn current(&self) -> &str {
        self.enabled().map_or("-", |p| &p.name)
    }

    /// The status line of card i in the screen's language; for showing only.
    fn card_state(&self, i: usize) -> String {
        let c = &self.cards[i];
        if self.my_job != 0 && self.target_slot != c.slot {
            return tr("另一张卡正在切换").to_string();
        }
        if self.my_job != 0 && !self.live_say.is_empty() {
            return bytes_cap(&cf!(tr("%s · 已 %ld 秒"), &self.live_say, (mono_ms() - self.t0) / 1000), 192);
        }
        if self.my_job != 0 {
            let line = if self.retrying { tr("卡忙，自动重试中 · 已 %ld 秒") } else { tr("切换中 · 已 %ld 秒") };
            return bytes_cap(&cf!(line, (mono_ms() - self.t0) / 1000), 192);
        }
        let mine = !self.msg.is_empty() && self.msg_slot == c.slot;
        let line = if self.busy {
            // one sentence per kind, so each language can order it its own way
            match self.busy_kind.as_str() {
                "switch" => tr("网页端正在切换"),
                "download" => tr("网页端正在下载"),
                "delete" => tr("网页端正在删除"),
                "notifications" => tr("正在发送 eSIM 通知"),
                _ => tr("网页端正在操作"),
            }
        } else if !c.err.is_empty() {
            c.err.as_str()
        } else if mine {
            self.msg.as_str()
        } else if c.settling {
            tr("卡片还在稳定，列表稍后更新")
        } else {
            tr("就绪")
        };
        line.to_string()
    }

    fn card_ready(&self, i: usize) -> bool {
        let c = &self.cards[i];
        let mine = !self.msg.is_empty() && self.msg_slot == c.slot;
        self.my_job == 0 && !self.busy && !c.settling && c.err.is_empty() && !mine
    }

    /// The main card's status line (the single-slot page's).
    pub fn state(&self) -> String {
        match self.main_card() {
            Some(i) => self.card_state(i),
            None => tr("就绪").to_string(),
        }
    }

    pub fn ready(&self) -> bool {
        self.main_card().is_some_and(|i| self.card_ready(i))
    }

    fn card_profiles(&self, i: usize) -> Vec<esim_profile_t> {
        let c = &self.cards[i];
        let now = mono_ms();
        let armed = now - self.arm_ms <= ES_ARM_MS && self.arm_slot == c.slot;
        let going = self.my_job != 0 && self.target_slot == c.slot;
        let busy_card = self.busy_slot == c.slot;
        c.prof
            .iter()
            .map(|p| {
                let here = |x: &str| iccid_same(x, &p.iccid);
                let is_going = going && here(&self.target_iccid);
                esim_profile_t {
                    name: p.name.clone(),
                    sub: p.sub.clone(),
                    enabled: p.enabled as i32,
                    armed: (armed && here(&self.arm_iccid)) as i32,
                    going: is_going as i32,
                    card_busy: (!is_going && busy_card && here(&self.busy_iccid)) as i32,
                }
            })
            .collect()
    }

    /// The main card's rows (the single-slot page's list).
    pub fn profiles(&self) -> Vec<esim_profile_t> {
        self.main_card().map(|i| self.card_profiles(i)).unwrap_or_default()
    }

    /// A dual-slot unit's blocks, one per eUICC in slot order; empty on the single-slot unit.
    pub fn cards(&self) -> Vec<esim_card_t> {
        if !self.dual {
            return Vec::new();
        }
        (0..self.cards.len())
            .map(|i| {
                let c = &self.cards[i];
                let en = c.prof.iter().find(|p| p.enabled);
                esim_card_t {
                    slot: c.slot,
                    eid_tail: c.eid_tail.clone(),
                    current: en.map_or("-", |p| &p.name).to_string(),
                    state: self.card_state(i),
                    ready: self.card_ready(i) as i32,
                    loaded: c.loaded as i32,
                    enabled_iccid: en.map_or("", |p| &p.iccid).to_string(),
                    profiles: self.card_profiles(i),
                }
            })
            .collect()
    }

    pub fn switching(&self) -> bool {
        self.my_job != 0
    }

    /// The seconds in the core's cooldown answer ("… wait 480s and retry"), 0 if it gives none.
    fn cooldown_secs(body: Option<&[u8]>) -> i64 {
        let err = body.map(|b| jstr(b, "error", 128)).unwrap_or_default();
        find(err.as_bytes(), b"wait ", 0).map_or(0, |at| json::atol(&err.as_bytes()[at + 5..]))
    }

    /// A tap on row i of card `card` (the single-slot unit: card 0). The first tap arms the row,
    /// a second one on it within 4 s asks for the switch: a switch drops the data and may end in
    /// a reboot. Returns an ESIM_SEL_* code.
    pub fn select(&mut self, agent: &mut CoreApi, card: usize, i: usize) -> i32 {
        let now = mono_ms();
        let Some(c) = self.cards.get(card) else { return ESIM_SEL_FAIL };
        let Some(p) = c.prof.get(i).cloned() else { return ESIM_SEL_FAIL };
        let (slot, settling) = (c.slot, c.settling);
        // what this screen saw enabled: the core sends nothing when the card has moved since
        let seen = c.prof.iter().find(|x| x.enabled).map_or("", |x| x.iccid.as_str()).to_owned();
        if self.busy || settling || self.my_job != 0 {
            return ESIM_SEL_BUSY;
        }
        if p.enabled {
            self.arm_iccid.clear();
            return ESIM_SEL_CURRENT;
        }
        // armed by card and ICCID, so a list read between the taps does not move it to another row
        let second_tap = self.arm_slot == slot && iccid_same(&self.arm_iccid, &p.iccid) && now - self.arm_ms <= ES_ARM_MS;
        if !second_tap {
            self.arm_slot = slot;
            self.arm_iccid = p.iccid.clone();
            self.arm_ms = now;
            return ESIM_SEL_ARMED;
        }
        self.arm_iccid.clear();
        let ask = match self.card_slot(card) {
            Some(slot) => trunc(&format!(r#"{{"iccid":"{}","slot":{slot},"expect_enabled":"{seen}"}}"#, p.iccid), 160),
            None => trunc(&format!(r#"{{"iccid":"{}","expect_enabled":"{seen}"}}"#, p.iccid), 160),
        };
        let (code, body) = agent.api("POST", "/api/esim/switch", Some(&ask), ES_RESP_MAX);
        match code {
            409 => {
                self.busy = true;
                return ESIM_SEL_BUSY;
            }
            429 => {
                // the core holds off after the card really answered catBusy, and says how long
                let wait = Self::cooldown_secs(body.as_deref());
                self.msg = if wait > 0 {
                    bytes_cap(&cf!(tr("卡刚报过忙，还要等 %d 秒再试"), wait), 160)
                } else {
                    trunc(tr("卡刚报过忙，稍后再试"), 160)
                };
                self.msg_slot = slot;
                self.msg_ms = mono_ms();
                return ESIM_SEL_COOLDOWN;
            }
            _ => {}
        }
        let job = body.filter(|_| code == 200).and_then(|b| json::get(&b, "data", 256)).map_or(0, |d| json::get_int(&d, "job_id", 0));
        if job <= 0 {
            self.my_job = 0;
            eprintln!("esim: switch request failed (HTTP {code})");
            return ESIM_SEL_FAIL;
        }
        eprintln!("esim: switch to {} started (job {job})", p.iccid);
        self.my_job = job;
        self.giveup_ms = ES_GIVEUP_MS;
        self.retrying = false;
        self.target_slot = slot;
        self.target_iccid = p.iccid;
        self.target_name = p.name;
        self.t0 = now;
        self.poll_ms = now;
        self.busy = true;
        self.msg.clear();
        self.busy_iccid.clear();
        ESIM_SEL_STARTED
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::testsrv::canned;

    #[test]
    fn profiles_and_two_taps() {
        crate::lang::set_en(false);
        let p = parse_profiles(
            r#"[{"iccid":"89860000000000000001","profileName":"CU","profileNickname":"主号","serviceProviderName":"中国联通","profileState":"enabled"},{"iccid":"","profileName":"x"},{"iccid":"89852000000000004567","profileName":"Ubigi","profileNickname":null,"serviceProviderName":"","profileState":"disabled"}]"#.as_bytes(),
        );
        assert_eq!(p.len(), 2, "no iccid: skipped");
        assert!(p[0].name == "主号" && p[0].sub == "中国联通 · CU · 尾号 0001" && p[0].enabled);
        assert!(p[1].name == "Ubigi" && p[1].sub == "尾号 4567" && !p[1].enabled);

        // the switch: first tap arms, second sends; 429 says how long to wait
        let (port, seen, h) = canned(
            vec![
                "HTTP/1.0 429 X\r\n\r\n{\"error\":\"card busy recently: wait 480s and retry\"}".into(),
                "HTTP/1.0 200 OK\r\n\r\n{\"ok\":true,\"data\":{\"job_id\":12}}".into(),
            ],
            2,
        );
        let mut a = CoreApi::default();
        a.config(port);
        let mut e = Esim { cards: vec![Card { prof: p, ..Default::default() }], ..Default::default() };
        assert_eq!(e.select(&mut a, 0, 0), ESIM_SEL_CURRENT);
        assert_eq!(e.select(&mut a, 0, 1), ESIM_SEL_ARMED);
        assert_eq!(e.profiles()[1].armed, 1);
        assert_eq!(e.select(&mut a, 0, 1), ESIM_SEL_COOLDOWN);
        assert_eq!(e.state(), "卡刚报过忙，还要等 480 秒再试");
        assert_eq!(e.select(&mut a, 0, 1), ESIM_SEL_ARMED);
        assert_eq!(e.select(&mut a, 0, 1), ESIM_SEL_STARTED);
        assert!(e.switching() && e.profiles()[1].going == 1 && e.state().starts_with("切换中"));
        assert_eq!(e.select(&mut a, 0, 0), ESIM_SEL_BUSY);
        h.join().unwrap();
        assert!(seen.lock().unwrap()[1].ends_with(r#"{"iccid":"89852000000000004567","expect_enabled":"89860000000000000001"}"#));
    }

    #[test]
    fn a_settling_list_shows_and_refuses_a_switch() {
        crate::lang::set_en(false);
        let list = r#"{"iccid":"89860000000000000001","profileName":"CU","profileState":"enabled"},{"iccid":"89852000000000004567","profileName":"Ubigi","profileState":"disabled"}"#;
        let (port, _seen, h) = canned(
            vec![
                format!("HTTP/1.0 200 OK\r\n\r\n{{\"ok\":true,\"data\":{{\"installed\":true,\"stale\":true,\"updating\":true,\"age_s\":4,\"profiles\":[{list}]}}}}"),
                format!("HTTP/1.0 200 OK\r\n\r\n{{\"ok\":true,\"data\":{{\"installed\":true,\"profiles\":[{list}]}}}}"),
            ],
            2,
        );
        let mut a = CoreApi::default();
        a.config(port);
        let mut e = Esim::default();
        assert!(e.load_list(&mut a, 0));
        assert_eq!(e.profiles().len(), 2, "the list still shows");
        assert_eq!(e.state(), "卡片还在稳定，列表稍后更新");
        assert!(!e.ready());
        assert_eq!(e.select(&mut a, 0, 1), ESIM_SEL_BUSY, "no switch on a settling list");
        assert!(e.load_list(&mut a, 0));
        assert!(e.ready() && e.state() == "就绪", "a fresh list clears it");
        h.join().unwrap();
    }

    #[test]
    fn the_cores_word_heads_the_outcome() {
        crate::lang::set_en(false);
        let j = |status: &str, reason: &str, say: &str| {
            Job::read(format!(r#"{{"id":7,"kind":"switch","status":"{status}","message":"lpac: x","reason":"{reason}","say_short":"{say}","say_short_en":"x"}}"#).as_bytes())
        };
        let mut e = Esim { my_job: 7, target_name: "B".into(), t0: mono_ms(), ..Default::default() };
        assert!(e.switch_outcome(&j("done", "", "已恢复")).unwrap().starts_with("已恢复 · 已切换到 B"));
        assert_eq!(e.switch_outcome(&j("done", "no_data", "可能要查 APN")).unwrap(), "可能要查 APN");
        assert_eq!(e.switch_outcome(&j("error", "card_busy", "自动恢复未成功")).unwrap(), "自动恢复未成功");
        assert_eq!(e.busy_iccid, e.target_iccid, "card busy still marks the row");
        assert_eq!(e.switch_outcome(&j("error", "", "")).unwrap(), "切换失败：lpac: x", "older core: our words");
        assert_eq!(e.switch_outcome(&j("error", "state_changed", "")).unwrap(), "配置已在别处换过，没有切换");
        assert_eq!(e.switch_outcome(&j("running", "", "安全重试中")), None);
    }

    fn table(rows: &str) -> cards_t {
        let snap = format!(r#"{{"cards":{{"source":"uim","slots":[{rows}]}}}}"#);
        crate::data::core_link::decode_snapshot(snap.as_bytes()).unwrap().cards.unwrap()
    }

    const LIST: &str = r#"[{"iccid":"89852000000000000011","profileName":"A","profileState":"enabled"},{"iccid":"89852000000000000022","profileName":"B","profileState":"disabled"}]"#;

    /// The single-slot unit (one row, or no table): asked as before, no `slot` or `eid` anywhere.
    #[test]
    fn single_slot_sends_no_eid() {
        crate::lang::set_en(false);
        let (port, seen, h) = canned(
            vec![
                format!("HTTP/1.0 200 OK\r\n\r\n{{\"ok\":true,\"data\":{{\"installed\":true,\"profiles\":{LIST}}}}}"),
                "HTTP/1.0 200 OK\r\n\r\n{\"ok\":true,\"data\":{\"job_id\":3}}".into(),
            ],
            2,
        );
        let mut a = CoreApi::default();
        a.config(port);
        let mut e = Esim::default();
        e.set_cards(Some(&table(r#"{"slot":1,"present":true,"role":"data","id":"eid","eid_tail":"1111"}"#)));
        assert!(e.cards().is_empty(), "one row: no per-card blocks");
        assert!(e.load_lists(&mut a, false));
        assert_eq!((e.select(&mut a, 0, 1), e.select(&mut a, 0, 1)), (ESIM_SEL_ARMED, ESIM_SEL_STARTED));
        h.join().unwrap();
        let seen = seen.lock().unwrap();
        assert!(seen[0].starts_with("GET /api/esim/profiles HTTP") || seen[0].contains("/api/esim/profiles HTTP"), "{}", seen[0]);
        assert!(seen[1].ends_with(r#"{"iccid":"89852000000000000022","expect_enabled":"89852000000000000011"}"#), "{}", seen[1]);
    }

    /// Two eUICCs: each list and switch names its card by slot; the one in use is told by its
    /// slot's role, the other card's switch is said on its own block only.
    #[test]
    fn two_euiccs_each_named_by_slot() {
        crate::lang::set_en(false);
        let ans = |slot: i32| format!("HTTP/1.0 200 OK\r\n\r\n{{\"ok\":true,\"data\":{{\"installed\":true,\"slot\":{slot},\"profiles\":{LIST}}}}}");
        let (port, seen, h) = canned(vec![ans(1), ans(2), "HTTP/1.0 200 OK\r\n\r\n{\"ok\":true,\"data\":{\"job_id\":9}}".into()], 3);
        let mut a = CoreApi::default();
        a.config(port);
        let mut e = Esim::default();
        e.set_cards(Some(&table(
            r#"{"slot":1,"present":true,"role":"data","id":"eid","eid_tail":"1111"},{"slot":2,"present":true,"role":"standby","id":"eid","eid_tail":"2222"}"#,
        )));
        assert!(e.load_lists(&mut a, false));
        let cards = e.cards();
        assert_eq!(cards.iter().map(|c| c.slot).collect::<Vec<_>>(), vec![1, 2]);
        assert!(cards.iter().all(|c| c.loaded == 1 && c.profiles.len() == 2 && c.state == "就绪"));
        assert_eq!(e.enabled_iccid(), "89852000000000000011", "the flat fields: the data slot's card");
        assert_eq!((e.select(&mut a, 1, 1), e.select(&mut a, 1, 1)), (ESIM_SEL_ARMED, ESIM_SEL_STARTED));
        let cards = e.cards();
        assert!(cards[1].profiles[1].going == 1 && cards[0].profiles.iter().all(|p| p.going == 0));
        assert_eq!(cards[0].state, "另一张卡正在切换");
        h.join().unwrap();
        let seen = seen.lock().unwrap();
        assert!(seen[0].contains("/api/esim/profiles?slot=1 "), "{}", seen[0]);
        assert!(seen[1].contains("/api/esim/profiles?slot=2 "), "{}", seen[1]);
        assert!(seen[2].ends_with(r#"{"iccid":"89852000000000000022","slot":2,"expect_enabled":"89852000000000000011"}"#), "{}", seen[2]);
    }

    /// A plain card and one eUICC: the eUICC is named by its slot too; 503 = still identifying,
    /// read again.
    #[test]
    fn plain_and_euicc_named_by_slot() {
        crate::lang::set_en(false);
        let got = format!("HTTP/1.0 200 OK\r\n\r\n{{\"ok\":true,\"data\":{{\"installed\":true,\"slot\":2,\"profiles\":{LIST}}}}}");
        let (port, seen, h) = canned(
            vec![
                "HTTP/1.0 503 X\r\n\r\n{\"ok\":false,\"error\":\"the card is still being identified\"}".into(),
                got,
                "HTTP/1.0 200 OK\r\n\r\n{\"ok\":true,\"data\":{\"job_id\":4}}".into(),
            ],
            3,
        );
        let mut a = CoreApi::default();
        a.config(port);
        let mut e = Esim::default();
        e.set_cards(Some(&table(
            r#"{"slot":1,"present":true,"role":"data","id":"plain","iccid_tail":"1234"},{"slot":2,"present":true,"role":"off","id":"eid","eid_tail":"2222"}"#,
        )));
        assert_eq!(e.cards().len(), 1, "the plain card has no eSIM block");
        assert!(e.load_lists(&mut a, true), "a new card is read");
        assert_eq!(e.cards()[0].state, "正在识别卡…");
        assert!(e.load_lists(&mut a, true), "identifying: read again");
        assert_eq!(e.enabled_iccid(), "89852000000000000011", "no eUICC in the data slot: the first");
        assert_eq!((e.select(&mut a, 0, 1), e.select(&mut a, 0, 1)), (ESIM_SEL_ARMED, ESIM_SEL_STARTED));
        h.join().unwrap();
        let seen = seen.lock().unwrap();
        assert!(seen[0].contains("/api/esim/profiles?slot=2 ") && seen[1].contains("/api/esim/profiles?slot=2 "), "{}", seen[1]);
        assert!(seen[2].ends_with(r#"{"iccid":"89852000000000000022","slot":2,"expect_enabled":"89852000000000000011"}"#), "{}", seen[2]);
    }

    /// A slot whose card the core says is no eSIM card (404) gets the plain wording; a standby
    /// switch's outcome says it takes effect later.
    #[test]
    fn not_an_esim_card_and_a_standby_switch() {
        crate::lang::set_en(false);
        let (port, _seen, h) = canned(vec!["HTTP/1.0 404 X\r\n\r\n{\"ok\":false,\"error\":\"the card in that slot is not an eSIM card\"}".into()], 1);
        let mut a = CoreApi::default();
        a.config(port);
        let mut e = Esim::default();
        e.set_cards(Some(&table(
            r#"{"slot":1,"present":true,"role":"data","id":"plain","iccid_tail":"1234"},{"slot":2,"present":true,"role":"off","id":"eid","eid_tail":"2222"}"#,
        )));
        assert!(e.load_lists(&mut a, true));
        assert!(e.cards()[0].state == "未读到 eSIM 卡" && e.cards()[0].profiles.is_empty());
        h.join().unwrap();
        let j = Job::read(br#"{"id":5,"kind":"switch","status":"done","reason":"inactive_slot"}"#);
        let mut e = Esim { my_job: 5, ..Default::default() };
        assert_eq!(e.own_outcome(&j).unwrap(), "卡上已切换，重启设备后生效");
    }
}
