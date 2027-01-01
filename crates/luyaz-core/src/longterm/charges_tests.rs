use super::*;

const WALL: i64 = 1_800_000_000;

fn s(up: i64, plugged: bool) -> Sample {
    Sample {
        boot: "abcdef01-2345".into(),
        up,
        wall: Some(WALL + up),
        plugged: Some(plugged),
        soc: Some(50),
        bat_ua: Some(if plugged { 3_600_000 } else { -500_000 }),
        bat_uv: Some(4_000_000),
        temp_dc: Some(300),
    }
}

/// Plugged readings every 5 s from `from` to `to`, both included.
fn charge(t: &mut Tracker, from: i64, to: i64) {
    for up in (from..=to).step_by(5) {
        assert_eq!(t.feed(&s(up, true)), None);
    }
}

/// Unplugged readings until the record comes out.
fn unplug(t: &mut Tracker, at: i64) -> Option<Record> {
    (at..=at + GRACE_S)
        .step_by(5)
        .find_map(|up| t.feed(&s(up, false)))
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("charges-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn session(log: &mut Log, from: i64, secs: i64) {
    for up in (from..=from + secs).step_by(5) {
        log.feed(&s(up, true));
    }
    for up in (from + secs + 5..=from + secs + 5 + GRACE_S).step_by(5) {
        log.feed(&s(up, false));
    }
}

#[test]
fn plug_to_unplug_is_one_record() {
    let mut t = Tracker::default();
    assert_eq!(t.feed(&s(95, false)), None);
    let mut first = s(100, true);
    first.soc = Some(20);
    t.feed(&first);
    charge(&mut t, 105, 695);
    let mut last = s(700, true);
    last.soc = Some(80);
    last.temp_dc = Some(412);
    t.feed(&last);
    let r = unplug(&mut t, 705).expect("closed after the grace");
    assert_eq!((r.start, r.end), (Some(WALL + 100), Some(WALL + 705)));
    assert_eq!((r.duration_s, r.charging_s), (605, 600));
    assert_eq!((r.soc_from, r.soc_to), (Some(20), Some(80)));
    assert_eq!((r.temp_max_dc, r.full, r.gaps), (Some(412), false, false));
    assert_eq!(r.end_reason, "unplugged");
    assert_eq!(t.open, None);
}

#[test]
fn only_current_into_the_battery_is_integrated() {
    let mut t = Tracker::default();
    charge(&mut t, 0, 100); // 100 s at 3.6 A = 100 mAh at 14.4 W
    for up in (105..=200).step_by(5) {
        let mut x = s(up, true);
        x.bat_ua = Some(-1_000_000);
        t.feed(&x);
    }
    let r = unplug(&mut t, 205).unwrap();
    assert_eq!((r.mah, r.charging_s, r.duration_s), (100, 100, 205));
    assert_eq!((r.avg_mw, r.peak_mw), (Some(14_400), Some(14_400)));
}

#[test]
fn a_long_gap_is_left_out_and_marked() {
    let mut t = Tracker::default();
    charge(&mut t, 0, 50);
    charge(&mut t, 1050, 1100);
    let r = unplug(&mut t, 1105).unwrap();
    assert_eq!((r.mah, r.charging_s, r.gaps), (100, 100, true));
}

#[test]
fn unknown_plug_state_never_ends_a_record() {
    let mut t = Tracker::default();
    charge(&mut t, 0, 60);
    for up in (65..=300).step_by(5) {
        let mut x = s(up, true);
        x.plugged = None;
        assert_eq!(t.feed(&x), None);
    }
    assert!(t.open.is_some());
}

#[test]
fn jitter_within_the_grace_is_one_record() {
    let mut t = Tracker::default();
    charge(&mut t, 0, 100);
    for up in (105..=125).step_by(5) {
        assert_eq!(t.feed(&s(up, up % 10 == 0)), None);
    }
    charge(&mut t, 130, 200);
    let r = unplug(&mut t, 205).unwrap();
    assert_eq!(r.id, "abcdef01-0");
    assert_eq!(r.duration_s, 205);
    // the seconds off the charger add nothing
    assert!(r.charging_s < 200, "{}", r.charging_s);
}

#[test]
fn back_after_the_grace_is_a_new_record_and_a_blip_is_none() {
    let mut t = Tracker::default();
    charge(&mut t, 0, 60);
    t.feed(&s(65, false));
    // no reading during the grace (asleep): the first one back closes the old one
    let r = t.feed(&s(500, true)).unwrap();
    assert_eq!(r.duration_s, 65);
    assert_eq!(unplug(&mut t, 505), None, "a 5 s plug-in is not recorded");
    assert_eq!(t.open, None);
}

#[test]
fn full_and_an_untrusted_clock() {
    let mut t = Tracker::default();
    for up in (0..=60).step_by(5) {
        let mut x = s(up, true);
        x.soc = Some(100);
        x.wall = None;
        t.feed(&x);
    }
    let r = t.open.as_ref().unwrap().record("");
    assert_eq!((r.full, r.start, r.end), (true, None, None));
    // the clock arrives: the start is worked back from the boot clock
    t.feed(&s(65, true));
    assert_eq!(t.open.as_ref().unwrap().record("").start, Some(WALL));
}

#[test]
fn a_record_is_saved_and_reported() {
    let d = dir("saved");
    let mut log = Log::open(&d, WALL);
    for up in (0..=120).step_by(5) {
        log.feed(&s(up, true));
    }
    let v = report(&d);
    assert_eq!(v["current"]["duration_s"], 120);
    assert_eq!(v["sessions"], json!([]));
    for up in (125..=160).step_by(5) {
        log.feed(&s(up, false));
    }
    let v = report(&d);
    assert_eq!(v["current"], Value::Null);
    assert_eq!(v["sessions"][0]["end_reason"], "unplugged");
    assert!(!d.join(OPEN_FILE).exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_restart_marks_the_open_record_interrupted() {
    let d = dir("restart");
    let mut log = Log::open(&d, WALL);
    for up in (0..=200).step_by(5) {
        log.feed(&s(up, true));
    }
    drop(log);
    let log = Log::open(&d, WALL + 300);
    assert_eq!(log.tracker.open, None);
    let v = report(&d);
    assert_eq!(v["sessions"][0]["end_reason"], "interrupted");
    // saved every minute
    assert_eq!(v["sessions"][0]["duration_s"], 180);
    assert!(!d.join(OPEN_FILE).exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_restart_during_the_grace_was_an_unplug_and_is_not_added_twice() {
    let d = dir("grace-restart");
    let mut log = Log::open(&d, WALL);
    for up in (0..=100).step_by(5) {
        log.feed(&s(up, true));
    }
    log.feed(&s(105, false));
    drop(log);
    let open = std::fs::read(d.join(OPEN_FILE)).unwrap();
    Log::open(&d, WALL);
    // as if the process stopped before removing the open file
    std::fs::write(d.join(OPEN_FILE), open).unwrap();
    Log::open(&d, WALL);
    let v = report(&d);
    assert_eq!(v["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(v["sessions"][0]["end_reason"], "unplugged");
    assert_eq!(v["sessions"][0]["duration_s"], 105);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn keeps_the_last_hundred() {
    let d = dir("cap");
    let mut log = Log::open(&d, WALL);
    for i in 0..KEEP as i64 + 3 {
        session(&mut log, i * 1000, 60);
    }
    let v = report(&d);
    let list = v["sessions"].as_array().unwrap();
    assert_eq!(list.len(), KEEP);
    assert_eq!(list[0]["id"], "abcdef01-102000");
    assert_eq!(list[KEEP - 1]["id"], "abcdef01-3000");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn missing_corrupt_and_newer_files() {
    let d = dir("bad");
    // missing
    assert_eq!(report(&d)["sessions"], json!([]));
    // corrupt: moved aside, then written afresh
    std::fs::write(d.join(FILE), b"not json").unwrap();
    std::fs::write(d.join(OPEN_FILE), b"{").unwrap();
    assert_eq!(report(&d)["readable"], false);
    let mut log = Log::open(&d, WALL);
    session(&mut log, 0, 60);
    assert_eq!(report(&d)["sessions"].as_array().unwrap().len(), 1);
    assert!(std::fs::read_dir(&d).unwrap().flatten().any(|e| {
        e.file_name()
            .to_string_lossy()
            .starts_with("charges.json.corrupt-")
    }));
    // a newer version's: left as it is
    let newer = br#"{"v":2,"data":{"anything":1}}"#;
    std::fs::write(d.join(FILE), newer).unwrap();
    let mut log = Log::open(&d, WALL);
    session(&mut log, 10_000, 60);
    assert_eq!(std::fs::read(d.join(FILE)).unwrap(), newer);
    let _ = std::fs::remove_dir_all(&d);
}
