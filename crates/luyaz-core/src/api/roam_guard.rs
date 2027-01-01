//! The roaming data guard (`docs/designs/roam-data-guard.md` §C): one card across borders
//! stays online. The rules are `luyaz_policy::roam_guard`; this is the host side.
//!
//! One look every 30 s. When the current card's "registered but no internet" finding is open
//! and nothing forbids it, one round at a time, per card × network and within its budget:
//! 1. data session or address gone: redial (`data.reconnect`);
//! 2. still broken, or an address whose bound HTTPS check fails: try up to four APNs
//!    (`apn.trial`), keep the first that reaches the internet and remember it for this card on
//!    this network; if none does, put the APN settings back as they were.
//!
//! Both are loop actions: each write goes through [`Loop::execute`] with a policy approval
//! (`check_execution` under the engine lock, the Gate, the strict write lock). The trial's
//! original settings are saved before its first write ([`TRIAL`]); a round cut short (a
//! restart, a panic) is put back by the next look. A manual APN the owner made is never
//! replaced.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::State;
use axum::response::Response;
use luyaz_api::clock::BootTime;
use luyaz_api::execution::https::{self, Sample, Verdict as HttpsVerdict};
use luyaz_api::execution::{Approval, ApprovedBy};
use luyaz_api::finding::KIND_NO_INTERNET;
use luyaz_api::netinfo as ni;
use luyaz_policy::apn_pick::{self as ap, NetId, NetPick, Store};
use luyaz_policy::roam_guard::{
    self as rg, ApnState, Block, Budget, Candidate, Conditions, First, From, Health, Over, Stamp,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::execute::{Exec, Loop};
use super::propose::{self, Pending, RADIO_EXEC_S, RADIO_PROPOSE_S, fresh_mode_read, now_for};
use super::{Compat, approve, reply, watch};
use crate::ops::UbusDevice;
use crate::ops::engine::{Engine, Request, Submit};
use crate::ops::txn::{Source, Who};

/// (the engine's `Request` is the other one)
type HttpRequest = axum::extract::Request;

/// `{"auto": bool}`: the owner's switch. No file = on.
pub const CONFIG: &str = "/data/luyaz/core/roam-guard.json";
/// The budget and the last time a person acted.
pub const STATE: &str = "/data/luyaz/core/roam-guard-state.json";
/// A trial in flight: what to put back.
pub const TRIAL: &str = "/data/luyaz/core/roam-trial.json";

const TICK_S: u64 = 30;
/// The bound HTTPS check on a network whose data interface has an address, at most this often.
const CHECK_EVERY_S: u64 = 300;
/// Proposals made for one APN switch while the bindings keep moving.
const SWITCH_TRIES: u32 = 4;
/// After a redial or an APN switch: this long for an address.
const ADDRESS_WAIT: Duration = Duration::from_secs(90);
const ADDRESS_POLL: Duration = Duration::from_secs(3);
/// The finding check's facts are trusted this long (it runs every 30 s).
const FACTS_MS: u64 = 90_000;
const AT_WAIT: Duration = Duration::from_secs(3);

// ── the files ──────────────────────────────────────────────────────────────

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    budget: Budget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    human: Option<Stamp>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub original: ApnState,
    /// manual profiles this round switched to
    #[serde(default)]
    pub touched: Vec<String>,
    /// manual profiles this round added (removed afterwards unless kept)
    #[serde(default)]
    pub added: Vec<String>,
}

#[derive(Clone)]
pub struct Files {
    pub config: PathBuf,
    pub state: PathBuf,
    pub trial: PathBuf,
}

impl Files {
    pub fn of(c: &Compat) -> Files {
        Files {
            config: c.path(CONFIG),
            state: c.path(STATE),
            trial: c.path(TRIAL),
        }
    }

    /// On unless saved off; a file that is there and can't be read is off.
    pub fn enabled(&self) -> bool {
        match std::fs::read(&self.config) {
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            Ok(b) => serde_json::from_slice::<Value>(&b)
                .ok()
                .and_then(|v| v["auto"].as_bool())
                .unwrap_or(false),
        }
    }

    /// Sets `auto`; the file's other fields (the registration recovery's `reg`) are kept.
    pub fn set_enabled(&self, on: bool) -> std::io::Result<()> {
        set_switch(&self.config, "auto", on)
    }

    fn read_state(&self) -> Saved {
        match std::fs::read(&self.state) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
            Err(_) => Saved::default(),
        }
    }

    /// When a person last wrote a network setting, as the guard saved it.
    pub(super) fn human(&self) -> Option<Stamp> {
        self.read_state().human
    }

    fn save_state(&self, s: &Saved) -> bool {
        serde_json::to_vec(s)
            .ok()
            .is_some_and(|b| super::ops::atomic_write(&self.state, &b).is_ok())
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
}

// ── the device, as the guard sees it ───────────────────────────────────────

/// How a step through the loop ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// nothing was written
    Refused(String),
    /// it ran; the data path afterwards
    Done(Health),
}

