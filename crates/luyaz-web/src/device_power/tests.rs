use super::*;

fn charge(v: Value) -> Got {
    let mut g = Got::default();
    g.charge.put(Ok(v));
    g
}

#[test]
fn flags_read_the_firmware_strings() {
    assert_eq!(flag(&json!("1")), Some(true));
    assert_eq!(flag(&json!("0")), Some(false));
    assert_eq!(flag(&json!(1)), Some(true));
    assert_eq!(flag(&json!(null)), None);
    assert_eq!(flag(&json!("yes")), None);
}

#[test]
fn the_draft_must_be_in_the_agents_range() {
    let f = |on: Value, l: Value, h: Value| ChargeIn { on, limit: l, hyst: h };
    assert_eq!(
        check(&f(json!(true), json!(80), json!(5))),
        Some(Draft { on: true, limit: 80, hyst: 5 })
    );
    assert!(check(&f(json!(true), json!("90"), json!("20"))).is_some(), "strings are read too");
    assert!(check(&f(json!(true), json!(49), json!(5))).is_none());
    assert!(check(&f(json!(true), json!(101), json!(5))).is_none());
    assert!(check(&f(json!(true), json!(80), json!(0))).is_none());
    assert!(check(&f(json!(true), json!(80), json!(21))).is_none());
    assert!(check(&f(json!(null), json!(80), json!(5))).is_none());
    assert!(check(&ChargeIn::default()).is_none());
}

#[test]
fn the_status_says_what_the_device_says() {
    let g = charge(json!({"capacity":62,"battery_status":"Charging","charge_limit_enabled":true,
        "charge_limit":80,"hysteresis":5,"charging_stopped":false}));
    let (tone, state, reason, meta, retry) = status(&g, Lang::En);
    assert_eq!((tone, state.as_str()), ("ok", "Battery 62%"));
    assert_eq!(reason.as_deref(), Some("Status: Charging, Charge limit 80%"));
    assert!(meta.is_none() && !retry);
    let stopped = charge(json!({"capacity":80,"battery_status":"Not charging","charge_limit_enabled":true,
        "charge_limit":80,"hysteresis":5,"charging_stopped":true}));
    let (tone, state, reason, ..) = status(&stopped, Lang::Zh);
    assert_eq!((tone, state.as_str()), ("warn", "电量 80% · 已停止充电"));
    assert!(reason.unwrap().contains("75%"));
    // sysfs unreadable: capacity 0 and no status is "not readable", not 0%
    let (tone, state, ..) = status(&charge(json!({"capacity":0,"battery_status":""})), Lang::En);
    assert_eq!((tone, state.as_str()), ("warn", "Battery level not readable"));
    // no answer yet / refused
    assert_eq!(status(&Got::default(), Lang::En).1, "Reading battery…");
    let mut down = Got::default();
    down.charge.put(Err(Fail::Unreachable));
    let (tone, state, _, _, retry) = status(&down, Lang::En);
    assert_eq!((tone, state.as_str(), retry), ("bad", "Can't read the battery state", true));
    // an older answer kept after a failure is stale, said so
    let mut old = charge(json!({"capacity":50,"battery_status":"Full"}));
    old.charge.put(Err(Fail::Unreachable));
    let (tone, _, _, meta, _) = status(&old, Lang::En);
    assert_eq!(tone, "stale");
    assert!(meta.unwrap().starts_with("Numbers stopped at"));
}

#[test]
fn the_form_is_sent_with_its_values_and_a_skeleton_before() {
    let f = form_html(Lang::En, Some(Draft { on: true, limit: 80, hyst: 5 }));
    assert!(f.starts_with("<div id=\"dc-form\" data-signals="), "{f}");
    for s in ["&#34;_cle&#34;:true", "&#34;_cll&#34;:80", "&#34;_c0h&#34;:5", "include: /^_cl/", "id=\"dc-limit\"", "id=\"dc-hyst\"", "aria-valuetext=\"80%\""] {
        assert!(f.contains(s), "{s}: {f}");
    }
    assert!(!f.contains("display:none\"><div class=\"dc-slider__head"), "sliders shown when the limit is on");
    let off = form_html(Lang::En, Some(Draft { on: false, limit: 90, hyst: 3 }));
    assert!(off.contains("<div class=\"dc-slider\" data-show=\"$_cle\" style=\"display:none\">"), "{off}");
    let sk = form_html(Lang::En, None);
    assert!(sk.starts_with("<div id=\"dc-form\"><div class=\"nd-group\">") && !sk.contains("data-signals") && !sk.contains("<button"));
    // the same render twice is the same HTML: the stream never pushes it again
    assert_eq!(f, form_html(Lang::En, Some(Draft { on: true, limit: 80, hyst: 5 })));
}

