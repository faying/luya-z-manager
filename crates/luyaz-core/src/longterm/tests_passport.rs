use super::*;
use crate::longterm::places::{Place, Places, Stat};

const T: i64 = 1_796_000_000; // 2026-12-01, device clock
const DEV: &str = "aaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbb";

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp(name: &str) -> Tmp {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!(
        "passport-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("long")).unwrap();
    Tmp(d)
}

fn places_with(dir: &Path, nets: &[(&str, Option<i64>, i64, u32)]) {
    let mut p = Places::default();
    for (net, last_t, secs, drops) in nets {
        let mut place = Place {
            last_t: *last_t,
            ..Place::default()
        };
        place.prefs.insert(
            "auto".into(),
            Stat {
                secs: *secs,
                crashes: 0,
                drops: *drops,
            },
        );
        p.places.insert((*net).into(), place);
    }
    std::fs::write(
        dir.join("long").join(crate::longterm::places::FILE),
        serde_json::to_string(&p).unwrap(),
    )
    .unwrap();
}

fn pass(dir: &Path) -> Passport {
    Passport::new(dir.join("passport.json"), dir.join("long"))
}

fn on_disk(dir: &Path) -> Doc {
    serde_json::from_slice(&std::fs::read(dir.join("passport.json")).unwrap()).unwrap()
}

#[test]
fn mark_is_a_short_hash_of_an_imei_only() {
    let m = mark("861234567890123").unwrap();
    assert_eq!(m.len(), 12);
    assert!(!m.contains("8612345"));
    assert_eq!(mark(" 861234567890123\n"), Some(m));
    assert_eq!(mark(""), None);
    assert_eq!(mark("not-an-imei-at-all"), None);
}

#[test]
fn prefill_from_places_no_stamp_first_unknown() {
    let d = tmp("prefill");
    places_with(
        &d.0,
        &[
            ("460-00", Some(T - 86_400), 3600, 1),
            ("440-10", None, 7200, 2),
            ("901-70", Some(T), 60, 0), // no country: not listed
        ],
    );
    let mut p = pass(&d.0);
    // home and Japan come from history: arriving there is no stamp
    assert!(!p.arrive(Some(DEV), "JP", T, true, true));
    let doc = p.doc();
    assert!(doc.history);
    assert_eq!(doc.countries["CN"].first_t, None);
    assert_eq!(doc.countries["CN"].last_t, Some(T - 86_400));
    assert_eq!(doc.countries.len(), 2);
    assert!(doc.stamp.is_none());
    // on disk with this device's mark
    assert_eq!(on_disk(&d.0).dev, DEV);
}

#[test]
fn new_country_is_a_stamp_once_and_replay_answers_the_same() {
    let d = tmp("stamp");
    places_with(&d.0, &[("460-00", Some(T), 60, 0)]);
    let mut p = pass(&d.0);
    assert!(p.arrive(Some(DEV), "JP", T, true, true));
    assert_eq!(p.doc().countries["JP"].first_t, Some(T));
    assert_eq!(p.doc().stamp.as_ref().unwrap().country, "JP");
    // a restart before landing.json was saved: the same landing comes again → still a stamp (CX2)
    let mut again = pass(&d.0);
    assert!(again.arrive(Some(DEV), "JP", T + 180, true, true));
    // home, then Japan again: no stamp
    assert!(!again.arrive(Some(DEV), "CN", T + 9000, true, true));
    assert!(!again.arrive(Some(DEV), "JP", T + 99_000, true, true));
    assert_eq!(again.doc().countries["JP"].first_t, Some(T));
}

#[test]
fn install_record_is_never_a_stamp() {
    let d = tmp("install");
    let mut p = pass(&d.0);
    assert!(!p.arrive(Some(DEV), "CN", T, true, false));
    assert!(p.doc().countries["CN"].arrived);
    assert!(p.doc().last_arrival.is_none());
    // the first record does not disturb a replay answer
    assert!(p.arrive(Some(DEV), "JP", T + 60, true, true));
    assert!(!p.arrive(Some(DEV), "JP", T + 120, true, false));
    assert!(p.arrive(Some(DEV), "JP", T + 180, true, true));
}

#[test]
fn untrusted_clock_first_date_stays_unknown() {
    let d = tmp("clock");
    let mut p = pass(&d.0);
    assert!(p.arrive(Some(DEV), "TH", 1000, false, true));
    assert_eq!(p.doc().countries["TH"].first_t, None);
    assert_eq!(p.doc().stamp.as_ref().unwrap().t, None);
    assert_eq!(p.doc().since, None);
    // later trusted readings move "last here" on, never the first date (O7)
    p.observe(Some(DEV), "520-01", None, Some("B3"), T, true);
    assert_eq!(p.doc().countries["TH"].first_t, None);
    assert_eq!(p.doc().countries["TH"].last_t, Some(T));
    assert_eq!(p.doc().since, Some(T));
}

#[test]
fn observe_records_networks_bands_only_after_arrival() {
    let d = tmp("observe");
    let mut p = pass(&d.0);
    // near the border, before the landing is confirmed: nothing (O3)
    p.observe(Some(DEV), "440-10", Some("docomo"), Some("B1"), T, true);
    assert!(p.doc().countries.is_empty() && p.doc().ops.is_empty());
    assert!(p.arrive(Some(DEV), "JP", T + 180, true, true));
    p.observe(
        Some(DEV),
        "440-10",
        Some("docomo"),
        Some("B1"),
        T + 200,
        true,
    );
    p.observe(
        Some(DEV),
        "440-10",
        Some("docomo"),
        Some("n78"),
        T + 260,
        true,
    );
    p.observe(
        Some(DEV),
        "440-10",
        Some("docomo"),
        Some("B3"),
        T + 320,
        true,
    );
    p.observe(Some(DEV), "440-10", None, None, T + 380, true);
    let o = &on_disk(&d.0).ops["440-10"];
    assert_eq!(o.name, "docomo");
    assert_eq!(o.bands.len(), 3);
    assert_eq!(o.first_t, Some(T + 200));
    // unknown country codes are never recorded
    p.observe(Some(DEV), "901-70", None, Some("B3"), T, true);
    assert!(!p.doc().ops.contains_key("901-70"));
}

#[test]
fn last_here_moves_over_midnight_without_a_signal_change() {
    let d = tmp("midnight");
    let mut p = pass(&d.0);
    assert!(!p.arrive(Some(DEV), "CN", T, true, false));
    p.observe(Some(DEV), "460-00", None, Some("B3"), T, true);
    let before = on_disk(&d.0);
    // same reading, same day: not written again
    p.observe(Some(DEV), "460-00", None, Some("B3"), T + 60, true);
    assert_eq!(on_disk(&d.0), before);
    // same reading, the next day (the heartbeat keeps calling): written (CX11)
    p.observe(Some(DEV), "460-00", None, Some("B3"), T + 86_400, true);
    assert_eq!(on_disk(&d.0).ops["460-00"].last_t, Some(T + 86_400));
    assert_eq!(on_disk(&d.0).countries["CN"].last_t, Some(T + 86_400));
}

#[test]
fn caps_add_nothing_new_and_drop_nothing() {
    let d = tmp("cap");
    let mut p = pass(&d.0);
    assert!(!p.arrive(Some(DEV), "CN", T, true, false));
    for i in 0..(MAX_BANDS + 3) {
        p.observe(
            Some(DEV),
            "460-00",
            None,
            Some(&format!("B{}", i + 1)),
            T,
            true,
        );
    }
    assert_eq!(p.doc().ops["460-00"].bands.len(), MAX_BANDS);
    assert!(p.doc().full);
    for i in 0..(MAX_OPS + 5) {
        p.observe(Some(DEV), &format!("460-{i:03}"), None, None, T, true);
    }
    assert_eq!(p.doc().ops.len(), MAX_OPS);
    assert!(on_disk(&d.0).full);
}

#[test]
fn the_country_cap_adds_no_country_and_keeps_the_ones_in() {
    let d = tmp("capc");
    let mut p = pass(&d.0);
    for i in 0..MAX_COUNTRIES {
        p.arrive(Some(DEV), &format!("C{i:03}"), T + i as i64, true, true);
    }
    assert_eq!(p.doc().countries.len(), MAX_COUNTRIES);
    assert!(!p.doc().full);
    // one more: no stamp, not added, full
    assert!(!p.arrive(Some(DEV), "ZZ", T + 9000, true, true));
    assert_eq!(p.doc().countries.len(), MAX_COUNTRIES);
    assert!(!p.doc().countries.contains_key("ZZ"));
    assert!(p.doc().full);
    // a country already in still counts (no stamp: been there) and keeps its first date
    assert!(!p.arrive(Some(DEV), "C000", T + 9100, true, true));
    assert_eq!(p.doc().countries["C000"].first_t, Some(T));
    assert!(on_disk(&d.0).full);
}

#[test]
fn prefill_at_the_country_cap_still_takes_the_operators_of_countries_in() {
    let mut pl = Places::default();
    // BTreeMap order: 404 (IN) before 440 (JP) before 460 (CN)
    for net in ["404-10", "440-10", "440-20", "460-00"] {
        pl.places.insert(
            net.into(),
            Place {
                last_t: Some(T),
                ..Place::default()
            },
        );
    }
    let d = prefill_capped(&pl, Some(T), false, None, 2);
    assert!(d.full);
    assert_eq!(d.countries.len(), 2);
    assert!(d.countries.contains_key("IN") && d.countries.contains_key("JP"));
    // every operator of a country in is kept; China's is the one left out
    assert!(d.ops.contains_key("404-10") && d.ops.contains_key("440-10") && d.ops.contains_key("440-20"));
    assert!(!d.ops.contains_key("460-00"));
    let d = prefill_capped(&pl, Some(T), false, None, MAX_COUNTRIES);
    assert!(!d.full);
    assert_eq!(d.ops.len(), 4);
}

#[test]
fn no_file_until_the_imei_is_known() {
    let d = tmp("imei");
    let mut p = pass(&d.0);
    assert!(p.arrive(None, "JP", T, true, true));
    assert!(!d.0.join("passport.json").exists());
    p.observe(Some(DEV), "440-10", None, Some("B1"), T + 60, true);
    let doc = on_disk(&d.0);
    assert_eq!(doc.dev, DEV);
    assert!(doc.countries["JP"].arrived);
}

#[test]
fn corrupt_file_is_moved_aside_and_rebuilt() {
    let d = tmp("corrupt");
    places_with(&d.0, &[("460-00", Some(T), 60, 0)]);
    std::fs::write(d.0.join("passport.json"), b"{not json").unwrap();
    let mut p = pass(&d.0);
    assert!(!p.arrive(Some(DEV), "CN", T, true, true));
    let doc = on_disk(&d.0);
    assert!(doc.rebuilt && doc.history);
    let aside = std::fs::read_dir(&d.0)
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("passport.json.corrupt-")
        });
    assert!(aside);
}

