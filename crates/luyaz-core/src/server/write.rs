//! 写操作的处理（Phase 2a，D12）：`POST /control` 解析完请求体之后的全部——启动等待、E4 事务动作、
//! 旧请求排队、交给执行者、跨进程写锁、写操作日志、成功后让相关块立即重读。
//! HTTP 那层（解析、校验请求体、旧接口计数）在 `server.rs` 的 `control`；动作本身在 `crate::control`、`crate::ops`。
use super::{App, CONTROL_START_WAIT, Stage};
use crate::executor;
use crate::ops::{Source, txn::Who};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

/// `/control` 的一个请求（已确认是 JSON 对象、有 action、params 是对象）。
pub(super) async fn handle(
    app: App,
    action: String,
    body: Value,
    peer: Option<std::net::SocketAddr>,
) -> Response {
    // Phase 4 影子：做成了的充电写——agent 的（auto）记给 charge_policy 比对，手动的（web/screen）
    // 记成 override（agent 也是写成功了才设）。
    let watch = (action == "power.direct_supply.set").then(|| body.clone());
    let response = handle_inner(app, action.clone(), body, peer).await;
    if let Some(body) = watch
        && response.status().is_success()
    {
        crate::plugin::charge::observe_control(&action, &body);
    }
    response
}

async fn handle_inner(
    app: App,
    action: String,
    body: Value,
    peer: Option<std::net::SocketAddr>,
) -> Response {
    // 插件卡片的回答（luyaz-phone 配对的「人在设备旁」）：不碰设备、不排队，只认触屏
    if action == "display.answer" {
        return display_answer(&action, &body, peer);
    }
    // P1-3：启动中（第一轮、事务恢复还没做完）先等，最多 20 秒；还没好就照队列满回 503 `busy`。
    // R18-P0-04：带了 expect_device_id 就先核对是不是这台设备，不对什么都不做
    if let Some(r) = device_gate(&action, &body, || {
        let id = std::fs::read_to_string(DEVICE_ID_FILE).ok();
        if id.is_none() {
            eprintln!("[control] {DEVICE_ID_FILE} unreadable: refusing a write that names a device");
        }
        id
    }) {
        return r;
    }
    if !app.wait_stage(Stage::Ready, CONTROL_START_WAIT).await {
        return control_busy(&action);
    }
    if let Some(r) = esim_gate(&action, &body, crate::ops::engine::esim_switching) {
        return r;
    }
    if let Err(e) = check_approved_by(&body) {
        return invalid_parameter(&action, &e);
    }
    // 第二期（D7、O1）：有效批准者是 mcp 的写先过 Agent 的关（白名单、敏感、按层限速），不论走不走事务
    let pass = match agent_gate(&action, &body).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    let response = gated(app, action.clone(), body, peer, pass.as_ref()).await;
    if let Some(p) = &pass
        && p.fresh
    {
        let g = crate::ops::agent::gate();
        // 没动设备（参数错、忙、被拒绝、执行者满）：位置还回去；动了就算这一次
        if response.status().is_client_error()
            || response.status() == StatusCode::SERVICE_UNAVAILABLE
        {
            g.release(&p.ticket);
        } else if p.single {
            g.done(&p.ticket);
        }
        // 不经事务的写（apn.add/delete/set_pdp_type、改不在用的 APN；D11）没有事务结束那一行：这里记
        if crate::ops::spec::find(&action).is_none()
            || p.plain.load(std::sync::atomic::Ordering::Relaxed)
        {
            crate::ops::agent::event(&format!(
                "agent {action}: HTTP {} (no trial, no rollback)",
                response.status().as_u16()
            ));
        }
    }
    response
}

/// 这台设备的 ID（R18-P0-04，docs/designs/remote-path-guard.md）：luyaz-web 第一次启动时生成的随机值，
/// u60d 只读不建。
const DEVICE_ID_FILE: &str = "/data/luyaz/web-device-id";

/// 错设备保护：请求带了 `expect_device_id` 而和本机的不同（或本机读不到 ID）→ 409 `wrong_device`，
/// 在任何写之前；不带 = 照旧。不是字符串 → 400。`mine` 只在带了的时候才读。
fn device_gate(
    action: &str,
    body: &Value,
    mine: impl FnOnce() -> Option<String>,
) -> Option<Response> {
    let want = match body.get("expect_device_id") {
        None | Some(Value::Null) => return None,
        Some(Value::String(s)) => s.trim(),
        Some(_) => {
            return Some(invalid_parameter(
                action,
                "expect_device_id must be a string",
            ));
        }
    };
    let same = mine().is_some_and(|m| {
        let m = m.trim();
        !m.is_empty() && m.eq_ignore_ascii_case(want)
    });
    (!same).then(|| {
        op_error(
            action,
            StatusCode::CONFLICT,
            "wrong_device",
            "this request was meant for another device",
            None,
        )
    })
}

/// eSIM 切换中（模组栈在重启）：影响上网的写马上回 409 `busy`，什么都不写。`switching` 只在动作要挡时才读。
fn esim_gate(action: &str, body: &Value, switching: impl FnOnce() -> bool) -> Option<Response> {
    let empty = json!({});
    let params = body.get("params").unwrap_or(&empty);
    let session = body.get("session").is_some_and(|s| !s.is_null());
    (crate::ops::spec::blocked_by_esim_switch(action, params, session) && switching()).then(|| {
        op_error(
            action,
            StatusCode::CONFLICT,
            "busy",
            "an eSIM switch is in progress; try again when it ends",
            Some(("doing", json!({
                "action": "esim.switch",
                "phase": "running",
                "say_zh": "正在切换 eSIM，稍等",
                "say_en": "Busy: switching eSIM",
            }))),
        )
    })
}

/// Agent 的一次放行（[`agent_gate`]）。
struct AgentPass {
    ticket: crate::ops::agent::Ticket,
    /// CHILL 切之前就确定不通（D10）：照做、不带退回。
    rollback: Option<bool>,
    /// 这次请求新占的位置（不是带着票来的后续一步）。
    fresh: bool,
    /// 一步就完（不是 `apn_use` 那样的几步）：做完票就作废。
    single: bool,
    /// 描述表里的动作这次不算事务（改的不是正在用的 APN）：照原来的 /control 做了。
    plain: std::sync::atomic::AtomicBool,
}

