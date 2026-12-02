//! The single-slot unit's ICCID when `get_sim_info` leaves `sim_iccid` empty.
//!
//! Main device, 12-01: after a card change (a removable eUICC) the stack read the new IMSI
//! and `sim ready` while `sim_iccid` stayed empty for over 20 minutes; the stock
//! `zwrt_zte_mdm.api get_card_iccid` answered the right ICCID then. Without an ICCID nothing
//! that is bound to a card can run (APN memory, the decision loop), and the card table kept the
//! previous card's. So that one case, and only it, asks `get_card_iccid`; the answer is kept
//! per IMSI. Dual-slot units are left as they are.

use std::future::Future;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

/// An answer is used this long for the same IMSI.
const KEEP: Duration = Duration::from_secs(300);
/// After an unusable answer, ask again no sooner than this.
const RETRY: Duration = Duration::from_secs(30);

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// The IMSI to ask for: a single-slot unit, the card ready, an IMSI read, no ICCID.
pub fn wanted(sim: &Value) -> Option<&str> {
    let imsi = text(sim, "sim_imsi");
    (!crate::cards::dual_unit(sim)
        && text(sim, "sim_states").eq_ignore_ascii_case("sim ready")
        && text(sim, "sim_iccid").is_empty()
        && !imsi.is_empty())
    .then_some(imsi)
}

/// `get_card_iccid`'s reply → the ICCID as the card has it (the pad F kept, like `sim_iccid`).
pub fn parse(reply: &Value) -> Option<String> {
    let id = text(reply, "sim_iccid");
    let digits = id.trim_end_matches(['F', 'f']);
    ((18..=22).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| id.to_string())
}

#[derive(Default)]
pub struct Cache(Mutex<Option<(String, Option<String>, Instant)>>);

/// What the cache says for an IMSI.
#[derive(Debug, PartialEq)]
enum Held {
    Use(String),
    /// asked a moment ago, nothing usable
    Wait,
    Ask,
}

impl Cache {
    fn held(&self, imsi: &str, now: Instant) -> Held {
        let g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match &*g {
            Some((i, id, at)) if i == imsi => {
                let age = now.saturating_duration_since(*at);
                match id {
                    Some(id) if age < KEEP => Held::Use(id.clone()),
                    None if age < RETRY => Held::Wait,
                    _ => Held::Ask,
                }
            }
            _ => Held::Ask,
        }
    }

    /// Fill `sim.sim_iccid` when [`wanted`]; `read` = one `get_card_iccid` call.
    pub async fn fill<F, Fut>(&self, sim: &mut Value, now: Instant, read: F)
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Value, String>>,
    {
        let Some(imsi) = wanted(sim).map(str::to_string) else {
            return;
        };
        let id = match self.held(&imsi, now) {
            Held::Use(id) => Some(id),
            Held::Wait => None,
            Held::Ask => {
                let id = read().await.ok().as_ref().and_then(parse);
                *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some((imsi, id.clone(), now));
                id
            }
        };
        if let (Some(id), Some(o)) = (id, sim.as_object_mut()) {
            o.insert("sim_iccid".into(), Value::String(id));
        }
    }
}

/// The core's one cache.
pub fn global() -> &'static Cache {
    static C: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    C.get_or_init(Cache::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;

    const ID: &str = "8985200000000000002F";

    fn sim(iccid: &str, imsi: &str) -> Value {
        json!({"sim_iccid": iccid, "sim_imsi": imsi, "sim_states": "sim ready", "support_dual_sim": "0"})
    }

    async fn run(
        c: &Cache,
        mut s: Value,
        at: Instant,
        reply: Result<Value, String>,
        asks: &Cell<u32>,
    ) -> String {
        c.fill(&mut s, at, || {
            asks.set(asks.get() + 1);
            async { reply }
        })
        .await;
        s["sim_iccid"].as_str().unwrap_or("").to_string()
    }

    #[test]
    fn only_the_empty_iccid_of_a_ready_single_slot_card_is_asked() {
        assert_eq!(wanted(&sim("", "455010000000001")), Some("455010000000001"));
        assert_eq!(
            wanted(&sim("8985", "455010000000001")),
            None,
            "read already"
        );
        assert_eq!(wanted(&sim("", "")), None, "no identity at all");
        let mut s = sim("", "455010000000001");
        s["support_dual_sim"] = json!("1");
        assert_eq!(wanted(&s), None, "dual-slot units stay as they are");
        let mut s = sim("", "455010000000001");
        s["sim_states"] = json!("sim undetected");
        assert_eq!(wanted(&s), None);
    }

    #[test]
    fn replies() {
        assert_eq!(parse(&json!({"sim_iccid": ID})).as_deref(), Some(ID));
        for bad in [
            json!({}),
            json!({"sim_iccid": ""}),
            json!({"sim_iccid": "abc"}),
            json!({"sim_iccid": 5}),
        ] {
            assert_eq!(parse(&bad), None, "{bad}");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fills_keeps_per_imsi_and_paces_failures() {
        let (c, asks, t) = (Cache::default(), Cell::new(0), Instant::now());
        let ok = || Ok(json!({"sim_iccid": ID}));
        assert_eq!(run(&c, sim("", "1"), t, ok(), &asks).await, ID);
        assert_eq!(
            run(&c, sim("", "1"), t + KEEP / 2, Err("x".into()), &asks).await,
            ID
        );
        assert_eq!(asks.get(), 1, "kept for the same IMSI");
        // another IMSI: asked again; a failure fills nothing and is not repeated at once
        assert_eq!(run(&c, sim("", "2"), t, Err("x".into()), &asks).await, "");
        assert_eq!(run(&c, sim("", "2"), t + RETRY / 2, ok(), &asks).await, "");
        assert_eq!(asks.get(), 2);
        assert_eq!(run(&c, sim("", "2"), t + RETRY, ok(), &asks).await, ID);
        assert_eq!(asks.get(), 3);
        // an ICCID already read is never overwritten
        assert_eq!(
            run(&c, sim("89850000000000000001", "2"), t, ok(), &asks).await,
            "89850000000000000001"
        );
        assert_eq!(asks.get(), 3);
    }
}
