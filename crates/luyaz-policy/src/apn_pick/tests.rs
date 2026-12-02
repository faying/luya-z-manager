//! Card-change decision tests. Profile matching, the notice and the file are host side and are
//! tested there.
use super::*;

// Fake ICCIDs: these repos sync to a public mirror.
const A: &str = "8900000000000000001";
const B: &str = "8900000000000000002";

type Apn = Option<(bool, Option<String>)>;

fn apn(manual: bool, sel: Option<&str>) -> Apn {
    Some((manual, sel.map(str::to_string)))
}

/// Two looks at `iccid`; the first never acts. Commits like the watcher
/// does when the action is None.
fn twice(s: &mut Store, w: &mut Watch, iccid: &str, a: Apn) -> Action {
    assert_eq!(
        decide(s, w, iccid, false, || a.clone()),
        NOTHING,
        "first read never acts"
    );
    let d = decide(s, w, iccid, false, || a);
    if let (Action::None, Some(c)) = (&d.action, &d.card) {
        s.last_iccid = c.clone();
    }
    d.action
}

fn store_with_pick() -> Store {
    let mut s = Store {
        last_iccid: A.into(),
        ..Default::default()
    };
    s.picks.insert(
        A.into(),
        Pick {
            manual_id: "manu4".into(),
            apn: "ctnet".into(),
        },
    );
    s
}

/// core answered op_busy (D40): the watcher leaves the Watch as it is,
/// so the next look acts again, and it never counts toward giving up.
#[test]
fn op_busy_is_retried_and_not_counted() {
    let mut s = store_with_pick();
    s.last_iccid = B.into();
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, A, apn(false, None)),
        Action::Use("manu4".into())
    );
    for _ in 0..(MAX_FAILS + 2) {
        let d = decide(&s, &mut w, A, false, || apn(false, None));
        assert_eq!(d.action, Action::Use("manu4".into()));
        assert!(w.eager(), "keeps looking soon");
    }
    assert_eq!(w.fails, 0);
}

#[test]
fn iccid_pad_and_tail() {
    assert_eq!(norm_iccid("8900000000000000072F"), "8900000000000000072");
    assert_eq!(tail4("8900000000000000001"), "0001");
    assert_eq!(tail4("12"), "12");
}

#[test]
fn iot_names() {
    for a in ["ctiot", "CMIOT5G", "m2m.example", "iot.1nce.net"] {
        assert!(is_iot(a), "{a}");
    }
    for a in ["ctnet", "plus.4g", "uad5gn.au-net.ne.jp", "cmnet"] {
        assert!(!is_iot(a), "{a}");
    }
}

#[test]
fn same_card_does_nothing_and_reads_no_apn() {
    let s = store_with_pick();
    let mut w = Watch::default();
    for _ in 0..3 {
        assert_eq!(
            decide(&s, &mut w, A, false, || panic!(
                "no APN read without a card change"
            )),
            NOTHING
        );
    }
}

#[test]
fn new_card_while_on_our_copy_goes_auto() {
    let mut s = store_with_pick();
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, B, apn(true, Some("manu4"))),
        Action::Auto
    );
    assert_eq!(s.last_iccid, A, "not committed until the switch worked");
}

#[test]
fn picking_card_back_uses_its_pick() {
    let mut s = store_with_pick();
    s.last_iccid = B.into();
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, A, apn(false, None)),
        Action::Use("manu4".into())
    );
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, A, apn(true, Some("manu4"))),
        Action::None,
        "already dialling it"
    );
    assert_eq!(s.last_iccid, A);
}

#[test]
fn going_from_one_pick_to_another_is_one_switch() {
    let mut s = store_with_pick();
    s.picks.insert(
        B.into(),
        Pick {
            manual_id: "manu5".into(),
            apn: "plus.4g".into(),
        },
    );
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, B, apn(true, Some("manu4"))),
        Action::Use("manu5".into())
    );
}

#[test]
fn owners_own_manual_apn_is_never_touched() {
    let mut s = store_with_pick();
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, B, apn(true, Some("manu2"))),
        Action::None
    );
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, A, apn(true, Some("manu2"))),
        Action::None
    );
}

