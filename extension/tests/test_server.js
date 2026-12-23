// Local HTTP test server covering hard real-world cases for RDM extension CDP tests:
// - Strict Trusted Types CSP page (F-01)
// - Shadow DOM + pointer-events:none + gesture overlay + dynamic player + <audio> + fullscreen (F-02, F-03, F-17, F-27)
// - Nested iframes (src, srcdoc, about:blank) (F-18)
// - Extensionless gzipped Content-Disposition RFC 5987 download (F-06, F-11)
// - Redirected download preserving first_url & headers (P21)
// - POST form download (P9)
// - Blank target="_blank" download tab (P11)
// - Referer-locked HLS master with separate audio group + fMP4 .m4s segments (F-04, F-05, F-09)
// - Blob manifest created via URL.createObjectURL (F-09)
// - Extensionless DASH MPD with ContentProtection + clean tracks (F-12, F-36)
"use strict";

const crypto = require("node:crypto");
const http = require("node:http");
const zlib = require("node:zlib");

// 1.2 MB random + 400 KB text so gzipped size is ~1.2 MB (> 1 MB default minSize) AND differs from uncompressed size.
const BIG_PAYLOAD = Buffer.concat([crypto.randomBytes(1200 * 1024), Buffer.alloc(400 * 1024, 0x41)]);
const BIG_GZIP = zlib.gzipSync(BIG_PAYLOAD);

