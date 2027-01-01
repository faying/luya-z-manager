#!/bin/sh
# adblock.sh on fake dnsmasq / nft / ip / curl: the sanitiser (hostile lines), apply / on / off / pause /
# resume / SAFE, the allow-list, the shared restart, the rule fetch (count window, backoff, off = no fetch).
# Runs on the Mac (dash / bash-as-sh) and in the busybox container (scripts/test/docker.sh):
#   sh touch-ui/scripts/test/adblock/run.sh
# SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

SCRIPTS=${SCRIPTS:-$(cd "$(dirname "$0")/../.." && pwd)}
AB=$SCRIPTS/adblock.sh
PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  ok   $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL $1"; }
check() { _d=$1; shift; if eval "$@"; then ok "$_d"; else bad "$_d  [$*]"; fi; }

T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/bin" "$T/adb" "$T/conf" "$T/tmp"
export ADB_DIR=$T/adb ADB_CONF_DIR=$T/conf ADB_SAFE=$T/SAFE ADB_LOCK=$T/lock ADB_UPD_LOCK=$T/ulock
export DNSMASQ_RESTART_LOCK=$T/rlock ADB_TMP=$T/tmp ADB_CHILL_STATE=$T/chill.state
export DNSMASQ_INIT=$T/bin/initd ADB_NFT=$T/bin/nft ADB_CURL=$T/bin/curl DNSMASQ_BIN=$T/bin/dnsmasq
export ADB_AI_LIST=$T/ai.list
export DNSMASQ_RUN=$T/run.conf ADB_ALIVE_CMD=true ADB_MIN_RULES=100 ADB_MAX_RULES=1000
: >"$T/run.conf"
PATH=$T/bin:$PATH

cat >"$T/bin/initd" <<EOF
#!/bin/sh
echo "\$*" >>"$T/restarts"
EOF
cat >"$T/bin/ip" <<'EOF'
#!/bin/sh
echo '16: br-lan    inet 192.168.0.1/24 brd 192.168.0.255 scope global br-lan'
EOF
cat >"$T/bin/nft" <<EOF
#!/bin/sh
S="$T/nft.table"
case "\$1 \$2 \$3 \$4" in
"list table ip luyaz_adblock") [ -e "\$S" ] ;;
"delete table ip luyaz_adblock") echo delete >>"$T/nft.log"; rm -f "\$S" ;;
"-f - "*) [ ! -e "$T/nft.bad" ] || exit 1; cat >"\$S"; echo install >>"$T/nft.log" ;;
*) exit 1 ;;
esac
EOF
cat >"$T/bin/dnsmasq" <<EOF
#!/bin/sh
[ -e "$T/dnsmasq.bad" ] && exit 1
exit 0
EOF
# a curl that serves $T/feed.antiad / $T/feed.hagezi (missing file = failure) and records how it was asked
cat >"$T/bin/curl" <<EOF
#!/bin/sh
out=; url=
while [ \$# -gt 0 ]; do
    case "\$1" in -o) out=\$2; shift ;; -x) echo proxy >>"$T/curl.log" ;; -k|--insecure) echo INSECURE >>"$T/curl.log" ;; http*) url=\$1 ;; esac
    shift
