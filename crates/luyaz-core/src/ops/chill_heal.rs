//! 1217-H1 / H2: after the exit check says an exit is broken, test the one node it ends at and, if
//! that is what is broken, make mihomo look again. Never restarts anything (a restart drops every
//! client's connections) and never moves what the owner pinned.
//!
//! What mihomo v1.19.31 does (read from the source, `adapter/adapter.go`, `hub/route/*.go`,
//! `adapter/outboundgroup/urltest.go`):
//! - A subscription node is not in `/proxies` (only in `/providers/proxies`), so its single-node
//!   test is `GET /providers/proxies/{provider}/{node}/healthcheck?url=&timeout=`: the route is
//!   `getProxyDelay`, the same handler as `/proxies/{name}/delay`. It runs `Proxy.URLTest`, which
//!   on every finish stores alive + history for the node and again under that URL. The url-test
//!   groups here have no `url:`, so their test URL is `DefaultTestURL`
//!   (`https://www.gstatic.com/generate_204`) = [`ch::PROBE_URL`]: our single test lands in the
//!   very record the group's `fast()` reads (`AliveForTestUrl`, `LastDelayForTestUrl`).
//! - `fast()` is memoised for 10 s (`fastSingle`), so the group's `now` is read 11 s after.
//! - A pinned node (`fixed` in the group's JSON, set by PUT on the url-test group) is honoured only
//!   while it is alive for the test URL; once dead, `fast()` falls through to the fastest alive
//!   node by itself, without clearing `fixed`. We never PUT/DELETE a group.
//! - `/providers/proxies/{provider}/healthcheck` re-tests that provider's nodes; it changes no
//!   selection and no `fixed`.
//! - NOT used: `/group/{name}/delay` (tests every member and, in M1's findings, clears what the
//!   owner pinned).

use super::chill::{auth, client, mihomo, secret};
use luyaz_api::chill as ch;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One test per node in this long (probe slots are 10 min apart; a hair less so every slot can act).
pub const COOLDOWN: Duration = Duration::from_secs(540);
/// url-test's memo is 10 s.
const SETTLE: Duration = Duration::from_secs(11);
const NODE_TEST_MS: u64 = 5000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hop {
    pub name: String,
    pub kind: String,
    pub now: String,
    pub fixed: String,
}

pub fn hop_from(name: &str, v: &Value) -> Hop {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Hop {
        name: name.to_string(),
        kind: s("type"),
        now: s("now"),
        fixed: s("fixed"),
    }
}

/// Where a group ends: the groups on the way (each with a `now`) and the node at the end.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exit {
    pub groups: Vec<Hop>,
    pub leaf: String,
    /// the leaf's own `/proxies` entry (`type`), None = a subscription node (only in providers)
    pub leaf_kind: Option<String>,
}

/// What to do about an exit that is broken.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// nothing to test or move (DIRECT, a fallback/balance group, no exit)
    Skip,
    /// the owner chose this node (pinned in the url-test group, or picked in a select group)
    Pinned { node: String },
    /// test this node, then let mihomo re-choose
    Test { group: String, node: String },
}

pub fn plan(ex: &Exit) -> Plan {
    let Some(parent) = ex.groups.last() else {
        return Plan::Skip;
    };
    if ex.leaf.is_empty() {
        return Plan::Skip;
    }
    if let Some(k) = &ex.leaf_kind
        && matches!(
            k.as_str(),
            "Direct" | "Reject" | "RejectDrop" | "Pass" | "Compatible"
        )
    {
        return Plan::Skip;
    }
    match parent.kind.as_str() {
        "URLTest" if parent.fixed.is_empty() => Plan::Test {
            group: parent.name.clone(),
            node: ex.leaf.clone(),
        },
        "URLTest" | "Selector" => Plan::Pinned {
            node: ex.leaf.clone(),
        },
        _ => Plan::Skip,
    }
}

/// Follow `now` from `start` (at most 6 groups). None = mihomo did not answer for `start`, or a loop.
pub async fn exit_chain(start: &str) -> Option<Exit> {
    let mut ex = Exit::default();
    let mut name = start.to_string();
    for _ in 0..7 {
        match api_get(&format!("/proxies/{}", ch::enc(&name)), 3).await {
            Ok((200, v)) => {
                let h = hop_from(&name, &v);
                if h.now.is_empty() {
                    ex.leaf = name;
                    ex.leaf_kind = Some(h.kind);
                    return Some(ex);
                }
                if ex.groups.iter().any(|g| g.name == h.name) {
                    return None;
                }
                name = h.now.clone();
                ex.groups.push(h);
            }
            // a subscription node: not in /proxies
            Ok((404, _)) if !ex.groups.is_empty() => {
                ex.leaf = name;
                return Some(ex);
            }
            _ => return None,
        }
    }
    None
}

