//! The 5G band when the firmware does not name it. On SoftBank's NSA (B31, 2026-12-23) it reports
//! `n-2147483647`; the channel number still says which bands it can be.

/// Downlink ranges in MHz (3GPP TS 38.101-1) of the bands this modem has.
const BANDS: [(u16, f64, f64); 20] = [
    (1, 2110.0, 2170.0),
    (2, 1930.0, 1990.0),
    (3, 1805.0, 1880.0),
    (5, 869.0, 894.0),
    (7, 2620.0, 2690.0),
    (8, 925.0, 960.0),
    (18, 860.0, 875.0),
    (20, 791.0, 821.0),
    (26, 859.0, 894.0),
    (28, 758.0, 803.0),
    (38, 2570.0, 2620.0),
    (40, 2300.0, 2400.0),
    (41, 2496.0, 2690.0),
    (48, 3550.0, 3700.0),
    (66, 2110.0, 2200.0),
    (71, 617.0, 652.0),
    (75, 1432.0, 1517.0),
    (77, 3300.0, 4200.0),
    (78, 3300.0, 3800.0),
    (79, 4400.0, 5000.0),
];

/// NR-ARFCN → MHz below 24 GHz (TS 38.104 5.4.2.1).
fn mhz(arfcn: i64) -> Option<f64> {
    match arfcn {
        1..=599_999 => Some(arfcn as f64 * 0.005),
        600_000..=2_016_666 => Some(3000.0 + (arfcn - 600_000) as f64 * 0.015),
        _ => None,
    }
}

fn candidates(arfcn: i64) -> Vec<u16> {
    let Some(f) = mhz(arfcn) else {
        return Vec::new();
    };
    BANDS
        .iter()
        .filter(|b| f >= b.1 && f <= b.2)
        .map(|b| b.0)
        .collect()
}

/// The firmware's band text as it is when it can be a band; otherwise the band of the channel if
/// only one fits, else empty (never a guess: the cell lock and the logs read this field).
pub(crate) fn clean(raw: &str, arfcn: i64) -> String {
    // "n-2147483647": a minus or a number no band has
    let number = raw
        .rsplit(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty());
    let bad = raw.contains("-2147483")
        || number.is_some_and(|n| n.parse::<u32>().map_or(true, |n| n > 1023));
    if !bad {
        return raw.to_string();
    }
    match candidates(arfcn)[..] {
        [one] => format!("n{one}"),
        _ => String::new(),
    }
}

/// What to show when there is no band text: every band the channel fits ("n77/78"), or "5G".
pub(crate) fn label(arfcn: i64) -> String {
    let c = candidates(arfcn);
    if c.is_empty() {
        return "5G".into();
    }
    let list: Vec<String> = c.iter().map(u16::to_string).collect();
    format!("n{}", list.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_real_band_is_left_alone() {
        for raw in ["", "n78", "78", "NR5G BAND 78", "n258"] {
            assert_eq!(clean(raw, 627_360), raw);
        }
    }

    #[test]
    fn no_value_becomes_the_channels_band() {
        // both seen on SoftBank, u60g 2026-12-23
        assert_eq!(clean("n-2147483647", 369_870), "n3");
        assert_eq!(clean("n-2147483647", 627_360), "");
        assert_eq!(clean("n-2147483647", 0), "");
        assert_eq!(clean("-2147483648", 0), "");
        assert_eq!(clean("n2147483647", 0), "");
    }

    #[test]
    fn label_names_every_band_that_fits() {
        assert_eq!(label(627_360), "n77/78");
        assert_eq!(label(369_870), "n3");
        assert_eq!(label(0), "5G");
        assert_eq!(label(-2_147_483_647), "5G");
    }
}
