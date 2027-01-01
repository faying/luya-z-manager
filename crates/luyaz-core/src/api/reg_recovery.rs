//! Registration recovery (`docs/designs/reg-recovery.md` §3): on a weak network (service, but
//! 3G/2G or a very poor LTE/NR signal for [`rr::WEAK_HOLD_S`]) try one network the rejects ledger
//! says is worth it with `AT+COPS=1,2,"<plmn>"[,7]`, then go back to automatic selection and
//! put the owner's mode preference back. The rules are `luyaz_policy::reg_recovery`; this is the
//! host side, in the shape of `roam_guard` (a [`Host`] with a fake device in the tests).
//!
//! What a manual `COPS=1` leaves behind (12-06 u60g): `net_select_mode` = `manual_select` and a
//! changed mode preference (`Only_LTE` with AcT 7, else `TCHGWL_5G`); `COPS=0` brings the
//! selection back after ~30 s but **not** the preference. So a round is always
//!
//! 1. the marker on disk (the owner's preference, the network, when) and the try in the budget,
//! 2. `COPS=1` (only [`rr::cops_manual`]'s string), wait for the registration ≤ 90 s, stay 2 min,
//! 3. [`Guard::finish`]: `COPS=0`, the preference written back and read back.
//!
//! Step 3 is the same code for every way out of 2 (registered, rejected, timeout, AT trouble,
//! a call, a person), and for a round a restart cut short: while the marker is there no new round
//! starts and every look runs step 3 again until the selection reads automatic and the preference
//! reads as the owner had it.
//!
//! Restricted or no service for [`rr::NONE_HOLD_S`] (12-06 owner, after twelve hours camped on a
//! network that had refused the card's data with #14 while another served it; "like a phone, keep
//! trying every network") goes round every network with [`rr::pick_restricted`]: the ones this
//! identity had service on (the ledger's `served`), the ones seen (the last operator search, other
//! identities' refusals, temporary refusals), then the ones that refused it, one per round, a round
//! per 15 minutes; each round goes back the same way. Not
//! when the outage is expected (no SIM, airplane, data off, roaming off) or the identity is only
//! partly read. The stock cutoff guard's margin still can't be read (§3); the owner accepted that
//! a try adds at most a few minutes to an outage that is already there, so
//! `Gate::cutoff_left_s` is given as "plenty" here too.
//!
//! A preference that can't be written back (the stock selection drops writes after modem
//! crashes) is the evidence the stock selection is stale: this boot makes no more rounds that
//! need it, a pinned notice says so, and the next boot puts the owner's value back once
//! ([`RESTORE`]).

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use luyaz_policy::reg_recovery::{self as rr, Gate, Hold, Service, Tried};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::reg_rejects::{self, LastTry};
use super::roam_guard::POLICY;
use super::{Compat, roam_guard};

/// A try in flight: what to put back. Written before `COPS=1`.
pub const TRIAL: &str = "/data/luyaz/core/reg-trial.json";
/// A preference that could not be put back: tried once more at the next boot.
pub const RESTORE: &str = "/data/luyaz/core/reg-restore.json";

const TICK_S: u64 = 30;
/// How fresh the finding producer's facts must be (as the roaming guard reads them).
const FACTS_MS: u64 = 90_000;
/// A weak reading: LTE/NR RSRP at or below this, or SINR at or below [`WEAK_SINR`].
pub const WEAK_RSRP: i64 = -115;
pub const WEAK_SINR: f64 = -5.0;
/// Registration after `COPS=1`.
const REGISTER_WAIT_S: u64 = 90;
const POLL_S: u64 = 3;
/// Stay on the new network this long before going back (does the data work there).
const STAY_S: u64 = 120;
/// `COPS=1`'s answer: a refusal comes at once, but an acceptance can take a while (Telcel
/// over Movistar answered OK after 23.8 s, 2026-12-07). One read stage of this is still under
/// the watchdog's 30 s, as the AT terminal's own 30 s limit is.
const COPS_WAIT: Duration = Duration::from_secs(25);
/// After `COPS=0`: the selection reads automatic again within this.
const AUTO_WAIT_S: u64 = 45;
/// After the preference write: it reads back within this.
const PREF_WAIT_S: u64 = 30;
/// After a manual COPS the stock side shows the changed selection and preference with a delay
/// (nwinfo copies them from the modem): a preference still reading as the owner's is watched
/// this long before nothing is taken to have changed.
const SETTLE_S: u64 = 30;
/// Writes of the preference that read back wrong before it is called failed.
const WRITE_TRIES: u32 = 2;
/// Looks in a row that could not switch back to automatic before the owner is told.
const TELL_AFTER: u32 = 6;

