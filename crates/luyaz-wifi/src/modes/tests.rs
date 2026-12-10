use super::*;

/// The stock 2.4 + 5 GHz layout, as `uci show wireless` gives it.
fn stock() -> Uci {
    let mut m = Uci::new();
    for (k, v) in [
        ("wifi0", "wifi-device"),
        ("wifi0.hwmode", "11beg"),
        ("wifi0.htmode", "EHT40"),
        ("wifi0.channel", "0"),
        ("wifi0.disabled", "0"),
        ("wifi1", "wifi-device"),
        ("wifi1.hwmode", "11bea"),
        ("wifi1.htmode", "EHT160"),
        ("wifi1.channel", "0"),
        ("wifi1.disabled", "0"),
        ("wifi1.freqlist", "5180-5240,5260-5320,5745-5825"),
        ("main_2g", "wifi-iface"),
        ("main_2g.ssid", "Fake"),
        ("main_2g.key", "fake-pass-1"),
        ("main_2g.encryption", "sae-mixed"),
        ("main_2g.ieee80211w", "1"),
        ("main_2g.disabled", "0"),
        ("main_5g", "wifi-iface"),
        ("main_5g.ssid", "Fake"),
        ("main_5g.key", "fake-pass-1"),
        ("main_5g.encryption", "sae-mixed"),
        ("main_5g.ieee80211w", "1"),
        ("main_5g.disabled", "0"),
        ("guest_2g", "wifi-iface"),
        ("guest_2g.disabled", "0"),
        ("guest_5g", "wifi-iface"),
        ("guest_5g.disabled", "0"),
        ("zte_mbb.wifi_onoff", "1"),
        ("zte_mbb.lbd", "1"),
    ] {
        m.insert(format!("wireless.{k}"), v.into());
    }
    m
}

fn to(mode: Mode, m: &Uci) -> Uci {
    simulate(m, &plan(mode, m).unwrap())
}

fn v<'a>(m: &'a Uci, k: &str) -> &'a str {
    get(m, &format!("wireless.{k}"))
}

const OK_MODES: [Mode; 8] =
    [Mode::Dual25, Mode::Split25, Mode::Dual26, Mode::Split26, Mode::Dual56, Mode::Only5, Mode::Only6, Mode::Only2];

#[test]
fn every_mode_from_every_mode_reads_back_as_itself() {
    for from in OK_MODES {
        let a = to(from, &stock());
        assert_eq!(current(&a), Some(from), "from stock to {from:?}");
        for target in OK_MODES {
            let b = to(target, &a);
            assert_eq!(current(&b), Some(target), "{from:?} -> {target:?}");
            let (first, second) = target.bands();
            assert_eq!(slot_band(&b, SLOT0), first, "{from:?} -> {target:?}");
            if let Some(second) = second {
                assert_eq!(slot_band(&b, SLOT1), second);
            }
            assert_ne!(slot_band(&b, SLOT0), slot_band(&b, SLOT1), "never two radios on one band");
            for slot in [SLOT0, SLOT1] {
                let band = slot_band(&b, slot);
                assert!(width_ok(band, v(&b, &format!("{}.htmode", slot.radio))), "{from:?} -> {target:?} {slot:?}");
                if band == Band::G6 {
                    assert_eq!(v(&b, &format!("{}.encryption", slot.ap)), "sae");
                    assert_eq!(v(&b, &format!("{}.ieee80211w", slot.ap)), "2");
                    assert_eq!(v(&b, &format!("{}.band", slot.radio)), "3");
                    assert_eq!(v(&b, &format!("{}.freqlist", slot.radio)), "");
                } else {
                    assert_eq!(v(&b, &format!("{}.band", slot.radio)), "");
                    assert_ne!(v(&b, &format!("{}.encryption", slot.ap)), "sae", "{from:?} -> {target:?}: WPA2 devices back");
                }
            }
            assert_eq!(v(&b, "wifi0.disabled"), "0");
            assert_eq!(v(&b, "main_2g.disabled"), "0", "wlan0 is on in every mode");
            assert_eq!(v(&b, "guest_2g.disabled"), "1");
            assert_eq!(v(&b, "guest_5g.disabled"), "1");
            assert_eq!(v(&b, "zte_mbb.lbd"), if target == Mode::Dual25 { "1" } else { "0" });
            assert!(crate::layout::refusal(&a, &b).is_none(), "{from:?} -> {target:?}");
        }
    }
}

