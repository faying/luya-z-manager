//! Scenario engine decisions.
//!
//! The host samples the surroundings (a Wi-Fi scan through a throwaway vdev, the SIM's MCC),
//! decides which scenario holds, and applies its actions on entry. This module is the deciding
//! part: the config types, `validate`, `detect`, `decide` (hysteresis), `scan_interval`, the
//! restore-on-exit bookkeeping (`restore_key`, `restore_action`, `due_restores`), the MCC rule,
//! the Wi-Fi guard takeover clock, and `step`, which is one tick of the engine
//! after its inputs have been read. Applying (uci snapshots, `wifi_radio::apply`, routed HTTP
//! actions, rollback, the sleep daemon, the RTC alarm, files) stays in the host.
//!
//! Notes:
//! - Action bodies are [`Json`]; same text and serde shape as `serde_json::Value`.
//! - `takeover_state` takes monotonic seconds (`f64`).
//! - `scan_interval` takes `charging`; it does not read the charger.
//! - `step` returns what the tick decides; it does not do it; see its doc for what the host
//!   does at each point. The state change `switch_to` makes once `apply` has run is
//!   [`after_switch`], since only the host knows whether apply succeeded.
//! - The picker/description text (`describe_*`, `picker_*`, `name_en`) is presentation and
//!   lives elsewhere.

use std::collections::BTreeMap;

pub use crate::action::{Action, Json};

/// The scenario every failure and every boot falls back to.
pub const AWAY_ID: &str = "away";
/// The manual "all direct, abroad" scenario (`Detect::Manual`).
pub const ABROAD_DIRECT_ID: &str = "abroad_direct";
/// While pinned there are no scans; failed restores are retried this often.
pub const PIN_RETRY_SECS: i64 = 60;
/// The Wi-Fi guard's takeover is released after this much continuous running.
pub const TAKEOVER_HOLD_SECS: f64 = 600.0;
/// A scan that misses the current Wi-Fi-detected scenario is checked once more after this.
pub const MISS_RECHECK_DELAY_SECS: u64 = 3;
/// After this many consecutive scan failures, a scenario with Wi-Fi off is abandoned for away
/// (fail open: the device is the phone's only uplink).
pub const SCAN_FAILURES_BEFORE_FAIL_OPEN: u32 = 3;
/// Leaving a scenario with its APs down is in doubt (a blip held, or a switch in the making):
/// scan this often. The host ticks every 15 s, so this is every tick; with the APs down nobody
/// is disturbed by it.
pub const CONFIRM_SCAN_SECS: u64 = 15;
/// A scan that sees the current Wi-Fi scenario remembers this many of the strongest other
/// networks around it (its surroundings, [`RunState::neighbours`]).
pub const NEIGHBOURS_KEPT: usize = 16;
/// Fewer remembered neighbours than this is too little to judge the surroundings by.
pub const NEIGHBOURS_MIN: usize = 6;
/// A scan (both looks together) with fewer networks than this says nothing about the
/// surroundings: a lift, or a partial scan.
pub const SCAN_MIN_NETWORKS: usize = 8;

/// Paths a scenario is allowed to drive. An allow-list: eSIM, reboot, factory reset and
/// everything about the cellular network itself are absent on purpose.
/// `/api/device/thermal` is not here (the owner's decision): a read, not an
/// action, and u60d has no route for it; a config that still names it fails `validate`.
pub const ALLOWED_PATHS: &[&str] = &[
    "/api/wifi/radio",
    "/api/wifi/guest",
    "/api/services/chill/enable",
    "/api/services/chill/disable",
    "/api/services/chill/regions",
    "/api/services/chill/bypass",
    "/api/services/chill/exit",
    "/api/services/chill/ai-gate",
    "/api/device/power-save",
];

// ── configuration ───────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Params {
    pub scan_interval_home_secs: u64,
    pub scan_interval_away_battery_secs: u64,
    pub scan_interval_away_charging_secs: u64,
    /// Consecutive detections before entering a scenario.
    pub enter_hits: u32,
    /// Consecutive non-detections before leaving it.
    pub exit_misses: u32,
    /// A name-only network weaker than this does not count as "here".
    pub min_rssi_dbm: f64,
    /// Leaving a Wi-Fi-detected scenario: a scan whose best matching network (pinned or
    /// name-only alike) is weaker than this counts as a miss. A fading signal is walking away,
    /// and the device should take over while the Wi-Fi is already poor. Entering ignores it.
    #[cfg_attr(feature = "serde", serde(default = "default_leave_rssi"))]
    pub leave_rssi_dbm: f64,
    /// Last seen at least this strong and then gone from every scan: a router blip, not
    /// leaving (nobody walks out of a -40 dBm room between two scans).
    #[cfg_attr(feature = "serde", serde(default = "default_blip_strong"))]
    pub blip_strong_dbm: f64,
    /// How long such a blip is held: absent scans may switch only once this many seconds have
    /// passed since the networks were last seen (the held scans already count as misses, so the
    /// first absent scan after the hold switches). The hold ends at once when the surroundings
    /// have changed ([`Leave::Moved`]).
    #[cfg_attr(feature = "serde", serde(default = "default_blip_hold"))]
    pub blip_hold_secs: u64,
    /// Tailscale unreachable this long while the engine has the APs off: Wi-Fi comes back on
    /// (away) until Tailscale has been up for [`TAILNET_STABLE_SECS`]. 0 = never.
    #[cfg_attr(feature = "serde", serde(default = "default_tailnet_restore"))]
    pub tailnet_restore_secs: u64,
}

fn default_leave_rssi() -> f64 {
    -72.0
}
fn default_blip_strong() -> f64 {
    -60.0
}
fn default_blip_hold() -> u64 {
    120
}
fn default_tailnet_restore() -> u64 {
    600
}

impl Default for Params {
    fn default() -> Self {
        Params {
            scan_interval_home_secs: 60,
            scan_interval_away_battery_secs: 300,
            scan_interval_away_charging_secs: 60,
            enter_hits: 2,
            exit_misses: 2,
            min_rssi_dbm: -70.0,
            leave_rssi_dbm: default_leave_rssi(),
            blip_strong_dbm: default_blip_strong(),
            blip_hold_secs: default_blip_hold(),
            tailnet_restore_secs: default_tailnet_restore(),
        }
    }
}

/// One network that means "I am here".
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SsidEntry {
    pub ssid: String,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub bssid: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "type", rename_all = "snake_case"))]
pub enum Detect {
    /// Any listed network nearby and strong enough.
    Ssid { entries: Vec<SsidEntry> },
    /// The SIM's home MCC (IMSI), never the serving cell's, is one of these.
    Mcc { mccs: Vec<String> },
    /// Any known MCC that is not `home_mcc`; checked after every `Mcc` scenario.
    Abroad,
    /// Never matched by detection: only a pin enters it, and only while abroad (the SIM's MCC is
    /// not `home_mcc`); the host drops the pin when the MCC is home again.
    Manual,
    /// When nothing else matches.
    Fallback,
}