// ── the files ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    /// the owner's mode preference (`net_select`) before the try
    pub original: String,
    pub plmn: String,
    pub act: Option<u8>,
    pub boot: String,
    /// host unix seconds
    pub started: u64,
    /// preference writes that read back wrong so far
    #[serde(default)]
    pub writes: u32,
    /// how the try went, once known (what the record says when it is put back)
    #[serde(default)]
    pub result: String,
    /// `AT+COPS=0` answered OK after the try: until then it is sent whatever the selection reads
    /// (nwinfo may not show the manual selection yet)
    #[serde(default)]
    pub auto_sent: bool,
}

/// What the preference was and what the try left, for the next boot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Restore {
    pub want: String,
    pub left: String,
    pub boot: String,
}

#[derive(Clone)]
pub struct Files {
    pub config: PathBuf,
    pub rejects: PathBuf,
    pub trial: PathBuf,
    pub restore: PathBuf,
}

impl Files {
    pub fn of(c: &Compat) -> Files {
        Files {
            config: c.path(roam_guard::CONFIG),
            rejects: c.path(reg_rejects::FILE),
            trial: c.path(TRIAL),
            restore: c.path(RESTORE),
        }
    }

    /// `{"reg": bool}` in the roaming guard's file: no file or no field = on, a file that is
    /// there and can't be read = off.
    pub fn enabled(&self) -> bool {
        match std::fs::read(&self.config) {
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            Ok(b) => serde_json::from_slice::<Value>(&b)
                .ok()
                .map(|v| v["reg"].as_bool().unwrap_or(true))
                .unwrap_or(false),
        }
    }

    pub fn marker(&self) -> Option<Marker> {
        serde_json::from_slice(&std::fs::read(&self.trial).ok()?).ok()
    }

    fn save_marker(&self, m: &Marker) -> bool {
        serde_json::to_vec(m)
            .ok()
            .is_some_and(|b| super::ops::atomic_write(&self.trial, &b).is_ok())
    }

    fn clear_marker(&self) {
        let _ = std::fs::remove_file(&self.trial);
    }

    fn restore(&self) -> Option<Restore> {
        serde_json::from_slice(&std::fs::read(&self.restore).ok()?).ok()
    }

    fn save_restore(&self, r: &Restore) -> bool {
        serde_json::to_vec(r)
            .ok()
            .is_some_and(|b| super::ops::atomic_write(&self.restore, &b).is_ok())
    }

    fn clear_restore(&self) {
        let _ = std::fs::remove_file(&self.restore);
    }
}

// ── reading the signal ─────────────────────────────────────────────────────

/// How the serving cell reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// no service, restricted service, or nothing readable as a network
    None,
    Good,
    /// 3G/2G, or RSRP ≤ [`WEAK_RSRP`] / SINR ≤ [`WEAK_SINR`]
    Weak,
}

/// The signal block's fields as one reading. NSA reads on its LTE anchor, SA on NR; a value that
/// is not there (or out of range) never makes a network weak.
pub fn sample(
    net_type: &str,
    lte_rsrp: Option<i64>,
    lte_snr: Option<f64>,
    nr_rsrp: Option<i64>,
    nr_snr: Option<f64>,
) -> Sample {
    use crate::project::screen::{Rat, rat_of};
    let (rsrp, snr) = match rat_of(net_type) {
        Rat::None => return Sample::None,
        Rat::G2 | Rat::G3 => return Sample::Weak,
        Rat::Sa => (nr_rsrp, nr_snr),
        Rat::G4 | Rat::Nsa => (lte_rsrp, lte_snr),
    };
    let weak = rsrp.is_some_and(|r| (-150..0).contains(&r) && r <= WEAK_RSRP)
        || snr.is_some_and(|s| s.is_finite() && (-30.0..=60.0).contains(&s) && s <= WEAK_SINR);
    if weak { Sample::Weak } else { Sample::Good }
}

pub use rr::same_plmn;

// ── the device, as the recovery sees it ────────────────────────────────────

/// One look at the device.
#[derive(Clone, Debug, PartialEq)]
pub struct Obs {
    /// `ICCID|home network` (the ledger's key)
    pub identity: String,
    pub boot: String,
    /// None = not readable now
    pub sample: Option<Sample>,
    /// the serving `MCC` + `MNC`
    pub serving: Option<String>,
    /// the mode preference (`net_select`)
    pub pref: Option<String>,
    /// the selection is manual (`net_select_mode`)
    pub manual: Option<bool>,
    pub in_call: bool,
    pub esim_busy: bool,
    pub apn_busy: bool,
    pub searching: bool,
    /// no SIM, airplane, data off, roaming off while roaming (None = unreadable)
    pub expected_outage: Option<bool>,
}

