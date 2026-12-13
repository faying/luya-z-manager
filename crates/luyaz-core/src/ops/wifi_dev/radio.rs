//! 射频工作模式事务（`wifi.radio_mode`，项 `wifi.radio`，值 `{mode}`）。配方和切换步骤在
//! `luyaz_wifi::{modes, switch}`，这里是它要的设备操作、读回和事务的三个入口。
//!
//! - **锁**：和别的 Wi-Fi 事务一样（交接号），整个切换在一个系统线程里拿着它，含失败后的退回；
//!   正常约 30 秒，两边都起不来时最多十几分钟（别的写在这期间回「忙」）。
//! - **写**：原厂开关走 ubus（拿写锁）；`wireless` 用 uci；驱动 ini 两份一起改（原件各留一次）。
//! - **读回**：切换跑着时读不出值（避免把写到一半当成结果）；跑完读 uci 对应哪个模式。
//! - **中断**：动手之前把 `wireless` 和两份 ini 存到 `radio-switch/`，写完标记才开始；u60d 起来时标记
//!   还在就退回（[`WifiDev::radio_recover`]）。两边都起不来时改名 `radio-failed/` 留着查，不再自动退。

use super::{Executor, UciHost, WifiDev, fail, guard, Verify};
use crate::ops::{
    engine::WriteError,
    txn::{Reading, SimId},
    write_lock,
};
use luyaz_wifi::{
    modes::{self, Band, Mode, Op, Uci},
    switch,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, SystemTime},
};

const WIRELESS: &str = "/etc/config/wireless";
/// 在用的一份和原厂卸载驱动时拷回去的一份：（路径，存档里的名字）。
const INIS: [(&str, &str); 2] = [
    ("/etc/misc/wifi/WCNSS_qcom_cfg.ini", "ini.etc"),
    ("/data/vendor/wifi/WCNSS_qcom_cfg.ini", "ini.data"),
];
const STATE: &str = "/data/luyaz/core";
const SAVE: &str = "radio-switch";
const FAILED: &str = "radio-failed";
const MARK: &str = "pending";
/// 读回里不属于任何一个模式的布局。
const CUSTOM: &str = "custom";

fn host(p: &str) -> PathBuf {
    PathBuf::from(crate::state::host_path(p))
}

fn save_dir() -> PathBuf {
    host(STATE).join(SAVE)
}

/// 上一次切换没做完（u60d 被停、设备重启）。
pub(super) fn unfinished() -> bool {
    save_dir().join(MARK).exists()
}

fn mode_of(v: &Value) -> Option<Mode> {
    v.get("mode").and_then(Value::as_str).and_then(Mode::from_id)
}

/// `Spec::normalize`：`{mode}` 或撤销的 `{restore: {mode}}`。
pub fn check(params: &Value) -> Result<Value, String> {
    let v = params.get("restore").unwrap_or(params);
    let mode = mode_of(v).ok_or("mode must be one of the radio modes")?;
    if let Some(why) = mode.unsupported() {
        return Err(why.into());
    }
    Ok(json!({ "mode": mode.id() }))
}

pub fn value(m: &Uci) -> Value {
    json!({ "mode": modes::current(m).map_or(CUSTOM, Mode::id) })
}

/// 模式的中英文名（事务条、记录）。
pub fn words(v: &Value) -> (String, String) {
    let (zh, en) = match mode_of(v) {
        Some(Mode::Dual25) => ("2.4G+5G 多频合一", "2.4+5 GHz, one name"),
        Some(Mode::Mlo25) => ("2.4G+5G MLO", "2.4+5 GHz MLO"),
        Some(Mode::Split25) => ("2.4G+5G 分频", "2.4+5 GHz, two names"),
        Some(Mode::Dual26) => ("2.4G+6G 多频合一", "2.4+6 GHz, one name"),
        Some(Mode::Mlo26) => ("2.4G+6G MLO", "2.4+6 GHz MLO"),
        Some(Mode::Split26) => ("2.4G+6G 分频", "2.4+6 GHz, two names"),
        Some(Mode::Dual56) => ("5G+6G 并发", "5+6 GHz"),
        Some(Mode::Only5) => ("5G 单频", "5 GHz only"),
        Some(Mode::Only6) => ("6G 单频", "6 GHz only"),
        Some(Mode::Only2) => ("2.4G 单频", "2.4 GHz only"),
        None => ("自定义", "Custom"),
    };
    (zh.into(), en.into())
}

