#!/bin/sh
# ─────────────────────────────────────────────────────────────────────────────
# CHILL 主控脚本（T2）
#
#   chill.sh run                 procd 实例命令。前台常驻，监督 mihomo 子进程。
#   chill.sh start|stop|restart  总开关（写/删 /data/chill/disabled 并调 init.d）
#   chill.sh reload              重新渲染并热重载（不重启进程）
#   chill.sh status              打印 chill.state
#   chill.sh flush               幂等清理（可单独执行）
#   chill.sh validate <模板>     只渲染并校验，不碰服务（ship 转正前用）
#   chill.sh pause <分钟>        临时直连，到点自动恢复
#   chill.sh safe-start          首装用：挂 5 分钟死人开关，没 confirm 就自动 stop
#   chill.sh confirm             撤销 safe-start 的死人开关
#   chill.sh profile [eco|standard|perf]   看/改档位（见下方「档位」）
#
# 目标环境是设备上的 busybox ash，**不是 bash**。以下写法一律不要用：
#   pgrep -c（busybox 不支持 -c）、setsid、timeout、数组、[[ ]]、local -n、进程替换。
# 另外：变量后面紧跟全角字符必须写 ${VAR}，否则中文 locale 下 bash/ash 会把全角字符
# 并进变量名（2026-09-16 因此白跑过一次实验）。
# ─────────────────────────────────────────────────────────────────────────────
set -u

CHILL_DIR=/data/chill
BIN="$CHILL_DIR/bin/mihomo"
TEMPLATE="$CHILL_DIR/template.yaml"
RUN_DIR="$CHILL_DIR/run"
RELOAD_DIRTY="$RUN_DIR/reload.dirty"   # 热重载失败过：监督循环下一拍先恢复模式（do_reload）
CONFIG="$RUN_DIR/config.yaml"
ENV_FILE="$CHILL_DIR/chill.env"
CN_LIST="$CHILL_DIR/ruleset/cn.list"
DHCP_BACKUP="$CHILL_DIR/dhcp.backup"
# 提成变量而不是硬编码，单测才能注入 fixture 去真正测 restore_dns——
# 它是 flush 的第一步，决定降级时是「直连」还是「全屋断网」，不能只靠替身测。
DHCP_CONF="${DHCP_CONF:-/etc/config/dhcp}"
DNSMASQ_INIT="${DNSMASQ_INIT:-/etc/init.d/dnsmasq}"
# dnsmasq 正在用的配置（init 按 uci 生成）。核心判「DNS 在不在 mihomo」看的也是它（chill_ai_gate.rs）。
DNSMASQ_RUN="${DNSMASQ_RUN:-/var/etc/dnsmasq.conf.lan_dns}"
# 运营商下发的 DNS（netifd 写的，v4、v6 都在）。/etc/resolv.conf 是原厂另写的，可能只剩 v6。
RESOLV_AUTO="${RESOLV_AUTO:-/tmp/resolv.conf.d/resolv.conf.auto}"
RESOLV_SYS="${RESOLV_SYS:-/etc/resolv.conf}"
EVENTS="$CHILL_DIR/events.log"
DISABLED="$CHILL_DIR/disabled"
SAFE_FLAG="${SAFE_FLAG:-/data/luyaz/SAFE}"   # 1209X-J1 安全模式：chill.init 什么都不起
GAVEUP="$CHILL_DIR/gaveup"
LEGACY_PAUSE="$CHILL_DIR/pause_until"
PAUSE_UNTIL="$CHILL_DIR/pause.v2"
PROFILE_FILE="$CHILL_DIR/profile"     # 档位：eco / standard / perf，没有 = standard
MODE_FILE="$CHILL_DIR/mode"           # 最近一次的出口模式（rule/global/direct），重启核心后恢复
DIRECT_TOLD="$CHILL_DIR/mode.direct-told"   # 这段「全部直连」已在收件箱提醒过
ALERT_LIB="${ALERT_LIB:-/data/luyaz/scripts/alert-lib.sh}"
CHILL_WHO_LOG="${CHILL_WHO_LOG:-/data/luyaz/core/chill-writes.log}"   # 核心记的 CHILL 写入调用方
HOME_IP_LIST="$CHILL_DIR/home_ip.list"  # 家里出口：要家里 IP 的网站（用户手写）
HOME_PROBE_DEFAULT="http://connect.rom.miui.com/generate_204"

STATE=/tmp/chill.state
CORE_PID=/tmp/chill.core.pid
LOG=/tmp/chill.log
RULES_BEFORE=/tmp/chill.rules.before
SYS_NET=/sys/class/net                   # 看接口在不在跑（check_rules_drift）；单测指向 fixture
RESTART_FLAG=/tmp/chill.restart       # 有它 = 监督循环下一拍平稳重启核心（不算崩溃）
THERMAL_ECO=/tmp/chill.thermal-eco    # 有它 = 因温度暂时按 eco 跑（重启设备自然清掉）
HEAT_REQ="${HEAT_REQ:-/tmp/luyaz/heat}"  # core 温控的请求（docs/designs/thermal-care.md）：hot = 降到 eco，critical = 停核直连；没有 = 不管
IDLE_LEASE=/tmp/chill.idle.v2            # 核心写的「息屏暂停」租约：到这个秒数前停着（u60-radio.md 6e）
WAKE_LEASE=/tmp/chill.wake.v2            # 核心写的「定位唤醒」租约：到期前关着/暂停/息屏也照开（lost-found.md，大陆只有经 CHILL 才连得到 Google）

FAKE_IP_NET=198.18.0.0/16
TABLE=2022
# CHILL 自管的 ip rule 区间。8990–9099：mihomo 自己用 9000+，按源 IP 绕行用 8999。
# 区间之外一律不删——Tailscale 的 5210–5270 与 table 52 永不触碰。
RULE_LO=8990
RULE_HI=9099
BYPASS_PRIO=8999
# 国内直连（CHILL_CN_SET=1）：nft 集合给发往 CN 段的局域网流量打这一位，8998 这条规则把它送回
# main 表，不进 TUN。位要避开原厂的 0xff0000（connmark 0x40000、Tailscale 0x80000）和 0xC0。
CN_MARK=0x1000000
CN_PRIO=8998
CN_NFT=/tmp/chill.cn.nft
CN_SET_MARK=/tmp/chill.cnset          # 有它 = CN 段由 nft 集合绕开，render 不再把 CN 段写进 route-exclude-address
CN_FOLLOW=/tmp/chill.cn-follow        # mode_sync 上次按哪个模式摆的国内直连（cn_set_up 重建集合时删掉）
# 按设备（MAC）绕行：nft 表 inet chillbyp 的集合给名单里的 MAC 打这一位，8996 把它送回 main。
# 名单只改集合元素（luyaz-core bypass_set），规则本身核心起来时建一次；位避开 CN_MARK、0xff0000、0xC0。
BYP_MARK=0x2000000
BYP_MAC_PRIO=8996
BYP_NFT=/tmp/chill.byp.nft
# 局域网发往 fake-ip 段的包一律进 TUN，排在两种绕行之前：绕行设备若用路由器的 DNS 会拿到
# 198.18.x，走 main 表就是黑洞（连不上）；这样它按域名的连接仍经过 CHILL，但不会断。
FAKE_PRIO=8995
# 「直连」模式（mihomo mode=direct，I3）：局域网来的真实 IP 流量不该进 TUN 再被 mihomo 转成 DIRECT，
# 那样每个包都走 CPU、IPA/WDI3 硬件卸载用不上。8997 把 br-lan 来的包送回 main，排在 fake-ip(8995)
# 之后（fake-ip 目的地仍进 TUN，不会黑洞）、国内/绕行之前。切回 rule/global 就删掉。
# 不进自愈快照（owned_rules 剔除它）：随模式增删，不是「丢了」。
DIRECT_PRIO=8997
DIRECT_FOLLOW=/tmp/chill.direct-rule   # 有它 = 8997 现在在（flush 或核心重建时删掉，因为区间一起被清）

TEMP_HOT_DEFAULT=75000      # 毫摄氏度。占位值，待第 3 组基线峰值加余量回填
TEMP_RECOVER_DELTA=10000    # 恢复阈值比触发阈值低 10°C
CORE_RSS_MAX_DEFAULT=153600 # kB，约 150MB
MEM_AVAIL_MIN=500           # MB
DWELL_SECONDS=120           # 进入直连后至少驻留多久才评估恢复
CRASH_WINDOW=600            # 10 分钟
CRASH_MAX=3
HEAL_MAX=3                  # 10 分钟内自愈重启超过这么多次就回直连退避（有东西一直在删规则）
TUN_SNAP=/tmp/chill.tun.rules         # 核心起来后自管区间里的 ip rule（自愈对照用）
CORE_READY_MAX=10           # 起核心后最多等这么久（秒）让 API 和 dns.listen 就绪
# /tmp 是内存盘，日志不截断的话长期运行会把内存吃掉（§2 要求每 60 秒截断）。
LOG_MAX_BYTES=524288        # 512 KB

[ -f "$ENV_FILE" ] && . "$ENV_FILE"
CHILL_API_LAN="${CHILL_API_LAN:-0}"
CHILL_CN_SET="${CHILL_CN_SET:-0}"
CHILL_BYPASS_IP="${CHILL_BYPASS_IP:-}"
CHILL_BYPASS_MAC="${CHILL_BYPASS_MAC:-}"
CHILL_API_ALLOW_IP="${CHILL_API_ALLOW_IP:-}"
CHILL_TEMP_HOT="${CHILL_TEMP_HOT:-$TEMP_HOT_DEFAULT}"
# 温度到这里先降到 eco，再高到 CHILL_TEMP_HOT 才停核直连。**默认不设 = 不自动降档**：
# 降档要重启核心（断一下连接），而且阈值要等实测（TODOS.md「稳定性与耗电专场」）。
CHILL_TEMP_WARM="${CHILL_TEMP_WARM:-}"
COOL_HOLD=600               # 降到 WARM-10°C 以下持续这么久才回到原档位
CHILL_CORE_RSS_MAX="${CHILL_CORE_RSS_MAX:-$CORE_RSS_MAX_DEFAULT}"

log() { echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) $*" >> "$LOG" 2>/dev/null || true; }

# /proc/uptime includes suspend. Built-in read/arithmetic: no date/cat/awk per tick.
CHILL_PROC="${CHILL_PROC:-/proc}"
uint() {
  case "$1" in ''|*[!0-9]*|0?*) return 1 ;; esac
  [ "${#1}" -le 12 ]
}
boot_now() {
  IFS=' ' read -r _up _rest 2>/dev/null < "$CHILL_PROC/uptime" || return 1
  case "$_up" in
    *.*) _frac=${_up#*.}; case "$_frac" in ''|*[!0-9]*) return 1 ;; esac ;;
  esac
  _up=${_up%%.*}
  uint "$_up" || return 1
  printf '%s\n' "$_up"
}
boot_id() {
  IFS= read -r _bid 2>/dev/null < "$CHILL_PROC/sys/kernel/random/boot_id" || return 1
  case "$_bid" in ''|*[!A-Za-z0-9-]*) return 1 ;; esac
  [ "${#_bid}" -le 64 ] || return 1
  printf '%s\n' "$_bid"
}
# Return 0 active, 1 inactive (including reboot), 2 invalid/unknown.
# Read a whole file and reject trailing data, exactly like Rust's parser.
deadline_state() {
  _ds=$(cat "$1" 2>/dev/null) || return 2
  set -f
  set -- $_ds
  set +f
  [ "$#" -eq 4 ] || return 2
  [ "$1" = v2 ] || return 2
  case "$2" in ''|*[!A-Za-z0-9-]*) return 2 ;; esac
  [ "${#2}" -le 64 ] || return 2
  uint "$3" && uint "$4" && [ "$4" -ge "$3" ] || return 2
  _db=$(boot_id) && _dn=$(boot_now) || return 2
  [ "$2" = "$_db" ] || return 1
  [ "$_dn" -ge "$3" ] || return 2
  [ "$_dn" -lt "$4" ]
}
idle_paused() { deadline_state "$IDLE_LEASE"; [ "$?" -eq 0 ]; }
woken() { deadline_state "$WAKE_LEASE"; [ "$?" -eq 0 ]; }
# An unreadable manual pause/legacy epoch must not silently resume traffic. Explicit
# pause 0 clears it. A valid v2 pause expires on reboot, not on service restart.
manual_paused() {
  [ -e "$LEGACY_PAUSE" ] && return 0
  [ -e "$PAUSE_UNTIL" ] || return 1
  deadline_state "$PAUSE_UNTIL"; _ps=$?
  [ "$_ps" -eq 1 ] && return 1
  return 0
}
pause_for() {
  _minutes=$1
  uint "$_minutes" && [ "$_minutes" -le 10080 ] || return 2
  if [ "$_minutes" -eq 0 ]; then
    rm -f "$PAUSE_UNTIL" "$LEGACY_PAUSE"
    return
  fi
  _pb=$(boot_id) && _pn=$(boot_now) || return 1
  _pu=$((_pn + _minutes * 60))
  uint "$_pu" || return 1
  (umask 077; printf 'v2 %s %s %s\n' "$_pb" "$_pn" "$_pu" > "$PAUSE_UNTIL.$$" ) &&
    mv "$PAUSE_UNTIL.$$" "$PAUSE_UNTIL" || return 1
  rm -f "$LEGACY_PAUSE"
}

# 状态迁移留痕（DT3）。只在状态真的变化时写，截断到最后 20 行。
last_event=''
event() {
  [ "$1" = "$last_event" ] && return 0
  last_event="$1"
  # 目录按 $EVENTS 自己的路径建，不要按 $CHILL_DIR——两者不同步时会「建了 A、写向 B」。
  # 整块用 { ...; } 2>/dev/null 包住：**重定向失败是 shell 层的错误，
  # 命令级的 2>/dev/null 抑制不掉**，否则路径不存在时会持续往 procd 日志灌噪音。
  {
    mkdir -p "$(dirname "$EVENTS")"
    echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) $*" >> "$EVENTS"
    tail -20 "$EVENTS" > "$EVENTS.tmp" && mv "$EVENTS.tmp" "$EVENTS"
  } 2>/dev/null || true
}