/// A fresh read of the stock selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sel {
    pub pref: String,
    pub manual: bool,
}

/// What `AT+COPS=1,…` came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    Accepted,
    /// the modem said ERROR (what it said)
    Rejected(String),
    /// no OK, no ERROR in the time given: it may still be working
    Unanswered,
    /// not sent, or not known to have been (the port, a call, a stuck port)
    Failed(String),
}

pub trait Host {
    /// Held for as long as a round runs: the card watcher and the roaming guard keep off.
    type Hold: Send;
    fn hold(&self) -> Self::Hold;
    /// Wall seconds (the ledger's clock).
    fn unix(&self) -> u64;
    /// Seconds that only go forward.
    fn mono(&self) -> u64;
    fn observe(&self) -> impl Future<Output = Obs> + Send;
    /// The engine's count of writes a person made; None = unknown.
    fn user_writes(&self) -> Option<u64>;
    /// The networks the last finished operator search found this run (PLMNs).
    fn seen(&self) -> Vec<String>;
    fn select(&self) -> impl Future<Output = Option<Sel>> + Send;
    fn cops_manual(&self, cmd: &str) -> impl Future<Output = Sent> + Send;
    fn cops_auto(&self) -> impl Future<Output = Result<(), String>> + Send;
    /// The mode preference through the engine (`network.set_mode`).
    fn write_pref(&self, pref: &str) -> impl Future<Output = Result<(), String>> + Send;
    fn sleep(&self, secs: u64) -> impl Future<Output = ()> + Send;
    fn notice(&self, zh: String, en: String, sticky: bool);
    /// Take down the pinned notice of this module.
    fn clear_notice(&self);
}

// ── one look ───────────────────────────────────────────────────────────────

/// How a try ended (the record, the log, the tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Result_ {
    /// registered on it and stayed
    Registered,
    Rejected,
    Timeout,
    /// `COPS=1` not sent or not answered and no registration followed
    AtFailed,
    /// a call or a person stopped the wait
    Interrupted,
    /// registered, then lost it while staying
    Lost,
}

impl Result_ {
    fn word(self) -> &'static str {
        match self {
            Result_::Registered => "registered",
            Result_::Rejected => "rejected",
            Result_::Timeout => "timeout",
            Result_::AtFailed => "at_failed",
            Result_::Interrupted => "interrupted",
            Result_::Lost => "lost",
        }
    }
}

/// Where [`Guard::finish`] stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    /// automatic again and the owner's preference back
    Done,
    /// not yet: the next look goes on
    Retry,
    /// the preference can't be put back
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tick {
    /// the owner's switch is off
    Off,
    /// something to read is not readable now
    Unknown,
    /// no service or restricted service: never tried
    NoService,
    /// the network is fine, or not weak long enough yet
    Fine,
    Held(Hold),
    Refused(String),
    /// a try ran
    Tried(Result_, Pass),
    /// a try that was cut short (a restart, AT trouble, a call) is being put back
    PutBack(Pass),
    /// the owner's preference was put back at the next boot
    Reapplied,
}

pub struct Guard {
    files: Files,
    writes_seen: Option<u64>,
    /// `mono` of the latest person's write
    human: Option<u64>,
    /// since when the reading has been weak (`mono`)
    weak_since: Option<u64>,
    /// since when there has been no service or only restricted service (`mono`)
    none_since: Option<u64>,
    /// looks in a row that could not switch back to automatic
    stuck: u32,
    /// the pinned "still not back on automatic" notice is up (taken down when a pass is done)
    told: bool,
    reapplied: bool,
    /// a weak-signal try that registered and went back to automatic: watched for a fall-back
    settled: Option<Settled>,
}

/// After a weak-signal try registered on `plmn` and went back to automatic (§3 step 2).
#[derive(Clone, Debug)]
struct Settled {
    identity: String,
    plmn: String,
    boot: String,
    /// `mono` when it was back on automatic
    at: u64,
    /// `mono` since when it has been weak on another network
    weak_from: Option<u64>,
}

impl Guard {
    pub fn new(files: Files) -> Guard {
        Guard {
            files,
            writes_seen: None,
            human: None,
            weak_since: None,
            none_since: None,
            stuck: 0,
            told: false,
            reapplied: false,
            settled: None,
        }
    }

    fn watch_humans<H: Host>(&mut self, h: &H) -> bool {
        let n = h.user_writes();
        if n.is_some() && n != self.writes_seen {
            // the first count read is the baseline, not a write
            if self.writes_seen.is_some() {
                self.human = Some(h.mono());
            }
            self.writes_seen = n;
        }
        n.is_none()
            || self.human.is_some_and(|t| {
                h.mono().saturating_sub(t) < luyaz_policy::roam_guard::HUMAN_QUIET_S
            })
    }