pub trait Host {
    /// Held while a round runs: the finding is left as it is and the card watcher keeps off.
    type Hold: Send;
    fn hold(&self) -> Self::Hold;
    fn stamp(&self) -> Stamp;
    /// Everything in [`Conditions`] but `enabled` and `human_recent` (the guard's own), and the
    /// card × network now.
    fn observe(&self) -> impl Future<Output = (Conditions, NetId)> + Send;
    /// The engine's count of writes a person made; None = unknown.
    fn user_writes(&self) -> Option<u64>;
    fn address(&self) -> impl Future<Output = Option<bool>> + Send;
    /// The bound HTTPS check ([`https::online`]): passed, can't get online, or can't tell.
    fn check(&self) -> impl Future<Output = Option<bool>> + Send;
    fn redial_ready(&self) -> bool;
    fn redial(&self) -> impl Future<Output = Step> + Send;
    fn apn_state(&self) -> impl Future<Output = Option<ApnState>> + Send;
    fn store(&self) -> Store;
    /// Every APN there is to try, in order, and the one dialled now (APN, user name).
    fn sources(
        &self,
        id: &NetId,
        store: &Store,
    ) -> impl Future<Output = (Vec<Candidate>, Option<(String, String)>)> + Send;
    /// The manual profile for a candidate, and whether it was added now.
    fn prepare(&self, c: &Candidate)
    -> impl Future<Output = Result<(String, bool), String>> + Send;
    /// `apn.trial` onto this manual profile.
    fn switch(&self, manual_id: &str) -> impl Future<Output = Step> + Send;
    /// Write the settings back; false = could not now.
    fn put_back(&self, original: &ApnState) -> impl Future<Output = bool> + Send;
    fn remove(&self, manual_id: &str) -> impl Future<Output = ()> + Send;
    fn remember(&self, key: &str, pick: NetPick);
    /// The internet is back: close the finding.
    fn recovered(&self);
    fn notice(&self, zh: String, en: String, sticky: bool);
    /// Take down a pinned notice of the guard's, when no finding is open any more.
    fn clear_notice(&self);
}

// ── one look ───────────────────────────────────────────────────────────────

/// What a look did (the log, and the tests).
#[derive(Clone, Debug, PartialEq)]
pub enum Tick {
    /// settings from a cut-short round still to be put back
    Restoring,
    Blocked(Block),
    Over(Over),
    /// nothing to do (no key, no step yet, the check passed or can't tell)
    Idle,
    /// a step was refused before it wrote anything
    Refused(String),
    /// the redial brought it back
    Redialled,
    /// after the redial nothing can tell: left there
    Unclear,
    /// the owner's own manual APN: told, not touched
    OwnApn,
    NoCandidates,
    /// this APN works now
    Switched(String),
    /// none of `n` worked; the settings are back
    GaveUp(usize),
    /// stopped mid-round
    Aborted(Block),
}

pub struct Guard {
    files: Files,
    writes_seen: u64,
    human: Option<Stamp>,
    /// the last bound check: network and when
    checked: Option<(String, Stamp)>,
}

impl Guard {
    pub fn new(files: Files) -> Guard {
        let human = files.read_state().human;
        Guard {
            files,
            writes_seen: 0,
            human,
            checked: None,
        }
    }

    /// A person wrote within the quiet time (an unknown count counts as written).
    fn human_recent<H: Host>(&mut self, h: &H) -> bool {
        let Some(n) = h.user_writes() else {
            return true;
        };
        let now = h.stamp();
        if n != self.writes_seen {
            self.writes_seen = n;
            self.human = Some(now.clone());
            let mut s = self.files.read_state();
            s.human = self.human.clone();
            self.files.save_state(&s);
        }
        self.human
            .as_ref()
            .is_some_and(|t| t.age(&now) < rg::HUMAN_QUIET_S)
    }

    async fn conditions<H: Host>(&mut self, h: &H) -> (Conditions, NetId) {
        let (mut c, id) = h.observe().await;
        c.enabled = self.files.enabled();
        c.human_recent = self.human_recent(h);
        (c, id)
    }

    /// What stops a running round now; another card or network counts (a part that reads
    /// empty for a moment, as the bearer drops, does not).
    async fn stop<H: Host>(&mut self, h: &H, id: &NetId) -> Option<Block> {
        let (c, now) = self.conditions(h).await;
        let other = |is: &str, was: &str| !is.is_empty() && is != was;
        let moved = other(&now.iccid, &id.iccid)
            || other(&now.mcc, &id.mcc)
            || (!now.hplmn.is_empty() && !ap::same_home_network(&now.hplmn, &id.hplmn));
        rg::abort(&c).or_else(|| moved.then_some(Block::ChangePending))
    }

    fn budget(&self, f: impl FnOnce(&mut Budget)) -> bool {
        let mut s = self.files.read_state();
        f(&mut s.budget);
        self.files.save_state(&s)
    }

    pub async fn tick<H: Host>(&mut self, h: &H) -> Tick {
        // always count a person's writes, also while there is nothing to do
        self.human_recent(h);
        if self.files.marker().is_some() {
            let _hold = h.hold();
            self.put_back(h, true, None).await;
            if self.files.marker().is_some() {
                return Tick::Restoring;
            }
        }
        let (c, id) = self.conditions(h).await;
        if !c.finding_open {
            h.clear_notice();
        }
        if let Some(b) = rg::blocked(&c) {
            return Tick::Blocked(b);
        }
        let Some(key) = id.key() else {
            return Tick::Idle;
        };
        let now = h.stamp();
        if let Err(o) = self.files.read_state().budget.check(&key, &now) {
            return Tick::Over(o);
        }
        let address = h.address().await;
        let redial = match rg::first(address, h.redial_ready()) {
            First::Wait => return Tick::Idle,
            First::Redial => true,
            First::Check => {
                if self
                    .checked
                    .as_ref()
                    .is_some_and(|(k, t)| *k == key && t.age(&now) < CHECK_EVERY_S)
                {
                    return Tick::Idle;
                }
                self.checked = Some((key.clone(), now.clone()));
                if rg::health(address, h.check().await) != Health::Broken {
                    return Tick::Idle;
                }
                false
            }
        };
        self.round(h, &id, &key, redial).await
    }

