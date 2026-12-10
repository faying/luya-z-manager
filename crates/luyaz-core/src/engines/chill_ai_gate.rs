//! The AI gate (`CHILL_AI_STRICT=1` in chill.env): AI's traffic only ever leaves through the region
//! 🤖 AI is set to. While it does not go through 🤖 AI — CHILL not running (crashed, hot, paused,
//! idle, switched off) or mihomo's mode not `rule` (`direct` and `global` skip the rules) — the AI
//! domains do not resolve, until the way out is checked to land in that region: the cellular exit
//! itself (a Taiwan SIM with 🤖 AI on 🇹🇼 台湾), or in global mode GLOBAL's node.
//!
//! chill.sh owns the block file and closes it in the same dnsmasq restart that hands DNS back
//! (`restore_dns`), so a stop never waits on this loop. This loop does the rest, from local reads
//! every [`TICK_S`]:
//! - what 🤖 AI is set to (asked from mihomo every [`SEL_S`] while it runs), kept in
//!   [`REGION_FILE`] for when it does not (default TW);
//! - which way AI goes now ([`way`]);
//! - when it is not 🤖 AI: the exit's country as the AI services see it ([`lookup`]: their own
//!   edges' `/cdn-cgi/trace`, [`AI_EDGES`], and a second geo database, [`GEO_DBS`], on the very
//!   addresses they saw; only with somebody connected, backing off; a definite elsewhere is asked
//!   again only after [`ELSEWHERE_S`] or a new route or region), [`judge`]d: at least two answers
//!   and every one the region. Then the verdict
//!   goes to [`OK_FILE`] (cellular: tied to this boot and the default route's interface and
//!   address, which a redial or another SIM changes) and the gate opens
//!   (`chill.sh ai-gate off`); anything else keeps it closed (`… on`).
//! - the last definite answer for this card in this country ([`Last`], [`LAST_FILE`], a day):
//!   a redial, a reboot or a mode switch carries it over to the new route at once, and the
//!   lookups run again behind it ([`REFRESH_S`]); an inconclusive one changes nothing.
//!
//! Two modes ([`Mode`], `/data/chill/ai-gate-mode`, `PUT /api/services/chill/ai-gate`):
//! `strict` (above) and `floor` (底线, for when CHILL is off altogether abroad): the same
//! lookups, but the exit only has to be somewhere AI is served — not in a list of countries
//! ([`UNSUPPORTED`]) — and the answers must agree. Unsure is closed in both.
//!
//! A manual allow ([`ok_manual`], `POST /api/services/chill/ai-gate/allow`): the owner's word that
//! this cellular link is fine for AI (the lookups misjudged it). The same line as a verdict but
//! `manual` in the fifth field: tied to this boot, this link and [`OK_S`], taken by both modes, never
//! asked again or overwritten by the loop; a mode change drops it (fail closed). Not for the GLOBAL
//! way (its verdict is in memory and asked through the node), and floor refuses it when every
//! answer agreed the exit is somewhere AI is not served.
//!
//! Not covered: a client with its own encrypted DNS, or one going to an address it already knows.

use luyaz_api::alerts::{clock::BootTime, deadline::Deadline};
use luyaz_api::chill as ch;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// chill.sh's `$AI_OK`: `v2 <boot> <from> <until> direct|floor|manual <iface> <ipv4> <CC>`.
pub const OK_FILE: &str = "/tmp/chill.ai-ok";
/// chill.sh's `$AI_BLOCK` (dnsmasq's conf-dir): there = closed.
pub const BLOCK_FILE: &str = "/tmp/dnsmasq.d/luyaz-ai-block.conf";
/// 🤖 AI's region as last seen (`TW`), for while mihomo is not there to ask.
pub const REGION_FILE: &str = "/data/chill/ai-region";
/// The gate's mode as last set (`strict` when missing): chill.sh reads it too.
pub const MODE_FILE: &str = "/data/chill/ai-gate-mode";
const CHILL_SH: &str = "/data/chill/chill.sh";
const DEFAULT_REGION: &str = "TW";
pub const TICK_S: u64 = 5;
/// 🤖 AI's selection and mihomo's real mode (the panel can change it without the mode file): asked
/// this often while CHILL runs. `/configs` is large, hence the slower one, and only with somebody
/// connected.
const SEL_S: u64 = 60;
const MODE_S: u64 = 600;
/// A verdict holds this long; it is asked again (gate still open) in its last [`RECHECK_S`].
pub const OK_S: u64 = 12 * 3600;
pub const RECHECK_S: u64 = 3600;
/// Retry after an inconclusive lookup: doubling from the first, capped.
const RETRY_MIN_S: u64 = 30;
const RETRY_MAX_S: u64 = 600;
/// After a definite elsewhere: the same route only this much later (a new route or region at once).
const ELSEWHERE_S: u64 = 6 * 3600;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// The AI services' own edges (IPv4 only, like the exit lookups): each answers with the address
/// it sees and the country it places it in (`ip=` / `loc=`), which is what the service itself goes
/// by. Asked there, not at a geo site: the carrier may send different destinations out of
/// different exits (12-05, CMI roaming: Cloudflare, OpenAI and Anthropic left through Singapore,
/// ip-api.com through Hong Kong), so only the AI hosts' answer says where AI lands. The device's
/// own resolver is the carrier's, not dnsmasq, so a closed gate does not hide these names.
pub const AI_EDGES: [&str; 3] = [
    "https://chatgpt.com/cdn-cgi/trace",
    "https://api.openai.com/cdn-cgi/trace",
    "https://api.anthropic.com/cdn-cgi/trace",
];
/// A second geo database, asked about each address the edges saw (`{ip}` filled in).
/// One source, asked in turn until one answers: ipinfo answered 429 (rate limited) on 12-06 from
/// CMI roaming in Mexico, and with the edges alone counting once the gate never opened.
pub const GEO_DBS: [&str; 3] = [
    "https://ipinfo.io/{ip}/json",
    "https://ipwho.is/{ip}",
    "https://api.country.is/{ip}",
];

/// The geo database's country for `ip`: the first of [`GEO_DBS`] that gives one.
pub fn geo_cc(ip: &str, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    GEO_DBS
        .iter()
        .find_map(|db| get(&db.replace("{ip}", ip)).and_then(|b| parse_cc(&b)))
}
pub(crate) const MIXED_PORT: u16 = 7894;
const GLOBAL_GROUP: &str = "GLOBAL";

/// Which way AI's traffic leaves now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// through 🤖 AI: nothing to do
    Ai,
    /// straight out of the cellular link (CHILL not running, or mode `direct`)
    Cellular,
    /// through GLOBAL's node (mode `global`)
    Global,
}

pub fn way(running: bool, mode: &str) -> Way {
    match (running, mode) {
        (false, _) => Way::Cellular,
        (true, "direct") => Way::Cellular,
        (true, "global") => Way::Global,
        _ => Way::Ai,
    }
}

/// mihomo's mode as the mode file should say it, when it does not already (None: leave it).
pub fn mode_to_save<'a>(file: &str, api: Option<&'a str>) -> Option<&'a str> {
    let api = api.filter(|m| matches!(*m, "rule" | "global" | "direct"))?;
    let file = if file.is_empty() { "rule" } else { file };
    (api != file).then_some(api)
}

/// 🤖 AI's member → its country code.
pub fn region_code(group: &str) -> Option<&'static str> {
    [
        ("台湾", "TW"),
        ("日本", "JP"),
        ("新加坡", "SG"),
        ("美国", "US"),
    ]
    .into_iter()
    .find(|(name, _)| group.contains(name))
    .map(|(_, cc)| cc)
}

/// A country code out of one lookup's answer: Cloudflare's `loc=TW` line, or JSON's
/// `countryCode` / `country_code` / `country`. Two capital letters or nothing.
pub fn parse_cc(body: &str) -> Option<String> {
    let cc = if let Ok(v) = serde_json::from_str::<Value>(body) {
        if v["status"] == "fail" {
            return None;
        }
        ["countryCode", "country_code", "country"]
            .iter()
            .find_map(|k| v[*k].as_str().map(str::to_owned))?
    } else {
        body.lines()
            .find_map(|l| l.trim().strip_prefix("loc="))?
            .to_owned()
    };
    // two capitals, and not one of the services' "no answer" codes (Cloudflare's XX, Tor's T1 is
    // not two capitals, MaxMind's A1/A2 neither; ZZ and the regional EU/AP are not countries)
    (cc.len() == 2
        && cc.bytes().all(|b| b.is_ascii_uppercase())
        && !matches!(cc.as_str(), "XX" | "ZZ" | "EU" | "AP"))
    .then_some(cc)
}

/// An edge's trace: (the IPv4 address it saw, its country code).
pub fn parse_trace(body: &str) -> Option<(String, String)> {
    let ip = body.lines().find_map(|l| l.trim().strip_prefix("ip="))?;
    ip.parse::<std::net::Ipv4Addr>().ok()?;
    Some((ip.to_owned(), parse_cc(body)?))
}

