#!/bin/sh
# ─────────────────────────────────────────────────────────────────────────────
# luyaz-recover.sh — boot-time clean-up of an interrupted `u60 ship` transaction
# on the U60 Pro (MU5250). Formats and the phase table: docs/SHIP.md.
#
# Installed as /data/luyaz/ship/luyaz-recover.sh and called from rc.local
# before the service start lines:
#     sh /data/luyaz/ship/luyaz-recover.sh; [ $? = 10 ] && exec /bin/sh /etc/rc.local
# It is NOT updated by ship: replacing it is a step of its own (`luyaz-ship.sh
# install-recover`: sh -n, then this file's `selftest` on the device, and
# the user says yes), like editing rc.local.
#
# What it does, only when the transaction log was written in an earlier boot
# (another boot_id) and stopped in a non-terminal phase:
#   staged / trial              → programs untouched; state files listed go
#                                 back to their .prev (R14; same md5 rules as
#                                 below), phase=aborted
#   promote / check / rollback  → every program, directory and state file
#                                 listed goes back to its .prev (by md5 or
#                                 directory fingerprint: already old →
#                                 skipped; a .prev that is not the old one
#                                 never overwrites anything → phase=failed;
#                                 a program that did not exist before is
#                                 deleted), else phase=rolledback
#   manifest                    → files untouched, phase=manifest_pending
# The .prev of <path> is <path>.prev-<txn>, except /etc/init.d/<name>, whose
# is /data/luyaz/ship/prev/etc.init.d.<name>.prev-<txn> (never read from the
# log), and /etc/rc.local's is /data/luyaz/ship/prev/etc.rc.local.prev-<txn>.
# Log formats: v=1 (phase one), v=2 (dir= lines, programs marked "-" = did not
# exist, /etc/init.d programs) and v=3 (v=2 plus the sentinel's files:
# /etc/init.d/luyaz-sentinel and /etc/rc.local, manager docs/designs/
# u60-sentinel.md 5d-0) and v=4 (v=3 plus /etc/init.d/luyaz-web, manager
# docs/designs/u60-web.md step 6) and v=5 (v=4 plus /etc/init.d/luyaz-core,
# manager docs/designs/u60-phase10.md 10e); `formats` prints the ones known.
# It never puts back an rc.local that starts /etc/init.d/zwrt-datad or a core
# program at the old path: there is no way back (the old layout is retired;
# until rename F5/6 this hung on /data/luyaz/core/.migrated, deleted then).
# Promoted builds still under watch (watch/<txn>): this boot counts against them, every
# third unasked one sends the newest back (docs/SHIP.md「转正后自动退回」).
# Anything else (no log, terminal phase, same boot) leaves the transaction
# files alone (safe mode below still adds its one line per boot). A log it does not understand (version, no final "end=1"
# line, fields, paths outside /data, a v=2 feature in a v=1 log) is left
# alone, with one line in recover.log.
# Exit status: 0, or 10 when it put /etc/rc.local back (the rc.local the
# sentinel component writes re-runs itself then: `exec /bin/sh /etc/rc.local`).
# Global safe mode (1209X-J1, safe_check below): every boot appends one line to
# /data/luyaz/safe/boots and leaves a background `sleep 600` that marks it ok;
# 3 short unasked boots in a row → /data/luyaz/SAFE.
# No arithmetic, no `.`, no network: a bad file must not stop the boot.
# SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
# ─────────────────────────────────────────────────────────────────────────────

ROOT=${U60R_ROOT:-}
# Luya-Z rename D4: the ship family's directory (luyaz-ship.sh move-d4 moved it there; the old
# /data/u60-ship/luyaz-recover.sh, if any, is a shim that hands over)
DIR=${U60R_DIR:-$ROOT/data/luyaz/ship}
TXN_FILE=$DIR/txn
LOG=$DIR/recover.log
BOOT_ID_FILE=${U60R_BOOT_ID:-/proc/sys/kernel/random/boot_id}
SYNC=${U60R_SYNC:-sync}
WATCH_DIR=$DIR/watch
WATCH_MAX=3
# 1209X-J1 global safe mode: boots file + the owner's SAFE switch (see safe_check)
SAFE_DIR=$ROOT/data/luyaz/safe
SAFE_BOOTS=$SAFE_DIR/boots
SAFE_FILE=$ROOT/data/luyaz/SAFE
SAFE_MAX=3
SAFE_STABLE_SECS=${U60R_STABLE_SECS:-600}
REASON_FILE=${U60R_REASON:-$ROOT/etc/config/zwrt_zte_mc_tmp}
NL='
'

log() { echo "$(date '+%Y-%m-%d %H:%M:%S' 2>/dev/null) $*" >>"$LOG" 2>/dev/null; }

md5_of() {
    [ -f "$1" ] || return 0
    md5sum "$1" 2>/dev/null | cut -d' ' -f1
}

# tree_fp <dir>: the directory fingerprint (docs/SHIP.md): "<md5> <path>"
# per regular file (path without "./", LC_ALL=C order of the paths, one
# newline each), md5 of the whole text. Fails (1, nothing printed) for a
# missing directory or a link to one, anything but files and directories
# inside, names with a newline or "|", a file md5sum cannot read. The same
# function is in luyaz-ship.sh and doctor.sh (scripts/test/tree-fp).
tree_fp() {
    [ -d "$1" ] && [ ! -L "$1" ] || return 1
    (
        cd "$1" 2>/dev/null || exit 1
        [ -z "$(find . ! -type f ! -type d 2>/dev/null | head -n 1)" ] || exit 1
        [ -z "$(find . -name '*|*' 2>/dev/null | head -n 1)" ] || exit 1
        [ -z "$(find . -name "*$NL*" 2>/dev/null | head -n 1)" ] || exit 1
        _tn=$(find . -type f 2>/dev/null | wc -l | tr -dc 0-9)
        _tl=$(find . -type f -exec md5sum {} + 2>/dev/null |
            sed -n 's/^\([0-9a-f]\{32\}\)  \.\/\(.*\)$/\2|\1/p' | LC_ALL=C sort -t '|' -k 1,1)
        [ "$(printf '%s' "$_tl" | grep -c '|' | tr -dc 0-9)" = "${_tn:-x}" ] || exit 1
        printf '%s' "$_tl" | awk -F '|' 'NF { print $2 " " $1 }' | md5sum | cut -d' ' -f1
    )
}

is_md5() {
    case "$1" in
        '' | *[!0-9a-f]*) return 1 ;;
    esac
    [ "${#1}" = 32 ]
}