/// 有效批准者是 mcp 时：只读动作放过；白名单外拒绝（含 `op.keep`/`op.revert`）；APN 层看敏感（读漫游和卡号）；
/// 带着有效的票（`agent_ticket`）是同一次操作的后续一步，不再计数；否则按层占位。
// the Err is the ready-made HTTP reply; boxing it is not worth changing the signature.
#[allow(clippy::result_large_err)]
async fn agent_gate(action: &str, body: &Value) -> Result<Option<AgentPass>, Response> {
    use crate::ops::agent::{self, Layer, Refusal};
    let Some(who) = who_of(body) else {
        return Ok(None);
    };
    if who.approved_by != Source::Mcp || agent::read_only(action) {
        return Ok(None);
    }
    let now = agent::now_unix();
    let refuse = |r: Refusal| {
        let (status, code, message, extra) = r.reply(now);
        let mut v = json!({"ok": false, "action": action,
            "error": {"code": code, "message": message}});
        if let (Some(e), Some(m)) = (v["error"].as_object_mut(), extra.as_object()) {
            e.extend(m.clone());
        }
        eprintln!("ops: agent {action} refused: {code}");
        Err((StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN), Json(v)).into_response())
    };
    let Some(layer) = agent::layer_of(action) else {
        return refuse(Refusal::NotAllowed);
    };
    // D-g：会断连接的只按主人的指令做（后续一步也要带着标记）
    if layer == Layer::Link && !agent::by_instruction(body) {
        return refuse(Refusal::NeedsInstruction);
    }
    // regress 接受新水位（CEO G2）：只按主人的指令，不看敏感、不占 30 分钟限速
    if layer == Layer::Regress {
        return if agent::by_instruction(body) {
            Ok(None)
        } else {
            refuse(Refusal::NeedsInstruction)
        };
    }
    let g = agent::gate();
    if let Some(id) = body.get("agent_ticket").and_then(Value::as_str) {
        return match g.redeem(id, layer, now) {
            Some(ticket) => Ok(Some(AgentPass {
                ticket,
                rollback: None,
                fresh: false,
                single: false,
                plain: Default::default(),
            })),
            None => refuse(Refusal::NotAllowed),
        };
    }
    let mut rollback = None;
    let iccid = if layer == Layer::Apn {
        match crate::ops::agent::apn_sensitivity().await {
            Ok(iccid) => Some(iccid),
            Err(why) => return refuse(Refusal::Sensitive(why)),
        }
    } else if layer == Layer::Link {
        if let Err(why) = agent::link_sensitivity().await {
            return refuse(Refusal::SensitiveLink(why));
        }
        // 确认要看到 Tailscale 在线；改之前就不在线，试用必然到点退回、白白断一次
        if !agent::tailnet_up().await {
            return refuse(Refusal::Busy(
                "Tailscale is not online now, so the device could not prove the change keeps it".into(),
            ));
        }
        None
    } else {
        // O10：别的 CHILL 工作在跑（含核心重启前起的 chill.sh）就不动；D10：切之前先真路径测一次
        if crate::ops::chill::busy() {
            return refuse(Refusal::Busy("another CHILL job is running".into()));
        }
        if crate::ops::chill::idle_paused() {
            // 暂停时改了 mihomo 会重启一下又停，试用必然测不通、到点退回
            return refuse(Refusal::Off(
                "CHILL is paused while nobody uses the device (screen off, no clients); it resumes on use".into(),
            ));
        }
        match crate::ops::chill::probe().await {
            crate::ops::chill::Probe::Up => {}
            crate::ops::chill::Probe::Down => {
                eprintln!("ops: agent {action}: CHILL does not get through now; no rollback");
                rollback = Some(false);
            }
            crate::ops::chill::Probe::Unknown if !crate::ops::chill::up().await => {
                return refuse(Refusal::Off(
                    "CHILL is not running (mihomo does not answer); the owner turns it on".into(),
                ));
            }
            crate::ops::chill::Probe::Unknown => {
                return refuse(Refusal::Busy(
                    "cannot tell whether CHILL gets through now (mihomo or 127.0.0.1:7894 not answering)".into(),
                ));
            }
        }
        None
    };
    match g.reserve(layer, iccid, now) {
        Ok(ticket) => Ok(Some(AgentPass {
            ticket,
            rollback,
            fresh: true,
            single: true,
            plain: Default::default(),
        })),
        Err(r) => refuse(r),
    }
}

async fn gated(
    app: App,
    action: String,
    body: Value,
    peer: Option<std::net::SocketAddr>,
    pass: Option<&AgentPass>,
) -> Response {
    if let Some(response) = ops_route(&app, &action, &body, pass).await {
        return response;
    }
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    let safety = crate::ops::spec::is_safety(&action, &params);
    let has_source = body.get("source").is_some();
    // 没有 source 的旧请求：锁被占时（描述表里的动作）回成功、排队；同一项当覆盖；关数据马上插队（D14）。
    let legacy_item = (!has_source)
        .then(|| crate::ops::spec::find(&action))
        .flatten()
        .filter(|s| s.target(&params).is_ok())
        .map(|s| s.item);
    if has_source {
        if safety {
            app.inner.ops.preempt();
        }
    } else if app.inner.ops.legacy_gate(legacy_item, safety) == crate::ops::LegacyGate::Queue {
        let item = legacy_item.expect("only described actions queue");
        app.inner.ops.enqueue_legacy(item, &action, params);
        return legacy_queued(&action);
    }
    if matches!(action.as_str(), "device.reboot" | "device.poweroff") {
        app.inner.ops.clear_legacy(&action);
    }
    match run_control_from(app.clone(), action.clone(), body.clone(), peer).await {
        Ok(response) => response,
        // 执行者队列满（V2-25）。关数据（新旧客户端一样，D14）作为内部任务马上做；
        // 旧请求不回 503：描述表里的动作回成功、排队。
        Err(executor::Busy) if safety => {
            locked_job(app, action, body, None, true)
                .await
                .expect("internal tasks are unbounded")
                .expect("no Wi-Fi lock asked for")
        }
        Err(executor::Busy) => match legacy_item {
            Some(item) => {
                app.inner.ops.enqueue_legacy(item, &action, params);
                legacy_queued(&action)
            }
            None => control_busy(&action),
        },
    }
}

/// T22（D23）：顶层 `approved_by`（可选）。要有 `source`；和来源不同时只能是 screen 或 web。
/// 来源本身认不出来时不在这里报，交给原来的处理（各自的错误照旧）。
fn check_approved_by(body: &Value) -> Result<(), String> {
    let Some(by) = body.get("approved_by") else {
        return Ok(());
    };
    let Some(by) = by.as_str().and_then(Source::parse) else {
        return Err("approved_by must be a known source".into());
    };
    let Some(source) = body.get("source") else {
        return Err("approved_by needs a top-level source".into());
    };
    match source.as_str().and_then(Source::parse) {
        Some(source) => Who::new(source, Some(by)).map(|_| ()),
        None => Ok(()),
    }
}

/// 请求的身份（来源 + 批准者）；没有或认不出 `source` 为 None。`approved_by` 已由 [`check_approved_by`] 校验过。
fn who_of(body: &Value) -> Option<Who> {
    let source = body
        .get("source")
        .and_then(Value::as_str)
        .and_then(Source::parse)?;
    let by = body
        .get("approved_by")
        .and_then(Value::as_str)
        .and_then(Source::parse);
    Some(Who::new(source, by).unwrap_or_else(|_| source.into()))
}

/// 排进旧请求队列的旧请求：回和今天一样形状的成功（原厂设置调用回 `{"result":"success"}`）。
fn legacy_queued(action: &str) -> Response {
    control_ok(action, json!({"result":"success"}))
}

/// 整个处理过程作为一个控制任务交给执行者（V2-24）：排队中的满 8 个立即 `Busy`（V2-25），
/// 否则挂到做完才回复（和原来一样；请求方断开了任务也做完）。
pub(super) async fn run_control(
    app: App,
    action: String,
    body: Value,
) -> Result<Response, executor::Busy> {
    run_control_from(app, action, body, None).await
}

/// `run_control`，带上调用方的地址（D3：看调用方自己是不是拿着 Wi-Fi 锁）。
/// 写 `wireless` 的动作（`wifi_lock::ACTIONS`）先写锁、后 Wi-Fi 锁，等锁在执行者外（`ops/wifi_lock.rs`）。
pub(super) async fn run_control_from(
    app: App,
    action: String,
    body: Value,
    peer: Option<std::net::SocketAddr>,
) -> Result<Response, executor::Busy> {
    let cfg = crate::ops::wifi_lock::Cfg::from_env();
    let path = match &cfg.path {
        Some(p) if crate::ops::wifi_lock::covers_action(&action) => p.clone(),
        _ => {
            // 等写锁在执行者外（D7）；请求方断开了也要做完或回绝，和 Wi-Fi 那条一样另起任务
            return tokio::spawn(locked_job(app, action, body, None, false))
                .await
                .expect("control task panicked")
                .map(|r| r.expect("no Wi-Fi lock asked for"));
        }
    };
    // 等锁可能很久（guard、agent 拿着时几十秒），触屏 5 秒就关连接。和执行者里的任务一样，
    // 请求方断开了也要做完（否则这次写悄悄没了、也不记账）：另起一个任务，这里只等它。
    tokio::spawn(wifi_control(app, action, body, peer, cfg, path))
        .await
        .expect("Wi-Fi control task panicked")
}

