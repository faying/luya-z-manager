use super::*;

fn line(radio: u8, dom: u8, cause: u16, mcc: &str, mnc: &str) -> String {
    format!(
        "2026-09-26 06:01:11 : reject info: rej_radio {radio}, rej_srv_domain {dom}, rej_cause {cause},rej_mcc={mcc},rej_mnc={mnc} "
    )
}

fn open() -> Gate {
    Gate {
        enabled: true,
        in_call: false,
        esim_busy: false,
        apn_busy: false,
        searching: false,
        user_manual: false,
        human_recent: false,
        cutoff_left_s: Some(3600),
        restore_ok: true,
        pref_auto: true,
    }
}

#[test]
fn parses_real_lines() {
    let r = parse_line(&line(12, 2, 27, "440", "20")).unwrap();
    assert_eq!(
        r,
        Reject {
            radio: 12,
            domain: 2,
            cause: 27,
            plmn: "44020".into()
        }
    );
    // one-digit MNC padded to two
    assert_eq!(
        parse_line(&line(12, 2, 27, "460", "0")).unwrap().plmn,
        "46000"
    );
    assert_eq!(
        parse_line(&line(8, 3, 11, "441", "0")).unwrap().plmn,
        "44100"
    );
    // three-digit MNC kept
    assert_eq!(
        parse_line(&line(8, 2, 11, "310", "260")).unwrap().plmn,
        "310260"
    );
}

#[test]
fn rejects_partial_or_foreign_lines() {
    assert_eq!(
        parse_line("2026-12-06 : [system][notice] 5g domain 2, rmcc 460"),
        None
    );
    assert_eq!(
        parse_line("reject info: rej_radio 12, rej_srv_domain 2, rej_cause 27,rej_mcc=460"),
        None
    );
    assert_eq!(parse_line(&line(12, 2, 27, "4x0", "11")), None);
    assert_eq!(parse_line(&line(12, 2, 27, "460", "1234")), None);
    assert_eq!(parse_line(&line(12, 2, 27, "0", "0")), None);
}

#[test]
fn kinds() {
    let r = |dom, cause| Reject {
        radio: 8,
        domain: dom,
        cause,
        plmn: "46000".into(),
    };
    assert_eq!(kind(&r(3, 11)), Kind::Permanent);
    assert_eq!(kind(&r(2, 27)), Kind::Area);
    assert_eq!(kind(&r(2, 15)), Kind::Area);
    assert_eq!(kind(&r(2, 9)), Kind::Transient);
    // CS-only never stops data
    assert_eq!(kind(&r(1, 11)), Kind::Transient);
    assert_eq!(kind(&r(1, 18)), Kind::Transient);
}

#[test]
fn ledger_merges_and_caps() {
    let mut l = Ledger::default();
    let r = parse_line(&line(8, 3, 11, "440", "50")).unwrap();
    l.record("A|45501", "b1", 10, &r);
    l.record("A|45501", "b1", 20, &r);
    assert_eq!(l.rows.len(), 1);
    assert_eq!(
        (l.rows[0].count, l.rows[0].first, l.rows[0].last),
        (2, 10, 20)
    );
    // a new boot restarts `first`
    l.record("A|45501", "b2", 30, &r);
    assert_eq!((l.rows[0].first, l.rows[0].boot.as_str()), (30, "b2"));
    for i in 0..(LEDGER_KEEP as u64 + 10) {
        let x = Reject {
            radio: 8,
            domain: 2,
            cause: 11,
            plmn: format!("{:05}", 10000 + i),
        };
        l.record("A|45501", "b2", 100 + i, &x);
    }
    assert_eq!(l.rows.len(), LEDGER_KEEP);
    assert!(l.rows.iter().all(|r| r.last >= 110));
}

#[test]
fn permanent_only_after_identity_change() {
    let mut l = Ledger::default();
    let r = parse_line(&line(8, 3, 11, "334", "20")).unwrap();
    l.record("A|20601", "b", 100, &r);
    // same identity: never
    l.see_identity("A|20601", "b", 50);
    assert_eq!(
        pick(&l, &[], "A|20601", "b", Service::None, None, &open(), 400),
        Err(Hold::NoCandidate)
    );
    // the card switched identity after the refusal: one try on LTE
    l.see_identity("A|45400", "b", 300);
    assert_eq!(
        pick(&l, &[], "A|45400", "b", Service::None, None, &open(), 400),
        Ok(("33420".into(), None))
    );
}

