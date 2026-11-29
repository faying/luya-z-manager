// /router/device, the charge state: the status block and the 停止充电 row say the core's reason
// (limit, heat, manual, ③ with and without a heat pause, unplugged, unknown) in both languages, and a refused
// stop shows the core's words (409 not plugged in, 500 could not save). The states are laid over the
// typed mock by the fake agent (POST /__lw/charge?state=…). From source/manager:
//   WEB=http://127.0.0.1:18610 AGENT=http://127.0.0.1:19710 OUT=/tmp/lw-dev \
//     crates/luyaz-web/e2e/run.sh device-charge
import { chromium } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";

const WEB = process.env.WEB ?? "http://127.0.0.1:18610";
const AGENT = process.env.AGENT ?? "http://127.0.0.1:19710";
const OUT = process.env.OUT ?? "/tmp/lw-dev";
let failed = 0;
const ok = (c, m) => { console.log(`${c ? "ok  " : "FAIL"} ${m}`); if (!c) failed++; };
const CJK = /[　-〿一-鿿＀-￯]/g;
const state = async (s) => {
  const r = await fetch(`${AGENT}/__lw/charge${s ? `?state=${s}` : ""}`, { method: "POST" });
  if (r.status !== 204) throw new Error(`state ${s}: ${r.status}`);
};

const r = await fetch(`${WEB}/login`, { method: "POST", redirect: "manual", headers: { origin: new URL(WEB).origin, "content-type": "application/x-www-form-urlencoded" }, body: "password=x&next=/" });
const sid = /lw_sid=([0-9a-f]+)/.exec(r.headers.get("set-cookie") ?? "")?.[1];
if (!sid) throw new Error(`login failed: ${r.status}`);
const txt = async (p, sel) => ((await p.textContent(sel).catch(() => "")) ?? "").replace(/\s+/g, " ").trim();

// [state, headline zh, en, detail zh, en, the switch on (null: can't say, disabled)]
const STATES = [
  ["limit", "保持在 80%", "Held at 80%", /到上限后停充，降到 75% 再充/, /Stops at the limit, resumes at 75%/, true],
  ["manual", "暂停到拔电", "Off until unplugged", /拔电后自动失效/, /Ends when unplugged/, true],
  ["heat", "因为热暂停", "Paused: too hot", /状态：未充电，充电上限 80%/, /Status: Not charging, Charge limit 80%/, true],
  ["fullonce", "这次充到 100%", "To 100% this time", /「这次充到 100%」生效中：拔电后自动失效，回到上限 80%/, /“To 100% this time” is on: ends when unplugged, then back to the 80% limit/, false],
  ["heatfullonce", "因为热暂停", "Paused: too hot", /「这次充到 100%」生效中：热保护暂停中，降温后开始充/, /“To 100% this time” is on: paused while hot/, true],
  ["unplugged", "未接电源", "Not plugged in", /状态：放电中/, /Status: Discharging/, false],
  ["unknown", "读不到充电状态", "Charge state unread", /状态：充电中，充电上限 80%/, /Status: Charging, Charge limit 80%/, null],
];
// [state, shot name, the result zh, en]
const REFUSALS = [
  ["unplugged", "409-unplugged", "没有生效：没插电，不用停充", "Not applied: not plugged in"],
  ["savefail", "500-savefail", "没有生效：没存上", "Not applied: could not save: charge override: No space left on device"],
];