/// [`run_control_from`] 里写 `wireless` 的那条路（D3）。
async fn wifi_control(
    app: App,
    action: String,
    body: Value,
    peer: Option<std::net::SocketAddr>,
    cfg: crate::ops::wifi_lock::Cfg,
    path: String,
) -> Result<Response, executor::Busy> {
    let who = who_of(&body).unwrap_or_else(|| Source::Legacy.into());
    let record = |t: &crate::ops::wifi_lock::Timeout| {
        eprintln!(
            "ops: {action}: Wi-Fi lock {path} still held after {} ms (pid {:?}), attempt {}{}",
            t.waited_ms,
            t.holder,
            t.attempt,
            if t.last { ", giving up" } else { ", retrying" }
        );
        let mut line = json!({
            "action": action,
            "source": who.source,
            "result": "lock_wait",
            "reason": "wifi_lock",
            "waited_ms": t.waited_ms,
            "holder": t.holder,
            "attempt": t.attempt,
        });
        who.tag(&mut line);
        app.inner.ops.record().append(line);
    };
    let done = crate::ops::wifi_lock::run(
        &cfg,
        &path,
        caller_of(peer),
        |mode| {
            let (app, action, body, path) =
                (app.clone(), action.clone(), body.clone(), path.clone());
            async move {
                match locked_job(app, action, body, Some((path, mode)), false).await {
                    Err(busy) => Some(Err(busy)),
                    Ok(None) => None,
                    Ok(Some(r)) => Some(Ok(r)),
                }
            }
        },
        record,
    )
    .await;
    let class = match done {
        Ok(r) => return r,
        Err(crate::ops::wifi_lock::Gave::TimedOut) => "contended",
        Err(crate::ops::wifi_lock::Gave::Open(_)) => "open_failed",
    };
    Ok(lock_refused(&app, &action, &body, "wifi_lock", class))
}

/// 写锁或 Wi-Fi 锁没拿到（D7/D8）：记一行流水账、回 503，什么都没写。
/// `class`：`contended`（被占，回 `busy`，可以稍后再试）或 `open_failed`（锁文件打不开，回 `lock_error`）。
fn lock_refused(app: &App, action: &str, body: &Value, reason: &str, class: &str) -> Response {
    let who = who_of(body).unwrap_or_else(|| Source::Legacy.into());
    let mut line = json!({
        "action": action,
        "source": who.source,
        "result": "failed",
        "reason": reason,
        "lock": class,
        "status": 503,
    });
    who.tag(&mut line);
    app.inner.ops.record().append(line);
    let (code, message) = match (reason, class) {
        ("wifi_lock", "contended") => (
            "busy",
            "Wi-Fi is being changed by another writer; try again",
        ),
        (_, "contended") => (
            "busy",
            "another writer is changing the device; nothing written, try again",
        ),
        ("wifi_lock", _) => (
            "lock_error",
            "the Wi-Fi lock cannot be opened; nothing written",
        ),
        _ => (
            "lock_error",
            "the write lock cannot be opened; nothing written",
        ),
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"ok":false,"action":action,"error":{"code":code,"message":message}})),
    )
        .into_response()
}

/// 会改设备的动作（拿写锁的那些）。
fn writes(action: &str) -> bool {
    (crate::control::ACTIONS.contains(&action) || crate::control::E4_ACTIONS.contains(&action))
        && !read_only(action)
}

/// 一次控制尝试（D29/D7）：会改设备的先拿跨进程写锁，等锁在执行者外（`write_lock::run`），拿到后在
/// 同一个执行者任务里做 [`control_job`]；拿不到回 503、什么都没做。`internal` = 内部任务（不计控制队列上限）。
/// `Ok(None)` = Wi-Fi 锁被别人拿着（见 [`control_job`]）。
async fn locked_job(
    app: App,
    action: String,
    body: Value,
    wifi: Option<(String, crate::ops::wifi_lock::Mode)>,
    internal: bool,
) -> Result<Option<Response>, executor::Busy> {
    let exec = app.inner.exec.clone();
    let job = control_job(app.clone(), action.clone(), body.clone(), wifi);
    if !writes(&action) {
        return if internal {
            Ok(exec.task(job).await)
        } else {
            exec.control(job).await
        };
    }
    let r = if internal {
        crate::ops::write_lock::run(&exec, job).await
    } else {
        crate::ops::write_lock::run_control(&exec, job).await?
    };
    Ok(match r {
        Ok(r) => r,
        Err(e) => Some(lock_refused(&app, &action, &body, "write_lock", e.class())),
    })
}

/// 调用方是谁（只在 Wi-Fi 锁被占时查）：本机连接按端口在 /proc 里找进程（`peer_pid::find_pid`）。
async fn caller_of(peer: Option<std::net::SocketAddr>) -> crate::ops::wifi_lock::Caller {
    use crate::ops::wifi_lock::Caller;
    let Some(peer) = peer else {
        return Caller::Internal;
    };
    let ip = match peer.ip() {
        std::net::IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or(std::net::IpAddr::V6(v6), std::net::IpAddr::V4),
        ip => ip,
    };
    if !ip.is_loopback() {
        return Caller::Remote;
    }
    let port = peer.port();
    match crate::state::blocking(move || crate::peer_pid::find_pid(port)).await {
        Some(pid) => Caller::Pid(pid),
        None => Caller::Unknown,
    }
}

/// 一个控制任务（写的已经拿着写锁，见 [`locked_job`]）。`wifi` = 写 `wireless` 的动作要的 Wi-Fi 锁
/// （路径、怎么拿）：拿着写锁之后再拿；别人拿着（`Mode::Own`）就两把都放、返回 None（什么都没做，
/// 调用方在执行者外等一会再来）；锁文件打不开回 503（D8）。
async fn control_job(
    app: App,
    action: String,
    body: Value,
    wifi: Option<(String, crate::ops::wifi_lock::Mode)>,
) -> Option<Response> {
    let marker = app.inner.exec.clone();
    let writes = writes(&action);
    if writes && let Some(response) = other_write_gate(&app, &action, &body) {
        return Some(response);
    }
    // D3：第二把（Wi-Fi 锁）在写锁之后拿（写锁在 locked_job 里），先于写锁放。
    let _wifi = match &wifi {
        Some((path, mode)) => match crate::ops::wifi_lock::second(path, *mode) {
            Ok(l) => l,
            Err(crate::ops::wifi_lock::Second::Held) => return None,
            Err(crate::ops::wifi_lock::Second::Open(_)) => {
                return Some(lock_refused(
                    &app,
                    &action,
                    &body,
                    "wifi_lock",
                    "open_failed",
                ));
            }
        },
        None => None,
    };
    let journal = writes.then(|| JournalWrite::new(&action, &body)).flatten();
    let ends = ends_device(&action, &body);
    // 重启、关机、恢复出厂：先把这一行写进闪存再做（之后没机会了）。
    if let Some(j) = &journal
        && ends
    {
        j.line(&app, "requested", None);
        app.inner.ops.record().flush().await;
    }
    // 账本：下次开机记成「有人要的」（B31 上手动重启和基带崩溃同一个原因码 1134）
    if ends {
        let why = body["source"].as_str().unwrap_or("control");
        if let Err(e) = crate::longterm::boot::plan(why) {
            eprintln!("[control] planned-reboot marker: {e}");
        }
    }
    // A remembered screen choice is automation, even though its transport says screen.
    // Missing/legacy sources and internal callers cannot authorize an unknown USB write.
    let usb_human = usb_human(&body);
    let keeps_state = leaves_state(&action, &body);
    let response = executor::usb_human_scope(usb_human, control_task(app.clone(), &action, body)).await;
    if let Some(j) = &journal
        && !ends
    {
        let ok = response.status().is_success();
        let result = match () {
            _ if !ok => "failed",
            _ if response.extensions().get::<ResultUnknown>().is_some() => "unknown",
            _ => "ok",
        };
        j.line(&app, result, (!ok).then_some(response.status().as_u16()));
        if ok {
            j.owner(&app);
        }
    }
    // V2-27：成功后相关块下一轮立即读（没有映射就全部块），不另起一轮采集。
    if response.status().is_success() && !keeps_state {
        crate::state::invalidate_cache();
        marker.mark_immediate(blocks_for_action(&action));
    }
    Some(response)
}

