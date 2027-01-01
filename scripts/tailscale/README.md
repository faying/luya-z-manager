# Tailscale on the U60 Pro (MU5250)

English · [中文](README.zh-CN.md)

`start.sh` starts `tailscaled` at boot from `/etc/rc.local` and brings the node up. `apply.sh` switches tuning (`tuning.env`) and puts the previous one back if Tailscale does not come back healthy.

| File on the device | What it is |
|---|---|
| `/data/tailscale/tailscaled`, `/data/tailscale/tailscale` | the official static arm64 build (`tailscale_<version>_arm64.tgz` from pkgs.tailscale.com) |
| `/data/tailscale/start.sh` | this directory's `start.sh` |
| `/data/tailscale/apply.sh` | this directory's `apply.sh` (optional) |
| `/data/tailscale/tuning.env` | your settings (optional, see below) |
| `/data/tailscale/state/` | the node's identity: back it up, never share it |
| `/data/tailscale/boot.log` | what each start decided (caps itself at 64 KB) |
| `/data/tailscaled.log` | tailscaled's own log (appended; rotate it yourself) |

## Install

The device has no `scp`; copy files with `ssh … 'cat > file' < file`. Replace `<device>` with your router's address. The examples assume SSH to the device works.

```sh
# 1. binaries (any recent stable version)
curl -fLO https://pkgs.tailscale.com/stable/tailscale_1.102.4_arm64.tgz
tar xzf tailscale_1.102.4_arm64.tgz
ssh root@<device> 'mkdir -p /data/tailscale'
for f in tailscaled tailscale; do
  ssh root@<device> "cat > /data/tailscale/$f && chmod 755 /data/tailscale/$f" < tailscale_1.102.4_arm64/$f
done

# 2. scripts
ssh root@<device> 'cat > /data/tailscale/start.sh' < scripts/tailscale/start.sh
ssh root@<device> 'cat > /data/tailscale/apply.sh && chmod 755 /data/tailscale/apply.sh' < scripts/tailscale/apply.sh

# 3. check before enabling anything at boot (starts nothing, changes no network state)
ssh root@<device> 'sh /data/tailscale/start.sh check'

# 4. start it and log in once (open the printed URL; or use --auth-key=tskey-…)
ssh root@<device> 'sh /data/tailscale/start.sh; sleep 10; /data/tailscale/tailscale --socket=/tmp/tailscaled.sock login'
```

When `check` passes and the node shows up in your tailnet, start it at boot. Back up `/etc/rc.local` first, add this line **before** `exit 0`, then check the syntax:

```sh
ssh root@<device> 'cp /etc/rc.local /data/rc.local.bak && sed -i "/^exit 0/i sh /data/tailscale/start.sh" /etc/rc.local && sh -n /etc/rc.local && grep -n tailscale /etc/rc.local'
```

Do not use `/etc/init.d/… enable` for this. The vendor boot barrier only lets boot finish once its own daemons have registered, and anything else added there can hang the boot at the logo.

Optional, recommended: let procd supervise tailscaled. Install the init file (it is never `enable`d; the rc.local line above starts it through `start.sh`):

```sh
ssh root@<device> 'cat > /etc/init.d/tailscale.new && chmod +x /etc/init.d/tailscale.new && mv /etc/init.d/tailscale.new /etc/init.d/tailscale && sh /data/tailscale/start.sh' < scripts/tailscale/tailscale.init
```

With it, `start.sh start` asks procd to start the service and returns; procd runs `start.sh __fg`, which does the same checks as a boot and then becomes tailscaled. Without it (or after a firmware upgrade wiped `/etc`) the watcher below does the job.

No auth key is ever stored on the device. Once logged in, the identity in `state/` is enough.

## Settings: `/data/tailscale/tuning.env`

All settings are optional. Each one is a shell assignment, one per line. The file is checked with `sh -n` and a trial load first; if either fails, it is ignored and the defaults are used (see `boot.log`).

| Key | Default | Meaning |
|---|---|---|
| `TS_HOSTNAME` | `u60pro` | node name |
| `TS_ROUTES` | the `br-lan` /24 | subnet to advertise, e.g. `192.168.0.0/24`; your LAN becomes reachable from the tailnet |
| `TS_ACCEPT_ROUTES` | `true` | use subnet routes other nodes advertise |
| `TS_ACCEPT_DNS` | `false` | let Tailscale manage DNS |
| `TS_EXIT_NODE` | none | send internet traffic through this node (IP or name); LAN access stays allowed |
| `TS_MODE` | `tun` | `tun` = kernel networking (`tailscale0`); `userspace` = no kernel routes or firewall rules |
| `TS_TAILSCALED_FLAGS` | none | extra tailscaled flags, e.g. `--no-logs-no-support` |
| `TS_TAILSCALED_ENV` | none | extra environment, e.g. `TS_DISABLE_PORTMAPPER=1 GOMEMLIMIT=192MiB` |
| `TS_TAILSCALED_BIN` | `/data/tailscale/tailscaled` | another tailscaled build (the file must be named `tailscaled`); if it is missing, the default is used |
| `TS_WAN_WAIT` / `TS_STABLE` / `TS_MAX_STRIKES` / `TS_SAFE_RETRY` | 180 / 600 / 3 / 3600 | see "Boot safety" |

To change settings while staying reachable, use `apply.sh`. It restarts Tailscale, waits up to 5 minutes, and puts the old file back if Tailscale does not come back healthy:

```sh
sh /data/tailscale/apply.sh /data/tailscale/my-variant.env relay
```

