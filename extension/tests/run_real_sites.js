#!/usr/bin/env node
// Real-site verification runner for the RDM MV3 extension inside isolated WSL Linux (browser-test).
// Tests: aparat.com + 3 Iranian video/music sites (direct), and YouTube, Vimeo, Reddit, X (through proxy).
// Tracks total real-internet bytes in RDM_TEST_OUT/bandwidth_bytes.txt (hard cap 150 MB).
// No logins, no captcha solving. Reports honestly what works and what is blocked/gated.
"use strict";

const { spawn } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");

const EXT_ROOT = path.resolve(__dirname, "..");
const CHROME_DIST = path.join(EXT_ROOT, "dist", "chrome");
const CHROME_BIN = process.env.CHROME_BIN || "/opt/chrome-linux64/chrome";
const EXT_ID = "ohhfgkpjbdjmpbblkhaakdghjijhiibj";
const OUT_DIR = process.env.RDM_TEST_OUT || path.join(os.tmpdir(), "rdm-real-sites");
fs.mkdirSync(OUT_DIR, { recursive: true });
const BW_FILE = path.join(OUT_DIR, "bandwidth_bytes.txt");
const RESULT_FILE = path.join(OUT_DIR, "real_sites_results.json");
const PROXY_URL = "http://127.0.0.1:10820";
const SPKI_FILE = process.env.RDM_TEST_SPKI || "";
const MAX_BUDGET_BYTES = 140 * 1024 * 1024; // Stay safely under 150 MB

let totalBytes = 0;
try {
  totalBytes = parseInt(fs.readFileSync(BW_FILE, "utf8").trim(), 10) || 0;
} catch {}

function recordBytes(n) {
  if (!n || n <= 0) return;
  totalBytes += n;
  try {
    fs.writeFileSync(BW_FILE, `${totalBytes}\n`);
  } catch {}
}

class CdpClient {
  constructor(wsUrl) {
    this.wsUrl = wsUrl;
    this.sock = null;
    this.buf = Buffer.alloc(0);
    this.seq = 0;
    this.pending = new Map();
    this.events = new Map();
    this.fragOpcode = 0;
    this.fragChunks = [];
  }
  connect() {
    return new Promise((resolve, reject) => {
      const u = new URL(this.wsUrl);
      const key = crypto.randomBytes(16).toString("base64");
      const sock = net.connect(Number(u.port || 80), u.hostname);
      this.sock = sock;
      let upgraded = false;
      let headerBuf = "";
      sock.on("error", (e) => { if (!upgraded) reject(e); });
      sock.on("connect", () => {
        sock.write(
          `GET ${u.pathname}${u.search} HTTP/1.1\r\nHost: ${u.host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\n\r\n`
        );
      });
      sock.on("data", (chunk) => {
        if (!upgraded) {
          headerBuf += chunk.toString("latin1");
          const idx = headerBuf.indexOf("\r\n\r\n");
          if (idx < 0) return;
          upgraded = true;
          const rest = Buffer.from(headerBuf.slice(idx + 4), "latin1");
          if (rest.length) this._onData(rest);
          resolve(this);
          return;
        }
        this._onData(chunk);
      });
      sock.on("close", () => {
        for (const p of this.pending.values()) p.reject(new Error("CDP closed"));
        this.pending.clear();
      });
    });
  }
  _onData(chunk) {
    this.buf = Buffer.concat([this.buf, chunk]);
    while (this.buf.length >= 2) {
      const b0 = this.buf[0], b1 = this.buf[1];
      const fin = (b0 & 0x80) !== 0, opcode = b0 & 0x0f;
      let len = b1 & 0x7f, offset = 2;
      if (len === 126) { if (this.buf.length < 4) return; len = this.buf.readUInt16BE(2); offset = 4; }
      else if (len === 127) { if (this.buf.length < 10) return; len = Number(this.buf.readBigUInt64BE(2)); offset = 10; }
      if (this.buf.length < offset + len) return;
      const payload = this.buf.subarray(offset, offset + len);
      this.buf = this.buf.subarray(offset + len);
      if (opcode === 8) { this.close(); return; }
      if (opcode === 9) { this._sendFrame(10, payload); continue; }
      if (opcode === 10) continue;
      if (opcode !== 0) { this.fragOpcode = opcode; this.fragChunks = [payload]; }
      else this.fragChunks.push(payload);
      if (fin && this.fragOpcode === 1) {
        const text = Buffer.concat(this.fragChunks).toString("utf8");
        this.fragChunks = [];
        try {
          const msg = JSON.parse(text);
          if (msg.id && this.pending.has(msg.id)) {
            const p = this.pending.get(msg.id);
            this.pending.delete(msg.id);
            if (msg.error) p.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
            else p.resolve(msg.result);
          } else if (msg.method) {
            for (const fn of this.events.get(msg.method) || []) fn(msg.params);
          }
        } catch {}
      }
    }
  }
  _sendFrame(opcode, data) {
    const payload = Buffer.isBuffer(data) ? data : Buffer.from(String(data), "utf8");
    const mask = crypto.randomBytes(4);
    let head;
    if (payload.length < 126) head = Buffer.from([0x80 | opcode, 0x80 | payload.length]);
    else if (payload.length < 65536) { head = Buffer.alloc(4); head[0] = 0x80 | opcode; head[1] = 0x80 | 126; head.writeUInt16BE(payload.length, 2); }
    else { head = Buffer.alloc(10); head[0] = 0x80 | opcode; head[1] = 0x80 | 127; head.writeBigUInt64BE(BigInt(payload.length), 2); }
    const masked = Buffer.alloc(payload.length);
    for (let i = 0; i < payload.length; i++) masked[i] = payload[i] ^ mask[i & 3];
    this.sock.write(Buffer.concat([head, mask, masked]));
  }
  send(method, params = {}, timeoutMs = 15000) {
    return new Promise((resolve, reject) => {
      const id = ++this.seq;
      const timer = setTimeout(() => { this.pending.delete(id); reject(new Error(`CDP timeout: ${method}`)); }, timeoutMs);
      this.pending.set(id, {
        resolve: (v) => { clearTimeout(timer); resolve(v); },
        reject: (e) => { clearTimeout(timer); reject(e); },
      });
      this._sendFrame(1, JSON.stringify({ id, method, params }));
    });
  }
  on(event, fn) {
    const list = this.events.get(event) || [];
    list.push(fn);
    this.events.set(event, list);
  }
  close() { try { this.sock && this.sock.end(); } catch {} }
}

