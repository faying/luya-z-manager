//! 去广告 (whole-home ad blocking): the core's `GET /v2/api/adblock`, read when the page comes up
//! and every 5 s while it stays (the 系统 page's one line: every minute). Writes are the page's,
//! sent on their own thread (live.rs): switching restarts dnsmasq and can take some seconds.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::core_api::CoreApi;
use super::util::mono_ms;
use crate::json;

const PAGE_MS: i64 = 5_000;
const LINE_MS: i64 = 60_000;
/// the core runs `adblock.sh status` for the answer
const IO_MS: i32 = 3000;
/// one write: the script restarts dnsmasq and waits for it
pub const PUT_MS: i32 = 45_000;
pub const PATH: &str = "/api/adblock";
pub const RESP_MAX: usize = 16384;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    /// off | active | paused | norules | safe
    pub state: String,
    pub on: bool,
    pub pause_until: i64,
    pub rules: i64,
    pub updated: i64,
    pub local_answers: i64,
    pub forced_dns: bool,
    pub away: bool,
    pub fetching: bool,
    /// the device clock when the core answered
    pub now: i64,
}

/// The `data` of a read's or a write's reply; None when there is none (an older core).
pub fn parse(body: &[u8]) -> Option<Info> {
    let d = json::get(body, "data", RESP_MAX)?;
    let flag = |k: &str| json::get(&d, k, 16).as_deref() == Some(b"true");
    let int = |k: &str| json::get_int(&d, k, 0);
    Some(Info {
        state: json::get_str(&d, "state", 16)?,
        on: flag("on"),
        pause_until: int("pause_until"),
        rules: int("rules"),
        updated: int("updated"),
        local_answers: int("local_answers"),
        forced_dns: flag("forced_dns"),
        away: flag("away"),
        fetching: flag("fetching"),
        now: int("now"),
    })
}

/// What the screen reads of it.
#[derive(Clone, Copy, Debug, Default)]
pub struct AdView<'a> {
    pub info: Option<&'a Info>,
    /// a read has come back (with or without an answer)
    pub read: bool,
    /// a write is out
    pub busy: bool,
    /// the last write did not go through
    pub failed: bool,
}

#[derive(Default, Clone)]
pub struct AdPoll {
    pub info: Option<Info>,
    pub read: bool,
    was_page: bool,
    last_try: i64,
}

impl AdPoll {
    /// true = what it shows changed.
    pub fn poll(&mut self, agent: &mut CoreApi, page: bool, line: bool) -> bool {
        let t = mono_ms();
        let came = page && !self.was_page;
        self.was_page = page;
        let every = if page { PAGE_MS } else { LINE_MS };
        if !(page || line) || (!came && self.last_try != 0 && t - self.last_try < every) {
            return false;
        }
        self.last_try = t;
        let (code, b) = agent.api_ms("GET", PATH, None, RESP_MAX, IO_MS);
        // unreachable: keep what is shown; 404 (an older core): nothing to show
        if code == 0 || code >= 500 {
            return !std::mem::replace(&mut self.read, true);
        }
        let got = b.filter(|_| code == 200).and_then(|b| parse(&b));
        let first = !std::mem::replace(&mut self.read, true);
        if got == self.info {
            return first;
        }
        self.info = got;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_core_s_view() {
        let body = br#"{"ok":true,"data":{"state":"paused","on":true,"pause_until":30000,"rules":166376,"updated":1000,"local_answers":7,"forced_dns":false,"away":false,"fetching":true,"allow":["a.com"],"error":null,"now":29000}}"#;
        let i = parse(body).unwrap();
        assert_eq!(
            (i.state.as_str(), i.on, i.pause_until, i.rules, i.local_answers, i.fetching, i.forced_dns),
            ("paused", true, 30000, 166376, 7, true, false)
        );
        assert_eq!(parse(br#"{"ok":false,"error":"x"}"#), None);
        // a refused write still carries the state
        assert_eq!(parse(br#"{"ok":false,"error":"x","data":{"state":"off","on":false}}"#).unwrap().state, "off");
    }
}