/// On a `/control` reply: the device took the write but could not tell whether it happened
/// (`sms.send_raw`'s `status: "unknown"`, 1207-S1); the ledger says 「结果未知」, not 「已改」.
#[derive(Clone, Copy)]
struct ResultUnknown;

fn usb_human(body: &Value) -> bool {
    who_of(body).is_some_and(|who| who.approved_by.can_confirm())
        && body["params"]["remembered"] != true
}

/// D40：事务在确认或退回中时，影响上网的写（安全类写除外，照旧插队）按来源处理：用户的（screen、web、
/// 没有 source 的旧请求）照做并取消这次自动退回（other_change）；自动来源的回 409 `op_busy`，不做、不记账。
/// 在执行者里、真要做之前判断（执行者队列满回 503 的请求不会取消事务）。
fn other_write_gate(app: &App, action: &str, body: &Value) -> Option<Response> {
    let empty = json!({});
    let params = body.get("params").unwrap_or(&empty);
    if crate::ops::spec::is_safety(action, params)
        || !crate::ops::spec::affects_network(action, params)
    {
        return None;
    }
    // 用户与否按批准者判断（T22）
    let who = who_of(body).unwrap_or_else(|| Source::Legacy.into());
    let op = app.inner.ops.other_write(who).err()?;
    Some(op_busy(action, op))
}

/// D40 的 409：`{"ok":false,"action":…,"error":{"code":"op_busy","message":…,"op":{op_id,item,phase}}}`。
fn op_busy(action: &str, op: Value) -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({"ok":false,"action":action,"error":{
            "code":"op_busy",
            "message":"a change is being confirmed; try again after it ends",
            "op":op,
        }})),
    )
        .into_response()
}

/// 不走事务的写记一行流水账（T5）：旧请求直接执行的、带来源但不在描述表里的。
/// `sms.mark_read` 太频繁，不记；短信动作只记动作名（`record::redact`）。
struct JournalWrite {
    action: String,
    who: Who,
    params: Value,
    /// 描述表里的动作：改的项和目标值（成功后记 owners）。
    item: Option<(&'static str, Value)>,
}

impl JournalWrite {
    fn new(action: &str, body: &Value) -> Option<Self> {
        if action == "sms.mark_read" {
            return None;
        }
        let empty = json!({});
        let params = body.get("params").unwrap_or(&empty);
        let who = who_of(body).unwrap_or_else(|| Source::Legacy.into());
        // 带 source 的描述表动作走到这里只会是「不算事务」的（改不在用的 APN 等）：不占这一项，
        // 免得挡住上一次真改动的撤销；旧请求照旧占（它们按原来的处理写进去）。
        let item = (body.get("source").is_none())
            .then(|| crate::ops::spec::find(action))
            .flatten()
            .and_then(|s| s.target(params).ok().map(|v| (s.item, v)))
            .filter(|(_, v)| v.get("modify").is_none());
        Some(Self {
            action: action.to_owned(),
            who,
            params: crate::ops::record::redact(action, params),
            item,
        })
    }

    fn line(&self, app: &App, result: &str, status: Option<u16>) {
        let mut line = json!({
            "action": self.action,
            "item": self.item.as_ref().map(|i| i.0),
            "source": self.who.source,
            "params": self.params,
            "result": result,
            "status": status,
        });
        self.who.tag(&mut line);
        // 占项的（可撤销）一条一条记；其余一模一样的重复写只计数（record「重复写合并」）。
        if self.item.is_some() {
            app.inner.ops.record().append(line);
        } else {
            app.inner.ops.record().append_repeat(line);
        }
    }

