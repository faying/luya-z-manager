use super::*;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

fn root(tag: &str) -> PathBuf {
    let r = std::env::temp_dir().join(format!("usblink-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(&r).unwrap();
    r
}
fn put(r: &Path, rel: &str, s: &str) {
    let p = r.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, s).unwrap();
}

#[test]
fn nothing_readable_is_all_null() {
    let r = root("empty");
    let v = read(&r);
    for k in ["udc_state", "speed", "pid", "functions", "usbnet_type", "netdev"] {
        assert!(v[k].is_null(), "{k}: {v}");
    }
}

#[test]
fn not_attached_charging_gadget() {
    let r = root("idle");
    put(&r, "sys/class/udc/a600000.dwc3/state", "not attached\n");
    put(&r, "sys/class/udc/a600000.dwc3/maximum_speed", "super-speed-plus\n");
    put(&r, "sys/class/udc/a600000.dwc3/current_speed", "UNKNOWN\n");
    put(&r, "sys/kernel/config/usb_gadget/g1/idProduct", "0x1225\n");
    fs::create_dir_all(r.join("sys/kernel/config/usb_gadget/g1/functions/mass_storage.0")).unwrap();
    fs::create_dir_all(r.join("sys/kernel/config/usb_gadget/g1/configs/c.1")).unwrap();
    symlink(
        r.join("sys/kernel/config/usb_gadget/g1/functions/mass_storage.0"),
        r.join("sys/kernel/config/usb_gadget/g1/configs/c.1/f1"),
    )
    .unwrap();
    let v = read(&r);
    assert_eq!(v["udc_state"], "not attached");
    assert!(v["speed"].is_null(), "UNKNOWN is no value: null, not 0");
    assert_eq!(v["max_speed"], "super-speed-plus");
    assert_eq!(v["pid"], "0x1225");
    assert_eq!(v["functions"], json!(["mass_storage.0"]));
    assert!(v["netdev"].is_null());
}

#[test]
fn configured_ecm_bridged() {
    let r = root("ecm");
    put(&r, "sys/class/udc/a600000.dwc3/state", "configured\n");
    put(&r, "sys/class/udc/a600000.dwc3/current_speed", "super-speed-plus\n");
    put(&r, "sys/kernel/config/usb_gadget/g1/idProduct", "0x1405\n");
    fs::create_dir_all(r.join("sys/kernel/config/usb_gadget/g1/functions/gsi.ecm")).unwrap();
    fs::create_dir_all(r.join("sys/kernel/config/usb_gadget/g1/configs/c.1")).unwrap();
    symlink(
        r.join("sys/kernel/config/usb_gadget/g1/functions/gsi.ecm"),
        r.join("sys/kernel/config/usb_gadget/g1/configs/c.1/f1"),
    )
    .unwrap();
    put(&r, "sys/class/android_usb/android0/usbnet_type", "rndis\n");
    put(&r, "sys/class/net/ecm0/carrier", "1\n");
    put(&r, "sys/class/net/ecm0/operstate", "up\n");
    fs::create_dir_all(r.join("sys/class/net/br-lan/brif/ecm0")).unwrap();
    let v = read(&r);
    assert_eq!(v["udc_state"], "configured");
    assert_eq!(v["speed"], "super-speed-plus");
    assert_eq!(v["functions"], json!(["gsi.ecm"]));
    assert_eq!(v["usbnet_type"], "rndis");
    assert_eq!(
        v["netdev"],
        json!({"name":"ecm0","carrier":true,"operstate":"up","bridged":true,"zombie":false})
    );
}

#[test]
fn zombie_netdev_and_unreadable_bridge() {
    let r = root("zombie");
    fs::create_dir_all(r.join("sys/class/net")).unwrap();
    // the link is there, its target directory is not
    symlink(r.join("sys/devices/gone/ecm0"), r.join("sys/class/net/ecm0")).unwrap();
    let v = read(&r);
    assert_eq!(v["netdev"]["name"], "ecm0");
    assert_eq!(v["netdev"]["zombie"], true);
    assert!(v["netdev"]["carrier"].is_null());
    // a real netdev wins over a zombie one; no br-lan/brif to read: bridged null, not false
    put(&r, "sys/class/net/rndis0/carrier", "0\n");
    let v = read(&r);
    assert_eq!(v["netdev"]["name"], "rndis0");
    assert_eq!(v["netdev"]["carrier"], false);
    assert!(v["netdev"]["bridged"].is_null());
}
