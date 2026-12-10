#!/bin/sh
# ─────────────────────────────────────────────────────────────────────────────
# Offline test of the kit keeping the previous programs on a re-install and going
# back to them when the new ones fail their checks (onboard/device/install.sh
# prev_keep / prev_restore / admin_back / ui_back / space_check;
# docs/research/ext-1208-sadykov-manager-132.md 1208-K1).
#
# The real do_admin / do_ui run against the real paths (/data/luyaz, /etc/init.d),
# so this only runs inside a throwaway container; it refuses anywhere else:
#
#   docker run --rm -v "$PWD/onboard":/onboard:ro u60-device-busybox:20260928 \
#       sh /onboard/test/kit-prev.sh
#
# The device side is faked: /etc/init.d/luyaz-web and luyaz-core copy the program
# they "start" into /tmp/fw/<name>.run unless its bytes say it crashes; pidof,
# web_code, web_verify and sentinel_start read those files. A program's bytes say
# what goes wrong with it: "crash" (does not run), "nohttp" (runs, :9090 does not
# answer), "noauth" (answers, login check fails).
# SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
# ─────────────────────────────────────────────────────────────────────────────
set -u
[ -f /.dockerenv ] || [ -n "${KIT_PREV_IN_CONTAINER:-}" ] || {
    echo "refusing: this test writes /data/luyaz and /etc/init.d; run it in the container (see the header)"
    exit 2
}
ONB=${ONB:-$(cd "$(dirname "$0")/.." && pwd)}
PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  ok   $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL $1"; [ -f /tmp/fw/out ] && sed 's/^/       | /' /tmp/fw/out | tail -n 8; }
check() { _d=$1; shift; if eval "$@"; then ok "$_d"; else bad "$_d  [$*]"; fi; }

K=/tmp/kit
W=/data/luyaz/luyaz-web
U=/data/luyaz/ui/luyaz-ui
SN=/data/luyaz/luyaz-sentinel
C=/data/luyaz/luyaz-core

reset() { # clean device, fake services, an empty kit
    rm -rf /data/luyaz /tmp/fw "$K"
    mkdir -p /data/luyaz/ui /tmp/fw "$K/device" "$K/payload/ui" /etc/init.d
    cp "$ONB/device/install.sh" "$K/device/"
    for s in luyaz-web luyaz-core; do
        cat >"/etc/init.d/$s" <<EOF
#!/bin/sh
b=\$( [ $s = luyaz-web ] && echo $W || echo $C )
case "\$1" in
    start) grep -q crash "\$b" 2>/dev/null || cp "\$b" /tmp/fw/$s.run ;;
    stop) rm -f /tmp/fw/$s.run ;;
esac
exit 0
EOF
        chmod 755 "/etc/init.d/$s"
    done
    printf '#!/bin/sh\nexit 0\n' >/etc/init.d/zte_topsw_devui
    chmod 755 /etc/init.d/zte_topsw_devui
    rm -f /etc/init.d/luyaz-sentinel
}

device() { # <web> <ui> <sentinel> <core>: what is installed now (empty = not there)
    [ -z "$1" ] || echo "$1" >"$W"
    [ -z "$2" ] || echo "$2" >"$U"
    [ -z "$3" ] || echo "$3" >"$SN"
    [ -z "$4" ] || echo "$4" >"$C"
    echo pw >/data/luyaz/web.env
}

kit() { # <web> <ui> <sentinel> <core>: what the kit carries
    echo "$1" >"$K/payload/luyaz-web"
    echo "$2" >"$K/payload/ui/luyaz-ui"
    echo "$3" >"$K/payload/luyaz-sentinel"
    echo "$4" >"$K/payload/ui/luyaz-core"
}

run() { # <component>; env FAULT=keep|back for injected failures
    (
        KIT_LIB_ONLY=1
        export KIT_LIB_ONLY
        . "$K/device/install.sh"
        KIT=$K P=$K/payload
        install_scripts() { :; }
        rc_add() { :; }
        rc_owner() { :; }
        kit_record() { echo "$1" >>/tmp/fw/recorded; }
        sleep() { :; }
        netstat() { :; }
        killall() { rm -f /tmp/fw/luyaz-ui.run /tmp/fw/luyaz-core.run; }
        pidof() { [ -f "/tmp/fw/$1.run" ] && echo 1; }
        svc_running() { [ "$1" = luyaz-sentinel ] || [ -f "/tmp/fw/$1.run" ]; }
        web_code() { if [ -f /tmp/fw/luyaz-web.run ] && ! grep -q nohttp /tmp/fw/luyaz-web.run; then echo 200; else echo 000; fi; }
        web_verify() { ! grep -q noauth /tmp/fw/luyaz-web.run; }
        sentinel_start() { if grep -q crash "$1"; then rm -f /tmp/fw/luyaz-ui.run; else cp "$1" /tmp/fw/luyaz-ui.run; fi; }
        case "${FAULT:-}" in
            keep) cp() { case "$*" in *.prev-kit.tmp) return 1 ;; esac; command cp "$@"; } ;;
            back) mv() { case "$*" in *.kit-back*) exit 137 ;; esac; command mv "$@"; } ;;
        esac
        case "$1" in admin) do_admin ;; ui) do_ui ;; esac
        exit 0   # die exits 1 before this; do_ui's last test can leave 1 behind
    ) >/tmp/fw/out 2>&1
    RC=$?
}

is() { grep -qx "$2" "$1" 2>/dev/null; }      # file holds exactly this line
none() { ! ls "$@" >/dev/null 2>&1; }          # none of these exist

echo "== kit: previous programs on a re-install =="

