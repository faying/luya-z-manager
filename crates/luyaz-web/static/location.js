// Device Location (lost-found.md §4, Design Review state table). The core locates; this page
// shows the newest result at once, locates again when it is over five minutes old, follows the
// job by polling, and keeps the key at the bottom. Only start, a new address and a failure are
// announced (one role=status).
(() => {
  const root = document.getElementById("device-location");
  if (!root) return;

  const $ = (id) => document.getElementById("loc-" + id);
  const zh = document.documentElement.dataset.lang === "zh";
  const t = (en, cn) => zh ? cn : en;
  const STALE_S = 300;
  const POLL_MS = 2000;
  const POLL_GIVE_UP_MS = 75000;
  const MORE = 20;
  const MAX_ROWS = 50;

  const card = $("card");
  const go = $("go");
  let key = null;          // {saved, hint, key}
  let last = null;         // the core's /api/locate/last
  let lastAt = 0;          // performance.now() when `last` was read
  let items = [];          // history, newest first
  let total = 0;
  let shown = 5;
  let viewing = null;      // a history entry being looked at (null = the latest)
  let pollTimer = null;
  let tick = null;
  let jobStartedAt = 0;
  let jobStartedElapsed = 0;
  let retryAt = 0;         // Date.now() ms when the hourly allowance frees up
  let note = null;         // {text, keyLink} of the last failure
  let reused = null;       // age_s when the core reused a fresh result
  let oldCore = false;

  // ── words ──────────────────────────────────────────────────────────────────
  const REASON = {
    no_key: t("No Google API key is set", "还没设 Google 密钥"),
    no_data: t("No Wi-Fi or serving cell to locate from here", "这里扫不到 Wi-Fi 也没有基站"),
    not_found: t("Location not found", "查不到位置"),
    key_rejected: t("Google rejected the key", "Google 拒绝了密钥"),
    quota: t("Google quota used up", "Google 配额用完"),
    unusable: t("Google did not return a usable location", "Google 没有返回可用的定位结果"),
    no_google: t("Could not reach Google", "连不到 Google"),
    chill_off: t("In the mainland Google is only reachable through CHILL, and CHILL would not start", "在大陆要经 CHILL 才连得到 Google，但 CHILL 开不起来"),
    chill_nodes: t("None of CHILL's nodes answer, so Google is out of reach", "CHILL 的节点都连不上，连不到 Google"),
    clock: t("The device clock is not set yet", "设备时间未校准"),
    timeout: t("Location timed out", "定位超时"),
  };
  const SOURCE = { web: t("Web", "网页"), mcp: "MCP", sms: t("SMS", "短信"), sim_swap: t("SIM change", "换卡"), lost: t("Lost mode", "遗失模式") };
  const method = (m) => m === "wifi" ? "Wi-Fi" : t("Cell tower", "基站");
  const distance = (m) => m >= 1000
    ? t("about ", "约 ") + (m / 1000).toFixed(1) + t(" km", " 公里")
    : t("about ", "约 ") + Math.round(m) + t(" m", " 米");
  const accuracy = (m) => t("accuracy ", "误差") + distance(m);

  function ago(s) {
    if (s == null) return t("time unknown", "时间未知");
    if (s < 60) return t("just now", "刚刚");
    if (s < 3600) return Math.floor(s / 60) + t(" min ago", " 分钟前");
    if (s < 86400) return Math.floor(s / 3600) + t(" h ago", " 小时前");
    return Math.floor(s / 86400) + t(" d ago", " 天前");
  }

  // The device clock is local time labelled UTC: its digits come out with the UTC getters.
  const pad = (n) => String(n).padStart(2, "0");
  function clock(fix, withDate) {
    if (!fix.clock_trusted || !Number.isFinite(fix.t)) return withDate ? "—-— —:—" : "—:—";
    const d = new Date(fix.t * 1000);
    const hm = pad(d.getUTCHours()) + ":" + pad(d.getUTCMinutes());
    return withDate ? pad(d.getUTCMonth() + 1) + "-" + pad(d.getUTCDate()) + " " + hm : hm;
  }
  const hhmm = (ms) => { const d = new Date(ms); return pad(d.getHours()) + ":" + pad(d.getMinutes()); };

  // The age now: the core's age plus the time since it was read.
  function ageNow(fix) {
    if (fix.age_s == null) return null;
    return fix.age_s + Math.floor((performance.now() - lastAt) / 1000);
  }

  function place(fix) {
    if (fix.address) {
      return fix.address_level === "area" ? t("Around ", "") + fix.address + t("", "一带") : fix.address;
    }
    return fix.road_lat.toFixed(6) + ", " + fix.road_lng.toFixed(6);
  }

  function say(text) {
    const status = $("say");
    status.textContent = "";
    // a fresh node text each time so the same words are read again
    requestAnimationFrame(() => { status.textContent = text; });
  }

  function show(id, on) { $(id).hidden = !on; }

  // ── the conclusion ─────────────────────────────────────────────────────────
  const latest = () => last?.fix ?? null;
  const running = () => last?.job?.state === "running";
  const failedLast = () => last?.job?.state === "done" && last.job.outcome !== "ok";

  function render() {
    if (oldCore) {
      $("addr").textContent = "■ " + t("This core is too old for device location", "core 版本太旧，不支持设备端定位");
      for (const id of ["meta", "note", "clock", "map", "map-fail", "actions", "recent", "details-wrap", "settings"]) show(id, false);
      return;
    }
    if (!key?.saved) {
      $("addr").replaceChildren(t("No Google API key is set · ", "还没设 Google 密钥 · "), link(t("Set the key ›", "设置密钥 ›"), openKey));
      for (const id of ["meta", "note", "clock", "map", "map-fail", "actions", "recent", "details-wrap"]) show(id, false);
      card.classList.remove("is-stale");
      return;
    }
    const fix = viewing ?? latest();
    show("actions", true);
    show("clock", last?.clock?.trusted === false);
    if (!fix) {
      $("addr").textContent = running()
        ? t("Locating for the first time…", "正在第一次定位…")
        : (note ? note.text : t("No location yet", "还没有定位结果"));
      show("meta", false);
      // a failure with nothing to show: the way to the key, and the serving cell it saw
      const extra = [];
      if (!running() && note?.keyLink) extra.push(link(t("Change the key ›", "更换密钥 ›"), openKey));
      const cell = !running() && failedLast() ? jobCell() : null;
      if (cell) extra.push(extra.length ? " · " : "", cell);
      $("note").replaceChildren(...extra);
      show("note", extra.length > 0);
      // nowhere to open yet
      show("open", false);
      show("map-fail", false);
      show("details-wrap", false);
      card.classList.remove("is-stale");
      renderButton();
      return;
    }
    $("addr").textContent = place(fix);
    const age = ageNow(fix);
    const parts = [];
    if (viewing) parts.push(t("History · ", "历史 · ") + clock(fix, true));
    else if (reused != null && age != null && age < 60) parts.push(t("Just located · ", "刚定位过 · ") + age + t(" s ago", " 秒前"));
    else parts.push(ago(age));
    parts.push(method(fix.method), accuracy(fix.accuracy_m));
    $("meta").textContent = parts.join(" · ");
    show("meta", true);
    // a failure under the latest result (not while looking at an older one)
    if (!viewing && note && failedLast()) {
      const nodes = [mark("warn", "▲", note.text + t(" · showing the result from ", " · 显示的是 ") + clock(fix, false) + t("", " 的结果"))];
      if (note.keyLink) nodes.push(" · ", link(t("Change the key ›", "更换密钥 ›"), openKey));
      const cell = jobCell();
      if (cell) nodes.push(" · ", cell);
      $("note").replaceChildren(...nodes);
      show("note", true);
    } else {
      show("note", false);
    }
    const stale = !viewing && (age == null || age > STALE_S || failedLast());
    card.classList.toggle("is-stale", stale);
    const href = mapsLink(fix);
    $("open").href = href;
    show("open", true);
    $("map-fail-link").href = href;
    show("latest", !!viewing);
    renderDetails(fix);
    renderButton();
    drawMap(fix);
  }

  function renderButton() {
    if (running()) {
      const s = jobStartedElapsed + Math.floor((performance.now() - jobStartedAt) / 1000);
      go.textContent = t("Locating · ", "定位中 · ") + s + t(" s", " 秒");
      go.disabled = true;
      return;
    }
    if (retryAt > Date.now()) {
      go.textContent = t("Can locate again after ", "") + hhmm(retryAt) + t("", " 后可再定位");
      go.disabled = true;
      return;
    }
    go.disabled = false;
    go.textContent = failedLast() && note ? t("Try again", "再试一次") : t("Locate again", "重新定位");
  }

  function mark(kind, sym, text) {
    const wrap = document.createElement("span");
    wrap.className = "nd-mark nd-mark--" + kind;
    const s = document.createElement("span");
    s.className = "nd-mark__sym";
    s.setAttribute("aria-hidden", "true");
    s.textContent = sym;
    const w = document.createElement("span");
    w.textContent = text;
    wrap.append(s, w);
    return wrap;
  }

  function link(text, onClick) {
    const a = document.createElement("a");
    a.href = "#loc-settings";
    a.textContent = text;
    a.addEventListener("click", (e) => { e.preventDefault(); onClick(); });
    return a;
  }

  function mapsLink(fix) {
    const u = new URL("https://www.google.com/maps/search/");
    u.search = new URLSearchParams({ api: "1", query: fix.road_lat.toFixed(6) + "," + fix.road_lng.toFixed(6) });
    return u.href;
  }

  // ── details ────────────────────────────────────────────────────────────────
  function renderDetails(fix) {
    show("details-wrap", true);
    $("coords").textContent = t("Coordinates: ", "坐标：") + fix.lat.toFixed(6) + ", " + fix.lng.toFixed(6)
      + (fix.gcj ? t(" (GPS, WGS-84)", "（GPS，WGS-84）") : "");
    $("china").textContent = fix.gcj
      ? t("Mainland China map coordinates (GCJ-02): ", "中国大陆地图坐标（GCJ-02）：") + fix.road_lat.toFixed(6) + ", " + fix.road_lng.toFixed(6)
        + t(" · the map and the link use these.", " · 地图和链接已按此校正。")
      : "";
    show("china", !!fix.gcj);
    const lines = [];
    const job = last?.job;
    if (job && job.id === fix.job && Array.isArray(job.sent) && job.sent.length) {
      for (const p of job.sent) {
        if (p.wifiAccessPoints) {
          lines.push(t("Wi-Fi · ", "Wi-Fi · ") + p.wifiAccessPoints.length + t(" hotspots", " 个热点"));
          for (const a of p.wifiAccessPoints) lines.push(a.macAddress + " · " + a.signalStrength + " dBm");
        } else if (p.cellTowers) {
          lines.push(cellLine(p.radioType, p.cellTowers[0]?.mobileCountryCode, p.cellTowers[0]?.mobileNetworkCode,
            p.cellTowers[0]?.cellId ?? p.cellTowers[0]?.newRadioCellId));
        }
      }
    } else {
      const s = fix.sent_summary ?? {};
      if (s.wifi) lines.push(t("Wi-Fi · ", "Wi-Fi · ") + s.wifi + t(" hotspots", " 个热点"));
      if (fix.method === "cell" && s.cell) lines.push(cellLine(s.cell.radio, s.cell.mcc, s.cell.mnc, s.cell.cell));
    }
    lines.push(t("IP-based location: off", "IP 定位兜底：关闭"));
    $("sent").replaceChildren(...lines.map((line) => {
      const li = document.createElement("li");
      li.textContent = line;
      return li;
    }));
  }

  // The serving cell the failed job saw (`job.cell`, Google's shape): the raw data still worth
  // writing down when Google could not place it (lost-found.md: 「查不到位置」+ 基站原始资料).
  function jobCell() {
    const c = last?.job?.cell;
    const tw = c?.cellTowers?.[0];
    if (!tw) return null;
    return cellLine(c.radioType, tw.mobileCountryCode, tw.mobileNetworkCode, tw.cellId ?? tw.newRadioCellId);
  }

  const cellLine = (radio, mcc, mnc, id) => t("Cell tower · ", "基站 · ") + String(radio ?? "").toUpperCase()
    + " · " + t("MCC ", "国家码 ") + mcc + " · " + t("MNC ", "运营商码 ") + mnc + " · " + t("Cell ID ", "小区 ID ") + id;

  // ── recent places ──────────────────────────────────────────────────────────
  function renderList() {
    if (!key?.saved || oldCore || total < 2) {
      show("recent", false);
      return;
    }
    show("recent", true);
    const current = !failedLast() ? latest()?.job : null;
    const rows = items.slice(0, shown).map((fix) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "nd-row loc-row";
      const text = document.createElement("span");
      text.className = "nd-row__text";
      const a = document.createElement("span");
      a.className = "loc-row__addr";
      a.textContent = place(fix);
      if (fix.job === current) {
        const now = document.createElement("span");
        now.className = "loc-row__now";
        now.textContent = t("Current", "当前");
        a.append(now);
      }
      const m = document.createElement("span");
      m.className = "loc-row__meta";
      const src = document.createElement("span");
      src.className = "loc-row__src-inline";
      src.textContent = " · " + (SOURCE[fix.source] ?? fix.source);
      m.append(clock(fix, true) + " · " + method(fix.method) + " · " + distance(fix.accuracy_m), src);
      text.append(a, m);
      const tag = document.createElement("span");
      tag.className = "loc-row__tag";
      tag.textContent = SOURCE[fix.source] ?? fix.source;
      b.append(text, tag);
      const isViewing = viewing ? viewing.job === fix.job : fix.job === latest()?.job;
      if (isViewing) b.setAttribute("aria-current", "true");
      b.addEventListener("click", () => {
        viewing = fix.job === latest()?.job ? null : fix;
        $("latest-dot").hidden = true;
        render();
        renderList();
      });
      return b;
    });
    $("list").replaceChildren(...rows);
    const capped = Math.min(total, MAX_ROWS);
    show("more", shown < capped);
    show("more-note", shown >= MAX_ROWS && total > MAX_ROWS);
  }

  $("more").addEventListener("click", async () => {
    shown = Math.min(shown + MORE, MAX_ROWS);
    await loadHistory();
    renderList();
  });

  $("latest").addEventListener("click", () => {
    viewing = null;
    $("latest-dot").hidden = true;
    render();
    renderList();
    go.focus();
  });

  // ── the map ────────────────────────────────────────────────────────────────
  let mapsLoad = null;
  let map = null;
  let pin = null;
  let circle = null;
  let drawn = null;

  function css(name) {
    return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  }

  // Greys only, built from the page's tokens: land = background, roads = card, lines = hairline,
  // labels = secondary text. Colour stays for state.
  function mapStyle() {
    const bg = css("--nd-bg"), card = css("--nd-card"), hair = css("--nd-hair"), t2 = css("--nd-t2"), t3 = css("--nd-t3"), track = css("--nd-track");
    return [
      { elementType: "geometry", stylers: [{ color: bg }] },
      { elementType: "labels.icon", stylers: [{ visibility: "off" }] },
      { elementType: "labels.text.fill", stylers: [{ color: t3 }] },
      { elementType: "labels.text.stroke", stylers: [{ color: bg }] },
      { featureType: "administrative", elementType: "geometry.stroke", stylers: [{ color: hair }] },
      { featureType: "poi", stylers: [{ visibility: "off" }] },
      { featureType: "poi.park", elementType: "geometry", stylers: [{ visibility: "on" }, { color: track }] },
      { featureType: "road", elementType: "geometry", stylers: [{ color: card }] },
      { featureType: "road", elementType: "geometry.stroke", stylers: [{ color: hair }] },
      { featureType: "road", elementType: "labels.text.fill", stylers: [{ color: t2 }] },
      { featureType: "transit", stylers: [{ visibility: "off" }] },
      { featureType: "water", elementType: "geometry", stylers: [{ color: track }] },
      { featureType: "water", elementType: "labels.text.fill", stylers: [{ color: t3 }] },
    ];
  }

  function loadMaps() {
    if (mapsLoad) return mapsLoad;
    mapsLoad = new Promise((resolve, reject) => {
      window.__luyazMapsReady = () => resolve(window.google.maps);
      window.gm_authFailure = () => mapFailed();
      const script = document.createElement("script");
      const url = new URL("https://maps.googleapis.com/maps/api/js");
      url.search = new URLSearchParams({
        key: key.key, v: "weekly", loading: "async", callback: "__luyazMapsReady", language: zh ? "zh-CN" : "en",
      });
      script.src = url.href;
      script.async = true;
      script.referrerPolicy = "strict-origin-when-cross-origin";
      script.onerror = () => { mapsLoad = null; reject(new Error("maps")); };
      document.head.append(script);
    });
    return mapsLoad;
  }

  function mapFailed() {
    show("map", false);
    show("map-fail", true);
  }

  async function drawMap(fix) {
    if (drawn === fix) return;
    drawn = fix;
    show("map", true);
    show("map-fail", false);
    try {
      await loadMaps();
      const [{ Map, Circle }, { Marker }] = await Promise.all([
        google.maps.importLibrary("maps"), google.maps.importLibrary("marker")]);
      if (drawn !== fix) return;
      const at = { lat: fix.road_lat, lng: fix.road_lng };
      const ink = css("--nd-t1");
      if (!map) {
        map = new Map($("map"), {
          center: at, zoom: 16, styles: mapStyle(), disableDefaultUI: true, zoomControl: true,
          clickableIcons: false, keyboardShortcuts: true, backgroundColor: css("--nd-bg"),
        });
        pin = new Marker({ map, position: at, title: t("Device location", "设备位置"), icon: {
          path: google.maps.SymbolPath.CIRCLE, scale: 6, fillColor: ink, fillOpacity: 1, strokeColor: css("--nd-card"), strokeWeight: 2,
        } });
        circle = new Circle({ map, center: at, radius: fix.accuracy_m, clickable: false,
          strokeColor: ink, strokeOpacity: 0.5, strokeWeight: 1, fillColor: ink, fillOpacity: 0.08 });
      } else {
        pin.setPosition(at);
        circle.setCenter(at);
        circle.setRadius(fix.accuracy_m);
      }
      await drawTrack(fix);
      if (drawn !== fix) return;
      // the whole accuracy circle (and the track) in view, never closer than street level 16
      const bounds = circle.getBounds();
      for (const p of trackPath) bounds.extend(p);
      map.fitBounds(bounds);
      google.maps.event?.addListenerOnce?.(map, "idle", () => { if (map.getZoom() > 16) map.setZoom(16); });
    } catch {
      if (drawn === fix) mapFailed();
    }
  }

  // lost mode (§6): while it runs, a line through this stretch's points, oldest first; otherwise none
  let trackLine = null;
  let trackPath = [];
  async function drawTrack(fix) {
    trackPath = [];
    const seg = last?.lost?.on ? last.lost.segment : null;
    if (seg != null) {
      const r = await getJson("/tools/location/history?seg=" + seg).catch(() => null);
      if (r && r.ok) {
        trackPath = (r.body.items ?? []).filter((e) => e.road_lat != null).map((e) => ({ lat: e.road_lat, lng: e.road_lng }));
      }
    }
    if (drawn !== fix) return;
    if (trackPath.length < 2) {
      trackPath = [];
      if (trackLine) trackLine.setMap(null);
      trackLine = null;
      return;
    }
    const { Polyline } = await google.maps.importLibrary("maps");
    if (!trackLine) {
      trackLine = new Polyline({ map, path: trackPath, clickable: false, strokeColor: css("--nd-t1"), strokeOpacity: 0.7, strokeWeight: 2 });
    } else {
      trackLine.setMap(map);
      trackLine.setPath(trackPath);
    }
  }

  // light/dark: only the style changes, the map stays
  new MutationObserver(() => {
    if (!map) return;
    const ink = css("--nd-t1");
    map.setOptions({ styles: mapStyle(), backgroundColor: css("--nd-bg") });
    pin.setIcon({ ...pin.getIcon(), fillColor: ink, strokeColor: css("--nd-card") });
    circle.setOptions({ strokeColor: ink, fillColor: ink });
    if (trackLine) trackLine.setOptions({ strokeColor: ink });
  }).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });

  // ── the job ────────────────────────────────────────────────────────────────
  async function getJson(path, init) {
    const r = await fetch(path, { cache: "no-store", redirect: "error", ...init });
    const body = await r.json().catch(() => ({}));
    return { ok: r.ok, status: r.status, body };
  }

  async function loadLast() {
    const r = await getJson("/tools/location/last");
    if (r.status === 404 && r.body.code === "old_core") {
      oldCore = true;
      return false;
    }
    if (!r.ok) throw new Error(r.body.error ?? "last");
    last = r.body;
    lastAt = performance.now();
    const left = last.limits?.web;
    retryAt = left && left.left === 0 && left.retry_in_s ? Date.now() + left.retry_in_s * 1000 : 0;
    return true;
  }

  async function loadHistory() {
    const r = await getJson("/tools/location/history?limit=" + shown);
    if (!r.ok) return;
    items = r.body.items ?? [];
    total = r.body.total ?? items.length;
  }

  async function loadKey() {
    const r = await getJson("/tools/location/key");
    if (r.ok) key = r.body;
    renderKey(r.ok);
  }

  function startTicking() {
    clearInterval(tick);
    let n = 0;
    tick = setInterval(() => {
      if (!running() && retryAt && retryAt <= Date.now()) retryAt = 0;
      // the minute counter and the grey move every 30 s; nothing is announced
      if (++n % 30 === 0 && key?.saved && !oldCore) render();
      else renderButton();
    }, 1000);
  }

  async function locate() {
    if (running()) return;
    const r = await getJson("/tools/location/locate", { method: "POST" });
    if (r.status === 404 && r.body.code === "old_core") {
      oldCore = true;
      render();
      return;
    }
    if (!r.ok) {
      note = { text: r.body.error ?? t("Could not reach the device", "连不到设备") };
      say(note.text);
      render();
      return;
    }
    const st = r.body.state;
    reused = null;
    if (st === "started" || st === "joined") {
      note = null;
      last = { ...(last ?? {}), job: { id: r.body.job, state: "running", elapsed_s: 0 } };
      jobStartedAt = performance.now();
      jobStartedElapsed = 0;
      say(t("Locating", "开始定位"));
      render();
      poll(performance.now());
    } else if (st === "reused") {
      reused = r.body.age_s;
      await loadLast();
      render();
    } else if (st === "rate_limited") {
      retryAt = Date.now() + (r.body.retry_in_s ?? 60) * 1000;
      renderButton();
    } else if (st === "no_key") {
      key = { saved: false };
      renderKey(true);
      render();
    }
  }

  function poll(since) {
    clearTimeout(pollTimer);
    pollTimer = setTimeout(async () => {
      try {
        if (!(await loadLast())) { render(); return; }
      } catch {
        if (performance.now() - since < POLL_GIVE_UP_MS) poll(since);
        else gaveUp();
        return;
      }
      const job = last.job;
      if (job?.state === "running") {
        jobStartedAt = performance.now();
        jobStartedElapsed = job.elapsed_s ?? 0;
        renderButton();
        if (performance.now() - since < POLL_GIVE_UP_MS) poll(since);
        else gaveUp();
        return;
      }
      finished(job);
    }, POLL_MS);
  }

  // Past the core's own deadline and still "running" (or unreadable): stop following it so the
  // button works again; pressing it joins the job if the core still has one.
  function gaveUp() {
    clearTimeout(pollTimer);
    if (last?.job) last = { ...last, job: { ...last.job, state: "done", outcome: "timeout" } };
    note = { text: REASON.timeout };
    say(note.text);
    render();
    renderList();
  }

  async function finished(job) {
    if (job?.outcome === "ok") {
      note = null;
      await loadHistory();
      if (viewing) {
        $("latest-dot").hidden = false;   // a new result does not take the screen
      }
      render();
      renderList();
      if (!viewing && latest()) say(t("Located: ", "新位置：") + place(latest()));
    } else if (job) {
      note = { text: REASON[job.outcome] ?? job.error ?? t("Location failed", "定位失败"), keyLink: job.outcome === "key_rejected" };
      if (job.outcome === "no_key") { key = { saved: false }; renderKey(true); }
      render();
      renderList();
      say(note.text);
    }
  }

  go.addEventListener("click", () => {
    viewing = null;
    $("latest-dot").hidden = true;
    locate();
  });

  // ── the key ────────────────────────────────────────────────────────────────
  function renderKey(readable) {
    const saved = !!key?.saved;
    show("key-saved", readable && saved);
    show("key-entry", readable && !saved);
    $("key-hint").textContent = saved ? t("Kept on this device (…", "已保存（…") + key.hint + t(")", "）") : "";
  }

  function openKey() {
    show("key-entry", true);
    $("settings").scrollIntoView({ block: "start" });
    $("key").focus();
  }

  const KEY_ERROR = {
    invalid: t("That does not look like a Google API key.", "这不像 Google API 密钥。"),
    key_rejected: t("Google rejected the key. Check its API restrictions.", "Google 拒绝了密钥。请检查它的 API 限制。"),
    no_google: t("Could not reach Google; the key was not saved.", "连不到 Google，密钥没保存。"),
    clock: t("The device clock is not set yet; the key was not saved.", "设备时间未校准，密钥没保存。"),
  };

  $("key-save").addEventListener("click", async () => {
    const value = $("key").value.trim();
    const button = $("key-save");
    show("key-error", false);
    if (!value) { $("key").focus(); return; }
    button.disabled = true;
    button.textContent = t("Checking with Google…", "正在向 Google 确认…");
    try {
      const r = await getJson("/tools/location/key", {
        method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ key: value }),
      });
      if (!r.ok) {
        $("key-error").textContent = KEY_ERROR[r.body.code] ?? r.body.error ?? t("The key was not saved.", "密钥没保存。");
        show("key-error", true);
        return;
      }
      key = r.body;
      $("key").value = "";
      mapsLoad = null;   // a new key: the map script loads again
      renderKey(true);
      note = null;
      render();
      locate();
    } finally {
      button.disabled = false;
      button.textContent = t("Save", "保存");
    }
  });

  $("key-forget").addEventListener("click", async () => {
    const button = $("key-forget");
    button.disabled = true;
    try {
      const r = await getJson("/tools/location/key", {
        method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ key: "" }),
      });
      if (r.ok) {
        key = r.body;
        renderKey(true);
        render();
        renderList();
      }
    } finally {
      button.disabled = false;
    }
  });

  // ── start ──────────────────────────────────────────────────────────────────
  (async () => {
    try {
      await loadKey();
      if (!(await loadLast())) { render(); return; }
      await loadHistory();
    } catch {
      $("addr").textContent = t("Could not read the device. Check the connection or sign in again.", "无法读取设备。请检查连接或重新登录。");
      return;
    }
    if (last.job?.state === "done" && last.job.outcome !== "ok") {
      note = { text: REASON[last.job.outcome] ?? last.job.error, keyLink: last.job.outcome === "key_rejected" };
    }
    render();
    renderList();
    startTicking();
    if (!key?.saved) return;
    if (running()) {
      // a job from before this visit (another tab, a refresh): follow it
      jobStartedAt = performance.now();
      jobStartedElapsed = last.job.elapsed_s ?? 0;
      renderButton();
      poll(performance.now());
      return;
    }
    const fix = latest();
    const age = fix ? ageNow(fix) : null;
    if (!fix || age == null || age > STALE_S) locate();
  })();

  window.addEventListener("pagehide", () => {
    clearTimeout(pollTimer);
    clearInterval(tick);
    $("key").value = "";
  });
})();