#[test]
fn newer_file_is_never_written_over() {
    let d = tmp("newer");
    let body = br#"{"v": 99, "dev": "aaaaaaaaaaaa", "future": true}"#;
    std::fs::write(d.0.join("passport.json"), body).unwrap();
    let mut p = pass(&d.0);
    assert!(p.arrive(Some(DEV), "JP", T, true, true));
    assert_eq!(std::fs::read(d.0.join("passport.json")).unwrap(), body);
}

#[test]
fn another_devices_file_is_moved_aside_and_rebuilt() {
    let d = tmp("other");
    places_with(&d.0, &[("460-00", Some(T), 60, 0)]);
    let mut a = pass(&d.0);
    assert!(a.arrive(Some(OTHER), "JP", T, true, true));
    let mut b = pass(&d.0);
    assert!(b.arrive(Some(DEV), "JP", T + 60, true, true)); // B never was in Japan
    let doc = on_disk(&d.0);
    assert_eq!(doc.dev, DEV);
    assert!(doc.rebuilt);
    let other: Doc =
        serde_json::from_slice(&std::fs::read(d.0.join("passport.json.other-device")).unwrap())
            .unwrap();
    assert_eq!(other.dev, OTHER);
}

#[test]
fn restore_takes_this_devices_incoming_only() {
    // B has its own record (Korea); a backup of A (Japan) comes in: B keeps Korea (D23)
    let d = tmp("restore");
    let mut b = pass(&d.0);
    assert!(b.arrive(Some(DEV), "KR", T, true, true));
    let mut a_doc = b.doc().clone();
    a_doc.dev = OTHER.into();
    a_doc.countries.clear();
    a_doc.countries.insert(
        "JP".into(),
        Country {
            arrived: true,
            ..Country::default()
        },
    );
    std::fs::write(
        d.0.join("passport.json.incoming"),
        serde_json::to_vec(&a_doc).unwrap(),
    )
    .unwrap();
    let mut b2 = pass(&d.0);
    b2.observe(Some(DEV), "450-05", None, None, T + 60, true);
    assert!(b2.doc().countries.contains_key("KR"));
    assert!(!b2.doc().countries.contains_key("JP"));
    assert!(!d.0.join("passport.json.incoming").exists());
    // the same device's backup is taken, the old file kept as .prev
    let mut own = a_doc.clone();
    own.dev = DEV.into();
    std::fs::write(
        d.0.join("passport.json.incoming"),
        serde_json::to_vec(&own).unwrap(),
    )
    .unwrap();
    let mut b3 = pass(&d.0);
    b3.observe(Some(DEV), "440-10", None, None, T + 120, true);
    assert!(b3.doc().countries.contains_key("JP"));
    assert!(on_disk(&d.0).countries.contains_key("JP"));
    assert!(d.0.join("passport.json.prev").exists());
}

