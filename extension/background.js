// RDM extension: hands browser downloads and page media to the RDM app.
// Chrome and Edge MV3 service worker.
//
// Hand-over is two steps. The browser's download is paused and offered to
// RDM. Only the answer "taken" cancels it; "declined", "failed", a timeout or
// a missing RDM resume it, so the file is never lost. POST downloads are not
// offered at all.

if (typeof importScripts === "function" && !globalThis.RDM) importScripts("settings.js", "media.js");

const HOST = "org.rdm.host";
const PROTOCOL = 1;
// Long enough for the user to answer RDM's Add window.
const OFFER_WAIT = 120000;
// The host may have to start RDM first (up to 15 s).
const START_SLACK = 20000;
const MAX_MEDIA = 40;

// ───── Talking to RDM ─────

// One request over a native port. A port (unlike sendNativeMessage) keeps
// the service worker alive while RDM's Add window waits for the user.
function nativeCall(message, waitMs) {
  return new Promise((resolve) => {
    let port = null;
    let done = false;
    let timer = 0;
    const finish = (reply) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      try {
        port && port.disconnect();
      } catch {}
      resolve(reply || {});
    };
    try {
      port = chrome.runtime.connectNative(HOST);
    } catch (e) {
      return finish(missing(e));
    }
    port.onMessage.addListener((m) => finish(m));
    port.onDisconnect.addListener(() => {
      const err = chrome.runtime.lastError;
      finish(
        err && /not found|no such native|not registered|forbidden/i.test(err.message || "")
          ? missing(err)
          : {
              ok: false,
              outcome: "failed",
              reason: "error",
              error: String((err && err.message) || "the RDM bridge stopped"),
            }
      );
    });
    timer = setTimeout(() => finish({ ok: false, outcome: "declined", reason: "timeout" }), waitMs + 2000);
    try {
      port.postMessage(message);
    } catch (e) {
      finish(missing(e));
    }
  });
}

function missing(e) {
  return { ok: false, outcome: "failed", reason: "rdm_missing", missing: true, error: String((e && e.message) || e) };
}

const ping = () => nativeCall({ v: PROTOCOL, type: "ping" }, 3000 + START_SLACK);
const show = () => nativeCall({ v: PROTOCOL, type: "show" }, 5000 + START_SLACK);

// Only "taken" means RDM has it.
const isTaken = (r) => !!(r && r.ok && r.outcome === "taken");

async function offer(item, { size = null, mime = null, ask = false, source = "other" } = {}) {
  const msg = { v: PROTOCOL, type: "offer", item, size: size > 0 ? size : null, mime: mime || null, ask, source, wait_ms: OFFER_WAIT };
  const reply = await nativeCall(msg, OFFER_WAIT + START_SLACK);
  return { ...reply, taken: isTaken(reply) };
}

// ───── The browser's real request headers ─────

// Headers only the HTTP client may set; never replayed (same list as rdm-ipc).
const NOT_REPLAYED = new Set([
  "host", "connection", "keep-alive", "content-length", "content-type", "transfer-encoding", "te", "trailer",
  "upgrade", "expect", "range", "if-range", "if-match", "if-none-match", "if-modified-since",
  "if-unmodified-since", "accept-encoding", "priority", "proxy-authorization", "proxy-connection",
  "cache-control", "pragma",
]);
const CAPTURE_MAX = 300;
const CAPTURE_TTL = 5 * 60 * 1000;
// url -> { method, headers, at }. Memory only, never stored.
const captured = new Map();

function remember(url, entry) {
  const key = RDMMedia.stripFragment(url);
  captured.delete(key);
  captured.set(key, entry);
  if (captured.size > CAPTURE_MAX) captured.delete(captured.keys().next().value);
}

function recall(url) {
  const key = url && RDMMedia.stripFragment(url);
  const e = key && captured.get(key);
  return e && Date.now() - e.at < CAPTURE_TTL ? e : null;
}

