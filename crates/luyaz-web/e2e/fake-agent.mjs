// A stand-in for the agent on one port: /api/* and /__mock/* from the typed mock agent
// (e2e/mock-agent), anything else 404. From anywhere:
//   node crates/luyaz-web/e2e/fake-agent.mjs 19090
import http from "node:http";
import { spawn } from "node:child_process";

const PORT = Number(process.argv[2] ?? 19090);
const MOCK = PORT + 2;
const SERVER = new URL("./mock-agent/server.ts", import.meta.url).pathname;
const kids = [
  spawn(process.execPath, [SERVER], { env: { ...process.env, MOCK_PORT: String(MOCK), MOCK_QUIET: "1" }, stdio: "inherit" }),
];
process.on("exit", () => kids.forEach((k) => k.kill()));
process.on("SIGINT", () => process.exit(0));
process.on("SIGTERM", () => process.exit(0));

// /api/usb/status gets `mode_settable` as the agent adds it (false: the firmware has no setter,
// as on CN B31; absent: could not be checked, like the typed mock). POST /__lw/usb?settable=
// true|false|absent picks it (default absent).
let settable = "absent";

// /router/esim (e2e/router-esim.mjs): GET /__lw/esim = how many POSTs reached /api/esim/* (path only,
// never a body); POST /__lw/esim/reset = a fresh mock agent (the card and its 300 s switch cooldown
// live in the mock's memory; its tokens too, so log in again after).
const esimPosts = {};
const devicePosts = {};
const mockUp = () => new Promise((ok) => {
  const t = setInterval(() => http.get({ host: "127.0.0.1", port: MOCK, path: "/__mock/state" }, (r) => { r.resume(); clearInterval(t); ok(); }).on("error", () => {}), 200);
});

// /sms/forward (e2e/sms-forward.mjs): GET /__lw/fwd-config = the stored forwarding config, asked
// with the Bearer luyaz-web last sent (the mock honours only its newest token; tabs may not read
// the config raw once the page is migrated, proxy.rs secret_read).
// /router/device (e2e/device-charge.mjs): POST /__lw/charge?state=<name> lays the core's charge state
// over GET charge-control and answers its PUT as the core does in that state: "unplugged" refuses a
// stop (409), "savefail" cannot save (500), the others take nothing (503); no state = the typed mock.
const charging = { charging_stopped: false, manual_override: false, override: "none", plugged: true, reason: "none", battery_status: "Charging", capacity: 62, charge_limit_enabled: true, charge_limit: 80, hysteresis: 5 };
const stopped = { charging_stopped: true, battery_status: "Not charging" };
const CHARGE_STATES = {
  limit: { ...charging, ...stopped, reason: "limit", capacity: 80 },
  manual: { ...charging, ...stopped, reason: "manual", override: "stop", manual_override: true },
  heat: { ...charging, ...stopped, reason: "heat" },
  fullonce: { ...charging, reason: "full_once", override: "full_once", manual_override: true, capacity: 86 },
  heatfullonce: { ...charging, ...stopped, reason: "heat", override: "full_once", manual_override: true },
  unplugged: { ...charging, reason: "unplugged", plugged: false, battery_status: "Discharging" },
  unknown: { ...charging, reason: "unknown", plugged: null },
  savefail: charging,
};
let chargeState;
let lastAuth;
let holdExit = false;
let slowExit = 0;


