#!/usr/bin/env bash
# build-esim-bundle.sh: package lpac for the U60 Pro / MU5250 (aarch64, musl) as the
# /data/esim bundle.
# Usage:
#   build-esim-bundle.sh --out FILE           only write the bundle (.tgz); no device needed.
#                                             onboard/build-kit.sh calls it this way.
#   build-esim-bundle.sh <gateway>            build it, then install it to /data/esim over ssh
#   GATEWAY=<gateway> build-esim-bundle.sh    the same (SSH_PORT, default 2222)
# Why Alpine's lpac: the SDX75 modem exposes no /dev/cdc-wdm, so OpenWrt's lpac (AT and
# uqmi backends only) never reaches the card. Alpine ships lpac with the qmi_qrtr backend,
# QMI UIM over a QRTR socket, which is what works on this device. Its libcurl reads
# /etc/ssl/certs/ca-certificates.crt, already present on the device.
# What the tarball holds (paths start with ./):
#   lpac               the Alpine binary
#   lpac.sh            launcher: library path, statx shim preload, backend choice
#   lib/               every shared library lpac loads, plus libmusl-compat.so
#   qmi_uim_probe      static UIM helper (power cycle after a switch, channel cleanup)
# Inputs: package versions and hashes are pinned in alpine.lock and fetched by
# alpine_closure.py into ALPINE_PKGS_DIR. Needs python3 and zig; with no zig installed
# the compiler runs inside the messense/cargo-zigbuild Docker image.
set -eu -o pipefail

ESIM_DIR="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS_DIR="$(cd "$ESIM_DIR/.." && pwd)"
CACHE="${ALPINE_PKGS_DIR:-$ESIM_DIR/alpine-pkgs}"

out_file=""
gateway=""
case "${1:-}" in
  --out)
    out_file="${2:?--out needs a file name}"
    [ "${out_file#/}" != "$out_file" ] || out_file="$PWD/$out_file"
    ;;
  *)
    gateway="${1:-${GATEWAY:-}}"
    if [ -z "$gateway" ]; then
      echo "usage: $0 --out FILE   |   GATEWAY=<device ip> $0" >&2
      exit 2
    fi
    ;;
esac
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
unpack="$tmp/unpack"
bundle="$tmp/bundle"
mkdir -p "$unpack" "$bundle/lib"

to_device() { ssh -p "${SSH_PORT:-2222}" "root@$gateway" "$@"; }

# Cross compiler: zig cc on the host, or the same zig in a container. In the
# container the scripts tree is mounted at /s and the temp dir at /w, so any
# argument under those two directories is rewritten before it is passed on.
cross_cc() {
  if command -v zig >/dev/null 2>&1; then
    zig cc "$@"
    return
  fi
  local arg mapped=()
  for arg in "$@"; do
    case "$arg" in
      "$SCRIPTS_DIR"/*) mapped+=("/s/${arg#"$SCRIPTS_DIR"/}") ;;
      "$tmp"/*)         mapped+=("/w/${arg#"$tmp"/}") ;;
      *)                mapped+=("$arg") ;;
    esac
  done
  docker run --rm -v "$SCRIPTS_DIR:/s" -v "$tmp:/w" -w /s \
    messense/cargo-zigbuild:latest zig cc "${mapped[@]}"
}

echo "==> Syncing pinned Alpine packages (alpine.lock)"
ALPINE_PKGS_DIR="$CACHE" python3 "$ESIM_DIR/alpine_closure.py"

echo "==> Unpacking lpac and its libraries"
while read -r _repo pkg ver _sha; do
  case "$_repo" in ''|'#'*) continue ;; esac
  tar xzf "$CACHE/$pkg-$ver.apk" -C "$unpack" 2>/dev/null || true
done < "$ESIM_DIR/alpine.lock"
for libdir in "$unpack/usr/lib" "$unpack/lib"; do
  [ -d "$libdir" ] || continue
  find "$libdir" -maxdepth 1 -name '*.so*' -exec cp -a {} "$bundle/lib/" \;
done # both library dirs
install -m 755 "$unpack/usr/bin/lpac" "$bundle/lpac"

echo "==> Compiling libmusl-compat.so (statx shim)"
cross_cc -target aarch64-linux-musl -shared -fPIC -O2 \
  "$ESIM_DIR/musl_compat_shim.c" -o "$bundle/lib/libmusl-compat.so"

echo "==> Compiling qmi_uim_probe (static)"
cross_cc -target aarch64-linux-musl -static -O2 \
  "$SCRIPTS_DIR/qmi_uim_probe.c" -o "$bundle/qmi_uim_probe"

printf '%s\n' \
  '#!/bin/sh' \
  '# lpac launcher: Alpine libraries, statx shim, QMI-over-QRTR card access, curl for HTTP' \
  'export LD_LIBRARY_PATH=/data/esim/lib' \
  'export LD_PRELOAD=/data/esim/lib/libmusl-compat.so' \
  'export LPAC_APDU=qmi_qrtr' \
  'export LPAC_HTTP=curl' \
  'exec /data/esim/lpac "$@"' > "$bundle/lpac.sh"
chmod 755 "$bundle/lpac.sh"

if [ -n "$out_file" ]; then
  COPYFILE_DISABLE=1 tar czf "$out_file" -C "$bundle" .
  echo "==> Wrote $out_file ($(du -h "$out_file" | cut -f1))"
  exit 0
fi

# Both steps take the card lock the core uses (luyaz-esim CARD_FLOCK), so the bundle is never
# swapped or the card read while the core has lpac running. The device's busybox flock has no -w:
# -n gives up at once when the core holds it, and the step says so instead of waiting.
card_lock='/var/run/luyaz-esim.lock'
echo "==> Installing to $gateway:/data/esim ($(du -sh "$bundle" | cut -f1))"
COPYFILE_DISABLE=1 tar czf - -C "$bundle" . \
  | to_device "if command -v flock >/dev/null 2>&1; then exec 9>$card_lock && flock -n 9 || { echo 'card busy (the core is using it); try again in a minute' >&2; exit 75; }; fi
rm -rf /data/esim && mkdir -p /data/esim && tar xzf - -C /data/esim" \
  || { echo "==> Not installed: the device refused or the card was busy" >&2; exit 1; }

echo "==> Checking the card (lpac chip info)"
to_device "if command -v flock >/dev/null 2>&1; then flock -n $card_lock /data/esim/lpac.sh chip info || echo 'card busy or lpac failed; the eSIM page reads it later'; else echo 'no flock on the device: card not read (it would race the core)'; fi" | head -c 400
printf '\n'

echo "==> Done: the eSIM page in the admin web (Mobile network -> eSIM) can use the card now."