#[test]
fn new_card_on_auto_with_no_pick_does_nothing() {
    let mut s = store_with_pick();
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, B, apn(false, Some("manu4"))),
        Action::None
    );
    assert_eq!(s.last_iccid, B, "learned");
}

#[test]
fn empty_flicker_and_busy_never_act() {
    let s = store_with_pick();
    let mut w = Watch::default();
    let a = || apn(true, Some("manu4"));
    assert_eq!(decide(&s, &mut w, B, false, a), NOTHING);
    assert_eq!(decide(&s, &mut w, "", false, a), NOTHING);
    assert_eq!(
        decide(&s, &mut w, B, false, a),
        NOTHING,
        "the empty read restarted the count"
    );
    assert_eq!(decide(&s, &mut w, B, true, a), NOTHING);
    assert_eq!(decide(&s, &mut w, B, true, a), NOTHING);
}

#[test]
fn unreadable_apn_state_retries() {
    let s = store_with_pick();
    let mut w = Watch::default();
    assert_eq!(decide(&s, &mut w, B, false, || None), NOTHING);
    assert_eq!(
        decide(&s, &mut w, B, false, || None),
        NOTHING,
        "can't read the APN: no card commit"
    );
    let d = decide(&s, &mut w, B, false, || apn(true, Some("manu4")));
    assert_eq!(
        d,
        Decision {
            action: Action::Auto,
            card: Some(B.into())
        }
    );
}

#[test]
fn failed_claim_or_switch_is_retried_on_the_next_look() {
    let s = store_with_pick();
    let mut w = Watch::default();
    let a = || apn(true, Some("manu4"));
    assert_eq!(decide(&s, &mut w, B, false, a), NOTHING);
    assert_eq!(decide(&s, &mut w, B, false, a).action, Action::Auto);
    // The watcher could not claim / the switch failed: nothing committed,
    // the very next look acts again (no new two-read wait).
    assert!(w.eager());
    w.fails += 1;
    assert_eq!(decide(&s, &mut w, B, false, a).action, Action::Auto);
    assert_eq!(w.fails, 1, "fail count kept for the same card");
}

#[test]
fn first_run_only_learns_the_card() {
    let mut s = Store::default();
    let mut w = Watch::default();
    assert_eq!(
        twice(&mut s, &mut w, A, apn(true, Some("manu4"))),
        Action::None
    );
    assert_eq!(s.last_iccid, A);
}

/// Replay = the same decision on recorded inputs, and it tells whether the APN state was asked.
#[test]
fn replay_matches_decide() {
    let s = store_with_pick();
    let seen = Watch {
        pending: B.into(),
        seen: 1,
        fails: 0,
    };
    let (d, w, asked) = replay(
        &s,
        &seen,
        B,
        false,
        &ApnRead::Read {
            manual: true,
            selected: Some("manu4".into()),
        },
    );
    assert_eq!(
        d,
        Decision {
            action: Action::Auto,
            card: Some(B.into())
        }
    );
    assert_eq!((w.seen, asked), (2, true));
    let (d, w, asked) = replay(&s, &Watch::default(), B, false, &ApnRead::NotAsked);
    assert_eq!((d, w.seen, asked), (NOTHING, 1, false));
    let (d, _, asked) = replay(&s, &seen, B, false, &ApnRead::Unread);
    assert_eq!((d, asked), (NOTHING, true));
}

// ── card × network ─────────────────────────────────────────────────────────

fn net(iccid: &str, hplmn: &str, mcc: &str) -> NetId {
    NetId {
        iccid: iccid.into(),
        hplmn: hplmn.into(),
        mcc: mcc.into(),
    }
}

fn np(id: &str, apn: &str, at: u64) -> NetPick {
    NetPick {
        manual_id: id.into(),
        apn: apn.into(),
        at,
    }
}

/// Two looks at `id`, committing as the watcher does when there is nothing to switch.
fn walk(s: &mut Store, w: &mut Watch, id: &NetId, a: Apn) -> Action {
    assert_eq!(
        look(s, w, id, false, || a.clone()),
        NOTHING,
        "first read never acts"
    );
    let d = look(s, w, id, false, || a);
    if let (Action::None, Some(c)) = (&d.action, &d.card) {
        s.last_net = seen_net(s, id);
        s.last_iccid = c.clone();
    }
    d.action
}

