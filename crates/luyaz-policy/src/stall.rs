//! The early redial's rules (`docs/designs/stall-redial.md`): abroad the data session can stay
//! "connected" while nothing comes back. The stock cutoff guard acts ~95 s into that (a
//! re-registration, then a reboot); one redial of ours goes first. And when the registration
//! itself keeps dropping, a reboot brings nothing back: [`hold`] says when to make the guard
//! re-register once more instead. Pure; the counters, the probe, the writes and the files stay
//! in the host. Unknown means "do nothing".

use crate::roam_guard::{HUMAN_QUIET_S, Stamp};

/// Uplink unanswered this long before it is looked into. The stock guard's window is 30 s and
/// its check is not called off by a new connection: at 25 s three of six redials ran into it,
/// which then failed and re-registered a link that was coming back (12-23, 12-24).
pub const STALL_S: u64 = 15;
/// …and this many packets of it (real stalls had 160 to 1200 in 30 s, a false alarm 8).
pub const MIN_UPLINK: u64 = 50;
/// Downlink packets that still count as nothing (one real stall had one).
const DOWN_SLACK: u64 = 1;
/// Fewer uplink packets than this between two looks, with nothing pending: idle, not a stall.
const IDLE_UPLINK: u64 = 3;
/// Two looks further apart than this don't join up (the device slept).
const GAP_MS: u64 = 25_000;
/// Later than this the stock guard may be about to act: leave it to that one.
pub const LATEST_S: u64 = 50;
/// After its re-registration the stock guard judges the new connection within this (65 to 82 s
/// in the three reboots on record).
pub const YOUNG_S: u64 = 150;
/// Unregistered this early in a connection is still the re-registration itself (6 s, 12-23).
pub const LOST_FROM_S: u64 = 10;
/// Reboots held off in a row without data in between; then the stock guard gets its way.
pub const MAX_HOLDS: u32 = 6;
/// Between two redials, whatever the network.
pub const EVERY_S: u64 = 10 * 60;
/// Redials in a day on one card × network.
pub const MAX_PER_DAY: usize = 8;
/// This many in a row that didn't help: no more on this card × network for a day.
pub const MAX_USELESS: usize = 3;
const DAY_S: u64 = 24 * 3600;

// ── the counters ───────────────────────────────────────────────────────────

/// The data interface's packet counters at a boot-clock moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub ms: u64,
    pub rx: u64,
    pub tx: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Fine,
    /// uplink without an answer, not long enough yet: look again soon
    Pending,
    /// said once per stall
    Stalled { age_s: u64, uplink: u64 },
    /// something came in again after a [`Look::Stalled`]
    Resumed,
}

#[derive(Clone, Debug, Default)]
pub struct Detector {
    /// the last look with everything answered
    base: Option<Sample>,
    last: Option<Sample>,
    /// this stall was said already; downlink or another connection clears it
    said: bool,
    /// a stall was said and nothing has come in since
    open: bool,
}

impl Detector {
    /// Another connection: a stall on it is a new one.
    pub fn renew(&mut self) {
        self.said = false;
    }

    /// `None` = no connection, or the counters can't be read.
    pub fn look(&mut self, s: Option<Sample>) -> Look {
        let Some(s) = s else {
            self.base = None;
            self.last = None;
            return Look::Fine;
        };
        let last = self.last.replace(s);
        let (Some(base), Some(last)) = (self.base, last) else {
            self.base = Some(s);
            return Look::Fine;
        };
        if s.rx < last.rx || s.tx < last.tx || s.ms.saturating_sub(last.ms) > GAP_MS {
            self.base = Some(s);
            return Look::Fine;
        }
        if s.rx - base.rx > DOWN_SLACK {
            self.base = Some(s);
            self.said = false;
            return if std::mem::take(&mut self.open) {
                Look::Resumed
            } else {
                Look::Fine
            };
        }
        // the time counts from the first unanswered uplink, not from the last download
        if last.tx - base.tx < IDLE_UPLINK && s.tx - last.tx < IDLE_UPLINK {
            self.base = Some(Sample { rx: base.rx, ..s });
            return Look::Fine;
        }
        if self.said {
            return Look::Fine;
        }
        let (age_s, uplink) = (s.ms.saturating_sub(base.ms) / 1000, s.tx - base.tx);
        if age_s < STALL_S || uplink < MIN_UPLINK {
            return Look::Pending;
        }
        self.said = true;
        self.open = true;
        Look::Stalled { age_s, uplink }
    }
}

