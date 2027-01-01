//! O2 bound HTTPS (decision-execution-loop.md §4.7): verified TLS to several organisations over
//! the cellular interface and source address, with each `Date` header kept for the clock check.
//! The rules are in `luyaz_api::execution::https`; this is only the transport. Nothing calls it
//! on a timer: it is for a recheck after an approved change and for `<core> o2-check`.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use luyaz_api::execution::https::{Attempt, Sample, Verdict, parse_http_date};
use luyaz_netwatch::finding::path::{Path, Resolved, resolve};
use socket2::{Domain, Protocol, Socket, Type};

/// Per target at most, connect + handshake + headers.
const TIMEOUT: Duration = Duration::from_secs(5);
/// One lookup at most (two operator servers share it).
const DNS_BUDGET: Duration = Duration::from_secs(3);
/// The whole run, DNS included (§2: a recheck after one approval stays within 20 s).
pub const BUDGET: Duration = Duration::from_secs(20);
/// Response headers kept at most.
const HEAD_MAX: usize = 8 * 1024;

/// Reachable from mainland China and abroad; one organisation each. Three, not §2's two: a CDN
/// can answer with a cached `Date` (Apple 76 s old on the device 10-20), and the clock rule
/// needs two that agree.
pub const TARGETS: [(&str, &str); 3] = [
    ("www.apple.com", "apple"),
    ("www.qq.com", "tencent"),
    ("www.baidu.com", "baidu"),
];

fn config() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default versions")
        .with_root_certificates(roots)
        .with_no_client_auth(),
    )
}

/// A TCP connection out of `iface` from `source`. Err(None): could not bind (says nothing).
fn bound(
    iface: &str,
    source: IpAddr,
    to: SocketAddr,
    timeout: Duration,
) -> Result<TcpStream, Option<std::io::Error>> {
    let s = Socket::new(Domain::for_address(to), Type::STREAM, Some(Protocol::TCP))
        .map_err(|_| None)?;
    #[cfg(target_os = "linux")]
    s.bind_device(Some(iface.as_bytes())).map_err(|_| None)?;
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (iface, timeout);
        return Err(None);
    }
    #[allow(unreachable_code)]
    {
        s.bind(&SocketAddr::new(source, 0).into())
            .map_err(|_| None)?;
        s.connect_timeout(&to.into(), timeout).map_err(Some)?;
        Ok(s.into())
    }
}

/// Only a public unicast address says anything about the cellular exit; a fake-ip
/// (198.18.0.0/15, unreachable in the main table), private, loopback or link-local one doesn't.
pub fn global(a: IpAddr) -> bool {
    match a {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_unspecified()
                || v.is_broadcast()
                || v.is_multicast()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (64..128).contains(&o[1]))
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || (o[0] == 192 && o[1] == 0 && o[2] == 2)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113)
                || (o[0] == 192 && o[1] == 88 && o[2] == 99))
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            // global unicast 2000::/3, minus documentation 2001:db8::/32 and 6to4 2002::/16
            (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && s[1] == 0x0db8) && s[0] != 0x2002
        }
    }
}

