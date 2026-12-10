//! Switch the radio mode ([`crate::modes`]) and prove it: vendor switch off (the driver unloads),
//! write `wireless` and the driver ini, switch on, wait until the expected APs are on air; put the
//! previous files back when they are not. Run under the Wi-Fi lock.
//!
//! Each side is tried twice. Both reasons were seen on the device: the vendor daemon rewrites the
//! second AP's security when band steering changes (the second write lands on a settled daemon),
//! and after a failed start the vendor switch reads off while the driver stays loaded, so the next
//! "off" does nothing until the vendor's WLAN stop is called.
//!
//! When neither the new mode nor the previous one comes up, 2.4 GHz alone is tried last
//! ([`Outcome::Degraded`]): the AP the owner manages the device through should not stay dark.
//! The same vendor switch path, never a hostapd of our own.

use std::time::Duration;

use crate::modes::{self, Band, Mode, Op, Uci};
use crate::WifiLock;

/// How long a start may take. A normal one is 6–15 s; the vendor script gives up at 60 s.
const ON_WAIT_S: u64 = 90;
/// The driver unloads in about 6 s.
const OFF_WAIT_S: u64 = 40;
/// An AP that came up is looked at once more after this.
const SETTLE_S: u64 = 8;
const STEP_S: u64 = 2;

/// What the switch needs from the device.
pub trait Device {
    /// `uci show wireless`.
    fn uci(&mut self) -> Result<Uci, String>;
    /// Apply the ops and commit.
    fn write(&mut self, ops: &[Op]) -> Result<(), String>;
    /// The vendor master switch, the stock way.
    fn vendor_switch(&mut self, on: bool, lbd: Option<&str>) -> Result<(), String>;
    /// The vendor's own WLAN stop (`wifi_set_notify` opt 0).
    fn vendor_stop(&mut self) -> Result<(), String>;
    fn driver_loaded(&mut self) -> bool;
    /// Set the options in both driver ini copies (keeping the original once).
    fn ini(&mut self, options: &[(&str, &str)]) -> Result<(), String>;
    /// Keep `wireless` and the ini files so [`Device::restore`] can put them back; survives a
    /// restart of the core and a reboot.
    fn save(&mut self) -> Result<(), String>;
    fn restore(&mut self) -> Result<(), String>;
    /// Drop what [`Device::save`] kept.
    fn forget(&mut self);
    /// (interface, band) of every AP whose hostapd says ENABLED.
    fn on_air(&mut self) -> Vec<(String, Band)>;
    /// The vendor script reported a failed start since the last "on".
    fn start_failed(&mut self) -> bool;
    /// (interface, channel, width MHz) each AP serves on now, for the log. A width narrower than
    /// the mode's is not a failure: a DFS start can widen later, 160 -> 80 is a legal fallback.
    fn serving(&mut self) -> Vec<(String, Option<u32>, Option<u32>)> {
        Vec::new()
    }
    fn sleep_s(&mut self, s: u64);
    fn log(&mut self, line: &str);
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done,
    /// The new mode did not come up; the previous one is back.
    RolledBack(String),
    /// Neither came up; 2.4 GHz alone did.
    Degraded(String),
    /// Nothing came up.
    Down(String),
}

fn off(d: &mut dyn Device) {
    if let Err(e) = d.vendor_switch(false, None) {
        d.log(&format!("vendor switch off: {e}"));
    }
    let wait = |d: &mut dyn Device| {
        let mut t = 0;
        while d.driver_loaded() && t < OFF_WAIT_S {
            d.sleep_s(STEP_S);
            t += STEP_S;
        }
        !d.driver_loaded()
    };
    if !wait(d) {
        d.log("the driver is still loaded: stopping WLAN the vendor way");
        if let Err(e) = d.vendor_stop() {
            d.log(&format!("vendor WLAN stop: {e}"));
        }
        wait(d);
    }
    d.sleep_s(STEP_S);
}

fn same_air(now: &[(String, Band)], want: &[(String, Band)]) -> bool {
    now.len() == want.len() && want.iter().all(|w| now.contains(w))
}

/// Switch on and wait for exactly `want`.
fn on(d: &mut dyn Device, want: &[(String, Band)]) -> bool {
    let lbd = d.uci().ok().and_then(|m| m.get("wireless.zte_mbb.lbd").cloned());
    if let Err(e) = d.vendor_switch(true, lbd.as_deref()) {
        d.log(&format!("vendor switch on: {e}"));
    }
    let mut t = 0;
    loop {
        d.sleep_s(STEP_S);
        t += STEP_S;
        if same_air(&d.on_air(), want) {
            d.sleep_s(SETTLE_S);
            if same_air(&d.on_air(), want) {
                return true;
            }
            t += SETTLE_S;
        }
        if d.start_failed() || t >= ON_WAIT_S {
            let air = d.on_air();
            d.log(&format!("not up after {t}s: on air {air:?}"));
            return false;
        }
    }
}

fn wifi_off_in_uci() -> Op {
    Op::Set(crate::VENDOR_ONOFF.into(), "0".into())
}

