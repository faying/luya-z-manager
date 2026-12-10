# 界面术语表 / UI glossary

> Maintainer notes, Chinese only.

> L2 第 0 阶段 2026-10-01 定稿（用户定 4 条 + 外部评审）。以后新加界面文字先在这里加词。
> 设计稿：`docs/designs/ui-english.md`（不公开）。措辞规则见 `docs/DESIGN.md` §1 第 6 条，首页结论表和长度预算见 §4。

触屏、管理网页、后台（核心 luyaz-core、哨兵 luyaz-sentinel；文中核心 = 核心，agent、guard 已退役）的英文都以本表为准。同一个东西只有一个英文叫法；提示里点名页面时，用的页名必须和本表一模一样。

宽度是用真机字体 Nunito（正文 600、粗体 700）按实际字号量的；触屏 render 测试最后按像素确认。

## 1. 底栏标签（14 号，每个 ≤60px）

| 中文 | English | 宽 |
|---|---|---|
| 首页 | Home | 37 |
| 蜂窝 | Cellular | 50 |
| Wi-Fi | Wi-Fi | 35 |
| 出口 | Route | 38 |
| 系统 | System | 47 |

## 2. 页名（触屏二级页标题，网页菜单）

页名是专名，和网页菜单一样用 Title Case（10-01 定）；其余文字照句首大写。

| 中文 | 触屏 | 网页菜单（现有） |
|---|---|---|
| 短信 | SMS | SMS |
| 短信详情 | Message | — |
| 小区信息 | Cell Info | — |
| 锁频 | Band Lock | Band Lock |
| 测速 | Speed Test | Speed Test |
| SIM 与 eSIM | SIM & eSIM | SIM / PIN、eSIM（两页） |
| 性能测试 | Performance Test | — |
| Tailscale | Tailscale | Tailscale |
| 健康与告警 | Health & Alerts | Health、Alerts（两页） |
| 运营商选择 | Network Operator | Mobile Network |
| 情景 | Scenarios | Scenarios |
| APN | APN | APN |
| 详情 | Details | — |
| 网络诊断 | Diagnose | Diagnose |
| 摆放模式 | Placement | — |
| 管理网页 | web admin（句中小写，单独作标签时 Web admin） | — |
| CHILL | CHILL | CHILL |
| 节点 | Nodes | — |
| 规则 → 节点 | Rules → Nodes | — |

## 3. 通用名词

| 中文 | English | 说明 |
|---|---|---|
| 管理后台 | Admin backend | 短信等挤的地方写 Admin |
| 数据服务 | Data service | 网页已在用 |
| 触屏界面 | Screen UI | 网页现写 Touch screen UI，R8 合并时改齐 |
| 原厂界面 | stock UI | |
| 屏幕守护（luyaz-sentinel） | Screen supervisor | doctor 用 |
| 看门狗 | watchdog | Wi-Fi watchdog |
| 网络模式 | Network mode | 设置值 Auto / 5G only… 见 §7 |
| 移动数据 | Mobile data | |
| 数据漫游 | Data roaming | |
| 载波 / 载波聚合 | carrier / CA | |
| 锚点（5G NSA 的 4G） | anchor | |
| 告警短信 | alert SMS | 复数 alert texts |
| 漫游权限（套餐） | plan | 能不能漫游是套餐/运营商的事，不说 SIM |

## 4. 首页大字（状态词，24 粗，≤150px）

以核心 `crates/luyaz-core/src/project/screen.rs` 为准；中文不动，英文只写状态词，原因交给右栏和提示行。

| story.state | 中文 | English | 宽 | 色调 |
|---|---|---|---|---|
| ok | 顺畅 | All good | 101 | ok |
| weak / noise / crowd / narrow / limit | 慢：X | Slow | 58 | warn |
| nosvc | 无服务 | No service | 118 | bad |
| sos | 只能紧急呼叫 | SOS only | 106 | bad |
| nodata | 没连上网 | Offline | 81 | bad |
| stall | 连上了但不通 | No traffic | 约 110 | bad |
| hot | 慢：过热限速 | Slow | 58 | warn |
| only2g / only3g | 只有 2G / 只有 3G | 2G only / 3G only | 90 | warn |
| nosim | 无 SIM | No SIM | 82 | bad |
| airplane | 移动网络已关 | Airplane | 99 | 中性 |
| （读取中） | 读取中… | Loading… | 91 + … | 中性 |
| （核心掉线，触屏自己写） | 读不到数据 | No update | 119 | 中性 |

## 5. 首页提示行（13 号，≤2 行，按 ≤540px 算）

中文里原有 5 条指错页（「锁频」「功能 → eSIM」），10-01 第 1 阶段已改成「蜂窝」。