#[test]
fn a_switch_the_device_did_not_report_is_off_with_a_dash() {
    let mut g = charge(json!({"charging_stopped":false}));
    g.ps.put(Ok(json!({})));
    g.fb.put(Ok(json!({"fast_boot":"1"})));
    let (rows, err) = mode_rows(&g, Lang::En);
    assert!(err.is_none());
    let by = |k: &str| rows.iter().find(|r| r.key == k).unwrap();
    assert_eq!((by("dps").on, by("dps").disabled), (Some(false), false));
    assert_eq!((by("ps").on, by("ps").disabled), (None, true));
    assert_eq!(by("ps").sub, "The device didn't report this setting.");
    assert_eq!((by("fb").on, by("fb").disabled, by("fb").want()), (Some(true), false, false));
    // not read yet: reading, disabled
    let (rows, _) = mode_rows(&Got::default(), Lang::Zh);
    assert!(rows.iter().all(|r| r.disabled && r.sub.contains("正在读取")));
    // a failed read says why
    let mut bad = Got::default();
    bad.ps.put(Err(Fail::Unreachable));
    assert!(mode_rows(&bad, Lang::En).1.unwrap().starts_with("Couldn't read power-save mode"));
}

#[test]
fn battery_details_keep_every_old_row() {
    let b = json!({"status":"Discharging","capacity":70,"voltage_uv":4_120_000,"current_ua":-350_000,
        "temperature":315,"charge_full_uah":11_011_000,"charge_full_design_uah":10_214_000,"cycle_count":66,
        "charger":{"online":false,"voltage_uv":31_000,"current_ua":0},
        "estimate":{"state":"ok","kind":"discharging_eta","minutes":272,"target_pct":100}});
    let rows = battery_rows(&b, Some(false), Lang::En);
    let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(labels, ["Estimate", "Battery", "Charger input", "Voltage", "Current", "Temperature", "Health", "Cycles", "Full / design capacity"]);
    let v = |l: &str| rows.iter().find(|r| r.label == l).unwrap().value.clone();
    assert_eq!(v("Estimate"), "About 4 h 32 min left");
    assert_eq!(v("Battery"), "Out 1.4 W");
    assert_eq!(v("Charger input"), "Not plugged in");
    assert_eq!(v("Voltage"), "4.12 V");
    assert_eq!(v("Current"), "-350 mA");
    assert_eq!(v("Temperature"), "31.5 °C");
    assert_eq!(v("Health"), "108%".replace("108%", "100%+ (fuel-gauge estimate)"));
    assert_eq!(v("Cycles"), "66");
    assert_eq!(v("Full / design capacity"), "11011 / 10214 mAh");
    // plugged in and charging: input watts and the device's own draw
    let c = json!({"voltage_uv":4_000_000,"current_ua":1_000_000,"charger":{"online":true,"voltage_uv":9_000_000,"current_ua":900_000},
        "estimate":{"state":"estimating"}});
    let rows = battery_rows(&c, Some(true), Lang::Zh);
    let v = |l: &str| rows.iter().find(|r| r.label == l).unwrap().value.clone();
    assert_eq!(v("预估"), "—");
    assert_eq!(v("电池"), "充入 4.0 W");
    assert_eq!(v("充电器输入"), "8.1 W");
    assert_eq!(v("整机"), "整机约 4.1 W（含转换损耗）");
    // the vendor records (core health_zte): both counters and health figures, named by source
    let mut z = b.clone();
    z["health_zte"] = json!({"soh":100,"cycles_record":31,"high_soc_min":38257,"recorded_min":60559,
        "customer_mode":1,"ui_chg_policy_mode":5,"charger_type":"DCP"});
    let rows = battery_rows(&z, Some(false), Lang::Zh);
    let v = |l: &str| rows.iter().find(|r| r.label == l).map(|r| r.value.clone());
    assert_eq!(v("健康度").unwrap(), "100%+（电量计估算）（原厂估算 100%）");
    assert_eq!(v("循环次数").unwrap(), "66（电量计）· 31（原厂记录）");
    assert_eq!(v("高电量时间").unwrap(), "26.6 天（共记录 42.1 天）");
    assert_eq!(v("长充保护").unwrap(), "默认");
    assert_eq!(v("充电器类型"), None, "not plugged: no charger type");
    let rows = battery_rows(&z, Some(true), Lang::En);
    assert_eq!(rows.iter().find(|r| r.label == "Charger type").unwrap().value, "DCP");
    assert!(rows.iter().all(|r| !r.value.contains("bypass")));
    // plugged unknown: the charger's own `online` decides
    let rows = battery_rows(&json!({"charger":{"online":true,"current_ua":0}}), None, Lang::En);
    assert_eq!(rows.iter().find(|r| r.label == "Charger input").unwrap().value, "No input");
}

