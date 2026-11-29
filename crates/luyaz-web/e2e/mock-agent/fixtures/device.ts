// Mock fixtures: device / battery / charger / USB (the device,
// charge-policy and USB handlers).
//
// Persona: battery 76 % and charging from a wall charger (so the USB data link
// is down, CC is attached), uptime a little over 2 days, power-save and fast
// boot off, no charge limit.
//
// The ubus passthrough writes honour `fakesuccess`: 200 ok:true, but the
// firmware "ignored" the change, so the readback is unchanged.

import type { Route, Ctx } from "../lib.ts";
import { ok, fail, bodyField, clone, unixNow } from "../lib.ts";
import type {
  DeviceThermal,
  BatteryInfo,
  ChargerInfo,
  DeviceSystem,
  ChargeControl,
  SysfsBattery,
  FastBoot,
  PowerSave,
  UsbStatus,
} from "../../../src/lib/api/schemas/device.ts";
/** The battery estimate block the core adds to GET /api/battery. */
type EstimateReport = Record<string, unknown>;

// ── Device clock ────────────────────────────────────────────────────────────

/** Seconds the device clock runs ahead of UTC (local wall time labelled UTC; Taiwan/Beijing +8). */
export const UTC_OFFSET = 8 * 3600;

/** "Now" on the device clock (epoch seconds carrying local wall-clock digits). */
export function deviceNow(): number {
  return unixNow() + UTC_OFFSET;
}

/** Uptime at mock start: 2 d 3 h 17 min. */
const INITIAL_UPTIME = 2 * 86400 + 3 * 3600 + 17 * 60;

/** Device epoch of the last boot. Reset by reboot / factory-reset. */
let bootAt = deviceNow() - INITIAL_UPTIME;

/** Device epoch of the current boot (for other areas that need boot-relative times). */
export function deviceBootAt(): number {
  return bootAt;
}

/** /proc/uptime seconds. */
export function deviceUptime(): number {
  return Math.max(0, deviceNow() - bootAt);
}

// ── State ───────────────────────────────────────────────────────────────────

const battery: BatteryInfo = {
  battery_capacity: 76,
  battery_online: 1,
  battery_time_to_full: 58,
  battery_time_to_empty: -1,
  battery_temperature: 31.5,
} satisfies BatteryInfo;

const charger: ChargerInfo = {
  charger_type: 2,
  charge_status: 1,
  charger_connect: 1,
  direct_power_supply_mode: "disable",
  otg_powerbank_state: 0,
} satisfies ChargerInfo;

/** Charge-limit enforcer (luyaz-policy charge_policy.rs + luyaz-core api/charge.rs). Persisted part = enabled/limit/hysteresis. */
const limit = {
  enabled: false,
  limit: 80,
  hysteresis: 5,
  manual_override: false,
};

/** `zwrt_mc.device.manager get_device_info` store (power-save + fast-boot share it). */
const DEVICE_INFO_DEFAULTS: Record<string, string> = {
  power_saver_mode: "0",
  quicken_power_on: "0",
};
const deviceInfo: Record<string, string> = { ...DEVICE_INFO_DEFAULTS };

const USB_DEFAULTS: UsbStatus = {
  connect: 0,
  mode: "rndis",
  typec_cc: "cc1",
  usb2rj45: 0,
} satisfies UsbStatus;
let usb: UsbStatus = { ...USB_DEFAULTS };

// ── Helpers ─────────────────────────────────────────────────────────────────

function chargerConnected(): boolean {
  return charger.charger_connect === 1 || charger.charger_connect === "1";
}

function chargingStopped(): boolean {
  return charger.direct_power_supply_mode === "enable";
}

/** The charger on/off write (inverted ubus naming, as in luyaz-core's charge policy) + what the firmware reports after it. */
function setCharging(allow: boolean): void {
  charger.direct_power_supply_mode = allow ? "disable" : "enable";
  const charging = allow && chargerConnected() && (battery.battery_capacity ?? 0) < 100;
  charger.charge_status = charging ? 1 : 0;
  battery.battery_time_to_full = charging ? 58 : -1;
}

/** /sys/class/power_supply/battery/status. */
function batteryStatus(): string {
  if (!chargerConnected()) return "Discharging";
  if (chargingStopped()) return "Not charging";
  if ((battery.battery_capacity ?? 0) >= 100) return "Full";
  return "Charging";
}