    fn owner(&self, app: &App) {
        if let Some((item, value)) = &self.item {
            app.inner
                .ops
                .record()
                .set_owner(item, self.who, false, value, None);
        }
    }
}

/// `journal.append`（只记账，T5）：eSIM、CHILL 这类不经 `/control` 的改动由 agent 补记。
/// 要顶层 `source`；`params.result` 必填，`skipped` 按 D27 合并。不受事务锁、不进执行者。
fn journal_append(app: &App, action: &str, body: &Value, params: &Value) -> Response {
    let Some(who) = who_of(body) else {
        return invalid_parameter(action, "journal.append needs a known top-level source");
    };
    let Some(result) = params
        .get("result")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return invalid_parameter(action, "missing parameter: result");
    };
    let Some(what) = params
        .get("item")
        .or_else(|| params.get("action"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return invalid_parameter(action, "missing parameter: item or action");
    };
    let record = app.inner.ops.record();
    if result == "skipped" {
        let reason = params.get("reason").and_then(Value::as_str).unwrap_or("");
        record.skip(who.source.as_str(), what, reason);
    } else {
        let mut line = crate::ops::record::redact(what, params);
        line["source"] = json!(who.source);
        who.tag(&mut line);
        line["journal_append"] = json!(true);
        record.append(line);
    }
    control_ok(action, json!({"recorded":true}))
}

/// E4：`op.status` / `op.revert` / `op.keep`，以及带 source 的、描述表里的写（走事务）。
/// 其他请求返回 None，照原来的处理。
async fn ops_route(
    app: &App,
    action: &str,
    body: &Value,
    pass: Option<&AgentPass>,
) -> Option<Response> {
    let ops = &app.inner.ops;
    let empty = json!({});
    let params = body.get("params").unwrap_or(&empty);
    let op_id = params.get("op_id").and_then(Value::as_str);
    match action {
        // 插件设置（R33）：过了 device_gate 和 agent_gate（MCP 不在白名单），但不进执行者、不拿写锁，
        // 插件卡住只让这几笔等（在途上限见 plug::IN_FLIGHT_MAX）
        "plugin.settings.get" | "plugin.settings.set" => {
            return Some(plugin_settings(action, body, params).await);
        }
        "op.status" => return Some(control_ok(action, ops.status(op_id))),
        "journal.append" => return Some(journal_append(app, action, body, params)),
        "journal.list" => {
            let limit = params
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 500) as usize;
            // 先等前面接受的行落盘，刚记的也读得到。
            ops.record().flush().await;
            // E4 T8c（V2-41）：每行加上界面直接显示的字段
            let mut entries = ops.record().list(limit);
            crate::ops::journal_view::decorate(&mut entries);
            return Some(control_ok(
                action,
                json!({"entries": entries, "owners": ops.record().owners()}),
            ));
        }
        "op.ack" => {
            let Some(op_id) = op_id else {
                return Some(invalid_parameter(action, "missing parameter: op_id"));
            };
            // 「知道了」是用户点的：只认触屏和网页（V2-37）；按批准者看（T22）。
            let who = who_of(body).filter(|w| w.approved_by.can_confirm());
            let Some(who) = who else {
                return Some(invalid_parameter(
                    action,
                    "op.ack needs source screen or web",
                ));
            };
            return Some(match ops.ack(op_id, who) {
                Ok(v) => control_ok(action, v),
                Err(e) => op_error(action, StatusCode::CONFLICT, "invalid_state", &e, None),
            });
        }
        // D40：agent 里不经核心的用户写（eSIM 切换、AT 终端）之前发，取消进行中的自动退回。
        // DD18：「自动退回已打开」的提示点「知道了」。都只认触屏和网页。
        "op.interrupt" | "op.notice_ack" => {
            let what = params
                .get("what")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            if action == "op.interrupt" && what.is_none() {
                return Some(invalid_parameter(action, "missing parameter: what"));
            }
            let who = who_of(body).filter(|w| w.approved_by.can_confirm());
            let Some(who) = who else {
                return Some(invalid_parameter(
                    action,
                    &format!("{action} needs source screen or web"),
                ));
            };
            return Some(control_ok(
                action,
                match what {
                    Some(what) if action == "op.interrupt" => ops.interrupt(who, what),
                    _ => ops.notice_ack(who),
                },
            ));
        }
        // 恢复上次验证过的连接（restore-verified-connection.md）：只认触屏和网页，逐项走普通事务。
        "verified.restore" => {
            let Some(who) = who_of(body).filter(|w| w.source.can_confirm() && w.approved_by.can_confirm()) else {
                return Some(invalid_parameter(action, "verified.restore needs source screen or web"));
            };
            return Some(match crate::verified::restore(who).await {
                Ok(v) => control_ok(action, v),
                Err(why) => (
                    StatusCode::CONFLICT,
                    Json(json!({"ok": false, "action": action, "error": why})),
                )
                    .into_response(),
            });
        }
        // 闭环（decision-execution-loop §4.10）：人批准当前的提议；只认触屏和网页，按批准者看。
        "loop.approve" => {
            let Some(sh) = crate::api::propose::shared() else {
                return Some(op_error(action, StatusCode::SERVICE_UNAVAILABLE, "unavailable", "no proposal source", None));
            };
            // its own task: a client that goes away (touch lets go after 5 s) can't stop it
            // between the saved reservation and the engine's answer
            let (a, who, p) = (app.clone(), who_of(body), params.clone());
            let r = match tokio::spawn(async move {
                crate::api::approve::run(&a.inner.ops, crate::api::approve::device_loop(), sh, a.hub(), who, &p).await
            })
            .await
            {
                Ok(r) => r,
                Err(_) => crate::api::approve::Reply::Exec(crate::api::execute::Exec::Refused("internal".into())),
            };
            let (status, v) = r.http();
            return Some(if status == 200 {
                control_ok(action, v)
            } else {
                (
                    StatusCode::from_u16(status).unwrap_or(StatusCode::CONFLICT),
                    Json(json!({"ok": false, "action": action, "error": v})),
                )
                    .into_response()
            });
        }
        // regress（设计 2026-10-24 §4）：主人接受相对门槛事故的水位；Agent 只按主人的指令（agent_gate）
        "regress.accept" => {
            let Some(kind) = params.get("kind").and_then(Value::as_str).map(str::to_owned) else {
                return Some(invalid_parameter(action, "missing parameter: kind"));
            };
            let source = match who_of(body) {
                Some(w) if w.approved_by == Source::Mcp => "mcp".to_string(),
                Some(w) => w.source.as_str().to_string(),
                None if body.get("source").and_then(Value::as_str) == Some("cli") => "cli".into(),
                None => "unknown".into(),
            };
            let r = tokio::task::spawn_blocking(move || {
                crate::longterm::regress::io::request(crate::longterm::regress::io::Command::Accept {
                    kind,
                    source,
                })
            })
            .await
            .unwrap_or_else(|_| Err("internal".into()));
            return Some(match r {
                Ok(said) => control_ok(action, json!({"said": said})),
                Err(why) => (
                    StatusCode::CONFLICT,
                    Json(json!({"ok": false, "action": action,
                        "error": {"code": "refused", "message": why}})),
                )
                    .into_response(),
            });
        }
        "op.revert" | "op.keep" | "op.receipt" => {
            let Some(op_id) = op_id else {
                return Some(invalid_parameter(action, "missing parameter: op_id"));
            };
            let r = match action {
                "op.revert" => ops.revert(op_id),
                "op.receipt" => ops.receipt(op_id),
                _ => ops.keep(op_id),
            };
            return Some(match r {
                Ok(v) => control_ok(action, v),
                Err(e) => op_error(action, StatusCode::CONFLICT, "invalid_state", &e, None),
            });
        }
        _ => {}
    }
    // 搜网会话和它的步骤只给带来源的新客户端（D17）
    let session_action =
        action.starts_with("netselect.") || crate::ops::engine::SESSION_OPTIONAL.contains(&action);
    // Wi-Fi 设置（第四批 4-0b）只走事务：没有来源的旧请求不排队（排队的旧请求做的是原来的 /control，这里没有）
    let wifi_settings =
        crate::ops::spec::find(action).is_some_and(|s| crate::ops::spec::is_wifi(s.item));
    if (session_action || wifi_settings) && body.get("source").is_none() {
        return Some(op_error(
            action,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "source required",
            None,
        ));
    }
    body.get("source")?;
    let Some(who) = who_of(body) else {
        return Some(op_error(
            action,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "unknown source",
            None,
        ));
    };
    let session_err = |e: crate::ops::engine::SessionError| match e {
        crate::ops::engine::SessionError::Busy(doing) => op_error(
            action,
            StatusCode::CONFLICT,
            "busy",
            "another change is in progress",
            Some(("doing", doing)),
        ),
        crate::ops::engine::SessionError::Gone => op_error(
            action,
            StatusCode::CONFLICT,
            "invalid_state",
            "no such session (ended or expired)",
            None,
        ),
    };
    let session_id = |v: &Value| v.get("session").and_then(Value::as_str).map(str::to_owned);
    match action {
        "netselect.session.open" => {
            return Some(match ops.session_open(who) {
                Ok(v) => control_ok(action, v),
                Err(e) => session_err(e),
            });
        }
        "netselect.session.renew" | "netselect.session.close" => {
            let Some(id) = session_id(params) else {
                return Some(invalid_parameter(action, "missing parameter: session"));
            };
            let r = if action.ends_with("renew") {
                ops.session_renew(&id)
            } else {
                let result = params.get("result").and_then(Value::as_str);
                ops.session_close(&id, result)
                    .map(|()| json!({"session": id}))
            };
            return Some(match r {
                Ok(v) => control_ok(action, v),
                Err(e) => session_err(e),
            });
        }
        _ => {}
    }
    // 关数据 / 关漫游（D14）在会话期间也照做：在国外这是最要紧的写
    if !crate::ops::spec::is_safety(action, params)
        && let Err(e) = ops.session_gate(action, session_id(body).as_deref())
    {
        return Some(session_err(e));
    }
    let spec = crate::ops::spec::find(action)?;
    let target = match spec.target(params) {
        Ok(v) => v,
        Err(e) => return Some(invalid_parameter(action, &e)),
    };
    let op_id = match body.get("op_id") {
        None => None,
        Some(Value::String(s)) if crate::ops::engine::valid_op_id(s) => Some(s.clone()),
        Some(_) => {
            return Some(op_error(
                action,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "op_id must be 1-64 letters, digits, '.', '_' or '-'",
                None,
            ));
        }
    };
    let undo = body.get("undo").and_then(Value::as_bool).unwrap_or(false);
    let request = crate::ops::Request {
        spec,
        target,
        params: params.clone(),
        source: who.source,
        approved_by: who.approved_by,
        op_id,
        undo,
        rollback: pass.and_then(|p| p.rollback),
        expect_iccid: pass.and_then(|p| p.ticket.iccid.clone()),
        receipt: body.get("receipt").and_then(Value::as_bool).unwrap_or(false),
    };
    let submitted = if crate::ops::spec::is_wifi(spec.item) {
        // Wi-Fi 设置：提交之前拿 Wi-Fi 锁（和 agent 一样最多等 5 秒），拿不到就是忙，事务还没开始。
        // 拿锁、提交、放掉没用上的锁在另一个任务里做完：请求方断开（触屏 5 秒就关）也不会把锁留在交接处。
        let task = tokio::spawn(wifi_submit(ops.clone(), request));
        match task.await.expect("Wi-Fi submit task panicked") {
            Err(e) => {
                eprintln!("ops: {action}: {e}");
                return Some(op_error(
                    action,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "busy",
                    "Wi-Fi is being changed by another writer; try again",
                    None,
                ));
            }
            // 没有要改的：不是事务，也不用写（原来的 /control 没有这个动作）
            Ok(crate::ops::Submit::Plain) => {
                return Some(control_ok(
                    action,
                    json!({"status": "ok", "note": "no changes"}),
                ));
            }
            Ok(s) => s,
        }
    } else {
        ops.submit(request).await
    };
    // 改的不是正在用的 APN：不是事务，照原来的 /control 做
    if matches!(submitted, crate::ops::Submit::Plain) {
        if action == "apn.use" {
            // 已经是这样（原来的 /control 没有这个动作）
            return Some(control_ok(
                action,
                json!({"status": "ok", "note": "no changes"}),
            ));
        }
        if let Some(p) = pass {
            p.plain.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        return None;
    }
    Some(match submitted {
        crate::ops::Submit::Plain => unreachable!("handled above"),
        crate::ops::Submit::Refused(e) => {
            op_error(action, StatusCode::CONFLICT, "refused", &e, None)
        }
        crate::ops::Submit::Existing(op) => (
            StatusCode::OK,
            Json(json!({"ok":true,"action":action,"op":op})),
        )
            .into_response(),
        crate::ops::Submit::Busy(doing) => op_error(
            action,
            StatusCode::CONFLICT,
            "busy",
            "another change is in progress",
            Some(("doing", doing)),
        ),
        crate::ops::Submit::NoCapture(e) => control_failed(action, e),
        crate::ops::Submit::Applied { result: Ok(v), op } => (
            StatusCode::OK,
            Json(json!({"ok":true,"action":action,"result":v,"op":op})),
        )
            .into_response(),
        crate::ops::Submit::Applied { result: Err(e), op } => op_error(
            action,
            StatusCode::BAD_GATEWAY,
            "device_call_failed",
            &e,
            Some(("op", op)),
        ),
    })
}

/// Wi-Fi 设置的提交：拿 Wi-Fi 锁、按交接号交给这次写（`ops::wifi_dev`），提交完放掉没用上的。
async fn wifi_submit(
    ops: crate::ops::Engine<crate::ops::UbusDevice>,
    mut req: crate::ops::Request,
) -> Result<crate::ops::Submit, String> {
    let token = ops.device().wifi.take_for_request().await?;
    req.params[crate::ops::wifi_dev::LOCK_TOKEN] = json!(token);
    let submitted = ops.submit(req).await;
    ops.device().wifi.release(token);
    Ok(submitted)
}

fn op_error(
    action: &str,
    status: StatusCode,
    code: &str,
    message: &str,
    extra: Option<(&str, Value)>,
) -> Response {
    let mut body = json!({"ok":false,"action":action,"error":{"code":code,"message":message}});
    if let Some((k, v)) = extra {
        body[k] = v;
    }
    (status, Json(body)).into_response()
}

/// 做完设备就没了（重启、关机、恢复出厂）：流水账先记 requested 并落盘。
fn ends_device(action: &str, body: &Value) -> bool {
    if matches!(action, "device.reboot" | "device.poweroff") {
        return true;
    }
    let p = &body["params"];
    action == "vendor.call"
        && matches!(
            (p["object"].as_str(), p["method"].as_str()),
            (Some("zwrt_mc.device.manager"), Some("device_reset"))
                | (Some("system"), Some("reboot"))
        )
}

/// 触屏卡片的回答（`display.answer {id, answer:"confirm"|"cancel"}`，plug::display）。按「一致」
/// 就是「人在设备旁」的证明，所以只认本机连线上 `source:"screen"` 的：网页、Agent/MCP、局域网的
/// 连线（就算带了令牌）都不行。
fn display_answer(action: &str, body: &Value, peer: Option<std::net::SocketAddr>) -> Response {
    let local = peer.is_some_and(|p| match p.ip() {
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(v6.is_loopback(), |v4| v4.is_loopback()),
        ip => ip.is_loopback(),
    });
    let screen = body.get("source").and_then(Value::as_str) == Some("screen")
        && body.get("approved_by").is_none();
    if !local || !screen {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok":false,"action":action,"error":{"code":"refused","message":"only the touch screen answers a card"}})),
        )
            .into_response();
    }
    let params = body.get("params").cloned().unwrap_or(json!({}));
    let id = params.get("id").and_then(Value::as_str).unwrap_or("");
    let answer = params.get("answer").and_then(Value::as_str).unwrap_or("");
    match crate::plug::display::answer(id, answer) {
        Ok(()) => control_ok(action, json!({})),
        Err(e) => (
            StatusCode::CONFLICT,
            Json(json!({"ok":false,"action":action,"error":{"code":"refused","message":e}})),
        )
            .into_response(),
    }
}