#[test]
fn area_waits_and_n1_goes_to_lte() {
    let mut l = Ledger::default();
    l.record(
        "A|46011",
        "b",
        1000,
        &parse_line(&line(12, 2, 27, "460", "1")).unwrap(),
    );
    assert_eq!(
        pick(
            &l,
            &[],
            "A|46011",
            "b",
            Service::Weak,
            Some("46011"),
            &open(),
            1000 + 60
        ),
        Err(Hold::NoCandidate)
    );
    assert_eq!(
        pick(
            &l,
            &[],
            "A|46011",
            "b",
            Service::Weak,
            Some("46011"),
            &open(),
            1000 + AREA_RETRY_S
        ),
        Ok(("46001".into(), Some(7)))
    );
    // a #27 is skipped when the LTE-only form could not be undone
    let stale = Gate {
        restore_ok: false,
        ..open()
    };
    assert_eq!(
        pick(
            &l,
            &[],
            "A|46011",
            "b",
            Service::Weak,
            Some("46011"),
            &stale,
            1000 + AREA_RETRY_S
        ),
        Err(Hold::NoCandidate)
    );
    // #13 on NR: no AcT
    let mut l = Ledger::default();
    l.record(
        "A|46011",
        "b",
        0,
        &parse_line(&line(12, 2, 13, "460", "1")).unwrap(),
    );
    assert_eq!(
        pick(
            &l,
            &[],
            "A|46011",
            "b",
            Service::None,
            None,
            &open(),
            AREA_RETRY_S
        ),
        Ok(("46001".into(), None))
    );
}

#[test]
fn skips_old_boots_transients_3g_and_the_weak_serving_one() {
    let mut l = Ledger::default();
    l.record(
        "A|46011",
        "old",
        0,
        &parse_line(&line(8, 2, 13, "460", "0")).unwrap(),
    );
    l.record(
        "A|46011",
        "b",
        0,
        &parse_line(&line(8, 2, 17, "460", "1")).unwrap(),
    );
    l.record(
        "A|46011",
        "b",
        0,
        &parse_line(&line(5, 2, 13, "460", "2")).unwrap(),
    );
    l.record(
        "A|46011",
        "b",
        0,
        &parse_line(&line(8, 2, 13, "460", "11")).unwrap(),
    );
    let now = AREA_RETRY_S;
    assert_eq!(
        pick(
            &l,
            &[],
            "A|46011",
            "b",
            Service::Weak,
            Some("46011"),
            &open(),
            now
        ),
        Err(Hold::NoCandidate)
    );
    // with no service the serving one is fair game
    assert_eq!(
        pick(&l, &[], "A|46011", "b", Service::None, None, &open(), now),
        Ok(("46011".into(), None))
    );
}

