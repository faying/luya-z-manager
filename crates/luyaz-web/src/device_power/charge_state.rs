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
    let detail = match stop_line(c, reason, l) {
        Some(line) => match l {
            Lang::En => format!("{detail}. {line}"),
            Lang::Zh => format!("{detail}。{line}"),
        },
        None => detail,
    };
    Some(Said { tone, head, detail })
}

/// Which stop is on, from the core's `stop_mode` (`hold` / `cut`), with why it can only be a cut
/// when the charger is not one Hold works on (measured on u60g, 2026-12-22: a fixed-PD charger
/// holds the battery at about 0 mA; on PPS the same writes only lower the current, +2.3 A).
/// `None` for a core that does not say, or when charging is not stopped.
fn stop_line(c: &Value, reason: &str, l: Lang) -> Option<String> {
    let mode = c["stop_mode"].as_str()?;
    let ty = c["charger_type"].as_str().unwrap_or("");
    Some(match mode {
        "hold" => l
            .pick(
                "Held: the charger powers the device directly",
                "停住（充电器直接供电）",
            )
            .to_owned(),
        "cut" => {
            let base = l.pick(
                "Input cut: the battery powers the device",
                "切断输入（电池供电）",
            );
            let why = if reason == "heat" {
                Some(l.pick(
                    "A heat pause always cuts the input",
                    "热保护暂停一律切断输入",
                ).to_owned())
            } else if c["over_limit"].as_bool() == Some(true) {
                Some(l.pick(
                    "The battery is above the limit, so it runs on the battery down to the limit first",
                    "电量高于上限，先用电池放到上限",
                ).to_owned())
            } else if ty == "PD_PPS" {
                Some(l.pick(
                    "On a PPS charger holding only lowers the current (the battery still charges at about 2 A), so the input has to be cut",
                    "这个充电器走 PPS：停住在 PPS 下只能限流（电池仍以约 2 A 充电），所以只能切断输入",
                ).to_owned())
            } else if c["hold_given_up"].as_bool() == Some(true) {
                Some(l.pick(
                    "Holding did not take on this charger, so the input is cut",
                    "这个充电器上停住没有生效，所以改为切断输入",
                ).to_owned())
            } else if c["hold_allowed"].as_bool() == Some(false) {
                Some(match l {
                    Lang::En => format!("Holding is only proven on fixed PD chargers (this one: {}), so the input is cut", if ty.is_empty() { "unknown" } else { ty }),
                    Lang::Zh => format!("停住只在固定 PD 充电器上验证过（这个：{}），所以切断输入", if ty.is_empty() { "未知" } else { ty }),
                })
            } else {
                None
            };
            match (why, l) {
                (Some(w), Lang::En) => format!("{base} ({w})"),
                (Some(w), Lang::Zh) => format!("{base}（{w}）"),
                (None, _) => base.to_owned(),
            }
        }
        _ => return None,
    })
}