| 情况 | 中文（现有） | English | 宽 |
|---|---|---|---|
| nosim | 插卡，或在「蜂窝 → SIM 与 eSIM」启用 | Insert a SIM, or enable an eSIM profile in SIM & eSIM | 311 |
| airplane | 飞行模式开着，去管理网页关掉 | Turn off airplane mode in the web admin | 243 |
| sos，漫游 | 没注册上：卡要开漫游，或换当地卡 | Ask your carrier to enable roaming, or use a local SIM | 320 |
| sos，本地 | 没注册上：欠费、停机，或这里没这家的网 | Check your balance or line status; this carrier may have no coverage here | 438 |
| nosvc，制式被限定 | 正在搜网；制式被限定，去「蜂窝」改回自动 | Searching; set network mode to Auto in Cellular | 290 |
| nosvc | 正在搜网，换个位置试试 | Searching; try another spot | 约 170 |
| nodata，数据关 | 移动数据关着：去「蜂窝」打开 | Turn on mobile data in Cellular | 184 |
| nodata，漫游关 | 数据漫游关着：去「蜂窝」打开，卡也要开通 | Turn on data roaming in Cellular; your plan must allow it too | 358 |
| nodata，刚换网在拨号 | 正在拨号，换网后要半分钟左右；一直不通多半是卡在这家网络没开漫游 | Connecting, ~30 s after a network change; if stuck, your plan may not roam here | 478 |
| nodata，漫游中 | 数据没拨上：看「蜂窝」里数据漫游开没开，卡也要开通 | Check data roaming in Cellular; your plan must allow it too | 约 350 |
| nodata，本地 | 数据没拨上：查流量开关、APN 或欠费 | Check mobile data, APN, or your balance | 245 |
| stall | 有信号、已拨号，但 30 秒没收到任何数据 | Signal and data are up, but nothing came back for 30 s | 约 370 |
| hot | 机身太热，固件在限速，凉下来自动恢复 | Too hot; speed limited until it cools | 约 240 |
| limit | 运营商限到 {} Mbps，换位置没用 | Carrier caps speed at {} Mbps; moving won't help | 311 |
| weak（有 RSRP） | RSRP {}：离基站远，靠窗通常好些 | Weak signal, RSRP {} dBm; try near a window | ≤349 |
| weak | 离基站远，靠窗通常好些 | Weak signal; try near a window | |
| noise | SINR {}：杂波多，挪个位置或换个朝向 | Noisy signal, SINR {} dB; move or rotate the device | ≤363 |
| crowd | RSRQ {}：人多抢网，换位置帮助不大 | Cell busy, RSRQ {} dB; moving won't help much | ≤350 |
| only2g / only3g，被限定 | 制式被限定只用 2G（3G），去「蜂窝」改回 | Network mode is 2G (3G) only; set it to Auto in Cellular | 304 |
| only2g | 上网会非常慢，附近可能没有 4G/5G | Very slow; probably no 4G/5G nearby | 229 |
| only3g | 能上网但较慢，附近可能没有 4G/5G | Online but slow; probably no 4G/5G nearby | 262 |
| narrow | 这里只给了 1 条 {} MHz | Only one {} MHz carrier here | 176 |
| ok，限定只用 4G | 制式限定只用 4G，去「蜂窝」改回 | Network mode is 4G only; set it to Auto in Cellular | 304 |
| （漫游时附加） | ；漫游中 | ; roaming | |
| 核心掉线（触屏顶行） | 数据服务掉线 · 数字停在 hh:mm | Data service offline · last update 14:32 | 235 |

## 6. 首页右栏、顶行、顶栏

| 位置 | 中文 | English | 宽 / 上限 |
|---|---|---|---|
| 信号词（17 粗） | 弱 / 中 / 强 | Weak / Fair / Strong | ≤56 / 120 |
| 干扰 · 负载（12） | 干扰大/中/小 · 负载高/正常 | Noise high/mid/low · Load high/normal | ≤143 / 150 |
| 带宽 | 带宽很宽 / 充足 / 一般 / 偏窄 | Very wide / Wide / Fair / Narrow | |
| 载波 | 4G 锚点 + 5G，N 条载波 | 4G anchor + 5G, N carriers | 144 |
| 载波 | N 条载波聚合 / 单载波 | N-carrier CA / Single carrier（NSA 只有 1 条时写 1 carrier） | |
| 限速 | 无 / 有 / — | none / capped / — | 接在 Cap 后面 |
| 载波 | 这个制式没有载波聚合 | No CA on this network | 127 |
| 载波（蜂窝页） | 激活 2/3 / 无聚合 / 没连上基站 | Active 2/3 / No CA / No cell | |
| 顶行地点 | 本地 | Local | |
| 顶行地点 | 漫游 | Roaming | 52 |
| 顶行地点 | 漫游到 X | Roaming on X | 「Roaming on Chunghwa Telecom」187 |
| 顶行运营商缺省 | 未注册 | Not registered | 82 |
| 顶行制式 | 5G NSA · 4G 锚点 | 5G NSA · 4G anchor | 整行最长例 236 / 292 |
| 顶栏制式词（13 粗） | 无服务 | No svc | 43（上限：不超过 5G UW 46） |
| 顶栏制式词 | SOS、5G、5G-A、5G UC、5G UW、5G+、4G+、LTE | 原样 | 最宽 5G UW 46 |

## 7. 网络模式取值（核心 `net_select_word`）

| 中文 | English |
|---|---|
| 自动 | Auto |
| 只用 5G SA | 5G SA only |
| 只用 5G NSA | 5G NSA only |
| 只用 5G | 5G only |
| 只用 4G | 4G only |
| 只用 3G | 3G only |
| 只用 3G 和 2G | 3G & 2G only |
| 只用 2G | 2G only |
| 只用 TD-SCDMA | TD-SCDMA only |
| 限定了制式 | Restricted |

## 8. 运营商英文名

规则（设计评审决定 13）：用简短通用名，去掉 Co., Ltd.；运营商表（`crates/luyaz-api/src/netinfo.rs`）里没有的，显示网络广播名原样。核心的 4 家必须和 agent 一字不差（跨仓库测试比对）。

| MCC-MNC | 中文 | English |
|---|---|---|
| 460-00/02/04/07/08 | 中国移动 | China Mobile |
| 460-01/06/09 | 中国联通 | China Unicom |
| 460-03/05/11 | 中国电信 | China Telecom |
| 460-15 | 中国广电 | China Broadnet |
| 454-03/04 | 3 香港 | 3 HK |
| 454-12/13 | 中国移动香港 | China Mobile HK |
| 454-07 | 中国联通香港 | China Unicom HK |
| 455-00 | SmarTone 澳门 | SmarTone Macau |
| 455-02/07 | 中国电信澳门 | China Telecom Macau |
| 455-03/05 | 3 澳门 | 3 Macau |
| 466-01/05 | 远传电信 | FarEasTone |
| 466-11/92 | 中华电信 | Chunghwa Telecom |
| 466-89/93/97 | 台湾大哥大 | Taiwan Mobile |
| 440-11 | 楽天モバイル | Rakuten Mobile |

表里其余的（csl、SmarTone、CTM、NTT docomo、SoftBank、au (KDDI)、SK Telecom、KT、LG U+、Singtel、M1、StarHub、SIMBA、AT&T、T-Mobile、Verizon、Telus、Bell、Rogers、O2 UK、Vodafone UK、Three UK、EE、Vodafone NL、KPN、Odido、Orange、SFR、Free、Bouygues、Telekom、Vodafone DE、O2 DE、AIS、True、dtac、Maxis、CelcomDigi、U Mobile、Telstra、Optus、Vodafone AU）本来就是英文，原样用。

