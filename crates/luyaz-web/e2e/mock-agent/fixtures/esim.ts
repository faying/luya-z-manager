// eSIM on a removable eUICC — stands in for the core's /api/esim/* (crate luyaz-esim, which drives lpac).
//
// Model: `card` is what lpac would read off the eUICC (chip info, profile
// list, pending notifications). Slow ops (switch / download / delete /
// notifications process) run as luyaz-esim's one job at a time: the POST
// returns {job_id, status:"running"} at once, the job finishes after a fixed
// delay and only then is the card changed. Completion is evaluated lazily on
// every request (no timers). While a job runs, profiles/notifications return
// the busy replies and nickname/delete return 409.
//
// Switch cooldown: 429 within 300 s of the last switch *attempt* (success or
// failure), as luyaz-esim `switch` does. The mock starts with the last
// attempt two days ago.
//
// Scenarios: "nosignal" (or airplane / mobile data off) makes the
// network-touching jobs (download, notifications process) end in error.
// "fakesuccess" makes a switch end as done + rebooting:true ("switched —
// rebooting to finish") while the card never actually changed — the
// unverified-reboot path the inventory flags (luyaz-esim `finish_job`).
// "esim-nick-refused" makes a rename fail (the page stops over-long names itself).
// "esim-busy" makes a switch wait out a busy card like luyaz-esim's catBusy
// retries: `attempts` +1 every 4 s, `message` "card busy — retrying (try N in
// 4 s)", until POST /api/esim/cancel (reason "cancelled") or 60 s ("card_busy").
//
// Dual-slot units (scenarios "esim-dual1" / "esim-dual2", luyaz-esim `pick`): a second eUICC
// ("card B", slot 2) next to the persona's card ("card A"). esim-dual1: slot 1 holds a plain SIM,
// slot 2 card B; esim-dual2: slot 1 card A, slot 2 card B. A request names its card by `slot`
// (`?slot=` / body) or `eid`; without either the only eSIM card answers (dual1) or the core
// refuses with 400 (dual2); a slot without an eSIM card or an unknown EID is 404. Dual-slot
// answers carry `slot` and `eid`. One job slot for both cards, as in luyaz-esim. Stricter than
// the core on purpose: on a dual-slot unit a write naming no card is refused (400), so a page that
// forgets to name the card fails its check.
//
// Persona: an eSTK.me-style card in the SIM slot; the enabled profile is a
// Taiwan travel eSIM (roams on Chunghwa); a China home-number profile and a
// Japan travel profile are disabled. Two notifications from the last switch
// (two days ago) are still pending.

import type { Route, Ctx, Reply } from "../lib.ts";
import { ok, fail, bodyField, clone } from "../lib.ts";
import { shared } from "../shared.ts";
import type {
  EsimStatus,
  EsimProfile,
  EsimProfiles,
  EsimNotification,
  EsimNotifications,
  EsimJob,
  EsimJobStarted,
} from "../../../src/lib/api/schemas/esim.ts";

const DEVICE_UTC_OFFSET_S = 8 * 3600; // device clock = Taiwan wall time labelled UTC
const SWITCH_COOLDOWN_SECS = 300; // luyaz-esim switch cooldown
const MAX_CODE_LEN = 512; // luyaz-esim MAX_CODE_LEN
const MAX_NICKNAME_LEN = 64; // luyaz-esim MAX_NICKNAME_LEN, bytes

/** How long each job kind takes in the mock (real: switch ≤ ~35 s, download up to minutes). */
const BUSY_EVERY_MS = 4000;
const BUSY_FOR_MS = 60000;
const JOB_MS: Record<EsimJob["kind"], number> = {
  "": 0,
  switch: 9000,
  download: 12000,
  delete: 5000,
  notifications: 4000,
};

// ── Card state ──────────────────────────────────────────────────────────────

interface Card {
  slot: number;
  chip: EsimStatus;
  profiles: EsimProfile[];
  notifications: EsimNotification[];
}

const chip: EsimStatus = {
  installed: true,
  eid: "89049000000000000000000000000041",
  default_smdp: null,
  root_smds: "lpa.ds.gsma.com",
  sgp22_version: "2.2.2",
  firmware_version: "3.1.0",
  free_nvm: 325632,
} satisfies EsimStatus;

