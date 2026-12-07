const api = globalThis.browser ?? globalThis.chrome;
const t = (key, sub) => api.i18n.getMessage(key, sub) || key;
const $ = (id) => document.getElementById(id);

document.documentElement.dir = t("@@bidi_dir") === "rtl" ? "rtl" : "ltr";
document.documentElement.lang = api.i18n.getUILanguage();
for (const el of document.querySelectorAll("[data-i18n]")) el.textContent = t(el.dataset.i18n);
for (const el of document.querySelectorAll("[data-i18n-title]")) el.title = t(el.dataset.i18nTitle);
for (const el of document.querySelectorAll("[data-i18n-placeholder]")) el.placeholder = t(el.dataset.i18nPlaceholder);

const persian = api.i18n.getUILanguage().startsWith("fa");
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
  const r = (await api.runtime.sendMessage({ type: "status" })) || {};
  el.className = "status " + (r.ok ? "ok" : "bad");
  const key = r.ok ? "connected" : r.missing ? "notInstalled" : r.reason === "protocol" ? "updateRdm" : "notRunning";
  swapText($("status-text"), t(key));
}

// ───── Media on this page ─────

async function media() {
  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  const { media = [] } = (await api.runtime.sendMessage({ type: "media", tabId: tab && tab.id })) || {};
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
      small.textContent = [m.type.replace(/\/$/, ""), size(m.size)].filter(Boolean).join(" · ");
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
        const r = await api.runtime.sendMessage({ type: "offer-media", url: m.url, tabId: tab && tab.id, pageUrl: tab && tab.url });
        const cancelled = r && r.outcome === "declined" && r.reason === "user";
        go.className = r && r.taken ? "sent" : cancelled ? "ghost" : "fail";
        swapText(txt, t(r && r.taken ? "sent" : cancelled ? "cancelled" : r && r.missing ? "notInstalled" : "failed"));
      });
      li.append(name, go);
      return li;
    })
  );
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
      await api.storage.local.set({ [key]: value });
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
  api.storage.local.set({ catchDownloads: box.checked });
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
  api.storage.local.set({ filtersOpen: open });
});
api.storage.local.get({ filtersOpen: false }).then(({ filtersOpen }) => {
  toggle.setAttribute("aria-expanded", String(filtersOpen));
  $("filters-body").classList.toggle("open", filtersOpen);
  $("filters-body").inert = !filtersOpen;
});

$("open").addEventListener("click", async () => {
  await api.runtime.sendMessage({ type: "show" });
  window.close();
});

loadSettings();
status();
media();