/// A on the 455 01 card in the US, with memories.
fn travelled() -> Store {
    let mut s = Store {
        last_iccid: A.into(),
        last_net: format!("{A}|45501|310"),
        ..Default::default()
    };
    s.by_net
        .insert(format!("{A}|45501|310"), np("manu5", "us", 10));
    s.by_net
        .insert(format!("{A}|45501|302"), np("manu6", "ca", 20));
    s.by_net
        .insert(format!("{A}|26201|302"), np("manu7", "de", 30));
    s
}

#[test]
fn home_network_uses_the_cards_mnc_length() {
    assert_eq!(hplmn("455010000000001", "455", "01"), "45501");
    assert_eq!(hplmn("310260000000001", "310", "260"), "310260");
    // the card's MNC unreadable or not this IMSI's: six digits
    assert_eq!(hplmn("455010000000001", "", ""), "455010");
    assert_eq!(hplmn("455010000000001", "460", "00"), "455010");
    assert_eq!(hplmn("455010000000001", "455", "0"), "455010");
    for bad in ["", "45501", "abcdefgh"] {
        assert_eq!(hplmn(bad, "455", "01"), "", "{bad}");
    }
    assert_eq!(mcc_text(Some(310)), "310");
    for bad in [None, Some(0), Some(-1), Some(1000), Some(99)] {
        assert_eq!(mcc_text(bad), "", "{bad:?}");
    }
}

#[test]
fn a_key_needs_all_three_parts() {
    assert_eq!(net(A, "45501", "310").key(), Some(format!("{A}|45501|310")));
    for id in [
        net("", "45501", "310"),
        net(A, "", "310"),
        net(A, "45501", ""),
    ] {
        assert_eq!(id.key(), None);
        assert_eq!(NetId::parse(&id.text()), id);
    }
}

#[test]
fn lookup_goes_exact_then_same_home_then_the_card() {
    let mut s = store_with_pick(); // picks[A] = manu4
    s.by_net = travelled().by_net;
    s.by_net
        .insert(format!("{A}|310260|334"), np("manu8", "other-home", 40));
    s.by_net
        .insert(format!("{B}|45501|334"), np("manu9", "other-card", 50));
    let got = |id: &NetId| lookup(&s, id).map(|(p, f)| (p.manual_id, f));
    assert_eq!(
        got(&net(A, "45501", "310")),
        Some(("manu5".into(), Found::Exact))
    );
    // a new country: the latest of this card and home network
    assert_eq!(
        got(&net(A, "45501", "334")),
        Some(("manu6".into(), Found::SameHome))
    );
    assert_eq!(
        got(&net(A, "45501", "")),
        Some(("manu6".into(), Found::SameHome))
    );
    // another home network: only the card's own pick
    assert_eq!(
        got(&net(A, "23410", "310")),
        Some(("manu4".into(), Found::Card))
    );
    assert_eq!(got(&net(A, "", "310")), Some(("manu4".into(), Found::Card)));
    assert_eq!(got(&net(B, "23410", "310")), None);
}

/// A travel eSIM: one ICCID, the country or the IMSI changes.
#[test]
fn a_new_country_or_imsi_is_a_change_after_two_reads() {
    let s = travelled();
    // same country, same IMSI: nothing, and no APN read
    let mut w = Watch::default();
    for _ in 0..3 {
        let d = look(&s, &mut w, &net(A, "45501", "310"), false, || {
            panic!("no read")
        });
        assert_eq!(d, NOTHING);
    }
    let go = |id: NetId, a: Apn| walk(&mut s.clone(), &mut Watch::default(), &id, a);
    // the country changes: on our copy → the new country's
    assert_eq!(
        go(net(A, "45501", "302"), apn(true, Some("manu5"))),
        Action::Use("manu6".into())
    );
    // the IMSI changes
    assert_eq!(
        go(net(A, "26201", "302"), apn(true, Some("manu5"))),
        Action::Use("manu7".into())
    );
    // from automatic too
    assert_eq!(
        go(net(A, "45501", "302"), apn(false, None)),
        Action::Use("manu6".into())
    );
    // an IMSI with nothing remembered, while on our copy → automatic
    assert_eq!(
        go(net(A, "99999", "302"), apn(true, Some("manu5"))),
        Action::Auto
    );
    assert_eq!(go(net(A, "99999", "302"), apn(false, None)), Action::None);
    // the owner's own manual APN is never touched
    assert_eq!(
        go(net(A, "45501", "302"), apn(true, Some("manu2"))),
        Action::None
    );
}