// Made-up ICCIDs: country prefix + zeros (tools/privacy-scan.sh SCAN_FAKE_ID).
const ICCID_TW = "8988600000000000001";
const ICCID_CN = "8986000000000000002";
const ICCID_JP = "8981000000000000003";

const profiles: EsimProfile[] = [
  {
    iccid: ICCID_TW,
    isdpAid: "A0000005591010FFFFFFFF8900001100",
    profileState: "enabled",
    profileNickname: "台湾旅行",
    serviceProviderName: "Nova Travel",
    profileName: "Taiwan 20GB 10 Days",
    iconType: "none",
    icon: null,
    profileClass: "operational",
  },
  {
    iccid: ICCID_CN,
    isdpAid: "A0000005591010FFFFFFFF8900001000",
    profileState: "disabled",
    profileNickname: "国内主号",
    serviceProviderName: "China Mobile",
    profileName: "China Mobile eSIM",
    iconType: "none",
    icon: null,
    profileClass: "operational",
  },
  {
    iccid: ICCID_JP,
    isdpAid: "A0000005591010FFFFFFFF8900001200",
    profileState: "disabled",
    profileNickname: null,
    serviceProviderName: "Pacific Roam",
    profileName: "Japan 5GB 7 Days",
    iconType: "none",
    icon: null,
    profileClass: "operational",
  },
] satisfies EsimProfile[];

const SMDP: Record<string, string> = {
  [ICCID_TW]: "rsp.novatravel.example",
  [ICCID_CN]: "smdp.cmcc-esim.example",
  [ICCID_JP]: "smdp.pacificroam.example",
};

let nextSeq = 14;
const notifications: EsimNotification[] = [
  { seqNumber: 12, profileManagementOperation: "disable", notificationAddress: SMDP[ICCID_CN], iccid: ICCID_CN },
  { seqNumber: 13, profileManagementOperation: "enable", notificationAddress: SMDP[ICCID_TW], iccid: ICCID_TW },
] satisfies EsimNotification[];

const cardA: Card = { slot: 1, chip, profiles, notifications };

// Card B (dual-slot scenarios only): made-up EID and ICCIDs.
const ICCID_B1 = "8944000000000000011";
const ICCID_B2 = "8965000000000000012";
SMDP[ICCID_B1] = "smdp.bluesky.example";
SMDP[ICCID_B2] = "smdp.lionroam.example";
const cardB: Card = {
  slot: 2,
  chip: {
    installed: true,
    eid: "89049000000000000000000000005678",
    default_smdp: null,
    root_smds: "lpa.ds.gsma.com",
    sgp22_version: "2.3.0",
    firmware_version: "4.0.1",
    free_nvm: 201728,
  } satisfies EsimStatus,
  profiles: [
    {
      iccid: ICCID_B1,
      isdpAid: "A0000005591010FFFFFFFF8900001100",
      profileState: "enabled",
      profileNickname: "英国卡",
      serviceProviderName: "Bluesky Mobile",
      profileName: "UK Unlimited",
      iconType: "none",
      icon: null,
      profileClass: "operational",
    },
    {
      iccid: ICCID_B2,
      isdpAid: "A0000005591010FFFFFFFF8900001000",
      profileState: "disabled",
      profileNickname: null,
      serviceProviderName: "Lion Roam",
      profileName: "Singapore 3GB",
      iconType: "none",
      icon: null,
      profileClass: "operational",
    },
  ] satisfies EsimProfile[],
  notifications: [],
};

type Picked = { card: Card; dual: boolean } | Reply;

/** luyaz-esim `pick`: the card a request names (`slot`, or `eid`), or the only eSIM card. */
function pick(ctx: Ctx, eid: string | null, slot: number | null = null): Picked {
  const want = eid?.trim().toUpperCase() || null;
  const dual1 = ctx.has("esim-dual1");
  const dual2 = ctx.has("esim-dual2");
  if (!dual1 && !dual2) {
    if (slot !== null && slot !== 1) return fail("no eSIM card in that slot", 404);
    if (want && want !== cardA.chip.eid) return fail("no eSIM card with that EID here", 404);
    return { card: cardA, dual: false };
  }
  const cards = dual2 ? [cardA, cardB] : [cardB];
  if (slot !== null) {
    const c = cards.find((x) => x.slot === slot);
    return c ? { card: c, dual: true } : fail("no eSIM card in that slot", 404);
  }
  if (want) {
    const c = cards.find((x) => x.chip.eid === want);
    return c ? { card: c, dual: true } : fail("no eSIM card with that EID here", 404);
  }
  if (cards.length > 1) return fail("two eSIM cards: say which one (eid)", 400);
  return { card: cards[0], dual: true };
}