/// The answers to judge: every edge's country, then the geo database's for each address the
/// edges saw (once each). The two kinds are independent sources; without the second, the edges'
/// countries count once each ([`judge`]'s two answers must not be one source said three times),
/// so agreeing edges alone are too few and a disagreeing one still says no.
pub fn answers(
    edges: &[Option<(String, String)>],
    db: impl Fn(&str) -> Option<String>,
) -> Vec<Option<String>> {
    let mut ips: Vec<&str> = Vec::new();
    for (ip, _) in edges.iter().flatten() {
        if !ips.contains(&ip.as_str()) {
            ips.push(ip);
        }
    }
    let db_said: Vec<Option<String>> = ips.iter().map(|ip| db(ip)).collect();
    let mut out: Vec<Option<String>> = Vec::new();
    for (_, cc) in edges.iter().flatten() {
        let seen = Some(cc.clone());
        if db_said.iter().any(Option::is_some) || !out.contains(&seen) {
            out.push(seen);
        }
    }
    out.extend(db_said.into_iter().filter(Option::is_some));
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allowed,
    /// some service placed the exit elsewhere
    Other(String),
    /// fewer than two answers
    Unknown,
}

/// Every answer the region and at least two of them; one other answer is enough to say no.
pub fn judge(answers: &[Option<String>], region: &str) -> Verdict {
    let got: Vec<&String> = answers.iter().flatten().collect();
    if let Some(o) = got.iter().find(|c| c.as_str() != region) {
        return Verdict::Other((*o).clone());
    }
    if got.len() >= 2 {
        Verdict::Allowed
    } else {
        Verdict::Unknown
    }
}

/// How the gate judges a direct exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// the exit must be 🤖 AI's region
    #[default]
    Strict,
    /// the exit must not be somewhere AI is not served ([`UNSUPPORTED`]); answers must agree
    Floor,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Strict => "strict",
            Mode::Floor => "floor",
        }
    }

    /// `strict` or `floor` exactly.
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "strict" => Some(Mode::Strict),
            "floor" => Some(Mode::Floor),
            _ => None,
        }
    }

    /// The mode file's text; anything else reads as strict (the safe one).
    pub fn from_file(text: &str) -> Mode {
        Mode::parse(text.trim()).unwrap_or_default()
    }

    /// The mode kept on this host ([`MODE_FILE`]).
    pub fn read() -> Mode {
        Mode::from_file(&read(MODE_FILE))
    }
}

/// The mode kept in this file (strict when it is missing or unreadable).
pub fn mode_at(file: &std::path::Path) -> Mode {
    Mode::from_file(&std::fs::read_to_string(file).unwrap_or_default())
}

/// Set the mode (files at the paths given: the host's own, or a test's) and drop the old verdict at once: a verdict is for the mode it was made in, and
/// chill.sh must not trust it at the next stop. Errors only when the file cannot be written.
pub(crate) fn set_mode_in(
    mode_file: &std::path::Path,
    ok_file: &std::path::Path,
    mode: Mode,
) -> Result<(), String> {
    crate::api::ops::atomic_write(mode_file, format!("{}\n", mode.as_str()).as_bytes())
        .map_err(|e| format!("cannot write {MODE_FILE}: {e}"))?;
    let _ = std::fs::remove_file(ok_file);
    Ok(())
}

/// Where AI is not served, by country code (floor mode closes on these): the territories that
/// none of OpenAI, Anthropic and Google serve, plus mainland China, Hong Kong and Macau. Fixed
/// here, never fetched.
///
/// Read 2026-12-04 from the providers' own pages (country → ISO alpha-2): OpenAI
/// <https://developers.openai.com/api/docs/supported-countries>, Anthropic
/// <https://www.anthropic.com/supported-countries>, Google Gemini
/// <https://ai.google.dev/gemini-api/docs/available-regions>. On none of the three: BY CN CU HK
/// IR KP MO RU SX. SX (Sint Maarten) is left out, since Anthropic counts a listed country's
/// territories as served; SY is in, as the owner named it (OpenAI and Anthropic do not list it;
/// Google's page does). Each entry: code, 中文名, English name.
pub const UNSUPPORTED: &[(&str, &str, &str)] = &[
    ("CN", "中国大陆", "mainland China"),
    ("HK", "香港", "Hong Kong"),
    ("MO", "澳门", "Macau"),
    ("RU", "俄罗斯", "Russia"),
    ("BY", "白俄罗斯", "Belarus"),
    ("IR", "伊朗", "Iran"),
    ("KP", "朝鲜", "North Korea"),
    ("CU", "古巴", "Cuba"),
    ("SY", "叙利亚", "Syria"),
];

/// The unsupported place a code names, if it does.
pub fn unsupported(cc: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    UNSUPPORTED.iter().find(|u| u.0 == cc)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FloorVerdict {
    /// at least two answers, all one country, served
    Allowed(String),
    /// some service placed the exit where AI is not served
    Unsupported(String),
    /// at least two answers that do not name one country (nothing unsupported among them)
    Conflict,
    /// fewer than two answers
    Unknown,
}

/// Floor: an unsupported answer is a no (as strict's one other answer); otherwise at least two
/// answers that all name the same country.
pub fn judge_floor(answers: &[Option<String>]) -> FloorVerdict {
    let got: Vec<&String> = answers.iter().flatten().collect();
    if let Some(u) = got.iter().find(|c| unsupported(c).is_some()) {
        return FloorVerdict::Unsupported((*u).clone());
    }
    if got.len() < 2 {
        return FloorVerdict::Unknown;
    }
    if got.iter().any(|c| *c != got[0]) {
        return FloorVerdict::Conflict;
    }
    FloorVerdict::Allowed(got[0].clone())
}

/// The cellular verdict line chill.sh reads ([`OK_FILE`]). Strict's has `direct` in the fifth
/// field and the region at the end; floor's has `floor` there and the country the lookups found,
/// which strict's reader (and an older chill.sh) does not take.
pub fn ok_line(issued: BootTime, route_key: &str, mode: Mode, cc: &str) -> Option<String> {
    ok_line_for(issued, route_key, mode, cc, OK_S)
}

/// [`ok_line`] holding `secs` (one carried over from [`Last`] ends with it).
pub fn ok_line_for(
    issued: BootTime,
    route_key: &str,
    mode: Mode,
    cc: &str,
    secs: u64,
) -> Option<String> {
    let d = Deadline::new(issued, secs)?;
    let tag = match mode {
        Mode::Strict => "direct",
        Mode::Floor => "floor",
    };
    Some(format!(
        "{} {tag} {route_key} {cc}\n",
        d.encode().trim_end()
    ))
}

/// [`OK_FILE`] still says yes for this route (and, strict, region; floor, a served country) in
/// this mode: the deadline left, if so. A strict line (the exit is 🤖 AI's region) also holds
/// for floor when that region is served.
pub fn ok_left(
    text: &str,
    now: Option<&BootTime>,
    route_key: &str,
    mode: Mode,
    region: &str,
) -> Option<u64> {
    let f: Vec<&str> = text.split_ascii_whitespace().collect();
    if f.len() != 8 || format!("{} {}", f[5], f[6]) != route_key {
        return None;
    }
    let fits = match (mode, f[4]) {
        (Mode::Strict, "direct") => f[7] == region,
        (Mode::Floor, "direct") => unsupported(f[7]).is_none(),
        (Mode::Floor, "floor") => unsupported(f[7]).is_none(),
        // a manual allow is not a verdict: [`ok_manual`]
        _ => false,
    };
    if !fits {
        return None;
    }
    let d = Deadline::decode(&f[..4].join(" "))?;
    let now = now?;
    d.active(Some(now)).then(|| d.until - now.seconds)
}

/// The manual allow's line: as [`ok_line`]'s, `manual` in the fifth field and `-` for the country
/// (nothing was checked). chill.sh before 1.4.0 does not take it (closed at its next stop).
pub fn manual_line(issued: BootTime, route_key: &str) -> Option<String> {
    let d = Deadline::new(issued, OK_S)?;
    Some(format!("{} manual {route_key} -\n", d.encode().trim_end()))
}

/// [`OK_FILE`] holds a manual allow for this route in this boot: the seconds left, if so.
pub fn ok_manual(text: &str, now: Option<&BootTime>, route_key: &str) -> Option<u64> {
    let f: Vec<&str> = text.split_ascii_whitespace().collect();
    if f.len() != 8 || f[4] != "manual" || format!("{} {}", f[5], f[6]) != route_key {
        return None;
    }
    let d = Deadline::decode(&f[..4].join(" "))?;
    let now = now?;
    d.active(Some(now)).then(|| d.until - now.seconds)
}

/// Whether a manual allow may be written now, from the gate as shown ([`view`]) and the route key:
/// the line to write, or (HTTP status, why). Off, not the cellular way, already open (a stale
/// confirm must not swap a checked verdict for an unchecked one), no route, or floor with every
/// answer agreeing on a place AI is not served: refused.
pub fn allow_line(
    shown: &Value,
    route_key: &str,
    now: Option<BootTime>,
) -> Result<String, (u16, &'static str)> {
    if !shown.is_object() {
        return Err((409, "the AI gate is off"));
    }
    if shown["way"] != "cellular" {
        return Err((409, "AI is not going straight out of the cellular link"));
    }
    if shown["open"] == true {
        return Err((409, "AI is not blocked"));
    }
    if shown["mode"] == "floor" && shown["why"] == "unsupported" {
        return Err((409, "every lookup placed the exit where AI is not served"));
    }
    if route_key.is_empty() || route_key.ends_with(' ') {
        return Err((409, "no cellular route"));
    }
    now.and_then(|n| manual_line(n, route_key))
        .ok_or((500, "cannot read the boot clock"))
}

/// The manual allow's text in the OK file, or nothing.
fn is_manual(text: &str) -> bool {
    text.split_ascii_whitespace().nth(4) == Some("manual")
}

// ── the last answer, across redials and reboots ─────────────────────────────

/// The last definite answer for this card in this country ([`Last`]), in /data. A cellular
/// verdict line ([`OK_FILE`]) is tied to one boot and one address, so a redial, a reboot or a
/// strict ↔ floor switch used to shut AI until the lookups came back clean, which on a weak link
/// can take many minutes (12-06, the owner: "use the last day's answer, update it slowly"). Now
/// such a change carries the last answer over at once (a new line for the new route) and the
/// lookups run again behind it: an inconclusive one leaves the gate as it is, only a definite
/// elsewhere shuts it. Another card (ICCID or IMSI) or another serving country (MCC) does not
/// take it: asked first, as before.
pub const LAST_FILE: &str = "/data/chill/ai-last.json";
/// The last answer stands this long after it was found.
pub const LAST_S: u64 = 24 * 3600;
/// While AI is let out on an answer, it is asked again this often (and after a new route), in
/// the background; a failed ask waits as long again.
pub const REFRESH_S: u64 = 3 * 3600;
/// The device clock is local time: crossing a zone inside one country steps it back up to a few
/// hours. A wall time this far before the answer's still counts (as no time passed).
const ZONE_SLACK_S: i64 = 6 * 3600;
/// The sentinel's clock evidence: wall time is only stamped and compared once it settled.
const CLOCK_OK: &str = "/tmp/luyaz/clock-ok";

/// Where the cellular link is now: the card's identity (a salted hash of the IMSI, as the SMS
/// journal keys cards: nothing raw in the file; not the ICCID, which can come late for the same
/// card, while a multi-IMSI card's other IMSI is another identity) and the serving country.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Here {
    pub sim: String,
    pub mcc: i64,
}