/// Read a value back after an action and compare it.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FieldCheck {
    pub path: String,
    pub pointer: String,
    pub equals: Json,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ScenarioAction {
    #[cfg_attr(feature = "serde", serde(flatten))]
    pub action: Action,
    /// uci keys read before acting (rollback, and telling the engine's writes from the user's).
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Vec::is_empty")
    )]
    pub snapshot: Vec<String>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub verify_job: Option<String>,
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub verify_field: Option<FieldCheck>,
    /// A failure is logged and the scenario still counts as applied. Never on Wi-Fi.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "std::ops::Not::not")
    )]
    pub best_effort: bool,
    /// Remember the value this action replaces and put it back on leaving.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub restore_on_exit: Option<RestoreOnExit>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RestoreOnExit {
    pub read_path: String,
    pub read_pointer: String,
    /// The body field that carries the saved value when putting it back.
    pub field: String,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Scenario {
    pub id: String,
    pub name: String,
    pub detect: Detect,
    #[cfg_attr(feature = "serde", serde(default))]
    pub actions: Vec<ScenarioAction>,
    /// Hold off the vendor sleep daemon while active (any scenario that turns the APs off).
    #[cfg_attr(feature = "serde", serde(default))]
    pub inhibit_sleep: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Config {
    pub version: u32,
    #[cfg_attr(feature = "serde", serde(default = "default_home_mcc"))]
    pub home_mcc: String,
    #[cfg_attr(feature = "serde", serde(default))]
    pub params: Params,
    #[cfg_attr(feature = "serde", serde(default))]
    pub scenarios: Vec<Scenario>,
}

impl Default for Config {
    /// No scenarios: an unconfigured engine does nothing at all.
    fn default() -> Self {
        Config {
            version: 1,
            home_mcc: default_home_mcc(),
            params: Params::default(),
            scenarios: Vec::new(),
        }
    }
}

impl Config {
    pub fn scenario(&self, id: &str) -> Option<&Scenario> {
        self.scenarios.iter().find(|s| s.id == id)
    }
}

fn default_home_mcc() -> String {
    "460".into()
}

pub const WIFI_KEYS: [&str; 2] = ["wireless.main_2g.disabled", "wireless.main_5g.disabled"];

pub fn wifi_action(on: bool) -> ScenarioAction {
    ScenarioAction {
        action: Action {
            method: "PUT".into(),
            path: "/api/wifi/radio".into(),
            body: Some(Json::obj([
                ("ap_2g", Json::from(on)),
                ("ap_5g", Json::from(on)),
            ])),
        },
        snapshot: WIFI_KEYS.iter().map(|k| k.to_string()).collect(),
        verify_job: None,
        verify_field: None,
        best_effort: false,
        restore_on_exit: None,
    }
}

/// The CHILL group the abroad scenario switches (device data: restore keys contain it).
pub const CHILL_MAIN_GROUP: &str = "🚀 节点选择";
pub const CHILL_STATUS: &str = "/api/services/chill";
pub const CHILL_ACTIVE: &str = "/data/region/active";
/// Key of the "switch CHILL back on when home" entry.
pub const CHILL_ON_KEY: &str = "chill-on-after-abroad";
/// Key of the "exit back to proxy when home" entry.
pub const CHILL_EXIT_KEY: &str = "chill-exit-after-abroad";

/// Set CHILL's main group, remembering what it was so it can be put back.
pub fn chill_main_group_action(member: &str) -> ScenarioAction {
    ScenarioAction {
        action: Action {
            method: "PUT".into(),
            path: "/api/services/chill/regions".into(),
            body: Some(Json::obj([
                ("group", Json::from(CHILL_MAIN_GROUP)),
                ("member", Json::from(member)),
            ])),
        },
        snapshot: Vec::new(),
        verify_job: None,
        verify_field: Some(FieldCheck {
            path: CHILL_STATUS.into(),
            pointer: CHILL_ACTIVE.into(),
            equals: Json::from(member),
        }),
        best_effort: true,
        restore_on_exit: Some(RestoreOnExit {
            read_path: CHILL_STATUS.into(),
            read_pointer: CHILL_ACTIVE.into(),
            field: "member".into(),
        }),
    }
}

/// The owner changed CHILL's exit abroad: home means proxy again.
pub fn chill_exit_restore(saved_at: i64) -> PendingRestore {
    PendingRestore {
        key: CHILL_EXIT_KEY.into(),
        action: ScenarioAction {
            action: Action {
                method: "PUT".into(),
                path: "/api/services/chill/exit".into(),
                body: Some(Json::obj([("state", Json::from("proxy"))])),
            },
            snapshot: Vec::new(),
            verify_job: None,
            verify_field: Some(FieldCheck {
                path: CHILL_STATUS.into(),
                pointer: "/data/exit".into(),
                equals: Json::from("proxy"),
            }),
            best_effort: true,
            restore_on_exit: None,
        },
        saved_at,
        while_abroad: true,
    }
}

/// The owner switched CHILL off abroad: switch it back on when home.
pub fn chill_on_restore(saved_at: i64) -> PendingRestore {
    PendingRestore {
        key: CHILL_ON_KEY.into(),
        action: ScenarioAction {
            action: Action {
                method: "POST".into(),
                path: "/api/services/chill/enable".into(),
                body: None,
            },
            snapshot: Vec::new(),
            verify_job: Some("/api/services/chill/job".into()),
            verify_field: None,
            best_effort: true,
            restore_on_exit: None,
        },
        saved_at,
        while_abroad: true,
    }
}

/// The abroad scenario on its own, for adding to an existing configuration.
pub fn abroad_scenarios() -> Vec<Scenario> {
    vec![Scenario {
        id: "abroad".into(),
        name: "国外".into(),
        detect: Detect::Abroad,
        inhibit_sleep: false,
        actions: vec![wifi_action(true), chill_main_group_action("DIRECT")],
    }]
}

/// The AI gate's mode, saved before the scenario changes it and put back on leaving. Read from
/// `ai_gate_mode` of the CHILL status, which is there whether the gate is on or not.
pub fn chill_ai_gate_action(mode: &str) -> ScenarioAction {
    ScenarioAction {
        action: Action {
            method: "PUT".into(),
            path: "/api/services/chill/ai-gate".into(),
            body: Some(Json::obj([("mode", Json::from(mode))])),
        },
        snapshot: Vec::new(),
        verify_job: None,
        verify_field: Some(FieldCheck {
            path: CHILL_STATUS.into(),
            pointer: CHILL_AI_GATE_MODE.into(),
            equals: Json::from(mode),
        }),
        best_effort: true,
        restore_on_exit: Some(RestoreOnExit {
            read_path: CHILL_STATUS.into(),
            read_pointer: CHILL_AI_GATE_MODE.into(),
            field: "mode".into(),
        }),
    }
}

/// Where the AI gate's mode is in the CHILL status.
pub const CHILL_AI_GATE_MODE: &str = "/data/ai_gate_mode";

/// CHILL off, with nothing saved (the toggle hook records "back on when home" itself).
pub fn chill_off_action() -> ScenarioAction {
    ScenarioAction {
        action: Action {
            method: "POST".into(),
            path: "/api/services/chill/disable".into(),
            body: None,
        },
        snapshot: Vec::new(),
        verify_job: Some("/api/services/chill/job".into()),
        verify_field: None,
        best_effort: true,
        restore_on_exit: None,
    }
}

/// 纯出国: abroad, by hand only. Wi-Fi on, CHILL off altogether, AI only blocked where the
/// providers do not serve. The main group stays in the list so the abroad scenario's saved value
/// is not restored on the way in (same key); the gate goes first so it is the floor's the moment
/// CHILL stops.
pub fn abroad_direct_scenarios() -> Vec<Scenario> {
    vec![Scenario {
        id: ABROAD_DIRECT_ID.into(),
        name: "纯出国".into(),
        detect: Detect::Manual,
        inhibit_sleep: false,
        actions: vec![
            wifi_action(true),
            chill_main_group_action("DIRECT"),
            chill_ai_gate_action("floor"),
            chill_off_action(),
        ],
    }]
}

/// The admin UI's starting point: no home networks filled in, so it never triggers until the
/// owner names one.
pub fn template() -> Config {
    let mut scenarios = vec![
        Scenario {
            id: "home".into(),
            name: "在家".into(),
            detect: Detect::Ssid {
                entries: Vec::new(),
            },
            inhibit_sleep: true,
            actions: vec![wifi_action(false)],
        },
        Scenario {
            id: AWAY_ID.into(),
            name: "外出".into(),
            detect: Detect::Fallback,
            inhibit_sleep: false,
            actions: vec![wifi_action(true)],
        },
    ];
    scenarios.extend(abroad_scenarios());
    scenarios.extend(abroad_direct_scenarios());
    Config {
        version: 1,
        home_mcc: default_home_mcc(),
        params: Params::default(),
        scenarios,
    }
}

fn is_mcc(v: &str) -> bool {
    v.len() == 3 && v.bytes().all(|b| b.is_ascii_digit())
}

pub fn validate(cfg: &Config) -> Result<(), String> {
    if cfg
        .scenarios
        .iter()
        .filter(|s| matches!(s.detect, Detect::Fallback))
        .count()
        > 1
    {
        return Err("at most one scenario may use detect.type = fallback".into());
    }
    if cfg
        .scenarios
        .iter()
        .filter(|s| matches!(s.detect, Detect::Abroad))
        .count()
        > 1
    {
        return Err("at most one scenario may use detect.type = abroad".into());
    }
    if !is_mcc(&cfg.home_mcc) {
        return Err(format!("home_mcc {:?} must be three digits", cfg.home_mcc));
    }
    let mut seen: Vec<&str> = Vec::new();
    for s in &cfg.scenarios {
        if s.id.trim().is_empty() {
            return Err("scenario id must not be empty".into());
        }
        if seen.contains(&s.id.as_str()) {
            return Err(format!("duplicate scenario id {:?}", s.id));
        }
        seen.push(&s.id);
        if let Detect::Mcc { mccs } = &s.detect {
            if mccs.is_empty() {
                return Err(format!("scenario {:?}: mccs must not be empty", s.id));
            }
            if let Some(bad) = mccs.iter().find(|m| !is_mcc(m)) {
                return Err(format!(
                    "scenario {:?}: MCC {bad:?} must be three digits",
                    s.id
                ));
            }
            if mccs.contains(&cfg.home_mcc) {
                return Err(format!(
                    "scenario {:?} lists the home MCC {}; it would fire at home",
                    s.id, cfg.home_mcc
                ));
            }
        }
        // Every failure lands on the fallback: it must never turn the APs off.
        if matches!(s.detect, Detect::Fallback) && turns_wifi_off(s) {
            return Err(format!(
                "scenario {:?} is the fallback and must not turn Wi-Fi off",
                s.id
            ));
        }
        for a in &s.actions {
            if a.best_effort && a.action.path == "/api/wifi/radio" {
                return Err("best_effort is not allowed on /api/wifi/radio".into());
            }
            if !ALLOWED_PATHS.contains(&a.action.path.as_str()) {
                return Err(format!(
                    "path {:?} is not allowed in a scenario; permitted: {}",
                    a.action.path,
                    ALLOWED_PATHS.join(", ")
                ));
            }
            if !crate::action::is_method(&a.action.method) {
                return Err(format!("unsupported method {:?}", a.action.method));
            }
        }
    }
    if cfg.params.enter_hits == 0 || cfg.params.exit_misses == 0 {
        return Err("enter_hits and exit_misses must be at least 1".into());
    }
    let p = &cfg.params;
    let dbm = |v: f64| v.is_finite() && (-100.0..=-20.0).contains(&v);
    if !dbm(p.leave_rssi_dbm) || !dbm(p.blip_strong_dbm) {
        return Err("leave_rssi_dbm and blip_strong_dbm must be between -100 and -20 dBm".into());
    }
    if p.blip_strong_dbm < p.leave_rssi_dbm {
        return Err("blip_strong_dbm must not be below leave_rssi_dbm".into());
    }
    if p.blip_hold_secs > 3600 {
        return Err("blip_hold_secs must be at most 3600".into());
    }
    if p.tailnet_restore_secs != 0 && p.tailnet_restore_secs < TAILNET_RESTORE_MIN_SECS {
        return Err(format!(
            "tailnet_restore_secs must be 0 (off) or at least {TAILNET_RESTORE_MIN_SECS}"
        ));
    }
    Ok(())
}

/// A Wi-Fi switch action of `s` sets `key` to `on`.
fn sets_ap(s: &Scenario, on: bool) -> bool {
    s.actions.iter().any(|a| {
        a.action.path == "/api/wifi/radio"
            && a.action.body.as_ref().is_some_and(|b| {
                b.get("ap_2g") == Some(&Json::Bool(on)) || b.get("ap_5g") == Some(&Json::Bool(on))
            })
    })
}

/// Entering `s` turns an AP off (what the fallback may never do).
pub fn turns_wifi_off(s: &Scenario) -> bool {
    sets_ap(s, false)
}

/// Entering `s` turns at least one AP on.
pub fn turns_wifi_on(s: &Scenario) -> bool {
    sets_ap(s, true)
}

// ── restore on exit ─────────────────────────────────────────────────────────

/// Something to undo once the device leaves the scenario that changed it (`restore.json`).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PendingRestore {
    pub key: String,
    /// The original action with the saved value in its body.
    pub action: ScenarioAction,
    pub saved_at: i64,
    /// Not due while the next scenario is itself an abroad one.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "std::ops::Not::not")
    )]
    pub while_abroad: bool,
}