/// One target over the bound path: the name through the operator DNS on that path, then the
/// first public address of the source's family; never the system resolver. Everything,
/// DNS included, ends within `budget`. Only a refusal, a reset or a timeout that had the full
/// [`TIMEOUT`] counts as `Unreachable`; a local error or a wait cut short by the budget says
/// nothing (`NoName`).
pub fn attempt(path: &Path, host: &str, budget: Duration) -> Attempt {
    let began = Instant::now();
    let to = match resolve(path, host, budget.min(DNS_BUDGET)) {
        Resolved::Addrs(a) => match a.into_iter().find(|a| global(*a)) {
            Some(a) => SocketAddr::new(a, 443),
            None => return Attempt::NoName,
        },
        Resolved::Failed => return Attempt::DnsFailed,
        Resolved::Unknown => return Attempt::NoName,
    };
    let Some(rest) = budget.checked_sub(began.elapsed()).filter(|d| !d.is_zero()) else {
        return Attempt::NoName;
    };
    let timeout = rest.min(TIMEOUT);
    let full = timeout >= TIMEOUT;
    let (iface, source) = (path.interface.as_str(), path.source);
    let started = Instant::now();
    let tcp = match bound(iface, source, to, timeout) {
        Ok(t) => t,
        Err(Some(e)) => return classify(&e, full),
        Err(None) => return Attempt::NoBind,
    };
    let left = || {
        timeout
            .checked_sub(started.elapsed())
            .filter(|d| !d.is_zero())
    };
    let Ok(name) = rustls::pki_types::ServerName::try_from(host.to_owned()) else {
        return Attempt::NoName;
    };
    let Ok(conn) = rustls::ClientConnection::new(config(), name) else {
        return Attempt::NoName;
    };
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    // every read and write gets only what is left of this target's time
    let arm = |s: &TcpStream| {
        let l = left()?;
        (s.set_read_timeout(Some(l)).is_ok() && s.set_write_timeout(Some(l)).is_ok()).then_some(())
    };
    if arm(&tls.sock).is_none() {
        return if full {
            Attempt::Unreachable
        } else {
            Attempt::NoName
        };
    }
    let req = format!("HEAD / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    if let Err(e) = tls.write_all(req.as_bytes()) {
        return classify(&e, full);
    }
    let mut head = Vec::new();
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < HEAD_MAX {
        if arm(&tls.sock).is_none() {
            break;
        }
        match tls.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => head.extend_from_slice(&buf[..n]),
            Err(e) if head.is_empty() => return classify(&e, full),
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&head);
    if !text.starts_with("HTTP/1.") {
        // verified TLS but no status line within the time: can't tell
        return Attempt::NoName;
    }
    let date = text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("date")
            .then(|| parse_http_date(v))?
    });
    Attempt::Verified { date }
}

/// A rejected certificate; the far end refusing, resetting or not answering in the full time;
/// anything else (local errors, waits cut short) says nothing.
fn classify(e: &std::io::Error, full: bool) -> Attempt {
    use std::io::ErrorKind::*;
    if let Some(rustls::Error::InvalidCertificate(_)) =
        e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>())
    {
        return Attempt::TlsRejected;
    }
    match e.kind() {
        ConnectionRefused | ConnectionReset | ConnectionAborted | UnexpectedEof => {
            Attempt::Unreachable
        }
        TimedOut | WouldBlock if full => Attempt::Unreachable,
        _ => Attempt::NoName,
    }
}

/// Every target in turn, all within [`BUDGET`]; a target with no time left is `NoName`.
pub fn run(path: &Path) -> Vec<Sample> {
    run_within(path, BUDGET)
}

/// [`run`] within `budget` (a deep diagnosis has its own cap).
pub fn run_within(path: &Path, budget: Duration) -> Vec<Sample> {
    let start = Instant::now();
    TARGETS
        .iter()
        .map(|(host, org)| Sample {
            org,
            attempt: match budget.checked_sub(start.elapsed()).filter(|d| !d.is_zero()) {
                Some(left) => attempt(path, host, left),
                None => Attempt::NoName,
            },
        })
        .collect()
}

/// The operator's DNS servers as netifd wrote them (the main `/etc/resolv.conf` can be another).
fn operator_dns() -> Vec<IpAddr> {
    std::fs::read_to_string("/tmp/resolv.conf.d/resolv.conf.auto")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("nameserver "))
        .filter_map(|a| a.trim().parse().ok())
        .collect()
}

fn uci(key: &str) -> Option<String> {
    let o = std::process::Command::new("uci")
        .args(["-q", "get", key])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    (o.status.success() && !s.is_empty()).then_some(s)
}

/// The clock rule on one run's samples: (verdict, device UTC, vendor synced).
fn judge(samples: &[Sample]) -> (Verdict, Option<i64>, Option<bool>) {
    // the device clock is local time labelled UTC (CLAUDE.md): back to real UTC
    let offset = luyaz_api::clock::utc_offset(
        uci("zwrt_zte_sntp.settings.time_from_utc").as_deref(),
        uci("zwrt_zte_sntp.settings.timezone").as_deref(),
    );
    let device_utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64 - offset);
    let synced = uci("zwrt_zte_sntp.status.syn_done").map(|s| s == "1");
    (
        luyaz_api::execution::https::judge(samples, device_utc, synced),
        device_utc,
        synced,
    )
}

