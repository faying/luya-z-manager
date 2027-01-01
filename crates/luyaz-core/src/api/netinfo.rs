//! GET `/api/netinfo[?lite=1[&apn=1][&clients=1]]` for the touch screen,
//! assembled by u60-api's `netinfo::page` as the agent assembles it.
//!
//! Where each piece comes from while the agent still runs everything (the shadow period):
//! - the exits (`direct`, and `proxy` while CHILL runs): the agent's lookups, from the file it
//!   writes after every refresh pass (`/tmp/netinfo-exits.json`); u60d never asks the outside
//!   services itself
//! - operators, roaming, network type, data: `nwinfo_get_netinfo`, the SIM (u60d's own `sim`
//!   block, one `get_sim_info` read when it is not fresh) and `get_wwaniface`, read in a refresh
//!   pass at most every 10 s and only because someone asked (the agent's `local_snapshot`)
//! - selection: only what `nwinfo_get_netinfo` reports (`net_select_mode`); no `AT+COPS?` here,
//!   the AT port is the agent's and the write layer's
//! - clients: `iw` station dumps and the lease file, only while a page showing them was asked for in
//!   the last minute
//! - scenes: the engine's files, rendered by the shared picker
//! - apn (full read or `apn=1`): the four `zwrt_apn_object` reads and the agent's pick file
//! - guard, scan, `apn.switching`/`switch_error`: u60d's own writes (super::ops), idle
//!   while the writes are off; while the agent registers or searches, the two replies differ there
//! - neighbors: the fixed `unsupported` block (the vendor scan drops data)

