//! CHILL left dnsmasq pointing at a mihomo that is not there (1204-N1).
//!
//! `chill.sh apply_dns` writes `dhcp.lan_dns.noresolv=1` + `server=127.0.0.1` into the persistent
//! `/etc/config/dhcp`; only `flush`/`restore_dns` puts it back. `chill.sh stop` writes `disabled`
//! first and stops second, so a power cut between the two (or a missing `chill.sh`/`bin/mihomo`)
//! leaves the next boot with no CHILL and a LAN whose DNS goes to nobody.
//!
//! Done once at core start (no polling): [`check`] decides, `chill.sh restore-dns-if-orphan` does
//! the roll-back (it re-checks by itself). Not touched while CHILL may still be started by
//! rc.local (no `disabled`, both programs executable) — the core can be up before it — nor while
//! mihomo's pid is alive. The doctor row uses the same [`check`].

use std::path::{Path, PathBuf};
use std::time::Duration;

const CHILL_SH: &str = "/data/chill/chill.sh";
/// The safe-mode flag (`chill.init`, `luyaz-recover.sh`).
pub const SAFE: &str = "/data/luyaz/SAFE";

/// Where everything is (the tests point it at a fixture).
pub struct Paths {
    pub dhcp: PathBuf,
    pub dir: PathBuf,
    pub pidfile: PathBuf,
    pub proc: PathBuf,
    /// J1 global safe mode's flag: while it is there `chill.init` starts nothing (1212-D2)
    pub safe: PathBuf,
}

