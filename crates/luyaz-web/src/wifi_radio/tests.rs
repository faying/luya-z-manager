use super::*;
use crate::wifi_main::{Fields, check, wifi_of};

fn block(mode: &str, bands: [&str; 2]) -> Value {
    let band = |b: &str, ap: bool| {
        json!({"ap_on": ap, "radio_on": true, "ssid": "home", "encryption": if b == "6g" { "sae" } else { "psk2+ccmp" },
            "has_password": true, "hidden": false, "channel": if b == "6g" { "37" } else { "0" }, "txpower": "100",
            "htmode": match b { "6g" => "EHT320", "5g" => "EHT160", _ => "EHT40" }, "band": b})
    };
    let single = !mode.contains("g_");
    json!({"on": true, "wifi6": true, "country": "CN", "radio_mode": mode,
        "band_2g": band(bands[0], true), "band_5g": band(bands[1], !single)})
}

#[test]
fn ten_modes_two_of_them_not_on_this_device() {
    let c = choices(Lang::Zh, "2g_6g");
    assert_eq!(c.len(), 10);
    assert_eq!(c.iter().filter(|c| !c.ok).count(), 2);
    assert!(c.iter().filter(|c| !c.ok).all(|c| c.label.ends_with("（尚未验证）")));
    assert_eq!(c.iter().find(|c| c.sel).unwrap().id, "2g_6g");
}

#[test]
fn the_page_names_the_bands_the_radios_are_on() {
    let w = wifi_of(&block("5g_6g", ["5g", "6g"])).unwrap();
    assert_eq!(w.titles(), ["5 GHz", "6 GHz"]);
    assert_eq!(w.shown(), 2);
    assert_eq!(wifi_of(&block("6g", ["6g", "2g"])).unwrap().shown(), 1);
    // a core without the fields: the stock bands, no selector
    let mut old = block("", ["", ""]);
    old.as_object_mut().unwrap().remove("radio_mode");
    let w = wifi_of(&old).unwrap();
    assert_eq!(w.titles(), ["2.4 GHz", "5 GHz"]);
    assert!(w.radio_mode.is_empty());
}

#[test]
fn a_6ghz_radio_offers_only_what_it_runs() {
    let w = wifi_of(&block("2g_6g", ["2g", "6g"])).unwrap();
    let seed = Fields::seed(&w);
    let mut d = seed.clone();
    d.b[1].ch = "53".into();
    d.b[1].ht = "EHT160".into();
    assert!(check(&seed, &d, ["", ""], Some(&w), Lang::En).is_ok());
    for (ch, ht, enc) in [("36", "EHT160", "sae"), ("53", "VHT80", "sae"), ("53", "EHT160", "psk2+ccmp")] {
        let mut d = seed.clone();
        (d.b[1].ch, d.b[1].ht, d.b[1].enc) = (ch.into(), ht.into(), enc.into());
        assert!(check(&seed, &d, ["", ""], Some(&w), Lang::En).is_err(), "{ch} {ht} {enc}");
    }
}

#[test]
fn the_6ghz_only_dialog_says_nothing_reverts_a_lockout() {
    let w = wifi_of(&block("2g_5g", ["2g", "5g"])).unwrap();
    let c = confirm("6g", &w, Lang::Zh);
    assert_eq!(c.tier, write::Tier::Dialog);
    assert!(c.recovery.unwrap().contains("不会自动退回"));
    assert!(confirm("2g", &w, Lang::Zh).recovery.unwrap().contains("自己改回原来的"));
}

#[test]
fn u60ds_refusals_have_page_words() {
    for (start, ..) in WORDS {
        let said = crate::wifi_main::u60d_words(start, Lang::Zh);
        assert!(said.starts_with("没有生效"), "{start}: {said}");
    }
}