# ── 温度与内存 ───────────────────────────────────────────────────────────────
# 取 cpuss-0..3 / battery / xo-therm / mdmss-* 的最高值。逐个 zone 读 type 再比对，
# 不写死 zone 编号——固件升级后编号会变。
max_temp() {
  m=0
  for z in /sys/class/thermal/thermal_zone*; do
    t=$(cat "$z/type" 2>/dev/null) || continue
    case "$t" in
      cpuss*|battery|xo-therm|mdmss*) ;;
      *) continue ;;
    esac
    v=$(cat "$z/temp" 2>/dev/null) || continue
    [ "$v" -gt "$m" ] 2>/dev/null && m=$v
  done
  echo "$m"
}
mem_avail_mb() { awk '/^MemAvailable/{printf "%d", $2/1024}' /proc/meminfo 2>/dev/null || echo 0; }
core_rss_kb() {
  p=$(cat "$CORE_PID" 2>/dev/null) || { echo 0; return; }
  awk '/^VmRSS/{print $2}' "/proc/$p/status" 2>/dev/null || echo 0
}

# GET /version 是否 2xx，供监督循环判活。带 Authorization 头是安全的：
# CHILL_SECRET 为空时 mihomo 根本不检查这个头，不会因为发了个空 token 出错。
# 2026-09-17 真机事故：这里原来完全不带头，CHILL_SECRET 一旦真的被设置，
# 这条健康检查自己就被 mihomo 拒成 401，连续两次 401 被当成"核心崩溃"，
# 陷入反复重启直到撞上 CRASH_MAX 才 gaveup——不是核心真的崩了，是判活探针
# 自己没跟上鉴权。用的是 curl 不是 wget：这台设备的 busybox wget 不支持
# --header/-H。
# 参数是 curl 的 -m（秒），默认 3；起核心时的就绪轮询用 1。
api_alive() {
  curl -s -m "${1:-3}" -o /dev/null -w '%{http_code}' \
    -H "Authorization: Bearer ${CHILL_SECRET:-}" \
    http://127.0.0.1:9999/version 2>/dev/null | grep -q '^2'
}

# ── 状态文件（对外契约，见 §9）────────────────────────────────────────────────
# 原子写入：先写临时文件再 mv。字段名不能随便改，触屏和后台都按这个读。
write_state() {
  _state="$1"; _reason="$2"
  _pid=$(cat "$CORE_PID" 2>/dev/null || echo 0)
  _bypass="${bypass_stale_json:-[]}"
  cat > "$STATE.tmp" <<EOF
{"state":"$_state","reason":$( [ -n "$_reason" ] && echo "\"$_reason\"" || echo null ),
"cpuss_c":$(( $(max_temp) / 1000 )),"mem_avail_mb":$(mem_avail_mb),
"core_pid":$_pid,"started_at":"${started_at:-}","updated_at":"$(date -u +%Y-%m-%dT%H:%M:%SZ)",
"bypass_stale":$_bypass,"rules_drift":${rules_drift:-false},"mem_pressure":${mem_pressure:-false},
"profile":"$(profile_read)","profile_effective":"$(profile_effective)","thermal_eco":$([ -f "$THERMAL_ECO" ] && echo true || echo false),
"cn_set":"${cn_set:-routes}"}
EOF
  mv "$STATE.tmp" "$STATE" 2>/dev/null
}

# ── AI 闸门（CHILL_AI_STRICT=1）──────────────────────────────────────────────
# AI 的流量只走 🤖 AI 选的地区。CHILL 一停（崩溃、卡死、过热、暂停、息屏暂停、总开关关）
# 或出口模式不是 rule（direct / global 不看规则），AI 网域就由 dnsmasq 答「不存在」，
# 直到核心确认蜂窝落地就是 🤖 AI 的地区（核心写 $AI_OK，见 crates/luyaz-core 的
# engines/chill_ai_gate.rs）。其余网站照常直连；管理网页、tailnet 不是 AI 网域，不受影响。
# - 封锁文件放 dnsmasq 的 conf-dir。dnsmasq 的 reload 只发 SIGHUP，不重读 conf-dir（10-24 真机
#   验证），所以封锁文件一有变化就 restart。
# - 先封后放：CHILL 停下的同一次 dnsmasq 重启里就封上，不等核心。
# - 网域取自 🤖 AI 的规则集（mihomo 每 3 天更新的文本版），再加一份内置的底，规则集坏了也不空。
AI_LIST="$CHILL_DIR/ruleset/ai_domain.list"
AI_BLOCK="${AI_BLOCK:-/tmp/dnsmasq.d/luyaz-ai-block.conf}"
AI_OK="${AI_OK:-/tmp/chill.ai-ok}"
AI_LOCK="${AI_LOCK:-/tmp/chill.ai-gate.lock}"
AI_BOOT_MARK="${AI_BOOT_MARK:-/tmp/chill.ai-boot}"
# 闸门模式（核心 PUT /api/services/chill/ai-gate 写）：strict（默认）= 直连落地要等于 🤖 AI 的地区；
# floor（底线）= 落地不在「不支援 AI 的地区」就放。文件缺了、读不懂都当 strict。
AI_MODE_FILE="${AI_MODE_FILE:-$CHILL_DIR/ai-gate-mode}"
AI_FALLBACK="openai.com chatgpt.com oaistatic.com oaiusercontent.com sora.com anthropic.com claude.ai claude.com gemini.google.com aistudio.google.com generativelanguage.googleapis.com perplexity.ai x.ai grok.com"

ai_strict() { [ "${CHILL_AI_STRICT:-0}" = 1 ]; }
ai_floor() { [ "$(cat "$AI_MODE_FILE" 2>/dev/null)" = floor ]; }

# dnsmasq 的封锁文件内容：每个网域一行 address=/网域/（连子网域一起答 NXDOMAIN，A 和 AAAA 都是）。
ai_block_text() {
  { cat "$AI_LIST" 2>/dev/null; for _d in $AI_FALLBACK; do echo "$_d"; done; } \
    | tr -d '\r' | sed -n 's/^+\.//; /^[a-z0-9][a-z0-9.-]*\.[a-z0-9-]*[a-z0-9]$/p' \
    | sort -u | sed 's|.*|address=/&/|'
}

# 主路由表默认路由的「接口 IPv4」（和核心 api/exits.rs 的 route_key 一样）：重拨、换卡都会变。
ai_route_key() {
  _if=$(awk 'NR>1 && $2=="00000000" && $8=="00000000" {print $1; exit}' "$CHILL_PROC/net/route" 2>/dev/null)
  [ -n "$_if" ] || return 1
  _ip=$(ip -4 -o addr show dev "$_if" 2>/dev/null | awk '{split($4, a, "/"); print a[1]; exit}')
  echo "$_if $_ip"
}

# 核心确认过：这次开机、这条蜂窝连接、还没到期，直连的落地就是 🤖 AI 的地区。
# 文件：v2 <boot_id> <起> <止> direct|floor <接口> <IPv4> <国家>（起止是 /proc/uptime 的秒）。
# direct = strict 的确认（落地就是 🤖 AI 的地区），floor = 底线的确认（落地在受支援的地方）；
# strict 只认 direct，floor 两种都认（direct 的地区本来就受支援）。
# manual = 用户在网页上手动放行这条连线（查询误判时）：两种模式都认，同样只限这次开机、这条连线、到期为止。
ai_ok_direct() {
  _ok=$(cat "$AI_OK" 2>/dev/null) || return 1
  set -f; set -- $_ok; set +f
  [ "$#" -eq 8 ] && [ "$1" = v2 ] || return 1
  case "$5" in
    direct) ;;
    floor) ai_floor || return 1 ;;
    manual) ;;
    *) return 1 ;;
  esac
  uint "$3" && uint "$4" || return 1
  _ob=$(boot_id) && _on=$(boot_now) || return 1
  [ "$2" = "$_ob" ] && [ "$_on" -ge "$3" ] && [ "$_on" -lt "$4" ] || return 1
  [ "$(ai_route_key)" = "$6 $7" ]
}

# CHILL 不在跑（或模式 direct）时要不要封：on / off。
ai_want_down() {
  ai_strict || { echo off; return; }
  ai_ok_direct && echo off || echo on
}
# dnsmasq 正在用的配置里有没有 server=127.0.0.1（和核心 chill_ai_gate.rs 的 dns_on_mihomo 同一条判据）。
# 文件读不到时说不准，算在（核心那边这时改看 chill.state，CHILL 在跑就算在）。
dns_taken() {
  [ -r "$DNSMASQ_RUN" ] || return 0
  # 和 Rust 一样先去掉行首尾空白再整行比
  awk '{ gsub(/^[ \t\r]+|[ \t\r]+$/, "") } $0 == "server=127.0.0.1" { f = 1; exit } END { exit !f }' \
    "$DNSMASQ_RUN" 2>/dev/null
}

# CHILL 刚接管 DNS、或运行中复查：rule 模式放开；direct 同上；global 先封，由核心经 7894 确认后放
# （运行中复查时 global 交给核心，返回 keep）。
# DNS 其实没交给 mihomo（起核心时 dns.listen 没答、或被外部改回）时 AI 网域走的是运营商 DNS，
# 按 CHILL 没在跑算（1212-D3，和核心一致；以前这里放、核心封，每分钟两次 dnsmasq restart）。
# 第二个参数 taking = apply_dns 刚写完 uci、dnsmasq 还没重新生成配置，不看 dns_taken。
ai_want_up() {
  ai_strict || { echo off; return; }
  [ "${2:-}" = taking ] || dns_taken || { ai_want_down; return; }
  case "$(cat "$MODE_FILE" 2>/dev/null)" in
    direct) ai_want_down ;;
    global) echo "${1:-on}" ;;
    *) echo off ;;
  esac
}

# 把封锁文件改成 on / off（keep 不动）。返回 0 = 变了（调用方要 restart dnsmasq），1 = 没变。
# 核心经 `chill.sh ai-gate` 也会写，用 flock 串起来（busybox 的 flock 没有 -w；锁里只有文件操作，
# dnsmasq 重启在锁外，不会久等）。
ai_gate_write() {
  [ "$1" = keep ] && return 1
  if command -v flock >/dev/null 2>&1; then
    ( flock -x 9 || true; ai_gate_write_locked "$1" ) 9>"$AI_LOCK"
  else
    ai_gate_write_locked "$1"
  fi
}
ai_gate_write_locked() {
  if [ "$1" = on ]; then
    mkdir -p "$(dirname "$AI_BLOCK")" 2>/dev/null
    { ai_block_text > "$AI_BLOCK.tmp"; } 2>/dev/null || return 1
    if cmp -s "$AI_BLOCK.tmp" "$AI_BLOCK"; then rm -f "$AI_BLOCK.tmp"; return 1; fi
    mv "$AI_BLOCK.tmp" "$AI_BLOCK" || return 1
    log "AI 闸门：封（$(wc -l < "$AI_BLOCK" | tr -d ' ') 个网域）"
    event "ai_gate -> blocked"
  else
    [ -e "$AI_BLOCK" ] || return 1
    rm -f "$AI_BLOCK" || return 1
    log "AI 闸门：放"
    event "ai_gate -> open"
  fi
  return 0
}

dnsmasq_restart() {
  # 一次只重启一个：和去广告（touch-ui/scripts/adblock.sh）用同一把锁。flock 没有 -w，会一直等到前一个重启做完；
  # 子进程不继承锁的 fd。
  if command -v flock >/dev/null 2>&1; then
    ( flock -x 8 || true; "$DNSMASQ_INIT" restart 8>&- >/dev/null 2>&1 ) 8>"${DNSMASQ_RESTART_LOCK:-/tmp/dnsmasq.restart.lock}"
  else
    "$DNSMASQ_INIT" restart >/dev/null 2>&1
  fi
}

# 开机先封（1212-D2③、D12）：封锁文件在 /tmp，开机就没了。luyaz-recover.sh 在 rc.local 最前面调这里，
# 不管安全模式（核心和 CHILL 都不起，没人再封）、CHILL 关着还是开着：有核心对这次开机这条连线的确认才放，
# 否则先封；之后放不放照旧由 CHILL 接管 DNS（apply_dns）和核心的闸门决定。
# 一次开机只做一次（$AI_BOOT_MARK 记 boot_id）：核心或 CHILL 已经放开的闸门，不会被再跑一次关上。
ai_gate_boot() {
  ai_strict || return 0
  _bb=$(boot_id) || return 0
  [ "$(cat "$AI_BOOT_MARK" 2>/dev/null)" = "$_bb" ] && return 0
  printf '%s\n' "$_bb" > "$AI_BOOT_MARK" 2>/dev/null
  ai_gate_write "$(ai_want_down)" && dnsmasq_restart
  return 0
}

# 运行中每分钟一次：封锁文件和现在的模式对不上就改（核心刚好在 CHILL 起来时写了封锁的那种竞态）。
ai_gate_tick() {
  ai_gate_write "$(ai_want_up keep)" && dnsmasq_restart
  return 0
}

# ── dnsmasq 回滚（决定 3）────────────────────────────────────────────────────
# ⚠ 这是整个脚本最不能出错的函数。dnsmasq 上游指向 mihomo 期间，只停核不回滚 DNS
# 会让全屋**断网**而不是降级成直连——过热、崩溃、stop、重启全都会踩到。
# 幂等：用 cmp -s 判断，一致就不动，避免无谓 reload。
# 换档位后马上把 chill.state 里的 profile / profile_effective 改成新值，其余字段原样。以前要等
# 核心重启（进出 eco，约 10 秒）或下一次写状态，网页换档位的读回总是「没有生效」（10-09 真机发现）。
# run 下一次写状态时会按同样的规则重算，不会冲突。
state_profile_now() {
  [ -f "$STATE" ] || return 0
  _p=$(profile_read); _e=$(profile_effective)
  sed -e "s/\"profile\":\"[a-z]*\"/\"profile\":\"$_p\"/" \
      -e "s/\"profile_effective\":\"[a-z]*\"/\"profile_effective\":\"$_e\"/" \
      "$STATE" > "$STATE.tmp" 2>/dev/null && mv "$STATE.tmp" "$STATE" 2>/dev/null
}

# 总开关关掉以后：把 chill.state 写成 stopped。run 只会写 running / direct，以前停机后文件一直
# 停在关之前的 running，网页读回「没有生效」、首页也照旧显示运行中（2026-10-09 真机发现）。
mark_stopped() {
  started_at=""
  write_state stopped ""
}

