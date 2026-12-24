// Zero-dependency Node tests for the RDM Chrome/Edge extension (media.js, background.js, build.js).
"use strict";

const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const EXT_DIR = __dirname;
const RDMMedia = require(path.join(EXT_DIR, "media.js"));
const RDMSites = require(path.join(EXT_DIR, "sites.js"));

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
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip/720x1280/out.mp4"), 720);
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip/out.mp4"), 0);
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip/1280x720/out.mp4"), 720);
  assert.equal(RDMMedia.heightFromUrl("https://x.test/clip/4k/out.mp4"), 2160);
});

test("Step 1: content.js has zero HTML string sinks (Trusted Types safe) and manifest runs at document_start in all frames", () => {
  const src = fs.readFileSync(path.join(EXT_DIR, "content.js"), "utf8");
  assert.equal(/\.innerHTML\s*=|\.outerHTML\s*=|insertAdjacentHTML\s*\(|document\.write\s*\(/i.test(src), false, "HTML string sink found in content.js");
  const m = JSON.parse(fs.readFileSync(path.join(EXT_DIR, "manifest.json"), "utf8"));
  const cs = m.content_scripts.find((c) => c.js.includes("content.js"));
  assert.ok(cs);
  assert.equal(cs.run_at, "document_start");
  assert.equal(cs.all_frames, true);
  assert.equal(cs.match_about_blank, true);
  assert.equal(cs.match_origin_as_fallback, true);
  assert.ok(m.permissions.includes("scripting"));
  assert.ok(m.permissions.includes("tabs"));
});

test("Step 1: buttonPlace puts the bar on the player's top edge at its right corner, inside when there is no room", () => {
  const r = { left: 100, top: 80, right: 740, bottom: 440, width: 640, height: 360 };
  assert.deepEqual(RDMMedia.buttonPlace(r, 1280, 720, false, 190, { height: 30 }), { x: 550, y: 50, above: true });
  assert.deepEqual(RDMMedia.buttonPlace({ ...r, top: 12 }, 1280, 720, true, 190, { height: 30 }), { x: 550, y: 12, above: false });
  const fs = RDMMedia.buttonPlace({ left: 0, top: 0, right: 1280, bottom: 720, width: 1280, height: 720 }, 1280, 720, false, 190, { fullscreen: true, height: 30 });
  assert.deepEqual(fs, { x: 1090, y: 0, above: false });
  const audio = RDMMedia.buttonPlace({ left: 50, top: 100, right: 350, bottom: 140, width: 300, height: 40 }, 1280, 720, false, 190, { audio: true, height: 30 });
  assert.equal(audio.y, 70, "supports compact <audio> players");
});

test("Several links: the card stands past the end of the marked text, and names the file types", () => {
  const box = { left: 100, right: 500, top: 200, bottom: 400 };
  const size = { w: 210, h: 54, vw: 1280, vh: 720 };
  assert.deepEqual(RDMMedia.cardPlace(box, { x: 300, y: 395 }, size), { above: false, gap: 16, dx: 95 });
  assert.equal(RDMMedia.cardPlace(box, { x: 300, y: 205 }, size).above, true, "marked upwards: above it");
  assert.equal(RDMMedia.cardPlace({ ...box, bottom: 700 }, { x: 300, y: 690 }, size).above, true, "no room below");
  assert.equal(RDMMedia.cardPlace(box, { x: 5, y: 395 }, size).dx, 12 - 100, "stays in the window");
  const urls = (...u) => u.map((url) => ({ url }));
  assert.equal(RDMMedia.linkKinds(urls("https://a.b/x.part01.rar", "https://a.b/x.part02.rar?t=1")), "RAR");
  assert.equal(RDMMedia.linkKinds(urls("https://a.b/1.zip", "https://a.b/2.zip", "https://a.b/3.pdf", "https://a.b/4.mp4")), "ZIP · PDF +1");
  assert.equal(RDMMedia.linkKinds(urls("https://www.a.b/get/1", "https://www.a.b/get.php")), "a.b");
});

test("YouTube: a card's or preview's own video counts, not the page's", () => {
  const link = (href) => ({ getAttribute: () => href });
  const card = { tagName: "DIV", querySelectorAll: () => [link("/watch?v=AAAAAAAAAAA&t=5s"), link("/watch?v=AAAAAAAAAAA")], parentElement: null };
  const el = { closest: () => null, parentElement: card };
  assert.equal(RDMSites.resolve(el, "https://www.youtube.com/", "YouTube").pageUrl, "https://www.youtube.com/watch?v=AAAAAAAAAAA");
  assert.equal(RDMSites.resolve(el, "https://www.youtube.com/watch?v=BBBBBBBBBBB", "x").videoId, "AAAAAAAAAAA");
  const main = { closest: (s) => (s.includes("#movie_player") ? {} : null), parentElement: card };
  assert.equal(RDMSites.resolve(main, "https://www.youtube.com/watch?v=BBBBBBBBBBB", "x").videoId, "BBBBBBBBBBB");
});

test("YouTube: the card under the mouse is found by its picture, before and under a preview", () => {
  const box = { left: 0, top: 0, right: 300, bottom: 170, width: 300, height: 170 };
  const thumb = { getAttribute: () => "/watch?v=AAAAAAAAAAA", querySelector: () => ({}), getBoundingClientRect: () => box };
  const img = { closest: (s) => (s.includes("/watch?v=") ? thumb : null) };
  const titleLink = { getAttribute: () => "/watch?v=AAAAAAAAAAA", querySelector: () => null };
  const text = { closest: (s) => (s.includes("/watch?v=") ? titleLink : null) };
  const preview = { querySelector: () => ({ getAttribute: () => "/watch?v=CCCCCCCCCCC" }) };
  const layer = { closest: (s) => (s.includes("ytd-video-preview") ? preview : null) };
  const player = { closest: (s) => (s.includes("#movie_player") && !s.includes("preview") ? {} : null) };
  const yt = RDMSites.match("https://www.youtube.com/");
  const at = (...els) => yt.cardAt({ elementsFromPoint: () => els }, 50, 50);
  assert.deepEqual(at(img), { el: thumb, videoId: "AAAAAAAAAAA" });
  assert.equal(at(layer, img).el, thumb);
  assert.deepEqual(at(layer), { el: preview, videoId: "CCCCCCCCCCC" });
  assert.equal(at(text), null);
  assert.equal(at(player, img), null);
});

test("YouTube: the page's own list gives one row per height, H.264 first, with the sound counted in", () => {
  const f = (h, mime, len, more = {}) => ({ w: (h * 16) / 9, h, fps: 30, mime, len, rate: len, ...more });
  const info = {
    title: "A film - YouTube",
    formats: [
      f(1080, 'video/webm; codecs="vp9"', 90), f(1080, 'video/mp4; codecs="avc1.6"', 100), f(1080, 'video/mp4; codecs="av01.0"', 50),
      f(2160, 'video/webm; codecs="vp9"', 900, { fps: 60 }), { ...f(720, 'video/mp4; codecs="avc1"', 40), w: 720, h: 1280 },
      f(0, 'audio/mp4; codecs="mp4a"', 7), f(0, 'audio/webm; codecs="opus"', 8), f(0, 'audio/mp4; codecs="mp4a"', 99, { dub: true }),
    ],
  };
  const rows = RDMMedia.youtubeRows(info, "https://www.youtube.com/watch?v=x");
  assert.deepEqual(rows.map((r) => [r.height, r.format, r.size, r.audioOnly]), [[2160, "WEBM", 908, false], [1080, "MP4", 107, false], [720, "MP4", 47, false], [0, "M4A", 7, true]]);
  assert.deepEqual(rows[1].media, { kind: "page", video: null, audio: null, audio_only: false, height: 1080, format: "MP4", title: "A film" });
  assert.deepEqual(RDMMedia.youtubeRows(null, "x"), []);
  assert.equal(RDMMedia.isAdMedia("https://r1.gvt1.com/videoplayback/id/1/x.mp4"), true);
  assert.equal(RDMMedia.isAdMedia("https://cdn.site.test/film.mp4"), false);
});

test("Only links whose address names a file are asked about before a click", () => {
  for (const u of ["https://a.b/x.part01.rar?123", "https://a.b/%D9%81.zip", "https://a.b/v/film.1080p.mkv"]) assert.equal(RDMMedia.isFileLink(u), true, u);
  for (const u of ["https://a.b/logout", "https://a.b/delete.php?id=2", "https://a.b/", "https://a.b/page.html", "https://a.b/v1.2", "x"]) assert.equal(RDMMedia.isFileLink(u), false, u);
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

test("inspectEntry parses HLS master, pairs audio group (F-04), checks variant for DRM/live (F-22), and supports inline manifests", async () => {
  const master = [
    "#EXTM3U",
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a1",NAME="English",DEFAULT=YES,URI="audio.m3u8"',
    '#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1920x1080,AUDIO="a1"',
    "1080.m3u8",
    "#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=720x1280",
    "720.m3u8",
  ].join("\n");
  const mediaPl = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:6.0,\nseg1.m4s\n#EXT-X-ENDLIST\n";
  let fetches = [];
  const res = await RDMMedia.inspectEntry(
    { url: "https://cdn.test/master.m3u8", type: "video/hls", duration: 100 },
    async (u) => {
      fetches.push(u);
      return u.endsWith("master.m3u8") ? master : mediaPl;
    }
  );
  assert.equal(fetches.length, 2, "must inspect one variant playlist for DRM/live even when duration is set (F-22)");
  assert.equal(res.fromMaster, true);
  assert.equal(res.qualities.length, 3);
  const q1080 = res.qualities.find((q) => q.height === 1080);
  assert.ok(q1080);
  assert.ok(q1080.url.includes("#rdm-hls-video=") && q1080.url.includes("&rdm-hls-audio="), "HLS variant must carry paired audio");
  assert.equal(q1080.media.kind, "hls");
  assert.equal(q1080.media.video, "https://cdn.test/1080.m3u8");
  assert.equal(q1080.media.audio, "https://cdn.test/audio.m3u8");
  assert.ok(res.qualities.some((q) => q.height === 720), "portrait 720x1280 must report 720p (F-33)");
  assert.ok(res.qualities.some((q) => q.audioOnly && q.url === "https://cdn.test/audio.m3u8"));

  // Inline manifest works with zero network fetches
  const inlineRes = await RDMMedia.inspectEntry(
    { url: "https://cdn.test/inline", type: "video/hls", manifest: mediaPl },
    async () => { throw new Error("must not fetch inline manifest"); }
  );
  assert.equal(inlineRes.qualities.length, 1);
  assert.equal(inlineRes.qualities[0].media.manifest, mediaPl);

  // Unreadable manifest (403) returns honest fallback row (F-05)
  const failRes = await RDMMedia.inspectEntry(
    { url: "https://cdn.test/locked.m3u8", type: "video/hls" },
    async () => { throw new Error("HTTP 403"); }
  );
  assert.equal(failRes.qualities.length, 0);
  assert.ok(failRes.fallback && failRes.fallback.unreadable && failRes.fallback.url === "https://cdn.test/locked.m3u8");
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

test("dedupeQualities drops duplicate URLs within same sourceUrl but keeps distinct feed videos (F-20)", () => {
  const list = [
    { url: "https://cdn.test/720.m3u8", sourceUrl: "https://cdn.test/m1.m3u8", label: "720p", height: 720, format: "HLS", bitrate: 1500000, fromMaster: true },
    { url: "https://cdn.test/720.m3u8", sourceUrl: "https://cdn.test/m1.m3u8", label: "Video", height: 0, format: "HLS", bitrate: 0, fromMaster: false },
    { url: "https://cdn.test/1080.m3u8", sourceUrl: "https://cdn.test/m1.m3u8", label: "1080p", height: 1080, format: "HLS", bitrate: 4000000, fromMaster: true },
    { url: "https://cdn.test/1080-copy.m3u8", sourceUrl: "https://cdn.test/m1.m3u8", label: "1080p", height: 1080, format: "HLS", bitrate: 4000000, fromMaster: true },
    { url: "https://cdn.test/audio.m3u8", sourceUrl: "https://cdn.test/m1.m3u8", label: "Audio", height: 0, format: "HLS", bitrate: 128000, audioOnly: true, fromMaster: true },
    // Distinct video #2 in a feed with identical resolution/bitrate MUST survive!
    { url: "https://cdn.test/v2-720.m3u8", sourceUrl: "https://cdn.test/m2.m3u8", label: "720p", height: 720, format: "HLS", bitrate: 1500000, fromMaster: true },
  ];
  const out = RDMMedia.dedupeQualities(list);
  assert.equal(out.length, 4);
  assert.equal(out[0].height, 1080);
  assert.equal(out.filter((q) => q.height === 720).length, 2, "distinct feed videos must not erase each other");
  assert.equal(out[3].audioOnly, true);
});

test("Step 3: parseMpd retroactively marks trailing ContentProtection in AdaptationSet (F-36)", () => {
  const mpd = `<MPD type="static" mediaPresentationDuration="PT30S"><Period><AdaptationSet mimeType="video/mp4"><Representation id="v1" width="1280" height="720" bandwidth="2000000"/><ContentProtection schemeIdUri="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"/></AdaptationSet></Period></MPD>`;
  const parsed = RDMMedia.parseMpd(mpd);
  assert.equal(parsed.protected, true);
  assert.equal(parsed.videos.length, 0);
});

// ───── background.js tests (sandboxed VM with mocked chrome.*) ─────

function loadBackground(nativeHandler, opts = {}) {
  const sessionData = new Map();
  const localData = new Map(Object.entries(opts.local || {}));
  const downloadsMap = new Map();
  const actions = { paused: [], resumed: [], canceled: [], erased: [], downloaded: [], removedTabs: [], connectCount: 0 };
  const listeners = {
    onBeforeRequest: null,
    onBeforeSendHeaders: null,
    onSendHeaders: null,
    onBeforeRedirect: null,
    onHeadersReceived: null,
    onCompleted: null,
    onErrorOccurred: null,
    onCreated: null,
    onDeterminingFilename: null,
    onCreatedNavigationTarget: null,
    onCommitted: null,
    onUpdated: null,
    onRemoved: null,
    onMessage: null,
    onStorageChanged: null,
  };
  const chrome = {
    runtime: {
      id: "ohhfgkpjbdjmpbblkhaakdghjijhiibj",
      lastError: null,
      getURL: (p) => `chrome-extension://ohhfgkpjbdjmpbblkhaakdghjijhiibj/${p}`,
      onInstalled: { addListener(fn) { listeners.onInstalled = fn; } },
      onStartup: { addListener() {} },
      onMessage: { addListener(fn) { listeners.onMessage = fn; } },
      connectNative(host) {
        actions.connectCount++;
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
      onChanged: { addListener(fn) { listeners.onStorageChanged = fn; } },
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
          const changes = {};
          for (const [k, v] of Object.entries(obj)) {
            changes[k] = { oldValue: localData.get(k), newValue: structuredClone(v) };
            localData.set(k, structuredClone(v));
          }
          if (listeners.onStorageChanged) listeners.onStorageChanged(changes, "local");
        },
      },
    },
    webRequest: {
      OnBeforeSendHeadersOptions: { EXTRA_HEADERS: "extraHeaders" },
      OnSendHeadersOptions: { EXTRA_HEADERS: "extraHeaders" },
      onBeforeRequest: { addListener(fn) { listeners.onBeforeRequest = fn; } },
      onBeforeSendHeaders: { addListener(fn) { listeners.onBeforeSendHeaders = fn; } },
      onSendHeaders: { addListener(fn) { listeners.onSendHeaders = fn; } },
      onBeforeRedirect: { addListener(fn) { listeners.onBeforeRedirect = fn; } },
      onHeadersReceived: { addListener(fn) { listeners.onHeadersReceived = fn; } },
      onCompleted: { addListener(fn) { listeners.onCompleted = fn; } },
      onErrorOccurred: { addListener(fn) { listeners.onErrorOccurred = fn; } },
    },
    webNavigation: {
      onCreatedNavigationTarget: { addListener(fn) { listeners.onCreatedNavigationTarget = fn; } },
      onCommitted: { addListener(fn) { listeners.onCommitted = fn; } },
      async getAllFrames({ tabId }) { return opts.frames || [{ frameId: 0, tabId }]; },
    },
    downloads: {
      onCreated: { addListener(fn) { listeners.onCreated = fn; } },
      onDeterminingFilename: { addListener(fn) { listeners.onDeterminingFilename = fn; } },
      async pause(id) {
        actions.paused.push(id);
        const d = downloadsMap.get(id);
        if (d) d.paused = true;
      },
      async resume(id) {
        if (opts.failResume) throw new Error("cannot resume");
        actions.resumed.push(id);
        const d = downloadsMap.get(id);
        if (d) d.paused = false;
      },
      async cancel(id) {
        actions.canceled.push(id);
        const d = downloadsMap.get(id);
        if (d) d.state = "interrupted";
      },
      async erase({ id }) {
        actions.erased.push(id);
        downloadsMap.delete(id);
      },
      async search(q) {
        if (q && q.id != null) {
          const d = downloadsMap.get(q.id);
          return d ? [{ ...d }] : [];
        }
        return Array.from(downloadsMap.values()).map((d) => ({ ...d }));
      },
      async download(o) {
        actions.downloaded.push(o);
        return 999;
      },
    },
    tabs: {
      onUpdated: { addListener(fn) { listeners.onUpdated = fn; } },
      onRemoved: { addListener(fn) { listeners.onRemoved = fn; } },
      async get(id) { return { id, title: "Test Video", url: id === 77 ? "about:blank" : "https://site.test/watch" }; },
      async remove(id) { actions.removedTabs.push(id); },
      async create(o) { actions.createdTabs = actions.createdTabs || []; actions.createdTabs.push(o); return { id: 88 }; },
      async query() { return []; },
      async sendMessage(tabId, msg, o) {
        if (opts.onTabMessage) return opts.onTabMessage(tabId, msg, o);
        return null;
      },
    },
    cookies: {
      async getAll(q) {
        if (opts.cookiesByStore) return opts.cookiesByStore[q.storeId || "0"] || [];
        return [];
      },
      async getAllCookieStores() { return opts.cookieStores || [{ id: "0", tabIds: [1] }, { id: "1", tabIds: [2] }]; },
    },
    proxy: {
      settings: {
        get(_details, cb) { if (cb) cb({ value: opts.proxy || { mode: "system" } }); },
        onChange: { addListener(fn) { listeners.onProxyChange = fn; } },
      },
    },
    contextMenus: {
      removeAll(cb) { if (cb) cb(); },
      create(cfg) { actions.menus = actions.menus || []; actions.menus.push(cfg); },
      onClicked: { addListener(fn) { listeners.onMenuClicked = fn; } },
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
    Uint8Array,
    btoa: (s) => Buffer.from(s, "binary").toString("base64"),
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
  return { listeners, sendMsg, sessionData, downloadsMap, actions, chrome };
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

  // Hash-only and same-path query updates KEEP media (F-08); navigating to a different page clears it.
  listeners.onUpdated(1, { url: "https://site.test/watch#t=5" });
  listeners.onUpdated(1, { url: "https://site.test/watch?t=10" });
  await new Promise((r) => setTimeout(r, 15));
  assert.equal((await sendMsg({ type: "media" })).media.length, 3, "same-page hash/query tweaks must preserve media");
  listeners.onUpdated(1, { url: "https://site.test/other" });
  await new Promise((r) => setTimeout(r, 15));
  assert.equal((await sendMsg({ type: "media" })).media.length, 0, "navigating to a different path clears media");
});

test("Step 3: segments (.m4s, bytestart) never enter list, page SW (tabId -1) attributed, frame-scoped media & hook-manifest", async () => {
  const bg = loadBackground(() => ({ v: 1, ok: true, outcome: "taken", ids: [1] }));
  bg.chrome.tabs.query = async () => [{ id: 1, active: true, url: "https://app.test/player" }];

  // Segments must be ignored
  bg.listeners.onHeadersReceived({ tabId: 1, statusCode: 200, url: "https://cdn.test/seg-001.m4s", responseHeaders: [{ name: "Content-Type", value: "video/mp4" }, { name: "Content-Length", value: "2000000" }] });
  bg.listeners.onHeadersReceived({ tabId: 1, statusCode: 200, url: "https://cdn.test/vid.mp4?bytestart=0&byteend=524287", responseHeaders: [{ name: "Content-Type", value: "video/mp4" }, { name: "Content-Length", value: "524288" }] });
  // Page Service Worker (tabId -1) audio clip >= 16 KB must be attributed to tab 1
  bg.listeners.onHeadersReceived({ tabId: -1, initiator: "https://app.test", statusCode: 200, url: "https://cdn.test/voice.mp3", responseHeaders: [{ name: "Content-Type", value: "audio/mpeg" }, { name: "Content-Length", value: "48000" }] });
  // Inline manifest from page-hook in frameId 5
  await bg.sendMsg(
    { type: "hook-manifest", format: "hls", url: "https://embed.test/m.m3u8", text: "#EXTM3U\n#EXTINF:5,\n1.ts\n#EXT-X-ENDLIST\n" },
    { id: bg.chrome.runtime.id, tab: { id: 1, url: "https://app.test/player" }, frameId: 5, url: "https://embed.test/frame" }
  );
  await new Promise((r) => setTimeout(r, 30));
  const resFrame5 = await bg.sendMsg({ type: "media" }, { id: bg.chrome.runtime.id, tab: { id: 1, url: "https://app.test/player" }, frameId: 5 });
  assert.equal(resFrame5.media.length, 2, "only voice.mp3 + hook-manifest, zero segments");
  const mHook = resFrame5.media.find((m) => m.url === "https://embed.test/m.m3u8");
  assert.ok(mHook && mHook.sameFrame === true && mHook.manifest.includes("#EXTM3U"));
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

test("Step 2: pause in onCreated, hold onDeterminingFilename, redirects, Content-Disposition/MIME, compressed, blank tab close", async () => {
  let offered = null;
  let resolveOffer;
  const { listeners, downloadsMap, actions } = loadBackground((_host, msg) => {
    offered = msg;
    return new Promise((r) => { resolveOffer = r; });
  });
  // Track blank target tab + redirect chain with initial auth header and gzipped attachment response
  listeners.onCreatedNavigationTarget({ tabId: 77, sourceTabId: 1, url: "https://app.test/dl?id=42" });
  listeners.onBeforeRequest({ requestId: "r1", tabId: 77, type: "main_frame", method: "GET", url: "https://app.test/dl?id=42" });
  listeners.onBeforeSendHeaders({
    requestId: "r1",
    tabId: 77,
    method: "GET",
    url: "https://app.test/dl?id=42",
    requestHeaders: [{ name: "Authorization", value: "Bearer init" }],
  });
  listeners.onBeforeRedirect({ requestId: "r1", url: "https://app.test/dl?id=42", redirectUrl: "https://cdn.test/blob999" });
  listeners.onBeforeRequest({ requestId: "r1", tabId: 77, type: "main_frame", method: "GET", url: "https://cdn.test/blob999" });
  listeners.onBeforeSendHeaders({
    requestId: "r1",
    tabId: 77,
    method: "GET",
    url: "https://cdn.test/blob999",
    requestHeaders: [{ name: "X-Cdn", value: "abc" }],
  });
  listeners.onHeadersReceived({
    requestId: "r1",
    tabId: 77,
    type: "main_frame",
    statusCode: 200,
    url: "https://cdn.test/blob999",
    responseHeaders: [
      { name: "Content-Type", value: "application/zip" },
      { name: "Content-Encoding", value: "gzip" },
      { name: "Content-Disposition", value: "attachment; filename*=UTF-8''release%20notes.zip" },
    ],
  });

  const dl = { id: 10, url: "https://app.test/dl?id=42", finalUrl: "https://cdn.test/blob999", filename: "", mime: "application/zip", state: "in_progress", totalBytes: -1, fileSize: -1 };
  downloadsMap.set(10, { ...dl });
  listeners.onCreated(dl);
  assert.deepEqual(actions.paused, [10], "must pause synchronously in onCreated");

  let suggested = false;
  const held = listeners.onDeterminingFilename({ ...dl, filename: "release notes.zip" }, () => { suggested = true; });
  assert.equal(held, true, "must return true to hold onDeterminingFilename asynchronously");
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(suggested, false, "must NOT call suggest() before RDM replies");
  assert.ok(offered && offered.type === "offer");
  assert.equal(offered.item.file_name, "release notes.zip");
  assert.equal(offered.item.first_url, "https://app.test/dl?id=42");
  assert.ok(offered.item.first_headers.some(([k, v]) => k === "Authorization" && v === "Bearer init"));
  assert.equal(offered.item.compressed, true);
  assert.equal(offered.item.disposition, true);

  resolveOffer({ v: 1, ok: true, outcome: "taken", ids: [1] });
  await new Promise((r) => setTimeout(r, 30));
  assert.deepEqual(actions.canceled, [10]);
  assert.deepEqual(actions.erased, [10]);
  assert.deepEqual(actions.removedTabs, [77], "blank download-only tab must close on taken");
});

test("Step 2: POST with body, force/prevent keys, other extensions ignored, IDM coexistence, bridge crash never loses file", async () => {
  let offers = [];
  const bg = loadBackground((_host, msg) => {
    if (msg.type === "ping") return { v: 1, ok: true, data: { features: ["post", "media"] } };
    offers.push(msg);
    if (msg.item.url.includes("crash")) return { __disconnect: "bridge died" };
    return { v: 1, ok: true, outcome: "taken", ids: [2] };
  }, { failResume: true });
  await bg.sendMsg({ type: "status" });

  // 1) POST with formData
  bg.listeners.onBeforeRequest({
    requestId: "p1", tabId: 1, type: "main_frame", method: "POST", url: "https://site.test/export",
    requestBody: { formData: { id: ["99"], fmt: ["zip"] } },
  });
  bg.listeners.onBeforeSendHeaders({
    requestId: "p1", tabId: 1, method: "POST", url: "https://site.test/export",
    requestHeaders: [{ name: "Content-Type", value: "application/x-www-form-urlencoded" }],
  });
  bg.listeners.onHeadersReceived({
    requestId: "p1", tabId: 1, type: "main_frame", statusCode: 200, url: "https://site.test/export",
    responseHeaders: [{ name: "Content-Type", value: "application/zip" }, { name: "Content-Disposition", value: 'attachment; filename="export.zip"' }],
  });
  const dlPost = { id: 20, url: "https://site.test/export", filename: "export.zip", mime: "application/zip", state: "in_progress", totalBytes: 2 * 1024 * 1024 };
  bg.downloadsMap.set(20, { ...dlPost });
  bg.listeners.onCreated(dlPost);
  bg.listeners.onDeterminingFilename(dlPost, () => {});
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(offers.length, 1);
  assert.equal(offers[0].item.method, "POST");
  assert.equal(offers[0].item.has_body, true);
  assert.deepEqual(JSON.parse(JSON.stringify(offers[0].item.body)), { type: "form", fields: [["id", "99"], ["fmt", "zip"]] });
  assert.equal(offers[0].item.content_type, "application/x-www-form-urlencoded");

  // 2) Other extension download is left alone
  const dlOther = { id: 21, url: "https://site.test/backup.zip", filename: "backup.zip", byExtensionId: "other-ext-id", state: "in_progress", totalBytes: 5 * 1024 * 1024 };
  bg.downloadsMap.set(21, { ...dlOther });
  bg.listeners.onCreated(dlOther);
  let otherSuggested = false;
  const otherHeld = bg.listeners.onDeterminingFilename(dlOther, () => { otherSuggested = true; });
  assert.equal(otherHeld, false);
  assert.equal(otherSuggested, true);
  assert.equal(offers.length, 1);

  // 3) Prevent key skips button/JS download; Force key catches excluded type
  await bg.sendMsg({ type: "mod-keys", prevent: true, force: false });
  const dlPrev = { id: 22, url: "https://site.test/file.zip", filename: "file.zip", state: "in_progress", totalBytes: 5 * 1024 * 1024 };
  bg.downloadsMap.set(22, { ...dlPrev });
  bg.listeners.onCreated(dlPrev);
  assert.equal(bg.listeners.onDeterminingFilename(dlPrev, () => {}), false);

  await bg.sendMsg({ type: "mod-keys", prevent: false, force: true });
  const dlForce = { id: 23, url: "https://site.test/notes.weirdext", filename: "notes.weirdext", state: "in_progress", totalBytes: 100 };
  bg.downloadsMap.set(23, { ...dlForce });
  bg.listeners.onCreated(dlForce);
  assert.equal(bg.listeners.onDeterminingFilename(dlForce, () => {}), true);
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(offers.length, 2);
  await bg.sendMsg({ type: "mod-keys", prevent: false, force: false });

  // 4) IDM coexistence: download already canceled before offer -> no offer sent
  const dlIdm = { id: 24, url: "https://site.test/idm.zip", filename: "idm.zip", state: "in_progress", totalBytes: 5 * 1024 * 1024 };
  bg.downloadsMap.set(24, { ...dlIdm, state: "interrupted", error: "USER_CANCELED" });
  bg.listeners.onCreated(dlIdm);
  bg.listeners.onDeterminingFilename(dlIdm, () => {});
  await new Promise((r) => setTimeout(r, 25));
  assert.equal(offers.length, 2, "must not offer download already canceled by another manager");

  // 5) Bridge dies mid-offer -> suggest() called and GET download restarted (never lost!)
  const dlCrash = { id: 25, url: "https://site.test/crash.zip", filename: "crash.zip", state: "in_progress", totalBytes: 5 * 1024 * 1024 };
  bg.downloadsMap.set(25, { ...dlCrash });
  bg.listeners.onCreated(dlCrash);
  let crashSuggested = false;
  bg.listeners.onDeterminingFilename(dlCrash, () => { crashSuggested = true; });
  await new Promise((r) => setTimeout(r, 40));
  assert.equal(crashSuggested, true, "must release onDeterminingFilename on bridge crash");
  assert.equal(bg.actions.downloaded.length, 1, "must restart GET download when resume fails so file is never lost");
});

test("Step 4: all 9 site adapters (YouTube, X, Instagram, Facebook, Vimeo, Reddit, TikTok, Aparat, Telegram) and formats/component IPC", async () => {
  RDMSites.clear();
  // 1) YouTube -> page_formats mode + engine formats & component calls
  const yt = RDMSites.resolve(null, "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=12", "(3) Cool Video - YouTube");
  assert.equal(yt.mode, "page_formats");
  assert.equal(yt.videoId, "dQw4w9WgXcQ");
  assert.equal(yt.title, "Cool Video");

  // 2) X/Twitter
  RDMSites.onApi("https://x.com/i/api/graphql/TweetDetail", JSON.stringify({
    rest_id: "1234567890",
    legacy: {
      full_text: "Demo tweet https://t.co/xyz",
      extended_entities: {
        media: [{
          id_str: "555",
          video_info: {
            duration_millis: 15000,
            variants: [
              { content_type: "video/mp4", bitrate: 2176000, url: "https://video.twimg.com/ext_tw_video/555/pu/vid/1280x720/a.mp4" },
              { content_type: "application/x-mpegURL", url: "https://video.twimg.com/ext_tw_video/555/pl/a.m3u8" },
            ],
          },
        }],
      },
    },
  }), "https://x.com/user/status/1234567890");
  const xr = RDMSites.resolve(null, "https://x.com/user/status/1234567890");
  assert.ok(xr && xr.entries.length === 2 && xr.entries.some((e) => e.height === 720 && e.format === "MP4"));

  // 3) Instagram (inline DASH MPD + MP4 versions + React videoFBID)
  RDMSites.onApi("https://www.instagram.com/graphql/query", JSON.stringify({
    pk: "987654",
    code: "AbCdEf",
    video_dash_manifest: '<MPD type="static"><Period></Period></MPD>',
    video_versions: [{ width: 720, height: 1280, url: "https://scontent.cdninstagram.com/v/reel.mp4" }],
  }), "https://www.instagram.com/reel/AbCdEf/");
  const igr = RDMSites.resolve(null, "https://www.instagram.com/reel/AbCdEf/", "", { videoId: "987654" });
  assert.ok(igr && igr.entries.some((e) => e.manifest && e.manifest.includes("<MPD")) && igr.entries.some((e) => e.height === 720));

  // 4) Facebook
  RDMSites.onApi("https://www.facebook.com/api/graphql/", JSON.stringify({
    video_id: "777888",
    browser_native_hd_url: "https://video.xx.fbcdn.net/hd.mp4",
    dash_manifest: '<MPD type="static"></MPD>',
  }), "https://www.facebook.com/watch/?v=777888");
  const fbr = RDMSites.resolve(null, "https://www.facebook.com/watch/?v=777888");
  assert.ok(fbr && fbr.entries.length === 2);

  // 5) Vimeo
  RDMSites.onApi("https://player.vimeo.com/video/123456/config", JSON.stringify({
    video: { id: 123456, title: "Short Film", duration: 120 },
    request: {
      files: {
        progressive: [{ width: 1920, height: 1080, url: "https://vod.vimeo.com/1080.mp4", mime: "video/mp4" }],
        hls: { default_cdn: "fastly", cdns: { fastly: { url: "https://vod.vimeo.com/master.m3u8" } } },
      },
    },
  }), "https://vimeo.com/123456");
  const vmr = RDMSites.resolve(null, "https://vimeo.com/123456");
  assert.ok(vmr && vmr.title === "Short Film" && vmr.entries.length === 2);

  // 6) Reddit (shreddit-player inside Shadow DOM)
  const fakeShreddit = {
    tagName: "SHREDDIT-PLAYER-2",
    getAttribute(k) {
      if (k === "src") return "https://v.redd.it/abc/HLSPlaylist.m3u8";
      if (k === "post-title") return "Funny Cat";
      return "";
    },
  };
  const fakeVideoInShadow = { parentElement: null, getRootNode: () => ({ host: fakeShreddit }) };
  const rdr = RDMSites.resolve(fakeVideoInShadow, "https://www.reddit.com/r/cats/comments/1/test/");
  assert.ok(rdr && rdr.title === "Funny Cat" && rdr.entries[0].type === "video/hls");

  // 7) TikTok
  RDMSites.onApi("https://www.tiktok.com/api/item/detail/", JSON.stringify({
    id: "7300000000001",
    desc: "Dance clip",
    video: { duration: 15, width: 576, height: 1024, playAddr: "https://v16.tiktokcdn.com/play.mp4" },
  }), "https://www.tiktok.com/@u/video/7300000000001");
  const tkr = RDMSites.resolve(null, "https://www.tiktok.com/@u/video/7300000000001");
  assert.ok(tkr && tkr.entries[0].height === 576);

  // 8) Aparat
  RDMSites.onApi("https://www.aparat.com/api/fa/v1/video/video/show/videohash/xyz99", JSON.stringify({
    data: {
      attributes: {
        uid: "xyz99",
        title: "ویدیوی آزمایشی",
        duration: 90,
        file_link_all: [
          { profile: "1080p", urls: ["https://cdn.aparat.com/xyz99-1080p.mp4"] },
          { profile: "720p", urls: ["https://cdn.aparat.com/xyz99-720p.mp4"] },
        ],
      },
    },
  }), "https://www.aparat.com/v/xyz99");
  const apr = RDMSites.resolve(null, "https://www.aparat.com/v/xyz99");
  assert.ok(apr && apr.entries.length === 2 && apr.entries[0].height === 1080);

  // 9) Telegram Web (honest about MTProto SW stream, allows direct HTTP)
  const tgBlob = RDMSites.resolve({ currentSrc: "https://web.telegram.org/k/stream/123" }, "https://web.telegram.org/k/");
  assert.equal(tgBlob.mode, "unsupported");
  assert.equal(tgBlob.unsupported, "telegram_mtproto");
  const tgDirect = RDMSites.resolve({ currentSrc: "https://cdn.example.com/clip.mp4" }, "https://web.telegram.org/k/");
  assert.equal(tgDirect, null);

  // 10) Background formats + component IPC per CONTRACT.md
  let lastNative = null;
  const bg = loadBackground((_h, msg) => {
    lastNative = msg;
    if (msg.type === "ping") return { v: 1, ok: true, data: { features: ["formats", "component", "media"] } };
    if (msg.type === "formats") return { v: 1, ok: false, outcome: "failed", reason: "needs_component", data: { component: "yt-helper", size: 12000000 } };
    if (msg.type === "component") return { v: 1, ok: true, data: { ready: true } };
    return { v: 1, ok: true };
  });
  await bg.sendMsg({ type: "status" });
  const fmtReply = await bg.sendMsg({ type: "formats", url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ", title: "Cool" });
  assert.equal(lastNative.type, "formats");
  assert.equal(lastNative.item.media.kind, "page");
  assert.equal(fmtReply.reason, "needs_component");
  const compReply = await bg.sendMsg({ type: "component", action: "install" });
  assert.equal(lastNative.type, "component");
  assert.equal(lastNative.action, "install");
  assert.equal(compReply.ok, true);
});

test("The colour picked in RDM reaches the extension: blue is the default, other hues keep the lightness, red and green stay", async () => {
  const T = require(path.join(EXT_DIR, "tint.js"));
  const rs = fs.readFileSync(path.join(EXT_DIR, "../crates/rdm-app/src/theme.rs"), "utf8");
  const app = Object.fromEntries([...rs.matchAll(/^    \("(\w+)", ([\d.]+), ([\d.]+)\),/gm)].map((m) => [m[1], [+m[2], +m[3]]]));
  assert.deepEqual(T.ACCENTS, app, "the same list as in theme.rs");
  const css = "a { color: #8bc0fc4d; background: #a72120; border-color: #71df9c; box-shadow: 0 0 1px rgba(6, 17, 30, .22), 0 0 2px rgba(127,127,127,.18); }";
  assert.equal(T.tint(css, "blue"), css);
  assert.equal(T.tint(css, "no such colour"), css);
  const rose = T.tint(css, "rose");
  assert.ok(!rose.includes("#8bc0fc") && /color: #[0-9a-f]{6}4d;/.test(rose), rose);
  assert.ok(rose.includes("#a72120") && rose.includes("#71df9c") && rose.includes("rgba(127,127,127,.18)"), rose);
  for (const f of ["content.js", "popup.css", "welcome.css"]) {
    assert.ok(!/#05757f|#4cd1df/i.test(fs.readFileSync(path.join(EXT_DIR, f), "utf8")), `${f} is written in blue`);
  }
  let picked = "rose";
  const bg = loadBackground((_h, msg) => ({ v: 1, ok: true, data: msg.type === "ping" ? { version: "1.2.0", features: [], accent: picked } : {} }));
  await bg.sendMsg({ type: "accent" });
  assert.equal((await bg.chrome.storage.local.get({ accent: "" })).accent, "rose");
  picked = "amber";
  await bg.sendMsg({ type: "status" });
  assert.equal((await bg.chrome.storage.local.get({ accent: "" })).accent, "amber");
});

test("Step 5: shared native port reuse + single cold-start, SW sleep persistence, catch_settings sync, per-tab pause, incognito store isolation, browser proxy", async () => {
  const received = [];
  const bg = loadBackground((_h, msg) => {
    received.push(msg);
    if (msg.type === "ping") return { v: 1, ok: true, data: { version: "0.2.0", protocol: 1, features: ["post", "media", "formats", "component", "catch_settings", "proxy"] } };
    if (msg.type === "catch_settings" && !msg.set) {
      return { v: 1, ok: true, data: { on: true, min_size_mb: 3, types: "zip mp4", exclude_sites: "skip.test", ask_each: true } };
    }
    if (msg.type === "catch_settings" && msg.set) return { v: 1, ok: true, data: msg.set };
    return { v: 1, ok: true, outcome: "taken", ids: [1] };
  }, {
    cookiesByStore: {
      "0": [{ name: "normal", value: "secret_normal" }],
      "1": [{ name: "incog", value: "only_incog" }],
    },
    proxy: {
      mode: "fixed_servers",
      rules: { singleProxy: { scheme: "http", host: "127.0.0.1", port: 10820 }, bypassList: ["localhost", "*.local.test"] },
    },
  });

  // 1) Shared port reused across multiple calls (only 1 connectNative!) + catch_settings pulled from RDM
  await bg.sendMsg({ type: "status" });
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(bg.actions.connectCount, 1, "ping + catch_settings pull must reuse the ONE shared native port (F-14)");
  const syncedLocal = await bg.chrome.storage.local.get({ minSizeMB: 0, fileTypes: "", excludeSites: "", askEach: false });
  assert.equal(syncedLocal.minSizeMB, 3);
  assert.equal(syncedLocal.fileTypes, "zip mp4");
  assert.equal(syncedLocal.askEach, true);

  // 2) Updating local catch setting pushes catch_settings set to RDM
  await bg.sendMsg({ type: "exclude-site", host: "ban.test" });
  await new Promise((r) => setTimeout(r, 20));
  assert.ok(received.some((m) => m.type === "catch_settings" && m.set && m.set.exclude_sites.includes("ban.test")));

  // 3) Incognito tab (tabId 2 -> store "1") uses ONLY store "1" cookies (never store "0"!) AND sends browser proxy
  const incReply = await bg.sendMsg(
    { type: "offer-media", url: "https://cdn.example.com/movie.mp4", quality: true, name: "movie.mp4" },
    { id: bg.chrome.runtime.id, tab: { id: 2, url: "https://cdn.example.com/v", incognito: true } }
  );
  assert.equal(incReply.taken, true);
  const incOffer = received.find((m) => m.type === "offer");
  const cookieHdr = incOffer.item.headers.find(([k]) => k.toLowerCase() === "cookie")?.[1] || "";
  assert.equal(cookieHdr, "incog=only_incog", "incognito must never leak normal-profile cookies (F-25)");
  assert.deepEqual(JSON.parse(JSON.stringify(incOffer.item.proxy)), { mode: "http", host: "127.0.0.1", port: 10820 });

  // Bypassed host gets mode: "direct"
  await bg.sendMsg(
    { type: "offer-media", url: "https://sub.local.test/clip.mp4", quality: true, name: "clip.mp4" },
    { id: bg.chrome.runtime.id, tab: { id: 1, url: "https://sub.local.test/" } }
  );
  const directOffer = received.filter((m) => m.type === "offer")[1];
  assert.deepEqual(JSON.parse(JSON.stringify(directOffer.item.proxy)), { mode: "direct", host: "", port: 0 });

  // 4) Per-tab pause persists to session storage and blocks catching on that tab
  await bg.sendMsg({ type: "tab-pause", tabId: 1, url: "https://site.test/dl", paused: true });
  const ts1 = await bg.sendMsg({ type: "tab-state", tabId: 1, url: "https://site.test/dl" });
  assert.equal(ts1.paused, true);
  await new Promise((r) => setTimeout(r, 200));
  const swState = bg.sessionData.get("_swState");
  assert.ok(swState && swState.tabDisabled && swState.tabDisabled["1"] === "site.test", "tabDisabled persisted to storage.session (F-07)");
});

test("Step 6: right-click menus with visible toast, blob video fallback, all-frame links, batch split < 1MB, chrome://downloads transfer", async () => {
  const toasts = [];
  const sentAdds = [];
  const sentOffers = [];
  const bg = loadBackground(
    (_h, msg) => {
      if (msg.type === "add") { sentAdds.push(msg); return { v: 1, ok: true, ids: [1] }; }
      if (msg.type === "offer") { sentOffers.push(msg); return { v: 1, ok: true, outcome: "taken", ids: [1] }; }
      return { v: 1, ok: true };
    },
    {
      frames: [{ frameId: 0 }, { frameId: 5 }],
      cookiesByStore: { "0": [{ name: "big", value: "x".repeat(6000) }] },
      onTabMessage(_tabId, msg, o) {
        if (msg.type === "toast") { toasts.push(msg); return { ok: true }; }
        if (msg.type === "context-hint") return { download: "custom-name.zip", title: "My File" };
        if (msg.type === "links") {
          if (o && o.frameId === 5) {
            return { items: [{ url: "https://frame.test/f1.zip", download: "f1.zip", page: "https://frame.test/embed" }] };
          }
          // Generate 180 links with 6 KB cookie header -> > 1 MB combined -> must split into 2 add calls!
          const many = [];
          for (let i = 0; i < 180; i++) many.push({ url: `https://top.test/file-${i}.zip`, page: "https://top.test/" });
          return { items: many };
        }
        return null;
      },
    }
  );

  // 1) Right-click on a link preserves <a download> and shows visible toast
  await bg.listeners.onMenuClicked(
    { menuItemId: "rdm-link", linkUrl: "https://site.test/dl?id=1", frameUrl: "https://site.test/sub", frameId: 0 },
    { id: 1, url: "https://site.test/" }
  );
  assert.equal(sentOffers.length, 1);
  assert.equal(sentOffers[0].item.file_name, "custom-name.zip");
  assert.equal(sentOffers[0].item.referrer, "https://site.test/sub");
  assert.ok(toasts.some((x) => x.kind === "ok"), "right-click must show visible answer toast (F-15)");

  // 2) Right-click on blob: video falls back to captured tab media
  bg.listeners.onHeadersReceived({ tabId: 1, frameId: 5, statusCode: 200, url: "https://cdn.test/v.m3u8", responseHeaders: [{ name: "Content-Type", value: "application/vnd.apple.mpegurl" }] });
  await new Promise((r) => setTimeout(r, 20));
  await bg.listeners.onMenuClicked(
    { menuItemId: "rdm-link", srcUrl: "blob:https://site.test/abc", mediaType: "video", frameId: 5, pageUrl: "https://site.test/" },
    { id: 1, url: "https://site.test/" }
  );
  assert.equal(sentOffers.length, 2);
  assert.equal(sentOffers[1].item.url, "https://cdn.test/v.m3u8");

  // 3) Download all links collects across all frames AND splits payload < 1 MB (F-16)
  await bg.listeners.onMenuClicked({ menuItemId: "rdm-all" }, { id: 1, url: "https://top.test/" });
  assert.ok(sentAdds.length >= 2, `expected batch split into >=2 chunks under 1MB, got ${sentAdds.length}`);
  const totalItems = sentAdds.reduce((acc, m) => acc + m.items.length, 0);
  assert.equal(totalItems, 181, "must collect top frame (180) + iframe (1) links");
  for (const m of sentAdds) {
    assert.ok(JSON.stringify(m).length < 1024 * 1024, "every native message must stay under 1 MB");
  }

  // 4) chrome://downloads transfer recovers referrer and erases interrupted entry on taken (P20)
  bg.downloadsMap.set(55, {
    id: 55,
    url: "https://dl.test/pkg.iso",
    finalUrl: "https://mirror.test/pkg.iso",
    filename: "C:\\Downloads\\pkg.iso",
    referrer: "https://dl.test/releases",
    state: "interrupted",
  });
  await bg.listeners.onMenuClicked({ menuItemId: "rdm-transfer", linkUrl: "https://mirror.test/pkg.iso" }, { id: 9, url: "chrome://downloads/" });
  assert.equal(sentOffers.length, 3);
  assert.equal(sentOffers[2].item.referrer, "https://dl.test/releases");
  assert.ok(bg.actions.erased.includes(55), "stale incomplete entry must be erased after transfer");
});

test("Step 7: i18n EN/FA parity, CONTRACT.md errorKey coverage, and first-install welcome page opens only when missing", async () => {
  const en = JSON.parse(fs.readFileSync(path.join(EXT_DIR, "_locales", "en", "messages.json"), "utf8"));
  const fa = JSON.parse(fs.readFileSync(path.join(EXT_DIR, "_locales", "fa", "messages.json"), "utf8"));
  for (const k of Object.keys(en)) {
    assert.ok(fa[k] && fa[k].message, `missing Persian translation for key: ${k}`);
    assert.ok(en[k] && en[k].message, `missing English translation for key: ${k}`);
  }
  const contractReasons = [
    "forbidden", "missing", "rdm_missing", "protocol", "old_version", "not_running", "starting",
    "login", "blocked", "needs_component", "component_loading", "not_media", "timeout",
    "probe_failed", "not_a_file", "mismatch", "busy", "unsupported", "disabled", "invalid", "not_found",
  ];
  for (const r of contractReasons) {
    const key = RDMMedia.errorKey({ reason: r });
    assert.ok(en[key] && fa[key], `reason '${r}' mapped to '${key}' must exist in EN and FA locales`);
  }

  // First install when RDM is healthy -> must NOT open welcome.html
  const okBg = loadBackground(() => ({ v: 1, ok: true, data: { version: "0.2.0", protocol: 1, features: [] } }));
  await okBg.listeners.onInstalled({ reason: "install" });
  assert.equal((okBg.actions.createdTabs || []).length, 0, "welcome.html must NOT open when RDM is connected");

  // First install when native host is missing -> opens welcome.html?reason=missing
  const missBg = loadBackground(() => ({ __disconnect: "Specified native messaging host not found." }));
  await missBg.listeners.onInstalled({ reason: "install" });
  assert.equal((missBg.actions.createdTabs || []).length, 1);
  assert.ok(missBg.actions.createdTabs[0].url.includes("welcome.html?reason=missing"));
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