/// Put the saved files back and wait for `was`. Also what a restarted core runs when it finds a
/// switch it did not finish (`was` empty: any AP counts).
pub fn roll_back(d: &mut dyn Device, _lk: &WifiLock, was: &[(String, Band)]) -> bool {
    for round in 1..=2 {
        off(d);
        if let Err(e) = d.restore().and_then(|()| d.write(&[wifi_off_in_uci()])) {
            d.log(&format!("restore (round {round}): {e}"));
        }
        let want = if was.is_empty() { expected_from_uci(d) } else { was.to_vec() };
        if on(d, &want) {
            d.forget();
            return true;
        }
    }
    false
}

/// The APs the saved config should put on air.
fn expected_from_uci(d: &mut dyn Device) -> Vec<(String, Band)> {
    let m = d.uci().unwrap_or_default();
    let running = crate::layout::running(&m);
    // `running` is empty here only because we just wrote the vendor switch off
    let on = |ap: &str| running.contains(&ap) || m.get(&format!("wireless.{ap}.disabled")).map(String::as_str) != Some("1");
    [modes::SLOT0, modes::SLOT1]
        .into_iter()
        .filter(|s| on(s.ap))
        .map(|s| (s.iface.to_string(), modes::slot_band(&m, s)))
        .collect()
}

/// Switch to `mode`. `Err` means nothing was changed.
pub fn run(d: &mut dyn Device, lk: &WifiLock, mode: Mode) -> Result<Outcome, String> {
    let cur = d.uci()?;
    let mut ops = modes::plan(mode, &cur)?;
    let ini = modes::ini_options(mode, &modes::simulate(&cur, &ops));
    ops.push(wifi_off_in_uci());
    let want: Vec<(String, Band)> = mode.on_air().into_iter().map(|(i, b)| (i.to_string(), b)).collect();
    let was = d.on_air();
    d.save()?;
    let mut why = String::new();
    let (mut ops, mut ini) = (ops, ini);
    for round in 1..=2 {
        if round == 2 {
            // from what is there now: the vendor may have rewritten what round 1 wrote
            if let Ok(now) = d.uci() {
                if let Ok(mut again) = modes::plan(mode, &now) {
                    ini = modes::ini_options(mode, &modes::simulate(&now, &again));
                    again.push(wifi_off_in_uci());
                    ops = again;
                }
            }
        }
        off(d);
        // the driver ini is only ours to write while the driver is not loaded: unloading puts the
        // vendor's copy back over it
        if let Err(e) = d.write(&ops).and_then(|()| d.ini(&ini)) {
            why = e;
            break;
        }
        if on(d, &want) {
            // up, but is it the mode? Band steering going 1 -> 0 makes the vendor daemon rename
            // the second AP `<name>_5G` (u60g 12-09, 2g_5g -> 2g_6g came up as two names)
            if d.uci().ok().and_then(|m| modes::current(&m)) == Some(mode) {
                d.forget();
                let on = d.serving();
                if !on.is_empty() {
                    d.log(&format!("{} serving on {on:?}", mode.id()));
                }
                return Ok(Outcome::Done);
            }
            why = format!("{} came up with settings the vendor changed", mode.id());
        } else {
            why = format!("{} did not come up", mode.id());
        }
        d.log(&format!("{why} (round {round})"));
    }
    d.log("rolling back");
    Ok(if roll_back(d, lk, &was) {
        Outcome::RolledBack(why)
    } else if mode != Mode::Only2 && only_2g(d) {
        Outcome::Degraded(why)
    } else {
        Outcome::Down(why)
    })
}

/// The last try: 2.4 GHz alone, from the restored files. What was saved stays saved (the caller
/// keeps it to look at), so a restarted core does not put the failing files back.
fn only_2g(d: &mut dyn Device) -> bool {
    let g2 = (modes::SLOT0.iface.to_string(), Band::G2);
    if d.on_air().contains(&g2) {
        // the roll back wants the whole previous set; 2.4 GHz alone on air is already the goal,
        // and tearing it down for another start could leave nothing
        d.log("the previous mode did not come back either; 2.4 GHz is on air: left as it is");
        return true;
    }
    d.log("the previous mode did not come back either: trying 2.4 GHz alone");
    let Some((mut ops, ini)) = d.uci().ok().and_then(|mut m| {
        // the roll back left the vendor switch written off; Wi-Fi was on when the switch began
        m.insert(crate::VENDOR_ONOFF.into(), "1".into());
        let ops = modes::plan(Mode::Only2, &m).ok()?;
        let ini = modes::ini_options(Mode::Only2, &modes::simulate(&m, &ops));
        Some((ops, ini))
    }) else {
        d.log("2.4 GHz alone cannot be planned from these settings");
        return false;
    };
    ops.push(wifi_off_in_uci());
    // two starts, as everywhere here: a start after a failed one may need the second
    for _ in 1..=2 {
        off(d);
        if let Err(e) = d.write(&ops).and_then(|()| d.ini(&ini)) {
            d.log(&format!("2.4 GHz alone: {e}"));
            return false;
        }
        if on(d, std::slice::from_ref(&g2)) {
            return true;
        }
    }
    false
}

/// The longest [`run`] can take, for the caller's own deadline.
/// Six rounds: two of the new mode, two of the roll back, two of 2.4 GHz alone.
pub const MAX_RUN: Duration = Duration::from_secs(6 * (2 * OFF_WAIT_S + ON_WAIT_S + SETTLE_S + 10));

#[cfg(test)]
mod tests;