/// `ip -o addr show dev <iface>`, None when it fails.
fn addr_show(iface: &str) -> Option<String> {
    let out = std::process::Command::new("ip")
        .args(["-o", "addr", "show", "dev", iface])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The first global address in `ip -o addr` text (IPv4 first).
fn pick_cellular_source(ip_addr: &str) -> Option<IpAddr> {
    let addrs: Vec<IpAddr> = ip_addr
        .lines()
        .filter_map(|l| {
            let mut it = l
                .split_whitespace()
                .skip_while(|w| *w != "inet" && *w != "inet6");
            it.next()?;
            it.next()?.split('/').next()?.parse().ok()
        })
        .filter(|a| global(*a))
        .collect();
    addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or(addrs.first())
        .copied()
}

/// The source for a recheck: a global address as before, else the carrier-NAT IPv4 that
/// [`bind_source`] takes (an IPv4-only APN, common when roaming, has only 10.x or 100.64/10;
/// without this the recheck and roam guard's bound check got no answer there).
fn pick_check_source(ip_addr: &str) -> Option<IpAddr> {
    pick_cellular_source(ip_addr).or_else(|| pick_bind_source(ip_addr))
}

/// An address on `iface` to send from: IPv4 first, a carrier-NAT or private one included (the
/// cellular interface of most operators has one, 10.x or 100.64/10), then a global IPv6. Not
/// loopback, link-local or CHILL's fake-ip range.
pub(crate) fn bind_source(iface: &str) -> Option<IpAddr> {
    pick_bind_source(&addr_show(iface)?)
}

pub(crate) fn pick_bind_source(ip_addr: &str) -> Option<IpAddr> {
    let addrs: Vec<IpAddr> = ip_addr
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace().skip_while(|w| *w != "inet" && *w != "inet6");
            it.next()?;
            it.next()?.split('/').next()?.parse().ok()
        })
        .collect();
    let v4 = addrs.iter().find(|a| match a {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_loopback()
                || v.is_link_local()
                || v.is_unspecified()
                || v.is_broadcast()
                || v.is_multicast()
                || (o[0] == 198 && (o[1] & 0xfe) == 18))
        }
        IpAddr::V6(_) => false,
    });
    v4.or_else(|| addrs.iter().find(|a| a.is_ipv6() && global(**a))).copied()
}

/// One bound run over the cellular interface for a recheck after an approved change
/// (`api/approve.rs`, `verified.rs`, roam guard). None = no address to bind to
/// ([`pick_check_source`]). Blocking, ≤ [`BUDGET`].
pub fn check(iface: &str) -> Option<(Vec<Sample>, Verdict)> {
    let path = Path {
        interface: iface.to_owned(),
        source: pick_check_source(&addr_show(iface)?)?,
        source_kind: "recheck",
        dns: operator_dns(),
    };
    let samples = run(&path);
    let (v, _, _) = judge(&samples);
    Some((samples, v))
}

/// Fixed addresses for [`answers`]: no name to look up, one organisation each.
const ANSWER_V4: [&str; 3] = ["1.1.1.1:443", "8.8.8.8:443", "223.5.5.5:443"];
const ANSWER_V6: [&str; 3] = [
    "[2606:4700:4700::1111]:443",
    "[2001:4860:4860::8888]:443",
    "[2400:3200::1]:443",
];

/// Does anything at all come back over the cellular interface: three TCP connections at once,
/// each at most `timeout`. An accept, a refusal or a reset is an answer. `Some(false)` only when
/// every one waited its full time; `None` = nothing to bind to, or a local error. Unlike
/// [`check`] it needs no DNS, which answers "can't tell" when the operator's servers are the
/// ones not answering. Blocking.
pub(crate) fn answers(iface: &str, timeout: Duration) -> Option<bool> {
    let source = pick_check_source(&addr_show(iface)?)?;
    let to = if source.is_ipv4() { ANSWER_V4 } else { ANSWER_V6 };
    let got: Vec<Option<bool>> = std::thread::scope(|s| {
        let all: Vec<_> = to
            .iter()
            .map(|t| {
                let to: SocketAddr = t.parse().expect("a literal address");
                s.spawn(move || answered(bound(iface, source, to, timeout).map(|_| ())))
            })
            .collect();
        all.into_iter()
            .map(|h| h.join().ok().flatten())
            .collect()
    });
    any_answer(&got)
}

fn answered(r: Result<(), Option<std::io::Error>>) -> Option<bool> {
    use std::io::ErrorKind::*;
    match r {
        Ok(()) => Some(true),
        Err(Some(e)) => match e.kind() {
            ConnectionRefused | ConnectionReset => Some(true),
            TimedOut | WouldBlock => Some(false),
            _ => None,
        },
        Err(None) => None,
    }
}

fn any_answer(got: &[Option<bool>]) -> Option<bool> {
    if got.contains(&Some(true)) {
        return Some(true);
    }
    (!got.is_empty() && got.iter().all(|g| *g == Some(false))).then_some(false)
}