## 9. 告警短信（`crates/luyaz-alerts/src/sms.rs` `sms_text()`，英文模式）

格式 `[Luya-Z] <正文> (<日 月 时:分>)`，整条纯 ASCII、≤70 字符（评审 R7）；句末不加句号，几层意思用 `;` 连。时间写 `01 Oct 14:32`（`date '+%d %b %H:%M'`，定宽，10-01 定）。下表「长」是整条长度，含末尾 `#999` 短码（10-15 前缀改成 `[Luya-Z]` 后重算）。

| kind | 中文（现有） | English 整条 | 长 |
|---|---|---|---|
| wifi-takeover | 管理后台没反应了。为了让你能上网，已自动打开U60的Wi-Fi。不用管。 | [Luya-Z] Admin down; Wi-Fi turned on; no action (01 Oct 14:32) | 66 |
| wifi-restore-failed | 想自动打开U60的Wi-Fi没成功，还在重试。如果手机连不上U60，请重启它。 | [Luya-Z] Wi-Fi won't start; retrying; stuck? Reboot (01 Oct 14:32) | 70 |
| agent-silent | 管理后台超过5分钟没反应。上网一般不受影响；Wi-Fi要是关着，会自动打开。 | [Luya-Z] Admin silent 5+ min; internet usually fine (01 Oct 14:32) | 70 |
| agent-hung | 管理后台卡住了，已强制重启。不用管。 | [Luya-Z] Admin hung; force-restarted; no action (01 Oct 14:32) | 66 |
| agent-crash | 管理后台意外退出，已自动重启。不用管。 | [Luya-Z] Admin crashed; restarted; no action needed (01 Oct 14:32) | 70 |
| core-crash（旧 core-crash） | 屏幕的数据服务意外退出，已自动重启。不用管。 | [Luya-Z] Data service crashed; restarted; no action (01 Oct 14:32) | 70 |
| core-degraded | 屏幕的数据服务超过5分钟不正常，管理后台已改用备用方式读数据。上网不受影响。 | [Luya-Z] Data service down 5+ min; fallback; net OK (01 Oct 14:32) | 70 |
| ui-crash | 屏幕界面闪退了，已自动重新打开。不用管。 | [Luya-Z] Screen UI crashed; reopened; no action (01 Oct 14:32) | 66 |
| ui-gave-up | 屏幕界面连续打不开，已换成原厂界面，上网不受影响。长按屏幕右下角3秒可换回。 | [Luya-Z] Stock UI on; hold bottom-right 3s to undo (01 Oct 14:32) | 69 |
| sms-test | 这是测试短信。收到了，说明告警短信能正常发到你手机。 | [Luya-Z] Test SMS: alert texts reach your phone (01 Oct 14:32) | 66 |
| 其他 | 有新告警（kind），请到管理网页「系统→告警」查看。 | [Luya-Z] Alert <kind>; see Alerts on web (01 Oct 14:32) | kind 截到 17 字，最长 70（含 `#999`） |

为了压进 70 字，英文比中文少说了的：agent-silent 没写「Wi-Fi 关着会自动打开」（真打开时另有 wifi-takeover 短信）；ui-gave-up 没写「上网不受影响」，「屏幕界面打不开」由 Stock UI on 带出。

## 10. 网络诊断（原 `crates/luyaz-netwatch`，现 `crates/luyaz-netwatch` 的 `diagnose.rs`；10-02 ER4；触屏 T4 10-02 已做，网页 T5 用同一套词）

主句（状态块大字）和一个动作，按层序取第一个「差」，没有就取第一个「疑点」；推断类写「疑似」。

| 层 | 主句 | English | 动作 | English |
|---|---|---|---|---|
| wifi | Wi-Fi 信号差 | Poor Wi-Fi | 靠近一点，或换个频段 | Move closer, or switch Wi-Fi band |
| sim（没卡、PIN、PUK） | 行内原文：没有 SIM 卡 / SIM 卡要输入 PIN / SIM 卡被 PUK 锁住 | No SIM card / SIM needs its PIN / SIM locked (PUK) | — | — |
| sim（eSIM 通道占满，疑点） | eSIM 通道占满 | eSIM channels all taken | 切换 profile 前先重启设备 | Restart the device before switching profiles |
| signal | 信号弱 / 干扰大 / 信号一般 | Weak signal / Noisy signal / Fair signal | 固定位置时用摆放模式；在路上只能等 | Use Placement if you're staying put; on the move, wait |
| signal（载波窄） | 这里只给了窄载波 | Narrow carrier here | 换个地方试试 | Try another spot |
| signal（无服务等） | 核心大字原文 | core headline_en | — | — |
| limit | 运营商限速 | Carrier speed cap | 找运营商 | Ask your carrier |
| bearer | 数据连接没建立 | Data connection is down | 看看数据开关和 APN | Check mobile data and the APN |
| bearer（rp_filter，疑点） | 回包可能被丢 | Replies may be dropped | 多出口时 rp_filter 要是 0 或 2 | With several ways out, rp_filter should be 0 or 2 |
| link | 蜂窝链路不稳 | Cellular link unstable | 过几分钟再试，或换个地方 | Try again in a few minutes, or move |
| dns | 域名解析有问题 | DNS problem | 过几分钟再试；还不行就重启设备 | Try again in a few minutes; if it stays, restart the device |
| e2e | 外网不通 | Internet unreachable | 过几分钟再试，或换个地方 | Try again in a few minutes, or move |
| clock（疑点） | 设备时间可能不准 | Device clock may be off | HTTPS 网站打不开时，先等时间同步 | If HTTPS sites fail, wait for the clock to sync |
| crowd | 疑似基站拥挤 | Cell likely busy | 过几分钟再试，或换个地方 | Try again in a few minutes, or move |
| proxy | 代理节点慢或不通 | Proxy node slow or down | 换节点 | Switch node |
| （全部正常） | 没查到问题 | No problem found | 可能是对方网站慢；也可以加测速度 | The site itself may be slow; you can also add a speed test |
| （等了 120 s） | 测不了：正在搜网 / 正在选网 / 正在测速 / 正在检查网络 | Can't check: Searching for networks / Registering on a network / Speed test running / Checking the connection | — | — |

