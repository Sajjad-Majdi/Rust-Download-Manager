const t = (key, sub) => chrome.i18n.getMessage(key, sub) || key;
const $ = (id) => document.getElementById(id);
const safeSend = (msg) =>
  chrome.runtime.sendMessage(msg).catch((e) => ({ ok: false, outcome: "failed", reason: "error", error: String((e && e.message) || e) }));

document.documentElement.dir = t("@@bidi_dir") === "rtl" ? "rtl" : "ltr";
document.documentElement.lang = chrome.i18n.getUILanguage();
for (const el of document.querySelectorAll("[data-i18n]")) el.textContent = t(el.dataset.i18n);
for (const el of document.querySelectorAll("[data-i18n-title]")) el.title = t(el.dataset.i18nTitle);
for (const el of document.querySelectorAll("[data-i18n-placeholder]")) el.placeholder = t(el.dataset.i18nPlaceholder);

const persian = chrome.i18n.getUILanguage().startsWith("fa");
const sep = persian ? "، " : " · ";
function size(bytes) {
  if (!bytes) return "";
  const units = persian ? ["بایت", "کیلوبایت", "مگابایت", "گیگابایت"] : ["B", "KB", "MB", "GB"];
  let v = bytes, u = 0;
  while (v >= 1000 && u < 3) { v /= 1024; u++; }
  const n = u ? v.toFixed(v >= 100 ? 0 : 1).replace(/\.0$/, "") : String(Math.round(v));
  return `${persian ? n.replace(/\d/g, (d) => "۰۱۲۳۴۵۶۷۸۹"[d]).replace(".", "٫") : n} ${units[u]}`;
}

function swapText(el, text) {
  if (el.textContent === text) return;
  if (!el.textContent) {
    el.textContent = text;
    return;
  }
  el.classList.add("swap");
  setTimeout(() => {
    el.textContent = text;
    el.classList.remove("swap");
  }, 130);
}

function replyErrText(r) {
  const key = RDMMedia.errorKey ? RDMMedia.errorKey(r) : "failed";
  return t(key);
}

// ───── True connection state with exact reason and way to fix it ─────

let helpReason = "";

async function status() {
  const el = $("status");
  const banner = $("status-banner");
  const fixEl = $("status-fix");
  const helpBtn = $("status-help");
  const r = (await safeSend({ type: "status" })) || {};

  if (r.ok) {
    el.className = "status ok";
    swapText($("status-text"), t("connected"));
    banner.hidden = true;
    helpBtn.hidden = true;
    return;
  }

  el.className = "status bad";
  let statusKey = "notRunning";
  let fixKey = "statusFixNotRunning";
  let showHelp = false;
  helpReason = "";

  if (r.missing || r.reason === "rdm_missing" || r.reason === "missing") {
    statusKey = "notInstalled";
    fixKey = "statusFixMissing";
    showHelp = true;
    helpReason = "missing";
  } else if (r.reason === "protocol" || r.reason === "old_version") {
    statusKey = "updateRdm";
    fixKey = "statusFixUpdate";
    showHelp = true;
    helpReason = "old_version";
  } else if (r.reason === "forbidden") {
    statusKey = "reasonForbidden";
    fixKey = "statusFixForbidden";
    showHelp = true;
    helpReason = "forbidden";
  } else if (r.reason === "starting") {
    statusKey = "reasonStarting";
    fixKey = "reasonStarting";
    setTimeout(status, 1200);
  } else {
    statusKey = RDMMedia.errorKey ? RDMMedia.errorKey(r) : "notRunning";
    fixKey = r.reason === "not_running" || r.reason === "closing" ? "statusFixNotRunning" : "";
  }

  swapText($("status-text"), t(statusKey));
  fixEl.textContent = fixKey ? t(fixKey) : (r.error || t(statusKey));
  helpBtn.hidden = !showHelp;
  banner.hidden = false;
}

