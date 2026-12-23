#!/usr/bin/env node
// One-command real-browser CDP test runner for the RDM MV3 extension.
// Zero npm dependencies: uses Node 18 built-in http/net/crypto for a minimal RFC 6455 WebSocket CDP client.
// Run inside WSL Linux (browser-test): node extension/tests/run_cdp_tests.mjs
"use strict";

const assert = require("node:assert/strict");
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
const { startTestServer } = require("./test_server.js");

// ───── Minimal RFC 6455 WebSocket client for CDP (zero dependencies) ─────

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

      sock.on("error", (e) => {
        if (!upgraded) reject(e);
      });
      sock.on("connect", () => {
        sock.write(
          `GET ${u.pathname}${u.search} HTTP/1.1\r\n` +
            `Host: ${u.host}\r\n` +
            `Upgrade: websocket\r\n` +
            `Connection: Upgrade\r\n` +
            `Sec-WebSocket-Key: ${key}\r\n` +
            `Sec-WebSocket-Version: 13\r\n\r\n`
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
        for (const p of this.pending.values()) p.reject(new Error("CDP socket closed"));
        this.pending.clear();
      });
    });
  }

  _onData(chunk) {
    this.buf = Buffer.concat([this.buf, chunk]);
    while (this.buf.length >= 2) {
      const b0 = this.buf[0];
      const b1 = this.buf[1];
      const fin = (b0 & 0x80) !== 0;
      const opcode = b0 & 0x0f;
      let len = b1 & 0x7f;
      let offset = 2;
      if (len === 126) {
        if (this.buf.length < 4) return;
        len = this.buf.readUInt16BE(2);
        offset = 4;
      } else if (len === 127) {
        if (this.buf.length < 10) return;
        len = Number(this.buf.readBigUInt64BE(2));
        offset = 10;
      }
      if (this.buf.length < offset + len) return;
      const payload = this.buf.subarray(offset, offset + len);
      this.buf = this.buf.subarray(offset + len);
      if (opcode === 8) {
        this.close();
        return;
      }
      if (opcode === 9) {
        this._sendFrame(10, payload);
        continue;
      }
      if (opcode === 10) continue;
      if (opcode !== 0) {
        this.fragOpcode = opcode;
        this.fragChunks = [payload];
      } else {
        this.fragChunks.push(payload);
      }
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
            const list = this.events.get(msg.method) || [];
            for (const fn of list) fn(msg.params);
          }
        } catch {}
      }
    }
  }

  _sendFrame(opcode, data) {
    const payload = Buffer.isBuffer(data) ? data : Buffer.from(String(data), "utf8");
    const mask = crypto.randomBytes(4);
    let head;
    if (payload.length < 126) {
      head = Buffer.from([0x80 | opcode, 0x80 | payload.length]);
    } else if (payload.length < 65536) {
      head = Buffer.alloc(4);
      head[0] = 0x80 | opcode;
      head[1] = 0x80 | 126;
      head.writeUInt16BE(payload.length, 2);
    } else {
      head = Buffer.alloc(10);
      head[0] = 0x80 | opcode;
      head[1] = 0x80 | 127;
      head.writeBigUInt64BE(BigInt(payload.length), 2);
    }
    const masked = Buffer.alloc(payload.length);
    for (let i = 0; i < payload.length; i++) masked[i] = payload[i] ^ mask[i & 3];
    this.sock.write(Buffer.concat([head, mask, masked]));
  }

  send(method, params = {}, timeoutMs = 15000) {
    return new Promise((resolve, reject) => {
      const id = ++this.seq;
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP timeout: ${method}`));
      }, timeoutMs);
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

  close() {
    try { this.sock && this.sock.end(); } catch {}
  }
}

function httpGetJson(url) {
  return new Promise((resolve, reject) => {
    http.get(url, (res) => {
      let s = "";
      res.on("data", (d) => (s += d));
      res.on("end", () => {
        try { resolve(JSON.parse(s)); } catch (e) { reject(e); }
      });
    }).on("error", reject);
  });
}

async function waitForDebugger(port, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      return await httpGetJson(`http://127.0.0.1:${port}/json/list`);
    } catch {
      await new Promise((r) => setTimeout(r, 200));
    }
  }
  throw new Error("Timed out waiting for Chrome CDP");
}