第二版的层（`docs/designs/deep-diag-v2.md`）行内的词：
- sim：已就绪 Ready（不是能查的 eUICC 时只显示、不计入 N/M）· 已就绪 · eSIM 通道空闲 Ready · eSIM channel free · 已就绪 · eSIM 正在操作，没查通道 Ready · eSIM busy, channels not checked · eSIM 通道占满，切换 profile 会失败 eSIM channels all taken; switching profiles will fail · SIM 卡还没就绪 SIM not ready yet · 读不到 SIM 卡状态 SIM state unreadable。
- bearer：已连上 · rmnet_data0 Connected · rmnet_data0 · 没拨上号 Not connected · 拨上了，但没有地址 Connected, but no address · 没有默认路由 No default route · 读不到数据连接 Data connection unreadable · rmnet_data0 · rp_filter=1，有 N 个出口，回包可能被丢 rp_filter=1 with N ways out: replies may be dropped。
- dns：设备 DNS 24 ms · 运营商 DNS 能答 / 没答 / 没测 Device DNS 24 ms · carrier DNS answers / not answering / not checked · 设备的 DNS 坏了 · 运营商 DNS 能答 The device's DNS is broken · carrier DNS answers · DNS 不通 DNS not answering · 设备的 DNS 没回应 The device's DNS is not answering · 设备的 DNS 只答了 1/2 The device's DNS answered 1/2；只有运营商那边时后面接 Finding 的 `reason` 原文。
- e2e：HTTP 有回应 HTTP replied · 检测目标没回应 Probe targets did not reply · 没测成 Not checked，后面都接 ` · <reason>`（Finding 的 `NetworkEvidence.reason` 原文，和连通性证据页一致）。有 HTTPS 结果时（10-23）：能上网 · HTTPS 已验证 N 家 Online · HTTPS verified with N · 能连上，但加密网站都打不开（可能要网页登录或被拦截）Reachable, but no HTTPS site opens (a sign-in page or interception?) · 能连上，但网站证书校验不过（设备时间不对或被拦截）Reachable, but site certificates do not verify (wrong clock or interception?)。
- clock：已核对 Verified · 估算的，没核对 Estimated, not verified（只给值，不下结论）· 时间证据过期了 / 设备时间被改过 / 设备时间不再可信，HTTPS 可能失败 Clock evidence is stale / Device clock was changed / Device clock no longer trusted; HTTPS may fail · 不知道准不准 Unknown。有两家 HTTPS 网站的 `Date` 时先看它们：和网络时间一致 Matches network time · 和网络时间差 N 秒 N s off network time（>30 秒 warn）· 两家互相一致、和设备差 >300 秒：和网络时间差 N 秒，HTTPS 会失败 …; HTTPS will fail。
- 被挡住（blocked）：灰 ● 没测 · 前面的<层名>不通 / grey ● Not checked · <Layer> is down；不计入 N/M，不算「另有 N 处」，不会是主句。只在诊断页显示，首页不显示。

「测不了 · 原因」：超时 Timed out · 不是经 Wi-Fi 连的 Not on Wi-Fi · 没有设备连着 No devices on Wi-Fi · 读不到 Unreadable · 数据服务没回应 Data service not answering · 读不到信号 No signal reading · QoS 读不到 QoS unavailable · 没有运营商 DNS No carrier DNS · 发不出去 Couldn't send · 没有小区编号 No cell ID · 历史不够 Not enough history · 代理没回应 Proxy not answering · 直连也不通 Direct also failing · 出错 Error。

忙的时候测速、搜网、手动注册回：正在诊断，约 N 秒后再试 / Diagnosing; try again in about N s；Finding 正在探测时回：正在检查网络，约 N 秒后再试 / Checking the connection; try again in about N s（`busy: "finding"`）。

「加测速度」那一行（只写路线和数字，不下结论，D9）：直连 ↓ {} Mbps / Direct ↓ {} Mbps；没测完：被停下 Stopped · 没测成 Didn't finish。

### 10.1 界面上的词（触屏 10-02；网页 `/tools/diagnose` 照用）

入口：首页提示行右端「查原因 › / Diagnose ›」；蜂窝标签一组「排查 / Troubleshoot」：网络诊断 › / Diagnose ›、测速 › / Speed Test ›、摆放模式 › / Placement ›。

| 位置 | 中文 | English |
|---|---|---|
| 层名 | Wi-Fi · SIM 卡 · 信号 · 限速 · 数据连接 · 蜂窝链路 · 域名解析 · 外网 · 设备时间 · 基站负载 · 速度 | Wi-Fi · SIM · Signal · Speed cap · Data connection · Cellular link · DNS · Internet · Device clock · Cell load · Speed |
| 层名（CHILL 开着时） | 代理 | Proxy |
| 层的结论词 | ● 正常 · ▲ 疑点 · ■ 差 · 灰 ● 测不了 · 原因 · 灰 ● 没测 · 前面的<层名>不通 | ● OK · ▲ Suspect · ■ Poor · grey ● Can't check · reason · grey ● Not checked · <Layer> is down |
| 层的进度 | 等待 · 测试中… · 测试中… 3 秒（速度行） | Waiting · Testing… · Testing… 3 s |
| 状态块：进行中 | 正在检查… 3/6 · 约 10 秒，会发少量探测包 | Checking… 3/6 · About 10 s; sends a few probe packets |
| 状态块：排队 | 等另一个操作做完… · 做完自动开始 | Waiting… · Starts when it's done |
| 状态块：后台没回应 | 后台没回应 · 管理后台没响应，点下面重试（登录失败：登录管理后台失败，点下面重试） | Agent not responding · Admin backend not responding; tap Retry below (Admin login failed; tap Retry below) |
| 副行另有疑点 | 另有 N 处疑点 | +N more |
| 信号层的动作 | 固定位置时用摆放模式 › | Use Placement if staying put › |
| 代理层的动作 | 去换节点 › | Switch node › |
| 标题栏右侧 | 再查一次 | Run again |
| 进行中再点 | 正在查，稍等 | Checking; one moment |
| 按钮 | 加测速度 · 约 5 秒、最多 30 MB；漫游第一下：走漫游流量，再按一次；测着：测速中… | Add speed test · ~5 s, ≤30 MB; roaming: Uses roaming data; tap again; running: Testing speed… |
| 按钮（后台没回应） | 重试 | Retry |
| 已发出 | 已发送，测速约 5 秒 | Sent; about 5 s |
| 反馈 | 14:32 测 · 结论对吗？ 对 / 不对 → 14:32 测 · 已记下，谢谢 | Checked 14:32 · right? Right / Wrong → Checked 14:32 · noted, thanks |
| 反馈没发出去 | 没记上：后台没回应，可再点一次 | Not saved: agent not responding; tap again |