    fn track(&mut self, sample: Option<Sample>, mono: u64) -> Service {
        match sample {
            Some(Sample::Weak) => {
                self.none_since = None;
                let since = *self.weak_since.get_or_insert(mono);
                if mono.saturating_sub(since) >= rr::WEAK_HOLD_S {
                    Service::Weak
                } else {
                    Service::Good
                }
            }
            Some(Sample::None) => {
                self.weak_since = None;
                self.none_since.get_or_insert(mono);
                Service::None
            }
            Some(Sample::Good) => {
                self.weak_since = None;
                self.none_since = None;
                Service::Good
            }
            // unreadable: neither count goes on, neither starts again
            None => Service::Good,
        }
    }

    /// The preference could not be put back earlier this boot.
    fn restore_failed(&self, boot: &str) -> bool {
        self.files.restore().is_some_and(|r| r.boot == boot)
    }

    pub async fn tick<H: Host>(&mut self, h: &H) -> Tick {
        let human = self.watch_humans(h);
        let obs = h.observe().await;
        let service = self.track(obs.sample, h.mono());
        if let Some(m) = self.files.marker() {
            let _hold = h.hold();
            return Tick::PutBack(self.finish(h, m).await);
        }
        if !self.files.enabled() {
            return Tick::Off;
        }
        self.watch_settled(h, &obs);
        if let Some(t) = self.reapply(h, &obs).await {
            return t;
        }
        let (Some(pref), Some(manual)) = (obs.pref.clone(), obs.manual) else {
            return Tick::Unknown;
        };
        if obs.sample.is_none() {
            return Tick::Unknown;
        }
        let known = !obs.identity.contains('?');
        if known
            && service != Service::None
            && let Some(plmn) = obs.serving.as_deref()
            && reg_rejects::read(&self.files.rejects).ledger.serve_is_news(
                &obs.identity,
                plmn,
                h.unix(),
            )
        {
            let now = h.unix();
            reg_rejects::update(&self.files.rejects, |s| {
                s.ledger.see_served(&obs.identity, plmn, now)
            });
        }
        if service == Service::None {
            let long = self
                .none_since
                .is_some_and(|t| h.mono().saturating_sub(t) >= rr::NONE_HOLD_S);
            if !long || !known || obs.expected_outage != Some(false) {
                return Tick::NoService;
            }
        }
        let saved = reg_rejects::read(&self.files.rejects);
        let gate = Gate {
            enabled: true,
            in_call: obs.in_call,
            esim_busy: obs.esim_busy,
            apn_busy: obs.apn_busy,
            searching: obs.searching,
            user_manual: manual,
            human_recent: human,
            // weak = registered: the stock guard counts only time without service (§3); restricted
            // service: the owner accepted the few minutes a try adds (module doc)
            cutoff_left_s: Some(u64::MAX),
            restore_ok: !self.restore_failed(&obs.boot),
            pref_auto: rr::pref_is_auto(&pref),
        };
        let picked = if service == Service::None {
            rr::pick_restricted(
                &saved.ledger,
                &saved.tried,
                &obs.identity,
                obs.serving.as_deref(),
                &h.seen(),
                &gate,
                h.unix(),
            )
        } else {
            rr::pick(
                &saved.ledger,
                &saved.tried,
                &obs.identity,
                &obs.boot,
                service,
                obs.serving.as_deref(),
                &gate,
                h.unix(),
            )
        };
        match picked {
            Err(Hold::ServiceOk) => Tick::Fine,
            Err(why) => Tick::Held(why),
            Ok((plmn, act)) => {
                let weak = service != Service::None;
                self.round(h, &obs, pref, plmn, act, weak).await
            }
        }
    }