impl Paths {
    pub fn device() -> Paths {
        let h = |p: &str| PathBuf::from(crate::state::host_path(p));
        Paths {
            dhcp: h("/etc/config/dhcp"),
            dir: h("/data/chill"),
            pidfile: h("/tmp/chill.core.pid"),
            proc: h("/proc"),
            safe: h(SAFE),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Verdict {
    /// DNS is fine, or CHILL is (or is about to be) running
    Fine,
    /// DNS points at the proxy, nothing will run it, and a backup exists: roll back
    Rollback,
    /// the same, but there is no `dhcp.backup` to restore from: only report
    NoBackup,
}

/// uci's `/etc/config/dhcp` has the CHILL upstream: `noresolv '1'` and `server '127.0.0.1'`
/// (exactly: `127.0.0.1#5353` is somebody else's), in the `lan_dns` section.
pub fn points_at_proxy(dhcp: &str) -> bool {
    let (mut in_sec, mut noresolv, mut server) = (false, false, false);
    for l in dhcp.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            ["config", _, name, ..] => {
                in_sec = name.trim_matches(['\'', '"']) == "lan_dns";
            }
            ["config", ..] => in_sec = false,
            ["option", "noresolv", v] if in_sec => noresolv = v.trim_matches(['\'', '"']) == "1",
            ["list" | "option", "server", v] if in_sec => {
                server |= v.trim_matches(['\'', '"']) == "127.0.0.1";
            }
            _ => {}
        }
    }
    noresolv && server
}

fn executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// mihomo's pid file names a live process.
fn running(p: &Paths) -> bool {
    std::fs::read_to_string(&p.pidfile)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .is_some_and(|pid| p.proc.join(pid.to_string()).exists())
}

pub fn check(p: &Paths) -> Verdict {
    let Ok(dhcp) = std::fs::read_to_string(&p.dhcp) else {
        return Verdict::Fine;
    };
    if !points_at_proxy(&dhcp) || running(p) {
        return Verdict::Fine;
    }
    // in safe mode chill.init returns before starting anything: CHILL won't come up (1212-D2)
    let startable = !p.dir.join("disabled").exists()
        && !p.safe.exists()
        && executable(&p.dir.join("chill.sh"))
        && executable(&p.dir.join("bin/mihomo"));
    if startable {
        return Verdict::Fine;
    }
    if p.dir.join("dhcp.backup").is_file() {
        Verdict::Rollback
    } else {
        Verdict::NoBackup
    }
}

fn run_rollback() {
    let child = std::process::Command::new("sh")
        .arg(crate::state::host_path(CHILL_SH))
        .arg("restore-dns-if-orphan")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        eprintln!("[chill-dns-orphan] could not start chill.sh");
        return;
    };
    for _ in 0..300 {
        if let Ok(Some(st)) = child.try_wait() {
            eprintln!("[chill-dns-orphan] chill.sh restore-dns-if-orphan: {st}");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    eprintln!("[chill-dns-orphan] chill.sh restore-dns-if-orphan: timed out");
}

/// Once, at core start.
pub fn spawn() {
    let _ = std::thread::Builder::new()
        .name("chill-dns-orphan".into())
        .spawn(|| match check(&Paths::device()) {
            Verdict::Fine => {}
            Verdict::Rollback => {
                eprintln!("[chill-dns-orphan] dnsmasq points at 127.0.0.1 and CHILL will not start: rolling back");
                run_rollback();
            }
            Verdict::NoBackup => eprintln!(
                "[chill-dns-orphan] dnsmasq points at 127.0.0.1 and CHILL will not start, but there is no dhcp.backup: left alone"
            ),
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const ORPHAN: &str =
        "config dnsmasq 'lan_dns'\n\toption noresolv '1'\n\tlist server '127.0.0.1'\n";
    const PLAIN: &str = "config dnsmasq 'lan_dns'\n\toption domainneeded '1'\n";

    struct Fx(PathBuf, Paths);
    fn fx(name: &str, dhcp: &str) -> Fx {
        let d = std::env::temp_dir().join(format!("orphan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("chill/bin")).unwrap();
        std::fs::create_dir_all(d.join("proc")).unwrap();
        std::fs::write(d.join("dhcp"), dhcp).unwrap();
        let p = Paths {
            dhcp: d.join("dhcp"),
            dir: d.join("chill"),
            pidfile: d.join("pid"),
            proc: d.join("proc"),
            safe: d.join("SAFE"),
        };
        Fx(d, p)
    }
    fn exe(p: &Path) {
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_the_exact_chill_upstream_in_lan_dns_counts() {
        assert!(points_at_proxy(ORPHAN));
        assert!(!points_at_proxy(PLAIN));
        assert!(!points_at_proxy(
            "config dnsmasq 'lan_dns'\n\toption noresolv '1'\n\tlist server '127.0.0.1#5353'\n"
        ));
        assert!(!points_at_proxy(
            "config dnsmasq 'lan_dns'\n\tlist server '127.0.0.1'\n"
        ));
        assert!(!points_at_proxy(
            "config dnsmasq 'other'\n\toption noresolv '1'\n\tlist server '127.0.0.1'\n"
        ));
    }

    #[test]
    fn disabled_chill_with_a_proxy_upstream_is_rolled_back() {
        let f = fx("disabled", ORPHAN);
        exe(&f.1.dir.join("chill.sh"));
        exe(&f.1.dir.join("bin/mihomo"));
        std::fs::write(f.1.dir.join("disabled"), "").unwrap();
        std::fs::write(f.1.dir.join("dhcp.backup"), PLAIN).unwrap();
        assert_eq!(check(&f.1), Verdict::Rollback);
    }

    #[test]
    fn a_missing_or_unexecutable_program_is_rolled_back() {
        let f = fx("noexec", ORPHAN);
        exe(&f.1.dir.join("chill.sh"));
        std::fs::write(f.1.dir.join("bin/mihomo"), "x").unwrap(); // mode 644
        std::fs::write(f.1.dir.join("dhcp.backup"), PLAIN).unwrap();
        assert_eq!(check(&f.1), Verdict::Rollback);
    }

    #[test]
    fn no_backup_is_only_reported() {
        let f = fx("nobackup", ORPHAN);
        std::fs::write(f.1.dir.join("disabled"), "").unwrap();
        assert_eq!(check(&f.1), Verdict::NoBackup);
    }

    /// 1212-D2: in safe mode chill.init starts nothing, so a proxy upstream is an orphan even
    /// with no `disabled` and both programs executable.
    #[test]
    fn safe_mode_counts_as_not_starting() {
        let f = fx("safe", ORPHAN);
        exe(&f.1.dir.join("chill.sh"));
        exe(&f.1.dir.join("bin/mihomo"));
        std::fs::write(f.1.dir.join("dhcp.backup"), PLAIN).unwrap();
        assert_eq!(check(&f.1), Verdict::Fine, "rc.local will start it");
        std::fs::write(&f.1.safe, "").unwrap();
        assert_eq!(check(&f.1), Verdict::Rollback);
    }

    #[test]
    fn a_chill_that_rc_local_will_start_is_left_alone() {
        let f = fx("race", ORPHAN);
        exe(&f.1.dir.join("chill.sh"));
        exe(&f.1.dir.join("bin/mihomo"));
        std::fs::write(f.1.dir.join("dhcp.backup"), PLAIN).unwrap();
        assert_eq!(check(&f.1), Verdict::Fine);
    }

    #[test]
    fn a_running_mihomo_or_normal_dns_is_left_alone() {
        let f = fx("running", ORPHAN);
        std::fs::write(f.1.dir.join("disabled"), "").unwrap();
        std::fs::write(f.1.dir.join("dhcp.backup"), PLAIN).unwrap();
        std::fs::write(&f.1.pidfile, "4242\n").unwrap();
        std::fs::create_dir(f.1.proc.join("4242")).unwrap();
        assert_eq!(check(&f.1), Verdict::Fine);
        let g = fx("plain", PLAIN);
        std::fs::write(g.1.dir.join("disabled"), "").unwrap();
        assert_eq!(check(&g.1), Verdict::Fine);
        let h = fx("unreadable", PLAIN);
        std::fs::remove_file(&h.1.dhcp).unwrap();
        assert_eq!(check(&h.1), Verdict::Fine);
    }
}