#[test]
fn gates_and_budget() {
    let mut l = Ledger::default();
    l.record(
        "A|46011",
        "b",
        0,
        &parse_line(&line(8, 2, 13, "460", "0")).unwrap(),
    );
    let now = 2 * COOLDOWN_S;
    let p = |g: &Gate, tried: &[Tried], s| pick(&l, tried, "A|46011", "b", s, None, g, now);
    assert_eq!(p(&open(), &[], Service::Good), Err(Hold::ServiceOk));
    assert_eq!(
        p(
            &Gate {
                enabled: false,
                ..open()
            },
            &[],
            Service::None
        ),
        Err(Hold::Off)
    );
    assert_eq!(
        p(
            &Gate {
                in_call: true,
                ..open()
            },
            &[],
            Service::None
        ),
        Err(Hold::InCall)
    );
    assert_eq!(
        p(
            &Gate {
                user_manual: true,
                ..open()
            },
            &[],
            Service::None
        ),
        Err(Hold::UserManual)
    );
    assert_eq!(
        p(
            &Gate {
                cutoff_left_s: None,
                ..open()
            },
            &[],
            Service::None
        ),
        Err(Hold::CutoffClose)
    );
    assert_eq!(
        p(
            &Gate {
                cutoff_left_s: Some(CUTOFF_MARGIN_S),
                ..open()
            },
            &[],
            Service::None
        ),
        Err(Hold::CutoffClose)
    );
    // stale selection: only with an auto-like preference
    assert_eq!(
        p(
            &Gate {
                restore_ok: false,
                pref_auto: false,
                ..open()
            },
            &[],
            Service::None
        ),
        Err(Hold::CantRestore)
    );
    assert!(
        p(
            &Gate {
                restore_ok: false,
                pref_auto: true,
                ..open()
            },
            &[],
            Service::None
        )
        .is_ok()
    );
    let t = |plmn: &str, at| Tried {
        identity: "A|46011".into(),
        plmn: plmn.into(),
        at,
    };
    assert_eq!(
        p(&open(), &[t("46000", now - 60)], Service::None),
        Err(Hold::Budget)
    );
    assert!(p(&open(), &[t("46000", now - COOLDOWN_S)], Service::None).is_ok());
    let three = [t("1", now - 100), t("2", now - 200), t("3", now - 300)];
    assert_eq!(p(&open(), &three, Service::None), Err(Hold::Budget));
}

#[test]
fn cops_manual_only_safe_forms() {
    assert_eq!(
        cops_manual("46011", Some(7)).as_deref(),
        Some("AT+COPS=1,2,\"46011\",7")
    );
    assert_eq!(
        cops_manual("310260", None).as_deref(),
        Some("AT+COPS=1,2,\"310260\"")
    );
    for (p, a) in [
        ("4601", None),
        ("4601123", None),
        ("46O11", Some(7)),
        ("46011\"", None),
        ("46011", Some(0)),
        ("46011", Some(12)),
        ("46011", Some(2)),
    ] {
        assert_eq!(cops_manual(p, a), None, "{p} {a:?}");
    }
}

#[test]
fn every_kind_has_words() {
    for c in [2, 3, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 17, 18, 22, 27, 99] {
        let (zh, en) = cause_words(c);
        assert!(!zh.is_empty() && !en.is_empty());
    }
}

#[test]
fn auto_like_preferences() {
    for p in ["WL_AND_5G", "TCHGWL_5G", "NETWORK_auto"] {
        assert!(pref_is_auto(p), "{p}");
    }
    for p in ["Only_LTE", "WCDMA_AND_LTE", "LTE_AND_5G", "Only_5G", ""] {
        assert!(!pref_is_auto(p), "{p}");
    }
}

#[test]
fn restricted_service_goes_round_every_network() {
    let day = 24 * 3600;
    let now = 30 * day;
    let me = "A|22201";
    let mut l = Ledger::default();
    l.see_served(me, "33403", now - 7200);
    l.see_served("B|45412", "33490", now - 60);
    // Telcel refused the data (#14), AT&T refused the network (#11); Movistar only congested
    for (radio, dom, cause, mnc) in [(5, 2, 14, "20"), (8, 3, 11, "90"), (5, 2, 22, "3")] {
        let r = parse_line(&line(radio, dom, cause, "334", mnc)).unwrap();
        l.record(me, "b", now - 9000, &r);
    }
    let seen = vec!["334140".to_string(), "33420".to_string()];
    let g = open();
    let p = |tried: &[Tried], at: u64| pick_restricted(&l, tried, me, Some("33420"), &seen, &g, at);
    // 1. served first
    assert_eq!(p(&[], now), Ok(("33403".into(), None)));
    let mut tried = vec![Tried {
        identity: me.into(),
        plmn: "33403".into(),
        at: now,
    }];
    // one round per 15 minutes
    assert_eq!(p(&tried, now + NONE_ROUND_GAP_S - 1), Err(Hold::Budget));
    // 2. then seen and not refused (Altán from the search; B's AT&T row counts as seen for A? no:
    //    A itself was refused by AT&T, so AT&T is a refusal)
    let t1 = now + NONE_ROUND_GAP_S;
    assert_eq!(p(&tried, t1), Ok(("334140".into(), None)));
    tried.push(Tried {
        identity: me.into(),
        plmn: "334140".into(),
        at: t1,
    });
    // 3. then the refusals, the one it sits on included; oldest try first
    let t2 = t1 + NONE_ROUND_GAP_S;
    let r = p(&tried, t2).unwrap().0;
    assert!(r == "33420" || r == "33490", "{r}");
    tried.push(Tried {
        identity: me.into(),
        plmn: r.clone(),
        at: t2,
    });
    let t3 = t2 + NONE_ROUND_GAP_S;
    let r2 = p(&tried, t3).unwrap().0;
    assert!(r2 != r && (r2 == "33420" || r2 == "33490"), "{r2}");
    tried.push(Tried {
        identity: me.into(),
        plmn: r2,
        at: t3,
    });
    // 4. round again from the one tried longest ago: Movistar (tried at `now`)
    let t4 = t3 + NONE_ROUND_GAP_S;
    assert_eq!(p(&tried, t4), Ok(("33403".into(), None)));
    tried.push(Tried {
        identity: me.into(),
        plmn: "33403".into(),
        at: t4,
    });
    let t5 = t4 + NONE_ROUND_GAP_S;
    assert_eq!(p(&tried, t5), Ok(("334140".into(), None)));
    tried.push(Tried {
        identity: me.into(),
        plmn: "334140".into(),
        at: t5,
    });
    // a refusal waits an hour from its own last try; then it is the one tried longest ago
    let t6 = t5 + NONE_ROUND_GAP_S;
    assert_eq!(p(&tried, t6).unwrap().0, r);
}