#[test]
fn names_and_security() {
    let split = to(Mode::Split26, &stock());
    assert_eq!(v(&split, "main_5g.ssid"), "Fake_6G");
    assert_eq!(v(&split, "main_2g.encryption"), "sae-mixed");
    assert_eq!(v(&to(Mode::Split25, &split), "main_5g.ssid"), "Fake_5G", "our own suffix follows the band");
    let joined = to(Mode::Dual26, &split);
    assert_eq!(v(&joined, "main_5g.ssid"), "Fake");
    assert_eq!(v(&joined, "main_2g.encryption"), "sae-mixed", "2.4 GHz keeps WPA2 beside 6 GHz");
    let mut own = stock();
    own.insert("wireless.main_5g.ssid".into(), "Mine".into());
    assert_eq!(v(&to(Mode::Split26, &own), "main_5g.ssid"), "Mine");
    assert_eq!(v(&to(Mode::Dual25, &own), "main_5g.ssid"), "Fake");
    let long = {
        let mut m = stock();
        m.insert("wireless.main_2g.ssid".into(), "路由器路由器路由器路由".into());
        m.insert("wireless.main_5g.ssid".into(), "路由器路由器路由器路由".into());
        m
    };
    assert!(v(&to(Mode::Split25, &long), "main_5g.ssid").len() <= 32);
}

#[test]
fn a_radio_that_keeps_its_band_keeps_channel_and_width() {
    let mut m = stock();
    m.insert("wireless.wifi1.channel".into(), "36".into());
    m.insert("wireless.wifi1.htmode".into(), "HE80".into());
    let split = to(Mode::Split25, &m);
    assert_eq!((v(&split, "wifi1.channel"), v(&split, "wifi1.htmode")), ("36", "HE80"));
    let six = to(Mode::Dual26, &m);
    assert_eq!((v(&six, "wifi1.channel"), v(&six, "wifi1.htmode")), ("37", "EHT320"));
    let both = to(Mode::Dual56, &six);
    assert_eq!(v(&both, "wifi1.htmode"), "EHT160");
    // the 160 was the mode's: leaving 5 + 6 GHz gives 6 GHz its 320 back (u60g 12-09)
    assert_eq!(v(&to(Mode::Dual26, &both), "wifi1.htmode"), "EHT320");
    assert_eq!(v(&to(Mode::Only6, &both), "wifi0.htmode"), "EHT320");
    // a width picked on 2.4 + 6 GHz stays
    let mut narrow = six.clone();
    narrow.insert("wireless.wifi1.htmode".into(), "EHT160".into());
    assert_eq!(v(&to(Mode::Split26, &narrow), "wifi1.htmode"), "EHT160");
}

#[test]
fn single_band_marks_the_second_ap_idle() {
    let only = to(Mode::Only2, &stock());
    assert_eq!(get(&only, IDLE), "1");
    // Wi-Fi off keeps the mode
    let mut off = only.clone();
    off.insert("wireless.main_2g.disabled".into(), "1".into());
    assert_eq!(current(&off), Some(Mode::Only2));
    assert_eq!(get(&to(Mode::Dual25, &only), IDLE), "");
    // the watchdog switching both APs on gives a layout that runs
    let mut rescued = to(Mode::Only6, &stock());
    rescued.insert("wireless.main_5g.disabled".into(), "0".into());
    assert_eq!((slot_band(&rescued, SLOT0), slot_band(&rescued, SLOT1)), (Band::G6, Band::G2));
}

