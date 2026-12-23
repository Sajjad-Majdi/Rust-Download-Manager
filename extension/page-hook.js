// Page-world (MAIN) media & manifest observer for RDM.
// Watches fetch, XHR, Response.prototype (fallback + tee()), and Blob URLs for HLS/DASH manifests
// and site player API answers. Strictly read-only: never modifies page responses or throws into page code.
(() => {
  if (window.__rdmPageHook) return;
  window.__rdmPageHook = true;

  const MAX_TEXT = 512 * 1024;
  const MANIFEST_URL_RE = /\.(m3u8|mpd)(?:[?#]|$)|\/(manifest|playlist|master|hls|dash)\b/i;
  const MANIFEST_CT_RE = /mpegurl|dash\+xml|vnd\.apple\.mpegurl/i;
  const API_URL_RE =
    /\/youtubei\/v1\/player\b|\/graphql\b|TweetResultByRestId|TweetDetail|HomeTimeline|UserTweets|videos\/tweet\/config|broadcasts\/show|\/api\/v1\/(?:media|clips|feed)\/|player\.vimeo\.com\/video\/\d+\/config|\/api\/(?:item|recommend|post)\/|aparat\.com\/(?:api\/fa\/v1\/video|etc\/api\/video)/i;
  const SEGMENT_RE = /\.(m4s|cmfv|cmfa|ts)(?:[?#]|$)|[?&](?:bytestart|byteend|range|rn|rbuf|sq)=/i;

  function post(payload) {
    try {
      window.postMessage({ __rdmHook: 1, ...payload }, "*");
    } catch {}
  }

  function absUrl(u) {
    try {
      return new URL(String(u || ""), location.href).href;
    } catch {
      return String(u || "");
    }
  }

  function classifyManifest(text, url, ct) {
    if (typeof text !== "string" || !text.length) return "";
    const head = text.slice(0, 512).replace(/^\uFEFF/, "").trimStart();
    if (head.startsWith("#EXTM3U")) return "hls";
    if (head.startsWith("<") && (head.includes("<MPD") || head.includes(":MPD") || text.slice(0, 2048).includes("<MPD"))) {
      return "dash";
    }
    if (ct && /mpegurl/i.test(ct) && text.includes("#EXT")) return "hls";
    if (ct && /dash\+xml/i.test(ct) && text.includes("MPD")) return "dash";
    return "";
  }

  // YouTube's player answers hold every quality of a video: kept per video, so the list is there at the click.
  const ytSeen = new Map(); // video id -> compactYt()

  function compactYt(pr) {
    const vd = pr && pr.videoDetails;
    const af = pr && pr.streamingData && pr.streamingData.adaptiveFormats;
    if (!vd || !vd.videoId || vd.isLive || !Array.isArray(af) || !af.length) return null;
    return {
      videoId: String(vd.videoId),
      title: String(vd.title || ""),
      seconds: Number(vd.lengthSeconds) || 0,
      formats: af.map((f) => ({
        w: f.width || 0,
        h: f.height || 0,
        fps: f.fps || 0,
        mime: String(f.mimeType || ""),
        len: Number(f.contentLength) || 0,
        rate: f.averageBitrate || f.bitrate || 0,
        drc: !!f.isDrc,
        dub: !!(f.audioTrack && f.audioTrack.audioIsDefault === false),
      })),
    };
  }

  function rememberYt(pr) {
    const c = compactYt(pr);
    if (!c) return;
    ytSeen.delete(c.videoId);
    ytSeen.set(c.videoId, c);
    if (ytSeen.size > 60) ytSeen.delete(ytSeen.keys().next().value);
  }

  function ytFormats(videoId) {
    if (window.ytInitialPlayerResponse) rememberYt(window.ytInitialPlayerResponse);
    for (const p of document.querySelectorAll(".html5-video-player")) {
      try {
        if (typeof p.getPlayerResponse === "function") rememberYt(p.getPlayerResponse());
      } catch {}
    }
    return ytSeen.get(videoId) || null;
  }

  function inspectText(url, ct, text, extra) {
    if (typeof text !== "string" || !text) return;
    if (/\/youtubei\/v1\/player\b/.test(url)) {
      try {
        rememberYt(JSON.parse(text));
      } catch {}
      return;
    }
    const clipped = text.length > MAX_TEXT ? text.slice(0, MAX_TEXT) : text;
    const fmt = classifyManifest(clipped, url, ct);
    if (fmt) {
      post({
        kind: "manifest",
        format: fmt,
        url: absUrl(url),
        text: clipped,
        ...(extra || {}),
      });
      return;
    }
    if (API_URL_RE.test(url)) {
      post({
        kind: "api",
        url: absUrl(url),
        ct: ct || "",
        text: clipped,
      });
    }
  }

  function maybeInteresting(url, ct, cl) {
    if (!url || SEGMENT_RE.test(url)) return false;
    if (MANIFEST_CT_RE.test(ct || "") || MANIFEST_URL_RE.test(url) || API_URL_RE.test(url)) return true;
    // Only inspect generic XML/text/binary responses when small and bounded so we never buffer huge streams.
    if (ct && /^(?:text\/xml|application\/xml)/i.test(ct) && (!cl || cl <= MAX_TEXT)) return true;
    if (ct && /^(?:text\/plain|application\/octet-stream)/i.test(ct) && cl > 0 && cl <= MAX_TEXT) return true;
    return false;
  }

  // ───── 1. Wrap window.fetch (non-destructive via Response.prototype.clone) ─────

  const origFetch = window.fetch;
  let fetchWrapped = false;
  if (typeof origFetch === "function") {
    try {
      const wrappedFetch = function (input, init) {
        const reqUrl = absUrl(typeof input === "string" ? input : input && input.url ? input.url : "");
        const p = origFetch.apply(this, arguments);
        try {
          if (p && typeof p.then === "function") {
            p.then((res) => {
              try {
                if (!res || !res.ok || res.type === "opaque") return;
                const url = res.url || reqUrl;
                const ct = (res.headers && res.headers.get("content-type")) || "";
                const cl = parseInt((res.headers && res.headers.get("content-length")) || "0", 10) || 0;
                if (cl > 4 * 1024 * 1024) return;
                if (!maybeInteresting(url, ct, cl)) return;
                const copy = res.clone();
                copy.text().then((txt) => inspectText(url, ct, txt)).catch(() => {});
              } catch {}
            }).catch(() => {});
          }
        } catch {}
        return p;
      };
      Object.defineProperty(window, "fetch", {
        value: wrappedFetch,
        writable: true,
        configurable: true,
      });
      fetchWrapped = window.fetch === wrappedFetch;
    } catch {}
  }

  // ───── 2. Response.prototype tap (fallback when fetch is frozen/cached, plus tee() stream tap) ─────

  const seenResp = new WeakSet();
  function shouldTapResponse(res) {
    try {
      if (!res || seenResp.has(res) || !res.ok || res.type === "opaque") return false;
      const url = res.url || "";
      const ct = (res.headers && res.headers.get("content-type")) || "";
      const cl = parseInt((res.headers && res.headers.get("content-length")) || "0", 10) || 0;
      return maybeInteresting(url, ct, cl);
    } catch {
      return false;
    }
  }

  if (typeof Response !== "undefined" && Response.prototype) {
    for (const method of ["text", "json"]) {
      const orig = Response.prototype[method];
      if (typeof orig !== "function") continue;
      try {
        Response.prototype[method] = function () {
          const tap = !fetchWrapped && shouldTapResponse(this);
          const url = tap ? this.url : "";
          const ct = tap ? (this.headers && this.headers.get("content-type")) || "" : "";
          if (tap) seenResp.add(this);
          const p = orig.apply(this, arguments);
          if (tap && p && typeof p.then === "function") {
            p.then((val) => {
              try {
                const txt = typeof val === "string" ? val : JSON.stringify(val);
                inspectText(url, ct, txt);
              } catch {}
            }).catch(() => {});
          }
          return p;
        };
      } catch {}
    }

    // Also tap Response.prototype.body via tee() when players stream manifests/API responses directly.
    if (!fetchWrapped) {
      const desc = Object.getOwnPropertyDescriptor(Response.prototype, "body");
      if (desc && typeof desc.get === "function" && desc.configurable) {
        try {
          Object.defineProperty(Response.prototype, "body", {
            configurable: true,
            enumerable: desc.enumerable,
            get() {
              const stream = desc.get.call(this);
              if (stream && typeof stream.tee === "function" && shouldTapResponse(this)) {
                seenResp.add(this);
                const url = this.url || "";
                const ct = (this.headers && this.headers.get("content-type")) || "";
                try {
                  const [pageStream, tapStream] = stream.tee();
                  (async () => {
                    const reader = tapStream.getReader();
                    const dec = new TextDecoder();
                    let buf = "";
                    try {
                      while (buf.length < MAX_TEXT) {
                        const { done, value } = await reader.read();
                        if (done) break;
                        buf += dec.decode(value, { stream: true });
                      }
                      buf += dec.decode();
                      inspectText(url, ct, buf);
                    } catch {} finally {
                      reader.cancel().catch(() => {});
                    }
                  })();
                  return pageStream;
                } catch {}
              }
              return stream;
            },
          });
        } catch {}
      }
    }
  }

  // ───── 3. Wrap XMLHttpRequest ─────

  if (typeof XMLHttpRequest !== "undefined" && XMLHttpRequest.prototype) {
    const origOpen = XMLHttpRequest.prototype.open;
    const origSend = XMLHttpRequest.prototype.send;
    const xhrUrl = new WeakMap();
    try {
      XMLHttpRequest.prototype.open = function (_method, url) {
        try {
          xhrUrl.set(this, absUrl(url));
        } catch {}
        return origOpen.apply(this, arguments);
      };
      XMLHttpRequest.prototype.send = function () {
        try {
          this.addEventListener("load", function () {
            try {
              if (this.status < 200 || this.status >= 300) return;
              const url = this.responseURL || xhrUrl.get(this) || "";
              const ct = this.getResponseHeader("content-type") || "";
              if (!maybeInteresting(url, ct)) return;
              if (!this.responseType || this.responseType === "text") {
                inspectText(url, ct, this.responseText);
              } else if (this.responseType === "json" && this.response) {
                inspectText(url, ct, JSON.stringify(this.response));
              } else if (this.responseType === "arraybuffer" && this.response && this.response.byteLength <= MAX_TEXT) {
                const txt = new TextDecoder().decode(this.response);
                inspectText(url, ct, txt);
              }
            } catch {}
          });
        } catch {}
        return origSend.apply(this, arguments);
      };
    } catch {}
  }

  // ───── 4. Watch URL.createObjectURL for blob: manifests ─────

  if (typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
    const origCreate = URL.createObjectURL;
    try {
      URL.createObjectURL = function (obj) {
        const blobUrl = origCreate.apply(this, arguments);
        try {
          if (obj instanceof Blob && obj.size > 0 && obj.size <= MAX_TEXT) {
            const ct = (obj.type || "").toLowerCase();
            if (!ct || MANIFEST_CT_RE.test(ct) || /text|xml|octet-stream/.test(ct)) {
              obj.text().then((txt) => {
                const fmt = classifyManifest(txt, blobUrl, ct);
                if (fmt) {
                  post({
                    kind: "manifest",
                    format: fmt,
                    url: location.href,
                    blobUrl,
                    text: txt.slice(0, MAX_TEXT),
                    inline: true,
                  });
                }
              }).catch(() => {});
            }
          }
        } catch {}
        return blobUrl;
      };
    } catch {}
  }

  // ───── 5. Page-world metadata query bridge (for React Fiber / inline window state in sites.js) ─────

  function findReactVideoId(el) {
    let cur = el;
    let depth = 0;
    while (cur && depth < 12) {
      try {
        const keys = Object.getOwnPropertyNames(cur);
        for (const k of keys) {
          if (!k.startsWith("__reactFiber$") && !k.startsWith("__reactProps$")) continue;
          let node = cur[k];
          let hops = 0;
          while (node && hops < 18) {
            const p = node.memoizedProps || node;
            const id =
              p?.coreVideoPlayerMetaData?.videoFBID ||
              p?.videoFBID ||
              p?.videoId ||
              p?.videoData?.video_id ||
              p?.media?.pk ||
              p?.media?.id ||
              p?.post?.id;
            if (id) return String(id);
            node = node.return;
            hops++;
          }
        }
      } catch {}
      cur = cur.parentElement;
      depth++;
    }
    return "";
  }

  window.addEventListener("message", (e) => {
    if (e.source !== window || !e.data || e.data.__rdmQuery !== 1) return;
    const { id, kind, tag, arg } = e.data;
    let data = null;
    try {
      if (kind === "video-meta" && tag) {
        const el = document.querySelector(`[data-rdm-q="${CSS.escape(tag)}"]`);
        if (el) data = { videoId: findReactVideoId(el) };
      } else if (kind === "yt-formats") {
        data = ytFormats(String(arg || ""));
      } else if (kind === "page-state") {
        const out = {};
        if (window.ytInitialPlayerResponse) {
          const vd = window.ytInitialPlayerResponse.videoDetails || {};
          out.youtube = {
            videoId: vd.videoId || "",
            title: vd.title || "",
            lengthSeconds: Number(vd.lengthSeconds) || 0,
            isLive: !!vd.isLiveContent,
          };
        }
        if (window.playerConfig || window.clip_page_config) {
          const cfg = window.playerConfig || window.clip_page_config;
          try {
            out.vimeo = JSON.stringify(cfg).slice(0, MAX_TEXT);
          } catch {}
        }
        if (window.__UNIVERSAL_DATA_FOR_REHYDRATION__ || window.SIGI_STATE) {
          try {
            out.tiktok = JSON.stringify(window.__UNIVERSAL_DATA_FOR_REHYDRATION__ || window.SIGI_STATE).slice(0, MAX_TEXT);
          } catch {}
        }
        if (window.__NEXT_DATA__) {
          try {
            out.nextData = JSON.stringify(window.__NEXT_DATA__).slice(0, MAX_TEXT);
          } catch {}
        }
        data = out;
      }
    } catch {}
    try {
      window.postMessage({ __rdmReply: 1, id, data }, "*");
    } catch {}
  });
})();