function httpGetJson(url) {
  return new Promise((resolve, reject) => {
    http.get(url, (res) => {
      let s = "";
      res.on("data", (d) => (s += d));
      res.on("end", () => { try { resolve(JSON.parse(s)); } catch (e) { reject(e); } });
    }).on("error", reject);
  });
}

async function waitForDebugger(port, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try { return await httpGetJson(`http://127.0.0.1:${port}/json/list`); } catch { await new Promise((r) => setTimeout(r, 200)); }
  }
  throw new Error("Timed out waiting for Chrome CDP");
}

async function evalIn(cdp, expr, userGesture = false) {
  const r = await cdp.send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true, userGesture }, 12000);
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.text || JSON.stringify(r.exceptionDetails));
  return r.result ? r.result.value : undefined;
}

async function withChromeSession(useProxy, fn) {
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), useProxy ? "rdm-real-px-" : "rdm-real-dir-"));
  const userDataDir = path.join(tmpRoot, "profile");
  const mockDir = path.join(tmpRoot, "mock");
  fs.mkdirSync(userDataDir, { recursive: true });
  fs.mkdirSync(mockDir, { recursive: true });

  const hostWrapper = path.join(tmpRoot, "run_mock_host.sh");
  const mockPy = path.join(__dirname, "mock_host.py");
  fs.writeFileSync(hostWrapper, `#!/usr/bin/env bash\nexport RDM_MOCK_DIR="${mockDir}"\nexec python3 "${mockPy}" "$@"\n`, { mode: 0o755 });
  const nmhManifest = { name: "org.rdm.host", description: "RDM Mock Host", path: hostWrapper, type: "stdio", allowed_origins: [`chrome-extension://${EXT_ID}/`] };
  for (const sub of ["google-chrome", "google-chrome-for-testing", "chromium"]) {
    const d = path.join(tmpRoot, "xdg", sub, "NativeMessagingHosts");
    fs.mkdirSync(d, { recursive: true });
    fs.writeFileSync(path.join(d, "org.rdm.host.json"), JSON.stringify(nmhManifest, null, 2));
  }
  fs.mkdirSync(path.join(userDataDir, "NativeMessagingHosts"), { recursive: true });
  fs.writeFileSync(path.join(userDataDir, "NativeMessagingHosts", "org.rdm.host.json"), JSON.stringify(nmhManifest, null, 2));

  const cdpPort = 20222 + Math.floor(Math.random() * 1000);
  const chromeArgs = [
    "-a", CHROME_BIN,
    `--user-data-dir=${userDataDir}`,
    `--remote-debugging-port=${cdpPort}`,
    `--disable-extensions-except=${CHROME_DIST}`,
    `--load-extension=${CHROME_DIST}`,
    "--no-first-run", "--no-default-browser-check", "--disable-gpu", "--no-sandbox", "--disable-dev-shm-usage",
    "--autoplay-policy=no-user-gesture-required",
    "--mute-audio",
    "--window-size=1280,800",
  ];
  if (useProxy) {
    const spki = fs.readFileSync(SPKI_FILE, "utf8").trim();
    chromeArgs.push(`--proxy-server=${PROXY_URL}`);
    chromeArgs.push(`--ignore-certificate-errors-spki-list=${spki}`);
  }
  chromeArgs.push("about:blank");

  const proc = spawn("xvfb-run", chromeArgs, {
    env: { ...process.env, XDG_CONFIG_HOME: path.join(tmpRoot, "xdg") },
    stdio: ["ignore", "pipe", "pipe"],
  });

  try {
    const targets = await waitForDebugger(cdpPort);
    const pageTarget = targets.find((t) => t.type === "page");
    const cdp = await new CdpClient(pageTarget.webSocketDebuggerUrl).connect();
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Network.enable");
    cdp.on("Network.loadingFinished", (ev) => {
      if (ev && ev.encodedDataLength > 0) recordBytes(ev.encodedDataLength);
    });

    // Helper popup tab for querying extension state cleanly
    const popCreated = await cdp.send("Target.createTarget", { url: `chrome-extension://${EXT_ID}/popup.html` });
    await new Promise((r) => setTimeout(r, 700));
    const allTargets = await httpGetJson(`http://127.0.0.1:${cdpPort}/json/list`);
    const popCdp = await new CdpClient(allTargets.find((t) => t.id === popCreated.targetId).webSocketDebuggerUrl).connect();
    await popCdp.send("Runtime.enable");

    const ctx = {
      cdp,
      popCdp,
      mockDir,
      async nav(url, waitMs = 6000) {
        if (totalBytes >= MAX_BUDGET_BYTES) throw new Error(`Bandwidth budget reached (${(totalBytes / 1e6).toFixed(1)} MB)`);
        await cdp.send("Page.bringToFront");
        await cdp.send("Page.navigate", { url });
        await new Promise((r) => setTimeout(r, waitMs));
      },
      async inspectSite(name, url, opts = {}) {
        const startBw = totalBytes;
        const pageErrors = [];
        const onExc = (e) => {
          const msg = e?.exceptionDetails?.text || "";
          if (/rdm|TrustedHTML/i.test(msg)) pageErrors.push(msg);
        };
        cdp.on("Runtime.exceptionThrown", onExc);
        try {
          await this.nav(url, opts.waitMs || 7000);
          if (opts.discoverLink) {
            const nextUrl = await evalIn(cdp, opts.discoverLink).catch(() => null);
            if (nextUrl && /^https?:/i.test(nextUrl)) {
              await this.nav(nextUrl, opts.waitMs2 || 8000);
            }
          }
          const pageInfo = await evalIn(
            cdp,
            `(() => {
              const deepFind = (sel, root = document, out = []) => {
                for (const el of root.querySelectorAll(sel)) out.push(el);
                for (const el of root.querySelectorAll('*')) if (el.shadowRoot) deepFind(sel, el.shadowRoot, out);
                return out;
              };
              const players = deepFind('video, audio').map((el) => {
                const r = el.getBoundingClientRect();
                return { tag: el.tagName, w: Math.round(r.width), h: Math.round(r.height), x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2), src: (el.currentSrc || el.src || '').slice(0, 120) };
              }).filter((p) => p.w >= 120 && p.h >= 28 && p.y >= 0 && p.y <= innerHeight);
              const bodyText = (document.body?.innerText || '').slice(0, 400);
              const captcha = /captcha|verify you are human|are you a robot|cloudflare/i.test(document.title + ' ' + bodyText);
              const loginGate = /log in|sign in|ورود به حساب/i.test(document.title);
              return { url: location.href, title: document.title.slice(0, 100), players, captcha, loginGate };
            })()`
          );

          let pillVisible = false;
          let pillBox = null;
          if (pageInfo.players.length > 0) {
            const p = pageInfo.players[0];
            await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: Math.max(5, Math.min(1260, p.x)), y: Math.max(5, Math.min(780, p.y)) });
            await new Promise((r) => setTimeout(r, 600));
            pillBox = await evalIn(cdp, `(() => { const h = document.querySelector('rdm-pill'); return h ? { display: h.style.display, tx: h.style.transform } : null; })()`);
            pillVisible = !!(pillBox && pillBox.display === "block");
          }

          // Query extension background for captured media & try inspecting first manifest if present
          const extState = await evalIn(
            popCdp,
            `(async () => {
              const tabs = await chrome.tabs.query({});
              const tab = tabs.find((t) => t.url && !t.url.startsWith('chrome-extension://') && !t.url.startsWith('about:'));
              if (!tab) return { media: [], tabUrl: '' };
              const m = await chrome.runtime.sendMessage({ type: 'media', tabId: tab.id });
              const list = (m && m.media) || [];
              let inspected = null;
              const firstStream = list.find((x) => !x.unsupported && (x.type === 'video/hls' || x.type === 'video/dash' || x.manifest));
              if (firstStream) {
                inspected = await chrome.runtime.sendMessage({ type: 'qualities', entry: firstStream, tabId: tab.id });
              }
              let ytFormats = null;
              if (tab.url.includes('youtube.com/watch')) {
                const f1 = await chrome.runtime.sendMessage({ type: 'formats', url: tab.url, title: tab.title, tabId: tab.id });
                const ci = f1 && f1.reason === 'needs_component' ? await chrome.runtime.sendMessage({ type: 'component', action: 'install' }) : null;
                const f2 = ci && ci.ok ? await chrome.runtime.sendMessage({ type: 'formats', url: tab.url, title: tab.title, tabId: tab.id }) : null;
                ytFormats = { firstReason: f1?.reason || '', installed: !!(ci && ci.ok), rowsAfterInstall: f2?.data?.rows?.length || 0 };
              }
              const cpTag = firstStream && firstStream.manifest ? (firstStream.manifest.match(/<ContentProtection[^>]*>/i) || [''])[0] : '';
              return {
                tabUrl: tab.url,
                mediaCount: list.length,
                mediaSample: list.slice(0, 5).map((x) => ({ type: x.type, format: x.format, height: x.height, size: x.size, hasManifest: !!x.manifest, unsupported: x.unsupported || '', url: (x.url || '').slice(0, 100) })),
                cpTag,
                inspected: inspected ? { count: (inspected.qualities || []).length, drm: inspected.drm, live: inspected.live, hasFallback: !!inspected.fallback, err: inspected.error || '', sample: (inspected.qualities || []).slice(0, 4).map((q) => ({ label: q.label, fmt: q.format, audio: !!(q.media && q.media.audio), audioOnly: q.audioOnly })) } : null,
                ytFormats,
              };
            })()`
          );

          // Stop media playback immediately so we don't waste bandwidth
          await evalIn(cdp, `document.querySelectorAll('video,audio').forEach((v)=>{try{v.pause();v.src='';}catch{}})`).catch(() => {});
          await cdp.send("Page.navigate", { url: "about:blank" });
          await new Promise((r) => setTimeout(r, 300));

          const usedKB = Math.round((totalBytes - startBw) / 1024);
          return { name, proxy: useProxy, usedKB, totalMB: Number((totalBytes / (1024 * 1024)).toFixed(2)), pageInfo, pillVisible, pillBox, extState, pageErrors };
        } catch (err) {
          return { name, proxy: useProxy, error: String(err.message || err), totalMB: Number((totalBytes / (1024 * 1024)).toFixed(2)) };
        }
      },
    };
    return await fn(ctx);
  } finally {
    try { popCdp && popCdp.close(); } catch {}
    try { cdp && cdp.close(); } catch {}
    try { proc.kill("SIGTERM"); } catch {}
    await new Promise((r) => setTimeout(r, 400));
    try { fs.rmSync(tmpRoot, { recursive: true, force: true }); } catch {}
  }
}