/// Why [`https_bound`] got no answer: the clock made the certificate look invalid (expired or
/// not yet valid), or nothing usable came back over the cellular path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundFail {
    Clock,
    Down,
}

/// Largest reply [`https_bound`] keeps (a geolocation or geocoding answer is a few KB).
const REPLY_MAX: usize = 256 * 1024;

/// One whole HTTPS exchange to `host`:443 over the cellular interface `iface` and its source
/// address, the name through the operator DNS on that path (never the system resolver, so a
/// CHILL fake-ip answer cannot send it into mihomo's TUN). `request` is the complete HTTP
/// request (the caller asks for HTTP/1.0 and `Connection: close`); the reply is read to the end
/// or [`REPLY_MAX`]. Everything ends within `budget`. Device location's fallback when the
/// request through CHILL failed (lost-found.md R1/D6).
pub(crate) fn https_bound(
    iface: &str,
    host: &str,
    request: &[u8],
    budget: Duration,
) -> Result<Vec<u8>, BoundFail> {
    let began = Instant::now();
    let path = Path {
        interface: iface.to_owned(),
        source: bind_source(iface).ok_or(BoundFail::Down)?,
        source_kind: "locate",
        dns: operator_dns(),
    };
    let to = match resolve(&path, host, budget.min(DNS_BUDGET)) {
        Resolved::Addrs(a) => SocketAddr::new(
            a.into_iter().find(|a| global(*a)).ok_or(BoundFail::Down)?,
            443,
        ),
        _ => return Err(BoundFail::Down),
    };
    let left = || {
        budget
            .checked_sub(began.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or(BoundFail::Down)
    };
    let tcp = bound(&path.interface, path.source, to, left()?).map_err(|_| BoundFail::Down)?;
    let name =
        rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| BoundFail::Down)?;
    let conn = rustls::ClientConnection::new(config(), name).map_err(|_| BoundFail::Down)?;
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    let arm = |s: &TcpStream| -> Result<(), BoundFail> {
        let l = left()?;
        s.set_read_timeout(Some(l))
            .and_then(|_| s.set_write_timeout(Some(l)))
            .map_err(|_| BoundFail::Down)
    };
    arm(&tls.sock)?;
    tls.write_all(request).map_err(|e| bound_fail(&e))?;
    let mut reply = Vec::new();
    let mut buf = [0u8; 4096];
    while reply.len() < REPLY_MAX {
        arm(&tls.sock)?;
        match tls.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => reply.extend_from_slice(&buf[..n]),
            // a server closing without close_notify: what arrived is the reply
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !reply.is_empty() => break,
            Err(e) => return Err(bound_fail(&e)),
        }
    }
    Ok(reply)
}

/// A certificate refused for its dates is the device clock; anything else is the path.
fn bound_fail(e: &std::io::Error) -> BoundFail {
    match e
        .get_ref()
        .and_then(|i| i.downcast_ref::<rustls::Error>())
    {
        Some(r) if cert_dates(r) => BoundFail::Clock,
        _ => BoundFail::Down,
    }
}

/// rustls says the certificate is expired or not yet valid: on this device, the clock is wrong.
pub(crate) fn cert_dates(e: &rustls::Error) -> bool {
    match e {
        rustls::Error::InvalidCertificate(c) => {
            let s = format!("{c:?}");
            s.contains("Expired") || s.contains("NotValidYet")
        }
        _ => false,
    }
}

/// The two `generate_204` hosts the direct-exit probe already asks (`api/watch.rs`: gstatic and
/// its mainland twin), over plain HTTP so a probe is one TCP exchange.
const NET_204: [&str; 2] = ["connect.rom.miui.com", "www.gstatic.com"];
const NET_CONNECT: Duration = Duration::from_secs(2);
const NET_TOTAL: Duration = Duration::from_secs(4);