#[test]
fn read_lists_visited_countries_with_places_counts() {
    let d = tmp("read");
    places_with(
        &d.0,
        &[
            ("460-00", Some(T - 86_400), 3600, 1),
            ("440-10", Some(T), 7200, 2),
        ],
    );
    let mut p = pass(&d.0);
    p.observe(Some(DEV), "440-10", Some("docomo"), Some("n78"), T, true);
    p.observe(Some(DEV), "440-10", Some("docomo"), Some("B3"), T, true);
    p.observe(Some(DEV), "440-10", Some("docomo"), Some("B1"), T, true);
    let places = Places::load(&d.0.join("long"));
    let v = p.read(Some(DEV), &places, T, true);
    assert_eq!(v["countries"][0]["country"], "JP");
    assert_eq!(v["countries"][1]["country"], "CN");
    let op = &v["countries"][0]["ops"][0];
    assert_eq!(op["name"], "docomo");
    assert_eq!(op["bands"], json!(["B1", "B3", "n78"]));
    assert_eq!(
        (op["secs"].as_i64(), op["drops"].as_i64()),
        (Some(7200), Some(2))
    );
    assert_eq!(v["history"], true);
    assert_eq!(v["stamp"], Value::Null);
}

#[test]
fn serving_band_takes_the_primary_cell() {
    use crate::project::screen::serving_band;
    assert_eq!(serving_band("LTE", "LTE BAND 3", "").as_deref(), Some("B3"));
    // NSA: the LTE anchor, not the NR leg (E5)
    assert_eq!(
        serving_band("ENDC", "LTE BAND 3", "78").as_deref(),
        Some("B3")
    );
    assert_eq!(
        serving_band("SA", "", "NR5G BAND 78").as_deref(),
        Some("n78")
    );
    assert_eq!(serving_band("SA", "", "78").as_deref(), Some("n78"));
    assert_eq!(
        serving_band("WCDMA", "WCDMA BAND 1", "").as_deref(),
        Some("B1")
    );
    assert_eq!(serving_band("", "LTE BAND 3", ""), None);
    assert_eq!(serving_band("LTE", "", ""), None);
    assert_eq!(serving_band("LTE", "LTE BAND 0", ""), None);
}

