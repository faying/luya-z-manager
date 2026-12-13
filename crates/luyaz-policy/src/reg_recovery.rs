//! Registration-layer recovery rules (`docs/designs/reg-recovery.md`): read the stock reject
//! lines, keep a ledger of who refused which identity and why, and pick at most one network that
//! is worth one manual try. Pure; the key.log tail, the AT writes and the files stay in the host.
//!
//! The owner chose on 12-06: one manual `AT+COPS=1` try, then straight back to automatic
//! (`AT+COPS=0`), never a mode/band change, never CFUN. Everything unknown means "do nothing".

/// One `reject info:` line of the stock key.log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reject {
    /// QMI radio_if: 4 GSM, 5 UMTS, 8 LTE, 12 NR
    pub radio: u8,
    /// 1 CS, 2 PS, 3 CS+PS
    pub domain: u8,
    pub cause: u16,
    /// `MCC` + `MNC` as digits; the MNC keeps the width it had (2 or 3 digits)
    pub plmn: String,
}

/// Reads one key.log line; `None` for anything that is not a whole reject line.
/// Shape (B27–B31): `… reject info: rej_radio 12, rej_srv_domain 2, rej_cause 27,rej_mcc=460,rej_mnc=0 `.
/// The stock log prints the MNC as a number (`0`, `1`, `11`), so a one-digit MNC is padded to two;
/// three-digit MNCs (`310-260`) come through as they are.
pub fn parse_line(line: &str) -> Option<Reject> {
    let rest = &line[line.find("reject info:")? + "reject info:".len()..];
    let mut radio = None;
    let mut domain = None;
    let mut cause = None;
    let mut mcc = None;
    let mut mnc = None;
    for part in rest.split(',') {
        let p = part.trim();
        if let Some(v) = p.strip_prefix("rej_radio ") {
            radio = v.trim().parse::<u8>().ok();
        } else if let Some(v) = p.strip_prefix("rej_srv_domain ") {
            domain = v.trim().parse::<u8>().ok();
        } else if let Some(v) = p.strip_prefix("rej_cause ") {
            cause = v.trim().parse::<u16>().ok();
        } else if let Some(v) = p.strip_prefix("rej_mcc=") {
            mcc = digits(v.trim(), 3);
        } else if let Some(v) = p.strip_prefix("rej_mnc=") {
            mnc = digits(v.trim(), 2);
        }
    }
    let (mcc, mnc) = (mcc?, mnc?);
    if mcc == "000" {
        return None;
    }
    Some(Reject {
        radio: radio?,
        domain: domain?,
        cause: cause?,
        plmn: format!("{mcc}{mnc}"),
    })
}

/// A decimal field at least `width` wide (zero-padded), at most 3 digits.
fn digits(v: &str, width: usize) -> Option<String> {
    if v.is_empty() || v.len() > 3 || !v.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("{v:0>width$}"))
}

/// What a cause means for trying that network again with the same identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Kind {
    /// The network refuses this identity (#11 also lands in the SIM's FPLMN and outlives a reboot).
    Permanent,
    /// This area or this radio (#12 #13 #15 #27): leaving the area or a timer clears it.
    Area,
    /// Temporary, or only the CS domain: the modem retries by itself.
    Transient,
}

/// 3GPP 24.301 / 24.501 cause → kind. A reject that only touched CS (domain 1) never
/// stops data, so it is [`Kind::Transient`] whatever the cause.
pub fn kind(r: &Reject) -> Kind {
    if r.domain == 1 {
        return Kind::Transient;
    }
    match r.cause {
        2 | 3 | 6 | 7 | 8 | 11 | 14 => Kind::Permanent,
        12 | 13 | 15 | 27 => Kind::Area,
        _ => Kind::Transient,
    }
}

