//! The manual-selection watch against a fake modem (C1): the original preference is recorded only
//! from automatic, written back after every way to automatic (also when nwinfo is late), read
//! back, told when it fails; 10 minutes without service ends a manual selection, a call or a
//! person's change does not.

use super::*;
use std::sync::Mutex;

const ORIG: &str = "WL_AND_5G";
const NARROW: &str = "Only_LTE";

struct Dev {
    mono: u64,
    pref: String,
    manual: bool,
    sample: Option<Sample>,
    in_call: bool,
    busy: bool,
    /// the ops lock is taken: `revert` does nothing
    modem_busy: bool,
    unreadable: bool,
    /// the stock side drops preference writes
    stale: bool,
    /// (at mono, what happens)
    events: Vec<Event>,
    log: Vec<String>,
    notices: Vec<(String, bool)>,
}

type Event = (u64, fn(&mut Dev));

struct Fake(Mutex<Dev>);

impl Fake {
    fn new() -> Fake {
        Fake(Mutex::new(Dev {
            mono: 10_000,
            pref: ORIG.into(),
            manual: false,
            sample: Some(Sample::Good),
            in_call: false,
            busy: false,
            modem_busy: false,
            unreadable: false,
            stale: false,
            events: Vec::new(),
            log: Vec::new(),
            notices: Vec::new(),
        }))
    }
    fn set(&self, f: impl FnOnce(&mut Dev)) {
        f(&mut self.0.lock().unwrap());
    }
    fn get<T>(&self, f: impl FnOnce(&Dev) -> T) -> T {
        f(&self.0.lock().unwrap())
    }
    fn count(&self, what: &str) -> usize {
        self.get(|d| d.log.iter().filter(|l| l.starts_with(what)).count())
    }
    /// what a manual register leaves (shown now)
    fn manual_pick(&self) {
        self.set(|d| {
            d.manual = true;
            d.pref = NARROW.into();
        });
    }
}

impl Dev {
    fn settle(&mut self) {
        let now = self.mono;
        let due: Vec<_> = self.events.iter().filter(|e| e.0 <= now).copied().collect();
        self.events.retain(|e| e.0 > now);
        for (_, f) in due {
            f(self);
        }
    }
}

impl Host for Fake {
    fn mono(&self) -> u64 {
        self.get(|d| d.mono)
    }
    fn unix(&self) -> u64 {
        1_000_000 + self.get(|d| d.mono) - 10_000
    }
    async fn observe(&self) -> Obs {
        let d = self.0.lock().unwrap();
        Obs {
            identity: "x".into(),
            boot: "b".into(),
            sample: d.sample,
            serving: None,
            pref: Some(d.pref.clone()),
            manual: Some(d.manual),
            in_call: d.in_call,
            esim_busy: false,
            apn_busy: d.busy,
            searching: false,
            expected_outage: None,
        }
    }
    async fn select(&self) -> Option<Sel> {
        let d = self.0.lock().unwrap();
        (!d.unreadable).then(|| Sel {
            pref: d.pref.clone(),
            manual: d.manual,
        })
    }
    async fn revert(&self) -> bool {
        let mut d = self.0.lock().unwrap();
        if d.modem_busy {
            return false;
        }
        d.log.push("revert".into());
        d.manual = false;
        true
    }
    async fn write_pref(&self, pref: &str) -> Result<(), String> {
        let mut d = self.0.lock().unwrap();
        let line = format!("write {pref} manual={}", d.manual);
        d.log.push(line);
        if !d.stale {
            d.pref = pref.into();
        }
        Ok(())
    }
    async fn sleep(&self, secs: u64) {
        let mut d = self.0.lock().unwrap();
        d.mono += secs;
        d.settle();
    }
    fn notice(&self, zh: String, _en: String, sticky: bool) {
        self.0.lock().unwrap().notices.push((zh, sticky));
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn file() -> (Dir, PathBuf) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!(
        "luyaz-manual-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("manual-pref.json");
    (Dir(d), p)
}

#[tokio::test]
async fn original_is_recorded_only_from_automatic() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    assert_eq!(load(&f).unwrap().orig, ORIG);
    assert_eq!(load(&f).unwrap().plmn, "33403");
    // a second manual pick keeps the first original, whatever the narrowed value reads
    h.manual_pick();
    record(&h, &f, "33420").await;
    let s = load(&f).unwrap();
    assert_eq!((s.orig.as_str(), s.plmn.as_str()), (ORIG, "33420"));
    // already manual and no file (older run): nothing is written
    let (_d2, f2) = file();
    record(&h, &f2, "33403").await;
    assert!(load(&f2).is_none());
    // unreadable: nothing is written, the register goes on
    h.set(|d| {
        d.manual = false;
        d.unreadable = true;
    });
    record(&h, &f2, "33403").await;
    assert!(load(&f2).is_none());
}

#[tokio::test]
async fn a_left_file_gives_way_to_what_the_owner_set_since() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    // put back failed earlier; the owner then set 3G+4G by hand, automatic
    h.set(|d| {
        d.manual = false;
        d.pref = "WCDMA_AND_LTE".into();
    });
    record(&h, &f, "33420").await;
    assert_eq!(load(&f).unwrap().orig, "WCDMA_AND_LTE");
    // automatic but still on what a register leaves: the first original stays
    let (_d2, f2) = file();
    let h2 = Fake::new();
    record(&h2, &f2, "33403").await;
    h2.set(|d| {
        d.manual = false;
        d.pref = NARROW.into();
    });
    record(&h2, &f2, "33420").await;
    assert_eq!(load(&f2).unwrap().orig, ORIG);
}

