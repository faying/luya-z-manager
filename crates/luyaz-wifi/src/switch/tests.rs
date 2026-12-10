use super::*;

/// A device that comes up with whatever `wireless` describes, except where told otherwise.
struct Fake {
    uci: Uci,
    saved: Option<Uci>,
    on: bool,
    loaded: bool,
    /// the plain switch cannot unload the driver
    stuck: bool,
    /// starts that fail before one works
    fail_starts: u32,
    /// a second radio on this band never starts
    broken: Option<Band>,
    ini: Vec<(String, String)>,
    ini_written_while_loaded: bool,
    calls: Vec<String>,
    /// the vendor daemon renames the second AP when band steering goes 1 -> 0 at a switch-on
    renames: bool,
    lbd_seen: String,
    /// nothing starts while the second AP is on (a radio that broke whatever its band)
    second_dead: bool,
    /// the second AP starts but never shows on air
    second_silent: bool,
    /// ... from the first switch-off on (it was on air before the switch)
    goes_silent: bool,
    logs: Vec<String>,
}

fn stock() -> Uci {
    let mut m = Uci::new();
    for (k, v) in [
        ("wifi0", "wifi-device"),
        ("wifi0.hwmode", "11beg"),
        ("wifi0.channel", "0"),
        ("wifi1", "wifi-device"),
        ("wifi1.hwmode", "11bea"),
        ("wifi1.channel", "0"),
        ("main_2g", "wifi-iface"),
        ("main_2g.ssid", "Fake"),
        ("main_2g.key", "fake-pass-1"),
        ("main_2g.encryption", "sae-mixed"),
        ("main_5g", "wifi-iface"),
        ("main_5g.ssid", "Fake"),
        ("main_5g.key", "fake-pass-1"),
        ("main_5g.encryption", "sae-mixed"),
        ("zte_mbb.wifi_onoff", "1"),
        ("zte_mbb.lbd", "1"),
    ] {
        m.insert(format!("wireless.{k}"), v.into());
    }
    m
}

impl Fake {
    fn new() -> Fake {
        Fake {
            uci: stock(),
            saved: None,
            on: true,
            loaded: true,
            stuck: false,
            fail_starts: 0,
            broken: None,
            ini: Vec::new(),
            ini_written_while_loaded: false,
            calls: Vec::new(),
            renames: false,
            lbd_seen: "1".into(),
            second_dead: false,
            second_silent: false,
            goes_silent: false,
            logs: Vec::new(),
        }
    }
}

impl Device for Fake {
    fn uci(&mut self) -> Result<Uci, String> {
        Ok(self.uci.clone())
    }
    fn write(&mut self, ops: &[Op]) -> Result<(), String> {
        self.uci = modes::simulate(&self.uci, ops);
        Ok(())
    }
    fn vendor_switch(&mut self, on: bool, _: Option<&str>) -> Result<(), String> {
        self.calls.push(format!("switch {on}"));
        if on {
            let lbd = self.uci.get("wireless.zte_mbb.lbd").cloned().unwrap_or_default();
            if self.renames && self.lbd_seen == "1" && lbd == "0" {
                let k = "wireless.main_5g.ssid".to_string();
                let n = format!("{}_5G", self.uci[&k]);
                self.uci.insert(k, n);
            }
            self.lbd_seen = lbd;
            self.loaded = true;
            let second_on = self.uci.get("wireless.main_5g.disabled").map(String::as_str) != Some("1");
            self.on = self.fail_starts == 0 && !(self.second_dead && second_on);
            self.fail_starts = self.fail_starts.saturating_sub(1);
        } else if !self.stuck {
            self.second_silent |= self.goes_silent;
            self.on = false;
            self.loaded = false;
        }
        Ok(())
    }
    fn vendor_stop(&mut self) -> Result<(), String> {
        self.calls.push("stop".into());
        self.on = false;
        self.loaded = false;
        Ok(())
    }
    fn driver_loaded(&mut self) -> bool {
        self.loaded
    }
    fn ini(&mut self, options: &[(&str, &str)]) -> Result<(), String> {
        self.ini_written_while_loaded |= self.loaded;
        self.ini = options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Ok(())
    }
    fn save(&mut self) -> Result<(), String> {
        self.saved = Some(self.uci.clone());
        Ok(())
    }
    fn restore(&mut self) -> Result<(), String> {
        self.uci = self.saved.clone().ok_or("nothing saved")?;
        Ok(())
    }
    fn forget(&mut self) {
        self.saved = None;
    }
    fn on_air(&mut self) -> Vec<(String, Band)> {
        if !self.on {
            return Vec::new();
        }
        [modes::SLOT0, modes::SLOT1]
            .into_iter()
            .filter(|s| self.uci.get(&format!("wireless.{}.disabled", s.ap)).map(String::as_str) != Some("1"))
            .map(|s| (s.iface.to_string(), modes::slot_band(&self.uci, s)))
            .filter(|(i, b)| !(i == modes::SLOT1.iface && (Some(*b) == self.broken || self.second_silent)))
            .collect()
    }
    fn start_failed(&mut self) -> bool {
        false
    }
    fn serving(&mut self) -> Vec<(String, Option<u32>, Option<u32>)> {
        self.on_air().into_iter().map(|(i, _)| (i, Some(36), Some(80))).collect()
    }
    fn sleep_s(&mut self, _: u64) {}
    fn log(&mut self, l: &str) {
        self.logs.push(l.to_string());
    }
}

fn lock() -> WifiLock {
    let p = std::env::temp_dir().join(format!("wifi-switch-{}-{:?}", std::process::id(), std::thread::current().id()));
    crate::lock_at(p.to_str().unwrap(), Duration::from_secs(30)).unwrap()
}