# AI 闸门在同一次 dnsmasq 重启里封上（见「AI 闸门」）：封锁文件变了就 restart，不 reload。
restore_dns() {
  _ai_changed=1
  ai_gate_write "$(ai_want_down)" && _ai_changed=0
  if [ -f "$DHCP_BACKUP" ] && ! cmp -s "$DHCP_BACKUP" "$DHCP_CONF"; then
    if ! cp "$DHCP_BACKUP" "$DHCP_CONF" 2>/dev/null; then
      [ "$_ai_changed" = 0 ] && dnsmasq_restart
      return 1
    fi
    if [ "$_ai_changed" = 0 ]; then
      dnsmasq_restart
    else
      "$DNSMASQ_INIT" reload >/dev/null 2>&1 || dnsmasq_restart
    fi
    log "restore_dns: dnsmasq 已回滚到备份"
    event "dns_restored -> direct"
  elif [ "$_ai_changed" = 0 ]; then
    dnsmasq_restart
  fi
  return 0
}

# 开机孤儿检查（1204-N1）：uci 的 dhcp 上游还指着 mihomo（noresolv=1 + server 127.0.0.1），
# 而 CHILL 不会再起来（disabled 在，或 chill.sh / bin/mihomo 不可执行），mihomo 也没在跑 → 回滚 DNS，
# 否则整屋 DNS 断着，重启也不好（stop 是先写 disabled 再 init stop，中间断电就这样）。
# disabled 不在、不在安全模式、两个程序都可执行时 rc.local 稍后会起它，一律不动。没有 dhcp.backup 只报不动。
# 安全模式（/data/luyaz/SAFE）下核心也不起，由 chill.init 在返回前调这里一次（1212-D2）。
# 核心开机时调一次（engines/chill_dns_orphan.rs，同一套判断）；dhcp 本来正常时零写入零重启。
# 安全模式下顺带撤掉去广告（规则文件和 53 端口转发）：核心这时不起，没人来撤。
adblock_safe_teardown() {
  [ -e "$SAFE_FLAG" ] || return 0
  _ab="${ADBLOCK_SH:-/data/luyaz/scripts/adblock.sh}"
  [ -f "$_ab" ] || return 0
  sh "$_ab" teardown >/dev/null 2>&1
  return 0
}

restore_dns_if_orphan() {
  adblock_safe_teardown
  [ -f "$DHCP_CONF" ] || return 0
  awk '
    /^config /      { sec = ($0 ~ /lan_dns/) }
    sec && $1 == "option" && $2 == "noresolv" && $3 ~ /^[\047"]?1[\047"]?$/ { nr = 1 }
    sec && ($1 == "list" || $1 == "option") && $2 == "server" && $3 ~ /^[\047"]?127\.0\.0\.1[\047"]?$/ { sv = 1 }
    END { exit !(nr && sv) }
  ' "$DHCP_CONF" || return 0
  _pid=$(cat "$CORE_PID" 2>/dev/null)
  [ -n "$_pid" ] && kill -0 "$_pid" 2>/dev/null && return 0
  # 安全模式下 chill.init 直接返回，CHILL 不会起来（1212-D2）
  if [ ! -f "$DISABLED" ] && [ ! -e "$SAFE_FLAG" ] && [ -x "$CHILL_DIR/chill.sh" ] && [ -x "$BIN" ]; then
    return 0
  fi
  if [ ! -f "$DHCP_BACKUP" ]; then
    log "restore_dns_if_orphan: DNS 指向 mihomo 但 CHILL 不会再起，且没有 dhcp.backup：不动"
    event "dns_orphan_no_backup"
    return 0
  fi
  log "restore_dns_if_orphan: DNS 指向没在跑的 mihomo，回滚"
  restore_dns
}

# 让 dnsmasq 把查询转发给 mihomo。**必须在确认 mihomo 的 dns.listen 能应答之后再调**，
# 反序会造成启动期间全屋 DNS 中断。
apply_dns() {
  [ -f "$DHCP_BACKUP" ] || cp "$DHCP_CONF" "$DHCP_BACKUP" 2>/dev/null
  # 段名是 lan_dns 不是 @dnsmasq[0]（本机实例名），写错会静默设到不生效的段上
  uci -q set dhcp.lan_dns.noresolv=1
  uci -q delete dhcp.lan_dns.server 2>/dev/null
  uci -q add_list dhcp.lan_dns.server=127.0.0.1
  uci -q commit dhcp
  if ai_gate_write "$(ai_want_up on taking)"; then
    dnsmasq_restart
  else
    "$DNSMASQ_INIT" reload >/dev/null 2>&1
  fi
  log "apply_dns: dnsmasq 上游已指向 mihomo"
}

# 确认 mihomo 的 dns.listen 真的能应答，再动 dnsmasq。探的网域在模板 fake-ip-filter 的第一条里
# 指定走 fake-ip（$DNS_PROBE），mihomo 本地就答，不问上游：弱网、断网、上游 DNS 挂了都不影响
# （1212-D3，判活要用它；以前探 www.gstatic.com，要是落进 real-ip 的规则就得靠上游）。
DNS_PROBE="dns-probe.luyaz-chill.invalid"
dns_answers() {
  nslookup "$DNS_PROBE" 127.0.0.1 >/dev/null 2>&1
}

# 运行中每分钟一次（1212-D3）：CHILL 在跑、DNS 却没交给 mihomo（起核心时 dns.listen 没答，或被外部
# 改回）→ dns.listen 能答就接管；不答就记一笔，AI 闸门按没在跑算（ai_want_up 看 dns_taken）。
# 状态的 reason 随之写 dns_not_taken / 清掉。只在变化时记事件。
dns_take_tick() {
  if dns_taken; then
    [ "${run_why:-}" = dns_not_taken ] && { run_why=""; event "dns -> taken"; }
    return 0
  fi
  if dns_answers; then
    log "DNS 没在 mihomo 上，重新接管"
    event "dns_not_taken -> apply"
    apply_dns
    run_why=""
  elif [ "${run_why:-}" != dns_not_taken ]; then
    log "DNS 没在 mihomo 上，dns.listen 也不答：先不接管，AI 网域照封"
    event "dns -> not_taken"
    run_why=dns_not_taken
  fi
  return 0
}

# 核心建好 chill0 后补它的 RPS（manager docs/designs/net-performance.md 1b）。chill0 每次启动
# 都是新建的，所以每次都要调。子进程跑、结果不管；脚本不在（旧 scripts 组件）就什么都不做，
# 调优开关没开（没有 net-tune.want）时它自己什么都不改。
NET_TUNE="${CHILL_NET_TUNE:-/data/luyaz/scripts/net-tune.sh}"
net_tune_chill0() {
  [ -f "$NET_TUNE" ] || return 0
  sh "$NET_TUNE" apply chill0 >> "$LOG" 2>&1 < /dev/null || true
}

# 起核心后等它就绪：API 回 2xx（与判活同一个探针，带鉴权头）且 dns.listen 能应答。
# 代替原来固定的 sleep 5：快的时候不白等；慢的时候 apply_dns 只在启动时试一次，
# 5 秒没起来就整轮都不接管 DNS。每秒问一次，最多 CORE_READY_MAX 秒（不短于原来的
# 5 秒）。设备上没有 timeout 命令，单次探测靠 curl 自己的 -m 1 限时。
# 返回 0 = 就绪，1 = 到时间还没就绪，2 = 核心已经退出（交给调用方的 kill -0 处理）。
wait_core_ready() {
  _wpid="$1"
  _wn=$(boot_now) || return 1
  _wend=$((_wn + CORE_READY_MAX))
  _wtries=0
  while :; do
    kill -0 "$_wpid" 2>/dev/null || return 2
    api_alive 1 && dns_answers && return 0
    _wn=$(boot_now) || return 1
    [ "$_wn" -lt "$_wend" ] && [ "$_wtries" -lt "$CORE_READY_MAX" ] || return 1
    _wtries=$((_wtries + 1))
    sleep 1
  done
}

# ── 绕行 ──────────────────────────────────────────────────────────────────
# 两种名单，增删都不碰配置文件、不 reload、不重建 TUN、零中断：
#   - 按设备（CHILL_BYPASS_MAC，首选）：nft 集合 + 一条 fwmark 规则；换 IP 照样生效。
#     mihomo 自己的 exclude-mac-address 要 auto-redirect 的 nft 规则，这里没开，所以自己打标。
#   - 按源 IP（CHILL_BYPASS_IP）：每个 IP 一条 ip rule。留给局域网里看不到 MAC 的来源
#     （经另一台路由器、tailnet 过来的），以及旧名单。
bypass_mac_ok() { # 已转小写的 MAC，六组两位十六进制
  case "$1" in
    [0-9a-f][0-9a-f]:[0-9a-f][0-9a-f]:[0-9a-f][0-9a-f]:[0-9a-f][0-9a-f]:[0-9a-f][0-9a-f]:[0-9a-f][0-9a-f]) return 0 ;;
  esac
  return 1
}
byp_nft_file() { # byp_nft_file "<已校验的 MAC，空格分隔>"：输出 nft 脚本（集合可以是空的）
  printf 'table inet chillbyp {\n  set macs {\n    type ether_addr;\n'
  [ -n "$1" ] && printf '    elements = { %s }\n' "$(echo $1 | sed 's/ /, /g')"
  printf '  }\n  chain pre {\n    type filter hook prerouting priority -140; policy accept;\n'
  printf '    iifname "br-lan" ether saddr @macs meta mark set meta mark or %s\n  }\n}\n' "$BYP_MARK"
}
apply_bypass() {
  ip rule del priority "$FAKE_PRIO" 2>/dev/null || true
  ip rule add iif br-lan to "$FAKE_IP_NET" priority "$FAKE_PRIO" lookup "$TABLE" 2>/dev/null \
    || log "bypass: fake-ip 进 TUN 的规则 ${FAKE_PRIO} 添加失败"

  macs=""
  for one in $CHILL_BYPASS_MAC; do
    one=$(echo "$one" | tr 'A-F' 'a-f')
    bypass_mac_ok "$one" || { log "bypass: 跳过非法 MAC ${one}"; continue; }
    macs="${macs:+$macs }$one"
  done
  nft delete table inet chillbyp 2>/dev/null || true
  ip rule del priority "$BYP_MAC_PRIO" 2>/dev/null || true
  if byp_nft_file "$macs" > "$BYP_NFT" 2>/dev/null \
    && nft -f "$BYP_NFT" 2>/dev/null \
    && ip rule add fwmark "$BYP_MARK/$BYP_MARK" priority "$BYP_MAC_PRIO" lookup main 2>/dev/null; then
    [ -n "$macs" ] && log "bypass: 按设备绕行 ${macs}"
  else
    nft delete table inet chillbyp 2>/dev/null || true
    ip rule del priority "$BYP_MAC_PRIO" 2>/dev/null || true
    log "bypass: 按设备绕行的 nft 表没建成（名单 ${macs:-空}）"
  fi
  rm -f "$BYP_NFT"

  [ -n "$CHILL_BYPASS_IP" ] || return 0
  lan=$(ip -4 addr show br-lan 2>/dev/null | awk '/inet /{print $2; exit}')
  for one in $CHILL_BYPASS_IP; do
    case "$one" in
      *[!0-9.]*) log "bypass: 跳过非法 IP ${one}"; continue ;;
    esac
    ip rule add from "$one" priority "$BYPASS_PRIO" lookup main 2>/dev/null \
      && log "bypass: ${one} 已绕行（lan=${lan}）" \
      || log "bypass: ${one} 添加失败"
  done
}

# ── flush（幂等；任何退出路径都要能跑）──────────────────────────────────────
flush() {
  # 第一步必须是 restore_dns，理由见该函数注释
  restore_dns

  kill_core

  nft delete table inet mihomo 2>/dev/null || true
  nft delete table inet chill 2>/dev/null || true
  nft delete table inet chillcn 2>/dev/null || true
  nft delete table inet chillbyp 2>/dev/null || true
  rm -f "$CN_SET_MARK"

  # 只删自管区间，逐条删到没有。区间外一律不碰。
  for fam in 4 6; do
    [ "$fam" = 4 ] && C="ip" || C="ip -6"
    n=0
    while :; do
      p=$($C rule show 2>/dev/null | awk -F: -v lo="$RULE_LO" -v hi="$RULE_HI" \
            '$1+0>=lo && $1+0<=hi {print $1; exit}')
      [ -n "$p" ] || break
      $C rule del pref "$p" 2>/dev/null || break
      n=$((n+1))
      [ "$n" -gt 64 ] && break   # 防御性上限，避免异常情况下死循环
    done
    $C route flush table "$TABLE" 2>/dev/null || true
  done

  ip route del unreachable "$FAKE_IP_NET" 2>/dev/null || true
  rm -f "$CORE_PID" "$TUN_SNAP" "$DIRECT_FOLLOW"
  log "flush 完成"
  check_rules_drift
}

