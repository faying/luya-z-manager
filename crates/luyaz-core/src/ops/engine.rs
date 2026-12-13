//! 事务引擎（write-op-layer.md 方案 B）：一把锁、覆盖与插队、确认驱动、落盘续跑、旧请求队列。
//!
//! - 同一时刻最多一个进行中的事务（含等确认的那段时间）；别的写回 busy（说清正在做什么、谁、多久）。
//! - 能插队的：同一项的用户写和 guard（覆盖，旧事务记 superseded，新事务继承它的退回目标，D35）；
//!   安全类写（关数据/漫游，旧事务记 preempted，D14）；对进行中事务的「立即退回」「保留现状」。
//! - 每一步对设备的读写都是执行者里的短任务（`Device` 经 `state::ubus`）；锁只在做决定时拿，
//!   从不跨 await 持有。
//! - 每次动设备之前先落意图、之后落结果（`pending.json`，D31）；核心重启后接着确认，写不重做；
//!   退回按读回幂等补发（O7：读回还不是退回目标就再发一次）。
//! - 没有 source 的旧请求：锁被占或执行者队列满时先回和今天一样的成功，排进旧请求队列，
//!   锁空出来再按原来的 `/control` 处理执行一次（每项只留最新、120 秒过期、安全类插队时清空）。
//! - 准入（decision-execution-loop §4.3 E1）：网络相关事务（Wi-Fi 以外的描述表动作，手动和闭环都算）
//!   读当前值之前先在诊断 Gate 上预留，等正在跑的探测结束（最多 25 秒），等不到就在写入前回 busy、
//!   不建事务。预留跟着进行中的事务（`St::hold`），事务一离开 `active` 就放；覆盖同一项、人的写
//!   取消 Agent 试用时由新事务接着拿，不重新排队。安全类写（D14）不经这里，照旧插队。核心重启后
//!   续跑的事务不拿预留（Gate 只在内存里）。没接 Gate 时（测试、只读）照旧。

use super::{
    pending::{Last, Store},
    record::{self, Record},
    spec::{self, Spec},
    txn::{self, NewTxn, Phase, ProbeTarget, Reading, Reason, Source, Txn, Who},
    ui,
};
use crate::project::screen::ScreenOp;
use luyaz_api::diagnose::{
    Gate,
    admit::{self, Admit},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// `/v2` 的 `op` 块的出口（V2-34）：在引擎的锁里调，交给 `Hub::record`。
pub type Observer = Arc<dyn Fn(Value) + Send + Sync>;

/// 引擎对设备的全部读写和时钟。真机是 `UbusDevice`，测试是假基带。
pub trait Device: Send + Sync + 'static {
    /// 一次新鲜读数（不用缓存）：这一项的配置读回、是否已注册、完整 SIM 身份、数据通路。
    fn read(&self, spec: &'static Spec) -> impl Future<Output = Result<Reading, String>> + Send;
    /// 一次 DNS 探测（D25、D33）：绑定到蜂窝接口，问运营商 DNS，有回答就算通。
    /// `Err` 的 `local` = 本机就没发出去（unknown，R18-P0-02）。
    fn probe(&self, target: &ProbeTarget)
    -> impl Future<Output = Result<(), txn::ProbeErr>> + Send;
    /// 提交时按设备现状定目标值：占位换成真值（`band.reset {}` → 默认的三组频段）、APN 的指纹和检查；
    /// `Ok(None)` = 这次不算事务（改的不是正在用的 APN），照原来的 `/control` 做。别的原样回。
    fn resolve(
        &self,
        _spec: &'static Spec,
        target: Value,
        _params: &Value,
    ) -> impl Future<Output = Result<Option<Value>, String>> + Send {
        async move { Ok(Some(target)) }
    }
    /// 把这一项写成 `value`（规范化的目标值）。`params` 是这次写的原始 `/control` 参数（只在新写时有，
    /// 不落盘，比如 APN 密码只在这里出现）；退回时是 `Spec::to_params(退回目标)`。
    /// `strict`：闭环发起的写（decision-execution-loop §4.3 E2）。D7（10-12）起人手动的写也一样：
    /// 拿不到跨进程写锁就不写、回错；参数只留着区分来源。
    fn write(
        &self,
        spec: &'static Spec,
        value: &Value,
        params: &Value,
        strict: bool,
    ) -> impl Future<Output = Result<Value, WriteError>> + Send;
    /// BOOTTIME 毫秒：核心重启不归零、休眠时也走。所有时限都按它算，tokio 的计时只当节拍。
    fn now_ms(&self) -> u64;
    fn boot_id(&self) -> String;
}

/// 写调用失败。`timed_out` = 我们这边超时了，原厂那边做没做不知道（D28）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteError {
    pub message: String,
    pub timed_out: bool,
}

/// 执行一个排队的旧请求（走原来的 `/control` 处理）；返回 false = 执行者队列满，过一会再试。
pub type LegacyRunner = Arc<dyn Fn(String, Value) -> BoxFuture<bool> + Send + Sync>;

#[derive(Clone, Debug)]
pub struct Config {
    /// 到点没通自动退回（D30：所有写入口收进核心并验收之前默认关）。
    pub rollback: bool,
    /// 确认时多久读一次。
    pub poll: Duration,
    /// 旧请求排队多久就丢掉。
    pub legacy_ttl_ms: u64,
}

impl Config {
    pub fn from_env() -> Self {
        let ms = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(default)
        };
        Self {
            rollback: std::env::var("LUYAZ_ROLLBACK").is_ok_and(|v| v == "1"),
            poll: Duration::from_millis(ms("LUYAZ_OP_POLL_MS", 2_000)),
            legacy_ttl_ms: ms("LUYAZ_LEGACY_TTL_MS", 120_000),
        }
    }
}

/// 一次新写。
pub struct Request {
    pub spec: &'static Spec,
    /// 规范化的目标值（`Spec::target`）。
    pub target: Value,
    /// 原始 `/control` 参数：只交给写调用，不落盘。
    pub params: Value,
    pub source: Source,
    /// 谁批准的（T22，D23）：人确认了别人的提议时是 screen/web，否则和 `source` 相同。
    /// 插队、自动退回、用户值都按它判断。
    pub approved_by: Source,
    pub op_id: Option<String>,
    pub undo: bool,
    /// 覆盖「带不带自动退回」（None = 按全局开关和批准者）。Agent 的 CHILL 写切前就确定不通时为
    /// `Some(false)`（第二期 D10：本来就不通的不退）。
    pub rollback: Option<bool>,
    /// 提交时要求的 SIM（第二期 O9）：敏感判定时读到的 ICCID；写之前读到的不是它就拒绝、不动设备。
    pub expect_iccid: Option<String>,
    /// O3：远端发起的 Wi-Fi 改动，AP 起来后等原来的网页送回执（`op.receipt`），等不到就退回。
    /// 只对 Wi-Fi 动作有效。
    pub receipt: bool,
}

impl Request {
    pub fn who(&self) -> Who {
        Who {
            source: self.source,
            approved_by: self.approved_by,
        }
    }
}

/// The loop's last check, run under the engine lock (see [`Engine::submit_from_loop`]).
pub type Precheck = Box<dyn FnOnce(bool) -> Result<(), String> + Send>;