/// The cause in words, for the web and the screen (zh, en).
pub fn cause_words(cause: u16) -> (&'static str, &'static str) {
    match cause {
        2 => ("这张卡没登记", "IMSI unknown in HSS"),
        3 => ("这张卡被判非法", "Illegal UE"),
        6 => ("这台设备被拒", "Illegal ME"),
        7 => ("不给数据服务", "EPS/5GS services not allowed"),
        8 => ("不给任何服务", "EPS and non-EPS services not allowed"),
        9 => ("要重新认身份", "UE identity cannot be derived"),
        10 => ("被网络注销", "Implicitly detached"),
        11 => ("这个身份不准用这家", "PLMN not allowed"),
        12 => ("这一区不准用", "Tracking area not allowed"),
        13 => (
            "这一区不准漫游",
            "Roaming not allowed in this tracking area",
        ),
        14 => ("这家不给数据", "EPS services not allowed in this PLMN"),
        15 => ("这一区没有可用小区", "No suitable cells in tracking area"),
        17 => ("网络故障", "Network failure"),
        18 => ("不给通话（只影响电话）", "CS domain not available"),
        22 => ("网络拥塞", "Congestion"),
        27 => ("不给 5G SA", "N1 mode not allowed"),
        _ => ("其他原因", "Other cause"),
    }
}

// ── the ledger ──────────────────────────────────────────────────────────────

/// Rows kept; the oldest `last` goes first.
pub const LEDGER_KEEP: usize = 200;

/// One identity × network × radio.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Row {
    /// `ICCID|HPLMN` of the card that was refused
    pub identity: String,
    pub plmn: String,
    pub radio: u8,
    pub cause: u16,
    pub kind: Kind,
    pub count: u32,
    /// host clock (monotonic-ish seconds the host chooses; only compared within one boot)
    pub first: u64,
    pub last: u64,
    pub boot: String,
}

/// A network this identity was registered on (with service, weak or not): where to go when the
/// modem sits on a network that gives it only restricted service (12-06 Mexico: twelve hours
/// camped on Telcel after #14 while Movistar served the same card).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Served {
    pub identity: String,
    pub plmn: String,
    /// host seconds, the ledger's clock (wall: compared across boots)
    pub last: u64,
}

/// Served networks kept; the oldest `last` goes first.
pub const SERVED_KEEP: usize = 50;
/// A served network this old is no longer a candidate.
pub const SERVED_MAX_AGE_S: u64 = 14 * DAY_S;
/// A served network already noted is noted again (written) no more often than this.
pub const SERVED_REFRESH_S: u64 = 3600;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Ledger {
    #[cfg_attr(feature = "serde", serde(default))]
    pub rows: Vec<Row>,
    /// identity → when (host seconds) the current identity was first seen, this boot
    #[cfg_attr(feature = "serde", serde(default))]
    pub identity_since: Option<(String, String, u64)>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub served: Vec<Served>,
    /// networks a weak-signal try registered on but automatic selection left again (§3 step 2)
    #[cfg_attr(feature = "serde", serde(default))]
    pub unstable: Vec<Unstable>,
}

/// A try on `plmn` registered, and after going back to automatic selection the modem fell back
/// to a weak network that is not `plmn` within [`UNSTABLE_WINDOW_S`] (§3 step 2, 「自动不稳」):
/// weak-signal tries leave `plmn` alone for the rest of `boot`. Restricted-service rounds don't
/// look at it (the owner wants every network tried in turn there).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Unstable {
    pub identity: String,
    pub plmn: String,
    pub boot: String,
    /// host seconds
    pub at: u64,
}

/// A weak reading that starts this soon after a successful try went back to automatic counts as
/// falling back.
pub const UNSTABLE_WINDOW_S: u64 = 30 * 60;
/// Unstable marks kept (other boots' are dropped when one is added).
pub const UNSTABLE_KEEP: usize = 20;