const isPicked = (p: Picked): p is { card: Card; dual: boolean } => "card" in p;

/** `?slot=N` of a GET (null: none). */
function slotQ(ctx: Ctx): number | null {
  const s = ctx.query.get("slot");
  return s && /^[12]$/.test(s) ? Number(s) : null;
}

/** A write's card; on a dual-slot unit the mock wants it named (see the header). */
function pickWrite(ctx: Ctx): Picked {
  const eid = bodyStr(ctx.body, "eid");
  const raw = bodyField(ctx.body, "slot");
  const slot = raw === 1 || raw === 2 ? raw : null;
  if ((ctx.has("esim-dual1") || ctx.has("esim-dual2")) && !eid && slot === null) return fail("slot required (mock: name the card)", 400);
  return pick(ctx, eid, slot);
}

/** luyaz-esim `with_card`. */
function withCard<T extends object>(data: T, p: { card: Card; dual: boolean }): T {
  return p.dual ? { ...data, slot: p.card.slot, eid: p.card.chip.eid } : data;
}

// ── Job slot ────────────────────────────────────────────────────────────────

const job: EsimJob = {
  id: 0,
  kind: "",
  status: "idle",
  message: "",
  iccid: "",
  started_unix: 0,
  finished_unix: 0,
  rebooting: false,
} satisfies EsimJob;
/** luyaz-esim fields the old schema lacks: `reason`, `attempts`, `deadline_s`. */
const jobX = job as EsimJob & { reason?: string; attempts?: number; deadline_s?: number };

interface Pending {
  dueMs: number;
  run: () => { ok: boolean; message: string; rebooting?: boolean; reason?: string };
  /** esim-busy: when the busy retries started (ms). */
  busySince?: number;
}
let pending: Pending | null = null;

/** Real unix seconds of the last switch attempt (drives the cooldown). */
let lastSwitchAttempt = Math.floor(Date.now() / 1000) - 2 * 86400;

const devSecs = (ms: number) => Math.floor(ms / 1000) + DEVICE_UTC_OFFSET_S;

/** Finish the running job if its time has come (luyaz-esim `finish_job`). */
function tick(ctx: Ctx): void {
  if (pending?.busySince !== undefined && ctx.now < pending.dueMs) {
    const tries = 1 + Math.floor((ctx.now - pending.busySince) / BUSY_EVERY_MS);
    jobX.attempts = tries;
    job.message = `card busy — retrying (try ${tries + 1} in ${BUSY_EVERY_MS / 1000} s)`;
  }
  if (!pending || ctx.now < pending.dueMs) return;
  const p = pending;
  pending = null;
  const r = p.run();
  job.status = r.ok ? "done" : "error";
  job.message = r.message;
  job.rebooting = r.rebooting ?? false;
  jobX.reason = r.reason ?? "";
  job.finished_unix = devSecs(p.dueMs);
}

const running = () => pending !== null;

function startJob(ctx: Ctx, kind: EsimJob["kind"], iccid: string, run: Pending["run"]): number | null {
  if (running()) return null;
  job.id += 1;
  job.kind = kind;
  job.status = "running";
  job.message = "";
  job.iccid = iccid;
  job.started_unix = devSecs(ctx.now);
  job.finished_unix = 0;
  job.rebooting = false;
  jobX.reason = "";
  jobX.attempts = 0;
  jobX.deadline_s = kind === "switch" ? 505 : 0;
  pending = { dueMs: ctx.now + JOB_MS[kind], run };
  return job.id;
}

function started(id: number): Reply {
  const data: EsimJobStarted = { job_id: id, status: "running" };
  return ok(data);
}

const BUSY = "operation in progress";

function netUp(ctx: Ctx): boolean {
  return !shared.airplane && shared.mobileData && !ctx.has("nosignal");
}

function isObj(b: unknown): b is Record<string, unknown> {
  return !!b && typeof b === "object" && !Array.isArray(b);
}