function startTestServer(port = 0) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const u = new URL(req.url, `http://127.0.0.1:${server.address().port}`);
      const p = u.pathname;

      if (p === "/trusted-types") {
        res.writeHead(200, {
          "Content-Type": "text/html; charset=utf-8",
          "Content-Security-Policy": "require-trusted-types-for 'script';",
        });
        res.end(`<!doctype html><html><head><title>Trusted Types Player</title></head><body style="margin:60px">
          <video id="v1" width="480" height="270" controls muted src="/media/sample.mp4" style="display:block;background:#111"></video>
        </body></html>`);
        return;
      }

      if (p === "/hard-players") {
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(`<!doctype html><html><head><title>Hard Players</title></head><body style="margin:60px">
          <div style="margin-bottom:10px">
            <button id="add-late" type="button">Add Late Video</button>
            <button id="go-fs" type="button" onclick="document.getElementById('fs-box').requestFullscreen()">Go FS</button>
          </div>
          <div id="shadow-host" style="width:480px;height:270px;position:relative"></div>
          <audio id="a1" controls src="/media/clip.mp3" style="display:block;width:300px;height:40px;margin-top:20px"></audio>
          <div id="fs-box" style="width:480px;height:270px;background:#000;margin-top:20px">
            <video id="fs-vid" width="480" height="270" muted src="/media/sample.mp4" style="display:block;width:100%;height:100%"></video>
          </div>
          <script>
            const host = document.getElementById('shadow-host');
            const sr = host.attachShadow({ mode: 'open' });
            const wrap = document.createElement('div');
            wrap.style.cssText = 'position:relative;width:480px;height:270px;background:#222';
            const v = document.createElement('video');
            v.src = '/media/sample.mp4';
            v.muted = true;
            v.style.cssText = 'width:480px;height:270px;pointer-events:none;display:block';
            const overlay = document.createElement('div');
            overlay.id = 'gesture-overlay';
            overlay.style.cssText = 'position:absolute;inset:0;z-index:5;background:rgba(0,0,0,0.01)';
            wrap.append(v, overlay);
            sr.append(wrap);
            document.getElementById('add-late').addEventListener('click', () => {
              const lv = document.createElement('video');
              lv.id = 'late-vid';
              lv.src = '/media/late.mp4';
              lv.style.cssText = 'display:block;width:320px;height:180px;background:#333;margin-top:16px';
              document.body.appendChild(lv);
            });
          </script>
        </body></html>`);
        return;
      }

      if (p === "/frames") {
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(`<!doctype html><html><head><title>Frames Page</title></head><body style="margin:20px">
          <a href="/dl/file1.zip" download="custom-top.zip">Top Zip</a>
          <iframe id="f-http" src="/frame-inner" width="400" height="220"></iframe>
          <iframe id="f-srcdoc" width="400" height="120" srcdoc='<a href="http://127.0.0.1:${server.address().port}/dl/srcdoc.zip">Srcdoc Link</a>'></iframe>
        </body></html>`);
        return;
      }

      if (p === "/frame-inner") {
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(`<!doctype html><html><body>
          <a href="/dl/iframe-file.zip">Iframe Zip</a>
          <video id="fv" width="320" height="180" muted src="/media/sample.mp4" style="display:block;background:#111"></video>
        </body></html>`);
        return;
      }

      if (p === "/downloads") {
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(`<!doctype html><html><head><title>Download Tests</title></head><body>
          <a id="dl-extless" href="/dl/extless">Extensionless Gzipped Zip</a>
          <a id="dl-redirect" href="/dl/redirect">Redirected Zip</a>
          <a id="dl-blank" href="/dl/extless" target="_blank">Blank Tab Download</a>
          <a id="dl-crash" href="/dl/crash-test.zip">Crash Recovery File</a>
          <form id="post-form" method="POST" action="/dl/post-export">
            <input type="hidden" name="token" value="sec123">
            <input type="hidden" name="format" value="zip">
            <button id="post-btn" type="submit">POST Export</button>
          </form>
        </body></html>`);
        return;
      }

      if (p === "/dl/extless") {
        res.writeHead(200, {
          "Content-Type": "application/zip",
          "Content-Encoding": "gzip",
          "Content-Disposition": "attachment; filename*=UTF-8''hello%20world.zip",
          "Content-Length": String(BIG_GZIP.length),
        });
        res.end(BIG_GZIP);
        return;
      }

      if (p === "/dl/redirect") {
        res.writeHead(302, { Location: "/dl/final-archive.zip" });
        res.end();
        return;
      }

      if (p === "/dl/final-archive.zip" || p === "/dl/crash-test.zip" || p === "/dl/file1.zip" || p === "/dl/iframe-file.zip" || p === "/dl/srcdoc.zip") {
        res.writeHead(200, {
          "Content-Type": "application/zip",
          "Content-Disposition": `attachment; filename="${p.split("/").pop()}"`,
          "Content-Length": String(BIG_PAYLOAD.length),
        });
        res.end(BIG_PAYLOAD);
        return;
      }

      if (p === "/dl/post-export") {
        const chunks = [];
        req.on("data", (c) => chunks.push(c));
        req.on("end", () => {
          res.writeHead(200, {
            "Content-Type": "application/zip",
            "Content-Disposition": 'attachment; filename="post-result.zip"',
            "Content-Length": String(BIG_PAYLOAD.length),
          });
          res.end(BIG_PAYLOAD);
        });
        return;
      }

      if (p === "/media/hls-page") {
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(`<!doctype html><html><head><title>(2) HLS Test Video - Aparat</title></head><body style="margin:60px">
          <video id="hls-v" width="480" height="270" controls muted style="display:block;background:#111"></video>
          <script>
            (async () => {
              // Trigger Referer-locked HLS master + fMP4 segment requests + blob manifest
              const m = await fetch('/media/master.m3u8');
              const txt = await m.text();
              await fetch('/media/seg-001.m4s');
              const b = new Blob([txt], { type: 'application/vnd.apple.mpegurl' });
              window.__blobManifestUrl = URL.createObjectURL(b);
              window.__hlsReady = true;
            })();
          </script>
        </body></html>`);
        return;
      }

      if (p === "/media/master.m3u8") {
        // Strictly require Referer from our page (tests F-05!)
        if (!req.headers.referer || !req.headers.referer.includes("/media/hls-page")) {
          res.writeHead(403, { "Content-Type": "text/plain" });
          res.end("Missing Referer");
          return;
        }
        res.writeHead(200, { "Content-Type": "application/vnd.apple.mpegurl" });
        res.end([
          "#EXTM3U",
          '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="aud",NAME="Main",DEFAULT=YES,URI="/media/audio.m3u8"',
          '#EXT-X-STREAM-INF:BANDWIDTH=3500000,RESOLUTION=1920x1080,AUDIO="aud"',
          "/media/v1080.m3u8",
          '#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=1280x720,AUDIO="aud"',
          "/media/v720.m3u8",
        ].join("\n"));
        return;
      }

      if (p === "/media/v1080.m3u8" || p === "/media/v720.m3u8" || p === "/media/audio.m3u8") {
        res.writeHead(200, { "Content-Type": "application/vnd.apple.mpegurl" });
        res.end('#EXTM3U\n#EXT-X-MAP:URI="/media/init.mp4"\n#EXTINF:6.0,\n/media/seg-001.m4s\n#EXT-X-ENDLIST\n');
        return;
      }

      if (p === "/media/seg-001.m4s" || p === "/media/init.mp4") {
        res.writeHead(200, { "Content-Type": "video/mp4", "Content-Length": String(600 * 1024) });
        res.end(Buffer.alloc(600 * 1024, 0));
        return;
      }

      if (p === "/places") {
        // One player per case, each placed as real sites place them. ?rtl=1, ?light=1
        const rtl = /rtl=1/.test(req.url), light = /light=1/.test(req.url);
        const v = (id, w, h, st = "") => `<video id="${id}" muted controls src="/media/sample.mp4?${id}" style="width:${w}px;height:${h}px;background:#456;display:block;${st}"></video>`;
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(`<!doctype html><html dir="${rtl ? "rtl" : "ltr"}"><title>Places</title><body style="margin:0;background:${light ? "#fff" : "#161616"};color:#888;font:14px sans-serif">
          ${v("edge", 420, 236)}
          <div style="display:flex;gap:16px;padding:16px;flex-wrap:wrap">
            ${v("small", 200, 112)}
            <div id="clipbox" style="width:320px;height:180px;overflow:hidden;border-radius:12px">${v("clip", 480, 270)}</div>
            <div style="position:relative;width:360px;height:202px">${v("under", 360, 202, "pointer-events:none")}<a href="#x" id="layer" style="position:absolute;inset:0"></a></div>
            <audio id="aud" controls src="/media/sample.mp4?aud" style="width:300px;height:44px"></audio>
          </div>
          <div style="padding:16px">${v("low", 640, 360)}</div></body></html>`);
        return;
      }
      if (p === "/hover-cards") {
        // Cards that play a preview only while hovered and throw the <video> away on leave (news and video grids).
        res.writeHead(200, { "Content-Type": "text/html" });
        res.end(`<!doctype html><title>Cards</title><body style="margin:0;background:#161616;color:#eee;font:14px sans-serif">
          <h2 style="margin:20px 40px">Explore</h2>
          <div id="grid" style="display:flex;gap:12px;margin:0 40px"></div>
          <script>
            window.log = [];
            for (let i = 0; i < 3; i++) {
              const c = document.createElement("div");
              c.id = "card" + i;
              c.style.cssText = "width:298px;height:420px;border-radius:10px;overflow:hidden;background:#5b4a3a;position:relative";
              c.innerHTML = '<div style="position:absolute;bottom:0;padding:12px">Card ' + i + '</div>';
              c.addEventListener("mouseenter", () => {
                log.push("enter" + i);
                if (c.querySelector("video")) return;
                const v = document.createElement("video");
                v.muted = true; v.src = "/media/sample.mp4?card=" + i;
                v.style.cssText = "width:100%;height:100%;object-fit:cover;background:#7a5c3c";
                c.prepend(v);
              });
              c.addEventListener("mouseleave", () => {
                log.push("leave" + i);
                const v = c.querySelector("video");
                if (v) { v.removeAttribute("src"); v.load(); v.remove(); }
              });
              grid.append(c);
            }
          </script>`);
        return;
      }
      if (p === "/media/sample.mp4" || p === "/media/late.mp4") {
        res.writeHead(200, { "Content-Type": "video/mp4", "Content-Length": String(500 * 1024) });
        res.end(Buffer.alloc(500 * 1024, 0));
        return;
      }

      if (p === "/media/clip.mp3") {
        res.writeHead(200, { "Content-Type": "audio/mpeg", "Content-Length": String(40 * 1024) });
        res.end(Buffer.alloc(40 * 1024, 0));
        return;
      }

      res.writeHead(404);
      res.end("not found");
    });

    server.listen(port, "127.0.0.1", () => {
      resolve({ server, port: server.address().port });
    });
  });
}

if (require.main === module) {
  startTestServer(Number(process.argv[2] || 0)).then(({ port }) => {
    console.log(`RDM test server listening on http://127.0.0.1:${port}`);
  });
}

module.exports = { startTestServer };