# 段外漂移检测（T3）。
# 要回答的问题是「我们的 flush 有没有误删别人的规则」——尤其 Tailscale 的
# 5210–5270 与 table 52。所以比的是**自管区间之外**的部分：把启动前快照和当前
# 状态各自剔除 8990–9099 后对比，不一致才算漂移。
# ⚠ 不要反过来写成「段内规则消失就告警」：那既检测不到误删 Tailscale，
#   又会在正常降级（本就该清空段内规则）时误报。
strip_owned() {
  awk -F: -v lo="$RULE_LO" -v hi="$RULE_HI" '
    { p = $1 + 0 }
    p >= lo && p <= hi { next }
    { print }' 2>/dev/null
}
# 只看「快照里有、现在没有」（删除）：新增不算漂移。原厂会按接口动态加规则
# （如 IPv6 的 `42000000xx: from all iif wlanN failed_policy`，优先级随 ifindex 变），
# 按新增判会常驻误报、每分钟刷日志；也不按优先级或关键字加白名单。
missing_rules() { # missing_rules <快照> <现状>：输出快照里有、现状里没有的行
  awk 'NR==FNR { have[$0] = 1; next } !($0 in have)' "$2" "$1" 2>/dev/null
}
# 绑在接口上的规则（`iif X` / `oif X`）跟着接口走：接口关了（情景关 Wi-Fi）原厂就删，
# 接口回来再加，优先级随 ifindex 变。所以这类规则：接口没在跑 → 不算消失；接口在跑 →
# 只比优先级后面的内容。真被删掉的（接口在跑、内容也找不到）照样算。
iface_rules_settled() { # iface_rules_settled <现状>：stdin 是消失的行，输出仍算消失的
  while IFS= read -r _l; do
    _if=$(printf '%s\n' "$_l" | sed -n 's/.*[[:space:]][io]if[[:space:]]\{1,\}\([^[:space:]]\{1,\}\).*/\1/p')
    if [ -n "$_if" ]; then
      _st=$(cat "$SYS_NET/$_if/operstate" 2>/dev/null)
      case "$_st" in up|unknown) ;; *) continue ;; esac
      awk -v b="${_l#*:}" '{ x = $0; sub(/^[^:]*:/, "", x); if (x == b) f = 1 } END { exit !f }' "$1" && continue
    fi
    printf '%s\n' "$_l"
  done
}
check_rules_drift() {
  [ -f "$RULES_BEFORE" ] || return 0
  { ip rule show; ip -6 rule show; } 2>/dev/null | strip_owned > /tmp/chill.rules.after
  strip_owned < "$RULES_BEFORE" > /tmp/chill.rules.snap
  _gone=$(missing_rules /tmp/chill.rules.snap /tmp/chill.rules.after | iface_rules_settled /tmp/chill.rules.after)
  if [ -z "$_gone" ]; then
    rules_drift=false
  else
    rules_drift=true
    log "rules_drift: 自管区间之外有启动前快照里的 ip rule 不见了"
    log "--- 消失的规则 ---"
    printf '%s\n' "$_gone" | head -10 >> "$LOG" 2>/dev/null
  fi
  rm -f /tmp/chill.rules.after /tmp/chill.rules.snap
}

# 清理存量核心：只认 /proc/<pid>/exe 指向我们的 bin，**绝不按进程名**匹配，
# 否则会误杀同名进程。
kill_core() {
  p=$(cat "$CORE_PID" 2>/dev/null || echo '')
  if [ -n "$p" ] && [ -e "/proc/$p/exe" ]; then
    if readlink "/proc/$p/exe" 2>/dev/null | grep -q "$BIN"; then
      kill "$p" 2>/dev/null
      i=0; while [ $i -lt 3 ] && [ -e "/proc/$p" ]; do sleep 1; i=$((i+1)); done
      [ -e "/proc/$p" ] && kill -9 "$p" 2>/dev/null
    fi
  fi
  # 兜底：按可执行文件路径扫描，仍然不按进程名
  for d in /proc/[0-9]*; do
    q=${d#/proc/}
    readlink "$d/exe" 2>/dev/null | grep -q "^$BIN$" || continue
    kill -9 "$q" 2>/dev/null
  done
  rm -f "$CORE_PID"
}

# ── 地区表 → filter 正则（T5 的生成侧）───────────────────────────────────────
# 这张表是地区的唯一事实来源，模板里只有占位符。改地区只改这里。
#
# ⚠ 字母代码必须套边界 (^|[^A-Za-z])…([^A-Za-z]|$)：
#   不套的话 US 会命中 "Russia"、SG 会命中 "Lansing" 这类子串，把节点错分到别的地区，
#   而且这种错分不会报错，只会让某个地区组里混进不相干的节点。中文名不需要边界。
REGION_TW='台湾|台灣|Taiwan'
REGION_JP='日本|Japan'
REGION_SG='新加坡|Singapore'
REGION_US='美国|美國|United States'
CODE_TW='TWN?'
CODE_JP='JPN?'
CODE_SG='(SGP?|SIN)'  # SIN：机场代码式命名（CT-SIN-H01-1），括号别省，边界要套住整个并集
CODE_US='USA?'

build_filters() {
  _b='(^|[^A-Za-z])'; _e='([^A-Za-z]|$)'

  # 先拼**不带 flag**的 body，(?i) 统一加在最外层最前面。
  # 2026-09-16 实测：不加忽略大小写时，us-01 / tw01 / jp-tokyo 这类小写命名
  # 全部匹配不到，节点被静默漏掉——地区组少一批节点却不报任何错。
  # ⚠ 不要让每个分支各带 (?i) 再拼成并集：Go 允许 (?i) 出现在任意位置，
  #   但 Python 3.11+ 要求全局 flag 必须在开头，那样写会让离线测试脚本直接
  #   编译失败，等于把归属测试变成盲区。统一前置只留一个 flag，两种引擎都能编。
  _tw="${REGION_TW}|${_b}${CODE_TW}${_e}"
  _jp="${REGION_JP}|${_b}${CODE_JP}${_e}"
  _sg="${REGION_SG}|${_b}${CODE_SG}${_e}"
  _us="${REGION_US}|${_b}${CODE_US}${_e}"
  FILTER_TW="(?i)(${_tw})"
  FILTER_JP="(?i)(${_jp})"
  FILTER_SG="(?i)(${_sg})"
  FILTER_US="(?i)(${_us})"

  # 并集用于 provider 的 filter：只有被并集收录的节点才会进入本地缓存。
  # CHILL_REGIONS 可裁剪地区（留空=四个全要）。被裁掉的地区其策略组会没有成员，
  # 命中 empty-fallback: REJECT，这是预期行为而不是故障。
  # 并集同样只在最前面加一个 (?i)，所以这里拼的是不带 flag 的 body
  _u=''
  for r in ${CHILL_REGIONS:-TW JP SG US}; do
    eval "_f=\${_$(echo "$r" | tr 'A-Z' 'a-z'):-}"
    [ -n "$_f" ] || { log "build_filters: 未知地区 ${r}，跳过"; continue; }
    [ -n "$_u" ] && _u="$_u|$_f" || _u="$_f"
  done
  [ -n "$_u" ] && FILTER_UNION="(?i)($_u)" || FILTER_UNION=""

  # 只排除信息类假节点（订阅商塞进节点列表的广告/状态条目），不再连坐高倍率
  # 真实节点。2026-09-21 真机核对：tag provider 里 47/321 个节点被原来那条
  # "(5|10|20|50|100)[x×倍]" 子句误杀，其中日本星链/蜂窝5G、新加坡家宽等
  # 真实家宽/优选节点全在里面——这些节点本来就用倍率后缀命名（"10x"标的是
  # 消耗配额倍数，不是广告文案），排除规则不该把它们当垃圾丢掉。
  EXCLUDE_FILTER='(?i)(流量|到期|过期|重置|Traffic|Expire|官网|剩余|套餐)'

  [ -n "$FILTER_UNION" ] || { log "build_filters: 并集为空，拒绝渲染"; return 1; }
  return 0
}

# ── 渲染 ────────────────────────────────────────────────────────────────────
# 用 awk 按 ENVIRON 做字面量替换（index/substr），不用 gsub——值里含 / 和 & 无碍。
# 值含单引号或换行则拒绝渲染：模板把占位符写在 YAML 单引号内，含引号会破坏结构。
# ── 档位 ─────────────────────────────────────────────────────────────────────
# 只动三类开关，都是省电/发热和切换速度之间的取舍，不碰分流规则和节点：
#                       eco       standard（= 以前唯一的一套）  perf
#   节点探测间隔 (s)     3600      1800                          600
#   TCP keep-alive (s)   900       600                           120
#   tcp-concurrent       false     false                         true（多个 IP 并发握手，连得快、多耗一点）
#   GOMAXPROCS           2         不设（4 核）                  不设
# GOMAXPROCS 只在核心启动时生效，所以进出 eco 要重启核心（断几秒）；standard↔perf 热重载。
# 数值是按取舍方向定的初值，没有实测；实测放在「稳定性与耗电专场」。
profile_read() {
  _p=$(cat "$PROFILE_FILE" 2>/dev/null)
  case "$_p" in eco|standard|perf) echo "$_p" ;; *) echo standard ;; esac
}
profile_effective() {
  if [ -f "$THERMAL_ECO" ]; then echo eco; else profile_read; fi
}
profile_vars() { # <profile> → HC_INTERVAL KEEPALIVE TCP_CONCURRENT GMP
  case "$1" in
    eco)  HC_INTERVAL=3600; KEEPALIVE=900; TCP_CONCURRENT=false; GMP=2 ;;
    perf) HC_INTERVAL=600;  KEEPALIVE=120; TCP_CONCURRENT=true;  GMP= ;;
    *)    HC_INTERVAL=1800; KEEPALIVE=600; TCP_CONCURRENT=false; GMP= ;;
  esac
}

# ── 出口模式的保存与恢复 ───────────────────────────────────────────────────────
# 分组的选择有 store-selected 记着，模式（rule/global/direct）没有：热重载和重启核心
# 都会回到模板里的 mode: rule，「全部直连」「全局」就被悄悄换掉了。每分钟和每次
# 重载/重启之前记一次，核心起来后按记下的恢复。
api_mode() {
  curl -s -m 3 -H "Authorization: Bearer ${CHILL_SECRET:-}" http://127.0.0.1:9999/configs 2>/dev/null \
    | sed -n 's/.*"mode":"\([a-z]*\)".*/\1/p'
}
save_mode() {
  _m=$(api_mode)
  case "$_m" in
    rule|global|direct)
      if [ "$(cat "$MODE_FILE" 2>/dev/null)" != "$_m" ]; then
        echo "$_m" > "$MODE_FILE"
        # 11-11：有次被切成全部直连、查不到是谁。核心记下经它切的调用方（同一个时间线），
        # 这里记 mihomo 上看到的变化，经面板（zashboard）或直接打控制口的改动也留痕。
        event "mode_seen -> $_m"
      fi
      [ "$_m" = direct ] || rm -f "$DIRECT_TOLD" 2>/dev/null
      mode_sync "$_m"
      ;;
  esac
}
restore_mode() {
  _m=$(cat "$MODE_FILE" 2>/dev/null)
  case "$_m" in global|direct) ;; *) mode_sync rule; return 0 ;; esac
  if [ "$(api_mode)" != "$_m" ]; then
    curl -s -m 3 -o /dev/null -X PATCH -H "Authorization: Bearer ${CHILL_SECRET:-}" \
      --data "{\"mode\":\"$_m\"}" http://127.0.0.1:9999/configs 2>/dev/null
    log "出口模式恢复为 $_m"
    [ "$_m" = direct ] && direct_tell
  fi
  mode_sync "$_m"
  return 0
}

# ── 全局 = 真的全部走节点（12-13 用户定）─────────────────────────────────────────
# mihomo 的 global 模式把进 TUN 的连接都交给内置的 GLOBAL 组；没人指过它就停在 DIRECT（或面板上
# 点过的某个节点），所以「全局」常常其实是直连。这里让 GLOBAL 跟着 🚀 节点选择走；
# 国内段原本在内核层绕开 TUN（chillcn 集合打标 + 规则 8998），全局时把打标那条拿掉，国内也进 TUN、
# 走节点。规则 8998 和集合不动：动了 tun_rules_ok 会当成规则丢了去重启核心。
# 只在 cn_set=nft 时做得到；CN 段写在 route-exclude-address 里（CHILL_CN_SET=0 或集合没建成）
# 要重渲染 + 重启核心才改得了，这里只记一笔。私网、tailnet、按设备绕行、本机自己的连接照旧不进 TUN。
# AI 跟着节点走，闸门照管（落地不在 🤖 AI 的地区就封）。
GLOBAL_TO="🚀 节点选择"
global_follow() {
  _gnow=$(curl -s -m 3 -H "Authorization: Bearer ${CHILL_SECRET:-}" http://127.0.0.1:9999/proxies/GLOBAL 2>/dev/null \
    | grep -o '"now":"[^"]*"' | head -n 1)
  [ "$_gnow" = "\"now\":\"$GLOBAL_TO\"" ] && return 0
  if curl -s -m 3 -o /dev/null -w '%{http_code}' -X PUT -H "Authorization: Bearer ${CHILL_SECRET:-}" \
    --data "{\"name\":\"$GLOBAL_TO\"}" http://127.0.0.1:9999/proxies/GLOBAL 2>/dev/null | grep -q '^2'; then
    log "全局：GLOBAL 组指向 ${GLOBAL_TO}（原来 ${_gnow:-?}）"
  else
    log "全局：GLOBAL 组没指过去（原来 ${_gnow:-?}）"
  fi
}
cn_mark_rule() { # 打标规则在不在：0 = 在
  nft list chain inet chillcn pre 2>/dev/null | grep -q '@cn4'
}
cn_follow_mode() { # $1 = global 时国内也进 TUN；其他模式国内直连
  _want=direct; [ "$1" = global ] && _want=tun
  [ "$(cat "$CN_FOLLOW" 2>/dev/null)" = "$_want" ] && return 0
  if [ ! -e "$CN_SET_MARK" ]; then
    [ "$_want" = tun ] && log "全局：国内段写在 route-exclude-address 里（cn_set 不是 nft），国内仍直连"
    echo "$_want" > "$CN_FOLLOW"
    return 0
  fi
  if [ "$_want" = tun ]; then
    if ! cn_mark_rule || nft flush chain inet chillcn pre 2>/dev/null; then
      echo tun > "$CN_FOLLOW"; log "全局：国内也进 TUN、走节点"
    else
      log "全局：清不掉国内打标规则"
    fi
  else
    if cn_mark_rule || nft add rule inet chillcn pre iifname "br-lan" ip daddr @cn4 counter meta mark set meta mark or "$CN_MARK" 2>/dev/null; then
      echo direct > "$CN_FOLLOW"; log "国内直连（打标规则在）"
    else
      log "加不回国内打标规则"
    fi
  fi
}
direct_follow_mode() { # $1 = direct 时真实 IP 不进 TUN（规则 8997）；其他模式删掉。busybox：只用 ip rule add/del
  if [ "$1" = direct ]; then
    [ -f "$DIRECT_FOLLOW" ] && return 0
    ip rule del priority "$DIRECT_PRIO" 2>/dev/null || true
    if ip rule add iif br-lan priority "$DIRECT_PRIO" lookup main 2>/dev/null; then
      : > "$DIRECT_FOLLOW"; log "直连：局域网真实 IP 不进 TUN（规则 ${DIRECT_PRIO}）"
    else
      log "直连：规则 ${DIRECT_PRIO} 没加上，流量仍经 TUN"
    fi
  else
    [ -f "$DIRECT_FOLLOW" ] || return 0
    ip rule del priority "$DIRECT_PRIO" 2>/dev/null || true
    rm -f "$DIRECT_FOLLOW"; log "离开直连：规则 ${DIRECT_PRIO} 已删"
  fi
}
mode_sync() { # $1 = mihomo 现在的模式（rule/global/direct）；空 = 问 mihomo
  _ms=${1:-$(api_mode)}
  case "$_ms" in rule|global|direct) ;; *) return 0 ;; esac
  [ "$_ms" = global ] && global_follow
  cn_follow_mode "$_ms"
  direct_follow_mode "$_ms"
  return 0
}