# same rule as luyaz-ship.sh's path_ok
path_ok() {
    case "$1" in
        '' | *[!A-Za-z0-9._/-]*) return 1 ;;
        *//* | */./* | */../* | */. | */.. | */) return 1 ;;
        "$ROOT"/data/?*) return 0 ;;
        "$ROOT"/etc/init.d/zte-agent | "$ROOT"/etc/init.d/zwrt-datad | "$ROOT"/etc/init.d/u60-guard | "$ROOT"/etc/init.d/u60-uid) return 0 ;;
        "$ROOT"/etc/init.d/luyaz-sentinel | "$ROOT"/etc/rc.local) return 0 ;;
        "$ROOT"/etc/init.d/luyaz-web) return 0 ;;
        "$ROOT"/etc/init.d/luyaz-core) return 0 ;;
    esac
    return 1
}

# rec_rc_retired <rc.local> <names ERE>: it starts one of them in any form outside
# a comment line (indented, conditional, chained); unreadable counts as yes, so a
# refusal fails closed. Same rule as luyaz-ship.sh rc_retired.
rec_rc_retired() {
    [ -r "$1" ] && [ ! -L "$1" ] || return 0
    grep -v '^[[:space:]]*#' "$1" | grep -qE "/etc/init\.d/($2)([^A-Za-z0-9_.-]|\$)"
}

# v5_path <path>: a file only a v=5 log may name
v5_path() {
    case "$1" in
        "$ROOT"/etc/init.d/luyaz-core) return 0 ;;
    esac
    return 1
}

# v4_path <path>: a file only a v=4 log may name
v4_path() {
    case "$1" in
        "$ROOT"/etc/init.d/luyaz-web) return 0 ;;
    esac
    return 1
}

# v3_path <path>: a file only a v=3 log may name
v3_path() {
    case "$1" in
        "$ROOT"/etc/init.d/luyaz-sentinel | "$ROOT"/etc/rc.local) return 0 ;;
    esac
    return 1
}

txn_ok() {
    case "$1" in
        [0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9]-[0-9][0-9][0-9][0-9][0-9][0-9]-*) ;;
        *) return 1 ;;
    esac
    _s=${1#*-*-}
    case "$_s" in
        '' | *[!a-z0-9]*) return 1 ;;
    esac
    [ "${#_s}" -le 12 ]
}

# set_phase <phase> <reason>: rewrite the log (temp → sync → mv → sync),
# every other line kept as it is.
set_phase() {
    _t=$TXN_FILE.rec-tmp
    {
        grep -v -e '^phase=' -e '^reason=' -e '^t_phase=' -e '^end=' "$TXN_FILE"
        echo "phase=$1"
        echo "reason=$2"
        echo "t_phase=$(cut -d. -f1 /proc/uptime 2>/dev/null)"
        echo end=1
    } >"$_t" 2>/dev/null || {
        rm -f "$_t"
        log "！！事务日志写不上"
        return 1
    }
    $SYNC
    mv -f "$_t" "$TXN_FILE" || return 1
    $SYNC
    log "事务 $TXN：$1（$2）"
}

# prev_of <path>: where ship kept the version before $TXN (docs/SHIP.md).
prev_of() {
    case "$1" in
        "$ROOT"/etc/init.d/*) echo "$DIR/prev/etc.init.d.${1##*/}.prev-$TXN" ;;
        "$ROOT"/etc/rc.local) echo "$DIR/prev/etc.rc.local.prev-$TXN" ;;
        *) echo "$1.prev-$TXN" ;;
    esac
}

# dir_ok <path>: the directories ship may replace (the admin web pages)
dir_ok() {
    path_ok "$1" || return 1
    case "$1" in
        "$ROOT"/data/admin) return 0 ;;
    esac
    return 1
}

# restore_one <path> <old md5 or ->: put the old version back from its .prev
# (the name is derived here, never read from the log).
restore_one() {
    if [ "$2" = - ]; then
        [ -e "$1" ] || [ -L "$1" ] || return 0
        # luyaz-ui is the only touch UI; deleting it would leave the screen empty
        if [ "$1" = "$ROOT/data/luyaz/ui/luyaz-ui" ]; then
            log "！！不删 $1：它是唯一的触屏界面，删了屏幕上就没有界面，正式文件没动"
            return 1
        fi
        rm -f "$1" || return 1
        $SYNC
        log "还原：$1 原来不存在，删掉"
        return 0
    fi
    [ "$(md5_of "$1")" = "$2" ] && return 0
    _prev=$(prev_of "$1")
    # never a sentinel that does not know /tmp/luyaz-screen.ctl: it would start a touch UI that is gone
    if [ "$1" = "$ROOT/data/luyaz/luyaz-sentinel" ] && [ -f "$_prev" ] && ! grep -q /tmp/luyaz-screen.ctl "$_prev" 2>/dev/null; then
        log "！！不还原 $1：那一版哨兵是 Phase 10 R4 之前的，会去起已删的旧界面，正式文件没动"
        return 1
    fi
    # 10e (D4/D7): the old core's program and an rc.local that starts it never come back
    # (always since rename F5/6: the .migrated mark this hung on is gone, the old layout retired)
    if [ "$1" = "$ROOT/data/plugins/zwrt-datad/zwrt-datad" ]; then
        log "！！不还原 $1：核心已经搬到 /data/luyaz，旧路径不放回（不能退回旧布局，见 docs/designs/u60-phase10.md），正式文件没动"
        return 1
    fi
    # (/etc/init.d/zwrt-datad may come back: a copy from 10e on refuses to start)
    if [ "$1" = "$ROOT/etc/rc.local" ] && rec_rc_retired "$_prev" zwrt-datad; then
        log "！！不还原 $1：那一份起 /etc/init.d/zwrt-datad，核心已经搬到 luyaz-core（不能退回旧布局，见 docs/designs/u60-phase10.md），正式文件没动"
        return 1
    fi
    if [ "$(md5_of "$_prev")" != "$2" ]; then
        log "！！还原不了 $1：$_prev 不在或 md5 不对，正式文件没动"
        return 1
    fi
    # never an rc.local that starts u60-uid/u60-guard: they are gone, it would start no screen owner
    if [ "$1" = "$ROOT/etc/rc.local" ] && rec_rc_retired "$_prev" 'u60-uid|u60-guard'; then
        log "！！不还原 $1：那一份起 u60-uid + u60-guard，它们已经删了，正式文件没动"
        return 1
    fi
    cp -p "$_prev" "$1.rec-tmp" 2>/dev/null || {
        rm -f "$1.rec-tmp"
        return 1
    }
    $SYNC
    if [ "$(md5_of "$1.rec-tmp")" != "$2" ]; then
        rm -f "$1.rec-tmp"
        return 1
    fi
    mv -f "$1.rec-tmp" "$1" || return 1
    $SYNC
    log "还原：$1 ← ${_prev##*/}"
}