#[test]
fn the_dialogs_say_what_how_long_and_how_to_recover() {
    for k in [Rst::Reboot, Rst::Off, Rst::Reset] {
        for l in [Lang::En, Lang::Zh] {
            let c = rst_confirm(k, l);
            assert_eq!(c.tier, write::Tier::Dialog);
            assert!(c.cuts_uplink && c.downtime.is_some() && c.recovery.is_some() && !c.what.is_empty());
            assert_eq!(c.word.is_some(), k == Rst::Reset);
            assert_eq!(c.danger, k == Rst::Reset);
        }
    }
    assert_eq!(rst_confirm(Rst::Reset, Lang::Zh).word.as_deref(), Some("恢复出厂"));
    assert_eq!(rst_confirm(Rst::Reset, Lang::En).word.as_deref(), Some("factory reset"));
    assert!(rst_confirm(Rst::Off, Lang::En).recovery.unwrap().contains("power button"));
    assert!(write::word_ok(reset_word(Lang::En), " factory reset "));
    assert!(!write::word_ok(reset_word(Lang::En), "factory"));
    assert_eq!(rst_key("poweroff"), None);
    assert_eq!(Rst::Off.path(), "/api/device/poweroff");
}

#[test]
fn one_write_at_a_time() {
    let a = Guard::take().expect("free");
    assert!(Guard::take().is_none());
    drop(a);
    assert!(Guard::take().is_some());
}

#[test]
fn a_reply_is_judged_by_the_readback_never_by_itself() {
    let ok = || Ok(json!(null));
    assert_eq!(judged(ok(), Some(true), "x".into(), Lang::En), write::Outcome::Applied("x".into()));
    assert_eq!(judged(ok(), Some(false), "x".into(), Lang::En), write::Outcome::Accepted);
    assert_eq!(judged(ok(), None, "x".into(), Lang::En), write::Outcome::Accepted);
    assert_eq!(judged(Err(Fail::Unreachable), None, "x".into(), Lang::En), write::Outcome::Unknown);
    assert_eq!(judged(Err(Fail::Unreachable), Some(true), "x".into(), Lang::En), write::Outcome::Applied("x".into()));
    assert!(matches!(
        judged(Err(Fail::Refused(400, "limit must be 50-100".into(), String::new())), Some(false), "x".into(), Lang::En),
        write::Outcome::Failed(_)
    ));
}

