//! Lost & Found phase 2, the SMS passphrase (lost-found.md §5): `LZ WHERE <pin>` and `LZ OFF <pin>`.
//!
//! A message that starts with `LZ ` is a command, whoever sent it and whatever the PIN. It is
//! screened at the one place SMS text leaves `sms.rs` (`sms.list_after`, which the journal, the
//! forwarder, the web list and the plugins all read): the sender and the PIN are checked there,
//! the text is replaced with `LZ WHERE [PIN 正确]` / `[PIN 错误]`, and a correct command from a
//! white-listed number goes to the queue `locate-cmd.jsonl` (no PIN in it). The PIN itself is
//! never written anywhere: the config keeps only a salted hash.
//!
//! - Wrong PIN ×[`FAILS`] within an hour locks every command for an hour ([`LOCK_S`]); numbers
//!   not on the list are not checked at all and do not count (they could only lock the owner out).
//! - A message is evaluated once: its salted key and verdict are kept ([`MAX_DONE`]), so a
//!   rescan neither counts a wrong PIN twice nor queues a command twice.
//! - A command is executed at most once (claimed before it runs) and not after [`MAX_AGE_S`].
//! - A state file that had to be made anew starts with [`BASELINE_S`] of baseline: what the
//!   store already holds is masked and never queued (no replay of an old command).
//! - `LZ <anything else>` is masked too (`LZ LOST` / `LZ FLASH` come in phase 3).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::locate::Stamp;

pub const DIR: &str = "/data/luyaz/core";
const CONFIG_NAME: &str = "lz-config.json";
const STATE_NAME: &str = "lz-state.json";
pub const QUEUE_NAME: &str = "locate-cmd.jsonl";

/// Wrong PINs in an hour that lock the commands, and for how long.
pub const FAILS: usize = 5;
pub const LOCK_S: u64 = 3600;
/// A command older than this is not executed.
pub const MAX_AGE_S: u64 = 600;
/// Replies (WHERE / OFF answers) per hour.
pub const REPLIES_PER_HOUR: usize = 4;
/// Messages remembered, and queue entries kept.
const MAX_DONE: usize = 4000;
const MAX_QUEUE: usize = 50;
/// A state file made anew treats what it sees in this time as already there.
pub const BASELINE_S: u64 = 120;
const HASH_ROUNDS: u32 = 20_000;
pub const MAX_WHITELIST: usize = 5;

/// Wakes the executor ([`crate::lz_run`]) when a command was queued.
pub static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Where,
    Off,
    /// `LZ LOST <pin>`: lost mode on.
    Lost,
    /// `LZ FLASH <pin>`: the touch screen flashes for ten seconds (lost mode only).
    Flash,
    /// Some other word: checked, masked, not run.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// Upper-case letters only, else empty (then the mask names no word).
    pub word: String,
    pub cmd: Cmd,
    /// The third word; `None` when there is none or there are more words.
    pub pin: Option<String>,
}

/// Full-width ASCII and the ideographic space folded to plain ASCII.
pub fn fold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .collect()
}

/// `LZ <word> [<pin>]`, case and width loose; `None` = not a command at all.
pub fn parse(text: &str) -> Option<Parsed> {
    let f = fold(text);
    let mut it = f.split_whitespace();
    if !it.next()?.eq_ignore_ascii_case("LZ") {
        return None;
    }
    let word = it.next()?;
    let rest: Vec<&str> = it.collect();
    let upper = word.to_ascii_uppercase();
    let letters = (1..=12).contains(&upper.len()) && upper.bytes().all(|b| b.is_ascii_uppercase());
    let cmd = match upper.as_str() {
        "WHERE" => Cmd::Where,
        "OFF" => Cmd::Off,
        "LOST" => Cmd::Lost,
        "FLASH" => Cmd::Flash,
        _ => Cmd::Other,
    };
    Some(Parsed {
        word: if letters { upper } else { String::new() },
        cmd,
        pin: (rest.len() == 1).then(|| rest[0].to_string()),
    })
}

/// What a screened message says in place of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Good,
    Bad,
    /// Nothing was checked (no state to ask): the word only.
    Hidden,
}

