//! The Hold engine against a temp device root: what it writes, reads back, journals, restores.

use super::*;
use std::fs;
use std::path::Path;

/// A device with the two nodes at `cur` / `chg`, the usb `type_word` in brackets, and a boot id.
fn device(name: &str, cur: u64, chg: u8, type_word: &str) -> (PathBuf, Fs) {
    let root = std::env::temp_dir().join(format!("u60d-hold-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for d in [
        "sys/class/qcom-battery",
        "sys/class/power_supply/usb",
        "sys/class/power_supply/battery",
        "proc/sys/kernel/random",
        "data/luyaz/core",
    ] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    let w = |p: &str, v: String| fs::write(root.join(p), v).unwrap();
    w("sys/class/qcom-battery/restrict_cur", format!("{cur}\n"));
    w("sys/class/qcom-battery/restrict_chg", format!("{chg}\n"));
    usb(&root, type_word);
    w("proc/sys/kernel/random/boot_id", "boot-a\n".into());
    w("sys/class/power_supply/usb/online", "1\n".into());
    w("sys/class/power_supply/usb/voltage_now", "9000000\n".into());
    battery_ua(&root, 4_500_000);
    let fs = Fs::new(root.to_str().unwrap());
    (root, fs)
}

fn usb(root: &Path, word: &str) {
    fs::write(
        root.join("sys/class/power_supply/usb/usb_type"),
        format!("Unknown SDP DCP CDP ACA C [{word}] PD_DRP BrickID\n"),
    )
    .unwrap();
}

fn battery_ua(root: &Path, ua: i64) {
    fs::write(
        root.join("sys/class/power_supply/battery/current_now"),
        format!("{ua}\n"),
    )
    .unwrap();
}

fn nodes(root: &Path) -> (String, String) {
    let r = |n: &str| {
        fs::read_to_string(root.join("sys/class/qcom-battery").join(n))
            .unwrap()
            .trim()
            .to_string()
    };
    (r("restrict_chg"), r("restrict_cur"))
}

fn journal_file(root: &Path) -> PathBuf {
    root.join(JOURNAL.trim_start_matches('/'))
}

#[test]
fn only_the_proven_charger_types_hold() {
    // the one measured type, and nothing else: PPS still charged at +2.3 A with the same writes
    assert!(type_allows_hold(Some("PD")));
    for t in ["PD_PPS", "DCP", "SDP", "CDP", "Unknown", "C", "ACA", "BrickID", ""] {
        assert!(!type_allows_hold(Some(t)), "{t}");
    }
    assert!(!type_allows_hold(None));
    let (root, fs) = device("types", 1_000_000, 0, "PD");
    assert_eq!(fs.usb_type().as_deref(), Some("PD"));
    assert!(Engine::default().hold_ok(&fs));
    usb(&root, "PD_PPS");
    assert_eq!(fs.usb_type().as_deref(), Some("PD_PPS"));
    assert!(!Engine::default().hold_ok(&fs));
    // no brackets / no file: unknown, so Cut
    fs::write(root.join("sys/class/power_supply/usb/usb_type"), "PD\n").unwrap();
    assert!(!Engine::default().hold_ok(&fs));
    fs::remove_file(root.join("sys/class/power_supply/usb/usb_type")).unwrap();
    assert!(!Engine::default().hold_ok(&fs));
    // a firmware without the nodes cannot hold
    usb(&root, "PD");
    fs::remove_file(root.join("sys/class/qcom-battery/restrict_chg")).unwrap();
    assert!(!Engine::default().hold_ok(&fs));
}

#[test]
fn pd_hold_takes_and_is_released_to_the_original_value() {
    // not the usual 1000000: the value written back is the one read first
    let (root, fs) = device("pd", 777_000, 0, "PD");
    let mut e = Engine::default();
    let t0 = Instant::now();
    e.engage_hold(&fs, t0).unwrap();
    assert_eq!(nodes(&root), ("1".into(), "0".into()));
    assert!(e.engaged());
    let j = read_journal(&fs).unwrap();
    assert_eq!((j.orig_restrict_cur_ua, j.pending), (777_000, false));
    // the battery at the PD figure (−2 mA): after 10+ settled samples it is "holding"
    battery_ua(&root, -2_000);
    assert_eq!(e.observe(&fs, t0 + Duration::from_secs(5), false), Verdict::Fine);
    assert!(e.samples.is_empty(), "the first 10 s after a write are left out");
    for i in 0..12 {
        assert_eq!(
            e.observe(&fs, t0 + Duration::from_secs(11 + 5 * i), false),
            Verdict::Fine
        );
    }
    assert_eq!(e.level(), Some(Level::NearZero));
    e.release_hold(&fs).unwrap();
    assert_eq!(nodes(&root), ("0".into(), "777000".into()));
    assert!(!journal_file(&root).exists());
    assert!(!e.engaged());
    assert_eq!(status(&fs, Some(false))["stop_mode"], serde_json::Value::Null);
}

#[test]
fn a_hold_that_does_not_take_is_reasserted_then_given_up() {
    let (root, fs) = device("lost", 1_000_000, 0, "PD");
    let mut e = Engine::default();
    let t0 = Instant::now();
    e.engage_hold(&fs, t0).unwrap();
    // the nodes say Hold, the battery still charges (+2.3 A): the cap did not take
    battery_ua(&root, 2_300_000);
    let mut verdicts = Vec::new();
    for i in 0..60u64 {
        let v = e.observe(&fs, t0 + Duration::from_secs(20 + 5 * i), false);
        if v != Verdict::Fine {
            verdicts.push(v);
        }
        if v == Verdict::Reassert {
            e.engage_hold(&fs, t0 + Duration::from_secs(20 + 5 * i)).unwrap();
        }
        if v == Verdict::GiveUp {
            break;
        }
    }
    use Verdict::*;
    assert_eq!(verdicts, vec![Reassert, Reassert, Reassert, GiveUp]);
    assert!(e.given_up());
    assert!(!e.hold_ok(&fs), "PD or not, no more Hold on this charger");
    // a new charger may try again
    e.new_charger();
    assert!(e.hold_ok(&fs));
}

#[test]
fn a_failed_engage_is_undone_and_reported() {
    let (root, fs) = device("fail", 1_000_000, 0, "PD");
    // restrict_chg cannot be written (a directory stands in for the node)
    fs::remove_file(root.join("sys/class/qcom-battery/restrict_chg")).unwrap();
    fs::create_dir(root.join("sys/class/qcom-battery/restrict_chg")).unwrap();
    let mut e = Engine::default();
    assert!(e.engage_hold(&fs, Instant::now()).is_err());
    assert!(!e.engaged());
    assert_ne!(status(&fs, Some(false))["stop_mode"], "hold");
}

#[test]
fn stopping_core_lets_go_of_the_hold() {
    let (root, fs) = device("stop", 777_000, 0, "PD");
    release_at_stop(&fs);
    assert_eq!(nodes(&root), ("0".into(), "777000".into()), "none on: nothing written");
    with(|e| e.engage_hold(&fs, Instant::now())).unwrap();
    assert_eq!(nodes(&root), ("1".into(), "0".into()));
    release_at_stop(&fs);
    assert_eq!(nodes(&root), ("0".into(), "777000".into()));
    assert!(!engaged());
    assert!(!journal_file(&root).exists());
}

#[test]
fn a_foreign_or_unreadable_hold_is_not_taken_over() {
    // restrict_chg is already 1 and no journal of ours: someone else's, left alone
    let (root, fs) = device("foreign", 0, 1, "PD");
    let mut e = Engine::default();
    assert!(e.engage_hold(&fs, Instant::now()).is_err());
    assert_eq!(nodes(&root), ("1".into(), "0".into()));
    assert_eq!(clean_at_start(&fs), Cleaned::Foreign);
    assert_eq!(nodes(&root), ("1".into(), "0".into()), "not touched");
    // restrict_cur reads 0 with chg 0 and no journal: no original to restore, no Hold
    let (_root, fs) = device("zero", 0, 0, "PD");
    assert!(Engine::default().engage_hold(&fs, Instant::now()).is_err());
}

#[test]
fn a_leftover_hold_is_written_back_at_start() {
    // a run that died with the Hold on: the journal has the original, the nodes say Hold
    let (root, fs) = device("crash", 1_000_000, 0, "PD");
    let mut e = Engine::default();
    e.engage_hold(&fs, Instant::now()).unwrap();
    assert_eq!(nodes(&root), ("1".into(), "0".into()));
    // (the process restarts: a fresh engine knows nothing)
    assert_eq!(clean_at_start(&fs), Cleaned::Restored);
    assert_eq!(nodes(&root), ("0".into(), "1000000".into()));
    assert!(!journal_file(&root).exists());
    assert_eq!(clean_at_start(&fs), Cleaned::Nothing);

    // died between the two writes (pending, only the cap written)
    let (root, fs) = device("pending", 640_000, 0, "PD");
    write_journal(
        &fs,
        &Journal {
            boot_id: "boot-a".into(),
            orig_restrict_cur_ua: 640_000,
            orig_restrict_chg: 0,
            pending: true,
        },
    )
    .unwrap();
    fs::write(root.join("sys/class/qcom-battery/restrict_cur"), "0\n").unwrap();
    assert_eq!(clean_at_start(&fs), Cleaned::Restored);
    assert_eq!(nodes(&root), ("0".into(), "640000".into()));

    // a journal from another boot: the driver is at its defaults, the journal just goes
    let (root, fs) = device("stale", 1_000_000, 0, "PD");
    write_journal(
        &fs,
        &Journal {
            boot_id: "boot-old".into(),
            orig_restrict_cur_ua: 5,
            orig_restrict_chg: 0,
            pending: false,
        },
    )
    .unwrap();
    assert_eq!(clean_at_start(&fs), Cleaned::Stale);
    assert_eq!(nodes(&root), ("0".into(), "1000000".into()), "nothing written");
    assert!(!journal_file(&root).exists());
}

#[test]
fn a_journal_write_that_fails_keeps_the_previous_journal() {
    let (root, fs) = device("journal", 640_000, 0, "PD");
    let mut e = Engine::default();
    e.engage_hold(&fs, Instant::now()).unwrap();
    // a second name for the file: a rewrite in place would show through it
    let file = journal_file(&root);
    let before = fs::read_to_string(&file).unwrap();
    let link = root.join("journal-before");
    fs::hard_link(&file, &link).unwrap();
    let mut j = read_journal(&fs).unwrap();
    j.pending = true;
    write_journal(&fs, &j).unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), before, "replaced, not rewritten");
    assert!(read_journal(&fs).unwrap().pending);

    // the new file cannot be written (a directory is in its place): the re-assert reports it,
    // the previous journal stays, and the next start still knows the Hold is ours
    fs::create_dir(file.with_extension("tmp-u60d")).unwrap();
    assert!(e.engage_hold(&fs, Instant::now()).is_err());
    assert_eq!(nodes(&root), ("1".into(), "0".into()));
    assert_eq!(clean_at_start(&fs), Cleaned::Restored);
    assert_eq!(nodes(&root), ("0".into(), "640000".into()));
}

#[test]
fn a_release_that_cannot_reset_the_cap_keeps_the_journal() {
    let (root, fs) = device("cap", 900_000, 0, "PD");
    let mut e = Engine::default();
    e.engage_hold(&fs, Instant::now()).unwrap();
    // restrict_cur refuses the write-back (EINVAL under a heat step): restrict_chg=0 is enough
    fs::remove_file(root.join("sys/class/qcom-battery/restrict_cur")).unwrap();
    fs::create_dir(root.join("sys/class/qcom-battery/restrict_cur")).unwrap();
    e.release_hold(&fs).unwrap();
    assert!(!e.engaged());
    let j = read_journal(&fs).unwrap();
    assert!(j.pending, "the next start writes the cap back");
    assert_eq!(j.orig_restrict_cur_ua, 900_000);
}