    async fn round<H: Host>(&mut self, h: &H, id: &NetId, key: &str, redial: bool) -> Tick {
        let _hold = h.hold();
        let started = h.stamp();
        // on disk before anything is done: a restart can't start over
        if !self.budget(|b| b.start(key, &started)) {
            return Tick::Refused("cannot save the budget on the device".into());
        }
        if redial {
            match h.redial().await {
                Step::Refused(why) => {
                    self.budget(|b| b.refund(key));
                    return Tick::Refused(why);
                }
                Step::Done(Health::Works) => {
                    self.budget(|b| b.clear(key));
                    remember_dialled(h, key, started.unix).await;
                    h.recovered();
                    h.notice(
                        "过境后已自动重拨".into(),
                        "Redialled automatically; the internet is back".into(),
                        false,
                    );
                    return Tick::Redialled;
                }
                Step::Done(Health::Unknown) => return Tick::Unclear,
                Step::Done(Health::Broken) => {}
            }
        }
        if let Some(b) = self.stop(h, id).await {
            return Tick::Aborted(b);
        }
        // nothing written in this round yet: it doesn't count
        let nothing = |g: &Guard| {
            if !redial {
                g.budget(|b| b.refund(key));
            }
        };
        let store = h.store();
        let Some(original) = h.apn_state().await else {
            nothing(self);
            return Tick::Refused("cannot read the APN settings".into());
        };
        let own = original.manual
            && !original
                .selected
                .as_deref()
                .is_some_and(|s| ap::is_ours(&store, s));
        if own {
            h.notice(
                "这里连不上网。你自己设的 APN 没有自动改".into(),
                "No internet here. Your own manual APN was left as it is".into(),
                false,
            );
            return Tick::OwnApn;
        }
        let (all, current) = h.sources(id, &store).await;
        let list = rg::candidates(all, current.as_ref().map(|(a, u)| (a.as_str(), u.as_str())));
        let mut marker = Marker {
            original: original.clone(),
            ..Marker::default()
        };
        let mut tried = 0;
        let mut stopped = None;
        let mut won: Option<(Candidate, String)> = None;
        for cand in &list {
            if let Some(b) = self.stop(h, id).await {
                stopped = Some(b);
                break;
            }
            let (manual, added) = match h.prepare(cand).await {
                Ok(x) => x,
                Err(e) => {
                    eprintln!("roam: APN {}: {e}", cand.apn);
                    continue;
                }
            };
            if added {
                marker.added.push(manual.clone());
            }
            let dialled = original.manual && original.selected.as_deref() == Some(&manual);
            if !dialled {
                marker.touched.push(manual.clone());
            }
            // the settings to go back to are on disk before the first switch
            if !self.files.save_marker(&marker) {
                marker.touched.pop();
                eprintln!("roam: cannot save the trial; not switching");
                break;
            }
            if dialled {
                continue;
            }
            match h.switch(&manual).await {
                Step::Refused(why) => {
                    eprintln!("roam: APN {} not switched: {why}", cand.apn);
                    marker.touched.pop();
                    self.files.save_marker(&marker);
                }
                Step::Done(health) => {
                    tried += 1;
                    // a result only counts if nobody moved things while it ran: a person
                    // here, or (unseen by the count) the stock web page
                    if let Some(b) = self.stop(h, id).await {
                        stopped = Some(b);
                        break;
                    }
                    let now = h.apn_state().await;
                    let ours = now
                        .as_ref()
                        .map(|s| s.manual && s.selected.as_deref() == Some(manual.as_str()));
                    if ours == Some(false) {
                        stopped = Some(Block::ApnBusy);
                        break;
                    }
                    if health == Health::Works && ours == Some(true) {
                        won = Some((cand.clone(), manual));
                        break;
                    }
                }
            }
        }
        if let Some((cand, manual)) = won {
            h.remember(
                key,
                NetPick {
                    manual_id: manual.clone(),
                    apn: cand.apn.clone(),
                    at: started.unix,
                },
            );
            self.budget(|b| b.clear(key));
            for added in marker.added.iter().filter(|a| **a != manual) {
                h.remove(added).await;
            }
            self.files.clear_marker();
            h.recovered();
            let (tail, mcc) = (ap::tail4(&id.iccid), &id.mcc);
            h.notice(
                format!("已改用 APN {}（卡…{tail} 在 {mcc} 记住了）", cand.apn),
                format!(
                    "Switched to APN {} (remembered for SIM …{tail} in {mcc})",
                    cand.apn
                ),
                false,
            );
            return Tick::Switched(cand.apn);
        }
        if stopped.is_none() {
            stopped = self.stop(h, id).await;
        }
        let switched = !marker.touched.is_empty();
        if self.files.marker().is_some() {
            self.put_back(h, stopped.is_some(), Some(marker)).await;
        }
        if !switched {
            nothing(self);
        }
        if let Some(b) = stopped {
            return Tick::Aborted(b);
        }
        let (zh, en) = if redial {
            ("已重拨、", "redialled and ")
        } else {
            ("", "")
        };
        if list.is_empty() {
            h.notice(
                format!("这里的网络连不上：{}没有别的 APN 可试", zh),
                format!("Can't get online here: {en}there is no other APN to try"),
                true,
            );
            return Tick::NoCandidates;
        }
        if !switched {
            return Tick::Refused("no APN could be switched to".into());
        }
        h.notice(
            format!("这里的网络连不上：{zh}已试 {tried} 个 APN"),
            format!("Can't get online here: {en}tried {tried} APNs"),
            true,
        );
        Tick::GaveUp(tried)
    }