    /// 「自动不稳」: after a weak-signal try registered and went back to automatic, the modem is
    /// weak again on another network for [`rr::WEAK_HOLD_S`], starting within
    /// [`rr::UNSTABLE_WINDOW_S`]. Weak-signal tries leave that network alone for the rest of this
    /// boot and the owner is told it can be picked by hand.
    fn watch_settled<H: Host>(&mut self, h: &H, obs: &Obs) {
        let Some(s) = self.settled.as_mut() else {
            return;
        };
        let now = h.mono();
        if obs.identity != s.identity || obs.boot != s.boot {
            self.settled = None;
            return;
        }
        let (Some(sample), Some(serving)) = (obs.sample, obs.serving.as_deref()) else {
            return;
        };
        if sample != Sample::Weak || same_plmn(serving, &s.plmn) {
            s.weak_from = None;
            if now.saturating_sub(s.at) > rr::UNSTABLE_WINDOW_S {
                self.settled = None;
            }
            return;
        }
        let from = *s.weak_from.get_or_insert(now);
        if from.saturating_sub(s.at) > rr::UNSTABLE_WINDOW_S {
            self.settled = None;
            return;
        }
        if now.saturating_sub(from) < rr::WEAK_HOLD_S {
            return;
        }
        let Some(s) = self.settled.take() else {
            return;
        };
        let at = h.unix();
        let new = reg_rejects::update(&self.files.rejects, |v| {
            v.ledger.mark_unstable(&s.identity, &s.plmn, &s.boot, at)
        });
        eprintln!(
            "reg: back on automatic {} fell back to a weak {serving}: automatic is unstable, not tried again this boot",
            s.plmn
        );
        if new == Some(true) {
            let plmn = &s.plmn;
            h.notice(
                format!(
                    "手动试 {plmn} 能注册上，但切回自动选网后又回到信号弱的 {serving}。这次开机不再自动试 {plmn}；想一直用它，请在「运营商选择」手动选。"
                ),
                format!(
                    "{plmn} registered when tried by hand, but automatic selection went back to the weak {serving}. It won't be tried again automatically until the next restart; to stay on it, pick it by hand under Operator selection."
                ),
                false,
            );
        }
    }

    async fn round<H: Host>(
        &mut self,
        h: &H,
        obs: &Obs,
        pref: String,
        plmn: String,
        act: Option<u8>,
        weak: bool,
    ) -> Tick {
        // the ledger's spelling may have lost an MNC's leading zero; the modem gets its own
        let Some(cmd) = rr::cops_manual(&rr::cops_form(&plmn, &h.seen()), act) else {
            return Tick::Refused("not a network code".into());
        };
        let _hold = h.hold();
        self.settled = None;
        let now = h.unix();
        let marker = Marker {
            original: pref,
            plmn: plmn.clone(),
            act,
            boot: obs.boot.clone(),
            started: now,
            writes: 0,
            result: String::new(),
            auto_sent: false,
        };
        // on disk before the modem is touched: a restart can't leave the selection manual
        // without the next look knowing what to put back
        if !self.files.save_marker(&marker) {
            return Tick::Refused("cannot save the marker on the device".into());
        }
        let who = obs.identity.clone();
        let counted = reg_rejects::update(&self.files.rejects, |s| {
            s.tried.retain(|t| now.saturating_sub(t.at) < 24 * 3600);
            s.tried.push(Tried {
                identity: who.clone(),
                plmn: plmn.clone(),
                at: now,
            });
            s.last_try = Some(LastTry {
                plmn: plmn.clone(),
                at: now,
                result: "running".into(),
                restored: false,
            });
        });
        if counted.is_none() {
            self.files.clear_marker();
            return Tick::Refused("cannot save the budget on the device".into());
        }
        let writes0 = h.user_writes();
        let result = match h.cops_manual(&cmd).await {
            Sent::Rejected(why) => {
                eprintln!("reg: COPS to {plmn} refused: {why}");
                Result_::Rejected
            }
            Sent::Failed(why) => {
                eprintln!("reg: COPS to {plmn} not sent: {why}");
                Result_::AtFailed
            }
            Sent::Accepted | Sent::Unanswered => self.stay(h, &plmn, writes0).await,
        };
        let mut marker = marker;
        marker.result = result.word().into();
        self.files.save_marker(&marker);
        let pass = self.finish(h, marker).await;
        if result == Result_::Registered && pass == Pass::Done {
            if weak {
                self.settled = Some(Settled {
                    identity: obs.identity.clone(),
                    plmn: plmn.clone(),
                    boot: obs.boot.clone(),
                    at: h.mono(),
                    weak_from: None,
                });
            }
            h.notice(
                format!("手动试了 {plmn}，已注册上，现在切回自动选网"),
                format!("Tried {plmn} by hand and it registered; back to automatic"),
                false,
            );
        }
        Tick::Tried(result, pass)
    }

    /// Wait for the registration on `plmn`, then stay [`STAY_S`].
    async fn stay<H: Host>(&mut self, h: &H, plmn: &str, writes0: Option<u64>) -> Result_ {
        let stop = |o: &Obs| o.in_call || h.user_writes() != writes0;
        let on = |o: &Obs| {
            o.serving.as_deref().is_some_and(|s| same_plmn(plmn, s))
                && o.sample.is_some_and(|s| s != Sample::None)
        };
        let t0 = h.mono();
        loop {
            let o = h.observe().await;
            if stop(&o) {
                return Result_::Interrupted;
            }
            if on(&o) {
                break;
            }
            if h.mono().saturating_sub(t0) >= REGISTER_WAIT_S {
                return Result_::Timeout;
            }
            h.sleep(POLL_S).await;
        }
        let t1 = h.mono();
        while h.mono().saturating_sub(t1) < STAY_S {
            h.sleep(10).await;
            let o = h.observe().await;
            if stop(&o) {
                return Result_::Interrupted;
            }
            if !on(&o) {
                return Result_::Lost;
            }
        }
        Result_::Registered
    }