$("status-help").addEventListener("click", () => {
  const url = chrome.runtime.getURL("welcome.html" + (helpReason ? `?reason=${encodeURIComponent(helpReason)}` : ""));
  chrome.tabs.create({ url });
});

// ───── Per-tab pause & per-site exclude ─────

let activeTab = null;

async function initTabActions(tab) {
  activeTab = tab;
  const bar = $("tab-actions");
  if (!tab || tab.id == null || !/^https?:/i.test(tab.url || "")) {
    bar.hidden = true;
    return;
  }
  const st = (await safeSend({ type: "tab-state", tabId: tab.id, url: tab.url })) || {};
  if (!st.host) {
    bar.hidden = true;
    return;
  }
  bar.hidden = false;
  const btnBox = $("button-site");
  const bs = (await safeSend({ type: "button-site", host: st.host })) || {};
  btnBox.checked = !bs.off;
  $("button-row").hidden = false;
  btnBox.onchange = () => safeSend({ type: "button-site", host: st.host, off: !btnBox.checked });
  const pauseBtn = $("pause-tab");
  const exBtn = $("exclude-site");
  const renderPause = (paused) => {
    pauseBtn.classList.toggle("active", !!paused);
    swapText(pauseBtn.querySelector(".txt"), t(paused ? "resumeTab" : "pauseTab"));
  };
  const renderEx = (excluded) => {
    exBtn.disabled = !!excluded;
    swapText(exBtn.querySelector(".txt"), t(excluded ? "siteExcluded" : "excludeThisSite"));
  };
  renderPause(st.paused);
  renderEx(st.excluded);

  pauseBtn.onclick = async () => {
    const next = !pauseBtn.classList.contains("active");
    const r = await safeSend({ type: "tab-pause", tabId: tab.id, url: tab.url, paused: next });
    renderPause(r && r.paused);
  };
  exBtn.onclick = async () => {
    const r = await safeSend({ type: "exclude-site", host: st.host });
    if (r && r.ok) {
      renderEx(true);
      await loadSettings();
    }
  };
}

// ───── Media on this page (including YouTube page formats + honest unsupported rows + inline errors) ─────

function setRowError(li, text) {
  let errEl = li.querySelector(".row-err");
  if (!text) {
    if (errEl) errEl.remove();
    return;
  }
  if (!errEl) {
    errEl = document.createElement("small");
    errEl.className = "row-err";
    const nameWrap = li.querySelector(".name");
    if (nameWrap) nameWrap.append(errEl);
  }
  errEl.textContent = text;
}

function selectPopupQualities(qs) {
  // Always keep best Audio alongside top 5 video qualities so Audio is never cut off (F-32).
  const audio = qs.find((q) => q.audioOnly);
  const videos = qs.filter((q) => !q.audioOnly).slice(0, audio ? 5 : 6);
  return audio ? videos.concat([audio]) : videos;
}