// ── the stock guard ────────────────────────────────────────────────────────

/// What `zte_cutoff_protect` keeps in `zwrt_router.tmp_router` (B31, read out of the program).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stock {
    /// it re-registered and no check has passed since: when the next one fails it reboots, and
    /// without this it re-registers again (at most 10 times an hour, its own limit)
    pub reregistered: bool,
    /// a check is running; it ends in a verdict whatever happens to the connection
    pub checking: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    /// nothing to hold off, or not ours to
    No,
    /// take the stock guard's mark away
    Drop,
    /// held off [`MAX_HOLDS`] times already
    Limit,
}

/// `lost`: the registration was gone at some point of this connection. Without that the network
/// is there and only the data is stuck, where a reboot has helped.
pub fn hold(stock: Option<Stock>, lost: bool, connected_s: u64, holds: u32) -> Hold {
    match stock {
        Some(s) if s.reregistered && lost && connected_s <= YOUNG_S => {
            if holds < MAX_HOLDS {
                Hold::Drop
            } else {
                Hold::Limit
            }
        }
        _ => Hold::No,
    }
}

// ── may it redial ──────────────────────────────────────────────────────────

/// The device just before the redial.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gate {
    /// the owner's switch
    pub enabled: bool,
    pub roaming: Option<bool>,
    pub data_on: Option<bool>,
    pub roam_allowed: Option<bool>,
    pub registered: Option<bool>,
    /// a call may be on, on either card (with two cards it suspends the data by itself)
    pub call: bool,
    /// an eSIM job, a search, an APN switch, a card change, another guard's round
    pub busy: bool,
    /// `None` = unreadable
    pub stock: Option<Stock>,
    /// seconds since a person's last network write; `None` = none known
    pub human_ago_s: Option<u64>,
    /// how long this connection has been up
    pub connected_s: u64,
    /// how long the uplink has gone unanswered, now
    pub stalled_s: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Off,
    /// at home, or not known to be roaming
    NotRoaming,
    /// data or data roaming is off, or can't be read
    DataOff,
    NotRegistered,
    Call,
    Busy,
    Human,
    /// the stock guard's marks can't be read
    StockUnknown,
    /// the stock guard is checking: a redial now would fail its check
    StockChecking,
    Young,
    Late,
    TooSoon,
    DailyLimit,
    NotHelping,
}

impl Why {
    pub fn word(self) -> &'static str {
        match self {
            Why::Off => "off",
            Why::NotRoaming => "not_roaming",
            Why::DataOff => "data_off",
            Why::NotRegistered => "not_registered",
            Why::Call => "call",
            Why::Busy => "busy",
            Why::Human => "human_recent",
            Why::StockUnknown => "stock_unknown",
            Why::StockChecking => "stock_checking",
            Why::Young => "new_connection",
            Why::Late => "too_late",
            Why::TooSoon => "too_soon",
            Why::DailyLimit => "daily_limit",
            Why::NotHelping => "not_helping",
        }
    }
}

pub fn blocked(g: &Gate) -> Option<Why> {
    match g {
        _ if !g.enabled => Some(Why::Off),
        _ if g.roaming != Some(true) => Some(Why::NotRoaming),
        _ if g.data_on != Some(true) || g.roam_allowed != Some(true) => Some(Why::DataOff),
        _ if g.registered != Some(true) => Some(Why::NotRegistered),
        _ if g.call => Some(Why::Call),
        _ if g.busy => Some(Why::Busy),
        _ if g.human_ago_s.is_some_and(|s| s < HUMAN_QUIET_S) => Some(Why::Human),
        _ if g.stock.is_none() => Some(Why::StockUnknown),
        _ if g.stock.is_some_and(|s| s.checking) => Some(Why::StockChecking),
        // young, and the stock guard's own re-registration: that one is being judged
        _ if g.connected_s < YOUNG_S && g.stock.is_some_and(|s| s.reregistered) => {
            Some(Why::Young)
        }
        _ if g.stalled_s > LATEST_S => Some(Why::Late),
        _ => None,
    }
}

// ── how often ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Redial {
    /// card × network (`apn_pick::NetId::key`)
    pub key: String,
    pub at: Stamp,
    /// written down as not helped before it starts: a reboot in the middle counts as that
    #[cfg_attr(feature = "serde", serde(default))]
    pub helped: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Budget {
    #[cfg_attr(feature = "serde", serde(default))]
    pub redials: Vec<Redial>,
}

