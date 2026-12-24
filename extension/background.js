// RDM extension: hands browser downloads and page media to the RDM app.
// Chrome and Edge MV3 service worker.
//
// Hand-over is two steps. The browser's download is paused and offered to
// RDM. Only the answer "taken" cancels it; "declined", "failed", a timeout or
// a missing RDM resume it, so the file is never lost. POST downloads are not
// offered at all.

if (typeof importScripts === "function" && !globalThis.RDM) importScripts("settings.js", "media.js", "tint.js");

const HOST = "org.rdm.host";
const PROTOCOL = 1;
// Long enough for the user to answer RDM's Add window.
const OFFER_WAIT = 120000;
// The host may have to start RDM first (up to 15 s).
const START_SLACK = 20000;
const MAX_MEDIA = 40;

// ───── Talking to RDM (one shared native port with reconnect + single cold-start gate, F-14) ─────

const SHARED_IDLE_MS = 15000;
let sharedPort = null;
let sharedQueue = [];
let sharedIdleTimer = 0;
let rdmRunning = false;
let coldStartGate = null;

function classifyDisconnect(err) {
  const msg = String((err && err.message) || "");
  if (/forbidden|access to the specified native/i.test(msg)) {
    return { ok: false, outcome: "failed", reason: "forbidden", missing: false, error: msg };
  }
  if (/not found|no such native|not registered/i.test(msg)) {
    return missing(err);
  }
  return {
    ok: false,
    outcome: "failed",
    reason: "error",
    error: msg || "the RDM bridge stopped",
  };
}

function resetSharedPort(errReply) {
  clearTimeout(sharedIdleTimer);
  sharedIdleTimer = 0;
  const p = sharedPort;
  sharedPort = null;
  rdmRunning = false;
  try {
    p && p.disconnect();
  } catch {}
  const q = sharedQueue.splice(0);
  for (const job of q) {
    clearTimeout(job.timer);
    job.resolve(errReply || { ok: false, outcome: "failed", reason: "error", error: "the RDM bridge stopped" });
  }
}

function armSharedIdle() {
  clearTimeout(sharedIdleTimer);
  if (!sharedPort || sharedQueue.length > 0) return;
  sharedIdleTimer = setTimeout(() => {
    if (sharedPort && sharedQueue.length === 0) {
      const p = sharedPort;
      sharedPort = null;
      try { p.disconnect(); } catch {}
    }
  }, SHARED_IDLE_MS);
}

function armHeadTimer() {
  const head = sharedQueue[0];
  if (!head || head.timer) return;
  head.timer = setTimeout(() => {
    const idx = sharedQueue.indexOf(head);
    if (idx >= 0) sharedQueue.splice(idx, 1);
    // A timed-out message on a sequential stdin/stdout port desynchronizes FIFO: recycle port cleanly.
    resetSharedPort({ ok: false, outcome: "declined", reason: "timeout" });
    head.resolve({ ok: false, outcome: "declined", reason: "timeout" });
  }, head.waitMs + 2000);
}

function ensureSharedPort() {
  if (sharedPort) return { port: sharedPort };
  let port;
  try {
    port = chrome.runtime.connectNative(HOST);
  } catch (e) {
    return { error: missing(e) };
  }
  sharedPort = port;
  port.onMessage.addListener((m) => {
    if (sharedPort !== port) return;
    const job = sharedQueue.shift();
    if (job) {
      clearTimeout(job.timer);
      if (m && m.ok) rdmRunning = true;
      job.resolve(m || {});
    }
    armHeadTimer();
    armSharedIdle();
  });
  port.onDisconnect.addListener(() => {
    if (sharedPort !== port) return;
    const err = chrome.runtime.lastError;
    resetSharedPort(classifyDisconnect(err));
  });
  return { port };
}

// A download is on its way: the bridge starts now, while the browser is still finding out the name of the file.
function warmPort() {
  if (sharedPort || coldStartGate || !cachedSettings.catchDownloads) return;
  if (!ensureSharedPort().error) armSharedIdle();
}

function sendOnSharedPort(message, waitMs) {
  return new Promise((resolve) => {
    clearTimeout(sharedIdleTimer);
    const opened = ensureSharedPort();
    if (opened.error) return resolve(opened.error);
    const job = { resolve, waitMs, timer: 0 };
    sharedQueue.push(job);
    armHeadTimer();
    try {
      opened.port.postMessage(message);
    } catch (e) {
      const idx = sharedQueue.indexOf(job);
      if (idx >= 0) sharedQueue.splice(idx, 1);
      clearTimeout(job.timer);
      resetSharedPort(missing(e));
      resolve(missing(e));
    }
  });
}

// Auxiliary one-shot port ONLY used when RDM is ALREADY confirmed running and the shared port is occupied
// by a long interactive offer/add waiting for the user (so popup/formats never stall for 120s).
function sendOnAuxPort(message, waitMs) {
  return new Promise((resolve) => {
    let port = null;
    let done = false;
    let timer = 0;
    const finish = (reply) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      try { port && port.disconnect(); } catch {}
      resolve(reply || {});
    };
    try {
      port = chrome.runtime.connectNative(HOST);
    } catch (e) {
      return finish(missing(e));
    }
    port.onMessage.addListener((m) => finish(m));
    port.onDisconnect.addListener(() => finish(classifyDisconnect(chrome.runtime.lastError)));
    timer = setTimeout(() => finish({ ok: false, outcome: "declined", reason: "timeout" }), waitMs + 2000);
    try {
      port.postMessage(message);
    } catch (e) {
      finish(missing(e));
    }
  });
}

let nativeBusy = 0; // questions to RDM that are not answered yet
let nativeAt = 0; // when the last one ended

async function nativeCall(message, waitMs) {
  nativeBusy++;
  try {
    return await nativeAsk(message, waitMs);
  } finally {
    nativeBusy--;
    nativeAt = Date.now();
  }
}

// An update of RDM also puts the new files of this extension in place, and the browser reads them only on a reload.
// Once per version, and only while nothing is under way.
let reloadTimer = 0;
function reloadWhenNew() {
  const num = (v) => String(v || "").split(".").map((n) => parseInt(n, 10) || 0);
  const [a, b] = [num(rdmVersion), num(chrome.runtime.getManifest?.().version)];
  const newer = a[0] - b[0] || (a[1] || 0) - (b[1] || 0) || (a[2] || 0) - (b[2] || 0);
  if (newer <= 0 || reloadTimer || typeof chrome.runtime.reload !== "function") return;
  reloadTimer = setTimeout(async () => {
    reloadTimer = 0;
    if (nativeBusy || Date.now() - nativeAt < 3000) return reloadWhenNew();
    const { reloadedFor } = await chrome.storage.local.get({ reloadedFor: "" });
    if (reloadedFor === rdmVersion) return;
    await chrome.storage.local.set({ reloadedFor: rdmVersion });
    chrome.runtime.reload();
  }, 4000);
}

async function nativeAsk(message, waitMs) {
  const mayStart = message && message.type !== "ping";

  // Serialize cold-start so concurrent requests NEVER spawn multiple RDM instances (F-14).
  if (coldStartGate) {
    await coldStartGate.catch(() => {});
  }
  if (!rdmRunning && mayStart) {
    let release;
    coldStartGate = new Promise((r) => { release = r; });
    try {
      const reply = await sendOnSharedPort(message, waitMs);
      if (reply && (reply.ok || reply.outcome === "declined")) rdmRunning = true;
      return reply;
    } finally {
      const g = coldStartGate;
      coldStartGate = null;
      if (release) release();
      void g;
    }
  }
  // If RDM is already running and the shared port is occupied (e.g. an open Add dialog), use an aux port so
  // neither fast calls nor a second interactive offer stall/time out behind the first.
  if (rdmRunning && sharedQueue.length > 0) {
    return sendOnAuxPort(message, waitMs);
  }
  const reply = await sendOnSharedPort(message, waitMs);
  if (reply && reply.ok) rdmRunning = true;
  return reply;
}

function missing(e) {
  return { ok: false, outcome: "failed", reason: "rdm_missing", missing: true, error: String((e && e.message) || e) };
}

// ───── Cached settings, RDM catch_settings sync & feature capabilities ─────

let cachedSettings = { ...RDM.DEFAULTS };
let settingsLoaded = false;
let applyingRemoteSettings = false;
const settingsReady = RDM.load()
  .then((s) => {
    cachedSettings = { ...RDM.DEFAULTS, ...(s || {}) };
    settingsLoaded = true;
    return cachedSettings;
  })
  .catch(() => {
    settingsLoaded = true;
    return cachedSettings;
  });

const SYNCED_KEYS = new Set(["catchDownloads", "minSizeMB", "fileTypes", "excludeSites", "askEach"]);

chrome.storage?.onChanged?.addListener((changes, area) => {
  if (area !== "local") return;
  const delta = {};
  let hasSyncedChange = false;
  for (const [k, v] of Object.entries(changes)) {
    if (k in RDM.DEFAULTS) cachedSettings[k] = v.newValue;
    if (SYNCED_KEYS.has(k)) {
      delta[k] = v.newValue;
      hasSyncedChange = true;
    }
  }
  if (hasSyncedChange && !applyingRemoteSettings) {
    hydrateSession()
      .then(() => {
        if (hasFeature("catch_settings")) return pushCatchSettingsToRdm(delta);
      })
      .catch(() => {});
  }
});

// Features advertised by RDM's ping reply (CONTRACT.md).
let rdmFeatures = new Set();
let rdmFeaturesKnown = false;
let rdmVersion = null;
let rdmProtocol = null;
let accentSeen = "";
let catchSettingsSyncedAt = 0;
let pingedAt = 0;

// The badge has the colour picked in RDM too.
let badgeColor = "#477fbc";
globalThis.RDMTint?.follow((a) => { badgeColor = RDMTint.tint("#477fbc", a); });

function recordPingData(reply) {
  if (!reply || !reply.ok) return;
  const d = reply.data || {};
  if (Array.isArray(d.features)) {
    rdmFeatures = new Set(d.features.map((f) => String(f)));
    rdmFeaturesKnown = true;
  } else {
    rdmFeatures = new Set();
    rdmFeaturesKnown = true;
  }
  if (typeof d.accent === "string" && d.accent !== accentSeen) {
    accentSeen = d.accent;
    chrome.storage.local.set({ accent: d.accent }).catch(() => {});
  }
  if (d.version != null) {
    rdmVersion = String(d.version);
    reloadWhenNew();
  }
  if (d.protocol != null) rdmProtocol = Number(d.protocol);
  flushSession();
  if (rdmFeatures.has("catch_settings") && Date.now() - catchSettingsSyncedAt > 10000) {
    catchSettingsSyncedAt = Date.now();
    pullCatchSettingsFromRdm().catch(() => {});
  }
}

function hasFeature(name) {
  return rdmFeaturesKnown && rdmFeatures.has(name);
}

async function pullCatchSettingsFromRdm() {
  const r = await nativeCall({ v: PROTOCOL, type: "catch_settings" }, 4000);
  if (!r || !r.ok || !r.data) return r;
  const d = r.data;
  const patch = {};
  if (typeof d.on === "boolean") patch.catchDownloads = d.on;
  if (typeof d.min_size_mb === "number" && Number.isFinite(d.min_size_mb)) patch.minSizeMB = d.min_size_mb;
  if (typeof d.types === "string") patch.fileTypes = d.types;
  if (typeof d.exclude_sites === "string") patch.excludeSites = d.exclude_sites;
  if (typeof d.ask_each === "boolean") patch.askEach = d.ask_each;
  if (Object.keys(patch).length) {
    applyingRemoteSettings = true;
    try {
      cachedSettings = { ...cachedSettings, ...patch };
      await chrome.storage.local.set(patch);
    } finally {
      applyingRemoteSettings = false;
    }
  }
  return r;
}

