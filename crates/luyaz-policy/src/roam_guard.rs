//! The roaming data guard's rules (`docs/designs/roam-data-guard.md` §C): may it run, how
//! often, which APNs it tries and in what order, and when it puts the APN settings back.
//! Pure; the reads, the probe, the writes and the files stay in the host.
//!
//! The owner authorised two automatic steps on 12-01 for an open "registered but no internet"
//! finding: redial the data session, then try other APNs. Everything unknown means "do
//! nothing".

use crate::apn_pick::is_iot;

/// One round per card × network this often at most.
pub const COOLDOWN_S: u64 = 30 * 60;
/// …and this many in a day.
pub const MAX_ROUNDS_PER_DAY: usize = 3;
const DAY_S: u64 = 24 * 3600;
/// No automatic step this soon after a person changed something on the network side.
pub const HUMAN_QUIET_S: u64 = 10 * 60;
/// APNs tried in one round.
pub const MAX_CANDIDATES: usize = 4;

// ── may it run ─────────────────────────────────────────────────────────────

/// The device as the host reads it before a round (and between its steps).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Conditions {
    /// the owner's switch
    pub enabled: bool,
    pub finding_open: bool,
    /// no SIM, airplane, data off, roaming switched off while roaming; `None` = unreadable
    pub expected_outage: Option<bool>,
    pub registered: Option<bool>,
    /// the SIM identity is settled and is the finding's card
    pub sim_stable: bool,
    /// the APN watcher has a card or network change to deal with first
    pub change_pending: bool,
    pub esim_busy: bool,
    /// an operator search or manual register
    pub searching: bool,
    /// an APN switch of someone's
    pub apn_busy: bool,
    /// a person wrote a network setting within [`HUMAN_QUIET_S`] (unknown counts as yes)
    pub human_recent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Off,
    NoFinding,
    ExpectedOutage,
    OutageUnknown,
    NotRegistered,
    SimChanging,
    ChangePending,
    EsimBusy,
    Searching,
    ApnBusy,
    HumanRecent,
}

/// What stops a round that is already running (its own writes drop the bearer and the
/// registration for a moment, and make the finding come and go, so those don't).
pub fn abort(c: &Conditions) -> Option<Block> {
    match c {
        _ if !c.enabled => Some(Block::Off),
        _ if c.expected_outage == Some(true) => Some(Block::ExpectedOutage),
        _ if !c.sim_stable => Some(Block::SimChanging),
        _ if c.change_pending => Some(Block::ChangePending),
        _ if c.esim_busy => Some(Block::EsimBusy),
        _ if c.searching => Some(Block::Searching),
        _ if c.apn_busy => Some(Block::ApnBusy),
        _ if c.human_recent => Some(Block::HumanRecent),
        _ => None,
    }
}

/// What stops a round from starting.
pub fn blocked(c: &Conditions) -> Option<Block> {
    if let Some(b) = abort(c) {
        return Some(b);
    }
    match c {
        _ if !c.finding_open => Some(Block::NoFinding),
        _ if c.expected_outage.is_none() => Some(Block::OutageUnknown),
        _ if c.registered != Some(true) => Some(Block::NotRegistered),
        _ => None,
    }
}

// ── how often ──────────────────────────────────────────────────────────────

/// A moment: the device clock (it jumps with the time zone abroad) and, within one boot, the
/// boot clock.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Stamp {
    pub unix: u64,
    #[cfg_attr(feature = "serde", serde(default))]
    pub boot_id: String,
    #[cfg_attr(feature = "serde", serde(default))]
    pub boot_ms: u64,
}

impl Stamp {
    /// Seconds from `self` to `now`; a clock that went back reads as "just now".
    pub fn age(&self, now: &Stamp) -> u64 {
        if !self.boot_id.is_empty()
            && self.boot_id == now.boot_id
            && self.boot_ms > 0
            && now.boot_ms > 0
        {
            return now.boot_ms.saturating_sub(self.boot_ms) / 1000;
        }
        now.unix.saturating_sub(self.unix)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Round {
    /// card × network (`apn_pick::NetId::key`)
    pub key: String,
    pub at: Stamp,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Budget {
    #[cfg_attr(feature = "serde", serde(default))]
    pub rounds: Vec<Round>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    Cooldown,
    DailyLimit,
}

impl Budget {
    fn of<'a>(&'a self, key: &'a str, now: &'a Stamp) -> impl Iterator<Item = u64> + 'a {
        self.rounds
            .iter()
            .filter(move |r| r.key == key)
            .map(move |r| r.at.age(now))
    }

    /// May a round start for this card × network.
    pub fn check(&self, key: &str, now: &Stamp) -> Result<(), Over> {
        if self.of(key, now).filter(|&a| a < DAY_S).count() >= MAX_ROUNDS_PER_DAY {
            return Err(Over::DailyLimit);
        }
        if self.of(key, now).any(|a| a < COOLDOWN_S) {
            return Err(Over::Cooldown);
        }
        Ok(())
    }

    /// A round starts (written down before it does anything).
    pub fn start(&mut self, key: &str, now: &Stamp) {
        self.rounds.retain(|r| r.at.age(now) < DAY_S);
        self.rounds.push(Round {
            key: key.to_string(),
            at: now.clone(),
        });
    }

    /// The round that just started wrote nothing: it doesn't count.
    pub fn refund(&mut self, key: &str) {
        if let Some(i) = self.rounds.iter().rposition(|r| r.key == key) {
            self.rounds.remove(i);
        }
    }

    /// The internet works again: this card × network starts afresh.
    pub fn clear(&mut self, key: &str) {
        self.rounds.retain(|r| r.key != key);
    }
}

// ── the steps ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Works,
    Broken,
    Unknown,
}

