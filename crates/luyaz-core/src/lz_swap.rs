//! Lost & Found phase 2, the stranger's card (lost-found.md §5).
//!
//! A card is a *stranger* when its identity (`cards::Row::card_id`: `eid:<EID>` for the owner's
//! eUICC, whatever profile it holds; `plain:<ICCID>` for a physical card) is not in
//! `known-cards.json`. This module is the decision, kept apart from I/O: [`Swap`] is fed the card
//! table each round and says what to do ([`Act`]); `lz_run` does it (locate, text, event).
//!
//! - `known-cards.json` is made once, from the cards in the slots, when every present card has an
//!   identity. A file that is absent is seeded; one that cannot be read is **not** (it would turn
//!   every card into a stranger): nothing is judged until it is fixed.
//! - The data card's `sim-changed` alert waits here ([`Swap::hold`]) until the card's identity is
//!   known: a known card → the alert as before; a stranger → the stranger alert instead (one
//!   message, not two); no identity within [`HOLD_S`] → the alert as before, marked unconfirmed.
//!   The deadline is ticked from `sim_alerts::phase` (every snapshot round, not the card table,
//!   which polls every 5 minutes with the screen off), and the hold is kept on disk.
//! - "Accept the cards inserted in the next 30 minutes" ([`Swap::set_travel`]) is judged on when
//!   the card went in, not when it was identified.
//! - An alert not dismissed for [`LOST_AFTER_S`] marks `lost_pending` and, once, asks for lost
//!   mode ([`Act::EnterLost`], run by `lz_run::dispatch`).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::cards::Row;
use crate::locate::Stamp;
use crate::lz::Mark;

