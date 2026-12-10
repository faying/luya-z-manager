//! Radio working modes: which band each of the two radios carries, and the `wireless` uci that makes
//! it so. Pure; the switch itself (vendor switch off, write, on, check, roll back) is
//! [`crate::switch`].
//!
//! The U60 Pro runs at most two channels at once. The interfaces never move: `main_2g` stays on
//! `wifi0`/`wlan0` and `main_5g` on `wifi1`/`wlan2` (the section names are the firmware's, not the
//! band); a mode changes the band of a radio. `wlan0` is on in every mode: the firmware cannot run
//! `wlan2` without it (see [`crate::layout`]).
//!
//! Measured on a global U60 Pro (2026-12-09). The two MLO modes could not be brought up by the
//! vendor Wi-Fi stack and are listed as unsupported.

use std::collections::BTreeMap;

pub type Uci = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    G2,
    G5,
    G6,
}

impl Band {
    /// `2g` / `5g` / `6g`.
    pub fn id(self) -> &'static str {
        match self {
            Band::G2 => "2g",
            Band::G5 => "5g",
            Band::G6 => "6g",
        }
    }

    /// The band of a channel's centre frequency in MHz.
    pub fn of_freq(mhz: u32) -> Band {
        match mhz {
            0..=2999 => Band::G2,
            3000..=5924 => Band::G5,
            _ => Band::G6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dual25,
    Mlo25,
    Split25,
    Dual26,
    Mlo26,
    Split26,
    Dual56,
    Only5,
    Only6,
    Only2,
}

/// In the order the owner reads them.
pub const MODES: [Mode; 10] = [
    Mode::Dual25,
    Mode::Mlo25,
    Mode::Split25,
    Mode::Dual26,
    Mode::Mlo26,
    Mode::Split26,
    Mode::Dual56,
    Mode::Only5,
    Mode::Only6,
    Mode::Only2,
];

/// Why a mode in [`MODES`] cannot be chosen.
pub const MLO_UNSUPPORTED: &str = "this device's Wi-Fi software cannot start a multi-link (MLO) network";
pub const NEEDS_WIFI_ON: &str = "turn Wi-Fi on before changing the radio mode";
pub const NEEDS_PASSWORD: &str = "6 GHz needs WPA3 with a password of 8 to 63 characters";
pub const MESH_ON: &str = "turn mesh off before changing the radio mode";

pub const SLOT0: Slot = Slot { radio: "wifi0", ap: "main_2g", iface: "wlan0", guest: "guest_2g" };
pub const SLOT1: Slot = Slot { radio: "wifi1", ap: "main_5g", iface: "wlan2", guest: "guest_5g" };

/// One radio with its main AP. The section names are the firmware's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub radio: &'static str,
    pub ap: &'static str,
    pub iface: &'static str,
    pub guest: &'static str,
}

/// Marks the second AP as not part of the mode (a single-band mode), so that "Wi-Fi on" does not
/// switch it on.
pub const IDLE: &str = "wireless.main_5g.luyaz_idle";

impl Mode {
    pub fn id(self) -> &'static str {
        match self {
            Mode::Dual25 => "2g_5g",
            Mode::Mlo25 => "2g_5g_mlo",
            Mode::Split25 => "2g_5g_split",
            Mode::Dual26 => "2g_6g",
            Mode::Mlo26 => "2g_6g_mlo",
            Mode::Split26 => "2g_6g_split",
            Mode::Dual56 => "5g_6g",
            Mode::Only5 => "5g",
            Mode::Only6 => "6g",
            Mode::Only2 => "2g",
        }
    }

    pub fn from_id(id: &str) -> Option<Mode> {
        MODES.into_iter().find(|m| m.id() == id)
    }

    pub fn unsupported(self) -> Option<&'static str> {
        matches!(self, Mode::Mlo25 | Mode::Mlo26).then_some(MLO_UNSUPPORTED)
    }

    /// The band of the first radio, and of the second one when the mode uses it.
    pub fn bands(self) -> (Band, Option<Band>) {
        match self {
            Mode::Dual25 | Mode::Mlo25 | Mode::Split25 => (Band::G2, Some(Band::G5)),
            Mode::Dual26 | Mode::Mlo26 | Mode::Split26 => (Band::G2, Some(Band::G6)),
            Mode::Dual56 => (Band::G5, Some(Band::G6)),
            Mode::Only5 => (Band::G5, None),
            Mode::Only6 => (Band::G6, None),
            Mode::Only2 => (Band::G2, None),
        }
    }

    pub fn split(self) -> bool {
        matches!(self, Mode::Split25 | Mode::Split26)
    }

    pub fn uses_6g(self) -> bool {
        let (a, b) = self.bands();
        a == Band::G6 || b == Some(Band::G6)
    }

    /// Vendor band steering. Only for 2.4 + 5 GHz under one name: when it is switched on, the
    /// vendor daemon copies the first AP's security onto the second, and 6 GHz does not take WPA2.
    fn lbd(self) -> &'static str {
        if self == Mode::Dual25 {
            "1"
        } else {
            "0"
        }
    }

    /// (interface, band) of every AP the mode puts on air.
    pub fn on_air(self) -> Vec<(&'static str, Band)> {
        let (a, b) = self.bands();
        let mut v = vec![(SLOT0.iface, a)];
        v.extend(b.map(|b| (SLOT1.iface, b)));
        v
    }
}