#[test]
fn restricted_service_edges() {
    let now = 100 * 24 * 3600;
    let me = "A|22201";
    let g = open();
    // nothing known at all
    let l = Ledger::default();
    assert_eq!(
        pick_restricted(&l, &[], me, Some("33420"), &[], &g, now),
        Err(Hold::NoCandidate)
    );
    // a served network the card was refused by later is a refusal; served after, a served one
    let mut l = Ledger::default();
    l.see_served(me, "33420", now - 5000);
    let r = parse_line(&line(5, 2, 14, "334", "20")).unwrap();
    l.record(me, "b", now - 4000, &r);
    let tried = vec![Tried {
        identity: me.into(),
        plmn: "33420".into(),
        at: now - 1800,
    }];
    assert_eq!(
        pick_restricted(&l, &tried, me, Some("33403"), &[], &g, now),
        Err(Hold::Budget),
        "refused: an hour, not 30 minutes"
    );
    l.see_served(me, "33420", now - 3000);
    assert_eq!(
        pick_restricted(&l, &tried, me, Some("33403"), &[], &g, now),
        Ok(("33420".into(), None))
    );
    // too old to count
    assert_eq!(
        pick_restricted(
            &l,
            &[],
            me,
            Some("33403"),
            &[],
            &g,
            now + SERVED_MAX_AGE_S + 10_000
        ),
        Err(Hold::NoCandidate)
    );
    // #27 only in the LTE form, and only when it can be put back
    let mut l = Ledger::default();
    let r = parse_line(&line(12, 2, 27, "334", "20")).unwrap();
    l.record(me, "b", now - 100, &r);
    assert_eq!(
        pick_restricted(&l, &[], me, None, &[], &g, now),
        Ok(("33420".into(), Some(7)))
    );
    let stale = Gate {
        restore_ok: false,
        ..open()
    };
    assert_eq!(
        pick_restricted(&l, &[], me, None, &[], &stale, now),
        Err(Hold::NoCandidate)
    );
    // the gates and the day cap
    let held = Gate {
        in_call: true,
        ..open()
    };
    assert_eq!(
        pick_restricted(&l, &[], me, None, &[], &held, now),
        Err(Hold::InCall)
    );
    let many: Vec<Tried> = (0..NONE_MAX_PER_DAY as u64)
        .map(|i| Tried {
            identity: me.into(),
            plmn: "33499".into(),
            at: now - 23 * 3600 + i,
        })
        .collect();
    assert_eq!(
        pick_restricted(&l, &many, me, None, &[], &g, now),
        Err(Hold::Budget)
    );
    // junk from a search is ignored
    let l = Ledger::default();
    assert_eq!(
        pick_restricted(&l, &[], me, None, &["".into(), "12ab5".into()], &g, now),
        Err(Hold::NoCandidate)
    );
}