## 11. 摆放模式（触屏，slow-diagnosis §12.5 决定 9A）

| 位置 | 中文 | English |
|---|---|---|
| 数字上方 | 5G SINR · 越大越好 / 4G SINR · 越大越好 | 5G SINR · higher is better |
| 信号词（按 SINR：≥20 / ≥13 / ≥0 / <0） | ● 信号很好 · ● 信号良好 · ▲ 信号一般 · ■ 信号较差 | Great signal · Good signal · Fair signal · Poor signal |
| 没信号 / 3G、2G | 没有信号 / 这个制式没有 SINR | No signal / No SINR on this network |
| 核心停更 | 数字停在 14:32 | Last update 14:32 |
| 行 | 这次最好 · 对比 · 在用 | Best so far · Compared · In use |
| 对比（只写事实） | ▲ 比最好低 3.5 dB；差 ≤1 dB：● 接近最好 | ▲ 3.5 dB below best; ● Near the best |
| 换了小区 / 按了重新开始 | 换了小区，重新计 / 已清零，重新计 | New cell; counting again / Reset; counting again |
| 按钮、脚注 | 重新开始 · 换了小区会重新计；这页开着不息屏 | Start over · Resets on a new cell; the screen stays on here |

## 12. CHILL 手动优先提示（核心 `engines/manual_first.rs` 的 notice，§12.5 决定 8A）

句子由核心写（notice / notice_en，节点和组名原样，国旗在触屏上转国家码）；屏幕只按 notice_kind 配符号和颜色：

| notice_kind | 符号 · 颜色 | 首页出口行 | 何时消失（核心定） |
|---|---|---|---|
| backup / unstable | ▲ warnT，整行 washW | ▲ 出口 › + 提示小字 | 换回为止 |
| back / repick | ● okT，整行 wash | ● 出口 › + 提示小字 | 10 分钟 |
| alldown | ■ badT，整行 washB；出口标签那句后面「去选节点 › / Pick a node ›」 | ■ 出口 › + 提示小字 | 任一恢复 |
| （旧 agent，没有 kind） | 不配符号，t2 | 出口 › + 提示小字 | — |
| （读不到核心） | 调淡 t3，句末「 · 停在 14:32 / · last update 14:32」 | 同左 | 数据恢复 |

## 13. 写操作（事务，E4；核心 `ops/ui.rs`，设计 `docs/designs/write-op-layer.md` 状态文案表）

句子由核心写（op 块和改动记录的 `*_zh/_en`），触屏和网页照着显示；下面只是对照。触屏和网页自己写的几句英文两边相同（触屏 `touch-ui/rs/ui/src/lang.rs`、网页 `tests/unit/opsWords.test.ts` 查：不含中文、不写 Please、状态短句不带句号）。中文拼接：中文挨中文不空格、挨数字和英文空一格（「已退回自动」「退回到 4G + 5G」）。X = 退回目标，Y = 目标，「旧」= 写之前的值。

**来源**（DD14）

| source | 中文 | English |
|---|---|---|
| screen / legacy | 触屏 | Screen |
| web | 网页 | Web |
| scenario | 情景 | Scene |
| scheduler | 定时任务 | Schedule |
| auto | 自动 | Auto |
| guard（core `engines/guard_duties`） | 自动恢复 | Auto-recovery |

**项目名**：制式 / Network mode；搜网 / Network search；其他 设置 / Setting。

**进行中**（首页大字 ≤10 字符；英文不带省略号）

| 阶段 | 中文 | English | 下一行（`{t}` = m:ss） |
|---|---|---|---|
| accepted、applying | 正在换制式（搜网会话：正在搜网） | Switching | — |
| verifying，自动退回开 | 正在确认 | Checking | {t} 后没通就退回到 X / Back to X in {t} if no data |
| verifying，自动退回关 | 正在确认 | Checking | 还剩 {t} · 自动退回没开 / {t} left · auto revert off |
| rolling_back | 正在退回 | Reverting | 退回到 X · 还剩 {t} / To X · {t} left |
| 重启过 | 重启过 · 重新确认 | Rebooted · checking again | |
| 进度三行 | 设置已生效 / 已注册 / 数据 | Setting applied / Registered / Data | |

**结果**（符号 ● ▲ ■ 由 `mark` 配；停留：3 秒 / 常驻到「知道了」/ 退回失败占状态块）

| 终态 / 原因 | 中文 | English | 停留 |
|---|---|---|---|
| confirmed / verified | 已切到 Y | Now Y | 3 秒 |
| confirmed / user_keep | 保留 Y · 没确认通 | Kept Y · unconfirmed | 常驻 |
| confirmed / no_verify | 已改 · 没有可确认的读数 | Saved · not checked | 3 秒 |
| unverified / apn_no_data | APN 已存 · 数据关着没法试 | APN saved · untested | 常驻 |
| unverified / no_rollback | 没通 · 还是 Y | No data · still Y | 常驻 |
| rolled_back / timeout | 没通 · 已退回 X | No data · back to X | 常驻 |
| rolled_back / user_revert | 已退回 X | Back to X | 3 秒 |
| rolled_back / reboot_loop | 重启了两次 · 已退回 X | 2 reboots · back to X | 常驻 |
| not_applied | 没切成 · 还是旧 | Didn't apply · still old | 常驻 |
| rollback_failed | 退回也没通 | Revert failed（首页大字 Failed） | 占状态块 |
| cancelled / superseded | 被新的改动接替（不单独提示） | Replaced by a newer change | — |
| cancelled / preempted | 已关数据 · 不再自动退回 | Data off · no auto revert | 常驻 |
| cancelled / manual_change | 别处改过 · 不再自动退回 | Changed elsewhere | 常驻 |
| cancelled / takeover | 手动接管 · 不再自动退回 | Manual override | 常驻 |
| cancelled / sim_changed | 换过卡 · 不再自动退回 | SIM changed | 常驻 |
| cancelled / other_change（D40：确认中你又改了别的，含 eSIM 切换、AT 终端） | 改了别的设置，不再自动退回 | Other change; no auto revert | 常驻 |

