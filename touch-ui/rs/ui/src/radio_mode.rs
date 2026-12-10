//! 射频模式 (core `wifi.radio_mode`): the ten modes and their names, what may be asked for, the
//! words of the confirm, and how a switch is followed to its end. Pure; the sheets are
//! ui/radio.rs. The ids and the two MLO modes that cannot be picked are the core's
//! (`luyaz_wifi::modes`), the names the web page's.
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use crate::lang::tr;

/// The core's action and the transaction item it runs under.
pub const ACTION: &str = "wifi.radio_mode";
pub const ITEM: &str = "wifi.radio";

/// A switch takes 20–30 s; one that fails and goes back, a few minutes.
pub const FOLLOW_MS: u32 = 300_000;
/// The transaction has ended but the mode read back is not the target yet: wait this long for the
/// next snapshot before calling it reverted.
pub const READBACK_GRACE_MS: u32 = 3_000;

/// The ten modes, in the owner's order.
pub const IDS: [&str; 10] = ["2g_5g", "2g_5g_mlo", "2g_5g_split", "2g_6g", "2g_6g_mlo", "2g_6g_split", "5g_6g", "5g", "6g", "2g"];

pub fn name(id: &str) -> &'static str {
    match id {
        "2g_5g" => tr("2.4G+5G 多频合一（推荐）"),
        "2g_5g_mlo" => tr("2.4G+5G Wi-Fi 7 MLO（同名称）"),
        "2g_5g_split" => tr("2.4G+5G 分频独立名称"),
        "2g_6g" => tr("2.4G+6G 多频合一"),
        "2g_6g_mlo" => tr("2.4G+6G Wi-Fi 7 MLO（同名称）"),
        "2g_6g_split" => tr("2.4G+6G 分频独立名称"),
        "5g_6g" => tr("5G+6G 高频并发"),
        "5g" => tr("5 GHz 单频"),
        "6g" => tr("6 GHz 320M 单频"),
        "2g" => tr("2.4 GHz 单频"),
        "" => "—",
        _ => tr("自定义"),
    }
}

/// The two MLO modes are not verified yet: the one try (2.4+5 GHz, 2026-12-09) did not bring the
/// second link up, and 2.4+6 GHz was never tried. Not an unsupported chip: research ext-1209-ap-mlo.
pub fn supported(id: &str) -> bool {
    !id.ends_with("_mlo")
}

pub fn index_of(id: &str) -> Option<usize> {
    IDS.iter().position(|m| *m == id)
}

fn uses_6g(id: &str) -> bool {
    id.contains("6g")
}

fn has_2g(id: &str) -> bool {
    id.starts_with("2g")
}

/// Why a tap on `target` is not sent, or `Go`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    Go,
    /// the core does not report a mode (older than 1.129.0), or the id is not one of the ten
    Unknown,
    /// an MLO mode: not verified on this device yet
    Unverified,
    /// already in it
    Same,
    /// the Wi-Fi master switch is off
    WifiOff,
    /// our own switch is running
    Switching,
    /// another transaction is running
    Busy,
}

/// `cur`: the mode the core reports ("" none); `wifi_on`: Wi-Fi is on; `active`: the item of the
/// transaction the core is running now, if any.
pub fn gate(cur: &str, wifi_on: bool, active: Option<&str>, target: &str) -> Gate {
    if index_of(target).is_none() || cur.is_empty() {
        Gate::Unknown
    } else if !supported(target) {
        Gate::Unverified
    } else if target == cur {
        Gate::Same
    } else if active == Some(ITEM) {
        Gate::Switching
    } else if active.is_some() {
        Gate::Busy
    } else if !wifi_on {
        Gate::WifiOff
    } else {
        Gate::Go
    }
}

/// The line a refused tap shows.
pub fn gate_say(g: Gate) -> &'static str {
    match g {
        Gate::Go => "",
        Gate::Unknown => tr("读不到现在的射频模式，等一下再试"),
        Gate::Unverified => tr("MLO 在本机还没验证过，暂时不能选"),
        Gate::Same => tr("现在就是这个模式"),
        Gate::WifiOff => tr("先打开 Wi-Fi，再换射频模式"),
        Gate::Switching => tr("正在切换，等它做完"),
        Gate::Busy => tr("正在改别的设置，等它做完"),
    }
}

