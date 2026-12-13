//! 1212 P0-1: the SIM identity matrix. One raw `get_sim_info` per row, run through the
//! existing readers (no new source of truth): physical slot rows (`sim_dual`), the data
//! subscription (`current_sim_slot` → `data_on_slot2` / `data_iccid` / `card_field`), the voice
//! subscription (`voice_sub`, 0 = slot 1) and the standby slot the QMI sampler reads.
//! IMS registration and the call port's bound SUB are per-subscription reads at run time
//! (`line_health::voice_line`, `call.rs` `AT$QCSIMAPP`); they key on the same `voice_sub`.
use super::*;
use crate::ops::dual_sim::voice_sub;
use serde_json::json;

const S1: &str = "89860300000000000011";
const S2: &str = "89861300000000000022";

/// A dual-slot unit's `get_sim_info` (B31 spells every value as a string) and its UCI.
fn unit(cur: &str, s1: (&str, &str), s2: (&str, &str), switching: bool) -> (Value, Vec<BTreeMap<String, String>>) {
    let (p1, st1) = s1;
    let (p2, st2) = s2;
    let sim = json!({
        "support_dual_sim": "1", "current_sim_slot": cur, "switch_card_status": if switching { "0" } else { "1" },
        "sim1_provision_state": p1, "sim_states": st1, "sim_iccid": if st1 == "sim undetected" { "" } else { S1 },
        "sim_imsi": "460110000000011", "pin_status": "0",
        "sim2_provision_state": p2, "sim2_states": st2, "sim2_iccid": if st2 == "sim undetected" || p2 != "1" { "" } else { S2 },
        "sim2_imsi": "460130000000022", "sim2_pin_status": "0",
    });
    let mut uci = BTreeMap::new();
    if st1 != "sim undetected" {
        uci.insert("zwrt_zte_mdm.sim_info.simcard_0_iccid".to_string(), S1.to_string());
    }
    if st2 != "sim undetected" {
        uci.insert("zwrt_zte_mdm.sim_info.simcard_1_iccid".to_string(), S2.to_string());
    }
    (sim, vec![uci])
}

fn roles(sim: &Value, uci: &[BTreeMap<String, String>]) -> Vec<(String, String)> {
    sim_dual(sim, uci).unwrap().slots.iter().map(|s| (s.state.clone(), s.role.clone())).collect()
}