#[derive(Debug)]
pub enum Submit {
    /// 这个 op_id 已经有了（幂等）：只回现有状态，不再动设备。
    Existing(Value),
    /// 别的事务进行中：它是什么。
    Busy(Value),
    /// 写之前读不到当前值，没动设备。
    NoCapture(String),
    /// 按设备现状不能这样改（自动模式下启用手动 APN、撤销时已被别人改过），没动设备。
    Refused(String),
    /// 这次不算事务：调用方照原来的 `/control` 做。
    Plain,
    /// 写了：写调用的结果（报错时事务仍按读回判断）和事务状态。
    Applied {
        result: Result<Value, String>,
        op: Value,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum LegacyGate {
    /// 照原来的处理做。
    Pass,
    /// 回成功、进旧请求队列。
    Queue,
}

struct LegacyReq {
    item: &'static str,
    action: String,
    params: Value,
    at_ms: u64,
}

const RECENT: usize = 16;
/// 等确认期间至少隔这么久落一次盘（重启后算上一次开机等了多久）。
const SEEN_SAVE_MS: u64 = 10_000;
/// 锁外探测（DNS 最长 6 秒、CHILL 约 7 秒）加复核读数最多这么久，超过就不算新鲜（R18-P0-02 ③）。
const PROBE_FRESH_MS: u64 = 15_000;

/// DD18：第一次打开自动退回时的提示。
pub const NOTICE_ROLLBACK_ON: &str = "rollback_on";

/// D40：事务进行中来了影响上网的写，自动来源被挡回（409 `op_busy`）时说清是哪个事务。
fn busy_op(t: &Txn) -> Value {
    json!({"op_id": t.op_id, "item": t.item, "phase": t.phase})
}

/// 搜网会话（D17）：agent 的搜网/手动注册/回自动流程期间占住写锁。
#[derive(Clone, Debug)]
struct Session {
    id: String,
    who: Who,
    opened_ms: u64,
    renewed_ms: u64,
}

/// 会话最长多久（D17：7 分钟）。
pub const SESSION_MAX_MS: u64 = 7 * 60_000;
/// 多久没续就当 agent 不在了（agent 每 20 秒续一次）。
pub const SESSION_LEASE_MS: u64 = 60_000;

/// 会话里的步骤：只有带着当前会话号才能做。
pub const SESSION_STEPS: &[&str] = &["netselect.scan", "netselect.register"];
/// 会话里也能做、没有会话时也能做的（guard 退回自动、重拨；D15/D17）。
pub const SESSION_OPTIONAL: &[&str] = &["netselect.auto", "cellular.redial"];
/// 会话期间收 409 的写：影响上网的那些（和 agent 应急写覆盖的一致）。其他写（短信、USB……）照常。
pub const SESSION_BLOCKS: &[&str] = &[
    "cellular.set",
    "network.set_mode",
    "band.set_lte",
    "band.set_nr_sa",
    "band.set_nr_nsa",
    "band.reset",
    "cell.lock_lte",
    "cell.lock_nr",
    "apn.set_mode",
    "apn.enable",
    "apn.add",
    "apn.modify",
    "apn.delete",
    "modem.online",
    "apn.set_pdp_type",
    "sim.dual",
];

/// 事务准入用的 Gate（§4.3 E1）：和诊断、Finding 探测、测速、搜网共用的那一个。
#[derive(Clone)]
pub struct TxnGate {
    pub gate: Arc<Mutex<Gate>>,
    /// 测速、搜网/注册或 eSIM 切换正在跑（在 Gate 的锁里读）。
    pub others: Arc<dyn Fn() -> bool + Send + Sync>,
    /// 最多等多久（上限 `admit::TXN_WAIT_MAX_MS`）。
    pub wait_ms: u64,
}

static TXN_GATE: OnceLock<TxnGate> = OnceLock::new();

static USER_WRITES: OnceLock<Arc<AtomicU64>> = OnceLock::new();

/// 设备上的引擎的用户写次数（[`Engine::register_user_writes`]）；没登记 = None，闭环不出提议。
pub fn device_user_writes() -> Option<u64> {
    USER_WRITES.get().map(|a| a.load(Ordering::SeqCst))
}

/// 设备上接 Gate（core `api.rs` 开写入时调一次）；之后建的、和已经建好的引擎都用它。
pub fn set_txn_gate(g: TxnGate) {
    let _ = TXN_GATE.set(g);
}

static ESIM_SWITCHING: OnceLock<Arc<dyn Fn() -> bool + Send + Sync>> = OnceLock::new();

/// 设备上接「eSIM 正在切换」（core `api.rs` 开写入时调一次）。
pub fn set_esim_switching(f: Arc<dyn Fn() -> bool + Send + Sync>) {
    let _ = ESIM_SWITCHING.set(f);
}

/// eSIM 正在切换（没接 = 否）。
pub fn esim_switching() -> bool {
    ESIM_SWITCHING.get().is_some_and(|f| f())
}

/// 触屏来的最多等多久：触屏对 `/control` 只等 5 秒，要在那之前回 busy 它才看得到。
const SCREEN_GATE_WAIT_MS: u64 = 4_000;

/// 引擎在 Gate 上的名字：同一时刻只有一个进行中的事务，所以只要一个。
const GATE_OWNER: &str = "ops.engine";

/// 拿着的预留；丢掉就放（等待中被取消、panic、事务结束，都走这里）。
struct Hold(Arc<Mutex<Gate>>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .txn_release(GATE_OWNER);
    }
}

/// 不走引擎的网络写（`/control` 的 `cellular.redial`）在 Gate 上的预留：名字自己的，丢掉就放。
pub(crate) struct BareHold {
    gate: Arc<Mutex<Gate>>,
    owner: &'static str,
}

impl Drop for BareHold {
    fn drop(&mut self) {
        self.gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .txn_release(self.owner);
    }
}

/// 不走引擎的网络写也先过 Gate（network-reliability §10 P1）：诊断 / Finding 探测在跑就等它结束，
/// 最多 [`SCREEN_GATE_WAIT_MS`]（触屏对 `/control` 只等 5 秒）；引擎的事务拿着就马上 busy。
/// 没接 Gate（测试、写入关着）照旧放行。Err = 写入前回 busy，什么都没留下。
pub(crate) async fn admit_bare(owner: &'static str) -> Result<Option<BareHold>, Value> {
    let Some(g) = TXN_GATE.get() else {
        return Ok(None);
    };
    admit_bare_with(g, owner, SCREEN_GATE_WAIT_MS, super::boot_id, super::uptime_ms)
        .await
        .map(Some)
}

async fn admit_bare_with(
    g: &TxnGate,
    owner: &'static str,
    wait_ms: u64,
    boot_id: impl Fn() -> String,
    now: impl Fn() -> u64,
) -> Result<BareHold, Value> {
    let lock = || g.gate.lock().unwrap_or_else(|e| e.into_inner());
    let wait_ms = wait_ms.min(g.wait_ms).min(admit::TXN_WAIT_MAX_MS);
    let boot = boot_id();
    let mut a = lock().txn_reserve(owner, &boot, now(), wait_ms, (g.others)());
    let hold = matches!(a, Admit::Granted | Admit::Waiting)
        .then(|| BareHold { gate: g.gate.clone(), owner });
    let start = tokio::time::Instant::now();
    while a == Admit::Waiting {
        tokio::time::sleep(admit::TXN_POLL).await;
        let t = now();
        let mut gl = lock();
        a = gl.txn_poll(owner, &boot, t, (g.others)());
        if a == Admit::Waiting && start.elapsed() >= Duration::from_millis(wait_ms) {
            gl.txn_release(owner);
            a = Admit::TimedOut;
        }
    }
    match (a, hold) {
        (Admit::Granted, Some(h)) => Ok(h),
        (a, _) => {
            eprintln!("ops: gate refused {owner}: {a:?}");
            Err(admit::busy_json())
        }
    }
}

/// 要先过 Gate 的：Wi-Fi 以外的描述表动作（制式、锁频、锁小区、APN、CHILL）。
fn gated(spec: &Spec) -> bool {
    !spec.action.starts_with("wifi.")
}

#[derive(Default)]
struct St {
    active: Option<Box<Txn>>,
    /// 进行中的网络事务在 Gate 上的预留；`active` 一结束就放（[`St::retire`]）。
    hold: Option<Hold>,
    session: Option<Session>,
    recent: VecDeque<Txn>,
    legacy: VecDeque<LegacyReq>,
    saved_seen_ms: u64,
    /// 最近结束的事务（界面上的结果行，V2-34、V2-37）。
    last: Option<Last>,
    /// DD18：「自动退回已打开」的提示有人点过「知道了」（`notice.json`）。
    notice_acked: bool,
    /// P-9：哪个事务的退回记录存不了已经说过（每个事务说一次）。
    unsaved_noted: Option<String>,
}

struct Inner<D> {
    dev: D,
    cfg: Config,
    store: Store,
    record: Record,
    st: Mutex<St>,
    /// 叫醒驱动（用户点了退回）：退回只由驱动发，不会发两次。
    wake: Notify,
    runner: OnceLock<LegacyRunner>,
    draining: AtomicBool,
    observer: OnceLock<Observer>,
    /// 测试各自接的 Gate；没有就用 [`set_txn_gate`] 接的。
    gate: OnceLock<TxnGate>,
    /// 用户的影响上网的写（事务、other_write、interrupt）各加一：闭环提议记下当时的值，
    /// 寫前檢查時變了就是 `human_wrote`（decision-execution-loop §4.9）。
    user_writes: Arc<AtomicU64>,
}

pub struct Engine<D: Device> {
    inner: Arc<Inner<D>>,
}

impl<D: Device> Clone for Engine<D> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

fn new_op_id() -> String {
    format!("{:016x}", rand::random::<u64>())
}

/// 客户端给的 op_id：1–64 个字母、数字、`.`、`_`、`-`。
pub fn valid_op_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// 进行中的事务能不能被这个请求覆盖：同一项、来源可以覆盖（用户写或 guard，D15/D16），
/// 并且旧事务在等确认（写调用或退回调用还在途时不行）。
fn overridable(t: &Txn, req: &Request) -> bool {
    t.item == req.spec.item
        && req.approved_by.may_override()
        && matches!(t.phase, Phase::Verifying | Phase::RollingBack)
        && t.intent.is_none()
}

/// 进行中的是 Agent 自己批准的事务、来的是人的写（不论哪一项）：人优先，Agent 的试用让开
/// （other_change，不再自动退回；第二期，用户 10-17 定）。
fn yields_to(t: &Txn, who: Who) -> bool {
    t.who().approved_by == Source::Mcp && who.approved_by.is_user() && !t.phase.is_final()
}

/// Agent 自己批准的事务结束时（第二期：结果和改动记录进 events）。只在真机上接（`server.rs`）。
pub type AgentEnd = Box<dyn Fn(&Txn) + Send + Sync>;
static AGENT_END: OnceLock<AgentEnd> = OnceLock::new();

pub fn on_agent_end(f: AgentEnd) {
    let _ = AGENT_END.set(f);
}

impl St {
    /// 人的写来了、进行中的是 Agent 的试用：取消它（[`yields_to`]）。取消了回 true。
    fn yield_to(&mut self, who: Who, rec: &Record, store: &Store) -> bool {
        match self.active.as_mut() {
            Some(t) if yields_to(t, who) => {
                t.cancel(Reason::OtherChange);
                self.retire(rec, store);
                store.clear();
                true
            }
            _ => false,
        }
    }