    /// One pass at going back: automatic selection, then the owner's preference.
    pub async fn finish<H: Host>(&mut self, h: &H, mut m: Marker) -> Pass {
        let Some(sel) = h.select().await else {
            return self.retry(h, "cannot read the selection");
        };
        if sel.manual || !m.auto_sent {
            if let Err(e) = h.cops_auto().await {
                return self.retry(h, &e);
            }
            m.auto_sent = true;
            self.files.save_marker(&m);
            let t0 = h.mono();
            loop {
                match h.select().await {
                    Some(s) if !s.manual => break,
                    _ if h.mono().saturating_sub(t0) >= AUTO_WAIT_S => {
                        return self.retry(h, "still manual after COPS=0");
                    }
                    _ => h.sleep(POLL_S).await,
                }
            }
        }
        let Some(mut sel) = h.select().await else {
            return self.retry(h, "cannot read the selection");
        };
        // the change a manual COPS makes may not be shown yet: watched a while; a manual
        // selection that shows up late (the stock side catching up) is waited out too
        if sel.pref == m.original && m.writes == 0 {
            let t0 = h.mono();
            loop {
                let spent = h.mono().saturating_sub(t0);
                let changed = sel.pref != m.original && !sel.manual;
                if changed || (spent >= SETTLE_S && !sel.manual) {
                    break;
                }
                if spent >= SETTLE_S + AUTO_WAIT_S {
                    return self.retry(h, "manual again after COPS=0");
                }
                h.sleep(POLL_S).await;
                sel = match h.select().await {
                    Some(s) => s,
                    None => return self.retry(h, "cannot read the selection"),
                };
            }
        }
        // what a round can leave: `COPS=1` with AcT 7 narrows to `Only_LTE`; without it, and a
        // `COPS=0` the modem gets while already automatic (12-09 u60g: a refused or unsent
        // `COPS=1` leaves it automatic, and this pass sends `COPS=0` anyway), widen to
        // `TCHGWL_5G`. Anything else is a person's setting, left alone.
        let left = sel.pref == "TCHGWL_5G" || (m.act == Some(7) && sel.pref == "Only_LTE");
        if sel.pref != m.original && left {
            let wrote = h.write_pref(&m.original).await;
            let t0 = h.mono();
            let back = loop {
                match h.select().await {
                    Some(s) if s.pref == m.original => break true,
                    _ if wrote.is_err() || h.mono().saturating_sub(t0) >= PREF_WAIT_S => {
                        break false;
                    }
                    _ => h.sleep(POLL_S).await,
                }
            };
            if !back {
                m.writes += 1;
                eprintln!(
                    "reg: preference {} did not read back (write {}: {wrote:?})",
                    m.original, m.writes
                );
                if m.writes < WRITE_TRIES {
                    self.files.save_marker(&m);
                    return Pass::Retry;
                }
                let now = h.unix();
                self.files.save_restore(&Restore {
                    want: m.original.clone(),
                    left: sel.pref.clone(),
                    boot: m.boot.clone(),
                });
                self.files.clear_marker();
                self.mark(&m, now, false);
                h.notice(
                    format!(
                        "制式偏好被改成 {}，原厂选网失灵，没能改回 {}。重启后会再试一次",
                        sel.pref, m.original
                    ),
                    format!(
                        "The mode preference is {} and could not be set back to {}: the stock selection is not taking writes. It is tried again after a restart",
                        sel.pref, m.original
                    ),
                    true,
                );
                return Pass::Failed;
            }
        }
        self.files.clear_marker();
        self.stuck = 0;
        if std::mem::take(&mut self.told) {
            h.clear_notice();
        }
        self.mark(&m, h.unix(), true);
        Pass::Done
    }

    fn retry<H: Host>(&mut self, h: &H, why: &str) -> Pass {
        self.stuck += 1;
        eprintln!("reg: still putting back ({why}), look {}", self.stuck);
        if self.stuck == TELL_AFTER {
            self.told = true;
            h.notice(
                "手动试注册后还没能切回自动选网，会继续试".into(),
                "Still not back on automatic network selection after a manual try; trying again"
                    .into(),
                true,
            );
        }
        Pass::Retry
    }