pub fn mask(p: &Parsed, v: Verdict) -> String {
    let tag = match v {
        Verdict::Good => "[PIN 正确]",
        Verdict::Bad => "[PIN 错误]",
        Verdict::Hidden => "[PIN ***]",
    };
    // only a known verb is echoed: `LZ ABCDEF` may be a PIN whose verb was left out
    if p.word.is_empty() || p.cmd == Cmd::Other {
        format!("LZ {tag}")
    } else {
        format!("LZ {} {tag}", p.word)
    }
}

/// The masked text of `text` when it is a command (nothing checked), else `None`.
pub fn mask_text(text: &str) -> Option<String> {
    parse(text).map(|p| mask(&p, Verdict::Hidden))
}

// ── time marks ──────────────────────────────────────────────────────────────────────────────

/// When something happened, in the form [`crate::locate::age_s`] reads.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    #[serde(default)]
    pub boot_id: Option<String>,
    #[serde(default)]
    pub boot_s: Option<u64>,
    #[serde(default)]
    pub clock_trusted: bool,
    #[serde(default)]
    pub t: i64,
}

impl Mark {
    pub fn now(at: &Stamp) -> Self {
        Mark {
            boot_id: at.boot.as_ref().map(|b| b.boot_id.clone()),
            boot_s: at.boot.as_ref().map(|b| b.seconds),
            clock_trusted: at.trusted,
            t: at.wall,
        }
    }
    /// Seconds ago; `None` = cannot tell (another boot with an untrusted clock).
    pub fn age(&self, at: &Stamp) -> Option<u64> {
        crate::locate::age_s(&serde_json::to_value(self).unwrap_or(Value::Null), at)
    }
    /// Within `secs`. An age that cannot be told means another boot with a clock that cannot be
    /// trusted: a lock, a reply allowance or a wrong-PIN count from before a reboot is over (an
    /// hour-long limit must not outlive the boot it was made in, or an untrusted clock would
    /// hold the owner out for good). Only when this boot cannot be read at all does it stay
    /// within. (Commands do not use this: an old command stays unrun, see [`Lz::claim`].)
    fn within(&self, at: &Stamp, secs: u64) -> bool {
        match self.age(at) {
            Some(a) => a < secs,
            None => at.boot.is_none(),
        }
    }
}

// ── the files ───────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Config {
    #[serde(default)]
    whitelist: Vec<String>,
    #[serde(default)]
    salt: String,
    #[serde(default)]
    hash: String,
}

impl Config {
    /// Lost & Found is set up: a PIN and at least one number. Until then none of it acts.
    fn is_set(&self) -> bool {
        !self.hash.is_empty() && !self.whitelist.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Done {
    k: String,
    good: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    /// Key salt for [`Done::k`] (random, made with the file).
    #[serde(default)]
    salt: String,
    /// The baseline window, from when the file was made.
    #[serde(default)]
    born: Option<Mark>,
    #[serde(default)]
    done: Vec<Done>,
    #[serde(default)]
    fails: Vec<Mark>,
    #[serde(default)]
    lock: Option<Mark>,
    #[serde(default)]
    replies: Vec<Mark>,
    /// Commands from numbers not on the list (not checked, not counted toward the lock).
    #[serde(default)]
    denied: u64,
}

/// One queued command (no PIN).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Queued {
    pub key: String,
    /// `where` | `off`
    pub cmd: String,
    pub sender: String,
    pub at: Mark,
    /// `new` | `claimed` | `done`
    pub st: String,
    #[serde(default)]
    pub out: String,
}

pub struct Lz {
    dir: PathBuf,
    inner: Mutex<Inner>,
}

struct Inner {
    cfg: Config,
    state: State,
    loaded: bool,
}

fn read_json<T: for<'a> Deserialize<'a>>(p: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

fn write_json<T: Serialize>(p: &Path, v: &T) {
    let bytes = serde_json::to_vec(v).unwrap_or_default();
    if let Err(e) = luyaz_persist::write_private(p, &bytes, luyaz_persist::Tier::Durable) {
        eprintln!("[lz] {}: {e}", p.display());
    }
}

fn rand_hex() -> String {
    (0..2)
        .map(|_| format!("{:016x}", rand::random::<u64>()))
        .collect()
}

fn pin_hash(salt: &str, pin: &str) -> String {
    let mut h = Sha256::digest(format!("{salt}\u{1f}{pin}").as_bytes());
    for _ in 0..HASH_ROUNDS {
        h = Sha256::digest([h.as_slice(), salt.as_bytes()].concat());
    }
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Equal-length compare that does not stop at the first difference.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut d = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        d |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0xff);
    }
    d == 0
}