/// Scenarios that mean "outside the home country".
pub fn is_abroad(s: &Scenario) -> bool {
    matches!(
        s.detect,
        Detect::Mcc { .. } | Detect::Abroad | Detect::Manual
    )
}

/// Scenarios only a pin enters (see [`Detect::Manual`]).
pub fn is_manual(s: &Scenario) -> bool {
    matches!(s.detect, Detect::Manual)
}

/// Whether the SIM is a foreign one right now: its MCC is known and not the home one. What a
/// manual scenario needs to be entered; unknown (no SIM, not read yet) is not abroad.
pub fn sim_abroad(cfg: &Config, mcc: Option<&str>) -> bool {
    mcc.is_some_and(|m| m != cfg.home_mcc)
}

/// The pin on `pinned` has to go: a manual scenario while the SIM is home. An unknown MCC keeps
/// it (a read that failed is not a trip home).
pub fn manual_pin_ends(cfg: &Config, pinned: &str, mcc: Option<&str>) -> bool {
    cfg.scenario(pinned).is_some_and(is_manual) && mcc.is_some_and(|m| m == cfg.home_mcc)
}

/// `in_abroad_scenario`: whether a change the owner makes by hand now
/// (a service switched off, say) is recorded to be undone when home.
pub fn in_abroad_scenario(cfg: &Config, enabled: bool, current: &str) -> bool {
    enabled
        && cfg
            .scenarios
            .iter()
            .any(|s| s.id == current && is_abroad(s))
}

