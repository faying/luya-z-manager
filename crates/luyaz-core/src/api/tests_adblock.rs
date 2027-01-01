//! `/api/adblock`: every write is one `adblock.sh` verb (a fake script here that keeps its state in the
//! same files the real one does), the reply is the state read back.

use super::tests_ops::{call, start};
use super::*;
use std::fs;

const FAKE: &str = r#"D=$ADB_DIR
mkdir -p "$D"
case "$1" in
status) echo state=x; echo "nft=$([ -e "$D/on" ] && echo 1 || echo 0)"; echo runtime=0; echo "fail=0 2"; echo err= ;;
on) echo 1 >"$D/on" ;;
off) rm -f "$D/on" "$D/pause" ;;
pause) echo "$2" >>"$D/log"; echo $(( $(date +%s) + $2 )) >"$D/pause" ;;
resume) rm -f "$D/pause" ;;
allow-set) cat >"$D/allow.txt" ;;
update) echo "update $2" >>"$D/log" ;;
esac
"#;

fn root(name: &str) -> std::path::PathBuf {
    let r = std::env::temp_dir().join(format!("u60d-adblock-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(r.join("data/luyaz/scripts")).unwrap();
    fs::write(r.join("data/luyaz/scripts/adblock.sh"), FAKE).unwrap();
    r
}

#[tokio::test]
async fn the_switch_the_pause_and_the_state_read_back() {
    let r = root("switch");
    let addr = start(Compat::new(r.to_str().unwrap(), Sources::none()).with_writes(true)).await;
    let d = r.join("data/luyaz/adblock");
    let (st, b) = call(addr, "GET", "/api/adblock", "").await;
    assert_eq!(
        (st, b["data"]["state"].as_str(), b["data"]["on"].as_bool()),
        (200, Some("off"), Some(false)),
        "{b}"
    );
    assert_eq!(b["data"]["script"], true);
    // on without a list: "norules", and the screens are told to say so
    let (st, b) = call(addr, "PUT", "/api/adblock", r#"{"action":"on"}"#).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(
        (
            b["data"]["state"].as_str(),
            b["data"]["rules_missing"].as_bool()
        ),
        (Some("norules"), Some(true)),
        "{b}"
    );
    assert_eq!(b["data"]["forced_dns"], true, "{b}");
    assert_eq!(b["data"]["fetch_failures"], 2);
    fs::write(d.join("rules.conf"), "address=/a.com/\n").unwrap();
    fs::write(d.join("meta"), "updated=1000\ncount=166376\n").unwrap();
    let (_, b) = call(addr, "GET", "/api/adblock", "").await;
    assert_eq!(
        (
            b["data"]["state"].as_str(),
            b["data"]["rules"].as_u64(),
            b["data"]["updated"].as_i64()
        ),
        (Some("active"), Some(166376), Some(1000)),
        "{b}"
    );
    // pause 10 minutes
    let (st, b) = call(
        addr,
        "PUT",
        "/api/adblock",
        r#"{"action":"pause","minutes":10}"#,
    )
    .await;
    assert_eq!(
        (st, b["data"]["state"].as_str()),
        (200, Some("paused")),
        "{b}"
    );
    let (until, now) = (
        b["data"]["pause_until"].as_i64().unwrap(),
        b["data"]["now"].as_i64().unwrap(),
    );
    assert!((595..=605).contains(&(until - now)), "{until} {now}");
    let (_, b) = call(addr, "PUT", "/api/adblock", r#"{"action":"resume"}"#).await;
    assert_eq!(b["data"]["state"], "active");
    // until morning: the seconds sent are to the next 06:00 (device clock), at least a minute
    let (st, b) = call(
        addr,
        "PUT",
        "/api/adblock",
        r#"{"action":"pause","until":"morning"}"#,
    )
    .await;
    assert_eq!(
        (st, b["data"]["state"].as_str()),
        (200, Some("paused")),
        "{b}"
    );
    let log = fs::read_to_string(d.join("log")).unwrap();
    let secs: i64 = log.lines().last().unwrap().parse().unwrap();
    assert!((300..=86_400 + 300).contains(&secs), "{secs}");
    for body in [
        r#"{"action":"pause"}"#,
        r#"{"action":"pause","minutes":0}"#,
        r#"{"action":"pause","minutes":99999}"#,
        r#"{"action":"nope"}"#,
        r#"{}"#,
        "not json",
    ] {
        assert_eq!(
            call(addr, "PUT", "/api/adblock", body).await.0,
            400,
            "{body}"
        );
    }
    let (_, b) = call(addr, "PUT", "/api/adblock", r#"{"action":"off"}"#).await;
    assert_eq!(
        (b["data"]["state"].as_str(), b["data"]["on"].as_bool()),
        (Some("off"), Some(false)),
        "{b}"
    );
    let _ = fs::remove_dir_all(&r);
}

#[tokio::test]
async fn the_owners_allow_list_is_checked_and_handed_over() {
    let r = root("allow");
    let addr = start(Compat::new(r.to_str().unwrap(), Sources::none()).with_writes(true)).await;
    let (st, b) = call(
        addr,
        "PUT",
        "/api/adblock/allow",
        r#"{"domains":"Work.example.com, a.org\nserver=/x/1.1.1.1"}"#,
    )
    .await;
    assert_eq!(
        (st, b["bad"].as_str()),
        (400, Some("server=/x/1.1.1.1")),
        "{b}"
    );
    assert!(
        !r.join("data/luyaz/adblock/allow.txt").exists(),
        "nothing written for a refused list"
    );
    let (st, b) = call(
        addr,
        "PUT",
        "/api/adblock/allow",
        r#"{"domains":"Work.example.com, a.org\nwork.example.com"}"#,
    )
    .await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["data"]["allow"], json!(["a.org", "work.example.com"]));
    let (st, _) = call(
        addr,
        "PUT",
        "/api/adblock/allow",
        r#"{"domains":["b.net","c.net"]}"#,
    )
    .await;
    assert_eq!(st, 200);
    let (_, b) = call(addr, "GET", "/api/adblock", "").await;
    assert_eq!(b["data"]["allow"], json!(["b.net", "c.net"]));
    assert_eq!(
        call(addr, "PUT", "/api/adblock/allow", r#"{"domains":""}"#)
            .await
            .0,
        200,
        "emptying the list is fine"
    );
    assert_eq!(
        call(addr, "PUT", "/api/adblock/allow", r#"{"x":1}"#)
            .await
            .0,
        400
    );
    let _ = fs::remove_dir_all(&r);
}

#[tokio::test]
async fn refresh_only_while_on_and_not_in_safe_or_roaming() {
    let r = root("refresh");
    let addr = start(Compat::new(r.to_str().unwrap(), Sources::none()).with_writes(true)).await;
    let d = r.join("data/luyaz/adblock");
    let (st, b) = call(addr, "PUT", "/api/adblock", r#"{"action":"refresh"}"#).await;
    assert_eq!(
        (st, b["error_en"].as_str().map(|s| s.contains("off"))),
        (409, Some(true)),
        "{b}"
    );
    call(addr, "PUT", "/api/adblock", r#"{"action":"on"}"#).await;
    fs::write(r.join("data/luyaz/SAFE"), "x").unwrap();
    assert_eq!(
        call(addr, "PUT", "/api/adblock", r#"{"action":"refresh"}"#)
            .await
            .0,
        409
    );
    fs::remove_file(r.join("data/luyaz/SAFE")).unwrap();
    let (st, b) = call(addr, "PUT", "/api/adblock", r#"{"action":"refresh"}"#).await;
    assert_eq!((st, b["started"].as_bool()), (200, Some(true)), "{b}");
    for _ in 0..100 {
        if fs::read_to_string(d.join("log")).is_ok_and(|l| l.contains("update force")) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        fs::read_to_string(d.join("log"))
            .unwrap()
            .contains("update force")
    );
    let _ = fs::remove_dir_all(&r);
}

#[tokio::test]
async fn a_missing_script_still_answers() {
    let r = root("missing");
    fs::remove_file(r.join("data/luyaz/scripts/adblock.sh")).unwrap();
    let addr = start(Compat::new(r.to_str().unwrap(), Sources::none()).with_writes(true)).await;
    let (st, b) = call(addr, "GET", "/api/adblock", "").await;
    assert_eq!(
        (
            st,
            b["data"]["script"].as_bool(),
            b["data"]["forced_dns"].as_bool()
        ),
        (200, Some(false), Some(false)),
        "{b}"
    );
    let (st, b) = call(addr, "PUT", "/api/adblock", r#"{"action":"on"}"#).await;
    assert_eq!(
        (st, b["error"].as_str()),
        (503, Some("script_missing")),
        "{b}"
    );
    let _ = fs::remove_dir_all(&r);
}
