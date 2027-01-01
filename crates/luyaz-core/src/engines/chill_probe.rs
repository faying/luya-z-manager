//! CHILL end to end (docs/research/network-reliability-underlay-20261021.md §9): mihomo's API can
//! answer while nothing gets through it, and chill.sh only watches the API. Here, at most once per
//! [`RECHECK_SECS`](crate::api::finding::RECHECK_SECS) (its own probe budget file, so the user's
//! 网络诊断 never waits on it) and only while somebody can use it (CHILL on, not paused or busy, a
//! fresh client count above 0), one `generate_204` goes through mihomo ([`crate::ops::chill::probe`]).
//! Two misses in a row while the API answers = forwarding broken, shown in `network.health`; one
//! success clears it. Never restarts mihomo (that drops every client's connections).
//!
//! 1217-H2: when 🤖 AI ends at a different node than 🚀, the same 204 goes through 127.0.0.1:7895
//! too (same slot, same two-in-a-row rule) and a miss shows as "AI exit not working".
//! 1217-H1: once an exit is judged broken, [`crate::ops::chill_heal::heal`] tests that one node
//! and lets mihomo re-choose; what the owner pinned is only reported.

use crate::ops::chill::Probe;
use luyaz_api::alerts::clock::BootTime;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const BUDGET: &str = "/data/luyaz/core/chill-probe-budget.json";
/// Local reads between probes: cheap, no packets.
const TICK_S: u64 = 60;
/// A verdict older than this is not shown (the probe stopped: off, idle, nobody there).
const STALE_S: u64 = 1800;

/// What the probe found lately.
#[derive(Debug, Default)]
pub struct Track {
    misses: u32,
    /// last verdict and when (unix seconds)
    last: Option<(bool, u64)>,
    /// When the verdict turned to broken: what mihomo's own health check said, (zh, en).
    why: Option<(String, String)>,
}

impl Track {
    /// One result in. Unknown (API or entry down) is chill.sh's to handle: it says nothing here.
    pub fn note(&mut self, p: Probe, now: u64) {
        match p {
            Probe::Up => {
                self.misses = 0;
                self.last = Some((true, now));
                self.why = None;
            }
            Probe::Down => {
                self.misses += 1;
                if self.misses >= 2 {
                    self.last = Some((false, now));
                }
            }
            Probe::Unknown => {}
        }
    }

    pub fn clear(&mut self) {
        *self = Track::default();
    }

    pub fn now(&self, now: u64) -> Option<bool> {
        self.last
            .filter(|(_, at)| now.saturating_sub(*at) < STALE_S)
            .map(|(up, _)| up)
    }
}

/// Somebody can use CHILL now and it is in a state to be measured.
pub fn wanted(meant_on: bool, idle_paused: bool, busy: bool, clients: Option<i64>) -> bool {
    meant_on && !idle_paused && !busy && clients.is_some_and(|n| n > 0)
}

fn track() -> &'static Mutex<Track> {
    static T: std::sync::OnceLock<Mutex<Track>> = std::sync::OnceLock::new();
    T.get_or_init(Default::default)
}

fn ai_track() -> &'static Mutex<Track> {
    static T: std::sync::OnceLock<Mutex<Track>> = std::sync::OnceLock::new();
    T.get_or_init(Default::default)
}

/// For `network.health`: Some(false) = 🤖 AI's own exit is not getting through (it ends at a
/// different node than 🚀 and two probes in a row missed); None = not separately measured.
pub fn ai_now() -> Option<bool> {
    ai_track().lock().ok()?.now(luyaz_netwatch::now_unix())
}

/// While the AI exit is broken: what was found and done, (zh, en).
pub fn ai_why() -> Option<(String, String)> {
    let t = ai_track().lock().ok()?;
    (t.now(luyaz_netwatch::now_unix()) == Some(false))
        .then(|| t.why.clone())
        .flatten()
}

/// While forwarding is broken: what mihomo's own health check said when it broke, (zh, en).
pub fn why() -> Option<(String, String)> {
    let t = track().lock().ok()?;
    (t.now(luyaz_netwatch::now_unix()) == Some(false))
        .then(|| t.why.clone())
        .flatten()
}

/// For `network.health`: Some(false) = forwarding broken, Some(true) = got through lately.
pub fn now() -> Option<bool> {
    track().lock().ok()?.now(luyaz_netwatch::now_unix())
}