#[test]
fn refusals() {
    assert_eq!(plan(Mode::Mlo25, &stock()), Err(MLO_UNSUPPORTED.into()));
    assert_eq!(plan(Mode::Mlo26, &stock()), Err(MLO_UNSUPPORTED.into()));
    let mut off = stock();
    off.insert("wireless.zte_mbb.wifi_onoff".into(), "0".into());
    assert_eq!(plan(Mode::Dual26, &off), Err(NEEDS_WIFI_ON.into()));
    let mut open = stock();
    for k in ["main_2g.key", "main_5g.key"] {
        open.insert(format!("wireless.{k}"), String::new());
    }
    assert_eq!(plan(Mode::Dual26, &open), Err(NEEDS_PASSWORD.into()));
    assert!(plan(Mode::Dual25, &open).is_ok());
    let mut mesh = stock();
    mesh.insert("wireless.zte_mbb.mesh_onoff".into(), "1".into());
    assert_eq!(plan(Mode::Only2, &mesh), Err(MESH_ON.into()));
}

#[test]
fn ini() {
    let text = "a=1\noem_6g_support_disable=1\nBandCapability=3\ng_zte_dfs_cac_timeout=0\ngDisableDFSChSwitch=0\ngIPAConfig=0x46d\nEND\n";
    let after = to(Mode::Dual25, &stock());
    let out = ini_apply(text, &ini_options(Mode::Dual25, &after)).unwrap();
    assert!(out.contains("g_zte_dfs_cac_timeout=3\ngDisableDFSChSwitch=1\n"));
    assert!(out.contains("oem_6g_support_disable=1\nBandCapability=3\n"), "no unlock without 6 GHz");
    let six = to(Mode::Dual26, &stock());
    let out = ini_apply(text, &ini_options(Mode::Dual26, &six)).unwrap();
    assert_eq!(out, text.replace("oem_6g_support_disable=1", "oem_6g_support_disable=0").replace("BandCapability=3", "BandCapability=7"));
    assert!(ini_apply("a=1\n", &ini_options(Mode::Dual26, &six)).is_err());
    assert_eq!(ini_apply("a=1\n", &ini_options(Mode::Dual25, &after)).unwrap(), "a=1\n");
}

#[test]
fn six_ghz_options() {
    assert!(option_refusal(Band::G6, "encryption", "sae-mixed").is_some());
    assert!(option_refusal(Band::G6, "encryption", "sae").is_none());
    assert!(option_refusal(Band::G6, "channel", "36").is_some());
    assert!(option_refusal(Band::G6, "channel", "53").is_none());
    assert!(option_refusal(Band::G6, "htmode", "VHT160").is_some());
    assert!(option_refusal(Band::G6, "htmode", "EHT320").is_none());
    assert!(option_refusal(Band::G5, "htmode", "EHT320").is_some());
    assert!(option_refusal(Band::G5, "htmode", "VHT160").is_none());
    assert!(option_refusal(Band::G2, "encryption", "none").is_none());
}

#[test]
fn air() {
    let t = "phy#0\n\tInterface wlan2\n\t\ttype AP\n\t\tchannel 37 (6135 MHz), width: 320 MHz, center1: 6105 MHz\n\tInterface wlan0\n\t\ttype AP\n\t\tchannel 11 (2462 MHz), width: 40 MHz, center1: 2452 MHz\n\tInterface wlan9\n\t\ttype managed\n\t\tchannel 36 (5180 MHz), width: 80 MHz\n";
    assert_eq!(parse_air(t), vec![("wlan2".into(), 6135, 320), ("wlan0".into(), 2462, 40)]);
    assert_eq!(Band::of_freq(5955), Band::G6);
    assert_eq!(Band::of_freq(5825), Band::G5);
}
