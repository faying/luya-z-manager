//! ui.conf: speed_bits, autooff, bright,
//! appearance*, lang, usb_attach, ring_lock, lock_code. Saving writes only the keys the owner has a say in (1213-J2): those
//! already in the file, those changed since it was read, and any not at the default. A key never set
//! stays out, so a later release's new default reaches it; a key once written is never dropped, so
//! an upgrade never changes what the owner chose (even when they chose today's default).
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use crate::clock;
use crate::lang;
use crate::logic::{self, Appear, UsbPref};

/// The file's keys, in the order they are written.
const KEYS: [&str; 10] = [
    "speed_bits",
    "autooff",
    "bright",
    "appearance",
    "appearance_dark_from",
    "appearance_dark_to",
    "lang",
    "usb_attach",
    "ring_lock",
    "lock_code",
];

/// With the program.
pub const CONF_FILE: &str = "/data/luyaz/ui/ui.conf";

#[derive(Clone, Debug, PartialEq)]
pub struct Conf {
    pub speed_bits: bool,
    pub autooff_ms: i32,
    pub bright: i32,
    pub appear: Appear,
    pub dark_from: String,
    pub dark_to: String,
    pub lang_en: bool,
    pub usb: UsbPref,
    /// a screen back from dark shows the ring lock first (ringlock.rs)
    pub ring_lock: bool,
    /// the lock shows a verification code that just arrived (no switch on the screen)
    pub lock_code: bool,
    /// where save() writes; None = nowhere (the offscreen harness)
    pub path: Option<String>,
    /// which keys the file keeps (bookkeeping, not a setting: equal for any two)
    pub track: Track,
}

/// Bit `i` of `kept` = key `i` of [`Conf::lines`] stays in the file; `seen` = the lines as last
/// read or written (None = the defaults'), to spot what the owner changed since.
#[derive(Clone, Debug, Default)]
pub struct Track {
    kept: u16,
    seen: Option<Vec<String>>,
}

impl PartialEq for Track {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Default for Conf {
    fn default() -> Self {
        Conf {
            speed_bits: true,
            autooff_ms: 60000,
            bright: 232,
            appear: Appear::Light,
            dark_from: "19:00".into(),
            dark_to: "07:00".into(),
            lang_en: false,
            usb: UsbPref::Ask,
            ring_lock: true,
            lock_code: true,
            path: None,
            track: Track::default(),
        }
    }
}

/// sscanf "%d": optional blanks and sign, digits; the rest of the line is ignored.
fn int_prefix(s: &str) -> Option<i32> {
    let s = s.trim_start();
    let (sign, digits) = match s.as_bytes().first() {
        Some(b'-') => (-1, &s[1..]),
        Some(b'+') => (1, &s[1..]),
        _ => (1, s),
    };
    let n: String = digits.chars().take_while(|c| c.is_ascii_digit()).collect();
    n.parse::<i64>().ok().map(|v| (sign * v) as i32)
}

/// sscanf "%Ns": the first word, at most n bytes.
fn word(s: &str, n: usize) -> Option<&str> {
    let w = s.split_ascii_whitespace().next()?;
    let mut e = w.len().min(n);
    while !w.is_char_boundary(e) {
        e -= 1;
    }
    Some(&w[..e])
}

impl Conf {
    /// Read the file's text over the defaults; unknown lines are ignored, odd values reported.
    pub fn parse(text: &str) -> Conf {
        let mut c = Conf::default();
        for line in text.split_inclusive('\n') {
            // fgets with a 64-byte buffer: longer lines are read in pieces
            if let Some(i) = KEYS.iter().position(|k| line.strip_prefix(k).is_some_and(|r| r.starts_with('='))) {
                c.track.kept |= 1 << i;
            }
            if let Some(v) = line.strip_prefix("speed_bits=").and_then(int_prefix) {
                c.speed_bits = v != 0;
            } else if let Some(v) = line.strip_prefix("autooff=").and_then(int_prefix) {
                c.autooff_ms = v;
            } else if let Some(v) = line.strip_prefix("bright=").and_then(int_prefix) {
                c.bright = v;
            } else if let Some(v) = line.strip_prefix("appearance=").and_then(|s| word(s, 15)) {
                let (a, ok) = logic::appear_parse(Some(v));
                if !ok {
                    eprintln!("ui: ui.conf appearance={v} not understood, using light");
                }
                c.appear = a;
            } else if let Some(v) = line.strip_prefix("appearance_dark_from=").and_then(|s| word(s, 7)) {
                c.dark_from = v.into();
            } else if let Some(v) = line.strip_prefix("appearance_dark_to=").and_then(|s| word(s, 7)) {
                c.dark_to = v.into();
            } else if let Some(v) = line.strip_prefix("lang=") {
                c.lang_en = lang::parse(v);
            } else if let Some(v) = line.strip_prefix("ring_lock=").and_then(int_prefix) {
                c.ring_lock = v != 0;
            } else if let Some(v) = line.strip_prefix("lock_code=").and_then(int_prefix) {
                c.lock_code = v != 0;
            } else if let Some(v) = line.strip_prefix("usb_attach=") {
                match logic::usb_pref_parse(v) {
                    Some(p) => c.usb = p,
                    None => eprintln!("ui: ui.conf {} not understood, asking", line.trim_end()),
                }
            }
        }
        c.track.seen = Some(c.lines());
        c
    }

