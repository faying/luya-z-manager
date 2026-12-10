// /passport (护照, playability E-T4, design review DR1-2 / DR2-2): the nine states against the
// mock core (`POST $MOCK/mock/passport?state=`), the expandable country rows, one column at most
// 720 wide, axe (colour contrast included) in light and dark, and the landing card's
// 「第一次来日本 · 护照 ›」 link. Needs the mock u60d (MOCK) behind luyaz-web. From source/manager:
// (needs a freshly started serve: the "can't read" state only shows before a first good read)
//   WEB=http://127.0.0.1:18081 MOCK=http://127.0.0.1:19461 OUT=/tmp/lw-passport crates/luyaz-web/e2e/run.sh passport
import { chromium } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { mkdirSync } from "node:fs";

const WEB = process.env.WEB ?? "http://127.0.0.1:18081";
const MOCK = process.env.MOCK ?? "http://127.0.0.1:19461";
const OUT = process.env.OUT ?? "/tmp/lw-passport";
mkdirSync(OUT, { recursive: true });
let failed = 0;
const ok = (c, m) => { console.log(`${c ? "ok  " : "FAIL"} ${m}`); if (!c) failed++; };

const r = await fetch(`${WEB}/login`, { method: "POST", redirect: "manual", headers: { origin: new URL(WEB).origin, "content-type": "application/x-www-form-urlencoded" }, body: "password=x&next=/" });
const sid = /lw_sid=([0-9a-f]+)/.exec(r.headers.get("set-cookie") ?? "")?.[1];
if (!sid) throw new Error(`login failed: ${r.status}`);
const state = (s) => fetch(`${MOCK}/mock/passport?state=${s}`, { method: "POST" });

const browser = await chromium.launch(process.env.PW_EXE ? { executablePath: process.env.PW_EXE } : { channel: "chrome" });
const mk = async (width, lang = "zh", scheme = "light") => {
  const ctx = await browser.newContext({ viewport: { width, height: 900 }, colorScheme: scheme });
  await ctx.addCookies([{ name: "lw_sid", value: sid, url: WEB }, { name: "u60_lang", value: lang, url: WEB }]);
  const p = await ctx.newPage();
  p.errors = [];
  p.on("pageerror", (e) => p.errors.push(String(e)));
  return p;
};
const open = async (p, s) => {
  await state(s);
  await p.goto(`${WEB}/passport`, { waitUntil: "load" });
  await p.locator("#pp-body:not([aria-busy])").waitFor({ timeout: 15000 });
};
const text = async (p) => (await p.locator("main").innerText()).replace(/\s+/g, " ");
const axe = async (p, label) => {
  const a = await new AxeBuilder({ page: p }).include("main").analyze();
  ok(a.violations.length === 0, `axe 0 ${label} (${a.violations.map((v) => v.id).join(",")})`);
};

const p = await mk(390);

// 0. can't read: only before any good read (after one, the old record stays: see "stale")
await open(p, "fail");
let t0 = await text(p);
ok(t0.includes("读不到护照：存储读取失败") && (await p.getByRole("button", { name: "重试" }).count()) === 1, `can't read + retry: ${t0.slice(0, 100)}`);
await axe(p, "fail");
// retry after the core is back
await state("");
await p.getByRole("button", { name: "重试" }).click();
await p.locator(".pp-c").first().waitFor({ timeout: 10000 });
ok((await p.locator(".pp-c").count()) === 3, "retry reads it");
// 1. reading: the skeleton shows while the core is slow
await state("slow");
await p.goto(`${WEB}/passport`, { waitUntil: "load" });
ok((await p.locator("#pp-body[aria-busy] .nd-skel").count()) > 0, "reading: skeleton first");
await p.locator("#pp-body:not([aria-busy])").waitFor({ timeout: 15000 });

// 2. the full passport: status block, countries newest first, flag hidden from AT
await open(p, "");
let t = await text(p);
ok(/3 个国家 · 6 家运营商/.test(t), `status: ${t.slice(0, 120)}`);
ok(/最近一枚：日本 · \d\d-\d\d/.test(t) && /记录自 \d{4}-\d\d-\d\d 起/.test(t), "latest stamp and since");
ok(t.includes("国家") && t.includes("时长与掉线自记录起累计"), "list title and footer");
const names = await p.locator(".pp-c__row .nd-row__label [data-data]").allInnerTexts();
ok(names.join(",") === "中国,日本,美国", `newest first: ${names}`);
ok(t.includes("首次日期不详 · 最后 今天"), "date unknown cell");
ok((await p.locator(".pp-flag[aria-hidden=true]").count()) === 3, "flags aria-hidden");
ok(!t.includes("本国"), "no home country");

