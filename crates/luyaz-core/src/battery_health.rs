//! The battery's long-run health as the vendor's driver records it (1213-P1), read-only: ZTE's
//! `battery_zte` nodes (its own cycle counter, minutes spent per temperature × charge band, the
//! long-charge protection mode) and the charger firmware's `qcom-battery` nodes (its state of
//! health and the detected charger type). One reader for `/api/battery` and the doctor row.
//!
//! What the numbers mean is the driver's: the "high" charge band's threshold is not published, so
//! nothing here names a percentage for it; `soh` is the charger firmware's estimate (it reads 100
//! where `charge_full ÷ charge_full_design` reads 96, likely against the 10 000 mAh nominal). Each
//! field is None when its node is missing or unreadable. `ui_chg_policy_mode` is passed through as
//! a raw number: 5 is the vendor's "never charge" policy, which both the stock direct-power switch
//! and our own charge stops set (12-13 P2), so it says nothing a charge `state` doesn't already.
//! SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    /// `qcom-battery/soh`, %
    pub soh: Option<i64>,
    /// `battery_zte/charging_cycles_record`
    pub cycles: Option<i64>,
    /// `battery_zte/nominal_capacity_mah`
    pub nominal_mah: Option<i64>,
    /// `scene_record`: the `bat_*_PercentHigh_time` minutes summed over every temperature band
    pub high_min: Option<i64>,
    /// …of those, the driver's bands above "Good" (AfterGood, WarmPrepare, Warm, Heat; by
    /// `profile_table_bat_temp_status` from about 38 °C, an inference from the table's order)
    pub high_warm_min: Option<i64>,
    /// `scene_record`: every `bat_*` minute (the `charger_*` set overlaps it and is left out)
    pub recorded_min: Option<i64>,
    /// `battery_zte/customer_mode`: 1 default, 2 single long-charging protection
    pub customer_mode: Option<i64>,
    /// `battery_zte/ui_chg_policy_mode`, raw
    pub ui_chg_policy_mode: Option<i64>,
    /// `qcom-battery/usb_real_type` (DCP, SDP, USB_PD, …); None for "Unknown" or empty
    pub charger_type: Option<String>,
}

impl Health {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "soh": self.soh,
            "cycles_record": self.cycles,
            "nominal_mah": self.nominal_mah,
            "high_soc_min": self.high_min,
            "high_soc_warm_min": self.high_warm_min,
            "recorded_min": self.recorded_min,
            "customer_mode": self.customer_mode,
            "ui_chg_policy_mode": self.ui_chg_policy_mode,
            "charger_type": self.charger_type,
        })
    }
}

fn trim(p: &Path) -> Option<String> {
    let s = std::fs::read_to_string(p).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn num(p: &Path) -> Option<i64> {
    trim(p)?.parse().ok()
}

/// `zte` = the `battery_zte` power-supply directory, `qcom` = `/sys/class/qcom-battery`.
pub fn read(zte: &Path, qcom: &Path) -> Health {
    let scene = std::fs::read_to_string(zte.join("scene_record")).ok();
    let (high_min, high_warm_min, recorded_min) =
        scene.as_deref().map_or((None, None, None), scene_sums);
    Health {
        soh: num(&qcom.join("soh")),
        cycles: num(&zte.join("charging_cycles_record")),
        nominal_mah: num(&zte.join("nominal_capacity_mah")),
        high_min,
        high_warm_min,
        recorded_min,
        customer_mode: num(&zte.join("customer_mode")),
        ui_chg_policy_mode: num(&zte.join("ui_chg_policy_mode")),
        charger_type: trim(&qcom.join("usb_real_type"))
            .filter(|t| !t.eq_ignore_ascii_case("unknown")),
    }
}

/// Lines like `09: bat_TempGood_PercentHigh_time = 30039`, by key name (not line number: the
/// list's length is the driver's). None for a sum when no line of it parsed.
pub fn scene_sums(text: &str) -> (Option<i64>, Option<i64>, Option<i64>) {
    let (mut high, mut warm, mut all) = (None::<i64>, None::<i64>, None::<i64>);
    let add = |s: &mut Option<i64>, v: i64| *s = Some(s.unwrap_or(0).saturating_add(v));
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.rsplit(':').next().unwrap_or(k).trim();
        let Some(rest) = key.strip_prefix("bat_Temp") else {
            continue;
        };
        let Some(band) = rest.strip_suffix("_time") else {
            continue;
        };
        let Ok(v) = v.trim().parse::<i64>() else {
            continue;
        };
        let v = v.max(0);
        add(&mut all, v);
        if let Some(temp) = band.strip_suffix("_PercentHigh") {
            add(&mut high, v);
            if matches!(temp, "AfterGood" | "WarmPrepare" | "Warm" | "Heat") {
                add(&mut warm, v);
            }
        }
    }
    (high, warm.or(high.map(|_| 0)), all)
}