/// 只读、不改设备的动作：不清慢数据缓存、不标块（`sms.list_after` 翻页时每页一次，清缓存会让下一轮全部重读）。
/// `poller.*` 只写核心自己的白名单文件、改内存里的事件（poller.rs）。
/// `state.set_interval` 只改本进程执行者的采样间隔（`Executor::set_interval_ms`，一个原子数 + 唤醒），
/// 不碰设备；触屏每次亮灭屏都调，以前每次都清全部缓存、全量重读（audit-2026-10-06 附录 A）。
fn read_only(action: &str) -> bool {
    matches!(action, "sms.list_after" | "state.set_interval") || action.starts_with("poller.")
}

/// 不改任何块的读数：只读动作，和原厂休眠开关（情景引擎每 15 秒保一次「不休眠」，以前每次都清全部缓存）。
fn leaves_state(action: &str, body: &Value) -> bool {
    read_only(action)
        || (action == "vendor.call"
            && body.pointer("/params/object").and_then(Value::as_str)
                == Some("zwrt_zte_sleep_faw.wakelock"))
}

/// `/control` 动作 → 它会改变的块。没列出的动作算「没有映射」，成功后全部块立即读（R12）。
fn blocks_for_action(action: &str) -> Option<&'static [&'static str]> {
    match action {
        "power.direct_supply.set" => Some(&["charger"]),
        "usb.attach_mode" => Some(&["typec", "powerbank", "charger"]),
        "sms.list_after" => Some(&[]),
        _ => None,
    }
}

/// V2-25：控制队列满。
pub(crate) fn control_busy(action: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"ok":false,"action":action,"error":{"code":"busy","message":"control queue full"}})),
    )
        .into_response()
}

