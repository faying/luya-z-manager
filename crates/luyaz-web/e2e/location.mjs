// Device Location browser check (lost-found.md §4, Design Review state table). The core's
// answers (/tools/location/*) and the Maps JavaScript API are stand-ins in the browser; nothing
// goes to Google. Run against a local luyaz-web with its test password set to x.
import assert from "node:assert/strict";
import { chromium } from "@playwright/test";

const KEY = "AIzaSyTEST-key_0123456789abcdefghijklmn";
const web = process.env.WEB ?? "http://127.0.0.1:18081";
const login = await fetch(web + "/login", {
  method: "POST", redirect: "manual",
  headers: { origin: new URL(web).origin, "content-type": "application/x-www-form-urlencoded" },
  body: "password=x&next=/",
});
const sid = /lw_sid=([0-9a-f]+)/.exec(login.headers.get("set-cookie") ?? "")?.[1];
assert.ok(sid, "test login");

const T0 = 1_800_000_000; // device wall clock (local digits labelled UTC)
function fix(job, o = {}) {
  return {
    job, t: T0 + job * 60, utc_offset: 28800, clock_trusted: true, source: "web", method: "wifi",
    lat: 1.25 + job / 1000, lng: 2.5, road_lat: 1.25 + job / 1000, road_lng: 2.5, gcj: false,
    accuracy_m: 30, address: "Road " + job, address_level: "street", mcc: 310, age_s: 120,
    sent_summary: { wifi: 2, cell: { radio: "lte", mcc: 310, mnc: 260, cell: 54321 } }, ...o,
  };
}

// what the stand-in core says; each step of the check changes it
const core = {
  key: { saved: true, hint: "klmn", key: KEY },
  job: null,
  fix: fix(1),
  history: [fix(1)],
  limits: { web: { left: 5, retry_in_s: null }, mcp: { left: 5, retry_in_s: null } },
  clock: { trusted: true, utc_offset: 28800 },
  trigger: { state: "started", job: 2 },
  oldCore: false,
  lastReads: 0,
  posts: 0,
};

