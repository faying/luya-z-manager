//! Lost & Found phase 3, lost mode (lost-found.md §6).
//!
//! The state is `off` or `lost`, kept in `/data/luyaz/core/lost.json` (so a reboot keeps it).
//! This file is the state and the decisions; `lost_run.rs` does the timer, the locating and the
//! texts.
//!
//! - On: the web page, the agent (`set_lost_mode`), `LZ LOST <pin>`, or a stranger's card whose
//!   warning stood for [`crate::lz_swap::LOST_AFTER_S`] (only when Lost & Found is set up: no
//!   warning exists otherwise). Off: the page, the agent, `LZ OFF <pin>`. **The touch screen
//!   cannot switch it off**: it only reads [`Lost::screen`].
//! - Each stretch of lost mode is a *segment*: the entries the locator makes meanwhile carry its
//!   number as `seg`, and the page draws a track of one segment only.
//! - While lost: a fix every [`EVERY_S`] seconds ([`ROAM_EVERY_S`] while the card roams); the
//!   owner's list is texted only when the place moved by more than the error circle, at most
//!   [`SMS_PER_HOUR`] times an hour, and not at all while the card roams (D7: an event instead).
//! - Outside lost mode nothing here runs or wakes.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::locate::Stamp;
use crate::lz::Mark;

pub const NAME: &str = "lost.json";
/// A fix this often while lost.
pub const EVERY_S: u64 = 15 * 60;
/// …and this often while the card roams (data costs, D7).
pub const ROAM_EVERY_S: u64 = 60 * 60;
/// Position texts to the list per hour, lost mode's own allowance (the `LZ` reply cap is apart).
pub const SMS_PER_HOUR: usize = 4;
/// Movement smaller than this never counts, whatever the error circle says.
pub const MIN_MOVE_M: f64 = 50.0;
/// The owner's words on the lost screen: at most this many characters, three lines.
pub const CONTACT_MAX: usize = 120;
pub const CONTACT_LINES: usize = 3;
/// How long the screen flashes.
pub const FLASH_S: u64 = 10;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Reported {
    pub lat: f64,
    pub lng: f64,
    pub acc: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct St {
    #[serde(default)]
    on: bool,
    /// The number of the last segment started (the running one while `on`).
    #[serde(default)]
    seg: u64,
    #[serde(default)]
    since: Option<Mark>,
    /// Who started it: `web`, `mcp`, `sms`, `sim_swap`.
    #[serde(default)]
    by: String,
    /// The owner's words for the lost screen; kept when lost mode ends.
    #[serde(default)]
    contact: String,
    /// The place last texted in this segment.
    #[serde(default)]
    reported: Option<Reported>,
    /// When position texts went out (the hourly allowance).
    #[serde(default)]
    sms: Vec<Mark>,
}

pub struct Lost {
    path: PathBuf,
    st: Mutex<St>,
    flash: Mutex<Option<Instant>>,
}

/// What to do with a new fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    /// Text the list.
    Send,
    /// The place has not moved beyond the error circle since the last text.
    NotMoved,
    /// The card roams: an event only (D7).
    Roaming,
    /// [`SMS_PER_HOUR`] texts already went out in the last hour.
    CapReached,
}

/// Metres between two points (haversine).
pub fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let r = 6_371_000.0_f64;
    let (p1, p2) = (a.0.to_radians(), b.0.to_radians());
    let dp = p2 - p1;
    let dl = (b.1 - a.1).to_radians();
    let h = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * r * h.sqrt().asin()
}

/// The order of the checks: roaming first (it spends nothing), then movement, then the
/// allowance. `sent_this_hour` is only looked at when the text would otherwise go.
pub fn decide(
    prev: Option<&Reported>,
    new: &Reported,
    roaming: bool,
    sent_this_hour: usize,
) -> Report {
    if roaming {
        return Report::Roaming;
    }
    if let Some(p) = prev {
        let circle = p.acc.max(new.acc).max(MIN_MOVE_M);
        if distance_m((p.lat, p.lng), (new.lat, new.lng)) <= circle {
            return Report::NotMoved;
        }
    }
    if sent_this_hour >= SMS_PER_HOUR {
        return Report::CapReached;
    }
    Report::Send
}

/// Seconds to the next fix.
pub fn interval_s(roaming: bool) -> u64 {
    if roaming { ROAM_EVERY_S } else { EVERY_S }
}

/// The owner's words, cleaned: control characters dropped (a line break stays), lines and
/// length capped. `Err` for what is too long (nothing is cut silently).
pub fn clean_contact(raw: &str) -> Result<String, &'static str> {
    let text: String = raw
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    let text = text.trim().to_string();
    if text.chars().count() > CONTACT_MAX {
        return Err("contact_too_long");
    }
    if text.lines().count() > CONTACT_LINES {
        return Err("contact_too_many_lines");
    }
    Ok(text)
}