/** luyaz-policy charge_policy.rs `enforce` (charger connected; capacity vs limit). */
function enforce(): void {
  if (batteryStatus() === "Discharging" && !chargingStopped()) return;
  const cap = battery.battery_capacity ?? 0;
  if (cap >= limit.limit && !chargingStopped()) setCharging(false);
  else if (cap <= limit.limit - limit.hysteresis && chargingStopped()) setCharging(true);
}

function chargeControl(): ChargeControl {
  return {
    charging_stopped: chargingStopped(),
    battery_status: batteryStatus(),
    capacity: battery.battery_capacity ?? 0,
    charge_limit_enabled: limit.enabled,
    charge_limit: limit.limit,
    hysteresis: limit.hysteresis,
    manual_override: limit.manual_override,
    override: limit.manual_override ? "stop" : "none",
    plugged: chargerConnected(),
    reason: chargeReason(),
  } satisfies ChargeControl;
}

/** luyaz-core plugin/charge.rs `state_of`, without heat and ③ (fake-agent.mjs `/__lw/charge` fakes those). */
function chargeReason(): string {
  if (!chargerConnected()) return "unplugged";
  if (!chargingStopped()) return "none";
  if (limit.manual_override) return "manual";
  if (limit.enabled && (battery.battery_capacity ?? 0) > limit.limit - limit.hysteresis) return "limit";
  return "other";
}

/** luyaz-core api/sys_reads.rs battery: sysfs battery + usb. Charging stops cut the USB input to 0. */
// The battery ETA for a steady current (every sample the same), so
// the mock shows what the core would.
function mockEstimate(soc: number, ua: number, full: number, counter: number): EstimateReport {
  const target = limit.enabled ? limit.limit : 100;
  const plugged = chargerConnected();
  const base = { state: "ok" as const, target_pct: target, observed_at: Math.floor(Date.now() / 1000), samples: 36 };
  if (limit.enabled && chargingStopped() && !limit.manual_override && plugged) {
    return { ...base, kind: "paused_at_limit", minutes: null };
  }
  if (plugged && soc >= target && (ua >= 0 || Math.abs(ua) < 50_000)) return { ...base, kind: "reached_target", minutes: null };
  if (Math.abs(ua) < 50_000) return { ...base, kind: "unknown", minutes: null };
  if (ua > 0) return { ...base, kind: "charging_eta", minutes: Math.round(((full * (target - soc)) / 100 / ua) * 60) };
  return { ...base, kind: "discharging_eta", minutes: Math.round((counter / -ua) * 60) };
}

function sysfsBattery(): SysfsBattery {
  const status = batteryStatus();
  const charging = status === "Charging";
  const inputOn = chargerConnected() && !chargingStopped();
  const capacity = battery.battery_capacity ?? 0;
  const current = charging ? 1_200_000 : status === "Full" ? 40_000 : -350_000;
  const counter = Math.round(11_011_000 * capacity / 100);
  return {
    status,
    capacity,
    voltage_uv: 4_120_000,
    current_ua: current,
    temperature: 315,
    charge_full_uah: 11_011_000,
    charge_full_design_uah: 10_214_000,
    charge_counter_uah: counter,
    estimate: mockEstimate(capacity, current, 11_011_000, counter),
    cycle_count: 66,
    health: "Good",
    voltage_max_uv: 4_500_000,
    charger: {
      online: inputOn,
      voltage_uv: inputOn ? 9_000_000 : 31_000,
      current_ua: inputOn ? 800_000 : 0,
      input_current_limit_ua: inputOn ? 2_000_000 : 0,
    },
  };
}

function isObject(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === "object" && !Array.isArray(v);
}

/** serde `as_u64()`: non-negative integer. */
function asU64(v: unknown): number | undefined {
  return typeof v === "number" && Number.isInteger(v) && v >= 0 ? v : undefined;
}

function systemInfo(): DeviceSystem {
  const up = deviceUptime();
  // A little wobble so the dashboard is not frozen.
  const wobble = Math.round(Math.sin(up / 30) * 4000);
  return {
    localtime: deviceNow(),
    uptime: up,
    load: [26214 + wobble, 30146, 28835],
    memory: {
      total: 1_003_560_960,
      free: 218_734_592 + wobble * 64,
      shared: 9_842_688,
      buffered: 11_403_264,
      available: 461_172_736 + wobble * 64,
      cached: 256_401_408,
    },
    root: { total: 76_800, free: 0, used: 76_800, avail: 0 },
    tmp: { total: 490_020, free: 461_388, used: 28_632, avail: 461_388 },
    swap: { total: 0, free: 0 },
    // hostname / kernel intentionally absent: OpenWrt `system info` has neither.
  } satisfies DeviceSystem;
}

