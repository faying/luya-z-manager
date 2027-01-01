#!/bin/sh
# adblock.sh — whole-home ad blocking at the router's DNS (manager docs/research/ext-1220-adblock.md).
#
#   sh adblock.sh status                 key=value lines: what is wanted and what is in place
#   sh adblock.sh apply                  make the running dnsmasq / nft match what the state files say
#   sh adblock.sh on | off               the switch (state file /data/luyaz/adblock/on), then apply
#   sh adblock.sh pause <seconds>        stop blocking until now+seconds, then apply (the core resumes it)
#   sh adblock.sh resume                 end a pause now
#   sh adblock.sh allow-set              stdin = the owner's extra allow-list (one domain per line)
#   sh adblock.sh update [force]         pull the two rule lists, sanitise, replace /data/.../rules.conf
#   sh adblock.sh teardown               take the running pieces out whatever the state files say (SAFE)
#   sh adblock.sh sanitize               stdin = a list in `address=/d/` or `local=/d/` form -> stdout
#
# What it owns (nothing else is touched):
#   /tmp/dnsmasq.d/luyaz-adblock.conf        address=/domain/ lines  (RAM: rebuilt from /data after a boot)
#   /tmp/dnsmasq.d/luyaz-adblock-allow.conf  server=/domain/#  lines (the allow-list wins over address=)
#   nft table `ip luyaz_adblock`             prerouting only: br-lan, dport 53, not for this router -> redirect
#                                            to the local dnsmasq. NEVER an output hook (it would catch dnsmasq's
#                                            own upstream queries and loop). IPv4 only: dnsmasq listens on
#                                            192.168.0.1 only, an IPv6 redirect would send queries nowhere.
#
# conf-dir files are root's dnsmasq configuration. Nothing fetched is copied: `sanitize` keeps only
# strictly-valid domain names and the files are written from those, never from the download itself.
# dnsmasq only re-reads conf-dir on restart (reload does not): every change that matters is a restart,
# taken under the same lock chill.sh's dnsmasq_restart takes, so the two never restart it at once.
#
# Device facts this is written around: busybox ash exits the whole shell on a bad number in $(( ))
# (every number is checked first); busybox awk drops `x = c ? a : b` (no ?: outside parentheses);
# flock has no -w; /tmp is RAM; the clock is local time labelled UTC (all times here are `date +%s`).
# SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
set -u