    fn live(&mut self, op_id: &str) -> Option<&mut Txn> {
        match &mut self.active {
            Some(t) if t.op_id == op_id => Some(t.as_mut()),
            _ => None,
        }
    }

    fn find(&self, op_id: &str, now: u64) -> Option<Value> {
        if let Some(t) = &self.active
            && t.op_id == op_id
        {
            return Some(self.view(t, now));
        }
        self.recent
            .iter()
            .rev()
            .find(|t| t.op_id == op_id)
            .map(|t| self.view(t, now))
    }

    /// DD10：同一项后来又有别的事务（结束的或进行中的）。
    fn ctx(&self, t: &Txn) -> ui::Ctx {
        let active_later = self
            .active
            .as_ref()
            .is_some_and(|a| a.op_id != t.op_id && a.item == t.item);
        let recent_later = self
            .recent
            .iter()
            .skip_while(|r| r.op_id != t.op_id)
            .skip(1)
            .any(|r| r.item == t.item);
        ui::Ctx {
            later_change: active_later || recent_later,
        }
    }

    fn view(&self, t: &Txn, now: u64) -> Value {
        ui::view(t, now, self.ctx(t))
    }

    /// `op` 块（V2-34）。不带 `age_ms`：它每拍都变，没有进行中的事务时块要保持不变、不发。
    /// 自动退回开着、还没人点过「知道了」时加 `notice: "rollback_on"`（V2-44）；没有时不带这个键。
    fn block(&self, rollback_enabled: bool, now: u64) -> Value {
        let view = |t: &Txn| {
            let mut v = self.view(t, now);
            if let Some(m) = v.as_object_mut() {
                m.remove("age_ms");
            }
            v
        };
        let last = self.last.as_ref().map(|l| {
            let mut v = view(&l.txn);
            v["acked"] = json!(l.acked);
            v["needs_ack"] = json!(!l.acked && ui::sticky(&l.txn));
            v
        });
        let mut b = json!({
            "rollback_enabled": rollback_enabled,
            "active": self.active.as_deref().map(view),
            "last": last,
        });
        if rollback_enabled && !self.notice_acked {
            b["notice"] = json!(NOTICE_ROLLBACK_ON);
        }
        b
    }

    fn remember(&mut self, t: Txn) {
        if self.recent.len() >= RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(t);
    }

    /// 把进行中的事务移进最近列表（它已经是终态）、记一行流水账。不删落盘：调用方决定。
    fn retire(&mut self, rec: &Record, store: &Store) {
        self.hold = None;
        if let Some(t) = self.active.take() {
            eprintln!(
                "ops: {} {} from {:?} ended {:?}/{:?}",
                t.op_id, t.action, t.source, t.phase, t.reason
            );
            rec.append(record::txn_line(&t));
            // the home timeline's automatic repairs: what no person started, and every revert
            // the core did by itself
            let auto_revert = t
                .rollback_reason
                .is_some_and(|r| !matches!(r, Reason::UserRevert));
            if matches!(t.source, Source::Auto | Source::Guard) || auto_revert {
                crate::longterm::note(
                    "repair",
                    json!({"op_id": t.op_id, "action": t.action, "item": t.item, "source": t.source,
                           "phase": t.phase, "rollback_reason": t.rollback_reason}),
                );
            }
            if t.who().approved_by == Source::Mcp
                && let Some(f) = AGENT_END.get()
            {
                f(&t);
            }
            let last = Last {
                txn: (*t).clone(),
                acked: false,
            };
            store.save_last(&last);
            self.last = Some(last);
            self.remember(*t);
        }
    }
}

/// 旧请求队列的一行（排队、被更新的替换、丢掉）；真正执行时由 `/control` 那边再记一行结果。
fn legacy_line(r: &LegacyReq, result: &str, reason: Option<&str>) -> Value {
    json!({
        "source": Source::Legacy,
        "action": r.action,
        "item": r.item,
        "params": record::redact(&r.action, &r.params),
        "result": result,
        "reason": reason,
    })
}

fn doing_session(s: &Session, now: u64) -> Value {
    let age = now.saturating_sub(s.opened_ms);
    let (zh, en) = ui::busy_words("netselect.session", s.who, age);
    let mut v = json!({
        "op_id": s.id,
        "action": "netselect.session",
        "source": s.who.source,
        "phase": "session",
        "age_ms": age,
        "say_zh": zh,
        "say_en": en,
    });
    s.who.tag(&mut v);
    v
}

/// busy 回复里的「正在做什么」（V2-39 带一句话）。
fn doing(t: &Txn, now: u64) -> Value {
    let age = now.saturating_sub(t.created_ms);
    let (zh, en) = ui::busy_words(&t.item, t.who(), age);
    let mut v = json!({
        "op_id": t.op_id,
        "action": t.action,
        "source": t.source,
        "phase": t.phase,
        "age_ms": age,
        "say_zh": zh,
        "say_en": en,
    });
    t.who().tag(&mut v);
    v
}

impl<D: Device> Engine<D> {
    pub fn new(dev: D, cfg: Config, store: Store, record: Record) -> Self {
        let last = store.load_last();
        let notice_acked = store.notice_acked(NOTICE_ROLLBACK_ON);
        Self {
            inner: Arc::new(Inner {
                dev,
                cfg,
                store,
                record,
                st: Mutex::new(St {
                    last,
                    notice_acked,
                    ..St::default()
                }),
                wake: Notify::new(),
                runner: OnceLock::new(),
                draining: AtomicBool::new(false),
                observer: OnceLock::new(),
                gate: OnceLock::new(),
                user_writes: Arc::default(),
            }),
        }
    }

    /// 用户影响上网的写的次数（只增不减；见 `Inner::user_writes`）。设备上读 [`device_user_writes`]。
    #[allow(dead_code)] // tests
    pub fn user_writes(&self) -> u64 {
        self.inner.user_writes.load(Ordering::SeqCst)
    }

