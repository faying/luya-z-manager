use super::*;
use crate::ops::spec;

fn uci(six: bool) -> Uci {
    let mut m = Uci::new();
    for (k, v) in [
        ("wireless.wifi0.hwmode", "11beg"),
        ("wireless.wifi1.hwmode", "11bea"),
        ("wireless.main_2g.ssid", "home"),
        ("wireless.main_5g.ssid", "home"),
    ] {
        m.insert(k.into(), v.into());
    }
    if six {
        m.insert("wireless.wifi1.band".into(), "3".into());
    }
    m
}

#[test]
fn params_take_a_mode_or_the_one_to_undo_to() {
    assert_eq!(check(&json!({"mode": "2g_6g"})), Ok(json!({"mode": "2g_6g"})));
    assert_eq!(check(&json!({"restore": {"mode": "5g"}})), Ok(json!({"mode": "5g"})));
    assert!(check(&json!({"mode": "custom"})).is_err());
    assert!(check(&json!({})).is_err());
    assert_eq!(
        check(&json!({"mode": "2g_5g_mlo"})),
        Err(modes::MLO_UNSUPPORTED.to_owned())
    );
}

#[test]
fn value_is_the_mode_uci_describes() {
    assert_eq!(value(&uci(false)), json!({"mode": "2g_5g"}));
    assert_eq!(value(&uci(true)), json!({"mode": "2g_6g"}));
}

#[test]
fn the_transaction_outlasts_the_switch() {
    let s = spec::find("wifi.radio_mode").expect("registered");
    assert_eq!(s.item, spec::WIFI_RADIO);
    assert!(spec::is_wifi(s.item));
    assert!(Duration::from_millis(s.deadline_ms) > switch::MAX_RUN);
}

#[test]
fn every_mode_has_a_name() {
    for m in modes::MODES {
        assert_ne!(words(&json!({"mode": m.id()})).0, "自定义", "{}", m.id());
    }
}

#[test]
fn an_empty_vendor_reply_is_taken() {
    assert!(super::empty_reply("invalid ubus JSON: EOF while parsing a value at line 1 column 0"));
    assert!(!super::empty_reply("ubus zwrt_wlan set: exit status 4"));
}