impl Here {
    pub fn new(salt: &[u8], imsi: &str, mcc: i64) -> Option<Here> {
        (salt.len() >= 16 && !imsi.is_empty() && mcc > 0).then(|| Here {
            sim: crate::sms_journal::sim_key(salt, imsi),
            mcc,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Last {
    pub sim: String,
    pub mcc: i64,
    /// the countries the answers gave (each once, sorted)
    pub seen: Vec<String>,
    /// how many answers there were
    pub n: usize,
    /// when: this boot's clock, and the wall clock if it had settled
    pub boot_id: String,
    pub boot_s: u64,
    pub wall: Option<i64>,
}

impl Last {
    pub fn new(here: &Here, answers: &[Option<String>], at: &BootTime, wall: Option<i64>) -> Last {
        let mut seen: Vec<String> = answers.iter().flatten().cloned().collect();
        seen.sort();
        seen.dedup();
        Last {
            sim: here.sim.clone(),
            mcc: here.mcc,
            seen,
            n: answers.iter().flatten().count(),
            boot_id: at.boot_id.clone(),
            boot_s: at.seconds,
            wall,
        }
    }

    /// Seconds since it was found, if it is for here: the same boot's clock, else the settled
    /// wall clock (`wall`: None while it has not settled; then unknown, not carried).
    pub fn age(&self, here: &Here, now: &BootTime, wall: Option<i64>) -> Option<u64> {
        if self.sim != here.sim || self.mcc != here.mcc {
            return None;
        }
        if self.boot_id == now.boot_id {
            return now.seconds.checked_sub(self.boot_s);
        }
        let (a, w) = (self.wall?, wall?);
        (w + ZONE_SLACK_S >= a).then(|| (w - a).max(0) as u64)
    }

    /// The country to let AI out on in this mode (and region), if the answer allows it there:
    /// what [`judge`] / [`judge_floor`] said yes to.
    pub fn allows(&self, mode: Mode, region: &str) -> Option<&str> {
        let [cc] = self.seen.as_slice() else {
            return None;
        };
        let ok = self.n >= 2
            && match mode {
                Mode::Strict => cc == region,
                Mode::Floor => unsupported(cc).is_none(),
            };
        ok.then_some(cc.as_str())
    }

    /// The verdict line to carry it over to `route_key`, for what is left of [`LAST_S`].
    pub fn carry(
        &self,
        here: &Here,
        now: &BootTime,
        wall: Option<i64>,
        route_key: &str,
        mode: Mode,
        region: &str,
    ) -> Option<String> {
        let left = LAST_S.checked_sub(self.age(here, now, wall)?)?;
        let cc = self.allows(mode, region)?;
        (left > 0).then(|| ok_line_for(now.clone(), route_key, mode, cc, left))?
    }
}

/// Whether the cellular way asks now. `left`: the line's seconds (None: shut); `fresh`: an ask
/// for this route went out less than [`REFRESH_S`] ago. Shut: whenever the retry allows. Open:
/// in the line's last [`RECHECK_S`] or once per route and [`REFRESH_S`], and then too only as the
/// retry allows (a weak link must not send lookups every tick).
pub fn should_ask(left: Option<u64>, fresh: bool, due: bool) -> bool {
    due && left.is_none_or(|l| l <= RECHECK_S || !fresh)
}

/// When to ask again after an inconclusive (or negative) answer.
#[derive(Debug, Default)]
pub struct Retry {
    key: String,
    next: u64,
    gap: u64,
}

impl Retry {
    /// A lookup may go out now for `key` (a new key goes at once).
    pub fn due(&self, key: &str, now: u64) -> bool {
        self.key != key || now >= self.next
    }

    pub fn failed(&mut self, key: &str, now: u64) {
        if self.key != key {
            self.gap = 0;
        }
        self.gap = (self.gap * 2).clamp(RETRY_MIN_S, RETRY_MAX_S);
        self.key = key.to_owned();
        self.next = now + self.gap;
    }

    /// A definite elsewhere: hold for [`ELSEWHERE_S`].
    pub fn elsewhere(&mut self, key: &str, now: u64) {
        self.key = key.to_owned();
        self.gap = 0;
        self.next = now + ELSEWHERE_S;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

// ── what the screens see ────────────────────────────────────────────────────

fn shown() -> &'static Mutex<Value> {
    static S: OnceLock<Mutex<Value>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Value::Null))
}

/// `services.chill.ai_gate`: null when the gate is off, else
/// `{mode: "strict"|"floor", region, way: "ai"|"cellular"|"global", open, seen, why, seen_name,
/// seen_name_en, checked_at, manual, manual_left}` (`manual`: open by the owner's manual allow, not
/// a lookup, `manual_left` its seconds left; the rest still says what the last lookup found) (`seen`: the country the last lookup found, `why`: while closed and
/// the lookups were not clean, `"unsupported"` (`seen` is where AI is not served), `"conflict"`
/// (the answers differ), `"unknown"` (too few answers) or, strict, `"elsewhere"` (`seen` is not the
/// region); `checked_at`: unix seconds).
pub fn view() -> Value {
    shown().lock().map(|v| v.clone()).unwrap_or(Value::Null)
}

// ── the loop ────────────────────────────────────────────────────────────────

struct Gate {
    region: String,
    sel_at: Option<u64>,
    mode_at: Option<u64>,
    file_mode: String,
    retry: Retry,
    /// GLOBAL's verdict: (node, until uptime)
    global_ok: Option<(String, u64)>,
    seen: Option<String>,
    /// why the last lookup closed it (see [`view`]); None while it was clean or none was made
    why: Option<&'static str>,
    checked_at: Option<u64>,
    mode: Mode,
    /// a manual allow holds for this link: its seconds left (cellular way only)
    manual_left: Option<u64>,
    /// the last ask on the cellular way while open: (its retry key, unix seconds)
    asked: Option<(String, u64)>,
    /// the last ask's answers when it was definite (to keep as [`Last`])
    definite: Option<Vec<Option<String>>>,
}

fn host(p: &str) -> PathBuf {
    PathBuf::from(crate::state::host_path(p))
}

fn read(p: &str) -> String {
    std::fs::read_to_string(host(p)).unwrap_or_default()
}

/// Where the cellular link is now ([`Here`]), from u60d's SIM and signal blocks (fresh only:
/// unknown carries nothing over and keeps nothing).
fn here_now(hub: &crate::block::Hub) -> Option<Here> {
    let sim = hub.view("sim").filter(|v| !v.stale)?;
    let mcc = hub.view("signal").filter(|v| !v.stale)?.data["serving_mcc"].as_i64()?;
    let salt = std::fs::read(host(crate::sms_journal::SALT_PATH)).ok()?;
    Here::new(&salt, sim.data["imsi"].as_str().unwrap_or(""), mcc)
}

/// The wall clock once the sentinel says it settled (else None: not stamped, not compared).
fn wall_settled(now: Option<&BootTime>) -> Option<i64> {
    let wall = luyaz_api::alerts::now();
    luyaz_api::clock::evidence_settled(&read(CLOCK_OK), now, wall).then_some(wall)
}

fn last_read() -> Option<Last> {
    serde_json::from_str(&read(LAST_FILE)).ok()
}

/// The cellular default route's key (`iface IPv4`), when there is one with an address.
fn cellular_key() -> Option<String> {
    let route = std::fs::read_to_string(host("/proc/net/route")).unwrap_or_default();
    let key = crate::api::exits::route_key(&route, crate::api::exits::ipv4_of);
    (!key.is_empty() && !key.ends_with(' ')).then_some(key)
}

fn last_write(l: &Last) {
    if let Ok(b) = serde_json::to_vec(l) {
        let _ = crate::api::ops::atomic_write(&host(LAST_FILE), &b);
    }
}

/// dnsmasq's running config (written at its every start) as chill.sh's apply_dns leaves it.
const DNSMASQ_CONF: &str = "/var/etc/dnsmasq.conf.lan_dns";

/// DNS goes to mihomo now: what decides whether AI can leave any other way (its answers are fake
/// addresses only mihomo's TUN routes). chill.state lags both ways (written after apply_dns, not
/// rewritten by every flush); it is only the fallback when dnsmasq's config cannot be read.
pub fn dns_on_mihomo(conf: &str) -> bool {
    conf.lines().any(|l| l.trim() == "server=127.0.0.1")
}

pub(crate) fn chill_running() -> bool {
    match std::fs::read_to_string(host(DNSMASQ_CONF)) {
        Ok(conf) => dns_on_mihomo(&conf),
        Err(_) => serde_json::from_str::<Value>(&read(ch::CHILL_STATE))
            .is_ok_and(|v| v["state"] == "running"),
    }
}

fn mihomo_get(secret: &str, path: &str) -> Option<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .build()
        .into();
    let mut req = agent.get(format!("http://127.0.0.1:9999{path}"));
    if !secret.is_empty() {
        req = req.header("Authorization", format!("Bearer {secret}"));
    }
    req.call()
        .ok()
        .filter(|r| r.status().as_u16() < 400)
        .and_then(|mut r| r.body_mut().read_json::<Value>().ok())
}

/// GLOBAL's selection followed down to a node.
fn global_node(secret: &str) -> Option<String> {
    let mut at = GLOBAL_GROUP.to_owned();
    for _ in 0..4 {
        let v = mihomo_get(secret, &format!("/proxies/{}", ch::enc(&at)))?;
        match v["now"].as_str() {
            Some(n) if !n.is_empty() && n != at => at = n.to_owned(),
            _ => break,
        }
    }
    Some(at)
}

/// The answers to judge ([`answers`]), through mihomo's mixed port when `proxy`.
fn lookup(proxy: bool) -> Vec<Option<String>> {
    let proxy = proxy
        .then(|| ureq::Proxy::new(&format!("http://127.0.0.1:{MIXED_PORT}")).ok())
        .flatten();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(LOOKUP_TIMEOUT))
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .proxy(proxy)
        .build()
        .into();
    let get = |url: &str| {
        agent
            .get(url)
            .header("User-Agent", "curl/8")
            .call()
            .ok()
            .and_then(|mut r| r.body_mut().read_to_string().ok())
    };
    let edges: Vec<Option<(String, String)>> = AI_EDGES
        .iter()
        .map(|url| get(url).and_then(|b| parse_trace(&b)))
        .collect();
    answers(&edges, |ip| geo_cc(ip, |url| get(url)))
}

/// `chill.sh ai-gate on|off`, at most 30 s.
fn set_gate(close: bool) {
    let arg = if close { "on" } else { "off" };
    let child = std::process::Command::new("sh")
        .arg(host(CHILL_SH))
        .args(["ai-gate", arg])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        eprintln!("[ai-gate] chill.sh ai-gate {arg}: could not start");
        return;
    };
    for _ in 0..300 {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    eprintln!("[ai-gate] chill.sh ai-gate {arg}: timed out");
}

impl Gate {
    fn tick(&mut self, hub: &crate::block::Hub) {
        let env = read(ch::CHILL_ENV);
        let closed = host(BLOCK_FILE).exists();
        if ch::env_var(&env, "CHILL_AI_STRICT") != "1" {
            if closed {
                set_gate(false);
            }
            *shown().lock().unwrap_or_else(|e| e.into_inner()) = Value::Null;
            self.retry.reset();
            return;
        }
        let secret = ch::env_var(&env, "CHILL_SECRET");
        let t = luyaz_netwatch::now_unix();
        let running = chill_running();
        let mode = Mode::read();
        let mode_changed = mode != self.mode;
        if mode_changed {
            eprintln!("[ai-gate] mode {} → {}", self.mode.as_str(), mode.as_str());
            // a verdict (and what was learned from it) was for the other mode
            let _ = std::fs::remove_file(host(OK_FILE));
            let tightened = mode == Mode::Strict;
            self.mode = mode;
            self.retry.reset();
            self.global_ok = None;
            self.seen = None;
            self.why = None;
            // strict closes first, and opens again only on its own verdict
            if tightened && !closed && way(running, read(ch::CHILL_MODE_FILE).trim()) != Way::Ai {
                set_gate(true);
            }
        }
        let closed = host(BLOCK_FILE).exists();
        let saved = read(REGION_FILE);
        self.region = match saved.trim() {
            cc @ ("TW" | "JP" | "SG" | "US") => cc,
            _ => DEFAULT_REGION,
        }
        .to_owned();
        if !running {
            self.sel_at = None;
            self.mode_at = None;
        } else if self.sel_at.is_none_or(|a| t.saturating_sub(a) >= SEL_S) {
            self.sel_at = Some(t);
            let sel = mihomo_get(&secret, &format!("/proxies/{}", ch::enc(ch::AI_GROUP)));
            if let Some(cc) = sel
                .as_ref()
                .and_then(|v| v["now"].as_str())
                .and_then(region_code)
                && cc != self.region
            {
                eprintln!("[ai-gate] 🤖 AI now on {cc} (was {})", self.region);
                let _ =
                    crate::api::ops::atomic_write(&host(REGION_FILE), format!("{cc}\n").as_bytes());
                self.region = cc.to_owned();
                // a verdict was for the old region: chill.sh must not trust it at the next stop
                // (a manual allow was for the link, not the region)
                if !is_manual(&read(OK_FILE)) {
                    let _ = std::fs::remove_file(host(OK_FILE));
                }
                self.global_ok = None;
            }
        }
        let file_mode = read(ch::CHILL_MODE_FILE).trim().to_owned();
        // our own switches write the mode file first: ask mihomo again at once when it changes
        if self.file_mode != file_mode {
            self.file_mode = file_mode.clone();
            self.mode_at = None;
        }
        let clients = hub
            .view("clients")
            .filter(|v| !v.stale)
            .and_then(|v| v.data["total"].as_i64());
        // unknown is somebody (as in chill_idle)
        let somebody = clients.is_none_or(|n| n > 0);
        if running && somebody && self.mode_at.is_none_or(|a| t.saturating_sub(a) >= MODE_S) {
            self.mode_at = Some(t);
            let api =
                mihomo_get(&secret, "/configs").and_then(|v| v["mode"].as_str().map(str::to_owned));
            // a switch from the panel does not write the mode file: write it as chill.sh's
            // save_mode would, so chill.sh's minute tick and this loop read the same mode
            if let Some(m) = mode_to_save(&file_mode, api.as_deref()) {
                eprintln!("[ai-gate] mihomo's mode is {m} (mode file said {file_mode:?})");
                // not through the core's exit route (that writes the file first): the dashboard
                // (zashboard behind luyaz-web) or something on the controller itself
                crate::api::chill_who::record(
                    &crate::state::host_path(""),
                    luyaz_api::alerts::now(),
                    "mode",
                    m,
                    "seen on mihomo",
                    "not through the core (dashboard or controller)",
                );
                let _ = crate::api::ops::atomic_write(
                    &host(ch::CHILL_MODE_FILE),
                    format!("{m}\n").as_bytes(),
                );
                self.file_mode = m.to_owned();
            }
        }
        let mode = self.file_mode.clone();
        let w = way(running, &mode);
        self.manual_left = None;
        let here = if w == Way::Global {
            None
        } else {
            here_now(hub)
        };
        let open = match w {
            // Opening for rule mode is chill.sh's alone (apply_dns, its minute tick), in the same
            // dnsmasq restart that puts DNS on mihomo.
            Way::Ai => {
                self.retry.reset();
                self.global_ok = None;
                // keep the line for the cellular link current, so chill.sh's stop (restore_dns)
                // does not shut AI on a redial it has not seen checked
                if let Some(key) = cellular_key() {
                    self.carry(&key, here.as_ref());
                }
                !closed
            }
            Way::Cellular => self.cellular(t, somebody, here.as_ref()),
            Way::Global => self.global(t, somebody, &secret),
        };
        // Closing after the lookups (seconds): chill.sh may have taken DNS over and opened in the
        // meantime (10-24 on u60g). Skipping is safe: chill.sh closes by itself whenever it hands
        // DNS back.
        let overtaken = !open && way(chill_running(), read(ch::CHILL_MODE_FILE).trim()) == Way::Ai;
        if open == closed && !overtaken {
            set_gate(!open);
            eprintln!(
                "[ai-gate] {} ({w:?}, region {}, seen {:?})",
                if open { "open" } else { "closed" },
                self.region,
                self.seen
            );
        }
        let way_s = match w {
            Way::Ai => "ai",
            Way::Cellular => "cellular",
            Way::Global => "global",
        };
        let named = self.seen.as_deref().and_then(unsupported);
        *shown().lock().unwrap_or_else(|e| e.into_inner()) = json!({
            "mode": self.mode.as_str(),
            "region": self.region, "way": way_s, "open": open,
            "seen": self.seen,
            // only said while it is shut: an open gate has nothing to explain
            "why": if open { None } else { self.why },
            "seen_name": named.map(|u| u.1),
            "seen_name_en": named.map(|u| u.2),
            "checked_at": self.checked_at,
            "manual": self.manual_left.is_some() && open,
            "manual_left": self.manual_left.filter(|_| open),
        });
    }