    /// The record: how the try ended and whether it is put back.
    fn mark(&self, m: &Marker, _now: u64, restored: bool) {
        let (plmn, at) = (m.plmn.clone(), m.started);
        let result = if m.result.is_empty() {
            "interrupted".to_string()
        } else {
            m.result.clone()
        };
        let _ = reg_rejects::update(&self.files.rejects, |s| {
            s.last_try = Some(LastTry {
                plmn,
                at,
                result,
                restored,
            });
        });
    }

    /// The first look of a boot after a preference couldn't be put back: once more, if nobody
    /// has changed it since.
    async fn reapply<H: Host>(&mut self, h: &H, obs: &Obs) -> Option<Tick> {
        if self.reapplied {
            return None;
        }
        let r = self.files.restore()?;
        if r.boot == obs.boot {
            return None;
        }
        if obs.in_call || obs.esim_busy || obs.apn_busy || obs.searching {
            return None;
        }
        // unreadable: the next look tries again (this boot's one write is not spent)
        let sel = h.select().await?;
        self.reapplied = true;
        if sel.pref == r.left && !sel.manual {
            let wrote = h.write_pref(&r.want).await;
            let t0 = h.mono();
            let back = loop {
                match h.select().await {
                    Some(s) if s.pref == r.want => break true,
                    _ if wrote.is_err() || h.mono().saturating_sub(t0) >= PREF_WAIT_S => {
                        break false;
                    }
                    _ => h.sleep(POLL_S).await,
                }
            };
            if !back {
                // not taken again: the file stays for the next boot
                return Some(Tick::Unknown);
            }
        }
        self.files.clear_restore();
        h.clear_notice();
        Some(Tick::Reapplied)
    }
}

// ── the real device ────────────────────────────────────────────────────────

struct Real {
    c: Compat,
}

struct Busy {
    net: Arc<super::netinfo::NetCache>,
    _finding: super::finding::Held,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.net.reg_round.store(false, Ordering::SeqCst);
    }
}

fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

impl Real {
    fn signal(&self) -> Option<Value> {
        self.c
            .src
            .hub
            .as_ref()
            .and_then(|h| h.view("signal"))
            .filter(|v| !v.stale)
            .map(|v| v.data)
    }
}

impl Host for Real {
    type Hold = Busy;

    fn hold(&self) -> Busy {
        self.c.net.reg_round.store(true, Ordering::SeqCst);
        Busy {
            net: self.c.net.clone(),
            _finding: self.c.group.findings.hold(),
        }
    }

    fn unix(&self) -> u64 {
        luyaz_netwatch::now_unix()
    }

    fn mono(&self) -> u64 {
        crate::evlog::boottime_ms() / 1000
    }