    /// The file, or the defaults when it cannot be read.
    pub fn load(path: &str) -> Conf {
        let mut c = std::fs::read_to_string(path).map(|s| Conf::parse(&s)).unwrap_or_default();
        c.path = Some(path.into());
        c
    }

    /// Every key's line, in [`KEYS`] order.
    fn lines(&self) -> Vec<String> {
        let v = [
            (self.speed_bits as i32).to_string(),
            self.autooff_ms.to_string(),
            self.bright.to_string(),
            logic::appear_name(self.appear).to_string(),
            self.dark_from.clone(),
            self.dark_to.clone(),
            (if self.lang_en { "en" } else { "zh" }).to_string(),
            logic::usb_pref_name(self.usb).to_string(),
            (self.ring_lock as i32).to_string(),
            (self.lock_code as i32).to_string(),
        ];
        KEYS.iter().zip(v).map(|(k, v)| format!("{k}={v}\n")).collect()
    }

    /// Which keys the file keeps now: kept before, changed since last read or written, or not
    /// at the default.
    fn kept_now(&self) -> u16 {
        let (now, def) = (self.lines(), Conf::default().lines());
        let seen = self.track.seen.as_ref().unwrap_or(&def);
        (0..KEYS.len()).fold(self.track.kept, |k, i| {
            if now[i] != seen[i] || now[i] != def[i] { k | 1 << i } else { k }
        })
    }

    /// The file's text: the kept keys only.
    pub fn text(&self) -> String {
        let k = self.kept_now();
        self.lines().into_iter().enumerate().filter(|(i, _)| k & 1 << i != 0).map(|(_, l)| l).collect()
    }

    pub fn save(&mut self) {
        let Some(p) = &self.path else { return };
        match write_atomic(p, &self.text()) {
            Ok(()) => {
                self.track.kept = self.kept_now();
                self.track.seen = Some(self.lines());
            }
            Err(e) => eprintln!("ui: cannot write {p}: {e}"),
        }
    }