/// The confirm's lines for switching to `id`: what happens, then what to know about this mode.
pub fn confirm_lines(id: &str) -> Vec<&'static str> {
    let mut v = vec![tr("Wi-Fi 会重启，连着的设备断开约 20–60 秒；起不来时设备会自己改回。")];
    if uses_6g(id) {
        v.push(tr("6G 只用 WPA3，不支持 6G 的设备看不到它。"));
    }
    if !has_2g(id) {
        v.push(tr("只支持其他频段的设备会连不上。"));
    }
    v
}

/// Where a switch stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Pending,
    /// the mode read back is the target and the transaction is over
    Done,
    /// the core put the old mode back (its transaction ended without the target)
    Reverted,
    /// the transaction ended on neither the target nor the old mode (something else changed Wi-Fi)
    Other,
    /// the core turned the write down before it started a transaction
    Refused,
    /// nothing conclusive in FOLLOW_MS
    TimedOut,
}

/// One switch this screen asked for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Follow {
    pub want: String,
    /// the mode it was in when asked
    from: String,
    pub sent: u32,
    seen: bool,
    ended: u32,
}

impl Follow {
    pub fn new(want: &str, from: &str, sent: u32) -> Follow {
        Follow { want: want.into(), from: from.into(), sent, seen: false, ended: 0 }
    }

    /// One look at a fresh snapshot. `cur`: the mode read back; `running`: the core has a
    /// transaction for `wifi.radio` now; `refused`: it turned our write down.
    pub fn step(&mut self, now: u32, cur: &str, running: bool, refused: bool) -> Verdict {
        if refused && !running && !self.seen {
            return Verdict::Refused;
        }
        if running {
            self.seen = true;
            self.ended = 0;
        } else if self.seen && self.ended == 0 {
            self.ended = now.max(1);
        }
        if !running && cur == self.want {
            return Verdict::Done;
        }
        if self.seen && !running && now.wrapping_sub(self.ended) >= READBACK_GRACE_MS {
            return if cur == self.from { Verdict::Reverted } else { Verdict::Other };
        }
        if now.wrapping_sub(self.sent) >= FOLLOW_MS {
            return Verdict::TimedOut;
        }
        Verdict::Pending
    }
}

/// A result stays on the row this long (a failure longer: it is the one to read).
pub const DONE_SHOWN_MS: u32 = 8_000;
pub const FAIL_SHOWN_MS: u32 = 20_000;

/// The clock of a result on the row: `at` 0 = not started. It starts when the panel is lit (a
/// rollback takes minutes, the screen sleeps sooner, so a failure must still be there on waking).
/// Returns the new `at`, None once it has been shown long enough.
pub fn result_clock(v: Verdict, at: u32, now: u32, lit: bool) -> Option<u32> {
    if at == 0 {
        return Some(if lit { now.max(1) } else { 0 });
    }
    let shown = if v == Verdict::Done { DONE_SHOWN_MS } else { FAIL_SHOWN_MS };
    (now.wrapping_sub(at) < shown).then_some(at)
}