    /// Put the saved settings back (see [`rg::restore`]); the marker goes once that is done.
    /// `marker`: the round's own, newer than the file's when the last save failed.
    async fn put_back<H: Host>(&mut self, h: &H, others: bool, marker: Option<Marker>) {
        let Some(m) = marker.or_else(|| self.files.marker()) else {
            return;
        };
        let Some(now) = h.apn_state().await else {
            return;
        };
        if rg::restore(&now, &m.original, &m.touched, others) && !h.put_back(&m.original).await {
            eprintln!("roam: could not put the APN settings back; trying again");
            return;
        }
        for added in &m.added {
            h.remove(added).await;
        }
        self.files.clear_marker();
    }
}

/// After a redial that worked: when the APN dialled is one of ours, it is proven here too.
async fn remember_dialled<H: Host>(h: &H, key: &str, at: u64) {
    let Some(ApnState {
        manual: true,
        selected: Some(id),
    }) = h.apn_state().await
    else {
        return;
    };
    let store = h.store();
    let apn = store
        .by_net
        .values()
        .map(|p| (&p.manual_id, &p.apn))
        .chain(store.picks.values().map(|p| (&p.manual_id, &p.apn)))
        .find(|(m, _)| **m == id)
        .map(|(_, apn)| apn.clone());
    if let Some(apn) = apn {
        h.remember(
            key,
            NetPick {
                manual_id: id,
                apn,
                at,
            },
        );
    }
}

// ── the store's side ───────────────────────────────────────────────────────

/// The card × network now: the ICCID, the IMSI's home network and the registered country.
pub(super) async fn net_id(c: &Compat) -> NetId {
    let iccid = super::ops::current_iccid(c).await;
    let block = |name: &str| {
        c.src
            .hub
            .as_ref()
            .and_then(|h| h.view(name))
            .filter(|v| !v.stale)
            .map(|v| v.data)
    };
    let mcc = match block("signal") {
        Some(b) => b["serving_mcc"].as_i64(),
        None => c
            .ubus_res("zte_nwinfo_api", "nwinfo_get_netinfo", json!({}))
            .await
            .ok()
            .and_then(|v| match &v["rmcc"] {
                Value::String(s) => s.trim().parse().ok(),
                v => v.as_i64(),
            }),
    };
    NetId {
        iccid,
        hplmn: home_network(c, block("sim")).await,
        mcc: ap::mcc_text(mcc),
    }
}

/// [`ap::hplmn`] of the data card's IMSI. The card's MNC (its length) is read once per IMSI
/// and kept only when it agrees with it; until then the six-digit fallback.
async fn home_network(c: &Compat, sim: Option<Value>) -> String {
    use crate::project::snapshot::{card_field, data_on_slot2};
    let seen = sim.and_then(|s| s["imsi"].as_str().map(str::to_string));
    let cached = c
        .net
        .home_net
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if seen.as_deref() == Some(cached.0.as_str()) && !cached.1.is_empty() {
        return cached.1;
    }
    let Ok(raw) = c
        .ubus_res("zwrt_zte_mdm.api", "get_sim_info", json!({}))
        .await
    else {
        return String::new();
    };
    let slot2 = data_on_slot2(&raw);
    let field = |k: &str| card_field(&raw, slot2, k);
    let (imsi, mcc, mnc) = (field("sim_imsi"), field("mdm_mcc"), field("mdm_mnc"));
    let home = ap::hplmn(&imsi, &mcc, &mnc);
    if !mnc.is_empty() && home == format!("{}{}", mcc.trim(), mnc.trim()) {
        *c.net.home_net.lock().unwrap_or_else(|e| e.into_inner()) = (imsi, home.clone());
        return home;
    }
    // the MNC reads wrong for a moment: what it gave for this IMSI before
    if cached.0 == imsi && !cached.1.is_empty() {
        return cached.1;
    }
    home
}

fn edit_by_net(c: &Compat, f: impl FnOnce(&mut serde_json::Map<String, Value>) -> bool) {
    super::ops::pick_store(c, |o| {
        let m = o.entry("by_net").or_insert_with(|| json!({}));
        if !m.is_object() {
            *m = json!({});
        }
        m.as_object_mut().is_some_and(f)
    });
}

fn remember_net(c: &Compat, key: &str, p: &NetPick) {
    let v = json!({"manual_id": p.manual_id, "apn": p.apn, "at": p.at});
    edit_by_net(c, |m| {
        m.insert(key.to_string(), v);
        true
    });
}

pub(super) fn forget_net(c: &Compat, key: &str) {
    edit_by_net(c, |m| m.remove(key).is_some());
}

pub(super) fn guard_notice(c: &Compat, zh: String, en: String, sticky: bool) {
    let now = luyaz_netwatch::now_unix();
    super::ops::pick_store(c, |o| {
        o.insert(
            "notice".into(),
            json!({"at": now, "text": zh, "text_en": en, "sticky": sticky, "guard": true}),
        );
        true
    });
}