# restore_dir <path> <old fingerprint>: the directory back from
# <path>.prev-<txn> (idempotent: a power cut anywhere in here is finished by
# the next run). Already old → nothing; the .prev not the old one → 1,
# nothing touched.
restore_dir() {
    if [ "$(tree_fp "$1")" = "$2" ]; then
        # already old; leftovers of a restore cut short after its last mv
        rm -rf "$1.rec-tmp" "$1.bad-$TXN"
        return 0
    fi
    _prev=$1.prev-$TXN
    if [ "$(tree_fp "$_prev")" != "$2" ]; then
        log "！！还原不了 $1：$_prev 不在或指纹不对，正式目录没动"
        return 1
    fi
    rm -rf "$1.rec-tmp"
    cp -a "$_prev" "$1.rec-tmp" 2>/dev/null || {
        rm -rf "$1.rec-tmp"
        return 1
    }
    $SYNC
    if [ "$(tree_fp "$1.rec-tmp")" != "$2" ]; then
        rm -rf "$1.rec-tmp"
        return 1
    fi
    rm -rf "$1.bad-$TXN"
    if [ -e "$1" ] || [ -L "$1" ]; then
        mv -f "$1" "$1.bad-$TXN" || return 1
    fi
    mv -f "$1.rec-tmp" "$1" || return 1
    $SYNC
    rm -rf "$1.bad-$TXN"
    log "还原：$1 ← ${_prev##*/}"
}

# boot_exempt: this boot was asked for (planned mark from an earlier boot) or is a manual or
# the weekly reboot; the same rule as the core's regress-reboot.
boot_exempt() {
    # decided once per boot: the planned mark excuses one boot only (it is remembered in
    # watch-planned), so boot_watch and safe_check must share one answer
    [ -n "$EXEMPT_DONE" ] && return "$EXEMPT_RC"
    EXEMPT_DONE=1
    EXEMPT_RC=1
    # the core clears the mark; a core that keeps dying never does, so one mark excuses one boot
    _pm=$(cat "$ROOT/data/luyaz/core/planned-reboot" 2>/dev/null)
    if [ -n "$_pm" ] && [ "${_pm%% *}" != "$_now" ] && [ "$_pm" != "$(cat "$DIR/watch-planned" 2>/dev/null)" ]; then
        printf '%s\n' "$_pm" >"$DIR/watch-planned"
        EXEMPT_RC=0
        return 0
    fi
    case "$(sed -n "s/.*option reboot_reason_code '\([0-9]*\)'.*/\1/p" "$REASON_FILE" 2>/dev/null | head -n 1)" in
        1150 | 1152 | 1112) EXEMPT_RC=0 ;;
    esac
    return "$EXEMPT_RC"
}