/// A PIN: 4–16 letters or digits.
pub fn valid_pin(p: &str) -> bool {
    (4..=16).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// A white-listed number: optional `+`, 5–20 digits (spaces and dashes are taken out).
pub fn clean_number(n: &str) -> Option<String> {
    let s: String = n
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '(' | ')'))
        .collect();
    let digits = s.strip_prefix('+').unwrap_or(&s);
    ((5..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())).then_some(s)
}

/// The number as the firmware gave it (plain digits, or UCS-2 hex of them) as digits.
pub fn number_digits(raw: &str) -> String {
    let t = crate::sms_journal::text_of(raw.trim());
    let t = if t.chars().all(|c| c.is_ascii_digit() || c == '+') {
        t
    } else {
        raw.to_string()
    };
    let d: String = t.chars().filter(char::is_ascii_digit).collect();
    d.strip_prefix("00").map(str::to_string).unwrap_or(d)
}

/// The same number, allowing a country code on one side only.
pub fn same_number(a: &str, b: &str) -> bool {
    let (a, b) = (number_digits(a), number_digits(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let (long, short) = if a.len() >= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    short.len() >= 7 && long.len() - short.len() <= 4 && long.ends_with(short.as_str())
}

impl Lz {
    pub fn new(dir: PathBuf) -> Self {
        Lz {
            dir,
            inner: Mutex::new(Inner {
                cfg: Config::default(),
                state: State::default(),
                loaded: false,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !g.loaded {
            g.loaded = true;
            g.cfg = read_json(&self.dir.join(CONFIG_NAME)).unwrap_or_default();
            match read_json::<State>(&self.dir.join(STATE_NAME)).filter(|s| !s.salt.is_empty()) {
                Some(s) => g.state = s,
                // made in memory only: nothing is written until a command is screened, so a
                // device that has not set Lost & Found keeps no file of ours
                None => {
                    g.state = State {
                        salt: rand_hex(),
                        born: Some(Mark::now(&Stamp::now(0))),
                        ..State::default()
                    };
                }
            }
        }
        g
    }

    fn save_state(&self, g: &Inner) {
        write_json(&self.dir.join(STATE_NAME), &g.state);
    }

    pub fn queue_path(&self) -> PathBuf {
        self.dir.join(QUEUE_NAME)
    }

    fn msg_key(salt: &str, sender: &str, date: &str, text: &str) -> String {
        let mut h = Sha256::new();
        for part in [salt, sender, date, text] {
            h.update(part.as_bytes());
            h.update([0x1f]);
        }
        h.finalize()
            .iter()
            .take(16)
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Screen one message: `None` = not a command. Otherwise the verdict (evaluated once per
    /// message; a repeat gets the same one), and a good WHERE/OFF from a listed number queued.
    pub fn screen(
        &self,
        sender: &str,
        date: &str,
        text: &str,
        at: &Stamp,
    ) -> Option<(Parsed, Verdict)> {
        let p = parse(text)?;
        let mut g = self.lock();
        if !g.cfg.is_set() {
            return None;
        }
        let key = Self::msg_key(&g.state.salt, &number_digits(sender), date, text);
        if let Some(d) = g.state.done.iter().find(|d| d.k == key) {
            let v = if d.good { Verdict::Good } else { Verdict::Bad };
            return Some((p, v));
        }
        let baseline = g
            .state
            .born
            .as_ref()
            .is_some_and(|b| b.age(at).is_some_and(|a| a < BASELINE_S));
        let v = self.judge(&mut g, &p, sender, at, baseline);
        let good = v == Verdict::Good;
        g.state.done.push(Done {
            k: key.clone(),
            good,
        });
        let n = g.state.done.len();
        if n > MAX_DONE {
            g.state.done.drain(..n - MAX_DONE);
        }
        if good && !matches!(p.cmd, Cmd::Other) && !baseline {
            self.enqueue(Queued {
                key,
                cmd: match p.cmd {
                    Cmd::Off => "off",
                    Cmd::Lost => "lost",
                    Cmd::Flash => "flash",
                    _ => "where",
                }
                .into(),
                sender: number_digits(sender),
                at: Mark::now(at),
                st: "new".into(),
                out: String::new(),
            });
        }
        self.save_state(&g);
        Some((p, v))
    }

    fn judge(
        &self,
        g: &mut Inner,
        p: &Parsed,
        sender: &str,
        at: &Stamp,
        baseline: bool,
    ) -> Verdict {
        if baseline {
            return Verdict::Bad;
        }
        if g.state.lock.as_ref().is_some_and(|l| l.within(at, LOCK_S)) {
            return Verdict::Bad;
        }
        let listed =
            !g.cfg.hash.is_empty() && g.cfg.whitelist.iter().any(|n| same_number(n, sender));
        if !listed {
            g.state.denied += 1;
            return Verdict::Bad;
        }
        g.state.fails.retain(|f| f.within(at, 3600));
        let good = p
            .pin
            .as_deref()
            .is_some_and(|pin| ct_eq(pin_hash(&g.cfg.salt, pin).as_bytes(), g.cfg.hash.as_bytes()));
        if good {
            g.state.fails.clear();
            return Verdict::Good;
        }
        g.state.fails.push(Mark::now(at));
        if g.state.fails.len() >= FAILS {
            g.state.lock = Some(Mark::now(at));
            g.state.fails.clear();
        }
        Verdict::Bad
    }

    // the queue

    pub fn queue(&self) -> Vec<Queued> {
        std::fs::read_to_string(self.queue_path())
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn write_queue(&self, q: &[Queued]) {
        let n = q.len().saturating_sub(MAX_QUEUE);
        let text: String = q[n..]
            .iter()
            .filter_map(|e| serde_json::to_string(e).ok())
            .map(|l| format!("{l}\n"))
            .collect();
        if let Err(e) = luyaz_persist::write_private(
            &self.queue_path(),
            text.as_bytes(),
            luyaz_persist::Tier::Durable,
        ) {
            eprintln!("[lz] queue: {e}");
        }
    }

    fn enqueue(&self, e: Queued) {
        let mut q = self.queue();
        if q.iter().any(|x| x.key == e.key) {
            return;
        }
        q.push(e);
        self.write_queue(&q);
        WAKE.notify_one();
    }

    /// The next `new` command, marked `claimed` before it is handed out (at most once). One
    /// that is too old is marked `done` (`expired`) and skipped.
    pub fn claim(&self, at: &Stamp) -> Option<Queued> {
        let _g = self.lock();
        let mut q = self.queue();
        let mut hand = None;
        let mut changed = false;
        for e in q.iter_mut().filter(|e| e.st == "new") {
            changed = true;
            if e.at.age(at).is_some_and(|a| a <= MAX_AGE_S) {
                e.st = "claimed".into();
                hand = Some(e.clone());
                break;
            }
            e.st = "done".into();
            e.out = "expired".into();
        }
        if changed {
            self.write_queue(&q);
        }
        hand
    }

    pub fn finish(&self, key: &str, out: &str) {
        let _g = self.lock();
        let mut q = self.queue();
        if let Some(e) = q.iter_mut().find(|e| e.key == key) {
            e.st = "done".into();
            e.out = out.into();
            self.write_queue(&q);
        }
    }

    /// A reply may go out now (fewer than [`REPLIES_PER_HOUR`] in the last hour); counts it.
    pub fn take_reply(&self, at: &Stamp) -> bool {
        let mut g = self.lock();
        g.state.replies.retain(|r| r.within(at, 3600));
        if g.state.replies.len() >= REPLIES_PER_HOUR {
            return false;
        }
        g.state.replies.push(Mark::now(at));
        self.save_state(&g);
        true
    }

    // the settings

    /// Lost & Found is set up (a PIN and a number). Not yet: SMS text is left as it is, a
    /// changed card's alert goes out at once, no stranger is judged.
    pub fn configured(&self) -> bool {
        self.lock().cfg.is_set()
    }

    /// What the page shows: never the PIN or its hash.
    pub fn view(&self, at: &Stamp) -> Value {
        let g = self.lock();
        let locked = g.state.lock.as_ref().is_some_and(|l| l.within(at, LOCK_S));
        json!({
            "whitelist": g.cfg.whitelist,
            "pin_set": !g.cfg.hash.is_empty(),
            "locked": locked,
            "failed_recent": g.state.fails.iter().filter(|f| f.within(at, 3600)).count(),
            "denied": g.state.denied,
        })
    }

    /// Replace the list and/or the PIN. A new PIN also clears the lock and the fail count.
    pub fn set(&self, whitelist: Option<&[String]>, pin: Option<&str>) -> Result<(), &'static str> {
        let list = match whitelist {
            Some(w) => {
                let mut out = Vec::new();
                for n in w.iter().filter(|n| !n.trim().is_empty()) {
                    let c = clean_number(n).ok_or("invalid number")?;
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
                if out.len() > MAX_WHITELIST {
                    return Err("too many numbers");
                }
                Some(out)
            }
            None => None,
        };
        if pin.is_some_and(|p| !valid_pin(p)) {
            return Err("invalid pin");
        }
        let mut g = self.lock();
        let was_set = g.cfg.is_set();
        if let Some(l) = list {
            g.cfg.whitelist = l;
        }
        if let Some(p) = pin {
            g.cfg.salt = rand_hex();
            g.cfg.hash = pin_hash(&g.cfg.salt, p);
            g.state.fails.clear();
            g.state.lock = None;
            self.save_state(&g);
        }
        if !was_set && g.cfg.is_set() {
            // from now on commands count: what the store already holds is the baseline
            g.state.born = Some(Mark::now(&Stamp::now(0)));
            self.save_state(&g);
        }
        write_json(&self.dir.join(CONFIG_NAME), &g.cfg);
        Ok(())
    }

    /// The numbers replies go to (a command's own sender is used for answers; this is for the
    /// stranger-card warning).
    pub fn whitelist(&self) -> Vec<String> {
        self.lock().cfg.whitelist.clone()
    }
}

static GLOBAL: OnceLock<Lz> = OnceLock::new();

pub fn global() -> &'static Lz {
    GLOBAL.get_or_init(|| Lz::new(PathBuf::from(crate::state::host_path(DIR))))
}

// ── the exit ────────────────────────────────────────────────────────────────────────────────

/// Replace the text of every command in `items` (`sms.list_after` rows: `number`, `date`,
/// `content`) with its masked form, screening each against `lz`. `content` stays UCS-2 hex when
/// it was.
pub fn screen_items(lz: &Lz, items: &mut [Value], at: &Stamp) {
    for it in items.iter_mut() {
        let content = it["content"].as_str().unwrap_or("").to_string();
        let text = crate::sms_journal::text_of(&content);
        if parse(&text).is_none() {
            continue;
        }
        // only the inbox is checked (tags 0, 1: what the journal takes): a sent copy, a failed
        // send or a draft is masked and nothing more, no PIN check, no count, no queue
        let inbox = match it.get("tag") {
            None => true,
            Some(t) => matches!(
                t.as_i64()
                    .or_else(|| t.as_str().and_then(|s| s.trim().parse().ok())),
                Some(0 | 1)
            ),
        };
        if !inbox {
            if lz.configured() {
                let masked = mask_text(&text).unwrap_or_default();
                let hex = !content.is_empty() && text != content;
                it["content"] = json!(if hex { ucs2_hex(&masked) } else { masked });
            }
            continue;
        }
        let sender = it["number"].as_str().unwrap_or("").to_string();
        let date = it["date"].as_str().unwrap_or("").to_string();
        let masked = match lz.screen(&sender, &date, &text, at) {
            Some((p, v)) => mask(&p, v),
            None => continue,
        };
        let hex = !content.is_empty() && text != content;
        it["content"] = json!(if hex { ucs2_hex(&masked) } else { masked });
    }
}

pub fn ucs2_hex(s: &str) -> String {
    s.encode_utf16().map(|u| format!("{u:04X}")).collect()
}

/// For rows that are not screened (the `sms_list` block): hide a command's text.
pub fn mask_plain(text: String) -> String {
    mask_plain_with(global(), text)
}

fn mask_plain_with(lz: &Lz, text: String) -> String {
    if !lz.configured() {
        return text;
    }
    mask_text(&text).unwrap_or(text)
}

#[cfg(test)]
#[path = "lz_tests.rs"]
mod tests;