/// Minutes as days with one decimal under 100 days, whole days above; hours under a day.
pub fn span_zh(min: i64) -> String {
    let h = min as f64 / 60.0;
    if h < 24.0 {
        format!("{} 小时", h.round() as i64)
    } else if h < 2400.0 {
        format!("{:.1} 天", h / 24.0)
    } else {
        format!("{} 天", (h / 24.0).round() as i64)
    }
}

pub fn span_en(min: i64) -> String {
    let h = min as f64 / 60.0;
    if h < 24.0 {
        format!("{} h", h.round() as i64)
    } else if h < 2400.0 {
        format!("{:.1} days", h / 24.0)
    } else {
        format!("{} days", (h / 24.0).round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCENE: &str = "***NOTICE: record unit is minute***\n\
        01: bat_TempCold_PercentLow_time = 0\n\
        02: bat_TempCold_PercentNormal_time = 31\n\
        07: bat_TempGood_PercentLow_time = 182\n\
        08: bat_TempGood_PercentNormal_time = 17558\n\
        09: bat_TempGood_PercentHigh_time = 30039\n\
        12: bat_TempAfterGood_PercentHigh_time = 7797\n\
        15: bat_TempWarmPrepare_PercentHigh_time = 315\n\
        18: bat_TempWarm_PercentHigh_time = 90\n\
        21: bat_TempHeat_PercentHigh_time = 16\n\
        30: charger_TempGood_PercentHigh_time = 27763\n\
        40: bat_TempWarm_PercentHigh_time = oops\n";

    #[test]
    fn scene_sums_by_key_over_every_band_and_leaves_the_charger_set_out() {
        let (h, w, a) = scene_sums(SCENE);
        assert_eq!(h, Some(30039 + 7797 + 315 + 90 + 16));
        assert_eq!(w, Some(7797 + 315 + 90 + 16));
        assert_eq!(a, Some(31 + 182 + 17558 + 30039 + 7797 + 315 + 90 + 16));
        assert_eq!(scene_sums("nothing here\n"), (None, None, None));
        // a high band but none warm: warm is 0, not unknown
        assert_eq!(
            scene_sums("09: bat_TempGood_PercentHigh_time = 5\n"),
            (Some(5), Some(0), Some(5))
        );
    }

    #[test]
    fn reads_the_nodes_and_drops_what_is_missing_or_unknown() {
        let d = std::env::temp_dir().join(format!("luyaz-bh-{}", std::process::id()));
        let (z, q) = (d.join("battery_zte"), d.join("qcom-battery"));
        std::fs::create_dir_all(&z).unwrap();
        std::fs::create_dir_all(&q).unwrap();
        assert!(read(&z, &q).is_empty(), "no nodes: nothing");
        std::fs::write(z.join("scene_record"), SCENE).unwrap();
        std::fs::write(z.join("charging_cycles_record"), "31\n\n").unwrap();
        std::fs::write(z.join("customer_mode"), "1\n").unwrap();
        std::fs::write(z.join("ui_chg_policy_mode"), "0\n").unwrap();
        std::fs::write(q.join("soh"), "100\n").unwrap();
        std::fs::write(q.join("usb_real_type"), "Unknown\n").unwrap();
        let h = read(&z, &q);
        assert_eq!(h.soh, Some(100));
        assert_eq!(h.cycles, Some(31));
        assert_eq!(h.nominal_mah, None);
        assert_eq!(h.customer_mode, Some(1));
        assert_eq!(h.ui_chg_policy_mode, Some(0));
        assert_eq!(h.charger_type, None, "Unknown = not plugged: no type");
        std::fs::write(q.join("usb_real_type"), "DCP\n").unwrap();
        assert_eq!(read(&z, &q).charger_type.as_deref(), Some("DCP"));
        assert_eq!(h.to_json()["high_soc_min"], 38257);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn spans() {
        assert_eq!(span_zh(90), "2 小时");
        assert_eq!(span_zh(38257), "26.6 天");
        assert_eq!(span_zh(60559), "42.1 天");
        assert_eq!(span_zh(150_000), "104 天");
        assert_eq!(span_en(38257), "26.6 days");
    }
}
