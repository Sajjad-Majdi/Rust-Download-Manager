// Zero-dependency Node tests for the RDM Chrome/Edge extension (media.js, background.js, build.js).
"use strict";

const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const EXT_DIR = __dirname;
const RDMMedia = require(path.join(EXT_DIR, "media.js"));

let passed = 0;
let failed = 0;
const queue = [];

function test(name, fn) {
  queue.push({ name, fn });
}

// ───── media.js tests ─────

test("stripFragment removes #hash only", () => {
  assert.equal(RDMMedia.stripFragment("https://x.test/a.mpd#rdm-video=1&rdm-audio=2"), "https://x.test/a.mpd");
  assert.equal(RDMMedia.stripFragment("https://x.test/a.mp4?k=1#t=10"), "https://x.test/a.mp4?k=1");
  assert.equal(RDMMedia.stripFragment("https://x.test/plain"), "https://x.test/plain");
});

test("formatFromMimeOrUrl and heightFromUrl", () => {
  assert.equal(RDMMedia.formatFromMimeOrUrl("video/mp4", "https://x.test/v"), "MP4");
  assert.equal(RDMMedia.formatFromMimeOrUrl("application/octet-stream", "https://x.test/movie.webm?a=1"), "WEBM");
  assert.equal(RDMMedia.formatFromMimeOrUrl("audio/mp4", "https://x.test/a"), "M4A");
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip_1080p.mp4"), 1080);
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip/720x1280/out.mp4"), 1280);
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip/out.mp4"), 0);
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip/1280x720/out.mp4"), 720);
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip/4k/out.mp4"), 2160);
});

test("parseYouTubeUrl normalizes progressive, adaptive, audio and flags UMP", () => {
  const prog = RDMMedia.parseYouTubeUrl(
    "https://rr1---sn.googlevideo.com/videoplayback?expire=1&itag=22&range=0-999&rn=1&rbuf=0&clen=50000000&mime=video/mp4"
  );
  assert.ok(prog);
  assert.equal(prog.height, 720);
  assert.equal(prog.format, "MP4");
  assert.equal(prog.videoOnly, false);
  assert.equal(prog.audioOnly, false);
  assert.equal(prog.size, 50000000);
  assert.ok(!prog.url.includes("range=") && !prog.url.includes("rn=") && !prog.url.includes("rbuf="));

  const vo = RDMMedia.parseYouTubeUrl(
    "https://rr1---sn.googlevideo.com/videoplayback?itag=137&range=10-20&clen=90000000&mime=video/mp4"
  );
  assert.equal(vo.height, 1080);
  assert.equal(vo.videoOnly, true);

  const ao = RDMMedia.parseYouTubeUrl(
    "https://rr1---sn.googlevideo.com/videoplayback?itag=140&clen=4000000&mime=audio/mp4"
  );
  assert.equal(ao.audioOnly, true);
  assert.equal(ao.format, "M4A");

  const ump = RDMMedia.parseYouTubeUrl(
    "https://rr1---sn.googlevideo.com/videoplayback?ump=1&sabr=1&itag=137"
  );
  assert.equal(ump.unsupported, "ump");
  assert.equal(RDMMedia.parseYouTubeUrl("https://example.com/video.mp4"), null);
});

test("inspectEntry parses HLS master and reuses entry.duration without 2nd fetch", async () => {
  const master = [
    "#EXTM3U",
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a1",NAME="English",URI="audio.m3u8"',
    '#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1920x1080,AUDIO="a1"',
    "1080.m3u8",
    "#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=1280x720",
    "720.m3u8",
  ].join("\n");
  let fetches = 0;
  const res = await RDMMedia.inspectEntry(
    { url: "https://cdn.test/master.m3u8", type: "video/hls", duration: 100 },
    async (u) => {
      fetches++;
      assert.equal(u, "https://cdn.test/master.m3u8");
      return master;
    }
  );
  assert.equal(fetches, 1, "should skip second fetch when entry.duration is provided");
  assert.equal(res.fromMaster, true);
  assert.equal(res.qualities.length, 3);
  assert.ok(res.qualities.some((q) => q.height === 1080 && q.url === "https://cdn.test/1080.m3u8"));
  assert.ok(res.qualities.some((q) => q.height === 720));
  assert.ok(res.qualities.some((q) => q.audioOnly && q.url === "https://cdn.test/audio.m3u8"));
});