use axum::{
    extract::{RawQuery, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use luyaz_api::netinfo as ni;
use luyaz_policy::scenario as sc;

use super::{Compat, reply};

/// The agent's PASS_MIN_GAP.
const PASS_MIN_GAP: i64 = 10;
/// A page showing per-client traffic counts as open this long after its last read.
const CLIENTS_WANTED: i64 = 60;

fn now() -> i64 {
    super::home::now_unix() as i64
}

#[derive(Default)]
struct Cached {
    local: Value,
    selection: Option<&'static str>,
    selection_at: i64,
    clients: Vec<Value>,
    clients_prev: ni::Counters,
    clients_at: i64,
    /// the `neighbors` block (Null before the first pass)
    neighbors: Value,
}

/// What the refresh pass leaves for the requests, and the writes in progress (the agent's `Inner`).
#[derive(Default)]
pub struct NetCache {
    cached: Mutex<Cached>,
    refreshing: AtomicBool,
    last_pass: AtomicI64,
    last_full: AtomicI64,
    last_clients: AtomicI64,
    /// search, register and its guard, back to automatic (super::ops; idle with writes off)
    pub(super) ops: Mutex<ni::Ops>,
    /// the APN switch running in the background, and why the last one failed
    pub(super) apn_switching: AtomicBool,
    /// an `apn_use` switch is in its trial (u60d's transaction): the per-card pick is written only
    /// once it passes (second phase O4), and the card watcher keeps off meanwhile
    pub(super) apn_trial: AtomicBool,
    /// the roaming guard is in a round (`super::roam_guard`): the card watcher keeps off
    pub(super) roam_round: AtomicBool,
    /// a registration-recovery try is running or being put back (`super::reg_recovery`): the
    /// card watcher and the roaming guard keep off (its manual select is ours, not the owner's)
    pub(super) reg_round: AtomicBool,
    /// an early redial is running (`super::stall_redial`): the others keep off
    pub(super) stall_round: AtomicBool,
    /// the last IMSI and the home network it gave
    pub(super) home_net: Mutex<(String, String)>,
    /// the op_id of the latest `apn_use` switch (an older task ending later leaves its state alone)
    pub(super) apn_current: Mutex<String>,
    apn_err: Mutex<String>,
    /// the last good `zwrt_apn_object` reads (mode, at_cid, auto, manual) and when: each read
    /// logs about 8 lines to key.log, and the 蜂窝 tab polled them every 5 s, which rolled the
    /// bearer lines (QCI/AMBR) out of the log within hours (10-22)
    apn_reads: Mutex<Option<(i64, [Value; 4])>>,
    /// one redial at a time
    pub(super) dial: tokio::sync::Mutex<()>,
}

impl NetCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Cached> {
        self.cached.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A write settled the selection mode: show it, and let the next read refresh at once.
    pub(super) fn selected(&self, mode: &'static str, at: i64) {
        let mut g = self.lock();
        g.selection = Some(mode);
        g.selection_at = at;
        drop(g);
        self.last_pass.store(0, Ordering::SeqCst);
    }

    pub(super) fn apn_error(&self, e: &str) {
        *self.apn_err.lock().unwrap_or_else(|e| e.into_inner()) = e.to_string();
    }

    /// Drops the cached APN reads: an APN switch started or ended.
    pub(super) fn apn_changed(&self) {
        self.apn_reads.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// How long the APN reads are reused; a switch drops them at once.
const APN_READS_TTL: i64 = 60;

/// `iw` on every AP interface (the agent's `wifi_stations`): bounded per call and single-flight
/// (resilience audit R6, see `luyaz_api::netinfo::iw`). Blocking.
pub fn wifi_stations() -> Vec<ni::Station> {
    ni::iw::stations()
}

/// The SIM's (state, imsi): u60d's `sim` block when fresh, else one direct read (the agent's
/// `sim_state_imsi`, with u60d's own block in place of the agent's subscription).
async fn sim_state_imsi(c: &Compat) -> (String, String) {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    if let Some(b) = c
        .src
        .hub
        .as_ref()
        .and_then(|h| h.view("sim"))
        .filter(|v| !v.stale)
    {
        return (s(&b.data, "state"), s(&b.data, "imsi"));
    }
    let sim = (c.src.ubus)("zwrt_zte_mdm.api", "get_sim_info", json!({}))
        .await
        .unwrap_or(Value::Null);
    sim_state_imsi_raw(&sim)
}

/// State and IMSI of the card data is on: `sim_*` are always slot 1, slot 2 is in `sim2_*`.
fn sim_state_imsi_raw(sim: &Value) -> (String, String) {
    let slot2 = crate::project::snapshot::data_on_slot2(sim);
    let card = |k| crate::project::snapshot::card_field(sim, slot2, k);
    (card("sim_states"), card("sim_imsi"))
}

/// One refresh pass (the agent's `refresh_pass` without the lookups and the AT read).
async fn refresh(c: Compat) {
    /// Lets the next request start a pass even if this one panics.
    struct Done(Arc<NetCache>);
    impl Drop for Done {
        fn drop(&mut self) {
            self.0.refreshing.store(false, Ordering::SeqCst);
        }
    }
    let _done = Done(c.net.clone());
    let t = now();
    // someone is looking: whoever owns `exits` (the agent, or u60d's `exits.rs`) looks them up
    // into EXITS_FILE while this is fresh
    let _ = std::fs::write(c.path(ni::EXITS_WANTED), b"");
    let net = (c.src.ubus)("zte_nwinfo_api", "nwinfo_get_netinfo", json!({}))
        .await
        .unwrap_or(Value::Null);
    let (sim_state, imsi) = sim_state_imsi(&c).await;
    let wwan = (c.src.ubus)(
        "zwrt_data",
        "get_wwaniface",
        json!({"source_module": "zte_topsw_data", "cid": 1}),
    )
    .await
    .unwrap_or(Value::Null);
    let (snap, sel) = ni::local_json(&net, &sim_state, &imsi, &wwan);
    // a uci read that fails keeps the last block
    let nbr = super::neighbors::read_raw(&c)
        .await
        .ok()
        .map(|raw| super::neighbors::block(&super::neighbors::report(&net, &raw), t));
    {
        let mut g = c.net.lock();
        g.local = snap;
        if let Some(b) = nbr {
            g.neighbors = b;
        }
        if let Some(sel) = sel {
            g.selection = Some(sel);
            g.selection_at = now();
        }
    }
    let n = &c.net;
    let wanted = t - n
        .last_full
        .load(Ordering::SeqCst)
        .max(n.last_clients.load(Ordering::SeqCst))
        < CLIENTS_WANTED;
    if wanted {
        let (c2, leases) = (c.clone(), c.path(ni::LEASES));
        let fresh = tokio::task::spawn_blocking(move || {
            let leases = ni::parse_leases(&std::fs::read_to_string(leases).unwrap_or_default());
            let prev = c2.net.lock().clients_prev.clone();
            ni::clients_list((c2.src.stations)(), &leases, &prev, t)
        })
        .await;
        if let Ok((list, next)) = fresh {
            let mut g = c.net.lock();
            g.clients = list;
            g.clients_prev = next;
            g.clients_at = t;
        }
    }
}

fn read_json(c: &Compat, p: &str) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(c.path(p)).ok()?).ok()
}

/// The picker from the engine's files (the agent's `picker_try`).
fn scenes(c: &Compat) -> Value {
    use super::status::{
        SCENARIO_CONFIG, SCENARIO_DISABLED, SCENARIO_PIN, SCENARIO_STATE, TAKEOVER_FILE,
    };
    let read = |p: &str| std::fs::read_to_string(c.path(p)).ok();
    let cfg: sc::Config = read(SCENARIO_CONFIG)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let st: sc::RunState = read(SCENARIO_STATE)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let pin = read(SCENARIO_PIN)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let bodies: Vec<Vec<Option<Value>>> = cfg
        .scenarios
        .iter()
        .map(|s| {
            s.actions
                .iter()
                .map(|a| a.action.body.as_ref().map(Value::from))
                .collect()
        })
        .collect();
    let views: Vec<luyaz_api::scenario::Scene> = cfg
        .scenarios
        .iter()
        .zip(&bodies)
        .map(|(s, b)| luyaz_api::scenario::Scene {
            id: &s.id,
            name: &s.name,
            inhibit_sleep: s.inhibit_sleep,
            abroad: sc::is_abroad(s),
            when: match &s.detect {
                sc::Detect::Ssid { entries } => {
                    luyaz_api::scenario::When::Ssid(entries.iter().map(|e| e.ssid.as_str()).collect())
                }
                sc::Detect::Mcc { mccs } => luyaz_api::scenario::When::Mcc(mccs),
                sc::Detect::Abroad => luyaz_api::scenario::When::Abroad,
                sc::Detect::Manual => luyaz_api::scenario::When::Manual,
                sc::Detect::Fallback => luyaz_api::scenario::When::Fallback,
            },
            does: s
                .actions
                .iter()
                .zip(b)
                .map(|(a, body)| luyaz_api::scenario::Does {
                    path: &a.action.path,
                    body: body.as_ref(),
                })
                .collect(),
        })
        .collect();
    luyaz_api::scenario::picker(
        !c.path(SCENARIO_DISABLED).exists(),
        &st.current,
        pin,
        c.path(TAKEOVER_FILE).exists(),
        &views,
        &cfg.home_mcc,
    )
}

/// The four `zwrt_apn_object` reads (the auto list for the data card's slot).
async fn read_apn(c: &Compat) -> Result<(Value, Value, Value, Value), String> {
    let call = |m: &'static str, a: Value| (c.src.ubus)("zwrt_apn_object", m, a);
    match call("get_apn_mode", json!({})).await {
        Err(e) => Err(e),
        Ok(mode) => Ok((
            mode,
            call("get_apn_at_cid", json!({"cid": 1}))
                .await
                .unwrap_or(Value::Null),
            call("get_auto_apn_list", super::ops::auto_apn_args(c).await)
                .await
                .unwrap_or(Value::Null),
            call("get_manu_apn_list", json!({}))
                .await
                .unwrap_or(Value::Null),
        )),
    }
}

/// The `apn` block (the agent's `apn_read`); nothing switches here yet (8d).
async fn apn(c: &Compat) -> Value {
    let switching = c.net.apn_switching.load(Ordering::SeqCst);
    let t = now();
    let hit = (!switching)
        .then(|| c.net.apn_reads.lock().unwrap_or_else(|e| e.into_inner()).clone())
        .flatten()
        .filter(|(at, _)| t - *at >= 0 && t - *at < APN_READS_TTL)
        .map(|(_, r)| r);
    let reads = match hit {
        Some([mode, at, auto, manu]) => Ok((mode, at, auto, manu)),
        None => {
            let reads = read_apn(c).await;
            if let Ok((m, a, au, ma)) = &reads {
                *c.net.apn_reads.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((t, [m.clone(), a.clone(), au.clone(), ma.clone()]));
            }
            reads
        }
    };
    let iccid = super::ops::current_iccid(c).await;
    let store = read_json(c, ni::APN_PICK_STORE).unwrap_or(Value::Null);
    let (picked, notice) = ni::apn_pick_view(&store, &iccid, now() as u64);
    let err = c
        .net
        .apn_err
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut block = ni::apn_block(
        reads,
        picked,
        notice,
        c.net.apn_switching.load(Ordering::SeqCst),
        &err,
    );
    // the roaming guard's switch and this card's per-network memories
    if c.writes
        && let Some(o) = block.as_object_mut()
    {
        o.insert("roam".into(), super::roam_guard::view(c, &iccid).await);
    }
    block
}

/// GET /api/netinfo
pub async fn get(State(c): State<Compat>, RawQuery(query): RawQuery) -> Response {
    let q = ni::Query::parse(query.as_deref().unwrap_or(""));
    let t = now();
    let n = &c.net;
    if !q.lite {
        n.last_full.store(t, Ordering::SeqCst);
    }
    if q.clients {
        n.last_clients.store(t, Ordering::SeqCst);
    }
    if t - n.last_pass.load(Ordering::SeqCst) >= PASS_MIN_GAP
        && !n.refreshing.swap(true, Ordering::SeqCst)
    {
        n.last_pass.store(t, Ordering::SeqCst);
        tokio::spawn(refresh(c.clone()));
    }
    let apn = if q.wants_apn() {
        apn(&c).await
    } else {
        Value::Null
    };
    let c2 = c.clone();
    let files = tokio::task::spawn_blocking(move || {
        let exits = read_json(&c2, ni::EXITS_FILE).unwrap_or(Value::Null);
        let chill_on = read_json(&c2, luyaz_api::chill::CHILL_STATE).and_then(|v| {
            v.get("state")
                .and_then(Value::as_str)
                .map(|s| s == "running")
        }) == Some(true);
        (exits, chill_on, scenes(&c2))
    })
    .await;
    let Ok((exits, chill_on, scenes)) = files else {
        return reply(500, json!({"ok": false, "error": "internal error"}));
    };
    let _ = chill_on; // read only by the CHILL lines (the public build has none)
    let (guard, scan) = {
        let o = n.ops.lock().unwrap_or_else(|e| e.into_inner());
        (o.guard.json(), o.scan.json())
    };
    let g = n.lock();
    let data = ni::page(ni::Page {
        now: t,
        direct: exits["direct"].clone(),
        proxy: if chill_on {
            exits["proxy"].clone()
        } else {
            Value::Null
        },
        chill_running: chill_on,
        selection: g.selection,
        selection_at: g.selection_at,
        guard,
        scan,
        neighbors: if g.neighbors.is_null() {
            ni::neighbors_json("not_reported", "", 0, &[])
        } else {
            g.neighbors.clone()
        },
        clients: &g.clients,
        clients_at: g.clients_at,
        scenes,
        apn,
        local: &g.local,
    });
    reply(200, json!({"ok": true, "data": data}))
}

#[cfg(test)]
mod slot_card_tests {
    use super::sim_state_imsi_raw;
    use serde_json::json;

    #[test]
    fn fallback_reads_the_data_card() {
        let mut sim = json!({"sim_states":"sim ready","sim_imsi":"208011234567890",
            "sim2_states":"sim ready","sim2_imsi":"460001234567890",
            "sim2_iccid":"89860000000000000000","current_sim_slot":"2"});
        assert_eq!(sim_state_imsi_raw(&sim).1, "460001234567890");
        sim["current_sim_slot"] = json!("1");
        assert_eq!(sim_state_imsi_raw(&sim).1, "208011234567890");
    }
}