    /// Ask, judge, remember. Some(true) allowed, Some(false) elsewhere (held for a long while),
    /// None unknown or contradicting (asked again after a back-off).
    fn ask(&mut self, key: &str, t: u64, proxy: bool) -> Option<bool> {
        let answers = lookup(proxy);
        self.checked_at = Some(t);
        self.definite = None;
        if self.mode == Mode::Floor {
            let v = judge_floor(&answers);
            if matches!(v, FloorVerdict::Allowed(_) | FloorVerdict::Unsupported(_)) {
                self.definite = Some(answers.clone());
            }
            eprintln!("[ai-gate] {key}: {answers:?} → {v:?} (floor)");
            return match v {
                FloorVerdict::Allowed(cc) => {
                    self.seen = Some(cc);
                    self.why = None;
                    self.retry.reset();
                    Some(true)
                }
                FloorVerdict::Unsupported(cc) => {
                    self.seen = Some(cc);
                    self.why = Some("unsupported");
                    self.retry.elsewhere(key, t);
                    Some(false)
                }
                FloorVerdict::Conflict => {
                    self.seen = None;
                    self.why = Some("conflict");
                    self.retry.failed(key, t);
                    None
                }
                FloorVerdict::Unknown => {
                    self.why = Some("unknown");
                    self.retry.failed(key, t);
                    None
                }
            };
        }
        let v = judge(&answers, &self.region);
        if v != Verdict::Unknown {
            self.definite = Some(answers.clone());
        }
        match &v {
            Verdict::Allowed => {
                self.seen = Some(self.region.clone());
                self.why = None;
            }
            Verdict::Other(cc) => {
                self.seen = Some(cc.clone());
                self.why = Some("elsewhere");
            }
            Verdict::Unknown => self.why = Some("unknown"),
        }
        eprintln!(
            "[ai-gate] {key}: {answers:?} → {v:?} (region {})",
            self.region
        );
        match v {
            Verdict::Allowed => {
                self.retry.reset();
                Some(true)
            }
            Verdict::Other(_) => {
                self.retry.elsewhere(key, t);
                Some(false)
            }
            Verdict::Unknown => {
                self.retry.failed(key, t);
                None
            }
        }
    }

