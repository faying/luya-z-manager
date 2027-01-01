# Changelog

Each component has its own version ([Semantic Versioning](https://semver.org/)):
patch = fixes, minor = new features (old settings and APIs still work), major = something
must be migrated or several components have to be updated together.

| Component | What it is | Version from |
|---|---|---|
| `core` | `luyaz-core`, the core service (`:9460`) | `crates/luyaz-core/Cargo.toml` |
| `lweb` | `luyaz-web`, the admin web (`:9090`) | `crates/luyaz-web/Cargo.toml` |
| `sentinel` | `luyaz-sentinel`, screen owner and watchdog | `crates/luyaz-sentinel/Cargo.toml` |
| `touch` | `luyaz-ui`, the touch screen UI | `touch-ui/rs/ui/Cargo.toml` |
| `scripts` | device scripts (doctor, init scripts, …) | `touch-ui/scripts/VERSION` |

Each program prints its version with `--version`, e.g. `luyaz-core 1.0.0 (6e606ec)`.
Entries are written under **Unreleased** as `- <component>: text` (e.g. `- touch: …`);
`tools/luyaz bump <component> <patch|minor|major>` moves them into a new version section. `Requires:` lists the minimum versions
of other components.

A Chinese copy is in [CHANGELOG.zh-CN.md](CHANGELOG.zh-CN.md).

## Unreleased

- tailscale: a carrier that uses 100.64.0.0/10 itself no longer turns off routing for the LAN: kernel TUN mode stays on, and tailscaled's `ts-input` rule is applied to new connections only, so replies from that range pass.
- mcp: `get_power_profile` adds `current_charge` and `last_charge`.
- recover: `luyaz-recover.sh` runs `chill.sh ai-gate boot` first thing every boot, safe mode and CHILL off included, in the background with its output dropped (never holds up the boot; without CHILL it does nothing). Installed with `tools/luyaz install-recover`.
- policy: `charge_hold` (not wired to any write yet): the judgement and transitions for a future charge hold (`qcom-battery restrict_*`, battery current near zero with the input on) next to the existing stop (vendor direct supply, input cut): level from the battery current, never from the nodes; engage before release; a failed hold falls back to the cut, never to charging; heat always uses the cut.
- kit: re-installing admin or ui on a device that already has them keeps the previous `luyaz-web` / `luyaz-ui` / `luyaz-sentinel` / `luyaz-core` as `<file>.prev-kit`; when the new ones fail their checks (admin web does not start, open or pass the login check; UI does not start; on a re-install, core does not start) the kit puts the previous ones back, starts them again and then stops with an error that says so. A first install behaves as before. The space check counts the kept programs. Offline test `onboard/test/kit-prev.sh`.
- kit: firmware from the FLY product line is looked up as region `FLY-CN` (FLY numbers its builds on its own: FLY B11 / B13 / B14 = internal B27 / B28 / B29), so a FLY build never borrows a ZTE CN entry.
- kit: `build-kit.sh` refuses to pack scripts with Windows line endings; `.gitattributes` pins scripts to LF.
- kit: offline test for the eSIM read step of `install.sh` (`onboard/test/kit-esim.sh`); no behaviour change.
- esim bundle: `build-esim-bundle.sh` swaps the bundle and reads the card only under the card lock the core uses (`flock -n`, no wait: a busy card is said and the install stops); without flock on the device the card is not read.
- mcp: `get_lost_found` (read-only: flags and counts, never the numbers, PIN or card identities) and `accept_my_cards` (act token; `current`, `next_30_min`, `stop_next_30_min`).
- mcp: `get_location`, `get_location_history` (read-only) and `locate_now` (act token, changes nothing on the device).
- esim bundle: `qmi_uim_probe` gains `close <chan> [slot]`, `iccid [slot]` (card session 6/7; read-only check on u60g 11-16: session 7 is slot 2) and per-slot USIM for `apps`/`provision`; its usage line names `close <chan> [slot]`, and core closes by slot only when it sees that (an older probe would close on slot 1, so it does not). The kit reads the EID in both slots, and no longer uses `flock -w` (the device's busybox has no `-w`, so that read always came back empty).

## core 1.151.2 — 2027-01-02

- saving custom LibreSpeed servers works on the device: the list goes to `/data/luyaz/core/speedtest.json`, as documented, instead of the read-only `/` (#14).

## lweb 1.85.2 — 2026-12-27

- the stock long-charge protection in its default mode reads "default", not "off" (whether it acts by itself is not known).

## core 1.151.1 — 2026-12-27

- the stock long-charge protection in its default mode reads "default", not "off" (whether it acts by itself is not known).
- stopping core lets go of its charge hold (it does not end on unplug, so without core the battery would not charge until a reboot); a hold that could not be undone after a failed write stays marked as ours, so it is released later.
- the remembered CHILL exit and mode are replaced whole instead of rewritten in place.
- the charge hold's journal (`/data/luyaz/core/charge-hold.json`) is replaced whole instead of rewritten in place: with /data full, or core killed in the middle, a restart no longer takes its own hold for someone else's and leaves the battery not charging until a reboot.

## core 1.151.0 — 2026-12-25

- abroad, when the stock cutoff guard has re-registered and the registration drops again, its "already re-registered" mark is cleared, so it re-registers once more instead of rebooting the device (at most 6 times without data in between; not when the registration holds and only the data is stuck). The early redial acts after 15 s instead of 25, stays out while the stock check is running, and keeps watching while there is no service.

## core 1.150.2 — 2026-12-23

- on a network where the vendor leaves the roaming flag empty (seen in Japan), a change of bands or network mode is confirmed as usual when roaming data is on, instead of being undone after two minutes.

## lweb 1.85.1 — 2026-12-23

- a 5G carrier without a band reads `5G`, not `n`.

## core 1.150.1 — 2026-12-23

- when the firmware reports the 5G band as `n-2147483647` (seen on SoftBank NSA), name it from the channel number (`n77/78` when more than one band fits, `5G` when the channel is gone too).
- after a modem crash abroad the firmware keeps the network's name but loses its code and the roaming flag; the screen then showed only the home operator. The name now decides the country, so it says "Roaming on SoftBank" again.

## core 1.150.0 — 2026-12-22

- while roaming, when the data session says connected but nothing comes back for about 25 s (three bound connections go unanswered too), redial it once before the stock cutoff guard re-registers and reboots. The stock guard is left as it is. Not during a call, with data or roaming off, or within 10 minutes of a person's network change; at least 10 minutes apart, and no more for a day after three in a row that did not help. Every stall is logged in `/data/luyaz/core/stall.jsonl`; `"stall": false` in `roam-guard.json` only logs. Design: `docs/designs/stall-redial.md`.

## chill 1.8.3 — 2026-12-22

- when the device clock jumps (it starts at 2025-01-01 on every boot and is set right after network registration), mihomo re-syncs its own time within a minute instead of up to 30 minutes later, so ss-2022 nodes no longer all time out after a reboot; a failed sync is retried up to three times.

## lweb 1.85.0 — 2026-12-22

- the charging card says which stop is on (held, running from the charger / input off, running on battery) and why.

## core 1.149.0 — 2026-12-22

- at the charge limit, a fixed-PD charger now holds the battery (`qcom-battery` `restrict_cur=0`, `restrict_chg=1`: about 0 mA, the router runs from the charger) instead of switching the input off. Every other type (PPS, where the cap only limits to about 2.3 A, DCP, unknown) keeps the input switch-off. Above the limit it switches the input off until the battery is down to it; heat always switches the input off; a hold that does not take (judged by battery current) falls back to that too. The saved values are written back on resume, unplug and after a crash. `GET /api/device/charge-control` adds `stop_mode`, `hold_level`, `charger_type`, `hold_allowed`, `hold_given_up`, `over_limit`. Before going back to an older core, turn the limit off: it does not know a hold and would leave the battery uncharged until a reboot.

## core 1.148.1 — 2026-12-22

- `qmi-signal` shows the operator name right when the modem sends it as UCS-2 (China Telecom read as `-N�V5u�O`, now 中国电信).

## lweb 1.84.0 — 2026-12-21

- Device → under the battery curve, "Charge records": this time on the charger while plugged in, then the last 10.

## core 1.148.0 — 2026-12-21

- doctor checks all eight ZTE FOTA hosts (not only `dmcn`/`dl14`), and where the owner turned the FOTA block on (`/data/u60-cloud/fota`) also that the firewall-level block (`U60_FOTA` in OUTPUT) is still there; gone after a firewall reload = warning.
- switching the access points on/off (`wifi_radio::apply`) also watches the firmware's own reload-finished line (`/tmp/zteqcawifi_test.txt`) and checks hostapd as soon as it appears; success and the deadline are judged exactly as before. The result carries `vendor_reload` (`done`/`failed`/`none` and how long).
- one record per time on the charger (start/end, battery % from→to, mAh into the battery, average/peak power, top battery temperature, full or not, how it ended), last 100 in `/data/luyaz/core/long/charges.json`; read-only `GET /v2/battery/charges`. Needs `LUYAZ_LONGTERM=1` (the default).

## core 1.147.0, lweb 1.83.0, touch 1.53.0 — 2026-12-21

Requires: `lweb` 1.83.0 and `touch` 1.53.0 need `core` 1.147.0 for the code that just arrived (with an older core the codes in the web's message list still show).

- core: received messages in the SMS snapshot carry their verification code (`code`), and `latest_code` `{code, from, at}` is the newest one that reached the router in the last 10 minutes, read or not. The code picker moved into its own crate (`luyaz-sms-code`).
- touch: the lock shows a code that just arrived in large digits, with the sender and how long ago, for 10 minutes (`ui.conf` `lock_code=0` leaves it off; no switch on the screen). The SMS list shows each message's code on its own.
- lweb: the SMS page shows the code that just arrived in a card on top, and every message with a code shows it with a Copy button. The admin web is plain HTTP, so where the browser will not copy, the code is selected and the button says so.

## scripts 1.16.2 — 2026-12-21

- scripts: ad blocking waits after a dnsmasq restart until dnsmasq actually answers on the LAN address (up to 10 s), not just until the process exists, before it installs the DNS redirect and reports done. On the main device a query right after resume used to fail for 1–6 s; now on / resume return when DNS already answers.

## scripts 1.16.1 — 2026-12-21

- scripts: ad blocking rebuilds the running rule list after a weekly update or an allow-list change on the device too: the change check used `cksum`, which the device's busybox does not have (the stamp came out empty and matched forever, so new lists and newly allowed names only took effect after off/on). It now uses `md5sum`, and a checksum that cannot be taken always rebuilds.

## core 1.146.0, lweb 1.82.0, touch 1.52.0, scripts 1.16.0, chill 1.8.2 — 2026-12-21

Requires: ad blocking needs `scripts` 1.16.0 (`adblock.sh`) with `core` 1.146.0; `lweb` 1.82.0 and `touch` 1.52.0 need that core.

- Whole-home ad blocking at the router's DNS, off by default: anti-AD plus HaGeZi Light, pulled weekly by the device itself while it is on (not while roaming), checked and rewritten before use; while on, LAN DNS to other servers is redirected to the router (IPv4). Switch, pause (10 min / 1 h / till morning) and resume on the admin web (`/router/adblock`) and the screen (System → Ad blocking); own allow-list on the web. It cannot block encrypted DNS or ads from the same domain as the content.
- chill: `dnsmasq` restarts share one lock with ad blocking; in safe mode the ad-block rules and redirect are taken out.

## core 1.145.1 — 2026-12-19

- IMEI: after a modem SSR the stock mdm can keep answering `get_imei` with `{}` (main unit since 12-18); the core then falls back to the IMEI stored in uci `zwrt_zte_mdm.device_info.imei`, so the admin web, the touch screen and the passport no longer show it empty.

## chill 1.8.1 — 2026-12-18


## touch 1.51.1 — 2026-12-18

- The lock's 「今日已用」 row gives download and upload apart: 「↓ 2.2GB  ↑ 182MB」.

## touch 1.51.0 — 2026-12-18

- The lock's status card gets two more rows: 「运营商」 (the operator and RAT as on Home, 漫游 when roaming, 「没有 SIM 卡」 without one) and 「今日已用」 (today's data). To fit up to five rows the clock and the card move up, rows go 40 → 34, and the handle moves down 14 px (its press zone to y 362–458).

## touch 1.50.0 — 2026-12-18

- after 10 minutes or more out of use, the lock says in one grey line under the verdict what happened meanwhile (「离开 2 小时：短信 1 条，切到外出」); nothing happened, no line. Read once per wake, nothing in the dark (1217-P2). Requires: core 1.145.0 (older: SMS and battery only).

## core 1.145.0 — 2026-12-18

- `GET /v2/timeline/away?s=<seconds>`: what happened in the last `s` seconds (incidents, cellular drops, scenario switch, automatic repairs), one item per kind with its count, worst first, across midnight; a drop written twice counts once, a scenario that came back is left out (1217-P2).

## lweb 1.81.0 — 2026-12-17

- lweb: `/usb` has a 「USB 链路」 group (1217-U3, read only, no buttons): host link, speed, the gadget's functions and product id, and the gadget network port (carrier, in the LAN bridge). A leftover ("zombie") network port gets one sentence saying it needs nothing. An older core without the block shows dashes.
- lweb: the home notice for `network.ai_proxy` links to the CHILL page like `network.proxy` (was committed in 6e771c86 without a version bump).

## core 1.144.0 — 2026-12-17

- USB link, read only (1217-U3): new block `usb_link` (UDC state and speed, gadget product id and linked functions, `usbnet_type`, the `ecm0`/`rndis0`/`usb0` netdev with carrier, bridge membership and a zombie flag when the `/sys/class/net` link has lost its directory). Read on a `BSP_TYPEC_EVENT`/powerbank kick and otherwise every 60 s, like `typec`; unreadable fields are `null`. Nothing is written to sysfs/configfs. The doctor has a 「USB 链路」 row (zombie netdev = warn).

## core 1.143.0 — 2026-12-17

- CHILL exit repair (1217-H1): once the exit check judges an exit broken, the core tests only the node that exit ends at (one single-node check, never the group delay), reads the url-test group's `now` back after 11 s, and asks that node's provider to re-test only if the group is still on the dead node. A node the owner pinned or picked is never moved, only reported; at most one test per node per 9 minutes. Nothing is restarted.
- CHILL AI exit (1217-H2): when 🤖 AI ends at another node than 🚀, the same 204 check also goes through the local AI entry (7895) in the same probe slot, with the same two-in-a-row rule. A miss shows as "AI exit not working" in `network.health` (`layers.ai_proxy`, say id `network.ai_proxy`) and as `reach.ai_ok` on the CHILL page.
- chill 1.8.0 (`scripts/chill`): in mihomo mode `direct` the LAN's real-IP traffic no longer goes into the TUN (ip rule 8997 `iif br-lan lookup main`, fake-ip still goes in first), so hardware offload is not bypassed for nothing; leaving direct removes it. Not part of the self-heal snapshot (1217-I3).

## core 1.142.1 — 2026-12-17

- the usage ledger no longer closes a day twice when the date goes back after a time-zone move west (the open day stays open until the date catches up; before, a second block for the same day was written and the open day hid the closed one in `/v2/usage/days`).

## sentinel 1.8.0 — 2026-12-17

- a clock step over 10 minutes that equals the firmware's own time-zone change (`zwrt_zte_sntp.settings.time_from_utc` read every round; within 90 s, first seen within 30 min of the zone change: crossing a border with the device on, landing back home, local DST) is trusted again after the usual 3 rounds, with a log line naming both offsets (12-17, Mexico: +8 → −6, the wall moved −14 h and `clock-ok` stayed revoked). A step that does not match the zone change, or a zone that cannot be read, stays latched as before.

## touch 1.49.0 — 2026-12-17

- The lock takes the pages' own look instead of the dark steel door and dial: the theme's background (light and dark follow the page), the time large, a status card like Home's (the verdict on its tone, then a row each for the scenario and the exit, or direct and CHILL), and the handle is a 「上推解锁」 pill with an up chevron that turns blue as the thumb pushes. Same gesture.

## touch 1.48.1 — 2026-12-16

- Lock log: each lift records where its frames' time went (drawing, copying, pushing to the panel, in ms), to find why the door does not move smoothly enough.

## touch 1.48.0 — 2026-12-16

- lock: unlocked by lifting the door, not turning the dial (one-handed, the thumb flicks up). Press the handle at the door's foot and push up: the bolts draw and the dial spins, then the door follows the finger; let go past the line or fling it and it flies off at the finger's speed, short of it falls back with a bounce and the bolts shoot home. While it moves the door is one picture (LVGL snapshot, now built in), so it is not redrawn each frame. The door also shows the scenario and the exits (place and IP; CHILL's too when it leaves elsewhere).

## touch 1.47.2 — 2026-12-16

- ring lock: the dial's numbers stay upright as they go round (each number laid along the rim was a rotated layer redrawn every frame: 14 fps while turning).

## touch 1.47.1 — 2026-12-16

- ring lock: the dial draws less per frame (no knurled rim: 17 fps on the device with it); the log counts the turn and the door apart.

## touch 1.47.0 — 2026-12-16

- ring lock, new look: a safe door. Dark brushed steel (both themes) with screws and two bolts, a combination dial numbered 0–90, a grip on the rim and a fixed index at 12 o'clock; the time and date sit on the dial's fixed hub. The whole dial turns under the finger and the groove round it lights blue to green. Done: the dial snaps the rest of the way home and clicks against the index, the bolts draw, the door kicks and slides off to the left (0.64 s); no touch reaches the page until it is gone. The ring's radius is now where the grip sits (126 px, was 100). The log lines `turned` and `door open` give the frames drawn and the slowest one.

## touch 1.46.2 — 2026-12-16

- ring lock: a contact resting on the knob no longer keeps the lock lit (only a turn that moves restarts the 8 s); a power menu opened over the lock (a key held in a bag) closes and goes dark with it, and a new press on the menu restarts the 8 s; only locks woken by a double tap count towards resting the double tap (a glance with the key does not).

## touch 1.46.1 — 2026-12-16

- the first touch after a wake is no longer lost when the screen had sat still since the wake (the gate waited for a release it never read); a finger already down at the wake still counts only after it lifts. The ring lock's help line is back at rest when a lock nobody turned goes dark.

## touch 1.46.0 — 2026-12-16

- ring lock against presses in a bag. A screen back from dark shows a lock first (the home verdict, the time and date inside a ring); holding the knob at 12 o'clock and going round clockwise unlocks, and nothing on the page can be pressed until then. A lock nobody turns goes dark again after 8 s; three of those in 2 minutes stop the double tap from waking the screen for 10 minutes (the power key still does). A screen that dimmed by itself less than 5 s before comes back unlocked; the USB sheet, the pairing card and the way back from standby are never locked. Setting 系统 › 屏幕 › 转环解锁 (`ring_lock` in `ui.conf`, on by default).

## sentinel 1.7.1 — 2026-12-14

- the alert SMS also deletes the row a failed send leaves in the firmware's store (tag 3), not only the sent copy (tag 2); only rows tagged 2 or 3 are ever picked.

## core 1.142.0 — 2026-12-14

- sms: the firmware's SMS store no longer fills up with failed sends. A send (alert SMS, `sms.send`, plugin `sms.send`) now deletes the outbox row it left (tag 2 sent copy or tag 3 failed send, by tag, never a received message or a draft); a sweep two minutes after start and then hourly deletes failed-send rows older than 1 h (at most 50 a time). Cause: 76 failed alert sends had taken a device to 95/100 and the firmware refuses new SMS when full.
- sms: the doctor has a row 「短信容量」 (`NV 19/100 (failed 0), SIM 8/40`, from the per-box totals; `sms_nvused_total` is always 0); NV at 90/100 or more puts one `sms-nearly-full` line in the inbox (not texted; again after 24 h while it stays full).
- sms: the legacy list (`normalize_lists`) keeps a row it cannot decrypt, as the main path does; the journal's dedup key for an unopened envelope is the firmware id and time, so one SMS read with different ciphertext is one entry (1128-S2).

## core 1.141.1 — 2026-12-13

- the doctor's 「电池健康」 row no longer says how much of the high-charge time was 「偏热」: the driver's bands above "Good" start near 38 °C, not at the 47 °C the 温度 row calls warm. `high_soc_warm_min` in `/api/battery` stays, documented as those bands.

## touch 1.45.2 — 2026-12-13

- `ui.conf` keeps only the keys the owner has a say in: those already in the file, those changed since it was read (even back to the default), and any not at the default. A key never set stays out, so a later release's new default reaches it; a key once written is never dropped, so an upgrade never changes a choice. Files from before (every key in them) keep every key.

## lweb 1.80.0 — 2026-12-14

- lweb: new page 「谁在走代理」 (`/services/chill/who`, opened from the CHILL page's dashboard row; 1214-D1): reads mihomo's own `/connections` once when opened or on 刷新 (no poll, no stream, nothing sent) and lists the targets going through the proxy, grouped by host and exit node, with connection count and bytes up/down. CHILL off or unreadable shows a line, not an error.

## lweb 1.79.0 — 2026-12-13

- the battery card names both health figures and both cycle counters by source, and adds time at high charge, the stock long-charge protection and the charger type (while plugged in), when the core reports them. Requires: core 1.141.0 for the new rows (older cores: the card is as before).

## core 1.141.0 — 2026-12-13

- `/api/battery` adds `health_zte` (null without the nodes): the vendor driver's own battery records, read-only — `soh` (charger firmware estimate), `cycles_record` (its cycle counter, separate from the fuel gauge's `cycle_count`), `high_soc_min` / `high_soc_warm_min` / `recorded_min` (minutes in `scene_record`, summed by key over every temperature band, the overlapping `charger_*` set left out), `customer_mode` (long-charge protection), `ui_chg_policy_mode` (raw; 5 is set by every charge stop, ours included), `charger_type` (`usb_real_type`, null when Unknown). Doctor gets an informational 「电池健康」 row from the same reader (no row without the nodes; `DOC_BATTERY_ZTE`, `DOC_QCOM_BATTERY`).

## core 1.140.1 — 2026-12-13

- 手动优先's re-test of the backup region keeps that region's pinned node: the pin is read before the group test and put back after it, whatever the test gave (mihomo drops it when the test starts). (1211-M1)

## touch 1.45.1 — 2026-12-13

- CHILL's 测速 on an auto group (a region, 家里出口) no longer drops the node you pinned there: mihomo clears an auto group's pin when a group test starts, so the page puts it back when the answer is in (or the test is dropped). A group without a pin is only tested. (1211-M1)
- `ui.conf` (the screen's settings) is written whole: a temporary beside it, synced, then renamed over, so a power cut while saving can no longer leave an empty file that silently puts every setting back to its default.

## touch 1.45.0 — 2026-12-13

- 全局 and 全部直连 take two taps (on the CHILL page grid and in the abroad exit sheet), the first one turns the choice orange and says "tap again"; stray taps had switched them. Home says "paused while the screen is off" / "paused while hot" instead of "CHILL not running: all direct" when chill.sh stood CHILL down by itself. 全局's subtitle reads 全部走节点.

## chill 1.7.0 — 2026-12-13

- in Global mode China destinations go through the node too: `mode_sync` drops the `chillcn` marking rule (ip rule 8998 and the set stay, so the TUN self-heal sees nothing missing) and puts it back in any other mode; it also keeps `GLOBAL` on `🚀 节点选择`. Runs on `chill.sh mode-sync`, on every mode restore and on the minute tick (catches panel changes). Only with `CHILL_CN_SET=1`; with the CN ranges in `route-exclude-address` it logs that China stays direct. LAN, tailnet, per-device bypass and the device's own traffic still skip the TUN. AI follows the node; the AI gate still decides.

## core 1.140.0 — 2026-12-13

- Global exit now really sends everything through the chosen node: before setting mode `global` the core points mihomo's built-in `GLOBAL` selector at `🚀 节点选择` (left alone it sat on DIRECT or on a node once picked in a panel, so 全局 was often all direct while the screen said "through this node"); from 直连 · AI 不动 the main group first goes back to a node, as for 代理. After any exit change the core starts `chill.sh mode-sync` so China traffic follows at once.

## core 1.139.0 — 2026-12-13

- an AT command of our own that was left behind and still holds the AT lock or a port is now told apart from somebody else's use (1212-M2): other commands that time out on that lock or port fail with `AT port stranded: …` (kind `stranded`; the older texts and kinds are unchanged), `/api/health` lists them under `at_stranded`, and the doctor shows an AT port row. Held for 5 minutes with no call on (the core's call state, its call list file and phone's live-call file all say none), the core tells the inbox (`at-stranded`) and exits for procd to start it again, which frees the lock; nothing is sent to the modem. At most once per boot (after that it only reports), and not while the stuck thread is in uninterruptible sleep. "No call" means nobody bridges one: a call the modem still holds after CLCC gave up is hung up by the restarted core's startup check, as after any restart. The file the doctor reads is cleared when the core starts.
- when CLCC gives up during a call (10 failures in a row), no AT+CHUP is sent if the last failure says the port cannot take one (busy, held, stuck, stranded, no port); a modem error still gets the one hang-up as before (1212-M3, first half).
- the doctor's Alert SMS row words the last result in Chinese (not sent abroad, over the limit, …) instead of printing `suppressed-abroad`.

## chill 1.6.3 — 2026-12-13

- A hot reload counts only once mihomo has taken it (1212-D1). When the carrier DNS changed and the reload failed, it was still recorded as done and never tried again, so direct lookups kept the old carrier's DNS; now it is retried after 1, 2, 4 and then every 5 minutes. The exit mode is put back whether the reload worked or not, and again on the supervisor's next 5 s beat, so a reload that finishes after the timeout no longer turns "All direct" or "Global" into rule (the core's 10-minute mode check could still catch rule inside that 5 s; not seen).
- CHILL running but LAN DNS not handed to mihomo (dns.listen did not answer at start, or something put dnsmasq back) is now noticed every minute: it takes DNS over as soon as dns.listen answers; until then `chill.state` says `running` with reason `dns_not_taken` and the AI gate counts CHILL as not running, the same rule the core uses (1212-D3). Before, the two disagreed and dnsmasq was restarted twice a minute. dns.listen not answering for two minutes in a row counts as a crash, like the API check. The probe is now `dns-probe.luyaz-chill.invalid`, made fake-ip by the first fake-ip-filter line in the template, so mihomo answers it locally and weak or no signal never counts (it was www.gstatic.com).
- Standing direct because of give-up, pause, missing rule sets, no cellular route, a busy port or a failed render now enters direct once per reason instead of every 5–30 s (each time a full `/proc` scan, a state write and a log line), and the outer loop trims the log too (1212-D5).

## sentinel 1.7.0 — 2026-12-12

- in global safe mode (`/data/luyaz/SAFE`) the sentinel no longer reports the core down or restarts it (the inits leave it down on purpose); it queues one `safe-mode` alert per SAFE mark, with the mark's line as the text, and texts it itself since the core is not running. The same SAFE mark is not said again after a reboot or a sentinel restart.

## chill 1.6.2 — 2026-12-12

- `chill.sh ai-gate boot` closes the AI gate once per boot unless the core has already checked this boot's link (1212-D2③/D12). The block file is in `/tmp`, so it was gone after every boot: in safe mode (core and CHILL never start) or with CHILL switched off, AI domains resolved and went out direct; with CHILL on they did until it took over DNS. Opening stays as before (CHILL in rule mode, the core's check, global through the core). Off with `CHILL_AI_STRICT=0`.

## sentinel 1.6.1 — 2026-12-12

- the same alert library as the core (1212-L1): knows `sms-stuck` is inbox only, and notes a send the device never answers when it is the one sending.

## core 1.138.2 — 2026-12-12

- an alert SMS the device never answers is visible now (1212-L1): the same one not sent (`NotSent`) for 10 min puts one `sms-stuck` in the inbox (which one, how long, how many wait behind it); it is still sent again every round, never skipped (D15 unchanged). The doctor's Alert SMS row shows how many are queued and the last result, and turns yellow when one is stuck.

## core 1.138.1 — 2026-12-12

- a change the engine had already sent, still waiting for the write lock (or the Wi-Fi lock), is dropped when its transaction was cancelled in the meantime: an Agent's queued write or rollback no longer lands over the owner's newer write of the same item, and a write interrupted by a safety write (data/roaming off) no longer lands after it. A radio-mode switch checks once after the Wi-Fi lock and then runs to the end. Logged as "superseded while its write waited".

## chill 1.6.1 — 2026-12-12

- in safe mode (`/data/luyaz/SAFE`) `chill.init` runs `chill.sh restore-dns-if-orphan` once before returning, and that check counts safe mode as "CHILL won't start": a hard reset that lands in safe mode no longer leaves the LAN's DNS pointing at a mihomo that never starts.

## lweb 1.78.3 — 2026-12-12

- SIM page on a dual-slot unit: the status, PIN lock and attempts are labelled as slot 1's (the firmware's `sim_*` fields); with data on slot 2 the page says the firmware's PIN interface names no slot and which card it acts on is not verified, so not to enter a PUK then.

## core 1.138.0 — 2026-12-12

- the boot-time CHILL DNS orphan check and its doctor row count safe mode as "CHILL won't start" (the same judgement as `chill.sh`).
- Wi-Fi DFS guard: when the fallback is due to go back, the old 5 GHz channel and width are put back only if wifi1 still holds the fallback's own values; a channel or width set since (web, touch screen, a radio-mode change) stays, and the override is dropped (`last_event` `kept`).
- on a dual-slot unit whose current slot's card is locked (PIN/PUK) or not ready yet, the standby signal sampler no longer reads that slot, and the standby reading is shown on the slot it came from only (it was put on both).

## lweb 1.78.2 — 2026-12-11

- a secondary carrier the network configured but has not activated (the -140 dBm floor in nrca/lteca) is no longer counted as a carrier: not in the carrier count, not in the total bandwidth, not in /bandlock's bands in use, no -140 reading.
- the CHILL panel proxy judges and sends the path as the URL parser leaves it, so `/chill-api/./upgrade` or `%2e/upgrade` no longer reach mihomo's /upgrade (the core stays the one the kit pinned).
- the session list is written owner-only (0600) instead of by the umask.

## core 1.137.1 — 2026-12-11

- every QMI request the core sends (standby-slot signal, card status) is checked against an exact list (service, message, TLV bytes) before it leaves; a subscription index other than slot 1/2 and any write are refused and logged.
- the location history and the SMS-forwarding config/state are written owner-only (0600) instead of by the umask (an existing SMS-forwarding file changes on its next write).

## touch 1.44.1 — 2026-12-11

- on a dark screen a touch or the power key wakes only the input readers (touch read, key poll) for one pass, then they pause again; refresh() and the rest wake only when the input lit the screen (a double tap, the key). Before, every touch report on a dark screen (a palm, a pocket) ran a full refresh with its background reads. A dark screen's poll() never waits less than 20 ms. `LUYAZ_UI_LOOPSTATS` counts dark wakes.

## core 1.137.0 — 2026-12-11

- doctor's screen row warns when the touch UI is running but its main loop hasn't moved for 30 s.

## sentinel 1.6.0 — 2026-12-11

- each 60 s round reads the touch UI's heartbeat; a luyaz-ui whose main loop has not moved for 30 s gets one log line with each thread's wait channel, and one more when it moves again. Recorded only: nothing is stopped (first version, to see whether it ever happens and how long a normal pass gets).

## touch 1.44.0 — 2026-12-11

- the main loop writes a heartbeat, `/tmp/luyaz/ui.beat` = `<pid> <CLOCK_MONOTONIC ms>`, rewritten in place at most once a second (the loop already wakes every second lit, every 5 s dark: no extra wakeup).

## lweb 1.78.1 — 2026-12-11

- the process monitor's result says why each one was not killed (from the core's `reason`; an older core gets the old line), and the confirm no longer prints a fixed kill list of its own.

## core 1.136.1 — 2026-12-11

- kill-bloat stops only what it says it stopped. It reads the device's own `zte_topsw_daemon.conf` each time and never touches a daemon listed there (the global device lists `zte_topsw_tr069_sub`, which was on the kill list and got SIGKILL); unreadable, the whole request is refused and `top` marks nothing killable. A daemon with an init script is stopped through it (they all respawn under procd, so a SIGKILL came straight back yet was reported killed); the rest get SIGTERM, then SIGKILL. A target counts as killed only once gone with no new instance; the others are skipped with a `reason` (`protected`, `not_listed`, `restarted`, `still_running`). Waits at most 6 s.
- a login session's 12 h now runs on the boot clock, so a wall-clock jump (NITZ, SNTP) no longer ends or stretches it; `expires_at` in the reply is still unix seconds.

## sentinel 1.5.5 — 2026-12-11

- an alert SMS whose send call failed is judged the same way by the core and the sentinel (D15): ubus timed out, unknown error, lost connection or the SMS service not registered → not sent, goes again next round; only a call ubus refused (invalid argument, method not found, permission denied, not supported) is recorded as failed. The core used to record every failed ubus call as failed, so a timed-out alert was never sent again.
- before the vendor UI or the explanation frame gets the screen, a backlight level the touch UI held dark and never lit again (`/tmp/luyaz/ui-bl-hold`) is written back (held to `max_brightness`; a marker without a level is only removed; a failed write keeps the marker). Skipped while a luyaz-ui still runs, so it never races that UI's own writes; with no marker nothing changes.

## touch 1.43.0 — 2026-12-11

- 「被拒记录」 on 运营商选择 gets the same switch on top (core ≥ 1.136.0) and 「· 自动不稳」 on those rows; the note no longer says nothing is switched.

## lweb 1.78.0 — 2026-12-11

- 「Refused by networks」 on the mobile network page gets the switch 「Try other networks on a poor signal」 (on/off, read back from the core; not shown with a core before 1.136.0) and marks the networks where automatic doesn't hold. The note under it no longer says nothing is switched.

## core 1.136.0 — 2026-12-11

- registration recovery 「automatic doesn't hold」 (design reg-recovery §3 step 2): a weak-signal try that registered and went back to automatic, then fell back to a weak signal on another network starting within 30 minutes and lasting 10, marks that network for this SIM; weak-signal tries leave it alone until the next restart (`Hold::Unstable`) and a notice says it can be picked by hand. Restricted-service rounds still go round every network. The marks are kept in `reg-rejects.json` (`ledger.unstable`, this boot's only).
- an alert SMS whose send call failed is judged the same way by the core and the sentinel (D15): ubus timed out, unknown error, lost connection or the SMS service not registered → not sent, goes again next round; only a call ubus refused (invalid argument, method not found, permission denied, not supported) is recorded as failed. The core used to record every failed ubus call as failed, so a timed-out alert was never sent again.
- `PUT /api/netinfo/reg-recovery` `{"on": bool}` (owner only): the registration recovery's switch (`reg` in `roam-guard.json`; the roaming guard's `auto` is kept, the two switches are written one at a time). `GET /api/netinfo/reg-rejects` adds `enabled` and `unstable` (this SIM, this boot).

## lweb 1.77.6 — 2026-12-10

- client details show the width this client got next to each link rate, e.g. 「↓ 1201 Mbps（80 MHz）」; the band row still shows the hotspot's width. Requires: core 1.135.0 (older core: the rates show without a width).

## core 1.135.0 — 2026-12-10

- a radio mode switch where neither the new mode nor the previous one comes back now tries 2.4 GHz alone last (the vendor switch path, never a hostapd of our own) and raises `wifi-mode-2g-only` (texted); when even that fails, `wifi-mode-down` (texted). Before, nothing was tried and nothing was raised. When 2.4 GHz is already on air after the failed roll back it is left as it is. The saved files are set aside as before. `wifi.radio_mode` may take up to 20 min (was 13).
- a radio mode that came up logs the channel and width each AP serves on (a narrower width than the mode's is not a failure).
- the 5 GHz channel guard takes hostapd's radar check (`state=DFS`, CAC) as starting, not down, for up to 150 s (a CAC on 52–64 takes 60 s; not yet seen on a device); an outage already counting keeps counting. `wifi_dfs` gains `cac`.
- Wi-Fi clients gain `link_down_mhz` / `link_up_mhz` (the width of the tx / rx bitrate line), present only when read; `link_mhz` stays the wider one.

## lweb 1.77.5 — 2026-12-10

- on plain LTE the carriers list (home, band lock, cell lock) no longer shows the NR cell left over from 5G (the firmware keeps `nr_rsrp` after leaving 5G); the LTE serving cell is listed instead. NSA and SA unchanged.

## core 1.134.0 — 2026-12-10

- the data slot's signal (`sim.slots[].signal`) is the LTE reading on plain LTE, not the NR one left over from 5G.
- Wi-Fi clients (`/api/netinfo` clients, `/api/network/clients` `wifi`) gain `link_mhz`, the width the client negotiated (from its own tx/rx bitrate lines; `width_mhz` stays the AP's width); present only when read.
- the speed test reads the carrier count once more during the multi-connection download (first signal reading newer than the one at 2 s into the download) and the verdict's radio row counts the larger number: idle secondary carriers come up about a second into a download. New progress field `ca_loaded`; `radio` stays the reading at the start.
- "share" (charge + internet) chosen automatically from a remembered choice is not switched when, with this U60 as USB host, a hub, a USB storage device or a network adapter (a `net/` interface; B31 has r8152, ax88179, aqc111, cdc_ether and cdc_ncm built in) is attached; a choice made by hand is not blocked.
- doctor row `ipa-txq` "Cellular data path": how many times this boot the cellular data netdev's tx queue stalled (`NETDEV WATCHDOG: rmnet_ipa0 … timed out`, counted by the kernel in `tx_timeout`); shown only when it happened. Informational.

## core 1.133.2 — 2026-12-09

- registration recovery follow-ups: network codes compare by number everywhere (key.log and nwinfo give Telcel as `33420`, the operator search and the modem as `334020`; they used to count as two networks), and `AT+COPS=1` uses the spelling of the last operator search when it has the network (12-07: `334020` registered), else the ledger's code as it is (no guessed padding: nwinfo reads Movistar as MNC 3 while the search has `334030`). The next boot's write-back waits for a readable selection instead of giving up for the boot, and waits up to 30 s for the read-back (was 3 s). The pinned "still not back on automatic" notice comes down once it is back. `COPS=0` goes to the same AT port and lock as the manual command. Tests: lost during the stay, the eSIM/APN/search gates, a #11 tried again after the identity changes.

## core 1.133.1 — 2026-12-09

- a round of the registration recovery that carried AcT 7 (refused with #27) but that the modem never took (the `COPS=1` failed, was refused or not answered, so the selection stayed automatic) now still puts the mode preference back: the `COPS=0` the round always sends widens an automatic selection to `TCHGWL_5G` (u60g 12-09), and only `Only_LTE` used to count as the round's doing for AcT 7. `TCHGWL_5G` now counts for every round. See `docs/designs/reg-recovery.md` §3b.

## core 1.133.0 — 2026-12-09

- a manual network that has no service (or only restricted service) for 10 minutes in a row is given up: back to automatic selection, the mode preference put back and read back (12-05 Mexico: the manual pick left `Only_LTE`, 15 hours without service). The original preference is saved in `/data/luyaz/core/manual-pref.json` before a manual register (only from automatic; a second pick keeps the first) and written back after every way to automatic: a failed guard, "back to automatic", a restart, the watch; nwinfo is waited for (≤ 60 s), a preference that does not read back after two writes is pinned as a notice. A call, an eSIM job, an APN trial, a roaming round or a search restarts the 10 minutes. See `docs/designs/reg-recovery.md` §3d.

## lweb 1.77.4 — 2026-12-09

- Home and signal page on 3G/2G: the last LTE readings the firmware keeps are no longer shown as a live LTE carrier (it said "1 LTE carrier" and RSRP −125 under "Signal good" while on WCDMA). RSRP, RSRQ and SINR say "Not reported on 3G", the carrier tile "No carriers on 3G"; band and cell lock pages see no carrier either.
- Home header: the operator mark goes with the network name next to it only when both name the same operator. While moving between networks the firmware's registered network and network name can differ for a while (Telcel mark over "Movistar"); then only the name shows.

## touch 1.42.5 — 2026-12-09

- Radio mode: the two MLO modes say "Not verified yet" instead of "Not on this device", still greyed out; a tap says MLO is not verified on this device yet. Why: only 2.4+5 GHz was tried, once (the second link did not come up), 2.4+6 GHz never was, and the chip and the vendor software both have an MLO start path.

## lweb 1.77.3 — 2026-12-09

- Radio mode: the two MLO modes are marked "not verified yet", and the note and the refusal say the same; they still can't be picked, and the core still refuses them.

## touch 1.42.4 — 2026-12-09

- 管理网页 in English is "Web admin" (glossary).

## lweb 1.77.2 — 2026-12-09

- the version list names luyaz-web "Web admin" (glossary: web admin, capitalised when it stands alone).

## core 1.132.1 — 2026-12-09

- doctor shows the safe-mode row for any `/data/luyaz/SAFE` the inits would obey (`[ -e ]`), including a directory or an unreadable file; before, only a readable file gave the row. The 管理网页 alert word is "Web admin crash" (glossary).

## core 1.132.0 — 2026-12-09

- doctor shows `safe-mode` first while `/data/luyaz/SAFE` exists (J1 global safe mode: when it was entered and why).

## scripts 1.15.0 — 2026-12-09

- global safe mode (1209X-J1). `luyaz-recover.sh` counts unasked short boots (a boot that did not live 10 minutes; planned reboots and reason codes 1150/1152/1112/1155/1185 are not counted, and neither is the boot where the auto-rollback acted); 3 in a row, or the auto-rollback giving up after `WATCH_MAX` versions, write `/data/luyaz/SAFE`. While it exists the inits of `luyaz-core`, `luyaz-web`, `luyaz-phone`, `luyaz-audio` and `chill` start nothing; stock services, SSH, Tailscale and the sentinel run as usual, `rc.local` is untouched. The owner leaves it by deleting the file (`tools/luyaz safe on|off|status`). `luyaz-recover.sh` replacement and the init files need the usual step of their own (ask first). `doctor` shows a `safe` row while it is on.

## scripts 1.14.0 — 2026-12-09

- `rpc-acl.sh` checks the same 11 methods.
- cross-repo test reads the core from `crates/luyaz-core` (data-service is gone) and the headline table from `DESIGN.zh-CN.md`; on a manager checkout a missing file is a FAIL, not a silent skip.

## core 1.131.0 — 2026-12-09

- doctor `phonehome` is a warning when TR-069 is on with an ACS set, or MQTT reporting is on and its client runs; the stock idle state stays ok.
- doctor `rpc-acl` asks rpcd about 11 `zwrt_mc.device.manager` methods instead of 6 (adds `adb_switch_no_login`, `device_reset`, `set_device_info`, `device_restore_proc`, `device_resest_backuprestore_proc`: not anonymous in the B31 ACL, but a firmware that opens them now shows).
- new doctor row `lan-ipv6`: with CHILL installed and IPv6 on br-lan, a warning (no `lan-ipv6-off` flag: a client with its own DNS goes around CHILL and the AI gate over IPv6, and how to turn it off; flag set but still on: the core is not turning it off). The default is not changed.

## core 1.130.0 — 2026-12-09

- Doctor: while Wi-Fi broadcasts, its row names each AP's band and actual width (e.g. "Broadcasting · 2.4G 40 MHz · 6G 320 MHz"); an AP running narrower than set says both ("5G set 160, running 80 MHz": what 5 GHz's automatic channel does when it does not get 160). The band comes from the core's wifi block, so it is right after a radio mode change; the actual width from `iw dev <if> info` (`DOC_IW` overrides). Informational only: it never makes the row a warning, and with no answer from the core or `iw` the row says "Broadcasting" as before.

## core 1.129.2 — 2026-12-09

- Radio modes: after the new mode comes up the settings are read again; when they are not the mode, it is planned again from what is there and switched once more. Why: band steering going from on to off (2.4+5 one name -> any 6 GHz mode) makes the vendor daemon rename the second network `<name>_5G`, so "one name" came up as two names (u60g, from the touchscreen, 3 of 3); on the second round band steering is already off and nothing is renamed.

## lweb 1.77.1 — 2026-12-09

- The "6 GHz only" dialog no longer says the touchscreen can't change the radio mode: since touch 1.42 the Wi-Fi page has "Radio mode".

## touch 1.42.3 — 2026-12-09

- Radio mode: a switch that ends while the screen is asleep (a revert takes minutes) still shows its result on the row when the screen wakes; the result's few seconds count from then. The switch is also judged after the transaction list is read, so a target read back while the core is still verifying is not called done early. Requires: core 1.129.0.

## touch 1.42.2 — 2026-12-09

- Radio mode: when the core's transaction ends on a mode that is neither the one asked for nor the one it was in (something else changed Wi-Fi meanwhile), the row says "Not changed: the mode was changed elsewhere" instead of "put back". Requires: core 1.129.0.

## touch 1.42.1 — 2026-12-09

- Radio mode list: the transaction row under the status bar ("Confirming · 1:23", "Changed elsewhere") no longer sits on top of the list's title and first mode while the list is open. Requires: core 1.129.0.

## touch 1.42.0 — 2026-12-09

- Wi-Fi page: a "Radio mode" row in the Hotspot card shows the current mode (the ten modes of core 1.129.0; "Custom" when the core reports `custom`). Tapping it opens a list with the current mode marked; the two Wi-Fi 7 MLO modes are greyed, say "Not on this device" and send nothing. Picking another mode asks first: Wi-Fi restarts and connected devices drop for about 20–60 seconds, the device puts the old mode back by itself if the new one does not start; a 6 GHz mode adds "6 GHz uses WPA3 only; devices without 6 GHz don't see it", a single-band mode adds "devices that only support other bands can't connect". Confirming sends `wifi.radio_mode`; the row says "Switching…" until the core reads the target back ("Changed"), and "Not changed, put back" when the core reverted it (or "did not accept it"); no answer in 5 minutes says so and points to the change log. Tapping the current mode says it is already in it; another Wi-Fi change running says to wait; Wi-Fi off says to turn it on first (the core's own refusal). Requires: core 1.129.0 (an older core reports no mode and the list says it cannot read it).

## touch 1.41.0 — 2026-12-09

- Wi-Fi page: the band switches and the channel row are named by the band each radio is really on (2.4G / 5G / 6G band; 2.4G / 5G / 6G channel), read from the core `wifi` block, so a 2.4+6 GHz unit says "2.4G band / 6G band" and "6G channel" (a 6 GHz or 2.4 GHz channel shows the uci channel and width; 5 GHz in the second radio keeps the DFS guard reading). In a single-band mode (2.4, 5 or 6 GHz alone) the second switch is greyed, says "Not used in this mode", cannot be tapped, the master and first switch write only the first radio, and the channel row shows the first radio's. Requires: core 1.129.0 (an older core has no band fields and the page reads 2.4G / 5G as before).

## core 1.129.1 — 2026-12-09

- Radio modes: leaving "5+6 GHz together" gives 6 GHz its 320 MHz back (the 160 was that mode's, not a choice; on u60g a switch back to 2.4+6 stayed at 160). A width picked on 2.4+6 stays.
- The vendor Wi-Fi switch (`zwrt_wlan set`, `wifi_set_notify`) answers with nothing when it takes the call; no longer logged as a failure.

## lweb 1.77.0 — 2026-12-09

- The Wi-Fi page gains "Radio mode": the ten modes as listed, the two MLO ones marked not supported on this device and not pickable. A switch goes through a dialog (devices drop for about 20–60 s, the device goes back by itself when the new mode does not start, 6 GHz is WPA3 only, guests go off) and is followed as a transaction. The two networks are titled by the band their radio is on (2.4 / 5 / 6 GHz); on 6 GHz the channels are the PSC ones, widths go to 320 MHz (160 beside 5 GHz) and security is WPA3 only. Requires: core 1.129.0 (an older core does not report the mode and the section is not shown).

## core 1.129.0 — 2026-12-09

- New transaction `wifi.radio_mode` (item `wifi.radio`, value `{mode}`): 2.4+5 one name / two names, 2.4+6 one name / two names, 5+6 together, 5, 6 or 2.4 GHz only. With the vendor Wi-Fi off (driver unloaded) it writes `wireless` and both driver ini copies (`/etc/misc/wifi/`, `/data/vendor/wifi/`; each original kept once as `wifi-ini.*.orig`), switches on and waits for the expected APs to be ENABLED; two tries, then the `wireless` and ini saved before the switch go back. The save is `/data/luyaz/core/radio-switch/`: a core stopped mid-switch, or a reboot, rolls back on start; when neither side comes up it is renamed `radio-failed/` and left. `wlan0` is on in every mode (2.4 GHz off alone stops all Wi-Fi). 6 GHz modes always run `lbd=0` (vendor band steering copies 2.4 GHz's security over and 6 GHz does not start); the 5 GHz DFS ini values follow the channel. The two MLO modes are refused (measured on u60g 12-09: the vendor scripts do not start them, and a failed try leaves Wi-Fi stuck).
- The Wi-Fi block's two radios carry `band` (`2g`/`5g`/`6g`) and the block reports `radio_mode`; the Wi-Fi share list takes `band` from the radio (a 6 GHz network is no longer called 5G). `wifi.settings` takes only WPA3, PSC channels and widths up to 320 on 6 GHz, and no 320 elsewhere.
- The 5 GHz channel guard only runs while the second radio is on 5 GHz, and forgets a remembered fallback when the mode moves it (it took 6 GHz ch37 at 320 MHz for DFS and after 90 s wrote ch36/EHT80).
- The layout guard reasons by radio: the first radio off with the second on is still refused; guests only run on the stock 2.4+5 layout.

## lweb 1.76.0 — 2026-12-09

- CHILL page, Device bypass, goes by device: switching on a device with a MAC bypasses it by MAC and moves its old by-IP entry over; a row bypassed only by IP says "by IP"; the stale warning now says the device can't be found and suggests switching it on again; the note says a device using this router's DNS still reaches sites by name through CHILL. Requires: core 1.128.0 (an older core ignores `macs`, and the readback reports it as not applied).

## core 1.128.0 — 2026-12-09

- on start, first sends SIGTERM to any `ubus listen` a previous core left behind (parent is init, last argument `luyaz_listen_probe`) and logs one line. Why: exec of `ubus` changes SELinux domain (`sys.subj` → `ubus.subj`), which clears `PR_SET_PDEATHSIG`, so after a SIGKILL or abort of the core it stayed around.
- `/api/services/chill/bypass` gains `macs`; a PUT may carry `ips`, `macs` or both, and a list it leaves out stays as it is (older pages and scenarios send only `ips`); MACs are checked and lowercased, and while CHILL runs the elements of `inet chillbyp` are replaced in one go. `stale` is now worked out by core (bypassed IPs on br-lan's subnet with no lease and no neighbour entry); it used to come from chill.state's `bypass_stale`, which was always `[]`, so the warning never showed. Requires: chill 1.5.0 (an older chill.sh has no such table; the MAC list takes effect once the new script runs).

## chill 1.5.0 — 2026-12-09

- the template turns on mihomo's own time sync (`ntp`, `ntp.aliyun.com`, every 30 minutes, `write-to-system: false`, so the system clock is left alone): the device epoch runs 8 hours ahead of real UTC, so by their protocols' time windows, nodes that put a timestamp in the handshake (SS2022, VMess, REALITY) are expected to fail as a whole (no such node has actually been run); mihomo keeps running when the time server can't be reached; today's anytls / ss-aead nodes are not affected.
- per-device (MAC) bypass: the `CHILL_BYPASS_MAC` list goes into the set of nft table `inet chillbyp`, which sets bit `0x2000000`; rule 8996 sends it to the main table, so a device that takes a new IP address stays bypassed. Changing the list only swaps the set's elements: no reload, no dropped connections. The per-IP `CHILL_BYPASS_IP` stays (for sources behind another router or on the tailnet). New rule 8995: LAN packets to the fake-ip range (198.18.0.0/16) always enter the TUN, so a bypassed device that asks this router for DNS and gets a fake address still connects (its connections by name still go through CHILL).

## core 1.127.0 — 2026-12-07

- `sms.send_raw` tells a definite refusal (the firmware said no, command status 2, or the call never reached `zwrt_wms`) from an unknown result (ubus timed out or broke off, or no final status in 10 s): the unknown one now answers `ok` with `status: "unknown"` instead of a failure, and the send call is still made once. Which ubus errors count as "never reached" is a fixed list (not found, invalid argument/command, method not found, permission denied, skipped, and the CLI's same exit codes). The change log lists such a send as 「结果未知」 (amber), not 「已改」.

## lweb 1.75.0 — 2026-12-07

- sending an SMS from /sms/compose: when the core can't tell whether it went out (`status: "unknown"`, or no reply in 40 s) the page says 「结果未知：…可能已经发出。先到短信页看「已发送」…」 (amber) and empties the form, instead of 「没有生效」 with the text left in place, which invited a second paid send. With an older core it behaves as before (that core reports these as failures).

## core 1.126.2 — 2026-12-07

- the touch logo and operator name tables also know Movistar Mexico as 334-003.

## lweb 1.74.1 — 2026-12-07

- Movistar Mexico gets its logo: the network broadcasts the 2-digit MNC "03" (reported as 334-003), not the 030 the table had, so the home page showed the letter badge.

## lweb 1.74.0, touch 1.40.0 — 2026-12-06

- touch, 运营商选择 page: the same 「被拒记录」 card under 手动选网 (up to 6 rows of the SIM in now), read every 20 s only while the page is on screen; hidden with an older core.
- Mobile network page: a 「Refused by networks」 section lists the networks that turned down the SIM in now (from core 1.121.0's registration rejects ledger): network, radio, the cause in words, how many times, when, and whether it was before the last restart. Read only; with an older core the section is not shown.

## core 1.126.1 — 2026-12-07

- registration recovery waits 25 s (was 8 s) for the answer to `AT+COPS=1,…`: on 12-07 Telcel answered OK after 23.8 s when chosen by hand over Movistar. At 8 s the try read as unanswered and the AT port was left marked stuck, so the `COPS=0` after it had to wait for the late answer.

## core 1.126.0 — 2026-12-07

- registration recovery on **restricted or no service goes round every network, like a phone** (12-06 owner: after one network refuses, the U60 stopped trying the others; `docs/designs/reg-recovery.md` §3c): instead of only the network that last served the card, one network per round, a round every 15 minutes (48 a day at most): first the networks this identity had service on, then the ones seen that did not refuse it (the last operator search, temporary refusals, other identities' refusals), then the ones that refused it, the one it sits on included (#14/#11 too; each such network at most once an hour; #27 only in the LTE form when the mode preference can be put back). Networks never tried go first, then the one tried longest ago. Each try and its way back are as before (`AT+COPS=1,2,"<plmn>"`, then automatic and the owner's preference). Weak service keeps its own rule (three a day).

## core 1.125.0 — 2026-12-07

- AI gate: the geo database is one source asked in turn — ipinfo.io, then ipwho.is, then api.country.is — until one gives a country for the address the AI edges saw. On 12-06 ipinfo answered 429 (rate limited) from CMI roaming in Mexico; with the edges alone counting once, every lookup was "unknown" and AI stayed blocked. Still two independent sources must agree.

## core 1.124.0 — 2026-12-06

- AI gate keeps **the last answer for a day**: a redial (new address), a reboot or a strict ↔ floor switch used to drop the gate's verdict, so AI stayed blocked until the lookups came back clean — minutes on a weak link. The last definite answer is now kept in `/data/chill/ai-last.json` (a salted hash of the IMSI, the serving MCC, the countries the answers gave), carried over to the new route at once and asked again in the background (after a new route and every 3 hours, never faster than the retry back-off). An inconclusive answer changes nothing; a definite elsewhere still blocks. Another SIM identity or another serving country is asked first, as before. Across a reboot it is only used once the sentinel says the clock has settled. chill.sh is unchanged (the core writes the verdict line for the new route).

## core 1.123.0 — 2026-12-06

- registration recovery also on **restricted or no service** (`docs/designs/reg-recovery.md` §3c): the rejects ledger now also notes which networks gave each SIM identity service (`served`, weak counts; 50 kept, rewritten at most hourly). After 10 minutes of restricted or no service — only when the outage is known not to be expected (SIM present, not airplane, data on, roaming allowed while roaming) and the identity is fully read — the core tries the network this identity last had service on (not the one it sits on, within 14 days, not refused for good since) with `AT+COPS=1,2,"<plmn>"`, then goes back to automatic and the owner's mode preference exactly as on a weak network (same marker, budget and switch). Without such a network it falls back to the refusals as before. Why: on 12-05/06 the main unit sat about 12 hours on Telcel (334-20) with restricted service after Telcel had refused the card's data (#14), while Movistar (334-03) served the same card; the stock data state stayed "connected" and nothing moved it until a manual restart.

## core 1.122.0 — 2026-12-06

- registration recovery (`docs/designs/reg-recovery.md` §3): on a **weak** network (service, but 3G/2G, or LTE/NR RSRP ≤ −115 dBm / SINR ≤ −5 dB, for 10 minutes) the core tries one network the rejects ledger says is worth it with `AT+COPS=1,2,"<plmn>"` (AcT 7 only after a #27), waits up to 90 s for the registration, stays 2 minutes, then `AT+COPS=0` and writes the owner's mode preference (`net_select`) back and reads it back. Every way out does the same (registered, refused, timeout, AT trouble, a call, a person); the marker `/data/luyaz/core/reg-trial.json` is on disk before the modem is touched, so a restart or a stuck port is put back by the next look (30 s), and no new try starts meanwhile. Never with no service or restricted service, in a call, during an eSIM job, an APN trial or a search, in the owner's manual selection, or within 10 minutes of a person's write. Budget: one per network per 30 minutes, three a day (in `reg-rejects.json`); switch `{"reg": false}` in `roam-guard.json` (no field = on, an unreadable file = off). A preference that can't be written back (the stock selection dropped the write) is told in a pinned notice, no further try this boot that needs it, and the next boot sets it once more. `GET /api/netinfo/reg-rejects` adds `last_try`. While a try runs the card watcher and the roaming guard keep off.
- the roaming guard's switch keeps the other fields of `roam-guard.json` (it rewrote the file with `auto` only, which would have dropped `reg`).

## core 1.121.0 — 2026-12-06

- registration rejects ledger (read only): once a minute the core reads the modem's new `reject info` lines in `/data/logfs/key.log` (and `.0`) and keeps them per SIM identity × network × radio in `/data/luyaz/core/reg-rejects.json` (200 rows). `GET /api/netinfo/reg-rejects` lists them with the cause in words; only the ICCID's last four digits go out. Lines already in the log at the first scan are not filed (their age is unknown). Nothing is written to the modem.

## core 1.120.1 — 2026-12-06

- the eSIM switch's internet check after data is back uses the same source as the recheck (a global address, else the carrier-NAT IPv4). On an IPv4-only APN it said `skipped` before; now it probes. Read-only either way: it only fills `net_check`.
- the doctor's 「推送密钥档」 row says when a key file is a link or not a plain file, instead of reporting its 777 and owner.

## core 1.120.0, phone 1.34.0 — 2026-12-06

- core: doctor has a 「推送密钥档」 row: luyaz-phone's pairing, identity and APNs key files must be 0600 and owned by the phone user (group/other bits or another owner is a warning, naming the files). No row without the phone state dir.
- core: the recheck after an approved change and roam guard's bound check fall back to the carrier-NAT IPv4 (10.x, 100.64/10) when the cellular interface has no global address, as device location already does. On an IPv4-only APN (common when roaming) they used to get no answer; with a global IPv6 present nothing changes.
- phone: SMS pushes no longer say in clear whether the message holds a code or which U60 sent it: `aps.category` is always `SMS` and there is no `thread-id`; the App's notification extension already sets `SMS_CODE` and the grouping after decrypting. Voicemail, call outcome and phone-line pushes drop the clear `thread-id` too (App 12-06 groups them by the sealed `u60id`).

## core 1.119.2 — 2026-12-06

- the card lock wait is now bounded (60 s). If another process (kit, manual lpac) holds the lock longer, the call answers "card busy" like any other held card instead of waiting forever; one log line says it gave up.

## core 1.119.1, lweb 1.73.1, touch 1.39.1 — 2026-12-06

- core: Lost & Found follow-ups: the forwarder's direct ubus read now masks `LZ <word> <pin>` texts like `sms.list_after` does; sent copies and drafts (tags 2-4) with `LZ ` are masked only (no PIN check, no count, no queue); only a known verb (WHERE/OFF/LOST/FLASH) is echoed in the mask; "this is my card" with no baseline and no recognised card no longer makes an empty baseline; a stranger-card warning waiting for data is dropped if the owner accepted the card meanwhile; lost mode switched off while a fix was running no longer texts that fix.
- lweb: tests for the Lost & Found agent routes (read token 403, act token passes), the lost-mode confirm on the settings page and the escaped contact words.
- touch: the lost screen stays on top of sheets and menus opened later, and shows all 120 characters of the owner's words (cuts fall on character boundaries).

## core 1.119.0, lweb 1.73.0, touch 1.39.0 — 2026-12-06

- core: Lost & Found phase 3, lost mode (`lost.rs`, `lost_run.rs`): state `off`/`lost` in `/data/luyaz/core/lost.json` (kept over reboots); on from the admin web, the agent, `LZ LOST <pin>` or a stranger's-card warning left standing 10 minutes (only when Lost & Found is set up); off from the web, the agent or `LZ OFF <pin>`, never from the touch screen; `LZ FLASH <pin>` flashes the touch screen for 10 s. While lost: a fix every 15 minutes (60 on roaming, not counted against the web/MCP allowance), the listed numbers are texted only when the place moved beyond the error circle (at most 4 an hour, none while roaming), history entries carry the lost-mode segment `seg`; the owner's words for the lost screen are set with `POST /api/lostfound/contact`; `GET /api/lostfound/screen` is what the touch screen reads. Nothing runs or wakes while not lost.
- lweb: settings page 「找回与防盗」 gets lost mode (turn on with an inline confirm, turn off, the owner's words for the lost screen, 120 characters / 3 lines); the location page draws a track of the running lost-mode segment only; agent API `POST /agent-api/lostfound/lost`, MCP `set_lost_mode` (act token) and `get_lost_found` shows `lost_mode`.
- touch: the lost screen 「此设备已遗失」 with the owner's words covers everything while the core says the device is lost, with no way out from the screen; a tap (or `LZ FLASH`) flashes the screen for 10 s. The screen only reads the state (`GET /v2/api/lostfound/screen`).

## core 1.118.0, lweb 1.72.0, phone 1.33.0 — 2026-12-05

- core: Lost & Found phase 2. SMS passphrase: `LZ WHERE <pin>` texts the location back, `LZ OFF <pin>` accepts the cards in the slots and clears the warning (case and width loose; only listed numbers; 5 wrong PINs lock it for an hour, unlisted numbers are not counted; a command runs once, not when over 10 minutes old; 4 replies an hour; no reply SMS while roaming, an `lost-cmd` alert instead). The PIN is never stored (salted hash) and never shows: a message starting `LZ ` is screened where SMS text leaves `sms.list_after`, so the journal, sms-forward, plugins and the web list only see `LZ WHERE [PIN 正确]` (the `sms_list` block masks it too). Stranger's card: a card whose identity (`eid:` for the owner's eUICC, `plain:<ICCID>`) is not in `known-cards.json` (made from the cards in the slots once every one is identified) is located once (`sim_swap`), texted to the listed numbers with the position (not while the card roams) and raised as `lost-sim-swap`; `sim-changed` now waits up to 5 minutes for the card's identity (a stranger replaces it; unknown after that sends it as before, marked unconfirmed). 「These are my cards」 and 「accept cards inserted in the next 30 minutes」 (`/api/lostfound/*`). An alert left 10 minutes is only recorded as `lost_pending` (lost mode is phase 3).
- lweb: Settings has a Lost & Found section: numbers, PIN (never shown again), 「These are my cards」, 「For 30 minutes」. Requires: core with `/api/lostfound`.
- phone: a key pressed in a call now gets an answer. The `welcome` carries `dtmf_ack`=1; an App that says `dtmf_ack` in its hello `caps` gets a `dtmf_result` frame per `dtmf` (`cid`, its `n`, `ok`, and on failure `why`: `no_bridge` / `not_active` / `failed` / `invalid`). Connections that did not ask get nothing, as before. The call log counts the keys that went through (`keys`, a number only, never which keys); `calls` pages carry it when above 0.

## core 1.117.0, lweb 1.71.0, touch 1.38.0 — 2026-12-05

- core: an eSIM switch may carry `expect_enabled` (the ICCID the asking screen saw enabled, `""` for none). luyaz-esim reads the card's profile list before doing anything; when it no longer matches, the job ends with error reason `state_changed` and nothing is sent to the card. Without the key nothing changes. The shared job word stays silent for it, as for `cancelled` (1117-E4).
- lweb: an eSIM switch sends the profile its confirm showed as enabled; a switch refused because the card changed elsewhere says so and asks to look at the list again.
- touch: an eSIM switch sends the profile the screen showed as enabled; when the card changed elsewhere first, the screen says nothing was switched. The `en.tsv` table gains the 31 rows that were only in `en.inc`.

## core 1.116.0, lweb 1.70.0 (chill 1.4.0) — 2026-12-05

- core: the AI gate's manual allow: `POST /api/services/chill/ai-gate/allow` writes a `manual` line to `/tmp/chill.ai-ok` (this boot, this cellular link, at most 12 h; a redial, another SIM, a reboot or a gate mode change ends it) and the gate opens within its 5 s tick without asking or overwriting it; `DELETE` takes it back. Refused (409) while the gate is off, AI is not going straight out of the cellular link (through 🤖 AI or GLOBAL), the gate is already open (a stale confirm never swaps a checked verdict for an unchecked one), there is no cellular route, or in floor mode every lookup agreed the exit is where AI is not served. `services.chill.ai_gate` gains `manual` and `manual_left`. Not a scenario action. Requires: chill 1.4.0 (an older chill.sh closes the gate again at its minute tick in direct mode).
- lweb: the home CHILL card's AI gate line offers 「这条连线手动放行」 while AI is blocked going straight out of the cellular link (inline confirm saying what it costs), then says 「这条连线已手动放行（还剩 N 小时）」 with 「取消放行」.
- lweb: Device Location: with no result yet, 「Open in Google Maps」 is hidden (it had no link) and a first lookup Google refused still offers 「Change the key ›」; a failed lookup shows the serving cell it saw (radio, MCC, MNC, cell ID) under the reason; when the core never finishes a job the page stops following it after 75 s (「Location timed out」, the button works again; pressing joins the job if it still runs). e2e covers a reused result, 「Show 20 more」 up to 50, the new-result dot and the timeout; the agent-api test covers `/agent-api/location/history`.
- chill: `ai_ok_direct` takes the core's `manual` line in both gate modes (same boot, link and deadline checks).

## core 1.115.0, lweb 1.69.0, touch 1.37.0, scripts 1.13.0 — 2026-12-05

- core: cellular passport: `/data/luyaz/core/passport.json` (only `longterm/passport.rs` writes it, Durable) keeps every country the device landed in and every operator it served on, with main serving bands (SA = NR band, otherwise the LTE/WCDMA band, written `B3` / `n78`) and first/last dates; `GET /v2/passport` reads it with hours and drops from `places.json`. The file carries a device mark (first 12 hex of sha256 of the IMEI) and is not written before the IMEI is read; a restored copy arrives as `passport.json.incoming` and is taken only on the device it came from; a corrupt file is moved aside and rebuilt, a file from a newer core is never overwritten; caps 300 countries, 500 operators, 32 bands each (full = nothing new, nothing dropped); with the clock untrusted no date is written. Started from `places.json` (no stamp for countries already there).
- core: landing (`/v2/usage/landing`) fixed: the country is judged every round, also without a traffic reading or a trusted clock; a round without a country or with stale data (same sequence number) breaks the three-round count; a failed traffic read keeps the baseline (100 MB, failed, 110 MB = 10 MB, not 110). New `first`: the first time in this country since the passport began; a replay after a restart gives the same answer.
- core: `GET /v2/api/wifi/share` (loopback only, anything else 403): the four APs without passwords, each with whether it can be shared and why not (`wifi_off`, `radio_off`, `off`, `unsupported_encryption`, `no_password`, `applying` = settings written in the last 60 s, `not_running`), a settings fingerprint `rev` and a `qr` id shared by APs that make the same QR. `?ap=<id>` rechecks and returns the `WIFI:` string (built in the core, escaped) and the password; an open network never returns one. The log names the AP, never the password.
- lweb: 护照 / Passport page (`/passport`, under Charts after Usage): how many countries and operators, the latest stamp, since when; countries newest first, each opening to its operators with bands, hours and drops; flags as emoji. The landing card says 「第一次来日本 · 护照 ›」 the first time in a country.
- touch: one long press for the whole screen: 0.5 s, its release is not a tap, moving more than 10 px cancels (SMS rows moved to it: 0.4 → 0.5 s). Holding Home's Wi-Fi cell opens 扫码连接: one row per QR, a two-step confirm, then a QR on white with the name and the password for 30 s (「再 30 秒」); it closes on the countdown, a tap outside, the screen going dark or the network's settings changing, and forgets the password and QR. The fb dump, `--texts` and `--png` leave them out. The landing line says 「第一次来」.
- scripts: config-backup.sh backs up the passport and restores it as `passport.json.incoming` (the core takes it only on the device it came from).

## core 1.114.0, lweb 1.68.2 (chill 1.3.0) — 2026-12-05

- core: device location in the mainland (serving cell MCC 460) goes only through CHILL. When CHILL is not running (idle pause, paused or switched off; not when it gave up) the job wakes it with a 90 s lease (`/tmp/chill.wake.v2`) while Wi-Fi is scanned, waits up to 20 s for its mixed port, and puts it back afterwards (switched off again unless switched on meanwhile). The idle pause counts a running wake lease as somebody. Two new reasons: `chill_off` (CHILL would not start) and `chill_nodes` (it ran, nothing came back through it). Abroad nothing changes and CHILL is never woken. The cellular fallback path now binds a carrier-NAT address (10.x): it used to accept only public ones, so it never ran on either device; `|` in its request line is encoded.
- chill: honours the core's wake lease (`/tmp/chill.wake.v2`): while it runs, mihomo is started even when switched off, paused or idle-paused (not after giving up); when it lapses CHILL goes back to how it was. Switched off is logged once instead of every 5 s.
- lweb: Device Location names the two new reasons.

## lweb 1.68.1 — 2026-12-05

- Device Location: a long address in recent places no longer widens the page on a phone (it is cut with …), and the sections have their spacing back.

## core 1.113.1 — 2026-12-05

- device location says why a request to Google got no answer in its log (the key cut out), and `<core> locate-probe` asks Google once over each route (CHILL proxy, cellular-bound, direct) with the kept key and prints what each answered.

## lweb 1.68.0 — 2026-12-05

- Device Location redone (Design Review 12-05): the address, the map and the buttons in one card, shown at once from the last result and located again only when it is over 5 minutes old; progress on the button; a failure keeps the old result greyed with the reason and its time; recent places (5, then 20 more, up to 50; a row switches the whole card, "Back to latest"); details; the key at the bottom (Google checks it before it is kept). The map is grey in both themes (no map-type or fullscreen buttons). The browser no longer calls Google Geolocation or Geocoding; it only draws the map. `/agent-api/location`, `/agent-api/location/history` (read) and `POST /agent-api/locate` (act token, no act source list; answers started/joined/reused/rate_limited/no_key) with field lists that never pass BSSIDs or the cell. Requires: core 1.113.0.

## core 1.113.0 — 2026-12-05

- device location on the device (lost-found.md phase 1). `POST /api/locate` starts a lookup or joins the running one and answers at once; `GET /api/locate/last` is that job (running, or how it ended) apart from the newest result; `/api/locate/history` keeps 200 results in `/data/luyaz/core/locate-history.jsonl` (counts and the serving cell, no BSSIDs); `/api/locate/key` keeps the Google key in `/data/luyaz/core/location.key` (0600, only after Google accepts it; luyaz-web 1.67's key file is taken over and left for a rollback). The core scans Wi-Fi and the serving cell, asks Google Geolocation (Wi-Fi first, the cell when Wi-Fi is not found; never `considerIp`) and the address, all within 55 s; while CHILL runs through its mixed port, then bound to the cellular interface with the operator DNS. A result under a minute old is reused; web and MCP have 5 new lookups an hour each. Quota, rejected key, unreachable Google, an unset clock and a timeout are each named. Ages come from the boot clock; times carry the UTC offset and whether the clock was trusted. Mainland China (MCC 460) results carry GCJ-02 map coordinates. Accuracy over 1 km: the address only to the district. `POST /api/location/scan` stays for luyaz-web 1.67.

## core 1.112.2 — 2026-12-05

- the touch screen's operator logo also knows Mexico and Canada: Telcel (334-020), AT&T México (334-050/090, the AT&T mark), Movistar (334-030), Rogers (302-720), Bell (302-610/640), Telus (302-220/221), and TIM in Italy (222-01). Their names come from the shared table (luyaz-api), which gains Telcel, AT&T México, Movistar, TIM, Vodafone IT, WINDTRE and iliad, so a SIM from 222-01 no longer shows as "?".

## lweb 1.67.1 — 2026-12-05

- operator logos for Telcel, AT&T México, Movistar, Rogers, Bell, Telus and TIM (the same PLMNs as core 1.112.2); before, those showed the first letter of the name. The SVGs are in `assets/operator-logos/` and go to `/data/luyaz/operator-logos/`.

## core 1.112.1 — 2026-12-05

- the AI gate asks where AI itself lands: the AI services' own edges (`chatgpt.com`, `api.openai.com`, `api.anthropic.com` `/cdn-cgi/trace`) give the address and country they see, and ipinfo.io is asked about those same addresses as the second source; ip-api.com and the gate's own ipinfo.io / cloudflare.com lookups are gone. Roaming carriers can send different destinations out of different exits (12-05, CMI: the AI hosts left through Singapore, ip-api.com through Hong Kong), which closed the gate with AI actually landing in Singapore. Agreeing edges with no database answer are one source (unknown, still closed); any AI host or the database in an unsupported place still closes.

## lweb 1.67.0 — 2026-12-04

- lweb: Device location is one button 「定位」: it scans, asks Google (Wi-Fi first, the serving cell by itself when Wi-Fi finds nothing) and shows an embedded Google map (Maps JavaScript API: roads, satellite, the accuracy circle) with the address (Geocoding API) when the key allows them; what was sent is listed under the result. The Google API key can be kept on the device (`/data/luyaz/web-location.key`, 0600, saved only after Google accepted it; 「从设备删除」 removes it), so the next visit needs no typing; it is device data and never in the source. In mainland China (serving cell MCC 460) the road map, the address and the Google Maps link use GCJ-02 coordinates converted in the page (satellite stays GPS; Hong Kong, Macau and Taiwan are not converted). The separate Maps Static key and image are gone.

## core 1.112.0, lweb 1.66.0 (chill 1.2.1) — 2026-12-04

- core: SMS forwarding (1204-S1–S4): an HTTP 4xx from a webhook is final (no retry); a forward to a phone number is sent once and confirmed with `zwrt_wms_get_cmd_status` (sent / failed / no answer = "handed to the firmware, result unknown, not resent") and never sent a second time; while roaming or abroad (`Alerts::away_from_home()`) it is not forwarded to a phone unless the destination's new `allow_abroad` is on; a sender sent as UCS-2 hex is shown decoded when that gives plain ASCII.
- core: when CHILL will not start at boot (`disabled`, or chill.sh/mihomo missing) but dnsmasq still points only at 127.0.0.1 with `noresolv=1`, core gives dnsmasq its upstream back once at start (`chill.sh restore-dns-if-orphan`, 1204-N1); without `dhcp.backup` it only logs `dns_orphan_no_backup`. doctor has a `chill-dns` warning row for it.
- core: `POST /api/location/scan`: a one-shot Wi-Fi scan (BSSID, signal, channel) and the serving cell, for the admin web's location page; one scan at a time (409), `Cache-Control: no-store`, nothing kept.
- chill: `restore-dns-if-orphan` subcommand (see the core entry on the CHILL DNS upstream).
- lweb: SMS forwarding to a phone gains a switch 「出国也转发到手机号」 (off by default).
- lweb: **Device location** page (Tools → 设备定位, `/tools/location`): scans through core, shows exactly what would be sent and asks first, then the browser itself sends it to Google's Geolocation API with a key typed in that tab (never stored, never sent to the device); optional Maps Static preview with its own key, or a Google Maps link. Requires: core 1.112.0.

## core 1.111.0, lweb 1.65.0, touch 1.36.0, scripts 1.12.0 (chill 1.2.0) — 2026-12-04

- scenario: **纯出国 (`abroad_direct`, "Abroad · all direct")**, a scenario only a pin enters (`detect.type = "manual"`, never matched by detection; counts as abroad for the restores, the SMS abroad flag and the CHILL hooks). Entering: Wi-Fi on, CHILL switched off altogether (mihomo stopped), the AI gate to floor mode; when CHILL was on it comes back on leaving. Pinning it is refused (HTTP 409) unless the SIM's MCC is known and not `home_mcc`. When the MCC is the home one again the pin is dropped by the engine on its next tick and everything is put back at once (CHILL on, the gate to strict, the main group's pre-trip node kept for the way home); an unknown MCC keeps it. Leaving by hand while still abroad (Auto) does the same and returns to the abroad scenario. In `template()` (admin web's starting point) and the pickers. Add it to a device's saved configuration with `tools/scenario-add-abroad-direct.sh` after core, lweb and touch are shipped (an older program cannot read `manual`; remove it from the configuration before any rollback). Requires: core 1.111.0.
- core: **AI gate floor mode** (`PUT /api/services/chill/ai-gate {"mode":"strict"|"floor"}`, kept in `/data/chill/ai-gate-mode`, `services.chill.ai_gate_mode` always present, `services.chill.ai_gate.mode`). Floor keeps the same three lookups (at least two answers) but lets AI through when the exit is anywhere AI is served instead of only 🤖 AI's region: it closes on a fixed list of places none of OpenAI, Anthropic or Google serve (CN, HK, MO, RU, BY, IR, KP, CU, SY; read from their pages 12-04, never fetched), on answers that disagree, and on too few answers. It also applies when CHILL runs with the exit on 全部直连. Strict is unchanged. A verdict belongs to its mode (floor's line says `floor` where strict's says `direct`, so strict and an older chill.sh never take it); changing the mode drops the old verdict at once and strict closes first; the retry hold is per mode. `ai_gate` says why it is closed (`why`: `unsupported` with `seen` and `seen_name`, `conflict`, `unknown`, strict's `elsewhere`). Lookup answers `XX`/`ZZ` no longer count as a country.
- chill 1.2.0: `ai_ok_direct` knows the mode file (`/data/chill/ai-gate-mode`): strict takes only `direct` verdicts, floor takes `floor` and `direct`. Ship with core 1.111.0.
- lweb: the scenario page lists 纯出国 with the others and greys it out while the SIM is not a foreign one (what pinning it does is said before confirming); the home CHILL card says in floor mode where the exit was found and why AI is blocked ("Exit in Hong Kong…").
- touch: the abroad exit sheet gains 纯出国 (two taps in, one out; the current one marked) and says so on the foot; on the Home scenario card AI shows "直连 · 香港 · 已暂停" with "落地在香港，AI 已拦截" when the gate is shut; the network page's scenario list greys the manual scenario out while not abroad. Requires: core 1.111.0 (`manual`, gate fields).

## core 1.110.1 — 2026-12-01


## lweb 1.64.0 — 2026-12-01

- the APN page gains "Roaming auto-recovery": its switch (on by default), the networks remembered for the SIM in now (country → APN, each can be forgotten), and "Remembered for this network" when that APN is the one in use.

## core 1.110.0 — 2026-12-01

- roaming data guard (one travel eSIM across borders): an APN proven to reach the internet is remembered per SIM × home network (IMSI) × visited country, and a change of IMSI or country now switches to the remembered one, as a SIM change already did.
- **automatic by default** (switch on the APN page): with the "registered but no internet" finding open, the core redials the data session itself; if that is not enough it tries up to four APNs (remembered, the network's default bearer, the carrier list; no IoT ones) and keeps the first that passes the bound HTTPS check, else puts the APN settings back. One round per network per 30 min, three a day; nothing with roaming switched off, within 10 min of a change made by a person, during an eSIM job, a network search or an APN switch; a manual APN you made is never replaced. It never switches eSIM profiles, modes or bands.
- single-slot unit: when `get_sim_info` leaves the ICCID empty after a card or profile change, it is read with `get_card_iccid`, and a card whose IMSI changed no longer keeps the previous card's ICCID and identity.

## lweb 1.63.0 — 2026-11-29

- the scenario card says why when the engine is holding Wi-Fi on because Tailscale is unreachable.

## core 1.109.0 — 2026-11-29

- when a scenario has turned Wi-Fi off and Tailscale has been unreachable for 10 minutes (`params.tailnet_restore_secs`, default 600, 0 = off), the scenario engine turns Wi-Fi back on (away) and stays there — scenarios that turn Wi-Fi off are not entered, pin included — until Tailscale has been up for 10 minutes. Only ever turns Wi-Fi on. Not installed, disabled (`/data/tailscale/disabled`), logged out or stopped Tailscale never triggers it. A failed restore is retried every minute; on battery the device is kept awake for at most 30 minutes after Wi-Fi is back. Marker `/tmp/luyaz/tailnet.hold` (remove it to end the hold), the scenario log, a timeline item and `tailnet_hold` in `GET /api/scenario` say why.

## core 1.108.0 — 2026-11-29

- the eSIM card lock fails closed (`docs/designs/esim-card-guard.md`, 1117-E2, 1128-M1). When `/var/run/luyaz-esim.lock` cannot be opened or locked, nothing runs lpac or a probe: writes, `status` and `reread` answer 409 `card_lock` (before the card is picked, so a dual-slot unit does not say "still identifying" for ever), the profile list answers from the last one, notifications `null`; a lock held by another process is still waited for. Waiting is a `try_lock` poll, so a signal (EINTR) is just another try. One log line when the lock goes bad and one when it works again. Download, delete, rename and the switch's enable read the slot's EID again under the write's own lock: another card there is 409 `card_changed` (rename) or the job's `reason: "card_changed"` (download, delete, switch), an EID that cannot be read is 503 / `card_unconfirmed`; nothing is sent either way, a download's or delete's write record is dropped, and the new card's EID is remembered. In the switch's catBusy retries an unconfirmed card skips that try and waits (cancel still stops it). The switch's "same eUICC" mark is only set once the card took the profile. A lock lost before the switch's reset ends it `done`, `reason: "card_lock"` (takes effect after a restart), never a reboot. doctor: an `esim-lock` row when the lock cannot be taken. The kit no longer reads the EID without `flock`.

## lweb 1.62.0 — 2026-11-29

- the Power page shows why charging is stopped and when "charge to 100% this time" is on, in the same words as the touch UI; "No charger, nothing to stop" and save failures are shown; the stop switch is disabled while the charge state is unknown.

## touch 1.35.0 — 2026-11-29

- for the black, noise, black when the touch UI takes the screen over (issue #11; to be confirmed on the device). On a cold boot (or any fresh start) the backlight goes dark before the panel is opened and comes back once the first frame has really reached the panel (a failed push does not count); 8 s at most, then it comes on anyway. It comes back at `ui.conf`'s `bright=` (1.34.2's replacement of the stock UI's boot preset, now written then instead of before: the panel stays dark until the first frame); the level the panel had is lit again only without one. Anything written to the panel by someone else in that window is replaced by that level, not taken over. A power key in that window still turns the screen off, and the next wake is at the saved level. The level the panel had (the stock UI's own, e.g. its preset `3`) is kept in `/tmp/luyaz/ui-bl-hold` first (no marker written, no dark start), so a UI that dies in the window leaves it to the next one or to the sentinel, which hands the stock UI back its own level. A theme or language switch now hands the open `/dev/dri/card0` to the new image (`--drm=`): no modeset, no clear, the old page stays on the panel until the new one is drawn over it, instead of going black. A handed card that does not check out (not a DRM device, bad values) is closed only after the backlight is dark, then the card is opened afresh; fds that are not a DRM card are never closed. For device tests only: `LUYAZ_UI_DRM_HANDOFF=0` refuses the handed card, `LUYAZ_UI_FIRSTFRAME_DELAY_MS=N` holds the first frame back.
- new "Battery & charging" page (home battery cell and System open it): why charging is stopped, the limit, "charge to 100% this time" and "pause until unplugged". Every write shows done, "Not changed: reason", or "Waiting for confirmation" (after 10 s "State unknown"). The home battery cell, status bar, charts and low-battery banner read the same state: "Charging 50m to full", "40m to 80%", or the stop reason; charging green only while it really charges. The old "Stop charging" switch moved from System into the new page; System's cards are reordered. With an older core only the stop switch is offered.

## core 1.107.0 — 2026-11-29

- charging controls for the touch "Battery & charging" page (issue #12; docs/designs/touch-battery-charging-core.md). `PUT /v2/api/device/charge-control` takes `full_once` (charge to 100% this time, ignoring the limit; not saved) and `clear_override`, next to the old stop switch. A manual stop now lasts until the charger is unplugged (saved in `/data/luyaz/core/charge-override.json`, restored after a core restart, cleared on unplug) instead of being undone on the next plug-in. Without a charger the stop is refused (409 `unplugged`); a save that fails is 500. Heat care's resume no longer writes "charge" over a manual stop or a limit stop. The reply's `data` and the new derived block `charge` carry `override`, `reason` (`unplugged`, `heat`, `manual`, `limit`, `other`, `full_once`, `none`, `unknown`) and `plugged`; `manual_override` and `charging_stopped` stay as they were. Battery time estimates hold at the limit (100% while full-once is on).

## touch 1.34.2 — 2026-11-28

- starting with the screen lit applies the saved brightness from `ui.conf` (`bright=`) to `/sys/class/leds/led:lcd/brightness`, instead of keeping the `3` left by the stock UI at boot (`aw9x-led` treats `1..=5` as preset indices `16..=255`, while `6..=255` are direct PWM values; reading `3` back clamped the slider to its floor `10` = `3%` while the panel stayed bright, and the first drag dropped to PWM `10`). Replaces 1.34.1's tab-visit re-read.

## touch 1.34.1 — 2026-11-28

- the brightness slider on the system tab follows the panel: after a reboot it showed 3% while the panel was at full, and dragging first dimmed the screen. The UI took the level it read at start; it now reads the panel again whenever the tab is shown (not while a finger is on the slider). `luyaz-ui --brightcheck` checks it offscreen.

## core 1.106.5 — 2026-11-25

- when Wi-Fi is switched on or reloaded, the check now also reads the firmware's own verdict in `/tmp/zte_wlan_load_status`: if it says `failed` and was written after our change, the wait stops at once and the error names it (`power_on_failed`), instead of waiting the full 45 s and reporting only "not observable". A `failed` left by an earlier attempt is ignored. Read-only; nothing new is written. Found by comparing with a fork's B31 notes; the file and its `power_on success` content were read on the device 11-25.

## core 1.106.4 — 2026-11-24

- heat care's warm level (pause charging while plugged in) starts at 47 °C and ends at 43 °C, up from 44/40. On PD fast charge with the hotspot on, the battery reached 44 °C within the hour and charging kept stopping and starting (u60g 11-19: stopped 3 times in 1.5 h, about 25 minutes of charging); the stock driver already cuts the current at 45 °C. Hot and critical are unchanged.

## core 1.106.3 — 2026-11-17

- an unexpected-reboot incident opened without a trusted clock now ends `quiet` once a later boot has stayed up 6 h; before, it could never be timed and stayed open for good (u60g: one from the boot across its repair, code 1132).

## lweb 1.61.1 — 2026-11-17

- a request body that sends nothing for 15 s ends the request and frees its connection slot (before, only the headers were timed, so a phone leaving Wi-Fi mid-upload held a slot until a restart); accepted sockets get TCP keepalive and a 60 s user timeout like the core's. The `ip` runs that tell where a viewer comes from are killed after 1 s; they ran on the server's only thread without a limit, so a hung `ip` stopped every page (ext-1117 A1, A2).

## core 1.106.2 — 2026-11-17

- read-only ubus calls from outside the executor (web pages and the touch screen) are capped at 32 waiting, and a read whose caller has already gone (its own timeout, a closed page) is not sent. When a stock service hangs, each read waited the full 8 s, more kept coming and the 30 s watchdog never fired (the executor was still making progress), so every on-demand read slowed to minutes. Writes are unchanged: always queued, always finished (ext-1117 A3).

## touch 1.34.0 — 2026-11-17

- on 「SIM 与 eSIM」, 当前卡槽, a slot that is off says "tap to read again"; a tap asks the core to read that slot again (a card put in while the unit was on shows without a restart). The tag says 读取中… while it runs and the core's answer shows on that line for a few seconds; a slot carrying data or on standby says why it was not touched.

## core 1.106.1 — 2026-11-17

- the slot re-read reads the probe's outcome from stderr, where it says it (1.106.0 answered `reset_failed` after a reset that worked).

## lweb 1.61.0 — 2026-11-17

- SIM page, Slots: a「Read slot N again」button under a slot that is off, with what the core said.

## core 1.106.0 — 2026-11-17

- a slot that is off can be read again (`POST /api/esim/reread {"slot"}`, a UIM power cycle of that slot only): the modem does not see a card put in by itself, so a card change there no longer needs a restart. Refused for the data slot, a standby slot (dual mode loses that card until a restart, T9 O-3), within 20 s of the last, and while an eSIM job runs.
- the card table reads on the modem's card status indications (T9 O-6: a slot's power cycle arrives as absent, detected, ready within 2 s), and once more 10 s later so a pulled card is told in seconds; polling (60 s, 5 min with the screen off) stays as the fallback.

## core 1.105.0 / lweb 1.60.0 — 2026-11-17

- MMS notice (M1): the firmware cannot fetch MMS and stores a received one as an SMS whose body is just `multimedia_information` (sender `99`, the WAP Push). That body now reads as "[彩信 MMS] 收到一条彩信。U60 收不了彩信…" (an MMS arrived, its content and real sender are gone) in the SMS journal, SMS forwarding, core's SMS list and the lweb SMS page. Nothing else about the message changes.

## core 1.104.1 / lweb 1.59.1 / touch 1.33.1 — 2026-11-17

- A switch on a card that does not carry data (a standby or off slot) now says it takes effect after a restart, instead of "the next time the card is read" (T9 O-4: in dual SIM mode the standby eSIM card drops out about 100 s after the switch and slot 2 never sees it come back by itself; the firmware read no new IMSI before that either). core: the shared word for such a job is "This card takes effect after a restart" (`say_id` `after_restart`), not "Back online"; the job message says so too. lweb: the confirm dialog and the page note say "after a restart" (and that in dual SIM mode the card may not be read until then). touch: "Switched on the card; it takes effect after a restart".

## core 1.104.0 / lweb 1.59.0 / touch 1.33.0 — 2026-11-17

- Pages per card (dual-slot T8, §6). core: every eSIM request may name its card by slot instead of EID (POST body `"slot": N`, GET `?slot=N`), resolved to that slot's identified eSIM card (503 while identifying, 404 when that slot holds no eSIM card; an `eid` wins): the UIs only see an EID's tail in the `cards` block, and no full EID is added to `/v2`.
- lweb: the eSIM page has one block per eSIM card on a dual-slot unit ("Slot N · in use / standby / off"), each with its own status, profiles, add form and notifications, every request naming its slot; plain cards and empty slots are not shown; a card still being identified says so; a standby-slot switch says data is not interrupted. The SIM page lists each slot (role, card type, tails); slot 2's PIN is status only (no per-slot stock PIN interface, O-5). The dual-SIM page says "Slot 1 / Slot 2". Single-slot units: the pages and requests are as before. The mock serves one- and two-card tables; new e2e `router-esim-dual`.
- touch: subscribes to `cards`; on a dual-slot unit the SIM & eSIM page shows a "current slots" block (slot, operator, eSIM profile / physical card / identifying, role on the right) and one profile list per eSIM card, read and switched by slot; "in use" goes by the slot's role, not by comparing ICCIDs; ICCID comparisons drop the BCD pad (R5); wording "Slot 1 / Slot 2". Single-slot units render byte-identical to before (865 stills compared).

## core 1.103.0 / sentinel 1.5.4 / lweb 1.58.13 — 2026-11-16

- A card that does not carry data changed (dual-slot T7, D2): each slot's last settled reading (no card, or an identified card with its ICCID) is kept in `cards.json` (now v2; an older file only seeds, no events). When a slot that does not carry data reads another card, a profile switch on its eUICC, a card in or a card out, `sim-standby-changed` goes to the inbox, never texted ("slot 2: profile now ...5555", "(switched on the eSIM page)" within 15 min of our own switch). A card still waiting for its identity is not read; a card read absent once is "out" only on the next poll too (a modem restart can read it absent for a beat). The first reading after a start is compared with the file, so a swap while off is told. The data card's change is still `sim-changed`, texted as before.
- The phone setting follows its card (D3): `voice-card` holds the card's id next to `voice-slot` (written when the owner sets the slot, or seeded from the voice slot's card). On a dual-slot unit, when that card shows up in the other slot the voice slot moves there (`voice-card-followed`, inbox); when it is in neither slot nothing moves and the inbox says so once a boot after two rounds (`voice-card-missing`). Not while a call is up, an eSIM job runs or a card is still unidentified, and never into a slot the firmware has not provisioned (calls would not follow). The phone card's number is no longer borrowed from the data card when the phone card has none.
- The scenario engine's direct SIM read (when core's `sim` block is stale) reads the data card: `sim2_*` with data on slot 2, nothing while unreported (it read slot 1's card).
- sentinel and lweb: the three new kinds are inbox-only and have labels; sentinel sends alert SMS too, so it goes on before core.

## core 1.102.0 — 2026-11-16

- The data card's identity on a dual-slot unit (dual-slot T5, R9/D11). The firmware's `sim_*` fields are slot 1's unless `sim2_iccid` is set, so with data on slot 2 and `sim2_iccid` empty for a beat, core read slot 1's card as the data card: a false card change (`sim-changed`, CHILL reload). The SIM identity tracking still follows the firmware's reading (it moves first; the card table lags up to 5 min), but when that reading is slot 1's card while the table has another card in slot 2 it keeps the card already tracked (or reads no identity); a reading the table disagrees with asks it for one read now. Single-slot units read exactly as before. The ops transaction's SIM identity, the ops current-state ICCID and the agent's APN roaming check read the data card's ICCID (`sim2_iccid` with data on slot 2, empty while it is not reported, never slot 1's): before, with data on slot 2 they read slot 1's card, so a proposal's SIM check always refused and the roaming list was checked against the wrong card.

## core 1.101.1 — 2026-11-16

- the receipt re-send's first round after a start, with no card named, waits until the cards are identified and uses the eSIM card (it always ran on slot 1: with u60g's eUICC in slot 2 that round got SimFileNotFound two minutes after every start, "notifications still pending").

## core 1.101.0 — 2026-11-16

- eSIM per card (dual-slot T4, `docs/designs/dual-slot-removable.md` §2; R1, R2, R7, R10). An eUICC may sit in either slot: lpac gets `UIM_SLOT` (slot 1 runs exactly as before), and `qmi_uim_probe`'s channel open/close and `simreset` name the slot. The card table's identity is wired: `Esim::eid_of_slot` reads `qmi_uim_probe eid <slot>`, caches by (slot, insertion generation) and never waits (busy: next round); a plain card needs QMI error 80 twice at least 60 s apart, and an 80 within 5 min of a switch does not count (an eUICC changing profile answers 80 too). Requests may name `eid` (GETs: `?eid=`); without one the single-slot unit uses its card as before, and a dual-slot unit picks only once both cards are identified and exactly one is an eSIM card (503 while identifying, 400 with two eSIM cards). Dual-slot answers carry `slot` and `eid`; single-slot answers are unchanged. A switch goes by the target slot's role: only when it is the data slot does it `simreset <slot>`, restart zte_topsw_mdm, wait for that slot's own identity fields (slot 2: `sim2_*`) and reboot on a timeout; slot 2 counts as the data slot only on a positive read (provisioned and data on it), otherwise the switch stays on the card (`inactive_slot`). Before every step with side effects the role is read again: no longer the data slot, the card pulled, or the slot's identified EID not the target, and the switch ends on the card with no reset or reboot (not by generation: the profile switch itself changes the ICCID and so the generation; within 5 min of our own switch the new generation keeps the same EID). EID reads are at least 30 s apart per slot, and every 10 min after 5 answers that say nothing. A named `eid` must match: an unidentified card on the single-slot unit gets 503, no guessing. A standby-slot switch leaves core's data-card identity alone (`SwitchEvent::Leaving` carries `slot`, `data_slot`); after any switch the card table reads both slots at once. The profile list cache and the receipt re-send are per card; write records carry the EID and slot, a restart settles one only on that card, and with the card absent it waits without holding the job slot (up to 10 min) while new writes get 409 instead of replacing the record. doctor: a "SIM cards" row only when a card has gone unrecognised for 20 min (a plain card needs two reads a minute apart, and with the screen off the table polls every 5 min). `sim.dual` stays blocked by the transaction gate during an eSIM switch.

## core 1.100.0 — 2026-11-16

- the card table (dual-slot T3, `docs/designs/dual-slot-removable.md` §1; R5, R11, R12, R13). One row per physical slot: a card in or not, its USIM state (`detected` on a slot the firmware has not provisioned), provisioned, role (data / voice / standby / off) and card identity (eid / plain / pending / unknown / none). A dual-slot unit (`support_dual_sim` = 1) reads QMI UIM `GET_CARD_STATUS` (read only) every 60 s, 5 min with the screen off; both slots' ICCIDs come from TLV 0x17 of the reply (checked read only on u60g and the main device 11-16: slot 1 matches `sim_iccid`, the unprovisioned slot 2 is read too). The single-slot unit has one row built from this round's `get_sim_info`, with no QMI read added. A card appearing (absent → present) or its ICCID turning into another one bumps the slot's generation and the identity is read again; an empty or failed read is not another card. The identity waits for the eSIM side to read the EID (T4); until then every card is `pending` and never called unrecognised. New `/v2` block `cards` (last 4 of ICCID/EID only); the `sim` block is unchanged. `/data/luyaz/core/cards.json` keeps identified cards only and is written when it changes. Every ICCID normalization in core (trim, drop the trailing F, upper case) now goes through `cards::iccid_norm`; an all-digit ICCID reads as before. `<core> qmi-signal uim` prints both slots (tails), read only. Not done: the UIM status indication (O-6 needs a hot-plug with the owner there; polling only) and doctor's "unrecognised" line (it can only show once T4 wires the EID; done with T4).

## core 1.99.0 / lweb 1.58.12 — 2026-11-16

- tests (dual-slot T6, `docs/designs/dual-slot-removable.md` R6/D8): the main device's `/v2` `sim` block is pinned byte for byte against what the device printed (core 1.98.9; real `get_sim_info` and uci, identifiers replaced), and must not be re-blessed to pass; a single-slot eSIM device never aims a command at slot 2; a single-slot card swap still raises `sim-changed` with the same words. No behaviour change: the identity stamp and the `sim-changed` text moved into small functions the tests call.
- lweb: an incident closed because the card it was about was swapped reads 「换卡了，不再跟踪」/ "card changed, no longer watched" instead of "Recovered".

## lweb 1.58.11 — 2026-11-15

- the load-test page's styles are their own `ladder.css` (in the shared pages.css they rode on every list page and put /router/bandlock's first load at 40.3 KiB, over the 40 KiB budget); e2e checks follow the 11-14/11-15 wording (MB, USB mode and CC words, no unread in the SMS capacity line, no "latest 50" footer under 50 rows, LAN and DNS status).

## touch 1.32.3 — 2026-11-15

- alert details in Chinese show the Chinese body (asks `/api/alerts?lang=zh`; needs core 1.98.9, an older core keeps the English text).

## lweb 1.58.10 — 2026-11-15

- page-by-page leftovers (11-15): the load-test page shows its verdict once (the status block; the row under "Will this place hold up?" keeps it only on paper); the LAN status block says how many devices can get an address instead of repeating the rows below; DNS on auto reads "Using the carrier's DNS" (not the switch's own label), and the "Now:" hint shows only on manual; Wi-Fi bandwidth on a Wi-Fi 6/7 radio (HE/EHT) offers that family's widths, so picking 40 MHz no longer drops an EHT40 radio to HT40.

## core 1.98.9 — 2026-11-15

- `GET /api/alerts?lang=zh`: each event's `text` is its Chinese body where luyaz-alerts words it (`detail_zh`, the same wording as the web) and `label_en` is dropped, so the reply gets smaller, not bigger (the screen reads it into 32 KB). Without `lang` the reply is byte for byte what it was.

## lweb 1.58.9 — 2026-11-14

- 1.58.8's status blocks left a double gap under them on single-column pages (the grid gap plus their own margin); the margin now applies only outside a pg-col grid.

## lweb 1.58.8 — 2026-11-14

- four pages get the shared page-top status block (owner 11-14, DESIGN.md §5): cell lock (locked or not, which cell; amber when the modem is elsewhere), data usage (today and this month on the device's calendar), network mode (the mode, the last change as a link), load-test runs (the shown run's verdict with its tone, time and cell).

## lweb 1.58.7 — 2026-11-14

- the CPU page and the config tool say MB instead of MiB, like the rest of the site (same numbers, still ÷1024).

## lweb 1.58.6 — 2026-11-14

- charts (owner 11-14: complete but quiet): lines on /trends and the CPU page break at a gap instead of a straight run across it; 0–100 scales say %, the SINR scale says dB and has its own room; a two-line chart's readout carries each line's mark as the legend; the CPU page's chart has 0/50/100% and "5 min ago / now".

## core 1.98.8 — 2026-11-14

- the CHILL status carries `reach`: the egress probe's last word (`ok` null = not measured lately) and why. On 11-14 the CHILL page stayed a green "Running" through a 17-minute outage.

## lweb 1.58.5 — 2026-11-14

Loose ends from the page-by-page check (11-14 ⑧):
- CHILL: a failed egress probe turns the status amber, "Running, but nothing gets out through it", with the reason (needs core 1.98.8). DIRECT reads Direct (直连), provider kinds read in words, uptime reads "2 d 3 h".
- alerts: a recovery reads 「已恢复：…」 under the open's label.
- Tailscale: "1 · 1 direct · 0 relay" reads "1: 1 direct, 0 relayed"; the exit-node heading and the top-bar note no longer read as 「正经」.
- SIM: PIN lock On/Off, the same words as the status block.
- Wi-Fi: bandwidth EHT160 reads 160 MHz.
- processes: state "other" reads 其他.
- config tool: "Up to 4 MB." (MB across the site).

## core 1.98.7 — 2026-11-14

- change log: a stock call says which one it was ("原厂设置 · 打开自动休眠", "原厂设置 · 发短信", else the method name) instead of only "Vendor setting"; SMS deletes read "短信 · 删除".
- SMS stock calls now keep their object and method in the record (number and text are still never kept); before, nothing was kept, not even which call it was.

## core 1.98.6 — 2026-11-14

- health check wording (11-14 page-by-page check): the process rows are named "… process" so they no longer share a name with the :9460 / :9090 rows; boot sync reads in Chinese; device identification says 组件出错 instead of "trap"; ages read in the unit a person would say (45 小时前, 2 天前 instead of 2758 分钟前) for home exit; temperature no longer repeats 正常; the estimated clock says it is counted on from boot and not yet checked against network time.
- standby that cannot judge this time (not calibrated, old baseline, network in use, too few idle rows) is no longer "ok": new level `skip` (○ on the command line, 未判断 on the web), counted as neither problem nor warning. Requires: lweb ≥ 1.58.4 (older pages show `skip` as a problem).

## lweb 1.58.4 — 2026-11-14

- the health page knows core 1.98.6's `skip` level: grey ○ "Not judged".
- crash-log ends read in the page language (「退出原因不明」, 「被 SIGABRT 结束」).

## lweb 1.58.3 — 2026-11-14

- alert details tightened after a look on the device: they no longer repeat the label (temperature: just the readings and what was done; held SMS: how long, until the clock is trusted; failed SMS: no nested brackets).

## core 1.98.5 — 2026-11-14

- alert details read in Chinese on Chinese screens: the queue keeps ASCII, so producers keep writing English; luyaz-alerts' new `detail_zh` words the known shapes when they are read. Unknown shapes (names, MACs, paths) show as stored; a detail that only repeats its label is hidden.
- fix: heat-protect, tailnet-poller, home-exit-down and home-exit-check-failed wrote Chinese details, which the queue dropped down to scraps like ` 45 C 54 C` and `192.168.50.88  Tailscale  :9090 10  124 / 0.30.6 W`. They write English now; old scraps are rebuilt when they can be (temperatures, address, port, minutes) and hidden when not. tailnet-poller puts the numbers first and the address before the name, so the 120-character cut only takes the end of a long name.
- five kinds had no label and showed as "Other alert (…)": agent-silent, agent-change, tailscale-gave-up, sms-forward-stuck, sms-forward-queue.

## lweb 1.58.2 — 2026-11-14

- alert details on the alerts page, the top bar and incident details follow the page language (`detail_zh` from luyaz-alerts, run in the web, so an older core is translated too). "chill failing 5m" reads 「CHILL 不通已 5 分钟」.
- an incident's "Its alerts" showed the kind code (`regress-egress`) as the title; it shows the label now.

## lweb 1.58.1 — 2026-11-14

- Alerts: an unread row is an ink dot before the title and a heavier title (owner 11-14); ▲ ● ■ only say the state. Rows read 「▲ ▲ 出口不通 · 还开着」 before. DESIGN.md §5.

## lweb 1.58.0 — 2026-11-14

- Home's big text is the worst thing now (owner 11-14; on 11-14 at 18:07 「信号良好」 stood over a red 「经 CHILL 访问外网失败」): the core's network finding headline (e.g. 「代理转发不通」, coral), else 「过热」 at 80 °C, else 「电量低（8%）」 at 10 % or less off the charger (amber). The signal's verdict and details move to the line under it; the finding's sentence and link stay below. Nothing worse: as before. DESIGN.md §5.

## lweb 1.57.3 — 2026-11-14

Page-by-page check of all 49 pages on the device (phone and desktop, light):
- **AI 代理权限 (/tools/agent) opened as a 404**: it was in the route table and the page list but not among the paths this server owns. A test now checks every listed page is served.
- The top bar of a sub page was 6 px wider than a 390 px phone, so every page except home slid sideways: below 420 px the bar drops its gaps (buttons stay 44 × 44).
- Settings, Config and plugin settings are 720 px wide again (their width class no longer existed).
- Home's carrier line wraps on a phone instead of running off the edge; the load-test record no longer says 「LTE LTE BAND 5」.
- Sentences no longer use 「·」 (QCI 「还没读：…」, VPN 「…穿过 NAT。这里只能看。」); CHILL's Chinese sentences use full-width commas.
- No rows of a lone 「—」: STC on a firmware without it shows only the status block; the speed test shows no empty readouts before its first run; the firewall level says 「设备没报告」; Device control drops the dash beside a switch the device doesn't report.
- Words instead of raw values: SIM 「已就绪」 / modem 「已启动」, USB 「普通（不是上面几种）」 and the CC line 「没接东西」 / 「已连接（CC1）」 (the ADB page the same), Tailscale 「运行中」, CHILL 「规则模式」. Alert rows no longer show the core's `[event id]` prefix.
- Said once: SMS unread (status title only), no empty job list under 「没有计划任务」, Processes, USB's unverified note, guest Wi-Fi's password row when open, the telemetry domains (a count in Quick block), VPN's per-row reason, Device control's battery row; 「只显示最近 50 条」 only when the change log is full.

## core 1.98.4 — 2026-11-14

- core: the CHILL exit incident's mihomo note says how old the check is. mihomo checks lazily (none while nothing goes through the group): on 11-14 the incident at 18:07 said "51 ms" from a check at 14:16, before the break. Older than 10 minutes it now reads "mihomo last checked 🇹🇼 台湾 → … 4 h ago (51 ms), not since"; fresher, "…: 93 ms (2 min ago)".

## core 1.98.3 — 2026-11-14

- core: the CHILL exit incident's mihomo note (1.98.2) takes the health check from the deepest group that has one: a subscription's node is not in mihomo's `/proxies` (only in the 300 KB `/providers/proxies`), so on the device 1.98.2 would have said "no health check yet" where the region's URLTest group had ten.

## core 1.98.2 — 2026-11-14

- core: the CHILL exit check (one `generate_204` through mihomo every 10 minutes while somebody uses CHILL) tries a miss twice more, 3 s apart, at `www.google.com` then `www.gstatic.com` again, 8 s each (was one try of 5 s), and only a miss of all three counts. On 11-13 two single misses ten minutes apart opened a CHILL exit incident twice while the owner's traffic through CHILL went on (mihomo logged 6 failed connections, none to Google). Only a miss costs the extra requests.
- core: when the check turns to broken it asks mihomo once (`/proxies`) what its own health check last said of the node the main group ends at; a CHILL exit incident's 「同时观察到」 carries it (e.g. "mihomo's last health check of TW → tw-1 failed").

## sentinel 1.5.3 — 2026-11-14

- sentinel: the first time the network sets the clock after a boot (NITZ; ZTE's own SNTP state never reports done) is trusted once it holds 3 rounds, even hours off the boot wall, either way, up to 26 h: seen in the first 15 minutes, once a boot. On 10-26 the boot wall was 8 h behind (why is not established), the wall moved +8 h at 122 s, and the clock stayed `revoked` (alert SMS held) until the next reboot. Hour-scale steps later in a boot, or after this one, stay latched as before; a state written by 1.5.2 counts as already set.

## core 1.98.1 — 2026-11-14

- core: after a hold that a reboot ended, an alert queued in the new boot before the first SMS round was logged `stale-held` and not texted (an unplanned-reboot alert, for one). `sms-held` now also keeps the newest seq queued while held, and only those alerts can be judged old.

## core 1.98.0 / sentinel 1.5.2 / lweb 1.57.2 — 2026-11-14

- sentinel: a wall-clock step of more than 5 s and up to 10 minutes (a correction) is trusted again once the new offset has held for 3 rounds (about 2–3 minutes; a sentinel restart keeps the count). Until then the clock reads `revoked` as before. Larger steps (a time zone, the boot wall hours off) stay latched until the old offset returns or the device reboots. On 11-12 a step of a few seconds latched the clock for two days, and every alert SMS was held.
- core: alert SMS held because the clock is not trusted say so once, after 10 minutes, as an inbox alert `sms-held`, which forwarding shows. It is never texted. Once the clock is back, an alert queued more than 30 minutes earlier (or in an earlier boot), or a regress opening whose close is already in the queue, is logged `stale-held` and not texted. Without a hold, old alerts still go out late as before (cellular down).
- lweb: the 「告警」 page names the `stale-held` result.

## core 1.97.6 — 2026-11-13

- new crate `luyaz-persist`: one way to write and read a state file. Two tiers for `/data` (ext4 `data=ordered`, checked on the device): `Cheap` (temp file + rename) and `Durable` (also fsync of the file and its directory); `write_private` creates the file 0600. `load` keeps apart missing, read, corrupt (moved to `.corrupt-<t>` first, the newest 3 kept), newer (left alone) and an I/O error (the file may be good: not written over; a move-aside that fails counts as one). Every write step was made to fail with ENOSPC, EROFS and EACCES (a fake filesystem) and the same three were hit for real in containers (`crates/luyaz-persist/fault.sh`): the old file is untouched until the rename and no temp file is left.
- core: the traffic history (`days.jsonl`, Durable), the SIM-key salt (Durable, 0600), the eSIM in-flight record (Durable) and the scenario files (read side) use it; their rules from 1.97.0 stay, their tests are unchanged. Two small differences: a too-short `sim-salt` is moved aside before a new one is made, and a corrupt scenario file that cannot be moved says "left as it is".
- `docs/designs/fault-injection.md` has the tier table: what is Durable, what is Cheap, and which files keep their own `.prev` writer.

## core 1.97.5 — 2026-11-13

- core: a change made from the screen or the web whose rollback record cannot be saved on `/data` (full, read-only) still goes ahead, as before, but now says so once: a log line and an inbox entry `ops-unsaved` (not texted), since that change will not be rolled back after a restart. Agent changes already refused to start without their record.
- core: doctor has a 「/tmp 空间」/ "/tmp space" row when `/tmp` runs low (warn under 64 MB, bad under 16 MB); every program's log is there and a full `/tmp` stopped the core on 10-26. Nothing is shown while there is room.
- docs: `docs/designs/data-budget.md` lists what writes to `/data`, each writer's cap and its size today.

## core 1.97.4 — 2026-11-13

- the files the core keeps across a ship are locked to `ship/core/format`. A rollback puts the old core back over files the new one wrote (an automatic rollback leaves the settings in `state-files` as they are; `state-keep` files are never swapped), and the format number, which makes ship refuse a build of another format, was never raised because nothing showed when it had to be. Now 13 such files (scenarios, APN picks, scheduler, charge limit, SMS forwarding config, queue and state, client aliases, poller allow list, regress limits, agent limit, roaming list, SMS journal) have a made-up example under `crates/luyaz-core/ship/core/format-1/`; a test reads each with today's type and writes it back, and fails with the paths that changed when the result differs. The message says what to do: regenerate the examples if an older core reads the change correctly, or raise the format and write the migration. Checked by renaming one field and adding another: both turn it red.
- lanid: an `aliases.json` written by a newer core (its `version` above 1) is no longer read as empty and then written over at the next rename; it is left as it is and renaming says why. That was the one versioned file where a rollback lost the owner's data.


## core 1.97.3 — 2026-11-12

- core: rustls 0.23.45 → 0.23.46 (GHSA-w44r, GHSA-c8m5 and two low ones from 2026-10-27; it is used only as a client, with no ECH and no brotli, and nothing prints a session with `Debug`, so the exposure was low).

## touch 1.32.2 — 2026-11-12

- the touch UI no longer crashes when its log cannot be written, the same failure as core 1.97.2 and sentinel 1.5.1: std's `eprintln!` panics when the write fails and the device build aborts on any panic. Its output is `/tmp/luyaz-ui.log`, so with /tmp full it crashed at its next line and on every relaunch until the sentinel gave the panel to the vendor UI. Now a line that cannot be written is dropped (`luyaz-ui` and `luyaz-plat`). The 1.32.1 device build with stdout and stderr on `/dev/full` aborts (134); this one exits as it should (no panel in a container: 1). Smoke and all 8 model directories (291 scenes) unchanged.

## sentinel 1.5.1 — 2026-11-12

- the sentinel no longer stops when its log cannot be written, the same failure as core 1.97.2: std's `eprintln!` panics when the write fails, and the sentinel aborts on any panic. Its stderr is `/tmp/luyaz-sentinel.out` and every screen-log line also goes there, so with /tmp full the first screen event would have ended it, leaving the screen and the core's restarts with no one. Now a line that cannot be written is dropped (the panic hook's line too). New `tests/full_log.rs` (the program and the screen log with stderr on `/dev/full`) fails on 1.5.0 and passes now; the arm64 device build exits 2 on a bad argument with stderr full, where it would have aborted.

## core 1.97.2 — 2026-11-12

- the core no longer stops when its log cannot be written. std's `eprintln!` panics on a failed write and the device build aborts on any panic, so a full /tmp (where `/tmp/luyaz-core.log` lives) ended the core at its next log line, and every restart at its first: the 10-26 crash loop (four exits 5 s apart, then procd gave up; down 50 min) was this, on /tmp, not /data as noted then. The core and the libraries it runs (`luyaz-api`, `-alerts`, `-esim`, `-netwatch`, `-home-exit`, `-manual-first`, `-sms-forward`, `-scenario`, `-wifi`) now drop a line that cannot be written. In a container with a 4 MB /tmp filled up, the device build kept serving 90 s after its log filled and started three times on the full /tmp; before, it died within 2 s. A panic's own message still reaches the log. What filled /tmp on 10-26 is not known; the sentinel's `regress-disk` watches /tmp since then.
- tests: `second_copy` ran the core with an argument it does not take, so its expected exit came from the argument error; it now runs it as the device does.


## core 1.97.0 — 2026-11-12

- core: closing a day in the traffic history (`usage/days.jsonl`, 400 days) no longer takes a failed read for an empty file: before, one read error rewrote it with that day only. Missing → started; not UTF-8 → moved to `days.jsonl.corrupt-<t>`; any other error → nothing written, the day is retried next round.
- core: the SIM-key salt (`sim-salt`) is only made when the file is missing or too short, and written whole (tmp, fsync, rename). Another read error leaves it alone and salts this run only; a rewrite would rename every SIM in the SMS journal.
- core: doctor has an 「短信记录」/SMS journal row when the journal recovered from `.prev`, rebuilt, or dropped unacknowledged SMS in the last 7 days. Those incidents were only on stderr.
- core (eSIM): the in-flight write record (`esim-pending.json`) is written with fsync of the file and its directory before lpac touches the card, and a download or delete is refused when it cannot be kept. A record that does not read is moved aside and the next start says to check the profile list; before, it counted as "nothing in flight".
- core (scenarios): a `scenarios.json`, `state.json` or `restore.json` that does not parse is moved to `.corrupt-<unix>` and the scenario log says so. At start a bad config used to become the defaults silently, and the next save would have put them over the owner's file.

## core 1.96.0, chill 1.1.0 — 2026-11-11

- core: every CHILL exit and profile write (`PUT /api/services/chill/exit`, `/api/services/chill/profile`) records who asked: the source header (web, mcp, scenario, scheduler), the browser address luyaz-web forwards, the User-Agent, and for a loopback caller the process holding the other end (port → `/proc/net/tcp` inode → `/proc/<pid>/fd` → `comm`). Before, a loopback call without a header was taken for the screen, so a shell `curl` looked the same. Lines go to CHILL's timeline (`/data/chill/events.log`) and `/data/luyaz/core/chill-writes.log` (last 200). A mode change seen on mihomo that did not come through the core (the dashboard behind luyaz-web, the controller itself) is recorded the same way. 11-10 the main device was switched to 性能 + 全部直连 and back the next morning, and nothing recorded by whom.
- chill: a mode change seen on mihomo goes into the timeline (`mode_seen -> direct`). When CHILL comes back on and restores 全部直连, the inbox says so once per direct period (`chill-direct-kept`, not texted): since 11-10 every idle pause and resume put the whole house back on direct without a word.


## core 1.94.0 — 2026-11-08

- leaving home from a strong signal (the door, the lift) no longer waits out a 5-minute blip hold (7 minutes every morning since 10-27). A scan that sees home remembers the 16 strongest other BSSIDs; when home is gone and under a quarter of them are still around (scan of at least 8 networks), the surroundings changed and it counts as a miss, not a blip. Held scans count towards `exit_misses` without switching, so the first absent scan after the hold switches. With the APs down and leaving in doubt the engine scans every 15 s. `blip_hold_secs` defaults to 120 (was 300). Log: `12/16 neighbours still seen`, `… the surroundings changed …, not a blip`.

## core 1.93.1 — 2026-11-06

- Load ladder: `prev` skips runs that concluded nothing (no baseline): on the device the comparison picked a run whose cell changed at idle.

## touch 1.32.1 — 2026-11-06

- Load ladder: leaving a kept run or the list with ‹ opens the page at its start next time. Headlines in the list join their lines without a stray space after Chinese.

## lweb 1.57.1 — 2026-11-06

- Load Check Runs: no link to itself under the run; the other run in a comparison is a thin faint line under this one, not dashes.

## core 1.93.0 — 2026-11-06

- Load ladder: steps have a kind (`idle`, `down`, `both`, `up`, `recovery`) and the plans gain an upload-only step after both directions: 10/15/20/15/10 s, budget 240 MB (roaming 5/8/8/8/5 s, 12 MB). Downloads stop before it; the upload goes on. `Findings.slow_steps` lists every load step judged slower. Each step also keeps P5 and `increase_ms` (its P90 less idle's P5, as test.libreqos.com reports it; a number only). Progress says the step's `kind`.
- Results are kept on `/data/luyaz/core/ladder/` (30 runs; ones in `/tmp` move there when first read) with the `context` at the start: RAT, band, PCI, RSRP, SINR, carriers, roaming, chip and battery temperature. New `GET /api/ladder/history` (the last 20, without probes); `/api/ladder/result` adds `prev`, the last run of the same plan and steps that finished, and `chart.kinds`.

## touch 1.32.0 — 2026-11-06

- Load ladder: five rows with 只上传; the chart names each step by its kind; with both directions slower it says whether upload alone queues too. Under the result, 「和 MM-DD HH:MM 那次比」 gives each step's P50 then and now and says when the cell differed. The start screen has 以前的结果: the last 8 kept runs, each opening that result. Start costs read about 75 s and 270 MB. Results from an older core still show, as four steps.

## lweb 1.57.0 — 2026-11-06

- New page `/tools/speedtest/ladder` (Load Check Runs): one kept run in full with each step's delay spread (CDF), a comparison with another run (table and both runs' reaction time; the last one like it by default), the kept runs with a Compare link each, and exports: SVG, PNG (drawn in the browser), print / PDF, JSON. The speed test page links to it. Ladder steps show the delay added over idle, the upload-only step and its finding.

## core 1.92.0 — 2026-11-06

- Load ladder: each step also keeps P95, jitter (the mean change from one answered probe to the next), and how many probes went unanswered in 2 s (`probes`, `timeouts`; not packet loss, which TCP resends hide); its measured span (`from_ms`, `to_ms`); and the run keeps the download and upload rate about once a second (`rates`). None of it changes a finding. `/api/ladder/result` adds `chart`: the whole run in 96 columns (each column's slowest probe, the rates, where steps 2–4 begin) for the touch screen.

## touch 1.31.0 — 2026-11-06

- Load ladder result: two charts under the rows: reaction time over the whole run (top 1000 ms) with a tick and a name for each step, and the download and upload rate. A step where 2% or more of the probes went unanswered for 2 s says so. A result from an older core shows the reaction time without the step marks.

## lweb 1.56.0 — 2026-11-06

- Speed test page, ladder result: each step shows P50 as its value and P90, P95, jitter and unanswered probes under it. The chart is a card with a ms grid, steps 2 and 4 shaded and named, a red mark at the top for each probe unanswered in 2 s, and a second chart of the download and upload rate. Probes from before a redone idle step are left off.

## core 1.91.0 — 2026-11-06

- Load ladder: an idle step disturbed by other traffic or a cell change is measured again, up to twice (at most 20 s more), before the run gives up its baseline; the report notes `idle_redone`, and a run still busy after that ends with `idle_busy` rather than a bare void. On 11-06 the global device's idle step was voided by its LAN clients (an iPad, a phone and Macs syncing in bursts of 1–2 Mbps).

## touch 1.30.3 — 2026-11-06

- Load ladder: a run whose idle step stayed busy says 「空闲时一直有别的流量，这次不下结论」 instead of an unusable baseline; a run whose idle step was measured again says so under the rows.

## lweb 1.55.4 — 2026-11-06

- Speed test page, ladder result: the same two lines as the touch screen for a busy idle step and one measured again.

## core 1.90.5 — 2026-11-06

- Load ladder: a load step whose probes went mostly unanswered is reported (`unresponsive_steps`) even when the cell changed or the idle baseline is unusable, since it needs no baseline, and is no longer read as a load that did not happen. On 11-06 the global device's step 3 went unanswered for about 25 s and the result said only that upload reached 1 Mbps.

## touch 1.30.2 — 2026-11-06

- Load ladder: when the probes went mostly unanswered, the conclusion leads with that (「此刻一加上传，网络就没反应了」, or the video step). When the cell changed at idle, it says so (「测试时换了基站，这次不下结论」) instead of an unusable baseline.

## lweb 1.55.3 — 2026-11-06

- Speed test page, ladder result: the same leads as the touch screen when the probes went mostly unanswered or the cell changed at idle.

## lweb 1.55.2 — 2026-11-06

- Speed Test now really reads the load ladder result; 1.55.0 was refused on its way to the core and said no run had happened.

## touch 1.30.1 — 2026-11-06

- Load ladder: a run without a usable idle baseline says that, not that the line was busy at idle.

## lweb 1.55.1 — 2026-11-06

- Load ladder: a run without a usable idle baseline says that, not that the line was busy at idle.

## touch 1.30.0 — 2026-11-06

- Speed Test has a new row, "Will this place hold up?": the cost, the load ladder as it runs, and what it found right now. Refusals, roaming and a stopped run all have their own words.

## lweb 1.55.0 — 2026-11-06

- Speed Test shows the latest load ladder result with its probes; the raw data is at `/tools/speedtest/ladder.json`.

## lweb 1.54.2 — 2026-11-05

- More sentences use punctuation instead of a middle dot, in both languages. An eSIM chip with no default SM-DP+ says «Not set».

## lweb 1.54.1 — 2026-11-05

- Sentences on the settings pages use punctuation instead of a middle dot. Figures and label rows keep the dot.

## core 1.90.4 — 2026-11-06

- Load ladder: other traffic is judged over each step as a whole, without a load step's first 2 s, as the rates are. A download filling its receive buffer and the 256 KB upload posts no longer read as other traffic.

## core 1.90.3 — 2026-11-06

- Load ladder: the run's own bytes are set beside the counter a tick late, as the counter shows them, so a load just ended is no longer other traffic.

## core 1.90.2 — 2026-11-06

- Load ladder: the traffic counter is read from 1.5 s into the run. It shows bytes up to about 1 s late, so the node picking just before counted as other traffic at idle and most runs had no baseline.

## core 1.90.1 — 2026-11-05

- Load ladder: a load short of its target with the delay up is reported as `queued_steps`, the link's limit at the rate reached, not as a load that did not happen.

## core 1.90.0 — 2026-11-05

- Load ladder: public sources need no node set up. Download from a mirror, upload to Cloudflare, probe a 204 page; they are tried alongside any configured node and the nearest Ookla node, and the best one runs. Upload to Cloudflare measured about 9 Mbps, so the upload step may report that its load did not happen.

## core 1.89.3 — 2026-11-05

- A load ladder step far below its target is listed in `unloaded_steps`, so a load that never happened does not read as holding up.

## core 1.89.2 — 2026-11-05

- The load ladder tries a node's upload and download before using it, on the light ladder too, and reports a stall that lasts until the load ends.

## core 1.89.1 — 2026-11-05

- The load ladder no longer takes `ipv4_ipv6_connected` for a lost connection. `{"light":true}` asks for the light ladder anywhere.

## core 1.89.0 — 2026-11-05

- New load ladder API under `/v2/api/ladder/`: idle, a video load, video plus backup, recovery, reporting response time per step and how fast it recovers. No screen yet; the thresholds are provisional.

## core 1.88.2 / phone 1.31.1 — 2026-11-05

- When CLCC fails ten times in a row, the core still clears the call list, drops the lease and sends the event, now marked `uncertain`. The phone logs that ending as `other` and sends `failed`, not `remote`.
- A CLCC line with an unknown stat or mode counts as a call. Only data and fax are skipped.

## Unreleased

- phone: a new call after a core restart is no longer dropped as a stale event of a forwarded call (the mark is forgotten when `boot` changes; an old core without `boot`: on an empty list). Older lists from the same start are ignored. The first `call.list` is asked again while the core says `not_ready`; a lease refused with `no_call` settles from the list. Requires: core 1.81.0 for `boot`.

- kit: a space check before anything is written (`/data` ≥ payload + 2 × snapshot + 16 MB, `/etc` ≥ 2 MB). A first install (no progress, or `KIT_FRESH=1`) snapshots everything the kit writes into `/data/luyaz/kit/snap` (which items existed, state written tmp → sync → mv); the first snapshot is kept until it is undone. New `./install.sh undo [--ssh]` puts it back: restores what existed, deletes what did not, `sh -n` on `rc.local` first, re-runnable if cut off; keeps SSH unless `--ssh`; files only (no service stopped or started, no FOTA, modem or eSIM change). Not automatic: resuming stays the default. Offline test `onboard/test/kit-undo.sh`.

- chill: reads the core's request in `/tmp/luyaz/heat` (`hot` = eco, `critical` = direct, as its own `CHILL_TEMP_WARM`/`CHILL_TEMP_HOT`); back after the request is gone and `COOL_HOLD`.
- chill: subscriptions can no longer pin an egress interface (ext-1030 #14): `interface-name` / `routing-mark` are dropped from everything under `proxy-providers` in the rendered config, and each provider gets `override: interface-name: "", routing-mark: 0` so downloaded subscriptions are cleared too; the template's own home exit (`tailscale0`) is untouched. Before starting the core (ext-1030 #16), if `chill0` already exists or something else listens on 127.0.0.1/0.0.0.0/:: port 9999, 53 (UDP), 7894 or 7895, CHILL stays direct with reason `port_busy` / `tun_busy` (checked twice, 2 s apart), retries every 30 s, and does not count it as a crash.
- kit: the model check no longer needs an underscore before `MU` (`BD_CNMU5250V1.0.0B31`, `BD_XCBZHKMU5250V1.0.0B03`); the region comes from the part before `MU`. Firmware outside the matrix is still refused.
- chill: `rules_drift` no longer fires every minute when a scenario turns Wi-Fi off. The stock firmware adds `iif wlanN failed_policy` rules per interface and drops them with the interface; when it comes back their priority follows the new ifindex. A rule bound to an interface (`iif`/`oif`) now only counts as gone while that interface is up and no rule with the same text is left; any other rule that disappears is reported as before.

- kit: `firmware-capabilities.matrix.json` replaces `device/compat.list`: model / region / build → each component (ssh, admin, ui, esim, chill, recover) `verified`, `code-only` or `unsupported`. `install.sh` checks each picked component on its own: `code-only` still needs `LUYAZ_ALLOW_UNVERIFIED=1`, `unsupported` is skipped with a message and the rest is installed; it stops only when nothing is left. The matrix is in the kit and in MANIFEST.txt.

- kit: install progress per component in `/data/luyaz/kit/progress` (kit id = first 16 hex of MANIFEST.txt's sha256, component, step; written to a temp file and renamed). Running the same kit after an interruption skips the finished components and resumes at the first unfinished one; another kit, a finished run or `KIT_FRESH=1` starts over. `./install.sh status` shows it.

- kit: `backup` writes `<backup>.sha256` (and one for the `.system.tgz`). `restore` checks it before sending anything: a mismatch always stops, a missing one stops unless `LUYAZ_RESTORE_NO_SHA256=1` (older backups); the copy is checked again on the device before verify, plan and restore.

- chill: AI gate (`CHILL_AI_STRICT=1` in chill.env). AI only ever leaves through the region 🤖 AI is set to: whenever CHILL stops (crash, hang, heat, pause, idle, switched off) the AI domains stop resolving in the same dnsmasq restart that hands DNS back, and stay that way until the core checks the cellular exit is in that region. `ai_domain` is now the text list (`ai_domain.list`, same source) so dnsmasq's block file and mihomo's rule come from one list; a built-in short list backs it up. dnsmasq is restarted, not reloaded, when the block changes (reload does not re-read conf-dir).

- kit: `OUI_TSV=` (a table from `scripts/lanid/make-oui.sh`) is installed to `/data/luyaz/lanid/oui.tsv` for vendor names; the public build has none.

- kit: carries the lanid-parse component (LAN client identification) and installs it to `/data/luyaz/core/plugins/` as the only component; without it the core runs with identification off. `LANID_CWASM=` uses a ready-made one.

## touch 1.29.2 — 2026-11-05

- the fast power-off is now seen (live mode over ubus, including on a charger), and the power key restarts the device out of it with `reboot`: 1.29.1 read a stale file and left the screen on with the modem, SIM and Wi-Fi off (#7)

## scripts 1.11.0 — 2026-11-05

- `ship chill` and `ship tailscale` make those scripts rollback transactions; a template that fails `mihomo -t` on the device never goes live, and settings stay out of them.

## core 1.88.1, sentinel 1.5.0, scripts 1.10.0 — 2026-11-05

- Once a promoted build has proved itself, its rollback copies are checked against the recorded md5 or directory fingerprint. A damaged copy, or one missing without three newer ones, sends a `ship-prev-damaged` SMS. Nothing is repaired and live files are not touched. Boots hash nothing.

## scripts 1.9.0 — 2026-11-05

- a ship is refused on the device when unplugged below 30% or at 50°C and above; `luyaz-ship.sh preflight` reports battery, heat and the route actually in use. Rollbacks are exempt.

## touch 1.29.1 — 2026-11-05

- with the vendor's fast boot on, 关机 no longer turns into a restart: entering `mode_power_off_quick*` counts as success and the screen stays dark until the vendor wakes it. busybox `poweroff` is no longer run, as it restarts this hardware; a power-off that truly failed is reported after 40 s (#7)

## touch 1.29.0 — 2026-11-04

- the version rows say when a restart is needed or a file differs from the last ship, and the last-check line shows a ship under way. Requires: core 1.88.0.

## lweb 1.54.0 — 2026-11-04

- the versions group says when a file was replaced but its program not restarted, when a file differs from the last ship, and what a ship is doing. Requires: core 1.88.0.

## core 1.88.0 — 2026-11-04

- `/v2/versions` also says whether the running program, the file on disk and the last ship agree, what the ship transaction is doing, and which builds are still being watched.

## scripts 1.8.0 — 2026-11-04

- the replaced luyaz-ship.sh stays in ship/prev (3 copies); a saved known-good set of every component survives later ships (`luyaz known-good`, `luyaz executor-restore`).

## core 1.87.0, scripts 1.7.0, phone (state list) — 2026-11-03

- core, scripts: core's and phone's settings are declared and go back with a rollback during trial, check or boot recovery, so an older build cannot reset them. Everything else mutable is declared in `state-keep` with its reason.

## core 1.86.2 — 2026-11-03

- core: `ship-auto-rollback` and `ship-conn-rollback` SMS are no longer dropped by the limit of five per 24 h; one per kind per hour still holds.

## sentinel 1.4.1, scripts 1.6.1 — 2026-11-03

- sentinel, scripts: `lan` in the reachability check means br-lan is enabled with an address. `operstate` is down whenever no client is attached, so the last client leaving could have sent a good build back.

## sentinel 1.4.0, scripts 1.6.0 — 2026-11-03

- sentinel, scripts: the reachability check goes on after the promote. SSH, LAN and Tailscale that were up in the ship's baseline are compared until the build proved itself, in the boot it went live in; 10 minutes down sends the newest build that had it back, unquarantined, at most once per boot. Routes are not compared. Alert `ship-conn-rollback`. Requires: scripts 1.6.0 before sentinel 1.4.0.

## scripts 1.5.0 — 2026-11-03

- ship compares SSH, LAN, Tailscale, the default route and the route to the shipping computer with a baseline taken before it touches anything, at the end of the trial and after the check; only what was up and stays down for about a minute fails it, whatever carries the traffic.

## scripts 1.4.0 — 2026-11-03

- `luyaz-ship.sh auto-rollback`, `unquarantine`; `stage` refuses a quarantined build. Ships are put under watch when the device has the new `luyaz-recover.sh` (`install-recover`) and sentinel. The new `luyaz-recover.sh` sends the newest unproved build back on every third unasked boot, at most 3 in one loop; settings changed since the promote stay (`touch-ui/docs/SHIP.md`). Requires: sentinel 1.3.0

## sentinel 1.3.0 — 2026-11-03

- judges builds still under watch (`/data/luyaz/ship/watch/`): in the boot one went live in, a program that keeps dying is sent back and quarantined; a build that proved itself leaves the watch. Text for the new alert `ship-auto-rollback` (core and lweb show it from their next version).

## touch 1.28.3 — 2026-11-02

- Home's CHILL 节点 line now tests its node once a minute like the AI and VoWiFi lines, so it shows a latency without a hand test on the node page.

## touch 1.28.2 — 2026-11-02

- on the speed test page, 「分层」 no longer disappears between reads of the result, which made the server list below jump up and back about once a second.

## lweb 1.53.1 — 2026-11-02

- speed test page: the "also test via CHILL" block shared the id `st-chill` with the top bar's CHILL icon, so a push could land on the wrong element; it has its own id now.

## core 1.86.1, scripts 1.3.4 — 2026-11-02

- core: hour lines are kept 14 days instead of 90 (about 50 KB a day); the battery curve takes charging from `hour_power`, as the `hour` line's flag stays on while the battery drains.
- scripts: the long-term records are on by default; `LUYAZ_LONGTERM=0` in `core.env` turns them off.

## core 1.86.0, lweb 1.53.0 — 2026-11-02

- core: `GET /v2/battery/history`: the last 7 days of hourly battery readings, from the long-term hour lines already on flash (no new writes).
- lweb: the device page draws battery curves for the last 24 hours and 7 days; hours on the charger are shaded, gaps break the line, and a device without records says why.

## core 1.85.0 — 2026-11-02

- during an eSIM switch (the modem stack is restarting) network writes (mode, bands, cell lock, APN, dual SIM, redial, a new search) get an immediate 409 `busy` saying why, and transactions and manual redials wait on the same Gate. Turning data or roaming off, back-to-automatic and Wi-Fi still go through; writes reopen when the switch ends, at most a minute past its deadline if it hangs.

## core 1.84.0, lweb 1.52.0, sentinel 1.2.3 — 2026-11-02

- core: redial follows the data card: with data on slot 2, bringing the session back now names slot 2. Measured once on a dual-SIM device: `enable:1 sub_id:1` left IPv4 down for over 40 s, `sub_id:2` had it up in 3 s.
- core, lweb: the phone card is a setting on the dual SIM page (`PUT /api/sim/voice-slot`), no longer environment-only.
- lweb: the PIN page and the alert number say what they mean on two cards. Alerts and doctor say "Phone SIM", not "SIM 1".
- sentinel: rebuilt, so its alert texts honour the roaming flag from core 1.83.0.

## core 1.83.1 — 2026-11-02

- (no notes)

## core 1.83.1 — 2026-11-02

- a clock stepping back (roaming, boot before the time sync) no longer stops scenario scans or the pin retry for as long as the step. The home-exit trial runs on a monotonic clock: 30 s and 6 checks whichever way the clock moves. Before, a step back kept a bad exit on for hours and a step forward cut it to one check, a false alarm.

## chill.sh — 2026-11-02

- the bypass rules (priority 8999) are no longer in the set the supervisor watches, so deleting a bypass IP on the web page does not restart the proxy core. If something else removes one, the next core start puts it back.

## core 1.83.0 — 2026-11-02

- core: "home" is no longer assumed to be China. Home-exit auto-close, its "in home country" state and the agent's band/cell guard use the scenario `home_mcc`, else the data SIM's country. A new scenario config starts from the SIM in use.
- core: alert SMS is also held while the data card is really roaming (`signal.true_roaming`), with or without scenarios; "send while abroad" still overrides it. Requires a new sentinel for texts it sends while the core is down.

## lweb 1.51.0 — 2026-11-02

- lweb: the scenario page shows and edits the home country code, and says when the SIM in use is not from it.

## core 1.82.0 — 2026-11-02

- the doctor's ZTE auto-update row also reports what gets around its switches, read-only: an install in progress or a `delta*` package in `/cache` (bad), and the FOTA server block missing from `/etc/hosts` on a device that set it up (warn). Nothing is written, deleted or cancelled.

## core 1.81.0 — 2026-11-02

- the call list carries `boot` (differs on every core start), and is always sent once when the startup call check finishes, even if unchanged.

## core 1.80.2 — 2026-11-02

- Operator IPv6 switch on dual-SIM devices: cid 1 can still hold the previous card's APN after data moves to another slot. The switch now reads the data card's profile and refuses to write back another card's
- SIM slot read for `sim1`/`sim2` SMS accepts the firmware's string value; network info falls back to the data card's IMSI, not always slot 1

## touch 1.28.1 — 2026-10-31

- the heap is mimalloc, as in the core. On musl's mallocng RSS rose about 13 KB per core event (3–8 MB an hour on the device, up to ~190 MB) until the next light/dark exec: freed snapshot buffers kept their pages. Same load now stays flat.

## lweb 1.50.0 — 2026-10-31

- without CHILL installed (`/data/chill/chill.sh` missing, as `install.sh status` decides) home leaves out the CHILL card and the landing card's "Home exit" row, and the sidebar, hub pages and ⌘K search leave out CHILL; the rest of the page closes up. Checked when a page opens; only "no such file" counts as absent. New `--chill-sh` / `LUYAZ_WEB_CHILL_SH`; default with a password file (the device) `/data/chill/chill.sh`, without one not checked (CHILL shown).

## touch 1.28.0 — 2026-10-31

- without CHILL installed (same file, looked at every 30 s) Home's scenario card has no CHILL column (Tailscale takes the width) and the exit tab no CHILL card. System's 语言 / Language row: the small line under it is in the language in use (the row's name and choices stay in both). The offscreen render takes the Wi-Fi switches from `LUYAZ_RENDER_AUX` (screenshots).
- banner says when heat care paused charging and moved CHILL (hot / too hot); System's battery line says 「因为热暂停充电」. Without the core's `heat` block the old battery ≥50 °C banner stays.

## lweb 1.49.0 — 2026-10-31

- change log folds runs of identical rows into the newest ("and N more like it"). APN: IPv6 line and roaming switch read as sentences (PDP type in brackets, SIM tail aside). Scenarios: "Pinned to" row only while pinned (the selector already shows Auto). Device info: kernel row shows the release only. Network mode: "(active)" instead of "· Active".

## lweb 1.48.0 — 2026-10-31

- status marks colour only the symbol (text stays ink) on every page. Clients: "Not on Wi-Fi" without the long explanation (now a tooltip), no "—" lease. Tailscale: peer counts once (status), no ⓘ on State. CHILL: no PID tile; "Direct" while idle/paused/disabled is neutral, not amber; full-width punctuation in Chinese reasons. USB: status without the mode (the selector shows it), no raw charger-type/charge-status rows, direct power in words. Health: zero counts left out of the summary.

## lweb 1.47.0 — 2026-10-31

- sentences lose their dot chains: the signal status line reads "5G SA, China Unicom, 2 NR carriers" (the bars figure is dropped, it is its own readout), the alert bar "2 new alerts: …", battery "On battery. About …", Tailscale ", relay hkg", scenario ", pinned". The ⓘ on Band, Bandwidth and Network selection is gone (plain words); jargon keeps it. DESIGN.md §5 has the rule.

## lweb 1.46.1 — 2026-10-31

- home readouts one step smaller (24/28 px) so the status line (28/36 px) stays the largest type.

## lweb 1.46.0 — 2026-10-31

- home leads with the verdict: the status line is the largest type, the readouts are six equal cells (bandwidth no longer a 64 px hero; download and upload share one Speed cell that reads 「Idle」 under 0.1 Mbps both ways, with the figures beneath). The Detail group moves to the right column on wide screens. Unread SMS is counted once (top bar), not again in the home header. The alert bar drops the core's event id prefix ("[fa717fe4-22962] …"). Hidden rows no longer leave a blank 44 px row (Public IP without CHILL). Wi-Fi off hides the 2.4/5 GHz rows.

## lweb 1.45.0 — 2026-10-31

- colour means state only: status blocks that are fine are plain cards (amber/coral stay for attention/error); home's CHILL/Scenarios/Tailscale cards and the current nav item lose their category colours; the home green band is gone (login keeps it). Group titles are real headings (text face, ink, 15–16 px) instead of small grey mono eyebrows; IPs, PCI and other data use the text face with tabular figures, mono stays for the console, AT, hex and raw queries.
- battery card has a Heat care row (level, charging paused, CHILL eco/direct, since when, stock protection).

## lweb 1.44.0 — 2026-10-31

- eSIM rename says before asking when a name is over 64 bytes (about 21 Chinese characters) or has control/direction characters, sends the name it saw, and says so when someone renamed the profile in between.

## core 1.80.1 — 2026-10-31

- Diagnose → DNS no longer reads Poor with CHILL off: stock dnsmasq leaves out `lo` and binds br-lan only, so a refused `127.0.0.1:53` now asks the LAN bridge's address (from `/proc/net/route` + `/proc/net/fib_trie`). Loopback is still asked first (mihomo with CHILL on). (#6)

## core 1.80.0 — 2026-10-31

- an eSIM download error (lpac's stderr tail or the server's answer) has the activation and confirmation codes cut out (`[code]`) before it reaches the job record, the web reply or the log. Canary tests for the event log, the ledger views and eSIM replies.
- eSIM rename refuses line/paragraph separators and the remaining bidi marks too (U+061C, U+200E/200F, U+2028/2029); a rename carrying `expect` (the name the asker saw) is refused with 409 `snapshot_changed` if the card shows another name by then.
- each `modems[]` entry says `traffic_per_module: false` (get_wwandst ignores `subid`).
- the device profile's `components[]` now lists stock binaries (`stock:zte_topsw_mdm`, `stock:zte_topsw_daemon`, `stock:diag-router`, `stock:ipacm`, `stock:qcrilnr`) with their sha256, hashed once per boot after the firmware version is known and cached in `/data/luyaz/core/stock-components.json` keyed by that version string (reused while size+mtime match; unreadable files left out). The version only picks the cache; capabilities still come from runtime probes, and the fingerprint is unchanged.

## sentinel 1.2.2 — 2026-10-31

- finding a process by name remembers the last pid per name and re-checks its comm and start time before a full /proc scan.

## lweb 1.43.1 — 2026-10-31

- Charts speed uses the core's vendor counter (`live.traffic`), like the home page and the touch screen; the rmnet sum missed hotspot traffic forwarded by the IPA hardware (shown far too low on direct-connected clients).

## core 1.79.1 — 2026-10-31

- user throughput's last fallback reads `rmnet_data0` or else `rmnet_ipa0`, no longer the two added together (the same bytes twice), and the right way round (on WAN rx is the download; it was swapped like the LAN side).
- the standby-slot signal sampler sleeps while there is no standby card instead of waking every 30 s.
- eSIM rename refuses control characters and bidi overrides, refuses an ICCID that is not on the card (404), reads the card back after writing and fails if the name is not there or another profile changed.

## lweb 1.43.0 — 2026-10-30

- lweb: second gate in front of `:9090` (research backlog C3): a connection is served only if the device address it reached belongs to `lo`, `br-lan` or `tailscale0` (`--ifaces` / `LUYAZ_WEB_IFACES`, `*` = any; loopback always). The cellular side (`rmnet*`) is closed without a reply even if the firewall lets it through; Tailscale (on `tailscale0`, or `br-lan`'s address through a subnet route) is served as before. If the interface list cannot be read the connection is refused. Refusals log one line a minute at most, with a count. `luyaz-web mock` is not gated.

## core 1.79.0 / lweb 1.42.0 / touch 1.27.0 — 2026-10-30

- core: a speed test can run in full while roaming (net-performance R11). `/api/speedtest/start` takes `roaming_ok: true` (default false); a roaming device with it runs the full test and the result says `roaming_full: true` (kept if stopped). Without it roaming still runs the capped test (`roaming_capped`). Only the two-step confirm in the admin web and touch screen sends it, and only for that one test.
- core: the network recorder's second batch (net-performance 2a). Each row adds root qdisc counters for `rmnet_data0` and `chill0` (`q_rmnet` / `q_chill0`: drops, overlimits, requeues, backlog, qlen; `d_q_*_drops` per row) from one `RTM_GETQDISC` dump, and a `tcp` summary of WAN-side ESTABLISHED sockets from sock_diag `INET_DIAG_INFO` (count, active, retransmits and data segments since the last dump by socket cookie, RTT p50/max, smallest min_rtt, cwnd and peer window, dump time). The TCP dump runs only when `rmnet_data0` moved bytes, at most every 5 s (10 s after a dump over 5 ms). The 10 s summary gains the drop, backlog and TCP totals. Nothing is read while the recorder is off. Rows grow to 240 B (about 2.4 h in the 2 MiB ring); the ring header is now `NETREC2`, so an old ring starts over.
- lweb: while roaming, the start dialog offers 「仍要完整测速」 with a second confirm (roaming data, about 750 MB at most); the result shows 「漫游中完整测速」.
- touch: while roaming, 「仍要完整测速」 under Start; the first tap asks again (5 s), the second starts; the result line is marked.

## core 1.78.0 — 2026-10-30

- an eSIM switch with data back now checks the internet too (read-only, ext-1030 §3.1): `generate_204` from connect.rom.miui.com and www.gstatic.com over plain HTTP, bound to `rmnet_data0` and its source address with the operator DNS (never CHILL's TUN or mihomo), connect 2 s / total 4 s; three answers in a row about 6 s apart make it `ok`, a failure restarts the count, nothing new starts past 30 s. The job gets `net_check` (`ok` / `no_internet` / `skipped` when there is no source address — unknown, not healthy) and `net_attempts`; `no_internet` also sets `reason: "no_internet"` and the job stays `done`. No APN, data, IMS or modem writes; no probes outside a switch. `deadline_s` grows by 35 s.
- sampling reads less (ext-1030 §3-A–C). `uci show` and the collector's `uci get` results are kept per package and reused while `/etc/config/<pkg>` and `/tmp/.uci/<pkg>` keep the same (mtime, ns, size, inode) — this also covers packages with unsaved changes, which used to fork `uci show` every round; a failed child is not kept. The thermal-zone scan is reused for 5 s (heat care still reads its own zones). `/proc/net/tcp` is read once per round instead of twice.
- heat care (`docs/designs/thermal-care.md`). The battery and the hottest CPU zone (main-chip side only, never the modem's sensors) are read on the charge policy's tick (every 30 s, no timer of its own). Warm (battery ≥44 °C while plugged in) pauses charging; hot (battery ≥50 °C or chip ≥80 °C) also asks CHILL for eco; critical (battery ≥55 °C or chip ≥90 °C) asks for direct and opens the `regress-heat` incident (texted). A level is entered after two readings and left 5 minutes under its exit line (40/46·73/51·83 °C). The pause goes through the charge executor, the one writer of the charger switch; a manual resume wins until unplugged except at critical; at 30 % or less a warm/hot pause gives way. Warm and hot are inbox notices (`heat-protect`, never texted). New `heat` block; doctor Temperature row.

## core 1.77.3 — 2026-10-30

- The kernel log on flash: the Wi-Fi driver's error-level records (one every ~8 s) are still written but no longer synced at once.

## core 1.77.2 — 2026-10-30

- The kernel log on flash (`/data/crashcap`) is synced only when a batch has an error-level record or 30 s after the last sync (it was every batch: about 150 MB of flash writes a day for 5–7 MB of log), and leaves out the Wi-Fi driver's per-second `wifi_bs: ==========` and `wlan_hdd_fill_rate_info` records.

## core 1.77.1 — 2026-10-30

- The `wifi_dfs` block no longer shows as stale between the 5 GHz guard's 300-second looks (its max age is now 1200 s instead of three sample rounds).

## core 1.77.0 / lweb 1.41.0 / touch 1.26.0 — 2026-10-30

- core: 5 GHz channel guard (`docs/designs/wifi-dfs-guard.md`). The 5 GHz AP runs auto/160 MHz, which on 36 spans the DFS channels 52–64; radar there can stop it. The core now notices the outcome, not log lines: 5 GHz wanted on but wlan2 not ENABLED, or serving on another channel/width. Down 90 s with the switch on (default; `/data/luyaz/core/wifi-dfs-off` turns it off) and the last channel touched DFS: `wifi1` goes to channel 36 at 80 MHz (same htmode family) through `wifi.apply` under the Wi-Fi lock, and what was there is kept in `/data/luyaz/core/wifi-dfs.json`; after 30 min (the radar block period), with no Wi-Fi station and no call, it is put back (uci only while 5 GHz is off). Still down 5 min: `wifi-5g-down` (texted); the fallback itself is an inbox notice (`wifi-5g-fallback`). Looks every 5 min (30 s while down or overridden), at once on a kernel line about radar/DFS/CSA. New `wifi_dfs` block. Not seen with real radar yet.
- lweb: Wi-Fi page says when 5 GHz is on a DFS channel, stopped, or moved off radar for now (and when it goes back).
- touch: Wi-Fi hotspot card has a 「5G 信道」 row (channel · width, DFS, stopped, off radar for now).

## touch 1.25.2 — 2026-10-29

- touch: a label cut with "..." no longer redraws every refresh. LVGL keeps the cut text in the label, so the "same text again" check never matched and the label was set and invalidated each time (the eSIM page's empty line twice a second with a plain SIM). The CHILL 节点 page's auto-picked group chip no longer flips colour every refresh either.
- touch: the eSIM page's empty line wraps and its card grows with it: with a plain SIM the sentence was cut after 「没有 eSIM 配置」.
- touch: `rs/still.sh` checks every subpage too, not only the five tabs (性能测试 is exempt: its benchmark redraws on purpose); view models from before heat care and Wi-Fi link details load again (`heat_*` read as no block, `link_up` as 0).







## core 1.74.0 — 2026-10-29

- Dual SIM (global edition): a fixed voice SIM, slot 1 by default (`LUYAZ_VOICE_SLOT=2` for slot 2). While both slots are on, the SMS journal files messages under the voice SIM, not the data SIM. The stock SMS store has no slot field, so on dual SIM every message counts as the voice SIM's.
- Dual SIM: `sim.dual` is refused while a call is on. `sms.send_raw` with `sim1`/`sim2` no longer turns the other slot off while dual SIM is on, it refuses instead.


## core 1.73.0 — 2026-10-29

- core: plugin op `power.now` gives the battery level and whether it is plugged in, from the last battery read (no extra read).

## core 1.72.0 — 2026-10-29

- core: `/v2/versions` lists components from one table that the screen and the web both follow, so a new component shows up in both.

## lweb 1.40.1 — 2026-10-29

- lweb: a component the versions list does not know gets its own row id instead of taking the scripts row's.

## touch 1.23.0 — 2026-10-29

- touch: the 组件版本 card has one row per component the core lists (the card grows with it).

## core 1.71.1 — 2026-10-29

- Dual SIM (global edition): after a single-slot switch and a reboot the stock MDM can report both slots as enabled while the slot left off is not powered (`sim undetected`). Switching the data slot to it timed out and rolled back, and the screen showed a false "dual". A slot that reports `sim undetected` now reads as off, and switching to it re-issues the slot flags.

## core 1.71.0 — 2026-10-29

- plugin op `sim.identity` gains `number`: the SIM's own number (MSISDN) from the last collected snapshot, only when the card stores a valid one; never reads the modem.


## core 1.70.1 — 2026-10-29

- `net.now` reads the cached `net` field (the signal block is not kept in the snapshot fields), so plugins get the network instead of nothing.

## core 1.70.0 — 2026-10-29

- plugin op `net.now`: the current radio type, band and signal bars (`{"type":"SA","band":"n78","bars":4}`, or `null` before the first collection / without service), from the last collected snapshot; it never reads the modem.


## lweb 1.40.0 — 2026-10-28

- a generic plugin settings page (`/settings/plugin`, linked from Settings when an installed plugin declares settings). It shows what the plugin describes (groups, switches, values, status lines, sub pages), reads through `/control plugin.settings.get` and writes through `plugin.settings.set` with the revision it saw. The plugin's words only ever go into text, never into an attribute. A revision conflict re-reads and shows the current values; a result the plugin did not confirm in time is read back before the page says anything; while the plugin is not running the page is read only with the time the values were last confirmed. The mock core has a demo plugin for the browser check `e2e/plugin-settings.mjs`.

## core 1.68.2 — 2026-10-28

- the admin web's 写短信 page sends again. `sms.send_raw` sealed the number and text with the vendor session key, which the B31 firmware refuses within a second (nothing in the sent box); it now passes them plain like alert SMS and the plugin `sms.send` (1.57.1), and a refusal in the firmware's reply is reported as failed instead of waiting out the status poll.

## core 1.68.1 — 2026-10-28

- a damaged SMS forwarding queue file no longer forwards old SMS again. It used to read as an empty queue (the fingerprints of SMS already forwarded lost, so an SMS the firmware renumbered went out a second time) with no alert. Now the file is moved to `.corrupt-<secs>` and the previous copy (`.prev`, kept on every save) is read instead; with neither, the queue is rebuilt and the SMS already on the device are fingerprinted, not sent. Either way one `sms-forward-queue` alert is raised.

















## core 1.59.0 — 2026-10-27

- the plugin contract is v1; plugins that say v0 in their hello still connect, and v0's operations are unchanged.
- the AT port stays open once a command has used it, with one reader on it that sleeps in `poll(2)` (no wake-ups while the modem is quiet). Unsolicited lines (RING, +CLIP, +CMTI, IMS registration, call ends) are no longer drained away before the next command: they are broadcast inside core, even when they arrive in the middle of another command's answer. A command that ends without its final code leaves the port dirty; the next one first sends a marked `AT+CMEE?` and drops everything up to its answer, so a late OK is never taken as the next command's. A port that hangs up fails the command on it at once and is opened again by the next one. The lock, the 25 s limit, the stuck-port message, the CFUN refusal, the terminal's refusal of ATD/ATA/+CHUP and the port choice are unchanged.
- while a voice call rings or runs, other AT commands (terminal, USSD, STK, QoS reads, network selection) are refused with "in a voice call, try again later"; the call's own commands go ahead of waiting ones.

## core 1.58.0 — 2026-10-27

- plugin socket: `sms.remove {items}` deletes SMS from both firmware stores (an iPhone's delete is global). A received one is found by sender, date and text, a sent one by the firmware's own copy (tag 2: recipient and text, the nearest time within 2 minutes); the stock delete goes first and `sms.db_delete` takes the rows it leaves, as in the admin web. At most 200 per call; answers `{removed, left}`.
- plugin socket: `sms.reports {after}` gives the network's delivery reports (`{id, number, ok, at}`) read from the firmware's `sms_report` table, read-only: the stock `zwrt_wms_get_status_rpt_data` clears a report once it is read. Reports only come when the firmware's `status_report_on` is 1 (off by default).

## core 1.57.2 — 2026-10-27

- SMS journal: only received SMS (tag 0/1) are taken. The firmware keeps a copy of every SMS this device sends (tag 2) in the same list, and the journal took those as received ones, so a plugin saw its own sent SMS come back as new. Send-failed (3) and draft (4) rows are skipped too.

## core 1.57.1 — 2026-10-27

- plugin socket: `sms.send` uses the plain `zte_libwms_send_sms` arguments, the path alert SMS already take; the firmware did not accept the encrypted ones `sms.send_raw` sends. A refusal is logged with the firmware's result code (no number or text).

## core 1.57.0 — 2026-10-27

- plugin socket: `sms.send {to, text}` sends an SMS from the current SIM (at most 1024 UTF-16 units). The answer is `{result:"submitted"}` when the firmware says it went out, the error `send_failed` when it says it did not, and `{result:"unknown"}` when polling its status timed out (it may have gone out; the plugin should not resend on its own). Error texts never carry the number or the text.

## touch 1.21.0 — 2026-10-27

- no change on the screen in the public build (the pace registration is unchanged).

## core 1.56.0 — 2026-10-27

- plugin socket: `display.show {id, kind, code, seconds}` / `display.dismiss {id, result}` (a card a plugin asks the touch screen to show; the answer comes back as a `display` event) and `clock.utc` (the clock's offset from real UTC, or `clock_unset` before the clock is set). A card is refused unless the screen registered that it shows them; the public touch UI does not, so `display.show` answers `screen_unavailable` there.

## core 1.55.1 — 2026-10-27

- the SMS journal's own full scan asks for pages of 50 (what `sms.list_after` takes); it asked for 200 and every scan was refused, so the journal only filled from SMS forwarding's reads.

## core 1.55.0 — 2026-10-27

- every new SMS is written to a capped journal (`/data/luyaz/core/sms-journal.json`, 2000 entries / 2 MB, previous copy kept as `.prev`) before SMS forwarding sees it; SMS are known by sender, date and text, so a card re-read that renumbers them neither repeats nor misses one. Each entry names its card by a salted key (`sim-salt`), never the ICCID. A plugin socket (`/var/run/luyaz/core.sock`) opens only when the plugin user `phone` exists: peer uid checked, contract v0, 64 KB frames, 4 requests in flight; `plugin.settings.get`/`set` relays the plugin's settings for the admin web (not reachable by MCP).

## touch 1.20.4 — 2026-10-27

- 流量 page in the 系统 chart language: four half cards (今天 · 昨天 / 前天 · 本月, each with its note), 近 14 天 as blue columns with the average line and the picked day underlined, its readout under a hairline; per-card rows read 「size · share」.

## touch 1.20.3 — 2026-10-27

- 流量 page: a tap on a column picks that column (the next column's widened target used to cover half of it).

## touch 1.20.2 — 2026-10-27

- 流量 page: no scale label over the readout line; per-card rows read 「operator · last 4」 without truncation; a share under 1% says <1%.

## touch 1.20.1 — 2026-10-27

- the 流量 page redone for reading at a glance: today in big digits with the 7-day daily average, 昨天 · 前天 · 本月 as cells; the last 14 days as columns stacked by card with the average as a line (tap a column: its date, total, change against the average and per-card split); the last 30 days per card with share. Days without a record have no column.

## touch 1.20.0 — 2026-10-27

- tapping Home's 今日 cell opens a new 流量 page: today, yesterday, the day before and this month. Yesterday and the day before come from the core's per-card ledger (`GET /v2/usage/days`), matched by device date; a day with no record says 「没有记录」 rather than 0, and a day used on more than one card lists each card (operator · last 4). Today and this month are the firmware counters Home shows. Read only while the page is up. Requires: core ≥ 1.17.0 (older cores: the two days say 没有记录).

## core 1.54.1 — 2026-10-27

- `/api/netinfo/neighbors/scan` reads netinfo also when the list is empty, so in SA its `reason` is the SA one (as `/api/netinfo`).

## touch 1.19.0 — 2026-10-27

- 邻小区 (小区信息) is a ranking: `rank  band  PCI  EARFCN` on the left, `RSRP / RSRQ` on the right, strongest first, the count in the header; when there are none, the core's reason. The 「扫描」 button and its confirm are gone (nothing is scanned). Reads `band` (older cores: the RAT).

## lweb 1.38.0 — 2026-10-27

- 小区锁定's 邻区 section is a read-only table (#, PCI, band, EARFCN, RSRP, RSRQ) from `/api/netinfo?lite=1`, polled every 15 s, strongest first; the core's reason when empty. The disabled 「扫描邻区」 button is gone.

## core 1.54.0 — 2026-10-27

- `/api/netinfo` `neighbors` carries the LTE neighbours the modem reports (uci `zte_nwinfo.manual_scan.lteg_nbr_content`, read with each netinfo pass; no scan, no write): `state` `ok` with `cells` `[{rat, band, pci, arfcn, rsrp, rsrq, sinr: null}]` strongest RSRP first (then RSRQ; at most 16), or `not_reported` with why in `error`/`error_en` (in SA: 「5G 独立组网（SA）下基带不报邻区」; otherwise 「基带现在没报邻区」). `unsupported` is gone. A list whose first entry is not the current serving cell (left from an earlier cell) and any list in SA count as not reported. `/api/netinfo/neighbors/scan` uses the same check and order and adds `reason`.

## touch 1.18.0 — 2026-10-27

- Wi-Fi client rows get a link line 「协商 ↓2402 ↑1201 Mbps · Wi-Fi 6 · -39 dBm」; a field iw didn't report reads 读不到 (band too). Reads `link_up_mbps` from netinfo.

## lweb 1.37.0 — 2026-10-27

- `/clients` details panel shows each Wi-Fi device's link: negotiated rate down / up (Mbps), band (channel, hotspot width), signal (dBm and grade) and Wi-Fi standard. Every field is always listed; one the driver didn't report says so (「读不到」 / "Not reported"), nothing is guessed. The row's summary now has both ↓ and ↑ link rates.

## core 1.53.1 — 2026-10-27

- Wi-Fi scans now also sweep the enabled passive/DFS 5 GHz channels (5150-5730 MHz) with an explicit `iw dev <iface> scan freq …` and merge the results; the plain scan never returned networks there.

## lweb 1.36.0 — 2026-10-27

- the scenario timing form has the three leave numbers (signal to leave, blip signal, blip hold); an older core without them shows the defaults.

## core 1.53.0 — 2026-10-27

- leaving a Wi-Fi-detected scenario follows the signal. A scan whose best matching network is weaker than `leave_rssi_dbm` (-72) counts as a miss, so a fading home Wi-Fi switches to away early; a network last seen at `blip_strong_dbm` (-60) or stronger that vanishes from the scans is held as a router blip for `blip_hold_secs` (300 s) before absent scans count. New params in `/api/scenario` config (defaults when missing; validated); `state.json` gains `last_seen_at`/`last_seen_dbm` (set by the scan that enters, so a blip right after entering is held too). The engine log says why (`"home" weak: …`, `"home" not seen, held as a blip: …`).

## core 1.52.0 — 2026-10-27

- forwarded SMS that sat in the queue over 2 minutes say so in the chat text ("late: forwarded 3 h 05 min after it came in"); webhooks get `late_secs`. The forward queue status adds `oldest_pending_secs`.
- after a killed lpac, its channel is closed only when a fresh probe shows it still taken, so a channel that is free again (or a wrong guess) is never closed.
- `state.set_interval` takes `{client, milliseconds, ttl_s}` (a want that lapses, default 180 s) or `{client, release: true}`. The sampling pace is the fastest live want, else 5 s. A touch UI that dies with the screen lit no longer leaves the core sampling every second; calls without `client` keep their old meaning.

## lweb 1.35.0 — 2026-10-27

- Only names nobody outside can own are served (IP addresses, single labels, `.lan`/`.local`/`.home.arpa`/`.internal`, `*.ts.net`, and `LUYAZ_WEB_HOSTS`); others get 421. This closes DNS rebinding, which passed the Origin check.
- Wrong passwords slow the next try from that address (1 s doubling to 5 min, plus a shared limit); a right one clears it.
- One address holds at most 16 connections and the last 8 slots are kept for loopback and the tailnet; idle keep-alive connections close after 10 s.
- While a tab is open the core is asked for 1 s data (also with the screen dark); released when the last tab closes.

## touch 1.17.0 — 2026-10-27

- The core pace (1 s lit, 5 s dark) is a want renewed each minute and taken back on exit or handover.

## core 1.51.0 — 2026-10-27

- eSIM downloads and deletes that lpac reports as failed (or that time out) are judged by reading the card's profile list back, so a profile that did land is reported as done and the single-use activation code is never retried. A write cut off by a core restart is settled the same way on the next start.
- `wifi_post_stuck` also wakes on the stock Wi-Fi script starting (inotify, no polling) and looks at 35 s and 65 s, so a spinning script is reported in about a minute. Still read-only.

## touch 1.16.2 — 2026-10-27

- the scenario card's why line follows DESIGN §4: pinned reads 「已固定 · 你 10:20 手动选的」, abroad reads 「· 到了 2 小时」 (largest whole unit) instead of 「· HH:MM 起」.

## touch 1.16.1 — 2026-10-27

- clippy allows narrowed to the two pre-existing items in place.rs; no behaviour change.

## core 1.50.2 — 2026-10-27

- `/v2/latency/direct` and `/v2/timeline/today` take their probe and long-term source from the server state (set once at start) instead of reading them per request; replies are unchanged. Route-level tests for both, and a test for the two-URL latency race.

## core 1.50.1 — 2026-10-26

- the direct-exit latency (`/v2/latency/direct`, deep diagnosis' direct probe) asks a mainland 204 alongside gstatic and takes the first answer; gstatic alone never answered direct inside the mainland, so Home always showed 「—」.

## touch 1.16.0 — 2026-10-26

- Home reads core 1.50's data. The scenario card says which Wi-Fi put it there and since when (「因为看到家里 Wi-Fi Home-5G · 08:41 起」, long SSIDs keep both ends) and shows 「判断中 ●●○」 while the scans point at another scenario, with 「可能切到外出：家里 Wi-Fi N 次没看到」 while they miss the Wi-Fi that brought it (`GET /api/scenario`, once a minute at most, lit Home only). The status card's action follows `story.fix`: 「摆放模式 ›」 opens Placement, 「去打开 ›」 Cellular, diag:<layer> the diagnosis scrolled to that layer's row, tinted for a moment; the swap-SIM offer and the old rules stay when there is no `fix`. 直连 lines show the direct exit's latency (`GET /v2/latency/direct`, once a minute on a lit Home; 「—」 when it fails). New 「今天」 card below Tailscale (`GET /v2/timeline/today`, every 5 minutes on a lit Home): 24 hour cells coloured by average SINR with the RAT where it changes, then the newest eight events and 「还有 N 条」; 「设备时间还没校准，时间线暂停」 without a set clock. With an older core everything draws as before. Requires: core 1.50.0 for the new parts.

## core 1.50.0 — 2026-10-26

- the touch Home's data. `GET /api/scenario` (authenticated) adds `matched` (`{id, ssid, since}`: the Wi-Fi network the last scan matched and since when the same one keeps matching; null when detection was not by Wi-Fi), `enter_hits` and `exit_misses` (beside `candidate`, `hits`, `misses`, for 判断中 ●●○); the public status still carries no SSID. `story.fix` names where the footer action goes (`sim_enable`, `cell`, `placement`, `diag:data|internet|dns|limit|crowd|link`, `op`; absent when normal), set exactly where the touch showed an action. `GET /v2/latency/direct`: the direct exit's latency (deep diagnosis' own probe of `generate_204`, 3 s), measured only when asked, one probe per 60 s shared by every caller, with `roaming`. `GET /v2/timeline/today`: since local midnight, scenario switches, link down/up, boots with the reason code, incidents opened/closed, charging start/stop and automatic repairs, plus one point per hour (`sinr_avg`, `rat`); `clock_trusted:false` without a trusted clock, `available:false` with the long-term layer off. The long-term layer newly writes `charge` (a flip held 5 min), `scenario` and `repair` events, and the hour line `sinr_avg` and `rat`.

## core 1.49.1 — 2026-10-26

- keeps the sentinel's `regress-disk` incidents ("Storage low"); alerts: its SMS and labels.

## sentinel 1.2.0 — 2026-10-26

- restarts the core (`/etc/init.d/luyaz-core restart`) when it has been down 10 min (`regress-core-down` opens), then after 10, 20, 40 min and hourly while it stays down; never while a ship replaces it. procd gives up after 5 crashes and nothing else brought it back (10-26: down 50 min after an ENOSPC crash loop). The incident's close says how many restarts it took.
- watches /data and /tmp every round: below a twentieth of the space (at least 32 MB) or of the inodes it opens `regress-disk` (SMS) with the room left and the five biggest entries two levels down; it closes at twice that. In the sentinel, not the core: a full /data is what stops the core.

## scripts 1.3.3 — 2026-10-26

- scripts: `luyaz-core.init` takes `LUYAZ_NETREC` from core.env (the recorder's switch, core 1.49.0).

## sentinel 1.1.3 — 2026-10-26

- the screen log and the worker log are also kept on flash, `/data/luyaz/screen/log` (`<boot id 8> <screen|worker> <line>`, each line synced, 64 KB then one `.old`), so the lines before an unexpected reboot can still be read after it.

## scripts 1.3.2 — 2026-10-26

- when `luyaz-ship.sh` cannot hand the screen back (the live UI does not come up, or the sentinel is down), it no longer leaves the panel dark until the firmware reboots (1185, u60g 2026-10-25): with no UI on screen it has the sentinel put up the vendor UI (release, then vendor), or starts a sentinel that is down so it launches a UI; a UI already on screen is left alone and the ship still fails with the original reason. The next release sends `ui` first when that vendor request is still in force.

## core 1.49.0 — 2026-10-26

- netrec, the network recorder (2a, first batch; docs/designs/net-performance.md「2a 记录仪细节设计」). Off unless `LUYAZ_NETREC=1` in core.env. It rides the collect round with what that round already read (vendor `get_wwandst` counters, `rmnet_data0`, LAN + Wi-Fi client lists, nwinfo): no timer, thread or ubus of its own, and an idle round does no extra reads or writes. A session starts after 3 rounds ≥ 1 Mbps with clients (a failed client read counts as clients) and stops after 60 s < 0.5 Mbps, when the clients are gone, or at 2 h. Device-local traffic does not count: `local = Δrmnet_data0 − Δchill0`, `chill0` is read only in a session or when the vendor rate alone reaches 1 Mbps. Each round in a session → a 160-byte row in `/tmp/luyaz-netrec.ring` (2 MiB, wraps, resumes after a restart); every 10 s a summary line (rate p50/max, direct/proxy/local bytes, SNR range, cell/band/CA events, CPU) plus start/end lines → `/data/luyaz/core/netrec/YYYYMMDD.jsonl`, written at 4 KiB or session end with one fsync; ≤ 1 MiB a day (past it only start/end, the session marked `trimmed`), 8 MiB in all (oldest day first). No addresses stored; not in the event log or the shareable bundle. API: `GET /v2/netrec/sessions`, `GET /v2/netrec/summary?since=&cursor=&limit=` (JSONL, `x-netrec-next`), `GET /v2/netrec/ring?session=&offset=&limit=`. Doctor: a 记录仪 row (on/off, KB written today) when it is on or has files.

## sentinel 1.1.2 — 2026-10-26

- the same SMS fixes (time only on a settled clock, Chinese regress texts without English details); agent-silent is not raised while the core is down (regress-core-down says it; the Wi-Fi rescue still runs).

## core 1.48.3 — 2026-10-26

- alert SMS fixes from the 10-26 real-device tests. The time is printed only once the clock has stepped past the wall the device booted with (`last_wall`); before that the SMS has no time (a reboot SMS said 01:58 at 09:58). A Chinese regress SMS no longer carries the English details (codes, builds, /healthz): only "a ship just before it, may be related"; the English SMS keeps them. agent-silent has its own words.

## core 1.48.2 — 2026-10-26

- an incident's evidence gives `recovery_s` only when a signal said it was over (`end: recovered`); a crash or reboot whose window just passed (`quiet`) no longer shows the 6-hour wait as a recovery time. Evidence already on the device is rewritten at start.

## scripts 1.3.1 — 2026-10-25

- `luyaz-ship.sh` waits up to 20 s again for the live UI after the sentinel takes the screen back. The rename in c622e515 dropped `UID_UP`, so the wait was 0 s: a UI that was one second late failed the touch ship and its rollback (u60g, 2026-10-25, followed by an unexpected reboot).

## core 1.48.1 — 2026-10-25

- speed test verdict: lag under load names the stage (「下载时」/「上传时」) and also counts a stage whose probes were too slow to reach 20 samples when at least 5 are already 100 ms over idle (first device run: upload probes took ~1.8 s each and the row read "ok"). SINR rounding never shows "-0".

## lweb 1.34.1 — 2026-10-25

- Speed test page English follows the glossary (§17): the layer section is "Layers", too few samples reads "Too few samples; rough figure".

## touch 1.15.0 — 2026-10-25

- Speed test page for speed test v2 (net-performance DR1–DR13): the big number is the multi-connection stable rate with a conclusion line under it, a layer section of five rows below the card (the proxy and weak-radio rows open the exit and placement pages), step-numbered stage text while running, a grey number for too few samples, a rough-test line when coarse, a roaming hint with tap-again, an "also via CHILL" switch (off by default, back off after each run, grey when CHILL is not running or while roaming), the data cost before and the data used after. Against an older core the page is unchanged.

## lweb 1.34.0 — 2026-10-25

- /tools/speedtest reads the v2 result (net-performance T10b): the state says the step (「3/5 · 多连接下载」) and the measuring method while running, and the conclusion when done (「完成 · ▲ 慢在单连接」); only these are announced, not the percent. The fourth readout is latency while downloading (jitter moved to the details); a 「分层」 list (single connection, proxy, lag under load, radio, cell and Wi-Fi) follows the readouts, the proxy row links to CHILL when slow; the details add the whole-run average, jitter, connections and 内核调参：开 / 关 (read only, as at the test). A short sample greys the download number (「▲ 样本不足，数字只供参考」); a coarse run says 「● 粗测 · 漫游中只测 5 秒」. New switch 「也测经 CHILL」 (once per start, off while roaming or with CHILL not running); the start confirm states the new cost (about 30 s / 750 MB, 40 s / 1.15 GB with CHILL, 5 s / 30 MB while roaming). With a core before 1.48.0 the page looks as before. The full layout needs core 1.48.0.

## core 1.48.0 — 2026-10-25

- speed test v2 (net-performance 1a, method 2): idle latency 2 s, one long single-connection download 8 s, a 6-connection download 10 s with a latency probe every 200 ms on its own kept-alive connection, and a 6-connection upload 10 s of fixed-size POSTs (only acknowledged ones count). Each stage drops its first 2 s; `download_mbps`/`upload_mbps` are now the multi-connection stable rates, beside `*_whole_mbps`, `single_mbps`, `idle_ms`/`loaded_*_ms`, `cpu_peak_pct`. Request timeouts follow the stage (no 3 s reconnects); every byte is reserved before it is read: 200/400/150 MB per stage, 750 MB in all, cut upload → single → multi when short. A stable part under 3 s (1 s coarse) is `sample_short`. Auto picks among the 3 lowest-latency nodes by a 1 s, 2-connection trial and drops nodes still at 0 bytes after 2 s; the diagnosis' capped run (`mode:"coarse"`) reuses that node on the same cell for 30 min. `verdict` (single connection / proxy / lag under load / radio, Chinese and English) when the run is full and long enough.
- `POST /api/speedtest/start` takes `path:"chill"`: the same node is measured again through CHILL's 7894 listener right after the direct download (+400 MB); `chill_region` is only the main exit's region (「直连」 on DIRECT). CHILL not running or stopping midway is reported (`chill_not_running`/`chill_stopped`), never 0 Mbps and never retried direct. A roaming device (the signal block's `roaming`, as ship's gate reads it) runs the capped test (`roaming_capped:true`). `net_tune` and `radio` record the state at the start. Old fields keep their names and types; `phase` keeps its values (the new sub-stage is `stage`, `step`/`steps`).
- `GET/PUT /api/net-tune` `{"on": bool}`: writes or deletes `/data/luyaz/net-tune.want` and runs `net-tune.sh apply`/`restore` (child process, 8 s cap over the script's own 5 s lock wait), replying with its output; GET answers `net-tune.sh show`.

## scripts 1.3.0 — 2026-10-25

- `net-tune.sh apply [iface]|restore|show` (net-performance 1b): CPU-path network tuning, on while `/data/luyaz/net-tune.want` exists — `tcp_slow_start_after_idle=0`, `tcp_rmem`/`tcp_wmem` max 16 MB, `rmem_max`/`wmem_max` 8 MB, `tcp_notsent_lowat=131072`, `netdev_max_backlog=4096`, RPS mask `e` on br-lan/chill0/tailscale0. Each item's original value is recorded the first time it is seen (`/data/luyaz/net-tune.baseline`, checked against the stock values; a different value is refused); `restore` puts back every recorded item; one `flock -n` lock, 5 s. `luyaz-core.init` runs `apply` before the core (subprocess, 5 s cap); `doctor.sh` (no arguments) prints `show`.

## core 1.47.1 — 2026-10-25

- APN page follows the data card on a dual-SIM unit: with data on slot 2, `get_auto_apn_list` is read with `slotId` (without it the firmware answers slot 1's list), and in automatic mode a dialled profile that is in neither of this card's lists (`get_apn_at_cid` keeps the old card's) gives way to the card's enabled candidate. The ICCID fallback for the per-card pick reads `sim2_iccid` on slot 2.

## sentinel 1.1.1 — 2026-10-25

- built with luyaz-alerts that keeps `rg-…-ask` inbox-only like `rg-…-close`. Requires: core ≥ 1.47.0 for the asks themselves.

## lweb 1.33.0 — 2026-10-25

- /alerts incident rows say 「可能相关：演练」 for a drill in the hour before (same boot); the details have 可能相关的演练; the Agent API passes `drill`, `archived`, `recovery_s`, `boot_code`.

## core 1.47.0 — 2026-10-25

- regress incident evidence finished (design 「變差才通知」 X5): `long/incident-<id>.json` is written again when an incident ends (end, recovery time, its alerts), names the boot's reason code, a drill and the exits (CHILL / Tailscale seconds on and fine per hour) beside memory and standby power; an incident begun before the clock was trusted gets its 6 hours once it is. `/v2/incidents/<id>` reads one the 8-day list let go back from its evidence for 30 days (`archived`, `recovery_s`, `boot_code`). Evidence written by an older core only when it opened is written once more at start.
- drills: while the decision loop's test switch `/tmp/luyaz-test-rx-quiet` is on, a drill is recorded (`incidents.json` `drills`, the last 20); an incident within the hour after it in the same boot, or early in the next boot, carries `drill` (like `ship`).
- a `regress-mem` / `regress-power` incident open 3 days asks once in the inbox whether its level is the new normal (`rg-<id>-ask`: builds and level, `regress accept <kind>`); never an SMS, never accepted by itself.
- `doctor --ledger-selftest` checks the core's long-term directory, not the retired `/data/ledger`.

## core 1.46.2 — 2026-10-25

- the deep diagnosis reads only the `diagnose` and `speed` events of its 7 days of signal history, line by line; it used to read the week's minute records as well and drop them, about 20 MB of heap for a second (u60g 8 → 28 MB).
- QoS keeps only the `[DATA]` lines while reading key.log's 2 MB tails, instead of both tails as text every 30 s.

## scripts 1.2.1 — 2026-10-25

- `luyaz-ship.sh` keeps `ship.log` and `test.log` under 256 KB each: at stage (under the lock, nothing running) one over it moves to `<log>.old`, the one before is dropped (`U60S_LOG_MAX`).

## core 1.46.1 — 2026-10-25

- doctor's 短信告警 row warns when regress SMS is off (`/data/luyaz/core/regress-sms-off`; inbox only, `tools/luyaz regress sms on`); a warning, the exit code stays 0.

## core 1.46.0 — 2026-10-25

- the heap allocator is mimalloc (still under the heap counters). On musl's own allocator the core's RssAnon went 33 → 82 MB in 8 h while the live heap stayed at 8 MB: freed memory stayed resident. Third-party list: mimalloc (MIT).

## lweb 1.32.0 — 2026-10-25

- /alerts: 「事故 · 7 天」 between the status and the event list — the core's incidents (open ones first, then those ended in 7 days, at most 50), each opening its details (what else was seen, start/end, a ship that may be related, the memory snapshot, its alerts). An alert of an incident drawn there leaves 「记录」 and marks its incident unread; nothing is hidden when incidents cannot be read or the core is older. The status block leads with open incidents.
- `/agent-api/incidents`, `/agent-api/incidents/<id>`; `/agent-api/act/regress-accept` (only with `instruction: owner`).
- Requires: core 1.45.0 (older cores: 「core 版本太旧，不支持事故」).

## touch 1.14.2 — 2026-10-25

- Home: the status card's speed wave also shows in dual standby (it was hidden there for lack of room); it stays at the body's foot and may overlap the speed line slightly.

## touch 1.14.1 — 2026-10-25

- 摆放模式: a cell is its PCI (and 4G / 5G), not band · PCI: with carrier aggregation the modem files the PCI under whichever carrier's band, so one cell read as n78·603, n5·603 and n1·603 and counted as returns.
- 摆放模式: 「卡在两个基站之间」 counts at the current spot only (taking a place starts it again; walking between places is not switching back and forth) and headlines only while the score is under 60 (良好): at a good score the switching costs nothing worth moving for. The line names the two cells: 「在小区 603、615 之间来回切了 5 次，往一边挪。」
- 摆放模式: the cell in use is on the chart (「近 3 分钟 · 小区 603」), the cell-change note names the new one, and a place on another cell shows its PCI instead of 「另一小区」.
- 摆放模式: places tied on score go to the later one, the one last called best (it had said 「就放这里」 at place 3, then 「放回第 2 处」 at place 4 with 2 and 3 equal).

## touch 1.14.0 — 2026-10-25

- The top bar's ▲ also lights for an incident the core says is open (fresh data only); its tap box is 44×44 beside the rate's, never over it. 健康与告警 starts with 事故: open ones (≤5), those ended in 24 h (≤3), what else was seen; stale, never read and an older core are said, not hidden.
- 网络诊断's 再查一次 moved from the title bar into the page (the ▲ would cover it).
- `luyaz-ui --hitcheck` (rs/hitcheck.sh): every page, nothing tappable under the ▲.
- Requires: core 1.45.0 for incidents (older cores show 「core 版本太旧，不支持事故」).

## core 1.45.0 — 2026-10-24

- Tell me when it gets worse (regress): incidents from what the core already reads, in `long/incidents.json` — memory (against a 7-day baseline and absolute: heap 32 MiB / RssAnon 96 MiB), cellular down 5 min (inbox only), CHILL / Tailscale failing 5 min, standby power (two qualifying hours over 600 mW or over the baseline), unexpected reboots (no planned mark, not a manual or weekly code), and crash rows merged from the alert queue. Each opening is one alert (an SMS with the details), each recovery one inbox-only alert; point incidents end "quiet" after their window.
- `/v2/incidents`, `/v2/incidents/<id>` (alerts, evidence, memory snapshot), `/api/alerts` events carry `incident`, a `regress` block in `/v2/state` (open ≤ 5, ended in 24 h ≤ 3).
- `<core> regress accept regress-mem|regress-power`, `regress limit mem|power …`, `regress sms on|off`; `regress.accept` on `/control` (an agent only with `instruction: owner`).
- The scorecard reads `long/` alone when there is no `cutover` (newer devices no longer say "no ledger records"); doctor no longer prints the old ledger's summary.
- Requires: sentinel 1.1.0 (roll back together: both carry the SMS rules).

## sentinel 1.1.0 — 2026-10-24

- `regress-core-down`: `/healthz` failing 10 min (not during a ship) is queued and texted by the sentinel; `regress-recorder`: `long/open.json` unchanged 10 min while the core answers. Both close with an inbox-only alert.
- SMS rules shared with the core: a crash row texts its 1st/2nd/4th/8th, refused regress alerts are retried, `regress-sms-off` holds regress kinds back, `wifi-takeover` is no longer texted.
- Requires: core 1.45.0.

## scripts 1.2.0 — 2026-10-24

- `luyaz-ship.sh` writes `act_boot` / `act_uptime` (when the new version went live) into the transaction and the manifest's ship line; the core names ships by it.

## touch 1.13.5 — 2026-10-25

- 摆放模式: 「卡在两个基站之间」 counts only returns to a cell left in the last 2 minutes (3GPP's ping-pong), not every change: walking through new cells no longer trips it, and readings mid-handover (PCI 65535, no band) are ignored. One walk on u60 logged 30 changes, many of them band and PCI updating a snapshot apart. Returns are marked `back` in the log.
- 摆放模式: the score card is five columns, each a number, its name and what it means: 总分 (the big number, with its tier), SINR (dB, its points), 频宽 (MHz, what it takes off), 信号强度 (RSRP, 正常 / 弱), 基站负载 (RSRQ, 不忙 / 忙). The total = SINR's points − the width's.
- Home: the speed wave leaves idle out (at or under its 10 KB/s floor) as a gap; a flat green line along the bottom read like a broken screen.

## touch 1.13.4 — 2026-10-24

- 摆放模式: the score is 3GPP's SINR-to-throughput curve (TR 36.942 Annex A.2: 0.6·log2(1 + SINR), from −10 dB, capped at 4.4 b/s/Hz ≈ 22 dB) × the primary carrier's width ratio (throughput is linear in bandwidth, TS 38.306 §4.1.2). RSRP and RSRQ are no longer multiplied in: SINR already has a weak signal's noise and the interference in it, and no published model turns them into a throughput factor; they name the reason instead (RSRP ≤ −105 weak, RSRQ ≤ −15 busy). The live SINR is smoothed (time constant ≈ 3 s), so the score glides instead of jumping when the modem steps a reading. The equation card: SINR score − width = the big number, then strength and load as words (正常 / 弱, 不忙 / 忙) with their readings.
- Home: each carrier under the status card carries its width ("n5 15M"), and the bars are drawn against 100 MHz (or the total, when wider), so n5 15 MHz is a short bar and n78 100 MHz a full one; the width stays visible when 查原因 › takes the right side.

## touch 1.13.3 — 2026-10-24

- 摆放模式: full marks at SINR 20 dB instead of 25 (indoor spots topped out in the 40s and barely moved): 13 dB ≈ 60, about 6–7 points per dB; tiers 80 / 60 / 40, places within 8 points are the same, 「放哪都不行」 under 30. A second line says why: the biggest deduction with its reading (「差在干扰：SINR 9.6 dB，转个方向或靠窗」); while walking, 「比 5 秒前 +8」. Record cells name what holds a place down (「低 48 · 干扰」).

## touch 1.13.2 — 2026-10-24

- 摆放模式: the width is the primary carrier's own (SA the NR cell, 4G the LTE cell, NSA anchor + NR leg); secondary carriers no longer count, since the base station adds them only for a download. NSA reads quality from the LTE anchor only, so the score no longer jumps when the NR leg's SINR comes and goes. The equation card shows points taken off (「55 · 0 · −6 · 0」) that add up to the big number, which is now this second's score.

## touch 1.13.1 — 2026-10-24

- 摆放模式: a cell change counts only when the new band · PCI holds for two readings and has a PCI (a one-off reading no longer reports 「卡在两个基站之间」); each counted change is logged.

## touch 1.13.0 — 2026-10-24

- 摆放模式 (Placement) redone: a 0–100 score = the share of this link's fastest speed (SINR's ceiling × strength, load and relative-bandwidth discounts, shown as an equation), the score's last 3 minutes on the status card with recorded places pinned on it, and up to three places compared: go back to spot N, they're all the same, no spot works (try another room or SIM), or not a placement issue (busy cell; opens the speed test). Switching back and forth between cells is called out first. Places are 「第 N 处」 with their time: the device has no compass or motion sensor.

## touch 1.12.6 — 2026-10-24

- System: the 5-minute speed chart reads like the status bar too (numbers, unit setting; axis marks 80Mb / 800Kb in bits).

## touch 1.12.5 — 2026-10-24

- Home: the status card's speed reads like the status bar: same scale and unit setting (112 Kbps, not 0.1 Mbps), and upload has its own unit.

## touch 1.12.4 — 2026-10-24

- Home: the signal word and 干扰 · 负载 are two small lines beside the verdict (no service: how long). The 5-minute speed chart moved from Home's second screen to System (近 5 分钟), above CPU and memory; Home keeps the status card's wave.

## touch 1.12.3 — 2026-10-24

- Home: 信号 · 干扰 · 负载 sit beside the verdict (the space right of 顺畅 was empty); the load drops first when it is short of room, then the noise. The speed wave takes the freed line and is taller.

## touch 1.12.2 — 2026-10-24

- Home: the signal word leads the noise · load line (信号强 · 干扰中 · 负载正常) and the SINR ring sits centred; under the ring only while a hint takes that line. Home's scenario card and cells lose the dark theme's 1 px top highlight (it read as a stray white line).
- status bar: the upload no longer drops out first when the ▲ is up: a tighter form (no space, no unit letter) comes before 「↓ only」, and the ▲ takes only its own width. The short form keeps one decimal under 10 M, so it reads as Home's speed (2.3M, not 2M).
- the speed chart's upload line is solid (dashed, it vanished under the download fill) and the axis starts at ~1.6 KB/s (the upload sat on the floor).

## touch 1.12.1 — 2026-10-24

- Home's battery cell said 「充电中」 on battery: it now goes by the charger, as System does.

## touch 1.12.0 — 2026-10-24

- Home answers three questions on one screen (DESIGN.md §4): a status card tinted by the verdict (SIM line, or two in dual standby; speed with a wave, or the hint in up to 3 lines; SINR ring; carriers with their bandwidth, or what to do: 查原因 / 详情 / 换这张上网 / 去启用), a scenario card (scenario, mode, why; CHILL with one line per traffic class and its latency; Tailscale with the path to the home exit) and a bottom row (Wi-Fi · today · battery to the minute, or a notice over the first two cells). Fixed slots: nothing moves when content changes. The speed chart, landing and Tailscale details are below the fold. The home exit state and the battery estimate are now read while Home is lit.

## core 1.44.2 — 2026-10-24

- the journal merges identical repeated writes that change no undoable item: the first is written, repeats are counted and summed into one line (`repeat`, `since`) when something else is written or once an hour. The scenario engine's every-15-s `enableAutoSleep` refresh had filled the 512 KiB journal in about a day and a half, pushing real changes and `took_ms` samples out. That call also no longer clears the whole state cache.

## scripts 1.1.0 — 2026-10-24

- `config-backup.sh` verify / plan / restore refuse the archive when `CB_EXPECT_SHA256` is set and the archive's sha256 differs.

## core 1.44.1 — 2026-10-24

- `/api/netinfo/neighbors/scan`: reads the whole `manual_scan` section; with the option unset (SA) `uci get` of the option answers nothing, which came back as a 502 instead of `not_reported`.

## core 1.44.0 — 2026-10-24

- SMS forwarding: a persistent delivery queue (`/data/luyaz/core/sms-forward-queue.json`, saved with fsync on every change): one job per SMS × rule with its own state, tries and next try (30 s doubling to 15 min). A rule whose target is down no longer holds back the other rules or later SMS (the cause of "only the first one arrives": one transient failure used to stop everything behind it for up to 6 h). Pending jobs resume after a restart, a rule that got an SMS never gets it again, and an SMS is known by sender + date + text, so one renumbered by a SIM re-read is not sent twice. Given up after 24 h online or when the queue is full (alert `sms-forward-stuck`); mark-read / delete only after every rule succeeded and only if the id still holds that SMS. `GET /api/sms/forward/config` adds `queue` (pending / sent / failed / next_at).
- `/api/netinfo/neighbors/scan` (GET or POST) reads the LTE neighbours the modem already reports (uci `zte_nwinfo.manual_scan.lteg_nbr_content`) instead of answering 410: `{ok, status: "ok" | "not_reported", cells: [{pci, earfcn, band, rsrp, rsrq}]}`, the serving and CA cells left out, values out of range `null`. No scan, no write; empty in SA.
- Wi-Fi master switch (`wifi.set_module`) reads back `wifi_onoff_by_user` and fails when it does not show the wanted value within 15 s (the stock call can answer success without moving it; on B31 switching on takes ~6 s).

## core 1.43.1 — 2026-10-24

- AI gate: switching 🤖 AI to another region drops the old verdict (a stop would otherwise have trusted it); a mode switch from the CHILL panel (which does not write the mode file) is written to it once seen, so chill.sh and the core agree.

## core 1.43.0 — 2026-10-24

- heap counters for the slow RSS growth between restarts: a counting wrapper over the system allocator; each new 4 MB high mark writes `[mem] live … kB; thread …; last <path> …s ago` to the core log, and `hour_proc` gains `anon_core` (RssAnon), `heap_live` and `heap_peak` (kB). No new thread or timer.

## core 1.42.1 — 2026-10-24

- the AI gate tells "AI goes through mihomo" from dnsmasq's running config (`server=127.0.0.1`) instead of chill.state, and does not close after its lookups when CHILL took DNS over meanwhile (on u60g a start was closed again for up to a minute).

## touch 1.11.1 — 2026-10-24

- Home's exit row is two lines tall while the AI gate's line shows (it was hidden under 流量).

## touch 1.11.0 — 2026-10-24

- Home's exit row says when AI is paused (exit not in the AI group's region) or checked.

## lweb 1.31.0 — 2026-10-24

- Home's CHILL card says when AI is paused (exit not in the AI group's region) or checked.

## core 1.42.0 — 2026-10-24

- AI gate engine: watches whether AI goes through 🤖 AI (CHILL running in rule mode); otherwise (CHILL down, mode `direct` or `global`) keeps the AI domains blocked until three country lookups (Cloudflare trace, ip-api, ipinfo; at least two answering, all the region) place the exit in 🤖 AI's region, tied to this boot and the cellular route (a redial or another SIM checks again). Lookups only with somebody connected, backing off. `services.chill.ai_gate` shows it.

## core 1.41.0 — 2026-10-24

- USB epoch producer: a kernel uevent socket (NETLINK_KOBJECT_UEVENT); the USB epoch is minted after a `/sys/class/udc/*/state` snapshot taken once the socket is bound, and renewed on every UDC/USB/Type-C/charger uevent. A SEQNUM gap, a lost message or a read error revokes it until a new snapshot; the vendor Type-C/power-bank events still revoke and renew it. Still not authoritative.

## core 1.40.0 — 2026-10-24

- ubus epoch producer: the listener also follows ubusd `ubus.object.add`/`ubus.object.remove`; the ubus epoch is minted once the probe confirms the subscription and renewed on every add/remove of an object a ubus-bound capability uses. Still not authoritative.

## lweb 1.30.1 — 2026-10-24

- the top bar and the mobile network page no longer show "connected" when the modem claims connected without an IPv4 address (B31 keeps claiming it after a drop); they show it as unconfirmed, in neutral.

## core 1.39.0 — 2026-10-24

- turning direct supply on or off also sets `zwrt_deviceui.Device.direct_power_mode_switch` ("1"/"0", only when it differs), so the stock UI shows the same state; a failed sync is a warning.
- SMS forwarding no longer stops after the first message: when the hub SMS summary has not changed it reads the inbox directly; a message dated more than 2 days ahead no longer blocks newer ones.
- new capability item `wwaniface_trustworthy` (Unknown on B31: `get_wwaniface` keeps saying connected after a drop); the long-term link log counts "connected" without an IPv4 address as down.

## core 1.38.1 — 2026-10-24

- a Finding (no-internet check) could never open while a device was connected: the LAN traffic counters in the interfaces block counted as a connection change and restarted the 60 s hold on every refresh. Counters no longer count; any other change, changing back, or a failed read still does.

## lweb 1.30.0 — 2026-10-23

- the eSIM page says when pending receipts will be sent again automatically, or that automatic re-sending has stopped and they need sending by hand. Requires: core 1.38.0.

## core 1.38.0 — 2026-10-23

- eSIM receipts (operator notifications) are sent one at a time, so a dead server no longer holds back the others; whatever is left is re-sent on its own 2 min after a trigger (core start, profile switch, download/delete, the page's button), then after 10 min, 30 min, 2 h and 6 h, then it stops until the next trigger. Nothing pending means no timer and no card reads. `GET /api/esim/notifications` adds `resend {next_s, gave_up}`.
- alerts: a queue line left half-written by a killed writer no longer swallows the next event, and an empty `seq` file no longer restarts numbering at 1 (same fix as sentinel 1.0.12).

## core 1.37.1 — 2026-10-23

- decision loop test switch: while `/tmp/luyaz-test-rx-quiet` exists and is under 10 minutes old, moving receive counters do not count as "still receiving", so a real-device test can stage an outage (deleting the data address alone leaves the counters moving). RAM disk, self-expiring; nothing else changes.

## sentinel 1.0.12 — 2026-10-23

- alerts: a queue line left half-written by a killed writer no longer swallows the next event, and an empty `seq` file no longer restarts numbering at 1 (the SMS and read cursors skipped the new events).

## scripts 1.0.10 — 2026-10-23

- `alert-lib.sh`: same fix as sentinel 1.0.12 (torn last line, lost `seq`).

## lweb 1.29.1 — 2026-10-23

- small buttons keep a 44 px tap area (36 px to look at); reduced motion stops only what moves (switch thumb, progress bars) and keeps colour fades; the ⌘K search field shows focus.

## touch 1.10.10 — 2026-10-23

- Screen off: redraws while dark no longer go to the panel; the black frame from 1.10.9 stays until the screen lights up.

## touch 1.10.9 — 2026-10-23

- Screen off: the panel gets one black frame after the backlight goes off (before, only the backlight went dark and the last screen stayed faintly readable in bright light); lighting up redraws the whole screen before the backlight comes on, also when the vendor key daemon lit it.

## lweb 1.29.0 — 2026-10-23

- `/agent-api/sim` (MCP `get_sim_identity`, luyaz-mcp 0.8.0): whether the SIM card changed (`epoch`, `phase`), its state, PIN status, network name and, on a dual-SIM unit, each slot; never the ICCID, IMSI, phone number or ICCID tail.

## core 1.37.0 — 2026-10-23

- the deep diagnosis also runs bound multi-target HTTPS (verified TLS over the cellular IPv4 path, beside the path probe, 16 s cap). Internet warns when plain HTTP answers but no HTTPS site opens (a sign-in page or interception) or certificates do not verify; Device clock first uses the verified `Date` headers of two sites.

## lweb 1.28.1 — 2026-10-23

- /tools/agent says band and cell locks are not done while roaming or abroad.

## core 1.36.1 — 2026-10-23

- band and cell lock changes by the AI agent are also sensitive abroad (the registered network's MCC `rmcc` is not 460, a local SIM included) or when it cannot be read.

## lweb 1.28.0 — 2026-10-23

- `/agent-api/act/link`: band and cell lock changes from the AI agent, passed to the core with the owner's-instruction marker; change rows label them 「Agent 执行 · 来源：你的指令（未验证）」; /tools/agent lists the band & cell lock scope and how it rolls back.

## core 1.36.0 — 2026-10-23

- the AI agent may run band locks, band reset and cell locks (the actions whose rollback is proven on the device) only on the owner's instruction (`instruction: "owner"`, otherwise 403 `needs_instruction`); refused while roaming or when roaming cannot be read (sensitive, web page), refused when Tailscale is not online beforehand, one per 30 minutes for the whole class (layer `link`), always a trial that is kept only when the device itself sees mobile data (DNS) and Tailscale online; the agent-change event says 「来源：你的指令（未验证）」 (u60-mcp.md D-g).

## lweb 1.27.1 — 2026-10-23

- `/agent-api/no-service-history` reaches the core (the path was missing from the core allow-list, so it answered "core down").

## core 1.35.0, lweb 1.27.0, mcp 0.6.0 — 2026-10-23

- core: read-only stock-firmware anomaly checks on the existing minute tick (R18-P2-01, docs/designs/stock-anomaly-recovery.md). `wifi-post-stuck`: ZTE's `zte_post_wifi.sh` alive over 30 s with enabled main*/guest* ≠ running wps `hostapd_cli`, two ticks in a row (never killed). No-service ledger `/data/luyaz/core/no-service.jsonl` (200 rows): each outage with what the stock firmware was seen doing (lpm_cycle / sim_reset / redial / unknown); `no-service-long` when an outage passes 5 min with nothing seen. Both alerts go to the inbox only, no SMS. `/v2/device/capabilities` gains `stock_anomalies`; new `/v2/device/no-service-history`.
- lweb: `/agent-api/capabilities` passes `stock_anomalies` field by field; new `/agent-api/no-service-history`. Requires core 1.35.0.
- mcp: new read-only tool `get_no_service_history`. Requires lweb 1.27.0, core 1.35.0.

## lweb 1.26.1 — 2026-10-23

- SMS forwarding rule form names the missing field instead of "fill in the destination fields"; a Telegram Chat ID must be a number or @channel and a forward number digits with an optional +; the ntfy server field opens the URL keyboard.

## touch 1.10.8 — 2026-10-23

- Dark screen: the periodic refresh (and the background reads it starts) runs every 5 s instead of every second; lit again, it goes back to 1 s and refreshes at once. The core's pushes still paint at once (R18-P1-04).
- Periodic reads and core reconnects run on bounded background workers; a finished change wakes the UI; HTTP reads have a total deadline.
- CHILL: empty and unavailable states, long labels and touch feedback polished.
- Theme: every text colour is checked for 4.5:1 contrast on its surfaces in both themes (test); glass rims drawn by one helper (no visible change).

## core 1.34.1 — 2026-10-23

R18-P1-04: fewer idle wakeups in the core (about 2.6 timer wakeups/s less); no behaviour change.
- scheduler, health: sleep until the next tick / due run instead of a 2 s / 1 s look.
- charge: the policies' switch is applied once at start (it cannot change while the core runs).
- scenario watchdog: looks every 30 s instead of 2 s (a wedge is 15 min).
- SMS forwarding: woken when the `sms`, `signal` or `interfaces` block changes; otherwise every 10 s (bearer, SIM switch hold) instead of 2 s.

## lweb 1.26.0 — 2026-10-23

- lweb: /router/esim shows a switch that is waiting out a busy eUICC (catBusy retries, core P0-3): tries so far, the next try's time and roughly when it gives up (device local time), with a **Stop retrying** button (tier 1: it only ends the waiting, the card keeps its old profile; `POST /api/esim/cancel`). The press answers at once ("Stopping the retries…"); the switch's reply then ends with "retries stopped". Too late (the card already took the profile) or nothing to stop is said as such. Requires: core 1.24.0 (`attempts`, `/api/esim/cancel`).

## core 1.34.0, lweb 1.25.0, mcp 0.5.0 — 2026-10-22

R18-P1-07: two more read-only MCP tools, from what the device already has (no new probe).
- core: `GET /v2/recovery/actions`, the action table in its own words: per action the confirm rule, completion evidence, rollback capability and when it rolls back (loop execution, agent write, person write), who may approve it (person, the agent's layer and 30-minute limit, the loop's allow-list), plus every other `/control` write as `direct` (no transaction, no rollback), `limitations` (the web confirm tiers are per page, not here), the allow-list itself (empty) and the loop's missing entry conditions. Built from `ops::spec`, `api::execute::ALLOW` and `ops::agent`; static.
- lweb: agent API `/agent-api/capabilities[?capability=<prefix>]` (the passive firmware capability report cut to a field whitelist, under 16 KB with `truncated`; an undecodable report is `unverified`) and `/agent-api/recovery-actions` (an older core: `not_described`).
- mcp: tools `get_firmware_capabilities` and `explain_recovery_action`; a good answer (state ok) is reused for 30 s per device (`gateway_cache_age_s`); core down / unverified / not described always ask again. Requires: lweb 1.25.0, core 1.34.0.

## core 1.33.7 — 2026-10-22

- doctor reads ship-manifest record names as written; the pre-rename names (`devui-fonts`, `devui-logos`, `u60d-plugins`, `u60-recover.sh`) are no longer mapped (neither device has them).

## core 1.33.6, sentinel 1.0.11, touch 1.10.7, scripts 1.0.9 — 2026-10-22

The old "devui" names are no longer read (devui cleanup B5); both devices were migrated with the previous round.
- touch: reads only `ui.conf`; no copy from `devui.conf`.
- sentinel: the control FIFO takes `ui` only; the language comes from ui.conf only.
- core: alerts are read under their recorded name only (no `devui-*` mapping); the SMS language from ui.conf only.
- scripts: ship and config-backup no longer carry devui.conf.

## core 1.33.5, lweb 1.24.1, sentinel 1.0.10, touch 1.10.6, scripts 1.0.8 — 2026-10-22

Device names without "devui" (devui cleanup B2); the old names are still read until the next round.
- touch: settings are `/data/luyaz/ui/ui.conf`; the first start copies `devui.conf` over and leaves it for a rollback. The theme alert is `ui-theme-paused`.
- sentinel: the control FIFO takes `ui` (`devui` still works); alerts are `ui-crash` and `ui-gave-up`; the language comes from ui.conf, else devui.conf.
- core: the SMS language from ui.conf, else devui.conf; doctor says `echo ui > /tmp/luyaz-screen.ctl`.
- core, lweb, sentinel: an alert recorded as `devui-*` reads as its `ui-*` name (labels, SMS text, never-SMS list).
- scripts: ship backs up both ui.conf and devui.conf with a touch trial; config-backup takes ui.conf.
- touch, kit (devui cleanup B3): the crates are `touch-ui/rs/ui` (package `luyaz-ui`) and `touch-ui/rs/ui-model`; the install kit's component and payload directory are `ui` (`./install.sh ssh admin ui esim`); kit variables `TOUCH_REPO`, `TOUCH_BIN`, `UI_FONTS_DIR`; the touch log says `ui:`; debug variable `LUYAZ_UI_FORCE_HSR`; build volume `u60-ui-rs-target`.

## core 1.33.4 — 2026-10-22

- SIM info reads outside the snapshot (write checks, SMS slot wait, web SIM page) go through one entry; a good read is reused by the next snapshot round instead of asking the modem again.
- LAN client names: an mDNS name only counts from services that name the whole device (AirPlay, SMB, SSH, printers, …), not from any app's own service; an Android phone's DHCP name comes before its mDNS name (needs the new lanid-parse plugin).

## touch 1.10.5 — 2026-10-22

- touch: no font directory fallback to the retired /data/plugins/u60pro-devui.
- recover: luyaz-recover.sh refuses to delete luyaz-ui, or to restore an rc.local that starts u60-uid/u60-guard, whatever stray old files exist (it used to look for the retired programs first).

## sentinel 1.0.9, scripts 1.0.7 — 2026-10-22

- sentinel: on 10-22 ship's `hold` went into `/tmp/luyaz-screen.ctl` for three hours and never reached the sentinel (its heartbeat kept going; a restart cured it; cause not found). Every pass it now checks that the path is still the FIFO it reads and makes a new one if not (or if its reader hits end of file), and logs read errors other than "nothing there".
- scripts: when the sentinel does not put the screen down within 10 s, `luyaz-ship.sh` logs what is left to look at (heartbeat and its age, the FIFO's inode against the sentinel's fds, each thread's state/wchan/syscall) and leaves the sentinel running so that evidence survives.

## core 1.33.3, touch 1.10.4 — 2026-10-22

- core: the 网络 page's APN reads (`/api/netinfo?apn=1`) are reused for 60 s and dropped at once by an APN switch: the touch 蜂窝 tab read them every 5 s, each read logs about 8 lines to key.log, and within hours the connection's bearer lines (QCI/AMBR) rolled out of the log, taking the carrier card's ceiling with them.
- core: with no bearer at all in the logs, `qos.bearer` is the current core's (SA = `nr_pdu`) instead of empty, so the screen and the web no longer call an SA 5QI a QCI.
- touch: the carrier card says 「上限 未知」 (ceiling unknown) when it has the QCI/5QI but no AMBR, instead of half a line.

## core 1.33.2 — 2026-10-22

- LAN client names: an iOS `<MAC>@fe80::…` mDNS instance is an id, not a name; the phone shows as `iPhone` again.

## core 1.33.1 — 2026-10-22

- the diagnosis probe budget tries its lock a few times (10 ms apart) before giving up: a fork elsewhere in the process briefly holds a copy of the lock. Tests: two flaky ones fixed (budget lock, ETXTBSY on a freshly written test script).

## core 1.33.0, lweb 1.24.0, mcp 0.4.0 — 2026-10-22

- core: "data is up" no longer trusts the firmware's `connect_status` alone (B31 can say connected with no bearer): the register guard, the data-up wait and SMS forwarding also want a default route out of `rmnet_data0` (`/proc/net/route`, IPv6 too).
- core: `network.health` in `/api/public/status`: the bearer, the open finding, the repairs the underlay gate is holding, what to do next (wait / check the APN) and one sentence for web and touch. Data off on purpose says nothing; held repairs clear once their reason is gone.
- core: CHILL end to end: with CHILL on and clients present, at most every 10 min (own budget, not the diagnosis's) one request through mihomo; two misses while its API answers show "proxy not getting through" in `network.health`. Detection only, no restart. `LUYAZ_CHILL_PROBE=0` turns it off.
- lweb: the home notice reads `network.health`'s sentence (APN link after a failed automatic recovery, CHILL link when only the proxy fails); older cores keep the finding's symptom. Agent API `/agent-api/network-health`.
- mcp: read-only tool `get_network_health`.
- kit: `onboard/README` says B27–B31 (B28 on: open SSH first); `sandbox.sh`'s example uses `HOST=root@<gateway>`. CI: `.github/workflows/test.yml` (cargo test + aarch64 build).

## core 1.32.6 — 2026-10-22

- a LAN client name with a UUID in it (Android Quick Share `nearby-presence-nsd-<uuid>`) is no longer shown as the device name; the DHCP name (e.g. `OnePlus-Ace-3-Pro`) wins again.

## core 1.32.5 — 2026-10-22

- eSIM switch: identity a little slower than 45 s no longer reboots the device. Past 45 s the switch waits up to 75 s more and reboots only if both the identity and the data call are still missing (u60g 10-22: identity came back a few seconds late with data fine, and the device had rebooted for it).

## touch 1.10.0 — 2026-10-22

- the eSIM switch status line uses the core's shared short word (`say_short`) while running and when it ends, the same words as the admin web; with no switch of its own the eSIM page shows the `sim` block's word during any SIM change; reads up to 2 KB of the job. Older cores: as before. Requires: core 1.32.0 for the new words.

## lweb 1.23.0 — 2026-10-22

- an eSIM switch's result starts with the core's shared word (`say`); a known failure cause shows that word and what to do instead of the raw lpac message (logged); the eSIM page's status shows the job's word while a switch runs (e.g. Retrying safely) and the `sim` block's word during any SIM change. Older cores: as before.

## touch 1.10.3 — 2026-10-22

- dual SIM: the standby card says where it roams to (e.g. Roaming on China Mobile), in the core's words, on Home and Cellular. Requires: core 1.32.4.

## lweb 1.23.1 — 2026-10-22

- dual SIM: the Home card rows show where each card is (e.g. 4G · Roaming on China Mobile) and use the core's logo pick (CMLink); the Dual SIM page adds it after the carrier. Requires: core 1.32.4.

## core 1.32.4 — 2026-10-22

- dual SIM: each slot carries `place`/`place_en`, where the card is in the data card's words (Local / Roaming on China Mobile / Roaming); the standby slot's network name comes from its QMI serving-system read.

## touch 1.10.2 — 2026-10-22

- dual SIM: the standby card's line on Home and both card rows on Cellular say Local or Roaming, like the data card's line. Requires: core 1.32.3.

## core 1.32.3 — 2026-10-22

- dual SIM: each slot carries `serving_mcc` and `true_roaming` (the same country rule as `signal.true_roaming`); the standby slot's network comes from a QMI NAS Get Serving System read next to its signal read.

## touch 1.10.1 — 2026-10-22

- dual SIM: each slot row uses the core's per-slot `logo`, the same logos as single SIM (e.g. CMLink, CMHK); older cores: mainland three only, as before. Requires: core 1.32.2.

## core 1.32.2 — 2026-10-22

- dual SIM: each slot carries a `logo`, picked the same way as the single-card logo (SPN, then PLMN), so Hong Kong, Macau, Taiwan and other cards get their logo too, not only the mainland three.

## core 1.32.1 — 2026-10-22

- dual SIM: when the firmware leaves slot 1's operator empty (seen on B31 with a 454-12 card on standby), slot 1 shows its SPN name instead of nothing.

## core 1.32.0 — 2026-10-22

- one table of words for a SIM/eSIM switch (`sim_say`): the `sim` block (by SIM identity phase) and `/api/esim/job` (switch jobs, by status/reason) carry `say`/`say_en` (full), `say_short`/`say_short_en` (fits the touch screen) and `say_id`: Switching / Retrying safely / Back online / May need an APN check / Auto-recovery failed; settings left as they were. Old fields unchanged.

## lweb 1.22.0 — 2026-10-22

- the eSIM page no longer reads the card every 10 s (profiles) and 30 s (notifications); it reads on opening (the stream closes while the tab is hidden), on Refresh/Retry or a finished write, when the SIM identity epoch/phase changes, and every 10 s only while a job runs or the list is settling, plus 40 s after.

## core 1.31.0 — 2026-10-22

- SMS forwarding waits out a SIM switch (identity phase not online): sends resume once the phase has been online 30 s, or after 10 min if it stays stuck; nothing is dropped.

## core 1.30.0 — 2026-10-22

- the APN watch now looks when the SIM identity epoch/phase moves, with a 60 s fallback poll (was 10 s); no reconnect proposal while a SIM switch is leaving/changed.

## core 1.29.0 — 2026-10-22

- new alert kinds `sim-changed`, `sim-stalled`, `esim-failed` and `esim-rebooted` (the reboot an eSIM switch asked for, told on the next boot), each once per SIM identity epoch and boot.
- on a SIM change with CHILL off or idle-paused, the log says it is not reloaded.

## core 1.28.0 — 2026-10-22

- the eSIM identity-timeout reboot can be switched off: with `/data/luyaz/core/esim-auto-reboot-off` present a stuck switch ends `identity_stuck` (restart by hand) instead of rebooting; on by default.

## core 1.27.7 — 2026-10-22

- eSIM switch, corrected: 1.27.6 compared against the wrong field (`get_sim_info`'s `sim_*` fields are always slot 1, the eSIM card's). Now the card-only switch (`reason: "inactive_slot"`) happens when slot 1 is switched off or data is on slot 2.

## core 1.27.6 — 2026-10-22

- eSIM switch on a dual-SIM device: when the modem is on another SIM than the eSIM card, the switch only changes the card's profile and ends `reason: "inactive_slot"` — no modem restart, no identity wait and no automatic reboot (the identity would never change, so it used to reboot for nothing).

## core 1.25.0 — 2026-10-22

- Writes never go ahead without the cross-process write lock: when another writer holds it for 15 s, or the lock file cannot be opened, the write is refused (HTTP 503, `busy` or `lock_error`) and nothing is sent to the device. Waiting for the lock no longer holds up data collection.
- Wi-Fi writes: only a caller that provably holds the Wi-Fi lock (its process, or a parent of it) skips waiting for it; anything else waits, and is refused if the lock stays busy or cannot be opened.
- At start, pending changes wait for the write lock as long as it takes instead of going ahead without it.
- Queued legacy requests refused for the lock go back to the queue instead of counting as done.

## scripts 1.0.6 — 2026-10-22

- `luyaz-fallback.sh`: a write lock that cannot be opened exits 5 and writes nothing (it used to write without the lock).

## core 1.24.0 — 2026-10-22

- eSIM switch: "data is back" now means an address on the cellular interface and the internet route through it (IPv4 or IPv6), not the firmware's own data-call flag.
- eSIM switch: a card that answers "busy" is tried again for up to 4 minutes (the card's list re-read before each try); `POST /api/esim/cancel` stops the waiting. Jobs report `attempts` and `deadline_s`.
- eSIM switch: the reboot after the modem never picks up the new profile happens at most once per 24 hours, marked as planned first; after that the job ends `identity_stuck` and asks for a manual restart.
- The `sim` block has `epoch` and `phase` (online / leaving / changed / reloaded / stalled): where a change of SIM identity stands.

## lweb 1.21.0 — 2026-10-22

- eSIM: waits as long as the switch says it may take; tells apart "card busy after the retries", "retries stopped" and "card switched, restart the device to finish".

Requires: core 1.24.0 for the longer wait (older cores: 240 s as before).

## touch 1.9.0 — 2026-10-22

- eSIM: shows 「卡忙，自动重试中」 while the card is retried, waits as long as the switch says it may take, and says when a restart is needed to finish.

## core 1.23.0 — 2026-10-22

- Home exit: a probe home that fails while the cellular link itself is down no longer counts toward the 15 minutes that turn 「Everything else via home」 off.
- CHILL (`chill.sh`, record-only file): while running, checks its routing rules once a minute and restarts the proxy core when they were deleted (more than 3 times in 10 minutes: direct, with backoff); the WAN moving to another interface switches to direct, a redial does not.

## lweb 1.20.0 — 2026-10-22

- Connected devices: a device that took over an alias is tagged 「New address, alias kept」 and its details show the old MAC.

## core 1.22.0 — 2026-10-22

- Connected devices: a device that comes back on a new random MAC (and has no alias of its own) takes over the alias of the one offline device it matches (same mDNS name, or same specific DHCP host name and option 55 list; never a host name alone, never two candidates), and a device never seen before raises one alert 「A new device joined the hotspot」 after 90 s (no SMS). The first run after the update takes every current device as known, silently.

## core 1.21.4 — 2026-10-21

- Dual SIM: the QoS query reads the data card's IMSI (slot 2 when data is on slot 2).

## lweb 1.19.1 — 2026-10-21

- Device info: with data on SIM 2 an empty phone number reads 「SIM 2 reports no number」 instead of 「Not on the SIM」.

## touch 1.8.2 — 2026-10-21

- SIM page: with data on SIM 2 an empty number reads 「SIM 2 reports no number」; PLMN 460-13 counts as China Mobile.

## core 1.27.5 — 2026-10-22

- the APN block is read every 10 minutes instead of every minute, and at once after a write or when the data SIM changes (ICCID): each read made the vendor log about 30 lines to key.log.

## core 1.27.4 — 2026-10-22

- the QCI/5QI and AMBR no longer go blank after a SIM or core change: the vendor's key.log fills with other chatter within hours, so the core now keeps its own copy of the newest 400 `[DATA]` lines (`/data/luyaz/core/qos-lines.log`, written only when new ones appear). Values from that copy are still marked stale when the address or core moved.

## core 1.27.3 — 2026-10-22

- a learned device name, once readable, sticks: a later UUID or NetBIOS name from the same device no longer replaces it (a Mac flipped from its AirPlay name to `MAC-…`).
- after a SIM change with CHILL off or paused while idle, the log says the reload was skipped.

## touch 1.9.1 — 2026-10-22

- connected devices show vendor and type on their own line, so the totals are no longer cut off.

## core 1.27.2 — 2026-10-22

- LAN client names: hex ids of 8+ digits (Android adb/cast) no longer hide the DHCP hostname; a Mac's mDNS model names it when nothing else does; computer services beat AirPlay/cast receiver types (a Mac was shown as a speaker); OUI vendors lose legal tails (`Xiaomi Communications Co Ltd` → `Xiaomi`).

## core 1.27.1 — 2026-10-22

- Fix (1.25.0): the scenario engine's own Wi-Fi switches were refused. It holds the Wi-Fi lock inside the core and calls the core's `/control` over loopback; the core now recognises itself as that caller instead of waiting for its own lock for 5 minutes.

## core 1.27.0 — 2026-10-22

- after a SIM change (eSIM switch or the firmware's own slot switch) is back online, CHILL is reloaded once (only when it runs, and not on top of a CHILL job already running), and home-exit starts its missed-probe count over and probes home at once, so misses on the old card can no longer turn off "rest via home".

## core 1.26.1 — 2026-10-22

- a manual redial (`/control` `cellular.redial`, web and touch screen) waits for a running diagnosis or Finding probe to finish (at most 4 s) instead of cutting it off, and answers 409 busy while a network setting is being applied.

## core 1.26.0 — 2026-10-22

- underlay gate: home-exit no longer counts a missed home probe, and manual-first no longer leaves the hand-picked node, while the layer below the proxy is down (no address on the data interface: for as long as it lasts; a lower sure finding: at most 15 min). Repairs of known breakage (process died, rule lost) are never held.

## lweb 1.19.0 — 2026-10-21

- Connected devices shows each device's best name (your alias first), maker, type and a "Private address" tag, plus a details view listing every source's value; set or remove an alias there (inline confirm, read back). Requires: core 1.21.0.

## touch 1.8.1 — 2026-10-21

- Fix: 1.8.0 found no touchscreen and no power button on the device (the rewritten input code treated EVIOCGBIT's byte count as a failure).

## touch 1.8.0 — 2026-10-21

- the clients list shows a device's alias first, plus its vendor, type and a "Private address" hint; client entries carrying the new fields are no longer dropped. Requires: core 1.21.0.

## core 1.21.3 — 2026-10-21

- Screen logo: PLMN 460-13 is China Mobile (missing since 1.21.2 put slot 2's IMSI in the `sim` block, the logo went blank).

## core 1.21.2 — 2026-10-21

- Dual SIM: with data on slot 2 the `sim` block (imsi, iccid, state, PIN) now describes slot 2; the firmware's `sim_*` fields are always slot 1, so the screen showed the slot 1 operator logo. Slot 2 reports no number or SPN; those stay blank.

## core 1.21.1 — 2026-10-21

- lanid no longer shows ids as names (iOS announces some mDNS services under a UUID); `_apple-mobdev2`/`_remotepairing` mark an Apple phone or tablet.

## core 1.21.0 — 2026-10-21

- LAN client identification (`docs/designs/lan-client-id.md`): a `lanid` thread listens passively on br-lan for DHCP requests, mDNS, SSDP and NetBIOS (kernel BPF, no multicast join, nothing sent); a new wasm component `lanid-parse` parses them, with no built-in fallback: without the component only DHCP names show. `clients` gains `alias`, `vendor`, `kind`, `private`; `GET /api/lanid` lists every source per device; `POST /api/lanid/alias` sets an alias. Learned names are kept in `/data/luyaz/lanid/clients.json` (written at most hourly, only on change). doctor shows a 「设备识别」 row.

## core 1.20.0 — 2026-10-21

- the lanid capture flag takes `mb=N` (size of each of the two ring files, 1–32, default 2), so a long capture can hold more than a few hours of mDNS; `status.json` shows `file_mb`.

## touch 1.7.0 — 2026-10-21

- Placement (Cellular › troubleshooting) gets a 30 s SINR curve; the best so far breaks SINR ties on RSRP and reads `17.7 · -82 dBm · 2 min ago`. Home shows a landing card for 24 hours after the core records a new country (`GET /v2/usage/landing`): 「Arrived in Japan · 2 h ago」, 「From China · 110MB since landing」. Requires: core 1.18.2.

## core 1.19.0 — 2026-10-21

- opt-in step-0 capture for LAN client identification: with `/data/luyaz/core/lanid-capture` present at start, a `lanid` thread records DHCP requests, mDNS, SSDP and NetBIOS frames from br-lan (filtered in the kernel, not parsed) into a 4 MB pcap ring in `/tmp/luyaz/lanid/` for 48 h (`docs/designs/lan-client-id.md`). Off by default.

## lweb 1.13.0 — 2026-10-21

- home shows a banner while a device keeps polling the admin ports over Tailscale (who, which port, how long, about 0.3–0.6 W more with the screen off) with 「It's mine」 (allowed 24 h) and 「Got it」; Settings lists the allow list with 「Make permanent」 and 「Delete」. Requires: core 1.15.0.

## core 1.15.0 — 2026-10-21

- `power.tailnet_poller` (docs/designs/tailnet-poller.md): with the screen off and not charging, each long-term check (60 s) reads conntrack and watches inbound :80 / :9090 from tailnet peers and from peers behind a subnet router; 10 minutes in a row at ≥ 20 packets a minute from one peer opens one event and one `tailnet-poller` alert. `GET /api/poller` (also `/api/diagnose` `tailnet_poller`); `/control` `poller.allow` (24 h by default, `forever`), `poller.unallow`, `poller.ack`; allow list in `/data/luyaz/core/poller-allow.json`.
- the scenario engine picks up a hand-edited `/data/scenario/scenarios.json` on its next tick (changed mtime or length): a valid file replaces the loaded configuration and logs once; a missing, unreadable or invalid file keeps the loaded one and logs once. The web's own writes are not taken for a hand edit.

## Unreleased

- kit: rewrote the inherited parts of install.sh, device/install.sh and build-kit.sh; options, output and installed files are unchanged.

## core 1.18.3 — 2026-10-21

- rewrote the parts of state, SMS, control, server, QoS, auth, model and command handling that came from the original data service; behavior, routes and JSON are unchanged.

## core 1.18.2 — 2026-10-21

- the landing record now actually reads the serving country: it took `net.serving_mcc`, which the old `net` block never carries (only the `/v2` signal block does), so no record was ever made; now `net.mcc` when it names a country.

## lweb 1.18.0 — 2026-10-21

- home page landing card (docs/designs/travel-assist.md §5): for 24 hours after arriving in a new country, the country and where from, the network (operator, roaming or local SIM, RAT), local time from the network's time zone (a single-zone country's own zone marked 「estimate」 without NITZ), the home exit and the data used since landing; 「Dismiss」 hides it. Requires: core 1.18.2.

## core 1.18.1 — 2026-10-21

- a landing is a new country, not a new MCC: 310 and 311 (both the US), 440 and 441 (Japan) and the like never start a landing record.

## core 1.18.0 — 2026-10-21

- travel landing record (docs/designs/travel-assist.md §5): the serving country (`net.serving_mcc`) seen 3 rounds in a row starts a new record in `/data/luyaz/core/usage/landing.json` with the country before, the time and the bytes used since; `GET /v2/usage/landing` → `{mcc, from, at, rx, tx}` (`from` null: the first record, not a landing). `uci_device_info` gains the network time zone `nitz_timezone`, `nitz_time_dst`, `nitz_sync_flag`.

## lweb 1.17.0 — 2026-10-21

- /trends: new chart 「Signal vs speed」: mobile download with the serving-cell SINR over it on its own −10…30 dB scale (right labels). SINR steady while speed falls points at a busy cell; both falling, at the signal.
- home carrier rows also show each carrier's RSRQ.

## lweb 1.16.0 — 2026-10-21

- new page /usage (Data Usage, in Charts): data used per day for the last 30 days as one bar a day stacked by SIM card, per-card totals and a day list; the home page's 「Today」 row opens it. Requires: core 1.17.0.

## core 1.17.0 — 2026-10-21

- data usage per device date and per card (docs/designs/travel-assist.md §4): every 60 s the session counters are booked to the current data card (the firmware's counter does not split by card); `GET /v2/usage/days?n=1..400`; files in `/data/luyaz/core/usage/` (`today.json`, `days.jsonl`, 400 days).

## touch 1.6.1 — 2026-10-21

- dual SIM switch hint says ~10 s offline (measured ≈11 s on 10-21), not 10–25 s.

## lweb 1.15.1 — 2026-10-21

- dual SIM dialog says data drops for about 10 seconds (measured ≈11 s on 10-21), not 10–25.

## lweb 1.15.0 — 2026-10-21

- /signal, dual mode: 「换卡记录」 lists the data-card switches of the past 14 days with the likely reason (no service, 2G/3G, weak signal while the other card was good). Requires: core with `/v2/dual/switches`.

## core 1.16.0 — 2026-10-21

- dual SIM: passive log of the data card and both slots' signal every 30 s in `/data/luyaz/core/dsds/YYYY-MM-DD.jsonl` (dual mode only, 14 days, ~1 MB a day), with a `switch` event when the firmware moves the data card; `GET /v2/dual/switches?days=14`.

## lweb 1.14.2 — 2026-10-21

- 「Got it」 on the home Tailscale-polling banner also marks the matching `tailnet-poller` alert read in the alert bar (only when no other unread alert sits below it). Requires: core 1.15.1.

## core 1.15.1 — 2026-10-21

- `power.tailnet_poller` events and their acks are kept in `/data/luyaz/core/poller-state.json` (written only when an event opens, ends, comes back, is acked or allowed): a core restart no longer tells an acked, still running event again. A missing or broken file is a fresh start.

## lweb 1.14.1 — 2026-10-21

- dual standby: the data card's row says 5G SA / 5G NSA / 4G from the serving network, not the sampler's RAT.

## lweb 1.14.0 — 2026-10-21

- dual standby: the 双卡 group moves to the top of Home and reads like the touch screen: data card first, logo and name instead of SIM N, 上网中 / · 自动切换 / 切换中 / 待机, standby dimmed and 待机 · 信号弱 when weak; per-slot dBm/dB and the unverified smart-rule sentence are gone. The RSRP/SINR readouts are tagged with the data card's operator. China Mobile 460-13 now has its logo.

## touch 1.6.0 — 2026-10-21

- dual standby: Home drops the 卡N labels and the dBm/dB lines; the data card is always the top row (上网中, · 自动切换 when smart is on, 切换中 while switching), the standby row is dimmed with 5G SA/4G and turns to 待机 · 信号弱 when weak; the verdict row is the single-card one again, about the data card. 蜂窝 gains a 双卡 card with 信号强度 / 信号质量 per slot.

## touch 1.5.4 — 2026-10-21

- dual standby: the slot lines read in words (上网 · 信号强 / 待机 · 信号中); the verdict is one size smaller with both slots' RSRP · SINR beside it, and 干扰 · 负载 under it.

## touch 1.5.3 — 2026-10-21

- dual standby: the data slot's line never drops 「漫游」 (roaming); 「本地」 may still go when space is short.

## touch 1.5.2 — 2026-10-21

- dual standby: each slot line carries its own operator logo (or the localized name, e.g. 中国移动 instead of CMCC), like the single-card top line.

## touch 1.5.1 — 2026-10-21

- dual standby: the two slot lines now sit in the status block's top (the green wash), replacing the single top line, instead of a block under it.

## lweb 1.12.0 — 2026-10-21

- home: in dual-SIM mode a 「Dual SIM」 group shows both slots (operator, RAT, data/standby, RSRP · SINR, reading age; greyed after 60 s) and the smart-switch rule; the top RSRP/SINR readouts name the data slot. Single-slot devices and single mode are unchanged.

## touch 1.5.0 — 2026-10-21

- dual standby (global edition): the status bar shows two rows of signal dots (data slot on top in its usual colours, standby slot below in neutral grey), and Home shows one line per slot under the status block: card, operator, RAT, role and RSRP · SINR (or the card's state). Single-slot devices are unchanged. Reads the core 1.14 `sim.dual` slot fields.

## core 1.14.0 — 2026-10-21

- dual SIM: each slot reports `state` and `role`, `sim.dual.smart_rule` carries the smart-switch thresholds, and slots carry an optional `signal` (data slot from nwinfo, standby slot read every 30 s over a read-only QMI NAS client; only started when a standby slot exists). New `luyaz-core qmi-signal`.

## touch 1.4.0 — 2026-10-20

- Network diagnosis: a two-tap 「Restore the last working setup」 button when the cellular settings differ from the last verified connection for this card and country; progress and the result show under it.

## core 1.13.2 — 2026-10-20

- crash logs: when several are written within one clock tick, pruning now always keeps the newest and exactly 5 per program (a reused `.1` name could leave 6).

## touch 1.3.1 — 2026-10-20

- Dual SIM: the armed row's roaming warning is shorter (it was cut off on the 320 px screen).

## touch 1.3.0 — 2026-10-20

- Dual SIM on the SIM & eSIM page (global edition, shown only when core reports two slots): what each slot holds and five choices (slot 1 only, slot 2 only, dual with main slot 1 or 2, dual with smart switching); two taps send core's `sim.dual` transaction, whose words and countdown replace the line on top, with a roaming warning when the card may roam here. Requires: core 1.13.1.

## lweb 1.11.0 — 2026-10-20

- new Dual SIM page (`/router/dualsim`, linked from SIM / PIN on a dual-SIM device): both slots, single/dual, main card, smart switching; tier-3 dialog with a roaming note when the card may roam (or that can't be told); runs u60d's `sim.dual` transaction.

## core 1.13.1 — 2026-10-20

- `sim.dual` progress and values read as words ("Dual SIM · main slot 2") in the op block, the change log and the touch screen, instead of raw JSON.

## core 1.13.0 — 2026-10-20

- dual SIM (global edition): `/v2` `sim.dual` view of both slots, and a `sim.dual` change (single/dual, main slot, smart switching) run as a transaction with readback, data check and rollback; hidden where `support_dual_sim` is not 1.

## core 1.12.0 — 2026-10-20

- core: restore the last verified connection, first part (no button yet). After a deep check you start, one bound HTTPS + DNS check (~20 KB) may record the cellular settings that worked (cell locks, bands, mode, APN) per card and country. `GET /api/verified` shows what differs now; `/control verified.restore` (screen or web only, never the agent) sets them back one ordinary transaction at a time and stops at the first that doesn't confirm.

## lweb 1.10.0 — 2026-10-20

- lweb: the deep check page gets 「Restore the last settings that worked」 (needs core 1.12.0): what differs from the last verified set for this card and country, whether each item rolls back by itself, a separate tick when the APN changes, and the step-by-step progress.
- lweb: new read-only page System → AI Agent Permissions (/tools/agent): the agent's tokens (names and read/change, never the token), the addresses allowed to read and to change, what it may change (APN, CHILL) with the once-per-30-minutes limit, the last change and that neither rolls back by itself, and when the permission files last changed. Nothing can be changed there.

## lweb 1.9.2 — 2026-10-20

- lweb: change log rows made through the AI agent say where the permission came from: the agent's own act permission, or you approving its proposal on the web page or the screen (plus whether it rolls back by itself).

## core 1.11.4, touch 1.2.1 — 2026-10-20

- core: short touch-screen words for the read-only scenarios (`say`): `slow_signal` in `/api/diagnose`, and `hot_drain` / `long_idle` as `/api/health` `notices` (never checks, never alerts).
- touch: the diagnose page shows the strong-but-slow line under the redial row; the health page lists the core's notices after the checks (● mark, tap for the full text). Older cores just show nothing.

## core 1.11.3, lweb 1.9.1 — 2026-10-20

- core: `perf.slow_strong_signal` has a passive way in: strong signal (the deep check's own signal rule on the live reading) with downlink ≥ 1 Mbit/s for 60 s and no deep check to read → suggests running one. Never judges slow, never sends anything.
- lweb: the diagnosis page shows that suggestion.

## core 1.11.2 — 2026-10-20

- the hour ledger counts charging seconds only while the fuel gauge's current is positive (the battery block's `charging` flag is set on this device while the battery drains), the same rule as the hour power figure.

## lweb 1.9.0 — 2026-10-20

- every `/agent-api` answer carries `device_id` (random 12 hex digits in `/data/luyaz/agent.id`, 0600, made on the first answer) so `luyaz-mcp enroll` can pin the device (multiple U60s, u60-mcp.md R2).

## core 1.11.1, lweb 1.8.1 — 2026-10-20

- core: `slow_signal` reads the serving cell with the deep check's own RAT rule (NR/5G/SA_* and ENDC no longer read as `cell_changed`).
- lweb: the `long_idle` explanation says to restart the core.

## core 1.11.0, lweb 1.8.0 — 2026-10-20

- core: three read-only decision-loop scenarios (§4.11) with evidence on `/api/diagnose`: `power.hot_drain` (this boot's last closed hour against matched hours from the hour ledger), `usage.long_idle` (two quiet covered hours at home, screen off, no clients) and `perf.slow_strong_signal` (over the person's own deep check). Never an action, never a probe.
- lweb: the diagnosis page explains all three.

## core 1.10.0 — 2026-10-20

- alert SMS can carry a device name after the signature (`/data/alerts/sms-name`, or `"name"` in PUT /api/alerts/sms): 【Luya-Z】U60Pro全球版：… ; longer texts go out as one long SMS

## core 1.9.0, lweb 1.7.0 — 2026-10-20

- core: `radio.band_flap` evidence from rtnetlink address drops on rmnet (band/cell/SINR from the signal block, SSR from crashwatch), on `/api/diagnose` as `data.band_flap`. Read-only.
- lweb: the diagnosis page shows the band_flap explanation; the Wi-Fi confirms carry a `remote.wifi_change` risk line per origin (revert checks come before the client count).

## core 1.8.0, lweb 1.6.0, scripts 1.0.5 — 2026-10-20

- core: R18-P0 batch: `expect_device_id`, agent authority, DNS liveness bound to the cellular interface (never the default route), transaction probe tri-state (a local socket failure is unknown), an off-lock probe result kept only if a fresh read within 15 s shows the same SIM, interface and connection; the core LAN listener (:9461, no callers) binds to 127.0.0.1.
- lweb: matching changes for the R18-P0 batch.
- scripts: doctor shows a row only when the web device id file can't be read.

## core 1.7.2 — 2026-10-20

- an NR session kept after the radio falls back to ENDC is no longer shown as old.
- decision loop: when a person-approved redial is confirmed and the bound HTTPS recheck passes (recorded as recovered), the finding it was proposed for closes as `resolved` right away instead of waiting for two passive checks. No 24 h suppression; other outcomes still wait for the passive checks.

## core 1.7.1 — 2026-10-20

- decision loop: at startup the core follows every redial attempt a restart left open to its end (recorded as unknown, no recheck), so an attempt can no longer stay `attempt_running` for good.

## core 1.7.0, lweb 1.5.0, touch 1.2.0 — 2026-10-20

- core: `/control` `loop.approve {proposal_id, params_digest}`: a person on the screen or the web approves the redial proposal shown; a different or spent proposal is refused (409 `proposal_changed` / `already_used`), the agent can never approve. A fresh mode read before the write; after the transaction a bound HTTPS recheck and the result is recorded.
- lweb: an approval card under the open finding on the diagnosis page (Redial, press twice).
- touch: a redial button on the diagnosis page (two taps).
- Requires: core 1.7.0 for lweb 1.5.0 and touch 1.2.0.

## core 1.6.11 — 2026-10-20

- eSIM: the wait for data after a profile switch is 90 s (a roaming profile took 55–60 s on B31).
- LTE cell lock is marked `captured_and_proven` after the device test; network-mode transactions get a 180 s deadline; PCI values are range-checked.

## core 1.6.10 — 2026-10-20

- `data.reconnect` (redial) exists for the decision loop only; automatic execution goes through an allow-list that ships empty.

## core 1.6.9 — 2026-10-20

- an identical rmnet `RTM_NEWLINK` (the driver repeats it several times a second) no longer changes the connection epoch; real link, flag, address and route changes still do.

## core 1.6.1–1.6.7 — 2026-10-19/20

- connection, SIM and radio epochs from the netlink and ubus subscriptions; O2 recheck: bound multi-target HTTPS over the cellular interface, operator DNS within a 20 s budget, clock trust needs two agreeing organisations; `o2-check` subcommand.

## lweb 1.4.1 — 2026-10-19

- the remote Wi-Fi receipt sends its `op_id` inside `params`, where the core reads it (the first real remote test rolled back with `no_receipt`).

## core 1.6.0, lweb 1.4.0 — 2026-10-19

- core: remote Wi-Fi receipt: a Wi-Fi change made from off the LAN waits 60 s for the page's `op.receipt` after the read-back, and puts the old settings back without one (whatever the global auto-revert switch says).
- lweb: from Tailscale, a subnet route or an unknown path, Wi-Fi writes ask for the receipt and the page sends it by itself; the confirm says so.

## core 1.6.8 — 2026-10-20

- 5G cell lock (`cell.lock_nr`) is marked `captured_and_proven` after the real-device test (a lock to a missing cell rolls back at the deadline through the stock reset), so closed-loop 5G cell locks auto-revert too. LTE cell lock stays `unknown` (not tested).

## core 1.6.5 — 2026-10-20

- band lock (`band.set_lte`, `band.set_nr`, `band.reset`) is marked `captured_and_proven` after the real-device test (good switches confirm, a lock to an absent band rolls back at the deadline), so closed-loop band writes now auto-revert too. Network mode and cell lock stay `unknown`.

## core 1.5.8 — 2026-10-19

- network mode: the three "auto" values (`WL_AND_5G`, `TCHGWL_5G`, `NETWORK_auto`) count as one in a transaction. Writing `TCHGWL_5G` reads back `WL_AND_5G`, which used to end a good switch or a rollback as `manual_change` / `not_applied`.

## lweb 1.3.1 — 2026-10-19

- the remote warning in a confirm now says whether this step reverts by itself: network mode, band lock and cell lock follow the device's auto-revert setting; every other write says it does not revert.

## core 1.5.7 — 2026-10-19

- a write from the touch screen waits at most 4 s at the transaction gate, so the screen (which gives up on `/control` after 5 s) sees the busy answer.

## lweb 1.3.0 — 2026-10-19

- Remote warning by path (R18-P0-04): a browser behind another Tailscale node's subnet route no longer reads as local; the top bar says "Remote via Tailscale", "Remote via a subnet route" or "Unknown source", and a confirm that can cut the uplink says how to take over locally if nothing reverts it.
- Wrong-device guard: each page carries this device's random ID (`/data/luyaz/web-device-id`); a write from a page opened on another U60 is refused with "Opened on another device".

## touch 1.1.4 — 2026-10-19

- eSIM: "Card settling, list updates soon" while the core serves its last list; no switch until a fresh list.

## lweb 1.2.4 — 2026-10-19

- eSIM: while the card settles the list shows as "from N s ago, updating…" and stays locked; a settling list never counts as a write's readback.

## sentinel 1.0.8 — 2026-10-19

- the recover-live cap check is shared with the core (`luyaz_wifi::check_slot`), now tested.

## core 1.5.6 — 2026-10-19

- doctor adds a `timeout` row naming the commands that ran out of time; the recover-live cap check is shared with the sentinel (`luyaz_wifi::check_slot`).

## scripts 1.0.4 — 2026-10-19

- `luyaz-ship.sh recover-live` takes `recover.lock` (`flock -n`): a second one refuses with 3; detached programs no longer inherit the lock fds. (R9)
- `web-auth.sh` reads only `LUYAZ_WEB_PASSWORD` (the `ZTE_AGENT_PASSWORD` fallback is gone; config-backup still rewrites it when restoring an old archive). `luyaz-recover.sh` never puts back the old-path core program or an rc.local starting `zwrt-datad`, whether or not `.migrated` is there (installed on the device 10-19 with `install-recover`).

## touch 1.1.3 — 2026-10-19

- eSIM: "switched, data not back yet" after a switch without data; waits up to 240 s for a switch. (R5)
- `start.sh` is retired; a touch ship carries only `luyaz-ui`. Ship scripts before the next touch ship (the executor still expects `start.sh` until then).

## sentinel 1.0.7 — 2026-10-19

- command timeouts kill the whole process group; a recover-live it started is killed after 15 min. (R8, R9)

## core 1.5.5 — 2026-10-19

- eSIM: one call on the card at a time (polling reads answer from the last list instead of queueing); lpac runs in its own process group with a 1 MB output cap, its stderr tail goes into the error; while the card settles after a switch the list is the last good one (`stale`); a switch waits card → identity (45 s) → data (60 s), no data back is a warning, not a reboot. doctor: every external command has a 10 s deadline. A recover-live it started is killed after 15 min. (resilience R2–R5, R8–R10)

## lweb 1.2.3 — 2026-10-19

- the USB page's fast-charging row keeps its hint ("plug a phone in first", "18 W fast charging…") while the capability is only unverified; the "unverified" note goes beside it. Since 1427ef5d9 the note replaced the hint.
- reads only `LUYAZ_WEB_PASSWORD` from `/data/luyaz/web.env` (the old-key fallback is gone; the device file was rewritten in F7).

## core 1.5.4 — 2026-10-19

- external commands can no longer hang the core: eSIM probes, `simreset`, ubus and modem restart run with a deadline and are killed as a process group; `iw` station reads have a 2 s deadline and run one at a time (a busy read returns the last result); `chill.sh` calls time out (jobs 5 min, home-exit reload 60 s) and free the CHILL slot. See docs/designs/resilience-audit-2026-10-19.md.

## scripts 1.0.3 — 2026-10-19

- repo names follow the device (rename F7): `luyaz-ship.sh`, `luyaz-recover.sh`, `core-trial.sh`, `web-auth.sh` (was `agent-auth.sh`; the scripts component carries `web-auth.sh`). The password in `/data/luyaz/web.env` is `LUYAZ_WEB_PASSWORD`; `web-auth.sh`, the kit and config-backup still read `ZTE_AGENT_PASSWORD` when the new key is missing, and restoring an old archive writes the new key. The kit's payload directory is `scripts/` (was `guard/`).

## touch 1.1.2 — 2026-10-19

- internal names only: the data module talking to the core is `core_link` (was `datad`), the render scene `core-down` (was `datad-down`).

## lweb 1.2.2 — 2026-10-19

- reads the password as `LUYAZ_WEB_PASSWORD` from `/data/luyaz/web.env`, falling back to `ZTE_AGENT_PASSWORD` until the device file is rewritten.

## sentinel 1.0.6 — 2026-10-19

- the handover list names `core` instead of `datad` (the core reads neither: nothing changes in what it does).

## core 1.5.3 — 2026-10-19

- the last old names are gone (rename F7): the snapshot's version block is `core` (was `datad`), `/control` replies say `"busy":"core"` / `"core":"down"`, netwatch events `core_lost` / `core_back`. The long-term layer no longer writes `g_datad` (it always equalled `g_core`) and writes `cpu_core` (was `cpu_datad`); the scorecard reads only `g_core`, `cpu_core`, `core_degraded`, `rss_core`, `rss_ui`: the device's history files are rewritten to the new names after this ships.

## scripts 1.0.2 — 2026-10-19

- the ship executor, init, chaos, agent-auth, fallback and config-backup know only the new layout and component names (`core`; `datad`, `guard`, `uid`, `--convert`, `move-d4` are gone). The device manifest is rewritten to `core` before this ships.

## lweb 1.2.1 — 2026-10-19

- no fallback to `/data/zte-agent.env`.

## sentinel 1.0.5 — 2026-10-19

- no more `/tmp/luyaz/.migrated`, old log names or `comp=datad` ship transactions.

## core 1.5.2 — 2026-10-19

- only the current names are known (Luya-Z rename F5/6): the component is `core`, the program `luyaz-core`, settings in `/data/luyaz/core/core.env` (was `datad.env`). The standby ledger drops the retired `zte-agent` column; longterm no longer watches `u60-uid`, the old guard scripts or `datad_degraded`.

## core 1.5.1 — 2026-10-19

- doctor check ids use the current names: `core-http`, `web-http`, `dup-luyaz-core`, `dup-luyaz-ui` (were `datad-http`, `agent-http`, `dup-zwrt-datad`, `dup-u60pro-devui`). The core's own crash alert is `core-crash`; old `datad-crash` rows keep their label and SMS text (Luya-Z rename F4).
- doctor no longer checks retired things: `svc-zte-agent`, `svc-zwrt-datad`, `svc-u60-guard`, `svc-u60-uid`, core-move, tmp-move, and the old process names. Alert labels and SMS texts for retired kinds (`agent-*`, `datad-degraded`) and the `datad-crash` alias are gone; old rows on the device are rewritten to `core-crash` when this ships.

## scripts 1.0.1 — 2026-10-19

- `doctor-legacy.sh` is deleted; `doctor.sh` only runs the core's doctor.
- doctor-legacy.sh uses the same new check ids as the core; `chaos.sh` expects `core-crash`.
- the install kit no longer puts `start.sh` or its rc.local hook on the device and retires `/data/plugins/u60pro-devui/` (stock UI backup → `/data/luyaz/ui/vendor-devui.orig-backup` after an md5 check, boot trace along).
- doctor-legacy.sh labels its duplicate-instance checks like core 1.2.1.
- `VERSION` is shipped to `/data/luyaz/scripts/` so the scripts' version can be read on the device.
- ship's UI-trouble check matches the touch UI's crash line under both names (`u60pro-devui pid … ended:` and `luyaz-ui pid … ended:`). Ship this before sentinel 1.0.2.

## sentinel 1.0.4 — 2026-10-19

- writes the boot trace itself (`/data/luyaz/ui/boot-trace.log`, same format as `start.sh prep`) and no longer runs `/data/plugins/u60pro-devui/start.sh`.

## sentinel 1.0.3 — 2026-10-18

- the touch UI's crash records go to `/data/crashlog/luyaz-ui`.

## core 1.5.0 — 2026-10-18

- ledger and report keys use the new names (`luyaz-core`, `luyaz-ui`; RSS columns `rss_core`, `rss_ui`); older records under `zwrt-datad`/`u60pro-devui`/`rss_datad`/`rss_devui` still count. The core's crash records go to `/data/crashlog/luyaz-core`, and the core moves `/data/crashlog/u60pro-devui` and `zwrt-datad` into the new directories (each check, without counting them again).

## core 1.4.4 — 2026-10-18

- Diagnosis rows in plain words: the signal row says how strong and how noisy without numbers (it was cut off), the cap row lists the carriers the cell gives, and the other rows drop interface names and protocol words.

## touch 1.1.1 — 2026-10-18

- The cellular page's speed-test row no longer says "Unavailable" before the speed page was opened.

## core 1.4.3 — 2026-10-18

- Diagnosis rows that said "not checked" on the device now answer: the internet and DNS rows probe the cellular path with CHILL on, the clock row compares with an HTTP `Date`, a QCI without an AMBR reads "no cap reported", and reason codes are in words.

## core 1.4.2 — 2026-10-18

- The diagnosis eSIM channel check runs on the device (it used `timeout`, which the device lacks, and always said unknown).

## core 1.4.1 — 2026-10-18

- The diagnosis SIM row reads the modem state; on the device it said "SIM not ready yet" with the card ready and data up.

## touch 1.1.0 — 2026-10-18

- The diagnose page shows the new rows and the grey "not checked" style.

## lweb 1.2.0 — 2026-10-18

- The diagnose page shows the new rows and the grey "not checked" style.

## core 1.4.0 — 2026-10-18

- Deep diagnosis v2: new rows for the SIM (and a full eSIM channel table on an eUICC), the data bearer (address, route, rp_filter), DNS through the device's own dnsmasq, an end-to-end request (the Finding path's probe) and the clock; a row whose earlier row failed is not probed and shows grey ("not checked"), so the headline is the first real cause. A running Finding probe no longer looks like a running diagnosis.

## core 1.3.4 — 2026-10-18

- The eSIM ISD-R channel a killed lpac leaves open is closed again: the modem never reclaimed it (measured: two watchdog kills used up every free channel and every eSIM call failed until a reboot). Needs the `qmi_uim_probe` with `close` (`scripts/qmi_uim_probe.c`); an older probe just leaves the channel as before.

## core 1.3.3 — 2026-10-18

- A Wi-Fi settings change is confirmed only once the running hostapd broadcasts the name uci now holds, not merely ENABLED: the vendor reload lands ~40 s late and the old hostapd answered ENABLED with the old name, so the page said done before the change had happened.

## core 1.3.2 — 2026-10-18

- The scenario engine's bootsafe no longer turns Wi-Fi on when only the core restarted (up past 5 min) and the applied scenario (e.g. home) had turned the APs off; it brought Wi-Fi up for ~100 s on every ship. A boot still repairs as before.

## core 1.3.1 — 2026-10-18

- Editing an APN profile that is not in use without typing a password no longer clears its password: `modify_manu_apn` overwrites the whole profile, so the core now sends the current password along (found on the device 10-18).

## lweb 1.1.4 — 2026-10-18

- Changing LAN settings (/router/lan) is off: on the device `router_set_lan_para` reboots the whole U60 and the values only reach `zwrt_router.dhcp`, not `dhcp.lan`. The confirm now says the U60 reboots. `LUYAZ_WEB_LAN_WRITES=1` turns it back on (browser checks).

## touch 1.0.2 — 2026-10-18

- Placement (摆放模式) on LTE-NSA uses the LTE anchor's SINR when the NR leg reports none, instead of showing "--" ([#4](https://github.com/faying/luya-z-manager/issues/4)).

## lweb 1.1.3 — 2026-10-18

- the login page uses the site's sans-serif font (it fell back to a serif font: the font variable was only set by the other pages).
- Home's carrier rows no longer overlap at widths of 1280 px and up (the cell IDs always go on their own line).
- the QCI page shows the core's `qos` block on open; the bearer table (an AT read, about 12 s) is read only when you press "Read bearer table", not polled while the page is open.
- `:9090` drops a connection whose request headers do not arrive within 10 s and serves at most 64 connections per address at a time.

## core 1.3.0 — 2026-10-18

- `doctor --report 24h|7d [--summary]` is answered by the core itself (the same card `/v2/scorecard` gives); the doctor.sh shim no longer needs doctor-legacy.sh for it.

## core 1.2.1 — 2026-10-18

- doctor's duplicate-instance checks are labelled "Core instances" and "Touch UI instances" instead of the old program names; the check ids (`dup-zwrt-datad`, `dup-u60pro-devui`) stay.

## sentinel 1.0.2 — 2026-10-18

- log lines, alerts and crash records name the touch UI `luyaz-ui` instead of `u60pro-devui`. Requires: the scripts release whose ship check matches both crash-line names (an older ship script misses the new line).

## touch 1.0.1 — 2026-10-17

- The Carrier card's QoS line labels the value QCI or 5QI by the core's `bearer` (not the radio mode), shows AMBR as a ceiling in Mbps ("max 1668/1008 Mbps") and marks stale values "(old)".
- System has a "Component versions" card; "Check for updates" asks the core to look now.

## lweb 1.1.2 — 2026-10-17

- The signal page and QCI page label the class by the `qos` block's `bearer` (5QI for an NR PDU session, QCI for an EPS bearer); the signal page marks a stale block "earlier bearer".

## core 1.2.0 — 2026-10-17

- The AT port pick skips a node another process holds open and never writes to it; an answer ends at a whole-line final result code (`OK`, `ERROR`, `+CME ERROR:`, `+CMS ERROR:`); AT errors carry a `kind` (`busy`, `held`, `timeout`, `error`, `no-port`). The AT terminal refuses `ATD…`, `ATA` and `AT+CHUP`.
- QoS is matched to the current connection by the WAN IPv4 and key.log's `CONNECTED … addr=` lines: a bearer of another connection, or a current connection no longer in the part of the log read, is `stale`; with several data DNNs the current connection's wins. Session-AMBR unit codes without a name are decoded (TS 24.501). A stale `qos` block gives no "capped" verdict in diagnosis and no `qos_change` event; diagnosis labels a 5QI as 5QI.
- The `qos` block's QCI/5QI is the vendor's value now (`zwrt_data_tmp.wwaniface1.qci`, read over ubus); key.log's value only when that can't be read.

## core 1.1.3 — 2026-10-17

- a CHILL rollback is done once the old value reads back (it no longer waits for a probe, so a rollback during the idle pause no longer ends as `rollback_failed`).

## core 1.1.2 — 2026-10-17

- an agent CHILL change during the idle pause (screen off, nobody connected) is refused as `chill_off` instead of restarting mihomo into a trial that cannot pass.

## lweb 1.1.1 — 2026-10-17

- `chill_off` reaches the agent as "refused: CHILL is off, do not retry".

## core 1.1.1 — 2026-10-17

- an agent CHILL change while CHILL is off is refused as `chill_off` (not `busy`).

## sentinel 1.0.1 — 2026-10-17

- `agent-change` alerts are never sent by SMS.

## lweb 1.1.0 — 2026-10-17

- Device info has a "Component versions" group with a "Check for updates" button.
- `agent.token` third column `read|act`, `agent.act-allow`, `/agent-api/act/*` and `/agent-api/action-url`; APN page "Agent and roaming" per-card setting.

## core 1.1.0 — 2026-10-17

- "Registered but no internet": the probe runs only after 60 s of passive downs (pilot OQ2: 7.5 days of signal-log, normal reconnects ≤10 s); short drops no longer use up the 10-minute probe cool-down.
- `state.set_interval` counts as read-only: screen on/off no longer clears every cache and re-reads everything.
- `GET /v2/versions` lists each component's installed version and the newest in this repo's `versions.json`; the core looks once a day (not while roaming; `LUYAZ_VERSION_CHECK=0` turns it off), `POST /v2/versions/check` looks now. Nothing is installed automatically.
- Agent changes (MCP phase 2): CHILL profile/exit and APN writes from `approved_by=mcp`, only `apn.*` and `chill.profile`/`chill.exit`; always auto-rollback; one change per layer (APN, CHILL) per 30 minutes; roaming cards not marked cheap get only a page link; a person's write cancels a running agent trial; each agent change is an `agent-change` alert (never SMSed). `GET/PUT /api/agent/roam-cheap`.
- a restart during a rollback no longer drops it: the rollback is re-sent unless the readback already shows the old value, with a deadline.
- `/api/netinfo/apn` switches go through one `apn.use` transaction written as the real caller; the per-card APN is remembered only after the trial passes.

## core 1.0.0, lweb 1.0.0, sentinel 1.0.0, touch 1.0.0, scripts 1.0.0 — 2026-10-17

Baseline: the first numbered versions. Everything up to here (one Cargo workspace, the
Luya-Z names and device layout under `/data/luyaz/`) counts as 1.0.0 for every component.