/** Common reboot effect: the core restarts (manual override is in memory only), uptime restarts. */
function rebootEffects(): void {
  bootAt = deviceNow();
  limit.manual_override = false;
}

// ── Routes ──────────────────────────────────────────────────────────────────

/** CPU temperature in milli-°C; drifts a little per read, hotter while charging. */
function thermalNow(ctx: Ctx): DeviceThermal {
  const base = 47000 + Math.round(Math.sin(ctx.now / 60000) * 1500);
  return { cpuss_temp: base } satisfies DeviceThermal;
}

export const routes: Route[] = [
  // GET /api/device (api/sys_reads.rs device) — /proc/sys/kernel/hostname, /proc/uptime, /proc/loadavg, /proc/version.
  {
    method: "GET",
    path: "/api/device",
    handler: () =>
      ok({
        hostname: "MU5250",
        uptime_secs: deviceUptime(),
        load_avg: [0.42, 0.38, 0.35],
        kernel: "Linux version 5.4.210 (builder@buildhost) (gcc version 9.3.0) #1 SMP PREEMPT",
      }),
  },
  // ubus zwrt_bsp.thermal get_cpu_temp (no core route; kept for old pages). `missing`: the key is absent ({}).
  {
    method: "GET",
    path: "/api/device/thermal",
    ownMissing: true,
    handler: (ctx) => ok(ctx.has("missing") ? ({} satisfies DeviceThermal) : thermalNow(ctx)),
  },
  {
    method: "GET",
    path: "/api/device/battery-info",
    handler: () => ok(clone(battery)),
  },
  {
    method: "GET",
    path: "/api/device/charger",
    handler: () => ok(clone(charger)),
  },
  {
    method: "GET",
    path: "/api/device/system",
    handler: () => ok(systemInfo()),
  },
  {
    // api/sys_reads.rs battery; "missing" = no battery directory (503).
    method: "GET",
    path: "/api/battery",
    handler: (ctx) => (ctx.has("missing") ? fail("no battery reading yet", 503) : ok(sysfsBattery())),
    ownMissing: true,
  },
  {
    method: "GET",
    path: "/api/device/charge-control",
    handler: () => ok(chargeControl()),
  },
  {
    // PUT /api/device/charge-control (api/charge.rs put)
    method: "PUT",
    path: "/api/device/charge-control",
    handler: (ctx: Ctx) => {
      if (!isObject(ctx.body)) return fail("invalid JSON", 400);
      const b = ctx.body;
      if (b.charging_stopped === true && !chargerConnected()) {
        return { status: 409, error: "没插电，不用停充", errorEn: "not plugged in" };
      }
      if (typeof b.charging_stopped === "boolean") {
        setCharging(!b.charging_stopped);
        limit.manual_override = b.charging_stopped;
      }
      if ("charge_limit_enabled" in b || "charge_limit" in b || "hysteresis" in b) {
        const enabled = typeof b.charge_limit_enabled === "boolean" ? b.charge_limit_enabled : limit.enabled;
        // Rust: as_u64().map(|v| v as u8) — truncates to 8 bits.
        const l = asU64(b.charge_limit);
        const h = asU64(b.hysteresis);
        const lim = l !== undefined ? l & 0xff : limit.limit;
        const hys = h !== undefined ? h & 0xff : limit.hysteresis;
        if (lim < 50 || lim > 100) return fail("limit must be 50-100", 400);
        if (hys < 1 || hys > 20) return fail("hysteresis must be 1-20", 400);
        limit.enabled = enabled;
        limit.limit = lim;
        limit.hysteresis = hys;
        limit.manual_override = false;
        if (enabled) enforce();
        else setCharging(true);
      }
      return ok(chargeControl());
    },
  },
  {
    // api/device_admin.rs power_save_read — a read served over POST; body passed to get_device_info.
    method: "POST",
    path: "/api/device/power-save",
    kind: "read",
    handler: (ctx: Ctx) => {
      if (ctx.body === undefined) return fail("invalid JSON", 400);
      const list = bodyField(ctx.body, "deviceInfoList");
      const out: PowerSave = {};
      if (Array.isArray(list)) {
        for (const k of list) {
          if (typeof k === "string" && k in deviceInfo) out[k] = deviceInfo[k];
        }
      }
      return ok(out);
    },
  },
  {
    // api/scenario.rs power_save — body passed as it is to set_device_info.
    method: "PUT",
    path: "/api/device/power-save",
    handler: (ctx: Ctx) => {
      if (ctx.body === undefined) return fail("invalid JSON", 400);
      if (ctx.has("fakesuccess")) return ok(null);
      const list = bodyField(ctx.body, "deviceInfoList");
      // The web page sends [{power_saver_mode}], the mobile apps {power_saver_mode}; accept both.
      const items = Array.isArray(list) ? list : [list];
      for (const item of items) {
        if (!isObject(item)) continue;
        const v = item.power_saver_mode;
        if (v === "0" || v === "1") deviceInfo.power_saver_mode = v;
      }
      return ok(null);
    },
  },
  {
    method: "GET",
    path: "/api/device/fast-boot",
    handler: () => ok({ fast_boot: deviceInfo.quicken_power_on ?? "0" } satisfies FastBoot),
  },
  {
    // api/device_admin.rs fast_boot_get / fast_boot_set
    method: "PUT",
    path: "/api/device/fast-boot",
    handler: (ctx: Ctx) => {
      if (ctx.body === undefined) return fail("invalid JSON", 400);
      const v = bodyField(ctx.body, "fast_boot");
      if (v !== "0" && v !== "1") return fail('fast_boot must be "0" or "1"', 400);
      if (!ctx.has("fakesuccess")) deviceInfo.quicken_power_on = v;
      return ok({ fast_boot: v } satisfies FastBoot);
    },
  },
  {
    // api.rs device_reboot — `device.reboot` (falls back to `system reboot`). server.ts adds the
    // reboot-token downtime; here only the post-boot state changes.
    method: "POST",
    path: "/api/device/reboot",
    handler: () => {
      rebootEffects();
      return ok(null);
    },
  },
  {
    // api/device_admin.rs poweroff — core device.poweroff. The mock stays up
    // (a real device is gone until someone presses its power button).
    method: "POST",
    path: "/api/device/poweroff",
    handler: () => ok({}),
  },
  {
    // api/device_admin.rs factory_reset — ubus device_reset (wipes settings, reboots).
    method: "POST",
    path: "/api/device/factory-reset",
    handler: () => {
      rebootEffects();
      Object.assign(deviceInfo, DEVICE_INFO_DEFAULTS);
      usb = { ...USB_DEFAULTS };
      limit.enabled = false;
      limit.limit = 80;
      limit.hysteresis = 5;
      setCharging(true);
      charger.otg_powerbank_state = 0;
      return ok(null);
    },
  },
  {
    method: "GET",
    path: "/api/usb/status",
    handler: () => ok(clone(usb)),
  },
  {
    // api/device_admin.rs usb_mode — `zwrt_bsp.usb set`.
    method: "PUT",
    path: "/api/usb/mode",
    handler: (ctx: Ctx) => {
      if (ctx.body === undefined) return fail("invalid JSON", 400);
      if (ctx.has("fakesuccess")) return ok(null);
      const mode = bodyField(ctx.body, "mode");
      if (typeof mode === "string" && ["debug", "mtp", "rndis"].includes(mode)) usb.mode = mode;
      return ok(null);
    },
  },
  {
    // `zwrt_bsp.powerbank set` with the body as it is (no core route).
    method: "PUT",
    path: "/api/usb/powerbank",
    handler: (ctx: Ctx) => {
      if (ctx.body === undefined) return fail("invalid JSON", 400);
      if (ctx.has("fakesuccess")) return ok(null);
      // Web page sends {state}, Android {otg_powerbank_state}; accept both.
      const raw = bodyField(ctx.body, "state") ?? bodyField(ctx.body, "otg_powerbank_state");
      if (raw === 1 || raw === "1" || raw === true) charger.otg_powerbank_state = 1;
      else if (raw === 0 || raw === "0" || raw === false) charger.otg_powerbank_state = 0;
      return ok(null);
    },
  },
];
