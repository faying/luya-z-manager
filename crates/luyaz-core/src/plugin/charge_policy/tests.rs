//! The shadow's steps (what the agent's loop would have written), the pairing with the agent's
//! writes, and (with `LUYAZ_TEST_PLUGINS`) the component against the built-in on every input.

use super::*;

fn fresh() -> State {
    let d = std::env::temp_dir().join(format!("u60d-charge-none-{}", std::process::id()));
    load(&d)
}

const ON: charge::Limit = charge::Limit {
    enabled: true,
    limit: 80,
    hysteresis: 5,
};

fn obs(connected: bool, capacity: u8, stopped: bool) -> Observed {
    Observed {
        connected: Some(connected),
        changed: true,
        stopped,
        capacity,
        discharging: false,
        owned: false,
    }
}

fn whys(g: &State) -> Vec<(bool, &'static str)> {
    g.proposals.iter().map(|e| (e.allow, e.why)).collect()
}

#[test]
fn plugged_in_over_the_limit_proposes_a_stop_once() {
    let mut g = fresh();
    step(&mut g, obs(true, 85, false), ON, false, 0.0, 1);
    // the charger block has not caught up yet: the same decision, not recorded again
    step(&mut g, obs(true, 85, false), ON, false, 5.0, 2);
    step(&mut g, obs(true, 85, false), ON, false, 10.0, 3);
    assert_eq!(whys(&g), vec![(false, "plugged_in")]);
    // stopped now; down to the band's bottom: resume
    step(&mut g, obs(true, 80, true), ON, false, 15.0, 4);
    step(&mut g, obs(true, 75, true), ON, false, 300.0, 5);
    assert_eq!(whys(&g), vec![(false, "plugged_in"), (true, "limit")]);
}

#[test]
fn unplug_resumes_when_stopped_even_with_the_limit_off() {
    let mut g = fresh();
    let off = charge::Limit {
        enabled: false,
        ..ON
    };
    step(&mut g, obs(true, 90, true), off, false, 0.0, 1);
    assert!(g.proposals.is_empty(), "limit off: no enforcement");
    step(&mut g, obs(false, 90, true), off, false, 5.0, 2);
    assert_eq!(whys(&g), vec![(true, "unplugged")]);
}

#[test]
fn manual_override_or_unknown_plug_state_proposes_nothing() {
    let mut g = fresh();
    step(&mut g, obs(true, 95, false), ON, true, 0.0, 1);
    step(&mut g, obs(true, 95, false), ON, true, 100.0, 2);
    assert!(g.proposals.is_empty(), "{:?}", g.proposals);
    // never known to be plugged in: nothing either (once it was, the agent keeps enforcing
    // periodically through a stale feed, and so does the shadow)
    let mut g = fresh();
    let unknown = Observed {
        connected: None,
        ..obs(true, 95, false)
    };
    step(&mut g, unknown, ON, false, 0.0, 1);
    step(&mut g, unknown, ON, false, 200.0, 2);
    assert!(g.proposals.is_empty(), "{:?}", g.proposals);
}

#[test]
fn discharging_by_itself_is_left_alone() {
    let mut g = fresh();
    let o = Observed {
        discharging: true,
        ..obs(true, 95, false)
    };
    step(&mut g, o, ON, false, 0.0, 1);
    step(&mut g, o, ON, false, 70.0, 2);
    assert!(g.proposals.is_empty());
}

fn ev(at: f64, allow: bool) -> Event {
    Event {
        at,
        wall: at as u64,
        allow,
        why: "",
    }
}

#[test]
fn pairs_within_the_window_each_once() {
    let shadow: VecDeque<Event> = [ev(10.0, false), ev(100.0, true), ev(500.0, false)].into();
    // the agent: same stop 3 s later, a resume 50 s off (too far), and one the shadow never had
    let agent: VecDeque<Event> = [ev(13.0, false), ev(150.0, true), ev(300.0, false)].into();
    let (matched, agent_only, shadow_only) = compare(&shadow, &agent, 1000.0);
    assert_eq!(matched, 1);
    assert_eq!(
        agent_only.iter().map(|e| e.at).collect::<Vec<_>>(),
        vec![150.0, 300.0]
    );
    assert_eq!(
        shadow_only.iter().map(|e| e.at).collect::<Vec<_>>(),
        vec![100.0, 500.0]
    );
    // younger than the window: not judged yet
    let (_, a, s) = compare(&shadow, &agent, 505.0);
    assert!(s.iter().all(|e| e.at != 500.0) && a.len() == 2);
}