done
echo "\$url" >>"$T/curl.log"
case "\$url" in
*anti-AD*) f="$T/feed.antiad" ;;
*) f="$T/feed.hagezi" ;;
esac
[ -e "\$f" ] || exit 22
cp "\$f" "\$out"
EOF
chmod +x "$T"/bin/*

restarts() { [ -e "$T/restarts" ] && wc -l <"$T/restarts" | tr -d ' ' || echo 0; }
reset_log() { rm -f "$T/restarts" "$T/nft.log" "$T/curl.log"; }
st() { sh "$AB" status | sed -n "s/^$1=//p"; }
feed() { # feed <n> <file> <prefix>: n domains in dnsmasq form
    awk -v n="$1" -v p="$3" 'BEGIN { for (i = 1; i <= n; i++) printf "%s=/ad%d.example.net/\n", p, i }' >"$2"
}

echo "== sanitize"
SAN() { sh "$AB" sanitize; }
out=$(
    printf '%s\n' \
        'address=/ads.example.com/' \
        'local=/Tracker.Example.org/' \
        'address=/x.evil.com/1.2.3.4' \
        'server=/x.evil.com/1.1.1.1' \
        'dhcp-script=/tmp/evil.sh' \
        'conf-file=/tmp/evil.conf' \
        'conf-dir=/tmp/evil' \
        'address=/a.com/#' \
        'address=/bad_name.com/' \
        'address=/-lead.com/' \
        'address=/1.2.3.4/' \
        'address=/nodot/' \
        'address=//' \
        'address=/a b.com/' \
        'address=/a.com/b.com/' \
        '# address=/c.com/' \
        '  address=/d.com/' | SAN
)
check "address= and local= are read, lower-cased" "[ \"\$out\" = 'address=/ads.example.com/
address=/tracker.example.org/' ]"
long=$(awk 'BEGIN { s = "address=/"; for (i = 0; i < 40; i++) s = s "abcdefgh."; print s "com/" }')
check "a line over 300 bytes is dropped" "[ -z \"\$(printf '%s\n' \"\$long\" | SAN)\" ]"
lab=$(awk 'BEGIN { s = ""; for (i = 0; i < 64; i++) s = s "a"; print "address=/" s ".com/" }')
check "a 64-byte label is dropped" "[ -z \"\$(printf '%s\n' \"\$lab\" | SAN)\" ]"
crlf=$(printf 'address=/crlf.example.com/\r\nlocal=/two.example.com/\r\n' | SAN)
check "CRLF lines are read, no CR comes out" "[ \"\$crlf\" = 'address=/crlf.example.com/
address=/two.example.com/' ] && ! printf '%s' \"\$crlf\" | grep -q \"\$(printf '\r')\""
cr=$(printf 'address=/a\rb.com/\naddress=/x.com/\rserver=/q/1.1.1.1\n' | SAN)
check "a CR inside a line keeps nothing of the line" "[ -z \"\$cr\" ]"
inj=$(printf 'address=/ok.example.com/\nserver=/y/8.8.8.8\n' | SAN)
check "only the good line survives next to a directive" "[ \"\$inj\" = 'address=/ok.example.com/' ]"
check "duplicates collapse" "[ \"\$(printf 'address=/a.com/\nlocal=/a.com/\n' | SAN | wc -l | tr -d ' ')\" = 1 ]"
check "the output is nothing but address=/domain/ lines" "! { printf '%s\n' 'address=/x.com/;rm' 'address=/x.com/ #y' 'address=/\$(id).com/' | SAN | grep -v '^address=/[a-z0-9.-]*/\$'; }"

echo "== off by default"
check "no state files: state=off" "[ \"\$(st state)\" = off ]"
sh "$AB" apply >/dev/null
check "apply while off writes nothing, restarts nothing" "[ ! -e $T/conf/luyaz-adblock.conf ] && [ \"\$(restarts)\" = 0 ] && [ ! -e $T/nft.table ]"

echo "== on without a rule list"
sh "$AB" on >/dev/null
check "on, no rules: state=norules" "[ \"\$(st state)\" = norules ]"
check "nothing in conf-dir, no redirect" "[ ! -e $T/conf/luyaz-adblock.conf ] && [ ! -e $T/nft.table ]"

echo "== update"
reset_log
feed 300 "$T/feed.antiad" address
feed 200 "$T/feed.hagezi" local
printf 'address=/ad1.example.net/\n' >>"$T/feed.hagezi"
printf 'server=/evil.example/1.1.1.1\ndhcp-script=/x\n' >>"$T/feed.hagezi"
sh "$AB" update >"$T/upd.out" 2>&1
check "update: rules.conf has the merged unique list" "[ \"\$(wc -l <$T/adb/rules.conf | tr -d ' ')\" = 300 ]"
check "update: only address=/d/ lines on disk" "! grep -v '^address=/[a-z0-9.-]*/\$' $T/adb/rules.conf"
check "update: meta says count and time" "grep -q '^count=300\$' $T/adb/meta && grep -q '^updated=[0-9]' $T/adb/meta"
check "update: both lists fetched over https, never -k, direct (CHILL not running)" "[ \"\$(grep -c '^https://' $T/curl.log)\" = 2 ] && ! grep -q 'INSECURE\|proxy' $T/curl.log"
check "update applied it: state=active, files in, nft in" "[ \"\$(st state)\" = active ] && [ -s $T/conf/luyaz-adblock.conf ] && [ -s $T/conf/luyaz-adblock-allow.conf ] && [ -e $T/nft.table ]"
check "update restarted dnsmasq once" "[ \"\$(restarts)\" = 1 ]"
check "the redirect is prerouting only, br-lan, 53 udp+tcp, not for the router itself" "grep -q 'hook prerouting' $T/nft.table && ! grep -q 'hook output' $T/nft.table && grep -c 'iifname \"br-lan\" ip daddr != 192.168.0.1' $T/nft.table | grep -q 2 && grep -q 'udp dport 53 redirect' $T/nft.table && grep -q 'tcp dport 53 redirect' $T/nft.table"
check "a fresh list is not pulled again" "sh $AB update | grep -q fresh"
reset_log
sh "$AB" apply >/dev/null
check "apply with nothing changed restarts nothing" "[ \"\$(restarts)\" = 0 ] && [ ! -e $T/nft.log ]"

