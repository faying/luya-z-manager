//! `lost.rs` and `lost_run.rs`: the state that survives a reboot, who can switch it, the timer's
//! intervals and what a fix leads to. Files go in a temp directory; no device.

use luyaz_api::clock::BootTime;

use super::*;

fn at(secs: u64) -> Stamp {
    Stamp {
        wall: 3_000_000 + secs as i64,
        trusted: true,
        utc_offset: 0,
        boot: Some(BootTime {
            boot_id: "boot-a".into(),
            seconds: secs,
        }),
    }
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir() -> Dir {
    let d = std::env::temp_dir().join(format!("lost-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn spot(lat: f64, lng: f64, acc: f64) -> Reported {
    Reported { lat, lng, acc }
}

#[test]
fn lost_mode_and_the_owners_words_survive_a_reboot() {
    let d = dir();
    let l = Lost::load(d.0.clone());
    assert!(!l.is_on());
    l.set_contact("请联系机主 +86 138 0000 0000").unwrap();
    assert_eq!(l.set(true, "web", &at(10)), Some(1));
    // a reboot: a new object from the same file
    let l = Lost::load(d.0.clone());
    assert!(l.is_on());
    assert_eq!(l.segment(), Some(1));
    let s = l.screen(Instant::now());
    assert_eq!(s["contact"], "请联系机主 +86 138 0000 0000");
    // off stays off after a reboot; the words stay for the next time
    assert_eq!(l.set(false, "web", &at(20)), Some(1));
    let l = Lost::load(d.0.clone());
    assert!(!l.is_on());
    assert_eq!(l.status(&at(30), Instant::now())["contact"], "请联系机主 +86 138 0000 0000");
    // while off the touch screen is given nothing to show
    assert_eq!(l.screen(Instant::now())["contact"], "");
}

#[test]
fn every_entry_switches_the_same_state_and_a_repeat_changes_nothing() {
    let d = dir();
    let l = Lost::load(d.0.clone());
    for by in ["web", "mcp", "sms", "sim_swap"] {
        assert_eq!(l.set(true, by, &at(1)).is_some(), true, "{by} on");
        assert_eq!(l.set(true, by, &at(2)), None, "{by} again");
        assert_eq!(l.status(&at(3), Instant::now())["by"], by);
        assert!(l.set(false, by, &at(4)).is_some(), "{by} off");
    }
    // each stretch of lost mode is its own segment
    assert_eq!(l.set(true, "web", &at(5)), Some(5));
    assert_eq!(l.segment(), Some(5));
}

#[test]
fn the_touch_screen_reads_a_view_with_no_way_to_switch() {
    let d = dir();
    let l = Lost::load(d.0.clone());
    l.set(true, "web", &at(1));
    let v = l.screen(Instant::now());
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["contact", "flash_left_s", "on"], "nothing else of the state leaves");
    // the routes the screen may call: one read, in the core's own route table
    let api = include_str!("api.rs");
    assert!(api.contains(r#""/api/lostfound/screen", get("#));
    // the touch program itself must not name the switching route (checked in its own test too)
}

#[test]
fn a_flash_runs_ten_seconds_and_only_while_lost() {
    let d = dir();
    let l = Lost::load(d.0.clone());
    let t0 = Instant::now();
    assert!(!l.flash(t0), "not lost: nothing flashes");
    l.set(true, "web", &at(1));
    assert!(l.flash(t0));
    assert_eq!(l.flash_left(t0), FLASH_S);
    assert_eq!(l.flash_left(t0 + Duration::from_secs(4)), FLASH_S - 4);
    assert_eq!(l.flash_left(t0 + Duration::from_secs(11)), 0);
    // switching off ends it
    l.flash(t0);
    l.set(false, "web", &at(2));
    assert_eq!(l.flash_left(t0), 0);
}

#[test]
fn the_fix_interval_is_fifteen_minutes_and_an_hour_when_roaming() {
    assert_eq!(interval_s(false), 900);
    assert_eq!(interval_s(true), 3600);
}

#[test]
fn a_text_goes_only_when_the_place_moved_past_the_error_circle() {
    // ~111 m north per 0.001° of latitude
    let home = spot(31.2000, 121.40, 30.0);
    assert_eq!(decide(None, &home, false, 0), Report::Send, "the first fix is texted");
    let near = spot(31.2003, 121.40, 30.0); // 33 m: inside
    assert_eq!(decide(Some(&home), &near, false, 0), Report::NotMoved);
    let far = spot(31.2020, 121.40, 30.0); // 222 m
    assert_eq!(decide(Some(&home), &far, false, 0), Report::Send);
    // a wide circle swallows the move; a tiny circle still needs MIN_MOVE_M
    let wide = spot(31.2020, 121.40, 400.0);
    assert_eq!(decide(Some(&home), &wide, false, 0), Report::NotMoved);
    let tiny_a = spot(31.2000, 121.40, 5.0);
    let tiny_b = spot(31.2002, 121.40, 5.0); // 22 m
    assert_eq!(decide(Some(&tiny_a), &tiny_b, false, 0), Report::NotMoved);
}

#[test]
fn a_roaming_card_texts_nothing_and_the_hourly_cap_holds() {
    let a = spot(31.2000, 121.40, 30.0);
    let b = spot(31.3000, 121.40, 30.0);
    assert_eq!(decide(Some(&a), &b, true, 0), Report::Roaming);
    assert_eq!(decide(None, &b, true, 0), Report::Roaming);
    assert_eq!(decide(Some(&a), &b, false, SMS_PER_HOUR - 1), Report::Send);
    assert_eq!(decide(Some(&a), &b, false, SMS_PER_HOUR), Report::CapReached);
    // not moved is not a cap matter
    assert_eq!(decide(Some(&a), &a, false, SMS_PER_HOUR), Report::NotMoved);
}

#[test]
fn texts_in_the_last_hour_are_counted_and_a_new_segment_starts_clean() {
    let d = dir();
    let l = Lost::load(d.0.clone());
    l.set(true, "web", &at(0));
    for t in [10, 20, 30] {
        l.note_sent(spot(1.0, 2.0, 10.0), &at(t));
    }
    assert_eq!(l.sent_this_hour(&at(100)), 3);
    assert_eq!(l.sent_this_hour(&at(3625)), 1, "the first two are over an hour old");
    assert_eq!(l.reported(), Some(spot(1.0, 2.0, 10.0)));
    l.set(false, "web", &at(4000));
    l.set(true, "web", &at(4001));
    assert_eq!((l.sent_this_hour(&at(4002)), l.reported()), (0, None));
}

#[test]
fn the_owners_words_have_a_limit_and_no_control_characters() {
    assert_eq!(clean_contact("  请联系 138\u{7}0000  ").unwrap(), "请联系 1380000");
    assert_eq!(clean_contact("").unwrap(), "");
    assert_eq!(clean_contact("a\nb\nc").unwrap(), "a\nb\nc");
    assert_eq!(clean_contact("a\nb\nc\nd"), Err("contact_too_many_lines"));
    assert_eq!(clean_contact(&"字".repeat(CONTACT_MAX)).unwrap().chars().count(), CONTACT_MAX);
    assert_eq!(clean_contact(&"字".repeat(CONTACT_MAX + 1)), Err("contact_too_long"));
}

#[test]
fn a_standing_warning_does_not_start_lost_mode_when_lost_and_found_is_not_set_up() {
    // the device's own (empty) config in tests: not set up
    assert!(!crate::lz::global().configured());
    crate::lz_run::dispatch(vec![crate::lz_swap::Act::EnterLost]);
    assert!(!global().is_on());
}

#[test]
fn a_bad_empty_or_old_lost_json_means_off() {
    for (i, body) in [
        &b""[..],
        b"{",
        b"not json",
        b"[]",
        b"{}",
        b"{\"seg\":3}",
        b"{\"on\":\"yes\"}",
        b"{\"contact\":\"a\"}",
    ]
    .into_iter()
    .enumerate()
    {
        let d = dir();
        std::fs::write(d.0.join(NAME), body).unwrap();
        let l = Lost::load(d.0.clone());
        assert!(!l.is_on(), "case {i} must load as off");
        assert_eq!(l.segment(), None, "case {i}");
        assert_eq!(l.screen(Instant::now())["on"], false);
        // and it still switches on normally
        assert!(l.set(true, "web", &at(1)).is_some(), "case {i}");
    }
}

#[test]
fn an_old_file_missing_fields_keeps_what_it_has() {
    let d = dir();
    std::fs::write(d.0.join(NAME), b"{\"on\":true,\"seg\":4}").unwrap();
    let l = Lost::load(d.0.clone());
    assert_eq!(l.segment(), Some(4));
    assert_eq!(l.sent_this_hour(&at(10)), 0);
    assert_eq!(l.reported(), None);
}

#[test]
fn the_hourly_count_does_not_stay_locked_after_a_reboot_with_an_untrusted_clock() {
    let d = dir();
    let l = Lost::load(d.0.clone());
    l.set(true, "web", &at(0));
    for t in [10, 20, 30, 40] {
        l.note_sent(spot(1.0, 2.0, 10.0), &at(t));
    }
    assert_eq!(l.sent_this_hour(&at(50)), 4, "the cap is reached in this boot");
    // reboot: another boot id, the clock not trusted yet
    let after = Stamp {
        wall: 0,
        trusted: false,
        utc_offset: 0,
        boot: Some(BootTime {
            boot_id: "boot-b".into(),
            seconds: 5,
        }),
    };
    let l = Lost::load(d.0.clone());
    assert!(l.is_on());
    assert_eq!(l.sent_this_hour(&after), 0, "the old stamps cannot be aged: not held against it");
    assert_eq!(
        decide(None, &spot(1.0, 2.0, 10.0), false, l.sent_this_hour(&after)),
        Report::Send
    );
}