    /// 设备上的引擎（`server.rs`）登记自己的计数，闭环提议从 [`device_user_writes`] 读。
    pub fn register_user_writes(&self) {
        let _ = USER_WRITES.set(self.inner.user_writes.clone());
    }

    fn note_user_write(&self, who: &Who, item: &str) {
        if who.approved_by.is_user() && !spec::is_wifi(item) {
            self.inner.user_writes.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// 人批准了一条闭环提议（`loop.approve`）：闭环事务本身不算用户写，这里补记一次，
    /// 自动路径照样避开人刚动过手的这段时间。
    pub fn note_person(&self) {
        self.inner.user_writes.fetch_add(1, Ordering::SeqCst);
    }

    /// 这个引擎自己的 Gate（测试用；设备上走 [`set_txn_gate`]）。
    #[cfg(test)]
    pub fn set_gate(&self, g: TxnGate) {
        let _ = self.inner.gate.set(g);
    }

    fn txn_gate(&self) -> Option<&TxnGate> {
        // 测试只用自己接的：同一进程里别的测试接过全局的也不串
        if cfg!(test) {
            return self.inner.gate.get();
        }
        self.inner.gate.get().or_else(|| TXN_GATE.get())
    }

    /// 在 Gate 上预留并等正在跑的探测结束（§4.3 E1）。Err = 写入前回 busy（什么都没留下）。
    /// 设备时钟和 tokio 时钟谁先到等待上限都算超时（测试里 tokio 时钟是停住的）。
    async fn admit(&self, g: &TxnGate, source: Source) -> Result<Hold, Value> {
        let lock = || g.gate.lock().unwrap_or_else(|e| e.into_inner());
        let mut wait_ms = g.wait_ms.min(admit::TXN_WAIT_MAX_MS);
        if source == Source::Screen {
            wait_ms = wait_ms.min(SCREEN_GATE_WAIT_MS);
        }
        let boot = self.inner.dev.boot_id();
        let mut a = lock().txn_reserve(GATE_OWNER, &boot, self.now(), wait_ms, (g.others)());
        // 从预留起就由 Hold 负责放：等待中被取消或 panic 也不会留下
        let hold = matches!(a, Admit::Granted | Admit::Waiting).then(|| Hold(g.gate.clone()));
        let start = tokio::time::Instant::now();
        while a == Admit::Waiting {
            tokio::time::sleep(admit::TXN_POLL).await;
            let now = self.now();
            let mut gl = lock();
            a = gl.txn_poll(GATE_OWNER, &boot, now, (g.others)());
            if a == Admit::Waiting && start.elapsed() >= Duration::from_millis(wait_ms) {
                gl.txn_release(GATE_OWNER);
                a = Admit::TimedOut;
            }
        }
        match (a, hold) {
            (Admit::Granted, Some(h)) => Ok(h),
            // 没拿到：Hold 在这里丢掉（txn_release 只放自己的，别人的不动）
            (a, _) => {
                eprintln!("ops: gate refused a network change: {a:?}");
                Err(admit::busy_json())
            }
        }
    }

    pub fn set_legacy_runner(&self, runner: LegacyRunner) {
        let _ = self.inner.runner.set(runner);
    }

    /// 流水账和 owners（`journal.append`、旧请求直接执行的写也记在这里）。
    /// 设备（`/control` 交接 Wi-Fi 锁用）。
    pub fn device(&self) -> &D {
        &self.inner.dev
    }

    pub fn record(&self) -> &Record {
        &self.inner.record
    }

    fn lock(&self) -> MutexGuard<'_, St> {
        self.inner.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 写栅栏（1212-A1）：写在锁外排队期间，这个事务被取消（人的写让 Agent 让开、安全类写插队、
    /// 被同项新写接替）或换了阶段，拿到锁时就不写。`generation` 是发写那一刻的。
    /// 退回写被拒后 `send_rollback` 照样调 `rollback_sent`：事务已经不在时那是空操作；
    /// 退回等锁期间代数只会因事务结束而变（阶段变化、`resume` 都不在这段里），所以不会「没写却记成发过」。
    /// 只记日志、不进流水账（流水账里那个事务已经记了 cancelled/preempted）。
    fn fence(&self, op_id: &str, generation: u64) -> super::write_lock::Fence {
        let inner = self.inner.clone();
        let op_id = op_id.to_owned();
        Arc::new(move || {
            let mut st = inner.st.lock().unwrap_or_else(|e| e.into_inner());
            let ok = st.live(&op_id).is_some_and(|t| t.generation == generation);
            if !ok {
                eprintln!("ops: {op_id} was superseded while its write waited; not writing");
            }
            ok
        })
    }

    fn now(&self) -> u64 {
        self.inner.dev.now_ms()
    }

    /// 落盘当前事务：阶段变了每次都落，只是又等了一拍的隔 10 秒落一次；到终态删掉。
    fn persist(&self, st: &mut St, force: bool) {
        let Some(t) = &st.active else {
            self.publish(st);
            return;
        };
        if !t.phase.is_final() {
            self.publish(st);
        }
        if t.phase.is_final() {
            self.inner.store.clear();
        } else if force || t.seen_ms.saturating_sub(st.saved_seen_ms) >= SEEN_SAVE_MS {
            // 用户的改动照做（P-9：不挡），但要退回的那种存不了记录就说一次：重启后不会自动退回
            // （Agent 的事务在开始前就要求存得下，见 O6）
            if !self.inner.store.save(t)
                && t.rollback_enabled
                && st.unsaved_noted.as_deref() != Some(t.op_id.as_str())
            {
                st.unsaved_noted = Some(t.op_id.clone());
                note_unsaved(&t.item, &t.op_id);
            }
            st.saved_seen_ms = t.seen_ms;
        }
    }

    /// 当前事务到了终态：放锁、记进最近列表、删落盘。
    fn finish(&self, st: &mut St) {
        if st.active.as_ref().is_some_and(|t| t.phase.is_final()) {
            st.retire(&self.inner.record, &self.inner.store);
            self.inner.store.clear();
            self.publish(st);
        }
    }

    /// 把 `op` 块交出去（V2-34）：在引擎的锁里算、在锁里交，先后不会乱。
    fn publish(&self, st: &St) {
        if let Some(obs) = self.inner.observer.get() {
            obs(st.block(self.inner.cfg.rollback, self.now()));
        }
    }

    /// 接上 `/v2` 的 `op` 块，并马上交一次（启动后、第一轮之前订阅的也有数据）。
    pub fn set_observer(&self, obs: Observer) {
        let _ = self.inner.observer.set(obs);
        self.publish_now();
    }

    /// 每轮采集交一次：进行中时倒计时跟着走，核心卡住时这块和别的块一样变 stale。
    pub fn publish_now(&self) {
        let st = self.lock();
        self.publish(&st);
    }

    /// `op` 块（按这一刻算）。
    #[cfg(test)]
    pub fn block(&self) -> Value {
        self.lock().block(self.inner.cfg.rollback, self.now())
    }

    /// `/v2/screen` 用的两样，在同一把锁里算（叠在首页的和 `op` 不会一个是进行中、一个已结束）。
    pub fn screen(&self) -> (Option<ScreenOp>, Value) {
        let st = self.lock();
        let now = self.now();
        let op = ui::screen_op(
            st.active.as_deref(),
            st.last.as_ref().map(|l| (&l.txn, l.acked)),
            now,
        );
        (op, st.block(self.inner.cfg.rollback, now))
    }

    /// 首页结论要叠的写操作（V2-38）。
    #[cfg(test)]
    pub fn screen_op(&self) -> Option<ScreenOp> {
        let st = self.lock();
        ui::screen_op(
            st.active.as_deref(),
            st.last.as_ref().map(|l| (&l.txn, l.acked)),
            self.now(),
        )
    }

    /// 「知道了」（V2-37）：只记账，只能点最近结束的那个；点过再点照样成功、不重复记账。
    pub fn ack(&self, op_id: &str, who: impl Into<Who>) -> Result<Value, String> {
        let who = who.into();
        let mut st = self.lock();
        let Some(last) = st.last.as_mut().filter(|l| l.txn.op_id == op_id) else {
            return Err("not the latest finished change".into());
        };
        if !last.acked {
            last.acked = true;
            self.inner.store.save_last(last);
            let mut line = json!({
                "source": who.source,
                "action": "op.ack",
                "op_id": op_id,
                "item": last.txn.item,
                "result": "ok",
            });
            who.tag(&mut line);
            self.inner.record.append(line);
        }
        self.publish(&st);
        Ok(json!({"op_id": op_id, "acked": true}))
    }

    /// 「自动退回已打开」的提示点「知道了」（DD18，V2-44）：落盘到 `notice.json`，触屏和网页点一次都算。
    /// 点过再点照样成功、不重复记账。
    pub fn notice_ack(&self, who: impl Into<Who>) -> Value {
        let who = who.into();
        let mut st = self.lock();
        if !st.notice_acked {
            st.notice_acked = true;
            self.inner.store.save_notice_ack(NOTICE_ROLLBACK_ON);
            let mut line = json!({
                "source": who.source,
                "action": "op.notice_ack",
                "notice": NOTICE_ROLLBACK_ON,
                "result": "ok",
            });
            who.tag(&mut line);
            self.inner.record.append(line);
        }
        self.publish(&st);
        json!({"notice": NOTICE_ROLLBACK_ON, "acked": true})
    }

    /// D40：事务在确认或退回中时来了影响上网的写（安全类写不走这里，照旧插队）。
    /// 用户的（screen、web、legacy）照做，同时取消这次自动退回（other_change）；自动来源的挡回去，
    /// 返回进行中的事务（`op_id`、`item`、`phase`），调用方回 409 `op_busy`。没有进行中的事务就照做。
    /// 用户与否按 `approved_by` 判断（T22，D23：人确认过的 MCP 写算用户写）。
    pub fn other_write(&self, who: impl Into<Who>) -> Result<(), Value> {
        let who = who.into();
        self.note_user_write(&who, "");
        {
            let mut st = self.lock();
            // Wi-Fi 设置不影响上网：照做，不取消它
            let Some(t) = st.active.as_mut().filter(|t| !spec::is_wifi(&t.item)) else {
                return Ok(());
            };
            if !who.approved_by.is_user() {
                return Err(busy_op(t));
            }
            t.cancel(Reason::OtherChange);
            self.finish(&mut st);
        }
        self.kick_legacy();
        Ok(())
    }

    /// `op.interrupt`（D40）：agent 里不经核心的用户写（eSIM 切换、AT 终端）之前发。有进行中的事务就
    /// 取消（other_change），流水账另记一行带 `what`；没有就什么都不做。
    pub fn interrupt(&self, who: impl Into<Who>, what: &str) -> Value {
        let who = who.into();
        self.note_user_write(&who, "");
        let op_id = {
            let mut st = self.lock();
            let Some(t) = st.active.as_mut().filter(|t| !spec::is_wifi(&t.item)) else {
                return json!({"interrupted": false});
            };
            t.cancel(Reason::OtherChange);
            let (op_id, item) = (t.op_id.clone(), t.item.clone());
            self.finish(&mut st);
            let mut line = json!({
                "source": who.source,
                "action": "op.interrupt",
                "op_id": op_id,
                "item": item,
                "what": what,
                "result": "ok",
            });
            who.tag(&mut line);
            self.inner.record.append(line);
            op_id
        };
        self.kick_legacy();
        json!({"interrupted": true, "op_id": op_id})
    }

    /// 核心启动时：有落盘的事务就接着跑（D13、D18、D31）。没有就什么都不读（不多发 ubus）。
    /// 整个过程拿着跨进程写锁（D29）：应急直写正在写时，等它写完再看 takeover 标记。
    pub async fn start(&self) {
        // D7：拿不到就一直等（不放弃事务和退回），不会不拿锁就动 takeover/pending
        let _lock = super::write_lock::wait_forever().await;
        let takeover = self.inner.store.take_takeover();
        let Some(mut t) = self.inner.store.load() else {
            if takeover {
                eprintln!("ops: takeover marker found, no change was pending");
            }
            return;
        };
        let now = self.now();
        if takeover {
            t.cancel(Reason::Takeover);
        } else {
            // 要退回的（reboot_loop）由驱动发：发之前先核对 SIM。
            if let txn::Next::Rollback(v) = t.resume(&self.inner.dev.boot_id(), now) {
                eprintln!(
                    "ops: {} still unconfirmed after a reboot, rolling back to {v}",
                    t.op_id
                );
            }
        }
        let op_id = t.op_id.clone();
        eprintln!(
            "ops: resuming {op_id} {} ({:?}, boots {})",
            t.action, t.phase, t.boots
        );
        let live = {
            let mut st = self.lock();
            st.active = Some(Box::new(t));
            self.persist(&mut st, true);
            self.finish(&mut st);
            st.active.is_some()
        };
        if live {
            self.spawn_driver(op_id);
        }
    }

    /// 一次新写（带 source 的客户端）。
    ///
    /// 先看一眼锁（明显 busy 就不读设备），再读当前值和 SIM，然后在一把锁里重新判断、
    /// 覆盖旧事务（superseded，继承退回目标，D35）、落盘新事务的写意图——中间没有空窗，
    /// 被覆盖事务的 pending.json 直接被新的盖掉。
    pub async fn submit(&self, req: Request) -> Submit {
        self.submit_as(req, None).await
    }

    /// 闭环发起的执行（decision-execution-loop §4.3 E3）：动作的退回能力不是 `CapturedAndProven`
    /// 就不带自动退回（到点没确认记 unverified/no_rollback），全局开关、批准者、`Request::rollback`
    /// 都不能把它打开；写设备拿不到写锁就不写（E2；D7 起人手动的写也一样）。现在还没有调用方，闭环入口做好再接。
    ///
    /// `precheck` 在第二段锁里、Gate 预留已确定之后、建事务之前调用（参数：是否拿着预留），
    /// 回 Err 就什么都不写（§1.1：同一串行边界里重取并比对，`check_execution` 在这里跑）。
    /// 闭环的事务和 Agent 的一样，先落盘成功才动设备。
    #[allow(dead_code)] // only api/execute.rs, which has no production caller yet
    pub async fn submit_from_loop(&self, req: Request, precheck: Precheck) -> Submit {
        self.submit_as(req, Some(precheck)).await
    }

    async fn submit_as(&self, mut req: Request, precheck: Option<Precheck>) -> Submit {
        let from_loop = precheck.is_some();
        let now = self.now();
        let op_id = req.op_id.clone().unwrap_or_else(new_op_id);
        let who = req.who();
        {
            let mut st = self.lock();
            if let Some(v) = st.find(&op_id, now) {
                return Submit::Existing(v);
            }
            if st.yield_to(req.who(), &self.inner.record, &self.inner.store) {
                self.publish(&st);
            }
            if let Some(s) = &st.session {
                return Submit::Busy(doing_session(s, now));
            }
            if let Some(t) = &st.active
                && !overridable(t, &req)
            {
                return Submit::Busy(doing(t, now));
            }
        }

        req.target = match self
            .inner
            .dev
            .resolve(req.spec, req.target, &req.params)
            .await
        {
            Ok(Some(v)) => v,
            Ok(None) => {
                // 照普通写做，但也要排在进行中的事务后面（APN 的普通写同样碰 APN）
                let mut st = self.lock();
                if st.yield_to(who, &self.inner.record, &self.inner.store) {
                    self.publish(&st);
                }
                if let Some(s) = &st.session {
                    return Submit::Busy(doing_session(s, now));
                }
                if let Some(t) = &st.active {
                    return Submit::Busy(doing(t, now));
                }
                return Submit::Plain;
            }
            Err(e) => return Submit::Refused(e),
        };
        // §4.3 E1：网络事务读当前值之前先过 Gate；进行中的网络事务已经拿着时（覆盖同一项、
        // 人的写取消 Agent 试用）由下面那段接过来，不重新排队
        let gate = gated(req.spec).then(|| self.txn_gate().cloned()).flatten();
        let mut hold = None;
        if let Some(g) = &gate
            && self.lock().hold.is_none()
        {
            match self.admit(g, req.source).await {
                Ok(h) => hold = Some(h),
                Err(busy) => return Submit::Busy(busy),
            }
        }
        // 写之前读当前值和 SIM（退回目标、R3 的「旧值」、D32 的 SIM 身份）。
        let (old, sim, conn) = match self.inner.dev.read(req.spec).await {
            Ok(Reading {
                value: Some(v),
                sim,
                data,
                ..
            }) => (
                v,
                sim,
                data.map(|d| d.conn).filter(|c| !c.addr().is_empty()),
            ),
            Ok(_) => {
                return Submit::NoCapture("cannot read current value: not reported".into());
            }
            Err(e) => return Submit::NoCapture(format!("cannot read current value: {e}")),
        };
        if let Some(want) = &req.expect_iccid
            && *want != sim.iccid
        {
            return Submit::Refused("the SIM changed since the check; not changing anything".into());
        }
        let now = self.now();
        let generation;
        {
            let mut st = self.lock();
            // 这次要结束的事务（被取消的 Agent 试用、被覆盖的同一项）的预留由这次接着拿；
            // 提前返回时它还在 `active` 里就放回去
            let prior = st.hold.take();
            let keep = |st: &mut St, prior: Option<Hold>| {
                if st.active.is_some() {
                    st.hold = prior;
                }
            };
            if let Some(v) = st.find(&op_id, now) {
                keep(&mut st, prior);
                return Submit::Existing(v);
            }
            if let Some(s) = &st.session {
                let busy = doing_session(s, now);
                keep(&mut st, prior);
                return Submit::Busy(busy);
            }
            st.yield_to(req.who(), &self.inner.record, &self.inner.store);
            if let Some(t) = st.active.as_ref()
                && !overridable(t, &req)
            {
                let busy = doing(t, now);
                keep(&mut st, prior);
                return Submit::Busy(busy);
            }
            let hold = if gate.is_some() {
                // 自己没拿、要接的又已经结束了（读的时候它到了终态）：写入前回 busy
                match hold.or(prior) {
                    Some(h) => Some(h),
                    None => return Submit::Busy(admit::busy_json()),
                }
            } else {
                None
            };
            if let Some(check) = precheck
                && let Err(why) = check(hold.is_some())
            {
                keep(&mut st, hold);
                return Submit::Refused(why);
            }
            let mut inherit = None;
            if let Some(t) = st.active.as_mut() {
                inherit = Some(t.rollback_to.clone());
                t.cancel(Reason::Superseded);
                st.retire(&self.inner.record, &self.inner.store);
            }
            let mut t = Txn::new(
                NewTxn {
                    op_id: op_id.clone(),
                    action: req.spec.action.into(),
                    item: req.spec.item.into(),
                    source: req.source,
                    approved_by: req.approved_by,
                    undo: req.undo,
                    target: req.target.clone(),
                    rollback_to: inherit.unwrap_or_else(|| old.clone()),
                    old,
                    sim,
                    conn,
                    confirm: req.spec.confirm,
                    // legacy 来源的写不带自动退回（按批准者判断，T22；legacy 不会有别的批准者）。
                    // Agent 自己批准的（approved_by=mcp）一律带退回，不看全局开关（第二期 D4）；
                    // 切之前就确定不通的由调用方关掉（`Request::rollback`，D10）。
                    rollback_enabled: req.rollback.unwrap_or(
                        (self.inner.cfg.rollback || req.approved_by == Source::Mcp)
                            && req.approved_by != Source::Legacy,
                    ) && (!from_loop || req.spec.auto_rollback_allowed()),
                    deadline_ms: req.spec.deadline_ms(),
                    boot_id: self.inner.dev.boot_id(),
                    receipt: req.receipt && super::spec::is_wifi(req.spec.item),
                },
                now,
            );
            t.begin_apply();
            generation = t.generation;
            // O6：Agent 的事务先落盘成功（退回材料在里面）才动设备
            if (req.approved_by == Source::Mcp || from_loop) && !self.inner.store.save(&t) {
                return Submit::Refused(
                    "cannot save the change on the device; not changing anything".into(),
                );
            }
            if !from_loop {
                self.note_user_write(&who, req.spec.item);
            }
            st.active = Some(Box::new(t));
            st.hold = hold;
            self.persist(&mut st, true);
        }
        let result = super::write_lock::fenced(
            self.fence(&op_id, generation),
            self.inner
                .dev
                .write(req.spec, &req.target, &req.params, from_loop),
        )
        .await;
        // 写到了设备（成功，或超时、结果未知）：这一项最后是这个来源写的（D16）。
        let reached = match &result {
            Ok(_) => true,
            Err(e) => e.timed_out,
        };
        if reached {
            self.inner.record.set_owner(
                req.spec.item,
                req.who(),
                req.undo,
                &req.target,
                Some(&op_id),
            );
        }
        let now = self.now();
        let (op, live) = {
            let mut st = self.lock();
            let live = match st.live(&op_id) {
                Some(t) => {
                    t.applied(
                        match &result {
                            Ok(_) => txn::Applied::Done,
                            Err(e) if e.timed_out => txn::Applied::Unknown,
                            Err(_) => txn::Applied::Failed,
                        },
                        now,
                    );
                    true
                }
                // 写调用在途时被安全类写打断了（preempted）。
                None => false,
            };
            self.persist(&mut st, true);
            (st.find(&op_id, now).unwrap_or(Value::Null), live)
        };
        if live {
            self.spawn_driver(op_id);
        } else {
            self.kick_legacy();
        }
        Submit::Applied {
            result: result.map_err(|e| e.message),
            op,
        }
    }

    fn spawn_driver(&self, op_id: String) {
        let e = self.clone();
        tokio::spawn(async move { e.drive(op_id).await });
    }

    /// 等确认：要退回就先退回（只有这里发退回）；否则每拍读一次，喂给状态机。
    async fn drive(&self, op_id: String) {
        loop {
            let (generation, spec, rollback) = {
                let mut st = self.lock();
                let Some(t) = st.live(&op_id) else { break };
                let rollback = (t.phase == Phase::RollingBack
                    && t.intent == Some(txn::Intent::Rollback))
                .then(|| t.rollback_to.clone());
                (t.generation, spec::find_any(&t.action), rollback)
            };
            // 发之前读不到设备时 send_rollback 回 false：下一拍再试。
            if let Some(v) = rollback
                && self.send_rollback(&op_id, spec, v).await
            {
                continue;
            }
            tokio::select! {
                _ = tokio::time::sleep(self.inner.cfg.poll) => {}
                _ = self.inner.wake.notified() => continue,
            }
            let mut reading = match spec {
                Some(s) => Some(self.inner.dev.read(s).await),
                None => None,
            };
            // 读数别的条件都齐了：在锁外做一次 DNS 探测（不经执行者、不拿写锁）。
            let mut probe_unknown = false;
            if let (Some(Ok(r)), Some(s)) = (&mut reading, spec) {
                let target = {
                    let mut st = self.lock();
                    let Some(t) = st.live(&op_id) else { break };
                    t.wants_probe(r, self.now())
                };
                if let Some(target) = target {
                    let started = self.now();
                    let result = self.inner.dev.probe(&target).await;
                    r.probe = match &result {
                        Ok(()) => Some(true),
                        Err(e) if e.local => {
                            eprintln!(
                                "ops: {op_id} DNS probe could not start ({e}); unknown, not counted"
                            );
                            None
                        }
                        Err(e) => {
                            self.log_probe_failure(&op_id, &target, &e.msg);
                            Some(false)
                        }
                    };
                    // R18-P0-02 ③：探测在锁外，喂回前像 Finding 那样复核新鲜度和连接身份；变了就丢掉结果。
                    if r.probe.is_some() && !self.probe_still_current(s, r, &target, started).await
                    {
                        eprintln!(
                            "ops: {op_id} connection changed during the probe; result dropped"
                        );
                        r.probe = None;
                    }
                    probe_unknown = r.probe.is_none();
                }
            }
            let now = self.now();
            let mut st = self.lock();
            let Some(t) = st.live(&op_id) else { break };
            if t.generation != generation {
                // 读的时候阶段变了（用户点了退回/保留）：这个读数不算。
                continue;
            }
            if probe_unknown {
                t.probe_unknown(now);
            }
            // 结果都在事务里：终态由 finish 收，要退回的下一圈由上面发。
            let _ = match &reading {
                Some(Ok(r)) => t.on_reading(r, now),
                _ => t.on_tick(now),
            };
            let changed = t.generation != generation;
            self.persist(&mut st, changed);
            self.finish(&mut st);
        }
        self.kick_legacy();
    }

    /// 锁外探测的结果还算不算数（R18-P0-02 ③，同 Finding 的取样复核）：探测连读数不超过
    /// [`PROBE_FRESH_MS`]，再新鲜读一次，SIM、接口、连接身份（[`txn::Conn::still`]）都没变。CHILL 的
    /// 路径探测没有蜂窝连接可比，只看时间。读不到 = 不能证明没变，丢掉。
    async fn probe_still_current(
        &self,
        spec: &'static Spec,
        before: &Reading,
        target: &ProbeTarget,
        started: u64,
    ) -> bool {
        if self.now().saturating_sub(started) > PROBE_FRESH_MS {
            return false;
        }
        if target.chill {
            return true;
        }
        let Ok(after) = self.inner.dev.read(spec).await else {
            return false;
        };
        let (Some(a), Some(b)) = (&before.data, &after.data) else {
            return false;
        };
        after.sim == before.sim
            && b.connected
            && b.iface == target.iface
            && a.conn.still(&b.conn)
            && self.now().saturating_sub(started) <= PROBE_FRESH_MS
    }

    /// 探测失败每轮只在第一次失败、和失败满次数时各记一行（契约测试里每拍都会失败）。
    fn log_probe_failure(&self, op_id: &str, target: &ProbeTarget, e: &str) {
        let fails = {
            let mut st = self.lock();
            match st.live(op_id) {
                Some(t) => t.probe_fails,
                None => return,
            }
        };
        // 这次失败还没记进事务，fails 是之前的次数；已满 = 新的一轮或换了连接（会重新计数）。
        let first = fails == 0 || fails >= txn::PROBE_TRIES;
        if first || fails + 1 == txn::PROBE_TRIES {
            eprintln!(
                "ops: {op_id} DNS probe on {} failed ({e}){}",
                if target.iface.is_empty() {
                    "no interface"
                } else {
                    &target.iface
                },
                if fails + 1 == txn::PROBE_TRIES {
                    "; next round in 30 s"
                } else {
                    ""
                }
            );
        }
    }

    /// 发退回（意图已经在事务里）。发之前先读一次核对 SIM（D32）：换了卡就放弃、不写；
    /// 读不到就不发，返回 false（下一拍再试）。读回已经是退回目标（重启前发过了，O7）就不再写。
    /// 发出去以后只按读回判断，不发第二次。
    async fn send_rollback(&self, op_id: &str, spec: Option<&'static Spec>, value: Value) -> bool {
        {
            let mut st = self.lock();
            if st.live(op_id).is_none() {
                return true;
            }
            self.persist(&mut st, true);
        }
        let Some(spec) = spec else {
            // 描述表里已经没有这个动作（旧版本落的盘）：发不了，按发过处理，到点记 rollback_failed。
            self.rollback_sent(op_id);
            return true;
        };
        let reading = self.inner.dev.read(spec).await;
        let generation;
        {
            let mut st = self.lock();
            let Some(t) = st.live(op_id) else { return true };
            generation = t.generation;
            let check = match &reading {
                Ok(r) => txn::sim_check(&t.sim, &r.sim),
                Err(_) => txn::SimCheck::Unknown,
            };
            match check {
                txn::SimCheck::Same => {}
                txn::SimCheck::Changed => {
                    t.cancel(Reason::SimChanged);
                    self.finish(&mut st);
                    return true;
                }
                txn::SimCheck::Unknown => {
                    // 一直核对不了也有时限（O7）
                    let now = self.now();
                    let ended = t.on_tick(now) == txn::Next::Done;
                    if ended {
                        self.finish(&mut st);
                    }
                    return ended;
                }
            }
            if let Ok(Reading { value: Some(v), .. }) = &reading
                && txn::matches(&t.rollback_to, v)
            {
                drop(st);
                eprintln!("ops: {op_id} already at the rollback value, not writing again");
                self.rollback_sent(op_id);
                return true;
            }
        }
        if let Err(e) = super::write_lock::fenced(
            self.fence(op_id, generation),
            self.inner
                .dev
                .write(spec, &value, &spec.to_params(&value), false),
        )
        .await
        {
            eprintln!("ops: {op_id} rollback write failed: {}", e.message);
        }
        self.rollback_sent(op_id);
        true
    }

    fn rollback_sent(&self, op_id: &str) {
        let now = self.now();
        let mut st = self.lock();
        if let Some(t) = st.live(op_id) {
            t.rollback_sent(now);
            self.persist(&mut st, true);
        }
    }

    /// `op.status`：指定 op_id 的，或当前的 / 最近结束的那个。
    pub fn status(&self, op_id: Option<&str>) -> Value {
        let now = self.now();
        let st = self.lock();
        match op_id {
            Some(id) => st.find(id, now).unwrap_or(Value::Null),
            None => match &st.active {
                Some(t) => t.status(now),
                None => st.recent.back().map_or(Value::Null, |t| t.status(now)),
            },
        }
    }

    /// 「立即退回」：记下意图、落盘，叫醒驱动去发（发之前核对 SIM）。
    pub fn revert(&self, op_id: &str) -> Result<Value, String> {
        let now = self.now();
        let mut st = self.lock();
        let Some(t) = st.live(op_id) else {
            return Err("no such change in progress".into());
        };
        t.revert()?;
        let v = t.status(now);
        self.persist(&mut st, true);
        drop(st);
        self.inner.wake.notify_one();
        Ok(v)
    }

    /// O3：远端 Wi-Fi 改动的回执（原来的网页改完又连上来了）。
    pub fn receipt(&self, op_id: &str) -> Result<Value, String> {
        let now = self.now();
        let v = {
            let mut st = self.lock();
            let Some(t) = st.live(op_id) else {
                return Err("no such change in progress".into());
            };
            t.receipt()?;
            self.finish(&mut st);
            st.find(op_id, now).unwrap_or(Value::Null)
        };
        self.kick_legacy();
        Ok(v)
    }

    /// 「保留现状」。
    pub fn keep(&self, op_id: &str) -> Result<Value, String> {
        let now = self.now();
        let v = {
            let mut st = self.lock();
            let Some(t) = st.live(op_id) else {
                return Err("no such change in progress".into());
            };
            t.keep()?;
            self.finish(&mut st);
            st.find(op_id, now).unwrap_or(Value::Null)
        };
        self.kick_legacy();
        Ok(v)
    }

    /// 安全类写（关数据/漫游）马上插队：取消进行中的事务（preempted），清空旧请求队列。
    pub fn preempt(&self) {
        let mut st = self.lock();
        // 关数据、关漫游不碰 Wi-Fi 设置的确认
        if let Some(t) = st.active.as_mut().filter(|t| !spec::is_wifi(&t.item)) {
            t.cancel(Reason::Preempted);
            self.finish(&mut st);
        }
        self.drop_legacy(&mut st, "a safety write");
    }

    /// 重启/关机被接受：清空旧请求队列（进行中的事务不放弃，开机后接着确认）。
    pub fn clear_legacy(&self, why: &str) {
        self.drop_legacy(&mut self.lock(), why);
    }

    fn drop_legacy(&self, st: &mut St, why: &str) {
        for r in st.legacy.drain(..) {
            eprintln!("ops: dropped queued legacy {} because of {why}", r.action);
            self.inner
                .record
                .append(legacy_line(&r, "dropped", Some(why)));
        }
    }

    /// 没有 source 的旧请求进来时：`item` 是它改的项（不在描述表里为 None），`safety` 是 D14 的安全类。
    pub fn legacy_gate(&self, item: Option<&'static str>, safety: bool) -> LegacyGate {
        if safety {
            self.preempt();
            return LegacyGate::Pass;
        }
        let Some(item) = item else {
            return LegacyGate::Pass;
        };
        let mut st = self.lock();
        if st.session.is_some() {
            return LegacyGate::Queue;
        }
        if st.yield_to(Source::Legacy.into(), &self.inner.record, &self.inner.store) {
            self.publish(&st);
            return LegacyGate::Pass;
        }
        let Some(t) = st.active.as_mut() else {
            return LegacyGate::Pass;
        };
        if t.item == item
            && matches!(t.phase, Phase::Verifying | Phase::RollingBack)
            && t.intent.is_none()
        {
            // 同一项：当作覆盖写，旧事务记 superseded。
            t.cancel(Reason::Superseded);
            self.finish(&mut st);
            return LegacyGate::Pass;
        }
        LegacyGate::Queue
    }

    /// 排一个旧请求（每项只留最新的）。
    pub fn enqueue_legacy(&self, item: &'static str, action: &str, params: Value) {
        let now = self.now();
        {
            let mut st = self.lock();
            let rec = &self.inner.record;
            st.legacy.retain(|r| {
                let keep = r.item != item;
                if !keep {
                    eprintln!("ops: queued legacy {} replaced by a newer one", r.action);
                    rec.append(legacy_line(r, "replaced", None));
                }
                keep
            });
            let r = LegacyReq {
                item,
                action: action.into(),
                params,
                at_ms: now,
            };
            rec.append(legacy_line(&r, "queued", None));
            st.legacy.push_back(r);
        }
        self.kick_legacy();
    }

    /// 锁空着就把排队的旧请求一个个做掉；执行者队列满就隔 1 秒再试；排太久的丢掉。
    fn kick_legacy(&self) {
        let Some(runner) = self.inner.runner.get().cloned() else {
            return;
        };
        if self.inner.draining.swap(true, Ordering::AcqRel) {
            return;
        }
        let e = self.clone();
        tokio::spawn(async move {
            loop {
                let req = {
                    let now = e.now();
                    let ttl = e.inner.cfg.legacy_ttl_ms;
                    let mut st = e.lock();
                    let rec = &e.inner.record;
                    if st.active.is_some() || st.session.is_some() {
                        None
                    } else {
                        st.legacy.retain(|r| {
                            let fresh = now.saturating_sub(r.at_ms) < ttl;
                            if !fresh {
                                eprintln!("ops: dropped legacy {} after {ttl} ms", r.action);
                                rec.append(legacy_line(r, "dropped", Some("expired")));
                            }
                            fresh
                        });
                        st.legacy.pop_front()
                    }
                };
                let Some(req) = req else {
                    e.inner.draining.store(false, Ordering::Release);
                    // 放下标志之后又来了活：再抢一次。
                    let more = {
                        let st = e.lock();
                        st.active.is_none() && st.session.is_none() && !st.legacy.is_empty()
                    };
                    if more && !e.inner.draining.swap(true, Ordering::AcqRel) {
                        continue;
                    }
                    return;
                };
                if !runner(req.action.clone(), req.params.clone()).await {
                    // 执行者队列满：放回队头（这期间同一项来了更新的就不放回）。
                    {
                        let mut st = e.lock();
                        if !st.legacy.iter().any(|r| r.item == req.item) {
                            st.legacy.push_front(req);
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        });
    }
}

/// 会话怎么样了（`netselect.session.*` 的回复、流水账）。
#[derive(Debug, PartialEq)]
pub enum SessionError {
    /// 别的事务或会话占着：它是什么。
    Busy(Value),
    /// 会话号不对，或会话已经结束。
    Gone,
}

impl<D: Device> Engine<D> {
    fn session_line(&self, s: &Session, result: &str, reason: Option<&str>) {
        let mut line = json!({
            "source": s.who.source,
            "item": "netselect.session",
            "op_id": s.id,
            "result": result,
            "reason": reason,
            "age_ms": self.now().saturating_sub(s.opened_ms),
        });
        s.who.tag(&mut line);
        self.inner.record.append(line);
    }

    /// 到点或租约过期的会话收回（记流水账、放出旧请求队列）。
    fn reap_session(&self, st: &mut St) {
        let now = self.now();
        let why = match &st.session {
            Some(s) if now.saturating_sub(s.opened_ms) >= SESSION_MAX_MS => "expired",
            Some(s) if now.saturating_sub(s.renewed_ms) >= SESSION_LEASE_MS => "agent_gone",
            _ => return,
        };
        let s = st.session.take().expect("checked");
        eprintln!("ops: session {} ended: {why}", s.id);
        self.session_line(&s, "ended", Some(why));
    }

    /// 开一个搜网会话。有事务或会话进行中就回它是什么。
    pub fn session_open(&self, who: impl Into<Who>) -> Result<Value, SessionError> {
        let who = who.into();
        let now = self.now();
        let s = {
            let mut st = self.lock();
            self.reap_session(&mut st);
            if let Some(s) = &st.session {
                return Err(SessionError::Busy(doing_session(s, now)));
            }
            if let Some(t) = &st.active {
                return Err(SessionError::Busy(doing(t, now)));
            }
            let s = Session {
                id: new_op_id(),
                who,
                opened_ms: now,
                renewed_ms: now,
            };
            st.session = Some(s.clone());
            s
        };
        self.session_line(&s, "opened", None);
        // 到点、agent 不续了也要收回，不靠下一个请求来碰
        let e = self.clone();
        let id = s.id.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let ended = {
                    let mut st = e.lock();
                    e.reap_session(&mut st);
                    st.session.as_ref().is_none_or(|s| s.id != id)
                };
                if ended {
                    e.kick_legacy();
                    return;
                }
            }
        });
        Ok(json!({"session": s.id, "max_ms": SESSION_MAX_MS, "lease_ms": SESSION_LEASE_MS}))
    }

    /// agent 还在：续租约。
    pub fn session_renew(&self, id: &str) -> Result<Value, SessionError> {
        let now = self.now();
        let mut st = self.lock();
        self.reap_session(&mut st);
        match st.session.as_mut() {
            Some(s) if s.id == id => {
                s.renewed_ms = now;
                Ok(
                    json!({"session": id, "left_ms": SESSION_MAX_MS.saturating_sub(now.saturating_sub(s.opened_ms))}),
                )
            }
            _ => Err(SessionError::Gone),
        }
    }

    /// 流程做完了：放锁（`result` 记进流水账）。
    pub fn session_close(&self, id: &str, result: Option<&str>) -> Result<(), SessionError> {
        let s = {
            let mut st = self.lock();
            self.reap_session(&mut st);
            match &st.session {
                Some(s) if s.id == id => st.session.take().expect("checked"),
                _ => return Err(SessionError::Gone),
            }
        };
        self.session_line(&s, "closed", result);
        self.kick_legacy();
        Ok(())
    }

    /// 一个写能不能现在做（会话规则）：步骤要带当前会话号；回自动、重拨带了就算会话里的、
    /// 没会话时也能做；影响上网的其他写在会话期间收 409。带当前会话号的请求顺便续租约。
    pub fn session_gate(&self, action: &str, session: Option<&str>) -> Result<(), SessionError> {
        let now = self.now();
        let mut st = self.lock();
        self.reap_session(&mut st);
        let current = st.session.as_mut();
        let step = SESSION_STEPS.contains(&action);
        let optional = SESSION_OPTIONAL.contains(&action);
        match (current, session) {
            (Some(s), Some(id)) if s.id == id && (step || optional) => {
                s.renewed_ms = now;
                Ok(())
            }
            (Some(s), _) if step || optional || SESSION_BLOCKS.contains(&action) => {
                Err(SessionError::Busy(doing_session(s, now)))
            }
            (None, _) if step => Err(SessionError::Gone),
            // 会话已经结束（到点、收回）：回自动、重拨照做，算 guard 自己的一步（D15）
            _ => Ok(()),
        }
    }
}


/// P-9：这个事务的退回记录存不进 /data（盘满、只读）：日志一行，收件箱一条（不发短信）。
fn note_unsaved(item: &str, op_id: &str) {
    eprintln!("ops: {op_id} ({item}) goes ahead without its rollback record: none after a restart");
    let text = format!("{item}: the change went ahead; its rollback record could not be saved ({op_id})");
    #[cfg(test)]
    UNSAVED.with(|u| u.borrow_mut().push(text));
    #[cfg(not(test))]
    super::agent::alert("ops-unsaved", &text);
}

#[cfg(test)]
thread_local! {
    /// What [`note_unsaved`] would have put in the inbox (tests).
    pub(crate) static UNSAVED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}
#[cfg(test)]
mod tests;