impl Lost {
    pub fn load(dir: PathBuf) -> Self {
        let path = dir.join(NAME);
        let st = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Lost {
            path,
            st: Mutex::new(st),
            flash: Mutex::new(None),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, st: &St) {
        let bytes = serde_json::to_vec(st).unwrap_or_default();
        if let Err(e) = luyaz_persist::write_private(&self.path, &bytes, luyaz_persist::Tier::Durable)
        {
            eprintln!("[lost] {}: {e}", self.path.display());
        }
    }

    pub fn is_on(&self) -> bool {
        self.lock().on
    }

    /// The running segment, if lost.
    pub fn segment(&self) -> Option<u64> {
        let g = self.lock();
        g.on.then_some(g.seg)
    }

    /// Switch. `Some(segment)` when it changed (the segment now running, or the one just
    /// ended), `None` when it was already so.
    pub fn set(&self, on: bool, by: &str, at: &Stamp) -> Option<u64> {
        let mut g = self.lock();
        if g.on == on {
            return None;
        }
        g.on = on;
        if on {
            g.seg += 1;
            g.since = Some(Mark::now(at));
            g.by = by.to_string();
            g.reported = None;
            g.sms.clear();
        } else {
            *self.flash.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        self.save(&g);
        Some(g.seg)
    }

    pub fn set_contact(&self, raw: &str) -> Result<String, &'static str> {
        let text = clean_contact(raw)?;
        let mut g = self.lock();
        g.contact = text.clone();
        self.save(&g);
        Ok(text)
    }

    /// Flash the screen for [`FLASH_S`] seconds; only while lost. Returns whether it started.
    pub fn flash(&self, now: Instant) -> bool {
        if !self.is_on() {
            return false;
        }
        *self.flash.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(now + Duration::from_secs(FLASH_S));
        true
    }

    fn flash_left(&self, now: Instant) -> u64 {
        self.flash
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map_or(0, |t| t.saturating_duration_since(now).as_secs_f64().ceil() as u64)
    }

    /// How many position texts went out in the last hour.
    pub fn sent_this_hour(&self, at: &Stamp) -> usize {
        let mut g = self.lock();
        g.sms.retain(|m| m.age(at).is_some_and(|a| a < 3600));
        g.sms.len()
    }

    pub fn reported(&self) -> Option<Reported> {
        self.lock().reported.clone()
    }

    /// A position text went out for `r`.
    pub fn note_sent(&self, r: Reported, at: &Stamp) {
        let mut g = self.lock();
        g.sms.retain(|m| m.age(at).is_some_and(|a| a < 3600));
        g.sms.push(Mark::now(at));
        g.reported = Some(r);
        self.save(&g);
    }

    /// For the page, the agent and the settings: the state, the owner's words.
    pub fn status(&self, at: &Stamp, now: Instant) -> Value {
        let g = self.lock();
        json!({
            "on": g.on,
            "segment": g.on.then_some(g.seg),
            "by": g.on.then(|| g.by.clone()),
            "since_age_s": if g.on { g.since.as_ref().and_then(|m| m.age(at)) } else { None },
            "contact": g.contact,
            "every_s": EVERY_S,
            "roam_every_s": ROAM_EVERY_S,
            "flash_left_s": if g.on { self.flash_left(now) } else { 0 },
        })
    }

    /// What the touch screen reads (and all it can do: read). Nothing else of the state.
    pub fn screen(&self, now: Instant) -> Value {
        let g = self.lock();
        json!({
            "on": g.on,
            "contact": if g.on { g.contact.clone() } else { String::new() },
            "flash_left_s": if g.on { self.flash_left(now) } else { 0 },
        })
    }
}

static GLOBAL: OnceLock<Lost> = OnceLock::new();

pub fn global() -> &'static Lost {
    GLOBAL.get_or_init(|| {
        let l = Lost::load(PathBuf::from(crate::state::host_path(crate::lz::DIR)));
        // after a reboot the running segment is still the one the entries are tagged with
        crate::locate::DEVICE.set_segment(l.segment());
        l
    })
}

/// Wakes the runner when lost mode is switched.
pub static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Switch lost mode on the device: the state, the locator's segment, the runner, and an event
/// for the agent. Returns whether it changed. Turning it off by hand also dismisses the card
/// warning that may have started it (otherwise the page would still show a stranger).
pub fn switch(on: bool, by: &str) -> bool {
    let at = Stamp::now(0);
    let l = global();
    let Some(seg) = l.set(on, by, &at) else {
        return false;
    };
    crate::locate::DEVICE.set_segment(on.then_some(seg));
    if !on {
        crate::lz_swap::global().dismiss_alerts();
    }
    WAKE.notify_one();
    crate::lz_run::event(
        "lost-mode",
        7,
        &if on {
            format!("Lost mode ON (by {by})")
        } else {
            format!("Lost mode OFF (by {by})")
        },
    );
    true
}

#[cfg(test)]
#[path = "lost_tests.rs"]
mod tests;