function readMockLogs(mockDir) {
  const p = path.join(mockDir, "messages.jsonl");
  if (!fs.existsSync(p)) return [];
  return fs
    .readFileSync(p, "utf8")
    .trim()
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l));
}

function setMockCfg(mockDir, patch) {
  const p = path.join(mockDir, "config.json");
  let cur = {};
  try { cur = JSON.parse(fs.readFileSync(p, "utf8")); } catch {}
  Object.assign(cur, patch);
  fs.writeFileSync(p, JSON.stringify(cur));
}

async function evalIn(cdp, expr, userGesture = false) {
  const r = await cdp.send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true, userGesture });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.text || JSON.stringify(r.exceptionDetails));
  return r.result ? r.result.value : undefined;
}

async function main() {
  if (process.platform !== "linux") {
    console.error("Run CDP browser tests inside isolated WSL Linux (browser-test).");
    process.exit(2);
  }
  // Always ensure dist/chrome is fresh.
  require(path.join(EXT_ROOT, "build.js")).build();

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "rdm-cdp-"));
  const userDataDir = path.join(tmpRoot, "profile");
  const mockDir = path.join(tmpRoot, "mock");
  const dlDir = path.join(tmpRoot, "downloads");
  fs.mkdirSync(userDataDir, { recursive: true });
  fs.mkdirSync(path.join(userDataDir, "Default"), { recursive: true });
  fs.mkdirSync(mockDir, { recursive: true });
  fs.mkdirSync(dlDir, { recursive: true });
  // Configure Chrome's real download directory via Preferences (NEVER CDP Browser.setDownloadBehavior, which bypasses onDeterminingFilename!).
  fs.writeFileSync(
    path.join(userDataDir, "Default", "Preferences"),
    JSON.stringify({
      download: { default_directory: dlDir, prompt_for_download: false },
      savefile: { default_directory: dlDir },
      profile: { default_content_setting_values: { automatic_downloads: 1 } },
    })
  );

  // Write wrapper script + NativeMessagingHosts manifest inside isolated user-data-dir (zero system pollution!).
  const hostWrapper = path.join(tmpRoot, "run_mock_host.sh");
  const mockPy = path.join(__dirname, "mock_host.py");
  fs.writeFileSync(
    hostWrapper,
    `#!/usr/bin/env bash\nexport RDM_MOCK_DIR="${mockDir}"\nexec python3 "${mockPy}" "$@"\n`,
    { mode: 0o755 }
  );
  const nmhDir = path.join(userDataDir, "NativeMessagingHosts");
  fs.mkdirSync(nmhDir, { recursive: true });
  const nmhManifest = {
    name: "org.rdm.host",
    description: "RDM Mock Host",
    path: hostWrapper,
    type: "stdio",
    allowed_origins: [`chrome-extension://${EXT_ID}/`],
  };
  fs.writeFileSync(path.join(nmhDir, "org.rdm.host.json"), JSON.stringify(nmhManifest, null, 2));
  // Also place in XDG_CONFIG_HOME for Chrome for Testing builds that look under XDG_CONFIG_HOME/google-chrome-for-testing or chromium.
  for (const sub of ["google-chrome", "google-chrome-for-testing", "chromium"]) {
    const d = path.join(tmpRoot, "xdg", sub, "NativeMessagingHosts");
    fs.mkdirSync(d, { recursive: true });
    fs.writeFileSync(path.join(d, "org.rdm.host.json"), JSON.stringify(nmhManifest, null, 2));
  }

  const { server, port: srvPort } = await startTestServer(0);
  const baseUrl = `http://127.0.0.1:${srvPort}`;
  const cdpPort = 19222 + Math.floor(Math.random() * 1000);

  const chromeArgs = [
    "-a",
    CHROME_BIN,
    `--user-data-dir=${userDataDir}`,
    `--remote-debugging-port=${cdpPort}`,
    `--disable-extensions-except=${CHROME_DIST}`,
    `--load-extension=${CHROME_DIST}`,
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-gpu",
    "--no-sandbox",
    "--disable-dev-shm-usage",
    "--window-size=1280,800",
    "about:blank",
  ];

  const proc = spawn("xvfb-run", chromeArgs, {
    env: { ...process.env, XDG_CONFIG_HOME: path.join(tmpRoot, "xdg") },
    stdio: ["ignore", "pipe", "pipe"],
  });

  let passed = 0;
  let failed = 0;
  const only = process.env.CDP_ONLY; // e.g. CDP_ONLY=CDP-7
  const runCase = async (name, fn) => {
    if (only && !name.startsWith(only + ":")) return;
    try {
      await fn();
      console.log(`ok - ${name}`);
      passed++;
    } catch (e) {
      console.error(`FAIL - ${name}`);
      console.error(e);
      failed++;
    }
  };

  try {
    const targets = await waitForDebugger(cdpPort);
    const pageTarget = targets.find((t) => t.type === "page");
    assert.ok(pageTarget, "No Chrome page target found");
    const cdp = await new CdpClient(pageTarget.webSocketDebuggerUrl).connect();
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");

    const nav = async (url) => {
      const done = new Promise((r) => {
        const fn = () => r();
        cdp.on("Page.loadEventFired", fn);
      });
      await cdp.send("Page.navigate", { url });
      await Promise.race([done, new Promise((r) => setTimeout(r, 4000))]);
      await new Promise((r) => setTimeout(r, 400));
    };

    // Case 1: Popup connects to mock native host and shows Connected with zero errors
    await runCase("CDP-1: Popup connects to mock Python native host & shows Connected", async () => {
      const errs = [];
      cdp.on("Runtime.exceptionThrown", (e) => errs.push(e));
      await nav(`chrome-extension://${EXT_ID}/popup.html`);
      await new Promise((r) => setTimeout(r, 800));
      const state = await evalIn(cdp, `({ cls: document.getElementById('status').className, txt: document.getElementById('status-text').textContent })`);
      assert.ok(state.cls.includes("ok"), `Expected popup status ok, got ${JSON.stringify(state)}`);
      assert.equal(errs.length, 0, `Unexpected popup console exceptions: ${JSON.stringify(errs)}`);
      const logs = readMockLogs(mockDir);
      assert.ok(logs.some((l) => l.req.type === "ping"), "mock host must receive ping");
      assert.ok(logs.some((l) => l.req.type === "catch_settings"), "mock host must sync catch_settings");
    });

    // Case 2: Strict Trusted Types CSP page does NOT crash content.js and shows pill on hover (F-01)
    await runCase("CDP-2: Trusted Types CSP page mounts RDM pill on hover with zero exceptions (F-01)", async () => {
      const errs = [];
      cdp.on("Runtime.exceptionThrown", (e) => errs.push(e));
      await nav(`${baseUrl}/trusted-types`);
      const rect = await evalIn(cdp, `JSON.parse(JSON.stringify(document.getElementById('v1').getBoundingClientRect()))`);
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: Math.round(rect.left + 80), y: Math.round(rect.top + 80) });
      await new Promise((r) => setTimeout(r, 350));
      const pillInfo = await evalIn(cdp, `(() => { const h = document.querySelector('rdm-pill'); return h ? { connected: h.isConnected, display: h.style.display, popover: h.getAttribute('popover') } : null; })()`);
      assert.ok(pillInfo && pillInfo.connected && pillInfo.display === "block", `Pill not visible on Trusted Types page: ${JSON.stringify(pillInfo)}`);
      assert.equal(errs.length, 0, `Trusted Types exception thrown: ${JSON.stringify(errs)}`);
    });

    // Case 3: Shadow DOM + pointer-events:none + overlay + dynamic player + fullscreen Top Layer (F-02, F-03, F-17, F-27)
    await runCase("CDP-3: Shadow DOM pointer-events:none player, dynamic video, audio, and fullscreen Top Layer", async () => {
      await nav(`${baseUrl}/hard-players`);
      const rect = await evalIn(cdp, `JSON.parse(JSON.stringify(document.getElementById('shadow-host').getBoundingClientRect()))`);
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: Math.round(rect.left + 120), y: Math.round(rect.top + 100) });
      await new Promise((r) => setTimeout(r, 350));
      const vis1 = await evalIn(cdp, `document.querySelector('rdm-pill')?.style.display`);
      assert.equal(vis1, "block", "Pill must appear over Shadow DOM pointer-events:none video");

      // Dynamic late-added video
      await evalIn(cdp, `document.getElementById('add-late').click()`);
      await new Promise((r) => setTimeout(r, 250));
      const lateRect = await evalIn(cdp, `JSON.parse(JSON.stringify(document.getElementById('late-vid').getBoundingClientRect()))`);
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: Math.round(lateRect.left + 80), y: Math.round(lateRect.top + 60) });
      await new Promise((r) => setTimeout(r, 300));
      const visLate = await evalIn(cdp, `document.querySelector('rdm-pill')?.style.display`);
      assert.equal(visLate, "block", "Pill must appear over dynamically added video");

      // Audio player
      const aRect = await evalIn(cdp, `JSON.parse(JSON.stringify(document.getElementById('a1').getBoundingClientRect()))`);
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: Math.round(aRect.left + 80), y: Math.round(aRect.top + 15) });
      await new Promise((r) => setTimeout(r, 300));
      const visAudio = await evalIn(cdp, `document.querySelector('rdm-pill')?.style.display`);
      assert.equal(visAudio, "block", "Pill must appear over <audio> player");

      // Fullscreen Top Layer (:popover-open) + idle-hide with mouse rest (F-17)
      await cdp.send("Page.bringToFront");
      const fsBtn = await evalIn(cdp, `JSON.parse(JSON.stringify(document.getElementById('go-fs').getBoundingClientRect()))`);
      await cdp.send("Input.dispatchMouseEvent", { type: "mousePressed", x: Math.round(fsBtn.left + 10), y: Math.round(fsBtn.top + 10), button: "left", clickCount: 1 });
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: Math.round(fsBtn.left + 10), y: Math.round(fsBtn.top + 10), button: "left", clickCount: 1 });
      await new Promise((r) => setTimeout(r, 400));
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 300, y: 200 });
      await new Promise((r) => setTimeout(r, 350));
      const fsInfo = await evalIn(cdp, `(() => { const h = document.querySelector('rdm-pill'); return { fs: !!document.fullscreenElement, display: h?.style.display, topLayer: h ? h.matches(':popover-open') : false }; })()`);
      assert.equal(fsInfo.fs, true, `Must be in fullscreen: ${JSON.stringify(fsInfo)}`);
      assert.equal(fsInfo.display, "block", "Pill must stay visible in fullscreen on mouse move");
      assert.equal(fsInfo.topLayer, true, "Pill must sit in Top Layer (:popover-open) during fullscreen");
      // Rest mouse for 2.9 s -> pill must fade/hide together with site controls
      await new Promise((r) => setTimeout(r, 2900));
      const fsAfterIdle = await evalIn(cdp, `document.querySelector('rdm-pill')?.style.display`);
      assert.equal(fsAfterIdle, "none", "Pill must hide in fullscreen when mouse rests");
      await evalIn(cdp, `document.exitFullscreen().catch(()=>{})`, true);
    });

    // Case 4: Download takeover — extensionless gzipped Content-Disposition + redirect + POST + blank tab close + crash recovery
    await runCase("CDP-4: Extensionless gzipped Content-Disposition, redirect first_url, POST body, blank tab close, crash recovery", async () => {
      setMockCfg(mockDir, { mode: "take" });
      await nav(`${baseUrl}/downloads`);
      const beforeCount = readMockLogs(mockDir).filter((l) => l.req.type === "offer").length;

      // Helper: real mouse click on element so Chrome treats every download as a genuine user click
      const clickEl = async (sel) => {
        const r = await evalIn(cdp, `JSON.parse(JSON.stringify(document.querySelector('${sel}').getBoundingClientRect()))`);
        const x = Math.round(r.left + Math.min(20, r.width / 2));
        const y = Math.round(r.top + Math.min(10, r.height / 2));
        await cdp.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 });
        await cdp.send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
      };

      // 4a) Extensionless gzipped Content-Disposition RFC 5987
      await clickEl("#dl-extless");
      await new Promise((r) => setTimeout(r, 1000));
      let offers = readMockLogs(mockDir).filter((l) => l.req.type === "offer").slice(beforeCount);
      const extless = offers.find((o) => o.req.item.url.includes("/dl/extless"));
      assert.ok(extless, `Extensionless download not offered: ${JSON.stringify(offers.map((o) => o.req.item.url))}`);
      assert.equal(extless.req.item.file_name, "hello world.zip");
      assert.equal(extless.req.item.compressed, true);
      assert.equal(extless.req.item.disposition, true);

      // 4b) Redirected download preserves first_url
      await clickEl("#dl-redirect");
      await new Promise((r) => setTimeout(r, 1000));
      offers = readMockLogs(mockDir).filter((l) => l.req.type === "offer").slice(beforeCount);
      const redir = offers.find((o) => o.req.item.url.includes("/dl/redirect") || (o.req.item.first_url || "").includes("/dl/redirect"));
      assert.ok(redir, `Redirected download must be offered: ${JSON.stringify(offers.map((o) => ({ u: o.req.item.url, f: o.req.item.final_url, first: o.req.item.first_url })))}`);
      assert.ok((redir.req.item.final_url || redir.req.item.url).includes("/dl/final-archive.zip"));

      // 4c) POST form download carries body + content_type
      await clickEl("#post-btn");
      await new Promise((r) => setTimeout(r, 1000));
      offers = readMockLogs(mockDir).filter((l) => l.req.type === "offer").slice(beforeCount);
      const postOffer = offers.find((o) => o.req.item.url.includes("/dl/post-export"));
      assert.ok(postOffer, `POST download must be offered: ${JSON.stringify(offers.map((o) => o.req.item.url))}`);
      assert.equal(postOffer.req.item.method, "POST");
      assert.equal(postOffer.req.item.has_body, true);
      assert.equal(postOffer.req.item.body?.type, "form");

      // 4d) Blank target="_blank" download tab closes automatically
      const tabsBefore = (await httpGetJson(`http://127.0.0.1:${cdpPort}/json/list`)).filter((t) => t.type === "page").length;
      await clickEl("#dl-blank");
      await new Promise((r) => setTimeout(r, 1400));
      const tabsAfter = (await httpGetJson(`http://127.0.0.1:${cdpPort}/json/list`)).filter((t) => t.type === "page").length;
      assert.equal(tabsAfter, tabsBefore, "Blank download-only tab must be auto-closed after RDM takes download");

      // 4e) Bridge crash mid-offer: file is NEVER lost — browser completes download on disk!
      setMockCfg(mockDir, { mode: "crash" });
      await clickEl("#dl-crash");
      await new Promise((r) => setTimeout(r, 1800));
      const files = fs.readdirSync(dlDir);
      assert.ok(files.some((f) => f.includes("crash-test") && !f.endsWith(".crdownload")), `Expected crash-test.zip completed on disk when bridge died, got: ${files}`);
      setMockCfg(mockDir, { mode: "take" });
    });

    // Case 5: Referer-locked HLS master + separate audio + .m4s segments filtered + blob manifest
    await runCase("CDP-5: Referer-locked HLS master, separate audio group, .m4s segments filtered, blob manifest captured", async () => {
      await nav(`${baseUrl}/media/hls-page`);
      await new Promise((r) => setTimeout(r, 800));
      // Open extension popup or query SW directly via a helper page (popup.html) to inspect captured media for this tab
      const popupTarget = await cdp.send("Target.createTarget", { url: `chrome-extension://${EXT_ID}/popup.html` });
      await new Promise((r) => setTimeout(r, 600));
      const allTargets = await httpGetJson(`http://127.0.0.1:${cdpPort}/json/list`);
      const pop = allTargets.find((t) => t.id === popupTarget.targetId);
      const popCdp = await new CdpClient(pop.webSocketDebuggerUrl).connect();
      await popCdp.send("Runtime.enable");
      const mediaCheck = await evalIn(
        popCdp,
        `(async () => {
          const tabs = await chrome.tabs.query({ url: '${baseUrl}/media/hls-page' });
          const tid = tabs[0].id;
          const res = await chrome.runtime.sendMessage({ type: 'media', tabId: tid });
          const master = res.media.find((m) => m.url.includes('master.m3u8'));
          const q = master ? await chrome.runtime.sendMessage({ type: 'qualities', entry: master, tabId: tid }) : null;
          return { urls: res.media.map((m) => m.url), hasSeg: res.media.some((m) => m.url.includes('.m4s')), hasBlob: res.media.some((m) => !!m.manifest), q };
        })()`
      );
      popCdp.close();
      await cdp.send("Target.closeTarget", { targetId: popupTarget.targetId });

      assert.equal(mediaCheck.hasSeg, false, ".m4s segments must NEVER enter media list");
      assert.equal(mediaCheck.hasBlob, true, "Blob/page-hook manifest must be captured");
      assert.ok(mediaCheck.q && mediaCheck.q.qualities && mediaCheck.q.qualities.length >= 2, `Referer-locked HLS master must expand qualities: ${JSON.stringify(mediaCheck.q)}`);
      const q1080 = mediaCheck.q.qualities.find((x) => x.height === 1080);
      assert.ok(q1080 && q1080.media && q1080.media.audio && q1080.media.audio.includes("audio.m3u8"), "HLS video must carry paired audio track");
    });

    // Case 6: All frames (http iframe + srcdoc iframe) link collection + <a download> preserved
    await runCase("CDP-7: The button on a hover preview can be reached and clicked, and goes when the mouse goes", async () => {
      setMockCfg(mockDir, { mode: "take" });
      await nav(`${baseUrl}/hover-cards`);
      const wait = (ms) => new Promise((r) => setTimeout(r, ms));
      let at = { x: 5, y: 5 };
      const move = async (x, y, steps = 14, gap = 16) => {
        const a = at;
        for (let i = 1; i <= steps; i++) {
          await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: Math.round(a.x + ((x - a.x) * i) / steps), y: Math.round(a.y + ((y - a.y) * i) / steps) });
          await wait(gap);
        }
        at = { x, y };
      };
      const state = () => evalIn(cdp, `(() => { const h = document.querySelector('rdm-pill'); const m = /translate\\((-?[\\d.]+)px, (-?[\\d.]+)px\\)/.exec(h.style.transform) || []; return { on: h.style.display === 'block', x: +m[1], y: +m[2], videos: document.querySelectorAll('video').length, log: log.join(' ') }; })()`);
      const shot = async (name) => {
        if (!process.env.CDP_SHOTS) return;
        const r = await cdp.send("Page.captureScreenshot", { format: "png" });
        fs.writeFileSync(path.join(process.env.CDP_SHOTS, name + ".png"), Buffer.from(r.data, "base64"));
      };
      for (const [card, steps, gap] of [[0, 30, 30], [1, 4, 10]]) {
        await move(200 + card * 310, 380, 8);
        await wait(400);
        let s = await state();
        assert.ok(s.on, `button must show on card ${card}: ${JSON.stringify(s)}`);
        await move(s.x + 40, s.y + 16, steps, gap);
        await wait(1500);
        const s2 = await state();
        await shot(`card${card}-on-button`);
        assert.ok(s2.on && s2.x === s.x && s2.y === s.y, `button must stay under the mouse: ${JSON.stringify(s2)}`);
        assert.equal(s2.videos, 1, `the preview must go on while the mouse is on the button: ${JSON.stringify(s2)}`);
        const before = readMockLogs(mockDir).length;
        const click = async () => {
          for (const type of ["mousePressed", "mouseReleased"]) await cdp.send("Input.dispatchMouseEvent", { type, x: Math.round(at.x), y: Math.round(at.y), button: "left", clickCount: 1 });
        };
        await click();
        await wait(900);
        await shot(`card${card}-panel`);
        await move(s.x + 10, s.y + 95, 10);
        await click();
        await wait(1300);
        await shot(`card${card}-sent`);
        const sent = readMockLogs(mockDir).slice(before).map((l) => JSON.stringify(l.req)).join("\n");
        assert.ok(sent.includes(`card=${card}`), `the clicked video must reach RDM, got: ${sent.slice(0, 600)}`);
        await move(1200, 700, 12);
        await wait(1300);
        const s3 = await state();
        assert.ok(!s3.on, `button must go when the mouse is away: ${JSON.stringify(s3)}`);
        assert.equal(s3.videos, 0, `the page must hear that the mouse left: ${JSON.stringify(s3)}`);
      }
    });

    await runCase("CDP-8: The button can be reached and used at every kind of player, and its list stays on the screen", async () => {
      const wait = (ms) => new Promise((r) => setTimeout(r, ms));
      const bad = [];
      for (const q of ["", "?rtl=1&light=1"]) {
        await nav(`${baseUrl}/places${q}`);
        for (const id of ["edge", "small", "clip", "under", "aud", "low"]) {
          await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1270, y: 5 });
          await evalIn(cdp, `document.getElementById('${id}').scrollIntoView({ block: 'nearest' })`);
          await wait(1100);
          const r = await evalIn(cdp, `(() => { const e = document.getElementById('${id}').closest('#clipbox') || document.getElementById('${id}'); const b = e.getBoundingClientRect(); return { x: b.left, y: b.top, w: b.width, h: b.height }; })()`);
          let at = { x: r.x + r.w * 0.4, y: r.y + r.h * 0.6 };
          await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at.x - 3, y: at.y });
          await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at.x, y: at.y });
          await wait(300);
          const get = () => evalIn(cdp, `(() => { const h = document.querySelector('rdm-pill'); const m = /translate\\((-?[\\d.]+)px, (-?[\\d.]+)px\\)/.exec(h.style.transform) || []; return { on: h.style.display === 'block', x: +m[1], y: +m[2] }; })()`);
          const s = await get();
          if (!s.on) { bad.push(`${q}${id}: no button`); continue; }
          if (id !== "aud" && (s.x < r.x || s.x + 84 > r.x + r.w + 2 || s.y < r.y - 36 || s.y > r.y + 8)) bad.push(`${q}${id}: button not at the player's top edge ${JSON.stringify({ s, r })}`);
          for (let i = 1; i <= 25; i++) {
            await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at.x + ((s.x + 42 - at.x) * i) / 25, y: at.y + ((s.y + 16 - at.y) * i) / 25 });
            await wait(25);
          }
          await wait(1000);
          const s2 = await get();
          if (!s2.on) { bad.push(`${q}${id}: button gone on the way`); continue; }
          for (const type of ["mousePressed", "mouseReleased"]) await cdp.send("Input.dispatchMouseEvent", { type, x: s2.x + 42, y: s2.y + 16, button: "left", clickCount: 1 });
          await wait(600);
          if (process.env.CDP_SHOTS) {
            const p = await cdp.send("Page.captureScreenshot", { format: "png" });
            fs.writeFileSync(path.join(process.env.CDP_SHOTS, `place-${q ? "rtl-" : ""}${id}.png`), Buffer.from(p.data, "base64"));
          }
          for (const type of ["mousePressed", "mouseReleased"]) await cdp.send("Input.dispatchMouseEvent", { type, x: s2.x + 42, y: s2.y + 16, button: "left", clickCount: 1 });
        }
      }
      assert.deepEqual(bad, []);
    });

    await runCase("CDP-6: All-frames link collection (top + http iframe + srcdoc iframe) & YouTube component install flow", async () => {
      await nav(`${baseUrl}/frames`);
      await new Promise((r) => setTimeout(r, 500));
      const popupTarget = await cdp.send("Target.createTarget", { url: `chrome-extension://${EXT_ID}/popup.html` });
      await new Promise((r) => setTimeout(r, 500));
      const allTargets = await httpGetJson(`http://127.0.0.1:${cdpPort}/json/list`);
      const pop = allTargets.find((t) => t.id === popupTarget.targetId);
      const popCdp = await new CdpClient(pop.webSocketDebuggerUrl).connect();
      await popCdp.send("Runtime.enable");
      const res = await evalIn(
        popCdp,
        `(async () => {
          const tabs = await chrome.tabs.query({ url: '${baseUrl}/frames' });
          const addBefore = 0;
          await chrome.tabs.update(tabs[0].id, { active: true });
          const rAll = await chrome.runtime.sendMessage({ type: 'download-all' });
          // Also verify YouTube formats -> needs_component -> component install -> formats rows
          const f1 = await chrome.runtime.sendMessage({ type: 'formats', url: 'https://www.youtube.com/watch?v=dQw4w9WgXcQ', title: 'Test' });
          const ci = await chrome.runtime.sendMessage({ type: 'component', action: 'install' });
          const f2 = await chrome.runtime.sendMessage({ type: 'formats', url: 'https://www.youtube.com/watch?v=dQw4w9WgXcQ', title: 'Test' });
          return { rAll, f1, ci, f2 };
        })()`
      );
      popCdp.close();
      await cdp.send("Target.closeTarget", { targetId: popupTarget.targetId });

      assert.equal(res.rAll.ok, true, `download-all failed: ${JSON.stringify(res.rAll)}`);
      const adds = readMockLogs(mockDir).filter((l) => l.req.type === "add");
      const lastAdd = adds[adds.length - 1];
      assert.ok(lastAdd, "mock host must receive add batch");
      const urls = lastAdd.req.items.map((i) => i.url);
      assert.ok(urls.some((u) => u.includes("/dl/file1.zip")), "top frame link missing");
      assert.ok(urls.some((u) => u.includes("/dl/iframe-file.zip")), "http iframe link missing");
      assert.ok(urls.some((u) => u.includes("/dl/srcdoc.zip")), "srcdoc iframe link missing");
      const topItem = lastAdd.req.items.find((i) => i.url.includes("/dl/file1.zip"));
      assert.equal(topItem.file_name, "custom-top.zip", "<a download> attribute must be preserved");
      assert.equal(res.f1.reason, "needs_component", "first formats call must report needs_component");
      assert.equal(res.ci.ok, true, "component install must succeed");
      assert.equal(res.f2.ok, true, "second formats call after component install must return rows");
      assert.ok(res.f2.data.rows.length >= 3);
    });

    cdp.close();
  } finally {
    try { proc.kill("SIGTERM"); } catch {}
    server.close();
    // Small wait so child Chrome exits before cleaning tmpDir
    await new Promise((r) => setTimeout(r, 400));
    try { fs.rmSync(tmpRoot, { recursive: true, force: true }); } catch {}
  }

  console.log(`\nCDP browser tests: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