#[tokio::test]
async fn restore_writes_back_and_reads_back() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    h.manual_pick();
    h.set(|d| d.manual = false); // COPS=0 done
    assert_eq!(restore(&h, &f).await, Restored::Done);
    assert_eq!(h.get(|d| d.pref.clone()), ORIG);
    assert_eq!(h.count("write WL_AND_5G manual=false"), 1);
    assert!(load(&f).is_none());
    assert!(h.get(|d| d.notices.is_empty()));
}

#[tokio::test]
async fn late_nwinfo_change_is_written_back_too() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    // automatic already, the narrowed value shows 15 s later
    h.set(|d| {
        let at = d.mono + 15;
        d.events.push((at, |d| d.pref = NARROW.into()));
    });
    assert_eq!(restore(&h, &f).await, Restored::Done);
    assert_eq!(h.count("write WL_AND_5G"), 1);
    assert_eq!(h.get(|d| d.pref.clone()), ORIG);
}

#[tokio::test]
async fn value_already_original_is_not_written() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    assert_eq!(restore(&h, &f).await, Restored::Done);
    assert_eq!(h.count("write"), 0);
    assert!(load(&f).is_none());
}

#[tokio::test]
async fn failed_write_back_twice_tells_and_keeps_the_file() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    h.manual_pick();
    h.set(|d| {
        d.manual = false;
        d.stale = true;
    });
    assert_eq!(restore(&h, &f).await, Restored::Kept);
    assert_eq!(h.count("write"), 2);
    assert!(load(&f).is_some());
    let n = h.get(|d| d.notices.clone());
    assert_eq!(n.len(), 1);
    assert!(n[0].0.contains(NARROW) && n[0].0.contains(ORIG) && n[0].1);
}

#[tokio::test]
async fn second_try_can_succeed() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    h.manual_pick();
    h.set(|d| {
        d.manual = false;
        d.stale = true;
        let at = d.mono + 20; // during the first write's wait
        d.events.push((at, |d| d.stale = false));
    });
    assert_eq!(restore(&h, &f).await, Restored::Done);
    assert_eq!(h.count("write"), 2);
    assert!(h.get(|d| d.notices.is_empty()));
}

#[tokio::test]
async fn still_manual_after_a_minute_keeps_the_file_and_writes_nothing() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    h.manual_pick();
    assert_eq!(restore(&h, &f).await, Restored::Kept);
    assert_eq!(h.count("write"), 0);
    assert!(load(&f).is_some());
}

fn manual_without_service(h: &Fake) {
    h.manual_pick();
    h.set(|d| d.sample = Some(Sample::None));
}