#[test]
fn served_notes_merge_refresh_and_cap() {
    let mut l = Ledger::default();
    assert!(l.serve_is_news("A|1", "33403", 1000));
    l.see_served("A|1", "33403", 1000);
    assert!(!l.serve_is_news("A|1", "33403", 1000 + SERVED_REFRESH_S - 1));
    assert!(l.serve_is_news("A|1", "33403", 1000 + SERVED_REFRESH_S));
    assert!(l.serve_is_news("A|2", "33403", 1000));
    l.see_served("A|1", "33403", 5000);
    l.see_served("A|1", "33403", 4000);
    assert_eq!(l.served.len(), 1);
    assert_eq!(l.served[0].last, 5000, "never goes back in time");
    for i in 0..(SERVED_KEEP as u64 + 5) {
        l.see_served("A|1", &format!("{}", 10000 + i), 10_000 + i);
    }
    assert_eq!(l.served.len(), SERVED_KEEP);
    assert!(l.served.iter().all(|s| s.plmn != "33403"), "oldest dropped");
}

#[test]
fn a_three_digit_mnc_compares_and_is_sent_padded() {
    assert!(same_plmn("33420", "334020"));
    assert!(!same_plmn("33420", "334002"));
    let seen = vec!["334020".to_string()];
    assert_eq!(cops_form("33420", &seen), "334020");
    // no search to go by: as it is, never padded by guess (Movistar: nwinfo 3, search 334030)
    assert_eq!(cops_form("33420", &[]), "33420");
    assert_eq!(cops_form("33403", &["334030".to_string()]), "33403");
    assert_eq!(cops_form("46000", &seen), "46000");
    assert_eq!(cops_form("310260", &[]), "310260");
    // the ledger's 5-digit spelling and the search's 6-digit one are the same network
    let mut l = Ledger::default();
    l.see_served("A|1", "33420", 100);
    l.see_served("A|1", "334020", 200);
    assert_eq!(l.served.len(), 1);
}

#[test]
fn an_unstable_network_is_left_alone_on_weak_signal_this_boot_only() {
    let me = "A|46011";
    let mut l = Ledger::default();
    // China Mobile refused the area (#13) long enough ago to be worth a try
    l.record(me, "b", 0, &parse_line(&line(8, 2, 13, "460", "0")).unwrap());
    let now = 2 * COOLDOWN_S;
    let weak = |l: &Ledger, boot: &str| {
        pick(l, &[], me, boot, Service::Weak, Some("46001"), &open(), now)
    };
    assert_eq!(weak(&l, "b"), Ok(("46000".into(), None)));
    assert!(l.mark_unstable(me, "46000", "b", now));
    // the same network spelled with the padded MNC is the same mark
    assert!(!l.mark_unstable(me, "460000", "b", now));
    assert_eq!(weak(&l, "b"), Err(Hold::Unstable));
    // another identity is not held by it
    assert!(!l.is_unstable("B|46000", "46000", "b"));
    // restricted service still goes round it (12-07 owner: every network in turn)
    assert_eq!(
        pick_restricted(&l, &[], me, Some("46001"), &[], &open(), now),
        Ok(("46000".into(), None))
    );
    // a new boot drops the old boot's marks when it adds one, and never reads them
    assert!(!l.is_unstable(me, "46000", "c"));
    assert!(l.mark_unstable(me, "46003", "c", now));
    assert_eq!(l.unstable.len(), 1);
}

#[test]
fn unstable_marks_are_capped() {
    let mut l = Ledger::default();
    for i in 0..(UNSTABLE_KEEP + 5) {
        assert!(l.mark_unstable("A|1", &format!("{}", 46000 + i), "b", i as u64));
    }
    assert_eq!(l.unstable.len(), UNSTABLE_KEEP);
    assert!(!l.is_unstable("A|1", "46000", "b"));
    assert!(l.is_unstable("A|1", &format!("{}", 46000 + UNSTABLE_KEEP + 4), "b"));
}
