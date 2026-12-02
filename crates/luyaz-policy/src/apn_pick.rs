//! The APN candidate pick's card-change decision, (D39: the one automatic
//! APN write the owner authorised).
//!
//! When the card changes while our copy of a candidate is the active manual APN, go back to auto
//! (or straight to the new card's own pick); when the card that made a pick comes back while the
//! device is on auto or another card's copy, use its pick again. A manual APN the owner made is
//! never touched. [`decide`] is the policy; the watcher thread, the ubus reads, the
//! writes, the notice and the profile matching (`find_same`, on vendor JSON) stay in the host.
//!
//! Per card × network (`docs/designs/roam-data-guard.md`): a travel eSIM keeps its ICCID while
//! its IMSI and the visited country change, so [`Store::by_net`] remembers an APN per
//! [`NetId`], and [`look`] (what the host's watcher runs) also acts on a change of network.
//! [`decide`] stays the card-only rule the recorded looks replay.
//!
//! Notes:
//! - [`Store`] has no `notice` (the decision never reads it; serde skips it when reading the
//!   file).
//! - [`Watch`]'s fields are public, so a shadow record can carry it before and after a look.

use std::collections::BTreeMap;

/// Failed switches for one card before it gives up (and leaves a sticky notice).
pub const MAX_FAILS: u8 = 3;

#[derive(Clone, PartialEq, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Pick {
    /// The manual profile we dial (our copy, or an identical one that existed).
    pub manual_id: String,
    pub apn: String,
}

/// `/data/apn-pick.json` without the notice.
#[derive(Clone, PartialEq, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Store {
    /// Full ICCID (pad nibble trimmed) → its pick.
    #[cfg_attr(feature = "serde", serde(default))]
    pub picks: BTreeMap<String, Pick>,
    /// The card seen last; a change is what the watcher acts on.
    #[cfg_attr(feature = "serde", serde(default))]
    pub last_iccid: String,
    /// [`NetId::key`] → the APN proven to reach the internet there.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "BTreeMap::is_empty")
    )]
    pub by_net: BTreeMap<String, NetPick>,
    /// [`NetId::text`] of the card and network seen last.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "String::is_empty")
    )]
    pub last_net: String,
}

/// An APN proven on one card × network.
#[derive(Clone, PartialEq, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NetPick {
    pub manual_id: String,
    pub apn: String,
    /// When it last worked (device clock, seconds).
    #[cfg_attr(feature = "serde", serde(default))]
    pub at: u64,
}

impl NetPick {
    pub fn pick(&self) -> Pick {
        Pick {
            manual_id: self.manual_id.clone(),
            apn: self.apn.clone(),
        }
    }
}

/// A card on a network: ICCID, the IMSI's home network (MCC+MNC) and the country it is
/// registered in. An empty part is unreadable.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct NetId {
    pub iccid: String,
    pub hplmn: String,
    pub mcc: String,
}

impl NetId {
    /// The [`Store::by_net`] key; `None` while any part is unknown.
    pub fn key(&self) -> Option<String> {
        (!self.iccid.is_empty() && !self.hplmn.is_empty() && !self.mcc.is_empty())
            .then(|| self.text())
    }

    /// `iccid|hplmn|mcc`, unknown parts empty.
    pub fn text(&self) -> String {
        format!("{}|{}|{}", self.iccid, self.hplmn, self.mcc)
    }

    pub fn parse(s: &str) -> NetId {
        let mut p = s.split('|').map(str::to_string);
        NetId {
            iccid: p.next().unwrap_or_default(),
            hplmn: p.next().unwrap_or_default(),
            mcc: p.next().unwrap_or_default(),
        }
    }
}

/// The IMSI's home network, "MCC+MNC". The MNC is 2 or 3 digits: the card's own `mnc` when it
/// agrees with the IMSI, else the first 6 digits. "" for an unreadable IMSI.
pub fn hplmn(imsi: &str, mcc: &str, mnc: &str) -> String {
    let (imsi, mcc, mnc) = (imsi.trim(), mcc.trim(), mnc.trim());
    if imsi.len() < 6 || !imsi.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    if mcc.len() == 3 && matches!(mnc.len(), 2 | 3) && imsi.starts_with(&format!("{mcc}{mnc}")) {
        return imsi[..3 + mnc.len()].to_string();
    }
    imsi[..6].to_string()
}

/// One home network, also when one reading cut the MNC at the six-digit fallback and the other
/// at the card's two digits.
pub fn same_home_network(a: &str, b: &str) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// A registered network's MCC as three digits; "" for none (0 while searching).
pub fn mcc_text(serving: Option<i64>) -> String {
    match serving {
        Some(m @ 200..=999) => m.to_string(),
        _ => String::new(),
    }
}