async function pushCatchSettingsToRdm(changes) {
  const set = {};
  if ("catchDownloads" in changes) set.on = !!changes.catchDownloads;
  if ("minSizeMB" in changes) set.min_size_mb = Number(changes.minSizeMB) || 0;
  if ("fileTypes" in changes) set.types = String(changes.fileTypes ?? "");
  if ("excludeSites" in changes) set.exclude_sites = String(changes.excludeSites ?? "");
  if ("askEach" in changes) set.ask_each = !!changes.askEach;
  if (!Object.keys(set).length) return { ok: true };
  return nativeCall({ v: PROTOCOL, type: "catch_settings", set }, 5000 + START_SLACK);
}

const ping = async () => {
  await hydrateSession();
  pingedAt = Date.now();
  const r = await nativeCall({ v: PROTOCOL, type: "ping" }, 3000 + START_SLACK);
  recordPingData(r);
  return r;
};
const show = () => nativeCall({ v: PROTOCOL, type: "show" }, 5000 + START_SLACK);

// Only "taken" means RDM has it.
const isTaken = (r) => !!(r && r.ok && r.outcome === "taken");

async function offer(item, { size = null, mime = null, ask = false, source = "other" } = {}) {
  const msg = { v: PROTOCOL, type: "offer", item, size: size > 0 ? size : null, mime: mime || null, ask, source, wait_ms: OFFER_WAIT };
  const reply = await nativeCall(msg, OFFER_WAIT + START_SLACK);
  return { ...reply, taken: isTaken(reply) };
}

// ───── Browser proxy reader (CONTRACT.md) ─────

let cachedProxyConfig = null;

function readBrowserProxy() {
  if (!chrome.proxy?.settings?.get) return Promise.resolve(null);
  return new Promise((resolve) => {
    try {
      chrome.proxy.settings.get({}, (details) => {
        cachedProxyConfig = details && details.value ? details.value : null;
        resolve(cachedProxyConfig);
      });
    } catch {
      resolve(null);
    }
  });
}

const proxyReady = readBrowserProxy();
chrome.proxy?.settings?.onChange?.addListener((details) => {
  cachedProxyConfig = details && details.value ? details.value : null;
});

