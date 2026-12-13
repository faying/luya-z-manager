#!/bin/sh
# ─────────────────────────────────────────────────────────────────────────────
# Tests for 1209X-J1 global safe mode (luyaz-recover.sh safe_check + the inits' SAFE guard).
# Fake root under a temp dir; boots are driven by writing a boot id and running the script.
#
#   scripts/test/docker.sh        (runs every suite under scripts/test/)
# SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
# ─────────────────────────────────────────────────────────────────────────────
SCRIPTS=${SCRIPTS:-/scripts}
REC=$SCRIPTS/luyaz-recover.sh
PASS=0
FAIL=0
check() {
    _d=$1
    shift
    if eval "$@"; then PASS=$((PASS + 1)); echo "  ok   $_d"; else FAIL=$((FAIL + 1)); echo "  FAIL $_d  [$*]"; fi
}
md5() { md5sum "$1" 2>/dev/null | cut -d' ' -f1; }

W=data/luyaz/ship
setup() {
    T=$(mktemp -d)
    R=$T/root
    mkdir -p "$R/data/luyaz/ship" "$R/data/luyaz/core" "$R/etc/config" "$R/data/p"
    export U60R_ROOT=$R U60R_BOOT_ID=$T/boot
    unset U60R_DIR U60R_SYNC U60R_BG U60R_STABLE_SECS
    N=0
    SAFE=$R/data/luyaz/SAFE
    BOOTS=$R/data/luyaz/safe/boots
}
boot() { # boot [reason code]: one more boot (a new id), the reason the firmware gives for it
    N=$((N + 1))
    echo "ab-$N" >"$T/boot"
    if [ -n "$1" ]; then
        printf "\toption reboot_reason_code '%s'\n" "$1" >"$R/etc/config/zwrt_zte_mc_tmp"
    else
        rm -f "$R/etc/config/zwrt_zte_mc_tmp"
    fi
    sh "$REC" >/dev/null 2>&1
    RC=$?
}
boots() { _i=0; while [ "$_i" -lt "$1" ]; do _i=$((_i + 1)); boot "$2"; done; }
stable() { sh "$REC" stable-mark "$(cat "$T/boot")"; }
is_safe() { [ -e "$SAFE" ]; }

# ── the breaker ──
setup
boots 3
check "3 short boots: not yet" '! is_safe && [ $RC = 0 ]'
boot
check "4th boot after 3 short lives: SAFE, exit 0 (rc.local goes on)" 'is_safe && [ $RC = 0 ] && grep -q "连续 3 次" "$SAFE"'
check "SAFE: boots forgotten" '[ ! -e "$BOOTS" ]'
boots 3
check "SAFE stays while it exists, no counting" 'is_safe && [ ! -e "$BOOTS" ]'
rm -f "$SAFE"
boots 2
check "owner deleted SAFE: NORMAL, count starts again (not straight back)" '! is_safe'
boot
check "owner deleted SAFE: 3 more short lives needed" '! is_safe'
rm -rf "$T"

setup
boots 2
stable
boots 3
check "a boot that lived 10 min resets the count" '! is_safe'
rm -rf "$T"

setup
boots 2
boot
stable
boot
check "stable-mark marks only that boot's line ok" 'grep -q "^ab-3 ok$" "$BOOTS" && tail -n 1 "$BOOTS" | grep -q "^ab-4 p$"'
rm -rf "$T"

# ── what does not count ──
for code in 1150 1152 1112 1155 1185; do
    setup
    boots 2
    boot $code
    boot $code
    boot $code
    boot $code
    check "reason $code: short lives before it are not counted" '! is_safe'
    rm -rf "$T"
done
setup
boots 2
boot 1177
boot 1177
check "an other reason code counts" 'is_safe'
rm -rf "$T"

setup
boots 2
echo "ab-2 100 web" >"$R/data/luyaz/core/planned-reboot"
boot
boot
check "planned mark: excuses the one boot after it only" '! is_safe'
boot
check "planned mark the core never cleared: the next ones count" 'is_safe'
rm -rf "$T"

# ── boot_watch ──
watch_setup() {
    mkdir -p "$R/$W/watch"
    echo "/data/luyaz/ship/watch" >"$R/data/luyaz/luyaz-sentinel"
    printf 'old prog\n' >"$T/o1"
    printf 'new prog\n' >"$T/n1"
    O1=$(md5 "$T/o1") N1=$(md5 "$T/n1")
    P1=$R/data/p/prog
    cp "$T/n1" "$P1"
    cp "$T/o1" "$P1.prev-$TXN"
    printf 'v=1\ntxn=%s\ncomp=core\ncommit=abcdef1\nphase=done\nreason=\nboot_id=aaaa-1111\nmac_time=1790000000\nact_boot=aaaa-1111\nact_uptime=5\nwatch=1\nfile=%s|%s|%s\nend=1\n' \
        "$TXN" "$P1" "$O1" "$N1" >"$R/$W/watch/$TXN"
    cp "$R/$W/watch/$TXN" "$R/$W/txn"
    printf '{"v":1,"kind":"kit","comp":"core","commit":"1234567","format":3}\n' >"$R/$W/manifest.jsonl"
}
TXN=20260930-120000-core

setup
watch_setup
boots 3
check "boot_watch rolls back on the 3rd boot" '[ "$(md5 "$P1")" = "$O1" ]'
check "that boot's predecessor is not counted (w)" 'grep -q " w$" "$BOOTS" && ! is_safe'
boot
check "after the rollback: 1 more short life, still NORMAL" '! is_safe'
boot
check "after the rollback the counting goes on and the build still loops: SAFE" 'is_safe'
rm -rf "$T"