「保留」「不需要确认」都不写「已确认」：不能让人以为验证过能通。

**按钮和确认**（核心给按钮名；后果句触屏、网页各自写，两边一致）

| 位置 | 中文 | English |
|---|---|---|
| 退回 / 保留 | 退回 X / 保留 Y | Revert to X / Keep Y |
| 退回的后果 | 马上改回「X」，会重新注册，断网几十秒 | Back to X now; offline ~30 s while it re-registers |
| 保留的后果 | 不再自动退回；还没确认通，没网要你自己改回去 | No auto revert; unconfirmed, change it back yourself if no data |
| 退回失败（DD9） | 再试一次退回到 X / 重启设备 | Retry revert to X / Restart device |
| 退回失败的现状 | 现在：Z · 上次确认：X（读不到写「当前设置未知」） | Now Z · last good X（Current setting unknown） |
| 没切成（DD17） | 基带崩过以后常见，重启后再切一次 | Common after a modem crash; restart, then try again |
| 收起结果 | 知道了 | Got it |
| 下发前（自动退回关） | 自动退回没开：没通也会保持 | Auto revert off: it stays even with no data |
| 下发前（自动退回开） | 自动退回已开：没通会退回 X | Auto revert on: back to X if no data |
| 自动退回打开后的一次性提示（DD18，点「知道了」两边一起收起） | 自动退回已开：切模式没通会退回 | Auto revert on: reverts a mode change that can't connect |
| 下发前（网页远程） | 你是远程连的，网页会掉线；重新连上后这里会显示结果，不会重发 | You're connected remotely: this page will drop. The result shows here when it reconnects; nothing is resent. |

**撤销**（DD10）：撤销 / Undo，撤销过的再点叫 重做 / Redo。不能撤的原因：之后又改过 / Changed since；换过卡 / SIM changed；设置没变 · 不用撤销 / Nothing to undo；先再试一次退回 / Retry the revert instead；这类操作不能撤销 / Can't be undone。

**不在核心的几句**（DD8、DD11、DD12）

| 情况 | 中文 | English |
|---|---|---|
| 数据服务卡住 | 数据服务没响应 · 暂时不能改设置 | Data service not responding |
| 忙（核心回的） | 正在换制式（触屏发起，32 秒），稍等 | Busy: network mode (Screen) |
| 推送停了 | 停在 1:42 · 等设备响应 | Stopped at 1:42 · waiting for the device |
| 网页断线（只网页） | 和设备断开了 · 操作结果未知 | Disconnected · result unknown |
| 改动记录 | 改动记录 | Change log |
| 改动记录空 | 还没有改动 · 触屏、网页、情景、定时任务改的设置都会记在这里 | No changes yet · settings changed from the screen, web, scenes and schedules show here |
| 改动记录读不到 | 读不到改动记录 · 数据服务没响应 | Can't read change log · data service not responding |
| 底部 | 只显示最近 N 条 | Latest N only |
| 设置页入口 | 上次改动 14:32 · 触屏 › | Last changed 14:32 · Screen › |

## 14. 家里出口（E3，`docs/designs/home-exit.md` §10；触屏 CHILL 页、首页出口行，网页 CHILL 页同一套）

| 中文 | English | 位置 |
|---|---|---|
| 家里出口 | Home exit | 节标题 |
| 国内版权走家里 | CN media via home | 行名（两行高，开关左边约 220px） |
| 家里 IP 网站 | Home IP sites | 行名 |
| 其余都走家里 · 2 小时 | Rest via home · 2h | 行名 |
| 爱奇艺、优酷、B 站等 | iQIYI, Youku, bilibili, … | 版权行常态 |
| N 个网站 | N site / N sites | 家里 IP 行常态 |
| 表里还没有网站 · 见 /data/chill/home_ip.list | No sites yet · see /data/chill/home_ip.list | 家里 IP 空表 |
| AI、VoWiFi、国内直连照旧 | AI, VoWiFi, China direct unchanged | 其余行关着时 |
| 剩 1:32 | 1:32 left | 其余行开着 |
| 正在测家里… / 正在打开… / 正在关闭… / 试运行 0:30 | Checking home… / Turning on… / Turning off… / Trial 0:30 | 切换中 |
| 已走家里 · 重开 App 生效 | Via home now · reopen apps | 成功（核心 notice） |
| 没开成：家里 Mac 没回应 / Tailscale 没连上家里 / 代理没重启成功 / 直连测试不通 | Didn't turn on: home Mac silent / no Tailscale to home / proxy didn't restart / direct test failed | 失败（核心 notice，行第二行 ≈220px） |
| 家里不通，暂走直连 / 家里不通，暂走 X | Home down · direct for now / Home down · via X for now | 走退路 |
| 2 小时到了，已关 / 家里 15 分钟没回应，已关 / 回国了，已关家里出口 / 已过期，已关 | 2 hours up; turned off / Home silent 15 min; turned off / Back in China; home exit off / Expired; turned off | 自动关（核心 notice） |
| 再点一次确认 | Tap again | 待确认（行右侧） |
| 会断一下（约 5 秒） / 会断一下，走漫游流量 | Drops for ~5 s / Drops ~5 s · uses roaming data | 待确认的后果（卡下一行） |
| CHILL 已关 / 全局模式下不生效 · 换成代理或直连 · AI 不动 / 全部直连下不生效 / 过热暂停中，降温后自动恢复 | CHILL off / Not used in Global mode · Switch to Proxy or Direct · AI kept / Not used in All direct / Paused while hot · resumes when cool | 模式冲突（DD4） |
| 读不到所在国家，版权和其余暂不显示 | Can't tell the country; media and rest hidden | 位置不明 |
| 经 Tailscale · 直连 38 ms / 经中继，视频可能卡 / 连不上家里 | Via Tailscale · direct 38 ms / Via relay · video may stutter / Can't reach home | Tailscale 路径（DD7） |
| 10 分钟后关 · 再开 2 小时 › / 已延长到 17:32 | Off in 10 min · Extend 2h › / Extended to 17:32 | 延长（DD8） |
| · 家里 剩 1:32 / · 家里 版权 / · 家里 IP | · Home 1:32 left / · Home media / · Home IP | 首页出口行末尾（DD2） |
| 家里不通，暂走原出口（+1） | Home down · usual exit for now (+1) | 首页出口行 ▲（DD11） |

