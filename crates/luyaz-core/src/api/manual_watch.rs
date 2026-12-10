//! A manual network that does not serve is not kept (`docs/designs/reg-recovery.md` §3c, C1).
//!
//! 12-05 Mexico: a manual selection (`nwinfo_manual_register`, the scan row's AcT) left the mode
//! preference on `Only_LTE`; when that LTE went, the modem could not fall back to 3G and sat
//! without service for 15 hours. 12-09 u60g measured it: the stock call turns `net_select` into
//! `Only_LTE` and `net_select_mode` into `manual_select`; writing the preference while manual
//! kicks the selection back to automatic; `COPS=0` alone does not bring the preference back.
//! So:
//!
//! 1. before a manual register: the owner's preference goes in [`FILE`] (only when the selection
//!    is automatic and there is no file yet: a second manual pick keeps the first original);
//! 2. every way back to automatic ends in [`restore`]: wait for nwinfo to follow (it lags), write
//!    the original back as `network.set_mode`, read it back, twice at most, else tell the owner;
//! 3. while the manual selection is kept, [`watch`] looks every [`TICK_S`]: no service or only
//!    restricted service for [`NONE_S`] in a row (the count restarts after a call, an eSIM job,
//!    an APN trial, a roaming-guard round, a search) → back to automatic, then step 2.
//!
//! The file is its own (`{"orig","at","plmn"}`): the guard marker's text format is matched token
//! by token, so an older core reading a newer marker after a rollback would not understand it.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::reg_recovery::{Obs, Sample, Sel};
use super::roam_guard::POLICY;
use super::{Compat, ops};
use luyaz_api::netinfo as ni;

/// The preference before the manual selection.
pub const FILE: &str = "/data/luyaz/core/manual-pref.json";

const TICK_S: u64 = 30;
/// No service this long (call and busy time excluded) ends the manual selection.
pub const NONE_S: u64 = 600;
/// nwinfo follows the modem with a delay (12-06): looked at this often …
const POLL_S: u64 = 5;
/// … a preference still reading as the original is believed after this long …
const SETTLE_S: u64 = 30;
/// … and the wait for automatic + the changed preference ends here.
const WAIT_S: u64 = 60;
/// After a write: it reads back within this.
const READ_BACK_S: u64 = 30;
const WRITE_TRIES: u32 = 2;
/// Looks in a row that read automatic before it is believed (the stock side lags a manual pick).
const AUTO_LOOKS: u32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub orig: String,
    pub at: u64,
    #[serde(default)]
    pub plmn: String,
}

fn load(p: &Path) -> Option<Saved> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

fn save(p: &Path, s: &Saved) {
    if let Ok(b) = serde_json::to_vec(s) {
        let _ = ops::atomic_write(p, &b);
    }
}

pub trait Host {
    /// Seconds that only go forward.
    fn mono(&self) -> u64;
    fn unix(&self) -> u64;
    fn observe(&self) -> impl Future<Output = Obs> + Send;
    /// A fresh read of the stock selection.
    fn select(&self) -> impl Future<Output = Option<Sel>> + Send;
    /// Back to automatic (`revert_until_auto`, data call included). False = the modem is busy
    /// with something else (nothing was done).
    fn revert(&self) -> impl Future<Output = bool> + Send;
    /// `network.set_mode`, outside any session.
    fn write_pref(&self, pref: &str) -> impl Future<Output = Result<(), String>> + Send;
    fn sleep(&self, secs: u64) -> impl Future<Output = ()> + Send;
    fn notice(&self, zh: String, en: String, sticky: bool);
}

/// Before a manual register: remember the owner's preference. Not read = nothing written (the
/// register goes on); already manual or a file there = the first original stays.
pub async fn record<H: Host>(h: &H, file: &Path, plmn: &str) {
    if let Some(mut s) = load(file) {
        // A file left from an earlier manual pick (put back failed, or still manual after a
        // minute). Automatic now with a value the register cannot have left: the owner set it
        // since, and that is the one to come back to.
        if let Some(sel) = h.select().await
            && !sel.manual
            && sel.pref != s.orig
            && !left_by_register(&sel.pref)
        {
            s.orig = sel.pref;
            s.at = h.unix();
        }
        s.plmn = plmn.to_string();
        save(file, &s);
        return;
    }
    match h.select().await {
        Some(sel) if !sel.manual => save(
            file,
            &Saved {
                orig: sel.pref,
                at: h.unix(),
                plmn: plmn.to_string(),
            },
        ),
        _ => {}
    }
}