fn r(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

const READY: &str = "sim ready";
const GONE: &str = "sim undetected";

#[test]
fn sim1_only() {
    let (sim, uci) = unit("1", ("1", READY), ("0", ""), false);
    assert_eq!(roles(&sim, &uci), r(&[("ready", "data"), ("off", "off")]));
    assert_eq!(sim_dual(&sim, &uci).unwrap().mode, "single");
    assert_eq!(data_iccid(&sim), S1);
    assert!(!data_on_slot2(&sim));
    // a voice setting on the off slot falls back to the data slot
    assert_eq!(voice_sub(&sim, 1), Some(0));
    assert_eq!(voice_sub(&sim, 2), Some(0));
    assert_eq!(standby_slot(&sim_dual(&sim, &uci).unwrap()), 0);
}

#[test]
fn sim2_only() {
    let (sim, uci) = unit("2", ("0", ""), ("1", READY), false);
    assert_eq!(roles(&sim, &uci), r(&[("off", "off"), ("ready", "data")]));
    assert_eq!(data_iccid(&sim), S2);
    assert!(data_on_slot2(&sim));
    // the data card's fields, never slot 1's
    assert_eq!(card_field(&sim, true, "sim_imsi"), "460130000000022");
    assert_eq!(card_field(&sim, true, "pin_status"), "0");
    assert_eq!(voice_sub(&sim, 1), Some(1), "voice on the off slot 1 follows the data slot");
}

#[test]
fn both_ready_data1_voice2() {
    let (sim, uci) = unit("1", ("1", READY), ("1", READY), false);
    let d = sim_dual(&sim, &uci).unwrap();
    assert_eq!((d.mode.as_str(), d.active_slot), ("dual", 1));
    assert_eq!(roles(&sim, &uci), r(&[("ready", "data"), ("ready", "standby")]));
    assert_eq!(standby_slot(&d), 2);
    assert_eq!(data_iccid(&sim), S1);
    assert_eq!(voice_sub(&sim, 2), Some(1), "voice SUB is the voice card's, not the data card's");
    assert_eq!(voice_sub(&sim, 1), Some(0));
}

#[test]
fn both_ready_data2_voice1() {
    let (sim, uci) = unit("2", ("1", READY), ("1", READY), false);
    let d = sim_dual(&sim, &uci).unwrap();
    assert_eq!(roles(&sim, &uci), r(&[("ready", "standby"), ("ready", "data")]));
    assert_eq!(standby_slot(&d), 1);
    assert_eq!(data_iccid(&sim), S2);
    assert_eq!(voice_sub(&sim, 1), Some(0));
}

#[test]
fn pin_and_puk_locked() {
    for (raw, want) in [("wait pin", "locked"), ("wait puk", "locked")] {
        // the data slot's card locked: its state is said; the role is not "data" (sim_dual only
        // gives that to a ready card), so the standby sampler is not pointed at it either
        let (sim, uci) = unit("1", ("1", raw), ("1", READY), false);
        assert_eq!(roles(&sim, &uci), r(&[(want, "standby"), ("ready", "standby")]));
        assert_eq!(standby_slot(&sim_dual(&sim, &uci).unwrap()), 2, "not the locked current slot");
        // slot 2's sampled reading lands on slot 2 only, not on the locked slot 1 as well
        let rd = crate::qmi_nas::Reading { rat: "lte", rsrp: -101, rsrq: None, snr: None, serving: None };
        let d = attach_signals(sim_dual(&sim, &uci).unwrap(), None, Some((rd, 3)));
        assert!(d.slots[0].signal.is_none() && d.slots[1].signal.as_ref().is_some_and(|x| x.rsrp == -101));
        // a locked voice card is not usable: voice follows the data slot
        assert_eq!(voice_sub(&sim, 1), Some(0));
        let (sim, uci) = unit("1", ("1", READY), ("1", raw), false);
        assert_eq!(roles(&sim, &uci), r(&[("ready", "data"), (want, "standby")]));
        assert_eq!(voice_sub(&sim, 2), Some(0), "voice card locked → the data card's SUB");
    }
}

#[test]
fn sim_absent() {
    let (sim, uci) = unit("1", ("1", READY), ("1", GONE), false);
    assert_eq!(roles(&sim, &uci), r(&[("ready", "data"), ("absent", "standby")]));
    assert_eq!(voice_sub(&sim, 2), Some(0));
}

#[test]
fn switching_and_the_beat_after() {
    let (sim, uci) = unit("2", ("1", READY), ("1", READY), true);
    assert!(sim_dual(&sim, &uci).unwrap().switching);
    // the firmware says slot 2 but has not filled `sim2_iccid` yet: the data ICCID is empty,
    // never slot 1's card (T5); the `sim` block's other fields still read slot 1 for that beat
    // (data_on_slot2 needs sim2_iccid) and `cards::data_identity` keeps the tracked card
    let mut beat = sim.clone();
    beat["sim2_iccid"] = json!("");
    assert_eq!(data_iccid(&beat), "");
    assert!(!data_on_slot2(&beat));
}

#[test]
fn modem_restart_reads_nothing() {
    // get_sim_info during an SSR / mdm restart: everything blank. No slot is data, nothing is
    // provisioned, no voice SUB is invented.
    let sim = json!({"support_dual_sim": "1", "current_sim_slot": "", "sim_states": "", "sim2_states": "",
        "sim1_provision_state": "", "sim2_provision_state": ""});
    let d = sim_dual(&sim, &[]).unwrap();
    assert_eq!((d.active_slot, d.mode.as_str()), (0, "single"));
    assert!(d.slots.iter().all(|s| s.role == "off"));
    assert_eq!(voice_sub(&sim, 1), None);
    assert_eq!(data_iccid(&sim), "");
    // and a read that lost `support_dual_sim` too looks like a single-slot unit: no dual block
    assert!(sim_dual(&json!({}), &[]).is_none());
}

#[test]
fn single_slot_unit_is_untouched() {
    let sim: Value = serde_json::from_str(include_str!("../../tests/fixtures/main-get-sim-info.json")).unwrap();
    assert!(sim_dual(&sim, &[]).is_none());
    assert_eq!(voice_sub(&sim, 2), None, "no SUB binding on the main unit");
    assert_eq!(data_iccid(&sim), string(&sim, "sim_iccid"));
}