# boot_watch and the planned mark in the same boot: both read it (boot_exempt is cached),
# neither may eat it before the other
setup
watch_setup
boots 2
echo "ab-2 100 web" >"$R/data/luyaz/core/planned-reboot"
boot
check "watch + planned in one boot: no rollback for an asked boot" '[ "$(md5 "$P1")" = "$N1" ]'
check "watch + planned in one boot: its predecessor is excused (x), no SAFE" 'grep -q "^ab-2 x$" "$BOOTS" && ! is_safe'
boot
check "watch + planned: the next unasked boot rolls back (w), still NORMAL" '[ "$(md5 "$P1")" = "$O1" ] && grep -q "^ab-3 w$" "$BOOTS" && ! is_safe'
rm -rf "$T"

# a rollback that cannot finish (the .prev is not the old program): phase=failed, no SAFE at once,
# the boot counts (s) and a loop that goes on reaches SAFE through the count
setup
watch_setup
printf 'not the old one\n' >"$P1.prev-$TXN"
boots 3
check "failed rollback: phase=failed, program left alone" 'grep -q "^phase=failed$" "$R/$W/txn" && [ "$(md5 "$P1")" = "$N1" ]'
check "failed rollback: not SAFE at once, its predecessor counted (s)" '! is_safe && grep -q "^ab-2 s$" "$BOOTS"'
boot
check "failed rollback, loop goes on: SAFE through the count" 'is_safe && grep -q "连续 3 次" "$SAFE"'
rm -rf "$T"

setup
watch_setup
printf 'a\nb\nc\n' >"$R/$W/watch-rolled"
boots 3
check "WATCH_MAX rollbacks used: SAFE at once, reason says so" 'is_safe && grep -q "自动退回 3 个版本" "$SAFE"'
rm -rf "$T"

# ── owner's switch, bad files, killed runs ──
setup
mkdir -p "$R/data/luyaz"
echo "manual" >"$SAFE"
boots 5
check "manual SAFE: kept, nothing counted" 'is_safe && [ "$(cat "$SAFE")" = manual ] && [ ! -e "$BOOTS" ]'
rm -f "$SAFE"
boot
check "manual SAFE removed: NORMAL, this boot recorded" '! is_safe && grep -q "^ab-6 p$" "$BOOTS"'
rm -rf "$T"

setup
mkdir -p "$R/data/luyaz/safe"
printf 'x\n\377\376 junk\nab-1 s extra\n\n ab-9 q\n' >"$BOOTS"
boot
check "garbage in boots: ignored, boot goes on, only this boot recorded" '[ $RC = 0 ] && ! is_safe && [ "$(cat "$BOOTS")" = "ab-1 p" ]'
rm -rf "$T"

setup
mkdir -p "$R/data/luyaz/safe/boots"
boot
check "boots is a directory: no hang, exit 0, no SAFE" '[ $RC = 0 ] && ! is_safe'
rm -rf "$T"

setup
mkdir -p "$R/data/luyaz/safe"
printf 'half written garbage' >"$BOOTS.rec-tmp"
boots 2
check "a stray temp file from a killed run does not matter" '[ $RC = 0 ] && ! is_safe && grep -q "^ab-2 p$" "$BOOTS"'
boot
boot
check "…and counting is the same as without it" 'is_safe'
rm -rf "$T"

setup
boot
cp "$BOOTS" "$T/b1"
sh "$REC" >/dev/null 2>&1
check "same boot run twice (rc.local re-exec): one line" 'cmp -s "$BOOTS" "$T/b1"'
rm -rf "$T"

# the real background sleeper, a short time
setup
export U60R_BG=1 U60R_STABLE_SECS=1
boot
sleep 3
check "background sleeper marks the boot ok" 'grep -q "^ab-1 ok$" "$BOOTS"'
unset U60R_BG U60R_STABLE_SECS
rm -rf "$T"

# ── the inits ──
setup
for f in luyaz-core luyaz-web luyaz-phone luyaz-audio; do
    sed "s#/data/luyaz/SAFE#$T/SAFE#" "$SCRIPTS/$f.init" >"$T/$f.init"
done
# CHILL's init lives in the manager (scripts/chill/); docker.sh mounts it and sets CHILL_INIT
CHILL_INIT=${CHILL_INIT:-$SCRIPTS/../../scripts/chill/chill.init}
check "chill init found ($CHILL_INIT)" '[ -s "$CHILL_INIT" ]'
sed "s#/data/luyaz/SAFE#$T/SAFE#" "$CHILL_INIT" >"$T/chill.init" 2>/dev/null
for f in luyaz-core luyaz-web luyaz-phone luyaz-audio chill; do
    [ -s "$T/$f.init" ] || continue
    out=$(
        procd_open_instance() { echo opened; }
        procd_set_param() { :; }
        procd_close_instance() { :; }
        procd_append_param() { :; }
        . "$T/$f.init" >/dev/null 2>&1
        BIN=/nonexistent PROG=/nonexistent
        : >"$T/SAFE"
        start_service 2>&1
        echo "rc=$?"
    )
    check "$f init: SAFE exists → start_service returns 0 before anything else" '[ "$out" = "rc=0" ]'
    # the first statement (comments skipped); chill's opens an if: in safe mode it first puts an
    # orphaned DNS back (1212-D2), then returns
    _g=$(sed -n "/^start_service() {/,/^}/p" "$T/$f.init" | sed -n '2,$p' | grep -v '^ *#' | head -n 1)
    check "$f init: guard is the first statement of start_service" '[ "$_g" = "    [ -e $T/SAFE ] && return 0" ] || [ "$_g" = "    if [ -e $T/SAFE ]; then" ]'
done
rm -rf "$T"

echo "luyaz-safe-mode: $PASS passed, $FAIL failed"
[ "$FAIL" = 0 ]