async function renderPageFormatsRow(tab, siteRes, list) {
  const li = document.createElement("li");
  const name = document.createElement("span");
  name.className = "name";
  const b = document.createElement("b");
  b.textContent = siteRes.title || RDMMedia.cleanTitle(tab.title || "") || siteRes.pageUrl;
  const small = document.createElement("small");
  small.textContent = t("checkingMore");
  name.append(b, small);
  li.append(name);
  list.append(li);

  const load = async () => {
    const r = await safeSend({ type: "formats", url: siteRes.pageUrl, pageUrl: tab.url, title: siteRes.title, tabId: tab.id, incognito: !!tab.incognito });
    if (r && r.ok && r.data && Array.isArray(r.data.rows) && r.data.rows.length) {
      const cleanT = RDMMedia.cleanTitle(r.data.title || siteRes.title || tab.title || "");
      b.textContent = cleanT || b.textContent;
      small.textContent = t("qualities");
      const rows = r.data.rows.map((row) => ({
        label: row.audio_only ? "" : RDMMedia.qualityName(row.height) || "",
        url: siteRes.pageUrl,
        sourceUrl: siteRes.pageUrl,
        size: row.size || 0,
        approx: !!row.approx,
        format: row.format || (row.audio_only ? "M4A" : "MP4"),
        height: row.height || 0,
        audioOnly: !!row.audio_only,
        media: {
          kind: "page",
          video: row.id || null,
          audio: null,
          audio_only: !!row.audio_only,
          height: row.height || 0,
          format: row.format || (row.audio_only ? "M4A" : "MP4"),
          title: cleanT,
        },
      }));
      const box = buildQualityButtons(selectPopupQualities(rows), tab, li, cleanT);
      li.querySelector(".qs, button")?.remove();
      li.append(box);
      return;
    }
    const pollComponent = (btn, txt) => {
      const tick = async () => {
        if (!li.isConnected) return;
        const st = await safeSend({ type: "component", action: "status" });
        if (!li.isConnected) return;
        const d = st && st.data;
        const isInstalled = !!(st && st.ok && st.reason !== "component_loading" && st.reason !== "needs_component" && (!d || d.installed === true || (d.loading === undefined && d.installed === undefined)));
        const isLoading = !!(st && (st.reason === "component_loading" || (d && d.loading)));
        if (isInstalled) {
          btn?.remove();
          await load();
          return;
        }
        if (isLoading) {
          const pct = d && typeof d.percent === "number" ? ` ${Math.round(d.percent)}%` : "";
          small.textContent = t("reasonComponentLoading") + pct;
          setTimeout(tick, 900);
          return;
        }
        if (btn && txt) {
          btn.className = "fail";
          swapText(txt, t("installComponent"));
        }
        setRowError(li, (d && d.error) || replyErrText(st));
      };
      setTimeout(tick, 900);
    };

    if (r && r.reason === "needs_component") {
      small.textContent = t("needsComponentHint");
      const btn = document.createElement("button");
      btn.type = "button";
      const txt = document.createElement("span");
      txt.className = "txt";
      txt.textContent = t("installComponent");
      btn.append(txt);
      btn.addEventListener("click", async () => {
        if (btn.classList.contains("wait")) return;
        btn.className = "wait";
        swapText(txt, t("installingComponent"));
        const inst = await safeSend({ type: "component", action: "install" });
        const d = inst && inst.data;
        const isInstalled = !!(inst && inst.ok && (!d || d.installed === true || (d.loading === undefined && d.installed === undefined)));
        const isLoading = !!(inst && (inst.reason === "component_loading" || (d && d.loading)));
        if (isInstalled) {
          btn.remove();
          await load();
        } else if (isLoading) {
          const pct = d && typeof d.percent === "number" ? ` ${Math.round(d.percent)}%` : "";
          small.textContent = t("reasonComponentLoading") + pct;
          pollComponent(btn, txt);
        } else {
          btn.className = "fail";
          swapText(txt, t("installComponent"));
          setRowError(li, (d && d.error) || replyErrText(inst));
        }
      });
      li.querySelector("button")?.remove();
      li.append(btn);
      return;
    }
    if (r && r.reason === "component_loading") {
      const pct = r.data && typeof r.data.percent === "number" ? ` ${Math.round(r.data.percent)}%` : "";
      small.textContent = t("reasonComponentLoading") + pct;
      pollComponent(null, null);
      return;
    }
    small.textContent = replyErrText(r);
  };
  await load();
}

