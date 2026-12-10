//! `lz.rs`: the SMS passphrase. Commands are screened once, the PIN reaches no store, no
//! exit, no file; a wrong PIN locks, an old or repeated command does not run.

use luyaz_api::clock::BootTime;
use serde_json::{Value, json};

use super::*;
use crate::sms_journal::{Journal, Source, text_of};

const PIN: &str = "Qk4821";
const OWNER: &str = "+8613800001111";

fn at(secs: u64) -> Stamp {
    Stamp {
        wall: 1_000_000 + secs as i64,
        trusted: true,
        utc_offset: 0,
        // well past the state's baseline (born at boot second 0)
        boot: Some(BootTime {
            boot_id: "boot-a".into(),
            seconds: 1000 + secs,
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
    let d = std::env::temp_dir().join(format!("lz-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// An `Lz` whose state is old enough to be past its baseline (made at boot-second 0).
fn lz_in(d: &Dir) -> Lz {
    let born = Mark {
        boot_id: Some("boot-a".into()),
        boot_s: Some(0),
        clock_trusted: true,
        t: 1_000_000,
    };
    let st = State {
        salt: "salt".into(),
        born: Some(born),
        ..State::default()
    };
    std::fs::write(d.0.join(STATE_NAME), serde_json::to_vec(&st).unwrap()).unwrap();
    let l = Lz::new(d.0.clone());
    l.set(Some(&[OWNER.to_string()]), Some(PIN)).unwrap();
    l
}

fn row(id: u64, from: &str, date: &str, text: &str) -> Value {
    json!({"id": id, "number": from, "date": date, "content": ucs2_hex(text), "tag": 1})
}

fn queued(l: &Lz) -> Vec<Queued> {
    l.queue()
}

#[test]
fn commands_are_read_loosely_and_everything_else_is_left_alone() {
    let p = parse("lz where 1234").unwrap();
    assert_eq!((p.cmd, p.pin.as_deref()), (Cmd::Where, Some("1234")));
    // full-width letters, digits and spaces
    let p = parse("ＬＺ　ＷＨＥＲＥ　１２３４").unwrap();
    assert_eq!(
        (p.cmd, p.pin.as_deref(), p.word.as_str()),
        (Cmd::Where, Some("1234"), "WHERE")
    );
    assert_eq!(parse("LZ off 9").unwrap().cmd, Cmd::Off);
    assert_eq!(parse("LZ LOST 123456").unwrap().cmd, Cmd::Lost);
    assert_eq!(parse("lz flash 1").unwrap().cmd, Cmd::Flash);
    assert_eq!(parse("LZ LOOK 123456").unwrap().cmd, Cmd::Other);
    // no pin, or more words than a pin
    assert_eq!(parse("LZ WHERE").unwrap().pin, None);
    assert_eq!(parse("LZ WHERE 12 34").unwrap().pin, None);
    assert!(parse("hello LZ WHERE 1234").is_none());
    assert!(parse("LZWHERE 1234").is_none());
    assert!(parse("Your code is 5521").is_none());
    // a word that is not letters is not echoed
    assert_eq!(
        mask(&parse("LZ 99999 1").unwrap(), Verdict::Bad),
        "LZ [PIN 错误]"
    );
    assert_eq!(
        mask_text("LZ WHERE 1234").as_deref(),
        Some("LZ WHERE [PIN ***]")
    );
    assert_eq!(mask_text("hello"), None);
}

#[test]
fn numbers_match_with_or_without_a_country_code() {
    assert!(same_number("+8613800001111", "+8613800001111"));
    assert!(same_number("+8613800001111", "008613800001111"));
    assert!(same_number("00380001111000", "00380001111000"));
    assert!(!same_number("+8613800001111", "+8613800001112"));
    assert!(!same_number("10086", "+8610086")); // too short to trust a suffix
    assert!(!same_number("", "+8613800001111"));
    // the firmware's UCS-2 hex of a number
    assert!(same_number(&ucs2_hex("+8613800001111"), "+8613800001111"));
}

#[test]
fn a_good_command_from_the_owner_is_queued_without_the_pin_and_masked() {
    let d = dir();
    let l = lz_in(&d);
    let mut items = vec![row(
        1,
        OWNER,
        "26,12,05,10,00,00,+32",
        &format!("LZ WHERE {PIN}"),
    )];
    screen_items(&l, &mut items, &at(100));
    assert_eq!(
        text_of(items[0]["content"].as_str().unwrap()),
        "LZ WHERE [PIN 正确]"
    );
    let q = queued(&l);
    assert_eq!(q.len(), 1);
    assert_eq!(
        (q[0].cmd.as_str(), q[0].st.as_str(), q[0].sender.as_str()),
        ("where", "new", "8613800001111")
    );
    // a rescan of the same message: same answer, not queued again
    let mut again = vec![row(
        9,
        OWNER,
        "26,12,05,10,00,00,+32",
        &format!("LZ WHERE {PIN}"),
    )];
    screen_items(&l, &mut again, &at(130));
    assert_eq!(
        text_of(again[0]["content"].as_str().unwrap()),
        "LZ WHERE [PIN 正确]"
    );
    assert_eq!(queued(&l).len(), 1);
}

#[test]
fn a_wrong_pin_a_stranger_and_a_missing_pin_run_nothing() {
    let d = dir();
    let l = lz_in(&d);
    let mut items = vec![
        row(4, OWNER, "d4", "LZ LOOK Qk4821"),
        row(1, OWNER, "d1", "LZ WHERE 0000"),
        row(2, "10086", "d2", &format!("LZ WHERE {PIN}")),
        row(3, OWNER, "d3", "LZ WHERE"),
    ];
    screen_items(&l, &mut items, &at(100));
    let said: Vec<String> = items
        .iter()
        .map(|i| text_of(i["content"].as_str().unwrap()))
        .collect();
    assert_eq!(said[0], "LZ [PIN 正确]"); // an unknown word: checked, masked, not run, not echoed
    assert_eq!(said[1], "LZ WHERE [PIN 错误]");
    assert_eq!(said[2], "LZ WHERE [PIN 错误]"); // right PIN, wrong number: not correct
    assert_eq!(said[3], "LZ WHERE [PIN 错误]");
    assert!(queued(&l).is_empty());
    let v = l.view(&at(100));
    assert_eq!(v["denied"], 1);
    assert_eq!(v["failed_recent"], 2); // the stranger is not counted
}

#[test]
fn five_wrong_pins_lock_the_commands_for_an_hour() {
    let d = dir();
    let l = lz_in(&d);
    for i in 0..5 {
        let mut it = vec![row(i, OWNER, &format!("w{i}"), "LZ WHERE 0000")];
        screen_items(&l, &mut it, &at(100 + i));
    }
    assert_eq!(l.view(&at(110))["locked"], true);
    // the right PIN is not looked at while locked
    let mut it = vec![row(9, OWNER, "ok1", &format!("LZ WHERE {PIN}"))];
    screen_items(&l, &mut it, &at(200));
    assert_eq!(
        text_of(it[0]["content"].as_str().unwrap()),
        "LZ WHERE [PIN 错误]"
    );
    assert!(queued(&l).is_empty());
    // an hour later it works again
    let mut it = vec![row(10, OWNER, "ok2", &format!("LZ WHERE {PIN}"))];
    screen_items(&l, &mut it, &at(100 + 3600 + 10));
    assert_eq!(
        text_of(it[0]["content"].as_str().unwrap()),
        "LZ WHERE [PIN 正确]"
    );
    assert_eq!(queued(&l).len(), 1);
    // setting a new PIN lifts a lock at once
    for i in 0..5 {
        let mut it = vec![row(20 + i, OWNER, &format!("x{i}"), "LZ OFF 0000")];
        screen_items(&l, &mut it, &at(5000 + i));
    }
    assert_eq!(l.view(&at(5010))["locked"], true);
    l.set(None, Some("NewPin77")).unwrap();
    assert_eq!(l.view(&at(5010))["locked"], false);
}

#[test]
fn the_same_wrong_message_counts_once() {
    let d = dir();
    let l = lz_in(&d);
    for n in 0..8 {
        let mut it = vec![row(n, OWNER, "same", "LZ WHERE 0000")];
        screen_items(&l, &mut it, &at(100 + n));
    }
    let v = l.view(&at(120));
    assert_eq!(
        (v["failed_recent"].as_u64(), v["locked"].clone()),
        (Some(1), json!(false))
    );
}

#[test]
fn a_command_runs_once_and_not_when_old() {
    let d = dir();
    let l = lz_in(&d);
    let mut it = vec![
        row(1, OWNER, "a", &format!("LZ WHERE {PIN}")),
        row(2, OWNER, "b", &format!("LZ OFF {PIN}")),
    ];
    screen_items(&l, &mut it, &at(100));
    // the first is fresh: handed out once, claimed
    let first = l.claim(&at(160)).unwrap();
    assert_eq!(first.cmd, "where");
    // the second is claimed next, the first never again (even before it finished)
    let second = l.claim(&at(170)).unwrap();
    assert_eq!(second.cmd, "off");
    assert!(l.claim(&at(180)).is_none());
    l.finish(&first.key, "sent");
    assert!(l.claim(&at(190)).is_none());
    assert_eq!(
        queued(&l).iter().find(|e| e.key == first.key).unwrap().st,
        "done"
    );
    // a claimed one survives a restart as claimed: a new Lz over the same files runs nothing
    let l2 = Lz::new(d.0.clone());
    assert!(l2.claim(&at(200)).is_none());
    // older than ten minutes: marked expired, not handed out
    let mut it = vec![row(3, OWNER, "c", &format!("LZ WHERE {PIN}"))];
    screen_items(&l, &mut it, &at(300));
    assert!(l.claim(&at(300 + MAX_AGE_S + 1)).is_none());
    assert_eq!(queued(&l).last().unwrap().out, "expired");
}

#[test]
fn a_command_from_before_a_reboot_with_an_untrusted_clock_is_not_run() {
    let d = dir();
    let l = lz_in(&d);
    let mut it = vec![row(1, OWNER, "a", &format!("LZ WHERE {PIN}"))];
    screen_items(&l, &mut it, &at(100));
    let mut later = at(50);
    later.boot = Some(BootTime {
        boot_id: "boot-b".into(),
        seconds: 50,
    });
    later.trusted = false;
    assert!(l.claim(&later).is_none());
}

#[test]
fn replies_are_capped_per_hour() {
    let d = dir();
    let l = lz_in(&d);
    for i in 0..REPLIES_PER_HOUR {
        assert!(l.take_reply(&at(100 + i as u64)), "reply {i}");
    }
    assert!(!l.take_reply(&at(200)));
    assert!(l.take_reply(&at(100 + 3601)));
}

#[test]
fn a_state_made_anew_does_not_replay_what_the_store_still_holds() {
    let d = dir();
    // no state file: made now (born = this boot, second 0), config kept
    let l = Lz::new(d.0.clone());
    l.set(Some(&[OWNER.to_string()]), Some(PIN)).unwrap();
    let born_at = l.lock().state.born.clone().unwrap();
    let boot = born_at.boot_id.clone();
    let base = born_at.boot_s.unwrap_or(0);
    let in_boot = |s: u64| Stamp {
        wall: 1_000_000,
        trusted: true,
        utc_offset: 0,
        boot: Some(BootTime {
            boot_id: boot.clone().unwrap_or_default(),
            seconds: base + s,
        }),
    };
    let mut old = vec![row(1, OWNER, "old", &format!("LZ WHERE {PIN}"))];
    screen_items(&l, &mut old, &in_boot(5));
    assert_eq!(
        text_of(old[0]["content"].as_str().unwrap()),
        "LZ WHERE [PIN 错误]"
    );
    assert!(queued(&l).is_empty());
    // the same message seen again later stays what it was
    screen_items(&l, &mut old, &in_boot(BASELINE_S + 60));
    assert!(queued(&l).is_empty());
    // a new one after the window runs
    let mut new = vec![row(2, OWNER, "new", &format!("LZ WHERE {PIN}"))];
    screen_items(&l, &mut new, &in_boot(BASELINE_S + 60));
    assert_eq!(queued(&l).len(), 1);
}

#[test]
fn the_config_keeps_no_pin_and_checks_the_list() {
    let d = dir();
    let l = lz_in(&d);
    let on_disk = std::fs::read_to_string(d.0.join(CONFIG_NAME)).unwrap();
    assert!(!on_disk.contains(PIN));
    assert!(l.set(Some(&["12".to_string()]), None).is_err());
    assert!(l.set(None, Some("12")).is_err());
    assert!(l.set(None, Some("a b c d")).is_err());
    assert!(
        l.set(
            Some(&(0..6).map(|i| format!("1380000111{i}")).collect::<Vec<_>>()),
            None
        )
        .is_err()
    );
    // the failed sets changed nothing
    assert_eq!(l.view(&at(1))["whitelist"], json!([OWNER]));
    assert!(ct_eq(b"abc", b"abc") && !ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"ab"));
}

/// Every place SMS text can come out: nothing shows the PIN, in any width, as text or hex,
/// and none of the files holds it.
#[test]
fn the_pin_is_in_no_journal_forwarder_plugin_list_or_file() {
    let d = dir();
    let l = lz_in(&d);
    let wide = "ＬＺ　ＷＨＥＲＥ　Ｑｋ４８２１";
    let mut items = vec![
        row(
            1,
            OWNER,
            "26,12,05,10,00,00,+32",
            &format!("LZ WHERE {PIN}"),
        ),
        row(2, OWNER, "26,12,05,10,01,00,+32", wide),
        row(
            3,
            "10086",
            "26,12,05,10,02,00,+32",
            &format!("lz off {PIN}"),
        ),
        row(4, OWNER, "26,12,05,10,03,00,+32", "ordinary text 4821"),
    ];
    // the exit every reader goes through (sms.list_after)
    screen_items(&l, &mut items, &at(100));
    let secret = [PIN, "Qk4821", "ｋ４８２１", "４８２１"];
    let hex_secret: Vec<String> = [PIN, "Ｑｋ４８２１", "４８２１"]
        .iter()
        .map(|s| ucs2_hex(s))
        .collect();
    let clean = |s: &str, who: &str| {
        for p in secret {
            assert!(!s.contains(p), "{who} shows {p}: {s}");
        }
        for h in &hex_secret {
            assert!(
                !s.to_ascii_uppercase().contains(h.as_str()),
                "{who} shows hex of the pin"
            );
        }
    };
    // sms-forward / the web list / plugins' list: the rows themselves
    for i in &items[..3] {
        clean(&text_of(i["content"].as_str().unwrap()), "list_after");
        clean(i["content"].as_str().unwrap(), "list_after (raw)");
    }
    assert_eq!(
        text_of(items[3]["content"].as_str().unwrap()),
        "ordinary text 4821"
    );
    // the journal and the plugin cursor
    let jp = d.0.join("sms-journal.json");
    let mut j = Journal::open(jp.clone());
    j.ingest(&[], true, &Source::Unknown).unwrap();
    let src = Source::Sim(crate::sms_journal::sim_key(b"s", "89860"));
    j.ingest(&items, false, &src).unwrap();
    j.ingest(&items, true, &src).unwrap(); // a rescan
    let read = j.read(None, 0, 50);
    for e in read["entries"].as_array().unwrap() {
        clean(e["text"].as_str().unwrap(), "plugin cursor");
        clean(e["sender"].as_str().unwrap(), "plugin cursor sender");
    }
    let texts: Vec<&str> = read["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert!(
        texts.contains(&"LZ WHERE [PIN 正确]") && texts.contains(&"LZ OFF [PIN 错误]"),
        "{texts:?}"
    );
    // the block built from raw firmware rows
    for raw in [format!("LZ WHERE {PIN}"), wide.to_string()] {
        clean(&mask_plain_with(&l, raw), "sms_list");
    }
    // the bytes on disk: journal (+ .prev), lz state, config, queue
    for entry in std::fs::read_dir(&d.0).unwrap() {
        let p = entry.unwrap().path();
        let bytes = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
        clean(&bytes, &p.display().to_string());
    }
    assert!(d.0.join(QUEUE_NAME).exists());
}

#[test]
fn without_lost_and_found_an_lz_text_is_left_alone_and_nothing_is_written() {
    let d = dir();
    // nothing set, a number only, a PIN only: none of them acts
    for case in 0..3 {
        let l = Lz::new(d.0.clone());
        match case {
            0 => {}
            1 => l.set(Some(&[OWNER.to_string()]), None).unwrap(),
            _ => l.set(None, Some("OnlyPin1")).unwrap(),
        }
        assert!(!l.configured(), "case {case}");
        let mut items = vec![row(1, OWNER, "d", &format!("LZ WHERE {PIN}"))];
        let before = items.clone();
        // (setting a PIN is the owner's own act and may write the state; screening must not)
        let state_before = std::fs::read(d.0.join(STATE_NAME)).ok();
        screen_items(&l, &mut items, &at(100));
        assert_eq!(items, before, "case {case}: the text is not rewritten");
        assert_eq!(
            mask_plain_with(&l, format!("LZ WHERE {PIN}")),
            format!("LZ WHERE {PIN}")
        );
        assert!(l.queue().is_empty());
        assert_eq!(
            std::fs::read(d.0.join(STATE_NAME)).ok(),
            state_before,
            "case {case}: state untouched"
        );
        assert!(
            case == 2 || !d.0.join(STATE_NAME).exists(),
            "case {case}: no state file"
        );
        let _ = std::fs::remove_file(d.0.join(STATE_NAME));
        let _ = std::fs::remove_file(d.0.join(CONFIG_NAME));
    }
}

/// An hour-long limit made while the clock could not be trusted ends with the boot it was made in.
#[test]
fn limits_written_with_an_untrusted_clock_do_not_outlive_the_boot() {
    for later_trusted in [true, false] {
        let d = dir();
        let l = lz_in(&d);
        // a boot whose clock is not trusted: five wrong PINs lock, the replies are used up
        let weak = |s: u64| {
            let mut a = at(s);
            a.trusted = false;
            a
        };
        for i in 0..5 {
            let mut it = vec![row(i, OWNER, &format!("u{i}"), "LZ WHERE 0000")];
            screen_items(&l, &mut it, &weak(100 + i));
        }
        for _ in 0..REPLIES_PER_HOUR {
            assert!(l.take_reply(&weak(110)));
        }
        let mut two = vec![row(50, OWNER, "u50", "LZ WHERE 1111")];
        screen_items(&l, &mut two, &weak(120));
        assert_eq!(l.view(&weak(120))["locked"], true);
        assert!(!l.take_reply(&weak(120)));
        // the same boot, much later: the boot clock still says it is inside the hour
        assert_eq!(l.view(&weak(2000))["locked"], true);
        // another boot, clock trusted or not: the lock and the allowance are over
        let mut next = at(30);
        next.boot = Some(BootTime {
            boot_id: "boot-b".into(),
            seconds: 30,
        });
        next.trusted = later_trusted;
        assert_eq!(l.view(&next)["locked"], false, "trusted={later_trusted}");
        assert_eq!(l.view(&next)["failed_recent"], 0);
        assert!(
            l.take_reply(&next),
            "allowance back, trusted={later_trusted}"
        );
        // and the right PIN works again
        let mut ok = vec![row(60, OWNER, "u60", &format!("LZ WHERE {PIN}"))];
        let mut cmd_at = next.clone();
        cmd_at.boot = Some(BootTime {
            boot_id: "boot-b".into(),
            seconds: 1000,
        });
        screen_items(&l, &mut ok, &cmd_at);
        assert_eq!(
            text_of(ok[0]["content"].as_str().unwrap()),
            "LZ WHERE [PIN 正确]"
        );
    }
}

#[test]
fn lost_and_flash_from_the_list_with_the_pin_are_queued_once_each() {
    let d = dir();
    let l = lz_in(&d);
    let mut items = vec![
        row(1, OWNER, "d1", &format!("LZ LOST {PIN}")),
        row(2, OWNER, "d2", &format!("LZ FLASH {PIN}")),
        row(3, "10086", "d3", &format!("LZ LOST {PIN}")),
        row(4, OWNER, "d4", "LZ LOST 0000"),
    ];
    screen_items(&l, &mut items, &at(100));
    let q = queued(&l);
    assert_eq!(
        q.iter().map(|e| e.cmd.as_str()).collect::<Vec<_>>(),
        vec!["lost", "flash"]
    );
    // the same messages again: nothing more
    screen_items(&l, &mut items, &at(101));
    assert_eq!(queued(&l).len(), 2);
}

#[test]
fn only_a_known_verb_is_echoed_a_bare_pin_is_not() {
    assert_eq!(
        mask(&parse("LZ ABCDEF").unwrap(), Verdict::Bad),
        "LZ [PIN 错误]"
    );
    assert_eq!(mask_text("lz abcdef").as_deref(), Some("LZ [PIN ***]"));
    assert_eq!(
        mask(&parse("lz flash 1").unwrap(), Verdict::Good),
        "LZ FLASH [PIN 正确]"
    );
    assert_eq!(mask_text("LZ LOST 123456").as_deref(), Some("LZ LOST [PIN ***]"));
}

#[test]
fn a_sent_or_draft_lz_text_is_masked_but_not_checked_counted_or_queued() {
    let d = dir();
    let l = lz_in(&d);
    for (i, tag) in [2, 3, 4].into_iter().enumerate() {
        let mut r = row(i as u64 + 1, OWNER, &format!("s{i}"), &format!("LZ WHERE {PIN}"));
        r["tag"] = json!(tag);
        let mut bad = row(i as u64 + 10, OWNER, &format!("b{i}"), "LZ WHERE 0000");
        bad["tag"] = json!(tag.to_string());
        let mut items = vec![r, bad];
        screen_items(&l, &mut items, &at(100));
        for it in &items {
            assert_eq!(
                text_of(it["content"].as_str().unwrap()),
                "LZ WHERE [PIN ***]"
            );
        }
    }
    assert!(queued(&l).is_empty());
    assert_eq!(l.view(&at(100))["failed_recent"], 0);
    // an inbox copy of the same text still runs
    let mut items = vec![row(50, OWNER, "inbox", &format!("LZ WHERE {PIN}"))];
    screen_items(&l, &mut items, &at(110));
    assert_eq!(queued(&l).len(), 1);
}