/// One internet probe for the eSIM switch (ext-1030 §3.1): both 204 hosts at once, each bound
/// to `iface` and its source address (operator DNS on that path, never CHILL's TUN or
/// mihomo), connect 2 s / total 4 s, no reused connection. Any 204 = `Ok`; no address to bind
/// to ([`pick_check_source`]: global, else carrier NAT) = `NoSource` (unknown, not healthy).
/// Read-only; only the switch job calls it.
pub fn net_probe(iface: &str) -> luyaz_esim::NetProbe {
    let Some(source) = addr_show(iface).and_then(|t| pick_check_source(&t)) else {
        return luyaz_esim::NetProbe::NoSource;
    };
    let path = Arc::new(Path {
        interface: iface.to_owned(),
        source,
        source_kind: "esim",
        dns: operator_dns(),
    });
    let (tx, rx) = std::sync::mpsc::channel();
    for host in NET_204 {
        let (tx, path) = (tx.clone(), path.clone());
        std::thread::spawn(move || {
            let _ = tx.send(got_204(&path, host, NET_TOTAL));
        });
    }
    drop(tx);
    let end = Instant::now() + NET_TOTAL + Duration::from_millis(500);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(true) => return luyaz_esim::NetProbe::Ok,
            Ok(false) => continue,
            Err(_) => break,
        }
    }
    luyaz_esim::NetProbe::Fail
}

