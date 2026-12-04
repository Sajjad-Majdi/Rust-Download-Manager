// RDM extension: hands browser downloads and page media to the RDM app.
// Works in Chrome, Edge (service worker) and Firefox (event page).

const api = globalThis.browser ?? globalThis.chrome;
const HOST = "org.rdm.host";
const MAX_MEDIA = 30;

// ───── Talking to RDM ─────

async function native(message) {
  try {
    return await api.runtime.sendNativeMessage(HOST, message);
  } catch (e) {
    // The host is not registered: RDM is not installed.
    return { ok: false, error: String(e && e.message ? e.message : e), missing: true };
  }
}

async function cookieHeader(url) {
  try {
    const cookies = await api.cookies.getAll({ url });
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
}

// What RDM needs to download like the browser would: cookies, referrer and
// the browser's user agent.
async function toItem({ url, fileName, referrer }) {
  const headers = [["User-Agent", navigator.userAgent]];
  const cookie = await cookieHeader(url);
  if (cookie) headers.push(["Cookie", cookie]);
  return { url, file_name: fileName || null, referrer: referrer || null, headers };
}

async function handOver(list, ask) {
  const items = await Promise.all(list.map(toItem));
  const reply = await native({ type: "add", items, ask });
  return reply && reply.ok ? { ok: true } : { ok: false, error: reply && reply.error, missing: reply && reply.missing };
}

// ───── Settings ─────

async function settings() {
  return api.storage.local.get({ catchDownloads: true });
}

// ───── Browser downloads ─────

const baseName = (path) => (path ? path.split(/[\\/]/).pop() : "");

api.downloads.onCreated.addListener(async (item) => {
  const url = item.finalUrl || item.url;
  if (!/^https?:/i.test(url) || item.incognito) return;
  if (item.state && item.state !== "in_progress") return;
  if (!(await settings()).catchDownloads) return;

  // Hold the browser's copy until RDM has it.
  try {
    await api.downloads.pause(item.id);
  } catch {
    // Already finished or not pausable: let the browser have it.
    return;
  }
  const result = await handOver([{ url, fileName: baseName(item.filename), referrer: item.referrer }], true);
  if (result.ok) {
    try {
      await api.downloads.cancel(item.id);
      await api.downloads.erase({ id: item.id });
    } catch {}
  } else {
    // RDM isn't there: the browser finishes it as usual.
    try {
      await api.downloads.resume(item.id);
    } catch {}
  }
});

// ───── Media on pages ─────

const SKIP_TYPES = /^(video\/mp2t|audio\/mpegurl|application\/vnd\.apple\.mpegurl|application\/x-mpegurl|application\/dash\+xml)/i;
const MEDIA_EXT = /\.(mp4|m4v|webm|mkv|mov|avi|flv|mp3|m4a|aac|ogg|oga|opus|flac|wav)(?:[?#]|$)/i;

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
    const isMedia = /^(video|audio)\//.test(type) || (type === "application/octet-stream" && MEDIA_EXT.test(d.url));
    if (!isMedia) return;
    // Pieces of a stream (DASH) are not files to download.
    if (/[?&](range|rn|rbuf)=/i.test(d.url)) return;
    let size = parseInt(h["content-length"] || "0", 10) || 0;
    const total = /\/(\d+)\s*$/.exec(h["content-range"] || "");
    if (total) size = parseInt(total[1], 10);
    // Short sounds and previews are noise.
    if (size && size < 300 * 1024) return;
    addMedia(d.tabId, { url: d.url, type, size, name: nameFromUrl(d.url) });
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

api.contextMenus.onClicked.addListener((info) => {
  const url = info.linkUrl || info.srcUrl;
  if (url && /^https?:/i.test(url)) handOver([{ url, referrer: info.pageUrl }], true);
});

// ───── Messages from the popup and pages ─────

api.runtime.onMessage.addListener((msg, sender, respond) => {
  (async () => {
    switch (msg && msg.type) {
      case "status":
        return native({ type: "ping" });
      case "show":
        return native({ type: "show" });
      case "media": {
        const tabId = msg.tabId ?? sender.tab?.id;
        return { media: tabId == null ? [] : await mediaFor(tabId) };
      }
      case "page-media":
        if (sender.tab) {
          for (const m of msg.items || []) await addMedia(sender.tab.id, m);
        }
        return { ok: true };
      case "send":
        return handOver(msg.items || [], !!msg.ask);
      default:
        return { ok: false, error: "unknown message" };
    }
  })().then(respond, (e) => respond({ ok: false, error: String(e) }));
  return true;
});
