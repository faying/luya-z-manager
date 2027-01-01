//! Charge hold ("net-zero battery current"): the decision side; the writes are
//! `luyaz-core`'s (`plugin/charge_hold.rs`, `api/charge.rs`).
//!
//! Two ways to stop charging, and they are not the same mechanism (ext-1210 FCC report §2):
//! - **Cut** = the vendor's `direct_power_supply_mode=enable` (`power.direct_supply.set`): the
//!   charger input is switched off, the battery carries the load (measured 9-25: about −0.35 A).
//! - **Hold** = `/sys/class/qcom-battery/restrict_cur=0` then `restrict_chg=1`: the charger
//!   firmware's battery charge-current cap is set to 0, the input stays on, so the system can run
//!   from VBUS and the battery current sits near zero. The external projects' "FCC-zero" and
//!   "0 mA bypass" are this one. Measured 2026-12-22: ≈ 0 mA on fixed PD, still
//!   +2.3 A on PPS. [`Level`] is judged from the
//!   battery current, never from the nodes alone (the driver caches the value before the
//!   firmware takes it, and does not resend it when the charger firmware restarts).
//!
//! Neither is electrical isolation: the battery stays on the system rail, so a load above the
//! input is still drawn from it. Nothing here may claim otherwise ([`Level`] has no such value).
//!
//! The rules this module holds:
//! - Heat first: when the heat pause wants charging stopped, no path ends in charging.
//! - A failed Hold falls back to Cut, never to charging.
//! - Switching between Hold and Cut engages the new one before releasing the old one, so there
//!   is no full-rate charging window in between ([`plan`]).
//! - The value written back to `restrict_cur` is the one read before the first write, not a
//!   constant (devices need not share a default).

/// Battery current above this (mA, + = charging) counts as charging.
pub const CHARGING_MA: i32 = 20;
/// Hold: the median battery current within this band (mA) is "near zero"…
pub const NEAR_ZERO_MA: i32 = 25;
/// …with the mean between these (mA)…
pub const MEAN_MIN_MA: i32 = -30;
pub const MEAN_MAX_MA: i32 = 15;
/// …and the 95th percentile magnitude at most this (mA).
pub const P95_MAX_MA: i32 = 150;
/// Hold engaged but the battery still charging at least this (median, mA): the cap is not taking.
pub const HOLD_LOST_MA: i32 = 80;
/// Hold engaged and the battery discharging at least this (median, mA): the input is short.
pub const ASSIST_MA: i32 = -50;
/// VBUS below this (mV) is not an input.
pub const VBUS_MIN_MV: i32 = 4500;
/// Re-asserting a Hold that did not take this many times in a row gives up to Cut.
pub const MAX_REASSERT: u8 = 3;
/// Fewer samples than this: no judgement.
pub const MIN_SAMPLES: usize = 10;

/// One sample window (1 Hz, about a minute; samples from the 10 s after a write left out).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    /// Battery current in mA, + = charging (`battery/current_now` µA / 1000).
    pub bat_ma: Vec<i32>,
    /// `usb/online` at the end of the window.
    pub usb_online: bool,
    /// `usb/voltage_now` in mV at the end of the window.
    pub vbus_mv: i32,
    /// `restrict_chg` and `restrict_cur` as read back (the driver's cached values).
    pub restrict_chg: Option<u8>,
    pub restrict_cur_ua: Option<u64>,
    /// The vendor's stop flag (`direct_power_supply_mode` = enable).
    pub cut: Option<bool>,
}

/// What a window shows. Ordered from weakest to strongest claim; "isolated" does not exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Too few samples, or the battery current unreadable.
    Unknown,
    /// The battery is charging.
    Charging,
    /// The battery is not charging (either backend, or simply on battery).
    Stopped,
    /// Hold written and read back, but the current does not show it yet (or not at all).
    Restricted,
    /// Hold written, input present, battery current near zero: "holding".
    NearZero,
    /// Hold written, input present, battery helping a load above the input.
    Assisting,
    /// Hold written but the battery charges anyway: the cap did not take.
    HoldLost,
}

impl Window {
    pub fn input(&self) -> bool {
        self.usb_online && self.vbus_mv > VBUS_MIN_MV
    }

    /// Both nodes say Hold.
    pub fn hold_written(&self) -> bool {
        self.restrict_chg == Some(1) && self.restrict_cur_ua == Some(0)
    }

