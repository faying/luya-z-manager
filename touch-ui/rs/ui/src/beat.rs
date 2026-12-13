//! The main loop's heartbeat (1209X-G3): `/tmp/luyaz/ui.beat` holds `<pid> <CLOCK_MONOTONIC ms>`,
//! rewritten in place (one fixed-width `pwrite`, never a new file) at most once a second. The loop
//! wakes at least every second lit and every [`crate::ui::DARK_REFRESH_MS`] dark, so no extra
//! wakeup is spent on it. The sentinel and doctor read it to tell a UI that runs but no longer
//! loops from one that is fine; the clock is the same system-wide, and stops with it in suspend.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;

pub const PATH: &str = "/tmp/luyaz/ui.beat";
/// Written no more often than this.
const EVERY_MS: i64 = 1000;
/// A failed open is tried again this much later (the sentinel makes `/tmp/luyaz`).
const REOPEN_MS: i64 = 60_000;

/// One line, always the same length, so a rewrite in place never leaves a tail behind.
pub fn line(pid: u32, ms: i64) -> String {
    format!("{pid:>10} {ms:>19}\n")
}

pub struct Beat {
    path: String,
    file: Option<File>,
    pid: u32,
    /// when it was last written, or when the open last failed
    at: Option<i64>,
}

impl Beat {
    /// `LUYAZ_UI_BEAT` overrides the path (tests, a side-by-side run); empty turns it off.
    pub fn new() -> Self {
        let path = std::env::var("LUYAZ_UI_BEAT").unwrap_or_else(|_| PATH.to_owned());
        Beat::at(&path)
    }

    pub fn at(path: &str) -> Self {
        Beat { path: path.to_owned(), file: None, pid: std::process::id(), at: None }
    }

    /// Called every pass of the main loop with the monotonic clock in ms.
    pub fn tick(&mut self, now_ms: i64) {
        if self.path.is_empty() {
            return;
        }
        let due = if self.file.is_some() { EVERY_MS } else { REOPEN_MS };
        if self.at.is_some_and(|t| now_ms - t < due) {
            return;
        }
        self.at = Some(now_ms);
        if self.file.is_none() {
            self.file = OpenOptions::new().write(true).create(true).truncate(false).open(&self.path).ok();
        }
        let ok = self.file.as_ref().is_some_and(|f| f.write_at(line(self.pid, now_ms).as_bytes(), 0).is_ok());
        if !ok {
            // /tmp full, or the file went away: open again later
            self.file = None;
        }
    }
}

impl Default for Beat {
    fn default() -> Self {
        Beat::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_is_fixed_width_and_written_at_most_once_a_second() {
        assert_eq!(line(7, 5).len(), line(4_000_000, i64::MAX).len());
        let dir = std::env::temp_dir().join(format!("ui-beat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ui.beat");
        let mut b = Beat::at(p.to_str().unwrap());
        b.tick(123_456_789);
        let read = || std::fs::read_to_string(&p).unwrap();
        let first = read();
        assert_eq!(first, line(std::process::id(), 123_456_789));
        b.tick(123_457_000);
        assert_eq!(read(), first, "not yet a second");
        b.tick(123_457_789);
        let v: Vec<i64> = read().split_whitespace().map(|w| w.parse().unwrap()).collect();
        assert_eq!(v, [i64::from(std::process::id()), 123_457_789]);
        // a smaller number in place leaves no tail of the bigger one
        let mut c = Beat::at(p.to_str().unwrap());
        c.tick(5);
        assert_eq!(read(), line(std::process::id(), 5));
        // no directory: nothing, no panic; tried again only after a while
        let mut d = Beat::at(dir.join("none/ui.beat").to_str().unwrap());
        d.tick(0);
        d.tick(30_000);
        assert!(d.file.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