async fn control_task(app: App, action: &str, body: Value) -> Response {
    // Whatever this action changes, the cached slow-moving state may now be
    // stale (state.rs `invalidate_cache`); it is cleared again after a
    // successful action (the task runs on the executor, so no round can refill
    // the cache with pre-action values in between).
    if !leaves_state(action, &body) {
        crate::state::invalidate_cache();
    }
    // a bare redial would cut a diagnosis / Finding probe mid-run: queue behind it on the
    // same gate, busy while a network transaction holds it (held until the dial calls return)
    let _gate = if action == "cellular.redial" {
        match crate::ops::engine::admit_bare("control.redial").await {
            Ok(h) => h,
            Err(busy) => return (StatusCode::CONFLICT, Json(busy)).into_response(),
        }
    } else {
        None
    };
    match crate::control::execute(action, body.get("params").unwrap_or(&json!({}))).await {
        crate::control::Outcome::Ok(value) => {
            let unknown = value["status"] == crate::sms::STATUS_UNKNOWN;
            let mut r = control_ok(action, value);
            if unknown {
                r.extensions_mut().insert(ResultUnknown);
            }
            return r;
        }
        crate::control::Outcome::Invalid(error) => return invalid_parameter(action, &error),
        crate::control::Outcome::CapabilityDenied(error) => return (
            StatusCode::from_u16(error.status()).expect("fixed capability refusal status"),
            Json(json!({"ok":false, "action":action, "error":error})),
        ).into_response(),
        crate::control::Outcome::Failed(error) => return control_failed(action, error),
        crate::control::Outcome::NotHandled => {}
    }
    // power.tailnet_poller's allow list and banner (poller.rs): the core's own file, no device call
    if let Some(r) = crate::poller::control(action, body.get("params").unwrap_or(&json!({}))) {
        return match r {
            Ok(v) => control_ok(action, v),
            Err(e) => invalid_parameter(action, &e),
        };
    }
    if action == "state.set_interval" {
        let params = body.get("params").cloned().unwrap_or(json!({}));
        let milliseconds = params.get("milliseconds").and_then(Value::as_u64);
        let client = params.get("client").and_then(Value::as_str);
        let release = params.get("release").and_then(Value::as_bool) == Some(true);
        // with a client: a want that lapses after ttl_s (default 180 s, 10..=3600), or a release
        let ttl = params.get("ttl_s").and_then(Value::as_u64).unwrap_or(180);
        let bad = |message: &str| {
            (StatusCode::BAD_REQUEST,Json(json!({"ok":false,"action":action,"error":{"code":"invalid_parameter","message":message}}))).into_response()
        };
        if let Some(client) = client {
            if client.is_empty() || client.len() > 32 || !(10..=3600).contains(&ttl) {
                return bad("client must be 1..=32 chars, ttl_s between 10 and 3600");
            }
            // 触屏登记它会显示插件卡片（plug::display）；交还屏幕时一起拿掉
            if client == "touch" {
                let display = !release
                    && params.get("caps").and_then(Value::as_array).is_some_and(|c| {
                        c.iter().any(|x| x.as_str() == Some("display"))
                    });
                crate::plug::display::touch_caps(display, std::time::Duration::from_secs(ttl));
            }
            if release {
                let now_ms = app.inner.exec.want_interval(client, None, None);
                return control_ok(action, json!({"sample_interval_ms":now_ms}));
            }
        }
        let Some(milliseconds) = milliseconds.filter(|value| (500..=5000).contains(value)) else {
            return bad("milliseconds must be between 500 and 5000");
        };
        let now_ms = match client {
            Some(client) => app.inner.exec.want_interval(
                client,
                Some(milliseconds),
                Some(std::time::Duration::from_secs(ttl)),
            ),
            None => {
                app.inner.exec.set_interval_ms(milliseconds);
                app.inner.exec.interval_ms()
            }
        };
        return control_ok(action, json!({"sample_interval_ms":now_ms}));
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({"ok":false,"action":action,"error":{"code":"unknown_action","message":"unsupported control action"}})),
    )
        .into_response()
}

/// `plugin.settings.get|set`（DR13）：转给插件；来源原样带给插件记稽核（R-SWITCH）。
async fn plugin_settings(action: &str, body: &Value, params: &Value) -> Response {
    use crate::plug::{REPLY_WAIT, link, settings};
    let hub = link::hub();
    let r = if action == "plugin.settings.get" {
        settings::get(&hub, REPLY_WAIT).await
    } else {
        let mut extra = serde_json::Map::new();
        for k in ["source", "approved_by"] {
            if let Some(v) = body.get(k).filter(|v| v.is_string()) {
                extra.insert(k.into(), v.clone());
            }
        }
        settings::set(&hub, params, extra, REPLY_WAIT).await
    };
    match r {
        Ok(v) => control_ok(action, v),
        Err(f) => (
            StatusCode::from_u16(f.status).unwrap_or(StatusCode::BAD_GATEWAY),
            Json(json!({"ok":false,"action":action,"error":{"code":f.code,"message":f.message}})),
        )
            .into_response(),
    }
}

fn control_ok(action: &str, value: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({"ok":true,"action":action,"result":value})),
    )
        .into_response()
}

fn control_failed(action: &str, error: String) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({"ok":false,"action":action,"error":{"code":"device_call_failed","message":error}})),
    )
        .into_response()
}