function hostMatchesBypass(hostname, bypassList) {
  if (!Array.isArray(bypassList) || !bypassList.length) return false;
  const h = String(hostname || "").toLowerCase();
  for (const raw of bypassList) {
    const p = String(raw || "").trim().toLowerCase();
    if (!p) continue;
    if (p === "<local>") {
      if (!h.includes(".") || h === "localhost" || h === "127.0.0.1" || h === "::1") return true;
      continue;
    }
    const clean = p.replace(/^[a-z]+:\/\//, "").replace(/:\d+$/, "");
    if (clean.startsWith("*.")) {
      const dom = clean.slice(2);
      if (h === dom || h.endsWith("." + dom)) return true;
    } else if (clean.startsWith(".")) {
      if (h.endsWith(clean) || h === clean.slice(1)) return true;
    } else if (clean.startsWith("*")) {
      if (h.endsWith(clean.slice(1))) return true;
    } else if (h === clean) {
      return true;
    }
  }
  return false;
}

function proxyForUrl(url) {
  const cfg = cachedProxyConfig;
  if (!cfg || !cfg.mode) return null;
  if (cfg.mode === "direct") return { mode: "direct", host: "", port: 0 };
  if (cfg.mode === "system" || cfg.mode === "auto_detect") return { mode: "system", host: "", port: 0 };
  if (cfg.mode === "pac_script") {
    return { mode: "pac", host: (cfg.pacScript && cfg.pacScript.url) || "", port: 0 };
  }
  if (cfg.mode === "fixed_servers" && cfg.rules) {
    let parsed = null;
    try { parsed = new URL(url); } catch {}
    if (parsed && hostMatchesBypass(parsed.hostname, cfg.rules.bypassList)) {
      return { mode: "direct", host: "", port: 0 };
    }
    const isHttps = parsed && parsed.protocol === "https:";
    const rule =
      (isHttps ? cfg.rules.proxyForHttps : cfg.rules.proxyForHttp) ||
      cfg.rules.singleProxy ||
      cfg.rules.fallbackProxy;
    if (!rule || !rule.host) return null;
    const scheme = String(rule.scheme || "http").toLowerCase();
    const mode = scheme.startsWith("socks") ? "socks5" : "http";
    const defaultPort = scheme === "https" ? 443 : scheme.startsWith("socks") ? 1080 : 80;
    const port = rule.port != null && rule.port !== "" ? Number(rule.port) : defaultPort;
    if (!Number.isInteger(port) || port < 1 || port > 65535) return null;
    return { mode, host: String(rule.host), port };
  }
  return null;
}

// ───── Service Worker sleep persistence (chrome.storage.session, F-07) ─────

const sessionStore = chrome.storage.session ?? chrome.storage.local;
let sessionHydrated = null;
let sessionFlushTimer = 0;

function hydrateSession() {
  if (sessionHydrated) return sessionHydrated;
  sessionHydrated = sessionStore
    .get({ _swState: null })
    .then((d) => {
      const st = d && d._swState;
      if (!st || typeof st !== "object") return;
      const now = Date.now();
      for (const [k, v] of Object.entries(st.tabUrls || {})) {
        const tid = Number(k);
        if (!tabUrls.has(tid)) tabUrls.set(tid, v);
      }
      for (const [k, v] of Object.entries(st.tabDisabled || {})) {
        const tid = Number(k);
        if (!tabDisabled.has(tid)) tabDisabled.set(tid, v);
      }
      for (const [k, v] of Object.entries(st.skipped || {})) {
        if (now - v < SKIP_FOR && !skipped.has(k)) skipped.set(k, v);
      }
      for (const [k, v] of Object.entries(st.blankTabs || {})) {
        const tid = Number(k);
        if (now - v.at < 30000 && !blankTabs.has(tid)) blankTabs.set(tid, v);
      }
      for (const [k, v] of Object.entries(st.captured || {})) {
        if (now - v.at < CAPTURE_TTL && !captured.has(k)) captured.set(k, v);
      }
      if (st.rdmCap && Array.isArray(st.rdmCap.features) && !rdmFeaturesKnown) {
        rdmFeatures = new Set(st.rdmCap.features);
        rdmFeaturesKnown = true;
        rdmVersion = st.rdmCap.version || null;
        rdmProtocol = st.rdmCap.protocol || null;
      }
    })
    .catch(() => {});
  return sessionHydrated;
}

function flushSession() {
  if (sessionFlushTimer) return;
  sessionFlushTimer = setTimeout(async () => {
    sessionFlushTimer = 0;
    await hydrateSession();
    const now = Date.now();
    const capObj = {};
    let capCount = 0;
    // Persist non-GET first, then most recent entries (up to 120) without huge bodies or Incognito entries.
    const entries = Array.from(captured.entries()).reverse();
    for (const [k, v] of entries) {
      if (v.incognito || k.startsWith("inc:") || now - v.at >= CAPTURE_TTL) continue;
      if (v.method !== "GET" && capCount < 120) {
        capObj[k] = { method: v.method, headers: v.headers, first_url: v.first_url, first_headers: v.first_headers, has_body: v.has_body, bodyUnreadable: v.bodyUnreadable, content_type: v.content_type, at: v.at };
        capCount++;
      }
    }
    for (const [k, v] of entries) {
      if (capCount >= 120) break;
      if (v.incognito || k.startsWith("inc:") || k in capObj || now - v.at >= CAPTURE_TTL) continue;
      capObj[k] = { method: v.method, headers: v.headers, first_url: v.first_url, first_headers: v.first_headers, mime: v.mime, size: v.size, compressed: v.compressed, disposition: v.disposition, cdFilename: v.cdFilename, at: v.at };
      capCount++;
    }
    const payload = {
      tabUrls: Object.fromEntries(tabUrls),
      tabDisabled: Object.fromEntries(tabDisabled),
      skipped: Object.fromEntries(skipped),
      blankTabs: Object.fromEntries(blankTabs),
      captured: capObj,
      rdmCap: rdmFeaturesKnown ? { features: Array.from(rdmFeatures), version: rdmVersion, protocol: rdmProtocol } : null,
    };
    sessionStore.set({ _swState: payload }).catch(() => {});
  }, 150);
}

// ───── The browser's real request headers, redirects, and POST bodies (tracked by requestId) ─────

// Headers only the HTTP client may set; never replayed (same list as rdm-ipc).
const NOT_REPLAYED = new Set([
  "host", "connection", "keep-alive", "content-length", "content-type", "transfer-encoding", "te", "trailer",
  "upgrade", "expect", "range", "if-range", "if-match", "if-none-match", "if-modified-since",
  "if-unmodified-since", "accept-encoding", "priority", "proxy-authorization", "proxy-connection",
  "cache-control", "pragma",
]);
const CAPTURE_MAX = 300;
const CAPTURE_TTL = 5 * 60 * 1000;
const MAX_POST_BODY_BYTES = 2 * 1024 * 1024;
// url -> { method, headers, first_url, first_headers, body, content_type, has_body, mime, size, compressed, disposition, cdFilename, at }.
const captured = new Map();
// requestId -> live request record across redirects until shortly after completion.
const reqById = new Map();
// Recent <a download> click hints: url -> { download, text, force, prevent, at }
const clickHints = new Map();
// Global live modifier state across tabs/frames.
const modKeys = { prevent: false, force: false, at: 0 };
// Tabs paused by the user (reset on cross-host navigation).
const tabDisabled = new Map();
// Track per-tab incognito flag so captured headers/cookies never cross between Normal and Incognito.
const tabIncognito = new Map();
chrome.tabs?.query?.({})?.then?.((tabs) => {
  for (const t of tabs || []) if (t && t.id != null) tabIncognito.set(t.id, !!t.incognito);
})?.catch?.(() => {});
chrome.tabs?.onCreated?.addListener?.((t) => { if (t && t.id != null) tabIncognito.set(t.id, !!t.incognito); });
chrome.tabs?.onUpdated?.addListener?.((id, _ci, t) => { if (t && id != null) tabIncognito.set(id, !!t.incognito); });
chrome.tabs?.onRemoved?.addListener?.((id) => { tabIncognito.delete(id); });
// Newly opened tabs from target="_blank" that may exist solely for a download.
const blankTabs = new Map();

function bytesToBase64(bytes) {
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

function encodeRequestBody(rb) {
  if (!rb) return { body: null, has_body: false, unreadable: false };
  if (rb.error) return { body: null, has_body: true, unreadable: true };
  if (rb.formData) {
    const fields = [];
    let approxBytes = 0;
    for (const [name, values] of Object.entries(rb.formData)) {
      const list = Array.isArray(values) ? values : [values];
      for (const v of list) {
        const s = String(v);
        approxBytes += name.length + s.length + 4;
        if (approxBytes > MAX_POST_BODY_BYTES) {
          return { body: null, has_body: true, unreadable: true };
        }
        fields.push([name, s]);
      }
    }
    return { body: { type: "form", fields }, has_body: true, unreadable: false };
  }
  if (Array.isArray(rb.raw) && rb.raw.length) {
    let total = 0;
    for (const part of rb.raw) {
      // Never capture local file uploads or missing raw buffers.
      if (!part || part.file || !part.bytes) {
        return { body: null, has_body: true, unreadable: true };
      }
      total += part.bytes.byteLength || 0;
      if (total > MAX_POST_BODY_BYTES) {
        return { body: null, has_body: true, unreadable: true };
      }
    }
    const merged = new Uint8Array(total);
    let offset = 0;
    for (const part of rb.raw) {
      const view = new Uint8Array(part.bytes);
      merged.set(view, offset);
      offset += view.byteLength;
    }
    return { body: { type: "raw", base64: bytesToBase64(merged) }, has_body: true, unreadable: false };
  }
  return { body: null, has_body: false, unreadable: false };
}

function captureKey(url, incognito = false) {
  const base = url && RDMMedia.stripFragment(url);
  if (!base) return "";
  return (incognito ? "inc:" : "std:") + base;
}

function remember(url, entry, incognito = false) {
  const key = captureKey(url, incognito);
  if (!key) return;
  const stored = incognito ? { ...entry, incognito: true } : entry;
  captured.delete(key);
  captured.set(key, stored);
  if (captured.size > CAPTURE_MAX) {
    // Prefer evicting old GET entries before non-GET entries so POST metadata isn't lost.
    let evicted = false;
    for (const [k, v] of captured) {
      if (v.method === "GET") {
        captured.delete(k);
        evicted = true;
        break;
      }
    }
    if (!evicted) captured.delete(captured.keys().next().value);
  }
  if (!incognito) flushSession();
}

function recall(url, incognito = false) {
  const key = captureKey(url, incognito);
  const e = (key && captured.get(key)) || (!incognito && url ? captured.get(RDMMedia.stripFragment(url)) : null);
  return e && Date.now() - e.at < CAPTURE_TTL ? e : null;
}

function filterReplayHeaders(rawList) {
  const headers = [];
  let contentType = null;
  for (const h of rawList || []) {
    const name = h.name || "";
    if (typeof h.value !== "string") continue;
    const low = name.toLowerCase();
    if (low === "content-type") contentType = h.value;
    if (NOT_REPLAYED.has(low) || name.startsWith(":") || low.startsWith("proxy-")) continue;
    headers.push([name, h.value]);
  }
  return { headers, contentType };
}

function sweepRequests() {
  const now = Date.now();
  for (const [id, rec] of reqById) {
    if (now - rec.at > 60000 || (rec.doneAt && now - rec.doneAt > 5000)) reqById.delete(id);
  }
  for (const [u, h] of clickHints) {
    if (now - h.at > 15000) clickHints.delete(u);
  }
  for (const [tid, b] of blankTabs) {
    if (now - b.at > 30000) blankTabs.delete(tid);
  }
}

const TRACKED_REQ_TYPES = ["main_frame", "sub_frame", "media", "object", "xmlhttprequest", "other"];

chrome.webRequest?.onBeforeRequest?.addListener(
  (d) => {
    if (!/^https?:/i.test(d.url)) return;
    if (d.tabId < 0 && d.initiator && d.initiator.startsWith("chrome-extension://" + chrome.runtime.id)) return;
    sweepRequests();
    const method = (d.method || "GET").toUpperCase();
    const prev = reqById.get(d.requestId);
    const hint = clickHints.get(d.url) || null;
    if (prev) {
      // Redirect hop: preserve first_url, first_headers, modifier snapshot, and click hint;
      // if POST redirected to GET (PRG 301/302/303), switch method and drop the POST body.
      if (prev.method === "POST" && method !== "POST") {
        prev.method = method;
        prev.body = null;
        prev.has_body = !/^(GET|HEAD)$/.test(method);
        prev.bodyUnreadable = false;
        prev.content_type = null;
      }
      prev.url = d.url;
      prev.at = Date.now();
      return;
    }
    const bodyInfo = method === "POST" ? encodeRequestBody(d.requestBody) : { body: null, has_body: !/^(GET|HEAD)$/.test(method), unreadable: false };
    const modFresh = Date.now() - modKeys.at < 30000;
    const rec = {
      requestId: d.requestId,
      tabId: d.tabId,
      frameId: d.frameId ?? 0,
      type: d.type,
      method,
      first_url: d.url,
      url: d.url,
      first_headers: null,
      headers: [],
      body: bodyInfo.body,
      has_body: bodyInfo.has_body,
      bodyUnreadable: bodyInfo.unreadable,
      content_type: null,
      mime: null,
      size: null,
      compressed: false,
      disposition: false,
      cdFilename: "",
      statusCode: 0,
      headersAt: 0,
      doneAt: 0,
      at: Date.now(),
      clickHint: hint,
      modState: {
        prevent: !!(hint?.prevent || (modFresh && modKeys.prevent)),
        force: !!(hint?.force || (modFresh && modKeys.force)),
      },
    };
    reqById.set(d.requestId, rec);
  },
  { urls: ["http://*/*", "https://*/*"], types: TRACKED_REQ_TYPES },
  ["requestBody"]
);

const extraBeforeSend = chrome.webRequest?.OnBeforeSendHeadersOptions?.EXTRA_HEADERS;
chrome.webRequest?.onBeforeSendHeaders?.addListener(
  (d) => {
    if (!/^https?:/i.test(d.url)) return;
    const { headers, contentType } = filterReplayHeaders(d.requestHeaders);
    const method = (d.method || "GET").toUpperCase();
    let rec = reqById.get(d.requestId);
    if (!rec) {
      rec = {
        requestId: d.requestId,
        tabId: d.tabId,
        frameId: d.frameId ?? 0,
        type: d.type,
        method,
        first_url: d.url,
        url: d.url,
        first_headers: null,
        headers: [],
        body: null,
        has_body: !/^(GET|HEAD)$/.test(method),
        bodyUnreadable: method === "POST",
        content_type: null,
        mime: null,
        size: null,
        compressed: false,
        disposition: false,
        cdFilename: "",
        statusCode: 0,
        headersAt: 0,
        doneAt: 0,
        at: Date.now(),
        clickHint: clickHints.get(d.url) || null,
        modState: { prevent: false, force: false },
      };
      reqById.set(d.requestId, rec);
    }
    if (!rec.first_headers) rec.first_headers = headers.slice();
    rec.headers = headers;
    if (contentType && !rec.content_type) rec.content_type = contentType;
    rec.at = Date.now();
    const entry = {
      method: rec.method,
      headers,
      first_url: rec.first_url !== d.url ? rec.first_url : null,
      first_headers: rec.first_url !== d.url ? rec.first_headers : null,
      body: rec.body,
      has_body: rec.has_body,
      bodyUnreadable: rec.bodyUnreadable,
      content_type: rec.content_type,
      at: Date.now(),
    };
    const inc = d.tabId >= 0 && !!tabIncognito.get(d.tabId);
    remember(d.url, entry, inc);
    const yt = RDMMedia.parseYouTubeUrl(d.url);
    if (yt && !yt.unsupported && yt.url !== d.url) remember(yt.url, entry, inc);
  },
  { urls: ["http://*/*", "https://*/*"], types: TRACKED_REQ_TYPES },
  extraBeforeSend ? ["requestHeaders", extraBeforeSend] : ["requestHeaders"]
);

const extraHeaders = chrome.webRequest?.OnSendHeadersOptions?.EXTRA_HEADERS;
chrome.webRequest?.onSendHeaders?.addListener(
  (d) => {
    if (!/^https?:/i.test(d.url)) return;
    const { headers, contentType } = filterReplayHeaders(d.requestHeaders);
    const rec = reqById.get(d.requestId);
    if (rec) {
      if (!rec.first_headers) rec.first_headers = headers.slice();
      rec.headers = headers;
      if (contentType && !rec.content_type) rec.content_type = contentType;
      rec.at = Date.now();
    }
    const method = (rec && rec.method) || (d.method || "GET").toUpperCase();
    const entry = {
      method,
      headers,
      first_url: rec && rec.first_url !== d.url ? rec.first_url : null,
      first_headers: rec && rec.first_url !== d.url ? rec.first_headers : null,
      body: rec ? rec.body : null,
      has_body: rec ? rec.has_body : !/^(GET|HEAD)$/.test(method),
      bodyUnreadable: rec ? rec.bodyUnreadable : false,
      content_type: rec ? rec.content_type : contentType,
      at: Date.now(),
    };
    const inc = d.tabId >= 0 && !!tabIncognito.get(d.tabId);
    remember(d.url, entry, inc);
    const yt = RDMMedia.parseYouTubeUrl(d.url);
    if (yt && !yt.unsupported && yt.url !== d.url) remember(yt.url, entry, inc);
  },
  { urls: ["http://*/*", "https://*/*"], types: TRACKED_REQ_TYPES },
  extraHeaders ? ["requestHeaders", extraHeaders] : ["requestHeaders"]
);

chrome.webRequest?.onBeforeRedirect?.addListener(
  (d) => {
    const rec = reqById.get(d.requestId);
    if (rec && d.redirectUrl) {
      rec.url = d.redirectUrl;
      rec.at = Date.now();
    }
  },
  { urls: ["http://*/*", "https://*/*"], types: TRACKED_REQ_TYPES }
);

chrome.webRequest?.onCompleted?.addListener(
  (d) => {
    const rec = reqById.get(d.requestId);
    if (rec) rec.doneAt = Date.now();
  },
  { urls: ["http://*/*", "https://*/*"], types: TRACKED_REQ_TYPES }
);

chrome.webRequest?.onErrorOccurred?.addListener(
  (d) => {
    const rec = reqById.get(d.requestId);
    if (rec) rec.doneAt = Date.now();
  },
  { urls: ["http://*/*", "https://*/*"], types: TRACKED_REQ_TYPES }
);

// Track blank tabs opened via target="_blank" so we can close them if their only purpose was a download.
chrome.webNavigation?.onCreatedNavigationTarget?.addListener((d) => {
  if (d && d.tabId >= 0) {
    blankTabs.set(d.tabId, { sourceTabId: d.sourceTabId, url: d.url || "", at: Date.now(), committedHtml: false });
  }
});

async function cookieHeader(url, storeId, incognito = false) {
  // Never leak default-profile cookies into an Incognito request (F-25).
  if (incognito && (!storeId || storeId === "0")) return "";
  try {
    const q = { url: RDMMedia.stripFragment(url) };
    if (storeId) q.storeId = storeId;
    const cookies = await chrome.cookies.getAll(q);
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
}

async function storeIdForTab(tabId, incognito = false) {
  try {
    const stores = await chrome.cookies.getAllCookieStores();
    if (tabId != null && tabId >= 0) {
      const byTab = stores.find((s) => Array.isArray(s.tabIds) && s.tabIds.includes(tabId));
      if (byTab) {
        if (incognito && byTab.id === "0") return null;
        return byTab.id;
      }
    }
    if (incognito) {
      const inc = stores.find((s) => s.id !== "0");
      return inc ? inc.id : null;
    }
  } catch {}
  return incognito ? null : undefined;
}

function sameOrigin(a, b) {
  try {
    return new URL(a).origin === new URL(b).origin;
  } catch {
    return false;
  }
}

// What RDM needs to download like the browser did. Headers are the ones
// sent to `url` itself (never another host's cookies); cookies and the user
// agent are filled in when the request was not seen.
async function toItem({ url, finalUrl, fileName, referrer, sourceUrl, rec = null, storeId = undefined, incognito = false, mime = null, size = null, media = null }) {
  await hydrateSession();
  await proxyReady;
  const baseUrl = RDMMedia.stripFragment(url);
  const targetUrl = (finalUrl && RDMMedia.stripFragment(finalUrl)) || baseUrl;
  let seen = rec && sameOrigin(rec.url, targetUrl) ? rec : null;
  if (!seen && finalUrl) seen = recall(finalUrl, incognito);
  if (!seen && (!finalUrl || sameOrigin(baseUrl, targetUrl))) seen = recall(baseUrl, incognito);
  if (!seen && sourceUrl && sameOrigin(targetUrl, sourceUrl)) {
    seen = recall(sourceUrl, incognito);
  }
  const headers = seen && Array.isArray(seen.headers) ? seen.headers.slice() : [];
  const has = (n) => headers.some(([k]) => k.toLowerCase() === n);
  if (!has("user-agent")) headers.push(["User-Agent", navigator.userAgent]);
  if (!has("cookie")) {
    const cookie = await cookieHeader(finalUrl || baseUrl, storeId, incognito);
    if (cookie) headers.push(["Cookie", cookie]);
  }
  const method = (seen && seen.method) || "GET";
  const firstUrl = seen && seen.first_url && seen.first_url !== (finalUrl || url) ? seen.first_url : null;
  const firstHeaders = firstUrl && seen.first_headers ? seen.first_headers.slice() : null;
  const effectiveFinal = finalUrl && finalUrl !== url ? finalUrl : null;
  const item = {
    url,
    final_url: effectiveFinal,
    file_name: fileName || null,
    referrer: referrer && /^https?:/i.test(referrer) ? referrer : null,
    headers,
    method,
    has_body: seen ? !!seen.has_body : !/^(GET|HEAD)$/.test(method),
  };
  if (firstUrl) item.first_url = firstUrl;
  if (firstHeaders) item.first_headers = firstHeaders;
  if (method === "POST" && seen && seen.body) {
    item.body = seen.body;
    item.content_type = seen.content_type || null;
  }
  const resMime = mime || (seen && seen.mime) || null;
  const resSize = size > 0 ? size : seen && seen.size > 0 ? seen.size : null;
  if (resMime) item.mime = resMime;
  if (resSize != null) item.size = resSize;
  if (seen && seen.compressed) item.compressed = true;
  if (seen && seen.disposition) item.disposition = true;
  if (hasFeature("proxy")) {
    const px = proxyForUrl(finalUrl || baseUrl);
    if (px) item.proxy = px;
  }
  if (media) item.media = media;
  return item;
}

// ───── Browser downloads (IDM-style two-stage takeover: pause in onCreated, decide & hold in onDeterminingFilename) ─────

const baseName = (path) => (path ? path.split(/[\\/]/).pop() : "");
const restarted = new Map();
const skipped = new Map();
const SKIP_FOR = 15000;
const RESTART_TTL = 60000;
// Active download states between onCreated and onDeterminingFilename: id -> state
const dlStates = new Map();

function isSkipped(item) {
  const now = Date.now();
  for (const [u, at] of skipped) if (now - at > SKIP_FOR) skipped.delete(u);
  return [item.url, item.finalUrl].some((u) => u && skipped.has(u));
}

function sweepRestarted() {
  const now = Date.now();
  for (const [u, at] of restarted) if (now - at > RESTART_TTL) restarted.delete(u);
}

function matchRequestForDownload(item) {
  const urls = new Set([item.finalUrl, item.url].filter(Boolean));
  let best = null;
  let bestDiff = Infinity;
  const now = Date.now();
  for (const rec of reqById.values()) {
    if (!urls.has(rec.url) && !urls.has(rec.first_url)) continue;
    const refTime = rec.headersAt || rec.at;
    const diff = Math.abs(now - refTime);
    if (diff < 10000 && diff < bestDiff) {
      bestDiff = diff;
      best = rec;
    }
  }
  return best;
}

function resolveFileName(item, rec) {
  return (
    baseName(item.filename) ||
    (rec && rec.cdFilename) ||
    (rec && rec.clickHint && rec.clickHint.download) ||
    ""
  );
}

// Why a download stays in the browser, or "" to offer it.
function keepReason(item, s, opts = {}) {
  const { method = "GET", rec = null, force = false, prevent = false, tabId = -1 } = typeof opts === "string" ? { method: opts } : opts;
  const url = item.finalUrl || item.url;
  if (!/^https?:/i.test(item.url)) return "scheme";
  if (item.byExtensionId === chrome.runtime.id) return "self";
  if (item.state && item.state !== "in_progress") return "state";
  if (prevent) return "prevent";
  if (item.byExtensionId && !force) return "extension";
  if (method && method !== "GET" && method !== "POST") return "method";
  if (method === "POST") {
    if (rec && rec.bodyUnreadable) return "post_unreadable";
    if (rdmFeaturesKnown && !rdmFeatures.has("post")) return "post";
    if (!rec || (!rec.body && rec.has_body)) return "post";
  }
  if (item.incognito && !s.catchIncognito && !force) return "incognito";
  if (force) return "";
  if (!s.catchDownloads) return "off";
  if (tabId >= 0 && tabDisabled.has(tabId)) return "tab_paused";
  const sites = RDM.parseSites(s.excludeSites);
  if (RDM.siteExcluded(url, sites) || (item.referrer && RDM.siteExcluded(item.referrer, sites))) return "site";
  const size =
    item.totalBytes > 0
      ? item.totalBytes
      : item.fileSize > 0
        ? item.fileSize
        : rec && !rec.compressed && rec.size > 0
          ? rec.size
          : 0;
  const min = (RDM.parseSize(s.minSizeMB) ?? RDM.DEFAULTS.minSizeMB) * 1024 * 1024;
  if (size && size < min && !(rec && rec.compressed)) return "small";
  const types = RDM.parseTypes(s.fileTypes);
  if (types.size) {
    const fname = resolveFileName(item, rec);
    const mime = item.mime || (rec && rec.mime) || "";
    const ext = RDM.extOf(fname) || RDM.extOf(safePath(url)) || RDM.extFromMime(mime);
    if (ext ? !types.has(ext) : !size || size < min) return "type";
  }
  return "";
}

function safePath(url) {
  try {
    return new URL(url).pathname;
  } catch {
    return "";
  }
}

async function giveBack(item, method = "GET") {
  try {
    await chrome.downloads.resume(item.id);
    return;
  } catch {}
  if (method !== "GET" || item.incognito) return;
  // The server dropped the paused connection and the browser can't resume:
  // start it again in the browser (GET only).
  try {
    const [now] = await chrome.downloads.search({ id: item.id });
    if (!now || now.state === "complete" || (now.state === "in_progress" && !now.paused)) return;
    if (now.state === "interrupted" && now.error === "USER_CANCELED") return;
    restarted.set(item.url, Date.now());
    await chrome.downloads.download({ url: item.url, filename: baseName(now.filename) || undefined });
    await chrome.downloads.erase({ id: item.id });
  } catch {}
}

async function dropBrowserCopy(id) {
  try {
    const [now] = await chrome.downloads.search({ id });
    // Already finished by the browser: keep that file rather than lose one.
    if (now && now.state === "complete") return;
    await chrome.downloads.cancel(id);
    await chrome.downloads.erase({ id });
  } catch {}
}

async function maybeCloseBlankTab(tabId) {
  if (tabId == null || tabId < 0) return;
  const info = blankTabs.get(tabId);
  if (!info || info.committedHtml) return;
  blankTabs.delete(tabId);
  try {
    const tab = await chrome.tabs.get(tabId);
    if (!tab) return;
    const u = tab.url || tab.pendingUrl || "";
    if (!u || u === "about:blank" || !info.committedUrl) {
      await chrome.tabs.remove(tabId);
    }
  } catch {}
}

function safeSuggest(suggest) {
  if (typeof suggest !== "function") return;
  try {
    suggest();
  } catch {}
}

// Stage 1: Pause immediately in onCreated (zero async awaits before pause!) so fast files don't race past us.
chrome.downloads?.onCreated?.addListener((item) => {
  sweepRestarted();
  if (item.byExtensionId === chrome.runtime.id) return;
  const at = restarted.get(item.url);
  if (at) {
    restarted.delete(item.url);
    if (Date.now() - at < 30000) return;
  }
  if (!/^https?:/i.test(item.url)) return;
  const rec = matchRequestForDownload(item);
  const modFresh = Date.now() - modKeys.at < 30000;
  const prevent = !!(isSkipped(item) || rec?.modState?.prevent || (modFresh && modKeys.prevent));
  const force = !!(!prevent && (rec?.modState?.force || (modFresh && modKeys.force)));
  const method = (rec && rec.method) || (recall(item.url)?.method) || "GET";
  const tabId = rec && rec.tabId >= 0 ? rec.tabId : -1;

  const state = {
    id: item.id,
    rec,
    method,
    prevent,
    force,
    tabId,
    pausedByUs: false,
    decided: false,
    createdAt: Date.now(),
  };
  dlStates.set(item.id, state);
  setTimeout(() => {
    const st = dlStates.get(item.id);
    if (st && st.createdAt === state.createdAt && !st.inOffer) dlStates.delete(item.id);
  }, 30000);

  // Fast pre-check before pausing: if obviously not eligible, don't even touch it.
  if (prevent) return;
  if (item.byExtensionId && !force) return;
  if (!cachedSettings.catchDownloads && !force) return;
  if (item.incognito && !cachedSettings.catchIncognito && !force) return;
  if (tabId >= 0 && tabDisabled.has(tabId) && !force) return;
  if (method !== "GET" && method !== "POST") return;
  if (method === "POST" && ((rec && rec.bodyUnreadable) || (rdmFeaturesKnown && !rdmFeatures.has("post")))) return;

  warmPort();
  // Pause synchronously so the browser holds the download until onDeterminingFilename decides.
  state.pausedByUs = true;
  try {
    const p = chrome.downloads.pause(item.id);
    if (p && typeof p.catch === "function") {
      p.catch(() => {
        state.pausedByUs = false;
      });
    }
  } catch {
    state.pausedByUs = false;
  }
});

// Stage 2: Decide in onDeterminingFilename (real filename, MIME, finalUrl known) and hold suggest() until RDM answers.
chrome.downloads?.onDeterminingFilename?.addListener((item, suggest) => {
  if (item.byExtensionId === chrome.runtime.id) {
    safeSuggest(suggest);
    return false;
  }
  const state = dlStates.get(item.id) || {
    id: item.id,
    rec: matchRequestForDownload(item),
    method: recall(item.url)?.method || "GET",
    prevent: false,
    force: false,
    tabId: -1,
    pausedByUs: false,
    decided: false,
  };
  if (state.decided) {
    safeSuggest(suggest);
    return false;
  }
  state.decided = true;
  const rec = state.rec || matchRequestForDownload(item);
  const method = state.method || (rec && rec.method) || "GET";
  const modFresh = Date.now() - modKeys.at < 30000;
  const prevent = !!(state.prevent || isSkipped(item) || rec?.modState?.prevent || (modFresh && modKeys.prevent));
  const force = !!(!prevent && (state.force || rec?.modState?.force || (modFresh && modKeys.force)));
  const tabId = state.tabId >= 0 ? state.tabId : rec && rec.tabId >= 0 ? rec.tabId : -1;

  const reason = keepReason(item, cachedSettings, { method, rec, force, prevent, tabId });
  const settingsDependent = reason === "off" || reason === "incognito" || reason === "site" || reason === "small" || reason === "type";
  if (reason && (settingsLoaded || !settingsDependent)) {
    dlStates.delete(item.id);
    safeSuggest(suggest);
    if (state.pausedByUs) chrome.downloads.resume(item.id).catch(() => {});
    return false;
  }

  state.inOffer = true;
  // Hold Chrome's filename commit & Save-As dialog asynchronously until RDM answers!
  (async () => {
    let suggestCalled = false;
    const doneSuggest = () => {
      if (suggestCalled) return;
      suggestCalled = true;
      safeSuggest(suggest);
    };
    try {
      await hydrateSession();
      await settingsReady;
      // Re-check with loaded settings if settings hadn't hydrated yet.
      if (keepReason(item, cachedSettings, { method, rec, force, prevent, tabId })) {
        doneSuggest();
        if (state.pausedByUs) await chrome.downloads.resume(item.id).catch(() => {});
        return;
      }
      // Coexistence check (F-24): if IDM or another manager already canceled/took it, do NOT double-download!
      const store = storeIdForTab(tabId, !!item.incognito);
      const [cur] = (await chrome.downloads.search({ id: item.id }).catch(() => [])) || [];
      if (!cur || cur.state !== "in_progress") {
        doneSuggest();
        return;
      }
      if (!state.pausedByUs) {
        try {
          await chrome.downloads.pause(item.id);
          state.pausedByUs = true;
        } catch {
          doneSuggest();
          return;
        }
      }
      const url = item.finalUrl || item.url;
      const realName = resolveFileName(item, rec);
      const storeId = await store;
      const size = item.totalBytes > 0 ? item.totalBytes : item.fileSize > 0 ? item.fileSize : rec && rec.size > 0 ? rec.size : null;
      const mime = item.mime || (rec && rec.mime) || null;
      const offerItem = await toItem({
        url: item.url,
        finalUrl: url,
        fileName: realName,
        referrer: item.referrer,
        rec,
        storeId,
        incognito: !!item.incognito,
        mime,
        size,
      });
      const result = await offer(offerItem, {
        size: rec && rec.compressed ? null : size,
        mime,
        ask: false,
        source: "download",
      });

      // Re-verify download state after waiting for RDM (another manager could have canceled it meanwhile).
      const [after] = (await chrome.downloads.search({ id: item.id }).catch(() => [])) || [];
      if (result.taken) {
        if (!after || after.state !== "complete") {
          await dropBrowserCopy(item.id);
        }
        doneSuggest();
        await maybeCloseBlankTab(tabId);
      } else {
        doneSuggest();
        // "no download at all": neither RDM nor the browser
        if (result.reason === "cancelled") {
          if (!after || after.state !== "complete") await dropBrowserCopy(item.id);
          await maybeCloseBlankTab(tabId);
          return;
        }
        if (after && after.state === "interrupted" && after.error === "USER_CANCELED") return;
        await giveBack(item, method);
      }
    } catch {
      doneSuggest();
      await giveBack(item, method);
    } finally {
      dlStates.delete(item.id);
    }
  })();
  return true;
});

// ───── Media on pages ─────

// Pieces of streams (TS, fMP4, byte-range chunks) are NEVER added to the media list (their manifest is).
const SKIP_TYPES = /^(video\/mp2t|video\/iso\.segment)/i;
const SEGMENT_URL =
  /\.(m4s|cmfv|cmfa|ts)(?:[?#]|$)|[?&](?:range|rn|rbuf|bytestart|byteend|sq|seg|chunk|frag|offset)=|(?:\/|^)(?:seg|chunk|frag|init|media_seg|chunklist_b\d+_s)[-_]?\d*\.(?:mp4|m4a|webm|m4s)(?:[?#]|$)/i;
const HLS_TYPE = /^(audio\/mpegurl|audio\/x-mpegurl|application\/vnd\.apple\.mpegurl|application\/x-mpegurl)$/i;
const DASH_TYPE = /^application\/dash\+xml$/i;
const HLS_EXT = /\.m3u8(?:[?#]|$)/i;
const DASH_EXT = /\.mpd(?:[?#]|$)/i;
const MEDIA_EXT = /\.(mp4|m4v|webm|mkv|mov|avi|flv|mp3|m4a|aac|ogg|oga|ogv|opus|flac|wav)(?:[?#]|$)/i;

function nameFromUrl(url) {
  try {
    const last = decodeURIComponent(new URL(url).pathname.split("/").pop() || "");
    return last || new URL(url).hostname;
  } catch {
    return url;
  }
}

function pageKey(url) {
  try {
    const u = new URL(url);
    const v = u.searchParams.get("v");
    return u.origin + u.pathname + (v ? `?v=${v}` : "");
  } catch {
    return RDMMedia.stripFragment(url);
  }
}

const mediaKey = (tabId) => `media:${tabId}`;
const store = chrome.storage.session ?? chrome.storage.local;
// Per-tab serialization so concurrent webRequest callbacks never overwrite each other.
const mediaLocks = new Map();
const tabUrls = new Map();

function withMediaLock(tabId, fn) {
  const prev = mediaLocks.get(tabId) || Promise.resolve();
  const next = prev.then(fn, fn).finally(() => {
    if (mediaLocks.get(tabId) === next) mediaLocks.delete(tabId);
  });
  mediaLocks.set(tabId, next);
  return next;
}

async function mediaFor(tabId) {
  const key = mediaKey(tabId);
  return (await store.get({ [key]: [] }))[key];
}

function addMedia(tabId, entry) {
  if (tabId < 0 || !entry || !entry.url) return Promise.resolve();
  return withMediaLock(tabId, async () => {
    const list = await mediaFor(tabId);
    const key = RDMMedia.stripFragment(entry.url);
    const i = list.findIndex(
      (m) =>
        (RDMMedia.stripFragment(m.url) === key && (entry.mediaId ? m.mediaId === entry.mediaId : true)) ||
        (entry.unsupported && m.unsupported === entry.unsupported && (entry.frameId ?? 0) === (m.frameId ?? 0))
    );
    const stamped = { at: Date.now(), ...entry };
    if (i >= 0) {
      const prev = list[i];
      list[i] = {
        ...prev,
        ...stamped,
        size: Math.max(prev.size || 0, stamped.size || 0),
        height: Math.max(prev.height || 0, stamped.height || 0),
        bitrate: Math.max(prev.bitrate || 0, stamped.bitrate || 0),
        duration: Math.max(prev.duration || 0, stamped.duration || 0),
        name: stamped.name || prev.name,
        format: stamped.format || prev.format,
        manifest: stamped.manifest || prev.manifest,
        audioUrl: stamped.audioUrl || prev.audioUrl,
        audioHeaders: stamped.audioHeaders || prev.audioHeaders,
        mediaId: stamped.mediaId || prev.mediaId,
        frameId: stamped.frameId ?? prev.frameId ?? 0,
        frameUrl: stamped.frameUrl || prev.frameUrl || "",
      };
    } else {
      list.unshift(stamped);
      if (list.length > MAX_MEDIA) {
        // Never let direct media entries evict HLS/DASH manifests (F-09).
        let dropIdx = -1;
        for (let k = list.length - 1; k >= 0; k--) {
          if (list[k].type !== "video/hls" && list[k].type !== "video/dash" && !list[k].manifest) {
            dropIdx = k;
            break;
          }
        }
        list.splice(dropIdx >= 0 ? dropIdx : list.length - 1, 1);
      }
    }
    await store.set({ [mediaKey(tabId)]: list });
    const count = list.filter((m) => !m.unsupported).length;
    updateBadge(tabId, count);
  });
}

function patchMediaTitle(tabId, url, title) {
  const clean = RDMMedia.cleanTitle(title);
  if (!clean) return Promise.resolve();
  return withMediaLock(tabId, async () => {
    const list = await mediaFor(tabId);
    const key = RDMMedia.stripFragment(url);
    const m = list.find((x) => RDMMedia.stripFragment(x.url) === key);
    if (!m || (m.name && m.name !== nameFromUrl(m.url))) return;
    m.name = clean;
    await store.set({ [mediaKey(tabId)]: list });
  });
}

function clearMedia(tabId) {
  return withMediaLock(tabId, async () => {
    await store.remove(mediaKey(tabId));
    updateBadge(tabId, 0);
  });
}

function updateBadge(tabId, count) {
  try {
    if (tabDisabled.has(tabId)) {
      chrome.action.setBadgeBackgroundColor({ tabId, color: "#66666e" });
      chrome.action.setBadgeText({ tabId, text: "||" });
      return;
    }
    chrome.action.setBadgeBackgroundColor({ tabId, color: badgeColor });
    chrome.action.setBadgeText({ tabId, text: count ? String(count) : "" });
  } catch {}
}

async function resolveTabForSwRequest(d) {
  const src = d.initiator || d.documentUrl || "";
  if (!/^https?:/i.test(src)) return -1;
  try {
    const origin = new URL(src).origin;
    const tabs = await chrome.tabs.query({ url: origin + "/*" }).catch(() => []);
    const active = tabs.find((t) => t.active) || tabs[0];
    return active && active.id != null ? active.id : -1;
  } catch {
    return -1;
  }
}

function recordMediaFromHeaders(tabId, d, h, type, resSize) {
  if (tabId < 0) return;
  const frameId = d.frameId >= 0 ? d.frameId : 0;
  const frameUrl = d.documentUrl || d.initiator || "";
  const isDash = DASH_TYPE.test(type) || DASH_EXT.test(d.url);
  // (an address that ends in .m3u8 and gives JSON is no list: Dailymotion asks its advert server that way)
  const isHls = !isDash && (HLS_TYPE.test(type) || (HLS_EXT.test(d.url) && !/json|html|javascript/.test(type)));
  if (isDash || isHls) {
    const streamType = isDash ? "video/dash" : "video/hls";
    addMedia(tabId, {
      url: d.url,
      type: streamType,
      size: 0,
      format: isDash ? "DASH" : "HLS",
      frameId,
      frameUrl,
      name: nameFromUrl(d.url),
    });
    chrome.tabs.get(tabId).then((tab) => {
      if (tab && tab.title) patchMediaTitle(tabId, d.url, tab.title);
    }).catch(() => {});
    return;
  }

  // YouTube / googlevideo streams arrive with range/rn/rbuf params; normalize to the full stream URL.
  const yt = RDMMedia.parseYouTubeUrl(d.url);
  if (yt) {
    if (yt.unsupported) {
      addMedia(tabId, { url: yt.url, type: "video/ump", unsupported: yt.unsupported, size: 0, frameId, frameUrl, name: "YouTube stream" });
      return;
    }
    addMedia(tabId, { ...yt, frameId, frameUrl, name: nameFromUrl(yt.url) });
    chrome.tabs.get(tabId).then((tab) => {
      if (tab && tab.title) patchMediaTitle(tabId, yt.url, tab.title);
    }).catch(() => {});
    return;
  }

  if (SEGMENT_URL.test(d.url)) return;
  const isMedia = /^(video|audio)\//.test(type) || (type === "application/octet-stream" && MEDIA_EXT.test(d.url));
  if (!isMedia) return;
  const isAudio = type.startsWith("audio/") || /\.(mp3|m4a|aac|oga|opus|flac|wav)(?:[?#]|$)/i.test(d.url);
  // Short sounds (16 KB) vs short video UI animations (300 KB) (F-31).
  const minBytes = isAudio ? 16 * 1024 : 300 * 1024;
  if (resSize && resSize < minBytes) return;
  const kind = isAudio ? "audio/" : "video/";
  const mime = type.startsWith("application/") ? kind : type;
  addMedia(tabId, {
    url: d.url,
    type: mime,
    format: RDMMedia.formatFromMimeOrUrl(mime, d.url),
    height: isAudio ? 0 : RDMMedia.heightFromUrl(d.url),
    size: resSize,
    audioOnly: isAudio,
    frameId,
    frameUrl,
    name: nameFromUrl(d.url),
  });
}

chrome.webRequest.onHeadersReceived.addListener(
  (d) => {
    if (!/^https?:/i.test(d.url)) return;
    const h = {};
    for (const x of d.responseHeaders || []) h[x.name.toLowerCase()] = x.value || "";
    const type = (h["content-type"] || "").split(";")[0].trim().toLowerCase();
    const cd = RDM.parseContentDisposition(h["content-disposition"]);
    const ce = (h["content-encoding"] || "").trim().toLowerCase();
    let resSize = parseInt(h["content-length"] || "0", 10) || 0;
    const totalRange = /\/(\d+)\s*$/.exec(h["content-range"] || "");
    if (totalRange) resSize = parseInt(totalRange[1], 10);

    // Enrich tracked request record with response headers for download takeover.
    const rec = reqById.get(d.requestId);
    if (rec) {
      rec.statusCode = d.statusCode;
      rec.mime = type || rec.mime;
      if (resSize > 0) rec.size = resSize;
      rec.compressed = !!ce && ce !== "identity";
      rec.disposition = cd.isAttachment;
      // the headers come before the browser makes a download of it
      if (cd.isAttachment && (d.type === "main_frame" || d.type === "sub_frame") && d.statusCode < 300) warmPort();
      rec.cdFilename = cd.filename || RDM.filenameFromContentType(h["content-type"]) || rec.cdFilename;
      rec.headersAt = Date.now();
      const cap = recall(d.url);
      if (cap) {
        cap.mime = rec.mime;
        if (rec.size) cap.size = rec.size;
        cap.compressed = rec.compressed;
        cap.disposition = rec.disposition;
        cap.cdFilename = rec.cdFilename;
      }
    }
    // If a blank target tab actually rendered an HTML page (not an attachment), do not auto-close it.
    if (d.tabId >= 0 && d.type === "main_frame" && d.statusCode === 200 && !cd.isAttachment && type.startsWith("text/html")) {
      const bt = blankTabs.get(d.tabId);
      if (bt) bt.committedHtml = true;
    }

    if (d.statusCode !== 200 && d.statusCode !== 206) return;
    if (SKIP_TYPES.test(type)) return;

    // Handle page Service Worker media requests (tabId < 0) by matching initiator origin (F-09).
    if (d.tabId < 0) {
      if (d.initiator && d.initiator.startsWith("chrome-extension://")) return;
      resolveTabForSwRequest(d).then((tid) => {
        if (tid >= 0) recordMediaFromHeaders(tid, d, h, type, resSize);
      });
      return;
    }
    recordMediaFromHeaders(d.tabId, d, h, type, resSize);
  },
  { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame", "media", "xmlhttprequest", "other", "object"] },
  ["responseHeaders"]
);

chrome.webNavigation?.onCommitted?.addListener((d) => {
  if (!d || d.frameId !== 0 || d.tabId < 0) return;
  const b = blankTabs.get(d.tabId);
  if (b && d.url && d.url !== "about:blank" && !d.url.startsWith("chrome://")) {
    b.committedUrl = d.url;
  }
  if (/^https?:/i.test(d.url || "")) {
    const nextKey = pageKey(d.url);
    const prevKey = tabUrls.get(d.tabId);
    tabUrls.set(d.tabId, nextKey);
    // Clear on reload or top-frame navigation to a different page (not on query-only SPA replaceState).
    if (d.transitionType === "reload" || (prevKey && prevKey !== nextKey)) {
      clearMedia(d.tabId);
    }
    // Reset per-tab pause if host changed.
    const pausedHost = tabDisabled.get(d.tabId);
    if (pausedHost) {
      try {
        if (new URL(d.url).hostname.toLowerCase() !== pausedHost) tabDisabled.delete(d.tabId);
      } catch {}
    }
  }
});

chrome.tabs.onUpdated.addListener(async (tabId, change) => {
  await hydrateSession();
  if (change.url && /^https?:/i.test(change.url)) {
    const nextKey = pageKey(change.url);
    const prevKey = tabUrls.get(tabId);
    tabUrls.set(tabId, nextKey);
    flushSession();
    // Only clear when transitioning between distinct pages (ignore hash/#t= and same-path query tweaks, F-08).
    if (prevKey && prevKey !== nextKey) {
      clearMedia(tabId);
    }
    const pausedHost = tabDisabled.get(tabId);
    if (pausedHost) {
      try {
        if (new URL(change.url).hostname.toLowerCase() !== pausedHost) {
          tabDisabled.delete(tabId);
          flushSession();
        }
      } catch {}
    }
  }
});
chrome.tabs.onRemoved.addListener((tabId) => {
  tabUrls.delete(tabId);
  tabDisabled.delete(tabId);
  blankTabs.delete(tabId);
  store.remove(mediaKey(tabId));
});

// Offers one media link. Only video, audio, or engine-supported page links pass.
async function offerMedia(tabId, url, pageUrl, chosen = null, incognito = false) {
  if (!/^https?:/i.test(url || "")) return { ok: false, outcome: "failed", reason: "not_media" };
  const baseUrl = RDMMedia.stripFragment(url);
  const list = tabId == null ? [] : await mediaFor(tabId);
  const known =
    list.find((m) => RDMMedia.stripFragment(m.url) === baseUrl) ||
    (chosen && chosen.sourceUrl ? list.find((m) => RDMMedia.stripFragment(m.url) === RDMMedia.stripFragment(chosen.sourceUrl)) : null);
  const isPageKind = !!(chosen && chosen.media && chosen.media.kind === "page");
  const isMedia =
    isPageKind ||
    (chosen && chosen.quality) ||
    (known
      ? /^(video|audio)\//.test(known.type)
      : MEDIA_EXT.test(safePath(baseUrl) || baseUrl) || HLS_EXT.test(safePath(baseUrl) || baseUrl) || DASH_EXT.test(safePath(baseUrl) || baseUrl));
  if (!isMedia) return { ok: false, outcome: "failed", reason: "not_media" };
  const isStream =
    !isPageKind &&
    ((known && (known.type === "video/hls" || known.type === "video/dash")) ||
      (chosen && chosen.media && (chosen.media.kind === "hls" || chosen.media.kind === "dash")) ||
      HLS_EXT.test(safePath(baseUrl) || baseUrl) ||
      DASH_EXT.test(safePath(baseUrl) || baseUrl));
  const mime = !isStream && !isPageKind && known && known.type.includes("/") && !known.type.endsWith("/") ? known.type : null;
  const fileName = (chosen && chosen.name) || (isStream && known && known.name ? known.name : null);
  const exactSize =
    !isStream && !isPageKind && chosen && !chosen.approx && chosen.size > 0
      ? chosen.size
      : !isStream && !isPageKind && known && RDMMedia.stripFragment(known.url) === baseUrl && known.size > 0
        ? known.size
        : null;
  // (the size of a video from a page is close, not exact; the question shows it)
  const aboutSize = isPageKind && chosen && chosen.size > 0 ? chosen.size : null;

  const storeId = await storeIdForTab(tabId, incognito);
  // Build CONTRACT.md media descriptor when supported (or when features haven't ruled it out).
  let mediaPayload = null;
  if (!rdmFeaturesKnown || rdmFeatures.has("media") || isPageKind) {
    if (chosen && chosen.media) {
      mediaPayload = { ...chosen.media };
    } else if (known && (known.manifest || known.type === "video/hls" || known.type === "video/dash")) {
      mediaPayload = {
        kind: known.type === "video/dash" ? "dash" : known.type === "video/hls" ? "hls" : "direct",
        video: null,
        audio: null,
        audio_only: !!known.audioOnly,
        height: known.height || 0,
        format: known.format || (known.type === "video/dash" ? "DASH" : known.type === "video/hls" ? "HLS" : ""),
        title: (chosen && chosen.name) || known.name || "",
      };
    }
    if (mediaPayload) {
      if (!mediaPayload.manifest && known && known.manifest) {
        mediaPayload.manifest = known.manifest.slice(0, 512 * 1024);
      }
      // Some hosts (Dailymotion) hand the list of qualities only to a real browser and answer 403 to every other
      // program: RDM gets the text we can read here and fetches only the video itself.
      if (!mediaPayload.manifest && (mediaPayload.kind === "hls" || mediaPayload.kind === "dash")) {
        const listUrl = RDMMedia.stripFragment((chosen && chosen.masterUrl) || (known && known.url) || baseUrl);
        const text = await fetchText(listUrl, {
          tabId,
          frameId: (known && known.frameId) || 0,
          referrer: (known && known.frameUrl) || pageUrl,
          incognito,
        }).catch(() => "");
        if (text && text.length <= 512 * 1024 && /^\ufeff?\s*(?:#EXTM3U|<)/.test(text)) mediaPayload.manifest = text;
      }
      if (mediaPayload.audio_url && (!mediaPayload.audio_headers || !mediaPayload.audio_headers.length)) {
        const aSeen = recall(mediaPayload.audio_url, incognito);
        if (aSeen && aSeen.headers.length) mediaPayload.audio_headers = aSeen.headers.slice();
      }
    }
  }
  // Per CONTRACT.md: for HLS/DASH, item.url is the master/manifest URL when structured media is used (fragments still work).
  const sendUrl =
    isStream && chosen && chosen.masterUrl && mediaPayload && !/#rdm-(?:video|audio|hls-)/i.test(url)
      ? chosen.masterUrl
      : url;

  const item = await toItem({
    url: sendUrl,
    fileName,
    referrer: (known && known.frameUrl) || pageUrl,
    sourceUrl: (chosen && chosen.sourceUrl) || (known && known.url),
    storeId,
    incognito,
    mime,
    size: exactSize,
    media: mediaPayload,
  });
  return offer(item, {
    size: exactSize || aboutSize,
    mime,
    ask: true,
    source: "media",
  });
}

// Reads a manifest using the owning frame first (inheriting page Referer/Origin/cookies),
// falling back to SW fetch with temporary DNR Referer/Origin + Authorization headers (F-05).
const manifestCache = new Map(); // url -> { text, at }
const manifestInflight = new Map(); // url -> Promise<string>
const MANIFEST_TTL = 30 * 1000;
const MANIFEST_MAX = 50;
let dnrRuleSeq = 20000;

function fetchText(url, { timeoutMs = 5000, tabId = null, frameId = 0, referrer = null, incognito = false } = {}) {
  const cacheKey = `${incognito ? "inc:" : ""}${tabId ?? "sw"}:${frameId}:${url}`;
  const cached = manifestCache.get(cacheKey) || (!incognito ? manifestCache.get(url) : null);
  if (cached && Date.now() - cached.at < MANIFEST_TTL) {
    return Promise.resolve(cached.text);
  }
  const existing = manifestInflight.get(cacheKey);
  if (existing) return existing;

  const p = (async () => {
    // 1) Try reading inside the owning frame so browser sends exact page Referer, Origin, and cookie store.
    if (tabId != null && tabId >= 0 && chrome.tabs?.sendMessage) {
      try {
        const fr = await chrome.tabs.sendMessage(tabId, { type: "fetch-manifest", url, timeoutMs }, { frameId: frameId || 0 });
        if (fr && fr.ok && typeof fr.text === "string" && fr.text.length) {
          const clipped = fr.text.slice(0, 4 * 1024 * 1024);
          manifestCache.delete(cacheKey);
          manifestCache.set(cacheKey, { text: clipped, at: Date.now() });
          if (manifestCache.size > MANIFEST_MAX) manifestCache.delete(manifestCache.keys().next().value);
          return clipped;
        }
      } catch {}
    }

    // Never fall back to SW fetch with Normal-profile cookies for Incognito tabs.
    if (incognito) {
      manifestInflight.delete(cacheKey);
      throw new Error("cannot fetch incognito manifest outside frame");
    }

    // 2) Fallback: Service Worker fetch with captured Referer/Origin via session DNR rule + Authorization header.
    const seen = recall(url, false);
    const auth = seen && seen.headers.find(([k]) => k.toLowerCase() === "authorization");
    const refHdr = (seen && seen.headers.find(([k]) => k.toLowerCase() === "referer")?.[1]) || referrer;
    const origHdr = seen && seen.headers.find(([k]) => k.toLowerCase() === "origin")?.[1];
    const modHeaders = [];
    if (refHdr) modHeaders.push({ header: "Referer", operation: "set", value: refHdr });
    if (origHdr) modHeaders.push({ header: "Origin", operation: "set", value: origHdr });

    let ruleId = 0;
    if (modHeaders.length && chrome.declarativeNetRequest?.updateSessionRules) {
      ruleId = dnrRuleSeq++;
      if (dnrRuleSeq > 95000) dnrRuleSeq = 20000;
      try {
        await chrome.declarativeNetRequest.updateSessionRules({
          addRules: [
            {
              id: ruleId,
              priority: 1,
              action: { type: "modifyHeaders", requestHeaders: modHeaders },
              condition: { urlFilter: RDMMedia.stripFragment(url), resourceTypes: ["xmlhttprequest", "other"] },
            },
          ],
        });
      } catch {
        ruleId = 0;
      }
    }

    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), timeoutMs);
    try {
      const headers = auth ? { Authorization: auth[1] } : undefined;
      const r = await fetch(url, { credentials: "include", headers, signal: ctl.signal });
      if (!r.ok) throw new Error("HTTP " + r.status);
      const text = await r.text();
      const clipped = text.length > 4 * 1024 * 1024 ? text.slice(0, 4 * 1024 * 1024) : text;
      manifestCache.delete(cacheKey);
      manifestCache.set(cacheKey, { text: clipped, at: Date.now() });
      if (manifestCache.size > MANIFEST_MAX) manifestCache.delete(manifestCache.keys().next().value);
      return clipped;
    } finally {
      clearTimeout(timer);
      manifestInflight.delete(cacheKey);
      if (ruleId && chrome.declarativeNetRequest?.updateSessionRules) {
        chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: [ruleId] }).catch(() => {});
      }
    }
  })();
  manifestInflight.set(cacheKey, p);
  return p;
}

// ───── Right-click menu, all-frame links, batch splitting & chrome://downloads transfer ─────

function createMenus() {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "rdm-link",
      title: chrome.i18n.getMessage("menuDownload"),
      contexts: ["link", "video", "audio", "image"],
    });
    chrome.contextMenus.create({
      id: "rdm-selected",
      title: chrome.i18n.getMessage("menuDownloadSelected") || chrome.i18n.getMessage("menuDownloadAll"),
      contexts: ["selection"],
    });
    chrome.contextMenus.create({
      id: "rdm-all",
      title: chrome.i18n.getMessage("menuDownloadAll"),
      contexts: ["page", "frame"],
    });
    try {
      chrome.contextMenus.create({
        id: "rdm-transfer",
        title: chrome.i18n.getMessage("menuTransferDownload") || chrome.i18n.getMessage("menuDownload"),
        contexts: ["link"],
        // each browser knows only its own scheme; the other one makes the whole entry fail
        documentUrlPatterns: [/\bEdg\//.test(navigator.userAgent) ? "edge://downloads/*" : "chrome://downloads/*"],
      }, () => void chrome.runtime.lastError);
    } catch {}
  });
}

function showTabToast(tabId, text, kind = "info") {
  if (tabId == null || tabId < 0 || !text || !chrome.tabs?.sendMessage) return;
  chrome.tabs.sendMessage(tabId, { type: "toast", text, kind }, { frameId: 0 }).catch(() => {});
}

// Items for a batch of rich links ({ url, download, page } or string URL):
// cookies read once per site in the tab's cookie store, each link keeps its own frame referrer & download name.
async function itemsFor(links, fallbackPageUrl, storeId = undefined, incognito = false) {
  await hydrateSession();
  await proxyReady;
  const cookies = new Map();
  const out = [];
  for (const raw of links) {
    const url = typeof raw === "string" ? raw : raw && raw.url;
    if (!url || !/^https?:/i.test(url)) continue;
    let origin = "";
    try {
      origin = new URL(url).origin;
    } catch {
      continue;
    }
    if (!cookies.has(origin)) cookies.set(origin, await cookieHeader(url, storeId, incognito));
    const headers = [["User-Agent", navigator.userAgent]];
    if (cookies.get(origin)) headers.push(["Cookie", cookies.get(origin)]);
    const ref = (typeof raw === "object" && raw.page && /^https?:/i.test(raw.page) ? raw.page : null) ||
      (/^https?:/i.test(fallbackPageUrl || "") ? fallbackPageUrl : null);
    const fileName = typeof raw === "object" && raw.download ? String(raw.download).slice(0, 200) : null;
    const item = { url, file_name: fileName, referrer: ref, headers, method: "GET", has_body: false };
    if (hasFeature("proxy")) {
      const px = proxyForUrl(url);
      if (px) item.proxy = px;
    }
    out.push(item);
  }
  return out;
}

// Split large batches so every native message stays safely under the 1 MB browser->host pipe limit (F-16, CONTRACT.md).
const MAX_BATCH_BYTES = 880 * 1024;
const MAX_BATCH_ITEMS = 200;

async function sendBatchedAdd(items) {
  if (!items.length) return { ok: false, reason: "no_links" };
  const chunks = [];
  let cur = [];
  let curBytes = 128;
  for (const it of items) {
    const est = JSON.stringify(it).length + 2;
    if (cur.length >= MAX_BATCH_ITEMS || (cur.length > 0 && curBytes + est > MAX_BATCH_BYTES)) {
      chunks.push(cur);
      cur = [];
      curBytes = 128;
    }
    cur.push(it);
    curBytes += est;
  }
  if (cur.length) chunks.push(cur);

  let lastReply = { ok: false, reason: "no_links" };
  for (const chunk of chunks) {
    lastReply = await nativeCall({ v: PROTOCOL, type: "add", items: chunk, ask: true, source: "link" }, OFFER_WAIT + START_SLACK);
    if (!lastReply || !lastReply.ok) return lastReply;
  }
  return lastReply;
}

// Collect links across ALL frames in the tab (P18).
async function collectAllFrameLinks(tab, selection) {
  let frameIds = [0];
  if (chrome.webNavigation?.getAllFrames) {
    try {
      const frames = await chrome.webNavigation.getAllFrames({ tabId: tab.id });
      if (Array.isArray(frames) && frames.length) {
        frameIds = frames.map((f) => f.frameId);
      }
    } catch {}
  }
  let anyResponded = false;
  const dedup = new Map();
  await Promise.allSettled(
    frameIds.map(async (fid) => {
      try {
        const r = await chrome.tabs.sendMessage(tab.id, { type: "links", selection }, { frameId: fid });
        if (!r) return;
        anyResponded = true;
        const list = Array.isArray(r.items) ? r.items : (r.links || []).map((u) => ({ url: u, page: r.page || tab.url }));
        for (const entry of list) {
          const u = typeof entry === "string" ? entry : entry.url;
          if (!u || dedup.has(u)) continue;
          dedup.set(u, typeof entry === "string" ? { url: u, page: r.page || tab.url } : entry);
        }
      } catch {}
    })
  );
  if (!anyResponded) return { error: "no_page", items: [] };
  return { error: "", items: Array.from(dedup.values()) };
}

// "Download all / selected links with RDM": collects across all frames, splits large batches, opens RDM's Add window.
async function downloadAll(tab, selection) {
  if (!tab || tab.id == null) return { ok: false, reason: "no_page" };
  const collected = await collectAllFrameLinks(tab, selection);
  if (collected.error) return { ok: false, reason: collected.error };
  if (!collected.items.length) return { ok: false, reason: "no_links" };
  const storeId = await storeIdForTab(tab.id, !!tab.incognito);
  const items = await itemsFor(collected.items, tab.url, storeId, !!tab.incognito);
  if (!items.length) return { ok: false, reason: "no_links" };
  return sendBatchedAdd(items);
}

// Transfer a download from chrome://downloads or edge://downloads to RDM (P20).
async function transferFromDownloadsPage(info, tab) {
  const targetUrl = info.linkUrl || "";
  if (!/^https?:/i.test(targetUrl)) return { ok: false, reason: "no_direct_link" };
  const all = (await chrome.downloads.search({}).catch(() => [])) || [];
  const match = all.find((d) => d.finalUrl === targetUrl || d.url === targetUrl) || null;
  const url = (match && (match.finalUrl || match.url)) || targetUrl;
  const ref = (match && match.referrer) || null;
  const fileName = match && match.filename ? baseName(match.filename) : null;
  const incognito = !!(match ? match.incognito : tab && tab.incognito);
  const storeId = await storeIdForTab(tab ? tab.id : -1, incognito);
  const item = await toItem({
    url: (match && match.url) || url,
    finalUrl: url,
    fileName,
    referrer: ref,
    storeId,
    incognito,
    mime: (match && match.mime) || null,
    size: match && match.totalBytes > 0 ? match.totalBytes : null,
  });
  const reply = await offer(item, { ask: true, source: "link" });
  if (reply.taken && match && match.state !== "complete") {
    await dropBrowserCopy(match.id);
  }
  return reply;
}

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  const tabId = tab && tab.id != null ? tab.id : -1;
  const tMsg = (k) => chrome.i18n.getMessage(k) || k;

  if (info.menuItemId === "rdm-transfer") {
    await transferFromDownloadsPage(info, tab);
    return;
  }
  if (info.menuItemId === "rdm-all" || info.menuItemId === "rdm-selected") {
    const r = await downloadAll(tab, info.menuItemId === "rdm-selected" || !!info.selectionText);
    if (r && r.ok) showTabToast(tabId, tMsg("sent"), "ok");
    else if (r && r.outcome === "declined" && /^(user|cancelled)$/.test(r.reason)) showTabToast(tabId, tMsg("cancelled"), "info");
    else showTabToast(tabId, tMsg(RDMMedia.errorKey(r)), "err");
    return;
  }

  let url = info.linkUrl || info.srcUrl;
  const ref = (info.frameUrl && /^https?:/i.test(info.frameUrl) ? info.frameUrl : null) || info.pageUrl;
  // Fall back to tab/frame captured media when right-clicking a blob: video/audio player (F-15).
  if ((!url || !/^https?:/i.test(url)) && (info.mediaType === "video" || info.mediaType === "audio") && tabId >= 0) {
    const list = (await mediaFor(tabId)).filter((m) => !m.unsupported);
    const same = list.find((m) => (m.frameId ?? 0) === (info.frameId ?? 0));
    const pick = same || list[0];
    if (pick) url = pick.url;
  }
  if (!url || !/^https?:/i.test(url)) {
    showTabToast(tabId, tMsg("noDirectLink"), "err");
    return;
  }
  // Query owning frame for <a download> filename hint (P13).
  let fileName = null;
  if (tabId >= 0 && chrome.tabs?.sendMessage) {
    try {
      const hint = await chrome.tabs.sendMessage(tabId, { type: "context-hint", url }, { frameId: info.frameId ?? 0 });
      if (hint && hint.download) fileName = hint.download;
    } catch {}
  }
  const incognito = !!(tab && tab.incognito);
  const storeId = await storeIdForTab(tabId, incognito);
  const r = await offer(await toItem({ url, fileName, referrer: ref, storeId, incognito }), { ask: true, source: "link" });
  if (r && r.taken) showTabToast(tabId, tMsg("sent"), "ok");
  else if (r && r.outcome === "declined" && /^(user|cancelled)$/.test(r.reason)) showTabToast(tabId, tMsg("cancelled"), "info");
  else showTabToast(tabId, tMsg(RDMMedia.errorKey(r)), "err");
});
async function injectExistingTabs() {
  if (!chrome.scripting?.executeScript || !chrome.tabs?.query) return;
  const tabs = await chrome.tabs.query({ url: ["http://*/*", "https://*/*"] }).catch(() => []);
  for (const tab of tabs) {
    if (!tab || tab.id == null || tab.discarded) continue;
    chrome.scripting
      .executeScript({
        target: { tabId: tab.id, allFrames: true },
        files: ["page-hook.js"],
        world: "MAIN",
        injectImmediately: true,
      })
      .catch(() => {});
    chrome.scripting
      .executeScript({
        target: { tabId: tab.id, allFrames: true },
        files: ["media.js", "sites.js", "tint.js", "content.js"],
        injectImmediately: true,
      })
      .catch(() => {});
  }
}

chrome.runtime.onInstalled.addListener(async (details) => {
  createMenus();
  injectExistingTabs();
  // Open the small setup page on first install ONLY when something is missing (F-28, P27).
  if (details && details.reason === "install") {
    const s = await RDM.load().catch(() => RDM.DEFAULTS);
    if (s.hideWelcome) return;
    const r = await ping();
    if (!r || !r.ok) {
      const reason = r && (r.missing || r.reason === "missing" || r.reason === "rdm_missing")
        ? "missing"
        : r && (r.reason === "protocol" || r.reason === "old_version")
          ? "old_version"
          : r && r.reason === "forbidden"
            ? "forbidden"
            : "";
      if (reason && chrome.tabs?.create) {
        chrome.tabs.create({ url: chrome.runtime.getURL(`welcome.html?reason=${reason}`) }).catch(() => {});
      }
    }
  }
});
chrome.runtime.onStartup?.addListener(() => {
  createMenus();
  injectExistingTabs();
});

const readAhead = new Map(); // pages whose qualities were read ahead of a click -> when

// ───── Messages from the popup and pages ─────

chrome.runtime.onMessage.addListener((msg, sender, respond) => {
  // Only our own pages and content scripts.
  if (sender.id !== chrome.runtime.id) return false;
  (async () => {
    switch (msg && msg.type) {
      // A page shows our button: is the colour still the one of RDM? Never starts RDM.
      case "accent":
        if (Date.now() - pingedAt > 20000) await ping();
        return { ok: true };
      case "status":
        return ping();
      case "show":
        return show();
      case "media": {
        const tabId = msg.tabId ?? sender.tab?.id;
        const list = tabId == null ? [] : await mediaFor(tabId);
        const frameId = sender.frameId ?? 0;
        return {
          media: list.map((m) => ({ ...m, sameFrame: (m.frameId ?? 0) === frameId })),
          frameId,
        };
      }
      case "hook-manifest":
        if (sender.tab && msg.text && /^https?:/i.test(msg.url || sender.url || "")) {
          const isDash = msg.format === "dash";
          const url = /^https?:/i.test(msg.url || "") ? msg.url : sender.url || sender.tab.url;
          await addMedia(sender.tab.id, {
            url,
            type: isDash ? "video/dash" : "video/hls",
            format: isDash ? "DASH" : "HLS",
            size: 0,
            frameId: sender.frameId ?? 0,
            frameUrl: sender.url || sender.tab.url || "",
            manifest: String(msg.text).slice(0, 512 * 1024),
            mediaId: msg.mediaId || "",
            blobUrl: msg.blobUrl || "",
            name: RDMMedia.cleanTitle(msg.title || sender.tab.title || "") || nameFromUrl(url),
          });
        }
        return { ok: true };
      case "page-media":
        if (sender.tab) {
          for (const m of (msg.items || []).slice(0, MAX_MEDIA)) {
            if (/^https?:/i.test(m.url || "")) {
              const type = DASH_EXT.test(m.url)
                ? "video/dash"
                : HLS_EXT.test(m.url)
                  ? "video/hls"
                  : m.type === "audio/"
                    ? "audio/"
                    : "video/";
              await addMedia(sender.tab.id, {
                url: m.url,
                type,
                format: m.format || (type === "video/dash" ? "DASH" : type === "video/hls" ? "HLS" : RDMMedia.formatFromMimeOrUrl(type, m.url)),
                size: m.size || 0,
                height: Math.max(0, parseInt(m.height, 10) || 0) || RDMMedia.heightFromUrl(m.url),
                bitrate: m.bitrate || 0,
                audioOnly: m.audioOnly ?? type === "audio/",
                videoOnly: !!m.videoOnly,
                audioUrl: m.audioUrl || null,
                mediaId: m.mediaId || "",
                manifest: m.manifest ? String(m.manifest).slice(0, 512 * 1024) : undefined,
                unsupported: m.unsupported || "",
                frameId: sender.frameId ?? 0,
                frameUrl: sender.url || sender.tab.url || "",
                name: String(m.name || "").slice(0, 300),
              });
            }
          }
        }
        return { ok: true };
      case "offer-media": {
        // From the player button (sender.tab) or the popup (msg.tabId).
        const tabId = sender.tab ? sender.tab.id : msg.tabId;
        const pageUrl =
          (sender.url && /^https?:/i.test(sender.url) ? sender.url : null) ||
          (sender.tab ? sender.tab.url : msg.pageUrl);
        const incognito = !!(sender.tab ? sender.tab.incognito : msg.incognito);
        const chosen = msg.quality
          ? {
              quality: true,
              name: String(msg.name || "").slice(0, 200) || null,
              sourceUrl: typeof msg.sourceUrl === "string" ? msg.sourceUrl : null,
              masterUrl: typeof msg.masterUrl === "string" ? msg.masterUrl : null,
              size: Number(msg.size) || 0,
              approx: !!msg.approx,
              media: msg.media || null,
            }
          : null;
        return offerMedia(tabId, msg.url, pageUrl, chosen, incognito);
      }
      case "formats": {
        const url = msg.url;
        if (!/^https?:/i.test(url || "")) return { ok: false, reason: "invalid" };
        if (msg.prefetch) {
          if (rdmFeaturesKnown && !rdmFeatures.has("prefetch")) return { ok: false, reason: "old_version" };
          if (!msg.now) {
            // ahead of a click: seldom, once per video, and never by starting RDM
            const now = Date.now();
            for (const [u, at] of readAhead) if (now - at > 30 * 60 * 1000) readAhead.delete(u);
            const lately = [...readAhead.values()].filter((at) => now - at < 10 * 60 * 1000).length;
            if (readAhead.has(url) || lately >= 10) return { ok: false, reason: "busy" };
            if (!rdmRunning) {
              const p = await ping();
              if (!p || !p.ok) return { ok: false, reason: "not_running" };
            }
            readAhead.set(url, now);
          }
        }
        if (rdmFeaturesKnown && !rdmFeatures.has("formats")) {
          return { ok: false, outcome: "failed", reason: "old_version" };
        }
        const tabId = msg.tabId ?? sender.tab?.id ?? null;
        const incognito = !!(sender.tab ? sender.tab.incognito : msg.incognito);
        const storeId = await storeIdForTab(tabId, incognito);
        const pageUrl = (sender.url && /^https?:/i.test(sender.url) ? sender.url : null) || sender.tab?.url || msg.pageUrl || url;
        const item = await toItem({
          url,
          referrer: pageUrl,
          storeId,
          incognito,
          media: {
            kind: "page",
            video: null,
            audio: null,
            audio_only: false,
            height: 0,
            format: "",
            title: RDMMedia.cleanTitle(msg.title || sender.tab?.title || ""),
          },
        });
        if (msg.prefetch) return nativeCall({ v: PROTOCOL, type: "formats", item, prefetch: true }, 10000 + START_SLACK);
        return nativeCall({ v: PROTOCOL, type: "formats", item }, 60000 + START_SLACK);
      }
      case "component": {
        const action = msg.action === "install" ? "install" : "status";
        if (rdmFeaturesKnown && !rdmFeatures.has("component")) {
          return { ok: false, outcome: "failed", reason: "old_version" };
        }
        return nativeCall({ v: PROTOCOL, type: "component", action }, (action === "install" ? 120000 : 5000) + START_SLACK);
      }
      case "qualities": {
        const e = msg.entry || {};
        if (!/^https?:/i.test(e.url || "") && !e.manifest) return { qualities: [] };
        const tabId = msg.tabId ?? sender.tab?.id ?? null;
        const frameId = e.frameId ?? sender.frameId ?? 0;
        const incognito = !!(sender.tab ? sender.tab.incognito : msg.incognito);
        const referrer = e.frameUrl || (sender.url && /^https?:/i.test(sender.url) ? sender.url : null) || sender.tab?.url || null;
        try {
          return await RDMMedia.inspectEntry(e, (u, o) => fetchText(u, { ...(o || {}), tabId, frameId, referrer, incognito }));
        } catch (err) {
          return { qualities: [], error: String((err && err.message) || err) };
        }
      }
      case "skip":
        if (/^https?:/i.test(msg.url || "")) {
          skipped.set(msg.url, Date.now());
          flushSession();
        }
        return { ok: true };
      case "tab-state": {
        await hydrateSession();
        await settingsReady;
        const tabId = msg.tabId ?? sender.tab?.id;
        const url = msg.url || sender.tab?.url || "";
        let host = "";
        try {
          if (/^https?:/i.test(url)) host = new URL(url).hostname.toLowerCase();
        } catch {}
        const sites = RDM.parseSites(cachedSettings.excludeSites);
        return {
          paused: tabId != null && tabDisabled.has(tabId),
          excluded: !!(host && RDM.siteExcluded(url, sites)),
          host,
        };
      }
      case "tab-pause": {
        await hydrateSession();
        const tabId = msg.tabId ?? sender.tab?.id;
        if (tabId == null || tabId < 0) return { ok: false };
        let host = "";
        try {
          if (/^https?:/i.test(msg.url || "")) host = new URL(msg.url).hostname.toLowerCase();
        } catch {}
        if (msg.paused) tabDisabled.set(tabId, host || "*");
        else tabDisabled.delete(tabId);
        flushSession();
        const list = await mediaFor(tabId);
        updateBadge(tabId, list.filter((m) => !m.unsupported).length);
        return { ok: true, paused: tabDisabled.has(tabId) };
      }
      case "exclude-site": {
        await settingsReady;
        const rawHost = String(msg.host || "").trim().toLowerCase();
        if (!rawHost || !rawHost.includes(".")) return { ok: false };
        const list = RDM.parseSites(cachedSettings.excludeSites);
        if (!list.includes(rawHost)) {
          const next = (cachedSettings.excludeSites ? cachedSettings.excludeSites.trimEnd() + "\n" : "") + rawHost;
          await chrome.storage.local.set({ excludeSites: next });
        }
        return { ok: true, host: rawHost };
      }
      case "button-site": {
        await settingsReady;
        const h = String(msg.host || "").trim().toLowerCase().replace(/^www\./, "");
        if (!h) return { ok: false };
        const cur = String((await chrome.storage.local.get({ hideButtonSites: "" })).hideButtonSites || "").split(/[\s,]+/).filter(Boolean);
        const covers = (x) => h === x || h.endsWith("." + x);
        if (msg.off === undefined) return { ok: true, off: cur.some(covers) };
        const next = msg.off ? (cur.some(covers) ? cur : [...cur, h]) : cur.filter((x) => !covers(x));
        await chrome.storage.local.set({ hideButtonSites: next.join("\n") });
        return { ok: true, off: !!msg.off };
      }
      case "mod-keys":
        modKeys.prevent = !!msg.prevent;
        modKeys.force = !!msg.force;
        modKeys.at = Date.now();
        return { ok: true };
      case "link-click":
        if (/^https?:/i.test(msg.url || "")) {
          clickHints.set(msg.url, {
            download: typeof msg.download === "string" ? msg.download.slice(0, 200) : "",
            text: typeof msg.text === "string" ? msg.text.slice(0, 140) : "",
            force: !!msg.force,
            prevent: !!msg.prevent,
            at: Date.now(),
          });
        }
        return { ok: true };
      case "download-all": {
        const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
        return downloadAll(tab, false);
      }
      case "links-marked": {
        // ahead of the click on the card: RDM asks the servers for names and sizes (it is not started for that)
        const files = (msg.items || []).filter((x) => RDMMedia.isFileLink(x && x.url)).slice(0, 120);
        if (!files.length || (rdmFeaturesKnown && !rdmFeatures.has("warm"))) return { ok: false };
        if (!rdmRunning) {
          const p = await ping();
          if (!p || !p.ok || !rdmFeatures.has("warm")) return { ok: false };
        }
        const incognito = !!(sender.tab && sender.tab.incognito);
        const storeId = await storeIdForTab(sender.tab ? sender.tab.id : -1, incognito);
        const items = await itemsFor(files, msg.page || sender.tab?.url || "", storeId, incognito);
        if (!items.length || JSON.stringify(items).length > MAX_BATCH_BYTES) return { ok: false };
        return nativeCall({ v: PROTOCOL, type: "warm", items }, 10000 + START_SLACK);
      }
      case "download-links-batch": {
        const tabId = sender.tab ? sender.tab.id : -1;
        const incognito = !!(sender.tab && sender.tab.incognito);
        const storeId = await storeIdForTab(tabId, incognito);
        const items = await itemsFor(msg.items || [], msg.page || sender.tab?.url || "", storeId, incognito);
        return sendBatchedAdd(items);
      }
      default:
        return { ok: false, error: "unknown message" };
    }
  })().then(respond, (e) => respond({ ok: false, outcome: "failed", reason: "error", error: String(e) }));
  return true;
});