fn get<'a>(m: &'a Uci, key: &str) -> &'a str {
    m.get(key).map(String::as_str).unwrap_or("")
}

fn opt<'a>(m: &'a Uci, section: &str, option: &str) -> &'a str {
    get(m, &format!("wireless.{section}.{option}"))
}

/// The band a radio section is configured for; `None` when the section says nothing about it.
pub fn radio_band(m: &Uci, radio: &str) -> Option<Band> {
    if opt(m, radio, "band") == "3" {
        return Some(Band::G6);
    }
    let hw = opt(m, radio, "hwmode");
    if hw.is_empty() {
        None
    } else if hw.ends_with('g') {
        Some(Band::G2)
    } else {
        Some(Band::G5)
    }
}

/// The band of a slot with the stock meaning as the fallback.
pub fn slot_band(m: &Uci, slot: Slot) -> Band {
    radio_band(m, slot.radio).unwrap_or(if slot == SLOT0 { Band::G2 } else { Band::G5 })
}

/// Is the second AP part of what is configured? With Wi-Fi on, its own switch says; with both APs
/// off (Wi-Fi off), the mode mark does.
fn second_in_use(m: &Uci) -> bool {
    let off = |s: Slot| opt(m, s.ap, "disabled") == "1";
    if off(SLOT0) && off(SLOT1) {
        get(m, IDLE) != "1"
    } else {
        !off(SLOT1)
    }
}