# CHILL 起来时还原成「全部直连」：收件箱提醒一次（每段直连期一次；切回规则/全局时 save_mode 清掉记号）。
# 11-10 被切成直连后，每次息屏暂停再起来都默默直连了一天，没人知道。
direct_tell() {
  [ -f "$DIRECT_TOLD" ] && return 0
  [ -f "$ALERT_LIB" ] || return 0
  _since=$(date -r "$MODE_FILE" '+%m-%d %H:%M' 2>/dev/null)
  _by=$(grep -F 'exit -> direct_all (ok)' "$CHILL_WHO_LOG" 2>/dev/null | tail -n 1 | sed 's/.* by //')
  ( . "$ALERT_LIB" && alert_add chill-direct-kept \
      "CHILL is back on but still All direct (since ${_since:-?}${_by:+, by $_by}); switch to Proxy on the CHILL page if not meant" ) \
    >/dev/null 2>&1 && { : > "$DIRECT_TOLD"; } 2>/dev/null
  return 0
}

# 热重载：渲染 → PUT /configs。渲染不过就保留旧配置。模式先记后恢复。
# 成功才记账（1212-D1）：PUT 没回 2xx 时 RENDERED_DNS_EXTRA 退回原值，监督循环过一阵再试；模式不管
# 成没成都恢复一次。mihomo 可能在 curl 超时之后才做完重载、模式回到模板默认的 rule，要是下一拍
# save_mode 先读到，就会把 rule 当成用户选的，「全部直连 / 全局」被悄悄换掉；所以失败时留个记号，
# 监督循环下一拍先 restore_mode 再 save_mode（`chill.sh reload` 是另一个进程，记号放文件）。
do_reload() {
  save_mode
  _rd_prev="${RENDERED_DNS_EXTRA:-}"
  render || return 1
  if curl -s -m 5 -o /dev/null -w '%{http_code}' -X PUT \
    -H "Authorization: Bearer ${CHILL_SECRET:-}" \
    --data "{\"path\":\"$CONFIG\"}" "http://127.0.0.1:9999/configs?force=true" \
    | grep -q '^2'; then
    restore_mode
    return 0
  fi
  RENDERED_DNS_EXTRA="$_rd_prev"
  : > "$RELOAD_DIRTY" 2>/dev/null
  restore_mode
  return 1
}

# 监督循环里运营商 DNS 变了的热重载：失败了 1 / 2 / 4 / 5 分钟后再试（以前失败一次就记成已重载，
# 之后再也不试，直连解析一直用旧运营商的 DNS）。reload_at = 下次可以试的开机秒数，0 = 随时。
dns_reload_tick() {
  _d4=$(direct_dns4)
  [ -n "$_d4" ] && [ "$_d4" != "${RENDERED_DNS_EXTRA:-}" ] || return 0
  if [ "${reload_at:-0}" != 0 ]; then
    _rn=$(boot_now) || return 0
    [ "$_rn" -ge "$reload_at" ] || return 0
  fi
  if do_reload; then
    reload_fail_n=0; reload_at=0
    event "direct_dns -> reload"
    return 0
  fi
  reload_fail_n=$(( ${reload_fail_n:-0} + 1 ))
  case "$reload_fail_n" in 1) _w=60 ;; 2) _w=120 ;; 3) _w=240 ;; *) _w=300 ;; esac
  _rn=$(boot_now) && reload_at=$((_rn + _w)) || reload_at=0
  log "运营商 DNS 变了，但热重载失败（第 ${reload_fail_n} 次），${_w} 秒后再试"
}

# 时钟跳了就让 mihomo 马上重新对时。设备断电不走钟，开机从 2025-01-01 起算，注册上网后固件才拨正；
# 核心常在拨正之前就起来，对时算出的偏差随即作废，要等 ntp.interval（30 分钟）才重算，这期间
# ss-2022 节点（±30 秒）全部超时（12-22 全球版实测）。mihomo 没有单独对时的接口，热重载会重建
# 对时服务、立刻对一次。对时失败只在日志里留一行 Sync time failed，所以每次对时后的下一拍看一眼，
# 失败就再来，一共 CLOCK_TRIES 次，之后留给 mihomo 自己每 30 分钟一次（对时服务器被挡时不会一直重载）。
CLOCK_STEP=10
CLOCK_TRIES=3
wall_now() { date +%s; }
ntp_fail_last() { grep -F 'Sync time failed' "$LOG" 2>/dev/null | tail -n 1; }
# 墙钟 − 开机秒数：时钟没被拨过就不变（休眠也算在开机秒数里）
clock_base() {
  _cb=$(boot_now) && _cw=$(wall_now) && uint "$_cw" || return 1
  echo $((_cw - _cb))
}
# 起核心之前记下基准：核心启动途中时钟跳了也算得出来
clock_arm() {
  clock_was=$(clock_base) || clock_was=""
  clock_seen=$(ntp_fail_last); clock_check=1; clock_left=$CLOCK_TRIES; clock_hc=0
}
clock_tick() {
  grep -q '^ntp:' "$CONFIG" 2>/dev/null || return 0
  _cn=$(clock_base) || return 0
  _cd=$((_cn - ${clock_was:-$_cn})); [ "$_cd" -lt 0 ] && _cd=$((-_cd))
  clock_was=$_cn
  _why=""
  if [ "$_cd" -ge "$CLOCK_STEP" ]; then
    _why="时钟跳了 ${_cd} 秒"; clock_left=$CLOCK_TRIES
  elif [ "${clock_check:-0}" = 1 ]; then
    if [ "$(ntp_fail_last)" != "$clock_seen" ]; then
      _why="上次对时失败"
    elif [ "$clock_hc" = 1 ]; then
      provider_recheck   # 重载时的测速可能赶在对时完成之前，对好了再测一遍
    fi
  fi
  clock_check=0
  [ -n "$_why" ] && [ "$clock_left" -gt 0 ] || return 0
  # 断网时对不了：留到有默认路由再说，不算次数
  [ -n "$(ip route show default 2>/dev/null)" ] || { clock_check=1; clock_seen=offline; return 0; }
  clock_left=$((clock_left - 1)); clock_seen=$(ntp_fail_last)
  if do_reload; then
    log "${_why}，已让 mihomo 重新对时"
    event "clock -> resync"
    clock_check=1; clock_hc=1
  else
    log "${_why}，热重载失败，下一拍再试"
    clock_check=1; clock_seen=retry
  fi
}
provider_recheck() {
  clock_hc=0
  for _pv in $(awk '/^proxy-providers:/{p=1;next} /^[^ #]/{p=0} p && /^  [A-Za-z0-9_-]+:/{sub(/:.*/,"");print $1}' "$CONFIG"); do
    curl -s -m 20 -o /dev/null -H "Authorization: Bearer ${CHILL_SECRET:-}" \
      "http://127.0.0.1:9999/providers/proxies/$_pv/healthcheck" >/dev/null 2>&1 &
  done
}

# 直连用的 DNS 里补上运营商的 IPv4 DNS，输出 `, "a.b.c.d", ...`（没有就输出空）。
# 原因（10-03 真机）：原厂把 /etc/resolv.conf 改写成只有两个 IPv6 DNS，而 CHILL
# 是 ipv6: false，mihomo 连不了 v6 的 DNS，direct-nameserver 只有 system:// 时
# 所有走 DIRECT、又不在 fake-ip-filter 里的域名（Apple 一整组：App Store 搜索/
# 更新、推送）都报「ip version error」连不上。运营商的 v4 DNS 其实还在
# resolv.conf.auto 里，只是没进 /etc/resolv.conf。
direct_dns4() {
  cat "$RESOLV_AUTO" "$RESOLV_SYS" 2>/dev/null | awk '
    $1 == "nameserver" && $2 ~ /^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$/ && !seen[$2]++ {
      printf ", \"%s\"", $2; n++; if (n >= 4) exit
    }'
}

# ── 家里出口（E3，docs/designs/home-exit.md）──────────────────────────────
# chill.env（由 u60d 即 luyaz-core 写）：
#   CHILL_HOME_EXIT=IPv4:端口   家里的 SOCKS5；空 = 整个功能不出现
#   CHILL_HOME_MEDIA=1          国内版权走家里
#   CHILL_HOME_IP=1             家里 IP 网站（$HOME_IP_LIST）走家里
#   CHILL_HOME_REST=1           其余都走家里
#   CHILL_HOME_PROBE_URL=…      两个组的探测地址（默认 $HOME_PROBE_DEFAULT）
# 这里只算出 HOME_ON（要保留的模板行标签）和三个占位值。任何一项不对都只是不渲染
# 那部分并写日志，不让 render 失败：render 失败 chill.sh 会进降级循环，整个 CHILL 停掉。