/// What an action manages, independent of the value it sets: its path plus its body minus the
/// restored field.
pub fn restore_key(a: &ScenarioAction) -> Option<String> {
    let r = a.restore_on_exit.as_ref()?;
    let mut body = a
        .action
        .body
        .clone()
        .unwrap_or(Json::Object(BTreeMap::new()));
    if let Some(obj) = body.as_object_mut() {
        obj.remove(&r.field);
    }
    Some(format!("{} {}", a.action.path, body))
}

/// The action that puts `saved` back.
pub fn restore_action(a: &ScenarioAction, saved: Json) -> Option<ScenarioAction> {
    let r = a.restore_on_exit.as_ref()?;
    let mut back = a.clone();
    let mut body = back
        .action
        .body
        .take()
        .unwrap_or(Json::Object(BTreeMap::new()));
    body.as_object_mut()?.insert(r.field.clone(), saved.clone());
    back.action.body = Some(body);
    back.restore_on_exit = None;
    back.best_effort = true;
    back.verify_field = back.verify_field.map(|c| FieldCheck { equals: saved, ..c });
    Some(back)
}

/// Pending restores the next scenario does not manage itself, in the order to run them.
/// `next = None` is the engine switched off (everything is due).
pub fn due_restores(pending: &[PendingRestore], next: Option<&Scenario>) -> Vec<String> {
    due_restores_ex(pending, next, false)
}

/// [`due_restores`]; `abroad_due` makes the abroad-only entries due too (leaving a manual
/// scenario: they undo what it did, even though the next scenario is an abroad one).
pub fn due_restores_ex(
    pending: &[PendingRestore],
    next: Option<&Scenario>,
    abroad_due: bool,
) -> Vec<String> {
    let owned: Vec<String> = next
        .map(|s| s.actions.iter().filter_map(restore_key).collect())
        .unwrap_or_default();
    let abroad_next = !abroad_due && next.is_some_and(is_abroad);
    let mut due: Vec<String> = pending
        .iter()
        .filter(|p| !owned.contains(&p.key) && !(p.while_abroad && abroad_next))
        .map(|p| p.key.clone())
        .collect();
    // CHILL back on before anything that talks to it; the exit (mode) last.
    due.sort_by_key(|k| match k.as_str() {
        CHILL_ON_KEY => 0,
        CHILL_EXIT_KEY => 2,
        _ => 1,
    });
    due
}

// ── runtime state ───────────────────────────────────────────────────────────

/// The engine's `state.json`.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RunState {
    /// Scenario currently applied. Empty means "nothing applied yet".
    pub current: String,
    /// Scenario accumulating hits towards a switch.
    pub candidate: String,
    pub hits: u32,
    pub misses: u32,
    /// uci key -> the value the engine last wrote (kept by the host's apply).
    pub applied: BTreeMap<String, String>,
    pub last_switch: Option<i64>,
    pub last_error: Option<String>,
    /// Wall-clock second of the last completed scan.
    pub last_scan: i64,
    /// Consecutive scan failures. Reset on any successful scan.
    #[cfg_attr(feature = "serde", serde(default))]
    pub scan_failures: u32,
    /// The Wi-Fi network the last scan matched (the detected scenario's, current or candidate),
    /// and since when that same network has kept matching. `None` when detection was not by
    /// Wi-Fi (MCC, abroad, fallback) or nothing matched. Authenticated reads only: an SSID is
    /// what a LAN client could use to spoof "home".
    #[cfg_attr(feature = "serde", serde(default))]
    pub matched: Option<Matched>,
    /// Wall-clock second of the last scan that saw the current Wi-Fi-detected scenario's
    /// networks (any strength), and the best signal then. Cleared on a switch.
    #[cfg_attr(feature = "serde", serde(default))]
    pub last_seen_at: Option<i64>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub last_seen_dbm: Option<f64>,
    /// The strongest other networks (BSSIDs, lower case, at most [`NEIGHBOURS_KEPT`]) of the
    /// last scan that saw the current Wi-Fi-detected scenario well. A router blip leaves them
    /// in place; walking out does not. Cleared on a switch like `last_seen_at`.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Vec::is_empty")
    )]
    pub neighbours: Vec<String>,
}

/// [`RunState::matched`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Matched {
    /// The scenario it detects.
    pub id: String,
    pub ssid: String,
    /// Wall-clock second of the first scan in this streak that matched it.
    pub since: i64,
}

// ── SIM ─────────────────────────────────────────────────────────────────────

/// A fresh core `sim` block is the answer, "unknown" included; without one, `direct` (the
/// host's `get_sim_info` read) decides.
pub fn sim_mcc_from(block: Option<Json>, direct: impl FnOnce() -> Option<Json>) -> Option<String> {
    match block {
        Some(sim) => mcc_from_core_sim(&sim),
        None => mcc_from_sim_info(&direct()?),
    }
}

/// `zwrt_zte_mdm.api get_sim_info` as ubus returns it (`sim_states`, `sim_imsi`). Its `sim_*`
/// fields are always slot 1's: with data on slot 2 the data card is `sim2_states`/`sim2_imsi`
/// (dual-slot T7, §6), and nothing while those are not reported (never slot 1's card).
pub fn mcc_from_sim_info(info: &Json) -> Option<String> {
    let slot2 = match info.get("current_sim_slot") {
        Some(Json::String(s)) => s.trim() == "2",
        Some(Json::Number(n)) => n.trim() == "2",
        _ => false,
    };
    if slot2 {
        return mcc_from(str_field(info, "sim2_states"), str_field(info, "sim2_imsi"));
    }
    mcc_from(str_field(info, "sim_states"), str_field(info, "sim_imsi"))
}

/// the core's `sim` block: the same two values, renamed (`state`, `imsi`).
pub fn mcc_from_core_sim(sim: &Json) -> Option<String> {
    mcc_from(str_field(sim, "state"), str_field(sim, "imsi"))
}

fn str_field<'a>(v: &'a Json, k: &str) -> &'a str {
    v.get(k).and_then(Json::as_str).unwrap_or("")
}

/// A ready SIM with a plausible all-digit IMSI, else `None`.
pub fn mcc_from(state: &str, imsi: &str) -> Option<String> {
    if !state.contains("ready") || imsi.len() < 5 || !imsi.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(imsi[..3].to_string())
}

// ── takeover ────────────────────────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Takeover {
    /// No marker: the Wi-Fi guard is not involved.
    None,
    /// Marker present and not yet held long enough: stay in away, ignore pin.
    Active,
    /// Held for the hold time: the host removes the marker and the tick goes on as usual.
    Release,
}