    fn stats(&self) -> Option<(i32, i32, i32)> {
        if self.bat_ma.len() < MIN_SAMPLES {
            return None;
        }
        let mut v = self.bat_ma.clone();
        v.sort_unstable();
        let median = v[v.len() / 2];
        let mean = (v.iter().map(|&x| x as i64).sum::<i64>() / v.len() as i64) as i32;
        let mut mag: Vec<i32> = v.iter().map(|x| x.abs()).collect();
        mag.sort_unstable();
        let p95 = mag[((mag.len() * 95).div_ceil(100)).saturating_sub(1)];
        Some((median, mean, p95))
    }

    pub fn level(&self) -> Level {
        let Some((median, mean, p95)) = self.stats() else {
            return Level::Unknown;
        };
        if self.hold_written() && self.input() {
            if median >= HOLD_LOST_MA {
                return Level::HoldLost;
            }
            if median <= ASSIST_MA {
                return Level::Assisting;
            }
            if median.abs() <= NEAR_ZERO_MA
                && (MEAN_MIN_MA..=MEAN_MAX_MA).contains(&mean)
                && p95 <= P95_MAX_MA
            {
                return Level::NearZero;
            }
            return Level::Restricted;
        }
        if median > CHARGING_MA {
            Level::Charging
        } else {
            Level::Stopped
        }
    }
}

/// Which stop is engaged (what the machine believes after its last confirmed write).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engaged {
    None,
    Hold,
    Cut,
    /// Both, only in the middle of a hand-over.
    Both,
}

/// What the charge side wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Charge,
    /// Stop because of the limit or a manual stop: Hold when allowed, else Cut.
    Stop,
    /// Stop because of heat: Cut (the measured one) until a test shows Hold runs cooler (Hold
    /// keeps the charger's buck converter working), and no step may lead to charging.
    HeatStop,
    /// Stop at the limit while the battery is still above it: Cut, so it discharges toward the
    /// limit (a Hold would keep it where it is).
    OverLimit,
}

/// The stop a limit-triggered stop needs: heat is Cut; a battery above the limit is Cut (it must
/// come down); at or under it, Hold when allowed. A Hold already engaged is kept up to one
/// point over the limit, so the stop does not flap between `limit` and `limit + 1`.
pub fn stop_want(capacity: u8, limit: u8, hold_engaged: bool, heat: bool) -> Want {
    if heat {
        Want::HeatStop
    } else if capacity > limit.saturating_add(hold_engaged as u8) {
        Want::OverLimit
    } else {
        Want::Stop
    }
}

/// One write, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// `restrict_cur=0`, then `restrict_chg=1`, read both back.
    EngageHold,
    /// `restrict_chg=0`, then best-effort `restrict_cur=<saved>` (EINVAL under a heat step is
    /// fine: charging resumes from `restrict_chg=0` alone).
    ReleaseHold,
    /// `power.direct_supply.set {enabled:true}`, read back.
    EngageCut,
    /// `power.direct_supply.set {enabled:false}`, read back.
    ReleaseCut,
}

/// The writes from `now` to what `want` needs. `hold_ok`: Hold may be used on this device (it
/// passed the on-device check and has not been given up since). Engage before release, always.
pub fn plan(now: Engaged, want: Want, hold_ok: bool) -> Vec<Step> {
    use Step::*;
    let target = match want {
        Want::Charge => Engaged::None,
        Want::Stop if hold_ok => Engaged::Hold,
        Want::Stop | Want::HeatStop | Want::OverLimit => Engaged::Cut,
    };
    match (now, target) {
        (a, b) if a == b => vec![],
        (Engaged::None, Engaged::Hold) => vec![EngageHold],
        (Engaged::None, Engaged::Cut) => vec![EngageCut],
        (Engaged::Hold, Engaged::Cut) => vec![EngageCut, ReleaseHold],
        (Engaged::Cut, Engaged::Hold) => vec![EngageHold, ReleaseCut],
        (Engaged::Hold, Engaged::None) => vec![ReleaseHold],
        (Engaged::Cut, Engaged::None) => vec![ReleaseCut],
        (Engaged::Both, Engaged::Hold) => vec![ReleaseCut],
        (Engaged::Both, Engaged::Cut) => vec![ReleaseHold],
        (Engaged::Both, Engaged::None) => vec![ReleaseHold, ReleaseCut],
        (_, _) => vec![],
    }
}

/// What to do after a step failed (its read-back did not match). `want` is still in force.
pub fn on_failure(failed: Step, want: Want) -> Option<Step> {
    match (failed, want) {
        // Hold did not take while a stop is wanted: Cut instead (never charge).
        (Step::EngageHold, Want::Stop | Want::HeatStop | Want::OverLimit) => Some(Step::EngageCut),
        // Cut did not take while handing over from Hold: keep Hold (it at least does not
        // charge) and report; no further step.
        (Step::EngageCut, _) => None,
        // A release that failed leaves a stop engaged: safe, report, retry on the next pass.
        _ => None,
    }
}

