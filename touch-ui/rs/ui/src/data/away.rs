//! What happened while the screen was dark, for the lock's 「离开」 line (1217-P2): luyaz-core's
//! `GET /v2/timeline/away?s=<seconds>` (core 1.145) → `{ok, data: {available, clock_trusted,
//! items: [{kind, n, text_zh, text_en, tone}]}}`, worst first. One read per wake of the lock
//! after [`AWAY_MIN_S`] dark; nothing is read in the dark. An older core (404), no clock or no
//! reply: no items (the line still says what the screen knows itself, SMS and battery).
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::core_api::CoreApi;
use super::util::{jstr, jtrue, mono_ms};
use crate::json;
use crate::lang;
use crate::logic::{NET_BAD, NET_NEUTRAL, NET_OK, NET_WARN};
use ui_model::{away_item_t, away_t};

/// a shorter absence says nothing
pub const AWAY_MIN_S: i64 = 600;
/// a failed read is tried again while the lock is up (it is for 8 s)
const RETRY_MS: i64 = 2000;
const IO_MS: i32 = 1500;
const RESP_MAX: usize = 8192;

/// The items in a reply; None when there is no answer to keep.
pub fn parse(body: &[u8]) -> Option<Vec<away_item_t>> {
    let d = json::get(body, "data", RESP_MAX)?;
    if !jtrue(&d, "available") || !jtrue(&d, "clock_trusted") {
        return Some(Vec::new());
    }
    let arr = json::get(&d, "items", RESP_MAX).filter(|a| a.first() == Some(&b'['))?;
    let en = lang::is_en();
    let (mut out, mut p) = (Vec::new(), 0);
    while let Some((e, np)) = json::arr_next(&arr, p, 1024) {
        p = np;
        let (zh, en_t) = (jstr(&e, "text_zh", 160), jstr(&e, "text_en", 160));
        let text = if en && !en_t.is_empty() { en_t } else { zh };
        if text.is_empty() {
            continue;
        }
        let tone = match jstr(&e, "tone", 12).as_str() {
            "ok" => NET_OK,
            "warn" => NET_WARN,
            "bad" => NET_BAD,
            _ => NET_NEUTRAL,
        };
        out.push(away_item_t { text, tone });
    }
    Some(out)
}

/// Which wake asks: away since (boot seconds) and the wake itself; `since` 0 = nobody.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ask {
    pub since: i64,
    pub wake: i64,
    /// how long that is now (s)
    pub span: i64,
}

#[derive(Default, Clone)]
pub struct Away {
    now: Option<away_t>,
    /// the wake that was answered
    done: (i64, i64),
    last_try: i64,
}

impl Away {
    /// true = what it shows changed.
    pub fn poll(&mut self, agent: &mut CoreApi, a: Ask) -> bool {
        let t = mono_ms();
        if a.since == 0 || self.done == (a.since, a.wake) || (self.last_try != 0 && t - self.last_try < RETRY_MS) {
            return false;
        }
        self.last_try = t;
        let (code, b) = agent.api_ms("GET", &format!("/timeline/away?s={}", a.span), None, RESP_MAX, IO_MS);
        if code == 0 || code >= 500 {
            return false;
        }
        self.done = (a.since, a.wake);
        let got = Some(away_t { since: a.since, items: b.filter(|_| code == 200).and_then(|b| parse(&b)).unwrap_or_default() });
        if got == self.now {
            return false;
        }
        self.now = got;
        true
    }

    pub fn get(&self) -> Option<&away_t> {
        self.now.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_items() {
        let b = r#"{"ok":true,"data":{"available":true,"clock_trusted":true,"items":[{"kind":"link_down","n":2,"text_zh":"蜂窝断过 2 次","text_en":"link dropped ×2","tone":"bad"},{"kind":"scenario","n":1,"text_zh":"切到外出","text_en":"now 外出","tone":"neutral"}]}}"#;
        let v = parse(b.as_bytes()).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].text.as_str(), v[0].tone, v[1].tone), ("蜂窝断过 2 次", NET_BAD, NET_NEUTRAL));
        for none in [r#"{"ok":true,"data":{"available":false}}"#, r#"{"ok":true,"data":{"available":true,"clock_trusted":false,"items":[]}}"#] {
            assert_eq!(parse(none.as_bytes()), Some(vec![]));
        }
        assert!(parse(b"nonsense").is_none());
    }
}