/// Heat care's row reads the core's `heat` block (thermal-care §4.3).
#[test]
fn heat_row_says_level_and_what_it_holds() {
    assert!(heat_row(&json!(null), Lang::Zh).is_none());
    let n = heat_row(&json!({"level":"normal","since":null,"charge_paused":false,"chill":""}), Lang::Zh).unwrap();
    assert_eq!(n.value, "正常");
    // 1793246400 = 10-29 04:00 on the device clock (local labelled UTC)
    let h = heat_row(
        &json!({"level":"hot","since":1793246400,"charge_paused":true,"chill":"hot","chill_now":"hot","stock_protect":1}),
        Lang::Zh,
    )
    .unwrap();
    assert_eq!(h.value, "热 · 暂停充电 · CHILL 省电档 · 04:00 起 · 原厂保护在限流");
    let m = heat_row(
        &json!({"level":"warm","since":1793246400,"charge_paused":false,"manual_resume":true,"chill":""}),
        Lang::En,
    )
    .unwrap();
    assert_eq!(m.value, "Warm · charging on (you resumed it) · since 04:00");
}

/// No Chinese: ASCII but for the curly quotes around a switch's name.
fn english(s: &str) -> bool {
    s.chars().all(|c| c.is_ascii() || matches!(c, '“' | '”'))
}

/// A new core's GET charge-control `data`.
fn state(reason: &str, ovr: &str, capacity: i64) -> Value {
    json!({"capacity":capacity,"battery_status":"Not charging","charge_limit_enabled":true,"charge_limit":80,
        "hysteresis":5,"charging_stopped":matches!(reason, "heat"|"manual"|"limit"|"other"),
        "manual_override":ovr != "none","override":ovr,"plugged":reason != "unplugged","reason":reason})
}

#[test]
fn each_reason_is_said_as_on_the_touch_screen() {
    for (reason, ovr, cap, tone, zh, en) in [
        ("unplugged", "none", 62, "neutral", "未接电源", "Not plugged in"),
        ("heat", "none", 62, "warn", "因为热暂停", "Paused: too hot"),
        ("manual", "stop", 62, "warn", "暂停到拔电", "Off until unplugged"),
        ("limit", "none", 80, "ok", "保持在 80%", "Held at 80%"),
        ("other", "none", 62, "warn", "已停充", "Charging stopped"),
        ("full_once", "full_once", 85, "ok", "这次充到 100%", "To 100% this time"),
        ("full_once", "full_once", 100, "ok", "已充满", "Fully charged"),
        ("none", "none", 62, "ok", "充电中", "Charging"),
        ("none", "none", 100, "ok", "已充满", "Fully charged"),
        ("unknown", "none", 62, "neutral", "读不到充电状态", "Charge state unread"),
        ("a_newer_word", "none", 62, "neutral", "读不到充电状态", "Charge state unread"),
    ] {
        let g = charge(state(reason, ovr, cap));
        let (t, line, ..) = status(&g, Lang::Zh);
        assert_eq!((t, line), (tone, format!("电量 {cap}% · {zh}")), "{reason}");
        let (_, line, detail, ..) = status(&g, Lang::En);
        assert_eq!(line.to_lowercase(), format!("battery {cap}%, {en}").to_lowercase(), "{reason}");
        assert!(line[line.find(", ").unwrap() + 2..].starts_with(|c: char| c.is_lowercase()), "{line}");
        let detail = detail.unwrap();
        assert!(english(&detail), "{reason}: {detail}");
        // the switch's row says the same, since it is on for the limit's and the heat's stops too
        let (rows, _) = mode_rows(&g, Lang::Zh);
        assert_eq!(rows[0].now, Some(format!("当前 · {zh}")), "{reason}");
        assert!(rows[0].sub.starts_with("切断充电输入") && rows[1].now.is_none() && rows[2].now.is_none());
        if reason != "unknown" {
            assert_eq!(rows[0].on, Some(matches!(reason, "heat" | "manual" | "limit" | "other")));
            assert!(!rows[0].disabled, "{reason}");
        }
        assert_eq!(mode_rows(&g, Lang::En).0[0].now, Some(format!("Now · {en}")), "{reason}");
    }
}