/// `seen` is the host's record of which marker (by content) it is honouring and since when
/// (monotonic seconds).
pub fn takeover_state(
    marker: Option<&str>,
    seen: &mut Option<(String, f64)>,
    now: f64,
    hold: f64,
) -> Takeover {
    let Some(content) = marker else {
        *seen = None;
        return Takeover::None;
    };
    match seen {
        Some((c, since)) if c == content => {
            if now - *since >= hold {
                *seen = None;
                Takeover::Release
            } else {
                Takeover::Active
            }
        }
        _ => {
            *seen = Some((content.to_string(), now));
            Takeover::Active
        }
    }
}

// ── Tailscale lost while the APs are off (1128-W3) ──────────────────────────

/// The shortest non-zero [`Params::tailnet_restore_secs`].
pub const TAILNET_RESTORE_MIN_SECS: u64 = 300;
/// Tailscale is read at most this often (monotonic seconds).
pub const TAILNET_CHECK_SECS: u64 = 60;
/// Up this long without a break ends the hold (tailscale's start.sh `TS_STABLE`).
pub const TAILNET_STABLE_SECS: f64 = 600.0;
/// The most one reading adds: a gap longer than this (a sleep) is not counted.
pub const TAILNET_GAP_CAP_SECS: f64 = 120.0;
/// `Off` this many readings in a row: Tailscale is not in use (a single one may be a restart).
pub const TAILNET_OFF_READINGS: u8 = 2;

/// One reading of Tailscale, as the host classifies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// Not installed, disabled, logged out or stopped: not in use.
    Off,
    /// Running and connected.
    Up,
    /// Meant to be up and not connected.
    Down,
    /// tailscaled did not answer at all: `Down` once it has been seen up, else `Off`.
    NoAnswer,
    /// An answer that says nothing: neither counts nor resets.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Idle,
    Counting,
    /// Down for `n`: the host restores Wi-Fi, then calls [`TailnetWatch::enter_hold`].
    Trigger,
    Held,
    /// Up for [`TAILNET_STABLE_SECS`] (or not in use any more): the host ends the hold.
    Release,
}

/// What to do with the "seen up" mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Keep,
    Remember,
    Forget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchStep {
    pub verdict: Verdict,
    pub seen: Seen,
}

/// The watch's clock: one accumulator, down-time before the hold and up-time during it, in
/// monotonic seconds counted from the first reading of the run.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TailnetWatch {
    pub acc: f64,
    pub last: Option<f64>,
    pub offs: u8,
    pub held: bool,
}

impl TailnetWatch {
    /// The host restored Wi-Fi after [`Verdict::Trigger`] (its marker written first).
    pub fn enter_hold(&mut self) {
        *self = TailnetWatch {
            held: true,
            ..TailnetWatch::default()
        };
    }

    fn run(&mut self, add: bool, now: f64) {
        if add {
            let dt = self
                .last
                .map_or(0.0, |l| (now - l).clamp(0.0, TAILNET_GAP_CAP_SECS));
            self.acc += dt;
            self.last = Some(now);
        } else {
            self.acc = 0.0;
            self.last = None;
        }
    }
}

/// One reading of Tailscale at monotonic `now`. `seen`: it has been up on this device before
/// (the host's mark); `wifi_off_by_engine`: the current scenario turned the APs off and the
/// engine's last write says so; `n`: down this long triggers; `m`: up this long releases.
pub fn tailnet_watch(
    w: &mut TailnetWatch,
    r: Reading,
    seen: bool,
    now: f64,
    wifi_off_by_engine: bool,
    n: f64,
    m: f64,
) -> WatchStep {
    let r = match r {
        Reading::NoAnswer if seen => Reading::Down,
        Reading::NoAnswer => Reading::Off,
        r => r,
    };
    w.offs = if r == Reading::Off {
        w.offs.saturating_add(1)
    } else {
        0
    };
    let seen = match r {
        Reading::Up if !seen => Seen::Remember,
        Reading::Off if seen && w.offs >= TAILNET_OFF_READINGS => Seen::Forget,
        _ => Seen::Keep,
    };
    let step = |verdict| WatchStep { verdict, seen };
    if !w.held {
        if !wifi_off_by_engine {
            *w = TailnetWatch::default();
            return step(Verdict::Idle);
        }
        match r {
            Reading::Down => w.run(true, now),
            Reading::Unknown => {
                if w.last.is_some() {
                    w.last = Some(now);
                }
            }
            _ => w.run(false, now),
        }
        return step(if w.last.is_some() && w.acc >= n {
            Verdict::Trigger
        } else if w.last.is_some() {
            Verdict::Counting
        } else {
            Verdict::Idle
        });
    }
    match r {
        Reading::Up => w.run(true, now),
        Reading::Unknown => {
            if w.last.is_some() {
                w.last = Some(now);
            }
        }
        _ => w.run(false, now),
    }
    if w.offs >= TAILNET_OFF_READINGS || (w.last.is_some() && w.acc >= m) {
        step(Verdict::Release)
    } else {
        step(Verdict::Held)
    }
}

// ── detection ───────────────────────────────────────────────────────────────

/// One network from a scan (as the host's Wi-Fi scan reports it).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Network {
    pub ssid: String,
    pub bssid: String,
    /// dBm.
    pub signal: f64,
}

/// Which scenario the surroundings say we are in: named networks and specific MCCs first (in
/// configuration order), then the catch-all abroad, then the fallback.
pub fn detect(cfg: &Config, nets: &[Network], mcc: Option<&str>) -> Option<String> {
    detect_match(cfg, nets, mcc).map(|d| d.id)
}

/// What [`detect`] found, and by which network when it was a Wi-Fi match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detected {
    pub id: String,
    /// The scanned network's SSID that matched (Wi-Fi-detected scenarios only).
    pub ssid: Option<String>,
}

/// [`detect`] with the network that matched.
pub fn detect_match(cfg: &Config, nets: &[Network], mcc: Option<&str>) -> Option<Detected> {
    for scen in &cfg.scenarios {
        let hit = match &scen.detect {
            Detect::Ssid { entries } => entries.iter().find_map(|e| {
                nets.iter()
                    .find(|n| {
                        n.ssid == e.ssid
                            && match &e.bssid {
                                Some(b) => n.bssid.eq_ignore_ascii_case(b.trim()),
                                None => n.signal >= cfg.params.min_rssi_dbm,
                            }
                    })
                    .map(|n| Some(n.ssid.clone()))
            }),
            Detect::Mcc { mccs } => mcc
                .is_some_and(|m| mccs.iter().any(|x| x == m))
                .then_some(None),
            Detect::Abroad | Detect::Manual | Detect::Fallback => None,
        };
        if let Some(ssid) = hit {
            return Some(Detected {
                id: scen.id.clone(),
                ssid,
            });
        }
    }
    let plain = |s: &Scenario| Detected {
        id: s.id.clone(),
        ssid: None,
    };
    if mcc.is_some_and(|m| m != cfg.home_mcc)
        && let Some(s) = cfg
            .scenarios
            .iter()
            .find(|s| matches!(s.detect, Detect::Abroad))
    {
        return Some(plain(s));
    }
    cfg.scenarios
        .iter()
        .find(|s| matches!(s.detect, Detect::Fallback))
        .map(plain)
}