#[test]
fn since_is_the_earliest_trusted_time_known() {
    let d = tmp("since");
    places_with(&d.0, &[("460-00", Some(T - 86_400), 60, 0)]);
    let mut p = pass(&d.0);
    p.observe(Some(DEV), "460-00", None, None, T, true);
    assert_eq!(p.doc().since, Some(T - 86_400));
    // with the guard's ledger: its first trusted time
    let e = tmp("since-ledger");
    places_with(&e.0, &[("460-00", Some(T - 86_400), 60, 0)]);
    let ledger = e.0.join("ledger");
    std::fs::create_dir_all(&ledger).unwrap();
    std::fs::write(
        ledger.join("boot-000001-abcdefgh.jsonl"),
        format!(
            "{{\"k\":\"boot\"}}\n{{\"k\":\"hour\",\"tt\":{}}}\n",
            T - 5_000_000
        ),
    )
    .unwrap();
    let mut q = pass(&e.0).with_ledger(ledger.clone());
    q.observe(Some(DEV), "460-00", None, None, T, true);
    assert_eq!(q.doc().since, Some(T - 5_000_000));
    assert_eq!(ledger_start(&e.0.join("nothing")), None);
}

#[test]
fn stored_says_when_only_in_memory() {
    let d = tmp("stored");
    let places = Places::default();
    let mut p = pass(&d.0);
    assert_eq!(p.read(None, &places, T, true)["stored"], false);
    assert_eq!(p.read(Some(DEV), &places, T, true)["stored"], true);
}