#[test]
fn the_detail_under_the_state() {
    let d = |v: Value, l: Lang| status(&charge(v), l).2.unwrap();
    assert_eq!(d(state("limit", "none", 80), Lang::Zh), "到上限后停充，降到 75% 再充");
    assert_eq!(d(state("limit", "none", 80), Lang::En), "Stops at the limit, resumes at 75%");
    assert_eq!(d(state("manual", "stop", 62), Lang::Zh), "拔电后自动失效");
    assert_eq!(d(state("other", "none", 62), Lang::Zh), "硬件已暂停充电");
    assert_eq!(d(state("other", "none", 62), Lang::En), "The hardware has paused charging");
    assert_eq!(d(state("heat", "none", 62), Lang::Zh), "状态：未充电，充电上限 80%");
    assert_eq!(d(state("heat", "stop", 62), Lang::Zh), "「暂停到拔电」也开着：降温后不恢复充电");
    let en = d(state("heat", "stop", 62), Lang::En);
    assert_eq!(en, "“Off until unplugged” is on too: charging stays off after cooling");
    assert!(english(&en) && !english("暂停"));
    // an older core: no 「当前」 line
    assert!(mode_rows(&charge(json!({"charging_stopped":false})), Lang::Zh).0[0].now.is_none());
    assert_eq!(d(state("unplugged", "none", 62), Lang::En), "Status: Not charging, Charge limit 80%");
}

#[test]
fn full_once_is_said_to_be_on_whatever_the_headline_is() {
    for (reason, cap) in [("full_once", 85), ("full_once", 100), ("heat", 60), ("unknown", 60), ("other", 60)] {
        let g = charge(state(reason, "full_once", cap));
        let zh = status(&g, Lang::Zh).2.unwrap();
        assert!(zh.starts_with("「这次充到 100%」生效中") && zh.contains("拔电后自动失效"), "{reason}: {zh}");
        let en = status(&g, Lang::En).2.unwrap();
        assert!(en.starts_with("“To 100% this time” is on:") && en.contains("ends when unplugged"), "{reason}: {en}");
    }
    // the heat comes first: it is waiting
    let (tone, line, detail, ..) = status(&charge(state("heat", "full_once", 60)), Lang::Zh);
    assert_eq!((tone, line.as_str()), ("warn", "电量 60% · 因为热暂停"));
    assert_eq!(detail.unwrap(), "「这次充到 100%」生效中：热保护暂停中，降温后开始充；拔电后自动失效");
    // back to the limit after it, said only when there is one
    let mut v = state("full_once", "full_once", 85);
    assert!(status(&charge(v.clone()), Lang::Zh).2.unwrap().ends_with("回到上限 80%"));
    v["charge_limit_enabled"] = json!(false);
    assert_eq!(status(&charge(v), Lang::Zh).2.unwrap(), "「这次充到 100%」生效中：拔电后自动失效");
}

#[test]
fn an_unreadable_battery_level_leaves_the_reason_alone() {
    let mut v = state("unknown", "none", 0);
    v["battery_status"] = json!("");
    let (tone, line, ..) = status(&charge(v), Lang::Zh);
    assert_eq!((tone, line.as_str()), ("neutral", "读不到充电状态"));
    let mut v = state("none", "none", 0);
    v["battery_status"] = json!("");
    let (tone, line, ..) = status(&charge(v), Lang::Zh);
    assert_eq!((tone, line.as_str()), ("warn", "充电中"));
    // an older answer is still marked stale
    let mut old = charge(state("limit", "none", 80));
    old.charge.put(Err(Fail::Unreachable));
    assert_eq!(status(&old, Lang::Zh).0, "stale");
}

#[test]
fn the_stop_confirm_says_when_it_ends() {
    let new = state("limit", "none", 80);
    let old = json!({"charge_limit_enabled":false,"charging_stopped":false});
    assert!(dps_what(&new, true, Lang::Zh).contains("拔电后自动失效，改充电上限也会结束"));
    assert!(dps_what(&new, true, Lang::En).contains("Ends when unplugged"));
    // an older core keeps the stop over an unplug: not claimed
    assert!(!dps_what(&old, true, Lang::Zh).contains("拔电"));
    assert!(dps_what(&new, false, Lang::Zh).starts_with("恢复充电输入。充电上限开着"));
    let hot = state("heat", "none", 62);
    assert!(dps_what(&hot, false, Lang::Zh).starts_with("现在是因为热暂停：恢复会压过热暂停，直到拔电（过热时仍会停充）。恢复充电输入。"));
    assert!(dps_what(&hot, false, Lang::En).starts_with("Charging is paused because of heat"));
}