/// 切换要的设备操作。在系统线程里用；ubus 写作为执行者任务（拿写锁）在运行时上做。
struct Radio {
    handle: tokio::runtime::Handle,
    exec: Executor,
    /// 打开原厂开关前启动状态文件的时间。
    status_before: Option<SystemTime>,
}

fn command(program: &str, args: &[&str]) -> Result<String, String> {
    let out = luyaz_wifi::output_within(
        std::process::Command::new(program).args(args),
        Duration::from_secs(10),
    )
    .map_err(|e| format!("{program}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{program} {}: {}", args.first().unwrap_or(&""), out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 同目录临时文件 + rename，落盘后才算（断电不能留半个配置）。
fn replace(path: &Path, content: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    let err = |e: std::io::Error| format!("write {}: {e}", path.display());
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".luyaz-tmp");
    let tmp = PathBuf::from(tmp);
    let mut f = std::fs::File::create(&tmp).map_err(err)?;
    f.write_all(content).map_err(err)?;
    f.sync_all().map_err(err)?;
    if let Ok(m) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, m.permissions());
        let _ = std::os::unix::fs::chown(
            &tmp,
            Some(std::os::unix::fs::MetadataExt::uid(&m)),
            Some(std::os::unix::fs::MetadataExt::gid(&m)),
        );
    }
    std::fs::rename(&tmp, path).map_err(err)
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))
}

impl Radio {
    fn ubus(&self, object: &'static str, method: &'static str, args: Value) -> Result<(), String> {
        let exec = self.exec.clone();
        self.handle
            .block_on(self.handle.spawn(async move {
                write_lock::run(&exec, async { crate::state::ubus(object, method, args).await })
                    .await
                    .map_err(|e| e.to_string())
            }))
            .map_err(|e| e.to_string())?
            .and_then(|r| r)
            .map(drop)
            .or_else(|e| if empty_reply(&e) { Ok(()) } else { Err(e) })
    }
}

/// `zwrt_wlan set` and `wifi_set_notify` answer with nothing at all when they take the call
/// (u60g 12-09); only the parse of that empty reply fails.
fn empty_reply(e: &str) -> bool {
    e.contains("EOF while parsing a value at line 1 column 0")
}

impl switch::Device for Radio {
    fn uci(&mut self) -> Result<Uci, String> {
        let m = self.handle.block_on(crate::state::uci_show("wireless"));
        if m.is_empty() {
            return Err("cannot read Wi-Fi settings".into());
        }
        Ok(m)
    }