ADB_DIR=${ADB_DIR:-/data/luyaz/adblock}
CONF_DIR=${ADB_CONF_DIR:-/tmp/dnsmasq.d}
RULES_OUT=$CONF_DIR/luyaz-adblock.conf
ALLOW_OUT=$CONF_DIR/luyaz-adblock-allow.conf
# not a .conf name dnsmasq should read: kept beside the lock in RAM
STAMP=${ADB_STAMP:-${ADB_LOCK:-/tmp/adblock.lock}.stamp}
ON_FLAG=$ADB_DIR/on
PAUSE_FILE=$ADB_DIR/pause
RULES=$ADB_DIR/rules.conf
META=$ADB_DIR/meta
FAIL_FILE=$ADB_DIR/fetch.fail
ALLOW_USER=$ADB_DIR/allow.txt
LAST_ERR=$ADB_DIR/last.err
SAFE_FLAG=${ADB_SAFE:-/data/luyaz/SAFE}
LOCK=${ADB_LOCK:-/tmp/adblock.lock}
UPD_LOCK=${ADB_UPD_LOCK:-/tmp/adblock.update.lock}
# the one dnsmasq restart lock: chill.sh's dnsmasq_restart takes the same file
RESTART_LOCK=${DNSMASQ_RESTART_LOCK:-/tmp/dnsmasq.restart.lock}
DNSMASQ_INIT=${DNSMASQ_INIT:-/etc/init.d/dnsmasq}
DNSMASQ_BIN=${DNSMASQ_BIN:-dnsmasq}
DNSMASQ_RUN=${DNSMASQ_RUN:-/var/etc/dnsmasq.conf.lan_dns}
NFT=${ADB_NFT:-nft}
TABLE=luyaz_adblock
LAN_IF=${ADB_LAN_IF:-br-lan}
CURL=${ADB_CURL:-/usr/bin/curl}
CHILL_STATE=${ADB_CHILL_STATE:-/tmp/chill.state}
PROXY=${ADB_PROXY:-http://127.0.0.1:7894}
URL_ANTIAD=${ADB_URL_ANTIAD:-https://raw.githubusercontent.com/privacy-protection-tools/anti-AD/master/adblock-for-dnsmasq.conf}
URL_HAGEZI=${ADB_URL_HAGEZI:-https://raw.githubusercontent.com/hagezi/dns-blocklists/main/dnsmasq/light.txt}
MIN_RULES=${ADB_MIN_RULES:-50000}
MAX_RULES=${ADB_MAX_RULES:-400000}
WEEK=604800

# never blocked, whatever the lists say: work VPN / SSO, Apple sign-in and push, Teams telemetry,
# Tailscale, and the hosts this kit itself talks to (Apple push, the SMS forwarder's Telegram)
DEFAULT_ALLOW="okta.com oktapreview.com okta-emea.com oktacdn.com
tailscale.com tailscale.io ts.net
push.apple.com appleid.apple.com idmsa.apple.com gsa.apple.com ess.apple.com icloud.com icloud-content.com apple-cloudkit.com
login.microsoftonline.com corp.sts.microsoft.com browser.pipe.aria.microsoft.com
api.push.apple.com api.sandbox.push.apple.com api.telegram.org"

say() { echo "adblock: $*"; }
now() { date +%s; }
num() { case "${1:-}" in '' | *[!0-9]*) return 1 ;; esac; return 0; }
# a number, or 0
n0() { if num "${1:-}"; then echo "$1"; else echo 0; fi; }

# CHILL's AI gate blocks its domains with address= lines; a server=/d/# for a name at or under one of
# them would open a hole in it, so those never reach the allow file. Same list as chill.sh's.
AI_LIST=${ADB_AI_LIST:-/data/chill/ruleset/ai_domain.list}
AI_FALLBACK="openai.com chatgpt.com oaistatic.com oaiusercontent.com sora.com anthropic.com claude.ai claude.com gemini.google.com aistudio.google.com generativelanguage.googleapis.com perplexity.ai x.ai grok.com"

# one domain name per line in, only strictly valid ones out (lower-case, at most 253 bytes, labels of
# 1-63, a letter-led last label so an IPv4 address never passes)
DOMAIN_RE='^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]([a-z0-9-]{0,61}[a-z0-9])?$'
valid_domains() {
    tr 'A-Z' 'a-z' | awk 'length($0) <= 253' | grep -E "$DOMAIN_RE"
}

# A downloaded list in, `address=/domain/` lines out. Only the two shapes `address=/d/` and `local=/d/`
# are read (nothing after the closing slash: `address=/x/1.2.3.4`, `server=/x/1.1.1.1`, `dhcp-script=…`,
# `conf-file=…` and every other directive are dropped); a line over 300 bytes is dropped unread; a
# trailing CR (a CRLF file) is ignored, a CR anywhere else makes the name invalid. The output is built
# from the validated domain, never from the input line.
sanitize() {
    awk 'length($0) <= 300 { sub(/\r$/, ""); print }' |
        sed -n -e 's|^address=/\([^/]*\)/$|\1|p' -e 's|^local=/\([^/]*\)/$|\1|p' |
        valid_domains | sort -u | sed 's|.*|address=/&/|'
}

# ---- state files ----
is_on() { [ -e "$ON_FLAG" ]; }
safe_on() { [ -e "$SAFE_FLAG" ]; }
pause_until() { _p=$(head -n 1 "$PAUSE_FILE" 2>/dev/null | tr -dc '0-9'); n0 "$_p"; }
# 0 = not paused; otherwise the epoch it ends
paused_until() {
    _u=$(pause_until)
    if [ "$_u" -gt "$(now)" ]; then echo "$_u"; else echo 0; fi
}
meta_get() { sed -n "s/^$1=\([0-9]*\)\$/\1/p" "$META" 2>/dev/null | head -n 1; }
rules_count() { [ -s "$RULES" ] && wc -l <"$RULES" | tr -d ' ' || echo 0; }

# off | safe | paused | norules | active — what the state files ask for right now
want_state() {
    if [ "${ADB_FORCE_OFF:-0}" = 1 ] || safe_on; then echo safe; return; fi
    is_on || { echo off; return; }
    [ "$(paused_until)" -gt 0 ] && { echo paused; return; }
    [ -s "$RULES" ] || { echo norules; return; }
    echo active
}

lan_ip() { ip -4 -o addr show dev "$LAN_IF" 2>/dev/null | awk '{ split($4, a, "/"); print a[1]; exit }'; }
nft_present() { "$NFT" list table ip "$TABLE" >/dev/null 2>&1; }

lock_run() { # lock_run <fn…>: run it with $LOCK held (flock has no -w: it waits, the holder is short)
    if command -v flock >/dev/null 2>&1; then
        ( flock -x 9 || true; "$@" ) 9>"$LOCK"
    else
        "$@"
    fi
}

# restart dnsmasq under the shared restart lock; the lock's fd is closed for the child
dnsmasq_restart() {
    if command -v flock >/dev/null 2>&1; then
        ( flock -x 8 || true; "$DNSMASQ_INIT" restart 7>&- 8>&- 9>&- >/dev/null 2>&1 ) 8>"$RESTART_LOCK"
    else
        "$DNSMASQ_INIT" restart >/dev/null 2>&1
    fi
}
# dnsmasq answers on the LAN address (not 127.0.0.1: with CHILL running that is mihomo). The name
# asked is the first blocked one, answered by dnsmasq itself with no upstream; any answer counts.
# Without dig there is no way to tell, so a running process is taken as enough.
dns_answers() {
    command -v dig >/dev/null 2>&1 || return 0
    _ip=$(lan_ip)
    case "$_ip" in '' | *[!0-9.]*) return 0 ;; esac
    _d=$(sed -n '1s|^address=/\([^/]*\)/$|\1|p' "$RULES_OUT" 2>/dev/null)
    dig @"$_ip" "${_d:-localhost}" +time=1 +tries=1 2>/dev/null | grep -q 'status:'
}
# right after a restart the process is there seconds before it answers (12-21, main device: 1-6 s):
# wait for an answer so the redirect never points at a dnsmasq that is still starting
dnsmasq_alive() {
    _i=0
    while [ "$_i" -lt 10 ]; do
        if [ -n "${ADB_ALIVE_CMD:-}" ]; then eval "$ADB_ALIVE_CMD" && return 0
        elif pidof dnsmasq >/dev/null 2>&1 && dns_answers; then return 0; fi
        sleep 1
        _i=$((_i + 1))
    done
    return 1
}
# the conf-dir as it will be, checked by dnsmasq itself before anything restarts it
dnsmasq_syntax_ok() {
    command -v "$DNSMASQ_BIN" >/dev/null 2>&1 || return 0
    [ -r "$DNSMASQ_RUN" ] || return 0
    "$DNSMASQ_BIN" --test -C "$DNSMASQ_RUN" >/dev/null 2>&1
}

allow_domains() {
    { for _d in $DEFAULT_ALLOW; do echo "$_d"; done; [ -r "$ALLOW_USER" ] && tr -d '\r' <"$ALLOW_USER"; } | valid_domains | sort -u
}
ai_domains() {
    { cat "$AI_LIST" 2>/dev/null; for _d in $AI_FALLBACK; do echo "$_d"; done; } | tr -d '\r' | sed 's/^+\.//'
}
# drop_under <file of domains> <prefix> <suffix>: lines of stdin whose domain (between prefix and
# suffix) is that file's domain or a name under one are dropped
drop_under() {
    awk -v f="$1" -v p="$2" -v q="$3" '
        BEGIN { while ((getline d < f) > 0) a[d] = 1 }
        {
            s = substr($0, length(p) + 1, length($0) - length(p) - length(q))
            while (1) {
                if (s in a) next
                i = index(s, ".")
                if (!i) break
                s = substr(s, i + 1)
            }
            print
        }'
}

nft_script() { # nft_script <lan ip>
    cat <<EOF
table ip $TABLE
delete table ip $TABLE
table ip $TABLE {
  chain prerouting {
    type nat hook prerouting priority -105; policy accept;
    iifname "$LAN_IF" ip daddr != $1 udp dport 53 redirect to :53
    iifname "$LAN_IF" ip daddr != $1 tcp dport 53 redirect to :53
  }
}
EOF
}
nft_install() {
    _ip=$(lan_ip)
    case "$_ip" in '' | *[!0-9.]*) say "no IPv4 on $LAN_IF: not forcing DNS"; return 1 ;; esac
    nft_script "$_ip" | "$NFT" -f - 2>/dev/null
}
nft_remove() { nft_present || return 0; "$NFT" delete table ip "$TABLE" 2>/dev/null; return 0; }

