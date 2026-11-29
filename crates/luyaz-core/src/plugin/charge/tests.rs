//! The override's rules on their own (a local [`Mirror`], never the process-wide one).

use super::*;
use serde_json::json;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("u60d-charge-ovr-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// An owned mirror saving to `dir/core/charge-override.json` (the directory not made yet).
fn owned_at(dir: &Path) -> (Mirror, PathBuf) {
    let file = dir.join("core/charge-override.json");
    let mut m = Mirror::new();
    m.owned = true;
    m.override_file = Some(file.clone());
    (m, file)
}

fn write(body_source: Option<&str>, enabled: bool, marked: bool) -> Value {
    let mut b = json!({"action": "power.direct_supply.set", "params": {"enabled": enabled}});
    if let Some(s) = body_source {
        b["source"] = json!(s);
    }
    if marked {
        b[ROUTE_MARK] = json!(true);
    }
    b
}

#[test]
fn plugged_rule() {
    const V: i64 = 1_000_000;
    // T1: stopped / at the limit 5.2 V, unplugged 20 mV
    assert_eq!(plugged_of(Some(1), Some(5_210_000)), Some(true));
    assert_eq!(plugged_of(Some(1), Some(20_000)), Some(false));
    assert_eq!(
        plugged_of(Some(1), Some(V)),
        Some(false),
        "1 V is not over 1 V"
    );
    assert_eq!(plugged_of(Some(1), Some(V + 1)), Some(true));
    for uv in [None, Some(0), Some(5_210_000)] {
        assert_eq!(plugged_of(Some(0), uv), Some(false), "{uv:?}");
    }
    // a failed read gives 0: unknown, never "not plugged"
    assert_eq!(plugged_of(Some(1), Some(0)), None);
    assert_eq!(plugged_of(Some(1), None), None);
    assert_eq!(plugged_of(None, Some(5_210_000)), None);
    assert_eq!(plugged_of(None, None), None);
    // a value the firmware never gave: unknown
    assert_eq!(plugged_of(Some(2), Some(5_210_000)), None);
}

#[test]
fn override_file_text() {
    assert_eq!(stop_text(), "{\"override\":\"stop\"}\n");
    assert_eq!(saved_of(&stop_text()), Saved::Stop);
    // full_once is never saved; junk, empty, other shapes: not a stop
    for bad in [
        r#"{"override":"full_once"}"#,
        "stop",
        "",
        "{",
        r#"{"override":true}"#,
        "[]",
    ] {
        assert_eq!(saved_of(bad), Saved::Bad, "{bad:?}");
    }
    let dir = tmp("file");
    let file = dir.join("core/charge-override.json");
    assert_eq!(read_saved(&file), Saved::Missing);
    // the directory is made when missing; atomic, no tmp left behind
    write_stop(&file).unwrap();
    assert_eq!(read_saved(&file), Saved::Stop);
    assert!(!file.with_extension("json.tmp").exists());
    remove_saved(&file).unwrap();
    assert_eq!(read_saved(&file), Saved::Missing);
    remove_saved(&file).unwrap();
    // junk is removed when met at start
    std::fs::write(&file, "full_once\n").unwrap();
    let (mut m, f) = owned_at(&dir);
    assert_eq!(f, file);
    assert_eq!(m.restore(None), Restore::Delete);
    assert_eq!(read_saved(&file), Saved::Missing);
    assert_eq!(m.ovr, Override::None);
}

#[test]
fn restore_decision_table() {
    use Override as O;
    use Restore as R;
    use Saved as S;
    assert_eq!(restore_decision(S::Stop, Some(true), O::None), R::Stop);
    assert_eq!(restore_decision(S::Stop, Some(false), O::None), R::Delete);
    assert_eq!(restore_decision(S::Stop, None, O::None), R::StopPending);
    for flag in [Some(true), Some(false), None] {
        assert_eq!(restore_decision(S::Bad, flag, O::None), R::Delete);
        assert_eq!(restore_decision(S::Missing, flag, O::None), R::Nothing);
        // set since start: memory wins, the file is the new one's or gone already
        for o in [O::Stop, O::FullOnce] {
            assert_eq!(
                restore_decision(S::Stop, flag, o),
                R::Nothing,
                "{flag:?} {o:?}"
            );
        }
    }
    // applied: memory only, the file stays
    let dir = tmp("restore");
    let (mut m, file) = owned_at(&dir);
    write_stop(&file).unwrap();
    assert_eq!(m.restore(Some(true)), R::Stop);
    assert_eq!((m.ovr, m.restore_pending), (O::Stop, false));
    assert_eq!(read_saved(&file), S::Stop);
    let (mut m, _) = owned_at(&dir);
    m.ovr = O::FullOnce;
    assert_eq!(m.restore(Some(true)), R::Nothing);
    assert_eq!(m.ovr, O::FullOnce);
    let (mut m, _) = owned_at(&dir);
    assert_eq!(m.restore(Some(false)), R::Delete);
    assert_eq!((m.ovr, read_saved(&file)), (O::None, S::Missing));
}

#[test]
fn pending_settles() {
    let dir = tmp("pending");
    // pending + a fresh "not stopped": the stop ends, the file goes
    let (mut m, file) = owned_at(&dir);
    write_stop(&file).unwrap();
    assert_eq!(m.restore(None), Restore::StopPending);
    assert_eq!((m.ovr, m.restore_pending), (Override::Stop, true));
    m.settle(None);
    assert!(m.restore_pending, "unknown waits");
    m.settle(Some(false));
    assert_eq!((m.ovr, m.restore_pending), (Override::None, false));
    assert_eq!(read_saved(&file), Saved::Missing);
    // pending + a fresh "stopped": only the pending ends
    write_stop(&file).unwrap();
    let (mut m, _) = owned_at(&dir);
    m.restore(None);
    m.settle(Some(true));
    assert_eq!((m.ovr, m.restore_pending), (Override::Stop, false));
    assert_eq!(read_saved(&file), Saved::Stop);
    // and later reads change nothing
    m.settle(Some(false));
    assert_eq!(m.ovr, Override::Stop);
    // pending, then a new ④: a later "not stopped" does not clear the new one
    let (mut m, _) = owned_at(&dir);
    m.restore(None);
    m.set(Override::Stop);
    assert!(!m.restore_pending);
    m.settle(Some(false));
    assert_eq!(m.ovr, Override::Stop);
    assert_eq!(read_saved(&file), Saved::Stop);
}

#[test]
fn set_saves_only_a_stop() {
    let dir = tmp("set");
    let (mut m, file) = owned_at(&dir);
    m.set(Override::Stop);
    assert_eq!(read_saved(&file), Saved::Stop);
    m.set(Override::FullOnce);
    assert_eq!(
        (m.ovr, read_saved(&file)),
        (Override::FullOnce, Saved::Missing)
    );
    m.set(Override::Stop);
    m.set(Override::None);
    assert_eq!((m.ovr, read_saved(&file)), (Override::None, Saved::Missing));
    // shadow mode (no file): memory only
    let mut m = Mirror::new();
    m.set(Override::Stop);
    assert_eq!(m.ovr, Override::Stop);
}

#[test]
fn charge_outside_resume_clears_stop() {
    let dir = tmp("outside");
    let (mut m, file) = owned_at(&dir);
    m.set(Override::Stop);
    // a stop from outside, and the route's own resume: the manual stop stays
    m.outside_write(&write(Some("agent"), true, false));
    m.outside_write(&write(Some("web"), false, true));
    assert_eq!((m.ovr, read_saved(&file)), (Override::Stop, Saved::Stop));
    // an outside resume, any source or none: ends it
    for source in [Some("agent"), Some("screen"), Some("auto"), None] {
        m.set(Override::Stop);
        m.outside_write(&write(source, false, false));
        assert_eq!(
            (m.ovr, read_saved(&file)),
            (Override::None, Saved::Missing),
            "{source:?}"
        );
    }
    // ③ is not a stop: an outside resume leaves it
    m.set(Override::FullOnce);
    m.outside_write(&write(Some("agent"), false, false));
    assert_eq!(m.ovr, Override::FullOnce);
    // not owned (shadow): not this rule's business
    let mut m = Mirror::new();
    m.ovr = Override::Stop;
    m.outside_write(&write(Some("agent"), false, false));
    assert_eq!(m.ovr, Override::Stop);
}

/// Given back (true → false): the saved stop stays for the next takeover's restore, and nothing
/// is saved or removed any more (no file path); taken again, the stop is there to restore.
#[test]
fn set_owned_off_keeps_the_saved_stop() {
    let dir = tmp("give-back");
    let limit = dir.join("charge_limit.json");
    let file = dir.join("core/charge-override.json");
    let mut m = Mirror::new();
    assert!(m.take(true, &limit, &file));
    assert!(!m.take(true, &limit, &file), "no change");
    m.set(Override::Stop);
    assert_eq!(read_saved(&file), Saved::Stop);
    assert!(m.take(false, &limit, &file));
    assert_eq!((m.ovr, read_saved(&file)), (Override::None, Saved::Stop));
    // not owned: memory only, the file untouched either way
    m.set(Override::None);
    assert_eq!(read_saved(&file), Saved::Stop);
    std::fs::remove_file(&file).unwrap();
    m.set(Override::Stop);
    assert_eq!(read_saved(&file), Saved::Missing);
    assert_eq!(
        m.restore(Some(true)),
        Restore::Nothing,
        "no file path: nothing"
    );
    // taken again: the saved one comes back through restore
    write_stop(&file).unwrap();
    assert!(m.take(true, &limit, &file));
    assert_eq!(m.ovr, Override::None);
    assert_eq!(m.restore(Some(true)), Restore::Stop);
    assert_eq!(m.ovr, Override::Stop);
}

/// The route's memory-only swap: returns the one before, ends a pending restore, leaves the file.
#[test]
fn swap_is_memory_only() {
    let dir = tmp("swap");
    let (mut m, file) = owned_at(&dir);
    write_stop(&file).unwrap();
    assert_eq!(m.restore(None), Restore::StopPending);
    assert_eq!(m.swap(Override::FullOnce), Override::Stop);
    assert!(!m.restore_pending);
    assert_eq!(read_saved(&file), Saved::Stop, "the file is the route's");
    assert_eq!(m.swap(Override::None), Override::FullOnce);
}

/// The stop reason table (design touch-battery-charging-core §1), row by row from the top.
#[test]
fn state_table() {
    use Override as O;
    use State as S;
    let lim = |enabled, limit, hysteresis| Limit {
        enabled,
        limit,
        hysteresis,
    };
    // plugged in, stopped at 80 % under an 80 / 5 limit, nothing else
    let base = In {
        plugged: Some(true),
        stopped: Some(true),
        capacity: Some(80),
        limit: lim(true, 80, 5),
        ovr: O::None,
        heat_wants: false,
    };
    let is = |i: In, want: S| assert_eq!(state_of(&i), want, "{i:?}");
    // 1. the stop flag or the battery % unknown, whatever else says
    for plugged in [Some(true), Some(false), None] {
        let i = In {
            plugged,
            heat_wants: true,
            ovr: O::Stop,
            ..base
        };
        is(In { stopped: None, ..i }, S::Unknown);
        is(
            In {
                capacity: None,
                ..i
            },
            S::Unknown,
        );
    }
    // 2. unplugged, before any stop
    is(
        In {
            plugged: Some(false),
            heat_wants: true,
            ovr: O::Stop,
            ..base
        },
        S::Unplugged,
    );
    // 3. "plugged" unknown
    is(
        In {
            plugged: None,
            heat_wants: true,
            ..base
        },
        S::Unknown,
    );
    // 4. the heat first: over a manual stop, over ③, over the limit
    for ovr in [O::None, O::Stop, O::FullOnce] {
        is(
            In {
                heat_wants: true,
                ovr,
                ..base
            },
            S::Heat,
        );
    }
    // 5. ④, over the limit
    is(
        In {
            ovr: O::Stop,
            ..base
        },
        S::Manual,
    );
    // 6. the active limit, strictly over the band's bottom (80 - 5)
    is(base, S::Limit);
    is(
        In {
            capacity: Some(76),
            ..base
        },
        S::Limit,
    );
    // 7. anything else: at the band's bottom (it resumes next pass), under it, the limit off, ③
    is(
        In {
            capacity: Some(75),
            ..base
        },
        S::Other,
    );
    is(
        In {
            capacity: Some(60),
            ..base
        },
        S::Other,
    );
    is(
        In {
            limit: lim(false, 80, 5),
            ..base
        },
        S::Other,
    );
    is(
        In {
            ovr: O::FullOnce,
            ..base
        },
        S::Other,
    );
    // 8. not stopped with ③ (the heat wanting a pause changes nothing until it is stopped)
    let on = In {
        stopped: Some(false),
        ..base
    };
    for heat_wants in [false, true] {
        is(
            In {
                ovr: O::FullOnce,
                heat_wants,
                ..on
            },
            S::FullOnce,
        );
    }
    // 9. not stopped
    is(on, S::NotStopped);
    is(In { ovr: O::Stop, ..on }, S::NotStopped);
    // a limit of 100 stops at 100 and charges again at 95 (O9)
    is(
        In {
            limit: lim(true, 100, 5),
            capacity: Some(100),
            ..base
        },
        S::Limit,
    );
    // a band wider than the limit does not wrap round
    is(
        In {
            limit: lim(true, 50, 200),
            capacity: Some(1),
            ..base
        },
        S::Limit,
    );
    is(
        In {
            limit: lim(true, 50, 200),
            capacity: Some(0),
            ..base
        },
        S::Other,
    );
    let words = [
        S::Unknown,
        S::Unplugged,
        S::Heat,
        S::Manual,
        S::Limit,
        S::Other,
        S::FullOnce,
        S::NotStopped,
    ]
    .map(S::as_str);
    assert_eq!(
        words,
        [
            "unknown",
            "unplugged",
            "heat",
            "manual",
            "limit",
            "other",
            "full_once",
            "none"
        ]
    );
}