async function main() {
  const onlyArgIdx = process.argv.indexOf("--only");
  const onlyFilter = onlyArgIdx >= 0 ? String(process.argv[onlyArgIdx + 1] || "").split(",").filter(Boolean) : null;
  const want = (name) => !onlyFilter || onlyFilter.includes(name);
  const results = [];

  // ───── Session 1: Direct (Iranian sites: aparat.com + 3 more video/music sites) ─────
  const directSites = [
    {
      name: "aparat.com",
      url: "https://www.aparat.com/v/wag99c3",
      waitMs: 8000,
    },
    {
      name: "dalfak.com",
      url: "https://www.dalfak.com/w/h1ZIHe",
      waitMs: 7000,
    },
    {
      name: "musics-fa.com",
      url: "https://musics-fa.com/download-song/0125930/",
      waitMs: 6500,
    },
    {
      name: "video.varzesh3.com",
      url: "https://video.varzesh3.com/",
      discoverLink: `Array.from(document.querySelectorAll('a[href*="/video/"]')).map((a)=>a.href).find((h)=>/video\\.varzesh3\\.com\\/video\\/\\d+/.test(h))`,
      waitMs: 6500,
      waitMs2: 7500,
    },
    {
      name: "tamasha.com",
      url: "https://tamasha.com/",
      discoverLink: `Array.from(document.querySelectorAll('a[href*="/v/"]')).map((a)=>a.href).find((h)=>/tamasha\\.com\\/v\\/[A-Za-z0-9]+/.test(h))`,
      waitMs: 6500,
      waitMs2: 7500,
    },
    {
      name: "nex1music.com",
      url: "https://nex1music.com/",
      discoverLink: `Array.from(document.querySelectorAll('a[href]')).map((a)=>a.href).find((h)=>/nex1music\\.com\\/(?:post\\/|ahang-|دانلود-)/.test(h) || (h.startsWith('https://nex1music.com/') && h.length > 35 && !h.includes('/category/') && !h.includes('/tag/')))`,
      waitMs: 6000,
      waitMs2: 6500,
    },
  ].filter((s) => want(s.name));
  if (directSites.length) {
    console.log("=== Testing Iranian sites (DIRECT) ===");
    await withChromeSession(false, async (s) => {
      for (const site of directSites) {
        const r = await s.inspectSite(site.name, site.url, { discoverLink: site.discoverLink, waitMs: site.waitMs, waitMs2: site.waitMs2 });
        results.push(r);
        console.log(JSON.stringify({ site: r.name, url: r.pageInfo?.url, players: r.pageInfo?.players?.length, pill: r.pillVisible, media: r.extState?.mediaCount, heights: r.extState?.mediaSample?.map((m)=>m.height), sample: r.extState?.mediaSample, inspected: r.extState?.inspected?.count, usedKB: r.usedKB, err: r.error || r.pageErrors }));
      }
    });
  }

  // ───── Session 2: Proxy (YouTube, Vimeo, X; Reddit skipped because it returned "Prove your humanity" anti-bot gate on prior run) ─────
  const proxySites = [
    { name: "youtube.com", url: "https://www.youtube.com/watch?v=jNQXAC9IVRw", waitMs: 11000 },
    { name: "vimeo.com", url: "https://player.vimeo.com/video/76979871", waitMs: 8000 },
    { name: "x.com", url: "https://x.com/NASA/status/1845873440958235022", waitMs: 8000 },
  ].filter((s) => want(s.name));
  if (proxySites.length) {
    console.log("\n=== Testing filtered sites (PROXY 127.0.0.1:10820) ===");
    await withChromeSession(true, async (s) => {
      for (const site of proxySites) {
        const r = await s.inspectSite(site.name, site.url, { waitMs: site.waitMs });
        results.push(r);
        console.log(JSON.stringify({ site: r.name, url: r.pageInfo?.url, players: r.pageInfo?.players?.length, pill: r.pillVisible, media: r.extState?.mediaCount, cpTag: r.extState?.cpTag, inspected: r.extState?.inspected, ytFormats: r.extState?.ytFormats, captcha: r.pageInfo?.captcha, loginGate: r.pageInfo?.loginGate, usedKB: r.usedKB, err: r.error || r.pageErrors }));
      }
    });
  }

  if (!onlyFilter) {
    fs.writeFileSync(RESULT_FILE, JSON.stringify({ totalMB: Number((totalBytes / (1024 * 1024)).toFixed(2)), results }, null, 2));
    console.log(`\nSaved real-site results to ${RESULT_FILE} (total real internet used: ${(totalBytes / (1024 * 1024)).toFixed(2)} MB / 150 MB)`);
  } else {
    console.log(`\nFiltered run done (total real internet used: ${(totalBytes / (1024 * 1024)).toFixed(2)} MB / 150 MB)`);
  }
  process.exit(0);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