impl Ledger {
    /// Adds one reject seen at `now` for `identity` in `boot`. Transient rejects are kept too
    /// (they explain an outage) but never make a candidate.
    pub fn record(&mut self, identity: &str, boot: &str, now: u64, r: &Reject) {
        let k = kind(r);
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|x| x.identity == identity && same_plmn(&x.plmn, &r.plmn) && x.radio == r.radio)
        {
            row.cause = r.cause;
            row.kind = k;
            row.count = row.count.saturating_add(1);
            row.last = now;
            if row.boot != boot {
                row.boot = boot.to_string();
                row.first = now;
            }
        } else {
            self.rows.push(Row {
                identity: identity.to_string(),
                plmn: r.plmn.clone(),
                radio: r.radio,
                cause: r.cause,
                kind: k,
                count: 1,
                first: now,
                last: now,
                boot: boot.to_string(),
            });
        }
        if self.rows.len() > LEDGER_KEEP {
            self.rows.sort_by_key(|x| std::cmp::Reverse(x.last));
            self.rows.truncate(LEDGER_KEEP);
        }
    }

    /// Remembers when this boot's identity started (a multi-IMSI card switching identity
    /// makes old permanent rejects worth one more try).
    pub fn see_identity(&mut self, identity: &str, boot: &str, now: u64) {
        match &self.identity_since {
            Some((i, b, _)) if i == identity && b == boot => {}
            _ => self.identity_since = Some((identity.to_string(), boot.to_string(), now)),
        }
    }

    /// Whether noting that `identity` has service on `plmn` at `now` would change anything worth
    /// a write (a new network, or the last note older than [`SERVED_REFRESH_S`]).
    pub fn serve_is_news(&self, identity: &str, plmn: &str, now: u64) -> bool {
        !self.served.iter().any(|s| {
            s.identity == identity
                && same_plmn(&s.plmn, plmn)
                && now.saturating_sub(s.last) < SERVED_REFRESH_S
        })
    }

    /// Notes that `identity` has service on `plmn` at `now`.
    pub fn see_served(&mut self, identity: &str, plmn: &str, now: u64) {
        match self
            .served
            .iter_mut()
            .find(|s| s.identity == identity && same_plmn(&s.plmn, plmn))
        {
            Some(s) => s.last = s.last.max(now),
            None => self.served.push(Served {
                identity: identity.to_string(),
                plmn: plmn.to_string(),
                last: now,
            }),
        }
        if self.served.len() > SERVED_KEEP {
            self.served.sort_by_key(|s| std::cmp::Reverse(s.last));
            self.served.truncate(SERVED_KEEP);
        }
    }
}

impl Ledger {
    /// Marks `plmn` 「自动不稳」 for `identity` in `boot`; false when it already was.
    pub fn mark_unstable(&mut self, identity: &str, plmn: &str, boot: &str, now: u64) -> bool {
        if self.is_unstable(identity, plmn, boot) {
            return false;
        }
        self.unstable.retain(|u| u.boot == boot);
        self.unstable.push(Unstable {
            identity: identity.to_string(),
            plmn: plmn.to_string(),
            boot: boot.to_string(),
            at: now,
        });
        if self.unstable.len() > UNSTABLE_KEEP {
            self.unstable.remove(0);
        }
        true
    }

    pub fn is_unstable(&self, identity: &str, plmn: &str, boot: &str) -> bool {
        self.unstable
            .iter()
            .any(|u| u.identity == identity && u.boot == boot && same_plmn(&u.plmn, plmn))
    }
}

// ── one try ─────────────────────────────────────────────────────────────────

/// How bad the current service is, as the host reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Good,
    /// registered on 3G/2G, or RSRP ≤ −115 / SINR ≤ −5, for [`WEAK_HOLD_S`]
    Weak,
    /// no service or limited service for [`NONE_HOLD_S`]
    None,
}

/// 12-06 owner: restricted / no service for ten minutes before a try.
pub const NONE_HOLD_S: u64 = 10 * 60;
pub const WEAK_HOLD_S: u64 = 10 * 60;
/// An area reject is retried no sooner than this.
pub const AREA_RETRY_S: u64 = 15 * 60;
/// One try per identity × network this often at most…
pub const COOLDOWN_S: u64 = 30 * 60;
/// …and this many per day.
pub const MAX_TRIES_PER_DAY: usize = 3;
const DAY_S: u64 = 24 * 3600;
/// No try when the stock cutoff guard is this close to its limit (s left).
pub const CUTOFF_MARGIN_S: u64 = 5 * 60;