#[test]
fn limit_file_reads_like_the_agent() {
    use charge::{Limit, parse};
    let l = |enabled, limit, hysteresis| Limit {
        enabled,
        limit,
        hysteresis,
    };
    assert_eq!(parse(None), Limit::default());
    assert_eq!(
        parse(Some(r#"{"enabled":true,"limit":80,"hysteresis":3}"#)),
        l(true, 80, 3)
    );
    assert_eq!(
        parse(Some(r#"{"enabled":true,"limit":80}"#)),
        l(true, 80, 5)
    );
    assert_eq!(parse(Some(r#"{"limit":80}"#)), Limit::default());
    assert_eq!(parse(Some(r#"{"enabled":true}"#)), Limit::default());
    assert_eq!(
        parse(Some(r#"{"enabled":true,"limit":20,"hysteresis":0}"#)),
        l(true, 50, 1)
    );
    assert_eq!(
        parse(Some(r#"{"enabled":true,"limit":120,"hysteresis":40}"#)),
        l(true, 100, 20)
    );
    assert_eq!(
        parse(Some(r#"{"enabled":true,"limit":300}"#)),
        Limit::default()
    );
    assert_eq!(
        parse(Some(r#"{"enabled":true,"limit":80,"hysteresis":-1}"#)),
        Limit::default()
    );
    assert_eq!(parse(Some("garbage")), Limit::default());
}

#[test]
fn abi_is_the_wit_package() {
    let wit = include_str!("../../../../luyaz-policy/wit/charge-policy.wit");
    let line = wit.lines().find(|l| l.starts_with("package ")).unwrap();
    assert_eq!(line, format!("package {ABI};"));
}

#[test]
fn component_matches_the_builtin_on_every_input() {
    let Some(dir) = std::env::var_os("LUYAZ_TEST_PLUGINS") else {
        assert!(
            std::env::var_os("LUYAZ_REQUIRE_PLUGINS").is_none(),
            "LUYAZ_REQUIRE_PLUGINS set without LUYAZ_TEST_PLUGINS"
        );
        return;
    };
    let (report, ok) = check(std::path::Path::new(&dir));
    assert!(ok, "{report}");
    assert_eq!(report["cases"], all_asks().len());
}

#[test]
fn owned_the_loop_hands_out_jobs_instead_of_proposing() {
    let mut g = fresh();
    let owned = |connected, capacity, stopped| Observed {
        owned: true,
        ..obs(connected, capacity, stopped)
    };
    assert_eq!(
        step(&mut g, owned(true, 85, false), ON, false, 0.0, 1),
        vec![Job::PluggedIn]
    );
    // a battery/charger change while plugged in: enforce
    assert_eq!(
        step(&mut g, owned(true, 86, false), ON, false, 5.0, 2),
        vec![Job::Limit]
    );
    // manual override: plug-in noticed, nothing enforced
    assert_eq!(
        step(&mut g, owned(false, 86, true), ON, true, 10.0, 3),
        vec![Job::Unplugged]
    );
    assert_eq!(
        step(&mut g, owned(true, 86, false), ON, true, 15.0, 4),
        vec![]
    );
    assert!(g.proposals.is_empty(), "{:?}", g.proposals);
}

/// Heat care's "plugged": the one rule, but a failed usb voltage read (0, or missing) with
/// charger_connect still 1 keeps the last known answer, so the heat pause does not let go for one
/// read; stale blocks are unknown whatever was known.
#[test]
fn heat_plugged_keeps_the_last_over_a_failed_voltage_read() {
    const UV: i64 = 5_210_000;
    for last in [None, Some(true), Some(false)] {
        assert_eq!(heat_plugged_of(Some((Some(1), Some(UV))), last), Some(true));
        assert_eq!(
            heat_plugged_of(Some((Some(1), Some(20_000))), last),
            Some(false)
        );
        assert_eq!(
            heat_plugged_of(Some((Some(0), Some(UV))), last),
            Some(false)
        );
        // a failed read (0) or none: the last known
        assert_eq!(heat_plugged_of(Some((Some(1), Some(0))), last), last);
        assert_eq!(heat_plugged_of(Some((Some(1), None)), last), last);
        // charger_connect unknown, or not 0/1, or a block stale: unknown
        assert_eq!(heat_plugged_of(Some((None, Some(UV))), last), None);
        assert_eq!(heat_plugged_of(Some((Some(2), Some(0))), last), None);
        assert_eq!(heat_plugged_of(None, last), None);
    }
}

/// The tick's inputs from a real Hub: "plugged" needs both blocks fresh, the stop flag the
/// charger block fresh; a block that went stale counts as not there.
#[test]
fn hub_inputs_need_fresh_blocks() {
    use crate::block::{BlockSpec, Hub, NoSink};
    let hub = || {
        Hub::new(
            vec![
                BlockSpec::new(
                    "battery",
                    "zwrt_bsp.battery",
                    "list",
                    Duration::from_secs(5),
                ),
                BlockSpec::new(
                    "charger",
                    "zwrt_bsp.charger",
                    "list",
                    Duration::from_secs(5),
                ),
            ],
            Box::new(NoSink),
        )
    };
    let now = tokio::time::Instant::now();
    let bat = || Ok(serde_json::json!({"charger_connect": 1, "chg_uv": 5_210_000}));
    let chg = || Ok(serde_json::json!({"direct_supply": {"enabled": true}}));
    // never read: nothing known
    let h = hub();
    assert_eq!(hub_inputs(&h), HubInputs::default());
    // both fresh
    h.record("battery", bat(), now);
    h.record("charger", chg(), now);
    assert_eq!(
        hub_inputs(&h),
        HubInputs {
            connected: Some(true),
            stopped: Some(true),
            plug: Some((Some(1), Some(5_210_000))),
        }
    );
    // only the battery block: no stop flag, no plug state
    let h = hub();
    h.record("battery", bat(), now);
    assert_eq!(hub_inputs(&h), HubInputs::default());
    // only the charger block: the stop flag, but no plug state
    let h = hub();
    h.record("charger", chg(), now);
    assert_eq!(
        hub_inputs(&h),
        HubInputs {
            stopped: Some(true),
            ..HubInputs::default()
        }
    );
    // both read, then both gone stale
    let h = hub();
    h.record("battery", bat(), now);
    h.record("charger", chg(), now);
    h.expire(now + Duration::from_secs(3600), Duration::from_secs(1));
    assert_eq!(hub_inputs(&h), HubInputs::default());
}

/// The `charge` block from the hub: "plugged" by the voltage (never the heat's kept one), unknown
/// while a block is missing; what it publishes fits its contract.
#[test]
fn charge_block_from_the_hub() {
    use crate::block::{BlockSpec, NoSink};
    use crate::plugin::charge::{Limit, Override};
    use serde_json::json;
    let limit = Limit {
        enabled: true,
        limit: 80,
        hysteresis: 5,
    };
    let hub = Hub::new(
        vec![
            BlockSpec::new(
                "battery",
                "zwrt_bsp.battery",
                "list",
                Duration::from_secs(5),
            ),
            BlockSpec::new(
                "charger",
                "zwrt_bsp.charger",
                "list",
                Duration::from_secs(5),
            ),
        ],
        Box::new(NoSink),
    );
    let block = |ovr| {
        let i = state_in(&hub_inputs(&hub), Some(80), limit, ovr, false);
        let v = block_of(&i, true);
        assert_eq!(crate::contract::shape_error("charge", &v), None, "{v}");
        v
    };
    let want = |plugged: Value, ovr: &str, reason: &str| {
        json!({"owned": true, "plugged": plugged, "override": ovr, "reason": reason,
            "limit_enabled": true, "limit": 80, "hysteresis": 5})
    };
    let now = tokio::time::Instant::now();
    let bat = |uv: i64| Ok(json!({"charger_connect": 1, "chg_uv": uv}));
    hub.record("battery", bat(5_210_000), now);
    assert_eq!(block(Override::None), want(Value::Null, "none", "unknown"));
    hub.record(
        "charger",
        Ok(json!({"direct_supply": {"enabled": true}})),
        now,
    );
    assert_eq!(block(Override::None), want(json!(true), "none", "limit"));
    assert_eq!(block(Override::Stop), want(json!(true), "stop", "manual"));
    hub.record("battery", bat(20_000), now);
    assert_eq!(
        block(Override::None),
        want(json!(false), "none", "unplugged")
    );
    // a failed voltage read: unknown
    hub.record("battery", bat(0), now);
    assert_eq!(block(Override::None), want(Value::Null, "none", "unknown"));
    // a stale block (its last read failed): unknown
    hub.record("battery", bat(5_210_000), now);
    for _ in 0..5 {
        hub.record("charger", Err("silent".into()), now);
    }
    assert!(hub.view("charger").unwrap().stale);
    assert_eq!(block(Override::None), want(Value::Null, "none", "unknown"));
}
