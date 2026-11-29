//! The charge state in words, from `charge-control`'s `reason` and `override`
//! (`docs/designs/touch-battery-charging.md`). The core decides why charging is stopped; this only
//! says it, with the touch screen's words (touch-ui `data/battery.rs` `state_words`; English as in
//! its `lang/en.tsv`).

use serde_json::Value;

use super::{cap_known, facts, int};
use crate::i18n::Lang;

pub struct Said {
    pub tone: &'static str,
    /// Why it is (not) charging, in a few words.
    pub head: String,
    pub detail: String,
}

/// None: a core that gives no `reason` (the page keeps its older lines).
pub fn say(c: &Value, l: Lang) -> Option<Said> {
    let reason = c["reason"].as_str()?;
    let ovr = c["override"].as_str().unwrap_or("none");
    let limit_on = c["charge_limit_enabled"].as_bool() == Some(true);
    let limit = int(&c["charge_limit"]).unwrap_or(0);
    let resumes_at = (limit - int(&c["hysteresis"]).unwrap_or(0)).max(0);
    let full = cap_known(c) && int(&c["capacity"]).is_some_and(|n| n >= 100);
    let (tone, head) = match reason {
        "unplugged" => ("neutral", l.pick("Not plugged in", "未接电源")),
        "heat" => ("warn", l.pick("Paused: too hot", "因为热暂停")),
        "manual" => ("warn", l.pick("Off until unplugged", "暂停到拔电")),
        // the words carry the number: below
        "limit" => ("ok", ""),
        "other" => ("warn", l.pick("Charging stopped", "已停充")),
        "full_once" | "none" if full => ("ok", l.pick("Fully charged", "已充满")),
        "full_once" => ("ok", l.pick("To 100% this time", "这次充到 100%")),
        "none" => ("ok", l.pick("Charging", "充电中")),
        // "unknown", and a word from a newer core
        _ => ("neutral", l.pick("Charge state unread", "读不到充电状态")),
    };
    let head = match (reason, l) {
        ("limit", Lang::En) => format!("Held at {limit}%"),
        ("limit", Lang::Zh) => format!("保持在 {limit}%"),
        _ => head.to_owned(),
    };
    // 「这次充到 100%」 is said to be in force whatever the headline is
    let detail = if ovr == "full_once" {
        if reason == "heat" {
            l.pick(
                "“To 100% this time” is on: paused while hot, starts once cool; ends when unplugged",
                "「这次充到 100%」生效中：热保护暂停中，降温后开始充；拔电后自动失效",
            )
            .to_owned()
        } else if limit_on {
            match l {
                Lang::En => format!(
                    "“To 100% this time” is on: ends when unplugged, then back to the {limit}% limit"
                ),
                Lang::Zh => format!("「这次充到 100%」生效中：拔电后自动失效，回到上限 {limit}%"),
            }
        } else {
            l.pick(
                "“To 100% this time” is on: ends when unplugged",
                "「这次充到 100%」生效中：拔电后自动失效",
            )
            .to_owned()
        }
    } else {
        match reason {
            "limit" => match l {
                Lang::En => format!("Stops at the limit, resumes at {resumes_at}%"),
                Lang::Zh => format!("到上限后停充，降到 {resumes_at}% 再充"),
            },
            "manual" => l.pick("Ends when unplugged", "拔电后自动失效").to_owned(),
            "other" => l
                .pick("The hardware has paused charging", "硬件已暂停充电")
                .to_owned(),
            // the heat comes first in the core's answer; the manual stop outlasts it
            "heat" if ovr == "stop" => l
                .pick(
                    "“Off until unplugged” is on too: charging stays off after cooling",
                    "「暂停到拔电」也开着：降温后不恢复充电",
                )
                .to_owned(),
            _ => facts(c, l),
        }
    };
    Some(Said { tone, head, detail })
}