/// `address`: the data interface has a global address. `https`: the bound HTTPS check passed
/// (`Some(true)`), found no way online (`Some(false)`: every target unreachable, or every name
/// failed at the operator DNS), or couldn't tell (`None`).
pub fn health(address: Option<bool>, https: Option<bool>) -> Health {
    match (address, https) {
        (Some(false), _) => Health::Broken,
        (Some(true), Some(true)) => Health::Works,
        (Some(true), Some(false)) => Health::Broken,
        _ => Health::Unknown,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum First {
    /// the session or address is gone and the proposal for the redial is ready
    Redial,
    /// there is an address: only a failed bound check starts anything
    Check,
    Wait,
}

pub fn first(address: Option<bool>, redial_proposed: bool) -> First {
    match address {
        Some(false) if redial_proposed => First::Redial,
        Some(true) => First::Check,
        _ => First::Wait,
    }
}

// ── which APNs ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    /// proven before on this card (this network, else the same home network)
    Remembered,
    /// the default bearer's APN, as the network gave it
    Network,
    /// the firmware's own candidate list
    Vendor,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub apn: String,
    pub username: String,
    pub from: From,
    /// the manual profile that already has it
    pub manual_id: Option<String>,
    /// the firmware candidate to copy
    pub auto_id: Option<String>,
}

fn same(a: (&str, &str), b: (&str, &str)) -> bool {
    a.0.eq_ignore_ascii_case(b.0) && a.1 == b.1
}

/// At most [`MAX_CANDIDATES`], in the given order (remembered, network, vendor): no empty or
/// IoT APN, none twice, and not the one in use now (`current` = its APN and user name; going
/// back to it is the restore).
pub fn candidates(
    all: impl IntoIterator<Item = Candidate>,
    current: Option<(&str, &str)>,
) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for c in all {
        if out.len() == MAX_CANDIDATES {
            break;
        }
        let k = (c.apn.as_str(), c.username.as_str());
        if c.apn.trim().is_empty()
            || is_iot(&c.apn)
            || current.is_some_and(|x| same(x, k))
            || out.iter().any(|o| same((&o.apn, &o.username), k))
        {
            continue;
        }
        out.push(c);
    }
    out
}

/// The default data bearer's APN from `AT+CGCONTRDP`'s answer (cid `cid`), the operator
/// suffix dropped. `None` for no line, an empty name, or an IMS / emergency APN.
pub fn bearer_apn(answer: &str, cid: u32) -> Option<String> {
    answer.lines().find_map(|l| {
        let mut f = l.trim().strip_prefix("+CGCONTRDP:")?.split(',');
        if f.next()?.trim().parse::<u32>().ok()? != cid {
            return None;
        }
        let _bearer = f.next()?;
        let name = f.next()?.trim().trim_matches('"');
        let lower = name.to_ascii_lowercase();
        let cut = match lower.find(".mnc") {
            Some(i) if lower.ends_with(".gprs") && lower[i..].contains(".mcc") => i,
            _ => name.len(),
        };
        let name = &name[..cut];
        let ok = !name.is_empty()
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            && !["ims", "sos"].iter().any(|x| name.eq_ignore_ascii_case(x));
        ok.then(|| name.to_string())
    })
}

// ── putting it back ────────────────────────────────────────────────────────

/// The APN settings: mode and the enabled manual profile.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ApnState {
    pub manual: bool,
    #[cfg_attr(feature = "serde", serde(default))]
    pub selected: Option<String>,
}

/// Put `original` back? `touched` = the manual profiles the round switched to. When someone
/// else may have changed the settings since (a person's write, a core restart), only while
/// one of ours is still the one dialled; otherwise whenever they differ.
pub fn restore(now: &ApnState, original: &ApnState, touched: &[String], others: bool) -> bool {
    if now == original || touched.is_empty() {
        return false;
    }
    !others || (now.manual && now.selected.as_ref().is_some_and(|s| touched.contains(s)))
}

#[cfg(test)]
mod tests;
