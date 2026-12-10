// The AI gate's manual allow on the home CHILL card (home/chill.rs, core chill_jobs.rs
// `ai_gate_allow`): offered only while AI is blocked going straight out of the cellular link; an
// inline confirm first; the line then says it was allowed by hand, with the way back. The mock
// core's gate is set with POST /mock/ai-gate?state=. Same setup as home.mjs. From source/manager:
//   WEB=… MOCK=… AGENT=… crates/luyaz-web/e2e/run.sh ai-allow
import { chromium } from "@playwright/test";

const WEB = process.env.WEB ?? "http://127.0.0.1:18081";
const MOCK = process.env.MOCK ?? "http://127.0.0.1:19461";
let failed = 0;
const ok = (c, m) => { console.log(`${c ? "ok  " : "FAIL"} ${m}`); if (!c) failed++; };
const gate = (state) => fetch(`${MOCK}/mock/ai-gate?state=${state}`, { method: "POST" });
const txt = async (p, sel) => ((await p.textContent(sel).catch(() => "")) ?? "").replace(/\s+/g, " ").trim();
const until = (p, sel, re, ms = 20000) => p.waitForFunction(([s, src]) => new RegExp(src).test(document.querySelector(s)?.textContent ?? ""), [sel, re.source], { timeout: ms }).catch(() => {});

const r = await fetch(`${WEB}/login`, { method: "POST", redirect: "manual", headers: { origin: new URL(WEB).origin, "content-type": "application/x-www-form-urlencoded" }, body: "password=x&next=/" });
const sid = /lw_sid=([0-9a-f]+)/.exec(r.headers.get("set-cookie") ?? "")?.[1];
if (!sid) throw new Error(`login failed: ${r.status}`);

const browser = await chromium.launch(process.env.PW_EXE ? { executablePath: process.env.PW_EXE } : { channel: "chrome" });
try {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  await ctx.addCookies([{ name: "lw_sid", value: sid, url: WEB }, { name: "u60_lang", value: "en", url: WEB }]);
  const errors = [];
  const p = await ctx.newPage();
  p.on("pageerror", (e) => errors.push(String(e)));

  // gate off: no line, no button
  await gate("");
  await p.goto(WEB + "/", { waitUntil: "load" });
  await until(p, "#hm-chill-t", /CHILL/);
  await p.waitForTimeout(1500);
  ok((await p.getByRole("button", { name: "Allow AI on this connection" }).count()) === 0, "gate off: no button");

  // blocked: the line and the button; the button asks first
  await gate("blocked");
  await until(p, "#hm-chill-body", /AI paused: exit not in Taiwan/, 30000);
  const allow = p.getByRole("button", { name: "Allow AI on this connection" });
  await allow.waitFor({ timeout: 15000 }).catch(() => {});
  ok(await allow.isVisible(), "blocked: 「Allow AI on this connection」 offered");
  await allow.click();
  await until(p, "#hm-chill-op", /unchecked, until a redial/);
  ok(/12 hours/.test(await txt(p, "#hm-chill-op")), `confirm says what it costs: ${await txt(p, "#hm-chill-op")}`);
  // cancel: nothing sent
  await p.locator("#hm-chill-op").getByRole("button", { name: "Cancel" }).click();
  await p.waitForTimeout(800);
  ok(!/unchecked/.test(await txt(p, "#hm-chill-op")), "cancel closes the confirm");
  ok(/AI paused/.test(await txt(p, "#hm-chill-body")), "cancel: still blocked");

  // confirm: allowed, read back, the line says so and offers the way back
  await allow.click();
  await p.locator("#hm-chill-op").getByRole("button", { name: "Confirm: allow" }).click();
  await until(p, "#hm-chill-op", /AI allowed on this connection/);
  ok(/AI allowed on this connection/.test(await txt(p, "#hm-chill-op")), `allowed: ${await txt(p, "#hm-chill-op")}`);
  await until(p, "#hm-chill-body", /allowed by hand/, 30000);
  ok(/AI on: allowed by hand for this connection \(12 h left\)/.test(await txt(p, "#hm-chill-body")), `line: ${await txt(p, "#hm-chill-body")}`);
  ok(!/exit checked/.test(await txt(p, "#hm-chill-body")), "not called checked");
  const stop = p.getByRole("button", { name: "Stop allowing" });
  ok(await stop.isVisible(), "「Stop allowing」 offered");

  // stop: straight away (no confirm), back to blocked
  await stop.click();
  await until(p, "#hm-chill-op", /Allow stopped/);
  ok(/Allow stopped: the gate checks the exit again/.test(await txt(p, "#hm-chill-op")), `stopped: ${await txt(p, "#hm-chill-op")}`);
  await until(p, "#hm-chill-body", /AI paused/, 30000);
  ok(/AI paused/.test(await txt(p, "#hm-chill-body")), "back to blocked");

  // a stale confirm after the gate opened by itself: refused, said
  await allow.click();
  await until(p, "#hm-chill-op", /unchecked/);
  await gate("manual");
  await p.locator("#hm-chill-op").getByRole("button", { name: "Confirm: allow" }).click();
  await until(p, "#hm-chill-op", /not blocked|409|refused|Not/i);
  ok(!/AI allowed on this connection/.test(await txt(p, "#hm-chill-op")), `stale confirm refused: ${await txt(p, "#hm-chill-op")}`);

  ok(errors.length === 0, `no page errors ${errors.join(" | ")}`);
  await gate("");
} finally {
  await browser.close();
}
console.log(failed ? `${failed} failed` : "all ok");
process.exit(failed ? 1 : 0);