/// The AI exit needs its own check only when it does not end where the main one does.
pub fn distinct(main: &Exit, ai: &Exit) -> bool {
    !ai.leaf.is_empty() && main.leaf != ai.leaf
}

fn cooled(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= COOLDOWN)
}

fn ledger() -> &'static Mutex<HashMap<String, Instant>> {
    static L: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// What came of it, for the log and for `why`.
#[derive(Clone, Debug, PartialEq)]
pub enum Healed {
    Skipped,
    /// the owner's pinned/picked node is the broken one: not moved
    Pinned(String),
    Cooling,
    /// mihomo moved the group off the node
    Moved {
        from: String,
        to: String,
    },
    /// the node answers its own check: the break is not the node
    NodeAlive(String),
    /// still on a dead node: its provider was asked to re-test everything
    Refreshed {
        node: String,
        provider: String,
    },
    NoAnswer,
}

impl Healed {
    /// A line for the incident, (zh, en); None when there is nothing the owner should know.
    pub fn said(&self) -> Option<(String, String)> {
        match self {
            Healed::Pinned(n) => Some((
                format!("你选定的节点 {n} 不通，没有自动挪"),
                format!("the node you chose, {n}, is not working; left where it is"),
            )),
            Healed::Moved { from, to } => Some((
                format!("已自动换节点：{from} → {to}"),
                format!("switched node: {from} → {to}"),
            )),
            Healed::Refreshed { node, .. } => Some((
                format!("节点 {node} 测试不通，已让订阅重新测速"),
                format!("node {node} fails its check; subscription re-tested"),
            )),
            _ => None,
        }
    }
}

/// The repair for the exit that starts at `start` (🚀 or 🤖 AI); call it when that exit's verdict
/// is broken. At most one node test per node per [`COOLDOWN`].
pub async fn heal(start: &str) -> Healed {
    let Some(ex) = exit_chain(start).await else {
        return Healed::NoAnswer;
    };
    let (group, node) = match plan(&ex) {
        Plan::Skip => return Healed::Skipped,
        Plan::Pinned { node } => return Healed::Pinned(node),
        Plan::Test { group, node } => (group, node),
    };
    {
        let Ok(mut l) = ledger().lock() else {
            return Healed::NoAnswer;
        };
        let now = Instant::now();
        if !cooled(l.get(&node).copied(), now) {
            return Healed::Cooling;
        }
        l.insert(node.clone(), now);
    }
    let provider = if ex.leaf_kind.is_some() {
        None
    } else {
        match api_get("/providers/proxies", 8).await {
            Ok((200, all)) => match ch::node_providers(&all).get(&node) {
                Some(p) => Some(p.clone()),
                None => return Healed::NoAnswer,
            },
            _ => return Healed::NoAnswer,
        }
    };
    let test = match &provider {
        Some(p) => format!(
            "/providers/proxies/{}/{}/healthcheck?url={}&timeout={NODE_TEST_MS}",
            ch::enc(p),
            ch::enc(&node),
            ch::enc(ch::PROBE_URL)
        ),
        None => format!(
            "/proxies/{}/delay?url={}&timeout={NODE_TEST_MS}",
            ch::enc(&node),
            ch::enc(ch::PROBE_URL)
        ),
    };
    let alive = match api_get(&test, 8).await {
        Ok((200, v)) => v
            .get("delay")
            .and_then(Value::as_u64)
            .is_some_and(|d| d > 0),
        Ok(_) => false,
        Err(_) => return Healed::NoAnswer,
    };
    if alive {
        return Healed::NodeAlive(node);
    }
    tokio::time::sleep(SETTLE).await;
    if let Some(now) = group_now(&group).await
        && now != node
    {
        return Healed::Moved {
            from: node,
            to: now,
        };
    }
    let Some(p) = provider else {
        return Healed::NoAnswer;
    };
    // blocks until the provider has tested every node it has (can be a minute)
    let _ = api_get(
        &format!("/providers/proxies/{}/healthcheck", ch::enc(&p)),
        90,
    )
    .await;
    tokio::time::sleep(SETTLE).await;
    match group_now(&group).await {
        Some(now) if now != node => Healed::Moved {
            from: node,
            to: now,
        },
        _ => Healed::Refreshed { node, provider: p },
    }
}