function buildQualityButtons(qs, tab, li, baseTitle) {
  const box = document.createElement("span");
  box.className = "qs";
  qs.forEach((q, i) => {
    const b = document.createElement("button");
    b.type = "button";
    b.style.animationDelay = `${i * 30}ms`;
    const txt = document.createElement("span");
    txt.className = "txt";
    txt.textContent = q.audioOnly ? t("audioOnly") : q.label || (q.bitrate ? RDMMedia.bitrate(q.bitrate, persian) : q.format || t("best"));
    b.append(txt);
    const sub = q.size ? (q.approx ? "~" : "") + RDMMedia.size(q.size, persian) : q.bitrate ? RDMMedia.bitrate(q.bitrate, persian) : "";
    if (sub && sub !== txt.textContent) {
      const sm = document.createElement("small");
      sm.textContent = sub;
      b.append(sm);
    }
    b.title = [txt.textContent, q.format, sub].filter(Boolean).join(sep);
    b.addEventListener("click", async () => {
      if (b.classList.contains("wait")) return;
      b.className = "wait";
      setRowError(li, "");
      const name = (baseTitle + (q.label ? " " + q.label : "") + (q.audioOnly ? " audio" : "")).trim();
      const res = await safeSend({
        type: "offer-media",
        url: q.url,
        sourceUrl: q.sourceUrl || q.url,
        masterUrl: q.masterUrl || null,
        tabId: tab && tab.id,
        pageUrl: tab && tab.url,
        incognito: !!(tab && tab.incognito),
        quality: true,
        name,
        size: q.approx ? 0 : q.size || 0,
        approx: !!q.approx,
        media: q.media || null,
      });
      const cancelled = res && res.outcome === "declined" && /^(user|cancelled)$/.test(res.reason);
      b.className = res && res.taken ? "sent" : cancelled ? "ghost" : "fail";
      if (!res || (!res.taken && !cancelled)) {
        const msg = replyErrText(res);
        b.title = (res && res.error) || msg;
        setRowError(li, msg);
      }
    });
    box.append(b);
  });
  return box;
}

async function media() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  initTabActions(tab);
  const list = $("media");
  list.replaceChildren();

  // Check if current page is a site like YouTube handled via engine `formats` (kind:"page").
  const siteRes = tab && tab.url && globalThis.RDMSites ? RDMSites.resolve(null, tab.url, tab.title || "") : null;
  if (siteRes && siteRes.mode === "page_formats") {
    $("media-empty").hidden = true;
    await renderPageFormatsRow(tab, siteRes, list);
    return;
  }

  const { media: rawMedia = [] } = (await safeSend({ type: "media", tabId: tab && tab.id })) || {};
  const playable = rawMedia.filter((m) => !m.unsupported);
  const unsupportedOnly = !playable.length && rawMedia.some((m) => m.unsupported);

  if (unsupportedOnly) {
    $("media-empty").hidden = true;
    const li = document.createElement("li");
    li.className = "info-row";
    const u = rawMedia[0].unsupported;
    li.textContent = u === "telegram_mtproto" ? t("telegramUnsupported") : t("unsupportedStream");
    list.append(li);
    return;
  }

  $("media-empty").hidden = playable.length > 0;
  list.replaceChildren(
    ...playable.map((m, i) => {
      const li = document.createElement("li");
      li.style.animationDelay = `${Math.min(i, 8) * 30}ms`;
      const name = document.createElement("span");
      name.className = "name";
      const b = document.createElement("b");
      const cleanName = RDMMedia.cleanTitle(m.name || "") || m.name || m.url;
      b.textContent = cleanName;
      b.title = m.url;
      const small = document.createElement("small");
      const meta = [
        m.height ? RDMMedia.qualityName(m.height) : m.audioOnly ? t("audioOnly") : "",
        m.format || (m.type || "").replace(/\/$/, ""),
        m.videoOnly ? t("videoOnly") : "",
        size(m.size) || (m.bitrate ? RDMMedia.bitrate(m.bitrate, persian) : ""),
      ].filter(Boolean);
      small.textContent = meta.join(sep);
      name.append(b, small);
      const go = document.createElement("button");
      go.type = "button";
      const txt = document.createElement("span");
      txt.className = "txt";
      txt.textContent = t("download");
      go.append(txt);
      go.addEventListener("click", async () => {
        if (go.classList.contains("wait")) return;
        go.className = "wait";
        setRowError(li, "");
        swapText(txt, t("waiting"));
        const mediaHint =
          m.type === "video/hls" || m.type === "video/dash" || m.manifest
            ? {
                kind: m.type === "video/dash" ? "dash" : m.type === "video/hls" ? "hls" : "direct",
                video: null,
                audio: null,
                audio_only: !!m.audioOnly,
                height: m.height || 0,
                format: m.format || (m.type === "video/dash" ? "DASH" : m.type === "video/hls" ? "HLS" : ""),
                title: cleanName,
                ...(m.manifest ? { manifest: m.manifest } : {}),
              }
            : null;
        const r = await safeSend({
          type: "offer-media",
          url: m.url,
          tabId: tab && tab.id,
          pageUrl: tab && tab.url,
          incognito: !!(tab && tab.incognito),
          quality: true,
          name: cleanName,
          size: m.size || 0,
          media: mediaHint,
        });
        const cancelled = r && r.outcome === "declined" && /^(user|cancelled)$/.test(r.reason);
        go.className = r && r.taken ? "sent" : cancelled ? "ghost" : "fail";
        const msg = r && r.taken ? t("sent") : cancelled ? t("cancelled") : replyErrText(r);
        swapText(txt, r && r.taken ? t("sent") : cancelled ? t("cancelled") : t("failed"));
        if (!r || (!r.taken && !cancelled)) {
          go.title = (r && r.error) || msg;
          setRowError(li, msg);
        }
      });
      li.append(name, go);
      if (m.type === "video/hls" || m.type === "video/dash" || m.manifest) qualityButtons(m, tab, li, go, small, cleanName);
      return li;
    })
  );
}