If those 5 minutes are cut short (power cut, reboot), the next start of `start.sh` puts the old file back too: until `apply.sh` decides, it keeps the old file as `tuning.env.rollback` (or the marker `tuning.env.rollback-none` when there was none).

## Commands

```sh
sh /data/tailscale/start.sh            # start (what rc.local runs)
sh /data/tailscale/start.sh status     # mode, safe mode, boot strikes, disabled
sh /data/tailscale/start.sh check      # preflight
sh /data/tailscale/start.sh stop       # stop, and remove its routes and firewall rules (not restarted until the next start)
sh /data/tailscale/start.sh disable    # stop, and do not start at boot (rc.local unchanged)
sh /data/tailscale/start.sh enable     # undo disable and start
sh /data/tailscale/start.sh clear-safe # leave safe mode now
```

## Boot safety

- **rc.local is not held up.** rc.local runs inside the boot sequence, and later boot steps wait for it, including the one that marks a freshly installed firmware slot as good. The part rc.local waits for only checks a few files and returns. Waiting for the network, starting tailscaled and `tailscale up` run in the background, and each step has a time limit.
- **Off switch.** If `/data/tailscale/disabled` exists, nothing is started (`disable` / `enable` manage it). The kill switch never needs an rc.local edit.
- **Carriers that use `100.64.0.0/10` themselves.** In `tun` mode, tailscaled drops packets from that range arriving on any other interface, including the replies to connections the router opened (its DNS queries, for example). Some carriers use the range for the WAN address, gateway or DNS. After tailscaled is up, start.sh replaces its `INPUT -j ts-input` rule with one that only new connections go through: replies pass, unknown senders in that range are still dropped, and LAN devices still reach the tailnet through the router. If iptables cannot do this on such a WAN, or there is no TUN device, this boot uses userspace mode, which adds no routes or firewall rules: the tailnet can still reach the router's own services that listen on all addresses (SSH, admin web), but LAN devices cannot reach the tailnet through the router.
- **Boot strikes → safe mode.** If 3 boots in a row start in `tun` mode and the device does not stay up 10 minutes, safe mode (`/data/tailscale/safe-mode`) switches to userspace mode. After 1 hour up in safe mode, the next boot tries `tun` once more. Reboots for other reasons (a modem crash, for example) also count, which is why this only degrades and never switches Tailscale off. Restarts by `apply.sh` in the same boot do not count.
- **Bad settings don't stop it.** A broken `tuning.env` is ignored. If the `TS_TAILSCALED_BIN` build is missing, it falls back to the default binary.
- **Restarted if it dies, with limits.** With the init file installed, procd starts it again and `start.sh __fg` waits the same backoff below before it does; otherwise, after a start, a small background watcher checks once a minute whether tailscaled is still running. If it died, the watcher starts it again the same way a boot does (off switch, safe mode and the userspace checks all apply), after cleaning up the routes and firewall rules it left. It waits 5 minutes before the first restart, 15 before the second and 1 hour before each one after that, and starts over once tailscaled stays up 10 minutes. After 6 restarts within 24 hours it gives up until those 24 hours are over, notes it in `boot.log` and, when the device's alert queue is installed, adds a `tailscale-gave-up` alert. It only looks at whether the process runs, not whether Tailscale is healthy. It never restarts while the off switch is on, after `stop` (until the next start), or while `apply.sh` is switching. `TS_WATCH=0` in `tuning.env` turns it off; `TS_WATCH_POLL`, `TS_REVIVE_DELAYS`, `TS_REVIVE_MAX` and `TS_REVIVE_WINDOW` change the numbers.

## Moving over from the old `tailscale-start.sh`

The old script was deprecated and has been removed from this repo. If a device still runs it, switch:

1. Remove its rc.local line: `sed -i '\#tailscale-start.sh#d' /etc/rc.local && sh -n /etc/rc.local`.
2. Install `start.sh` as above and add its rc.local line.
3. Settings: copy `TS_ROUTES`, `TS_HOSTNAME`, `TS_ACCEPT_ROUTES`, `TS_ACCEPT_DNS` and `TS_EXIT_NODE` from `/data/tailscale/tsconfig` into `tuning.env`. **Leave out `TS_AUTHKEY`**, then delete `tsconfig`, because it holds your auth key.
4. Identity: if yours is in `/data/tailscale/tailscaled.state`, or in a file named `/data/tailscale/state`, `start.sh` moves it to `/data/tailscale/state/tailscaled.state` the first time it starts. `check` tells you when this will happen.
5. The old script did things this one deliberately does not do:
   - set the clock (the firmware's own time service does that);
   - add MSS-clamp, FORWARD and SNAT iptables rules (the stock firewall already has a `tailscale` zone, and tailscaled masquerades subnet-route traffic itself);
   - mwan3 policy-routing workarounds;
   - run a second dropbear on the tailnet address (SSH listening on all addresses is reachable over the tailnet);
   - start ShellCrash.

   If you need any of these, run it from its own script, not from this one.

## Uninstall

```sh
sh /data/tailscale/start.sh stop
sed -i '\#/data/tailscale/start.sh#d' /etc/rc.local && sh -n /etc/rc.local
rm -f /etc/init.d/tailscale
# optional: log the node out first with /data/tailscale/tailscale --socket=/tmp/tailscaled.sock logout
rm -rf /data/tailscale /data/tailscaled.log*
```

## Tests

```sh
docker run --rm -v "$PWD":/w busybox sh /w/scripts/tailscale/test/start.sh   # start.sh
docker run --rm -v "$PWD":/w busybox sh /w/scripts/tailscale/test/run.sh     # apply.sh
```