    /// No line for this route (and no manual allow), but [`Last`] lets AI out here: write the line
    /// for this route from it. The seconds the line has left after, and whether it was just written.
    fn carry(&mut self, key: &str, here: Option<&Here>) -> Option<(u64, bool)> {
        let now = BootTime::read();
        let text = read(OK_FILE);
        if ok_manual(&text, now.as_ref(), key).is_some() {
            return None;
        }
        if let Some(l) = ok_left(&text, now.as_ref(), key, self.mode, &self.region) {
            return Some((l, false));
        }
        let (here, now) = (here?, now?);
        let wall = wall_settled(Some(&now));
        let last = last_read()?;
        let line = last.carry(here, &now, wall, key, self.mode, &self.region)?;
        crate::api::ops::atomic_write(&host(OK_FILE), line.as_bytes()).ok()?;
        let age = last.age(here, &now, wall).unwrap_or(0);
        eprintln!(
            "[ai-gate] {key}: the last answer ({:?}, {} min ago) carried over",
            last.seen,
            age / 60
        );
        self.seen = last.allows(self.mode, &self.region).map(str::to_owned);
        self.why = None;
        self.checked_at = Some(luyaz_netwatch::now_unix().saturating_sub(age));
        ok_left(&read(OK_FILE), Some(&now), key, self.mode, &self.region).map(|l| (l, true))
    }

    fn cellular(&mut self, t: u64, somebody: bool, here: Option<&Here>) -> bool {
        self.global_ok = None;
        let Some(key) = cellular_key() else {
            return false;
        };
        let now = BootTime::read();
        // the owner's manual allow: open, nothing asked, nothing overwritten
        if let Some(l) = ok_manual(&read(OK_FILE), now.as_ref(), &key) {
            self.manual_left = Some(l);
            return true;
        }
        // this route's line, or the last answer carried over to it: open in this very tick, and
        // asked again from the next (a lookup now would hold a shut gate for its timeouts)
        let left = match self.carry(&key, here) {
            Some((_, true)) => return true,
            c => c.map(|(l, _)| l),
        };
        // the mode is in the key: a hold from strict (a definite elsewhere, 6 h) is no reason to
        // wait in floor
        let rkey = format!("{key} {} {}", self.region, self.mode.as_str());
        // open: asked again in the background, after a new route or REFRESH_S (failed or not);
        // shut: as often as the retry allows
        let fresh = self
            .asked
            .as_ref()
            .is_some_and(|(k, at)| *k == rkey && t.saturating_sub(*at) < REFRESH_S);
        let want_ask = should_ask(left, fresh, self.retry.due(&rkey, t));
        if want_ask && somebody {
            if left.is_some() {
                self.asked = Some((rkey.clone(), t));
            }
            let answer = self.ask(&rkey, t, false);
            // a manual allow written while the lookups ran (seconds) stands
            if let Some(l) = ok_manual(&read(OK_FILE), BootTime::read().as_ref(), &key) {
                self.manual_left = Some(l);
                return true;
            }
            // a definite answer is the new last one (yes or no), for this card in this country
            if let (Some(a), Some(h), Some(n)) = (self.definite.take(), here, now.as_ref()) {
                last_write(&Last::new(h, &a, n, wall_settled(Some(n))));
            }
            match answer {
                Some(true) => {
                    let cc = match self.mode {
                        Mode::Strict => self.region.clone(),
                        Mode::Floor => self.seen.clone().unwrap_or_default(),
                    };
                    if let Some(line) = now.and_then(|n| ok_line(n, &key, self.mode, &cc)) {
                        let _ = crate::api::ops::atomic_write(&host(OK_FILE), line.as_bytes());
                    }
                    self.asked = Some((rkey, t));
                    return true;
                }
                Some(false) => {
                    let _ = std::fs::remove_file(host(OK_FILE));
                    return false;
                }
                // inconclusive (a weak link): the gate stays as it was
                None => {}
            }
        }
        left.is_some()
    }

