//! Lost & Found phase 3, the timer (lost-found.md §6). Asleep while the device is not lost: the
//! task waits on [`crate::lost::WAKE`] and nothing else, so outside lost mode there is no timer,
//! no scan, no wake-up.
//!
//! While lost: a fix now (after a reboot: after [`BOOT_WAIT`], the network is not up yet), then
//! one every 15 minutes, 60 while the card roams. Each fix is an event for the agent; the list
//! is texted only when [`crate::lost::decide`] says so.

use std::time::Duration;

use serde_json::Value;

use crate::locate::{Source, Stamp};
use crate::lost::{self, Report, Reported};
use crate::lz_run::{card_roaming, clip, event, fail_zh, fix_text, locate_wait, raw_cell_text, text_all};

/// After a reboot in lost mode, before the first fix.
const BOOT_WAIT: Duration = Duration::from_secs(60);

pub async fn run() {
    let mut first = true;
    loop {
        if !lost::global().is_on() {
            lost::WAKE.notified().await;
            first = true;
            continue;
        }
        if first {
            first = false;
            // a switch on by hand/SMS wakes us at once; a reboot has the net still coming up
            if !lost::global().status(&Stamp::now(0), std::time::Instant::now())["since_age_s"]
                .as_u64()
                .is_some_and(|a| a < 120)
            {
                tokio::time::sleep(BOOT_WAIT).await;
                if !lost::global().is_on() {
                    continue;
                }
            }
        }
        one_round().await;
        let every = Duration::from_secs(lost::interval_s(card_roaming()));
        tokio::select! {
            _ = tokio::time::sleep(every) => {}
            // switched off (the loop head sleeps again) or off and on again (a fresh segment)
            _ = lost::WAKE.notified() => { first = true; }
        }
    }
}

/// The position to compare: the plain coordinates and the error circle of a history entry.
pub fn reported_of(fix: &Value) -> Option<Reported> {
    Some(Reported {
        lat: fix["lat"].as_f64()?,
        lng: fix["lng"].as_f64()?,
        acc: fix["accuracy_m"].as_f64().unwrap_or(0.0),
    })
}

/// Lost mode is still on in the segment the round began in (it may have been switched off, or
/// off and on again, while the locating ran).
pub(crate) fn same_segment(l: &lost::Lost, began: Option<u64>) -> bool {
    began.is_some() && l.segment() == began
}

async fn one_round() {
    let roaming = card_roaming();
    let began = lost::global().segment();
    match locate_wait(Source::Lost).await {
        Err(code) => {
            let why = fail_zh(&code);
            event("lost-fix", 7, &format!("Lost mode: no fix ({why}). {}", raw_cell_text().await));
        }
        Ok(fix) => {
            let Some(now) = reported_of(&fix) else {
                return;
            };
            if !same_segment(lost::global(), began) {
                event("lost-fix", 7, "Lost mode ended while locating: not texted");
                return;
            }
            let at = Stamp::now(0);
            let l = lost::global();
            let verdict = lost::decide(l.reported().as_ref(), &now, roaming, l.sent_this_hour(&at));
            let text = fix_text(&fix);
            match verdict {
                Report::Send => {
                    let n = text_all(&format!("U60 遗失模式，位置：{text}")).await;
                    if n > 0 {
                        l.note_sent(now, &at);
                    }
                    event("lost-fix", 7, &format!("Lost mode fix, texted to {n} number(s): {}", clip(&text, 160)));
                }
                Report::NotMoved => event("lost-fix", 7, &format!("Lost mode fix, not moved, not texted: {}", clip(&text, 160))),
                Report::Roaming => event("lost-fix", 7, &format!("Lost mode fix (roaming, not texted): {}", clip(&text, 160))),
                Report::CapReached => event("lost-fix", 7, &format!("Lost mode fix (text limit reached, not texted): {}", clip(&text, 160))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locate::Stamp;

    #[test]
    fn a_fix_is_texted_only_in_the_segment_it_began_in() {
        let d = std::env::temp_dir().join(format!("lostrun-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&d).unwrap();
        let l = lost::Lost::load(d.clone());
        let at = Stamp::now(0);
        assert!(!same_segment(&l, l.segment()), "not lost: nothing to text");
        l.set(true, "web", &at);
        let began = l.segment();
        assert!(same_segment(&l, began));
        l.set(false, "web", &at);
        assert!(!same_segment(&l, began), "switched off while locating");
        l.set(true, "web", &at);
        assert!(!same_segment(&l, began), "off and on again is a new segment");
        let _ = std::fs::remove_dir_all(d);
    }
}