pub fn spawn(hub: Arc<crate::block::Hub>) {
    tokio::spawn(async move {
        let path = PathBuf::from(crate::state::host_path(BUDGET));
        let mut budget = crate::api::finding::budget::Budget::load(path, BootTime::read().as_ref());
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(TICK_S)).await;
            let clients = hub
                .view("clients")
                .filter(|v| !v.stale)
                .and_then(|v| v.data["total"].as_i64());
            let go = wanted(
                super::chill_idle::meant_on(),
                crate::ops::chill::idle_paused(),
                crate::ops::chill::busy(),
                clients,
            );
            if !go || !budget.reserve(BootTime::read().as_ref()) {
                continue;
            }
            let p = crate::ops::chill::probe_confirmed().await;
            let before = now();
            if let Ok(mut t) = track().lock() {
                t.note(p, luyaz_netwatch::now_unix());
            }
            let after = now();
            if before != after {
                eprintln!("[chill-probe] {p:?}: forwarding {after:?} (was {before:?})");
                if after == Some(false) {
                    let why = crate::ops::chill::exit_note().await;
                    if let Ok(mut t) = track().lock() {
                        t.why = why;
                    }
                }
            }
            if after == Some(false) {
                let h = crate::ops::chill_heal::heal(luyaz_api::chill::MAIN_GROUP).await;
                eprintln!("[chill-probe] exit repair: {h:?}");
                add_said(track(), &h);
            }
            if p == Probe::Unknown {
                continue;
            }
            // 1217-H2: 🤖 AI on its own when it ends at another node than 🚀
            let ai_before = ai_now();
            let (main_ex, ai_ex) = (
                crate::ops::chill_heal::exit_chain(luyaz_api::chill::MAIN_GROUP).await,
                crate::ops::chill_heal::exit_chain(luyaz_api::chill::AI_GROUP).await,
            );
            let apart = match (&main_ex, &ai_ex) {
                (Some(m), Some(a)) => crate::ops::chill_heal::distinct(m, a),
                _ => false,
            };
            if !apart {
                if let Ok(mut t) = ai_track().lock() {
                    t.clear();
                }
                continue;
            }
            let ap = crate::ops::chill::probe_ai_confirmed().await;
            if let Ok(mut t) = ai_track().lock() {
                t.note(ap, luyaz_netwatch::now_unix());
            }
            let ai_after = ai_now();
            if ai_before != ai_after {
                eprintln!("[chill-probe] AI {ap:?}: AI exit {ai_after:?} (was {ai_before:?})");
            }
            if ai_after == Some(false) {
                let h = crate::ops::chill_heal::heal(luyaz_api::chill::AI_GROUP).await;
                eprintln!("[chill-probe] AI exit repair: {h:?}");
                if let Ok(mut t) = ai_track().lock() {
                    t.why = Some((
                        "🤖 AI 的出口不通（经 7895 取不到 204）".into(),
                        "the 🤖 AI exit does not get through (no 204 via 7895)".into(),
                    ));
                }
                add_said(ai_track(), &h);
            }
        }
    });
}

/// Put what the repair found or did after the incident's reason.
fn add_said(t: &'static Mutex<Track>, h: &crate::ops::chill_heal::Healed) {
    let Some((zh, en)) = h.said() else { return };
    if let Ok(mut t) = t.lock() {
        if t.why.as_ref().is_some_and(|(a, _)| a.contains(&zh)) {
            return;
        }
        t.why = Some(match t.why.take() {
            Some((a, b)) => (format!("{a}；{zh}"), format!("{b}; {en}")),
            None => (zh, en),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_misses_make_it_down_one_success_clears() {
        let mut t = Track::default();
        t.note(Probe::Down, 100);
        assert_eq!(t.now(100), None, "one miss is not enough");
        t.note(Probe::Unknown, 700);
        t.note(Probe::Down, 1300);
        assert_eq!(
            t.now(1300),
            Some(false),
            "Unknown in between neither counts nor resets"
        );
        t.note(Probe::Up, 1900);
        assert_eq!(t.now(1900), Some(true));
        t.note(Probe::Down, 2500);
        assert_eq!(
            t.now(2500),
            Some(true),
            "a single miss after a success keeps the success"
        );
    }

    #[test]
    fn an_old_verdict_is_not_shown() {
        let mut t = Track::default();
        t.note(Probe::Down, 0);
        t.note(Probe::Down, 600);
        assert_eq!(t.now(600 + STALE_S - 1), Some(false));
        assert_eq!(t.now(600 + STALE_S), None);
    }

    #[test]
    fn only_with_somebody_there() {
        assert!(wanted(true, false, false, Some(2)));
        assert!(!wanted(true, false, false, Some(0)));
        assert!(
            !wanted(true, false, false, None),
            "unknown clients: no packets"
        );
        assert!(!wanted(false, false, false, Some(2)));
        assert!(!wanted(true, true, false, Some(2)));
        assert!(!wanted(true, false, true, Some(2)));
    }

    #[test]
    fn the_repair_line_follows_the_reason() {
        static T: std::sync::OnceLock<Mutex<Track>> = std::sync::OnceLock::new();
        let t = T.get_or_init(Default::default);
        t.lock().unwrap().why = Some(("a".into(), "b".into()));
        add_said(
            t,
            &crate::ops::chill_heal::Healed::Moved {
                from: "x".into(),
                to: "y".into(),
            },
        );
        let w = t.lock().unwrap().why.clone().unwrap();
        assert!(w.0.starts_with("a；") && w.1.starts_with("b; ") && w.1.ends_with("x → y"));
        add_said(t, &crate::ops::chill_heal::Healed::Cooling);
        assert_eq!(t.lock().unwrap().why.clone().unwrap(), w, "nothing to add");
    }

    #[test]
    fn clearing_forgets_the_verdict() {
        let mut t = Track::default();
        t.note(Probe::Down, 0);
        t.note(Probe::Down, 600);
        t.clear();
        assert_eq!(t.now(600), None);
    }

    #[test]
    fn the_reason_goes_with_the_next_success() {
        let mut t = Track::default();
        t.note(Probe::Down, 0);
        t.note(Probe::Down, 600);
        t.why = Some(("zh".into(), "en".into()));
        t.note(Probe::Up, 1200);
        assert_eq!(t.why, None);
    }
}