/// Everything that can stop a try (unknown counts as "stop").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gate {
    pub enabled: bool,
    pub in_call: bool,
    pub esim_busy: bool,
    pub apn_busy: bool,
    /// an operator search or someone's manual register
    pub searching: bool,
    /// the owner put network selection in manual
    pub user_manual: bool,
    /// a person wrote a network setting in the last 10 minutes
    pub human_recent: bool,
    /// seconds left before the stock cutoff guard acts; `None` = unreadable
    pub cutoff_left_s: Option<u64>,
    /// the stock network selection takes writes (no confirmed stale state this boot), so the
    /// owner's mode preference can be written back after the try
    pub restore_ok: bool,
    /// the owner's mode preference ([`pref_is_auto`]); a try widens it when it can't be restored
    pub pref_auto: bool,
}

/// Mode preferences that already allow everything a manual try can turn on. 12-06 u60g:
/// `AT+COPS=1` without AcT leaves the modem on `TCHGWL_5G`, with AcT 7 on `Only_LTE`.
pub fn pref_is_auto(net_select: &str) -> bool {
    matches!(net_select, "WL_AND_5G" | "TCHGWL_5G" | "NETWORK_auto")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    Off,
    ServiceOk,
    InCall,
    EsimBusy,
    ApnBusy,
    Searching,
    UserManual,
    HumanRecent,
    CutoffClose,
    /// the stock selection is stale and the owner's mode preference is narrower than what a
    /// try leaves behind: only a restart helps (the owner decides)
    CantRestore,
    NoCandidate,
    /// the only worthwhile networks were marked 「自动不稳」 this boot
    Unstable,
    Budget,
}

/// A past try (host keeps the last day's).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Tried {
    pub identity: String,
    pub plmn: String,
    pub at: u64,
}

#[allow(clippy::too_many_arguments)]
/// The network to try now, or why not. `now` and the ledger's times are the same clock.
pub fn pick(
    ledger: &Ledger,
    tried: &[Tried],
    identity: &str,
    boot: &str,
    service: Service,
    serving_plmn: Option<&str>,
    gate: &Gate,
    now: u64,
) -> Result<(String, Option<u8>), Hold> {
    if !gate.enabled {
        return Err(Hold::Off);
    }
    if service == Service::Good {
        return Err(Hold::ServiceOk);
    }
    if let Some(h) = gate_hold(gate) {
        return Err(h);
    }
    let identity_since = match &ledger.identity_since {
        Some((i, b, t)) if i == identity && b == boot => Some(*t),
        _ => None,
    };
    let mut best: Option<&Row> = None;
    let mut unstable = false;
    for r in ledger
        .rows
        .iter()
        .filter(|r| r.boot == boot && r.radio >= 8)
    {
        if serving_plmn.is_some_and(|s| same_plmn(s, &r.plmn)) && service == Service::Weak {
            continue;
        }
        // a #27 needs the LTE-only form, which leaves `Only_LTE` behind: only when it can be undone
        if r.cause == 27 && !gate.restore_ok {
            continue;
        }
        let worth = match r.kind {
            Kind::Transient => false,
            // only if this identity is newer than the refusal (a multi-IMSI swap)
            Kind::Permanent => {
                r.identity != identity && identity_since.is_some_and(|t| t >= r.last)
            }
            Kind::Area => r.identity == identity && now.saturating_sub(r.last) >= AREA_RETRY_S,
        };
        if worth && ledger.is_unstable(identity, &r.plmn, boot) {
            unstable = true;
            continue;
        }
        if worth && best.is_none_or(|b| r.last > b.last) {
            best = Some(r);
        }
    }
    let Some(row) = best else {
        return Err(if unstable {
            Hold::Unstable
        } else {
            Hold::NoCandidate
        });
    };
    if over_budget(tried, identity, &row.plmn, now) {
        return Err(Hold::Budget);
    }
    // No AcT unless the network refused 5G SA (#27): then LTE only (7). Never 12: a NR-only
    // preference left behind could not be widened again without the stock selection.
    let act = (row.cause == 27).then_some(7);
    Ok((row.plmn.clone(), act))
}