/** luyaz-esim `body_str` — trimmed, non-empty string. */
function bodyStr(b: unknown, k: string): string | null {
  const v = bodyField(b, k);
  if (typeof v !== "string") return null;
  const t = v.trim();
  return t ? t : null;
}

/** luyaz-esim `valid_iccid` — 18..=20 ASCII digits. */
const validIccid = (s: string) => /^\d{18,20}$/.test(s);

// eslint-disable-next-line no-control-regex
const hasControl = (s: string) => /[\u0000-\u001f\u007f-\u009f]/.test(s);

function pushNotification(c: Card, op: string, iccid: string): void {
  c.notifications.push({
    seqNumber: nextSeq++,
    profileManagementOperation: op,
    notificationAddress: SMDP[iccid] ?? "smdp.unknown.example",
    iccid,
  });
}

// ── Read handlers ───────────────────────────────────────────────────────────

/** GET /api/esim/status — luyaz-esim `status` (lpac chip info). */
function status(ctx: Ctx): Reply {
  tick(ctx);
  const p = pick(ctx, ctx.query.get("eid"), slotQ(ctx));
  if (!isPicked(p)) return p;
  return { data: withCard(clone(p.card.chip), p), delayMs: 600 };
}

/** GET /api/esim/profiles — luyaz-esim `profiles` (lpac profile list). */
function profilesGet(ctx: Ctx): Reply {
  tick(ctx);
  if (running()) {
    const busy: EsimProfiles = { installed: true, busy: true, profiles: null };
    return ok(busy);
  }
  const p = pick(ctx, ctx.query.get("eid"), slotQ(ctx));
  if (!isPicked(p)) return p;
  const data: EsimProfiles = { installed: true, busy: false, profiles: clone(p.card.profiles) };
  return { data: withCard(data, p), delayMs: 500 };
}

/** GET /api/esim/notifications — luyaz-esim `notifications` (lpac notification list). */
function notificationsGet(ctx: Ctx): Reply {
  tick(ctx);
  if (running()) {
    const none: EsimNotifications = null;
    return ok(none);
  }
  const p = pick(ctx, ctx.query.get("eid"), slotQ(ctx));
  if (!isPicked(p)) return p;
  const data: EsimNotifications = clone(p.card.notifications);
  return { data, delayMs: 400 };
}

/** GET /api/esim/job — luyaz-esim `job` (held in memory). */
function jobGet(ctx: Ctx): Reply {
  tick(ctx);
  return ok(clone(job));
}

// ── Write handlers ──────────────────────────────────────────────────────────

/** POST /api/esim/nickname — luyaz-esim `nickname`. Synchronous; `{ok:true}` with no data. */
function nickname(ctx: Ctx): Reply {
  tick(ctx);
  if (running()) return fail(BUSY, 409);
  if (!isObj(ctx.body)) return fail("invalid JSON", 400);
  const iccid = bodyStr(ctx.body, "iccid");
  if (!iccid || !validIccid(iccid)) return fail("invalid iccid", 400);
  const pk = pickWrite(ctx);
  if (!isPicked(pk)) return pk;
  const profiles = pk.card.profiles;
  const raw = ctx.body.nickname;
  const nick = typeof raw === "string" ? raw.trim() : "";
  if (Buffer.byteLength(nick, "utf8") > MAX_NICKNAME_LEN || ctx.has("esim-nick-refused")) return fail("nickname too long", 400);
  const p = profiles.find((x) => x.iccid === iccid);
  if (!p) return fail("lpac: es10c_set_nickname: iccidOrAidNotFound (code -1)", 502);
  p.profileNickname = nick === "" ? null : nick;
  return { delayMs: 400 };
}

