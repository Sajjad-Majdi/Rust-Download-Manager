const t = (key, sub) => chrome.i18n.getMessage(key, sub) || key;
const $ = (id) => document.getElementById(id);
const safeSend = (msg) => chrome.runtime.sendMessage(msg).catch((e) => ({ ok: false, outcome: "failed", reason: "error", error: String((e && e.message) || e) }));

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

// Fades a text out, swaps it, fades it back in.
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

async function status() {
  const el = $("status");
  const r = (await safeSend({ type: "status" })) || {};
  el.className = "status " + (r.ok ? "ok" : "bad");
  const key = r.ok ? "connected" : r.missing ? "notInstalled" : r.reason === "protocol" ? "updateRdm" : "notRunning";
  swapText($("status-text"), t(key));
}

// ───── Media on this page ─────

async function media() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const { media: rawMedia = [] } = (await safeSend({ type: "media", tabId: tab && tab.id })) || {};
  const media = rawMedia.filter((m) => !m.unsupported);
  const list = $("media");
  $("media-empty").hidden = media.length > 0;
  list.replaceChildren(
    ...media.map((m, i) => {
      const li = document.createElement("li");
      li.style.animationDelay = `${Math.min(i, 8) * 30}ms`;
      const name = document.createElement("span");
      name.className = "name";
      const b = document.createElement("b");
      b.textContent = m.name;
      b.title = m.url;
      const small = document.createElement("small");
      const meta = [
        m.height ? RDMMedia.qualityName(m.height) : m.audioOnly ? t("audioOnly") : "",
        m.format || m.type.replace(/\/$/, ""),
        m.videoOnly ? t("videoOnly") : "",
        size(m.size) || (m.bitrate ? RDMMedia.bitrate(m.bitrate, persian) : ""),
      ].filter(Boolean);
      small.textContent = meta.join(sep);
      name.append(b, small);
      const go = document.createElement("button");
      const txt = document.createElement("span");
      txt.className = "txt";
      txt.textContent = t("download");
      go.append(txt);
      go.addEventListener("click", async () => {
        if (go.classList.contains("wait")) return;
        go.className = "wait";
        swapText(txt, t("waiting"));
        const r = await safeSend({
          type: "offer-media",
          url: m.url,
          tabId: tab && tab.id,
          pageUrl: tab && tab.url,
          quality: true,
          name: m.name,
          size: m.size || 0,
        });
        const cancelled = r && r.outcome === "declined" && r.reason === "user";
        go.className = r && r.taken ? "sent" : cancelled ? "ghost" : "fail";
        const key = r && r.taken ? "sent" : cancelled ? "cancelled" : r && r.missing ? "notInstalled" : r && r.reason === "not_running" ? "notRunning" : "failed";
        swapText(txt, t(key));
        if (!r || !r.taken) go.title = (r && r.error) || t(key);
      });
      li.append(name, go);
      if (m.type === "video/hls" || m.type === "video/dash") qualityButtons(m, tab, go, small);
      return li;
    })
  );
}

async function qualityButtons(m, tab, single, small) {
  const r = await safeSend({ type: "qualities", entry: m });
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
  if (qs.length < 2) return;
  const box = document.createElement("span");
  box.className = "qs";
  qs.slice(0, 6).forEach((q, i) => {
    const b = document.createElement("button");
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
      const base = ((tab && tab.title) || m.name || "").trim().slice(0, 120);
      const name = (base + (q.label ? " " + q.label : "") + (q.audioOnly ? " audio" : "")).trim();
      const res = await safeSend({
        type: "offer-media",
        url: q.url,
        sourceUrl: q.sourceUrl || m.url,
        tabId: tab && tab.id,
        pageUrl: tab && tab.url,
        quality: true,
        name,
        size: q.approx ? 0 : q.size || 0,
        approx: !!q.approx,
      });
      const cancelled = res && res.outcome === "declined" && res.reason === "user";
      b.className = res && res.taken ? "sent" : cancelled ? "ghost" : "fail";
      const key = res && res.taken ? "sent" : cancelled ? "cancelled" : res && res.missing ? "notInstalled" : "failed";
      b.title = (res && res.error) || t(key);
    });
    box.append(b);
  });
  single.replaceWith(box);
}

// ───── Catch switch and filters ─────

const box = $("catch");
const filters = $("filters");
const minSize = $("min-size");
const fileTypes = $("file-types");
const sites = $("exclude-sites");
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
  // Restart the shake when it was already invalid.
  field.classList.remove("invalid");
  if (n === null) {
    void field.offsetWidth;
    field.classList.add("invalid");
    return undefined;
  }
  return n;
}

// Replaces a field's text the way typing would, so Ctrl+Z can undo it.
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
  fields.forEach(markText);
  setEnabled(s.catchDownloads);
}

box.addEventListener("change", () => {
  chrome.storage.local.set({ catchDownloads: box.checked });
  setEnabled(box.checked);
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
  btn.addEventListener("mousedown", (e) => e.preventDefault()); // keep the caret in the field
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
    b.className = r && r.outcome === "declined" ? "ghost" : "fail";
    swapText(txt, t(r && r.reason === "no_links" ? "noLinks" : r && r.outcome === "declined" ? "cancelled" : r && r.missing ? "notInstalled" : "failed"));
  }
});

$("open").addEventListener("click", async () => {
  await safeSend({ type: "show" });
  window.close();
});

loadSettings();
status();
media();
