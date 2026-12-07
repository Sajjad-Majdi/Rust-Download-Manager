// RDM extension: hands browser downloads and page media to the RDM app.
// Works in Chrome, Edge (service worker) and Firefox (event page).
//
// Hand-over is two steps. The browser's download is paused and offered to
// RDM. Only the answer "taken" cancels it; "declined", "failed", a timeout or
// a missing RDM resume it, so the file is never lost. POST downloads are not
// offered at all.

if (typeof importScripts === "function" && !globalThis.RDM) importScripts("settings.js");

const api = globalThis.browser ?? globalThis.chrome;
const HOST = "org.rdm.host";
const PROTOCOL = 1;
// Long enough for the user to answer RDM's Add window.
const OFFER_WAIT = 120000;
// The host may have to start RDM first (up to 15 s).
const START_SLACK = 20000;
const MAX_MEDIA = 30;

// ───── Talking to RDM ─────

// One request over a native port. A port (unlike sendNativeMessage) keeps
// the service worker alive while RDM's Add window waits for the user.
function nativeCall(message, waitMs) {
  return new Promise((resolve) => {
    let port = null;
    let done = false;
    let timer = 0;
    let keep = 0;
    const finish = (reply) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      clearInterval(keep);
      try {
        port && port.disconnect();
      } catch {}
      resolve(reply || {});
    };
    try {
      port = api.runtime.connectNative(HOST);
    } catch (e) {
      return finish(missing(e));
    }
    port.onMessage.addListener((m) => finish(m));
    port.onDisconnect.addListener((p) => {
      const err = api.runtime.lastError || (p && p.error);
      finish(err && /not found|no such native|not registered|forbidden/i.test(err.message || "") ? missing(err) : {
        ok: false,
        outcome: "failed",
        reason: "error",
        error: String((err && err.message) || "the RDM bridge stopped"),
      });
    });
    timer = setTimeout(() => finish({ ok: false, outcome: "declined", reason: "timeout" }), waitMs + 2000);
    // Firefox may unload an idle event page; an API call keeps it awake.
    keep = setInterval(() => api.runtime.getPlatformInfo?.().catch?.(() => {}), 20000);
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
  captured.delete(url);
  captured.set(url, entry);
  if (captured.size > CAPTURE_MAX) captured.delete(captured.keys().next().value);
}

function recall(url) {
  const e = url && captured.get(url);
  return e && Date.now() - e.at < CAPTURE_TTL ? e : null;
}

const extraHeaders = api.webRequest.OnSendHeadersOptions?.EXTRA_HEADERS;
api.webRequest.onSendHeaders.addListener(
  (d) => {
    if (!/^https?:/i.test(d.url)) return;
    const headers = [];
    for (const h of d.requestHeaders || []) {
      const name = h.name || "";
      if (typeof h.value !== "string" || NOT_REPLAYED.has(name.toLowerCase()) || name.startsWith(":")) continue;
      if (name.toLowerCase().startsWith("proxy-")) continue;
      headers.push([name, h.value]);
    }
    remember(d.url, { method: (d.method || "GET").toUpperCase(), headers, at: Date.now() });
  },
  { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame", "media", "object", "xmlhttprequest", "other"] },
  extraHeaders ? ["requestHeaders", extraHeaders] : ["requestHeaders"]
);

async function cookieHeader(url) {
  try {
    const cookies = await api.cookies.getAll({ url });
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
}

// What RDM needs to download like the browser did. Headers are the ones
// sent to `url` itself (never another host's cookies); cookies and the user
// agent are filled in when the request was not seen.
async function toItem({ url, finalUrl, fileName, referrer }) {
  const seen = recall(url);
  const headers = seen ? seen.headers.slice() : [];
  const has = (n) => headers.some(([k]) => k.toLowerCase() === n);
  if (!has("user-agent")) headers.push(["User-Agent", navigator.userAgent]);
  if (!has("cookie")) {
    const cookie = await cookieHeader(url);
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
    await api.downloads.resume(item.id);
    return;
  } catch {}
  // The server dropped the paused connection and the browser can't resume:
  // start it again in the browser (GET only; POST is never paused).
  try {
    const [now] = await api.downloads.search({ id: item.id });
    if (!now || now.state === "complete" || (now.state === "in_progress" && !now.paused)) return;
    if (now.state === "interrupted" && now.error === "USER_CANCELED") return;
    restarted.set(item.url, Date.now());
    await api.downloads.download({ url: item.url, filename: baseName(now.filename) || undefined });
    await api.downloads.erase({ id: item.id });
  } catch {}
}

async function dropBrowserCopy(id) {
  try {
    const [now] = await api.downloads.search({ id });
    // Already finished by the browser: keep that file rather than lose one.
    if (now && now.state === "complete") return;
    await api.downloads.cancel(id);
    await api.downloads.erase({ id });
  } catch {}
}

api.downloads.onCreated.addListener(async (item) => {
  const at = restarted.get(item.url);
  if (at) {
    restarted.delete(item.url);
    if (Date.now() - at < 30000) return;
  }
  const s = await RDM.load();
  const seen = recall(item.url);
  if (keepReason(item, s, seen && seen.method)) return;

  // Hold the browser's copy while RDM decides.
  try {
    await api.downloads.pause(item.id);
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
// HLS playlists and DASH lists: RDM joins their pieces into one video file.
const HLS_TYPE = /^(audio\/mpegurl|audio\/x-mpegurl|application\/vnd\.apple\.mpegurl|application\/x-mpegurl|application\/dash\+xml)$/i;
const HLS_EXT = /\.(m3u8|mpd)(?:[?#]|$)/i;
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
const store = api.storage.session ?? api.storage.local;

async function mediaFor(tabId) {
  const key = mediaKey(tabId);
  return (await store.get({ [key]: [] }))[key];
}

async function addMedia(tabId, entry) {
  if (tabId < 0) return;
  const list = await mediaFor(tabId);
  const i = list.findIndex((m) => m.url === entry.url);
  if (i >= 0) {
    list[i] = { ...list[i], ...entry, size: Math.max(list[i].size || 0, entry.size || 0) };
  } else {
    list.unshift(entry);
    list.length = Math.min(list.length, MAX_MEDIA);
  }
  await store.set({ [mediaKey(tabId)]: list });
  updateBadge(tabId, list.length);
}

function updateBadge(tabId, count) {
  try {
    api.action.setBadgeBackgroundColor({ tabId, color: "#4a63f0" });
    api.action.setBadgeText({ tabId, text: count ? String(count) : "" });
  } catch {}
}

api.webRequest.onHeadersReceived.addListener(
  (d) => {
    if (d.tabId < 0 || !/^https?:/i.test(d.url) || (d.statusCode !== 200 && d.statusCode !== 206)) return;
    const h = {};
    for (const x of d.responseHeaders || []) h[x.name.toLowerCase()] = x.value || "";
    const type = (h["content-type"] || "").split(";")[0].trim().toLowerCase();
    if (SKIP_TYPES.test(type)) return;
    if (HLS_TYPE.test(type) || HLS_EXT.test(d.url)) {
      // A video stream: named after the page, since its link says "index.m3u8" or "manifest.mpd".
      api.tabs.get(d.tabId).then(
        (tab) => addMedia(d.tabId, { url: d.url, type: "video/hls", size: 0, name: (tab && tab.title) || nameFromUrl(d.url) }),
        () => addMedia(d.tabId, { url: d.url, type: "video/hls", size: 0, name: nameFromUrl(d.url) })
      );
      return;
    }
    const isMedia = /^(video|audio)\//.test(type) || (type === "application/octet-stream" && MEDIA_EXT.test(d.url));
    if (!isMedia) return;
    // Pieces of a stream (DASH) are not files to download.
    if (/[?&](range|rn|rbuf)=/i.test(d.url)) return;
    let size = parseInt(h["content-length"] || "0", 10) || 0;
    const total = /\/(\d+)\s*$/.exec(h["content-range"] || "");
    if (total) size = parseInt(total[1], 10);
    // Short sounds and previews are noise.
    if (size && size < 300 * 1024) return;
    const kind = type.startsWith("audio/") || /\.(mp3|m4a|aac|oga|opus|flac|wav)(?:[?#]|$)/i.test(d.url) ? "audio/" : "video/";
    addMedia(d.tabId, { url: d.url, type: type.startsWith("application/") ? kind : type, size, name: nameFromUrl(d.url) });
  },
  { urls: ["http://*/*", "https://*/*"], types: ["media", "xmlhttprequest", "other", "object"] },
  ["responseHeaders"]
);

api.tabs.onUpdated.addListener((tabId, change) => {
  if (change.status === "loading" && change.url) {
    store.remove(mediaKey(tabId));
    updateBadge(tabId, 0);
  }
});
api.tabs.onRemoved.addListener((tabId) => store.remove(mediaKey(tabId)));

// Offers one media link. Only video and audio pass: a link the network
// showed as media, or one whose name is a media file.
async function offerMedia(tabId, url, pageUrl) {
  if (!/^https?:/i.test(url || "")) return { ok: false, outcome: "failed", reason: "not_media" };
  const known = tabId == null ? null : (await mediaFor(tabId)).find((m) => m.url === url);
  const isMedia = known
    ? /^(video|audio)\//.test(known.type)
    : MEDIA_EXT.test(safePath(url) || url) || HLS_EXT.test(safePath(url) || url);
  if (!isMedia) return { ok: false, outcome: "failed", reason: "not_media" };
  const hls = (known && known.type === "video/hls") || HLS_EXT.test(safePath(url) || url);
  const mime = !hls && known && known.type.includes("/") && !known.type.endsWith("/") ? known.type : null;
  // A stream's file name comes from the page title (RDM adds .ts or .mp4).
  const fileName = hls && known && known.name ? known.name : null;
  return offer(await toItem({ url, fileName, referrer: pageUrl }), {
    size: known && known.size,
    mime,
    ask: true,
    source: "media",
  });
}

// ───── Right-click menu ─────

function createMenus() {
  api.contextMenus.removeAll(() => {
    api.contextMenus.create({
      id: "rdm-link",
      title: api.i18n.getMessage("menuDownload"),
      contexts: ["link", "video", "audio", "image"],
    });
  });
}
api.runtime.onInstalled.addListener(createMenus);
api.runtime.onStartup?.addListener(createMenus);

api.contextMenus.onClicked.addListener(async (info) => {
  const url = info.linkUrl || info.srcUrl;
  if (url && /^https?:/i.test(url)) {
    offer(await toItem({ url, referrer: info.pageUrl }), { ask: true, source: "link" });
  }
});

// ───── Messages from the popup and pages ─────

api.runtime.onMessage.addListener((msg, sender, respond) => {
  // Only our own pages and content scripts.
  if (sender.id !== api.runtime.id) return false;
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
            if (/^https?:/i.test(m.url || "")) await addMedia(sender.tab.id, { url: m.url, type: m.type === "audio/" ? "audio/" : "video/", size: 0, name: String(m.name || "").slice(0, 300) });
          }
        }
        return { ok: true };
      case "offer-media": {
        // From the player button (sender.tab) or the popup (msg.tabId).
        const tabId = sender.tab ? sender.tab.id : msg.tabId;
        const pageUrl = sender.tab ? sender.tab.url : msg.pageUrl;
        return offerMedia(tabId, msg.url, pageUrl);
      }
      default:
        return { ok: false, error: "unknown message" };
    }
  })().then(respond, (e) => respond({ ok: false, outcome: "failed", reason: "error", error: String(e) }));
  return true;
});