const extraHeaders = chrome.webRequest.OnSendHeadersOptions?.EXTRA_HEADERS;
chrome.webRequest.onSendHeaders.addListener(
  (d) => {
    if (!/^https?:/i.test(d.url)) return;
    const headers = [];
    for (const h of d.requestHeaders || []) {
      const name = h.name || "";
      if (typeof h.value !== "string" || NOT_REPLAYED.has(name.toLowerCase()) || name.startsWith(":")) continue;
      if (name.toLowerCase().startsWith("proxy-")) continue;
      headers.push([name, h.value]);
    }
    const entry = { method: (d.method || "GET").toUpperCase(), headers, at: Date.now() };
    remember(d.url, entry);
    // Also index YouTube videoplayback under its normalized (range-stripped) URL so recall finds its headers.
    const yt = RDMMedia.parseYouTubeUrl(d.url);
    if (yt && !yt.unsupported && yt.url !== d.url) remember(yt.url, entry);
  },
  { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame", "media", "object", "xmlhttprequest", "other"] },
  extraHeaders ? ["requestHeaders", extraHeaders] : ["requestHeaders"]
);

async function cookieHeader(url) {
  try {
    const cookies = await chrome.cookies.getAll({ url: RDMMedia.stripFragment(url) });
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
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
async function toItem({ url, finalUrl, fileName, referrer, sourceUrl }) {
  const baseUrl = RDMMedia.stripFragment(url);
  let seen = recall(baseUrl);
  if (!seen && sourceUrl && sameOrigin(baseUrl, sourceUrl)) {
    seen = recall(sourceUrl);
  }
  const headers = seen ? seen.headers.slice() : [];
  const has = (n) => headers.some(([k]) => k.toLowerCase() === n);
  if (!has("user-agent")) headers.push(["User-Agent", navigator.userAgent]);
  if (!has("cookie")) {
    const cookie = await cookieHeader(baseUrl);
    if (cookie) headers.push(["Cookie", cookie]);
  }
  const method = seen ? seen.method : "GET";
  return {
    url,
    final_url: finalUrl && finalUrl !== url ? finalUrl : null,
    file_name: fileName || null,
    referrer: referrer && /^https?:/i.test(referrer) ? referrer : null,
    headers,
    method,
    has_body: !/^(GET|HEAD)$/.test(method),
  };
}

// ───── Browser downloads ─────

const baseName = (path) => (path ? path.split(/[\\/]/).pop() : "");
// Downloads this extension restarted itself; never catch them again.
const restarted = new Map();
// Links the user Alt+clicked: the browser keeps those downloads (IDM's convention).
const skipped = new Map();
const SKIP_FOR = 15000;
const RESTART_TTL = 60000;

function isSkipped(item) {
  const now = Date.now();
  for (const [u, at] of skipped) if (now - at > SKIP_FOR) skipped.delete(u);
  return [item.url, item.finalUrl].some((u) => u && skipped.has(u));
}

function sweepRestarted() {
  const now = Date.now();
  for (const [u, at] of restarted) if (now - at > RESTART_TTL) restarted.delete(u);
}

// Why a download stays in the browser, or "" to offer it.
function keepReason(item, s, method) {
  const url = item.finalUrl || item.url;
  if (!s.catchDownloads) return "off";
  if (!/^https?:/i.test(item.url) || item.incognito) return "scheme";
  if (item.state && item.state !== "in_progress") return "state";
  if (method && method !== "GET") return "post";
  const sites = RDM.parseSites(s.excludeSites);
  if (RDM.siteExcluded(url, sites) || (item.referrer && RDM.siteExcluded(item.referrer, sites))) return "site";
  const size = item.totalBytes > 0 ? item.totalBytes : item.fileSize > 0 ? item.fileSize : 0;
  const min = (RDM.parseSize(s.minSizeMB) ?? RDM.DEFAULTS.minSizeMB) * 1024 * 1024;
  if (size && size < min) return "small";
  const types = RDM.parseTypes(s.fileTypes);
  if (types.size) {
    const ext = RDM.extOf(baseName(item.filename)) || RDM.extOf(safePath(url));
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

async function giveBack(item) {
  try {
    await chrome.downloads.resume(item.id);
    return;
  } catch {}
  // The server dropped the paused connection and the browser can't resume:
  // start it again in the browser (GET only; POST is never paused).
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

chrome.downloads.onCreated.addListener(async (item) => {
  sweepRestarted();
  const at = restarted.get(item.url);
  if (at) {
    restarted.delete(item.url);
    if (Date.now() - at < 30000) return;
  }
  const s = await RDM.load();
  const seen = recall(item.url);
  if (isSkipped(item) || keepReason(item, s, seen && seen.method)) return;

  // Hold the browser's copy while RDM decides.
  try {
    await chrome.downloads.pause(item.id);
  } catch {
    return; // already finished or not pausable: the browser keeps it
  }
  const url = item.finalUrl || item.url;
  const result = await offer(
    await toItem({ url: item.url, finalUrl: url, fileName: baseName(item.filename), referrer: item.referrer }),
    { size: item.totalBytes > 0 ? item.totalBytes : item.fileSize, mime: item.mime, ask: false, source: "download" }
  );
  if (result.taken) await dropBrowserCopy(item.id);
  else await giveBack(item);
});

// ───── Media on pages ─────

// Pieces of streams are not offered (their list is).
const SKIP_TYPES = /^(video\/mp2t|video\/iso\.segment)/i;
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
    const i = list.findIndex((m) => RDMMedia.stripFragment(m.url) === key || (entry.unsupported && m.unsupported === entry.unsupported));
    if (i >= 0) {
      const prev = list[i];
      list[i] = {
        ...prev,
        ...entry,
        size: Math.max(prev.size || 0, entry.size || 0),
        height: Math.max(prev.height || 0, entry.height || 0),
        bitrate: Math.max(prev.bitrate || 0, entry.bitrate || 0),
        duration: Math.max(prev.duration || 0, entry.duration || 0),
        name: entry.name || prev.name,
        format: entry.format || prev.format,
      };
    } else {
      list.unshift(entry);
      if (list.length > MAX_MEDIA) list.length = MAX_MEDIA;
    }
    await store.set({ [mediaKey(tabId)]: list });
    const count = list.filter((m) => !m.unsupported).length;
    updateBadge(tabId, count);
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
    chrome.action.setBadgeBackgroundColor({ tabId, color: "#0f8f84" });
    chrome.action.setBadgeText({ tabId, text: count ? String(count) : "" });
  } catch {}
}

chrome.webRequest.onHeadersReceived.addListener(
  (d) => {
    if (d.tabId < 0 || !/^https?:/i.test(d.url) || (d.statusCode !== 200 && d.statusCode !== 206)) return;
    const h = {};
    for (const x of d.responseHeaders || []) h[x.name.toLowerCase()] = x.value || "";
    const type = (h["content-type"] || "").split(";")[0].trim().toLowerCase();
    if (SKIP_TYPES.test(type)) return;

    const isDash = DASH_TYPE.test(type) || DASH_EXT.test(d.url);
    const isHls = !isDash && (HLS_TYPE.test(type) || HLS_EXT.test(d.url));
    if (isDash || isHls) {
      const streamType = isDash ? "video/dash" : "video/hls";
      chrome.tabs.get(d.tabId).then(
        (tab) => addMedia(d.tabId, { url: d.url, type: streamType, size: 0, format: isDash ? "DASH" : "HLS", name: (tab && tab.title) || nameFromUrl(d.url) }),
        () => addMedia(d.tabId, { url: d.url, type: streamType, size: 0, format: isDash ? "DASH" : "HLS", name: nameFromUrl(d.url) })
      );
      return;
    }

    // YouTube / googlevideo streams arrive with range/rn/rbuf params; normalize to the full stream URL.
    const yt = RDMMedia.parseYouTubeUrl(d.url);
    if (yt) {
      if (yt.unsupported) {
        addMedia(d.tabId, { url: yt.url, type: "video/ump", unsupported: yt.unsupported, size: 0, name: "YouTube stream" });
        return;
      }
      chrome.tabs.get(d.tabId).then(
        (tab) => addMedia(d.tabId, { ...yt, name: (tab && tab.title) || nameFromUrl(yt.url) }),
        () => addMedia(d.tabId, { ...yt, name: nameFromUrl(yt.url) })
      );
      return;
    }

    const isMedia = /^(video|audio)\//.test(type) || (type === "application/octet-stream" && MEDIA_EXT.test(d.url));
    if (!isMedia) return;
    // Generic byte-range stream chunks are not standalone files.
    if (/[?&](range|rn|rbuf)=/i.test(d.url)) return;
    let size = parseInt(h["content-length"] || "0", 10) || 0;
    const total = /\/(\d+)\s*$/.exec(h["content-range"] || "");
    if (total) size = parseInt(total[1], 10);
    // Short sounds and previews are noise.
    if (size && size < 300 * 1024) return;
    const isAudio = type.startsWith("audio/") || /\.(mp3|m4a|aac|oga|opus|flac|wav)(?:[?#]|$)/i.test(d.url);
    const kind = isAudio ? "audio/" : "video/";
    const mime = type.startsWith("application/") ? kind : type;
    addMedia(d.tabId, {
      url: d.url,
      type: mime,
      format: RDMMedia.formatFromMimeOrUrl(mime, d.url),
      height: isAudio ? 0 : RDMMedia.heightFromUrl(d.url),
      size,
      audioOnly: isAudio,
      name: nameFromUrl(d.url),
    });
  },
  { urls: ["http://*/*", "https://*/*"], types: ["media", "xmlhttprequest", "other", "object"] },
  ["responseHeaders"]
);

chrome.tabs.onUpdated.addListener((tabId, change) => {
  if (change.url) {
    const clean = RDMMedia.stripFragment(change.url);
    if (tabUrls.get(tabId) !== clean) {
      tabUrls.set(tabId, clean);
      clearMedia(tabId);
    }
  } else if (change.status === "loading") {
    // Full reload on the same URL.
    clearMedia(tabId);
  }
});
chrome.tabs.onRemoved.addListener((tabId) => {
  tabUrls.delete(tabId);
  store.remove(mediaKey(tabId));
});

// Offers one media link. Only video and audio pass: a link the network
// showed as media, or one whose name is a media file.
async function offerMedia(tabId, url, pageUrl, chosen = null) {
  if (!/^https?:/i.test(url || "")) return { ok: false, outcome: "failed", reason: "not_media" };
  const baseUrl = RDMMedia.stripFragment(url);
  const list = tabId == null ? [] : await mediaFor(tabId);
  const known = list.find((m) => RDMMedia.stripFragment(m.url) === baseUrl) ||
    (chosen && chosen.sourceUrl ? list.find((m) => RDMMedia.stripFragment(m.url) === RDMMedia.stripFragment(chosen.sourceUrl)) : null);
  const isMedia =
    (chosen && chosen.quality) ||
    (known ? /^(video|audio)\//.test(known.type) : MEDIA_EXT.test(safePath(baseUrl) || baseUrl) || HLS_EXT.test(safePath(baseUrl) || baseUrl) || DASH_EXT.test(safePath(baseUrl) || baseUrl));
  if (!isMedia) return { ok: false, outcome: "failed", reason: "not_media" };
  const isStream =
    (known && (known.type === "video/hls" || known.type === "video/dash")) ||
    HLS_EXT.test(safePath(baseUrl) || baseUrl) ||
    DASH_EXT.test(safePath(baseUrl) || baseUrl);
  const mime = !isStream && known && known.type.includes("/") && !known.type.endsWith("/") ? known.type : null;
  const fileName = (chosen && chosen.name) || (isStream && known && known.name ? known.name : null);
  // Only pass exact size when it matches the exact direct resource being fetched (never for streams or variants).
  const exactSize = !isStream && chosen && !chosen.approx && chosen.size > 0
    ? chosen.size
    : !isStream && known && RDMMedia.stripFragment(known.url) === baseUrl && known.size > 0
      ? known.size
      : null;
  return offer(await toItem({ url, fileName, referrer: pageUrl, sourceUrl: chosen && chosen.sourceUrl }), {
    size: exactSize,
    mime,
    ask: true,
    source: "media",
  });
}

// Reads a manifest with a short timeout, short TTL cache, and in-flight deduplication.
const manifestCache = new Map(); // url -> { text, at }
const manifestInflight = new Map(); // url -> Promise<string>
const MANIFEST_TTL = 30 * 1000;
const MANIFEST_MAX = 50;

function fetchText(url, { timeoutMs = 5000 } = {}) {
  const cached = manifestCache.get(url);
  if (cached && Date.now() - cached.at < MANIFEST_TTL) {
    return Promise.resolve(cached.text);
  }
  const existing = manifestInflight.get(url);
  if (existing) return existing;

  const p = (async () => {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), timeoutMs);
    try {
      const r = await fetch(url, { credentials: "include", signal: ctl.signal });
      if (!r.ok) throw new Error("HTTP " + r.status);
      const text = await r.text();
      const clipped = text.length > 4 * 1024 * 1024 ? text.slice(0, 4 * 1024 * 1024) : text;
      manifestCache.delete(url);
      manifestCache.set(url, { text: clipped, at: Date.now() });
      if (manifestCache.size > MANIFEST_MAX) manifestCache.delete(manifestCache.keys().next().value);
      return clipped;
    } finally {
      clearTimeout(timer);
      manifestInflight.delete(url);
    }
  })();
  manifestInflight.set(url, p);
  return p;
}

// ───── Right-click menu ─────

function createMenus() {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "rdm-link",
      title: chrome.i18n.getMessage("menuDownload"),
      contexts: ["link", "video", "audio", "image"],
    });
    chrome.contextMenus.create({
      id: "rdm-all",
      title: chrome.i18n.getMessage("menuDownloadAll"),
      contexts: ["page", "selection"],
    });
  });
}

// Items for a batch of links: cookies read once per site, the page as the referrer.
async function itemsFor(links, pageUrl) {
  const cookies = new Map();
  const out = [];
  for (const url of links.slice(0, 200)) {
    let origin = "";
    try {
      origin = new URL(url).origin;
    } catch {
      continue;
    }
    if (!cookies.has(origin)) cookies.set(origin, await cookieHeader(url));
    const headers = [["User-Agent", navigator.userAgent]];
    if (cookies.get(origin)) headers.push(["Cookie", cookies.get(origin)]);
    out.push({ url, referrer: /^https?:/i.test(pageUrl || "") ? pageUrl : null, headers, method: "GET", has_body: false });
  }
  return out;
}

// "Download all links with RDM": the page's (or the selection's) links open RDM's many-links Add window.
async function downloadAll(tab, selection) {
  if (!tab || tab.id == null) return { ok: false, reason: "no_page" };
  let r = null;
  try {
    r = await chrome.tabs.sendMessage(tab.id, { type: "links", selection }, { frameId: 0 });
  } catch {
    return { ok: false, reason: "no_page" };
  }
  const links = (r && r.links) || [];
  if (!links.length) return { ok: false, reason: "no_links" };
  const items = await itemsFor(links, (r && r.page) || tab.url);
  return nativeCall({ v: PROTOCOL, type: "add", items, ask: true, source: "link" }, OFFER_WAIT + START_SLACK);
}
chrome.runtime.onInstalled.addListener(createMenus);
chrome.runtime.onStartup?.addListener(createMenus);

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId === "rdm-all") {
    downloadAll(tab, !!info.selectionText);
    return;
  }
  const url = info.linkUrl || info.srcUrl;
  if (url && /^https?:/i.test(url)) {
    offer(await toItem({ url, referrer: info.pageUrl }), { ask: true, source: "link" });
  }
});