/// The mode `wireless` describes, or `None` for a layout that is not one of them.
pub fn current(m: &Uci) -> Option<Mode> {
    let first = slot_band(m, SLOT0);
    let second = second_in_use(m).then(|| slot_band(m, SLOT1));
    let split = second.is_some() && opt(m, SLOT0.ap, "ssid") != opt(m, SLOT1.ap, "ssid");
    MODES.into_iter().find(|mode| {
        mode.unsupported().is_none() && mode.bands() == (first, second) && {
            // only the 2.4 GHz pairs have a "separate names" mode of their own
            match mode {
                Mode::Dual25 | Mode::Dual26 => !split,
                Mode::Split25 | Mode::Split26 => split,
                _ => true,
            }
        }
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Set(String, String),
    Delete(String),
}

const CHANNELS_2G: &str = "1,2,3,4,5,6,7,8,9,10,11,12,13";
const CHANNELS_5G: &str = "36,40,44,48,52,56,60,64,149,153,157,161,165";
const FREQS_5G: &str = "5180-5240,5260-5320,5745-5825";
/// 6 GHz preferred scanning channels.
pub const CHANNELS_6G: &str = "5,21,37,53,69,85,101,117,133,149,165,181,197,213,229";

fn utf8_prefix(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The second AP's own name in a "separate names" mode: kept when it already differs.
fn split_name(first: &str, second: &str, band: Band) -> String {
    let suffix = if band == Band::G6 { "_6G" } else { "_5G" };
    let stale = ["_5G", "_6G"].iter().any(|s| second == format!("{}{s}", utf8_prefix(first, 29)));
    if second != first && !second.is_empty() && !stale {
        return second.to_owned();
    }
    format!("{}{suffix}", utf8_prefix(first, 32 - suffix.len()))
}

/// Every `wireless` option the mode decides, whatever was there before (except the owner's names,
/// password, and a radio's channel and width while it stays on the same band). Guests go off: they
/// have only been run on the stock 2.4 + 5 GHz layout.
pub fn plan(mode: Mode, m: &Uci) -> Result<Vec<Op>, String> {
    if let Some(why) = mode.unsupported() {
        return Err(why.into());
    }
    if get(m, "wireless.zte_mbb.mesh_onoff") == "1" {
        return Err(MESH_ON.into());
    }
    if get(m, "wireless.zte_mbb.wifi_onoff") == "0"
        || (opt(m, SLOT0.ap, "disabled") == "1" && opt(m, SLOT1.ap, "disabled") == "1")
    {
        return Err(NEEDS_WIFI_ON.into());
    }
    let (first, second) = mode.bands();
    // The unused second radio gets a band that runs beside the first, so that switching its AP on
    // (the watchdog's rescue does) gives a working layout.
    let second_band = second.unwrap_or(if first == Band::G2 { Band::G5 } else { Band::G2 });
    let ssid0 = opt(m, SLOT0.ap, "ssid").to_owned();
    let key0 = opt(m, SLOT0.ap, "key").to_owned();
    let mut ops = Vec::new();
    let set = |ops: &mut Vec<Op>, s: &str, o: &str, v: &str| ops.push(Op::Set(format!("wireless.{s}.{o}"), v.into()));
    let del = |ops: &mut Vec<Op>, s: &str, o: &str| {
        let key = format!("wireless.{s}.{o}");
        if m.contains_key(&key) {
            ops.push(Op::Delete(key));
        }
    };
    // (encryption, ieee80211w) of the first AP as it will be: the second copies it under one name
    let mut first_security = (String::new(), String::new());
    for (slot, band) in [(SLOT0, first), (SLOT1, second_band)] {
        let r = slot.radio;
        let was = slot_band(m, slot);
        // five and six together run 160 MHz, whatever is asked
        let width6 = if mode == Mode::Dual56 { "EHT160" } else { "EHT320" };
        let (hwmode, channels, standards, htmode, channel) = match band {
            Band::G2 => ("11beg", CHANNELS_2G, "b,g,n,ax,be", "EHT40", "0"),
            Band::G5 => ("11bea", CHANNELS_5G, "a,n,ac,ax,be", "EHT160", "0"),
            Band::G6 => ("11bea", CHANNELS_6G, "a,n,ac,ax,be", width6, "37"),
        };
        set(&mut ops, r, "hwmode", hwmode);
        set(&mut ops, r, "channellist", channels);
        set(&mut ops, r, "SupportedStandards", standards);
        if was != band {
            set(&mut ops, r, "htmode", htmode);
            set(&mut ops, r, "channel", channel);
        } else if band == Band::G6 && mode == Mode::Dual56 && opt(m, r, "htmode").ends_with("320") {
            set(&mut ops, r, "htmode", "EHT160");
        } else if band == Band::G6 && mode != Mode::Dual56 && current(m) == Some(Mode::Dual56) {
            // the 160 was the 5 + 6 GHz mode's, not a choice: 6 GHz gets its 320 back
            set(&mut ops, r, "htmode", "EHT320");
        }
        set(&mut ops, r, "disabled", "0");
        match band {
            Band::G6 => set(&mut ops, r, "band", "3"),
            _ => del(&mut ops, r, "band"),
        }
        match band {
            Band::G5 => set(&mut ops, r, "freqlist", FREQS_5G),
            _ => del(&mut ops, r, "freqlist"),
        }

        let in_use = slot == SLOT0 || second.is_some();
        let joined = slot == SLOT1 && in_use && !mode.split();
        let (enc, pmf) = if band == Band::G6 {
            let key = if joined || opt(m, slot.ap, "key").is_empty() { key0.as_str() } else { opt(m, slot.ap, "key") };
            if !(8..=63).contains(&key.len()) {
                return Err(NEEDS_PASSWORD.into());
            }
            ("sae".to_owned(), "2".to_owned())
        } else if joined && first != Band::G6 {
            first_security.clone()
        } else if was == Band::G6 {
            // it was WPA3 only because 6 GHz demands it
            ("sae-mixed".to_owned(), "1".to_owned())
        } else {
            (opt(m, slot.ap, "encryption").to_owned(), opt(m, slot.ap, "ieee80211w").to_owned())
        };
        if slot == SLOT0 {
            first_security = (enc.clone(), pmf.clone());
        }
        if !enc.is_empty() {
            set(&mut ops, slot.ap, "encryption", &enc);
        }
        if !pmf.is_empty() {
            set(&mut ops, slot.ap, "ieee80211w", &pmf);
        }
        if band == Band::G6 && opt(m, slot.ap, "key").is_empty() {
            set(&mut ops, slot.ap, "key", &key0);
        }
        set(&mut ops, slot.ap, "disabled", if in_use { "0" } else { "1" });
    }
    if second.is_some() {
        if mode.split() {
            let name = split_name(&ssid0, opt(m, SLOT1.ap, "ssid"), second_band);
            set(&mut ops, SLOT1.ap, "ssid", &name);
        } else {
            set(&mut ops, SLOT1.ap, "ssid", &ssid0);
            if !key0.is_empty() {
                set(&mut ops, SLOT1.ap, "key", &key0);
            }
        }
        del(&mut ops, SLOT1.ap, "luyaz_idle");
    } else {
        set(&mut ops, SLOT1.ap, "luyaz_idle", "1");
    }
    for guest in [SLOT0.guest, SLOT1.guest] {
        if m.contains_key(&format!("wireless.{guest}")) {
            set(&mut ops, guest, "disabled", "1");
        }
    }
    set(&mut ops, "zte_mbb", "lbd", mode.lbd());
    Ok(ops)
}

/// `wireless` as the ops would leave it.
pub fn simulate(m: &Uci, ops: &[Op]) -> Uci {
    let mut out = m.clone();
    for op in ops {
        match op {
            Op::Set(k, v) => {
                out.insert(k.clone(), v.clone());
            }
            Op::Delete(k) => {
                out.remove(k);
            }
        }
    }
    out
}

/// The driver ini options for `wireless` as it will be: 6 GHz unlocked when a radio uses it, and
/// the two DFS options the vendor ties to an automatic 5 GHz channel (with them left at the
/// fixed-channel values a start waits out a 60 s radar check, longer than the vendor script waits).
pub fn ini_options(mode: Mode, after: &Uci) -> Vec<(&'static str, &'static str)> {
    let auto_5g = [SLOT0, SLOT1].into_iter().any(|s| slot_band(after, s) == Band::G5 && opt(after, s.radio, "channel") == "0");
    let mut v = vec![
        ("g_zte_dfs_cac_timeout", if auto_5g { "3" } else { "0" }),
        ("gDisableDFSChSwitch", if auto_5g { "1" } else { "0" }),
    ];
    if mode.uses_6g() {
        v.push(("oem_6g_support_disable", "0"));
        v.push(("BandCapability", "7"));
    }
    v
}

/// `text` with each `key=` line set to its value. Keys the file does not have are left out: the
/// vendor script rejects an ini whose shape it does not know, and adding options is not our job.
/// `Err` names an unlock key that is not there.
pub fn ini_apply(text: &str, options: &[(&str, &str)]) -> Result<String, String> {
    for key in ["oem_6g_support_disable", "BandCapability"] {
        if options.iter().any(|(k, _)| *k == key) && !text.lines().any(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with('='))) {
            return Err(format!("the driver settings file has no {key}"));
        }
    }
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        match options.iter().find(|(k, _)| body.strip_prefix(k).is_some_and(|r| r.starts_with('='))) {
            Some((k, v)) => {
                out.push_str(k);
                out.push('=');
                out.push_str(v);
                out.push_str(&line[body.len()..]);
            }
            None => out.push_str(line),
        }
    }
    Ok(out)
}

/// The channel widths a radio on `band` may be set to.
pub fn width_ok(band: Band, htmode: &str) -> bool {
    let digits = htmode.trim_start_matches(|c: char| !c.is_ascii_digit());
    let family = &htmode[..htmode.len() - digits.len()];
    let width = digits.trim_end_matches(['+', '-']);
    match band {
        Band::G2 => matches!(family, "HT" | "VHT" | "HE" | "EHT") && matches!(width, "20" | "40" | "20_40"),
        Band::G5 => matches!(family, "HT" | "VHT" | "HE" | "EHT") && matches!(width, "20" | "40" | "80" | "160"),
        Band::G6 => matches!(family, "HE" | "EHT") && (matches!(width, "20" | "40" | "80" | "160") || (family == "EHT" && width == "320")),
    }
}

/// Why `value` cannot be written to `option` of a slot on `band`, or `None`. Only 6 GHz has rules
/// beyond what was there before: it takes WPA3 alone, its own channels, and nothing older.
pub fn option_refusal(band: Band, option: &str, value: &str) -> Option<&'static str> {
    match (band, option) {
        (Band::G6, "encryption") if value != "sae" => Some("6 GHz only takes WPA3"),
        (Band::G6, "channel") if value != "0" && !CHANNELS_6G.split(',').any(|c| c == value) => Some("not a 6 GHz channel"),
        (Band::G6, "htmode") if !width_ok(band, value) => Some("not a 6 GHz channel width"),
        (Band::G2 | Band::G5, "htmode") if value.ends_with("320") => Some("320 MHz needs 6 GHz"),
        _ => None,
    }
}

/// `iw dev` → (interface, channel frequency MHz, width MHz) of every AP that has a channel.
pub fn parse_air(text: &str) -> Vec<(String, u32, u32)> {
    let mut out = Vec::new();
    let (mut name, mut ap) = (String::new(), false);
    for l in text.lines().map(str::trim) {
        if let Some(n) = l.strip_prefix("Interface ") {
            name = n.trim().to_string();
            ap = false;
        } else if l == "type AP" {
            ap = true;
        } else if l.starts_with("channel ") && ap {
            let freq = l.split_once('(').and_then(|(_, r)| r.split_whitespace().next()).and_then(|n| n.parse().ok());
            let width = l.split_once("width: ").and_then(|(_, r)| r.split_whitespace().next()).and_then(|n| n.parse().ok());
            if let Some(f) = freq {
                out.push((name.clone(), f, width.unwrap_or(0)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
