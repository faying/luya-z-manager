//! The Wi-Fi row's width tail (`wifi_widths`): band from the core, actual width from `iw`.

use super::*;

fn ap(band: &str, set: &str, actual: u32) -> (String, String, u32) {
    (band.into(), set.into(), actual)
}

#[test]
fn iw_width_reads_the_info_line() {
    let out =
        "Interface wlan2\n\ttype AP\n\tchannel 44 (5220 MHz), width: 80 MHz, center1: 5210 MHz\n";
    assert_eq!(iw_width(out), Some(80));
    assert_eq!(iw_width("Interface wlan2\n\ttype AP\n"), None);
    assert_eq!(iw_width(""), None);
}

#[test]
fn widths_say_band_and_actual() {
    let (zh, en) = widths_text(&[ap("2g", "EHT40", 40), ap("6g", "EHT320", 320)]);
    assert_eq!(zh, " · 2.4G 40 MHz · 6G 320 MHz");
    assert_eq!(en, " · 2.4G 40 MHz · 6G 320 MHz");
}

#[test]
fn narrower_than_set_says_both() {
    // the main unit 12-09: 5 GHz set EHT160, automatic channel 44 at 80
    let (zh, en) = widths_text(&[ap("2g", "EHT40", 40), ap("5g", "EHT160", 80)]);
    assert_eq!(zh, " · 2.4G 40 MHz · 5G 设 160 实跑 80 MHz");
    assert_eq!(en, " · 2.4G 40 MHz · 5G set 160, running 80 MHz");
}

#[test]
fn unknown_band_or_mode_is_plain() {
    let (zh, _) = widths_text(&[
        ap("", "EHT160", 80),
        ap("5g", "auto", 80),
        ap("5g", "HE80", 160),
    ]);
    assert_eq!(zh, " · 5G 80 MHz · 5G 160 MHz");
}

#[test]
fn no_core_answer_leaves_the_row_alone() {
    let mut env: std::collections::HashMap<String, String> = Default::default();
    env.insert("DOC_WGET".into(), "/bin/false".into());
    env.insert("DOC_IW".into(), "/bin/false".into());
    let c = Cfg::from(&|k| env.get(k).cloned());
    assert_eq!(wifi_widths(&c), (String::new(), String::new()));
}
