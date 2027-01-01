//! The vendor's "reload finished" signal. `/lib/wifi/zteqcawifi.sh` appends `0 <uptime>` to
//! [`SIGNAL_FILE`] when a reconfiguration starts and `1 <uptime> <power_state> <status>` when it
//! ends (B31). It only says "worth looking now": success, failure and the deadline are still
//! decided by looking at hostapd (and `power_on_failed_since`). The status word is only logged:
//! its values have not all been seen, and the line may belong to another run. A missing file, a shape we do not know
//! or a line stuck at `0` leaves the caller polling as before.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub(crate) const SIGNAL_FILE: &str = "/tmp/zteqcawifi_test.txt";
pub(crate) const UPTIME_FILE: &str = "/proc/uptime";
/// How much older than our mark an end line may be and still count.
const SLACK: f64 = 1.0;
/// How often the file is looked at between two hostapd checks.
const TICK: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum End {
    Done { secs: f64 },
    Failed { secs: f64, status: String },
}

/// The end of a reload started at or after `mark`, if the last line of `text` is one. Only the
/// last line: the script appends, so a later `0` means another run is still going.
fn classify(text: &str, mark: f64) -> Option<End> {
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?;
    let f: Vec<&str> = line.split_whitespace().collect();
    // `1 <uptime> <power_state> <status>`; any other shape is not a verdict.
    let ["1", t, _, status] = f.as_slice() else {
        return None;
    };
    let t: f64 = t.parse().ok().filter(|t: &f64| t.is_finite())?;
    if t < mark - SLACK {
        return None;
    }
    let secs = ((t - mark).max(0.0) * 10.0).round() / 10.0;
    Some(if *status == "success" {
        End::Done { secs }
    } else {
        End::Failed { secs, status: (*status).to_string() }
    })
}

pub(crate) struct ReloadSignal {
    path: PathBuf,
    /// Uptime just before the reload was asked for; `None` (unreadable) accepts nothing.
    mark: Option<f64>,
    end: Option<End>,
}

impl ReloadSignal {
    /// Call right before the write that triggers the reload.
    pub(crate) fn arm(path: impl Into<PathBuf>, uptime: impl Into<PathBuf>) -> Self {
        let mark = std::fs::read_to_string(uptime.into())
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse().ok());
        ReloadSignal { path: path.into(), mark, end: None }
    }

    /// Read the file; `true` only on the call that first sees the end of the reload.
    fn arrived(&mut self) -> bool {
        if self.end.is_some() {
            return false;
        }
        let Some(mark) = self.mark else { return false };
        let Ok(text) = std::fs::read_to_string(&self.path) else { return false };
        self.end = classify(&text, mark);
        self.end.is_some()
    }

    /// `{"signal": "done"|"failed"|"none", "secs"?, "status"?}`, for the result and the log.
    pub(crate) fn report(&self) -> Value {
        match &self.end {
            Some(End::Done { secs }) => json!({"signal": "done", "secs": secs}),
            Some(End::Failed { secs, status }) => json!({"signal": "failed", "secs": secs, "status": status}),
            None => json!({"signal": "none"}),
        }
    }
}

/// Poll `done` every `every` until `deadline`, and once more as soon as the signal arrives.
/// `abort` is asked after a `done` that said no. `(done, aborted)`.
pub(crate) fn wait(
    signal: &mut ReloadSignal,
    deadline: Duration,
    every: Duration,
    mut done: impl FnMut() -> bool,
    mut abort: impl FnMut() -> bool,
) -> (bool, bool) {
    let start = Instant::now();
    loop {
        if done() {
            return (true, false);
        }
        if abort() {
            return (false, true);
        }
        if start.elapsed() >= deadline {
            return (false, false);
        }
        let next = Instant::now() + every;
        loop {
            if signal.arrived() {
                break;
            }
            let left = next.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(TICK));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("luyaz-reload-signal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A signal armed at uptime 1000.50 over `text` (`None`: no file).
    fn armed(name: &str, text: Option<&str>) -> ReloadSignal {
        let d = dir(name);
        std::fs::write(d.join("uptime"), "1000.50 4000.00\n").unwrap();
        if let Some(t) = text {
            std::fs::write(d.join("signal"), t).unwrap();
        }
        ReloadSignal::arm(d.join("signal"), d.join("uptime"))
    }

    #[test]
    fn a_fresh_end_line_is_done() {
        let mut s = armed("done", Some("1 900.00 power_on success\n0 1000.60\n1 1008.74 power_on success\n"));
        assert!(s.arrived());
        assert!(!s.arrived(), "reported once");
        assert_eq!(s.report(), json!({"signal": "done", "secs": 8.2}));
    }

    #[test]
    fn a_status_other_than_success_is_reported_as_failed() {
        let mut s = armed("failed", Some("0 1000.60\n1 1060.50 power_on failed\n"));
        assert!(s.arrived());
        assert_eq!(s.report(), json!({"signal": "failed", "secs": 60.0, "status": "failed"}));
    }

    #[test]
    fn an_end_line_from_before_the_mark_is_ignored() {
        assert_eq!(classify("1 999.00 power_on failed\n", 1000.5), None);
        // Inside the slack (a script that rounds down).
        assert_eq!(classify("1 1000 power_on success\n", 1000.5), Some(End::Done { secs: 0.0 }));
    }

    #[test]
    fn still_running_missing_or_unknown_means_no_signal() {
        for (i, text) in [
            None,
            Some(""),
            Some("0 1000.60\n"),
            // an earlier run's end, then a new start
            Some("1 1001.00 power_on success\n0 1002.00\n"),
            Some("1 1002.00\n"),
            Some("1 1002.00 power_on\n"),
            Some("1 1002.00 power_on success extra\n"),
            Some("1 NaN power_on success\n"),
            Some("1 soon power_on success\n"),
            Some("garbage\n"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut s = armed(&format!("none{i}"), text);
            assert!(!s.arrived(), "{text:?}");
            assert_eq!(s.report(), json!({"signal": "none"}));
        }
    }

    #[test]
    fn an_unreadable_uptime_accepts_nothing() {
        let d = dir("nouptime");
        std::fs::write(d.join("signal"), "1 5000.00 power_on success\n").unwrap();
        assert!(!ReloadSignal::arm(d.join("signal"), d.join("uptime")).arrived());
    }

    #[test]
    fn the_signal_brings_the_next_check_forward() {
        let mut s = armed("forward", Some("1 1008.00 power_on success\n"));
        let started = Instant::now();
        let mut looks = 0;
        let long = Duration::from_secs(30);
        let got = wait(&mut s, long, long, || { looks += 1; looks == 2 }, || false);
        assert_eq!(got, (true, false));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_reported_failure_does_not_end_the_wait() {
        let mut s = armed("notabort", Some("1 1008.00 power_on failed\n"));
        let mut looks = 0;
        let long = Duration::from_secs(30);
        let got = wait(&mut s, long, Duration::from_millis(100), || { looks += 1; looks == 3 }, || false);
        assert_eq!((got, looks), ((true, false), 3));
    }

    #[test]
    fn without_a_signal_the_deadline_still_ends_it() {
        let mut s = armed("deadline", None);
        let got = wait(&mut s, Duration::from_millis(300), Duration::from_millis(100), || false, || false);
        assert_eq!(got, (false, false));
    }
}
