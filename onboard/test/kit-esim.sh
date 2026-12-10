#!/bin/sh
# 装机包 do_esim 的离线测试（不碰设备）：假 flock / qmi_uim_probe 放在 PATH 前面，
# 卡锁和探针路径换到临时目录。覆盖：没有 flock 不读卡；有 flock 解析 EID（两个槽都读）；
# 探针没输出不报错退出；探针输出里夹杂别的行只认 EID= 行。
#   sh onboard/test/kit-esim.sh
# busybox 下跑（设备同款 ash；要在 Mac 上）：
#   docker run --rm -v "$PWD/onboard":/onboard:ro u60-device-busybox:20260928 sh /onboard/test/kit-esim.sh
set -u
ONB=$(cd "$(dirname "$0")/.." && pwd)
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
fail=0

# 取出 do_esim，把设备路径换成临时目录；put_tree 换成空操作
sed -n '/^do_esim() {/,/^}  # do_esim$/p' "$ONB/device/install.sh" \
    | sed "s#/var/run/luyaz-esim.lock#$T/esim.lock#g; s#/data/esim/#$T/esim/#g" > "$T/do_esim.sh"
[ -s "$T/do_esim.sh" ] || { echo "FAIL 没取到 do_esim"; exit 1; }
mkdir -p "$T/esim" "$T/bin" "$T/nobin"
# 假 flock：和设备的一样不认 -w（带 -w 就只打印用法）；记下被调用
cat > "$T/bin/flock" <<'S'
#!/bin/sh
case "$1" in -*) echo "usage: flock" >&2; exit 1 ;; esac
f=$1; shift
echo "$f" >> "$FAKE_LOG"
exec "$@"
S
chmod 755 "$T/bin/flock"
ln -s "$(command -v sed)" "$T/nobin/sed"

run() { # $1=PATH 前缀目录 → 输出在 $T/out，退出码在 $T/rc
    ( KIT_LIB_ONLY=1 PATH="$1:/usr/bin:/bin"; export PATH KIT_LIB_ONLY
      FAKE_LOG="$T/flock.log"; export FAKE_LOG
      . "$ONB/device/install.sh"
      put_tree() { :; }
      . "$T/do_esim.sh"
      do_esim ) > "$T/out" 2>&1
    echo $? > "$T/rc"
}
check() { # 名字 条件结果
    if [ "$2" = 1 ]; then echo "ok   $1"; else echo "FAIL $1"; sed 's/^/    /' "$T/out"; fail=1; fi
}
has() { grep -q "$1" "$T/out" && echo 1 || echo 0; }

# 1) 没有 flock：不读卡，打印说明，退出 0。nobin 里没 flock；/usr/bin、/bin 里有就跳过
: > "$T/flock.log"; rm -f "$T/esim/qmi_uim_probe"
printf '%s\n' '#!/bin/sh' 'echo probe-ran >> "$FAKE_LOG"; echo EID=89000000000000000000000000000001' > "$T/esim/qmi_uim_probe"
chmod 755 "$T/esim/qmi_uim_probe"
if PATH="$T/nobin" command -v flock >/dev/null 2>&1; then
    echo "skip 没有 flock（这台机器的 /usr/bin 里就有）"
else
    run "$T/nobin"
    check "没有 flock：退出 0" "$([ "$(cat "$T/rc")" = 0 ] && echo 1 || echo 0)"
    check "没有 flock：打印说明" "$(has 'no flock\|没有 flock')"
    check "没有 flock：探针没跑" "$([ ! -s "$T/flock.log" ] && echo 1 || echo 0)"
fi

# 2) 有 flock、探针给 EID：两个槽都读、都解析；锁路径是卡锁
: > "$T/flock.log"
printf '%s\n' '#!/bin/sh' 'echo "noise line"' '[ "$2" = 1 ] && echo EID=89049000000000000000000000000001' '[ "$2" = 2 ] && echo EID=89049000000000000000000000000002' 'echo "EID=zz-not-hex"' > "$T/esim/qmi_uim_probe"
run "$T/bin"
check "有 flock：退出 0" "$([ "$(cat "$T/rc")" = 0 ] && echo 1 || echo 0)"
check "槽 1 的 EID 解析" "$(has 'EID 89049000000000000000000000000001')"
check "槽 2 的 EID 解析" "$(has 'EID 89049000000000000000000000000002')"
check "坏 EID 行被忽略" "$([ "$(grep -c 'EID zz' "$T/out")" = 0 ] && echo 1 || echo 0)"
check "两次读卡都过了卡锁" "$([ "$(grep -c "$T/esim.lock" "$T/flock.log")" = 2 ] && echo 1 || echo 0)"

# 3) 探针没有输出：不算失败，退出 0，说明读不到
printf '%s\n' '#!/bin/sh' 'exit 3' > "$T/esim/qmi_uim_probe"
run "$T/bin"
check "探针无输出：退出 0" "$([ "$(cat "$T/rc")" = 0 ] && echo 1 || echo 0)"
check "探针无输出：说没读到" "$(has 'no eUICC card was read\|没读到 eUICC')"

[ $fail = 0 ] && echo "kit-esim: 全部通过" || echo "kit-esim: 有失败"
exit $fail