# $2 -> $1 only when different; 0 = changed, 1 = same
put_file() {
    if [ -e "$1" ] && cmp -s "$2" "$1"; then return 1; fi
    mkdir -p "$(dirname "$1")" 2>/dev/null
    # a dot name: dnsmasq skips it, so a copy cut short by a kill or a restart is never loaded
    _pt=$(dirname "$1")/.${1##*/}.tmp
    cp "$2" "$_pt" 2>/dev/null && mv "$_pt" "$1"
}

# a file's checksum, or nothing
fsum() {
    if command -v md5sum >/dev/null 2>&1; then md5sum <"$1" 2>/dev/null | cut -d' ' -f1
    elif command -v cksum >/dev/null 2>&1; then cksum <"$1" 2>/dev/null | cut -d' ' -f1; fi
}

# build $RULES_OUT and $ALLOW_OUT; 0 = something changed
write_conf() {
    _t=$CONF_DIR/.luyaz-adblock.$$
    _ch=1
    allow_domains >"$_t.names"
    ai_domains >"$_t.ai"
    drop_under "$_t.ai" "" "" <"$_t.names" | sed 's|.*|server=/&/#|' >"$_t.allow"
    put_file "$ALLOW_OUT" "$_t.allow" && _ch=0
    # filtering 170k lines costs CPU: only when the list or the allow-list changed
    # busybox on the device has md5sum but no cksum; a sum that cannot be taken never matches
    _s1=$(fsum "$RULES")
    _s2=$(fsum "$_t.names")
    _sum="$_s1 $_s2"
    if [ ! -e "$RULES_OUT" ] || [ -z "$_s1" ] || [ -z "$_s2" ] || [ "$(cat "$STAMP" 2>/dev/null)" != "$_sum" ]; then
        # an allowed name and everything under it leaves the list: server=/d/# alone does not beat
        # address= for the same name or a longer one
        drop_under "$_t.names" "address=/" "/" <"$RULES" >"$_t.rules"
        put_file "$RULES_OUT" "$_t.rules" && _ch=0
        printf '%s\n' "$_sum" >"$STAMP"
    fi
    rm -f "$_t.names" "$_t.ai" "$_t.allow" "$_t.rules"
    return $_ch
}
# redirect off first: a failure never leaves the LAN's DNS sent to a resolver in an unknown state
give_up() {
    nft_remove
    rm -f "$RULES_OUT" "$ALLOW_OUT" "$STAMP"
    echo "$1" >"$LAST_ERR"
}

apply_locked() {
    _st=$(want_state)
    _changed=0
    # what a killed run left behind (dot names, never read by dnsmasq; this is for the RAM they take)
    rm -f "$CONF_DIR"/.luyaz-adblock* 2>/dev/null
    if [ "$_st" = active ]; then
        mkdir -p "$CONF_DIR" 2>/dev/null
        write_conf && _changed=1
        if [ "$_changed" = 1 ]; then
            if ! dnsmasq_syntax_ok; then
                give_up "dnsmasq refused the rule files"
                say "dnsmasq --test refused the rule files: taken out again"
                return 1
            fi
            dnsmasq_restart
            if ! dnsmasq_alive; then
                give_up "dnsmasq did not come back with the rules"
                dnsmasq_restart
                say "dnsmasq did not come back: rules taken out"
                return 1
            fi
        fi
        rm -f "$LAST_ERR"
        # DNS first, redirect second: nothing is sent to a dnsmasq that has not loaded the rules
        # a kernel that refuses the nat chain must not read as "ad blocking failed": it is on, only
        # devices with their own DNS server are not caught (status says nft=0 and why)
        nft_present || nft_install || { echo "could not force DNS (nft)" >"$LAST_ERR"; say "could not force DNS (nft)"; }
    else
        # redirect first, files second
        nft_remove
        [ -e "$RULES_OUT" ] && { rm -f "$RULES_OUT"; _changed=1; }
        [ -e "$ALLOW_OUT" ] && { rm -f "$ALLOW_OUT"; _changed=1; }
        rm -f "$STAMP"
        [ "$_changed" = 1 ] && dnsmasq_restart
        # an ended pause goes away with the apply that noticed it
        _u=$(pause_until)
        if [ "$_u" -gt 0 ] && [ "$_u" -le "$(now)" ]; then rm -f "$PAUSE_FILE"; fi
    fi
    return 0
}
# an expired pause is not a pause: drop the file, then apply
apply() {
    _u=$(pause_until)
    if [ "$_u" -gt 0 ] && [ "$_u" -le "$(now)" ]; then rm -f "$PAUSE_FILE"; fi
    lock_run apply_locked
}

status() {
    _st=$(want_state)
    echo "state=$_st"
    echo "on=$(is_on && echo 1 || echo 0)"
    echo "pause_until=$(paused_until)"
    echo "rules=$(rules_count)"
    echo "updated=$(n0 "$(meta_get updated)")"
    echo "runtime=$([ -e "$RULES_OUT" ] && echo 1 || echo 0)"
    echo "nft=$(nft_present && echo 1 || echo 0)"
    _f=$(head -n 1 "$FAIL_FILE" 2>/dev/null)
    echo "fail=${_f:-0 0}"
    echo "err=$(head -n 1 "$LAST_ERR" 2>/dev/null | tr -d '\r=' | cut -c1-120)"
}

write_state() { # write_state <file> <text>: temp + mv
    mkdir -p "$ADB_DIR" 2>/dev/null
    printf '%s\n' "$2" >"$1.tmp" && mv "$1.tmp" "$1"
}

# ---- the rule lists ----
chill_running() { grep -q '"state":"running"' "$CHILL_STATE" 2>/dev/null; }

# fetch <url> <out>: through CHILL's local proxy while CHILL runs, else direct, never -k (this
# curl has the CA bundle). A failed proxied try is followed by one direct try, then it gives up.
fetch() {
    _co="-fsS --connect-timeout 15 --max-time 120 --retry 0 --proto =https --proto-redir =https -L --max-filesize 30000000"
    if chill_running; then
        # shellcheck disable=SC2086
        "$CURL" $_co -x "$PROXY" -o "$2" "$1" 2>/dev/null && return 0
    fi
    # shellcheck disable=SC2086
    "$CURL" $_co -o "$2" "$1" 2>/dev/null
}

fail_note() {
    _n=$(sed -n '2p' "$FAIL_FILE" 2>/dev/null | tr -dc '0-9')
    _n=$(n0 "$_n")
    _n=$((_n + 1))
    printf '%s\n%s\n' "$(now)" "$_n" >"$FAIL_FILE.tmp" && mv "$FAIL_FILE.tmp" "$FAIL_FILE"
    echo "$1" >"$LAST_ERR"
    say "$1"
}
# seconds still to wait after earlier failures: 30 min, 1 h, 2 h … at most a day
backoff_left() {
    _t=$(head -n 1 "$FAIL_FILE" 2>/dev/null | tr -dc '0-9')
    _n=$(sed -n '2p' "$FAIL_FILE" 2>/dev/null | tr -dc '0-9')
    _t=$(n0 "$_t")
    _n=$(n0 "$_n")
    [ "$_t" -gt 0 ] || { echo 0; return; }
    [ "$_n" -gt 6 ] && _n=6
    [ "$_n" -lt 1 ] && _n=1
    _w=1800
    _k=1
    while [ "$_k" -lt "$_n" ]; do _w=$((_w * 2)); _k=$((_k + 1)); done
    [ "$_w" -gt 86400 ] && _w=86400
    _left=$((_t + _w - $(now)))
    [ "$_left" -gt 0 ] && echo "$_left" || echo 0
}

update_locked() {
    _force=${1:-}
    safe_on && { say "SAFE is on: not fetching"; return 3; }
    is_on || { say "off: not fetching"; return 3; }
    if [ "$_force" != force ]; then
        _u=$(n0 "$(meta_get updated)")
        if [ -s "$RULES" ] && [ "$_u" -gt 0 ] && [ $(($(now) - _u)) -lt "$WEEK" ]; then
            say "rules are fresh"
            return 0
        fi
        _b=$(backoff_left)
        if [ "$_b" -gt 0 ]; then say "backing off after a failed fetch, ${_b}s left"; return 4; fi
    else
        # even a forced one is not a loop: one try a minute
        _t=$(n0 "$(head -n 1 "$FAIL_FILE" 2>/dev/null | tr -dc '0-9')")
        if [ "$_t" -gt 0 ] && [ $(($(now) - _t)) -lt 60 ]; then say "tried a moment ago"; return 4; fi
    fi
    _w=${ADB_TMP:-/tmp}/adblock.fetch.$$
    mkdir -p "$_w" 2>/dev/null || { fail_note "no scratch dir"; return 1; }
    if ! fetch "$URL_ANTIAD" "$_w/a.raw"; then rm -rf "$_w"; fail_note "anti-AD: download failed"; return 1; fi
    if ! fetch "$URL_HAGEZI" "$_w/b.raw"; then rm -rf "$_w"; fail_note "HaGeZi: download failed"; return 1; fi
    { sanitize <"$_w/a.raw"; sanitize <"$_w/b.raw"; } | sort -u >"$_w/all.conf"
    _c=$(wc -l <"$_w/all.conf" | tr -d ' ')
    _c=$(n0 "$_c")
    if [ "$_c" -lt "$MIN_RULES" ] || [ "$_c" -gt "$MAX_RULES" ]; then
        rm -rf "$_w"
        fail_note "rule count $_c is outside $MIN_RULES-$MAX_RULES: kept the old list"
        return 1
    fi
    mkdir -p "$ADB_DIR" 2>/dev/null
    if ! cp "$_w/all.conf" "$RULES.new" || ! mv "$RULES.new" "$RULES"; then
        rm -rf "$_w" "$RULES.new"
        fail_note "could not write the rule list"
        return 1
    fi
    rm -rf "$_w"
    printf 'updated=%s\ncount=%s\n' "$(now)" "$_c" >"$META.tmp" && mv "$META.tmp" "$META"
    rm -f "$FAIL_FILE" "$LAST_ERR"
    say "rules updated: $_c domains"
    lock_run apply_locked
}
update() {
    if command -v flock >/dev/null 2>&1; then
        ( flock -n 7 || { say "an update is already running"; exit 5; }; update_locked "${1:-}" ) 7>"$UPD_LOCK"
    else
        update_locked "${1:-}"
    fi
}

cmd=${1:-}
[ -n "${ADB_LIB_ONLY:-}" ] && return 0 2>/dev/null
case "$cmd" in
status) status ;;
apply) apply ;;
on) write_state "$ON_FLAG" 1; apply ;;
off) rm -f "$ON_FLAG" "$PAUSE_FILE"; apply ;;
pause)
    num "${2:-}" && [ "$2" -gt 0 ] && [ "$2" -le 172800 ] || { say "pause <seconds, 1-172800>"; exit 2; }
    is_on || { say "off: nothing to pause"; exit 3; }
    write_state "$PAUSE_FILE" "$(($(now) + $2))"
    apply
    ;;
resume) rm -f "$PAUSE_FILE"; apply ;;
allow-set)
    mkdir -p "$ADB_DIR" 2>/dev/null
    tr -d '\r' | valid_domains | sort -u >"$ALLOW_USER.tmp" && mv "$ALLOW_USER.tmp" "$ALLOW_USER"
    apply
    ;;
update) update "${2:-}" ;;
teardown) ADB_FORCE_OFF=1 apply ;;
sanitize) sanitize ;;
*) echo "usage: adblock.sh status|apply|on|off|pause <s>|resume|allow-set|update [force]|teardown|sanitize" >&2; exit 2 ;;
esac