/** POST /api/esim/switch — luyaz-esim `switch`. */
function switchProfile(ctx: Ctx): Reply {
  tick(ctx);
  if (!isObj(ctx.body)) return fail("invalid JSON", 400);
  const iccid = bodyStr(ctx.body, "iccid");
  if (!iccid || !validIccid(iccid)) return fail("invalid iccid", 400);
  const pk = pickWrite(ctx);
  if (!isPicked(pk)) return pk;
  const card = pk.card;
  const profiles = card.profiles;
  const now = Math.floor(ctx.now / 1000);
  if (lastSwitchAttempt !== 0 && now - lastSwitchAttempt < SWITCH_COOLDOWN_SECS) {
    const wait = SWITCH_COOLDOWN_SECS - (now - lastSwitchAttempt);
    return fail(`card needs a cooldown after the last switch attempt — wait ${wait}s and retry`, 429);
  }
  const fake = ctx.has("fakesuccess");
  if (ctx.has("esim-busy")) {
    const id = startJob(ctx, "switch", iccid, () => ({
      ok: false,
      message: `card is busy (catBusy) — still busy after ${jobX.attempts} tries`,
      reason: "card_busy",
    }));
    if (id === null) return fail(BUSY, 409);
    jobX.attempts = 1;
    job.message = `card busy — retrying (try 2 in ${BUSY_EVERY_MS / 1000} s)`;
    pending!.busySince = ctx.now;
    pending!.dueMs = ctx.now + BUSY_FOR_MS;
    lastSwitchAttempt = now;
    return started(id);
  }
  // 1117-E4: the profile the screen saw enabled ("" = none); another one on the card → nothing sent
  const expect = typeof ctx.body.expect_enabled === "string" ? ctx.body.expect_enabled.trim() : null;
  const id = startJob(ctx, "switch", iccid, () => {
    if (expect !== null && (profiles.find((p) => p.profileState === "enabled")?.iccid ?? "") !== expect) {
      return { ok: false, reason: "state_changed",
        message: "the card's enabled profile changed since this screen was read: nothing was sent to the card; refresh and try again" };
    }
    const target = profiles.find((p) => p.iccid === iccid);
    if (!target) return { ok: false, message: "lpac: es10c_enable_profile: iccidOrAidNotFound (code -1)" };
    if (target.profileState === "enabled") {
      return { ok: false, message: "lpac: es10c_enable_profile: profileNotInDisabledState (code -1)" };
    }
    // Fast path didn't converge → the core reports done and reboots. Under
    // fakesuccess the card is left as it was.
    if (fake) return { ok: true, message: "switched — rebooting to finish", rebooting: true };
    const old = profiles.find((p) => p.profileState === "enabled");
    if (old) {
      old.profileState = "disabled";
      pushNotification(card, "disable", old.iccid);
    }
    target.profileState = "enabled";
    pushNotification(card, "enable", target.iccid);
    return { ok: true, message: "switched — no reboot needed" };
  });
  if (id === null) return fail(BUSY, 409);
  lastSwitchAttempt = now;
  return started(id);
}

/** POST /api/esim/cancel — luyaz-esim `cancel`: stops a switch's busy-card retries only. */
function cancel(ctx: Ctx): Reply {
  tick(ctx);
  if (!pending || job.kind !== "switch") return fail("no switch to stop", 409);
  if (pending.busySince === undefined) return fail("the switch is past the card step", 409);
  const tries = jobX.attempts ?? 0;
  pending.dueMs = ctx.now + 500; // the core sees the cancel within its 1 s sleep step
  pending.busySince = undefined;
  pending.run = () => ({
    ok: false,
    message: `card is busy (catBusy) — retries stopped after ${tries} tries`,
    reason: "cancelled",
  });
  return ok({});
}

let downloads = 0;

/** POST /api/esim/download — luyaz-esim `download`. Downloads (never enables), then processes notifications. */
function download(ctx: Ctx): Reply {
  tick(ctx);
  if (!isObj(ctx.body)) return fail("invalid JSON", 400);
  const code = bodyStr(ctx.body, "code");
  if (!code) return fail("missing activation code", 400);
  if (code.length > MAX_CODE_LEN || hasControl(code)) return fail("invalid activation code", 400);
  const confRaw = ctx.body.confirmation_code;
  const conf = typeof confRaw === "string" ? confRaw.trim() : "";
  if (conf.length > MAX_CODE_LEN || hasControl(conf)) return fail("invalid confirmation code", 400);
  const pk = pickWrite(ctx);
  if (!isPicked(pk)) return pk;
  const { chip, profiles, notifications } = pk.card;
  const online = netUp(ctx);
  const id = startJob(ctx, "download", "", () => {
    // lpac activation code: LPA:1$<smdp>$<matchingId>[$...]
    const m = /^LPA:1\$([^$]+)\$([^$]*)/.exec(code);
    if (!m) return { ok: false, message: "lpac: es10b_get_euicc_challenge_and_info: invalid activation code (code -1)" };
    if (!online) return { ok: false, message: `lpac: es9p_initiate_authentication: curl: Could not resolve host: ${m[1]} (code -1)` };
    const size = 38912;
    if ((chip.free_nvm ?? 0) < size) return { ok: false, message: "lpac: es10b_load_bound_profile_package: insufficientMemory (code -1)" };
    downloads += 1;
    const iccid = `8985235092301${String(1200 + downloads).padStart(6, "0")}${downloads % 10}`;
    SMDP[iccid] = m[1];
    profiles.push({
      iccid,
      isdpAid: `A0000005591010FFFFFFFF89000013${String(downloads).padStart(2, "0")}`,
      profileState: "disabled",
      profileNickname: null,
      serviceProviderName: "Nova Travel",
      profileName: "Asia 10GB 15 Days",
      iconType: "none",
      icon: null,
      profileClass: "operational",
    });
    chip.free_nvm = (chip.free_nvm ?? 0) - size;
    // `notification process -a -r` delivers and removes every pending notification.
    notifications.length = 0;
    return { ok: true, message: "profile downloaded" };
  });
  if (id === null) return fail(BUSY, 409);
  return started(id);
}