#[tokio::test]
async fn ten_minutes_without_service_goes_back_and_restores() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    let t0 = h.mono();
    let out = watch(&h, &f).await;
    assert_eq!(out, Outcome::Reverted(Restored::Done));
    let spent = h.mono() - t0;
    assert!(
        (NONE_S..NONE_S + 2 * TICK_S + WAIT_S).contains(&spent),
        "{spent}"
    );
    assert_eq!(h.count("revert"), 1);
    assert_eq!(h.get(|d| d.pref.clone()), ORIG);
    assert!(load(&f).is_none());
    let n = h.get(|d| d.notices.clone());
    assert_eq!(n.len(), 1);
    assert!(n[0].0.contains("33403") && !n[0].1);
}

#[tokio::test]
async fn service_in_between_resets_the_count() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    // service at +400 s for a moment, then none again
    h.set(|d| {
        let at = d.mono + 400;
        d.events.push((at, |d| d.sample = Some(Sample::Weak)));
        d.events.push((at + 30, |d| d.sample = Some(Sample::None)));
    });
    let t0 = h.mono();
    watch(&h, &f).await;
    assert!(h.mono() - t0 >= 430 + NONE_S - TICK_S, "{}", h.mono() - t0);
}

#[tokio::test]
async fn a_call_does_not_count_and_resets() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    h.set(|d| {
        d.in_call = true;
        let at = d.mono + 900; // call ends after 15 minutes
        d.events.push((at, |d| d.in_call = false));
    });
    let t0 = h.mono();
    let out = watch(&h, &f).await;
    assert!(matches!(out, Outcome::Reverted(_)));
    assert_eq!(h.count("revert"), 1);
    // the time is counted from the end of the call, not from the start
    assert!(h.mono() - t0 >= 900 + NONE_S - TICK_S, "{}", h.mono() - t0);
}

#[tokio::test]
async fn busy_work_does_not_count() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    h.set(|d| {
        d.busy = true;
        let at = d.mono + 700;
        d.events.push((at, |d| d.busy = false));
    });
    let t0 = h.mono();
    watch(&h, &f).await;
    assert!(h.mono() - t0 >= 700 + NONE_S - TICK_S);
}

#[tokio::test]
async fn somebody_else_going_automatic_drops_the_file_without_writing() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    h.set(|d| {
        let at = d.mono + 100;
        d.events.push((at, |d| d.manual = false));
    });
    assert_eq!(watch(&h, &f).await, Outcome::Auto);
    assert_eq!(h.count("write"), 0);
    assert_eq!(h.count("revert"), 0);
    assert!(load(&f).is_none());
}

#[tokio::test]
async fn one_early_automatic_read_is_not_believed() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    // nwinfo shows automatic for one look (right after the pick), then manual
    h.set(|d| {
        let at = d.mono + 10;
        d.events.push((at, |d| d.manual = false));
        d.events.push((at + 30, |d| d.manual = true));
    });
    let out = watch(&h, &f).await;
    assert!(matches!(out, Outcome::Reverted(_)));
}

#[tokio::test]
async fn a_busy_modem_makes_way_and_the_watch_goes_on() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    h.set(|d| {
        d.modem_busy = true;
        let at = d.mono + 700;
        d.events.push((at, |d| d.modem_busy = false));
    });
    let t0 = h.mono();
    let out = watch(&h, &f).await;
    assert!(matches!(out, Outcome::Reverted(Restored::Done)));
    assert!(h.mono() - t0 >= 700);
    assert_eq!(h.count("revert"), 1);
}

#[tokio::test]
async fn the_file_going_away_ends_the_watch() {
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    let _ = std::fs::remove_file(&f);
    assert_eq!(watch(&h, &f).await, Outcome::Gone);
    assert_eq!(h.count("revert"), 0);
}

#[tokio::test]
async fn restart_with_a_file_and_a_manual_selection_picks_the_watch_up() {
    // what `boot` decides, on the fake: manual → the watch (ends in a revert), automatic → restore
    let (_d, f) = file();
    let h = Fake::new();
    record(&h, &f, "33403").await;
    manual_without_service(&h);
    assert!(h.select().await.unwrap().manual);
    assert!(matches!(
        watch(&h, &f).await,
        Outcome::Reverted(Restored::Done)
    ));
    // automatic with the narrowed value left: restore alone puts it back
    let (_d2, f2) = file();
    let h2 = Fake::new();
    record(&h2, &f2, "33403").await;
    h2.set(|d| d.pref = NARROW.into());
    assert_eq!(restore(&h2, &f2).await, Restored::Done);
    assert_eq!(h2.get(|d| d.pref.clone()), ORIG);
}
