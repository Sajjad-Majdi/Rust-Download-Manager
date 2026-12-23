// Modular per-site media adapters for RDM.
// Loaded in ISOLATED world before content.js (and require-able in Node for unit tests).
// Covers: YouTube (via engine `formats` with kind:"page"), X/Twitter, Instagram, Facebook,
// Vimeo, Reddit, TikTok, Aparat, and Telegram Web (with honest reporting of MTProto SW streams).

(function (root) {
  const M = root.RDMMedia || (typeof require === "function" ? require("./media.js") : {});

  const store = {
    x: new Map(),         // tweetOrMediaId -> { title, entries[] }
    instagram: new Map(), // idOrCode -> { title, entries[] }
    facebook: new Map(),  // videoId -> { title, entries[] }
    vimeo: new Map(),     // videoId -> { title, duration, entries[] }
    reddit: new Map(),    // postOrMediaId -> { title, entries[] }
    tiktok: new Map(),    // itemId -> { title, entries[] }
    aparat: new Map(),    // videoHash -> { title, duration, entries[] }
  };

  function safeJson(text) {
    try {
      return JSON.parse(text);
    } catch {
      return null;
    }
  }

  function unescapeXml(s) {
    if (typeof s !== "string") return "";
    return s
      .replace(/\\u003C/gi, "<")
      .replace(/\\u003E/gi, ">")
      .replace(/\\u0026/gi, "&")
      .replace(/\\\//g, "/")
      .replace(/\\"/g, '"')
      .replace(/\\n/g, "\n");
  }

  function hostOf(url) {
    try {
      return new URL(url).hostname.toLowerCase();
    } catch {
      return "";
    }
  }

  function walkObj(obj, fn, depth = 0, seen = new WeakSet()) {
    if (!obj || typeof obj !== "object" || depth > 22) return;
    if (seen.has(obj)) return;
    seen.add(obj);
    fn(obj);
    if (Array.isArray(obj)) {
      for (let i = 0; i < obj.length; i++) walkObj(obj[i], fn, depth + 1, seen);
    } else {
      for (const k of Object.keys(obj)) walkObj(obj[k], fn, depth + 1, seen);
    }
  }

  function pushMapEntry(map, id, title, entries) {
    if (!id || !entries || !entries.length) return;
    const key = String(id);
    const prev = map.get(key) || { title: "", entries: [] };
    const seenUrl = new Set(prev.entries.map((e) => e.url + "|" + (e.manifest ? "m" : "")));
    for (const e of entries) {
      const k = e.url + "|" + (e.manifest ? "m" : "");
      if (!seenUrl.has(k)) {
        seenUrl.add(k);
        prev.entries.push(e);
      }
    }
    if (title && !prev.title) prev.title = M.cleanTitle ? M.cleanTitle(title) : title;
    map.set(key, prev);
    if (map.size > 120) map.delete(map.keys().next().value);
  }

  // ───── 1. YouTube (uses engine `formats` request with kind:"page") ─────

  const CARD_LINKS = 'a[href*="/watch?v="], a[href*="/shorts/"]';
  const PREVIEW = "ytd-video-preview, #inline-preview-player, #video-preview";

  const youtube = {
    name: "youtube",
    matches(url) {
      return /(^|\.)(youtube\.com|youtube-nocookie\.com)$/i.test(hostOf(url));
    },
    watchUrl(pageUrl) {
      try {
        const u = new URL(pageUrl);
        if (u.pathname === "/watch" && u.searchParams.get("v")) {
          return { videoId: u.searchParams.get("v"), url: `https://www.youtube.com/watch?v=${u.searchParams.get("v")}` };
        }
        const m = /^\/(?:shorts|live|embed)\/([A-Za-z0-9_-]{6,})/.exec(u.pathname);
        if (m) return { videoId: m[1], url: `https://www.youtube.com/watch?v=${m[1]}` };
      } catch {}
      return null;
    },
    // The title that stands on the page beside a link to this video (the longest text of such a link).
    cardTitle(el, videoId) {
      const doc = el && el.ownerDocument;
      if (!doc || typeof doc.querySelectorAll !== "function" || !/^[\w-]+$/.test(videoId)) return "";
      let best = "";
      for (const a of doc.querySelectorAll(`a[href*="${videoId}"]`)) {
        const s = String(a.getAttribute("title") || a.textContent || "").replace(/\s+/g, " ").trim();
        if (s.length > best.length && s.length < 300 && !/^[\d:\s]+$/.test(s)) best = s;
      }
      return best;
    },
    // The card under the mouse: its thumbnail link. It is there before any hover preview, and under one that plays.
    cardAt(doc, x, y) {
      if (!doc || typeof doc.elementsFromPoint !== "function") return null;
      let preview = null;
      for (const el of doc.elementsFromPoint(x, y)) {
        if (!el.closest) continue;
        const pv = el.closest(PREVIEW);
        if (pv) {
          preview = preview || pv;
          continue;
        }
        if (el.closest("#movie_player, #shorts-player")) return null; // the page's own player: as on any site
        const a = el.closest(CARD_LINKS);
        if (!a || !a.querySelector("img, yt-image, yt-thumbnail-view-model, ytd-thumbnail")) continue;
        const r = a.getBoundingClientRect();
        if (r.width < 160 || r.height < 90 || x < r.left || x > r.right || y < r.top || y > r.bottom) continue;
        const w = this.linkVideo(a);
        if (w) return { el: a, videoId: w.videoId };
      }
      // the preview hides its card from the hit test: it names its own video
      const w = preview && this.linkVideo(preview.querySelector(CARD_LINKS));
      return w ? { el: preview, videoId: w.videoId } : null;
    },
    linkVideo(a) {
      try {
        return a ? this.watchUrl(new URL(a.getAttribute("href"), "https://www.youtube.com/").href) : null;
      } catch {
        return null;
      }
    },
    // The video of the card or hover preview `el` plays in. The main player has none: there the page's address counts.
    cardUrl(el) {
      if (!el || typeof el.closest !== "function") return null;
      const LINKS = CARD_LINKS;
      const read = (a) => this.linkVideo(a);
      if (el.matches && el.matches(PREVIEW)) {
        const inside = read(el.querySelector(LINKS));
        if (inside) return inside;
      }
      if (el.closest("#movie_player, #shorts-player") && !el.closest(PREVIEW)) return null;
      const own = el.closest("a[href]");
      if (own && read(own)) return read(own);
      let p = el.parentElement;
      for (let i = 0; p && i < 14; i++, p = p.parentElement) {
        const ids = new Map();
        for (const a of p.querySelectorAll(LINKS)) {
          const w = read(a);
          if (w) ids.set(w.videoId, w);
          if (ids.size > 1) break;
        }
        if (ids.size === 1) return [...ids.values()][0];
        if (ids.size > 1) break;
      }
      // the preview floats over the card: the link that lies under it
      const doc = el.ownerDocument;
      const r = typeof el.getBoundingClientRect === "function" ? el.getBoundingClientRect() : null;
      if (r && r.width && doc && typeof doc.elementsFromPoint === "function") {
        for (const x of doc.elementsFromPoint(r.left + r.width / 2, r.top + r.height / 2)) {
          const a = x.closest && x.closest(LINKS);
          if (a && read(a)) return read(a);
        }
      }
      return null;
    },
    resolve(el, pageUrl, docTitle) {
      const card = this.cardUrl(el);
      const w = card || this.watchUrl(pageUrl);
      if (!w) return null;
      if (card) docTitle = this.cardTitle(el, card.videoId);
      return {
        mode: "page_formats",
        site: "youtube",
        pageUrl: w.url,
        videoId: w.videoId,
        title: M.cleanTitle ? M.cleanTitle(docTitle) : docTitle || "",
      };
    },
  };

  // ───── 2. X / Twitter ─────

  const xSite = {
    name: "x",
    matches(url) {
      return /(^|\.)(x\.com|twitter\.com)$/i.test(hostOf(url));
    },
    parseApi(text) {
      const data = safeJson(text);
      if (!data) return 0;
      let count = 0;
      walkObj(data, (node) => {
        if (!node || typeof node !== "object") return;
        // GraphQL Tweet object with extended_entities / legacy
        const tweetId = node.rest_id || node.id_str || "";
        const legacy = node.legacy || node;
        const fullText = typeof legacy.full_text === "string" ? legacy.full_text.replace(/https:\/\/t\.co\/\S+/g, "").trim().slice(0, 90) : "";
        const mediaList =
          legacy?.extended_entities?.media ||
          legacy?.entities?.media ||
          (node.video_info ? [node] : null);
        if (!Array.isArray(mediaList)) return;
        for (const m of mediaList) {
          const vi = m && m.video_info;
          if (!vi || !Array.isArray(vi.variants)) continue;
          const dur = (vi.duration_millis || 0) / 1000;
          const entries = [];
          for (const v of vi.variants) {
            if (!v || !/^https?:/i.test(v.url || "")) continue;
            const ct = (v.content_type || "").toLowerCase();
            if (ct.includes("mpegurl") || /\.m3u8(?:[?#]|$)/i.test(v.url)) {
              entries.push({ url: v.url, type: "video/hls", format: "HLS", duration: dur, name: fullText });
            } else if (ct.includes("mp4") || /\.mp4(?:[?#]|$)/i.test(v.url)) {
              const h = M.heightFromUrl ? M.heightFromUrl(v.url) : 0;
              entries.push({
                url: v.url,
                type: "video/mp4",
                format: "MP4",
                height: h,
                bitrate: Number(v.bitrate) || 0,
                duration: dur,
                size: M.estimate ? M.estimate(Number(v.bitrate) || 0, dur) : 0,
                approx: true,
                name: fullText,
              });
            }
          }
          if (entries.length) {
            count++;
            if (tweetId) pushMapEntry(store.x, tweetId, fullText, entries);
            if (m.id_str) pushMapEntry(store.x, m.id_str, fullText, entries);
            const thumb = m.media_url_https || "";
            const tm = /video_thumb\/(\d+)/.exec(thumb);
            if (tm) pushMapEntry(store.x, tm[1], fullText, entries);
          }
        }
        // Broadcast / playbackUrl (e.g. videos/tweet/config)
        if (node.track && typeof node.track.playbackUrl === "string") {
          const id = node.track.contentId || tweetId || "latest";
          pushMapEntry(store.x, id, fullText, [
            { url: node.track.playbackUrl, type: "video/hls", format: "HLS", name: fullText },
          ]);
          count++;
        }
      });
      return count;
    },
    videoIdFor(el, pageUrl) {
      if (el) {
        const poster = el.getAttribute?.("poster") || "";
        const pm = /video_thumb\/(\d+)/.exec(poster);
        if (pm) return pm[1];
        const art = el.closest?.("article");
        if (art) {
          const link = art.querySelector('a[href*="/status/"]');
          const lm = link && /\/status\/(\d+)/.exec(link.getAttribute("href") || "");
          if (lm) return lm[1];
        }
      }
      const um = /\/status\/(\d+)/.exec(pageUrl || "");
      return um ? um[1] : "";
    },
    resolve(el, pageUrl) {
      const id = this.videoIdFor(el, pageUrl);
      if (id && store.x.has(id)) return { mode: "entries", site: "x", ...store.x.get(id) };
      return null;
    },
  };

  // ───── 3. Instagram ─────

  const instagram = {
    name: "instagram",
    matches(url) {
      return /(^|\.)instagram\.com$/i.test(hostOf(url));
    },
    parseApi(text, pageUrl) {
      let count = 0;
      const data = safeJson(text);
      if (data) {
        walkObj(data, (node) => {
          if (!node || typeof node !== "object") return;
          const id = node.pk || node.id || node.video_id || node.code || node.shortcode || "";
          const code = node.code || node.shortcode || "";
          const rawTitle = (node.caption && node.caption.text) || node.title || "";
          const title = typeof rawTitle === "string" ? rawTitle : "";
          const entries = [];
          if (typeof node.video_dash_manifest === "string" && node.video_dash_manifest.includes("MPD")) {
            const xml = unescapeXml(node.video_dash_manifest);
            entries.push({
              url: pageUrl || "https://www.instagram.com/",
              type: "video/dash",
              format: "DASH",
              manifest: xml.slice(0, 512 * 1024),
              mediaId: String(id || code),
              name: title.slice(0, 90),
            });
          }
          if (Array.isArray(node.video_versions)) {
            for (const vv of node.video_versions) {
              if (!vv || !/^https?:/i.test(vv.url || "")) continue;
              const h = M.effectiveHeight ? M.effectiveHeight(vv.width, vv.height) : vv.height || 0;
              entries.push({
                url: vv.url,
                type: "video/mp4",
                format: "MP4",
                height: h,
                mediaId: String(id || code),
                name: title.slice(0, 90),
              });
            }
          }
          if (entries.length && (id || code)) {
            count++;
            if (id) pushMapEntry(store.instagram, id, title.slice(0, 90), entries);
            if (code) pushMapEntry(store.instagram, code, title.slice(0, 90), entries);
          }
        });
      }
      return count;
    },
    scanDom(doc, pageUrl) {
      if (!doc || !doc.querySelectorAll) return;
      for (const s of doc.querySelectorAll('script[type="application/json"]')) {
        const txt = s.textContent || "";
        if (txt.includes("video_dash_manifest") || txt.includes("video_versions")) {
          this.parseApi(txt, pageUrl);
        }
      }
    },
    videoIdFor(el, pageUrl, extraMeta) {
      if (extraMeta && extraMeta.videoId) return String(extraMeta.videoId);
      if (el) {
        const art = el.closest?.("article, [role='dialog'], [role='presentation']");
        if (art) {
          const a = art.querySelector('a[href*="/reel/"], a[href*="/p/"], a[href*="/tv/"]');
          const m = a && /\/(?:reel|p|tv)\/([A-Za-z0-9_-]+)/.exec(a.getAttribute("href") || "");
          if (m) return m[1];
        }
      }
      const pm = /\/(?:reel|p|tv)\/([A-Za-z0-9_-]+)/.exec(pageUrl || "");
      return pm ? pm[1] : "";
    },
    resolve(el, pageUrl, _docTitle, extraMeta) {
      const id = this.videoIdFor(el, pageUrl, extraMeta);
      if (id && store.instagram.has(id)) return { mode: "entries", site: "instagram", ...store.instagram.get(id) };
      if (store.instagram.size === 1) return { mode: "entries", site: "instagram", ...store.instagram.values().next().value };
      return null;
    },
  };

  // ───── 4. Facebook ─────

  const facebook = {
    name: "facebook",
    matches(url) {
      return /(^|\.)(facebook\.com|fb\.watch)$/i.test(hostOf(url));
    },
    parseApi(text, pageUrl) {
      let count = 0;
      // Facebook GraphQL responses may be newline-delimited JSON objects.
      const chunks = String(text || "").split(/\r?\n/);
      for (const chunk of chunks) {
        const trimmed = chunk.trim();
        if (!trimmed.startsWith("{")) continue;
        const data = safeJson(trimmed);
        if (!data) continue;
        walkObj(data, (node) => {
          if (!node || typeof node !== "object") return;
          const id = node.video_id || node.id || "";
          const title = node.title?.text || node.name || "";
          const entries = [];
          const mpd = node.dash_manifest || node.dash_manifest_xml_string || node.playlist;
          if (typeof mpd === "string" && mpd.includes("MPD")) {
            entries.push({
              url: pageUrl || "https://www.facebook.com/",
              type: "video/dash",
              format: "DASH",
              manifest: unescapeXml(mpd).slice(0, 512 * 1024),
              mediaId: String(id),
              name: title,
            });
          }
          const hd = node.browser_native_hd_url || node.playable_url_quality_hd || node.hd_src;
          const sd = node.browser_native_sd_url || node.playable_url || node.sd_src;
          if (/^https?:/i.test(hd || "")) {
            entries.push({ url: hd, type: "video/mp4", format: "MP4", height: 720, mediaId: String(id), name: title });
          }
          if (/^https?:/i.test(sd || "")) {
            entries.push({ url: sd, type: "video/mp4", format: "MP4", height: 360, mediaId: String(id), name: title });
          }
          if (entries.length && id) {
            count++;
            pushMapEntry(store.facebook, id, title, entries);
          }
        });
      }
      return count;
    },
    scanDom(doc, pageUrl) {
      if (!doc || !doc.querySelectorAll) return;
      for (const s of doc.querySelectorAll('script[type="application/json"]')) {
        const txt = s.textContent || "";
        if (txt.includes("playable_url") || txt.includes("browser_native_") || txt.includes("dash_manifest")) {
          this.parseApi(txt, pageUrl);
        }
      }
    },
    videoIdFor(el, pageUrl, extraMeta) {
      if (extraMeta && extraMeta.videoId) return String(extraMeta.videoId);
      if (el) {
        const box = el.closest?.("[role='article'], [data-pagelet], div");
        if (box) {
          const a = box.querySelector('a[href*="/videos/"], a[href*="/reel/"], a[href*="watch/?v="]');
          const href = a ? a.getAttribute("href") || "" : "";
          const m = /\/(?:videos|reel)\/(\d+)|[?&]v=(\d+)/.exec(href);
          if (m) return m[1] || m[2];
        }
      }
      const pm = /\/(?:videos|reel)\/(\d+)|[?&]v=(\d+)/.exec(pageUrl || "");
      return pm ? pm[1] || pm[2] : "";
    },
    resolve(el, pageUrl, _docTitle, extraMeta) {
      const id = this.videoIdFor(el, pageUrl, extraMeta);
      if (id && store.facebook.has(id)) return { mode: "entries", site: "facebook", ...store.facebook.get(id) };
      if (store.facebook.size === 1) return { mode: "entries", site: "facebook", ...store.facebook.values().next().value };
      return null;
    },
  };

  // ───── 5. Vimeo ─────

  const vimeo = {
    name: "vimeo",
    matches(url) {
      return /(^|\.)vimeo\.com$/i.test(hostOf(url));
    },
    parseApi(text) {
      const data = safeJson(text);
      if (!data) return 0;
      let count = 0;
      const files = data.request?.files || data.files;
      if (!files) return 0;
      const vid = String(data.video?.id || "latest");
      const title = data.video?.title || "";
      const dur = Number(data.video?.duration) || 0;
      const entries = [];
      if (Array.isArray(files.progressive)) {
        for (const p of files.progressive) {
          if (!p || !/^https?:/i.test(p.url || "")) continue;
          const h = M.effectiveHeight ? M.effectiveHeight(p.width, p.height) : p.height || 0;
          entries.push({
            url: p.url,
            type: p.mime || "video/mp4",
            format: "MP4",
            height: h,
            duration: dur,
            name: title,
          });
        }
      }
      const pickCdn = (obj) => {
        if (!obj || !obj.cdns) return "";
        const def = obj.default_cdn && obj.cdns[obj.default_cdn];
        const first = def || Object.values(obj.cdns)[0];
        return (first && first.url) || "";
      };
      const hlsUrl = pickCdn(files.hls);
      if (/^https?:/i.test(hlsUrl)) {
        entries.push({ url: hlsUrl, type: "video/hls", format: "HLS", duration: dur, name: title });
      }
      const dashUrl = pickCdn(files.dash);
      if (/^https?:/i.test(dashUrl)) {
        entries.push({ url: dashUrl, type: "video/dash", format: "DASH", duration: dur, name: title });
      }
      if (entries.length) {
        count++;
        pushMapEntry(store.vimeo, vid, title, entries);
      }
      return count;
    },
    scanDom(doc) {
      if (!doc || !doc.querySelectorAll) return;
      for (const s of doc.querySelectorAll("script")) {
        const txt = s.textContent || "";
        if (!txt.includes('"files"') || !txt.includes('"cdns"')) continue;
        const m = /(?:window\.playerConfig|clip_page_config)\s*=\s*(\{[\s\S]+?\});/.exec(txt);
        if (m) this.parseApi(m[1]);
      }
    },
    resolve(_el, pageUrl) {
      const m = /\/(?:video\/)?(\d{5,})/.exec(pageUrl || "");
      const id = m ? m[1] : "";
      if (id && store.vimeo.has(id)) return { mode: "entries", site: "vimeo", ...store.vimeo.get(id) };
      if (store.vimeo.size) {
        const vals = Array.from(store.vimeo.values());
        return { mode: "entries", site: "vimeo", ...vals[vals.length - 1] };
      }
      return null;
    },
  };

  // ───── 6. Reddit ─────

  const reddit = {
    name: "reddit",
    matches(url) {
      return /(^|\.)reddit\.com$/i.test(hostOf(url));
    },
    findPlayerHost(el) {
      let cur = el;
      let depth = 0;
      while (cur && depth < 10) {
        if (cur.tagName && /^SHREDDIT-PLAYER/i.test(cur.tagName)) return cur;
        if (cur.parentElement) cur = cur.parentElement;
        else if (cur.getRootNode && cur.getRootNode().host) cur = cur.getRootNode().host;
        else break;
        depth++;
      }
      return null;
    },
    resolve(el) {
      const host = this.findPlayerHost(el);
      if (!host) return null;
      const title = host.getAttribute?.("post-title") || "";
      const entries = [];
      const src = host.getAttribute?.("src") || "";
      if (/^https?:/i.test(src)) {
        const isDash = /\.mpd(?:[?#]|$)/i.test(src);
        const isHls = /\.m3u8(?:[?#]|$)/i.test(src);
        entries.push({
          url: src,
          type: isDash ? "video/dash" : isHls ? "video/hls" : "video/mp4",
          format: isDash ? "DASH" : isHls ? "HLS" : "MP4",
          name: title,
        });
      }
      const pkg = safeJson(host.getAttribute?.("packaged-media-json") || "");
      const perms = pkg?.playbackMp4s?.permutations;
      if (Array.isArray(perms)) {
        for (const p of perms) {
          const s = p && p.source;
          if (!s || !/^https?:/i.test(s.url || "")) continue;
          const dim = s.dimensions || {};
          const h = M.effectiveHeight ? M.effectiveHeight(dim.width, dim.height) : dim.height || 0;
          entries.push({
            url: s.url,
            type: "video/mp4",
            format: "MP4",
            height: h,
            name: title,
          });
        }
      }
      if (!entries.length) return null;
      return { mode: "entries", site: "reddit", title: M.cleanTitle ? M.cleanTitle(title) : title, entries };
    },
  };

  // ───── 7. TikTok ─────

  const tiktok = {
    name: "tiktok",
    matches(url) {
      return /(^|\.)tiktok\.com$/i.test(hostOf(url));
    },
    parseApi(text) {
      const data = safeJson(text);
      if (!data) return 0;
      let count = 0;
      walkObj(data, (node) => {
        if (!node || typeof node !== "object") return;
        const vid = node.video;
        if (!vid || typeof vid !== "object") return;
        const id = node.id || node.aweme_id || "";
        const title = (typeof node.desc === "string" ? node.desc : "").slice(0, 90);
        const dur = Number(vid.duration) || 0;
        const entries = [];
        if (Array.isArray(vid.bitrateInfo)) {
          for (const bi of vid.bitrateInfo) {
            const url = bi?.PlayAddr?.UrlList?.[0] || bi?.play_addr?.url_list?.[0] || "";
            if (!/^https?:/i.test(url)) continue;
            const h = M.effectiveHeight
              ? M.effectiveHeight(bi.PlayAddr?.Width || vid.width, bi.PlayAddr?.Height || vid.height)
              : bi.PlayAddr?.Height || vid.height || 0;
            entries.push({
              url,
              type: "video/mp4",
              format: "MP4",
              height: h,
              bitrate: Number(bi.Bitrate) || 0,
              size: Number(bi.PlayAddr?.DataSize) || 0,
              duration: dur,
              name: title,
            });
          }
        }
        const play = typeof vid.playAddr === "string" ? vid.playAddr : vid.playAddr?.UrlList?.[0];
        if (/^https?:/i.test(play || "")) {
          entries.push({
            url: play,
            type: "video/mp4",
            format: "MP4",
            height: M.effectiveHeight ? M.effectiveHeight(vid.width, vid.height) : vid.height || 0,
            duration: dur,
            name: title,
          });
        }
        if (entries.length && id) {
          count++;
          pushMapEntry(store.tiktok, id, title, entries);
        }
      });
      return count;
    },
    scanDom(doc) {
      if (!doc || !doc.getElementById) return;
      for (const sid of ["__UNIVERSAL_DATA_FOR_REHYDRATION__", "SIGI_STATE"]) {
        const el = doc.getElementById(sid);
        if (el && el.textContent) this.parseApi(el.textContent);
      }
    },
    videoIdFor(el, pageUrl) {
      if (el) {
        const wrap = el.closest?.("[id*='xgwrapper'], [data-e2e]");
        const wid = wrap && wrap.id && /-(\d{10,})$/.exec(wrap.id);
        if (wid) return wid[1];
        const card = el.closest?.("article, [data-e2e*='item'], div");
        const a = card && card.querySelector?.('a[href*="/video/"]');
        const lm = a && /\/video\/(\d+)/.exec(a.getAttribute("href") || "");
        if (lm) return lm[1];
      }
      const pm = /\/video\/(\d+)/.exec(pageUrl || "");
      return pm ? pm[1] : "";
    },
    resolve(el, pageUrl) {
      const id = this.videoIdFor(el, pageUrl);
      if (id && store.tiktok.has(id)) return { mode: "entries", site: "tiktok", ...store.tiktok.get(id) };
      if (store.tiktok.size === 1) return { mode: "entries", site: "tiktok", ...store.tiktok.values().next().value };
      return null;
    },
  };

  // ───── 8. Aparat ─────

  const aparat = {
    name: "aparat",
    matches(url) {
      return /(^|\.)aparat\.com$/i.test(hostOf(url));
    },
    parseApi(text) {
      const data = safeJson(text);
      if (!data) return 0;
      let count = 0;
      walkObj(data, (node) => {
        if (!node || typeof node !== "object") return;
        const links = node.file_link_all || node.attributes?.file_link_all;
        const hls = node.hls || node.attributes?.hls || node.file_link || node.attributes?.file_link;
        if (!Array.isArray(links) && !/^https?:.*\.m3u8/i.test(String(hls || ""))) return;
        const uid = node.uid || node.attributes?.uid || node.videohash || "latest";
        const title = node.title || node.attributes?.title || "";
        const dur = Number(node.duration || node.attributes?.duration) || 0;
        const entries = [];
        if (Array.isArray(links)) {
          for (const q of links) {
            const url = Array.isArray(q?.urls) ? q.urls[0] : q?.url || "";
            if (!/^https?:/i.test(url)) continue;
            const pm = /(\d{3,4})p/i.exec(q.profile || q.text || "");
            const h = pm ? parseInt(pm[1], 10) : M.heightFromUrl ? M.heightFromUrl(url) : 0;
            entries.push({
              url,
              type: "video/mp4",
              format: "MP4",
              height: h,
              duration: dur,
              name: title,
            });
          }
        }
        if (/^https?:.*\.m3u8/i.test(String(hls || ""))) {
          entries.push({ url: String(hls), type: "video/hls", format: "HLS", duration: dur, name: title });
        }
        if (entries.length) {
          count++;
          pushMapEntry(store.aparat, uid, title, entries);
        }
      });
      return count;
    },
    scanDom(doc) {
      if (!doc || !doc.querySelectorAll) return;
      for (const s of doc.querySelectorAll("script")) {
        const txt = s.textContent || "";
        if (txt.includes("file_link_all")) {
          if (txt.trim().startsWith("{")) this.parseApi(txt);
          else {
            const m = /file_link_all["']?\s*[:=]\s*(\[[\s\S]*?\])/.exec(txt);
            if (m) this.parseApi(`{"file_link_all":${m[1]}}`);
          }
        }
      }
    },
    videoHashFor(pageUrl) {
      const m = /\/v\/([A-Za-z0-9_-]+)|\/videohash\/([A-Za-z0-9_-]+)/i.exec(pageUrl || "");
      return m ? m[1] || m[2] : "";
    },
    resolve(_el, pageUrl) {
      const hash = this.videoHashFor(pageUrl);
      if (hash && store.aparat.has(hash)) return { mode: "entries", site: "aparat", ...store.aparat.get(hash) };
      if (store.aparat.size) {
        const vals = Array.from(store.aparat.values());
        return { mode: "entries", site: "aparat", ...vals[vals.length - 1] };
      }
      return null;
    },
  };

  // ───── 9. Telegram Web (honest about MTProto Service-Worker decrypted streams) ─────

  const telegram = {
    name: "telegram",
    matches(url) {
      return /(^|\.)web\.telegram\.org$/i.test(hostOf(url));
    },
    resolve(el) {
      const src = (el && (el.currentSrc || el.src)) || "";
      // Direct non-MTProto HTTP media can still be downloaded normally.
      if (/^https?:/i.test(src) && !/\/(?:stream|progressive\/document)/i.test(src)) {
        return null;
      }
      // Telegram Web A/K decrypts media chunks over MTProto inside its own Service Worker.
      return {
        mode: "unsupported",
        site: "telegram",
        unsupported: "telegram_mtproto",
      };
    },
  };

  const ADAPTERS = [youtube, xSite, instagram, facebook, vimeo, reddit, tiktok, aparat, telegram];

  const RDMSites = {
    ADAPTERS,
    store,

    match(url) {
      for (const a of ADAPTERS) {
        if (a.matches(url)) return a;
      }
      return null;
    },

    onApi(apiUrl, text, pageUrl) {
      const adapter = this.match(pageUrl) || this.match(apiUrl);
      if (adapter && typeof adapter.parseApi === "function") {
        try {
          return adapter.parseApi(text, pageUrl);
        } catch {}
      }
      return 0;
    },

    scanDom(doc, pageUrl) {
      const adapter = this.match(pageUrl);
      if (adapter && typeof adapter.scanDom === "function") {
        try {
          adapter.scanDom(doc, pageUrl);
        } catch {}
      }
    },

    resolve(el, pageUrl, docTitle, extraMeta) {
      const adapter = this.match(pageUrl);
      if (!adapter || typeof adapter.resolve !== "function") return null;
      return adapter.resolve(el, pageUrl, docTitle, extraMeta);
    },

    clear() {
      for (const m of Object.values(store)) m.clear();
    },
  };

  if (typeof module !== "undefined" && module.exports) module.exports = RDMSites;
  root.RDMSites = RDMSites;
})(typeof globalThis !== "undefined" ? globalThis : this);