    async fn observe(&self) -> Obs {
        let id = roam_guard::net_id(&self.c).await;
        let sig = self.signal();
        let (sample_, serving, pref, manual) = match &sig {
            None => (None, None, None, None),
            Some(b) => {
                let ty = text(&b["type"]);
                let serving = match (int(&b["mcc"]), int(&b["mnc"])) {
                    (Some(mcc), Some(mnc)) if mcc > 0 => Some(format!("{mcc:03}{mnc:02}")),
                    _ => None,
                };
                (
                    Some(sample(
                        ty,
                        int(&b["lte_rsrp"]),
                        float(&b["lte_snr"]),
                        int(&b["nr_rsrp"]),
                        float(&b["nr_snr"]),
                    )),
                    serving,
                    Some(text(&b["net_select"]).to_string()).filter(|s| !s.is_empty()),
                    b["net_select_mode"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(|s| s == "manual_select"),
                )
            }
        };
        let searching = self
            .c
            .net
            .ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .kind
            != luyaz_api::netinfo::OpKind::Idle;
        Obs {
            identity: reg_rejects::identity(&id.iccid, &id.hplmn),
            boot: super::propose::boot_id().to_string(),
            sample: sample_,
            serving,
            pref,
            manual,
            in_call: crate::at::in_call(),
            esim_busy: self.c.esim.busy() || crate::ops::engine::esim_switching(),
            apn_busy: self.c.net.apn_switching.load(Ordering::SeqCst)
                || self.c.net.apn_trial.load(Ordering::SeqCst)
                || self.c.net.roam_round.load(Ordering::SeqCst)
                || self.c.net.stall_round.load(Ordering::SeqCst),
            searching,
            expected_outage: self
                .c
                .group
                .producer
                .facts(crate::evlog::boottime_ms(), FACTS_MS)
                .and_then(|f| f.expected_outage),
        }
    }

    fn user_writes(&self) -> Option<u64> {
        crate::ops::engine::device_user_writes()
    }

    fn seen(&self) -> Vec<String> {
        let o = self.c.net.ops.lock().unwrap_or_else(|e| e.into_inner());
        if o.scan.state != "done" {
            return Vec::new();
        }
        o.scan
            .operators
            .iter()
            .filter_map(|v| v["plmn"].as_str())
            .map(|p| p.chars().filter(char::is_ascii_digit).collect())
            .collect()
    }

    async fn select(&self) -> Option<Sel> {
        let v = self
            .c
            .ubus_res("zte_nwinfo_api", "nwinfo_get_netinfo", json!({}))
            .await
            .ok()?;
        let pref = text(&v["net_select"]).to_string();
        let manual = match text(&v["net_select_mode"]) {
            "manual_select" => true,
            "auto_select" => false,
            _ => return None,
        };
        (!pref.is_empty()).then_some(Sel { pref, manual })
    }

    async fn cops_manual(&self, cmd: &str) -> Sent {
        let t = self
            .c
            .admin
            .at
            .clone()
            .unwrap_or_else(crate::at::Target::from_env);
        match crate::at::raw(t, cmd, COPS_WAIT).await {
            Err(e) => Sent::Failed(e),
            Ok(a) if a.text.contains("ERROR") => Sent::Rejected(a.text.trim().to_string()),
            Ok(a) if a.text.contains("OK") => Sent::Accepted,
            Ok(_) => Sent::Unanswered,
        }
    }

    async fn cops_auto(&self) -> Result<(), String> {
        // the same port and lock as the manual command
        let t = self
            .c
            .admin
            .at
            .clone()
            .unwrap_or_else(crate::at::Target::from_env);
        crate::at::send_with(crate::at::Cmd::CopsAuto, t.lock, t.port)
            .await
            .map(|_| ())
    }

    async fn write_pref(&self, pref: &str) -> Result<(), String> {
        let w = self.c.writer(POLICY.source.as_str());
        w.send("network.set_mode", &json!({"mode": pref}))
            .await
            .into_result()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    async fn sleep(&self, secs: u64) {
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }

    fn notice(&self, zh: String, en: String, sticky: bool) {
        let now = luyaz_netwatch::now_unix();
        // `guard: false`: the roaming guard clears its own pinned notices, not this one
        super::ops::pick_store(&self.c, |o| {
            o.insert(
                "notice".into(),
                json!({"at": now, "text": zh, "text_en": en, "sticky": sticky, "reg": true}),
            );
            true
        });
    }

    fn clear_notice(&self) {
        super::ops::pick_store(&self.c, |o| {
            if o.get("notice").is_some_and(|n| n["reg"] == true) {
                o.insert("notice".into(), Value::Null);
                return true;
            }
            false
        });
    }
}

/// PUT /api/netinfo/reg-recovery `{"on": bool}`: the owner's switch (`reg` in the roaming
/// guard's file). Off stops new tries; a try already running is still put back.
pub async fn put(
    axum::extract::State(c): axum::extract::State<Compat>,
    req: axum::extract::Request,
) -> axum::response::Response {
    if let Some(r) = roam_guard::owners_only(&req) {
        return r;
    }
    let Some(on) = roam_guard::body(req).await["on"].as_bool() else {
        return super::reply(400, json!({"ok": false, "error": "need on"}));
    };
    let f = Files::of(&c);
    match roam_guard::set_switch(&f.config, "reg", on) {
        Ok(()) => super::reply(200, json!({"ok": true, "data": {"on": f.enabled()}})),
        Err(e) => {
            eprintln!("reg: {}: {e}", roam_guard::CONFIG);
            super::reply(
                500,
                json!({"ok": false, "error": "没存下来", "error_en": "Not saved"}),
            )
        }
    }
}

/// One look at the device, for the manual-selection watch (C1).
pub(super) async fn observe_of(c: &Compat) -> Obs {
    Real { c: c.clone() }.observe().await
}

/// The task (the core starts it with the roaming guard).
pub async fn run(c: Compat) {
    if !c.writes {
        return;
    }
    let real = Real { c };
    let mut guard = Guard::new(Files::of(&real.c));
    let mut last = None;
    loop {
        real.c.clock.sleep(TICK_S).await;
        let tick = guard.tick(&real).await;
        if last.as_ref() != Some(&tick) {
            if !matches!(
                tick,
                Tick::Off | Tick::Fine | Tick::NoService | Tick::Unknown
            ) {
                eprintln!("reg: {tick:?}");
            }
            last = Some(tick);
        }
    }
}

#[cfg(test)]
#[path = "tests_reg_recovery.rs"]
mod tests;