## 15. 设计用词（Phase 8 T19，10-11；不上界面）

DESIGN.zh-CN.md §5 用来描述网页、跟框架无关的词。只在文档和代码里出现，界面上不显示。

| 中文 | English | 意思 |
|---|---|---|
| 页族 | page family | 一类页面（图表、网络与频段、Wi-Fi 与局域网、服务、短信、设备与维护），决定色块；以前叫「路由组」 |
| 三档写操作 | write tiers | 写操作按后果分三档：直接发（direct）/ 页内确认（inline）/ 弹窗确认（dialog）；以前写作 `useWriteOp` |
| 外框 | shell | 每页都有的导航 + 横条那一层 |

## 16. 事故（变差才通知，10-24；core `longterm/regress/mod.rs` `name()`，网页 /alerts、触屏告警子页、MCP 同一套）

名称由 core 送（`name_zh` / `name_en`），触屏不另放对照。触屏 ≤ 6 个中文字，英文 ≤ 18 字符；详情第二行用 `kind_label` 的长句。

| kind | 中文 | English |
|---|---|---|
| regress-mem、regress-mem-abs | 内存超标 | High memory |
| regress-reboot | 意外重启 | Unexpected reboot |
| regress-cellular | 蜂窝断线 | Cellular down |
| regress-egress | 出口不通（第二行写 CHILL / Tailscale） | Route down |
| regress-power、regress-power-abs | 耗电变高 | Higher power draw |
| regress-core-down | 数据服务停了 | Data service down |
| regress-recorder | 记录停了 | Recorder stalled |
| regress-blind | 看不见：蜂窝 / 出口 / 耗电 | Can't watch cellular / routes / power |
| core-crash | 数据服务崩溃 | Data service crash |
| ui-crash | 触屏闪退 | Screen UI crash |
| web-crash | 管理网页崩溃 | Web admin crash |
| sentinel-crash | 哨兵崩溃 | Sentinel crash |
| ui-gave-up | 触屏换回原厂 | Stock UI fallback |
| sentinel-silent | 哨兵没心跳 | Sentinel silent |
| wifi-restore-failed | Wi-Fi没打开 | Wi-Fi won't start |
| 不认得的 | 设备异常 | Device issue |

状态词：还开着 / still open（▲ 警告；「看不见」用 ● 中性灰）；已恢复 / Recovered（● 正常，有恢复信号）；已结束 · N 次 / Ended · N×（● 正常，崩溃这类窗口过了没再来，**不是**已恢复；详情写「1 小时内没再发生」，重启「6 小时内没再发生」）；因重启中断 / cut by a reboot（网页）。读不到：事故数据停在 hh:mm（触屏，行变灰）/ 读不到事故数据 / core 版本太旧，不支持事故；网页「读不到事故：…」「7 天内没有事故」「还有 N 条，可用 MCP 或 tools/luyaz 查」，触屏「还有 N 个开着」「24 小时内没有事故」。同时观察到 / Seen at the same time：只写看到的现象，不写原因。

regress 短信（`sms.rs` `regress_zh`/`regress_en`）：模板 + 告警文字里的细节 + 尾巴「恢复消息见网页「告警」页 / Discord」/「recovery: web Alerts / Discord」，整条 ≤ 134 个 UCS-2 字（两段长短信），超了先截细节。

## 17. 测速 v2（net-performance 第 1 期，10-25；core `crates/luyaz-speedtest` verdict，触屏测速页、网页 /tools/speedtest 同一套）

层名和结论行的字来自 core（`verdict.layers[].value_*`、`summary_*`），界面不自己拼。触屏放不下时用右列的短写（量宽定，DR8）。

| 中文 | English | 触屏短写 |
|---|---|---|
| 分层 | Layers | — |
| 单连接 | Single connection | Single conn. |
| 代理 | Proxy | — |
| 下载时卡 | Lag under load | Under load |
| 无线 | Radio | — |
| 基站、Wi-Fi | Cell, Wi-Fi | — |
| 慢在<层>、<层> / 慢在<层>、<层>等 N 处 | Slow at <layer>, <layer> / Slow at <layer>, <layer> and N more | — |
| 没发现瓶颈 | No bottleneck found | — |
| 下载时延迟 +N ms / 上传时延迟 +N ms | Latency +N ms downloading / uploading | — |
| 信号差，以上数字受限于无线 | weak signal: the numbers above are limited by radio | — |
| 没测（没开「经 CHILL」/ CHILL 没在运行 / 中途停了 / 中途换了小区、节点、主出口 / 流量上限 / 样本太少） | Not tested (reasons likewise) | — |
| 空闲延迟 / 单连接下载 / 多连接下载 / 经 CHILL 下载 / 多连接上传（阶段字，前面带「3/5 · 」） | Idle latency / Single-connection download / Multi-connection download / Download via CHILL / Multi-connection upload | — / 1-conn download / Multi download / Via CHILL / Multi upload |
| N 条连接 · 前 2 秒不计（粗测 0.5 秒） | N connections · first 2 s not counted | N connection(s) · first 2 s dropped |
| N 条连接上传 | N-connection upload | — |
| 样本不足，数字只供参考 | Too few samples; rough figure | — |
| 粗测 · 漫游中只测 5 秒 / 粗测 · 只测 5 秒 | Rough test · 5 s only while roaming / Rough test · 5 s only | Rough · … |
| 也测经 CHILL | Also test via CHILL | Also via CHILL |
| 漫游中只粗测 / CHILL 没在运行（开关灰时右侧） | Rough test only while roaming / CHILL not running | Rough only, roaming / — |
| 约 30 秒 · 最多 750 MB / 约 40 秒 · 最多 1.15 GB | ~30 s · ≤750 MB / ~40 s · ≤1.15 GB | — |
| 漫游中：只粗测 5 秒、最多 30 MB | Roaming: rough test, 5 s, ≤30 MB | — |
| 用掉 N MB | used N MB | — |
| 下载时延迟（网页结果墙第 4 格） | Ping while downloading | — |
| 全程均值 / 抖动 / 连接数 / 内核调参：开、关（网页详情） | Whole-run average / Jitter / Connections / Kernel tuning: On, Off | — |