    /// Dark now? (appear_resolve: the device-local minute, -1 while the clock is unsynced)
    pub fn dark_now(&self, wall: i64) -> bool {
        let min = if logic::clock_sane(wall) {
            let tm = clock::local(wall);
            tm.hour * 60 + tm.min
        } else {
            -1
        };
        logic::is_dark(self.appear, min, logic::hhmm_parse(Some(&self.dark_from)), logic::hhmm_parse(Some(&self.dark_to)))
    }
}

/// Write `text` to `path` so a reader (or a power cut) sees the old file or the new one, never a
/// half-written one: a temporary beside it, flushed to disk, then renamed over. The core and the
/// sentinel read ui.conf too, and a missing key silently falls back to its default.
fn write_atomic(path: &str, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = format!("{path}.tmp");
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_replaces_the_file_whole_and_leaves_no_temporary() {
        let dir = std::env::temp_dir().join(format!("luyaz-ui-conf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui.conf");
        std::fs::write(&path, "bright=120\nlang=en\nusb_attach=share\nleftover=1\n").unwrap();
        let p = path.to_str().unwrap();
        let mut c = Conf { bright: 77, path: Some(p.into()), ..Conf::default() };
        c.save();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, c.text());
        assert!(!dir.join("ui.conf.tmp").exists());
        assert_eq!(Conf::load(p).bright, 77);
        // a directory that is not there: reported, nothing created
        let gone = dir.join("no-such-dir").join("ui.conf");
        assert!(write_atomic(gone.to_str().unwrap(), "x").is_err());
        assert!(!dir.join("no-such-dir").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_the_settings_format() {
        let c = Conf::parse("appearance=dark\nautooff=0\nlang=en\n");
        assert!(c.appear == Appear::Dark && c.autooff_ms == 0 && c.lang_en && c.speed_bits);
        let c = Conf::parse("speed_bits=0\nbright=120\nappearance=Dark\nusb_attach=share\nappearance_dark_from=20:30\ntheme=0\n");
        assert!(!c.speed_bits && c.bright == 120 && c.appear == Appear::Light && c.usb == UsbPref::Share && c.dark_from == "20:30");
        assert!(!Conf::parse("lang=zh\n").lang_en);
        assert_eq!(Conf::parse("").autooff_ms, 60000);
        // the ring lock: on unless the file turns it off; off is written, on (the default) not
        assert!(Conf::parse("").ring_lock && !Conf::parse("ring_lock=0\n").ring_lock);
        assert!(Conf::parse("").lock_code && !Conf::parse("lock_code=0\n").lock_code);
        let off = Conf { ring_lock: false, ..Conf::default() };
        assert_eq!(off.text(), "ring_lock=0\n");
        assert_eq!(Conf::parse(&off.text()), off);
    }

    #[test]
    fn writes_what_is_not_default_and_reads_it_back() {
        let c = Conf { appear: Appear::Auto, lang_en: true, usb: UsbPref::Fast, autooff_ms: 30000, ..Conf::default() };
        let back = Conf::parse(&c.text());
        assert_eq!(back, c);
        assert_eq!(c.text(), "autooff=30000\nappearance=auto\nlang=en\nusb_attach=fast_charge\n");
        assert_eq!(Conf::default().text(), "", "nothing set: nothing written");
        // a file that has every key (every unit before 1213-J2) keeps every key
        let all = "speed_bits=1\nautooff=60000\nbright=232\nappearance=light\nappearance_dark_from=19:00\nappearance_dark_to=07:00\nlang=zh\nusb_attach=ask\n";
        assert_eq!(Conf::parse(all).text(), all);
    }

    #[test]
    fn a_key_the_owner_set_stays_even_at_the_default_and_unset_ones_follow_new_defaults() {
        let dir = std::env::temp_dir().join(format!("luyaz-ui-conf-j2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui.conf");
        let p = path.to_str().unwrap();
        std::fs::write(&path, "bright=120\n").unwrap();
        let mut c = Conf::load(p);
        // brightness back to today's default: still written (the owner chose it)
        c.bright = Conf::default().bright;
        c.save();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "bright=232\n");
        // a toggle flipped and flipped back, saving each time: kept too
        c.speed_bits = false;
        c.save();
        c.speed_bits = true;
        c.save();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "speed_bits=1\nbright=232\n");
        // after a restart the same: nothing is dropped
        let mut again = Conf::load(p);
        again.lang_en = true;
        again.save();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "speed_bits=1\nbright=232\nlang=en\n");
        // never set: autooff stays out of the file, so a new default would reach it
        assert!(!std::fs::read_to_string(&path).unwrap().contains("autooff"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dark_by_appearance() {
        // 2026-09-24 11:41:52 device-local (the render test's clock)
        let noon = 1790250112;
        assert!(!Conf::default().dark_now(noon));
        assert!(Conf { appear: Appear::Dark, ..Conf::default() }.dark_now(noon));
        assert!(!Conf { appear: Appear::Auto, ..Conf::default() }.dark_now(noon));
        assert!(Conf { appear: Appear::Auto, dark_from: "11:00".into(), ..Conf::default() }.dark_now(noon));
    }
}