echo "== allow-list"
a=$(cat "$T/conf/luyaz-adblock-allow.conf")
check "built-in allow: okta, tailscale, apple push, microsoft sign-in, our push host" "
  for d in okta.com tailscale.com push.apple.com login.microsoftonline.com corp.sts.microsoft.com browser.pipe.aria.microsoft.com api.push.apple.com; do
    printf '%s\n' \"\$a\" | grep -qx \"server=/\$d/#\" || exit 1
  done"
check "allow-list lines are server=/d/# only" "! grep -v '^server=/[a-z0-9.-]*/#\$' $T/conf/luyaz-adblock-allow.conf"
reset_log
printf 'My.Site.example\nbad domain\nserver=/x/1.1.1.1\n\nok2.example.org\r\n' | sh "$AB" allow-set >/dev/null
check "a custom entry reaches the running allow file" "grep -qx 'server=/my.site.example/#' $T/conf/luyaz-adblock-allow.conf && grep -qx 'server=/ok2.example.org/#' $T/conf/luyaz-adblock-allow.conf"
check "an invalid custom line is dropped" "! grep -q 'bad\|1.1.1.1' $T/conf/luyaz-adblock-allow.conf && [ \"\$(wc -l <$T/adb/allow.txt | tr -d ' ')\" = 2 ]"
check "an allow change is one restart" "[ \"\$(restarts)\" = 1 ]"

echo "== allow-list against the rules and the AI gate"
printf '+.ai-only.example\n' >"$T/ai.list"
printf 'ad2.example.net\nsub.ad3.example.net\napi.openai.com\nx.ai-only.example\n' | sh "$AB" allow-set >/dev/null
check "an allowed name leaves the rule list, its neighbours stay" "! grep -qx 'address=/ad2.example.net/' $T/conf/luyaz-adblock.conf && grep -qx 'address=/ad3.example.net/' $T/conf/luyaz-adblock.conf && grep -qx 'address=/ad20.example.net/' $T/conf/luyaz-adblock.conf && [ \"\$(wc -l <$T/conf/luyaz-adblock.conf | tr -d ' ')\" = 299 ]"
check "the kept list itself is untouched" "[ \"\$(wc -l <$T/adb/rules.conf | tr -d ' ')\" = 300 ]"
check "no server=# hole under an AI domain" "! grep -q 'openai\|ai-only' $T/conf/luyaz-adblock-allow.conf && grep -qx 'server=/sub.ad3.example.net/#' $T/conf/luyaz-adblock-allow.conf"
_cf=$SCRIPTS/../../scripts/chill/chill.sh
[ -f "$_cf" ] && check "the AI fallback list matches chill.sh's" "[ \"\$(grep '^AI_FALLBACK=' $_cf)\" = \"\$(grep '^AI_FALLBACK=' $AB)\" ]"
printf 'my.site.example\nok2.example.org\n' | sh "$AB" allow-set >/dev/null
check "a removed entry is blocked again" "grep -qx 'address=/ad2.example.net/' $T/conf/luyaz-adblock.conf"
# the device's busybox has md5sum but no cksum: with no working checksum tool an allow change must
# still rebuild the rule list (a stamp that cannot be computed never matches)
mkdir -p "$T/nosum" && printf '#!/bin/sh\nexit 127\n' >"$T/nosum/cksum" && cp "$T/nosum/cksum" "$T/nosum/md5sum" && chmod +x "$T/nosum/cksum" "$T/nosum/md5sum"
printf 'ad2.example.net\n' | PATH=$T/nosum:$PATH sh "$AB" allow-set >/dev/null
check "no checksum tool: an allow change still reaches the rule list" "! grep -qx 'address=/ad2.example.net/' $T/conf/luyaz-adblock.conf"
printf 'my.site.example\nok2.example.org\n' | PATH=$T/nosum:$PATH sh "$AB" allow-set >/dev/null
check "no checksum tool: a removed entry is blocked again" "grep -qx 'address=/ad2.example.net/' $T/conf/luyaz-adblock.conf"