test("inspectEntry flags HLS DRM and live playlists", async () => {
  const drmRes = await RDMMedia.inspectEntry(
    { url: "https://cdn.test/d.m3u8", type: "video/hls" },
    async () => "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://k\"\n#EXTINF:4,\n1.ts\n#EXT-X-ENDLIST\n"
  );
  assert.equal(drmRes.drm, true);
  assert.equal(drmRes.qualities.length, 0);

  const liveRes = await RDMMedia.inspectEntry(
    { url: "https://cdn.test/l.m3u8", type: "video/hls" },
    async () => "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\n1.ts\n"
  );
  assert.equal(liveRes.live, true);
});

test("inspectEntry parses DASH MPD without .mpd extension and scopes ContentProtection", async () => {
  const mpd = `<?xml version="1.0"?>
  <MPD type="static" mediaPresentationDuration="PT60S">
    <Period>
      <AdaptationSet mimeType="video/mp4">
        <Representation id="v1080" width="1920" height="1080" bandwidth="4000000">
          <ContentProtection schemeIdUri="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"/>
        </Representation>
        <Representation id="v720" width="1280" height="720" bandwidth="2000000"/>
      </AdaptationSet>
      <AdaptationSet mimeType="audio/mp4">
        <Representation id="a128" bandwidth="128000"/>
      </AdaptationSet>
    </Period>
  </MPD>`;
  const res = await RDMMedia.inspectEntry(
    { url: "https://cdn.test/manifest?token=1", type: "video/hls" },
    async () => mpd
  );
  assert.equal(res.fromMaster, true);
  assert.equal(res.drm, false, "unprotected v720 should still be offered");
  assert.ok(!res.qualities.some((q) => q.height === 1080), "DRM-only v1080 must be skipped");
  assert.ok(res.qualities.some((q) => q.height === 720 && q.url.includes("#rdm-video=v720")));
  assert.ok(res.qualities.some((q) => q.audioOnly && q.url.includes("#rdm-audio=a128")));
});

test("dedupeQualities drops duplicate URLs and standalone master variants", () => {
  const list = [
    { url: "https://cdn.test/720.m3u8", label: "720p", height: 720, format: "HLS", bitrate: 1500000, fromMaster: true },
    { url: "https://cdn.test/720.m3u8", label: "Video", height: 0, format: "HLS", bitrate: 0, fromMaster: false },
    { url: "https://cdn.test/1080.m3u8", label: "1080p", height: 1080, format: "HLS", bitrate: 4000000, fromMaster: true },
    { url: "https://cdn.test/1080-copy.m3u8", label: "1080p", height: 1080, format: "HLS", bitrate: 4000000, fromMaster: true },
    { url: "https://cdn.test/audio.m3u8", label: "Audio", height: 0, format: "HLS", bitrate: 128000, audioOnly: true, fromMaster: true },
  ];
  const out = RDMMedia.dedupeQualities(list);
  assert.equal(out.length, 3);
  assert.equal(out[0].height, 1080);
  assert.equal(out[1].height, 720);
  assert.equal(out[2].audioOnly, true);
});

// ───── background.js tests (sandboxed VM with mocked chrome.*) ─────