function handler(req, res) {
  if (req.headers.authorization) lastAuth = req.headers.authorization;
  if (req.url === "/__lw/fwd-config") {
    const up = http.get({ host: "127.0.0.1", port: MOCK, path: "/api/sms/forward/config", headers: lastAuth ? { authorization: lastAuth } : {} }, (r) => {
      res.writeHead(r.statusCode, { "content-type": "application/json" });
      r.pipe(res);
    });
    up.on("error", () => { res.writeHead(502); res.end(); });
    return;
  }
  // /router/scenario (e2e/scenario.mjs): GET /__lw/scene = the engine state as stored (asked with the
  // Bearer luyaz-web last sent); PUT /__lw/scene = replace the config behind the page's back
  // (an empty scenarios list: the "not set up" card; no abroad scenario: "Add abroad scenario").
  if (req.url === "/__lw/scene") {
    const up = http.request({ host: "127.0.0.1", port: MOCK, path: "/api/scenario", method: req.method === "PUT" ? "PUT" : "GET", headers: { ...(lastAuth ? { authorization: lastAuth } : {}), "content-type": "application/json" } }, (r) => {
      res.writeHead(r.statusCode, { "content-type": "application/json" });
      r.pipe(res);
    });
    up.on("error", () => { res.writeHead(502); res.end(); });
    return req.pipe(up);
  }
  if (req.url === "/__lw/esim") {
    res.writeHead(200, { "content-type": "application/json" });
    return res.end(JSON.stringify(esimPosts));
  }
  if (req.url === "/__lw/esim/reset") {
    for (const k of Object.keys(esimPosts)) delete esimPosts[k];
    kids[0].once("exit", () => {
      kids[0] = spawn(process.execPath, [SERVER], { env: { ...process.env, MOCK_PORT: String(MOCK), MOCK_QUIET: "1" }, stdio: "inherit" });
      mockUp().then(() => { res.writeHead(204); res.end(); });
    });
    return void kids[0].kill();
  }
  if (req.method === "POST" && req.url.startsWith("/api/esim/")) esimPosts[req.url] = (esimPosts[req.url] ?? 0) + 1;
  // /router/device (e2e/device.mjs): GET /__lw/device = how many POSTs reached reboot / poweroff /
  // factory-reset (path only, never a body); POST /__lw/device/reset zeroes them.
  if (req.url === "/__lw/device/reset") {
    for (const k of Object.keys(devicePosts)) delete devicePosts[k];
    res.writeHead(204);
    return res.end();
  }
  if (req.url === "/__lw/device") {
    res.writeHead(200, { "content-type": "application/json" });
    return res.end(JSON.stringify(devicePosts));
  }
  if (req.method === "POST" && /^\/api\/device\/(reboot|poweroff|factory-reset)$/.test(req.url)) devicePosts[req.url] = (devicePosts[req.url] ?? 0) + 1;
  if (req.url.startsWith("/__lw/charge")) {
    chargeState = new URL(req.url, "http://x").searchParams.get("state") ?? undefined;
    res.writeHead(chargeState === undefined || Object.hasOwn(CHARGE_STATES, chargeState) ? 204 : 400);
    return res.end();
  }
  if (chargeState && req.url === "/api/device/charge-control") {
    const say = (code, v) => { res.writeHead(code, { "content-type": "application/json" }); res.end(JSON.stringify(v)); };
    if (req.method === "GET") return say(200, { ok: true, data: CHARGE_STATES[chargeState] });
    req.resume();
    if (chargeState === "unplugged") return say(409, { ok: false, error: "没插电，不用停充", error_en: "not plugged in", unplugged: true });
    if (chargeState === "savefail") return say(500, { ok: false, error: "没存上", error_en: "could not save: charge override: No space left on device (os error 28)" });
    return say(503, { ok: false, error: "mock: this state takes no writes" });
  }
  if (req.url.startsWith("/__lw/usb")) {
    settable = new URL(req.url, "http://x").searchParams.get("settable") ?? "absent";
    res.writeHead(204);
    return res.end();
  }
  if (req.method === "GET" && req.url.startsWith("/api/usb/status")) {
    const up = http.request({ host: "127.0.0.1", port: MOCK, path: req.url, method: "GET", headers: req.headers }, (r) => {
      let body = "";
      r.setEncoding("utf8");
      r.on("data", (c) => (body += c));
      r.on("end", () => {
        try {
          const v = JSON.parse(body);
          if (v?.data && typeof v.data === "object") {
            if (settable !== "absent") v.data.mode_settable = settable === "true";
            else delete v.data.mode_settable;
            // Synthetic Core projection for browser tests; never live device evidence.
            v.data.write_policies = Object.fromEntries(["usb.mode.set", "usb.attach.share", "usb.attach.fast_charge"].map((id) => {
              const status = id === "usb.mode.set" ? (settable === "false" ? "unsupported" : settable === "true" ? "supported" : "unknown") : "unknown";
              // as luyaz-api's usb_write_policy: supported + fresh + ready → ready, unsupported → denied
              const ready = status === "supported";
              return [id, { disposition: status === "unsupported" ? "denied" : ready ? "ready" : "human_preflight", assessment: {
                capability_id: id, status, reason: "no_evidence", evidence_ids: [], contradicting_evidence_ids: [],
                availability: { state: ready ? "ready" : "unknown", reason: "synthetic" },
                scope: { device_id: "synthetic", fingerprint: null, collector_id: "synthetic", generation: 0,
                  rule_revision: 1, adapter_revision: 1, component_revision: "synthetic", cohort: "unknown", context: {
                    ubus_epoch: null, usb_epoch: null, sim_epoch: null, connection_epoch: null, radio_mode: null } },
                freshness: { fresh: ready, max_age_seconds: 60, age_seconds: ready ? 0 : null }, validation: null,
                last_attempt_evidence_id: null, selected_dialect: null,
              } }];
            }));
          }
          body = JSON.stringify(v);
        } catch { /* not JSON: as it is */ }
        const h = { ...r.headers };
        delete h["content-length"];
        delete h["content-encoding"];
        res.writeHead(r.statusCode, h);
        res.end(body);
      });
    });
    up.on("error", () => { res.writeHead(502); res.end(); });
    return req.pipe(up);
  }
  // / (e2e/home.mjs): POST /__lw/home?hold=1 makes GET /api/services/chill keep saying exit "proxy"
  // (the exit write is accepted but the readback never shows it); ?hold=0 undoes it.
  if (req.url.startsWith("/__lw/home")) {
    const q = new URL(req.url, "http://x").searchParams;
    if (q.has("hold")) holdExit = q.get("hold") === "1";
    // ?slow=<ms>: the exit PUT answers that much later, so the pending state is there to be seen
    if (q.has("slow")) slowExit = Number(q.get("slow")) || 0;
    res.writeHead(204);
    return res.end();
  }
  if (slowExit && req.method === "PUT" && req.url.split("?")[0] === "/api/services/chill/exit" && !req.__slowed) {
    req.__slowed = true;
    req.pause();
    return void setTimeout(() => { req.resume(); handler(req, res); }, slowExit);
  }
  if (holdExit && req.method === "GET" && req.url.split("?")[0] === "/api/services/chill") {
    const up = http.request({ host: "127.0.0.1", port: MOCK, path: req.url, method: "GET", headers: req.headers }, (r) => {
      let body = "";
      r.setEncoding("utf8");
      r.on("data", (c) => (body += c));
      r.on("end", () => {
        try { const v = JSON.parse(body); if (v?.data?.exit) v.data.exit = "proxy"; body = JSON.stringify(v); } catch { /* as it is */ }
        const h = { ...r.headers };
        delete h["content-length"];
        delete h["content-encoding"];
        res.writeHead(r.statusCode, h);
        res.end(body);
      });
    });
    up.on("error", () => { res.writeHead(502); res.end(); });
    return req.pipe(up);
  }
  const api = req.url.startsWith("/api/") || req.url.startsWith("/__mock/");
  if (!api) { res.writeHead(404); return res.end(); }
  const up = http.request({ host: "127.0.0.1", port: MOCK, path: req.url, method: req.method, headers: req.headers }, (r) => {
    res.writeHead(r.statusCode, r.headers);
    r.pipe(res);
  });
  up.on("error", () => { res.writeHead(502); res.end(); });
  req.pipe(up);
}

http.createServer(handler).listen(PORT, "0.0.0.0", () => console.log(`[fake-agent] :${PORT} (mock :${MOCK})`));