// 3. expand: one row at a time, button semantics, >= 44 px
const jp = p.locator('button[aria-controls="pp-ops-JP"]');
ok((await jp.getAttribute("aria-expanded")) === "false" && !(await p.locator("#pp-ops-JP").isVisible()), "collapsed first");
ok((await jp.boundingBox()).height >= 44, "row >= 44 px");
await jp.click();
await p.locator("#pp-ops-JP").waitFor({ state: "visible" });
ok((await jp.getAttribute("aria-expanded")) === "true", "aria-expanded true");
const ops = (await p.locator("#pp-ops-JP").innerText()).replace(/\s+/g, " ");
ok(ops.includes("docomo") && ops.includes("B1 B3 n78") && ops.includes("41h · 掉 2") && ops.includes("SoftBank") && ops.includes("3h · 掉 0"), `operators: ${ops}`);
await p.locator('button[aria-controls="pp-ops-US"]').click();
await p.locator("#pp-ops-US").waitFor({ state: "visible" });
ok(!(await p.locator("#pp-ops-JP").isVisible()), "opening another closes the first");
await p.locator('button[aria-controls="pp-ops-CN"]').click();
await p.locator("#pp-ops-CN").waitFor({ state: "visible" });
ok((await p.locator("#pp-ops-CN").innerText()).includes("460-00"), "unnamed network shows its key");
await jp.focus();
await p.keyboard.press("Enter");
await p.locator("#pp-ops-JP").waitFor({ state: "visible" });
ok(true, "keyboard opens a row");
ok(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "390 px: no sideways scroll");
await axe(p, "390 light expanded");
await p.screenshot({ path: `${OUT}/full-390.png`, fullPage: true });

// 4. the other states
await open(p, "empty");
t = await text(p);
ok(t.includes("还没有记录") && t.includes("连上蜂窝网络后会自动记下国家、运营商和频段") && (await p.locator(".pp-list").count()) === 0, "empty: no list");
await axe(p, "empty");
await open(p, "unknown");
t = await text(p);
ok(t.includes("首次日期不详") && !t.includes("最近一枚"), "unknown dates, no stamp line");
const plain = [await p.locator(".pp-c__row").count(), await p.locator("button.pp-c__row, .pp-c .pp-chev, .pp-c [aria-expanded]").count()];
ok(plain[0] === 1 && plain[1] === 0, `no operators: a plain row, nothing to open (${plain})`);
await open(p, "rebuilt");
ok((await text(p)).includes("记录曾损坏，已从历史重建，首次日期可能不详"), "rebuilt line");
await open(p, "full");
ok((await text(p)).includes("已达上限，新的运营商不再记录"), "full line");
await axe(p, "full");
await open(p, "one");
ok((await p.locator(".pp-c").count()) === 1 && (await text(p)).includes("1 个国家 · 2 家运营商"), "only one country");
await open(p, "old");
ok((await text(p)).includes("core 版本太旧，不支持护照"), "core too old");
// stale: a good read, then the core fails: the old record stays, grey, with its age
await open(p, "");
await state("fail");
await p.goto(`${WEB}/passport`, { waitUntil: "load" });
await p.locator("#pp-body:not([aria-busy])").waitFor({ timeout: 15000 });
t = await text(p);
ok(/现在读不到，显示的是 .*前|刚刚/.test(t) && t.includes("3 个国家"), `stale keeps the record: ${t.slice(0, 160)}`);
ok((await p.locator(".nd-status--stale.nd-stale").count()) === 1, "stale block is .nd-stale");
await axe(p, "stale");
await p.screenshot({ path: `${OUT}/stale-390.png`, fullPage: true });

// 5. widths: one column, 720 at most; dark; English
await state("");
for (const w of [768, 1280]) {
  const q = await mk(w);
  await open(q, "");
  const box = await q.locator("#pp-body").boundingBox();
  ok(box.width <= 720.5, `${w} px: one column <= 720 (${Math.round(box.width)})`);
  await q.locator('button[aria-controls="pp-ops-JP"]').click();
  await q.locator("#pp-ops-JP").waitFor({ state: "visible" });
  await axe(q, `${w} light`);
  await q.screenshot({ path: `${OUT}/full-${w}.png`, fullPage: true });
  await q.context().close();
}
const d = await mk(390, "zh", "dark");
await open(d, "");
await d.locator('button[aria-controls="pp-ops-JP"]').click();
await d.locator("#pp-ops-JP").waitFor({ state: "visible" });
await axe(d, "390 dark");
await d.context().close();
const en = await mk(390, "en");
await open(en, "");
t = await text(en);
ok(t.includes("3 countries · 6 networks") && t.includes("Latest stamp: Japan") , `en: ${t.slice(0, 100)}`);
ok(t.includes("Time and drops are totals since the record began"), "en footer");
await en.context().close();

// 6. navigation and ⌘K alias
await open(p, "");
ok((await p.locator('a[href="/passport"]').count()) > 0, "in the navigation");

// 7. the landing card links here
await p.goto(`${WEB}/`, { waitUntil: "load" });
const link = p.locator('#hm-land a[href="/passport"]');
await link.waitFor({ timeout: 15000 }).catch(() => {});
ok((await link.count()) === 1 && (await link.innerText()).includes("第一次来日本 · 护照 ›"), "landing card: 第一次来日本 · 护照 ›");
await link.click();
await p.waitForURL("**/passport");
ok(true, "the link opens /passport");

ok(p.errors.length === 0, `no page errors (${p.errors.join(" | ")})`);
await browser.close();
console.log(failed ? `${failed} failed` : "all ok");
process.exit(failed ? 1 : 0);