#[test]
fn an_unknown_charge_state_leaves_the_stop_switch_unset_and_off_limits() {
    // `charging_stopped` is the core's false-when-unread, or a real true with "plugged" unknown
    for stopped in [false, true] {
        let mut v = state("unknown", "none", 62);
        v["charging_stopped"] = json!(stopped);
        v["plugged"] = json!(null);
        let (rows, _) = mode_rows(&charge(v), Lang::Zh);
        assert_eq!((rows[0].on, rows[0].disabled), (None, true), "{stopped}");
        assert_eq!(rows[0].now.as_deref(), Some("当前 · 读不到充电状态"));
        assert!(rows[0].sub.starts_with("切断充电输入"));
    }
}

/// The core's refusals (`api/charge.rs`), through the same path `mode/set` and `charge/set` take.
#[test]
fn the_cores_refusals_are_shown() {
    let shown = |code, body: Value, held, l| {
        judged(Err(crate::agent::refused(code, &body)), held, "x".into(), l).text(l)
    };
    let unplugged = json!({"ok":false,"error":"没插电，不用停充","error_en":"not plugged in","unplugged":true});
    assert_eq!(shown(409, unplugged.clone(), Some(false), Lang::Zh), "没有生效：没插电，不用停充");
    assert_eq!(shown(409, unplugged.clone(), Some(false), Lang::En), "Not applied: not plugged in");
    // refused is refused, even when the readback happens to read as wanted
    assert!(shown(409, unplugged, Some(true), Lang::Zh).starts_with("没有生效"));
    let disk = json!({"ok":false,"error":"没存上","error_en":"could not save: charge override: No space left on device (os error 28)"});
    assert_eq!(shown(500, disk.clone(), Some(false), Lang::Zh), "没有生效：没存上");
    assert_eq!(
        shown(500, disk, None, Lang::En),
        "Not applied: could not save: charge override: No space left on device (os error 28)"
    );
}

#[test]
fn the_stop_is_said_as_a_hold_or_a_cut_and_why_pps_can_only_cut() {
    let with = |extra: Value, reason: &str| {
        let mut v = state(reason, "none", 80);
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        charge(v)
    };
    let d = |g: &Got, l: Lang| status(g, l).2.unwrap();
    // a Hold: the charger powers the device
    let hold = with(json!({"stop_mode":"hold","hold_level":"near_zero","charger_type":"PD","hold_allowed":true}), "limit");
    assert!(d(&hold, Lang::Zh).contains("停住（充电器直接供电）"));
    assert!(d(&hold, Lang::En).contains("Held: the charger powers the device directly"));
    // PPS: a Cut, and the page says why
    let pps = with(json!({"stop_mode":"cut","charger_type":"PD_PPS","hold_allowed":false}), "limit");
    let zh = d(&pps, Lang::Zh);
    assert!(zh.contains("切断输入（电池供电）") && zh.contains("PPS") && zh.contains("只能限流"), "{zh}");
    let en = d(&pps, Lang::En);
    assert!(english(&en) && en.contains("Input cut: the battery powers the device") && en.contains("PPS"), "{en}");
    // above the limit: the battery comes down first, whatever the charger type
    let over = with(json!({"stop_mode":"cut","charger_type":"PD","hold_allowed":true,"over_limit":true}), "limit");
    let zh = d(&over, Lang::Zh);
    assert!(zh.contains("电量高于上限，先用电池放到上限") && !zh.contains("PD"), "{zh}");
    assert!(english(&d(&over, Lang::En)));
    // heat: always a Cut
    let heat = with(json!({"stop_mode":"cut","charger_type":"PD","hold_allowed":true}), "heat");
    assert!(d(&heat, Lang::Zh).contains("热保护暂停一律切断输入"));
    // a core that says nothing about the stop: the old line only
    let old = charge(state("limit", "none", 80));
    assert!(!d(&old, Lang::Zh).contains("切断输入"));
}