/// Where a remembered APN came from, best first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Found {
    /// this card, home network and country
    Exact,
    /// this card and home network, the latest from any country
    SameHome,
    /// the card's own pick ([`Store::picks`])
    Card,
}

/// This card and home network's memories, the latest first.
pub fn same_home<'a>(store: &'a Store, id: &NetId) -> Vec<&'a NetPick> {
    if id.iccid.is_empty() || id.hplmn.is_empty() {
        return Vec::new();
    }
    let prefix = format!("{}|{}|", id.iccid, id.hplmn);
    let mut v: Vec<&NetPick> = store
        .by_net
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .map(|(_, p)| p)
        .collect();
    v.sort_by_key(|p| std::cmp::Reverse(p.at));
    v
}

/// The remembered APN for `id`, in [`Found`]'s order.
pub fn lookup(store: &Store, id: &NetId) -> Option<(Pick, Found)> {
    if let Some(p) = id.key().and_then(|k| store.by_net.get(&k)) {
        return Some((p.pick(), Found::Exact));
    }
    if let Some(p) = same_home(store, id).first() {
        return Some((p.pick(), Found::SameHome));
    }
    store.picks.get(&id.iccid).map(|p| (p.clone(), Found::Card))
}

/// A manual profile the watcher or the guard put in use (anything else is the owner's own).
pub fn is_ours(store: &Store, manual_id: &str) -> bool {
    store.picks.values().any(|p| p.manual_id == manual_id)
        || store.by_net.values().any(|p| p.manual_id == manual_id)
}

/// What [`Store::last_net`] becomes once `id` is dealt with: an unreadable part of the same
/// card keeps what was known.
pub fn seen_net(store: &Store, id: &NetId) -> String {
    let mut n = id.clone();
    let last = NetId::parse(&store.last_net);
    if last.iccid == n.iccid {
        if n.hplmn.is_empty() {
            n.hplmn = last.hplmn;
        }
        if n.mcc.is_empty() {
            n.mcc = last.mcc;
        }
    }
    n.text()
}

#[derive(Clone, Copy, PartialEq)]
enum Change {
    Same,
    /// only something to note down, nothing to switch
    Learn,
    Moved,
}

/// What changed since the last card and network dealt with (an unreadable part is no change).
fn change(store: &Store, id: &NetId) -> Change {
    if id.iccid.is_empty() {
        return Change::Same;
    }
    if id.iccid != store.last_iccid {
        return Change::Moved;
    }
    let last = NetId::parse(&store.last_net);
    let same_card = last.iccid == id.iccid;
    let parts = [(&id.hplmn, &last.hplmn), (&id.mcc, &last.mcc)];
    let known = |now: &str, was: &str| !now.is_empty() && !was.is_empty();
    let moved = (known(&id.hplmn, &last.hplmn) && !same_home_network(&id.hplmn, &last.hplmn))
        || (known(&id.mcc, &last.mcc) && id.mcc != last.mcc);
    if same_card && moved {
        return Change::Moved;
    }
    if parts
        .iter()
        .any(|(now, was)| !now.is_empty() && (!same_card || was.is_empty()))
    {
        return Change::Learn;
    }
    Change::Same
}

/// A change of card or network is waiting for [`look`] to deal with it.
pub fn pending(store: &Store, id: &NetId) -> bool {
    change(store, id) == Change::Moved
}

/// [`decide`] for a card on a network: also acts when the home network (IMSI) or the visited
/// country changes on the same card, and picks by [`lookup`]. Two reads in a row, as there.
/// When `card` is set, commit it to `last_iccid` and [`seen_net`] to `last_net`.
pub fn look(
    store: &Store,
    w: &mut Watch,
    id: &NetId,
    busy: bool,
    apn: impl FnOnce() -> Option<(bool, Option<String>)>,
) -> Decision {
    let change = if busy {
        Change::Same
    } else {
        change(store, id)
    };
    if change == Change::Same {
        *w = Watch::default();
        return NOTHING;
    }
    let seen = id.text();
    if w.pending == seen {
        w.seen = w.seen.saturating_add(1);
    } else {
        *w = Watch {
            pending: seen,
            seen: 1,
            fails: 0,
        };
    }
    if w.seen < 2 {
        return NOTHING;
    }
    let card = Some(id.iccid.clone());
    if change == Change::Learn || store.last_iccid.is_empty() {
        return Decision {
            action: Action::None,
            card,
        };
    }
    let Some((manual_mode, selected)) = apn() else {
        return NOTHING;
    };
    let on_our_copy = manual_mode && selected.as_deref().is_some_and(|s| is_ours(store, s));
    let action = match lookup(store, id) {
        Some((p, _)) if manual_mode && selected.as_deref() == Some(p.manual_id.as_str()) => {
            Action::None
        }
        Some((p, _)) if !manual_mode || on_our_copy => Action::Use(p.manual_id),
        Some(_) => Action::None, // on the owner's own manual APN: leave it
        None if on_our_copy => Action::Auto,
        None => Action::None,
    };
    Decision { action, card }
}