/** POST /api/esim/delete — luyaz-esim `delete`. Checks the card first; refuses the enabled profile. */
function deleteProfile(ctx: Ctx): Reply {
  tick(ctx);
  if (!isObj(ctx.body)) return fail("invalid JSON", 400);
  const iccid = bodyStr(ctx.body, "iccid");
  if (!iccid || !validIccid(iccid)) return fail("invalid iccid", 400);
  if (running()) return fail(BUSY, 409);
  const pk = pickWrite(ctx);
  if (!isPicked(pk)) return pk;
  const card = pk.card;
  const { chip, profiles, notifications } = card;
  const p = profiles.find((x) => x.iccid === iccid);
  if (!p) return fail("profile not found", 404);
  if (p.profileState === "enabled") return fail("this profile is in use: switch to another one, then delete it", 400);
  const online = netUp(ctx);
  const id = startJob(ctx, "delete", iccid, () => {
    const i = profiles.findIndex((x) => x.iccid === iccid);
    if (i < 0) return { ok: false, message: "lpac: es10c_delete_profile: iccidOrAidNotFound (code -1)" };
    profiles.splice(i, 1);
    chip.free_nvm = (chip.free_nvm ?? 0) + 38912;
    // Best-effort notification delivery: offline, the delete notification stays pending.
    if (online) notifications.length = 0;
    else pushNotification(card, "delete", iccid);
    return { ok: true, message: "profile deleted" };
  });
  if (id === null) return fail(BUSY, 409);
  return started(id);
}

/** POST /api/esim/notifications/process — luyaz-esim `notifications_process`. Body ignored. */
function notificationsProcess(ctx: Ctx): Reply {
  tick(ctx);
  const pk = pickWrite(ctx);
  if (!isPicked(pk)) return pk;
  const { notifications } = pk.card;
  const online = netUp(ctx);
  const id = startJob(ctx, "notifications", "", () => {
    if (notifications.length > 0 && !online) {
      const addr = notifications[0].notificationAddress;
      return { ok: false, message: `lpac: es9p_handle_notification: curl: Could not resolve host: ${addr} (code -1)` };
    }
    notifications.length = 0;
    return { ok: true, message: "notifications processed" };
  });
  if (id === null) return fail(BUSY, 409);
  return started(id);
}

// ── Routes ──────────────────────────────────────────────────────────────────

export const routes: Route[] = [
  { method: "GET", path: "/api/esim/status", handler: status },
  { method: "GET", path: "/api/esim/profiles", handler: profilesGet },
  { method: "GET", path: "/api/esim/notifications", handler: notificationsGet },
  { method: "GET", path: "/api/esim/job", handler: jobGet },
  { method: "POST", path: "/api/esim/switch", handler: switchProfile },
  { method: "POST", path: "/api/esim/cancel", handler: cancel },
  { method: "POST", path: "/api/esim/download", handler: download },
  { method: "POST", path: "/api/esim/nickname", handler: nickname },
  { method: "POST", path: "/api/esim/delete", handler: deleteProfile },
  { method: "POST", path: "/api/esim/notifications/process", handler: notificationsProcess },
];