/// What a manual register (or `AT+COPS`) leaves behind: one radio only (`Only_LTE` …) with a
/// rat, all of them (`TCHGWL_5G`) without (12-09 u60g, reg-recovery.md §3b/§3d).
fn left_by_register(pref: &str) -> bool {
    pref.starts_with("Only_") || pref == "TCHGWL_5G"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restored {
    /// nothing to put back, or put back and read back
    Done,
    /// the file stays: could not be done (told, or the selection is manual again)
    Kept,
}

/// After the selection is automatic again: put the original preference back.
pub async fn restore<H: Host>(h: &H, file: &Path) -> Restored {
    let Some(saved) = load(file) else {
        return Restored::Done;
    };
    let t0 = h.mono();
    let seen = loop {
        let spent = h.mono().saturating_sub(t0);
        if let Some(sel) = h.select().await
            && !sel.manual
        {
            if sel.pref != saved.orig {
                break sel.pref;
            }
            if spent >= SETTLE_S {
                let _ = std::fs::remove_file(file);
                return Restored::Done;
            }
        }
        if spent >= WAIT_S {
            eprintln!("manual-pref: selection still manual or unreadable, left for later");
            return Restored::Kept;
        }
        h.sleep(POLL_S).await;
    };
    for _ in 0..WRITE_TRIES {
        let wrote = h.write_pref(&saved.orig).await;
        let t1 = h.mono();
        loop {
            if h.select().await.is_some_and(|s| s.pref == saved.orig) {
                let _ = std::fs::remove_file(file);
                return Restored::Done;
            }
            if wrote.is_err() || h.mono().saturating_sub(t1) >= READ_BACK_S {
                break;
            }
            h.sleep(POLL_S).await;
        }
        eprintln!("manual-pref: {} did not read back ({wrote:?})", saved.orig);
    }
    h.notice(
        format!(
            "制式偏好停在 {seen}，没能改回 {}，请到网络设置手动改",
            saved.orig
        ),
        format!(
            "The mode preference is {seen} and could not be set back to {}; please change it in the network settings",
            saved.orig
        ),
        true,
    );
    Restored::Kept
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// the file went away (a way back to automatic did its own restore)
    Gone,
    /// somebody else put it back to automatic: file dropped, nothing written
    Auto,
    /// no service for [`NONE_S`]: back to automatic and restored
    Reverted(Restored),
}

/// While the manual selection is kept. A call (or any busy time) starts the count again.
pub async fn watch<H: Host>(h: &H, file: &Path) -> Outcome {
    let mut since: Option<u64> = None;
    let mut autos = 0;
    loop {
        h.sleep(TICK_S).await;
        let Some(saved) = load(file) else {
            return Outcome::Gone;
        };
        let o = h.observe().await;
        if o.manual == Some(false) {
            autos += 1;
            if autos >= AUTO_LOOKS {
                let _ = std::fs::remove_file(file);
                return Outcome::Auto;
            }
        } else {
            autos = 0;
        }
        if o.in_call || o.esim_busy || o.apn_busy || o.searching {
            since = None;
            continue;
        }
        match o.sample {
            None => continue,
            Some(Sample::None) => {}
            Some(_) => {
                since = None;
                continue;
            }
        }
        let now = h.mono();
        let from = *since.get_or_insert(now);
        if now.saturating_sub(from) < NONE_S {
            continue;
        }
        if !h.revert().await {
            // a search or register runs: next look
            continue;
        }
        let r = restore(h, file).await;
        if r == Restored::Done {
            let net = if saved.plmn.is_empty() {
                String::new()
            } else {
                format!(" {}", saved.plmn)
            };
            h.notice(
                format!(
                    "手动选的网络{net}连续 10 分钟没服务，已恢复自动选网并改回原制式（{}）",
                    saved.orig
                ),
                format!(
                    "The manually chosen network{net} had no service for 10 minutes: back on automatic selection and the mode preference restored ({})",
                    saved.orig
                ),
                false,
            );
        }
        return Outcome::Reverted(r);
    }
}

// ── the real device ────────────────────────────────────────────────────────

struct Real {
    c: Compat,
    file: PathBuf,
}

impl Host for Real {
    fn mono(&self) -> u64 {
        self.c.clock.mono()
    }

    fn unix(&self) -> u64 {
        self.c.clock.now().max(0) as u64
    }

    async fn observe(&self) -> Obs {
        let mut o = super::reg_recovery::observe_of(&self.c).await;
        o.searching |= self.c.net.reg_round.load(Ordering::SeqCst);
        o
    }

    async fn select(&self) -> Option<Sel> {
        let v = self
            .c
            .ubus_res("zte_nwinfo_api", "nwinfo_get_netinfo", json!({}))
            .await
            .ok()?;
        let pref = v["net_select"].as_str().unwrap_or("").to_string();
        let manual = match v["net_select_mode"].as_str().unwrap_or("") {
            "manual_select" => true,
            "auto_select" => false,
            _ => return None,
        };
        (!pref.is_empty()).then_some(Sel { pref, manual })
    }

    async fn revert(&self) -> bool {
        {
            let gate = self.c.gate();
            let mut o = self.c.ops();
            if luyaz_api::diagnose::refusal_at(&gate, self.c.clock.now() as u64).is_some()
                || ni::claim(&mut o, ni::OpKind::Reverting).is_err()
            {
                return false;
            }
            o.cancel = false;
            o.guard = ni::Guard {
                phase: "reverting",
                started_at: self.c.clock.now(),
                ..ni::Guard::default()
            };
        }
        let (w, s) = ops::revert_writer(&self.c, "guard").await;
        ops::revert_until_auto(&self.c, &w, "手动选的网络没服务，恢复自动").await;
        ops::close(s).await;
        true
    }

    /// The same source as the registration recovery's write (auto): never a person's.
    async fn write_pref(&self, pref: &str) -> Result<(), String> {
        let w = self.c.writer(POLICY.source.as_str());
        w.send("network.set_mode", &json!({"mode": pref}))
            .await
            .into_result()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    async fn sleep(&self, secs: u64) {
        self.c.clock.sleep(secs).await;
    }

    fn notice(&self, zh: String, en: String, sticky: bool) {
        let now = self.c.clock.now();
        // only this module's own marker field; whatever else is there is replaced like the
        // registration recovery does, never cleared otherwise
        ops::pick_store(&self.c, |o| {
            o.insert(
                "notice".into(),
                json!({"at": now, "text": zh, "text_en": en, "sticky": sticky, "manual_pref": true}),
            );
            true
        });
    }
}

fn real(c: &Compat) -> Real {
    Real {
        c: c.clone(),
        file: c.path(FILE),
    }
}

static RUNNING: AtomicBool = AtomicBool::new(false);

/// The watch, one at a time.
pub fn start(c: Compat) {
    if !c.writes || RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let r = real(&c);
        let out = watch(&r, &r.file).await;
        eprintln!("manual-pref: watch ended: {out:?}");
        RUNNING.store(false, Ordering::SeqCst);
    });
}

/// Before the manual register is sent.
pub(super) async fn record_real(c: &Compat, plmn: &str) {
    let r = real(c);
    record(&r, &r.file, plmn).await;
}

/// After a way out of a register or a way back to automatic: kept manual → watch; automatic →
/// the preference back.
pub(super) async fn after(c: &Compat, kept_manual: bool) {
    if kept_manual {
        start(c.clone());
    } else {
        let r = real(c);
        restore(&r, &r.file).await;
    }
}

/// At boot with no guard marker: a file left means the preference may still be the narrowed one.
pub(super) async fn boot(c: &Compat) {
    let r = real(c);
    if load(&r.file).is_none() {
        return;
    }
    match r.select().await {
        Some(s) if s.manual => start(c.clone()),
        _ => {
            restore(&r, &r.file).await;
        }
    }
}

#[cfg(test)]
#[path = "tests_manual_watch.rs"]
mod tests;