/// ICCID as the card has it: the ZTE stack appends a BCD pad nibble ("…F").
pub fn norm_iccid(s: &str) -> String {
    s.trim().trim_end_matches(['F', 'f']).to_string()
}

/// Last four digits, for logs and the UIs (full ICCIDs stay in the store).
pub fn tail4(iccid: &str) -> &str {
    &iccid[iccid.len().saturating_sub(4)..]
}

/// IoT / M2M APNs: they bring up a bearer but not the normal internet.
pub fn is_iot(apn: &str) -> bool {
    let a = apn.to_ascii_lowercase();
    a.contains("iot") || a.starts_with("m2m")
}

#[derive(Debug, PartialEq, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Action {
    None,
    /// Go to automatic APN.
    Auto,
    /// Dial this manual profile.
    Use(String),
}

/// Two reads in a row of the same new ICCID before acting: the stack reads
/// empty, then the old card, for a moment around an eSIM switch.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Watch {
    pub pending: String,
    pub seen: u8,
    /// Failed switches for `pending`.
    pub fails: u8,
}

impl Watch {
    /// Looking at a new card, or retrying: look again soon.
    pub fn eager(&self) -> bool {
        self.seen > 0
    }
}

/// What to do now. `card` is set once a new card is confirmed: commit it to
/// `last_iccid` when `action` is None or after the action worked.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Decision {
    pub action: Action,
    pub card: Option<String>,
}

pub const NOTHING: Decision = Decision {
    action: Action::None,
    card: None,
};

/// One look. `iccid` normalised ("" = unreadable); `busy` = an APN switch, a
/// network search/register or an eSIM job running. `apn` reads (manual mode,
/// selected manual id) — called only for a confirmed change, `None` = could
/// not read (try again next time).
pub fn decide(
    store: &Store,
    w: &mut Watch,
    iccid: &str,
    busy: bool,
    apn: impl FnOnce() -> Option<(bool, Option<String>)>,
) -> Decision {
    if busy || iccid.is_empty() || iccid == store.last_iccid {
        *w = Watch::default();
        return NOTHING;
    }
    if w.pending == iccid {
        w.seen = w.seen.saturating_add(1);
    } else {
        *w = Watch {
            pending: iccid.to_string(),
            seen: 1,
            fails: 0,
        };
    }
    if w.seen < 2 {
        return NOTHING;
    }
    let card = Some(iccid.to_string());
    if store.last_iccid.is_empty() {
        // Nothing to compare with (first run): just learn the card.
        return Decision {
            action: Action::None,
            card,
        };
    }
    let Some((manual_mode, selected)) = apn() else {
        return NOTHING;
    };
    let ours = |id: &str| store.picks.values().any(|p| p.manual_id == id);
    let on_our_copy = manual_mode && selected.as_deref().is_some_and(ours);
    let action = match store.picks.get(iccid) {
        Some(p) if manual_mode && selected.as_deref() == Some(p.manual_id.as_str()) => Action::None,
        Some(p) if !manual_mode || on_our_copy => Action::Use(p.manual_id.clone()),
        Some(_) => Action::None, // on the owner's own manual APN: leave it
        None if on_our_copy => Action::Auto,
        None => Action::None,
    };
    Decision { action, card }
}

/// What the host's APN read gave on a look: not asked, could not read, or the state.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ApnRead {
    NotAsked,
    Unread,
    Read {
        manual: bool,
        selected: Option<String>,
    },
}

/// Replay one recorded look: the same `decide` with the recorded inputs. Returns the decision,
/// the watch after, and whether this copy asked for the APN state (the record says whether the
/// recorder did; asking when it did not, or the reverse, is a difference on its own).
pub fn replay(
    store: &Store,
    before: &Watch,
    iccid: &str,
    busy: bool,
    apn: &ApnRead,
) -> (Decision, Watch, bool) {
    let mut w = before.clone();
    let mut asked = false;
    let d = decide(store, &mut w, iccid, busy, || {
        asked = true;
        match apn {
            ApnRead::Read { manual, selected } => Some((*manual, selected.clone())),
            _ => None,
        }
    });
    (d, w, asked)
}

#[cfg(test)]
mod tests;