async fn group_now(group: &str) -> Option<String> {
    match api_get(&format!("/proxies/{}", ch::enc(group)), 3).await {
        Ok((200, v)) => v.get("now").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// GET to mihomo with its own timeout: (status, body as JSON or Null).
async fn api_get(path: &str, secs: u64) -> Result<(u16, Value), String> {
    let r = auth(
        client(Duration::from_secs(secs))?.get(format!("{}{path}", mihomo())),
        &secret(),
    )
    .send()
    .await
    .map_err(|e| format!("mihomo: {e}"))?;
    let code = r.status().as_u16();
    let b = r.bytes().await.map_err(|e| format!("mihomo: {e}"))?;
    Ok((code, serde_json::from_slice(&b).unwrap_or(Value::Null)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hop(name: &str, kind: &str, now: &str, fixed: &str) -> Hop {
        Hop {
            name: name.into(),
            kind: kind.into(),
            now: now.into(),
            fixed: fixed.into(),
        }
    }
    fn ex(groups: Vec<Hop>, leaf: &str, kind: Option<&str>) -> Exit {
        Exit {
            groups,
            leaf: leaf.into(),
            leaf_kind: kind.map(str::to_string),
        }
    }

    #[test]
    fn hop_reads_type_now_and_fixed() {
        let h = hop_from(
            "g",
            &json!({"type":"URLTest","now":"n1","fixed":"n1","all":[]}),
        );
        assert_eq!(h, hop("g", "URLTest", "n1", "n1"));
        assert_eq!(hop_from("g", &json!({})), hop("g", "", "", ""));
    }

    #[test]
    fn an_unpinned_url_test_group_is_tested() {
        let e = ex(
            vec![
                hop("🚀", "Selector", "🇯🇵", ""),
                hop("🇯🇵", "URLTest", "jp1", ""),
            ],
            "jp1",
            None,
        );
        assert_eq!(
            plan(&e),
            Plan::Test {
                group: "🇯🇵".into(),
                node: "jp1".into()
            }
        );
    }

    #[test]
    fn what_the_owner_chose_is_left_alone() {
        let pinned = ex(vec![hop("🇯🇵", "URLTest", "jp1", "jp1")], "jp1", None);
        assert_eq!(plan(&pinned), Plan::Pinned { node: "jp1".into() });
        // pinned node dead: mihomo shows another `now` but `fixed` is still set: still the owner's call
        let bypassed = ex(vec![hop("🇯🇵", "URLTest", "jp2", "jp1")], "jp2", None);
        assert_eq!(plan(&bypassed), Plan::Pinned { node: "jp2".into() });
        let manual = ex(
            vec![
                hop("🚀", "Selector", "🎯", ""),
                hop("🎯", "Selector", "x", ""),
            ],
            "x",
            None,
        );
        assert_eq!(plan(&manual), Plan::Pinned { node: "x".into() });
    }

    #[test]
    fn nothing_to_test_at_direct_or_a_fallback_group() {
        let direct = ex(
            vec![hop("🚀", "Selector", "DIRECT", "")],
            "DIRECT",
            Some("Direct"),
        );
        assert_eq!(plan(&direct), Plan::Skip);
        assert_eq!(
            plan(&ex(vec![hop("g", "Fallback", "a", "")], "a", None)),
            Plan::Skip
        );
        assert_eq!(plan(&Exit::default()), Plan::Skip);
    }

    #[test]
    fn ai_is_checked_on_its_own_only_when_it_ends_elsewhere() {
        let jp = hop("🇯🇵", "URLTest", "jp1", "");
        let main = ex(
            vec![hop("🚀", "Selector", "🇯🇵", ""), jp.clone()],
            "jp1",
            None,
        );
        let same = ex(vec![hop("🤖 AI", "Selector", "🇯🇵", ""), jp], "jp1", None);
        let other = ex(
            vec![
                hop("🤖 AI", "Selector", "🇹🇼", ""),
                hop("🇹🇼", "URLTest", "tw1", ""),
            ],
            "tw1",
            None,
        );
        assert!(!distinct(&main, &same));
        assert!(distinct(&main, &other));
        let direct_main = ex(
            vec![hop("🚀", "Selector", "DIRECT", "")],
            "DIRECT",
            Some("Direct"),
        );
        assert!(
            distinct(&direct_main, &other),
            "main DIRECT: AI is its own exit"
        );
    }

    #[test]
    fn one_test_per_node_per_cooldown() {
        let t0 = Instant::now();
        assert!(cooled(None, t0));
        assert!(!cooled(Some(t0), t0 + Duration::from_secs(60)));
        assert!(cooled(Some(t0), t0 + COOLDOWN));
    }

    #[test]
    fn what_the_owner_is_told() {
        assert!(
            Healed::Pinned("jp1".into())
                .said()
                .unwrap()
                .0
                .contains("没有自动挪")
        );
        let moved = Healed::Moved {
            from: "a".into(),
            to: "b".into(),
        };
        assert!(moved.said().unwrap().1.contains("a → b"));
        assert!(Healed::Cooling.said().is_none());
        assert!(Healed::NodeAlive("n".into()).said().is_none());
    }
}
