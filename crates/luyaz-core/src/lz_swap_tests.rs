//! `lz_swap.rs`: which cards are the owner's, and what a stranger's card and a changed data
//! card's alert do. Nothing touches the device; the files are in a temp directory.

use luyaz_api::clock::BootTime;

use super::*;

fn at(secs: u64) -> Stamp {
    Stamp {
        wall: 2_000_000 + secs as i64,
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
    let d = std::env::temp_dir().join(format!("lzswap-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn euicc(slot: u8, role: &str, eid: &str) -> Row {
    Row {
        slot,
        present: true,
        eid: Some(eid.into()),
        iccid: "8986000000000000000".into(),
        role: role.into(),
        ..Row::default()
    }
}

fn plain(slot: u8, role: &str, iccid: &str) -> Row {
    Row {
        slot,
        present: true,
        plain: true,
        iccid: iccid.into(),
        role: role.into(),
        ..Row::default()
    }
}

fn pending(slot: u8, role: &str) -> Row {
    Row {
        slot,
        present: true,
        iccid: "8986".into(),
        role: role.into(),
        ..Row::default()
    }
}

fn strangers(a: &[Act]) -> Vec<&Stranger> {
    a.iter()
        .filter_map(|a| {
            if let Act::Stranger(s) = a {
                Some(s)
            } else {
                None
            }
        })
        .collect()
}

fn changed(a: &[Act]) -> Vec<(u64, bool)> {
    a.iter()
        .filter_map(|a| {
            if let Act::Changed { epoch, unconfirmed } = a {
                Some((*epoch, *unconfirmed))
            } else {
                None
            }
        })
        .collect()
}

/// A swap whose known cards are the owner's eUICC (slot 1, data).
fn seeded(d: &Dir) -> Swap {
    let mut s = Swap::load(d.0.clone());
    assert!(
        s.round(&[euicc(1, "data", "EID-OWNER")], 100, &at(100))
            .is_empty()
    );
    s
}

#[test]
fn the_first_round_seeds_the_owners_cards_once_all_are_identified() {
    let d = dir();
    let mut s = Swap::load(d.0.clone());
    // a card still being identified: nothing is written, nothing is judged
    assert!(s.round(&[pending(1, "data")], 10, &at(10)).is_empty());
    assert!(!d.0.join(KNOWN_NAME).exists());
    // identified: seeded, and it is not a stranger
    assert!(
        s.round(
            &[
                euicc(1, "data", "EID-OWNER"),
                plain(2, "standby", "8986111")
            ],
            20,
            &at(20)
        )
        .is_empty()
    );
    let known: Value =
        serde_json::from_slice(&std::fs::read(d.0.join(KNOWN_NAME)).unwrap()).unwrap();
    assert_eq!(known["cards"], json!(["eid:EID-OWNER", "plain:8986111"]));
    // no cards at all: nothing to seed from
    let d2 = dir();
    let mut s2 = Swap::load(d2.0.clone());
    assert!(s2.round(&[], 1, &at(1)).is_empty());
    assert!(!d2.0.join(KNOWN_NAME).exists());
}

#[test]
fn an_unreadable_known_file_is_not_reseeded_and_judges_nothing() {
    let d = dir();
    std::fs::write(d.0.join(KNOWN_NAME), b"{ not json").unwrap();
    let mut s = Swap::load(d.0.clone());
    assert!(
        s.round(&[plain(1, "data", "8986999")], 5, &at(5))
            .is_empty()
    );
    assert_eq!(std::fs::read(d.0.join(KNOWN_NAME)).unwrap(), b"{ not json");
    assert_eq!(s.status(&at(5))["broken"], true);
    // a restart does not seed over it either
    let mut s = Swap::load(d.0.clone());
    assert!(strangers(&s.round(&[plain(1, "data", "8986999")], 9, &at(9))).is_empty());
}

#[test]
fn switching_the_owners_esim_profile_is_not_a_stranger() {
    let d = dir();
    let mut s = seeded(&d);
    // same EID, another profile (another ICCID): the identity is the EID
    let mut r = euicc(1, "data", "EID-OWNER");
    r.iccid = "8986000000000009999".into();
    assert!(s.round(&[r], 200, &at(200)).is_empty());
}

#[test]
fn a_stranger_is_reported_once_until_it_is_accepted() {
    let d = dir();
    let mut s = seeded(&d);
    let thief = [plain(1, "data", "8986777")];
    let a = s.round(&thief, 300, &at(300));
    assert_eq!(
        strangers(&a),
        vec![&Stranger {
            card: "plain:8986777".into(),
            slot: 1,
            data: true
        }]
    );
    // still in: no second report
    assert!(strangers(&s.round(&thief, 330, &at(330))).is_empty());
    assert_eq!(s.status(&at(330))["stranger_alert"], true);
    // the owner says it is theirs: accepted, alert cleared, never a stranger again
    assert_eq!(s.accept_current(&thief), 1);
    assert_eq!(s.status(&at(331))["stranger_alert"], false);
    assert!(strangers(&s.round(&thief, 400, &at(400))).is_empty());
}

#[test]
fn a_stranger_in_the_other_slot_is_one_too_but_not_the_data_card() {
    let d = dir();
    let mut s = seeded(&d);
    let rows = [
        euicc(1, "data", "EID-OWNER"),
        plain(2, "standby", "8986555"),
    ];
    let a = s.round(&rows, 300, &at(300));
    assert_eq!(
        strangers(&a),
        vec![&Stranger {
            card: "plain:8986555".into(),
            slot: 2,
            data: false
        }]
    );
}

#[test]
fn the_alert_left_standing_ten_minutes_marks_lost_pending() {
    let d = dir();
    let mut s = seeded(&d);
    let thief = [plain(1, "data", "8986777")];
    s.round(&thief, 300, &at(300));
    s.tick(&at(300 + LOST_AFTER_S - 1));
    assert_eq!(s.status(&at(300 + LOST_AFTER_S - 1))["lost_pending"], false);
    let acts = s.tick(&at(300 + LOST_AFTER_S));
    assert_eq!(acts, vec![Act::EnterLost], "asks for lost mode, once");
    assert!(s.tick(&at(300 + LOST_AFTER_S + 60)).is_empty());
    assert_eq!(s.status(&at(300 + LOST_AFTER_S))["lost_pending"], true);
    // it survives a restart, and accepting clears it
    let mut s = Swap::load(d.0.clone());
    assert_eq!(s.status(&at(1000))["lost_pending"], true);
    s.accept_current(&thief);
    assert_eq!(s.status(&at(1000))["lost_pending"], false);
}

#[test]
fn a_held_sim_changed_goes_out_for_a_known_card() {
    let d = dir();
    let mut s = seeded(&d);
    assert!(s.hold(3, &at(500)).is_empty());
    assert!(changed(&s.tick(&at(510))).is_empty());
    // the same eSIM, its identity known now
    let a = s.round(&[euicc(1, "data", "EID-OWNER")], 520, &at(520));
    assert_eq!(changed(&a), vec![(3, false)]);
    // once
    assert!(changed(&s.round(&[euicc(1, "data", "EID-OWNER")], 530, &at(530))).is_empty());
}

#[test]
fn a_held_sim_changed_is_replaced_by_the_stranger_alert() {
    let d = dir();
    let mut s = seeded(&d);
    s.hold(4, &at(500));
    let a = s.round(&[plain(1, "data", "8986777")], 520, &at(520));
    assert_eq!(strangers(&a).len(), 1);
    assert!(changed(&a).is_empty());
    // and the deadline does not raise it afterwards
    assert!(changed(&s.tick(&at(500 + HOLD_S + 5))).is_empty());
}

#[test]
fn a_held_sim_changed_goes_out_unconfirmed_at_the_deadline_by_itself() {
    let d = dir();
    let mut s = seeded(&d);
    s.hold(5, &at(500));
    // the card is still being identified, and no card-table round comes (screen off)
    assert!(changed(&s.tick(&at(500 + HOLD_S - 1))).is_empty());
    assert_eq!(changed(&s.tick(&at(500 + HOLD_S))), vec![(5, true)]);
    assert!(changed(&s.tick(&at(500 + HOLD_S + 60))).is_empty());
}

#[test]
fn the_hold_survives_a_restart_and_a_new_one_releases_the_old() {
    let d = dir();
    let mut s = seeded(&d);
    s.hold(6, &at(500));
    // the core restarts inside the window: still held, due at its time
    let mut s = Swap::load(d.0.clone());
    assert!(changed(&s.tick(&at(600))).is_empty());
    assert_eq!(changed(&s.tick(&at(500 + HOLD_S))), vec![(6, true)]);
    // another change while one is held: the old one is released unconfirmed
    s.hold(7, &at(1000));
    assert_eq!(changed(&s.hold(8, &at(1010))), vec![(7, true)]);
    // a restart after the reboot (another boot, clock untrusted): the age is unknown → due
    let mut other = at(5);
    other.boot = Some(BootTime {
        boot_id: "boot-b".into(),
        seconds: 5,
    });
    other.trusted = false;
    let mut s = Swap::load(d.0.clone());
    assert_eq!(changed(&s.tick(&other)), vec![(8, true)]);
}

#[test]
fn cards_inserted_in_the_travel_window_are_accepted_by_when_they_went_in() {
    let d = dir();
    let mut s = seeded(&d);
    s.set_travel(true, &at(1000));
    assert_eq!(s.travel_left(&at(1100)), Some(TRAVEL_S - 100));
    // inserted at 1200, identified only at 1000 + 1800 + 100 (after the window closed)
    let mut r = plain(1, "data", "8986333");
    r.pending_since = Some(1200);
    let late = at(1000 + TRAVEL_S + 100);
    assert!(strangers(&s.round(&[r.clone()], 1000 + TRAVEL_S + 100, &late)).is_empty());
    // it is the owner's now: still not a stranger after the window
    let mut r2 = r.clone();
    r2.pending_since = None;
    assert!(strangers(&s.round(&[r2], 9000, &at(9000))).is_empty());
    // a card inserted outside the window is a stranger
    let mut o = plain(2, "standby", "8986444");
    o.pending_since = Some(1000 + TRAVEL_S + 50);
    assert_eq!(strangers(&s.round(&[o], 3000, &at(3000))).len(), 1);
    // switching it off ends it
    s.set_travel(false, &at(3001));
    assert_eq!(s.travel_left(&at(3002)), None);
}

#[test]
fn the_data_row_is_the_data_role_or_the_only_card() {
    let a = [plain(1, "standby", "1"), plain(2, "data", "2")];
    assert_eq!(data_row(&a).unwrap().slot, 2);
    let one = [plain(1, "off", "1"), Row::default()];
    assert_eq!(data_row(&one).unwrap().slot, 1);
    let two = [plain(1, "standby", "1"), plain(2, "standby", "2")];
    assert!(data_row(&two).is_none());
}

#[test]
fn turning_lost_mode_off_by_hand_dismisses_the_standing_alert_and_it_does_not_come_back() {
    let d = dir();
    let mut s = seeded(&d);
    s.round(&[plain(1, "data", "8986777")], 300, &at(300));
    assert_eq!(s.tick(&at(300 + LOST_AFTER_S)), vec![Act::EnterLost]);
    s.dismiss_alerts();
    let st = s.status(&at(2000));
    assert_eq!((st["stranger_alert"].as_bool(), st["lost_pending"].as_bool()), (Some(false), Some(false)));
    assert!(s.tick(&at(3000)).is_empty(), "no second entry for the same alert");
}

#[test]
fn accepting_with_no_baseline_and_no_recognised_card_makes_no_empty_baseline() {
    let d = dir();
    let mut s = Swap::load(d.0.clone());
    assert_eq!(s.status(&at(10))["seeded"], false);
    // a card whose identity is not read yet
    assert_eq!(s.accept_current(&[pending(1, "data")]), 0);
    assert_eq!(s.status(&at(11))["seeded"], false, "still no baseline");
    assert!(!d.0.join("known-cards.json").exists());
    // with a recognised card the baseline is made from it
    assert_eq!(s.accept_current(&[plain(1, "data", "8986111")]), 1);
    assert_eq!(s.status(&at(12))["seeded"], true);
}

#[test]
fn a_warning_is_standing_until_the_owner_accepts_the_card() {
    let d = dir();
    let mut s = seeded(&d);
    let thief = [plain(1, "data", "8986777")];
    s.round(&thief, 300, &at(300));
    assert!(s.is_standing("plain:8986777"));
    assert!(!s.is_standing("plain:8986000"));
    s.accept_current(&thief);
    assert!(!s.is_standing("plain:8986777"), "dismissed while it waited to be online");
}