网页行内确认是整句，照现有写法带句号（「会用掉移动数据：约 30 秒 · 最多 750 MB。」）。

## 18. 首页补数据（core 1.50 / touch 1.16.0，10-26；触屏首页）

| 位置 | 中文 | English | 说明 |
|---|---|---|---|
| 情景卡「为什么」 | 因为看到家里 Wi-Fi Home-5G · 08:41 起 | Saw home Wi-Fi Home-5G · since 08:41 | 不是家里的情景写「Wi-Fi <SSID>」；SSID 太长两头留（前 n−6 字 + … + 后 5 字） |
| 情景卡「为什么」（要离开） | 可能切到外出：家里 Wi-Fi N 次没看到 | May switch to Away: home Wi-Fi missed N times | 「外出」= 候选情景名；没有名字写「别的情景 / another scenario」；不是家里写「Wi-Fi <SSID>」 |
| 情景卡「为什么」（已固定） | 已固定 · 你 10:20 手动选的 | Pinned · you picked it at 10:20 | 时间 = 最近一次切换 |
| 情景卡「为什么」（国外） | 因为在日本（卡是澳门的）· 到了 2 小时 | In Japan (SIM from Macau) · here 2 h | 取最大整单位：分钟 / 小时（48 小时以内）/ 天 |
| 情景卡模式胶囊 | 判断中 ●●○ | Deciding ●●○ | 实心 = 已经看到的次数，总数 = enter_hits |
| 状态卡底行操作 | 摆放模式 › | Placement › | fix = placement |
| 状态卡底行操作 | 去打开 › | Turn on › | fix = cell（移动数据 / 数据漫游关着）→ 蜂窝 |
| 状态卡底行操作 | 查原因 › | Diagnose › | fix = diag:<层> |
| 今天（标题） | 今天 | Today | |
| 今天（标题右） | 每小时平均信号 | Hourly average signal | 一个读数都没有时：还没有信号记录 / No signal readings yet |
| 今天（时钟没校准） | 设备时间还没校准，时间线暂停 | Device clock not set: timeline paused | |
| 今天（没有事件） | 今天还没有要记的事 | Nothing to note today yet | |
| 今天（折叠） | 还有 N 条 | N more | 只显示最新 8 条 |
| 事件文字 | （core 的 text_zh / text_en 原样） | | core `longterm/today.rs` |


## 20. 温控（10-29；core `heat.rs`，触屏横幅和系统页电池行，网页电池卡「温控」行；设计 `docs/designs/thermal-care.md`）

| 位置 | 中文 | English | 说明 |
|---|---|---|---|
| 触屏横幅（过热） | 过热：已停充、CHILL 直连，放到阴凉处 | Too hot: charging stopped, CHILL direct; move somewhere cool | 电池 ≥55 °C 或芯片 ≥90 °C；只写真做了的：只停充「过热：已停充，放到阴凉处」、只直连「过热：CHILL 已直连，放到阴凉处」、都没有「过热，放到阴凉处」 |
| 触屏横幅（热） | 太热：已暂停充电、CHILL 降档，凉下来自动恢复 | Hot: charging paused, CHILL on eco; back once cool | 电池 ≥50 °C 或芯片 ≥80 °C；同上：「太热：已暂停充电，凉下来自动恢复」「太热：CHILL 已降档，凉下来自动恢复」「太热，放到通风的地方」（用电池跑、CHILL 没开时） |
| 触屏横幅（旧 core） | 电池过热，拔掉充电器放到阴凉处 | Battery hot; unplug the charger and move somewhere cool | 没有 heat 块时照旧看电池 ≥50 °C |
| 触屏系统页电池行 | 因为热暂停充电 · 46°C | Paused: too hot · 46°C | 取代「充电中/放电中」 |
| 网页电池卡 | 温控：偏热 / 热 / 过热 · 暂停充电 · CHILL 省电档 · 12:03 起 | Heat care: Warm / Hot / Too hot · charging paused · CHILL on eco · since 12:03 | 正常时只写「正常」 |
| 收件箱 | 温度偏高（电池 N °C、芯片 N °C）：暂停充电…，凉下来自动恢复 | | `heat-protect`，不发短信；只写会做的（没插电、CHILL 没开就写「，放到通风的地方」） |
| 事故 | 温度过高 | Too hot | `regress-heat`，发短信「温度过高（电池≥55°C或芯片≥90°C），放到阴凉处。」 |
| doctor | 温度 | Temperature | ok / warn（偏热、热）/ bad（过热） |

## 外部评审（10-01，独立子代理；Codex 卡死没跑成）

15 条采纳 14 条：漫游写成找运营商/套餐而非 SIM；RSRP/SINR/RSRQ 带单位；no action needed 代替 nothing to do；ui-gave-up 说清长按是换回；on backup 易被当成电池，改 using fallback；Airplane 代替 Cell off（和提示一致）；核心掉线照实写 Data service offline；web admin；干扰统一叫 Noise；提示行一句话用 `;`；带宽 Wide、No cell、Cell busy、Restricted 等小改。
不采纳 1 条：「运营商选择」和网页 Mobile Network 不是同一页（网页那页还管飞行模式），名字不必一样。

## 10-01 用户定的 4 条

1. 页名用 Title Case，和网页菜单一致。
2. 「出口」标签叫 Route。
3. 顶栏无服务写 No svc；长度预算改成「不超过 5G UW（46px）」。
4. 英文短信时间写 `01 Oct 14:32`。

## 顺带发现（10-01 第 1 阶段已改）

- core 5 条指错页的中文提示已改成「蜂窝」，语料只做这两处替换（179 行），没有重录。
- 核心认无服务改看 `story.state`（nosvc、sos），不再比对中文大字。