echo "== pause / resume"
reset_log
sh "$AB" pause 600 >/dev/null
check "pause: state=paused with an end time" "[ \"\$(st state)\" = paused ] && [ \"\$(st pause_until)\" -gt \"\$(date +%s)\" ]"
check "pause: files and redirect are gone, one restart" "[ ! -e $T/conf/luyaz-adblock.conf ] && [ ! -e $T/conf/luyaz-adblock-allow.conf ] && [ ! -e $T/nft.table ] && [ \"\$(restarts)\" = 1 ]"
check "pause: the redirect goes before the files (nft delete logged)" "grep -q delete $T/nft.log"
check "pause with nonsense is refused" "! sh $AB pause abc >/dev/null 2>&1 && ! sh $AB pause 0 >/dev/null 2>&1 && ! sh $AB pause -5 >/dev/null 2>&1"
echo $(( $(date +%s) - 5 )) >"$T/adb/pause"
check "an expired pause reads as not paused" "[ \"\$(st state)\" = active ] && [ \"\$(st pause_until)\" = 0 ]"
reset_log
sh "$AB" apply >/dev/null
check "apply after an expired pause turns it back on and drops the file" "[ -s $T/conf/luyaz-adblock.conf ] && [ -e $T/nft.table ] && [ ! -e $T/adb/pause ]"
sh "$AB" pause 3600 >/dev/null
reset_log
sh "$AB" resume >/dev/null
check "resume brings it back" "[ \"\$(st state)\" = active ] && [ -e $T/nft.table ] && [ \"\$(restarts)\" = 1 ]"

echo "== SAFE and teardown"
reset_log
: >"$T/SAFE"
check "SAFE: state=safe" "[ \"\$(st state)\" = safe ]"
sh "$AB" apply >/dev/null
check "SAFE: apply takes both out" "[ ! -e $T/conf/luyaz-adblock.conf ] && [ ! -e $T/nft.table ] && [ \"\$(restarts)\" = 1 ]"
sh "$AB" update >"$T/upd.out" 2>&1
check "SAFE: no fetch" "grep -q SAFE $T/upd.out"
rm -f "$T/SAFE"
sh "$AB" apply >/dev/null
reset_log
sh "$AB" teardown >/dev/null
check "teardown takes both out though the switch is still on" "[ ! -e $T/conf/luyaz-adblock.conf ] && [ ! -e $T/nft.table ] && [ -e $T/adb/on ] && [ \"\$(restarts)\" = 1 ]"
reset_log
sh "$AB" teardown >/dev/null
check "teardown on a clean box restarts nothing" "[ \"\$(restarts)\" = 0 ]"
sh "$AB" apply >/dev/null

echo "== off"
reset_log
sh "$AB" off >/dev/null
check "off: state=off, files and redirect gone, rules.conf kept" "[ \"\$(st state)\" = off ] && [ ! -e $T/conf/luyaz-adblock.conf ] && [ ! -e $T/nft.table ] && [ -s $T/adb/rules.conf ]"
sh "$AB" update >"$T/upd.out" 2>&1
check "off: no fetch" "grep -q 'off' $T/upd.out && [ ! -e $T/curl.log ]"
sh "$AB" on >/dev/null
check "on again from the kept list: active at once, no fetch" "[ \"\$(st state)\" = active ] && [ ! -e $T/curl.log ]"

echo "== update failures keep the old list"
before=$(cksum <"$T/adb/rules.conf")
feed 10 "$T/feed.antiad" address
feed 10 "$T/feed.hagezi" local
sh "$AB" update force >"$T/upd.out" 2>&1
check "too few rules: refused, old list kept" "[ \"\$(cksum <$T/adb/rules.conf)\" = \"\$before\" ] && grep -q 'outside' $T/upd.out"
check "the failure is recorded for the back-off" "[ \"\$(sed -n 2p $T/adb/fetch.fail)\" = 1 ]"
rm -f "$T/feed.antiad"
sh "$AB" update force >"$T/upd.out" 2>&1
check "a forced retry within a minute is refused (no loop)" "grep -q 'moment ago' $T/upd.out"
# age the failure, make the list stale
printf '%s\n1\n' $(( $(date +%s) - 4000 )) >"$T/adb/fetch.fail"
printf 'updated=%s\ncount=300\n' $(( $(date +%s) - 700000 )) >"$T/adb/meta"
reset_log
sh "$AB" update >"$T/upd.out" 2>&1
check "download failure: old list kept, failure count 2" "[ \"\$(cksum <$T/adb/rules.conf)\" = \"\$before\" ] && [ \"\$(sed -n 2p $T/adb/fetch.fail)\" = 2 ]"
reset_log
sh "$AB" update >"$T/upd.out" 2>&1
check "right after a failure the weekly pull backs off without touching the network" "grep -q 'backing off' $T/upd.out && [ ! -e $T/curl.log ]"
feed 300 "$T/feed.antiad" address
printf '%s\n2\n' $(( $(date +%s) - 90000 )) >"$T/adb/fetch.fail"
sh "$AB" update >"$T/upd.out" 2>&1
check "after the back-off it recovers and clears the failure" "[ ! -e $T/adb/fetch.fail ] && [ \"\$(st rules)\" = 300 ]"
echo '"state":"running"' >"$T/chill.state"
reset_log
sh "$AB" update force >"$T/upd.out" 2>&1
check "CHILL running: fetched through its proxy" "grep -q proxy $T/curl.log"
rm -f "$T/chill.state"