const KNOWN_NAME: &str = "known-cards.json";
const STATE_NAME: &str = "lz-swap.json";
/// How long a changed data card's alert waits for its identity.
pub const HOLD_S: u64 = 300;
/// An alert not dismissed this long is `lost_pending`.
pub const LOST_AFTER_S: u64 = 600;
/// "Accept what is inserted next" lasts this long.
pub const TRAVEL_S: u64 = 1800;
const MAX_ALERTS: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Stranger {
    pub card: String,
    pub slot: u8,
    /// It is in the data slot (it has, or will have, the data connection).
    pub data: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// Raise the `sim-changed` alert for `epoch`.
    Changed {
        epoch: u64,
        unconfirmed: bool,
    },
    Stranger(Stranger),
    /// A warning stood for [`LOST_AFTER_S`] undismissed: lost mode starts (lost.rs).
    EnterLost,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AlertRec {
    card: String,
    at: Mark,
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    lost: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Held {
    epoch: u64,
    since: Mark,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct St {
    #[serde(default)]
    travel: Option<Mark>,
    #[serde(default)]
    alerts: Vec<AlertRec>,
    #[serde(default)]
    held: Option<Held>,
}

#[derive(Debug, Clone, PartialEq)]
enum Known {
    /// No file: not seeded yet.
    Absent,
    /// A file that does not read: judge nothing.
    Broken,
    Cards(Vec<String>),
}

pub struct Swap {
    dir: PathBuf,
    known: Known,
    st: St,
}

fn write_json<T: Serialize>(p: &Path, v: &T) {
    let bytes = serde_json::to_vec(v).unwrap_or_default();
    if let Err(e) = luyaz_persist::write_private(p, &bytes, luyaz_persist::Tier::Durable) {
        eprintln!("[lz-swap] {}: {e}", p.display());
    }
}

/// The data card's row: the one with the data role, else the only present card.
pub fn data_row(rows: &[Row]) -> Option<&Row> {
    rows.iter()
        .find(|r| r.present && r.role == "data")
        .or_else(|| {
            let mut p = rows.iter().filter(|r| r.present);
            let one = p.next()?;
            p.next().is_none().then_some(one)
        })
}

impl Swap {
    pub fn load(dir: PathBuf) -> Self {
        let known = match std::fs::read(dir.join(KNOWN_NAME)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Known::Absent,
            Err(_) => Known::Broken,
            Ok(b) => match serde_json::from_slice::<Value>(&b)
                .ok()
                .and_then(|v| v["cards"].as_array().cloned())
            {
                Some(a) => Known::Cards(
                    a.iter()
                        .filter_map(|c| c.as_str().map(String::from))
                        .collect(),
                ),
                None => Known::Broken,
            },
        };
        let st = std::fs::read(dir.join(STATE_NAME))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Swap { dir, known, st }
    }

    fn save(&self) {
        write_json(&self.dir.join(STATE_NAME), &self.st);
    }

    fn save_known(&self) {
        if let Known::Cards(c) = &self.known {
            write_json(&self.dir.join(KNOWN_NAME), &json!({"cards": c}));
        }
    }

    fn is_known(&self, id: &str) -> bool {
        matches!(&self.known, Known::Cards(c) if c.iter().any(|k| k == id))
    }

    fn add_known(&mut self, id: &str) {
        if let Known::Cards(c) = &mut self.known
            && !c.iter().any(|k| k == id)
        {
            c.push(id.to_string());
            self.save_known();
        }
    }

    /// The travel window covers a card that went in at boot second `inserted` (or is open now).
    fn travel_covers(&self, inserted: u64, at: &Stamp) -> bool {
        let Some(t) = &self.st.travel else {
            return false;
        };
        if t.age(at).is_some_and(|a| a <= TRAVEL_S) {
            return true;
        }
        match (&t.boot_id, t.boot_s, at.boot.as_ref()) {
            (Some(id), Some(start), Some(b)) if *id == b.boot_id => {
                inserted >= start && inserted <= start + TRAVEL_S
            }
            _ => false,
        }
    }

    pub fn travel_left(&self, at: &Stamp) -> Option<u64> {
        let a = self.st.travel.as_ref()?.age(at)?;
        TRAVEL_S.checked_sub(a).filter(|l| *l > 0)
    }

    /// One round of the card table: seed, judge, and release a held `sim-changed`.
    pub fn round(&mut self, rows: &[Row], up: u64, at: &Stamp) -> Vec<Act> {
        let mut acts = Vec::new();
        if self.known == Known::Absent {
            let present: Vec<&Row> = rows.iter().filter(|r| r.present).collect();
            if present.is_empty() || present.iter().any(|r| r.card_id().is_none()) {
                // nothing to seed from yet; a held alert still goes by its deadline
                acts.extend(self.tick(at));
                return acts;
            }
            self.known = Known::Cards(present.iter().filter_map(|r| r.card_id()).collect());
            self.save_known();
        }
        if self.known == Known::Broken {
            acts.extend(self.tick(at));
            return acts;
        }
        let data_slot = data_row(rows).map(|r| r.slot);
        let mut data_stranger = false;
        for r in rows.iter().filter(|r| r.present) {
            let Some(id) = r.card_id() else { continue };
            if self.is_known(&id) {
                continue;
            }
            if self.travel_covers(r.pending_since.unwrap_or(up), at) {
                self.add_known(&id);
                continue;
            }
            if Some(r.slot) == data_slot {
                data_stranger = true;
            }
            if self.st.alerts.iter().any(|a| a.card == id && !a.dismissed) {
                continue;
            }
            self.st.alerts.push(AlertRec {
                card: id.clone(),
                at: Mark::now(at),
                dismissed: false,
                lost: false,
            });
            let n = self.st.alerts.len();
            if n > MAX_ALERTS {
                self.st.alerts.drain(..n - MAX_ALERTS);
            }
            acts.push(Act::Stranger(Stranger {
                card: id,
                slot: r.slot,
                data: Some(r.slot) == data_slot,
            }));
        }
        // a held `sim-changed`: the data card's identity decides it
        if let Some(h) = self.st.held.clone() {
            match data_row(rows).and_then(|r| r.card_id()) {
                Some(id) if self.is_known(&id) => {
                    self.st.held = None;
                    acts.push(Act::Changed {
                        epoch: h.epoch,
                        unconfirmed: false,
                    });
                }
                Some(_) if data_stranger => {
                    // the stranger alert stands in for it
                    self.st.held = None;
                }
                _ => {}
            }
        }
        acts.extend(self.tick(at));
        self.save();
        acts
    }

    /// The data card's `sim-changed` is not raised now: wait for its identity.
    pub fn hold(&mut self, epoch: u64, at: &Stamp) -> Vec<Act> {
        let mut acts = Vec::new();
        if let Some(old) = self.st.held.take()
            && old.epoch != epoch
        {
            acts.push(Act::Changed {
                epoch: old.epoch,
                unconfirmed: true,
            });
        }
        if self.st.held.is_none() {
            self.st.held = Some(Held {
                epoch,
                since: Mark::now(at),
            });
        }
        self.save();
        acts
    }

    /// Every snapshot round: the hold's deadline, and an alert left standing.
    pub fn tick(&mut self, at: &Stamp) -> Vec<Act> {
        let mut acts = Vec::new();
        let mut changed = false;
        if let Some(h) = &self.st.held
            && h.since.age(at).is_none_or(|a| a >= HOLD_S)
        {
            acts.push(Act::Changed {
                epoch: h.epoch,
                unconfirmed: true,
            });
            self.st.held = None;
            changed = true;
        }
        for a in self
            .st
            .alerts
            .iter_mut()
            .filter(|a| !a.dismissed && !a.lost)
        {
            if a.at.age(at).is_some_and(|x| x >= LOST_AFTER_S) {
                a.lost = true;
                changed = true;
                acts.push(Act::EnterLost);
            }
        }
        if changed {
            self.save();
        }
        acts
    }

    /// "This is my card" / `LZ OFF` / MCP: the cards in the slots now are the owner's.
    pub fn accept_current(&mut self, rows: &[Row]) -> usize {
        if self.known == Known::Broken {
            return 0;
        }
        let ids: Vec<String> = rows
            .iter()
            .filter(|r| r.present)
            .filter_map(|r| r.card_id())
            .collect();
        // no baseline yet and no card recognised: do not make an empty one (the owner's own
        // card would then be a stranger); the first baseline is still taken the usual way
        if self.known == Known::Absent {
            if ids.is_empty() {
                for a in &mut self.st.alerts {
                    a.dismissed = true;
                    a.lost = false;
                }
                self.save();
                return 0;
            }
            self.known = Known::Cards(Vec::new());
        }
        let mut n = 0;
        for id in ids {
            if !self.is_known(&id) {
                self.add_known(&id);
                n += 1;
            }
        }
        for a in &mut self.st.alerts {
            a.dismissed = true;
            a.lost = false;
        }
        self.save();
        n
    }

    /// The warning for `card` is still standing (not dismissed by "this is my card" / `LZ OFF`).
    pub fn is_standing(&self, card: &str) -> bool {
        self.st
            .alerts
            .iter()
            .any(|a| a.card == card && !a.dismissed)
    }

    /// Lost mode was switched off by hand: the standing warnings are over too.
    pub fn dismiss_alerts(&mut self) {
        let mut any = false;
        for a in self.st.alerts.iter_mut().filter(|a| !a.dismissed) {
            a.dismissed = true;
            a.lost = false;
            any = true;
        }
        if any {
            self.save();
        }
    }

    pub fn set_travel(&mut self, on: bool, at: &Stamp) {
        self.st.travel = on.then(|| Mark::now(at));
        self.save();
    }

    /// For the page and MCP: no card ids, only counts and states.
    pub fn status(&self, at: &Stamp) -> Value {
        let standing: Vec<&AlertRec> = self.st.alerts.iter().filter(|a| !a.dismissed).collect();
        json!({
            "known": match &self.known { Known::Cards(c) => json!(c.len()), Known::Absent => json!(0), Known::Broken => Value::Null },
            "seeded": matches!(self.known, Known::Cards(_)),
            "broken": self.known == Known::Broken,
            "stranger_alert": !standing.is_empty(),
            "lost_pending": standing.iter().any(|a| a.lost),
            "alert_age_s": standing.iter().filter_map(|a| a.at.age(at)).min(),
            "travel_left_s": self.travel_left(at),
            "held": self.st.held.is_some(),
        })
    }
}

static GLOBAL: OnceLock<Mutex<Swap>> = OnceLock::new();

pub fn global() -> std::sync::MutexGuard<'static, Swap> {
    GLOBAL
        .get_or_init(|| {
            Mutex::new(Swap::load(PathBuf::from(crate::state::host_path(
                crate::lz::DIR,
            ))))
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
#[path = "lz_swap_tests.rs"]
mod tests;