/// The hold supervisor between passes: counts re-asserts of a Hold that does not take and
/// decides when to give it up for Cut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Supervisor {
    pub reasserts: u8,
    /// Hold given up on this charger (tried again on the next one).
    pub given_up: bool,
}

/// What the supervisor wants done after a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    /// Write Hold again (the charger firmware may have restarted and dropped the cap).
    Reassert,
    /// Hold does not take here: hand over to Cut ([`plan`] with `hold_ok` false).
    GiveUp,
}

impl Supervisor {
    pub fn judge(&mut self, w: &Window) -> Verdict {
        match w.level() {
            Level::HoldLost => {
                if self.reasserts >= MAX_REASSERT {
                    self.given_up = true;
                    Verdict::GiveUp
                } else {
                    self.reasserts += 1;
                    Verdict::Reassert
                }
            }
            Level::NearZero | Level::Assisting => {
                self.reasserts = 0;
                Verdict::Fine
            }
            _ => Verdict::Fine,
        }
    }

    pub fn hold_ok(&self, verified_on_device: bool) -> bool {
        verified_on_device && !self.given_up
    }
}

/// The saved state before the first write (kept on disk before writing, so a core restart can
/// finish or undo it). `boot_id` different from now: the driver is back at its defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Journal {
    pub boot_id: String,
    pub orig_restrict_cur_ua: u64,
    pub orig_restrict_chg: u8,
    pub pending: bool,
}

/// At core start: what the nodes and the journal say about who owns an engaged Hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Nothing engaged, nothing pending.
    Clean,
    /// A Hold from this core on this boot: take it over and verify.
    Ours,
    /// A write was in flight: finish or undo from what the nodes say now.
    Pending,
    /// Engaged without our journal (another program or by hand): show it, do not fight it.
    Foreign,
    /// The journal is from another boot: the driver reset the nodes; start over.
    Stale,
}

