//! 「充电记录」 on /router/device: u60d's `/battery/charges` (one record per time on the charger,
//! core `longterm/charges.rs`), the running one first, then the newest finished ones.

use serde_json::Value;

use crate::device_power::Row;
use crate::i18n::Lang;

/// Finished records on the page (the core keeps 100).
const SHOWN: usize = 10;

#[derive(Default)]
pub struct Sessions {
    pub note: Option<String>,
    pub rows: Vec<Row>,
}

impl Sessions {
    pub fn is_empty(&self) -> bool {
        self.note.is_none() && self.rows.is_empty()
    }
}

fn span(secs: i64, l: Lang) -> String {
    let m = (secs + 30) / 60;
    match (m / 60, m % 60) {
        (0, m) => format!("{m} {}", l.pick("min", "分钟")),
        (h, m) => format!("{h} {} {m} {}", l.pick("h", "小时"), l.pick("min", "分")),
    }
}

fn watts(mw: i64) -> String {
    format!("{:.1} W", mw as f64 / 1000.0)
}

fn pct(v: &Value) -> String {
    v.as_i64().map_or_else(|| "—".into(), |x| format!("{x}%"))
}

fn row(r: &Value, running: bool, l: Lang) -> Option<Row> {
    let duration = r["duration_s"].as_i64()?;
    let when = r["start"].as_i64().map_or_else(
        || l.pick("Time unknown", "时间未知").to_string(),
        // "MM-DD HH:MM"
        |t| crate::scheduler::fmt_at(t).chars().skip(5).collect(),
    );
    let mut facts = vec![
        format!("{} → {}", pct(&r["soc_from"]), pct(&r["soc_to"])),
        format!(
            "{} {} mAh",
            l.pick("added", "充入"),
            r["mah"].as_i64().unwrap_or(0)
        ),
        span(duration, l),
    ];
    if let Some(p) = r["peak_mw"].as_i64() {
        facts.push(format!("{} {}", l.pick("peak", "峰值"), watts(p)));
    }
    if let Some(t) = r["temp_max_dc"].as_i64() {
        facts.push(format!(
            "{} {:.1} ℃",
            l.pick("max", "最高"),
            t as f64 / 10.0
        ));
    }
    if r["full"] == true {
        facts.push(l.pick("reached full", "已充满").into());
    }
    if r["end_reason"] == "interrupted" {
        facts.push(l.pick("cut short by a restart", "重启中断").into());
    } else if r["end_reason"] == "unplugged" {
        facts.push(l.pick("unplugged", "拔电结束").into());
    }
    if r["gaps"] == true {
        facts.push(l.pick("some readings missed", "有漏读").into());
    }
    Some(Row {
        label: if running {
            format!("{} · {when}", l.pick("Charger connected", "本次插电"))
        } else {
            when
        },
        sub: Some(facts.join(" · ")),
        value: r["avg_mw"].as_i64().map_or_else(
            || "—".into(),
            |p| format!("{} {}", l.pick("avg", "平均"), watts(p)),
        ),
        mono: true,
    })
}

/// The section for u60d's answer. `failed` with no answer: an older core or a failed read says
/// nothing rather than a wrong "no records".
pub fn view(data: Option<&Value>, failed: bool, l: Lang) -> Sessions {
    let say = |en, zh| Sessions {
        note: Some(l.pick(en, zh).to_string()),
        rows: Vec::new(),
    };
    let Some(d) = data else {
        return if failed {
            say(
                "Can't read the charge records right now.",
                "暂时读不到充电记录。",
            )
        } else {
            Sessions::default()
        };
    };
    if d["available"].as_bool() != Some(true) {
        return say(
            "No charge records on this device: long-term records are off (LUYAZ_LONGTERM=1 in /data/luyaz/core/core.env turns them on).",
            "这台设备没有充电记录：长期记录没开（在 /data/luyaz/core/core.env 加 LUYAZ_LONGTERM=1 可开启）。",
        );
    }
    let mut rows: Vec<Row> = row(&d["current"], true, l).into_iter().collect();
    if let Some(list) = d["sessions"].as_array() {
        rows.extend(list.iter().take(SHOWN).filter_map(|r| row(r, false, l)));
    }
    if d["readable"] == false {
        return Sessions {
            note: Some(
                l.pick(
                    "The charge record file can't be read.",
                    "充电记录文件读不出来。",
                )
                .into(),
            ),
            rows,
        };
    }
    if rows.is_empty() {
        return say(
            "Nothing recorded yet: the first record appears after the charger has been connected.",
            "还没有记录：插一次充电器就有了。",
        );
    }
    Sessions { note: None, rows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rec(start: Value, reason: &str) -> Value {
        json!({"start": start, "duration_s": 4800, "soc_from": 20, "soc_to": 80, "mah": 3200,
               "avg_mw": 12_340, "peak_mw": 18_000, "temp_max_dc": 412, "full": false,
               "end_reason": reason, "gaps": false})
    }

    #[test]
    fn running_first_then_the_newest_ten() {
        let list: Vec<Value> = (0..12)
            .map(|_| rec(json!(1_791_774_000), "unplugged"))
            .collect();
        let d = json!({"available": true, "readable": true, "current": rec(Value::Null, ""), "sessions": list});
        let v = view(Some(&d), false, Lang::Zh);
        assert_eq!(v.rows.len(), SHOWN + 1);
        assert_eq!(v.rows[0].label, "本次插电 · 时间未知");
        let r = &v.rows[1];
        assert_eq!(
            (r.label.as_str(), r.value.as_str()),
            ("10-12 03:00", "平均 12.3 W")
        );
        let sub = r.sub.as_deref().unwrap();
        for part in [
            "20% → 80%",
            "充入 3200 mAh",
            "1 小时 20 分",
            "峰值 18.0 W",
            "最高 41.2 ℃",
            "拔电结束",
        ] {
            assert!(sub.contains(part), "{sub}");
        }
    }

    #[test]
    fn each_empty_case_says_why() {
        let off = view(Some(&json!({"available": false})), false, Lang::Zh);
        assert!(off.note.unwrap().contains("LUYAZ_LONGTERM"));
        let none = view(
            Some(&json!({"available": true, "current": null, "sessions": []})),
            false,
            Lang::Zh,
        );
        assert!(none.note.unwrap().contains("还没有记录"));
        let bad = view(
            Some(&json!({"available": true, "readable": false, "sessions": []})),
            false,
            Lang::Zh,
        );
        assert!(bad.note.unwrap().contains("读不出来"));
        assert!(view(None, false, Lang::Zh).is_empty());
        assert!(view(None, true, Lang::Zh).note.is_some());
    }
}
