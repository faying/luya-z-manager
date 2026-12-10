//! Lost mode's view (Lost & Found phase 3, lost-found.md §6): luyaz-core's
//! `GET /v2/api/lostfound/screen` → `{ok, data: {on, contact, flash_left_s}}`.
//!
//! **Read only, on purpose.** The touch screen can show lost mode and flash, never switch it off:
//! this module issues one GET and nothing else (the test below pins it), and nothing on the
//! screen is wired to the core's switch route. Switching off is the web, the agent or `LZ OFF`.
//!
//! Pace: on a lit screen, once the moment it lights, then every [`LOST_MS`] while lost (the flash
//! is asked for by text and must show soon) and every [`IDLE_MS`] while not. A dark screen asks
//! nothing, **except while lost**: then every [`DARK_MS`] (the dark refresh's own beat), so an
//! `LZ FLASH` can light the screen of a lost device, which is dark most of the time. A failed
//! read keeps what was known: a core restarting must not lift the lost screen.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::core_api::CoreApi;
use super::util::{jstr, jtrue, mono_ms};
use crate::json;
use ui_model::lost_t;

const LOST_MS: i64 = 2000;
const IDLE_MS: i64 = 30_000;
/// a dark screen's read while lost (= the dark refresh period, ui `DARK_REFRESH_MS`)
const DARK_MS: i64 = 5000;
const RESP_MAX: usize = 2048;
const PATH: &str = "/api/lostfound/screen";

#[derive(Clone, Default)]
pub struct Lost {
    view: Option<lost_t>,
    poll_ms: i64,
    was_lit: bool,
}

/// The view in a reply; None when it is not one.
pub fn parse(body: &[u8]) -> Option<lost_t> {
    let d = json::get(body, "data", RESP_MAX).filter(|d| d.first() == Some(&b'{'))?;
    Some(lost_t {
        on: jtrue(&d, "on") as i32,
        contact: jstr(&d, "contact", 512),
        flash_left_s: json::get_int(&d, "flash_left_s", 0).clamp(0, 60) as i32,
    })
}

/// Is a read due? `since` = ms since the last one (0 = none yet). Not lost + dark: never.
fn due(lit: bool, lost: bool, just_lit: bool, since: Option<i64>) -> bool {
    let every = match (lit, lost) {
        (false, false) => return false,
        (false, true) => DARK_MS,
        (true, true) => LOST_MS,
        (true, false) => IDLE_MS,
    };
    just_lit || since.is_none_or(|s| s >= every)
}

impl Lost {
    /// true = the view changed.
    pub fn poll(&mut self, agent: &mut CoreApi, lit: bool) -> bool {
        let just_lit = lit && !self.was_lit;
        self.was_lit = lit;
        let lost = self.view.as_ref().is_some_and(|v| v.on != 0);
        let t = mono_ms();
        let since = (self.poll_ms != 0).then_some(t - self.poll_ms);
        if !due(lit, lost, just_lit, since) {
            return false;
        }
        self.poll_ms = t;
        let (code, body) = agent.api("GET", PATH, None, RESP_MAX);
        let next = body.filter(|_| code == 200).and_then(|b| parse(&b));
        match next {
            Some(n) if self.view.as_ref() != Some(&n) => {
                self.view = Some(n);
                true
            }
            _ => false,
        }
    }

    pub fn get(&self) -> Option<&lost_t> {
        self.view.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_is_read_from_the_screen_route() {
        let v = parse(r#"{"ok":true,"data":{"on":true,"contact":"请联系机主\n+86 138 0000 0000","flash_left_s":7}}"#.as_bytes()).unwrap();
        assert_eq!((v.on, v.flash_left_s), (1, 7));
        assert_eq!(v.contact, "请联系机主\n+86 138 0000 0000");
        let long = "找".repeat(120);
        let body = format!(r#"{{"ok":true,"data":{{"on":true,"contact":"{long}","flash_left_s":0}}}}"#);
        assert_eq!(parse(body.as_bytes()).unwrap().contact, long, "120 characters reach the screen whole");
        let off = parse(br#"{"ok":true,"data":{"on":false,"contact":"","flash_left_s":0}}"#).unwrap();
        assert_eq!(off.on, 0);
        assert!(parse(b"nonsense").is_none());
        assert!(parse(br#"{"ok":false}"#).is_none(), "a failed reply changes nothing");
    }

    #[test]
    fn a_dark_screen_reads_only_while_lost() {
        // dark + not lost: nothing, however long it has been
        assert!(!due(false, false, false, None));
        assert!(!due(false, false, false, Some(10_000_000)));
        // dark + lost: every DARK_MS, so an LZ FLASH can wake the screen
        assert!(due(false, true, false, None));
        assert!(!due(false, true, false, Some(DARK_MS - 1)));
        assert!(due(false, true, false, Some(DARK_MS)));
        // lit: at once when it lights, then at the lost / idle pace
        assert!(due(true, false, true, Some(1)));
        assert!(!due(true, true, false, Some(LOST_MS - 1)) && due(true, true, false, Some(LOST_MS)));
        assert!(!due(true, false, false, Some(IDLE_MS - 1)) && due(true, false, false, Some(IDLE_MS)));
    }

    #[test]
    fn the_touch_screen_can_only_read_lost_mode() {
        // this module's one request is a GET of the screen route…
        let me = include_str!("lost.rs");
        let code = me.split("#[cfg(test)]").next().unwrap();
        assert_eq!(code.matches("agent.api(").count(), 1);
        assert!(code.contains(r#"agent.api("GET", PATH"#) && PATH == "/api/lostfound/screen");
        // …and nothing else in the screen program names the core's switch or contact routes
        for (name, src) in [
            ("lost view (ui)", include_str!("../ui/lost.rs")),
            ("live", include_str!("live.rs")),
            ("core_link", include_str!("core_link.rs")),
        ] {
            let code = src.split("#[cfg(test)]").next().unwrap();
            assert!(
                !code.contains("lostfound/lost") && !code.contains("lostfound/contact") && !code.contains("lostfound/accept"),
                "{name} reaches a write route of Lost & Found"
            );
        }
    }
}