/// The next [`RunState::matched`]: the same network keeps its `since`, another one starts at
/// `at`, no Wi-Fi match clears it.
pub fn next_matched(prev: Option<&Matched>, d: &Detected, at: i64) -> Option<Matched> {
    let ssid = d.ssid.as_ref()?;
    let since = prev
        .filter(|p| p.id == d.id && &p.ssid == ssid)
        .map_or(at, |p| p.since);
    Some(Matched {
        id: d.id.clone(),
        ssid: ssid.clone(),
        since,
    })
}

/// The Wi-Fi entries that detect scenario `id`, if it is detected by Wi-Fi.
pub fn ssid_entries<'a>(cfg: &'a Config, id: &str) -> Option<&'a [SsidEntry]> {
    cfg.scenario(id).and_then(|s| match &s.detect {
        Detect::Ssid { entries } if !entries.is_empty() => Some(entries.as_slice()),
        _ => None,
    })
}

/// The log line on a miss: how much the scans saw, and each entry's reading. `first` is the
/// size of the first scan (`nets` holds both scans).
pub fn miss_summary(
    entries: &[SsidEntry],
    nets: &[Network],
    first: usize,
    min_rssi: f64,
) -> String {
    let parts: Vec<String> = entries
        .iter()
        .map(|e| {
            let best = nets
                .iter()
                .filter(|n| match &e.bssid {
                    Some(b) => n.bssid.eq_ignore_ascii_case(b.trim()),
                    None => n.ssid == e.ssid,
                })
                .map(|n| n.signal)
                .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))));
            let what = match &e.bssid {
                Some(b) => format!("{} {}", e.ssid, b.trim()),
                None => e.ssid.clone(),
            };
            match best {
                Some(sig) if e.bssid.is_none() && sig < min_rssi => {
                    format!("{what} {sig:.0} dBm (below {min_rssi:.0})")
                }
                Some(sig) => format!("{what} {sig:.0} dBm"),
                None => format!("{what} absent"),
            }
        })
        .collect();
    format!(
        "scans saw {first}+{} networks; {}",
        nets.len() - first,
        parts.join(", ")
    )
}

/// The best signal among the scanned networks that match `entries` (a pinned entry by its
/// SSID and hardware address, a name-only one by SSID at any strength).
pub fn best_signal(entries: &[SsidEntry], nets: &[Network]) -> Option<f64> {
    nets.iter()
        .filter(|n| entries.iter().any(|e| entry_matches(e, n)))
        .map(|n| n.signal)
        .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))
}

fn entry_matches(e: &SsidEntry, n: &Network) -> bool {
    n.ssid == e.ssid
        && match &e.bssid {
            Some(b) => n.bssid.eq_ignore_ascii_case(b.trim()),
            None => true,
        }
}

/// What a scan says about staying in the current Wi-Fi-detected scenario.
#[derive(Clone, Debug, PartialEq)]
pub enum Leave {
    /// Seen at or above `leave_rssi_dbm` (detection decides as before).
    Seen { dbm: f64 },
    /// Seen, but weaker than `leave_rssi_dbm`: counts as a miss.
    Weak { dbm: f64 },
    /// Not seen, last seen strong `ago` seconds ago, within the hold, and the surroundings
    /// still look the same (`neighbours`: remembered ones seen again / remembered, `None` when
    /// there was too little to compare): counts towards leaving, but does not switch yet.
    Blip {
        dbm: f64,
        ago: i64,
        neighbours: Option<(usize, usize)>,
    },
    /// Not seen, last seen strong within the hold, but most of the remembered neighbours are
    /// gone too: walking out, not a blip. A miss like [`Leave::Absent`].
    Moved {
        dbm: f64,
        ago: i64,
        kept: usize,
        of: usize,
    },
    /// Not seen, and no blip hold applies: a miss as before.
    Absent,
}

/// [`Leave`] for `st.current` given the scans `nets` taken at `at`; `None` when the current
/// scenario is not detected by Wi-Fi.
pub fn leave_reading(cfg: &Config, st: &RunState, nets: &[Network], at: i64) -> Option<Leave> {
    let entries = ssid_entries(cfg, &st.current)?;
    let p = &cfg.params;
    Some(match best_signal(entries, nets) {
        Some(dbm) if dbm < p.leave_rssi_dbm => Leave::Weak { dbm },
        Some(dbm) => Leave::Seen { dbm },
        None => match (st.last_seen_at, st.last_seen_dbm) {
            (Some(t), Some(dbm))
                if dbm >= p.blip_strong_dbm && at - t < p.blip_hold_secs as i64 =>
            {
                let ago = at - t;
                match neighbours_kept(&st.neighbours, nets) {
                    Some((kept, of)) if kept * 4 < of => Leave::Moved { dbm, ago, kept, of },
                    neighbours => Leave::Blip {
                        dbm,
                        ago,
                        neighbours,
                    },
                }
            }
            _ => Leave::Absent,
        },
    })
}

/// How many of the remembered neighbours `nets` shows again, out of how many; `None` when
/// either side is too small to say anything ([`NEIGHBOURS_MIN`], [`SCAN_MIN_NETWORKS`]).
pub fn neighbours_kept(remembered: &[String], nets: &[Network]) -> Option<(usize, usize)> {
    if remembered.len() < NEIGHBOURS_MIN {
        return None;
    }
    let mut seen: Vec<String> = nets.iter().map(|n| n.bssid.to_ascii_lowercase()).collect();
    seen.sort();
    seen.dedup();
    if seen.len() < SCAN_MIN_NETWORKS {
        return None;
    }
    let kept = remembered
        .iter()
        .filter(|b| seen.binary_search(b).is_ok())
        .count();
    Some((kept, remembered.len()))
}

/// The surroundings to remember from a scan that saw the scenario of `entries`: the strongest
/// [`NEIGHBOURS_KEPT`] other networks, by BSSID.
pub fn neighbours_of(entries: &[SsidEntry], nets: &[Network]) -> Vec<String> {
    let mut others: Vec<&Network> = nets
        .iter()
        .filter(|n| !n.bssid.is_empty() && !entries.iter().any(|e| entry_matches(e, n)))
        .collect();
    others.sort_by(|a, b| b.signal.total_cmp(&a.signal));
    let mut out: Vec<String> = Vec::new();
    for n in others {
        let b = n.bssid.to_ascii_lowercase();
        if !out.contains(&b) {
            out.push(b);
            if out.len() == NEIGHBOURS_KEPT {
                break;
            }
        }
    }
    out
}

/// "1m40s", "45s", "5m".
pub fn short_duration(secs: i64) -> String {
    let (m, s) = (secs.max(0) / 60, secs.max(0) % 60);
    match (m, s) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m{s}s"),
    }
}