    fn global(&mut self, t: u64, somebody: bool, secret: &str) -> bool {
        let Some(node) = global_node(secret) else {
            return false;
        };
        let up = BootTime::read().map(|b| b.seconds).unwrap_or(0);
        let left = self
            .global_ok
            .as_ref()
            .filter(|(n, until)| *n == node && up < *until)
            .map(|(_, until)| until - up);
        let key = format!("global {node} {} {}", self.region, self.mode.as_str());
        if left.is_none_or(|l| l <= RECHECK_S) && somebody && self.retry.due(&key, t) {
            match self.ask(&key, t, true) {
                Some(true) => {
                    self.global_ok = Some((node, up + OK_S));
                    return true;
                }
                Some(false) => {
                    self.global_ok = None;
                    return false;
                }
                None => {}
            }
        }
        left.is_some()
    }
}

pub fn spawn(hub: Arc<crate::block::Hub>) {
    let _ = std::thread::Builder::new()
        .name("chill-ai-gate".into())
        .spawn(move || {
            let mut g = Gate {
                region: DEFAULT_REGION.into(),
                sel_at: None,
                mode_at: None,
                file_mode: String::new(),
                retry: Retry::default(),
                global_ok: None,
                seen: None,
                why: None,
                checked_at: None,
                mode: Mode::read(),
                manual_left: None,
                asked: None,
                definite: None,
            };
            loop {
                g.tick(&hub);
                std::thread::sleep(Duration::from_secs(TICK_S));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bt(s: u64) -> BootTime {
        BootTime::from_uptime("boot-a", &format!("{s}.00 0.00")).unwrap()
    }

    fn e(ip: &str, cc: &str) -> Option<(String, String)> {
        Some((ip.into(), cc.into()))
    }

    #[test]
    fn a_trace_gives_the_address_and_the_country() {
        assert_eq!(
            parse_trace("fl=1\nip=223.119.20.252\nts=1\nloc=SG\n"),
            e("223.119.20.252", "SG")
        );
        assert_eq!(parse_trace("ip=223.119.20.252\n"), None, "no country");
        assert_eq!(parse_trace("loc=SG\n"), None, "no address");
        assert_eq!(parse_trace("ip=2001:db8::1\nloc=SG\n"), None, "IPv4 only");
        assert_eq!(
            parse_trace("ip=1.2.3.4/x\nloc=SG\n"),
            None,
            "nothing to put in a URL"
        );
    }

    #[test]
    fn the_geo_database_is_asked_about_the_addresses_the_edges_saw() {
        let asked = std::cell::RefCell::new(Vec::new());
        let got = answers(
            &[e("223.119.20.252", "SG"), e("223.119.20.252", "SG"), None],
            |ip| {
                asked.borrow_mut().push(ip.to_owned());
                Some("SG".into())
            },
        );
        assert_eq!(*asked.borrow(), ["223.119.20.252"], "each address once");
        assert_eq!(
            got,
            [Some("SG".into()), Some("SG".into()), Some("SG".into())]
        );
        assert_eq!(judge_floor(&got), FloorVerdict::Allowed("SG".into()));
    }

    #[test]
    fn the_12_05_roaming_case_opens_now() {
        // CMI roaming: every AI edge saw Singapore (ip-api.com, asked before, left through HK)
        let got = answers(
            &[
                e("223.119.20.252", "SG"),
                e("223.119.20.252", "SG"),
                e("223.119.20.252", "SG"),
            ],
            |_| Some("SG".into()),
        );
        assert_eq!(judge_floor(&got), FloorVerdict::Allowed("SG".into()));
    }

    #[test]
    fn one_ai_host_landing_in_hong_kong_still_closes() {
        let got = answers(
            &[e("223.119.20.252", "SG"), e("223.118.241.156", "HK")],
            |ip| {
                Some(
                    if ip.starts_with("223.118") {
                        "HK"
                    } else {
                        "SG"
                    }
                    .into(),
                )
            },
        );
        assert_eq!(judge_floor(&got), FloorVerdict::Unsupported("HK".into()));
        // the database alone placing it there is enough too
        let got = answers(&[e("1.2.3.4", "SG")], |_| Some("HK".into()));
        assert_eq!(judge_floor(&got), FloorVerdict::Unsupported("HK".into()));
    }

    #[test]
    fn edges_alone_are_one_source() {
        let got = answers(
            &[e("1.2.3.4", "SG"), e("1.2.3.4", "SG"), e("1.2.3.4", "SG")],
            |_| None,
        );
        assert_eq!(got, [Some("SG".into())]);
        assert_eq!(judge_floor(&got), FloorVerdict::Unknown);
        assert_eq!(judge(&got, "SG"), Verdict::Unknown);
        let got = answers(&[e("1.2.3.4", "SG"), e("1.2.3.4", "HK")], |_| None);
        assert_eq!(judge_floor(&got), FloorVerdict::Unsupported("HK".into()));
        assert_eq!(
            answers(&[None, None, None], |_| Some("SG".into())),
            Vec::<Option<String>>::new()
        );
    }

    #[test]
    fn ai_goes_through_its_group_only_in_rule_mode_with_chill_running() {
        assert_eq!(way(true, "rule"), Way::Ai);
        assert_eq!(way(true, ""), Way::Ai, "no mode file: rule");
        assert_eq!(way(true, "direct"), Way::Cellular);
        assert_eq!(way(true, "global"), Way::Global);
        assert_eq!(way(false, "rule"), Way::Cellular);
        assert_eq!(way(false, "global"), Way::Cellular);
    }

    #[test]
    fn dns_on_mihomo_from_dnsmasqs_running_config() {
        assert!(dns_on_mihomo(
            "conf-file=/etc/dnsmasq.conf\nno-resolv\nserver=127.0.0.1\n"
        ));
        assert!(!dns_on_mihomo(
            "resolv-file=/etc/resolv.conf\nconf-dir=/tmp/dnsmasq.d\n"
        ));
        assert!(
            !dns_on_mihomo("server=127.0.0.1#5353\n"),
            "another upstream on loopback"
        );
    }

    #[test]
    fn a_panel_switch_is_written_to_the_mode_file() {
        assert_eq!(mode_to_save("rule", Some("direct")), Some("direct"));
        assert_eq!(
            mode_to_save("direct", Some("rule")),
            Some("rule"),
            "back from the panel too"
        );
        assert_eq!(mode_to_save("", Some("global")), Some("global"));
        assert_eq!(
            mode_to_save("", Some("rule")),
            None,
            "no file reads as rule"
        );
        assert_eq!(mode_to_save("global", Some("global")), None);
        assert_eq!(mode_to_save("rule", None), None, "mihomo did not answer");
        assert_eq!(
            mode_to_save("rule", Some("script")),
            None,
            "not one of ours"
        );
    }

    #[test]
    fn region_from_the_group_name() {
        assert_eq!(region_code("🇹🇼 台湾"), Some("TW"));
        assert_eq!(region_code("🇯🇵 日本"), Some("JP"));
        assert_eq!(region_code("🇸🇬 新加坡"), Some("SG"));
        assert_eq!(region_code("🇺🇸 美国"), Some("US"));
        assert_eq!(
            region_code("TW"),
            None,
            "the region file holds codes, checked apart"
        );
        assert_eq!(region_code("DIRECT"), None);
    }

    #[test]
    fn country_codes_from_each_service() {
        assert_eq!(
            parse_cc("fl=1\nip=1.2.3.4\nloc=TW\ntls=TLSv1.3\n").as_deref(),
            Some("TW")
        );
        assert_eq!(
            parse_cc(r#"{"status":"success","countryCode":"JP"}"#).as_deref(),
            Some("JP")
        );
        assert_eq!(parse_cc(r#"{"status":"fail","countryCode":"JP"}"#), None);
        assert_eq!(
            parse_cc(r#"{"ip":"1.2.3.4","country":"TW"}"#).as_deref(),
            Some("TW")
        );
        assert_eq!(parse_cc(r#"{"country_code":"HK"}"#).as_deref(), Some("HK"));
        assert_eq!(
            parse_cc(r#"{"country":"Taiwan"}"#),
            None,
            "names are not codes"
        );
        assert_eq!(parse_cc("<html>blocked</html>"), None);
        assert_eq!(parse_cc("loc=tw"), None);
        assert_eq!(
            parse_cc("loc=XX"),
            None,
            "Cloudflare's unknown is not a country"
        );
        assert_eq!(parse_cc(r#"{"country_code":"ZZ"}"#), None);
    }

    #[test]
    fn two_answers_all_the_region_and_one_other_is_no() {
        let s = |x: &str| Some(x.to_string());
        assert_eq!(judge(&[s("TW"), s("TW"), None], "TW"), Verdict::Allowed);
        assert_eq!(judge(&[s("TW"), None, None], "TW"), Verdict::Unknown);
        assert_eq!(judge(&[None, None, None], "TW"), Verdict::Unknown);
        assert_eq!(
            judge(&[s("TW"), s("HK"), s("TW")], "TW"),
            Verdict::Other("HK".into())
        );
        assert_eq!(
            judge(&[s("CN"), None, None], "TW"),
            Verdict::Other("CN".into())
        );
        assert_eq!(judge(&[s("JP"), s("JP")], "JP"), Verdict::Allowed);
    }

    #[test]
    fn the_verdict_line_is_what_chill_sh_reads_and_holds_for_its_route_and_region() {
        let line = ok_line(bt(100), "rmnet_data0 10.20.30.40", Mode::Strict, "TW").unwrap();
        assert_eq!(
            line,
            format!(
                "v2 boot-a 100 {} direct rmnet_data0 10.20.30.40 TW\n",
                100 + OK_S
            )
        );
        let k = "rmnet_data0 10.20.30.40";
        let s = Mode::Strict;
        assert_eq!(ok_left(&line, Some(&bt(200)), k, s, "TW"), Some(OK_S - 100));
        assert_eq!(
            ok_left(&line, Some(&bt(200)), "rmnet_data0 10.20.30.41", s, "TW"),
            None,
            "redial"
        );
        assert_eq!(
            ok_left(&line, Some(&bt(200)), k, s, "JP"),
            None,
            "🤖 AI moved"
        );
        assert_eq!(
            ok_left(&line, Some(&bt(100 + OK_S)), k, s, "TW"),
            None,
            "expired"
        );
        assert_eq!(
            ok_left(&line, Some(&bt(50)), k, s, "TW"),
            None,
            "before it was written"
        );
        let other_boot = BootTime::from_uptime("boot-b", "200.00 0.00").unwrap();
        assert_eq!(
            ok_left(&line, Some(&other_boot), k, s, "TW"),
            None,
            "another boot"
        );
        assert_eq!(ok_left(&line, None, k, s, "TW"), None, "no clock");
        assert_eq!(ok_left("garbage", Some(&bt(200)), k, s, "TW"), None);
    }

    #[test]
    fn a_verdict_belongs_to_the_mode_it_was_made_in() {
        let k = "rmnet_data0 10.20.30.40";
        let strict = ok_line(bt(100), k, Mode::Strict, "US").unwrap();
        let floor = ok_line(bt(100), k, Mode::Floor, "DE").unwrap();
        assert!(floor.contains(" floor "), "{floor}");
        let at = Some(bt(200));
        // strict never takes a floor line (chill.sh's strict reader wants `direct` too)
        assert_eq!(ok_left(&floor, at.as_ref(), k, Mode::Strict, "US"), None);
        assert!(ok_left(&floor, at.as_ref(), k, Mode::Floor, "US").is_some());
        // a strict line is a served country: floor takes it, whatever the region now
        assert!(ok_left(&strict, at.as_ref(), k, Mode::Floor, "JP").is_some());
        // a floor line with an unsupported country is never good
        let bad = ok_line(bt(100), k, Mode::Floor, "HK").unwrap();
        assert_eq!(ok_left(&bad, at.as_ref(), k, Mode::Floor, "US"), None);
        // route still decides
        assert_eq!(
            ok_left(
                &floor,
                at.as_ref(),
                "rmnet_data0 10.0.0.1",
                Mode::Floor,
                "US"
            ),
            None
        );
    }

    #[test]
    fn floor_lets_a_served_country_through_and_shuts_on_the_rest() {
        let s = |x: &str| Some(x.to_string());
        // served, two agree (not the region: that is strict's rule)
        assert_eq!(
            judge_floor(&[s("DE"), s("DE"), None]),
            FloorVerdict::Allowed("DE".into())
        );
        assert_eq!(
            judge_floor(&[s("US"), s("US"), s("US")]),
            FloorVerdict::Allowed("US".into())
        );
        // where AI is not served: one answer is enough
        for cc in ["CN", "HK", "MO", "RU", "BY", "IR", "KP", "CU", "SY"] {
            assert_eq!(
                judge_floor(&[s(cc), None, None]),
                FloorVerdict::Unsupported(cc.into()),
                "{cc}"
            );
            assert_eq!(
                judge_floor(&[s("DE"), s(cc), s("DE")]),
                FloorVerdict::Unsupported(cc.into()),
                "{cc} among served"
            );
        }
        // too few answers
        assert_eq!(judge_floor(&[s("DE"), None, None]), FloorVerdict::Unknown);
        assert_eq!(judge_floor(&[None, None, None]), FloorVerdict::Unknown);
        assert_eq!(judge_floor(&[]), FloorVerdict::Unknown);
        // answers that contradict each other (all served): shut, not "elsewhere"
        assert_eq!(
            judge_floor(&[s("DE"), s("US"), s("DE")]),
            FloorVerdict::Conflict
        );
        assert_eq!(judge_floor(&[s("DE"), s("FR")]), FloorVerdict::Conflict);
    }

    #[test]
    fn the_unsupported_list_has_the_places_the_owner_named() {
        for cc in ["CN", "HK", "MO", "RU", "BY", "IR", "KP", "CU", "SY"] {
            assert!(unsupported(cc).is_some(), "{cc}");
        }
        for cc in ["US", "DE", "JP", "TW", "SG", "GB"] {
            assert!(unsupported(cc).is_none(), "{cc}");
        }
        assert_eq!(unsupported("HK").map(|u| u.1), Some("香港"));
    }

    #[test]
    fn mode_reads_strict_unless_the_file_says_floor() {
        assert_eq!(Mode::from_file("floor\n"), Mode::Floor);
        assert_eq!(Mode::from_file("strict"), Mode::Strict);
        assert_eq!(Mode::from_file(""), Mode::Strict, "no file");
        assert_eq!(Mode::from_file("FLOOR"), Mode::Strict, "exactly floor");
        assert_eq!(Mode::from_file("off"), Mode::Strict);
        assert_eq!(Mode::parse("floor"), Some(Mode::Floor));
        assert_eq!(Mode::parse("loose"), None);
    }

    #[test]
    fn changing_the_mode_drops_the_old_verdict() {
        let dir = std::env::temp_dir().join(format!("u60-ai-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (mode_f, ok_f) = (dir.join("ai-gate-mode"), dir.join("chill.ai-ok"));
        std::fs::write(&ok_f, "v2 b 1 2 direct if 10.0.0.1 TW\n").unwrap();
        set_mode_in(&mode_f, &ok_f, Mode::Floor).unwrap();
        assert_eq!(
            Mode::from_file(&std::fs::read_to_string(&mode_f).unwrap()),
            Mode::Floor
        );
        assert!(!ok_f.exists(), "the verdict went with the change");
        std::fs::write(&ok_f, "v2 b 1 2 floor if 10.0.0.1 DE\n").unwrap();
        set_mode_in(&mode_f, &ok_f, Mode::Strict).unwrap();
        assert_eq!(
            Mode::from_file(&std::fs::read_to_string(&mode_f).unwrap()),
            Mode::Strict
        );
        assert!(!ok_f.exists(), "tightening drops it too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retries_back_off_and_a_new_route_goes_at_once() {
        let mut r = Retry::default();
        assert!(r.due("a", 0));
        r.failed("a", 0);
        assert!(!r.due("a", RETRY_MIN_S - 1));
        assert!(r.due("a", RETRY_MIN_S));
        r.failed("a", RETRY_MIN_S);
        assert!(!r.due("a", RETRY_MIN_S + 2 * RETRY_MIN_S - 1), "doubled");
        assert!(r.due("b", RETRY_MIN_S + 1), "another route");
        for i in 0..20 {
            r.failed("a", i);
        }
        assert!(r.due("a", 19 + RETRY_MAX_S), "capped");
        r.elsewhere("a", 1000);
        assert!(!r.due("a", 1000 + ELSEWHERE_S - 1), "a definite no holds");
        assert!(r.due("a", 1000 + ELSEWHERE_S));
        assert!(r.due("a TW→JP", 1001), "another route or region at once");
    }

    #[test]
    fn a_manual_allow_holds_for_its_link_in_either_mode_and_is_no_verdict() {
        let k = "rmnet_data0 10.20.30.40";
        let line = manual_line(bt(100), k).unwrap();
        assert_eq!(
            line,
            format!(
                "v2 boot-a 100 {} manual rmnet_data0 10.20.30.40 -\n",
                100 + OK_S
            )
        );
        assert_eq!(
            line.split_ascii_whitespace().count(),
            8,
            "chill.sh wants 8 fields"
        );
        assert_eq!(ok_manual(&line, Some(&bt(200)), k), Some(OK_S - 100));
        assert_eq!(
            ok_manual(&line, Some(&bt(200)), "rmnet_data0 10.20.30.41"),
            None,
            "redial"
        );
        assert_eq!(
            ok_manual(&line, Some(&bt(100 + OK_S)), k),
            None,
            "12 h at most"
        );
        let other_boot = BootTime::from_uptime("boot-b", "200.00 0.00").unwrap();
        assert_eq!(ok_manual(&line, Some(&other_boot), k), None, "another boot");
        assert_eq!(ok_manual(&line, None, k), None, "no clock");
        // not a lookup's verdict: the loop does not take it as one (nor recheck it)
        for m in [Mode::Strict, Mode::Floor] {
            assert_eq!(ok_left(&line, Some(&bt(200)), k, m, "TW"), None);
        }
        let verdict = ok_line(bt(100), k, Mode::Strict, "TW").unwrap();
        assert_eq!(ok_manual(&verdict, Some(&bt(200)), k), None);
        assert!(is_manual(&line) && !is_manual(&verdict) && !is_manual(""));
    }

    #[test]
    fn a_manual_allow_only_where_the_owner_can_judge_it() {
        let k = "rmnet_data0 10.20.30.40";
        let cell = json!({"mode": "strict", "way": "cellular", "open": false, "why": "elsewhere", "seen": "HK"});
        assert!(
            allow_line(&cell, k, Some(bt(100)))
                .unwrap()
                .contains(" manual ")
        );
        assert_eq!(
            allow_line(&Value::Null, k, Some(bt(100))).unwrap_err().0,
            409,
            "gate off"
        );
        for way in ["ai", "global"] {
            let v = json!({"mode": "strict", "way": way, "open": false});
            assert_eq!(
                allow_line(&v, k, Some(bt(100))).unwrap_err().0,
                409,
                "{way}"
            );
        }
        let agreed = json!({"mode": "floor", "way": "cellular", "open": false, "why": "unsupported", "seen": "CN"});
        assert_eq!(
            allow_line(&agreed, k, Some(bt(100))).unwrap_err().0,
            409,
            "floor, all agree"
        );
        let conflict =
            json!({"mode": "floor", "way": "cellular", "open": false, "why": "conflict"});
        assert!(
            allow_line(&conflict, k, Some(bt(100))).is_ok(),
            "floor, lookups disagree"
        );
        assert_eq!(
            allow_line(&cell, "", Some(bt(100))).unwrap_err().0,
            409,
            "no route"
        );
        assert_eq!(
            allow_line(&cell, "rmnet_data0 ", Some(bt(100)))
                .unwrap_err()
                .0,
            409,
            "no address"
        );
        assert_eq!(allow_line(&cell, k, None).unwrap_err().0, 500);
        let open = json!({"mode": "strict", "way": "cellular", "open": true});
        assert_eq!(
            allow_line(&open, k, Some(bt(100))).unwrap_err().0,
            409,
            "already open: a checked verdict stays"
        );
    }

    fn here(imsi: &str, mcc: i64) -> Here {
        Here::new(&[7u8; 16], imsi, mcc).unwrap()
    }

    fn other_boot(s: u64) -> BootTime {
        BootTime::from_uptime("boot-b", &format!("{s}.00 0.00")).unwrap()
    }

    #[test]
    fn the_last_answer_is_for_this_card_in_this_country_only() {
        assert!(
            Here::new(&[7u8; 8], "466920", 466).is_none(),
            "no salt, no key"
        );
        assert!(Here::new(&[7u8; 16], "", 466).is_none(), "no IMSI");
        assert!(
            Here::new(&[7u8; 16], "466920", 0).is_none(),
            "no serving country"
        );
        let h = here("466920", 466);
        assert!(!h.sim.contains("466920"), "no raw identity kept");
        let tw = [Some("TW".to_owned()), Some("TW".to_owned())];
        let l = Last::new(&h, &tw, &bt(1000), Some(1_800_000_000));
        assert_eq!(
            l.age(&h, &bt(1600), None),
            Some(600),
            "same boot: its own clock"
        );
        // another IMSI on the same card (multi-IMSI) or another country: not carried
        assert_eq!(l.age(&here("466921", 466), &bt(1600), None), None);
        assert_eq!(l.age(&here("466920", 334), &bt(1600), None), None);
        // after a reboot: only on a settled wall clock
        assert_eq!(l.age(&h, &other_boot(60), None), None);
        assert_eq!(l.age(&h, &other_boot(60), Some(1_800_003_600)), Some(3600));
        // the zone stepped back inside the country: as no time passed; the 2025 boot clock: no
        assert_eq!(
            l.age(&h, &other_boot(60), Some(1_800_000_000 - 3 * 3600)),
            Some(0)
        );
        assert_eq!(l.age(&h, &other_boot(60), Some(1_735_948_800)), None);
        // never settled when it was found: a reboot ends it
        let l2 = Last::new(&h, &tw, &bt(1000), None);
        assert_eq!(l2.age(&h, &other_boot(60), Some(1_800_000_000)), None);
    }

    #[test]
    fn the_last_answer_lets_out_what_the_judges_did() {
        let h = here("466920", 466);
        let s = |v: &[&str]| v.iter().map(|c| Some((*c).to_owned())).collect::<Vec<_>>();
        let tw = Last::new(&h, &s(&["TW", "TW", "TW"]), &bt(1), None);
        assert_eq!(tw.allows(Mode::Strict, "TW"), Some("TW"));
        assert_eq!(tw.allows(Mode::Strict, "JP"), None, "another region");
        assert_eq!(
            tw.allows(Mode::Floor, "JP"),
            Some("TW"),
            "served: floor takes it"
        );
        let mixed = Last::new(&h, &s(&["SG", "HK"]), &bt(1), None);
        assert_eq!(mixed.allows(Mode::Strict, "SG"), None);
        assert_eq!(
            mixed.allows(Mode::Floor, "SG"),
            None,
            "a conflict is no yes"
        );
        let one = Last::new(&h, &[Some("TW".to_owned()), None], &bt(1), None);
        assert_eq!(
            one.allows(Mode::Strict, "TW"),
            None,
            "one answer is too few"
        );
        let hk = Last::new(&h, &s(&["HK", "HK"]), &bt(1), None);
        assert_eq!(hk.allows(Mode::Floor, "TW"), None, "where AI is not served");
        // survives the file
        let back: Last = serde_json::from_str(&serde_json::to_string(&tw).unwrap()).unwrap();
        assert_eq!(back, tw);
    }

    #[test]
    fn a_redial_carries_the_last_answer_over_for_what_is_left_of_the_day() {
        let h = here("466920", 466);
        let tw = [Some("TW".to_owned()), Some("TW".to_owned())];
        let l = Last::new(&h, &tw, &bt(1000), None);
        let k = "rmnet_data0 10.61.144.86";
        let line = l
            .carry(&h, &bt(1000 + 3600), None, k, Mode::Strict, "TW")
            .unwrap();
        // chill.sh reads it as any verdict, for the new route, ending with the day
        assert_eq!(
            ok_left(&line, Some(&bt(1000 + 3600)), k, Mode::Strict, "TW"),
            Some(LAST_S - 3600)
        );
        assert_eq!(
            ok_left(&line, Some(&bt(1000 + LAST_S)), k, Mode::Strict, "TW"),
            None
        );
        // a day on: nothing to carry
        assert_eq!(
            l.carry(&h, &bt(1000 + LAST_S), None, k, Mode::Strict, "TW"),
            None
        );
        // floor writes its own kind of line
        let fl = l.carry(&h, &bt(2000), None, k, Mode::Floor, "JP").unwrap();
        assert!(fl.contains(" floor "), "{fl}");
        // a no is never carried
        let no = Last::new(&h, &[Some("CN".into()), Some("CN".into())], &bt(1000), None);
        assert_eq!(no.carry(&h, &bt(1100), None, k, Mode::Strict, "TW"), None);
    }

    #[test]
    fn open_asks_again_slowly_and_never_faster_than_the_retry() {
        // shut: as the retry allows
        assert!(should_ask(None, true, true));
        assert!(!should_ask(None, false, false));
        // open, asked on this route lately, plenty left: not
        assert!(!should_ask(Some(OK_S), true, true));
        // a new route or REFRESH_S on: in the background
        assert!(should_ask(Some(OK_S), false, true));
        // the line's last hour
        assert!(should_ask(Some(RECHECK_S), true, true));
        // but never past the retry's back-off (inconclusive on a weak link, every tick before)
        assert!(!should_ask(Some(RECHECK_S), true, false));
        assert!(!should_ask(Some(OK_S), false, false));
    }

    #[test]
    fn a_rate_limited_geo_database_hands_over_to_the_next() {
        let ip = "223.119.20.234";
        // ipinfo 429 (no body read), ipwho.is answers
        let got = geo_cc(ip, |url| {
            url.starts_with("https://ipwho.is/").then(|| {
                r#"{"ip":"223.119.20.234","success":true,"country":"Singapore","country_code":"SG"}"#
                    .to_owned()
            })
        });
        assert_eq!(got.as_deref(), Some("SG"));
        // ipwho.is says no, country.is answers
        let got = geo_cc(ip, |url| {
            if url.starts_with("https://ipwho.is/") {
                Some(r#"{"success":false,"message":"limit"}"#.to_owned())
            } else if url.starts_with("https://api.country.is/") {
                Some(r#"{"ip":"223.119.20.234","country":"SG"}"#.to_owned())
            } else {
                None
            }
        });
        assert_eq!(got.as_deref(), Some("SG"));
        assert_eq!(geo_cc(ip, |_| None), None);
        // the first that answers wins: one source, not three
        let asked = std::cell::Cell::new(0);
        let got = geo_cc(ip, |_| {
            asked.set(asked.get() + 1);
            Some(r#"{"country":"TW"}"#.to_owned())
        });
        assert_eq!((got.as_deref(), asked.get()), (Some("TW"), 1));
        // the 12-06 main unit: three edges SG and a database SG now opens floor
        let edges = [e(ip, "SG"), e(ip, "SG"), e(ip, "SG")];
        let a = answers(&edges, |_| Some("SG".into()));
        assert_eq!(judge_floor(&a), FloorVerdict::Allowed("SG".into()));
    }
}