#[test]
fn a_flicker_busy_or_an_unreadable_part_is_no_change() {
    let s = travelled();
    let mut w = Watch::default();
    let none = || -> Apn { panic!("no read") };
    for id in [
        net(A, "45501", ""),
        net(A, "", ""),
        net(A, "", "310"),
        net("", "45501", "302"),
    ] {
        assert_eq!(look(&s, &mut w, &id, false, none), NOTHING);
        assert!(!pending(&s, &id));
    }
    // one read of another country, then the old one again: the count starts over
    let ca = net(A, "45501", "302");
    assert!(pending(&s, &ca));
    assert_eq!(look(&s, &mut w, &ca, false, none), NOTHING);
    assert_eq!(
        look(&s, &mut w, &net(A, "45501", "310"), false, none),
        NOTHING
    );
    assert_eq!(look(&s, &mut w, &ca, false, none), NOTHING);
    assert_eq!(look(&s, &mut w, &ca, true, none), NOTHING);
    assert_eq!(look(&s, &mut w, &ca, false, none), NOTHING);
    // an unreadable part keeps what was known
    assert_eq!(seen_net(&s, &net(A, "45501", "")), format!("{A}|45501|310"));
    assert_eq!(seen_net(&s, &net(B, "45501", "")), format!("{B}|45501|"));
}

/// An old file (no `last_net`), a first run, or a part read late: noted, nothing switched.
#[test]
fn what_was_never_seen_is_learned_without_switching() {
    let mut s = store_with_pick();
    s.by_net
        .insert(format!("{A}|45501|302"), np("manu6", "ca", 20));
    let id = net(A, "45501", "302");
    assert!(!pending(&s, &id));
    assert_eq!(walk(&mut s, &mut Watch::default(), &id, None), Action::None);
    assert_eq!(s.last_net, id.text());
    let mut first = Store::default();
    assert_eq!(
        walk(&mut first, &mut Watch::default(), &id, None),
        Action::None
    );
    assert_eq!((first.last_iccid.as_str(), first.last_net), (A, id.text()));
}

#[test]
fn a_card_change_picks_by_network() {
    let mut s = store_with_pick();
    s.last_net = format!("{A}|45501|310");
    s.by_net
        .insert(format!("{B}|44010|310"), np("manu9", "jp", 5));
    assert_eq!(
        walk(
            &mut s.clone(),
            &mut Watch::default(),
            &net(B, "44010", "310"),
            apn(true, Some("manu4"))
        ),
        Action::Use("manu9".into())
    );
    // coming back: A has only its card pick; a by-network copy counts as ours
    s.last_iccid = B.into();
    s.last_net = format!("{B}|44010|310");
    assert_eq!(
        walk(
            &mut s,
            &mut Watch::default(),
            &net(A, "45501", "310"),
            apn(true, Some("manu9"))
        ),
        Action::Use("manu4".into())
    );
}

/// The card's MNC unreadable for a moment gives six digits instead of five: the same network.
#[test]
fn a_five_or_six_digit_reading_of_one_network_is_no_change() {
    let s = travelled(); // last: 45501 in 310
    for id in [net(A, "455010", "310"), net(A, "45501", "310")] {
        assert!(!pending(&s, &id), "{}", id.hplmn);
        let mut w = Watch::default();
        for _ in 0..3 {
            assert_eq!(look(&s, &mut w, &id, false, || panic!("no read")), NOTHING);
        }
    }
    let mut six = travelled();
    six.last_net = format!("{A}|455010|310");
    assert!(!pending(&six, &net(A, "45501", "310")));
    assert!(pending(&six, &net(A, "45502", "310")));
    assert!(same_home_network("45501", "455010") && !same_home_network("45501", "455020"));
}