fn clear_guard_notice(c: &Compat) {
    super::ops::pick_store(c, |o| {
        if o.get("notice")
            .is_some_and(|n| n["guard"] == true && n["sticky"] == true)
        {
            o.insert("notice".into(), Value::Null);
            return true;
        }
        false
    });
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

fn rows(v: &Value) -> &[Value] {
    v["apnListArray"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn row<'a>(v: &'a Value, id: &str) -> Option<&'a Value> {
    rows(v).iter().find(|p| p["profileId"] == id)
}

/// [`Host::sources`] from the vendor's replies: remembered (this network, the same home
/// network's latest, the card's pick), the network's default bearer, the firmware's list.
pub fn gather(
    store: &Store,
    id: &NetId,
    bearer: Option<String>,
    auto: &Value,
    manual: &Value,
) -> Vec<Candidate> {
    let mut out = Vec::new();
    let exact = id
        .key()
        .and_then(|k| store.by_net.get(&k).map(|p| p.pick()));
    let kept = exact
        .into_iter()
        .chain(ap::same_home(store, id).into_iter().map(|p| p.pick()))
        .chain(store.picks.get(&id.iccid).cloned());
    for p in kept {
        let there = row(manual, &p.manual_id).filter(|r| s(r, "wanapn") == p.apn);
        out.push(Candidate {
            username: there.map(|r| s(r, "username")).unwrap_or_default(),
            manual_id: there.map(|_| p.manual_id.clone()),
            apn: p.apn,
            from: From::Remembered,
            auto_id: None,
        });
    }
    if let Some(apn) = bearer {
        out.push(Candidate {
            apn,
            username: String::new(),
            from: From::Network,
            manual_id: None,
            auto_id: None,
        });
    }
    for r in rows(auto) {
        out.push(Candidate {
            apn: s(r, "wanapn"),
            username: s(r, "username"),
            from: From::Vendor,
            manual_id: None,
            auto_id: Some(s(r, "profileId")).filter(|i| !i.is_empty()),
        });
    }
    out
}

// ── the API ────────────────────────────────────────────────────────────────

/// The APN block's `roam` part: the switch, and what is remembered for this card (the ICCID
/// itself never goes out). `current` = the memory used on the network we are on now.
pub(super) async fn view(c: &Compat, iccid: &str) -> Value {
    let store = watch::read_store(c);
    let prefix = format!("{iccid}|");
    let mine = || {
        store
            .by_net
            .iter()
            .filter(|(k, _)| !iccid.is_empty() && k.starts_with(&prefix))
    };
    // the network is only read when there is something to match it against
    let here = match mine().next() {
        Some(_) => Some(net_id(c).await),
        None => None,
    };
    let current = here.as_ref().and_then(|id| {
        ap::lookup(&store, id)
            .filter(|(_, f)| *f != ap::Found::Card)
            .map(|(p, _)| p.manual_id)
    });
    let remembered: Vec<Value> = mine()
        .map(|(k, p)| {
            let n = NetId::parse(k);
            json!({
                "hplmn": n.hplmn, "mcc": n.mcc, "apn": p.apn, "at": p.at,
                "here": here.as_ref().is_some_and(|h| h.text() == *k),
            })
        })
        .collect();
    json!({
        "auto": Files::of(c).enabled(),
        "remembered": remembered,
        "remembered_id": current,
    })
}

/// The file holds two switches (this guard's `auto`, the registration recovery's `reg`), each
/// written by its own request: one write at a time, the other switch kept.
static CONFIG_IO: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn set_switch(config: &std::path::Path, key: &str, on: bool) -> std::io::Result<()> {
    let _g = CONFIG_IO.lock().unwrap_or_else(|e| e.into_inner());
    let mut v = std::fs::read(config)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    v[key] = json!(on);
    super::ops::atomic_write(config, v.to_string().as_bytes())
}

pub(crate) fn owners_only(req: &HttpRequest) -> Option<Response> {
    (super::charge::source(req) == "mcp").then(|| {
        reply(
            403,
            json!({"ok": false, "error": "only the owner sets this"}),
        )
    })
}

pub(crate) async fn body(req: HttpRequest) -> Value {
    axum::body::to_bytes(req.into_body(), 4096)
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

/// PUT /api/netinfo/roam-guard `{"auto": bool}`: the owner's switch.
pub async fn put(State(c): State<Compat>, req: HttpRequest) -> Response {
    if let Some(r) = owners_only(&req) {
        return r;
    }
    let Some(on) = body(req).await["auto"].as_bool() else {
        return reply(400, json!({"ok": false, "error": "need auto"}));
    };
    match Files::of(&c).set_enabled(on) {
        Ok(()) => {
            c.net.apn_changed();
            reply(200, json!({"ok": true, "data": {"auto": on}}))
        }
        Err(e) => {
            eprintln!("roam: {CONFIG}: {e}");
            reply(
                500,
                json!({"ok": false, "error": "没存下来", "error_en": "Not saved"}),
            )
        }
    }
}

/// POST /api/netinfo/roam-guard/forget `{"hplmn", "mcc"}`: one memory of the card in use.
pub async fn forget(State(c): State<Compat>, req: HttpRequest) -> Response {
    if let Some(r) = owners_only(&req) {
        return r;
    }
    let v = body(req).await;
    let (Some(hplmn), Some(mcc)) = (v["hplmn"].as_str(), v["mcc"].as_str()) else {
        return reply(400, json!({"ok": false, "error": "need hplmn and mcc"}));
    };
    let id = NetId {
        iccid: super::ops::current_iccid(&c).await,
        hplmn: hplmn.into(),
        mcc: mcc.into(),
    };
    let Some(key) = id.key() else {
        return reply(
            409,
            json!({"ok": false, "error": "读不到 SIM 卡号", "error_en": "Can't read the SIM number"}),
        );
    };
    if !watch::read_store(&c).by_net.contains_key(&key) {
        return reply(
            404,
            json!({"ok": false, "error": "没有这一条", "error_en": "Nothing remembered there"}),
        );
    }
    forget_net(&c, &key);
    c.net.apn_changed();
    reply(200, json!({"ok": true}))
}

// ── the device ─────────────────────────────────────────────────────────────

/// The guard's writes. Never `Guard`: that source may supersede a verifying transaction on the
/// same item (D15), and this one must get `busy` instead, whoever's it is.
pub(crate) const POLICY: Who = Who {
    source: Source::Auto,
    approved_by: Source::Auto,
};

struct Real {
    c: Compat,
    engine: Engine<UbusDevice>,
    hub: Arc<crate::block::Hub>,
    lp: &'static Loop,
}

impl Real {
    fn facts(&self) -> Option<propose::Facts> {
        self.c
            .group
            .producer
            .facts(crate::evlog::boottime_ms(), FACTS_MS)
    }

    async fn bound_check(&self) -> Option<(Vec<Sample>, HttpsVerdict)> {
        tokio::task::spawn_blocking(|| crate::o2::check(crate::ops::reconnect::IFACE))
            .await
            .ok()
            .flatten()
    }

    /// One loop action approved by the policy: through [`Loop::execute`], to its end, then the
    /// data path (an address within [`ADDRESS_WAIT`], one bound check), recorded.
    async fn run(&self, p: Pending, params: Value) -> Step {
        let h = self.hub.clone();
        let _ = tokio::task::spawn_blocking(move || fresh_mode_read(&h)).await;
        let (then, device_id) = self
            .hub
            .firmware()
            .loop_epochs(BootTime::read().as_ref(), RADIO_EXEC_S);
        let Some(req) = approve::request_with(&p, POLICY, params) else {
            return Step::Refused("no such action".into());
        };
        let a = Approval {
            by: ApprovedBy::Policy,
            via: "roam_guard".into(),
            ..approve::approval(&p, &device_id, POLICY)
        };
        let findings = self.c.group.findings.clone();
        let (h, pend) = (self.hub.clone(), p.clone());
        let current = move |_held: bool| now_for(&h, &findings, &pend);
        let started = tokio::time::Instant::now();
        let exec = self
            .lp
            .execute(
                &self.engine,
                &p.proposal,
                &a,
                req,
                luyaz_netwatch::now_unix(),
                current,
            )
            .await;
        let op = match exec {
            Exec::Started(op) => op,
            other => return Step::Refused(format!("{other:?}")),
        };
        self.c.net.apn_changed();
        let end = approve::wait_end(&self.engine, &op, approve::FOLLOW_MAX).await;
        let mut address = self.address().await;
        while address != Some(true) && started.elapsed() < ADDRESS_WAIT {
            tokio::time::sleep(ADDRESS_POLL).await;
            address = self.address().await;
        }
        let checked = self.bound_check().await;
        let online = checked.as_ref().and_then(|(s, v)| https::online(s, v.app));
        let health = rg::health(address, online);
        let hub = self.hub.clone();
        let recheck = tokio::task::spawn_blocking(move || {
            let (samples, v) = checked?;
            fresh_mode_read(&hub);
            let (now, _) = hub
                .firmware()
                .loop_epochs(BootTime::read().as_ref(), RADIO_EXEC_S);
            Some(approve::redial_recheck(&samples, &v, &then, &now))
        })
        .await
        .ok()
        .flatten();
        let record = self
            .lp
            .end(&op, luyaz_netwatch::now_unix(), end, recheck.as_ref());
        eprintln!("roam: {op} ended {end:?}, data {health:?}: {record:?}");
        self.c.net.apn_changed();
        Step::Done(health)
    }

    async fn manual_list(&self) -> Result<Value, String> {
        self.c
            .ubus_res("zwrt_apn_object", "get_manu_apn_list", json!({}))
            .await
    }

    async fn auto_list(&self) -> Result<Value, String> {
        let args = super::ops::auto_apn_args(&self.c).await;
        self.c
            .ubus_res("zwrt_apn_object", "get_auto_apn_list", args)
            .await
    }

    /// One `apn.trial` proposal bound to what is read now, run.
    async fn switch_once(&self, manual_id: &str) -> Step {
        let Some(iccid) = self.facts().map(|f| f.iccid) else {
            return Step::Refused("no current finding check".into());
        };
        let Some(finding) = self.c.group.findings.identity(KIND_NO_INTERNET, &iccid) else {
            return Step::Refused("the finding is closed".into());
        };
        let h = self.hub.clone();
        let _ = tokio::task::spawn_blocking(move || fresh_mode_read(&h)).await;
        let (epochs, _) = self
            .hub
            .firmware()
            .loop_epochs(BootTime::read().as_ref(), RADIO_PROPOSE_S);
        let Some(user_writes) = crate::ops::engine::device_user_writes() else {
            return Step::Refused("no user-write count".into());
        };
        let params = json!({"profile_id": manual_id});
        let binding = propose::Binding {
            finding_epoch: &finding.epoch,
            finding_revision: finding.revision,
            iccid: &iccid,
            epochs,
            boot_id: propose::boot_id(),
            boot_ms: Some(crate::evlog::boottime_ms()).filter(|&t| t > 0),
            user_writes,
        };
        let Some(proposal) = propose::build_for("apn.trial", &params, "apn".into(), &binding)
        else {
            return Step::Refused("a binding is unknown".into());
        };
        self.run(
            Pending {
                proposal,
                user_writes,
            },
            params,
        )
        .await
    }

    /// An APN write as the engine's transaction (no auto rollback: a loop write).
    async fn restore_txn(&self, value: Value) -> bool {
        let params = json!({"restore": value});
        let Some(spec) = crate::ops::spec::find_any("apn.trial") else {
            return false;
        };
        let Ok(target) = spec.target(&params) else {
            return false;
        };
        let req = Request {
            spec,
            target,
            params,
            source: POLICY.source,
            approved_by: POLICY.approved_by,
            op_id: None,
            undo: false,
            rollback: None,
            expect_iccid: None,
            receipt: false,
        };
        match self
            .engine
            .submit_from_loop(req, Box::new(|_| Ok(())))
            .await
        {
            Submit::Applied { result, op } => {
                if let Some(id) = op["op_id"].as_str() {
                    approve::wait_end(&self.engine, id, approve::FOLLOW_MAX).await;
                }
                result.is_ok()
            }
            // already so, or an ordinary write
            Submit::Plain | Submit::Existing(_) => true,
            Submit::Busy(_) | Submit::Refused(_) | Submit::NoCapture(_) => false,
        }
    }
}

/// A refusal because something read for the proposal moved before the engine's check.
fn moved(why: &str) -> bool {
    [
        "conn_changed",
        "conn_unknown",
        "radio_changed",
        "radio_unknown",
        "finding_changed",
        "a binding is unknown",
    ]
    .iter()
    .any(|m| why.contains(m))
}

/// See [`Host::hold`].
struct Busy {
    net: Arc<super::netinfo::NetCache>,
    _finding: super::finding::Held,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.net.roam_round.store(false, Ordering::SeqCst);
    }
}

impl Host for Real {
    type Hold = Busy;

    fn hold(&self) -> Busy {
        self.c.net.roam_round.store(true, Ordering::SeqCst);
        Busy {
            net: self.c.net.clone(),
            _finding: self.c.group.findings.hold(),
        }
    }

    fn stamp(&self) -> Stamp {
        Stamp {
            unix: luyaz_netwatch::now_unix(),
            boot_id: propose::boot_id().into(),
            boot_ms: crate::evlog::boottime_ms(),
        }
    }

    async fn observe(&self) -> (Conditions, NetId) {
        // no finding open at all: nothing to read the device for
        if self.c.group.findings.view().is_null() {
            let idle = Conditions {
                enabled: false,
                finding_open: false,
                expected_outage: None,
                registered: None,
                sim_stable: true,
                change_pending: false,
                esim_busy: false,
                searching: false,
                apn_busy: false,
                human_recent: false,
            };
            return (idle, NetId::default());
        }
        let id = net_id(&self.c).await;
        // the finding is keyed by the ICCID as the sim block has it
        let facts = self
            .facts()
            .filter(|f| crate::cards::iccid_eq(&f.iccid, &id.iccid));
        let finding_open = facts.as_ref().is_some_and(|f| {
            self.c
                .group
                .findings
                .identity(KIND_NO_INTERNET, &f.iccid)
                .is_some()
        });
        let phase = crate::sim_identity::global()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .phase();
        use crate::sim_identity::Phase;
        let searching = self
            .c
            .net
            .ops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .kind
            != ni::OpKind::Idle;
        let c = Conditions {
            enabled: false,
            finding_open,
            expected_outage: facts.as_ref().and_then(|f| f.expected_outage),
            registered: facts.as_ref().and_then(|f| f.registered),
            sim_stable: matches!(phase, Phase::Online | Phase::Reloaded | Phase::Stalled)
                && !id.iccid.is_empty(),
            // a registration-recovery try (`super::reg_recovery`) moves the network by itself
            change_pending: ap::pending(&watch::read_store(&self.c), &id)
                || self.c.net.reg_round.load(Ordering::SeqCst)
                || self.c.net.stall_round.load(Ordering::SeqCst),
            esim_busy: self.c.esim.busy() || crate::ops::engine::esim_switching(),
            searching,
            apn_busy: self.c.net.apn_switching.load(Ordering::SeqCst)
                || self.c.net.apn_trial.load(Ordering::SeqCst),
            human_recent: true,
        };
        (c, id)
    }

    fn user_writes(&self) -> Option<u64> {
        crate::ops::engine::device_user_writes()
    }

    async fn address(&self) -> Option<bool> {
        tokio::task::spawn_blocking(propose::rmnet_up)
            .await
            .ok()
            .flatten()
    }

    async fn check(&self) -> Option<bool> {
        self.bound_check()
            .await
            .and_then(|(s, v)| https::online(&s, v.app))
    }

    fn redial_ready(&self) -> bool {
        self.c
            .group
            .producer
            .current(Some(crate::evlog::boottime_ms()))
            .is_some_and(|p| p.proposal.action_id == "data.reconnect")
    }

    async fn redial(&self) -> Step {
        let producer = &self.c.group.producer;
        let Some(p) = producer
            .current(Some(crate::evlog::boottime_ms()))
            .filter(|p| p.proposal.action_id == "data.reconnect")
        else {
            return Step::Refused("the proposal is gone".into());
        };
        // ours now: no button left to approve while it runs
        producer.clear();
        self.run(p, json!({})).await
    }

    async fn apn_state(&self) -> Option<ApnState> {
        watch::apn_state(&self.c)
            .await
            .map(|(manual, selected)| ApnState { manual, selected })
    }

    fn store(&self) -> Store {
        watch::read_store(&self.c)
    }

    async fn sources(
        &self,
        id: &NetId,
        store: &Store,
    ) -> (Vec<Candidate>, Option<(String, String)>) {
        let auto = self.auto_list().await.unwrap_or(Value::Null);
        let manual = self.manual_list().await.unwrap_or(Value::Null);
        // the default bearer's APN, if the modem has one up
        let target = self
            .c
            .admin
            .at
            .clone()
            .unwrap_or_else(crate::at::Target::from_env);
        let bearer = crate::at::raw(target, "AT+CGCONTRDP=1", AT_WAIT)
            .await
            .ok()
            .and_then(|a| rg::bearer_apn(&a.text, 1));
        // the one dialled now
        let mode = self
            .c
            .ubus_res("zwrt_apn_object", "get_apn_mode", json!({}))
            .await
            .unwrap_or(Value::Null);
        let at_cid = self
            .c
            .ubus_res("zwrt_apn_object", "get_apn_at_cid", json!({"cid": 1}))
            .await
            .unwrap_or(Value::Null);
        let manual_mode = ni::truthy(&mode["apn_mode"]);
        let current = if manual_mode {
            rows(&manual).iter().find(|p| ni::truthy(&p["isEnable"]))
        } else {
            Some(ni::dialled_on_card(true, &at_cid, &auto, &manual))
        };
        let current = current
            .map(|p| (s(p, "wanapn"), s(p, "username")))
            .filter(|(a, _)| !a.is_empty());
        (gather(store, id, bearer, &auto, &manual), current)
    }

    async fn prepare(&self, cand: &Candidate) -> Result<(String, bool), String> {
        if let Some(id) = &cand.manual_id {
            return Ok((id.clone(), false));
        }
        let named = |v: &Value| {
            rows(v)
                .iter()
                .find(|p| {
                    s(p, "wanapn").eq_ignore_ascii_case(&cand.apn)
                        && s(p, "username") == cand.username
                })
                .cloned()
        };
        let before = self.manual_list().await?;
        let had = |id: &str| row(&before, id).is_some();
        let w = self.c.writer(POLICY.source.as_str());
        let auto_id = match &cand.auto_id {
            Some(a) => Some(a.clone()),
            None => {
                if let Some(id) = named(&before).and_then(|p| ni::profile_id(&p)) {
                    return Ok((id, false));
                }
                named(&self.auto_list().await?).and_then(|p| ni::profile_id(&p))
            }
        };
        if let Some(auto_id) = auto_id {
            let (id, _) = super::ops::manual_for_candidate(&self.c, &w, &auto_id).await?;
            let added = !had(&id);
            return Ok((id, added));
        }
        // only the name is known (the network's, or an old pick): IPv4v6, no authentication
        let profile = json!({
            "profilename": format!("roam {}", cand.apn), "wanapn": cand.apn,
            "pdpType": 3, "roamingPdpType": 3, "pppAuthMode": 0,
            "username": "", "password": ""
        });
        w.send("apn.add", &ni::apn_params(&profile, false)?)
            .await
            .into_result()?;
        let after = self.manual_list().await?;
        let id = rows(&after)
            .iter()
            .filter_map(|p| ni::profile_id(p).map(|id| (id, p)))
            .find(|(id, p)| !had(id) && s(p, "wanapn").eq_ignore_ascii_case(&cand.apn))
            .map(|(id, _)| id)
            .ok_or("added the APN but can't find it")?;
        Ok((id, true))
    }

    async fn switch(&self, manual_id: &str) -> Step {
        // a candidate that failed leaves the data interface changing for a while: a binding
        // that moved between the proposal and the engine's check (nothing written) is made anew
        let mut step = self.switch_once(manual_id).await;
        for _ in 1..SWITCH_TRIES {
            match &step {
                Step::Refused(why) if moved(why) => {}
                _ => break,
            }
            tokio::time::sleep(ADDRESS_POLL).await;
            step = self.switch_once(manual_id).await;
        }
        step
    }

    async fn put_back(&self, original: &ApnState) -> bool {
        match (original.manual, &original.selected) {
            (true, Some(id)) => self.restore_txn(json!({"mode": 1, "manual": id})).await,
            (true, None) => self.restore_txn(json!({"mode": 1})).await,
            (false, selected) => {
                if !self.restore_txn(json!({"mode": 0})).await {
                    return false;
                }
                // the manual list's selection as it was (does nothing to the connection)
                if let Some(id) = selected {
                    let w = self.c.writer(POLICY.source.as_str());
                    let _ = w.send("apn.enable", &json!({"profile_id": id})).await;
                }
                self.c.net.apn_changed();
                true
            }
        }
    }

    async fn remove(&self, manual_id: &str) {
        // u60d refuses to delete the profile in use
        let w = self.c.writer(POLICY.source.as_str());
        if let Err(e) = w
            .send("apn.delete", &json!({"profile_id": manual_id}))
            .await
            .into_result()
        {
            eprintln!("roam: added profile {manual_id} stays: {e}");
        }
        self.c.net.apn_changed();
    }

    fn remember(&self, key: &str, pick: NetPick) {
        remember_net(&self.c, key, &pick);
    }

    fn recovered(&self) {
        let Some(iccid) = self.facts().map(|f| f.iccid) else {
            return;
        };
        if let Some(id) = self.c.group.findings.identity(KIND_NO_INTERNET, &iccid) {
            self.c.group.findings.resolve(
                KIND_NO_INTERNET,
                &iccid,
                &id.epoch,
                &self.c.group.watch,
                luyaz_netwatch::now_unix(),
            );
        }
    }

    fn notice(&self, zh: String, en: String, sticky: bool) {
        guard_notice(&self.c, zh, en, sticky);
    }

    fn clear_notice(&self) {
        // null = no finding open at all
        if self.c.group.findings.view().is_null() {
            clear_guard_notice(&self.c);
        }
    }
}

/// The guard's task (the core starts it once, after the engine).
pub async fn run(c: Compat, engine: Engine<UbusDevice>, hub: Arc<crate::block::Hub>) {
    if !c.writes {
        return;
    }
    let real = Real {
        c,
        engine,
        hub,
        lp: approve::device_loop(),
    };
    let mut guard = Guard::new(Files::of(&real.c));
    let mut last = None;
    loop {
        real.c.clock.sleep(TICK_S).await;
        let tick = guard.tick(&real).await;
        if last.as_ref() != Some(&tick) {
            if !matches!(tick, Tick::Idle | Tick::Blocked(Block::NoFinding)) {
                eprintln!("roam: {tick:?}");
            }
            last = Some(tick);
        }
    }
}

#[cfg(test)]
#[path = "tests_roam_guard.rs"]
mod tests;