impl Budget {
    pub fn check(&self, key: &str, now: &Stamp) -> Result<(), Why> {
        if self.redials.iter().any(|r| r.at.age(now) < EVERY_S) {
            return Err(Why::TooSoon);
        }
        let here: Vec<&Redial> = self
            .redials
            .iter()
            .filter(|r| r.key == key && r.at.age(now) < DAY_S)
            .collect();
        if here.len() >= MAX_PER_DAY {
            return Err(Why::DailyLimit);
        }
        if here.iter().rev().take_while(|r| !r.helped).count() >= MAX_USELESS {
            return Err(Why::NotHelping);
        }
        Ok(())
    }

    pub fn start(&mut self, key: &str, now: &Stamp) {
        self.redials.retain(|r| r.at.age(now) < DAY_S);
        self.redials.push(Redial {
            key: key.to_string(),
            at: now.clone(),
            helped: false,
        });
    }

    /// The redial just started brought the internet back.
    pub fn helped(&mut self) {
        if let Some(r) = self.redials.last_mut() {
            r.helped = true;
        }
    }

    /// The redial just started was refused before it wrote anything.
    pub fn refund(&mut self) {
        self.redials.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(sec: u64, rx: u64, tx: u64) -> Sample {
        Sample {
            ms: sec * 1000,
            rx,
            tx,
        }
    }

    /// (seconds, rx, tx) in turn; when it was called stalled.
    fn run(rows: &[(u64, u64, u64)]) -> Vec<(u64, Look)> {
        let mut d = Detector::default();
        rows.iter()
            .map(|&(t, rx, tx)| (t, d.look(Some(s(t, rx, tx)))))
            .filter(|(_, l)| matches!(l, Look::Stalled { .. } | Look::Resumed))
            .collect()
    }

    #[test]
    fn unanswered_uplink_is_said_once_until_something_comes_in() {
        let mut rows = vec![(0, 100, 100), (10, 200, 200)];
        // the 12-21 13:50 stall: ~1200 packets up in 30 s, nothing down
        rows.extend((1..=20).map(|i| (10 + 3 * i, 200, 200 + 120 * i)));
        rows.push((73, 260, 2700));
        assert_eq!(
            run(&rows),
            [
                (
                    25,
                    Look::Stalled {
                        age_s: 15,
                        uplink: 600
                    }
                ),
                (73, Look::Resumed)
            ]
        );
    }

    #[test]
    fn one_stray_packet_is_still_a_stall_and_a_trickle_is_not() {
        let stray: Vec<_> = (0..=10)
            .map(|i| (3 * i, 100 + u64::from(i > 4), 100 + 90 * i))
            .collect();
        assert_eq!(run(&stray).len(), 1);
        let trickle: Vec<_> = (0..=20).map(|i| (3 * i, 100 + i, 100 + 90 * i)).collect();
        assert!(run(&trickle).is_empty());
    }

    #[test]
    fn little_uplink_is_not_a_stall() {
        // 12-21 14:22: 8 packets in 30 s, and the stock check then passed
        let rows: Vec<_> = (0..=20).map(|i| (3 * i, 100, 100 + i)).collect();
        assert!(run(&rows).is_empty());
    }

    #[test]
    fn idle_time_before_the_first_unanswered_packet_does_not_count() {
        let mut rows: Vec<_> = (0..60).map(|i| (10 * i, 100, 100 + i)).collect();
        // idle for ten minutes, then a client starts asking
        rows.extend((1..=9).map(|i| (590 + 3 * i, 100, 160 + 100 * i)));
        assert_eq!(
            run(&rows),
            [(
                605,
                Look::Stalled {
                    age_s: 15,
                    uplink: 501
                }
            )]
        );
    }

    #[test]
    fn sleep_a_reset_counter_or_no_connection_starts_over() {
        assert!(run(&[(0, 100, 100), (5, 100, 200), (60, 100, 900)]).is_empty());
        assert!(run(&[(0, 100, 900), (10, 100, 1000), (20, 0, 10), (30, 0, 200)]).is_empty());
        let mut d = Detector::default();
        d.look(Some(s(0, 1, 1)));
        d.look(Some(s(10, 1, 100)));
        d.look(None);
        assert_eq!(d.look(Some(s(30, 1, 400))), Look::Fine);
        assert_eq!(d.look(Some(s(40, 1, 700))), Look::Pending);
    }

    #[test]
    fn another_connection_can_stall_again_and_the_end_is_still_said() {
        let mut d = Detector::default();
        let say = |d: &mut Detector, from: u64| {
            (0..8)
                .map(|i| d.look(Some(s(from + 3 * i, 5, 100 * (from + i)))))
                .filter(|l| matches!(l, Look::Stalled { .. }))
                .count()
        };
        assert_eq!(say(&mut d, 0), 1);
        assert_eq!(say(&mut d, 24), 0, "the same one");
        d.look(None);
        d.renew();
        assert_eq!(say(&mut d, 60), 1);
        d.look(None);
        d.renew();
        d.look(Some(s(90, 5, 99_000)));
        assert_eq!(d.look(Some(s(93, 50, 99_010))), Look::Resumed);
    }

    #[test]
    fn a_reboot_is_held_off_only_when_the_registration_went() {
        let st = Some(Stock {
            reregistered: true,
            checking: true,
        });
        assert_eq!(hold(st, true, 20, 0), Hold::Drop);
        assert_eq!(hold(st, true, 20, MAX_HOLDS), Hold::Limit);
        assert_eq!(hold(st, false, 20, 0), Hold::No);
        assert_eq!(hold(st, true, YOUNG_S + 1, 0), Hold::No);
        assert_eq!(hold(Some(Stock::default()), true, 20, 0), Hold::No);
        assert_eq!(hold(None, true, 20, 0), Hold::No);
    }

    fn ok() -> Gate {
        Gate {
            enabled: true,
            roaming: Some(true),
            data_on: Some(true),
            roam_allowed: Some(true),
            registered: Some(true),
            call: false,
            busy: false,
            stock: Some(Stock::default()),
            human_ago_s: None,
            connected_s: 3600,
            stalled_s: 35,
        }
    }

    #[test]
    fn every_gate_blocks_and_unknown_never_passes() {
        assert_eq!(blocked(&ok()), None);
        let t = |f: &dyn Fn(&mut Gate), w: Why| {
            let mut g = ok();
            f(&mut g);
            assert_eq!(blocked(&g), Some(w));
        };
        t(&|g| g.enabled = false, Why::Off);
        for v in [None, Some(false)] {
            t(&|g| g.roaming = v, Why::NotRoaming);
            t(&|g| g.data_on = v, Why::DataOff);
            t(&|g| g.roam_allowed = v, Why::DataOff);
            t(&|g| g.registered = v, Why::NotRegistered);
        }
        t(&|g| g.call = true, Why::Call);
        t(&|g| g.busy = true, Why::Busy);
        t(&|g| g.human_ago_s = Some(599), Why::Human);
        t(&|g| g.stock = None, Why::StockUnknown);
        let stock = |reregistered, checking| Some(Stock { reregistered, checking });
        t(&|g| g.stock = stock(false, true), Why::StockChecking);
        let young = |g: &mut Gate| {
            g.connected_s = 149;
            g.stock = stock(true, false);
        };
        t(&young, Why::Young);
        // young without a re-registration is only a connection that stalled early
        assert_eq!(blocked(&Gate { connected_s: 5, ..ok() }), None);
        t(&|g| g.stalled_s = 51, Why::Late);
    }

    fn at(sec: u64) -> Stamp {
        Stamp {
            unix: sec,
            boot_id: "b".into(),
            boot_ms: sec * 1000,
        }
    }

    #[test]
    fn the_budget_spaces_redials_and_stops_when_they_do_not_help() {
        let mut b = Budget::default();
        let mut t = 100_000;
        for _ in 0..3 {
            assert_eq!(b.check("a", &at(t)), Ok(()));
            b.start("a", &at(t));
            // another network waits as well: the last redial may still be settling
            assert_eq!(b.check("x", &at(t + 60)), Err(Why::TooSoon));
            t += EVERY_S;
        }
        assert_eq!(b.check("a", &at(t)), Err(Why::NotHelping));
        assert_eq!(b.check("x", &at(t)), Ok(()), "another network is its own");
        assert_eq!(b.check("a", &at(t + DAY_S)), Ok(()));
    }

    #[test]
    fn one_that_helped_starts_the_count_over_but_the_day_still_ends() {
        let mut b = Budget::default();
        for i in 0..MAX_PER_DAY as u64 {
            let t = 100_000 + i * EVERY_S;
            assert_eq!(b.check("a", &at(t)), Ok(()));
            b.start("a", &at(t));
            if i % 2 == 0 {
                b.helped();
            }
        }
        let t = 100_000 + MAX_PER_DAY as u64 * EVERY_S;
        assert_eq!(b.check("a", &at(t)), Err(Why::DailyLimit));
        b.refund();
        assert_eq!(b.check("a", &at(t)), Ok(()));
    }
}