#[test]
fn switches_and_forgets_the_saved_copy() {
    let mut d = Fake::new();
    assert_eq!(run(&mut d, &lock(), Mode::Dual26), Ok(Outcome::Done));
    assert_eq!(modes::current(&d.uci), Some(Mode::Dual26));
    assert!(d.saved.is_none());
    assert!(!d.ini_written_while_loaded);
    assert!(d.ini.contains(&("BandCapability".into(), "7".into())));
    assert_eq!(d.calls, ["switch false", "switch true"]);
}

#[test]
fn a_second_try_is_enough() {
    let mut d = Fake::new();
    d.fail_starts = 1;
    assert_eq!(run(&mut d, &lock(), Mode::Only5), Ok(Outcome::Done));
    assert_eq!(d.calls, ["switch false", "switch true", "switch false", "switch true"]);
}

#[test]
fn rolls_back_when_the_new_mode_does_not_start() {
    let mut d = Fake::new();
    d.broken = Some(Band::G6);
    let before = d.uci.clone();
    assert!(matches!(run(&mut d, &lock(), Mode::Dual26), Ok(Outcome::RolledBack(_))));
    let mut after = d.uci.clone();
    assert_eq!(after.insert(crate::VENDOR_ONOFF.into(), "1".into()), Some("0".into()), "the fake does not flip uci on switch-on");
    assert_eq!(after, before);
    assert!(d.saved.is_none());
}

#[test]
fn a_stuck_driver_gets_the_vendor_stop() {
    let mut d = Fake::new();
    d.stuck = true;
    assert_eq!(run(&mut d, &lock(), Mode::Only2), Ok(Outcome::Done));
    assert_eq!(&d.calls[..3], ["switch false", "stop", "switch true"]);
    assert!(!d.ini_written_while_loaded);
}

#[test]
fn nothing_comes_up_keeps_the_saved_copy() {
    let mut d = Fake::new();
    d.fail_starts = 99;
    assert!(matches!(run(&mut d, &lock(), Mode::Dual25), Ok(Outcome::Down(_))));
    assert!(d.saved.is_some(), "for a later try");
}

#[test]
fn a_refused_mode_touches_nothing() {
    let mut d = Fake::new();
    assert_eq!(run(&mut d, &lock(), Mode::Mlo25), Err(modes::MLO_UNSUPPORTED.into()));
    assert!(d.calls.is_empty() && d.saved.is_none() && d.uci == stock());
}

#[test]
fn a_name_the_vendor_changed_gets_a_second_round() {
    // 2g_5g (lbd 1) -> 2g_6g (lbd 0): the vendor makes it two names; round 2 writes one name again
    let mut d = Fake::new();
    d.renames = true;
    assert_eq!(run(&mut d, &lock(), Mode::Dual26), Ok(Outcome::Done));
    assert_eq!(modes::current(&d.uci), Some(Mode::Dual26));
    assert_eq!(d.uci["wireless.main_5g.ssid"], "Fake");
    assert_eq!(d.calls, ["switch false", "switch true", "switch false", "switch true"]);
}

#[test]
fn a_mode_that_is_up_logs_where_it_serves() {
    let mut d = Fake::new();
    assert_eq!(run(&mut d, &lock(), Mode::Only5), Ok(Outcome::Done));
    assert!(d.logs.iter().any(|l| l.contains("serving on") && l.contains("Some(80)")), "{:?}", d.logs);
}

#[test]
fn neither_mode_up_leaves_2g_alone_on() {
    // the second radio is dead whatever its band: the new mode and the previous dual one both fail
    let mut d = Fake::new();
    d.second_dead = true;
    assert!(matches!(run(&mut d, &lock(), Mode::Dual26), Ok(Outcome::Degraded(_))));
    assert_eq!(modes::current(&d.uci), Some(Mode::Only2));
    assert!(d.on, "2.4 GHz is on air");
    assert!(d.saved.is_some(), "the saved copy is kept for the caller to set aside");
    assert!(!d.ini_written_while_loaded);
}

#[test]
fn nothing_at_all_is_still_down() {
    let mut d = Fake::new();
    d.fail_starts = 99;
    assert!(matches!(run(&mut d, &lock(), Mode::Dual25), Ok(Outcome::Down(_))));
    assert!(d.logs.iter().any(|l| l.contains("trying 2.4 GHz alone")));
}

#[test]
fn a_failed_2g_alone_switch_is_not_tried_twice() {
    let mut d = Fake::new();
    d.fail_starts = 99;
    assert!(matches!(run(&mut d, &lock(), Mode::Only2), Ok(Outcome::Down(_))));
    assert!(!d.logs.iter().any(|l| l.contains("trying 2.4 GHz alone")));
}

#[test]
fn a_2g_already_on_air_after_a_failed_roll_back_is_left_alone() {
    let mut d = Fake::new();
    d.goes_silent = true;
    assert!(matches!(run(&mut d, &lock(), Mode::Dual26), Ok(Outcome::Degraded(_))));
    // two rounds of the new mode, two of the roll back, nothing after
    assert_eq!(d.calls.iter().filter(|c| *c == "switch true").count(), 4);
    assert!(d.logs.iter().any(|l| l.contains("2.4 GHz is on air: left as it is")));
}

#[test]
fn a_2g_alone_start_gets_a_second_start() {
    let mut d = Fake::new();
    d.second_dead = true;
    // 4 starts of the new and the previous mode, then the first 2.4 GHz-alone start fails too
    d.fail_starts = 5;
    assert!(matches!(run(&mut d, &lock(), Mode::Dual26), Ok(Outcome::Degraded(_))));
    assert_eq!(d.calls.iter().filter(|c| *c == "switch true").count(), 6);
    assert_eq!(modes::current(&d.uci), Some(Mode::Only2));
}