/// The engine's log line for a weak or held reading; `None` for the others.
pub fn leave_note(id: &str, r: &Leave, p: &Params) -> Option<String> {
    match r {
        Leave::Weak { dbm } => Some(format!(
            "{id:?} weak: best {dbm:.0} dBm (leave below {:.0})",
            p.leave_rssi_dbm
        )),
        Leave::Blip {
            dbm,
            ago,
            neighbours,
        } => Some(format!(
            "{id:?} not seen, held as a blip: last seen {dbm:.0} dBm {} ago (hold {}){}",
            short_duration(*ago),
            short_duration(p.blip_hold_secs as i64),
            match neighbours {
                Some((k, n)) => format!("; {k}/{n} neighbours still seen"),
                None => String::new(),
            }
        )),
        Leave::Moved { dbm, ago, kept, of } => Some(format!(
            "{id:?} not seen and the surroundings changed: {kept}/{of} neighbours still seen \
             (last seen {dbm:.0} dBm {} ago), not a blip",
            short_duration(*ago)
        )),
        _ => None,
    }
}

/// Hysteresis. Returns the scenario to switch to, or `None` to stay put. Entering and leaving
/// are counted separately: a single stray reading in either direction must not move the device.
pub fn decide(st: &mut RunState, detected: &str, p: &Params) -> Option<String> {
    if detected == st.current {
        st.misses = 0;
        st.hits = 0;
        st.candidate.clear();
        return None;
    }
    if st.candidate == detected {
        st.hits += 1;
        st.misses += 1;
    } else {
        st.candidate = detected.to_string();
        st.hits = 1;
        st.misses = 1;
    }
    // Nothing applied yet (fresh boot): only the entry threshold applies.
    let leaving_ok = st.current.is_empty() || st.misses >= p.exit_misses;
    if st.hits >= p.enter_hits && leaving_ok {
        Some(detected.to_string())
    } else {
        None
    }
}

/// Seconds between scans (the engine's `scan_interval`). `charging` is only looked at
/// on the away-on-battery/charger branch.
pub fn scan_interval(cfg: &Config, current: &str, candidate: &str, charging: bool) -> u64 {
    // APs down and nobody connected (what inhibit_sleep marks): scanning is free. Leaving is
    // in doubt (a blip held, or a switch in the making): look every tick, since every scan
    // here is time without Wi-Fi for whoever just walked out.
    if cfg
        .scenarios
        .iter()
        .any(|s| s.id == current && s.inhibit_sleep)
    {
        let home = cfg.params.scan_interval_home_secs;
        return if candidate.is_empty() {
            home
        } else {
            home.min(CONFIRM_SCAN_SECS)
        };
    }
    // Nothing decided yet, or a switch in the making: confirm quickly.
    if current.is_empty() || !candidate.is_empty() {
        return cfg.params.scan_interval_away_charging_secs;
    }
    if charging {
        cfg.params.scan_interval_away_charging_secs
    } else {
        cfg.params.scan_interval_away_battery_secs
    }
}

// ── one tick ────────────────────────────────────────────────────────────────

/// What the host's scan returned. `at` is the wall-clock second the host stamps into
/// `last_scan` (its `now()` right after the scan).
#[derive(Clone, Copy, Debug)]
pub enum Scan<'a> {
    /// The host has not scanned (yet).
    NotScanned,
    Failed {
        at: i64,
        error: &'a str,
    },
    Networks {
        at: i64,
        networks: &'a [Network],
    },
}

/// The second look when the first scan missed the current Wi-Fi-detected scenario, taken
/// [`MISS_RECHECK_DELAY_SECS`] later. A failed recheck scan adds no networks: pass an empty
/// slice (the host ignores the error). `at` replaces the first scan's time in `last_scan`.
#[derive(Clone, Copy, Debug)]
pub struct Recheck<'a> {
    pub at: i64,
    pub networks: &'a [Network],
}

/// Everything one tick looks at.
#[derive(Clone, Copy, Debug)]
pub struct TickInput<'a> {
    pub cfg: &'a Config,
    pub state: &'a RunState,
    /// No `/data/scenario/disabled`.
    pub enabled: bool,
    /// `takeover_state(..) == Takeover::Active`, evaluated by the host first (on `Release` it
    /// removes the marker and passes `false`).
    pub takeover: bool,
    /// `/data/scenario/pin`, trimmed, `None` when empty.
    pub pin: Option<&'a str>,
    /// Wall-clock seconds at the start of the tick (same clock as `last_scan`; real seconds
    /// keep passing across suspend, which a sleep counter would not).
    pub now: i64,
    /// Last restore retry while pinned (wall-clock seconds).
    pub pin_retry_at: i64,
    /// Charger connected (only read for the away scan interval).
    pub charging: bool,
    pub scan: Scan<'a>,
    pub recheck: Option<Recheck<'a>>,
    /// The SIM's MCC (`sim_mcc_from`), read after a successful scan.
    pub mcc: Option<&'a str>,
    /// `wifi_radio::beaconing()`; only matters for fail-open after scan failures.
    pub beaconing: bool,
}

/// Which way through the tick it went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Branch {
    Takeover,
    Disabled,
    Unconfigured,
    Pinned,
    NotDue,
    /// A scan is due (with `Scan::NotScanned`: the host should scan now).
    Due,
    ScanFailed,
    Scanned,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Intent {
    None,
    /// The host runs `switch_to(to)`: restores due for `to`, sleep defences, apply, then
    /// [`after_switch`] with apply's result.
    Switch {
        to: String,
    },
    /// Disabled while in a scenario other than away: the host runs `bootsafe` (sleep allowed,
    /// RTC alarm cleared, Wi-Fi repaired if down); the state is already reset in the outcome.
    Bootsafe,
    /// A scan is due: the host scans and calls `step` again with the result.
    NeedScan,
    /// The scan missed the current Wi-Fi-detected scenario: the host waits
    /// [`MISS_RECHECK_DELAY_SECS`], scans again and calls `step` again with `recheck`.
    NeedRecheck,
}

/// Restores the host runs this tick, quietly (failures not logged), for `next` (`None` = all).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restores {
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TickOutcome {
    pub branch: Branch,
    /// What the tick writes to `state.json` before any switch.
    pub state: RunState,
    pub intent: Intent,
    /// Pending restores to run (before the scan on the scan path).
    pub restores: Option<Restores>,
    /// The current scenario inhibits sleep and no scan is due: the host refreshes the sleep
    /// defences (auto sleep off, RTC alarm at home interval + 30 s).
    pub keep_awake: bool,
    pub pin_retry_at: i64,
}