/// The words for the row value and the page's line once a switch is over.
pub fn verdict_say(v: Verdict) -> &'static str {
    match v {
        Verdict::Pending => tr("正在切换…"),
        Verdict::Done => tr("已切换"),
        Verdict::Reverted => tr("没切成，已改回"),
        Verdict::Other => tr("没切成，模式被别处改了"),
        Verdict::Refused => tr("没切成，核心没有接受"),
        Verdict::TimedOut => tr("没等到结果，看「改动记录」"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_modes_in_the_owners_order_with_names() {
        assert_eq!(IDS.len(), 10);
        assert_eq!(name("2g_5g"), "2.4G+5G 多频合一（推荐）");
        assert_eq!(name("2g_5g_mlo"), "2.4G+5G Wi-Fi 7 MLO（同名称）");
        assert_eq!(name("2g_5g_split"), "2.4G+5G 分频独立名称");
        assert_eq!(name("2g_6g"), "2.4G+6G 多频合一");
        assert_eq!(name("2g_6g_mlo"), "2.4G+6G Wi-Fi 7 MLO（同名称）");
        assert_eq!(name("2g_6g_split"), "2.4G+6G 分频独立名称");
        assert_eq!(name("5g_6g"), "5G+6G 高频并发");
        assert_eq!(name("5g"), "5 GHz 单频");
        assert_eq!(name("6g"), "6 GHz 320M 单频");
        assert_eq!(name("2g"), "2.4 GHz 单频");
        assert_eq!(name("custom"), "自定义");
        assert_eq!(name(""), "—");
        let mut seen = IDS.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 10);
    }

    #[test]
    fn only_the_mlo_modes_are_unverified() {
        let off: Vec<_> = IDS.iter().filter(|m| !supported(m)).collect();
        assert_eq!(off, [&"2g_5g_mlo", &"2g_6g_mlo"]);
    }

    #[test]
    fn an_mlo_mode_is_never_sent() {
        for m in ["2g_5g_mlo", "2g_6g_mlo"] {
            assert_eq!(gate("2g_6g", true, None, m), Gate::Unverified);
        }
    }

    #[test]
    fn the_current_mode_is_not_sent() {
        assert_eq!(gate("2g_6g", true, None, "2g_6g"), Gate::Same);
        assert_eq!(gate_say(Gate::Same), "现在就是这个模式");
        // even with Wi-Fi off: it is what it is
        assert_eq!(gate("2g_6g", false, None, "2g_6g"), Gate::Same);
    }

    #[test]
    fn wifi_off_is_not_sent() {
        assert_eq!(gate("2g_6g", false, None, "2g_5g"), Gate::WifiOff);
        assert_eq!(gate_say(Gate::WifiOff), "先打开 Wi-Fi，再换射频模式");
    }

    #[test]
    fn a_running_transaction_is_busy() {
        assert_eq!(gate("2g_6g", true, Some(ITEM), "2g_5g"), Gate::Switching);
        assert_eq!(gate("2g_6g", true, Some("wifi.main"), "2g_5g"), Gate::Busy);
        assert_eq!(gate("2g_6g", true, None, "2g_5g"), Gate::Go);
    }

    #[test]
    fn a_core_without_the_mode_or_an_unknown_id_is_not_sent() {
        assert_eq!(gate("", true, None, "2g_5g"), Gate::Unknown);
        assert_eq!(gate("2g_6g", true, None, "nope"), Gate::Unknown);
        // an unlisted current mode (custom) can still be switched away from
        assert_eq!(gate("custom", true, None, "2g_5g"), Gate::Go);
    }

    #[test]
    fn the_confirm_says_what_each_mode_costs() {
        let base = tr("Wi-Fi 会重启，连着的设备断开约 20–60 秒；起不来时设备会自己改回。");
        assert_eq!(confirm_lines("2g_5g"), [base]);
        assert_eq!(confirm_lines("2g_6g").len(), 2);
        assert!(confirm_lines("2g_6g")[1].starts_with("6G 只用 WPA3"));
        // 5+6 and 6 only: 6 GHz, and no 2.4 GHz
        assert_eq!(confirm_lines("5g_6g").len(), 3);
        assert_eq!(confirm_lines("6g").len(), 3);
        // 5 only: no 6 GHz line, but single-band
        assert_eq!(confirm_lines("5g"), [base, "只支持其他频段的设备会连不上。"]);
        assert_eq!(confirm_lines("2g"), [base]);
    }

    #[test]
    fn done_when_the_readback_is_the_target_and_the_transaction_is_over() {
        let mut f = Follow::new("2g_5g", "2g_6g", 1000);
        assert_eq!(f.step(1500, "2g_6g", false, false), Verdict::Pending);
        assert_eq!(f.step(2500, "2g_6g", true, false), Verdict::Pending);
        // the target read back while the transaction still verifies: not yet
        assert_eq!(f.step(20_000, "2g_5g", true, false), Verdict::Pending);
        assert_eq!(f.step(25_000, "2g_5g", false, false), Verdict::Done);
    }

    #[test]
    fn done_even_if_the_transaction_was_missed_between_two_polls() {
        let mut f = Follow::new("5g", "2g_6g", 0);
        assert_eq!(f.step(30_000, "5g", false, false), Verdict::Done);
    }

    #[test]
    fn reverted_when_the_transaction_ends_without_the_target() {
        let mut f = Follow::new("6g", "2g_6g", 0);
        assert_eq!(f.step(1000, "2g_6g", true, false), Verdict::Pending);
        assert_eq!(f.step(100_000, "2g_6g", false, false), Verdict::Pending, "grace for the readback");
        assert_eq!(f.step(100_000 + READBACK_GRACE_MS, "2g_6g", false, false), Verdict::Reverted);
        // the readback catching up inside the grace is a success
        let mut f = Follow::new("6g", "2g_6g", 0);
        f.step(1000, "2g_6g", true, false);
        assert_eq!(f.step(50_000, "2g_6g", false, false), Verdict::Pending);
        assert_eq!(f.step(51_000, "6g", false, false), Verdict::Done);
    }

    #[test]
    fn another_mode_at_the_end_is_not_called_reverted() {
        let mut f = Follow::new("2g_6g", "2g_5g", 0);
        f.step(1000, "2g_5g", true, false);
        f.step(60_000, "2g_6g_split", false, false);
        assert_eq!(f.step(60_000 + READBACK_GRACE_MS, "2g_6g_split", false, false), Verdict::Other);
        assert_eq!(verdict_say(Verdict::Other), "没切成，模式被别处改了");
    }

    #[test]
    fn a_result_waits_for_the_panel_before_its_clock_starts() {
        // ended while dark, minutes pass: still there on waking
        assert_eq!(result_clock(Verdict::Reverted, 0, 1_000_000, false), Some(0));
        // lit: the clock starts, the result stays its time, then goes
        assert_eq!(result_clock(Verdict::Reverted, 0, 2_000_000, true), Some(2_000_000));
        assert_eq!(result_clock(Verdict::Reverted, 2_000_000, 2_000_000 + FAIL_SHOWN_MS - 1, true), Some(2_000_000));
        assert_eq!(result_clock(Verdict::Reverted, 2_000_000, 2_000_000 + FAIL_SHOWN_MS, true), None);
        assert_eq!(result_clock(Verdict::Done, 5, 5 + DONE_SHOWN_MS, true), None);
        assert_eq!(result_clock(Verdict::Done, 5, 5 + DONE_SHOWN_MS - 1, true), Some(5));
    }

    #[test]
    fn a_refusal_before_any_transaction_is_final() {
        let mut f = Follow::new("2g_5g", "2g_6g", 0);
        assert_eq!(f.step(500, "2g_6g", false, true), Verdict::Refused);
        // a transaction that has been seen is judged by its end, not by an old notice
        let mut f = Follow::new("2g_5g", "2g_6g", 0);
        f.step(500, "2g_6g", true, false);
        assert_eq!(f.step(600, "2g_6g", true, true), Verdict::Pending);
    }

    #[test]
    fn timed_out_after_five_minutes_with_nothing_conclusive() {
        let mut f = Follow::new("2g_5g", "2g_6g", 10);
        assert_eq!(f.step(10 + FOLLOW_MS - 1, "2g_6g", false, false), Verdict::Pending);
        assert_eq!(f.step(10 + FOLLOW_MS, "2g_6g", false, false), Verdict::TimedOut);
        // still running at five minutes: also a timeout, the screen stops waiting
        let mut f = Follow::new("2g_5g", "2g_6g", 10);
        assert_eq!(f.step(10 + FOLLOW_MS, "2g_6g", true, false), Verdict::TimedOut);
    }

    #[test]
    fn the_tick_counter_wrapping_does_not_end_a_switch_early() {
        let mut f = Follow::new("2g_5g", "2g_6g", u32::MAX - 1000);
        assert_eq!(f.step(500, "2g_6g", false, false), Verdict::Pending);
    }
}