    fn write(&mut self, ops: &[Op]) -> Result<(), String> {
        let uci = crate::state::uci_bin();
        let run = |args: &[&str]| command(&uci.to_string(), args).map(drop);
        let r = ops.iter().try_for_each(|op| match op {
            Op::Set(k, v) => run(&["set", &format!("{k}={v}")]),
            Op::Delete(k) => run(&["-q", "delete", k]),
        });
        match r.and_then(|()| run(&["commit", "wireless"])) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = run(&["revert", "wireless"]);
                Err(e)
            }
        }
    }

    fn vendor_switch(&mut self, on: bool, lbd: Option<&str>) -> Result<(), String> {
        let mut mbb = json!({ "wifi_onoff": if on { "1" } else { "0" } });
        if let Some(l) = lbd {
            mbb["lbd"] = json!(l);
        }
        if on {
            self.status_before = luyaz_wifi::load_status_mtime();
        }
        self.ubus("zwrt_wlan", "set", json!({ "zte_mbb": mbb }))
    }

    fn vendor_stop(&mut self) -> Result<(), String> {
        self.ubus("zwrt_wlan_adapter", "wifi_set_notify", json!({ "wifi_opt": "0" }))
    }

    fn driver_loaded(&mut self) -> bool {
        host("/sys/module/wlan").exists()
    }

    fn ini(&mut self, options: &[(&str, &str)]) -> Result<(), String> {
        for (path, name) in INIS {
            let path = host(path);
            if !path.exists() {
                continue;
            }
            let old = String::from_utf8(read_file(&path)?).map_err(|e| e.to_string())?;
            let new = modes::ini_apply(&old, options)?;
            if new == old {
                continue;
            }
            let original = host(STATE).join(format!("wifi-{name}.orig"));
            if !original.exists() {
                replace(&original, old.as_bytes())?;
            }
            replace(&path, new.as_bytes())?;
        }
        Ok(())
    }

    fn save(&mut self) -> Result<(), String> {
        let dir = save_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        // 里面有 Wi-Fi 密码
        let _ = std::fs::set_permissions(
            &dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        );
        replace(&dir.join("wireless"), &read_file(&host(WIRELESS))?)?;
        for (path, name) in INIS {
            let path = host(path);
            if path.exists() {
                replace(&dir.join(name), &read_file(&path)?)?;
            }
        }
        replace(&dir.join(MARK), b"")
    }

    fn restore(&mut self) -> Result<(), String> {
        let dir = save_dir();
        let _ = command(&crate::state::uci_bin().to_string(), &["revert", "wireless"]);
        replace(&host(WIRELESS), &read_file(&dir.join("wireless"))?)?;
        for (path, name) in INIS {
            if dir.join(name).exists() {
                replace(&host(path), &read_file(&dir.join(name))?)?;
            }
        }
        Ok(())
    }

    fn forget(&mut self) {
        let _ = std::fs::remove_file(save_dir().join(MARK));
        let _ = std::fs::remove_dir_all(save_dir());
    }

    fn on_air(&mut self) -> Vec<(String, Band)> {
        luyaz_wifi::on_air()
    }

    fn start_failed(&mut self) -> bool {
        luyaz_wifi::power_on_failed_since(self.status_before)
    }

    fn serving(&mut self) -> Vec<(String, Option<u32>, Option<u32>)> {
        luyaz_wifi::on_air()
            .into_iter()
            .map(|(i, _)| {
                let (c, w) = luyaz_wifi::dfs::serving_on(&i);
                (i, c, w)
            })
            .collect()
    }

    fn sleep_s(&mut self, s: u64) {
        std::thread::sleep(Duration::from_secs(s));
    }

    fn log(&mut self, line: &str) {
        eprintln!("radio mode: {line}");
    }
}

/// 新旧两个模式都没起来，只开回了 2.4G（发短信：管理用的 Wi-Fi 变了）。
pub const DEGRADED_KIND: &str = "wifi-mode-2g-only";
/// 连 2.4G 也没起来（发短信）。
pub const DOWN_KIND: &str = "wifi-mode-down";

/// 一次切换一条：id 用这次开机 + 开机秒数 ×100 + `n`（74/75，和 heat 71、DFS 72/73 错开）。
fn failed_alert(kind: &str, text: &str, n: u64) {
    let up = std::fs::read_to_string(crate::state::host_path("/proc/uptime"))
        .ok()
        .and_then(|s| s.split('.').next()?.parse::<u64>().ok())
        .unwrap_or(0);
    crate::sim_alerts::note(&(up * 100 + n).to_string(), kind, text);
}

/// 两边都没起来：存档改名留着查，下次启动不再拿它覆盖之后的设置。
fn shelve() {
    let failed = host(STATE).join(FAILED);
    let _ = std::fs::remove_dir_all(&failed);
    let _ = std::fs::remove_file(save_dir().join(MARK));
    let _ = std::fs::rename(save_dir(), failed);
}

impl WifiDev {
    pub async fn radio_read(&self) -> Result<Reading, String> {
        let busy = self.radio_busy.load(Ordering::SeqCst);
        let value = if busy {
            None
        } else {
            let m = crate::state::uci_show("wireless").await;
            (!m.is_empty()).then(|| value(&m))
        };
        let registered = !busy
            && crate::state::blocking(|| luyaz_wifi::settled(&UciHost).unwrap_or(true)).await;
        Ok(Reading {
            value,
            registered,
            sim: SimId {
                iccid: String::new(),
                slot: 0,
            },
            data: None,
            probe: None,
        })
    }