fn invalid_parameter(action: &str, message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"ok":false,"action":action,"error":{"code":"invalid_parameter","message":message}})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    #[test]
    fn usb_manual_authority_never_follows_transport_alone() {
        for source in [
            "auto",
            "scenario",
            "scheduler",
            "guard",
            "legacy",
            "mcp",
            "",
        ] {
            assert!(
                !super::usb_human(&serde_json::json!({"source":source,"params":{}})),
                "{source}"
            );
        }
        for source in ["web", "screen"] {
            assert!(super::usb_human(
                &serde_json::json!({"source":source,"params":{}})
            ));
            assert!(!super::usb_human(
                &serde_json::json!({"source":source,"params":{"remembered":true}})
            ));
        }
        assert!(super::usb_human(
            &serde_json::json!({"source":"mcp","approved_by":"web","params":{}})
        ));
        assert!(!super::usb_human(&serde_json::json!({"params":{}})));
    }

    use super::*;

    #[test]
    fn only_the_touch_screen_on_this_device_answers_a_card() {
        let local: std::net::SocketAddr = "127.0.0.1:40000".parse().unwrap();
        let lan: std::net::SocketAddr = "192.168.0.20:40000".parse().unwrap();
        let body = |source: &str| json!({"action":"display.answer","source":source,"params":{"id":"zz","answer":"confirm"}});
        for (b, peer) in [
            (body("web"), Some(local)),
            (body("mcp"), Some(local)),
            (json!({"action":"display.answer","source":"mcp","approved_by":"screen","params":{}}), Some(local)),
            (json!({"action":"display.answer","source":"screen","approved_by":"screen","params":{}}), Some(local)),
            (json!({"action":"display.answer","params":{}}), Some(local)),
            (body("screen"), Some(lan)),
            (body("screen"), None),
        ] {
            assert_eq!(display_answer("display.answer", &b, peer).status(), StatusCode::FORBIDDEN, "{b} {peer:?}");
        }
        // 触屏本机：认，但没有这张卡片
        assert_eq!(display_answer("display.answer", &body("screen"), Some(local)).status(), StatusCode::CONFLICT);
        let v6: std::net::SocketAddr = "[::ffff:127.0.0.1]:40000".parse().unwrap();
        assert_eq!(display_answer("display.answer", &body("screen"), Some(v6)).status(), StatusCode::CONFLICT);
        assert!(!crate::control::ACTIONS.contains(&"display.answer"));
        assert!(!crate::control::E4_ACTIONS.contains(&"display.answer"));
    }

    #[test]
    fn set_interval_is_read_only_and_not_a_device_write() {
        assert!(read_only("state.set_interval"));
        assert!(read_only("sms.list_after"));
        assert!(!read_only("device.reboot"));
        assert!(!read_only("power.direct_supply.set"));
        let sleep = json!({"params":{"object":"zwrt_zte_sleep_faw.wakelock","method":"enableAutoSleep","args":{"switch":false}}});
        assert!(leaves_state("vendor.call", &sleep));
        assert!(!leaves_state("vendor.call", &json!({"params":{"object":"zwrt_router.api"}})));
        // 不在会改设备的动作表里：不拿写锁、不记流水账
        assert!(!crate::control::ACTIONS.contains(&"state.set_interval"));
        assert!(!crate::control::E4_ACTIONS.contains(&"state.set_interval"));
    }

    #[test]
    fn approved_by_is_checked_against_the_source() {
        let ok = |b: Value| check_approved_by(&b).is_ok();
        // 没有：和以前一样
        assert!(ok(json!({"action":"network.set_mode","source":"web"})));
        assert!(ok(json!({"action":"network.set_mode"})));
        // 人确认了 MCP 的提议
        assert!(ok(json!({"source":"mcp","approved_by":"screen"})));
        assert!(ok(json!({"source":"mcp","approved_by":"web"})));
        // Agent 自己批准（第二期 D7：放不放行看动作，见 agent_gate）；别的来源不能写 mcp 当批准者
        assert!(ok(json!({"source":"mcp","approved_by":"mcp"})));
        assert!(!ok(json!({"source":"web","approved_by":"mcp"})));
        // 批准者只能是触屏、网页，或者就是来源
        assert!(!ok(json!({"source":"mcp","approved_by":"guard"})));
        assert!(!ok(json!({"source":"mcp","approved_by":"scenario"})));
        assert!(!ok(json!({"source":"mcp","approved_by":"nobody"})));
        assert!(!ok(json!({"source":"mcp","approved_by":1})));
        assert!(!ok(json!({"approved_by":"screen"})));
        // 来源认不出来：交给原来的处理报错
        assert!(ok(json!({"source":"nobody","approved_by":"screen"})));
        let who = who_of(&json!({"source":"mcp","approved_by":"screen"})).unwrap();
        assert_eq!((who.source, who.approved_by), (Source::Mcp, Source::Screen));
        assert_eq!(
            who_of(&json!({"source":"web"})).unwrap(),
            Who::from(Source::Web)
        );
        assert!(who_of(&json!({})).is_none());
    }

    /// 第二期 D7、O1：有效批准者是 mcp（不带 approved_by 也算）时白名单外一律 403，包括对进行中事务的保留/退回；
    /// 只读的放过；人确认过的（approved_by=screen）不过这道关。
    #[tokio::test]
    async fn agent_writes_outside_the_whitelist_are_refused() {
        for (action, body) in [
            ("esim.switch", json!({"source":"mcp"})),
            ("sim.set_slot", json!({"source":"mcp","approved_by":"mcp"})),
            ("network.set_mode", json!({"source":"mcp"})),
            ("device.reboot", json!({"source":"mcp"})),
            ("op.keep", json!({"source":"mcp"})),
            ("op.revert", json!({"source":"mcp"})),
            ("wifi.settings", json!({"source":"mcp"})),
            // 插件设置（例如关掉来电推送）不给 MCP
            ("plugin.settings.set", json!({"source":"mcp"})),
            ("plugin.settings.get", json!({"source":"mcp"})),
        ] {
            match agent_gate(action, &body).await {
                Err(r) => assert_eq!(r.status(), StatusCode::FORBIDDEN, "{action}"),
                Ok(_) => panic!("{action} let through"),
            }
        }
        // regress 接受新水位：没带主人指令 → needs_instruction；带了 → 放过（不占位）
        let Err(r) = agent_gate("regress.accept", &json!({"source":"mcp"})).await else {
            panic!("regress.accept let through without the owner's instruction");
        };
        let b = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["error"]["code"], "needs_instruction");
        assert!(matches!(
            agent_gate("regress.accept", &json!({"source":"mcp","instruction":"owner"})).await,
            Ok(None)
        ));
        // 编的票不算
        let r = agent_gate("apn.add", &json!({"source":"mcp","agent_ticket":"0000"})).await;
        assert!(r.is_err());
        // D-g：会断连接的没带主人指令标记 → 403 needs_instruction（不读设备、不占位）
        for action in ["band.set_lte", "band.reset", "cell.lock_nr"] {
            let Err(r) = agent_gate(action, &json!({"source":"mcp"})).await else {
                panic!("{action} let through without the owner's instruction");
            };
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{action}");
            let b = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
            let v: Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(v["error"]["code"], "needs_instruction", "{action}");
        }
        for (action, body) in [
            ("op.status", json!({"source":"mcp"})),
            ("journal.list", json!({"source":"mcp"})),
            ("network.set_mode", json!({"source":"mcp","approved_by":"screen"})),
            ("network.set_mode", json!({"source":"web"})),
            ("network.set_mode", json!({})),
        ] {
            assert!(matches!(agent_gate(action, &body).await, Ok(None)), "{action} {body}");
        }
    }

    /// R33：插件设置在执行者之前分流，插件不回的时候，同时发出的设备控制照常做完。
    #[tokio::test(flavor = "current_thread")]
    async fn a_silent_plugin_does_not_hold_up_other_controls() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (app, m) = super::super::device_capabilities_tests::app().await;
        m.add_method(
            "zwrt_wms",
            0x21,
            "zwrt_wms_modify_tag",
            json!({"result":"success"}),
        );
        let dir = std::env::temp_dir().join(format!("plug-r33-{}", std::process::id()));
        let path = dir.join("core.sock");
        let listener =
            crate::plug::link::bind(path.to_str().unwrap(), unsafe { libc::getegid() }).unwrap();
        let hub = crate::plug::link::hub();
        hub.set_installed(true);
        let uid = unsafe { libc::geteuid() };
        tokio::spawn(crate::plug::link::serve(hub.clone(), listener, uid));
        // 假插件：hello 之后什么都不回
        let s = tokio::net::UnixStream::connect(&path).await.unwrap();
        let (r, mut w) = s.into_split();
        let mut r = tokio::io::BufReader::new(r);
        w.write_all(b"{\"t\":\"hello\",\"v\":0,\"name\":\"silent\",\"ops\":[\"settings\"]}\n")
            .await
            .unwrap();
        let mut line = String::new();
        r.read_line(&mut line).await.unwrap();
        let body = json!({"source":"web","params":{"key":"push","value":false,"rev":1}});
        let slow = tokio::spawn(gated(
            app.clone(),
            "plugin.settings.set".into(),
            body,
            None,
            None,
        ));
        line.clear();
        r.read_line(&mut line).await.unwrap(); // 插件收到了请求，没回
        let started = std::time::Instant::now();
        let fast = run_control_from(
            app.clone(),
            "sms.mark_read".into(),
            json!({"action":"sms.mark_read","params":{"ids":"1","tag":0},"source":"web"}),
            None,
        )
        .await
        .expect("queue not full");
        assert!(fast.status().is_success(), "{}", fast.status());
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(!slow.is_finished(), "the plugin request is still waiting");
        slow.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// N1：切换中挡网络写并说清原因；不在切换立即放行；不相关的动作不读状态。
    #[tokio::test]
    async fn esim_gate_refuses_network_writes_only_during_a_switch() {
        let body = json!({"source": "web", "params": {"mode": "auto"}});
        let r = esim_gate("network.set_mode", &body, || true).expect("refused");
        assert_eq!(r.status(), StatusCode::CONFLICT);
        let v: Value = serde_json::from_slice(
            &axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
        )
        .unwrap();
        assert_eq!(v["error"]["code"], "busy");
        assert_eq!(v["doing"]["say_zh"], "正在切换 eSIM，稍等");
        assert!(esim_gate("network.set_mode", &body, || false).is_none());
        assert!(esim_gate("sms.send", &body, || panic!("not read")).is_none());
        let off = json!({"source": "web", "params": {"enabled": false}});
        assert!(esim_gate("cellular.set", &off, || panic!("not read")).is_none());
    }

    /// R18-P0-04：expect_device_id 不对 → 409 wrong_device（不读写别的）；对 → 放过；不带 → 不读本机 ID、放过。
    #[test]
    fn expect_device_id_must_match_this_device() {
        let me = || Some("0123456789abcdef0123456789abcdef\n".to_owned());
        let r = device_gate(
            "network.set_mode",
            &json!({"expect_device_id": "ffffffffffffffffffffffffffffffff"}),
            me,
        )
        .expect("mismatch refused");
        assert_eq!(r.status(), StatusCode::CONFLICT);
        // 本机读不到 ID：核对不了，也拒绝
        let r = device_gate(
            "network.set_mode",
            &json!({"expect_device_id": "ab"}),
            || None,
        );
        assert_eq!(r.unwrap().status(), StatusCode::CONFLICT);
        assert!(
            device_gate(
                "network.set_mode",
                &json!({"expect_device_id": "0123456789ABCDEF0123456789abcdef"}),
                me
            )
            .is_none()
        );
        assert!(
            device_gate("network.set_mode", &json!({"source": "web"}), || {
                panic!("not read when absent")
            })
            .is_none()
        );
        let r = device_gate("network.set_mode", &json!({"expect_device_id": 7}), me);
        assert_eq!(r.unwrap().status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn wrong_device_reply_names_the_code() {
        let r = device_gate("wifi.settings", &json!({"expect_device_id": "x"}), || {
            Some("y".into())
        })
        .unwrap();
        let b = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"]["code"], "wrong_device");
    }
}