/// `GET /generate_204` on `host` over the bound path answered 204, all within `budget`.
fn got_204(path: &Path, host: &str, budget: Duration) -> bool {
    let began = Instant::now();
    let Resolved::Addrs(a) = resolve(path, host, budget.min(Duration::from_secs(2))) else {
        return false;
    };
    let Some(to) = a
        .into_iter()
        .find(|a| global(*a))
        .map(|a| SocketAddr::new(a, 80))
    else {
        return false;
    };
    let Some(rest) = budget.checked_sub(began.elapsed()).filter(|d| !d.is_zero()) else {
        return false;
    };
    let Ok(mut tcp) = bound(&path.interface, path.source, to, rest.min(NET_CONNECT)) else {
        return false;
    };
    let Some(rest) = budget.checked_sub(began.elapsed()).filter(|d| !d.is_zero()) else {
        return false;
    };
    if tcp.set_read_timeout(Some(rest)).is_err() || tcp.set_write_timeout(Some(rest)).is_err() {
        return false;
    }
    let req = format!("GET /generate_204 HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    if tcp.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    let mut n = 0;
    while n < 12 {
        match tcp.read(&mut buf[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    is_204(&buf[..n])
}

/// The status line says 204.
fn is_204(head: &[u8]) -> bool {
    let t = String::from_utf8_lossy(head);
    t.starts_with("HTTP/1.") && t.get(9..12) == Some("204")
}

/// One run on a path the caller already has (a deep diagnosis: `finding::path::paths`).
pub fn check_path(path: &Path, budget: Duration) -> (Vec<Sample>, Verdict) {
    let samples = run_within(path, budget);
    let (v, _, _) = judge(&samples);
    (samples, v)
}

/// `<core> o2-check <iface> <source-ip>`: one read-only run, JSON on stdout. Exit 0 = ran.
pub fn main(args: &[String]) -> i32 {
    let (Some(iface), Some(Ok(source))) = (args.first(), args.get(1).map(|s| s.parse::<IpAddr>()))
    else {
        eprintln!("usage: o2-check <iface> <source-ip> [dns-server…]");
        return 2;
    };
    let mut dns: Vec<IpAddr> = args[2..].iter().filter_map(|a| a.parse().ok()).collect();
    if dns.is_empty() {
        dns = operator_dns();
    }
    let path = Path {
        interface: iface.clone(),
        source,
        source_kind: "o2-check",
        dns,
    };
    let started = Instant::now();
    let samples = run(&path);
    let took_ms = started.elapsed().as_millis() as u64;
    let (v, device_utc, synced) = judge(&samples);
    let attempts: Vec<_> = samples
        .iter()
        .map(|s| serde_json::json!({"org": s.org, "attempt": format!("{:?}", s.attempt)}))
        .collect();
    println!(
        "{}",
        serde_json::json!({"verdict": v, "attempts": attempts, "took_ms": took_ms, "device_utc": device_utc, "vendor_synced": synced})
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_answers_only_when_every_connection_waited_in_full() {
        use std::io::{Error, ErrorKind};
        let e = |k| answered(Err(Some(Error::from(k))));
        assert_eq!(answered(Ok(())), Some(true));
        assert_eq!(e(ErrorKind::ConnectionRefused), Some(true));
        assert_eq!(e(ErrorKind::TimedOut), Some(false));
        assert_eq!(e(ErrorKind::NetworkUnreachable), None);
        assert_eq!(answered(Err(None)), None);
        let (y, n) = (Some(true), Some(false));
        assert_eq!(any_answer(&[n, n, y]), y);
        assert_eq!(any_answer(&[None, y]), y);
        assert_eq!(any_answer(&[n, n, n]), n);
        assert_eq!(any_answer(&[n, None, n]), None);
        assert_eq!(any_answer(&[]), None);
        for a in ANSWER_V4.iter().chain(&ANSWER_V6) {
            assert!(global(a.parse::<SocketAddr>().unwrap().ip()));
        }
    }

    #[test]
    fn a_recheck_keeps_the_global_address_and_falls_back_to_carrier_nat() {
        let dual = "7: rmnet_data0    inet 10.25.3.4/27 scope global rmnet_data0\n\
                    7: rmnet_data0    inet6 240e::5/64 scope global dynamic\n\
                    7: rmnet_data0    inet6 fe80::1/64 scope link";
        // a global IPv6 beside the 10.x: as before, the IPv6
        assert_eq!(pick_check_source(dual), Some("240e::5".parse().unwrap()));
        assert_eq!(pick_cellular_source(dual), Some("240e::5".parse().unwrap()));
        // IPv4-only APN (roaming): no global address, the carrier-NAT one
        let v4 = "7: rmnet_data0    inet 100.72.1.9/30 scope global rmnet_data0";
        assert_eq!(pick_cellular_source(v4), None);
        assert_eq!(pick_check_source(v4), Some("100.72.1.9".parse().unwrap()));
        // a public IPv4 still wins
        let public = "7: rmnet_data0    inet 10.1.1.1/8 scope global\n7: rmnet_data0    inet 8.8.4.4/24 scope global";
        assert_eq!(pick_check_source(public), Some("8.8.4.4".parse().unwrap()));
        assert_eq!(pick_check_source(""), None);
        assert_eq!(
            pick_check_source("5: chill0    inet 198.18.0.1/30 scope global chill0"),
            None
        );
    }

    #[test]
    fn bind_source_takes_a_carrier_nat_address() {
        // both devices on 12-05: 10.x on rmnet_data0, a global IPv6 beside it on one
        let both = "17: rmnet_data0    inet 10.232.14.59/29 scope global rmnet_data0\\       valid_lft forever\n\
                    17: rmnet_data0    inet6 240e:46e:3400:42be:b0dd:b79e:7c60:fda9/64 scope global \\       valid_lft forever\n\
                    17: rmnet_data0    inet6 fe80::bc99:e3ff:fedc:fbcb/64 scope link \\       valid_lft forever";
        assert_eq!(pick_bind_source(both), Some("10.232.14.59".parse().unwrap()));
        let v6 = "17: rmnet_data0    inet6 fe80::1/64 scope link\n17: rmnet_data0    inet6 240e::5/64 scope global";
        assert_eq!(pick_bind_source(v6), Some("240e::5".parse().unwrap()));
        assert_eq!(pick_bind_source("5: chill0    inet 198.18.0.1/30 scope global chill0"), None);
        assert_eq!(pick_bind_source(""), None);
    }

    #[test]
    fn only_a_204_status_line_counts() {
        assert!(is_204(b"HTTP/1.1 204 No Content\r\n"));
        assert!(!is_204(b"HTTP/1.1 200 OK\r\n"));
        assert!(!is_204(b"HTTP/1.1 20"));
        assert!(!is_204(b""));
    }

    #[test]
    fn only_public_unicast_counts() {
        for a in [
            "198.18.0.5",
            "198.19.255.1",
            "192.168.0.1",
            "100.84.210.91",
            "127.0.0.1",
            "169.254.30.1",
            "192.0.2.1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "::1",
            "2001:db8::1",
            "2002:c000:0204::1",
            "198.51.100.7",
            "203.0.113.7",
        ] {
            assert!(!global(a.parse().unwrap()), "{a}");
        }
        for a in ["17.253.144.10", "198.20.0.1", "240e:96c:6400:601:3::1d"] {
            assert!(global(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn no_dns_server_is_unknown_and_the_run_keeps_its_budget() {
        let path = Path {
            interface: "lo".into(),
            source: "127.0.0.1".parse().unwrap(),
            source_kind: "test",
            dns: vec![],
        };
        let t = Instant::now();
        let s = run(&path);
        assert!(s.iter().all(|s| s.attempt == Attempt::NoName));
        assert!(t.elapsed() < BUDGET);
    }

    #[test]
    fn three_targets_three_organisations() {
        let mut orgs: Vec<_> = TARGETS.iter().map(|t| t.1).collect();
        orgs.dedup();
        assert_eq!(orgs.len(), TARGETS.len());
        assert!(TARGETS.len() > luyaz_api::execution::https::MIN_ORGS);
    }
}