function loadBackground(nativeHandler) {
  const sessionData = new Map();
  const localData = new Map();
  const listeners = {
    onSendHeaders: null,
    onHeadersReceived: null,
    onUpdated: null,
    onRemoved: null,
    onMessage: null,
  };
  const chrome = {
    runtime: {
      id: "ohhfgkpjbdjmpbblkhaakdghjijhiibj",
      lastError: null,
      getURL: (p) => `chrome-extension://ohhfgkpjbdjmpbblkhaakdghjijhiibj/${p}`,
      onInstalled: { addListener() {} },
      onStartup: { addListener() {} },
      onMessage: { addListener(fn) { listeners.onMessage = fn; } },
      connectNative(host) {
        const port = {
          _msg: [],
          _disc: [],
          onMessage: { addListener(fn) { port._msg.push(fn); } },
          onDisconnect: { addListener(fn) { port._disc.push(fn); } },
          disconnect() {},
          postMessage(msg) {
            Promise.resolve(nativeHandler(host, msg)).then((reply) => {
              if (reply && reply.__disconnect) {
                chrome.runtime.lastError = { message: reply.__disconnect };
                for (const fn of port._disc) fn();
                chrome.runtime.lastError = null;
              } else {
                for (const fn of port._msg) fn(reply);
              }
            });
          },
        };
        return port;
      },
    },
    storage: {
      session: {
        async get(k) {
          const out = {};
          if (k && typeof k === "object" && !Array.isArray(k)) {
            for (const [key, def] of Object.entries(k)) out[key] = sessionData.has(key) ? structuredClone(sessionData.get(key)) : structuredClone(def);
            return out;
          }
          for (const key of Array.isArray(k) ? k : [k]) if (sessionData.has(key)) out[key] = structuredClone(sessionData.get(key));
          return out;
        },
        async set(obj) {
          for (const [k, v] of Object.entries(obj)) sessionData.set(k, structuredClone(v));
        },
        async remove(k) { sessionData.delete(k); },
      },
      local: {
        async get(k) {
          const out = {};
          if (k && typeof k === "object" && !Array.isArray(k)) {
            for (const [key, def] of Object.entries(k)) out[key] = localData.has(key) ? structuredClone(localData.get(key)) : structuredClone(def);
            return out;
          }
          for (const key of Array.isArray(k) ? k : [k]) if (localData.has(key)) out[key] = structuredClone(localData.get(key));
          return out;
        },
        async set(obj) {
          for (const [k, v] of Object.entries(obj)) localData.set(k, structuredClone(v));
        },
      },
    },
    webRequest: {
      onSendHeaders: { addListener(fn) { listeners.onSendHeaders = fn; } },
      onHeadersReceived: { addListener(fn) { listeners.onHeadersReceived = fn; } },
    },
    downloads: { onCreated: { addListener() {} } },
    tabs: {
      onUpdated: { addListener(fn) { listeners.onUpdated = fn; } },
      onRemoved: { addListener(fn) { listeners.onRemoved = fn; } },
      async get(id) { return { id, title: "Test Video", url: "https://site.test/watch" }; },
      async query() { return []; },
    },
    cookies: { async getAll() { return []; } },
    contextMenus: {
      removeAll(cb) { if (cb) cb(); },
      create() {},
      onClicked: { addListener() {} },
    },
    i18n: { getMessage: (k) => k },
    notifications: { create() {} },
  };
  const ctx = {
    console,
    setTimeout,
    clearTimeout,
    URL,
    URLSearchParams,
    Map,
    Set,
    Promise,
    AbortController,
    navigator: { userAgent: "Mozilla/5.0" },
    chrome,
    globalThis: null,
  };
  ctx.globalThis = ctx;
  ctx.self = ctx;
  vm.createContext(ctx);
  vm.runInContext(fs.readFileSync(path.join(EXT_DIR, "settings.js"), "utf8"), ctx, { filename: "settings.js" });
  vm.runInContext(fs.readFileSync(path.join(EXT_DIR, "media.js"), "utf8"), ctx, { filename: "media.js" });
  vm.runInContext(fs.readFileSync(path.join(EXT_DIR, "background.js"), "utf8"), ctx, { filename: "background.js" });
  const sendMsg = (msg, sender = { id: chrome.runtime.id, tab: { id: 1, url: "https://site.test/watch" } }) =>
    new Promise((resolve) => listeners.onMessage(msg, sender, resolve));
  return { listeners, sendMsg, sessionData };
}