const browser = await chromium.launch({ channel: "chrome" });
async function open(lang, w, h, theme) {
  const ctx = await browser.newContext({ viewport: { width: w, height: h } });
  await ctx.addCookies([{ name: "lw_sid", value: sid, url: WEB }, { name: "u60_lang", value: lang, url: WEB }]);
  await ctx.addInitScript((t) => localStorage.setItem("u60.theme", t), theme);
  const p = await ctx.newPage();
  const errs = [];
  p.on("pageerror", (e) => errs.push(e.message));
  p.on("console", (m) => { if (m.type() === "error" && !/Failed to load resource/.test(m.text())) errs.push(m.text()); });
  return { ctx, p, errs };
}
async function load(p, head) {
  await p.goto(WEB + "/router/device", { waitUntil: "load" });
  await p.waitForFunction((h) => document.querySelector("#dc-status .nd-status__state")?.textContent.toLowerCase().includes(h.toLowerCase()), head, { timeout: 20000 }).catch(() => {});
  await p.waitForSelector("#dc-form [role=switch]", { timeout: 20000 });
  await p.waitForSelector("#dc-modes .nd-row .nd-switch:not([disabled])", { timeout: 20000 });
  await p.waitForSelector("#dc-battery .nd-row", { timeout: 20000 });
}
async function checks(p, tag, lang) {
  const axe = await new AxeBuilder({ page: p }).analyze();
  ok(axe.violations.length === 0, `${tag}: axe ${axe.violations.map((v) => v.id + "×" + v.nodes.length).join(", ") || "0"}`);
  const sw = await p.evaluate(() => [document.documentElement.scrollWidth, innerWidth]);
  ok(sw[0] <= sw[1], `${tag}: no sideways scroll (${sw[0]}/${sw[1]})`);
  if (lang === "en") {
    const left = (await txt(p, "main")).match(CJK) ?? [];
    ok(left.length === 0, `${tag}: no Chinese (${[...new Set(left)].join("") || "none"})`);
  }
}

for (const [w, h, size] of [[1280, 900, "desk"], [390, 844, "phone"]]) {
  for (const lang of ["zh", "en"]) {
    const { ctx, p, errs } = await open(lang, w, h, size === "desk" ? "light" : "dark");
    const zh = lang === "zh";
    for (const [s, hz, he, dz, de, on] of STATES) {
      const tag = `${s} ${size} ${lang}`;
      const head = zh ? hz : he;
      await state(s);
      await load(p, head);
      const line = await txt(p, "#dc-status .nd-status__state");
      // English: the state word is lower case inside the sentence
      ok(line.toLowerCase().includes(head.toLowerCase()), `${tag}: ${line}`);
      const detail = await txt(p, "#dc-status .nd-status__reason");
      ok((zh ? dz : de).test(detail), `${tag}: ${detail}`);
      const row = await txt(p, "#dc-modes .nd-row >> nth=0");
      ok(row.includes(zh ? `当前 · ${head}` : `Now · ${head}`), `${tag}: row: ${row}`);
      const dps = p.locator('#dc-modes button[aria-labelledby="dc-m-dps"]');
      ok(await dps.getAttribute("aria-checked") === String(on === true), `${tag}: switch ${on}`);
      ok(await dps.isDisabled() === (on === null), `${tag}: switch ${on === null ? "disabled" : "enabled"}`);
      await checks(p, tag, lang);
      await p.screenshot({ path: `${OUT}/charge-${s}-${size}-${lang}.png`, fullPage: true });
    }
    for (const [s, name, rz, re] of REFUSALS) {
      const tag = `${name} ${size} ${lang}`;
      const said = zh ? rz : re;
      await state(s);
      await load(p, zh ? (s === "unplugged" ? "未接电源" : "充电中") : (s === "unplugged" ? "Not plugged in" : "Charging"));
      const sw = p.locator('#dc-modes button[aria-labelledby="dc-m-dps"]');
      await sw.click();
      await p.waitForSelector("#dc-mode-op .nd-confirm", { timeout: 8000 });
      await p.click("#dc-mode-op .nd-btn--confirm");
      await p.waitForFunction((t) => document.querySelector("#dc-mode-op")?.textContent.includes(t), said, { timeout: 20000 }).catch(() => {});
      const got = await txt(p, "#dc-mode-op");
      ok(got.includes(said), `${tag}: ${got}`);
      ok(await sw.getAttribute("aria-checked") === "false", `${tag}: the switch stays off`);
      await checks(p, tag, lang);
      await p.locator("#dc-power-t").scrollIntoViewIfNeeded();
      await p.screenshot({ path: `${OUT}/charge-${name}-${size}-${lang}.png` });
    }
    ok(errs.length === 0, `${size} ${lang}: no page errors ${errs.join("; ")}`);
    await ctx.close();
  }
}
await state();
await browser.close();
console.log(failed ? `${failed} FAILED` : "all ok");
process.exit(failed ? 1 : 0);
