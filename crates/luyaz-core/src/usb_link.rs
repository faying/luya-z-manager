//! USB link, read only (1217-U3): what the gadget side looks like when a host is (or is not)
//! plugged in. Everything comes from sysfs/configfs reads, never a write. The `usb_link` block
//! is read when a `BSP_TYPEC_EVENT` kick marks it dirty and otherwise every 60 s (the typec
//! block's own pace), not on a timer of its own. A value that cannot be read is `null`, never 0.
//! Paths (u60g 12-17, `docs/research/ext-1217-usb-ncm.md` §2): `class/udc/*/state`,
//! `usb_gadget/g1/idProduct`, `configs/c.1/f*` links, `android_usb/android0/usbnet_type`,
//! `class/net/{ecm0,rndis0,usb0}`.
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(60);
const NETDEVS: [&str; 3] = ["ecm0", "rndis0", "usb0"];

static DIRTY: AtomicBool = AtomicBool::new(true);
static LAST: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

/// A typec/powerbank kick: the next round reads again.
pub fn mark_dirty() {
    DIRTY.store(true, Ordering::Relaxed);
}

/// The block for this round: the cached read, until a kick or 60 s.
pub fn report() -> Value {
    let mut g = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let dirty = DIRTY.swap(false, Ordering::Relaxed);
    match &*g {
        Some((at, v)) if !dirty && at.elapsed() < EVERY => v.clone(),
        _ => {
            let v = read(Path::new("/"));
            *g = Some((Instant::now(), v.clone()));
            v
        }
    }
}

fn line(p: &Path) -> Option<String> {
    let s = std::fs::read_to_string(p).ok()?;
    let s = s.trim();
    // the kernel says UNKNOWN for a speed with no host: that is no value
    (!s.is_empty() && s != "UNKNOWN").then(|| s.to_string())
}

fn netdev(root: &Path, name: &str) -> Option<Value> {
    let p = root.join("sys/class/net").join(name);
    if std::fs::symlink_metadata(&p).is_err() {
        return None;
    }
    // a link whose target directory is gone: the gadget left, the netdev entry did not
    if !std::fs::metadata(&p).is_ok_and(|m| m.is_dir()) {
        return Some(json!({"name": name, "carrier": null, "operstate": null, "bridged": null, "zombie": true}));
    }
    let carrier = line(&p.join("carrier")).map(|s| s == "1");
    let brif = root.join("sys/class/net/br-lan/brif");
    let bridged = std::fs::read_dir(&brif).ok().map(|_| brif.join(name).exists());
    Some(json!({
        "name": name,
        "carrier": carrier,
        "operstate": line(&p.join("operstate")),
        "bridged": bridged,
        "zombie": false,
    }))
}

/// Read the whole block under `root` (`/` on the device).
pub fn read(root: &Path) -> Value {
    let udc = std::fs::read_dir(root.join("sys/class/udc"))
        .ok()
        .and_then(|d| d.flatten().map(|e| e.path()).min());
    let g1 = root.join("sys/kernel/config/usb_gadget/g1");
    let functions = std::fs::read_dir(g1.join("configs/c.1")).ok().map(|d| {
        let mut f: Vec<String> = d
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with('f'))
            .filter_map(|e| {
                let t = std::fs::read_link(e.path()).ok()?;
                Some(t.file_name()?.to_string_lossy().into_owned())
            })
            .collect();
        f.sort();
        f
    });
    // a real netdev is preferred over a zombie one
    let nets: Vec<Value> = NETDEVS.iter().filter_map(|n| netdev(root, n)).collect();
    let net = nets
        .iter()
        .find(|n| n["zombie"] == false)
        .or_else(|| nets.first())
        .cloned();
    json!({
        "udc_state": udc.as_ref().and_then(|u| line(&u.join("state"))),
        "speed": udc.as_ref().and_then(|u| line(&u.join("current_speed"))),
        "max_speed": udc.as_ref().and_then(|u| line(&u.join("maximum_speed"))),
        "pid": line(&g1.join("idProduct")),
        "functions": functions,
        "usbnet_type": line(&root.join("sys/class/android_usb/android0/usbnet_type")),
        "netdev": net,
    })
}

#[cfg(test)]
mod tests;