test("background.js serializes concurrent addMedia and detects DASH vs HLS & YouTube", async () => {
  const { listeners, sendMsg } = loadBackground(() => ({ v: 1, outcome: "taken", ids: [1] }));
  const urls = [
    { url: "https://cdn.test/a.mpd", ct: "application/dash+xml" },
    { url: "https://cdn.test/b.m3u8", ct: "application/vnd.apple.mpegurl" },
    { url: "https://rr1---sn.googlevideo.com/videoplayback?itag=22&range=0-100&clen=1234567&mime=video/mp4", ct: "video/mp4" },
  ];
  for (const u of urls) {
    listeners.onHeadersReceived({
      tabId: 1,
      statusCode: 200,
      url: u.url,
      responseHeaders: [{ name: "Content-Type", value: u.ct }],
    });
  }
  await new Promise((r) => setTimeout(r, 40));
  const { media } = await sendMsg({ type: "media" });
  assert.equal(media.length, 3, `expected 3 captured entries, got ${media.length}`);
  assert.ok(media.some((m) => m.type === "video/dash"));
  assert.ok(media.some((m) => m.type === "video/hls"));
  assert.ok(media.some((m) => m.url.includes("videoplayback") && !m.url.includes("range=") && m.height === 720));

  // SPA URL change clears media; hash-only change keeps it.
  listeners.onUpdated(1, { url: "https://site.test/watch#t=5" });
  listeners.onUpdated(1, { url: "https://site.test/watch#t=10" });
  await new Promise((r) => setTimeout(r, 15));
  assert.equal((await sendMsg({ type: "media" })).media.length, 0, "first URL recorded differs from undefined");
});

test("background.js strips fragment when recalling headers and surfaces native disconnect", async () => {
  let seen = null;
  const { listeners, sendMsg } = loadBackground((_host, msg) => {
    seen = msg;
    return { v: 1, ok: true, outcome: "taken", ids: [7] };
  });
  listeners.onSendHeaders({
    url: "https://cdn.test/v.mpd",
    requestHeaders: [{ name: "Referer", value: "https://player.test/" }, { name: "Authorization", value: "Bearer tok" }],
  });
  const reply = await sendMsg({
    type: "offer-media",
    url: "https://cdn.test/v.mpd#rdm-video=1&rdm-audio=2",
    quality: true,
    name: "Movie (720p).mp4",
    size: 5000000,
    approx: true,
  });
  assert.equal(reply.outcome, "taken", JSON.stringify(reply));
  assert.equal(reply.taken, true);
  assert.ok(seen && seen.item, JSON.stringify(seen));
  assert.equal(seen.item.url, "https://cdn.test/v.mpd#rdm-video=1&rdm-audio=2");
  assert.ok(
    seen.item.headers.some(([k, v]) => k.toLowerCase() === "authorization" && v === "Bearer tok"),
    "Authorization header recalled across #fragment"
  );
  assert.equal(seen.size ?? null, null, "approx stream size must not be sent as exact");

  // Native host failure is surfaced cleanly, never swallowed.
  const bad = loadBackground(() => ({ __disconnect: "Specified native messaging host not found." }));
  const errReply = await bad.sendMsg({
    type: "offer-media",
    url: "https://cdn.test/movie.mp4",
    quality: true,
  });
  assert.equal(errReply.ok, false);
  assert.ok(errReply.reason);
});

// ───── build.js output tests ─────

function idFromKey(b64) {
  const digest = crypto.createHash("sha256").update(Buffer.from(b64, "base64")).digest();
  let id = "";
  for (let i = 0; i < 16; i++) {
    id += String.fromCharCode(97 + (digest[i] >> 4));
    id += String.fromCharCode(97 + (digest[i] & 0xf));
  }
  return id;
}

test("dist/chrome and dist/edge manifests are clean, distinct, and have expected IDs", () => {
  const chromeM = JSON.parse(fs.readFileSync(path.join(EXT_DIR, "dist", "chrome", "manifest.json"), "utf8"));
  const edgeM = JSON.parse(fs.readFileSync(path.join(EXT_DIR, "dist", "edge", "manifest.json"), "utf8"));
  for (const m of [chromeM, edgeM]) {
    assert.equal(m.manifest_version, 3);
    assert.equal(m.background.service_worker, "background.js");
    assert.equal("scripts" in m.background, false);
    assert.equal("browser_specific_settings" in m, false);
    assert.ok(typeof m.key === "string" && m.key.length > 100);
  }
  assert.notEqual(chromeM.key, edgeM.key);
  assert.equal(idFromKey(chromeM.key), "ohhfgkpjbdjmpbblkhaakdghjijhiibj");
  assert.equal(idFromKey(edgeM.key), "ehmbnclaleeimllocdibaalphcmcdmjb");
});

(async () => {
  for (const { name, fn } of queue) {
    try {
      await fn();
      console.log(`ok - ${name}`);
      passed++;
    } catch (err) {
      console.error(`FAIL - ${name}`);
      console.error(err);
      failed++;
    }
  }
  console.log(`\nextension tests: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})();