async function qualityButtons(m, tab, li, single, small, cleanName) {
  const r = await safeSend({ type: "qualities", entry: m, tabId: tab && tab.id });
  if (r && r.drm) {
    small.textContent = t("drmProtected");
    single.disabled = true;
    return;
  }
  if (r && r.live) {
    small.textContent = t("liveNotSupported");
    single.disabled = true;
    return;
  }
  const qs = RDMMedia.dedupeQualities((r && r.qualities) || []);
  if (qs.length < 2) {
    if (r && r.fallback) small.textContent = t("manifestUnreadable");
    return;
  }
  const base = (RDMMedia.cleanTitle((tab && tab.title) || cleanName || "") || cleanName || "").slice(0, 120);
  const box = buildQualityButtons(selectPopupQualities(qs), tab, li, base);
  single.replaceWith(box);
}

// ───── Catch switch and filters ─────

const box = $("catch");
const filters = $("filters");
const minSize = $("min-size");
const fileTypes = $("file-types");
const sites = $("exclude-sites");
const catchIncognito = $("catch-incognito");
const selectionChip = $("selection-chip");
const fields = [minSize, fileTypes, sites];

function localDigits(text) {
  return persian ? String(text).replace(/\d/g, (d) => "۰۱۲۳۴۵۶۷۸۹"[d]).replace(".", "٫") : String(text);
}

function markText(el) {
  el.closest(".box").classList.toggle("has-text", el.value.length > 0);
}

function setEnabled(on) {
  filters.classList.toggle("dim", !on);
  for (const el of fields) el.disabled = !on;
  $("reset-types").disabled = !on;
  catchIncognito.disabled = !on;
}

let savedTimer = 0;
function flashSaved() {
  const s = $("saved");
  s.classList.add("show");
  clearTimeout(savedTimer);
  savedTimer = setTimeout(() => s.classList.remove("show"), 1400);
}

const timers = new Map();
function saveSoon(key, read) {
  clearTimeout(timers.get(key));
  timers.set(
    key,
    setTimeout(async () => {
      const value = read();
      if (value === undefined) return;
      await chrome.storage.local.set({ [key]: value });
      flashSaved();
    }, 350)
  );
}