echo "== dnsmasq refuses / does not come back"
reset_log
sh "$AB" off >/dev/null
touch "$T/dnsmasq.bad"
sh "$AB" on >"$T/on.out" 2>&1
check "dnsmasq --test refuses: nothing left behind, no redirect, error recorded" "[ ! -e $T/conf/luyaz-adblock.conf ] && [ ! -e $T/nft.table ] && [ -s $T/adb/last.err ]"
rm -f "$T/dnsmasq.bad"
ADB_ALIVE_CMD=false sh "$AB" apply >"$T/on.out" 2>&1
check "dnsmasq not alive after the restart: rules taken out again, no redirect" "[ ! -e $T/conf/luyaz-adblock.conf ] && [ ! -e $T/nft.table ] && [ \"\$(restarts)\" -ge 2 ]"
sh "$AB" apply >/dev/null
check "and a later apply recovers" "[ -s $T/conf/luyaz-adblock.conf ] && [ -e $T/nft.table ] && [ ! -e $T/adb/last.err ]"

echo "== a failure while blocking takes the redirect down"
check "start from active" "[ -e $T/nft.table ]"
rm -f "$T/adb/last.err"
printf 'zz.example.org\n' >"$T/adb/allow.txt"
touch "$T/dnsmasq.bad"
sh "$AB" apply >"$T/on.out" 2>&1
check "refused files while active: no redirect left, no files" "[ ! -e $T/nft.table ] && [ ! -e $T/conf/luyaz-adblock.conf ] && [ -s $T/adb/last.err ]"
rm -f "$T/dnsmasq.bad"
sh "$AB" apply >/dev/null
check "recovers" "[ -e $T/nft.table ] && [ -s $T/conf/luyaz-adblock.conf ]"
printf 'yy.example.org\n' >"$T/adb/allow.txt"
ADB_ALIVE_CMD=false sh "$AB" apply >"$T/on.out" 2>&1
check "dnsmasq gone while active: no redirect left" "[ ! -e $T/nft.table ] && [ ! -e $T/conf/luyaz-adblock.conf ]"
sh "$AB" apply >/dev/null

echo "== the kernel refuses the redirect; a killed run's leftovers"
sh "$AB" off >/dev/null
: >"$T/nft.bad"
: >"$T/conf/.luyaz-adblock.conf.tmp"
check "nft refused: on still succeeds, blocking is active" "sh $AB on >$T/on.out 2>&1 && [ -s $T/conf/luyaz-adblock.conf ] && [ \"\$(st state)\" = active ]"
check "and says the redirect is missing" "[ \"\$(st nft)\" = 0 ] && grep -q nft $T/adb/last.err"
check "no leftover temp in conf-dir" "[ -z \"\$(ls -A $T/conf | grep -v '^luyaz-adblock\(-allow\)\?\.conf\$')\" ]"
rm -f "$T/nft.bad"
sh "$AB" apply >/dev/null
check "a later apply installs it and clears the note" "[ -e $T/nft.table ] && [ ! -e $T/adb/last.err ]"

echo "== static"
check "adblock.sh passes sh -n" "sh -n $AB"
check "no ?: outside parentheses on an awk assignment" "! grep -nE '^[^#]*[^=!<>~]=[^=~(]*\\?[^:]*:' $AB | grep -v '\\$?' | grep awk"
check "no -k / --insecure on a curl line" "! grep -nE 'curl.*( -k |--insecure)' $AB"
check "no output hook, no log-queries" "! grep -n 'hook output\|log-queries' $AB | grep -v '^[0-9]*:#'"

echo
echo "adblock: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