# IPv4:端口 才算数（四段 0–255，端口 1–65535）。
valid_home_exit() {
  case "$1" in *[!0-9.:]*|*:*:*) return 1 ;; *?:?*) ;; *) return 1 ;; esac
  _he_port="${1##*:}"
  case "$_he_port" in *[!0-9]*) return 1 ;; esac
  [ ${#_he_port} -le 5 ] && [ "$_he_port" -ge 1 ] && [ "$_he_port" -le 65535 ] || return 1
  _he_ifs=$IFS; IFS=.
  # shellcheck disable=SC2086
  set -- ${1%:*}
  IFS=$_he_ifs
  [ $# -eq 4 ] || return 1
  for _he_o in "$@"; do
    case "$_he_o" in ''|*[!0-9]*) return 1 ;; esac
    [ ${#_he_o} -le 3 ] && [ "$_he_o" -le 255 ] || return 1
  done
  return 0
}

# 这五个键每次渲染都从 chill.env 现读：开关是 u60d 改 env 再 reload，而常驻的 `chill.sh run`
# 只在启动时 source 过一次，它自己再渲染（运营商 DNS 变了、过热降档重启核心）时会拿旧值，
# 把开着的悄悄关掉、关了的又打开。在子 shell 里 source，不动本进程的其他变量；
# env 文件读坏了（子 shell 失败）就保留现在的值。没有 env 文件（单测）就用现有变量。
home_env() {
  [ -f "$ENV_FILE" ] || return 0
  _he_out=$(
    unset CHILL_HOME_EXIT CHILL_HOME_MEDIA CHILL_HOME_IP CHILL_HOME_REST CHILL_HOME_PROBE_URL
    . "$ENV_FILE" >/dev/null 2>&1 || exit 1
    printf '%s\n' "${CHILL_HOME_EXIT:-}" "${CHILL_HOME_MEDIA:-}" "${CHILL_HOME_IP:-}" \
      "${CHILL_HOME_REST:-}" "${CHILL_HOME_PROBE_URL:-}"
  ) || { log "render: 读 chill.env 失败，家里出口沿用现在的设置"; return 0; }
  {
    IFS= read -r CHILL_HOME_EXIT; IFS= read -r CHILL_HOME_MEDIA; IFS= read -r CHILL_HOME_IP
    IFS= read -r CHILL_HOME_REST; IFS= read -r CHILL_HOME_PROBE_URL
  } <<EOF
$_he_out
EOF
  return 0
}

home_vars() {
  home_env
  HOME_ON=""; HOME_SERVER=""; HOME_PORT=""
  HOME_PROBE_URL="${CHILL_HOME_PROBE_URL:-$HOME_PROBE_DEFAULT}"
  case "$HOME_PROBE_URL" in
    *"'"*|*"
"*|*" "*) log "render: CHILL_HOME_PROBE_URL 含单引号、空格或换行，用默认"; HOME_PROBE_URL="$HOME_PROBE_DEFAULT" ;;
    http://?*|https://?*) ;;
    *) log "render: CHILL_HOME_PROBE_URL 不是 http(s) 地址，用默认"; HOME_PROBE_URL="$HOME_PROBE_DEFAULT" ;;
  esac
  _he="${CHILL_HOME_EXIT:-}"
  [ -n "$_he" ] || return 0
  if ! valid_home_exit "$_he"; then
    log "render: CHILL_HOME_EXIT 不是 IPv4:端口，家里出口不渲染"
    return 0
  fi
  HOME_SERVER="${_he%:*}"; HOME_PORT="${_he##*:}"
  HOME_ON="home"
  if [ "${CHILL_HOME_MEDIA:-0}" = "1" ]; then HOME_ON="$HOME_ON home-media"; fi
  if [ "${CHILL_HOME_IP:-0}" = "1" ]; then
    # 空表不渲染：mihomo -t 查不出缺文件，运行时规则集是空的，等于开着却什么都没走家里
    if grep -q '[^[:space:]]' "$HOME_IP_LIST" 2>/dev/null; then
      HOME_ON="$HOME_ON home-ip"
    else
      log "render: CHILL_HOME_IP=1 但 home_ip.list 是空的，这项不渲染"
    fi
  fi
  if [ "${CHILL_HOME_REST:-0}" = "1" ]; then HOME_ON="$HOME_ON home-rest"; fi
  return 0
}

# ── 国内直连：nft 集合代替 route-exclude-address 里的 CN 段（CHILL_CN_SET=1）─────────
# 原来把 cn.list 全部写进 route-exclude-address，table 2022 有 1.2 万多条路由。sing-tun 的
# 默认网口监视器每次检查都把所有路由表整个读一遍，而开机那一波路由会撑爆它的 netlink
# 订阅、之后每秒检查一次——空载时 mihomo 77% 的 CPU 花在这里（10-07 剖析）。
# 改成一张 nft 区间集合 + 一条 fwmark 规则，语义不变：局域网发往 CN 段的包走 main 表直连。
#   - 单独一张表 inet chillcn：rebuild_api_guard 会删 inet chill；fw3/原厂只动 legacy
#     iptables，碰不到 nft 表，所以不用定期自检。
#   - 优先级 -140，排在 legacy mangle（-150）后面、用 or 打标：/etc 里原厂有不带掩码的
#     set-mark 0xC0，排在它前面的话我们这一位会被覆盖。
#   - 只做 IPv4：局域网 IPv6 由 luyaz-core 关着（/data/luyaz/scripts/lan-ipv6-off），v6 的 table 2022 本来就是空的。
#   - auto-merge：cn.list 有相邻/重叠段，不合并 nft 会拒绝（实测 6204 条 → 3300 个区间）。
# 先删后建、不在一个批次里「建-删-建」：nft 1.1 上那样整批报 ENOENT。中间一瞬间 CN 流量
# 进 TUN，mihomo 的 GEOIP,CN 规则照样让它直连。
cn_nft_file() { # 输出 nft 脚本；元素按文件读，不拼 shell 变量（163 KB 会撞 argv 上限）
  awk -v mark="$CN_MARK" '
    BEGIN { n = 0
      print "table inet chillcn {"
      print "  set cn4 {"
      print "    type ipv4_addr; flags interval; auto-merge;"
      printf "    elements = { " }
    /:/ || /^[ \t]*$/ { next }
    { if (n > 0) printf ", "; printf "%s", $1; n++ }
    END {
      print " }"
      print "  }"
      print "  chain pre {"
      print "    type filter hook prerouting priority -140; policy accept;"
      print "    iifname \"br-lan\" ip daddr @cn4 counter meta mark set meta mark or " mark
      print "  }"
      print "}"
      if (n == 0) exit 1
    }' "$CN_LIST"
}

# 核心启动前调用（flush 之后）。成功：留下 CN_SET_MARK，cn_set=nft；
# 没开：cn_set=routes；失败：清掉半成品，cn_set=failed，render 照旧写 CN 段。
cn_set_up() {
  rm -f "$CN_SET_MARK" "$CN_FOLLOW"
  cn_set=routes
  [ "$CHILL_CN_SET" = "1" ] || return 0
  nft delete table inet chillcn 2>/dev/null || true
  ip rule del priority "$CN_PRIO" 2>/dev/null || true
  if cn_nft_file > "$CN_NFT" 2>/dev/null \
    && nft -f "$CN_NFT" 2>/dev/null \
    && ip rule add fwmark "$CN_MARK/$CN_MARK" priority "$CN_PRIO" lookup main 2>/dev/null; then
    : > "$CN_SET_MARK"
    cn_set=nft
    log "cn_set: 国内直连改由 nft 集合 + 规则 ${CN_PRIO}"
  else
    nft delete table inet chillcn 2>/dev/null || true
    ip rule del priority "$CN_PRIO" 2>/dev/null || true
    cn_set=failed
    log "cn_set: nft 集合没建成，退回把 CN 段写进 route-exclude-address"
  fi
  rm -f "$CN_NFT"
}

# 订阅不许指定出口网卡（ext-1030 第 14 条）：proxy-providers 里的节点一律不带
# interface-name / routing-mark。出站走哪张网卡由 tun 的 auto-detect-interface 决定；
# 订阅里写了 interface-name: rmnet_data0 这类值，连接就会绕开 TUN 的路由、Tailscale
# 的表 52，换网后还绑着旧网卡。两层做法：
#   1) 渲染结果里 proxy-providers 段（含 inline 的 payload）出现的这两个键直接删掉；
#   2) 每个 provider 的 override 补上 interface-name: "" 和 routing-mark: 0，
#      mihomo 下载回来的订阅正文（不经过这里）也会被清空。
# 顶层 proxies: 是模板自己写的（家里出口必须 interface-name: tailscale0），不动。
# 只认块写法 `    override:` 和单行 `{…}` 两种；列表项第一个键（`- interface-name:`）不处理。
strip_egress() {
  awk '
    function strip(s) {
      gsub(/,[ \t]*(interface-name|routing-mark):[ \t]*[^,}]*/, "", s)
      gsub(/(interface-name|routing-mark):[ \t]*[^,}]*,[ \t]*/, "", s)
      gsub(/(interface-name|routing-mark):[ \t]*[^,}]*/, "", s)
      return s
    }
    function close_prov() {
      if (prov && !ovr) print "    override: {interface-name: \"\", routing-mark: 0}"
      prov = 0; ovr = 0
    }
    /^[^ \t#]/ { if (insec) close_prov(); insec = ($0 ~ /^proxy-providers:/); print; next }
    !insec { print; next }
    /^[ \t]*(#|$)/ { print; next }
    /^  [^ \t#-][^:]*:[ \t]*$/ { close_prov(); prov = 1; print; next }
    prov && /^    override:[ \t]*$/ {
      print; print "      interface-name: \"\""; print "      routing-mark: 0"; ovr = 1; next
    }
    prov && /^    override:[ \t]*\{/ {
      line = strip($0); sub(/\{[ \t]*/, "{interface-name: \"\", routing-mark: 0, ", line)
      sub(/, *\}/, "}", line); print line; ovr = 1; next
    }
    /^[ \t]+(interface-name|routing-mark):/ { next }
    { print strip($0) }
    END { if (insec) close_prov() }
  ' "$1" > "$1.eg" && mv "$1.eg" "$1"
}

# 起核心前看它要用的端口和 TUN 名是不是已经被别的程序占了（ext-1030 第 16 条）。
# 自己上一份核心在这之前已经被 flush / enter_direct 停掉，所以这里看到的都算别人的。
# 被占时核心起来也只会立刻退出，那不是崩溃：不进崩溃计数、不 gaveup，停在直连等它让出来。
# 端口：external-controller 9999、dns.listen 53、两个 netinfo 入口 7894/7895；只看监听
# （TCP 0A、UDP 07），地址只认 127.0.0.1 / 0.0.0.0 / :: / ::ffff:127.0.0.1——dnsmasq 绑在
# 192.168.0.1:53 上不算冲突。CHILL_API_LAN=1 时 9999 绑 0.0.0.0，任何地址上的 9999 都算。
# 输出第一个被占的（tcp:9999 / udp:53 / tun:chill0），没有被占返回 1。
TUN_DEV=chill0
core_slots_busy() {
  if [ -e "$SYS_NET/$TUN_DEV" ]; then echo "tun:$TUN_DEV"; return 0; fi
  for _f in tcp tcp6 udp udp6; do
    [ -r "$CHILL_PROC/net/$_f" ] || continue
    awk -v proto="${_f%6}" -v lan="$CHILL_API_LAN" '
      NR == 1 { next }
      {
        split($2, a, ":"); addr = toupper(a[1]); port = toupper(a[2])
        if (proto == "tcp") { if ($4 != "0A") next } else { if ($4 != "07") next }
        if (proto == "tcp") { if (port != "270F" && port != "1ED6" && port != "1ED7") next }
        else { if (port != "0035") next }
        # 0.0.0.0 和 :: 都是全 0；::ffff:127.0.0.1 是 0…0FFFF0000 + 0100007F
        mine = 0
        if (addr == "0100007F" || addr ~ /^0+$/) mine = 1
        if (addr ~ /^0+FFFF00000100007F$/) mine = 1
        if (lan == "1" && port == "270F") mine = 1
        if (!mine) next
        n["270F"] = 9999; n["1ED6"] = 7894; n["1ED7"] = 7895; n["0035"] = 53
        print proto ":" n[port]; found = 1; exit
      }
      END { exit (found ? 0 : 1) }' "$CHILL_PROC/net/$_f" && return 0
  done
  return 1
}

# 被占：进直连并写清原因（port_busy / tun_busy），返回 0 让 run 跳过这一轮。
# 先等 CHILL_BUSY_RECHECK 秒再看一次：刚停掉的核心偶尔还没把 TUN 收回。
CHILL_BUSY_RECHECK="${CHILL_BUSY_RECHECK:-2}"
start_blocked() {
  _busy=$(core_slots_busy) || return 1
  sleep "$CHILL_BUSY_RECHECK"
  _busy=$(core_slots_busy) || return 1
  log "起核心前发现被占：${_busy}（别的程序在用，不算崩溃）"
  case "$_busy" in tun:*) outer_direct tun_busy ;; *) outer_direct port_busy ;; esac
  return 0
}

render() {
  mkdir -p "$RUN_DIR"
  [ -f "$TEMPLATE" ] || { log "render: 缺 template.yaml"; return 1; }
  [ -f "$CN_LIST" ] || { log "render: 缺 cn.list"; return 1; }

  # 地区 filter 必须在这里生成。忘了生成的话它们会是空串，四个地区组匹配不到任何
  # 节点，命中 empty-fallback: REJECT，表现为「代理全挂但配置校验通过」。
  build_filters || return 1

  if [ "$CHILL_API_LAN" = "1" ]; then CONTROLLER="0.0.0.0:9999"; else CONTROLLER="127.0.0.1:9999"; fi
  # 不在这里把 cn.list（9646 行，约 163KB）拼成一个 shell 变量：那样等下要把它
  # 整个塞进 awk 的 VAR=value 前缀，会撞上 exec 的 argv/envp 大小限制。
  # 2026-09-16 真机实测：ash 直接报 "Argument list too long"，render() 提前
  # 失败，chill.sh 于是一直卡在 render_failed 降级循环——这台设备第一次真正
  # 装订阅后才暴露，本地/干跑测试用的都是小样本 CN 列表，没有踩到这个门槛。
  # 改为让 awk 自己按文件路径读取并拼接，全程走文件 I/O，不受该限制。

  # snap1/snap2 已改为 type:file 静态快照（2026-09-16 核对实际数据后的修正，见
  # template.yaml 里的注释），不再需要 URL；SUB_URL 仍是唯一的 type:http。
  # CHILL_SECRET 同样会落进单引号 YAML 标量（template.yaml 的 secret: 字段），
  # 校验规则跟 SUB_URL 一样。SUB_URL2 是第二个 type:http（自建节点的 Clash 版订阅）。
  for v in SUB_URL SUB_URL2 CHILL_SECRET; do
    eval "val=\${$v:-}"
    case "$val" in
      *"'"*|*"
"*) log "render: ${v} 含单引号或换行，拒绝渲染"; return 1 ;;
    esac
  done

  # ⚠ 这里必须显式把 SUB_URL 传进 awk 子进程的环境，不能只做上面的校验就
  # 以为完了。chill.env 是普通变量赋值（不带 export），source 进来的变量不会
  # 自动出现在子进程的 ENVIRON 里；先前这里漏了这一项，导致 template.yaml 里
  # 的 ${SUB_URL} 永远不会被替换，会原样留在渲染结果里传给 mihomo。
  profile_vars "$(profile_effective)"
  DIRECT_DNS_EXTRA=$(direct_dns4)
  home_vars
  if [ -f "$CN_SET_MARK" ]; then _cn_routes=0; else _cn_routes=1; fi
  HC_INTERVAL="$HC_INTERVAL" KEEPALIVE="$KEEPALIVE" TCP_CONCURRENT="$TCP_CONCURRENT" \
  CONTROLLER="$CONTROLLER" SUB_URL="${SUB_URL:-}" SUB_URL2="${SUB_URL2:-}" \
  CHILL_SECRET="${CHILL_SECRET:-}" DIRECT_DNS_EXTRA="$DIRECT_DNS_EXTRA" \
  FILTER_UNION="${FILTER_UNION:-}" EXCLUDE_FILTER="${EXCLUDE_FILTER:-}" \
  FILTER_TW="${FILTER_TW:-}" FILTER_JP="${FILTER_JP:-}" \
  FILTER_SG="${FILTER_SG:-}" FILTER_US="${FILTER_US:-}" \
  HOME_ON="$HOME_ON" HOME_SERVER="$HOME_SERVER" HOME_PORT="$HOME_PORT" \
  HOME_PROBE_URL="$HOME_PROBE_URL" \
  awk -v cnlist="$CN_LIST" -v cnroutes="$_cn_routes" '
    # CN_CIDR 单独处理：值有 163KB 量级，不能走 ENVIRON（会撞 argv/envp 大小
    # 限制，见上面的中文注释）。-v 传的只是文件路径（几十字节），BEGIN 里
    # 自己按行读文件拼接，全程文件 I/O，没有大小限制。
    BEGIN {
      # 2026-09-16 真机实测：三元运算符跟字符串拼接混用在这台设备的 awk 实现
      # 里解析有问题——cn_cidr = (cond) ? a : b c 这种写法最终只会得到 "0"
      # （9647 行全部读到了，拼接结果却只有 1 个字符），懒得深究是不是运算符
      # 优先级的坑，改成显式 if/else 更稳妥，不依赖三元表达式在这个 awk 实现
      # 里的具体行为。
      # cnroutes=0：CN 段已由 nft 集合绕开（cn_set_up），这里留空。模板里 ${CN_CIDR} 后面
      # 不带逗号，有值时由这里补上，所以留空也不会渲染出「[,」。
      cn_cidr = ""; first = 1
      if (cnroutes == 1) {
        while ((getline cline < cnlist) > 0) {
          if (cline == "") continue
          if (first) { cn_cidr = cline; first = 0 }
          else { cn_cidr = cn_cidr ", " cline }
        }
        close(cnlist)
        if (!first) cn_cidr = cn_cidr ","
      }
    }
    {
      line = $0
      # 家里出口的行尾标签（#@home、#@home-media …）：标签在 HOME_ON 里才保留这行并去掉标签，
      # 不在（包括 HOME_ON 没传进来）就整行不要。先看原行，免得替换进来的值里碰巧有 #@home。
      if (match(line, /[ \t]*#@home(-[a-z]+)?[ \t]*$/)) {
        tag = substr(line, RSTART, RLENGTH)
        sub(/^[ \t]*#@/, "", tag); sub(/[ \t]*$/, "", tag)
        if (index(" " ENVIRON["HOME_ON"] " ", " " tag " ") == 0) next
        line = substr(line, 1, RSTART - 1)
      }
      while (match(line, /\$\{[A-Z_]+\}/)) {
        key = substr(line, RSTART + 2, RLENGTH - 3)
        # 同上：这台设备的 awk 三元运算符不可靠，这里也改用显式 if/else。
        if (key == "CN_CIDR") { val = cn_cidr } else { val = ENVIRON[key] }
        line = substr(line, 1, RSTART - 1) val substr(line, RSTART + RLENGTH)
      }
      print line
    }' "$TEMPLATE" > "$CONFIG.tmp" || return 1
  strip_egress "$CONFIG.tmp" || { rm -f "$CONFIG.tmp"; return 1; }

  # 绝对路径 -f：验证从任何工作目录都能通过
  if _t_out=$("$BIN" -t -d "$CHILL_DIR" -f "$CONFIG.tmp" 2>&1); then
    mv "$CONFIG.tmp" "$CONFIG"; chmod 600 "$CONFIG"
    RENDERED_DNS_EXTRA="$DIRECT_DNS_EXTRA"
    return 0
  fi
  # 第一行错误也写到 stderr：`chill.sh reload` 的调用方（u60d）拿它告诉用户为什么没开成
  _t_err=$(printf '%s\n' "$_t_out" | grep -i -m1 'error\|fail' | cut -c1-200)
  log "render: mihomo -t 未通过，保留旧配置：${_t_err}"
  [ -n "$_t_err" ] && echo "mihomo -t: $_t_err" >&2
  rm -f "$CONFIG.tmp"
  return 1
}

# ── 前置检查 ────────────────────────────────────────────────────────────────
rulesets_ok() {
  for f in cn_domain.mrs private_domain.mrs ai_domain.list; do
    [ -s "$CHILL_DIR/ruleset/$f" ] || return 1
  done
  return 0
}
wan_is_cellular() {
  ip route show default 2>/dev/null | grep -q 'dev rmnet_data0'
}

# ── 运行中的规则自愈 ────────────────────────────────────────────────────────
# mihomo 只在 TUN 启动时建 9000 段 ip rule 和 table 2022，被别人删了（重拨、原厂
# 重刷路由）不会自己补；check_rules_drift 故意不看自管区间，这里单独看。
# 不写死 sing-tun 规则的样子：核心起来后把自管区间（含 8998）照原样记下来，
# 之后每分钟比一次「快照里有、现在没有」。只看 v4：局域网 IPv6 关着。
# 绕行 8999 不算：网页随时增删（luyaz-core bypass_set），删一条不该重启核心；被外部删了下次启动补。
owned_rules() {
  ip rule show 2>/dev/null | awk -F: -v lo="$RULE_LO" -v hi="$RULE_HI" -v by="$BYPASS_PRIO" -v dp="$DIRECT_PRIO" '$1+0>=lo && $1+0<=hi && $1+0!=by && $1+0!=dp'
}
# 返回 1 = 缺了（快照里的规则不见了，或 table 2022 里没有 chill0 的路由）。
# 还没有像样的快照（TUN 规则刚起来）就现在记，这一轮算好。
tun_rules_ok() {
  # 「像样的快照」= 里面有 mihomo 自己的 9000 段规则。只认 lookup 2022 不够：我们自己的 8995
  # （fake-ip 进 TUN）也指向 2022，mihomo 的规则还没建好时拍下的快照会被当真，之后它们丢了也看不出来。
  if ! awk -F: -v t="lookup $TABLE" '$1+0 >= 9000 && index($0, t) { f = 1 } END { exit !f }' "$TUN_SNAP" 2>/dev/null; then
    owned_rules > "$TUN_SNAP"
    return 0
  fi
  owned_rules > /tmp/chill.tun.now
  _lost=$(missing_rules "$TUN_SNAP" /tmp/chill.tun.now)
  rm -f /tmp/chill.tun.now
  if [ -n "$_lost" ]; then
    log "TUN 规则不见了："
    printf '%s\n' "$_lost" | head -5 >> "$LOG" 2>/dev/null
    return 1
  fi
  ip route show table "$TABLE" 2>/dev/null | grep -q 'dev chill0' && return 0
  log "table $TABLE 里没有 chill0 的路由了"
  return 1
}
# 规则丢了：平稳重启核心重建（结构性修复，不算崩溃）。10 分钟内超过 HEAL_MAX 次
# 就回直连、走退避，免得每分钟重启一次。返回后调用方要 break。
tun_heal() {
  _hn=$(boot_now) || _hn=0
  if [ "$heal_t0" -lt 0 ] || [ "$_hn" -lt "$heal_t0" ] || [ $((_hn - heal_t0)) -gt "$CRASH_WINDOW" ]; then
    heal_n=0; heal_t0=$_hn
  fi
  heal_n=$((heal_n + 1))
  if [ "$heal_n" -gt "$HEAL_MAX" ]; then
    log "10 分钟内第 ${heal_n} 次规则丢失，回直连退避"
    enter_direct rules_lost
    direct_since=$_hn
    next_backoff
    return 0
  fi
  event "rules_lost -> restart"
  restart_core "$(profile_effective)"
}
# 运行中看 WAN（启动前那次 wan_is_cellular 之外）。输出 ok / none / other：
# none = 没有默认路由（蜂窝断了或正在重拨）：核心留着，回来接着用；
# other = 默认路由走了别的口（连上了别的 WAN）：调用方连续两次才回直连。
wan_now() {
  _w=$(ip route show default 2>/dev/null)
  if [ -z "$_w" ]; then echo none
  elif printf '%s\n' "$_w" | grep -q 'dev rmnet_data0'; then echo ok
  else echo other
  fi
}

# 直连状态：装 unreachable 路由，让持有 fake-ip 的客户端立刻失败重解析，
# 而不是静默超时等到 TTL 过期。
enter_direct() {
  reason="$1"
  restore_dns
  kill_core
  ip route add unreachable "$FAKE_IP_NET" 2>/dev/null || true
  event "$reason -> direct"
  write_state direct "$reason"
  log "进入直连：$reason"
  direct_why="$reason"
}

# 外层停在直连（1212-D5）：同一个原因只进一次。以前 gaveup / 暂停 / 缺规则集 / 没蜂窝 / 渲染失败
# 每 5–30 秒重调一次 enter_direct，每次扫一遍 /proc、重写状态文件、写一行日志（外层不截断日志），
# gaveup 跨重启，能这样空转好几天。enter_direct 是幂等的，少调不改语义；直连期间 AI 闸门的变化
# 由核心经 `chill.sh ai-gate` 推过来。起核心时清掉（run 里 direct_why=）。
outer_direct() {
  [ "${direct_why:-}" = "$1" ] && return 0
  enter_direct "$1"
}

# 外层一拍：不该起核心时停在直连，返回 0，要睡的秒数放进 hold；该往下走（退避、起核心）时返回 1。
# 外层每 12 拍截一次日志（内层每分钟截，外层以前不截）。
outer_hold() {
  hold=5
  outer_n=$(( ${outer_n:-0} + 1 ))
  [ $((outer_n % 12)) -eq 1 ] && truncate_log
  if ! woken; then
    # 定位唤醒租约在跑：关着、暂停、息屏都照开（放弃了的不开）。租约到期后回到原样；
    # 关着的那种由核心再 stop 一次，核心中途死掉也只是在这里停回直连
    if [ -f "$DISABLED" ]; then outer_direct disabled; return 0; fi
  fi
  if [ -f "$GAVEUP" ]; then outer_direct gaveup; return 0; fi
  if ! woken; then
    if manual_paused; then outer_direct paused; return 0; fi
    [ -e "$PAUSE_UNTIL" ] && rm -f "$PAUSE_UNTIL"
    if idle_paused; then outer_direct idle; return 0; fi
  fi
  if ! rulesets_ok; then outer_direct ruleset_missing; hold=30; return 0; fi
  if ! wan_is_cellular; then outer_direct captive_wan; hold=15; return 0; fi
  return 1
}

# ── 崩溃计数 / 退避 / 日志截断（提取出来是为了能被单测直接调用）───────────────

# 统一两条崩溃路径的计数。此前「启动即退出」那条没有窗口重置，累计 3 次就永久
# gaveup，哪怕两次间隔几小时——那不是设计要的「10 分钟内 3 次」。
# 返回 0 表示还可以再试，返回 1 表示已达上限、应进入 gaveup。
note_crash() {
  now=$(boot_now) || return 1
  if [ "$crash_t0" -lt 0 ] || [ "$now" -lt "$crash_t0" ] || [ $((now - crash_t0)) -gt "$CRASH_WINDOW" ]; then
    crash_n=0; crash_t0=$now
  fi
  crash_n=$((crash_n + 1))
  log "崩溃计数：窗口内第 ${crash_n} 次（上限 ${CRASH_MAX}）"
  [ "$crash_n" -lt "$CRASH_MAX" ]
}

# 连续降级时退避 2 / 5 / 15 分钟，避免反复重建 TUN 打断连接。
# 每档都 >= DWELL_SECONDS，所以「进入直连后至少驻留 120 秒再评估恢复」这条
# 由退避本身保证，不需要另设计时器。
next_backoff() {
  degrade_n=$((degrade_n + 1))
  case "$degrade_n" in
    1) _w=120 ;;
    2) _w=300 ;;
    *) _w=900 ;;
  esac
  [ "$_w" -lt "$DWELL_SECONDS" ] && _w="$DWELL_SECONDS"
  _bn=$(boot_now) || { backoff=unknown; return 1; }
  backoff=$((_bn + _w))
  log "降级第 ${degrade_n} 次，退避 ${_w} 秒"
}