function readMinSize() {
  const n = RDM.parseSize(minSize.value);
  const field = $("f-min");
  field.classList.remove("invalid");
  if (n === null) {
    void field.offsetWidth;
    field.classList.add("invalid");
    return undefined;
  }
  return n;
}

function replaceText(el, text) {
  el.focus();
  el.select();
  const done = text ? document.execCommand("insertText", false, text) : document.execCommand("delete");
  if (!done) {
    el.value = text;
    el.dispatchEvent(new Event("input", { bubbles: true }));
  }
}

async function loadSettings() {
  const s = await RDM.load();
  box.checked = s.catchDownloads;
  minSize.value = localDigits(s.minSizeMB);
  fileTypes.value = s.fileTypes;
  sites.value = s.excludeSites;
  catchIncognito.checked = !!s.catchIncognito;
  selectionChip.checked = !!s.selectionChip;
  fields.forEach(markText);
  setEnabled(s.catchDownloads);
}

box.addEventListener("change", () => {
  chrome.storage.local.set({ catchDownloads: box.checked });
  setEnabled(box.checked);
});
catchIncognito.addEventListener("change", async () => {
  await chrome.storage.local.set({ catchIncognito: catchIncognito.checked });
  flashSaved();
});
selectionChip.addEventListener("change", async () => {
  await chrome.storage.local.set({ selectionChip: selectionChip.checked });
  flashSaved();
});

minSize.addEventListener("input", () => {
  markText(minSize);
  saveSoon("minSizeMB", readMinSize);
});
minSize.addEventListener("blur", () => {
  const n = RDM.parseSize(minSize.value);
  if (n !== null) minSize.value = localDigits(n);
});
fileTypes.addEventListener("input", () => {
  markText(fileTypes);
  saveSoon("fileTypes", () => fileTypes.value);
});
sites.addEventListener("input", () => {
  markText(sites);
  saveSoon("excludeSites", () => sites.value);
});
for (const btn of document.querySelectorAll(".clear")) {
  btn.addEventListener("mousedown", (e) => e.preventDefault());
  btn.addEventListener("click", () => replaceText($(btn.dataset.for), ""));
}
$("reset-types").addEventListener("click", () => replaceText(fileTypes, RDM.DEFAULTS.fileTypes));

const toggle = $("filters-toggle");
toggle.addEventListener("click", () => {
  const open = toggle.getAttribute("aria-expanded") !== "true";
  toggle.setAttribute("aria-expanded", String(open));
  $("filters-body").classList.toggle("open", open);
  $("filters-body").inert = !open;
  chrome.storage.local.set({ filtersOpen: open });
});
chrome.storage.local.get({ filtersOpen: false }).then(({ filtersOpen }) => {
  toggle.setAttribute("aria-expanded", String(filtersOpen));
  $("filters-body").classList.toggle("open", filtersOpen);
  $("filters-body").inert = !filtersOpen;
});

$("all-links").addEventListener("click", async () => {
  const b = $("all-links");
  if (b.classList.contains("wait")) return;
  b.className = "ghost wait";
  const r = await safeSend({ type: "download-all" });
  const txt = b.querySelector(".txt");
  if (r && r.ok) {
    b.className = "sent";
    swapText(txt, t("sent"));
    setTimeout(() => window.close(), 600);
  } else {
    const cancelled = r && r.outcome === "declined" && /^(user|cancelled)$/.test(r.reason);
    b.className = cancelled ? "ghost" : "fail";
    swapText(txt, cancelled ? t("cancelled") : replyErrText(r));
  }
});

$("open").addEventListener("click", async () => {
  const r = await safeSend({ type: "show" });
  if (r && r.ok) window.close();
  else status();
});

loadSettings();
status();
media();