// ───── Messages from the popup and pages ─────

chrome.runtime.onMessage.addListener((msg, sender, respond) => {
  // Only our own pages and content scripts.
  if (sender.id !== chrome.runtime.id) return false;
  (async () => {
    switch (msg && msg.type) {
      case "status":
        return ping();
      case "show":
        return show();
      case "media": {
        const tabId = msg.tabId ?? sender.tab?.id;
        return { media: tabId == null ? [] : await mediaFor(tabId) };
      }
      case "page-media":
        if (sender.tab) {
          for (const m of (msg.items || []).slice(0, MAX_MEDIA)) {
            if (/^https?:/i.test(m.url || "")) {
              const type = m.type === "audio/" ? "audio/" : "video/";
              await addMedia(sender.tab.id, {
                url: m.url,
                type,
                format: RDMMedia.formatFromMimeOrUrl(type, m.url),
                size: 0,
                height: Math.max(0, parseInt(m.height, 10) || 0) || RDMMedia.heightFromUrl(m.url),
                audioOnly: type === "audio/",
                name: String(m.name || "").slice(0, 300),
              });
            }
          }
        }
        return { ok: true };
      case "offer-media": {
        // From the player button (sender.tab) or the popup (msg.tabId).
        const tabId = sender.tab ? sender.tab.id : msg.tabId;
        const pageUrl = sender.tab ? sender.tab.url : msg.pageUrl;
        const chosen = msg.quality
          ? {
              quality: true,
              name: String(msg.name || "").slice(0, 200) || null,
              sourceUrl: typeof msg.sourceUrl === "string" ? msg.sourceUrl : null,
              size: Number(msg.size) || 0,
              approx: !!msg.approx,
            }
          : null;
        return offerMedia(tabId, msg.url, pageUrl, chosen);
      }
      case "qualities": {
        const e = msg.entry || {};
        if (!/^https?:/i.test(e.url || "")) return { qualities: [] };
        try {
          return await RDMMedia.inspectEntry(e, fetchText);
        } catch (err) {
          return { qualities: [], error: String((err && err.message) || err) };
        }
      }
      case "skip":
        if (/^https?:/i.test(msg.url || "")) skipped.set(msg.url, Date.now());
        return { ok: true };
      case "download-all": {
        const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
        return downloadAll(tab, false);
      }
      default:
        return { ok: false, error: "unknown message" };
    }
  })().then(respond, (e) => respond({ ok: false, outcome: "failed", reason: "error", error: String(e) }));
  return true;
});