/// The gates every try passes (after the switch and the service).
fn gate_hold(gate: &Gate) -> Option<Hold> {
    let hold = [
        (gate.in_call, Hold::InCall),
        (gate.esim_busy, Hold::EsimBusy),
        (gate.apn_busy, Hold::ApnBusy),
        (gate.searching, Hold::Searching),
        (gate.user_manual, Hold::UserManual),
        (gate.human_recent, Hold::HumanRecent),
    ];
    if let Some((_, h)) = hold.iter().find(|(on, _)| *on) {
        return Some(*h);
    }
    match gate.cutoff_left_s {
        Some(s) if s > CUTOFF_MARGIN_S => {}
        _ => return Some(Hold::CutoffClose),
    }
    if !gate.restore_ok && !gate.pref_auto {
        return Some(Hold::CantRestore);
    }
    None
}

// ── restricted / no service: go round every network (12-06 owner) ────────────

/// One round per identity this often while there is no service…
pub const NONE_ROUND_GAP_S: u64 = 15 * 60;
/// …and at most this many a day.
pub const NONE_MAX_PER_DAY: usize = 48;
/// A network that refused this identity is tried again no sooner than this (a #14 lands in the
/// modem's own "no data here" list until a restart; a manual try is how a phone gets past it).
pub const REFUSED_RETRY_S: u64 = 3600;

/// How far down the order a candidate sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    /// this identity had service there
    Served,
    /// seen (a search, or a refusal that was only temporary, or a refusal of another identity)
    Seen,
    /// refused this identity (area or for good); the network it sits on is one of these too
    Refused,
}

/// With restricted or no service, the network to try now, or why not. Unlike [`pick`] (weak
/// service), every network is in turn: the ones that served this identity, then the ones seen
/// that did not refuse it (`seen`: a search's PLMNs), then the ones that refused it, the one it
/// sits on included, each no sooner than [`REFUSED_RETRY_S`] after its last try. Networks never
/// tried go first in that order; after that the one tried longest ago, so every network gets its
/// turn (a served one is not retried before the refused ones had theirs). One round per
/// [`NONE_ROUND_GAP_S`].
#[allow(clippy::too_many_arguments)]
pub fn pick_restricted(
    ledger: &Ledger,
    tried: &[Tried],
    identity: &str,
    serving_plmn: Option<&str>,
    seen: &[String],
    gate: &Gate,
    now: u64,
) -> Result<(String, Option<u8>), Hold> {
    if !gate.enabled {
        return Err(Hold::Off);
    }
    if let Some(h) = gate_hold(gate) {
        return Err(h);
    }
    let mine: Vec<&Tried> = tried
        .iter()
        .filter(|t| t.identity == identity && now.saturating_sub(t.at) < DAY_S)
        .collect();
    if mine.len() >= NONE_MAX_PER_DAY
        || mine
            .iter()
            .any(|t| now.saturating_sub(t.at) < NONE_ROUND_GAP_S)
    {
        return Err(Hold::Budget);
    }
    let fresh = |t: u64| now.saturating_sub(t) <= SERVED_MAX_AGE_S;
    let is_serving = |p: &str| serving_plmn.is_some_and(|s| same_plmn(s, p));
    // (tier, plmn, act)
    let mut all: Vec<(Tier, String, Option<u8>)> = Vec::new();
    let mut add = |tier: Tier, plmn: &str, act: Option<u8>| {
        if !valid_plmn(plmn) {
            return;
        }
        match all.iter_mut().find(|c| same_plmn(&c.1, plmn)) {
            // a refusal of this identity outranks being served or seen (served after the refusal
            // never gets here)
            Some(c) if tier == Tier::Refused && c.0 != Tier::Refused => {
                *c = (tier, plmn.to_string(), act)
            }
            Some(_) => {}
            None => all.push((tier, plmn.to_string(), act)),
        }
    };
    for s in ledger
        .served
        .iter()
        .filter(|s| s.identity == identity && fresh(s.last) && !is_serving(&s.plmn))
    {
        add(Tier::Served, &s.plmn, None);
    }
    for p in seen.iter().filter(|p| !is_serving(p)) {
        add(Tier::Seen, p, None);
    }
    for r in ledger.rows.iter().filter(|r| fresh(r.last) && r.radio >= 5) {
        let refused_me = r.identity == identity && r.kind != Kind::Transient;
        if !refused_me {
            if !is_serving(&r.plmn) {
                add(Tier::Seen, &r.plmn, None);
            }
            continue;
        }
        // served after this refusal: still a served network
        let served_since = ledger
            .served
            .iter()
            .any(|s| s.identity == identity && same_plmn(&s.plmn, &r.plmn) && s.last > r.last);
        if served_since && !is_serving(&r.plmn) {
            continue;
        }
        // a #27 needs the LTE-only form, which leaves `Only_LTE` behind: only when it can be undone
        let act = (r.cause == 27).then_some(7);
        if act.is_some() && !gate.restore_ok {
            continue;
        }
        add(Tier::Refused, &r.plmn, act);
    }
    let last_try = |p: &str| {
        mine.iter()
            .filter(|t| same_plmn(&t.plmn, p))
            .map(|t| t.at)
            .max()
    };
    let ready = |c: &(Tier, String, Option<u8>)| {
        let wait = if c.0 == Tier::Refused {
            REFUSED_RETRY_S
        } else {
            COOLDOWN_S
        };
        last_try(&c.1).is_none_or(|t| now.saturating_sub(t) >= wait)
    };
    let mut ready_ones: Vec<&(Tier, String, Option<u8>)> =
        all.iter().filter(|c| ready(c)).collect();
    if ready_ones.is_empty() {
        return Err(if all.is_empty() {
            Hold::NoCandidate
        } else {
            Hold::Budget
        });
    }
    // round robin: never tried first (in tier order), then the one tried longest ago
    ready_ones.sort_by_key(|c| (last_try(&c.1).unwrap_or(0), c.0));
    let c = ready_ones[0];
    Ok((c.1.clone(), c.2))
}

