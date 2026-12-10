use super::*;
use std::io::Write;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("core-reg-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn rej(cause: u16, mnc: &str) -> String {
    format!(
        "2026-12-06 10:00:00 : reject info: rej_radio 8, rej_srv_domain 2, rej_cause {cause},rej_mcc=460,rej_mnc={mnc} \n"
    )
}

fn append(p: &Path, s: &str) {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
        .unwrap()
        .write_all(s.as_bytes())
        .unwrap();
}

const NOISE: &str = "2026-12-06 10:00:00 : [DATA] something else\n";

#[test]
fn first_scan_only_sets_the_anchor() {
    let d = dir("first");
    let (live, older) = (d.join("key.log"), d.join("key.log.0"));
    append(&live, &rej(15, "0"));
    let mut s = Saved::default();
    assert_eq!(scan_into(&mut s, &live, &older, "A|46011", "b1", 10), 0);
    assert!(s.ledger.rows.is_empty());
    append(&live, NOISE);
    append(&live, &rej(15, "0"));
    append(&live, &rej(13, "1"));
    assert_eq!(scan_into(&mut s, &live, &older, "A|46011", "b1", 20), 2);
    assert_eq!(s.ledger.rows.len(), 2);
    assert!(
        s.ledger
            .rows
            .iter()
            .all(|r| r.boot == "b1" && r.identity == "A|46011")
    );
    // nothing new: nothing filed
    assert_eq!(scan_into(&mut s, &live, &older, "A|46011", "b1", 30), 0);
    assert_eq!(s.ledger.rows[0].count, 1);
}

#[test]
fn a_line_being_written_waits_for_its_break() {
    let d = dir("partial");
    let (live, older) = (d.join("key.log"), d.join("key.log.0"));
    append(&live, NOISE);
    let mut s = Saved::default();
    scan_into(&mut s, &live, &older, "A|46011", "b", 0);
    let line = rej(11, "0");
    let (head, tail) = line.split_at(30);
    append(&live, head);
    assert_eq!(scan_into(&mut s, &live, &older, "A|46011", "b", 1), 0);
    append(&live, tail);
    assert_eq!(scan_into(&mut s, &live, &older, "A|46011", "b", 2), 1);
    assert_eq!(s.ledger.rows[0].cause, 11);
}

#[test]
fn rotation_reads_the_rest_of_the_old_file_then_the_new() {
    let d = dir("rotate");
    let (live, older) = (d.join("key.log"), d.join("key.log.0"));
    append(&live, NOISE);
    let mut s = Saved::default();
    scan_into(&mut s, &live, &older, "A|46011", "b", 0);
    append(&live, &rej(15, "0"));
    std::fs::rename(&live, &older).unwrap();
    append(&live, &rej(13, "1"));
    assert_eq!(scan_into(&mut s, &live, &older, "A|46011", "b", 5), 2);
    let plmns: Vec<_> = s.ledger.rows.iter().map(|r| r.plmn.as_str()).collect();
    assert_eq!(plmns, ["46000", "46001"]);
}

#[test]
fn a_new_boots_first_scan_files_under_the_old_boot() {
    let d = dir("boot");
    let (live, older) = (d.join("key.log"), d.join("key.log.0"));
    append(&live, NOISE);
    let mut s = Saved::default();
    scan_into(&mut s, &live, &older, "A|46011", "old", 0);
    append(&live, &rej(15, "0"));
    assert_eq!(scan_into(&mut s, &live, &older, "A|46011", "new", 9), 1);
    assert_eq!(s.ledger.rows[0].boot, "old");
    append(&live, &rej(13, "1"));
    scan_into(&mut s, &live, &older, "A|46011", "new", 10);
    assert_eq!(s.ledger.rows[1].boot, "new");
    assert_eq!(
        s.ledger.identity_since,
        Some(("A|46011".into(), "new".into(), 9))
    );
}

#[test]
fn no_log_keeps_the_anchor() {
    let d = dir("none");
    let mut s = Saved {
        anchor: Some(Anchor {
            ino: 1,
            off: 5,
            boot: "b".into(),
        }),
        ..Saved::default()
    };
    let a = s.anchor.clone();
    assert_eq!(
        scan_into(&mut s, &d.join("nope"), &d.join("nope.0"), "?|?", "b", 0),
        0
    );
    assert_eq!(s.anchor, a);
    assert_eq!(s.ledger.identity_since, None);
}

#[test]
fn the_view_hides_the_iccid() {
    let mut s = Saved::default();
    let r = rr::parse_line(&rej(11, "0")).unwrap();
    s.ledger.record("8986001234567890123|46011", "b", 5, &r);
    let v = row_view(&s.ledger.rows[0], "8986001234567890123|46011", "b");
    assert_eq!(v["sim_tail"], "0123");
    assert_eq!(v["kind"], "permanent");
    assert_eq!(v["radio"], "4G");
    assert_eq!(v["mine"], true);
    assert!(!v.to_string().contains("89860012"));
}

#[test]
fn identity_marks_unread_parts() {
    assert_eq!(identity("", "46011"), "?|46011");
    assert_eq!(identity("8986", ""), "8986|?");
}