    /// 能不能切在这里拒绝（Wi-Fi 关着、mesh 开着、6 GHz 没有够长的密码、驱动没有解锁项），已经是了 = `None`。
    pub async fn radio_resolve(
        &self,
        target: Value,
        params: &Value,
    ) -> Result<Option<Value>, String> {
        let m = crate::state::uci_show("wireless").await;
        if m.is_empty() {
            return Err("cannot read Wi-Fi settings".into());
        }
        let now = value(&m);
        if let Some(expect) = params.get("expect")
            && *expect != now
        {
            return Err("Wi-Fi settings changed since; not undoing".into());
        }
        if target == now {
            return Ok(None);
        }
        let mode = mode_of(&target).ok_or("mode must be one of the radio modes")?;
        let ops = modes::plan(mode, &m)?;
        let options = modes::ini_options(mode, &modes::simulate(&m, &ops));
        let ini = std::fs::read_to_string(host(INIS[0].0))
            .map_err(|e| format!("cannot read the driver settings file: {e}"))?;
        modes::ini_apply(&ini, &options)?;
        Ok(Some(target))
    }

    pub async fn radio_write(
        &self,
        exec: &Executor,
        value: &Value,
        params: &Value,
    ) -> Result<Value, WriteError> {
        let mode = mode_of(value).ok_or_else(|| fail("mode must be one of the radio modes"))?;
        let lk = self.lock_for(params).await.map_err(fail)?;
        // 1212-A1：等 Wi-Fi 锁（最长 150 s）期间事务被取消，就不切。只在开切之前问一次：
        // 切换是多步的，开始了就做完（中途截断会留半套、连它自己的退回也写不了）
        if !write_lock::fence_holds() {
            return Err(fail(write_lock::Refused::Superseded.to_string()));
        }
        *guard(&self.verify) = Verify::Idle;
        self.radio_thread(exec, lk, move |radio, lk| {
            match switch::run(radio, lk, mode) {
                Ok(switch::Outcome::Done) => eprintln!("radio mode: {} is up", mode.id()),
                Ok(switch::Outcome::RolledBack(why)) => {
                    eprintln!("radio mode: rolled back: {why}")
                }
                Ok(switch::Outcome::Degraded(why)) => {
                    eprintln!("radio mode: only 2.4 GHz came back: {why}");
                    shelve();
                    failed_alert(DEGRADED_KIND, &format!("{why}; 2.4 GHz only now"), 74);
                }
                Ok(switch::Outcome::Down(why)) => {
                    eprintln!("radio mode: Wi-Fi did not come back: {why}");
                    shelve();
                    failed_alert(DOWN_KIND, &format!("{why}; Wi-Fi did not come back"), 75);
                }
                Err(why) => eprintln!("radio mode: nothing changed: {why}"),
            }
        })
        .map_err(fail)?;
        Ok(json!({"status": "ok"}))
    }

    /// u60d 起来时：上一次切换没做完就退回去。
    pub async fn radio_recover(&self, exec: &Executor) {
        if !unfinished() {
            return;
        }
        let path = super::lock_path();
        let lk = crate::state::blocking(move || {
            luyaz_wifi::lock_at(&path, luyaz_wifi::ENGINE_WAIT)
        })
        .await;
        let r = lk.and_then(|lk| {
            self.radio_thread(exec, lk, |radio, lk| {
                eprintln!("radio mode: a switch was cut short; rolling back");
                if !switch::roll_back(radio, lk, &[]) {
                    eprintln!("radio mode: Wi-Fi did not come back");
                    shelve();
                }
            })
        });
        if let Err(e) = r {
            eprintln!("radio mode: cannot roll back the unfinished switch: {e}");
            self.radio_busy.store(false, Ordering::SeqCst);
        }
    }

    fn radio_thread(
        &self,
        exec: &Executor,
        lk: luyaz_wifi::WifiLock,
        job: impl FnOnce(&mut Radio, &luyaz_wifi::WifiLock) + Send + 'static,
    ) -> Result<(), String> {
        let busy = Arc::clone(&self.radio_busy);
        busy.store(true, Ordering::SeqCst);
        let handle = tokio::runtime::Handle::current();
        let exec = exec.clone();
        let spawned = std::thread::Builder::new()
            .name("wifi-radio".into())
            .spawn(move || {
                let mut radio = Radio {
                    handle: handle.clone(),
                    exec: exec.clone(),
                    status_before: None,
                };
                job(&mut radio, &lk);
                busy.store(false, Ordering::SeqCst);
                drop(lk);
                handle.spawn(async move {
                    crate::state::invalidate_cache();
                    exec.mark_immediate(None);
                });
            });
        spawned.map(drop).map_err(|e| {
            self.radio_busy.store(false, Ordering::SeqCst);
            format!("could not start the switch: {e}")
        })
    }
}

#[cfg(test)]
mod tests;