pub fn recover(journal: Option<&Journal>, boot_id: &str, hold_written: bool) -> Recovery {
    match journal {
        Some(j) if j.boot_id != boot_id => Recovery::Stale,
        Some(j) if j.pending => Recovery::Pending,
        Some(_) if hold_written => Recovery::Ours,
        Some(_) => Recovery::Clean,
        None if hold_written => Recovery::Foreign,
        None => Recovery::Clean,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(ma: &[i32], hold: bool) -> Window {
        Window {
            bat_ma: ma.to_vec(),
            usb_online: true,
            vbus_mv: 5000,
            restrict_chg: Some(hold as u8),
            restrict_cur_ua: Some(if hold { 0 } else { 1_000_000 }),
            cut: Some(false),
        }
    }

    #[test]
    fn levels_from_the_battery_current_not_the_nodes() {
        assert_eq!(win(&[300; 30], false).level(), Level::Charging);
        assert_eq!(win(&[-2; 30], true).level(), Level::NearZero);
        // OpenU60's own figure (−2.4 mA average) is near zero, a very slow discharge
        assert_eq!(
            win(&[-3, -2, -2, -3, -2, -2, -3, -2, -2, -3, -2, -2], true).level(),
            Level::NearZero
        );
        // nodes say Hold, battery still charging: the cap did not take
        assert_eq!(win(&[250; 30], true).level(), Level::HoldLost);
        // load above the input
        assert_eq!(win(&[-400; 30], true).level(), Level::Assisting);
        // between the bands: written, not shown
        assert_eq!(win(&[40; 30], true).level(), Level::Restricted);
        // spikes push p95 out
        let mut spiky = vec![0; 20];
        spiky.extend([400; 4]);
        assert_eq!(win(&spiky, true).level(), Level::Restricted);
        assert_eq!(win(&[0; 5], true).level(), Level::Unknown);
    }

    #[test]
    fn no_input_is_never_holding() {
        let mut w = win(&[0; 30], true);
        w.vbus_mv = 0;
        w.usb_online = false;
        assert_eq!(w.level(), Level::Stopped);
        // Cut: input switched off, battery discharging
        let mut cut = win(&[-350; 30], false);
        cut.cut = Some(true);
        assert_eq!(cut.level(), Level::Stopped);
    }

    #[test]
    fn engage_before_release() {
        use Step::*;
        assert_eq!(
            plan(Engaged::Hold, Want::HeatStop, false),
            vec![EngageCut, ReleaseHold]
        );
        assert_eq!(
            plan(Engaged::Hold, Want::HeatStop, true),
            vec![EngageCut, ReleaseHold],
            "heat: Cut"
        );
        assert_eq!(
            plan(Engaged::Cut, Want::Stop, true),
            vec![EngageHold, ReleaseCut]
        );
        assert_eq!(plan(Engaged::None, Want::Stop, true), vec![EngageHold]);
        assert_eq!(plan(Engaged::None, Want::Stop, false), vec![EngageCut]);
        assert_eq!(plan(Engaged::Hold, Want::Charge, true), vec![ReleaseHold]);
        assert_eq!(plan(Engaged::Hold, Want::Stop, true), vec![]);
        assert_eq!(plan(Engaged::Both, Want::Stop, true), vec![ReleaseCut]);
        // every plan toward a stop starts with an engage or is empty
        for now in [Engaged::None, Engaged::Hold, Engaged::Cut, Engaged::Both] {
            for want in [Want::Stop, Want::HeatStop] {
                for ok in [true, false] {
                    let p = plan(now, want, ok);
                    if let Some(first) = p.first() {
                        assert!(
                            matches!(first, EngageHold | EngageCut) || now == Engaged::Both,
                            "{now:?} {want:?} {ok}: {p:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn above_the_limit_is_cut_and_a_hold_has_one_point_of_slack() {
        // 97 % on an 80 % limit: Cut (discharge), whatever is engaged or allowed
        assert_eq!(stop_want(97, 80, false, false), Want::OverLimit);
        assert_eq!(plan(Engaged::None, Want::OverLimit, true), vec![Step::EngageCut]);
        assert_eq!(stop_want(80, 80, false, false), Want::Stop);
        assert_eq!(stop_want(81, 80, false, false), Want::OverLimit);
        // engaged Hold: 81 stays, 82 goes to Cut
        assert_eq!(stop_want(81, 80, true, false), Want::Stop);
        assert_eq!(stop_want(82, 80, true, false), Want::OverLimit);
        assert_eq!(stop_want(100, 100, false, false), Want::Stop);
        assert_eq!(stop_want(255, 255, true, false), Want::Stop);
        // heat beats all
        assert_eq!(stop_want(70, 80, true, true), Want::HeatStop);
        assert_eq!(
            on_failure(Step::EngageHold, Want::OverLimit),
            Some(Step::EngageCut)
        );
    }

    #[test]
    fn failures_never_lead_to_charging() {
        assert_eq!(
            on_failure(Step::EngageHold, Want::HeatStop),
            Some(Step::EngageCut)
        );
        assert_eq!(
            on_failure(Step::EngageHold, Want::Stop),
            Some(Step::EngageCut)
        );
        assert_eq!(on_failure(Step::EngageCut, Want::HeatStop), None);
        for f in [
            Step::EngageHold,
            Step::EngageCut,
            Step::ReleaseHold,
            Step::ReleaseCut,
        ] {
            for w in [Want::Stop, Want::HeatStop] {
                assert!(!matches!(
                    on_failure(f, w),
                    Some(Step::ReleaseHold | Step::ReleaseCut)
                ));
            }
        }
    }

    #[test]
    fn a_hold_that_does_not_take_is_given_up_after_three_tries() {
        let mut s = Supervisor::default();
        let lost = win(&[250; 30], true);
        for _ in 0..MAX_REASSERT {
            assert_eq!(s.judge(&lost), Verdict::Reassert);
        }
        assert_eq!(s.judge(&lost), Verdict::GiveUp);
        assert!(!s.hold_ok(true));
        // a good window resets the count
        let mut s = Supervisor::default();
        s.judge(&lost);
        assert_eq!(s.judge(&win(&[0; 30], true)), Verdict::Fine);
        assert_eq!(s.reasserts, 0);
        assert!(
            !Supervisor::default().hold_ok(false),
            "never without the on-device check"
        );
    }

    #[test]
    fn recovery_at_core_start() {
        let j = |boot: &str, pending| Journal {
            boot_id: boot.into(),
            orig_restrict_cur_ua: 1_000_000,
            orig_restrict_chg: 0,
            pending,
        };
        assert_eq!(recover(None, "b", false), Recovery::Clean);
        assert_eq!(recover(None, "b", true), Recovery::Foreign);
        assert_eq!(recover(Some(&j("a", false)), "b", true), Recovery::Stale);
        assert_eq!(recover(Some(&j("b", true)), "b", false), Recovery::Pending);
        assert_eq!(recover(Some(&j("b", false)), "b", true), Recovery::Ours);
        assert_eq!(recover(Some(&j("b", false)), "b", false), Recovery::Clean);
    }
}