# boot_watch: count this boot against the promoted builds that have not proved themselves
# ($WATCH_DIR/<txn>, the sentinel deletes each when it has). Every third unasked boot sends the
# newest one back, at most WATCH_MAX in one loop, then it stops and asks for a person. Programs
# and directories only: settings changed since the promote stay.
boot_watch() {
    [ -e "$DIR/auto-rollback-off" ] && return 0
    [ -n "$(ls "$WATCH_DIR" 2>/dev/null)" ] || return 0
    # a sentinel that cannot end the count (rolled back since): nothing could prove a build
    grep -q ship/watch "$ROOT/data/luyaz/luyaz-sentinel" 2>/dev/null || return 0
    _now=$(tr -dc '0-9a-f-' <"$BOOT_ID_FILE" 2>/dev/null)
    [ -n "$_now" ] || return 0
    # a transaction still needing a person, or one we cannot read, is not a state to add to
    case "$(sed -n 's/^phase=//p' "$TXN_FILE" 2>/dev/null)" in
        '' | done | rolledback | aborted | manifest_pending) ;;
        *) return 0 ;;
    esac
    boot_exempt && return 0
    _w=$DIR/watch-boots
    grep -qx "$_now" "$_w" 2>/dev/null && return 0 # rc.local ran us twice in one boot
    add_line "$_w" "$_now" || return 0
    _n=$(grep -c . "$_w" 2>/dev/null)
    log "转正后第 $_n 次非预期开机（还在看：$(ls "$WATCH_DIR" | tr '\n' ' ')）"
    case "$_n" in
        1 | 2) return 0 ;;
    esac
    if [ "$(grep -c . "$DIR/watch-rolled" 2>/dev/null)" -ge "$WATCH_MAX" ] 2>/dev/null; then
        log "已自动退回 $WATCH_MAX 个版本还在循环：不再退，要人处理"
        BW_EXHAUSTED=1
        rm -rf "$WATCH_DIR" "$_w" "$DIR/watch-rolled"
        $SYNC
        auto_alert "reboot loop goes on after $WATCH_MAX rollbacks: needs a person"
        return 0
    fi
    _cur=$(sed -n 's/^txn=//p' "$TXN_FILE" 2>/dev/null)
    _entry=$(ls "$WATCH_DIR" | LC_ALL=C sort | tail -n 1)
    txn_parse "$WATCH_DIR/$_entry"
    if [ "$TXN" != "$_entry" ] || ! txn_valid; then
        log "看守记录 $_entry 不能用，删掉"
        rm -f "$WATCH_DIR/$_entry" "$_w"
        $SYNC
        return 0
    fi
    _bad=
    _rc0=$(md5_of "$ROOT/etc/rc.local")
    _ifs=$IFS
    IFS=$NL
    for _e in $FILES; do
        IFS=$_ifs
        _p=${_e%%|*}
        _r=${_e#*|}
        restore_one "$_p" "${_r%%|*}" || _bad="$_bad ${_p##*/}"
    done
    IFS=$NL
    for _e in $DIRS; do
        IFS=$_ifs
        _p=${_e%%|*}
        _r=${_e#*|}
        restore_dir "$_p" "${_r%%|*}" || _bad="$_bad ${_p##*/}/"
    done
    IFS=$_ifs
    [ "$(md5_of "$ROOT/etc/rc.local")" != "$_rc0" ] && RC_CHANGED=1
    if [ -n "$_bad" ]; then
        # phase=failed stops the watch: the older versions cannot safely go back past this one
        [ "$_cur" = "$TXN" ] || cp "$WATCH_DIR/$_entry" "$TXN_FILE"
        set_phase failed "转正后重启循环，自动退回不完整：$_bad 没换回，要人处理"
        rm -f "$WATCH_DIR/$_entry"
        $SYNC
        auto_alert "reboot loop after $COMP ship: rollback incomplete"
        return 0
    fi
    auto_records "reboot loop"
    add_line "$DIR/watch-rolled" "$TXN"
    [ "$_cur" = "$TXN" ] && set_phase rolledback "自动退回：转正后连续 $_n 次非预期开机"
    rm -f "$WATCH_DIR/$_entry" "$_w"
    $SYNC
    BW_ROLLED=1
    log "自动退回：$TXN（$COMP）"
    auto_alert "reboot loop after $COMP ship: back to the old version"
}

# ── 1209X-J1 global safe mode ────────────────────────────────────────────────
# boot_watch only covers a promoted build under watch. This is the breaker for everything else
# (core/lweb/phone/audio/CHILL dragging the device into a boot loop): 3 short-lived unasked
# boots in a row → /data/luyaz/SAFE, and the luyaz-core/web/phone/audio/chill inits then start
# nothing (their start_service returns at once while SAFE exists). dropbear, Tailscale and the
# sentinel (screen owner, its own cross-boot count) are not touched; rc.local is not touched.
# $SAFE_BOOTS: last 8 lines "<boot_id> <state>", state p = this boot has not proved itself (a
# background `sleep` writes ok after SAFE_STABLE_SECS), ok = lived long enough, s = ended short
# and counts, x = ended short but the next boot was asked for (planned mark, 1150/1152/1112,
# 1155 cut-off protect, 1185 screen), w = ended short, boot_watch rolled a build back that boot.
# Trailing run of s (x/w skipped, ok resets) ≥ SAFE_MAX → SAFE. The owner leaves SAFE by deleting
# the file (tools/luyaz safe off). Malformed lines in $SAFE_BOOTS are ignored.

# safe_write: stdin → $SAFE_BOOTS (temp → sync → mv → sync)
safe_write() {
    _st=$SAFE_BOOTS.rec-tmp
    cat >"$_st" 2>/dev/null || {
        rm -f "$_st"
        log "！！写不上 $SAFE_BOOTS"
        return 1
    }
    $SYNC
    mv -f "$_st" "$SAFE_BOOTS" || return 1
    $SYNC
}

# safe_enter <why>: write the SAFE mark (one line: time + why), forget the count
safe_enter() {
    _st=$SAFE_FILE.rec-tmp
    printf '%s %s\n' "$(date '+%Y-%m-%d %H:%M:%S' 2>/dev/null)" "$1" >"$_st" 2>/dev/null || {
        rm -f "$_st"
        log "！！SAFE 标记写不上"
        return 1
    }
    $SYNC
    mv -f "$_st" "$SAFE_FILE" || return 1
    $SYNC
    rm -f "$SAFE_BOOTS"
    log "进入 SAFE：$1（luyaz-core/web/phone/audio/chill 不起；删 $SAFE_FILE 退出）"
}

# safe_stable_mark <boot_id>: this boot lived long enough (called by the background sleeper)
safe_stable_mark() {
    case "$1" in '' | *[!0-9a-f-]*) return 0 ;; esac
    [ -e "$SAFE_FILE" ] && return 0
    grep -q "^$1 p\$" "$SAFE_BOOTS" 2>/dev/null || return 0
    sed "s/^$1 p\$/$1 ok/" "$SAFE_BOOTS" 2>/dev/null | safe_write
}

safe_reason_exempt() {
    case "$(sed -n "s/.*option reboot_reason_code '\([0-9]*\)'.*/\1/p" "$REASON_FILE" 2>/dev/null | head -n 1)" in
        1155 | 1185) return 0 ;;
    esac
    return 1
}

# 1212-D2③/D12: close CHILL's AI gate first thing every boot (its block file lives in /tmp). Nothing of
# ours may start in safe mode or with CHILL switched off, so nobody else would close it before AI goes
# out direct; chill.sh opens it again only for a checked way out. Once per boot (chill.sh keeps the
# mark), in the background with its output dropped: it must never hold up or break the boot.
ai_gate_boot() {
    _ch="$ROOT/data/chill/chill.sh"
    [ -x "$_ch" ] || return 0
    [ -n "$ROOT" ] && [ -z "$U60R_BG" ] && return 0
    ("$_ch" ai-gate boot) </dev/null >/dev/null 2>&1 &
    return 0
}

safe_check() {
    if [ -e "$SAFE_FILE" ]; then
        log "SAFE 开着（$(head -n 1 "$SAFE_FILE" 2>/dev/null | cut -c1-120)）：Luya-Z 的服务不起"
        rm -f "$SAFE_BOOTS"
        return 0
    fi
    _now=$(tr -dc '0-9a-f-' <"$BOOT_ID_FILE" 2>/dev/null)
    [ -n "$_now" ] || return 0
    if [ -n "$BW_EXHAUSTED" ]; then
        safe_enter "自动退回 $WATCH_MAX 个版本后开机循环还在"
        return 0
    fi
    grep -qE "^$_now (p|s|x|w|ok)\$" "$SAFE_BOOTS" 2>/dev/null && return 0 # rc.local ran us twice in one boot
    mkdir -p "$SAFE_DIR" 2>/dev/null || return 0
    _sx=s
    if [ -n "$BW_ROLLED" ]; then
        _sx=w
    elif boot_exempt || safe_reason_exempt; then
        _sx=x
    fi
    # the last boot: still p = it never proved itself = short-lived; settle it with this boot's verdict
    _sn=$(grep -E '^[0-9a-f-]+ (p|s|x|w|ok)$' "$SAFE_BOOTS" 2>/dev/null | tail -n 8 |
        awk -v ex="$_sx" 'NF { l[++n] = $0 } END { for (i = 1; i <= n; i++) { if (i == n && l[i] ~ / p$/) sub(/ p$/, " " ex, l[i]); print l[i] } }')
    _sc=$(printf '%s\n' "$_sn" |
        awk 'NF { if ($2 == "ok") c = 0; else if ($2 == "s") c++ } END { print c + 0 }')
    if [ "$_sc" -ge "$SAFE_MAX" ] 2>/dev/null; then
        safe_enter "连续 $_sc 次开机不到 10 分钟就又重启（不是计划的）"
        return 0
    fi
    { [ -n "$_sn" ] && printf '%s\n' "$_sn"; printf '%s p\n' "$_now"; } | tail -n 8 | safe_write || return 0
    # tests (a fake root) do not start the sleeper unless they ask: U60R_BG=1
    [ -n "$ROOT" ] && [ -z "$U60R_BG" ] && return 0
    case "$SAFE_STABLE_SECS" in '' | *[!0-9]*) return 0 ;; esac
    ( sleep "$SAFE_STABLE_SECS"; sh "$0" stable-mark "$_now" ) </dev/null >/dev/null 2>&1 &
    return 0
}