# 平稳重启核心：记下模式、停核、清理，回到外层循环按新档位重新起（不计崩溃、不退避）。
restart_core() {
  save_mode
  event "restart -> $1"
  log "按档位 $1 重启核心"
  kill_core
  flush
}

# 温度降档（CHILL_TEMP_WARM 设了才有）。返回 0 = 已经重启核心，调用方要 break。
# core 温控的请求读进 h（hot/critical/空）。只用内建 read，每个 tick 不多开进程。
heat_req() {
  h=
  [ -f "$HEAT_REQ" ] && read -r h < "$HEAT_REQ"
  return 0
}

# $1 = 本机最高温（毫摄氏度），$2 = core 温控的请求（hot/critical/空）。
# 降档的理由有两个：自己的 CHILL_TEMP_WARM（默认不设）或 core 说热；两个都没了、再凉够 COOL_HOLD 才回档。
thermal_step() {
  case "${2:-}" in hot|critical) req=1 ;; *) req=0 ;; esac
  [ -n "$CHILL_TEMP_WARM" ] || [ "$req" = 1 ] || [ -f "$THERMAL_ECO" ] || return 1
  if [ ! -f "$THERMAL_ECO" ]; then
    cool_since=-1
    [ "$(profile_read)" = eco ] && return 1
    if [ "$req" = 0 ]; then
      [ "$1" -ge "$CHILL_TEMP_WARM" ] || return 1
    fi
    : > "$THERMAL_ECO"
    if [ "$req" = 1 ]; then event "warm core=$2 cpuss=$(( $1 / 1000 )) -> eco"
    else event "warm cpuss=$(( $1 / 1000 )) -> eco"; fi
    restart_core eco
    return 0
  fi
  if [ "$req" = 1 ]; then cool_since=-1; return 1; fi
  if [ -n "$CHILL_TEMP_WARM" ] && [ "$1" -ge $((CHILL_TEMP_WARM - TEMP_RECOVER_DELTA)) ]; then
    cool_since=-1; return 1
  fi
  now=$(boot_now) || return 1
  [ "${cool_since:--1}" -ge 0 ] && [ "$now" -ge "$cool_since" ] || { cool_since=$now; return 1; }
  [ $((now - cool_since)) -ge "$COOL_HOLD" ] || return 1
  rm -f "$THERMAL_ECO"; cool_since=-1
  event "cool cpuss=$(( $1 / 1000 )) -> $(profile_read)"
  restart_core "$(profile_read)"
  return 0
}

# §2 要求每 60 秒截断日志。不截断的话 /tmp 是内存盘，长期运行会把内存吃掉。
truncate_log() {
  [ -f "$LOG" ] || return 0
  sz=$(wc -c < "$LOG" 2>/dev/null || echo 0)
  [ "$sz" -le "$LOG_MAX_BYTES" ] && return 0
  # 原地覆盖，不 mv：mihomo 的输出是 >> 打开的，fd 一直指着这个 inode；换成新文件的话
  # 它接着往已删掉的旧文件里写，内存盘上的空间再也收不回来。O_APPEND 的写入总落在
  # 当前末尾，原地截短后它接着往新末尾写。tail 和 cat 之间写进来的几行会丢，和 mv 一样。
  tail -c "$((LOG_MAX_BYTES / 2))" "$LOG" > "$LOG.tmp" 2>/dev/null && cat "$LOG.tmp" > "$LOG" 2>/dev/null
  rm -f "$LOG.tmp"
}