# ── admin ──
reset; device v1 "" "" ""; kit v2 x x x; run admin
check "admin: good update → new web, no .prev-kit" '[ $RC = 0 ] && is $W v2 && none $W.prev-kit && is /tmp/fw/luyaz-web.run v2'

for f in crash nohttp noauth; do
    reset; device v1 "" "" ""; kit "v2 $f" x x x; run admin
    check "admin: new web $f → back to v1, running, no .prev-kit, error says so" \
        '[ $RC != 0 ] && is $W v1 && is /tmp/fw/luyaz-web.run v1 && none $W.prev-kit && grep -q "已换回" /tmp/fw/out && ! grep -qx lweb /tmp/fw/recorded 2>/dev/null'
done

reset; device "v1 nohttp" "" "" ""; kit "v2 nohttp" x x x; run admin
check "admin: old web also broken → error, .prev-kit kept" '[ $RC != 0 ] && is $W "v1 nohttp" && is $W.prev-kit "v1 nohttp" && grep -q "换回旧版之后" /tmp/fw/out'

reset; device "" "" "" ""; kit "v2 noauth" x x x; run admin
check "admin: first install fails → error as before, nothing kept" '[ $RC != 0 ] && is $W "v2 noauth" && none $W.prev-kit && ! grep -q "换回" /tmp/fw/out'

reset; device v1 "" "" ""; echo v0 >"$W.prev-kit"; kit "v2 crash" x x x; run admin
check "admin: leftover .prev-kit from an interrupted run wins (it is the pre-kit version)" '[ $RC != 0 ] && is $W v0'
reset; device v1 "" "" ""; echo v0 >"$W.prev-kit"; kit v2 x x x; run admin
check "admin: leftover .prev-kit, good update → dropped" '[ $RC = 0 ] && is $W v2 && none $W.prev-kit'

reset; device v1 "" "" ""; kit v2 x x x; FAULT=keep run admin
check "admin: cannot keep the old one → stops, nothing replaced" '[ $RC != 0 ] && is $W v1 && none $W.prev-kit $W.prev-kit.tmp && grep -q "留不下旧版" /tmp/fw/out'

reset; device v1 "" "" ""; kit "v2 crash" x x x; FAULT=back run admin
check "admin: killed while going back → .prev-kit still v1" '[ $RC != 0 ] && is $W.prev-kit v1'
run admin
check "admin: … same kit again → back to v1" '[ $RC != 0 ] && is $W v1 && none $W.prev-kit'

# ── ui ──
reset; device "" u1 s1 c1; kit x u2 s2 c2; run ui
check "ui: good update → all new, no .prev-kit" '[ $RC = 0 ] && is $U u2 && is $SN s2 && is $C c2 && none $U.prev-kit $SN.prev-kit $C.prev-kit'

reset; device "" u1 s1 c1; kit x "u2 crash" s2 c2; run ui
check "ui: new UI crashes → UI, sentinel, core all back, running" \
    '[ $RC != 0 ] && is $U u1 && is $SN s1 && is $C c1 && is /tmp/fw/luyaz-ui.run u1 && is /tmp/fw/luyaz-core.run c1 && none $U.prev-kit && grep -q "已换回" /tmp/fw/out'

reset; device "" u1 s1 c1; kit x u2 s2 "c2 crash"; run ui
check "ui: new core does not start on a re-install → all back" '[ $RC != 0 ] && is $C c1 && is $U u1 && is /tmp/fw/luyaz-core.run c1'

reset; device "" "" "" ""; kit x u2 s2 "c2 crash"; run ui
check "ui: first install, core does not start → warning only, as before" '[ $RC = 0 ] && is $C "c2 crash" && grep -q "核心 luyaz-core 没起来" /tmp/fw/out && none $C.prev-kit'

reset; device "" "" "" ""; kit x "u2 crash" s2 c2; run ui
check "ui: first install, UI crashes → error as before" '[ $RC != 0 ] && ! grep -q "换回" /tmp/fw/out'

# ── space ──
reset; device v1 u1 s1 c1
dd if=/dev/zero of="$C" bs=1024 count=4096 2>/dev/null
kit v2 u2 s2 c2
_pay=$(du -sk "$K/payload" | awk '{print $1}')
(
    KIT_LIB_ONLY=1 KIT_DF_DATA=$((_pay + 16384 + 2048)) KIT_DF_ETC=99999 KIT_STATE=/tmp/fw/state COMPONENTS="ui"
    export KIT_LIB_ONLY KIT_DF_DATA KIT_DF_ETC KIT_STATE
    mkdir -p /tmp/fw/state; echo x >/tmp/fw/state/progress
    . "$K/device/install.sh"; KIT=$K P=$K/payload
    space_check; echo PASSED
) >/tmp/fw/out 2>&1
check "space: the old 4 MB core counts → refused before writing" '! grep -q PASSED /tmp/fw/out && grep -q "旧版程序" /tmp/fw/out'
(
    KIT_LIB_ONLY=1 KIT_DF_DATA=$((_pay + 16384 + 2048)) KIT_DF_ETC=99999 KIT_STATE=/tmp/fw/state COMPONENTS="chill"
    export KIT_LIB_ONLY KIT_DF_DATA KIT_DF_ETC KIT_STATE
    . "$K/device/install.sh"; KIT=$K P=$K/payload
    space_check; echo PASSED
) >/tmp/fw/out 2>&1
check "space: only chill picked → old programs not counted" 'grep -q PASSED /tmp/fw/out'

echo "kit-prev: $PASS passed, $FAIL failed"
[ "$FAIL" = 0 ]