/// One tick of the engine (its busy flag, file reads and logging stay in the
/// host). Called with `Scan::NotScanned` it answers up to the scan; called with the scan (and
/// the recheck, when asked for) it describes the whole tick, restores included.
pub fn step(i: &TickInput) -> TickOutcome {
    let cfg = i.cfg;
    let st = i.state;
    let mut out = TickOutcome {
        branch: Branch::Takeover,
        state: st.clone(),
        intent: Intent::None,
        restores: None,
        keep_awake: false,
        pin_retry_at: i.pin_retry_at,
    };
    let switch = |to: &str| {
        // switch_to does nothing for an id that is not in the config
        if cfg.scenario(to).is_some() {
            Intent::Switch { to: to.to_string() }
        } else {
            Intent::None
        }
    };

    // The Wi-Fi guard's Wi-Fi-on wins over detection and the pin until released.
    if i.takeover {
        if i.enabled && !cfg.scenarios.is_empty() && st.current != AWAY_ID {
            out.intent = switch(AWAY_ID);
        }
        return out;
    }

    if !i.enabled {
        out.branch = Branch::Disabled;
        // The off switch is an escape hatch: back to away, then put back what scenarios changed.
        if !st.current.is_empty() && st.current != AWAY_ID {
            out.intent = Intent::Bootsafe;
            out.state = RunState::default();
        }
        out.restores = Some(Restores { next: None });
        return out;
    }
    if cfg.scenarios.is_empty() {
        out.branch = Branch::Unconfigured;
        return out;
    }

    let current = st.current.as_str();
    let current_known = cfg.scenario(current).map(|s| s.id.clone());

    if let Some(pinned) = i.pin {
        out.branch = Branch::Pinned;
        if pinned != current {
            out.intent = switch(pinned);
        } else if i.now < i.pin_retry_at || i.now - i.pin_retry_at >= PIN_RETRY_SECS {
            out.pin_retry_at = i.now;
            out.restores = Some(Restores {
                next: current_known,
            });
        }
        return out;
    }

    // A stamp from the future means the clock stepped back (roaming, or boot before the time
    // sync): due now, or scanning would stop for as long as the step, across restarts too.
    if i.now >= st.last_scan
        && i.now - st.last_scan < scan_interval(cfg, current, &st.candidate, i.charging) as i64
    {
        out.branch = Branch::NotDue;
        out.keep_awake = cfg
            .scenarios
            .iter()
            .any(|s| s.id == current && s.inhibit_sleep);
        return out;
    }

    // Failed restores get another go each scan, but not before the first decision after boot.
    out.branch = Branch::Due;
    if !current.is_empty() {
        out.restores = Some(Restores {
            next: current_known,
        });
    }

    let nets = match i.scan {
        Scan::NotScanned => {
            out.intent = Intent::NeedScan;
            return out;
        }
        Scan::Failed { at, error } => {
            out.branch = Branch::ScanFailed;
            out.state.last_scan = at;
            out.state.scan_failures += 1;
            out.state.last_error = Some(format!("scan: {error}"));
            // Fail open: cannot see where we are and the APs are down, so "not home".
            if out.state.scan_failures >= SCAN_FAILURES_BEFORE_FAIL_OPEN
                && current != AWAY_ID
                && !i.beaconing
            {
                out.intent = switch(AWAY_ID);
            }
            return out;
        }
        Scan::Networks { at, networks } => {
            out.branch = Branch::Scanned;
            out.state.last_scan = at;
            networks
        }
    };

    let detect_any = |n: &[Network]| {
        detect_match(cfg, n, i.mcc).unwrap_or_else(|| Detected {
            id: AWAY_ID.to_string(),
            ssid: None,
        })
    };
    // The current Wi-Fi scenario seen only weakly is a miss: detect as if it were not there.
    let detect_eff = |n: &[Network], at: i64| {
        let reading = leave_reading(cfg, st, n, at);
        let found = match (&reading, ssid_entries(cfg, current)) {
            (Some(Leave::Weak { .. }), Some(entries)) => {
                let rest: Vec<Network> = n
                    .iter()
                    .filter(|x| !entries.iter().any(|e| entry_matches(e, x)))
                    .cloned()
                    .collect();
                detect_any(&rest)
            }
            _ => detect_any(n),
        };
        (found, reading)
    };
    let (mut found, mut reading) = detect_eff(nets, out.state.last_scan);
    let mut detected = found.id.clone();
    let mut combined: Option<Vec<Network>> = None;
    // Leaving a Wi-Fi-detected scenario rests on not seeing something; a partial scan does not
    // see it either. Look again before believing it.
    if detected != current && ssid_entries(cfg, current).is_some() {
        let Some(r) = i.recheck else {
            out.state.last_scan = st.last_scan;
            out.intent = Intent::NeedRecheck;
            return out;
        };
        let all: Vec<Network> = nets.iter().chain(r.networks).cloned().collect();
        (found, reading) = detect_eff(&all, r.at);
        detected = found.id.clone();
        out.state.last_scan = r.at;
        combined = Some(all);
    }
    let nets_seen: &[Network] = combined.as_deref().unwrap_or(nets);

    out.state.scan_failures = 0;
    match reading {
        Some(Leave::Seen { dbm }) => {
            out.state.last_seen_at = Some(out.state.last_scan);
            out.state.last_seen_dbm = Some(dbm);
            if let Some(entries) = ssid_entries(cfg, current) {
                out.state.neighbours = neighbours_of(entries, nets_seen);
            }
        }
        // Walking away already: keep the surroundings of the last good sighting.
        Some(Leave::Weak { dbm }) => {
            out.state.last_seen_at = Some(out.state.last_scan);
            out.state.last_seen_dbm = Some(dbm);
        }
        _ => {}
    }
    // A strong network gone between two scans, surroundings unchanged: a router blip. The scan
    // counts towards leaving (so the first absent scan after the hold switches, and the engine
    // looks every tick meanwhile) but switches nothing; the matched network stays as it was.
    let held = matches!(reading, Some(Leave::Blip { .. })) && detected != current;
    if !held {
        out.state.matched = next_matched(st.matched.as_ref(), &found, out.state.last_scan);
    }
    let to = decide(&mut out.state, &detected, &cfg.params);
    if held {
        return out;
    }
    if let Some(id) = to {
        // Entering a Wi-Fi scenario: the scan that brought it is its first sighting, so a
        // blip right after entering is held too ([`after_switch`] keeps it).
        let entries = ssid_entries(cfg, &id);
        let best = entries.and_then(|e| best_signal(e, nets_seen));
        out.state.last_seen_at = best.map(|_| out.state.last_scan);
        out.state.last_seen_dbm = best;
        out.state.neighbours = match (entries, best) {
            (Some(e), Some(_)) => neighbours_of(e, nets_seen),
            _ => Vec::new(),
        };
        out.intent = switch(&id);
    }
    out
}

/// The state `switch_to` leaves once the host's apply has run (`result`), for a scenario in the
/// config (`switch_to` ignores other ids, and so does this). On failure the host has already
/// rolled back and lands on away.
pub fn after_switch(
    st: &RunState,
    cfg: &Config,
    id: &str,
    now: i64,
    result: Result<(), &str>,
) -> RunState {
    let mut st = st.clone();
    if cfg.scenario(id).is_none() {
        return st;
    }
    match result {
        Ok(()) => {
            st.current = id.to_string();
            st.last_switch = Some(now);
            st.last_error = None;
        }
        Err(e) => {
            st.current = AWAY_ID.to_string();
            st.last_error = Some(e.to_string());
        }
    }
    // Kept only when [`step`] set it for this very switch: the triggering scan saw `id`.
    let fresh = matches!(result, Ok(()))
        && st.last_seen_at == Some(st.last_scan)
        && st.matched.as_ref().is_some_and(|m| m.id == id)
        && st.candidate == id;
    if !fresh {
        st.last_seen_at = None;
        st.last_seen_dbm = None;
        st.neighbours.clear();
    }
    st.candidate.clear();
    st.hits = 0;
    st.misses = 0;
    st
}

#[cfg(test)]
mod tests;