fn valid_plmn(p: &str) -> bool {
    (5..=6).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())
}

/// [`MAX_TRIES_PER_DAY`] for this identity, or `plmn` tried within [`COOLDOWN_S`].
fn over_budget(tried: &[Tried], identity: &str, plmn: &str, now: u64) -> bool {
    let mine: Vec<&Tried> = tried
        .iter()
        .filter(|t| t.identity == identity && now.saturating_sub(t.at) < DAY_S)
        .collect();
    mine.len() >= MAX_TRIES_PER_DAY
        || mine
            .iter()
            .any(|t| same_plmn(&t.plmn, plmn) && now.saturating_sub(t.at) < COOLDOWN_S)
}

/// `46011` = `460` + `11` however the MNC was padded: key.log and nwinfo give the MNC as a
/// number (`20`), the operator search and `AT+COPS?` as written (`020`, Telcel 334-020).
pub fn same_plmn(a: &str, b: &str) -> bool {
    let (Some((am, an)), Some((bm, bn))) = (a.split_at_checked(3), b.split_at_checked(3)) else {
        return false;
    };
    am == bm && !an.is_empty() && !bn.is_empty() && an.parse::<u32>().ok() == bn.parse::<u32>().ok()
}

/// The form `AT+COPS=1` gets for a picked network: what the last operator search showed when it
/// has it (the modem's own spelling: 12-07 Mexico, Telcel registered as `334020` while key.log
/// and nwinfo give `33420`), else the ledger's code as it is. Not padded by guess: nwinfo reads
/// Movistar as MNC `3` while the search has `334030`, so a leading zero would be wrong there.
pub fn cops_form(plmn: &str, seen: &[String]) -> String {
    seen.iter()
        .find(|s| s.len() == 6 && same_plmn(s, plmn))
        .cloned()
        .unwrap_or_else(|| plmn.to_string())
}

/// The AT+COPS manual command for a picked network, or `None` when the input is not a
/// 5–6 digit PLMN or the AcT is not 7. The only manual form the core may send.
pub fn cops_manual(plmn: &str, act: Option<u8>) -> Option<String> {
    let ok = (5..=6).contains(&plmn.len()) && plmn.bytes().all(|b| b.is_ascii_digit());
    match act {
        _ if !ok => None,
        None => Some(format!("AT+COPS=1,2,\"{plmn}\"")),
        Some(7) => Some(format!("AT+COPS=1,2,\"{plmn}\",7")),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests;