# auto_records <why>: the quarantine line, then a manifest line saying what is live again, or
# every later check would take the bad build for the current one.
auto_records() {
    _nw=
    _fl=
    _ifs=$IFS
    IFS=$NL
    for _e in $FILES; do
        IFS=$_ifs
        _p=${_e%%|*}
        _r=${_e#*|}
        _nw="$_nw${_nw:+,}${_e##*|}"
        [ "${_r%%|*}" = - ] || _fl="$_fl${_fl:+,}{\"path\":\"$_p\",\"md5\":\"${_r%%|*}\"}"
    done
    IFS=$_ifs
    grep -q "|$TXN|" "$DIR/quarantine" 2>/dev/null || add_line "$DIR/quarantine" "$COMP|$COMMIT|$_nw|$TXN|$1"
    grep "\"txn\":\"$TXN\"" "$DIR/manifest.jsonl" 2>/dev/null | grep -q '"note":"auto-rollback"' && return 0
    # what was live before this transaction: older ones may have been stacked on, or sent back
    _ls=$(grep -e '"kind":"ship"' -e '"kind":"kit"' "$DIR/manifest.jsonl" 2>/dev/null | grep "\"comp\":\"$COMP\"" |
        awk -v t="\"txn\":\"$TXN\"" 'index($0, t) { exit } { l = $0 } END { print l }')
    _cm=$(printf '%s' "$_ls" | sed -n 's/.*"commit":"\([0-9a-f]*\)".*/\1/p')
    _fm=$(printf '%s' "$_ls" | sed -n 's/.*"format":\([0-9]*\).*/\1/p')
    add_line "$DIR/manifest.jsonl" "$(printf '{"v":1,"kind":"ship","comp":"%s","txn":"%s","commit":"%s","format":%s,"mac_time":%s,"boot_id":"%s","uptime":0,"files":[%s],"state":[],"note":"auto-rollback"}' \
        "$COMP" "$TXN" "${_cm:-0000000}" "${_fm:-1}" "${MACTIME:-0}" "$_now" "$_fl")"
}

# add_line <file> <line>: old content + the line → temp → sync → mv → sync (a power cut leaves
# one whole file or the other).
add_line() {
    { [ -f "$1" ] && cat "$1"; printf '%s\n' "$2"; } >"$1.rec-tmp" 2>/dev/null || {
        rm -f "$1.rec-tmp"
        log "！！写不上 $1"
        return 1
    }
    $SYNC
    mv -f "$1.rec-tmp" "$1" || return 1
    $SYNC
}

# auto_alert <text>: in a child shell, a broken alert-lib must not stop the boot.
auto_alert() {
    sh -c '. "$1" && alert_add ship-auto-rollback "$2"' sh "$ROOT/data/luyaz/scripts/alert-lib.sh" "$1" >/dev/null 2>&1
}

# txn_parse <file>: its lines into V, TXN, PHASE, …
txn_parse() {
    V= TXN= PHASE= BOOT= FILES= STATES= DIRS= END= COMP= COMMIT= WATCH= ACTBOOT= MACTIME= AUTOWHY=
    while IFS= read -r _l; do
        case "$_l" in
            end=1) END=1 ;;
            v=*) V=${_l#v=} ;;
            txn=*) TXN=${_l#txn=} ;;
            phase=*) PHASE=${_l#phase=} ;;
            comp=*) COMP=${_l#comp=} ;;
            commit=*) COMMIT=${_l#commit=} ;;
            watch=*) WATCH=${_l#watch=} ;;
            auto_why=*) AUTOWHY=${_l#auto_why=} ;;
            act_boot=*) ACTBOOT=${_l#act_boot=} ;;
            mac_time=*) MACTIME=${_l#mac_time=} ;;
            boot_id=*) BOOT=${_l#boot_id=} ;;
            file=*) FILES="$FILES${_l#file=}$NL" ;;
            dir=*) DIRS="$DIRS${_l#dir=}$NL" ;;
            state=*) STATES="$STATES${_l#state=}$NL" ;;
        esac
    done <<EOF
$(head -n 400 "$1" 2>/dev/null)
EOF
}

# txn_valid: every line of the parsed log is one we may act on (1 = logged, leave it alone).
txn_valid() {
    case "$V" in
        1 | 2 | 3 | 4 | 5) ;;
        *)
            log "事务日志版本 “$V” 看不懂，不动"
            return 1
            ;;
    esac
    if [ "$END" != 1 ]; then
        log "事务日志不完整（没有最后一行 end=1），不动"
        return 1
    fi
    if ! txn_ok "$TXN"; then
        log "事务号 “$TXN” 格式不对，不动"
        return 1
    fi
    # every entry is checked before anything is touched
    _ifs=$IFS
    IFS=$NL
    for _e in $FILES $STATES; do
        IFS=$_ifs
        _p=${_e%%|*}
        _r=${_e#*|}
        _o=${_r%%|*}
        if ! path_ok "$_p" || { ! is_md5 "$_o" && [ "$_o" != - ]; }; then
            log "事务 $TXN 的一行看不懂或路径越界（$(printf '%s' "$_e" | cut -c1-120)），不动"
            return 1
        fi
    done
    for _e in $DIRS; do
        IFS=$_ifs
        _p=${_e%%|*}
        _r=${_e#*|}
        if ! dir_ok "$_p" || ! is_md5 "${_r%%|*}"; then
            log "事务 $TXN 的目录一行看不懂或不是能换的目录（$(printf '%s' "$_e" | cut -c1-120)），不动"
            return 1
        fi
    done
    IFS=$_ifs
    if [ "$V" != 3 ] && [ "$V" != 4 ] && [ "$V" != 5 ]; then
        IFS=$NL
        for _e in $FILES $STATES; do
            IFS=$_ifs
            if v3_path "${_e%%|*}"; then
                log "事务 $TXN：v=$V 的日志里有只有 v=3 才能写的文件（${_e%%|*}），不动"
                return 1
            fi
        done
        IFS=$_ifs
    fi
    if [ "$V" != 4 ] && [ "$V" != 5 ]; then
        IFS=$NL
        for _e in $FILES $STATES; do
            IFS=$_ifs
            if v4_path "${_e%%|*}"; then
                log "事务 $TXN：v=$V 的日志里有只有 v=4 才能写的文件（${_e%%|*}），不动"
                return 1
            fi
        done
        IFS=$_ifs
    fi
    if [ "$V" != 5 ]; then
        IFS=$NL
        for _e in $FILES $STATES; do
            IFS=$_ifs
            if v5_path "${_e%%|*}"; then
                log "事务 $TXN：v=$V 的日志里有只有 v=5 才能写的文件（${_e%%|*}），不动"
                return 1
            fi
        done
        IFS=$_ifs
    fi
    if [ "$V" = 1 ]; then
        # v=2 features in a v=1 log: not something phase one wrote
        if [ -n "$DIRS" ]; then
            log "事务 $TXN：v=1 的日志里有 dir= 行，不动"
            return 1
        fi
        for _e in $FILES; do
            case "${_e#*|}" in -*) log "事务 $TXN：程序文件不能标成原来不存在（v=1），不动"; return 1 ;; esac
        done
    fi
    return 0
}

