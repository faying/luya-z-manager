#!/bin/sh
# Run every script test under scripts/test/ in a busybox container (same
# applets as the device). Nothing touches the device.
# SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
SCRIPTS=$(cd "$(dirname "$0")/.." && pwd)
# the manager's CHILL init (luyaz-safe-mode checks its SAFE guard too)
CHILL=$(cd "$SCRIPTS/../../scripts/chill" 2>/dev/null && pwd)
set -- -v "$SCRIPTS":/scripts:ro
[ -n "$CHILL" ] && set -- "$@" -v "$CHILL":/chill:ro -e CHILL_INIT=/chill/chill.init
exec docker run --rm "$@" busybox:latest sh -c '
    rc=0
    for t in /scripts/test/*/run.sh; do
        echo "### $t"
        sh "$t" || rc=1
    done
    exit $rc'