# ── run：procd 实例命令 ─────────────────────────────────────────────────────
run() {
  trap 'log "收到 TERM/INT"; flush; exit 0' TERM INT

  flush
  ip rule show > "$RULES_BEFORE" 2>/dev/null
  ip -6 rule show >> "$RULES_BEFORE" 2>/dev/null

  started_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
  rules_drift=false; mem_pressure=false; bypass_stale_json='[]'
  crash_n=0; crash_t0=-1; backoff=0; direct_since=0; degrade_n=0; direct_why=""; outer_n=0
  heal_n=0; heal_t0=-1; reload_fail_n=0; reload_at=0

  while :; do
    # ---- 不该启动的情形，保持进程存活、停在直连（同一个原因只进一次）----
    if outer_hold; then sleep "$hold"; continue; fi
    if [ "$backoff" != 0 ]; then
      _rn=$(boot_now) || { sleep 5; continue; }
      [ "$backoff" = unknown ] && { next_backoff; sleep 5; continue; }
      [ "$_rn" -lt "$backoff" ] && { sleep 5; continue; }
      backoff=0
    fi
    # core 温控还要直连（critical）就不起核心：否则退避一到就起、一起又过热直连，反复断连接、反复发热
    heat_req
    if [ "$h" = critical ]; then sleep 15; continue; fi

    # ---- 启动核心 ----
    if start_blocked; then sleep 30; continue; fi
    cn_set_up
    render || { outer_direct render_failed; sleep 30; continue; }
    [ "$CHILL_API_LAN" = "1" ] && rebuild_api_guard
    ip route del unreachable "$FAKE_IP_NET" 2>/dev/null || true
    direct_why=""

    clock_arm
    # render() 刚按当前档位设过 GMP（eco = 2 核）
    if [ -n "$GMP" ]; then
      GOMAXPROCS="$GMP" "$BIN" -d "$CHILL_DIR" -f "$CONFIG" >> "$LOG" 2>&1 &
    else
      "$BIN" -d "$CHILL_DIR" -f "$CONFIG" >> "$LOG" 2>&1 &
    fi
    echo $! > "$CORE_PID"
    wait_core_ready "$(cat "$CORE_PID" 2>/dev/null)"
    [ $? -eq 1 ] && log "核心 ${CORE_READY_MAX} 秒内未就绪（API 或 dns.listen），照常继续"

    if ! kill -0 "$(cat "$CORE_PID" 2>/dev/null)" 2>/dev/null; then
      log "核心启动即退出"
      note_crash || : > "$GAVEUP"
      flush; sleep 5; continue
    fi

    net_tune_chill0

    # DNS 与绕行都要在核心确认可用之后才施加
    # dns.listen 不答就先不接管（接管了全屋 DNS 会断），状态写 running + dns_not_taken，
    # 监督循环每分钟再试（1212-D3，以前起核心时错过一次就一直不接管）。
    run_why=""
    if dns_answers; then apply_dns; else log "dns.listen 无应答，跳过 apply_dns"; run_why=dns_not_taken; fi
    apply_bypass
    restore_mode

    event "started -> running"
    write_state running "$run_why"
    direct_since=0; tick=0; wan_other=0; wan_was=$(ip route show default 2>/dev/null); dns_bad=0
    owned_rules > "$TUN_SNAP"

    # ---- 监督循环 ----
    while :; do
      # One process per tick instead of five: a background sleep plus wait,
      # which a signal interrupts at once, so the TERM trap still fires
      # immediately (a foreground sleep would hold it for up to 5 s).
      sleep 5 & wait $!
      tick=$((tick+5))

      # 要换档位（进出 eco）：平稳重启核心。必须在下面「子进程消失」之前处理，
      # 否则自己杀掉的核心会被记成一次崩溃，攒三次就 gaveup。
      if [ -f "$RESTART_FLAG" ]; then
        rm -f "$RESTART_FLAG"
        restart_core "$(profile_effective)"
        break
      fi

      if ! woken; then
        # 唤醒租约到期（或被核心删掉）后回到原样
        if [ -f "$DISABLED" ]; then enter_direct disabled; break; fi
        if manual_paused; then enter_direct paused; break; fi

        # 息屏暂停：停核心回直连（不算崩溃：在「子进程消失」之前处理），外层循环等租约到期
        if idle_paused; then
          enter_direct idle
          break
        fi
      fi

      if ! kill -0 "$(cat "$CORE_PID" 2>/dev/null)" 2>/dev/null; then
        log "子进程消失"
        flush
        note_crash || { : > "$GAVEUP"; enter_direct gaveup; }
        break
      fi

      # 热重载失败过（这个进程或 `chill.sh reload`）：每拍（5 秒）都看，先把模式恢复了，下面的
      # save_mode 和核心（每 10 分钟记一次 mihomo 的模式）才不会把模板默认的 rule 记成用户选的（1212-D1）
      if [ -e "$RELOAD_DIRTY" ]; then rm -f "$RELOAD_DIRTY"; restore_mode; fi

      [ "$tick" -lt 60 ] && continue
      tick=0

      truncate_log
      dns_take_tick
      ai_gate_tick

      # API 连续 2 次失败按崩溃处理。**必须计数**：此前这条路径只 flush 后
      # break，crash_n 不增，于是核心卡死时永远不会 gaveup，会无限重启。
      if ! api_alive; then
        sleep 3
        if ! api_alive; then
          log "API 连续 2 次无响应，按崩溃处理"
          flush
          note_crash || { : > "$GAVEUP"; enter_direct gaveup; }
          break
        fi
      fi
      # dns.listen 也要活着（1212-D3）：探的网域由模板指定走 fake-ip（dns_answers），mihomo 本地
      # 就答，不靠上游，弱网、断网都不影响。连着两分钟（各再隔 3 秒复查一次）都不答才按崩溃处理，同一套计数。
      if ! dns_answers && { sleep 3; ! dns_answers; }; then
        dns_bad=$((dns_bad + 1))
        log "dns.listen 无应答（连续第 ${dns_bad} 分钟）"
        if [ "$dns_bad" -ge 2 ]; then
          log "dns.listen 连续 2 分钟无应答，按崩溃处理"
          flush
          note_crash || { : > "$GAVEUP"; enter_direct gaveup; }
          break
        fi
      else
        dns_bad=0
      fi

      t=$(max_temp)
      heat_req
      if [ "$t" -ge "$CHILL_TEMP_HOT" ] || [ "$h" = critical ]; then
        enter_direct overheat
        direct_since=$(boot_now) || direct_since=0
        next_backoff
        break
      fi
      thermal_step "$t" "$h" && break
      save_mode

      # 低内存先归因：只有核心自己 RSS 超标才停，否则只标 mem_pressure。
      # 停核这条同样要走 next_backoff，否则外层立刻重启核心、陷入快速起停循环。
      rss=$(core_rss_kb); avail=$(mem_avail_mb)
      if [ "$avail" -lt "$MEM_AVAIL_MIN" ]; then
        if [ "$rss" -gt "$CHILL_CORE_RSS_MAX" ]; then
          enter_direct lowmem
          direct_since=$(boot_now) || direct_since=0
          next_backoff
          break
        else
          mem_pressure=true; log "内存紧张但核心 RSS ${rss}kB 未超标，仅标记"
        fi
      else
        mem_pressure=false
      fi

      # 默认路由换了别的口：连续两次（约 2 分钟）才回直连；没有默认路由是蜂窝断了
      # 或在重拨，核心留着。
      case $(wan_now) in
        other)
          wan_other=$((wan_other + 1))
          if [ "$wan_other" -ge 2 ]; then enter_direct captive_wan; break; fi ;;
        *) wan_other=0 ;;
      esac
      # 重拨了（默认路由的口或源地址变了）：记一笔；规则下面照常查。
      _wn=$(ip route show default 2>/dev/null)
      if [ -n "$_wn" ] && [ "$_wn" != "$wan_was" ]; then
        [ -n "$wan_was" ] && event "wan_changed -> check"
        wan_was=$_wn
      fi
      if ! tun_rules_ok; then tun_heal; break; fi

      # 段外漂移只记录、不自动处理（T3）。注意比的是自管区间**之外**，
      # 用来发现我们是否误删了别人的规则；段内被清空属正常降级，不是漂移。
      check_rules_drift

      # 运营商 DNS 变了（换卡、重新拨号）就热重载，让直连用上新的。拿不到 v4 时
      # （断网中）不动，留着上次的。失败了退避再试（dns_reload_tick）。
      dns_reload_tick
      clock_tick

      write_state running "$run_why"
    done
  done
}

# CHILL_API_LAN=1 时限制 :9999 的来源。fw3 不管 nft 表，所以这张表不会被 reload 冲掉。
rebuild_api_guard() {
  nft delete table inet chill 2>/dev/null || true
  allow=""
  for one in $CHILL_API_ALLOW_IP; do allow="$allow $one,"; done
  nft -f - <<EOF 2>/dev/null || log "rebuild_api_guard 失败"
table inet chill {
  chain input {
    type filter hook input priority -5;
    tcp dport 9999 iifname { "lo", "tailscale0" } accept
    $( [ -n "$allow" ] && echo "tcp dport 9999 ip saddr { ${allow%,} } accept" )
    tcp dport 9999 drop
  }
}
EOF
}

# ─────────────────────────────────────────────────────────────────────────────
# 可测性开关：单测用 `CHILL_LIB_ONLY=1 . ./chill.sh` 只加载函数、不执行子命令。
# 没有它就没法对内部函数做离线单测——source 一下就会掉进下面的 case 里。
# return 在非 source 上下文不合法，所以用 `|| exit 0` 兜底。
if [ "${CHILL_LIB_ONLY:-0}" = "1" ]; then
  return 0 2>/dev/null || exit 0
fi

case "${1:-}" in
  run)     run ;;
  flush)   flush ;;
  restore-dns-if-orphan) restore_dns_if_orphan ;;
  status)  cat "$STATE" 2>/dev/null || echo '{"state":"unknown"}' ;;
  start)   rm -f "$DISABLED" "$GAVEUP"; /etc/init.d/chill start ;;
  stop)
    : > "$DISABLED"
    /etc/init.d/chill stop
    mark_stopped
    # 总开关停机后 unreachable 路由保留 5 分钟再删，让客户端尽快重解析而不是静默超时
    (sleep 300; ip route del unreachable "$FAKE_IP_NET" 2>/dev/null) >/dev/null 2>&1 &
    ;;
  restart) /etc/init.d/chill restart ;;
  validate)
    # ship 转正前用：拿这台设备自己的 chill.env、cn.list 渲染给定模板并 mihomo -t。
    # 渲染结果含订阅地址，只放临时目录，用完就删；不碰正在用的配置和服务。
    [ -f "${2:-}" ] || { echo "validate: 没有模板 ${2:-}" >&2; exit 2; }
    TEMPLATE=$2
    RUN_DIR=/tmp/chill-validate.$$
    CONFIG=$RUN_DIR/config.yaml
    trap 'rm -rf "$RUN_DIR"' EXIT
    (umask 077; mkdir -p "$RUN_DIR") || exit 2
    render
    exit $?
    ;;
  reload)
    # 要返回正确的退出码：调用方（脚本、u60d）凭它判断 reload 成没成。
    # mihomo 的 /configs 只认 PUT 且必须带 {"path": ...}（真机验证：空 body 400，带 path 204）。
    if do_reload; then
      echo "reloaded"
    else
      echo "reload 失败（配置未通过校验时会保留旧配置）" >&2
      exit 1
    fi
    ;;
  profile)
    if [ -z "${2:-}" ]; then
      echo "$(profile_read) $(profile_effective)"
      exit 0
    fi
    case "$2" in eco|standard|perf) ;; *) echo "档位只能是 eco / standard / perf" >&2; exit 2 ;; esac
    old=$(profile_effective)
    if [ "$2" = standard ]; then rm -f "$PROFILE_FILE"; else echo "$2" > "$PROFILE_FILE"; fi
    new=$(profile_effective)
    state_profile_now
    if [ "$old" = "$new" ]; then echo "档位 $2（实际 ${new}，不用动核心）"; exit 0; fi
    if ! grep -q '"state":"running"' "$STATE" 2>/dev/null; then
      echo "档位 $2（核心没在跑，下次启动生效）"; exit 0
    fi
    profile_vars "$old"; g_old=$GMP
    profile_vars "$new"; g_new=$GMP
    if [ "$g_old" != "$g_new" ]; then
      : > "$RESTART_FLAG"
      echo "档位 ${2}：重启核心（约 10 秒）"
    elif do_reload; then
      event "reload -> $new"
      echo "档位 ${2}：已热重载"
    else
      echo "档位 ${2}：热重载失败，核心仍按原配置运行" >&2
      exit 1
    fi
    ;;
  pause)
    m="${2:-30}"
    pause_for "$m" || { echo "暂停失败：分钟需为 0–10080，且开机时钟必须可读" >&2; exit 1; }
    echo "已暂停 ${m} 分钟"
    ;;
  safe-start)
    # 2026-09-16 真机实测踩到的缺口：start 子命令会先清 disabled/gaveup，
    # safe-start 原来没有——上一轮 safe-start 的 5 分钟死人开关到期后正确地
    # 设置了 disabled 并停止，但重新 safe-start 时这个文件还在，新实例一起来
    # 就立刻卡在「已关闭」，连 render 都不会尝试。safe-start 本该是「重新开始
    # 一轮全新验证」的入口，语义上就该跟 start 一样先清场。
    rm -f "$DISABLED" "$GAVEUP"
    # 2026-09-16 真机实测踩到的第二个缺口，比上面那个更严重：每次 safe-start
    # 都会独立起一个 300 秒计时器，旧的从来不会被取消。当天连续调了几次
    # safe-start 调试，旧计时器在我 confirm 之前就先到期检查了 confirmed、
    # 发现还不存在，直接把刚激活、工作正常的核心关掉了——confirm 晚到没用，
    # 因为检查只做一次。记录死人开关自己的 pid，下次 safe-start 前先杀掉上一个。
    [ -f "$CHILL_DIR/deadman.pid" ] && kill "$(cat "$CHILL_DIR/deadman.pid")" 2>/dev/null
    /etc/init.d/chill start
    # 首装保险：5 分钟内没 confirm 就自动关掉，避免把自己锁在外面
    ( sleep 300; [ -f "$CHILL_DIR/confirmed" ] || { : > "$DISABLED"; /etc/init.d/chill stop; } ) \
      >/dev/null 2>&1 &
    echo $! > "$CHILL_DIR/deadman.pid"
    echo "safe-start：5 分钟内请执行 chill.sh confirm"
    ;;
  confirm)
    : > "$CHILL_DIR/confirmed"
    # 主动杀掉挂起的死人开关，不被动等它自己去查文件——更快、更确定，
    # 不依赖它的 sleep 恰好在 confirmed 写入之后才醒来检查。
    [ -f "$CHILL_DIR/deadman.pid" ] && kill "$(cat "$CHILL_DIR/deadman.pid")" 2>/dev/null
    echo "已确认"
    ;;
  mode-sync)
    # 核心改了出口模式后叫（ops::chill::mode_sync_soon）：不等监督循环下一分钟。核心没在跑就什么都不做。
    grep -q '"state":"running"' "$STATE" 2>/dev/null && mode_sync
    exit 0
    ;;
  ai-gate)
    # 核心（engines/chill_ai_gate.rs）用：on = 封、off = 放；status 打印 blocked / open。
    case "${2:-}" in
      on|off) if ai_gate_write "$2"; then dnsmasq_restart; echo changed; else echo same; fi ;;
      boot) ai_gate_boot ;;
      status) [ -e "$AI_BLOCK" ] && echo blocked || echo open ;;
      *) echo "usage: $0 ai-gate {on|off|status|boot}" >&2; exit 2 ;;
    esac
    ;;
  *) echo "usage: $0 {run|start|stop|restart|reload|status|flush|pause <min>|safe-start|confirm|profile [eco|standard|perf]|mode-sync|ai-gate on|off|status|boot}"; exit 1 ;;
esac