recover() {
    [ -f "$TXN_FILE" ] || return 0
    txn_parse "$TXN_FILE"
    # the normal boot: nothing to do, nothing written
    case "$PHASE" in
        done | rolledback | aborted | manifest_pending | failed) return 0 ;;
    esac
    _now=$(tr -dc '0-9a-f-' <"$BOOT_ID_FILE" 2>/dev/null)
    [ -n "$_now" ] && [ "$BOOT" = "$_now" ] && return 0

    txn_valid || return 0

    case "$PHASE" in
        staged | trial)
            # programs never left the live slot; the test build may have
            # written the state files: those go back (R14)
            _bad=
            IFS=$NL
            for _e in $STATES; do
                IFS=$_ifs
                _p=${_e%%|*}
                _r=${_e#*|}
                restore_one "$_p" "${_r%%|*}" || _bad="$_bad ${_p##*/}"
            done
            IFS=$_ifs
            if [ -n "$_bad" ]; then
                set_phase failed "开机时中止不完整（断电时在 $PHASE）：状态文件$_bad 没换回，要人处理"
            else
                set_phase aborted "开机时已中止（断电时在 $PHASE，程序没动过，状态文件已换回试跑前）"
            fi
            ;;
        manifest)
            set_phase manifest_pending "开机时发现清单没写完：新版已通过检查，清单待补"
            ;;
        promote | check | rollback)
            _bad=
            _rc0=$(md5_of "$ROOT/etc/rc.local")
            IFS=$NL
            for _e in $FILES; do
                IFS=$_ifs
                _p=${_e%%|*}
                _r=${_e#*|}
                restore_one "$_p" "${_r%%|*}" || _bad="$_bad ${_p##*/}"
            done
            IFS=$NL
            for _e in $DIRS; do
                IFS=$_ifs
                _p=${_e%%|*}
                _r=${_e#*|}
                restore_dir "$_p" "${_r%%|*}" || _bad="$_bad ${_p##*/}/"
            done
            IFS=$NL
            for _e in $STATES; do
                IFS=$_ifs
                _p=${_e%%|*}
                _r=${_e#*|}
                restore_one "$_p" "${_r%%|*}" || _bad="$_bad ${_p##*/}"
            done
            IFS=$_ifs
            # rc.local itself went back: the shell running it has the new one open and would go
            # on with its lines (start a sentinel whose init is gone). The sentinel's rc.local
            # runs us as `…luyaz-recover.sh; [ $? = 10 ] && exec /bin/sh /etc/rc.local`.
            [ "$(md5_of "$ROOT/etc/rc.local")" != "$_rc0" ] && RC_CHANGED=1
            if [ -n "$_bad" ]; then
                set_phase failed "开机时退回不完整（断电时在 $PHASE）：$_bad 没换回，要人处理"
            else
                # an auto-rollback the power cut interrupted still owes its records
                if [ -n "$AUTOWHY" ]; then
                    auto_records "$AUTOWHY"
                    rm -f "$WATCH_DIR/$TXN"
                fi
                set_phase rolledback "开机时已退回（断电时在 $PHASE）"
            fi
            ;;
        *)
            log "事务 $TXN 的阶段 “$PHASE” 看不懂，不动"
            ;;
    esac
    return 0
}

# selftest: every phase, the torn cases and the no-op boots, in a sandbox.
selftest() {
    _p=0
    _f=0
    SELF=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
    _sb=$(mktemp -d "${TMPDIR:-/tmp}/u60-recover-selftest.XXXXXX") || {
        echo "selftest: FAIL（mktemp）"
        return 1
    }
    t() { # t <case> <phase before> <prog content> <prev content> <expect phase> <expect prog>
        rm -rf "$_sb/root"
        mkdir -p "$_sb/root/data/luyaz/ship" "$_sb/root/data/x"
        printf 'old\n' >"$_sb/o"
        printf 'new\n' >"$_sb/n"
        _om=$(md5_of "$_sb/o")
        _nm=$(md5_of "$_sb/n")
        printf '%s' "$3" >"$_sb/root/data/x/prog"
        [ "$4" = none ] || printf '%s' "$4" >"$_sb/root/data/x/prog.prev-20000101-000000-st"
        printf 'v=1\ntxn=20000101-000000-st\ncomp=st\nphase=%s\nboot_id=old-boot\nfile=%s|%s|%s\nend=1\n' \
            "$2" "$_sb/root/data/x/prog" "$_om" "$_nm" >"$_sb/root/data/luyaz/ship/txn"
        echo new-boot >"$_sb/boot"
        (
            export U60R_ROOT="$_sb/root" U60R_BOOT_ID="$_sb/boot"
            unset U60R_DIR
            sh "$SELF"
        ) >/dev/null 2>&1
        _ph=$(sed -n 's/^phase=//p' "$_sb/root/data/luyaz/ship/txn")
        _pc=$(cat "$_sb/root/data/x/prog")
        if [ "$_ph" = "$5" ] && [ "$_pc" = "$6" ]; then
            _p=$((_p + 1))
            echo "  ok   $1"
        else
            _f=$((_f + 1))
            echo "  FAIL $1（phase $_ph，文件 “$_pc”）"
        fi
    }
    t "试跑中断电 → 已中止，程序不动" trial "old$NL" none aborted old
    t "转正中断电 → 换回旧版" promote "new$NL" "old$NL" rolledback old
    t "检查中断电 → 换回旧版" check "new$NL" "old$NL" rolledback old
    t "正式文件 0 字节 → 换回旧版" promote "" "old$NL" rolledback old
    t "已是旧版 → 跳过" promote "old$NL" none rolledback old
    t ".prev 截断 → 不碰正式文件，failed" check "new$NL" "ol" failed new
    t "写清单中断电 → 清单待补" manifest "new$NL" "old$NL" manifest_pending new
    t "完成 → 不动" done "new$NL" "old$NL" done new
    # v=2: a directory, a program that did not exist, /etc/init.d's .prev
    t2() { # t2 <case> <phase> <log version> <setup: live|gone|torn> <expect phase> <expect: old|new|dirnew>
        rm -rf "$_sb/root"
        _a=$_sb/root/data/admin
        _g=$_sb/root/etc/init.d/u60-guard
        mkdir -p "$_sb/root/data/luyaz/ship/prev" "$_a/sub" "$_a.prev-20000101-000000-st/sub" "${_g%/*}" "$_sb/root/data/x"
        printf 'old page\n' >"$_a.prev-20000101-000000-st/index.html"
        printf 'old js\n' >"$_a.prev-20000101-000000-st/sub/a b.js"
        _of=$(tree_fp "$_a.prev-20000101-000000-st")
        printf 'new page\n' >"$_a/index.html"
        _nf=$(tree_fp "$_a")
        printf 'old init\n' >"$_sb/root/data/luyaz/ship/prev/etc.init.d.u60-guard.prev-20000101-000000-st"
        printf 'new init\n' >"$_g"
        printf 'old init\n' >"$_sb/o"
        _om=$(md5_of "$_sb/o")
        printf 'brand new\n' >"$_sb/root/data/x/added.sh"
        case "$4" in
            gone) rm -rf "$_a" ;;                                  # between the two renames
            torn) printf 'x\n' >"$_a.prev-20000101-000000-st/extra" ;; # the .prev is not the old one
        esac
        printf 'v=%s\ntxn=20000101-000000-st\ncomp=st\nphase=%s\nboot_id=old-boot\nfile=%s|%s|0123456789abcdef0123456789abcdef\nfile=%s|-|0123456789abcdef0123456789abcdef\ndir=%s|%s|%s\nend=1\n' \
            "$3" "$2" "$_g" "$_om" "$_sb/root/data/x/added.sh" "$_a" "$_of" "${_nf:-0123456789abcdef0123456789abcdef}" >"$_sb/root/data/luyaz/ship/txn"
        echo new-boot >"$_sb/boot"
        (
            export U60R_ROOT="$_sb/root" U60R_BOOT_ID="$_sb/boot"
            unset U60R_DIR
            sh "$SELF"
        ) >/dev/null 2>&1
        _ph=$(sed -n 's/^phase=//p' "$_sb/root/data/luyaz/ship/txn")
        _ok=
        if [ "$6" = old ]; then
            [ "$(tree_fp "$_a")" = "$_of" ] && [ "$(cat "$_g")" = "old init" ] && [ ! -e "$_sb/root/data/x/added.sh" ] &&
                [ ! -e "$_a.rec-tmp" ] && [ ! -e "$_a.bad-20000101-000000-st" ] && _ok=1
        elif [ "$6" = dirnew ]; then
            [ "$(tree_fp "$_a")" = "$_nf" ] && [ ! -e "$_a.rec-tmp" ] && _ok=1
        else
            [ "$(cat "$_g")" = "new init" ] && [ -f "$_sb/root/data/x/added.sh" ] && [ "$(tree_fp "$_a")" = "$_nf" ] && _ok=1
        fi
        if [ "$_ph" = "$5" ] && [ -n "$_ok" ]; then
            _p=$((_p + 1))
            echo "  ok   $1"
        else
            _f=$((_f + 1))
            echo "  FAIL $1（phase $_ph）"
        fi
    }
    t2 "v=2 检查中断电 → 目录、/etc 启动脚本换回，新文件删掉" check 2 live rolledback old
    t2 "v=2 两次改名之间断电（没有正式目录）→ 换回" promote 2 gone rolledback old
    t2 "v=2 目录的 .prev 不对 → 目录不动，failed" check 2 torn failed dirnew
    t2 "v=1 的日志里有 dir= 和新文件 → 一律不动" check 1 live check new
    t2 "v=6 → 不动" check 6 live check new
    # v=3: the sentinel's init and rc.local
    t3() { # t3 <case> <log version> <expect phase> <expect: old|new>
        rm -rf "$_sb/root"
        _rc=$_sb/root/etc/rc.local
        _si=$_sb/root/etc/init.d/luyaz-sentinel
        mkdir -p "$_sb/root/data/luyaz/ship/prev" "${_si%/*}"
        printf 'old rc\n' >"$_sb/root/data/luyaz/ship/prev/etc.rc.local.prev-20000101-000000-st"
        printf 'new rc\n' >"$_rc"
        printf 'new init\n' >"$_si"
        printf 'old rc\n' >"$_sb/o"
        _om=$(md5_of "$_sb/o")
        printf 'v=%s\ntxn=20000101-000000-st\ncomp=sentinel\nphase=check\nboot_id=old-boot\nfile=%s|%s|0123456789abcdef0123456789abcdef\nfile=%s|-|0123456789abcdef0123456789abcdef\nend=1\n' \
            "$2" "$_rc" "$_om" "$_si" >"$_sb/root/data/luyaz/ship/txn"
        echo new-boot >"$_sb/boot"
        (
            export U60R_ROOT="$_sb/root" U60R_BOOT_ID="$_sb/boot"
            unset U60R_DIR
            sh "$SELF"
        ) >/dev/null 2>&1
        _rrc=$?
        _ph=$(sed -n 's/^phase=//p' "$_sb/root/data/luyaz/ship/txn")
        _ok=
        if [ "$4" = old ]; then
            [ "$(cat "$_rc")" = "old rc" ] && [ ! -e "$_si" ] && [ "$_rrc" = 10 ] && _ok=1
        else
            [ "$(cat "$_rc")" = "new rc" ] && [ -f "$_si" ] && [ "$_rrc" = 0 ] && _ok=1
        fi
        if [ "$_ph" = "$3" ] && [ -n "$_ok" ]; then
            _p=$((_p + 1))
            echo "  ok   $1"
        else
            _f=$((_f + 1))
            echo "  FAIL $1（phase $_ph）"
        fi
    }
    t3 "v=3 检查中断电 → rc.local 换回、新装的哨兵 init 删掉、返回 10" 3 rolledback old
    t3 "v=2 的日志里有 rc.local → 一律不动" 2 check new
    # v=4: luyaz-web's init (a new file, as the first scripts ship that carries it puts it)
    t4() { # t4 <case> <log version> <expect phase> <expect: gone|new> [init name]
        rm -rf "$_sb/root"
        _wi=$_sb/root/etc/init.d/${5:-luyaz-web}
        mkdir -p "$_sb/root/data/luyaz/ship/prev" "${_wi%/*}"
        printf 'new init\n' >"$_wi"
        printf 'v=%s\ntxn=20000101-000000-sc\ncomp=scripts\nphase=check\nboot_id=old-boot\nfile=%s|-|0123456789abcdef0123456789abcdef\nend=1\n' \
            "$2" "$_wi" >"$_sb/root/data/luyaz/ship/txn"
        echo new-boot >"$_sb/boot"
        (
            export U60R_ROOT="$_sb/root" U60R_BOOT_ID="$_sb/boot"
            unset U60R_DIR
            sh "$SELF"
        ) >/dev/null 2>&1
        _rrc=$?
        _ph=$(sed -n 's/^phase=//p' "$_sb/root/data/luyaz/ship/txn")
        _ok=
        if [ "$4" = gone ]; then
            [ ! -e "$_wi" ] && [ "$_rrc" = 0 ] && _ok=1
        else
            [ -f "$_wi" ] && [ "$_rrc" = 0 ] && _ok=1
        fi
        if [ "$_ph" = "$3" ] && [ -n "$_ok" ]; then
            _p=$((_p + 1))
            echo "  ok   $1"
        else
            _f=$((_f + 1))
            echo "  FAIL $1（phase $_ph）"
        fi
    }
    t4 "v=4 检查中断电 → 新装的 luyaz-web init 删掉" 4 rolledback gone
    t4 "v=3 的日志里有 luyaz-web 的 init → 一律不动" 3 check new
    t4 "v=5 检查中断电 → 新装的 luyaz-core init 删掉" 5 rolledback gone luyaz-core
    t4 "v=4 的日志里有 luyaz-core 的 init → 一律不动" 4 check new luyaz-core
    # 1209X-J1: boots (id state) and SAFE
    ts() { # ts <case> <boots file content or -> <reason code or -> <expect: SAFE|norm> <expect last state>
        rm -rf "$_sb/root"
        mkdir -p "$_sb/root/data/luyaz/safe" "$_sb/root/etc/config"
        [ "$2" = - ] || printf '%s' "$2" >"$_sb/root/data/luyaz/safe/boots"
        [ "$3" = - ] || printf "\toption reboot_reason_code '%s'\n" "$3" >"$_sb/root/etc/config/zwrt_zte_mc_tmp"
        echo bbbb-cccc >"$_sb/boot"
        (
            export U60R_ROOT="$_sb/root" U60R_BOOT_ID="$_sb/boot"
            unset U60R_DIR
            sh "$SELF"
        ) >/dev/null 2>&1
        _got=norm
        [ -e "$_sb/root/data/luyaz/SAFE" ] && _got=SAFE
        _last=$(tail -n 1 "$_sb/root/data/luyaz/safe/boots" 2>/dev/null)
        if [ "$_got" = "$4" ] && { [ "$5" = - ] || [ "$_last" = "bbbb-cccc $5" ]; }; then
            _p=$((_p + 1))
            echo "  ok   $1"
        else
            _f=$((_f + 1))
            echo "  FAIL $1（$_got，最后一行 “$_last”）"
        fi
    }
    ts "J1 前三次都短命 → SAFE" "a1 s${NL}a2 s${NL}a3 p${NL}" - SAFE -
    ts "J1 前两次短命 → 不进，本次记 p" "a1 ok${NL}a2 s${NL}a3 p${NL}" - norm p
    ts "J1 上次稳定过 → 计数清零" "a1 s${NL}a2 s${NL}a3 ok${NL}" - norm p
    ts "J1 原因码 1150 → 上一次不计" "a1 s${NL}a2 s${NL}a3 p${NL}" 1150 norm p
    ts "J1 原因码 1155 → 上一次不计" "a1 s${NL}a2 s${NL}a3 p${NL}" 1155 norm p
    ts "J1 坏的 boots 文件 → 忽略、照常开机" "zzz!!${NL}  ${NL}a b c d${NL}" - norm p
    ts "J1 没有 boots 文件 → 记第一行" - - norm p
    rm -rf "$_sb/root"
    mkdir -p "$_sb/root/data/luyaz"
    echo "manual" >"$_sb/root/data/luyaz/SAFE"
    echo bbbb-cccc >"$_sb/boot"
    ( export U60R_ROOT="$_sb/root" U60R_BOOT_ID="$_sb/boot"; unset U60R_DIR; sh "$SELF" ) >/dev/null 2>&1
    if [ -e "$_sb/root/data/luyaz/SAFE" ] && [ ! -e "$_sb/root/data/luyaz/safe/boots" ]; then
        _p=$((_p + 1)); echo "  ok   J1 机主放的 SAFE → 保留，不记 boots"
    else
        _f=$((_f + 1)); echo "  FAIL J1 机主放的 SAFE"
    fi
    rm -rf "$_sb"
    if [ $_f = 0 ]; then
        echo "selftest: PASS（$_p 项）"
        return 0
    fi
    echo "selftest: FAIL（$_f 项不过，$_p 项通过）"
    return 1
}

case "$1" in
    selftest) selftest ;;
    formats) echo "1 2 3 4 5" ;;
    auto-watch) echo 1 ;;
    safe-mode) echo 1 ;;
    tree-fp) tree_fp "$2" ;;
    stable-mark) safe_stable_mark "$2" ;;
    '')
        RC_CHANGED=
        recover
        boot_watch
        safe_check
        ai_gate_boot
        if [ -n "$RC_CHANGED" ]; then
            log "rc.local 已换回：返回 10，让正在跑的 rc.local 重新执行换回的那一份"
            exit 10
        fi
        ;;
    *)
        echo "usage: $0 [selftest|formats|tree-fp <dir>|stable-mark <boot_id>]" >&2
        exit 2
        ;;
esac
