//! One doctor row for whole-home ad blocking (`engines/adblock.rs`). No row while it is off and
//! nothing of it is in place; otherwise what the files say, from reads only (no nft call here): on
//! but not in dnsmasq, on but no rule list yet, off but the rules are still loaded, SAFE with the
//! rules still loaded. The forced-DNS table itself is checked by `adblock.sh status` (the API's
//! `forced_dns`), not here.

use super::{Row, row};
use crate::engines::adblock::Files;
use std::path::Path;

pub fn rows(c: &super::Cfg) -> Option<Row> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let f = Files::read(
        Path::new(&c.adblock_dir),
        Path::new(&c.adblock_runtime),
        Path::new(&c.safe),
        now,
    );
    verdict(&f)
}

pub(super) fn verdict(f: &Files) -> Option<Row> {
    let hm = |t: i64| {
        format!(
            "{:02}:{:02}",
            t.rem_euclid(86400) / 3600,
            t.rem_euclid(3600) / 60
        )
    };
    let (level, zh, en): (&'static str, String, String) = if f.safe && f.runtime {
        (
            "warn",
            "SAFE 开着，但去广告的规则还在 dnsmasq 里（核心会在一分钟内撤掉）".into(),
            "SAFE is on but the ad-block rules are still in dnsmasq (the core takes them out within a minute)".into(),
        )
    } else if f.safe || (!f.on && !f.runtime) {
        return None;
    } else if !f.on {
        (
            "warn",
            "去广告已关，但规则还在 dnsmasq 里（核心会在一分钟内撤掉）".into(),
            "ad blocking is off but its rules are still in dnsmasq (the core takes them out within a minute)".into(),
        )
    } else if f.pause_until > 0 {
        (
            "ok",
            format!("去广告暂停到 {}", hm(f.pause_until)),
            format!("ad blocking paused until {}", hm(f.pause_until)),
        )
    } else if !f.has_rules {
        (
            "warn",
            "去广告开着，但规则表还没下载（核心会自己拉；在漫游时不拉）".into(),
            "ad blocking is on but the rule list is not downloaded yet (the core pulls it; not while roaming)".into(),
        )
    } else if !f.runtime {
        (
            "warn",
            "去广告开着，但规则没装进 dnsmasq（核心一分钟内会装；一直不行就看 adblock.sh status）".into(),
            "ad blocking is on but the rules are not in dnsmasq (the core loads them within a minute; else adblock.sh status)".into(),
        )
    } else {
        (
            "ok",
            format!("去广告开着：{} 条规则", f.count),
            format!("ad blocking on: {} rules", f.count),
        )
    };
    Some(row(level, "adblock", "去广告", zh, "Ad blocking", en))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Files {
        Files {
            on: true,
            has_rules: true,
            count: 166_000,
            runtime: true,
            ..Files::default()
        }
    }

    #[test]
    fn no_row_while_off_and_clean() {
        assert!(verdict(&Files::default()).is_none());
        assert!(
            verdict(&Files {
                safe: true,
                on: true,
                ..Files::default()
            })
            .is_none()
        );
    }

    #[test]
    fn rows_for_each_state() {
        let r = verdict(&on()).unwrap();
        assert_eq!((r.level, r.id), ("ok", "adblock"));
        assert!(r.detail.contains("166000"));
        let r = verdict(&Files {
            runtime: false,
            ..on()
        })
        .unwrap();
        assert_eq!(r.level, "warn");
        assert!(r.detail.contains("没装进 dnsmasq"));
        let r = verdict(&Files {
            has_rules: false,
            runtime: false,
            ..on()
        })
        .unwrap();
        assert!(r.detail.contains("还没下载"), "{}", r.detail);
        let r = verdict(&Files {
            pause_until: 8 * 3600 + 5 * 60,
            runtime: false,
            ..on()
        })
        .unwrap();
        assert_eq!(r.level, "ok");
        assert!(r.detail.contains("08:05"), "{}", r.detail);
        let r = verdict(&Files { on: false, ..on() }).unwrap();
        assert_eq!(r.level, "warn");
        let r = verdict(&Files { safe: true, ..on() }).unwrap();
        assert!(r.detail_en.contains("SAFE"));
    }
}