const browser = await chromium.launch(process.env.PW_EXE ? { executablePath: process.env.PW_EXE } : { channel: "chrome" });
try {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  await context.addCookies([{ name: "lw_sid", value: sid, url: web }, { name: "u60_lang", value: "en", url: web }]);

  async function open(width = 1280, { clock = false } = {}) {
    const page = await context.newPage();
    if (clock) await page.clock.install();
    await page.setViewportSize({ width, height: 900 });
    await page.route(web + "/tools/location/key", async (route) => {
      const r = route.request();
      if (r.method() === "POST") {
        const k = r.postDataJSON().key;
        if (k === "") core.key = { saved: false, hint: null, key: null };
        else if (k === "rejected-key-0123456789") return route.fulfill({ status: 422, json: { code: "key_rejected", error: "Google rejected the key" } });
        else core.key = { saved: true, hint: k.slice(-4), key: k };
      }
      return route.fulfill({ json: core.key });
    });
    await page.route(web + "/tools/location/last", (route) => {
      core.lastReads++;
      if (core.oldCore) return route.fulfill({ status: 404, json: { code: "old_core", error: "not here" } });
      return route.fulfill({ json: { job: core.job, fix: core.fix, key: { saved: core.key.saved }, limits: core.limits, clock: core.clock } });
    });
    await page.route(web + "/tools/location/history*", (route) => {
      const limit = Number(new URL(route.request().url()).searchParams.get("limit"));
      return route.fulfill({ json: { items: core.history.slice(0, limit), total: core.history.length } });
    });
    await page.route(web + "/tools/location/locate", (route) => {
      core.posts++;
      if (core.oldCore) return route.fulfill({ status: 404, json: { code: "old_core" } });
      const st = core.trigger;
      if (st.state === "started") core.job = { id: st.job, source: "web", state: "running", outcome: null, elapsed_s: 0, sent: [] };
      if (st.state === "reused") core.fix = { ...core.fix, age_s: st.age_s };
      return route.fulfill({ json: st });
    });
    await page.route("https://maps.googleapis.com/maps/api/js?*", async (route) => {
      assert.equal(new URL(route.request().url()).searchParams.get("key"), core.key.key);
      if (core.mapsFail) return route.abort();
      await route.fulfill({ contentType: "text/javascript", body: `(() => {
        const log = window.__maps = { maps: [], markers: [], circles: [] };
        class Map { constructor(el, o) { this.o = o; this.zoom = 18; log.maps.push(this); el.textContent = "map"; }
          fitBounds(b) { this.bounds = b; } getZoom() { return this.zoom; } setZoom(z) { this.zoom = z; } setOptions(o) { Object.assign(this.o, o); } }
        class Circle { constructor(o) { this.o = o; log.circles.push(this); } getBounds() { return "b"; }
          setCenter(p) { this.o.center = p; } setRadius(r) { this.o.radius = r; } setOptions(o) { Object.assign(this.o, o); } }
        class Marker { constructor(o) { this.o = o; log.markers.push(this); } setPosition(p) { this.o.position = p; }
          getIcon() { return this.o.icon; } setIcon(i) { this.o.icon = i; } }
        const libs = { maps: { Map, Circle }, marker: { Marker } };
        window.google = { maps: { importLibrary: async (n) => libs[n], SymbolPath: { CIRCLE: 0 },
          event: { addListenerOnce: (m, n, f) => f() } } };
        window[new URL(document.currentScript.src).searchParams.get("callback")]();
      })();` });
    });
    await page.goto(web + "/tools/location");
    return page;
  }
  const text = (page, id) => page.locator("#loc-" + id).innerText();

  // 1. a result under five minutes old: shown at once, nothing located
  let page = await open();
  await page.getByText("Road 1").waitFor();
  assert.match(await text(page, "meta"), /^2 min ago · Wi-Fi · accuracy about 30 m$/);
  assert.equal(core.posts, 0, "fresh enough: no new lookup");
  await page.waitForFunction(() => window.__maps?.markers.length === 1);
  assert.deepEqual(await page.evaluate(() => window.__maps.markers[0].o.position), { lat: 1.251, lng: 2.5 });
  assert.equal(await page.evaluate(() => window.__maps.maps[0].zoom), 16, "never closer than 16");
  assert.equal(await page.evaluate(() => window.__maps.maps[0].o.mapId), undefined, "no mapId: the grey styles apply");
  assert.ok(await page.evaluate(() => window.__maps.maps[0].o.styles.length > 5));
  assert.equal(await page.locator("[role=status]").count(), 1, "one status region");
  assert.ok(await page.locator("#loc-recent").isHidden(), "one entry: no recent list");
  assert.ok(await page.locator("#loc-key-saved").isVisible());
  assert.ok(await page.locator("#loc-key-entry").isHidden(), "the key input is not shown when a key is kept");
  assert.match(await page.locator("#loc-open").getAttribute("href"), /query=1\.251000%2C2\.500000/);

  // 2. press: progress on the button, then the new address, announced
  core.trigger = { state: "started", job: 2 };
  await page.locator("#loc-go").click();
  await page.waitForFunction(() => document.getElementById("loc-go").textContent.startsWith("Locating · "));
  assert.ok(await page.locator("#loc-go").isDisabled());
  assert.equal(await text(page, "addr"), "Road 1", "the old result stays while locating");
  core.job = { id: 2, source: "web", state: "done", outcome: "ok", elapsed_s: 9,
    sent: [{ wifiAccessPoints: [{ macAddress: "04:00:5e:00:53:01", signalStrength: -40 }, { macAddress: "14:00:5e:00:53:01", signalStrength: -67 }], considerIp: false }] };
  core.fix = fix(2, { age_s: 1 });
  core.history = [fix(2, { age_s: 1 }), fix(1, { age_s: 180 })];
  await page.getByText("Road 2").first().waitFor();
  await page.waitForFunction(() => document.getElementById("loc-say").textContent === "Located: Road 2");
  assert.equal(await text(page, "go"), "Locate again");
  assert.ok(await page.locator("#loc-recent").isVisible(), "two entries: the list");
  assert.match(await page.locator(".loc-row").first().innerText(), /Road 2\s*Current/);
  await page.locator("#loc-details summary").click();
  assert.match(await text(page, "sent"), /Wi-Fi · 2 hotspots[\s\S]*04:00:5e:00:53:01 · -40 dBm[\s\S]*IP-based location: off/);

  // 3. a history row: the whole block switches; a new result does not take the screen
  await page.locator(".loc-row").nth(1).click();
  assert.equal(await text(page, "addr"), "Road 1");
  assert.match(await text(page, "meta"), /^History · \d\d-\d\d \d\d:\d\d · Wi-Fi/);
  assert.equal(await page.locator(".loc-row").nth(1).getAttribute("aria-current"), "true");
  assert.ok(await page.locator("#loc-latest").isVisible());
  await page.locator("#loc-latest").click();
  assert.equal(await text(page, "addr"), "Road 2");
  assert.ok(await page.locator("#loc-latest").isHidden());

  // 4. a failure: the old result greyed, the reason and its time, "Try again"; key → change it
  core.trigger = { state: "started", job: 3 };
  core.job = null;
  await page.locator("#loc-go").click();
  core.job = { id: 3, source: "web", state: "done", outcome: "key_rejected", error_en: "Google rejected the key", elapsed_s: 2, sent: [] };
  await page.getByText(/Google rejected the key · showing the result from \d\d:\d\d/).waitFor();
  assert.equal(await text(page, "addr"), "Road 2");
  assert.ok(await page.locator("#loc-card").evaluate((n) => n.classList.contains("is-stale")));
  assert.equal(await text(page, "go"), "Try again");
  assert.equal(await page.locator("#loc-say").textContent(), "Google rejected the key");
  assert.ok(!(await page.locator(".loc-row").first().innerText()).includes("Current"), "no row is current after a failure");
  await page.getByText("Change the key ›").click();
  assert.ok(await page.locator("#loc-key-entry").isVisible());
  assert.equal(await page.evaluate(() => document.activeElement.id), "loc-key");
  await page.locator("#loc-key").fill("rejected-key-0123456789");
  await page.locator("#loc-key-save").click();
  await page.getByText("Google rejected the key. Check its API restrictions.").waitFor();
  assert.equal(core.key.key, KEY, "a refused key is not kept");

  // 5. the hourly allowance
  core.trigger = { state: "rate_limited", retry_in_s: 600 };
  core.job = { ...core.job, state: "done" };
  await page.locator("#loc-go").click();
  await page.waitForFunction(() => /^Can locate again after \d\d:\d\d$/.test(document.getElementById("loc-go").textContent));
  assert.ok(await page.locator("#loc-go").isDisabled());
  await page.close();

  // 6. over five minutes old: located on arrival; leaving and coming back follows the same job
  core.job = { id: 3, source: "web", state: "done", outcome: "ok", elapsed_s: 2, sent: [] };
  core.fix = fix(2, { age_s: 400 });
  core.trigger = { state: "started", job: 4 };
  core.posts = 0;
  page = await open();
  await page.waitForFunction(() => document.getElementById("loc-go").textContent.startsWith("Locating · "));
  assert.equal(core.posts, 1);
  assert.ok(await page.locator("#loc-card").evaluate((n) => n.classList.contains("is-stale")), "over five minutes: grey");
  await page.close();
  page = await open();
  await page.waitForFunction(() => document.getElementById("loc-go").textContent.startsWith("Locating · "));
  assert.equal(core.posts, 1, "a running job is followed, not started again");
  core.job = { id: 4, source: "web", state: "done", outcome: "ok", elapsed_s: 8, sent: [] };
  core.fix = fix(4, { age_s: 0, method: "cell", accuracy_m: 2400, address: "Springfield", address_level: "area" });
  core.history = [core.fix, fix(2), fix(1)];
  await page.waitForFunction(() => document.getElementById("loc-addr").textContent === "Around Springfield");
  assert.match(await text(page, "meta"), /Cell tower · accuracy about 2\.4 km/);
  await page.close();

  // 7. the clock is not set: relative age still, absolute times as —:—
  core.clock = { trusted: false, utc_offset: 28800 };
  core.history = core.history.map((f) => ({ ...f, clock_trusted: false,
    address: "Zacatecas 173, Roma Nte., Cuauhtémoc, 06700 Ciudad de México, CDMX, México " + f.job }));
  core.fix = { ...core.fix, clock_trusted: false, age_s: 30 };
  page = await open(390);
  await page.locator("#loc-clock").waitFor();
  assert.match(await page.locator(".loc-row").first().innerText(), /—-— —:—/);
  // mobile: no sideways scroll, buttons full width
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth ? [] :
    [...document.querySelectorAll("main *")].filter((n) => n.getBoundingClientRect().right > innerWidth + 1).slice(0, 8).map((n) => n.id || n.className || n.nodeName));
  assert.deepEqual(overflow, [], "no mobile horizontal overflow");
  const go = await page.locator("#loc-go").boundingBox();
  assert.ok(go.height >= 44 && go.width > 300, JSON.stringify(go));
  assert.ok(await page.locator(".loc-row__tag").first().isHidden(), "the source moves into the meta line");
  await page.close();

  // 8. the map script does not load: one line with the link
  core.clock = { trusted: true, utc_offset: 28800 };
  core.mapsFail = true;
  page = await open();
  await page.locator("#loc-map-fail").waitFor();
  assert.ok(await page.locator("#loc-map").isHidden());
  assert.ok(await page.locator("#loc-addr").isVisible());
  core.mapsFail = false;
  await page.close();

  // 11. the first lookup fails with nothing to show: the reason, the way to the key and the serving
  // cell it saw; no map link to open
  const CELL = { radioType: "lte", cellTowers: [{ mobileCountryCode: 334, mobileNetworkCode: 20, cellId: 777001 }] };
  const saved = { fix: core.fix, history: core.history };
  core.fix = null;
  core.history = [];
  core.job = { id: 6, source: "web", state: "done", outcome: "key_rejected", error_en: "Google rejected the key", elapsed_s: 2, sent: [], cell: CELL };
  // nothing to show: the page locates on arrival; the core says the job is the one that failed
  core.trigger = { state: "joined", job: 6 };
  page = await open();
  // the joined job's end is announced
  await page.waitForFunction(() => document.getElementById("loc-say").textContent === "Google rejected the key");
  assert.equal(await text(page, "addr"), "Google rejected the key");
  assert.match(await text(page, "note"), /Change the key › · Cell tower · LTE · MCC 334 · MNC 20 · Cell ID 777001/);
  assert.ok(await page.locator("#loc-open").isHidden(), "no result: nothing to open in Google Maps");
  await page.close();
  // a failure under an old result says the cell too
  core.fix = saved.fix;
  core.history = saved.history;
  core.job = { ...core.job, outcome: "not_found" };
  page = await open();
  await page.getByText(/Location not found · showing the result from/).waitFor();
  assert.match(await text(page, "note"), /Cell tower · LTE · MCC 334 · MNC 20 · Cell ID 777001$/);
  assert.ok(await page.locator("#loc-open").isVisible());
  await page.close();

  // 12. the core reuses a fresh result: "Just located · N s ago", nothing new started
  core.job = { id: 6, source: "web", state: "done", outcome: "ok", elapsed_s: 2, sent: [] };
  core.fix = fix(2, { age_s: 100 });
  core.history = [fix(2), fix(1)];
  core.trigger = { state: "reused", age_s: 20, job: 6 };
  page = await open();
  await page.locator("#loc-addr").getByText("Road 2").waitFor();
  await page.locator("#loc-go").click();
  await page.waitForFunction(() => /^Just located · 20 s ago · /.test(document.getElementById("loc-meta").textContent));
  assert.equal(await text(page, "go"), "Locate again");
  await page.close();

  // 13. a long list: 5 rows, then 20 more at a time up to 50, then the pointer to MCP; a result
  // that lands while an older row is shown lights the dot on "Back to latest" and takes nothing
  core.history = Array.from({ length: 60 }, (_, i) => fix(60 - i, { age_s: 60 + i * 60 }));
  core.fix = core.history[0];
  core.job = { id: 70, source: "mcp", state: "running", outcome: null, elapsed_s: 3, sent: [] };
  page = await open();
  await page.waitForFunction(() => document.querySelectorAll(".loc-row").length === 5);
  for (const rows of [25, 45, 50]) {
    await page.locator("#loc-more").click();
    await page.waitForFunction((n) => document.querySelectorAll(".loc-row").length === n, rows);
  }
  assert.ok(await page.locator("#loc-more").isHidden(), "50 at most");
  assert.ok(await page.locator("#loc-more-note").isVisible(), "older ones: MCP");
  await page.locator(".loc-row").nth(3).click();
  assert.equal(await text(page, "addr"), "Road 57");
  core.job = { ...core.job, state: "done", outcome: "ok", elapsed_s: 9 };
  core.fix = fix(61, { age_s: 0 });
  core.history = [core.fix, ...core.history];
  await page.locator("#loc-latest-dot").waitFor();
  assert.equal(await text(page, "addr"), "Road 57", "the new result does not take the screen");
  await page.locator("#loc-latest").click();
  assert.equal(await text(page, "addr"), "Road 61");
  assert.ok(await page.locator("#loc-latest-dot").isHidden());
  await page.close();

  // 14. a job the core never finishes: after 75 s the page stops following and the button works
  core.history = [fix(2), fix(1)];
  core.fix = fix(2, { age_s: 30 });
  core.job = { id: 71, source: "web", state: "running", outcome: null, elapsed_s: 1, sent: [] };
  page = await open(1280, { clock: true });
  await page.waitForFunction(() => document.getElementById("loc-go").textContent.startsWith("Locating · "));
  await page.clock.fastForward(80_000);
  await page.waitForFunction(() => document.getElementById("loc-go").textContent === "Try again");
  assert.ok(!(await page.locator("#loc-go").isDisabled()));
  assert.match(await text(page, "note"), /Location timed out · showing the result from \d\d:\d\d$/);
  await page.close();
  core.job = null;

  // 9. no key: the conclusion says so; no map, no buttons, no list; the input only at the bottom
  core.key = { saved: false, hint: null, key: null };
  core.posts = 0;
  page = await open();
  await page.getByText("No Google API key is set ·").waitFor();
  for (const id of ["map", "actions", "recent", "details-wrap"]) assert.ok(await page.locator("#loc-" + id).isHidden(), id);
  assert.ok(await page.locator("#loc-key-entry").isVisible());
  assert.equal(core.posts, 0);
  await page.locator("#loc-key").fill(KEY);
  core.trigger = { state: "started", job: 5 };
  await page.locator("#loc-key-save").click();
  await page.locator("#loc-key-saved").waitFor();
  assert.equal(core.posts, 1, "a saved key locates at once");
  await page.close();

  // 10. an older core without device location
  core.oldCore = true;
  page = await open();
  await page.getByText("■ This core is too old for device location").waitFor();
  assert.ok(await page.locator("#loc-actions").isHidden());
  await page.close();

  console.log("Device Location browser flow passed");
} finally {
  await browser.close();
}
