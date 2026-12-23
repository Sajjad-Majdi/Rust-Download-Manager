// What a video on a page can be saved as: the qualities of HLS lists, DASH manifests, YouTube videoplayback
// streams and direct files, their formats and sizes; where the RDM button sits on a player; which links a page
// holds. Pure functions (no browser APIs), shared by the background script, the content script, popup and Node tests.

(function (root) {
  const RDMMedia = {};

  RDMMedia.stripFragment = function (url) {
    const s = String(url || "");
    const i = s.indexOf("#");
    return i >= 0 ? s.slice(0, i) : s;
  };

  // "PT1H2M3.5S" -> 3723.5 (DASH durations).
  RDMMedia.isoDuration = function (s) {
    const m = /^P(?:(\d+(?:\.\d+)?)D)?(?:T(?:(\d+(?:\.\d+)?)H)?(?:(\d+(?:\.\d+)?)M)?(?:(\d+(?:\.\d+)?)S)?)?$/.exec(String(s || "").trim());
    if (!m) return 0;
    const n = (v) => (v ? parseFloat(v) : 0);
    return n(m[1]) * 86400 + n(m[2]) * 3600 + n(m[3]) * 60 + n(m[4]);
  };

  function resolve(url, base) {
    try {
      return new URL(url, base).href;
    } catch {
      return url;
    }
  }

  function safePathname(url) {
    try {
      return new URL(url).pathname;
    } catch {
      return String(url || "").split(/[?#]/)[0];
    }
  }

  const MIME_FORMATS = {
    "video/mp4": "MP4",
    "video/x-m4v": "M4V",
    "video/webm": "WEBM",
    "video/x-matroska": "MKV",
    "video/quicktime": "MOV",
    "video/x-msvideo": "AVI",
    "video/x-flv": "FLV",
    "video/ogg": "OGV",
    "video/3gpp": "3GP",
    "video/mp2t": "TS",
    "video/hls": "HLS",
    "video/dash": "DASH",
    "audio/mp4": "M4A",
    "audio/x-m4a": "M4A",
    "audio/mpeg": "MP3",
    "audio/aac": "AAC",
    "audio/webm": "WEBM",
    "audio/ogg": "OGG",
    "audio/opus": "OPUS",
    "audio/flac": "FLAC",
    "audio/wav": "WAV",
    "audio/x-wav": "WAV",
  };

  const EXT_FORMATS = {
    mp4: "MP4", m4v: "M4V", webm: "WEBM", mkv: "MKV", mov: "MOV", avi: "AVI", flv: "FLV",
    ogv: "OGV", ogg: "OGG", oga: "OGG", "3gp": "3GP", ts: "TS", m2ts: "TS",
    m4a: "M4A", mp3: "MP3", aac: "AAC", opus: "OPUS", flac: "FLAC", wav: "WAV",
    m3u8: "HLS", mpd: "DASH",
  };

  RDMMedia.formatFromMimeOrUrl = function (mime, url) {
    const clean = String(mime || "").split(";")[0].trim().toLowerCase();
    if (clean && !clean.endsWith("/") && MIME_FORMATS[clean]) return MIME_FORMATS[clean];
    const path = safePathname(url).toLowerCase();
    const m = /\.([a-z0-9]{2,5})$/.exec(path);
    if (m && EXT_FORMATS[m[1]]) return EXT_FORMATS[m[1]];
    return "";
  };

  // Effective p-rating height: for portrait videos (e.g. 1080x1920), use the smaller dimension (1080p).
  RDMMedia.effectiveHeight = function (width, height) {
    const w = parseInt(width, 10) || 0;
    const h = parseInt(height, 10) || 0;
    if (w > 0 && h > 0) return Math.min(w, h);
    return h || 0;
  };

  // Extracts a resolution height hint (e.g. 1080) from a URL/filename when metadata is missing.
  RDMMedia.heightFromUrl = function (url) {
    const s = safePathname(url);
    const dim = /(?:^|[^0-9])(\d{3,4})[xX×](\d{3,4})(?:$|[^0-9])/.exec(s);
    if (dim) {
      const w = parseInt(dim[1], 10);
      const h = parseInt(dim[2], 10);
      const eff = RDMMedia.effectiveHeight(w, h);
      if (eff >= 144 && eff <= 4320) return eff;
    }
    const p = /(?:^|[^0-9])(4320|2160|1440|1080|720|576|540|480|360|240|144)[pP](?:$|[^a-zA-Z0-9])/.exec(s);
    if (p) return parseInt(p[1], 10);
    const bare = /[_-](4320|2160|1440|1080|720|576|540|480|360|240|144)\.(?:mp4|webm|m4v|mkv|mov)$/i.exec(s);
    if (bare) return parseInt(bare[1], 10);
    if (/(?:^|[^a-zA-Z0-9])(4[kK]|2160)(?:$|[^a-zA-Z0-9])/.test(s)) return 2160;
    return 0;
  };

  // Common YouTube itags: [height, format, kind ('video'|'audio'), videoOnly, bitrateBps]
  const YT_ITAGS = {
    18: [360, "MP4", "video", false, 500000],
    22: [720, "MP4", "video", false, 2000000],
    37: [1080, "MP4", "video", false, 4000000],
    43: [360, "WEBM", "video", false, 500000],
    133: [240, "MP4", "video", true, 0],
    134: [360, "MP4", "video", true, 0],
    135: [480, "MP4", "video", true, 0],
    136: [720, "MP4", "video", true, 0],
    137: [1080, "MP4", "video", true, 0],
    160: [144, "MP4", "video", true, 0],
    264: [1440, "MP4", "video", true, 0],
    266: [2160, "MP4", "video", true, 0],
    298: [720, "MP4", "video", true, 0],
    299: [1080, "MP4", "video", true, 0],
    394: [144, "MP4", "video", true, 0],
    395: [240, "MP4", "video", true, 0],
    396: [360, "MP4", "video", true, 0],
    397: [480, "MP4", "video", true, 0],
    398: [720, "MP4", "video", true, 0],
    399: [1080, "MP4", "video", true, 0],
    400: [1440, "MP4", "video", true, 0],
    401: [2160, "MP4", "video", true, 0],
    571: [4320, "MP4", "video", true, 0],
    694: [144, "MP4", "video", true, 0],
    695: [240, "MP4", "video", true, 0],
    696: [360, "MP4", "video", true, 0],
    697: [480, "MP4", "video", true, 0],
    698: [720, "MP4", "video", true, 0],
    699: [1080, "MP4", "video", true, 0],
    700: [1440, "MP4", "video", true, 0],
    701: [2160, "MP4", "video", true, 0],
    242: [240, "WEBM", "video", true, 0],
    243: [360, "WEBM", "video", true, 0],
    244: [480, "WEBM", "video", true, 0],
    247: [720, "WEBM", "video", true, 0],
    248: [1080, "WEBM", "video", true, 0],
    271: [1440, "WEBM", "video", true, 0],
    272: [2160, "WEBM", "video", true, 0],
    278: [144, "WEBM", "video", true, 0],
    302: [720, "WEBM", "video", true, 0],
    303: [1080, "WEBM", "video", true, 0],
    308: [1440, "WEBM", "video", true, 0],
    313: [2160, "WEBM", "video", true, 0],
    315: [2160, "WEBM", "video", true, 0],
    139: [0, "M4A", "audio", false, 48000],
    140: [0, "M4A", "audio", false, 128000],
    141: [0, "M4A", "audio", false, 256000],
    171: [0, "OGG", "audio", false, 128000],
    249: [0, "OPUS", "audio", false, 50000],
    250: [0, "OPUS", "audio", false, 70000],
    251: [0, "OPUS", "audio", false, 160000],
    256: [0, "M4A", "audio", false, 192000],
    258: [0, "M4A", "audio", false, 384000],
    327: [0, "M4A", "audio", false, 256000],
    328: [0, "M4A", "audio", false, 384000],
  };

  // Recognizes a YouTube/googlevideo stream URL. Strips segment params (range, rn, rbuf) for the full stream.
  RDMMedia.parseYouTubeUrl = function (rawUrl) {
    let u;
    try {
      u = new URL(rawUrl);
    } catch {
      return null;
    }
    if (!/(^|\.)googlevideo\.com$/i.test(u.hostname) && !/\/videoplayback$/i.test(u.pathname)) return null;
    const p = u.searchParams;
    if (p.get("ump") === "1" || p.get("sabr") === "1") {
      return { unsupported: "ump", url: rawUrl };
    }
    const itag = parseInt(p.get("itag") || "0", 10) || 0;
    const clen = parseInt(p.get("clen") || "0", 10) || 0;
    const dur = parseFloat(p.get("dur") || "0") || 0;
    const mime = (p.get("mime") || "").split(";")[0].trim().toLowerCase();
    const spec = YT_ITAGS[itag];
    if (!spec && !clen && !mime) return null;
    const clean = new URL(u.href);
    clean.searchParams.delete("range");
    clean.searchParams.delete("rn");
    clean.searchParams.delete("rbuf");
    clean.searchParams.delete("cmo");
    clean.searchParams.delete("alr");
    clean.searchParams.delete("bui");
    const height = spec ? spec[0] : 0;
    const kind = spec ? spec[2] : mime.startsWith("audio/") ? "audio" : "video";
    const format = spec ? spec[1] : RDMMedia.formatFromMimeOrUrl(mime, clean.href) || (kind === "audio" ? "M4A" : "MP4");
    const videoOnly = spec ? spec[3] : kind === "video" && !!clen && itag !== 18 && itag !== 22;
    const bitrate = (spec && spec[4]) || (clen > 0 && dur > 0 ? Math.round((clen * 8) / dur) : 0);
    return {
      url: clean.href,
      type: mime || (kind === "audio" ? "audio/mp4" : "video/mp4"),
      kind,
      height,
      format,
      size: clen,
      duration: dur,
      bitrate,
      videoOnly,
      audioOnly: kind === "audio",
      itag,
    };
  };

  // Attributes of an HLS tag line: KEY=VALUE pairs, values may be quoted and hold commas.
  function hlsAttrs(s) {
    const out = {};
    const re = /([A-Z0-9-]+)=("[^"]*"|[^,]*)/g;
    let m;
    while ((m = re.exec(s))) out[m[1]] = m[2].replace(/^"|"$/g, "");
    return out;
  }

  // True when an HLS playlist declares DRM encryption (SAMPLE-AES, Widevine, PlayReady, FairPlay).
  RDMMedia.isHlsDrm = function (text) {
    const t = String(text || "");
    for (const m of t.matchAll(/^#EXT-X-(?:SESSION-)?KEY:(.+)$/gm)) {
      const a = hlsAttrs(m[1]);
      const method = (a.METHOD || "").toUpperCase();
      if (method && method !== "NONE" && method !== "AES-128") return true;
      const kf = (a.KEYFORMAT || "").toLowerCase();
      if (/widevine|playready|streamingkeydelivery|clearkey/.test(kf)) return true;
    }
    return false;
  };

  // A master playlist's variants (best first), or null for a media playlist.
  RDMMedia.parseHlsMaster = function (text, base) {
    const lines = String(text || "").split(/\r?\n/);
    if (!lines.length || !/^#EXTM3U/.test(lines[0].replace(/^\uFEFF/, "").trim())) return null;
    const out = [];
    const audios = [];
    let pending = null;
    for (const raw of lines) {
      const line = raw.trim();
      if (line.startsWith("#EXT-X-STREAM-INF:")) {
        const a = hlsAttrs(line.slice(18));
        const res = /^(\d+)x(\d+)$/.exec(a.RESOLUTION || "");
        const w = res ? parseInt(res[1], 10) : 0;
        const h = res ? parseInt(res[2], 10) : 0;
        pending = {
          bandwidth: parseInt(a["AVERAGE-BANDWIDTH"] || a.BANDWIDTH || "0", 10) || 0,
          width: w,
          height: RDMMedia.effectiveHeight(w, h),
          codecs: a.CODECS || "",
          fps: parseFloat(a["FRAME-RATE"] || "0") || 0,
          audioGroup: a.AUDIO || "",
        };
      } else if (line.startsWith("#EXT-X-MEDIA:")) {
        const a = hlsAttrs(line.slice(13));
        if (a.TYPE === "AUDIO" && a.URI) {
          audios.push({
            url: resolve(a.URI, base),
            name: a.NAME || a.LANGUAGE || "",
            lang: a.LANGUAGE || "",
            group: a["GROUP-ID"] || "",
            channels: a.CHANNELS || "",
            isDefault: a.DEFAULT === "YES",
            autoselect: a.AUTOSELECT === "YES",
            audioOnly: true,
          });
        }
      } else if (pending && line && !line.startsWith("#")) {
        const url = resolve(line, base);
        const h = pending.height || RDMMedia.heightFromUrl(url);
        out.push({ ...pending, height: h, url });
        pending = null;
      }
    }
    if (!out.length) return null;
    // the same height twice (codec variants): keep the higher bandwidth
    out.sort((a, b) => b.height - a.height || b.bandwidth - a.bandwidth);
    const seen = new Set();
    const deduped = out.filter((v) => {
      const k = v.height ? "h:" + v.height : v.bandwidth ? "b:" + v.bandwidth : "u:" + v.url;
      if (seen.has(k)) return false;
      seen.add(k);
      return true;
    });
    deduped.audios = audios;
    return deduped;
  };

  // Length in seconds of a finished media playlist (0 for a live one).
  RDMMedia.hlsDuration = function (text) {
    const t = String(text || "");
    if (!/#EXT-X-ENDLIST/.test(t)) return 0;
    let sum = 0;
    for (const m of t.matchAll(/#EXTINF:([\d.]+)/g)) sum += parseFloat(m[1]) || 0;
    return sum;
  };

  // A DASH manifest: its length, video and sound tracks. Read with a small tag scanner (service workers have no
  // DOMParser). Retroactively marks all Representations in an AdaptationSet if ContentProtection appears anywhere inside it.
  RDMMedia.parseMpd = function (text) {
    const t = String(text || "");
    const tags = t.matchAll(/<(\/?)([A-Za-z][\w:.-]*)((?:[^>"']|"[^"]*"|'[^']*')*?)(\/?)>/g);
    const attrs = (s) => {
      const out = {};
      for (const m of s.matchAll(/([\w:.-]+)\s*=\s*("([^"]*)"|'([^']*)')/g)) out[m[1]] = m[3] !== undefined ? m[3] : m[4];
      return out;
    };
    let mpd = null;
    const sets = [];
    let currentRep = null;
    const videos = [];
    const audios = [];
    let periods = 0;
    for (const m of tags) {
      const [, close, rawName, rest, self] = m;
      const name = rawName.replace(/^.*:/, "");
      if (close) {
        if (name === "Representation") currentRep = null;
        else if (name === "AdaptationSet") {
          sets.pop();
          currentRep = null;
        }
        continue;
      }
      const a = attrs(rest);
      if (name === "MPD") mpd = a;
      else if (name === "Period") periods++;
      else if (name === "AdaptationSet") {
        if (!self) sets.push({ attrs: a, protected: false, reps: [] });
      } else if (name === "ContentProtection") {
        // Only treat real DRM ContentProtection tags as protected (ignore explicit value="none" / "clear").
        const isClear = a.value && /^(none|clear)$/i.test(String(a.value).trim());
        if (!isClear) {
          if (currentRep) {
            currentRep.protected = true;
          } else if (sets.length) {
            const curSet = sets[sets.length - 1];
            curSet.protected = true;
            // Retroactively mark Representations already parsed in this AdaptationSet (F-36).
            for (const prevRep of curSet.reps) prevRep.protected = true;
          }
        }
      } else if (name === "Representation") {
        const setEntry = sets[sets.length - 1] || { attrs: {}, protected: false, reps: [] };
        const set = setEntry.attrs;
        const mime = a.mimeType || set.mimeType || "";
        const kind = set.contentType || mime.split("/")[0] || "";
        const w = parseInt(a.width || set.width || set.maxWidth || "0", 10) || 0;
        const h = parseInt(a.height || set.height || set.maxHeight || "0", 10) || 0;
        const r = {
          id: a.id || "",
          bandwidth: parseInt(a.bandwidth || "0", 10) || 0,
          width: w,
          height: RDMMedia.effectiveHeight(w, h),
          mime,
          codecs: a.codecs || set.codecs || "",
          lang: set.lang || "",
          period: Math.max(0, periods - 1),
          protected: setEntry.protected,
        };
        setEntry.reps.push(r);
        if (kind === "video") videos.push(r);
        else if (kind === "audio") audios.push(r);
        if (!self) currentRep = r;
      }
    }
    if (!mpd) return null;
    const allMedia = videos.concat(audios);
    return {
      dynamic: mpd.type === "dynamic",
      periods,
      duration: RDMMedia.isoDuration(mpd.mediaPresentationDuration),
      videos: videos.filter((v) => !v.protected).sort((a, b) => b.height - a.height || b.bandwidth - a.bandwidth),
      audios: audios.filter((a) => !a.protected).sort((a, b) => b.bandwidth - a.bandwidth),
      protected: allMedia.some((v) => v.protected) && !allMedia.some((v) => !v.protected),
    };
  };

  // "1080p", "4K", "720p", or "" when the height is unknown.
  RDMMedia.qualityName = function (height) {
    if (!height) return "";
    if (height >= 4000) return "8K";
    if (height >= 2000) return "4K";
    if (height >= 1400) return "1440p";
    return height + "p";
  };

  // Bytes from a bit rate and a length (an estimate, shown with "~").
  RDMMedia.estimate = function (bandwidth, seconds) {
    return bandwidth > 0 && seconds > 0 ? Math.round((bandwidth / 8) * seconds) : 0;
  };

  // Bitrate string: "4.2 Mbps", "128 kbps".
  RDMMedia.bitrate = function (bps, fa) {
    if (!bps || bps < 1000) return "";
    let v, unit;
    if (bps >= 1000000) {
      v = (bps / 1000000).toFixed(bps >= 10000000 ? 0 : 1).replace(/\.0$/, "");
      unit = "Mbps";
    } else {
      v = String(Math.round(bps / 1000));
      unit = "kbps";
    }
    if (fa) v = v.replace(/\d/g, (d) => "۰۱۲۳۴۵۶۷۸۹"[d]).replace(".", "٫");
    return v + " " + unit;
  };

  function isDashEntry(entry) {
    const t = String(entry.type || "").toLowerCase();
    return t === "video/dash" || t.includes("dash+xml") || /\.mpd(?:[?#]|$)/i.test(entry.url || "");
  }

  function isHlsEntry(entry) {
    const t = String(entry.type || "").toLowerCase();
    return t === "video/hls" || t.includes("mpegurl") || /\.m3u8(?:[?#]|$)/i.test(entry.url || "");
  }

  function shortNameFromUrl(url) {
    try {
      const last = decodeURIComponent(new URL(url).pathname.split("/").pop() || "");
      return last.length <= 28 ? last : last.slice(0, 25) + "…";
    } catch {
      return "";
    }
  }

  // Full inspection of one media entry: { qualities, drm, live, unsupported, error, fallback, fromMaster }.
  RDMMedia.inspectEntry = async function (entry, fetchText, opts = {}) {
    if (!entry || !entry.url) return { qualities: [], drm: false, live: false, unsupported: "" };
    if (entry.unsupported) return { qualities: [], drm: false, live: false, unsupported: entry.unsupported };
    if (entry.drm) return { qualities: [], drm: true, live: false, unsupported: "" };

    const hasInlineManifest = typeof entry.manifest === "string" && entry.manifest.trim().length > 0;
    const isDash = isDashEntry(entry) || (hasInlineManifest && /<(?:\w+:)?MPD\b/.test(entry.manifest.slice(0, 2048)));
    const isHls = !isDash && (isHlsEntry(entry) || (hasInlineManifest && /^#EXTM3U/.test(entry.manifest.replace(/^\uFEFF/, "").trimStart())));
    if (!isDash && !isHls) {
      const isAudio = entry.audioOnly || (entry.type && entry.type.startsWith("audio")) || /\.(mp3|m4a|aac|oga|opus|flac|wav)(?:[?#]|$)/i.test(entry.url);
      const kind = isAudio ? "audio" : "video";
      const height = isAudio ? 0 : entry.height || RDMMedia.heightFromUrl(entry.url);
      const format = entry.format || RDMMedia.formatFromMimeOrUrl(entry.type, entry.url) || (isAudio ? "AUDIO" : "VIDEO");
      const label = isAudio ? "" : RDMMedia.qualityName(height) || "";
      const hasPairedAudio = !isAudio && !!entry.audioUrl;
      return {
        qualities: [
          {
            label,
            url: entry.url,
            sourceUrl: entry.sourceUrl || entry.url,
            size: entry.size || 0,
            bitrate: entry.bitrate || 0,
            approx: !!entry.approx,
            kind,
            format,
            height,
            videoOnly: !!entry.videoOnly && !hasPairedAudio,
            audioOnly: isAudio,
            audioUrl: entry.audioUrl || null,
            audioHeaders: entry.audioHeaders || null,
            media: {
              kind: "direct",
              video: null,
              audio: null,
              audio_only: isAudio,
              height,
              format,
              title: entry.title || entry.name || "",
              ...(hasPairedAudio ? { audio_url: entry.audioUrl, audio_headers: entry.audioHeaders || [] } : {}),
            },
            fileHint: shortNameFromUrl(entry.url),
          },
        ],
        drm: false,
        live: false,
        unsupported: "",
        fromMaster: false,
      };
    }

    let text = hasInlineManifest ? entry.manifest : "";
    if (!text) {
      try {
        text = await fetchText(entry.url, { timeoutMs: opts.timeoutMs || 5000 });
      } catch (err) {
        // Honest fallback row: manifest could not be read from the browser, let RDM try with full captured headers.
        const fmt = isDash ? "DASH" : "HLS";
        const kind = isDash ? "dash" : "hls";
        return {
          qualities: [],
          drm: false,
          live: false,
          unsupported: "",
          error: String((err && err.message) || err),
          fallback: {
            label: RDMMedia.qualityName(entry.height) || "",
            url: entry.url,
            sourceUrl: entry.url,
            size: 0,
            bitrate: entry.bitrate || 0,
            approx: true,
            kind,
            format: fmt,
            height: entry.height || 0,
            videoOnly: false,
            audioOnly: false,
            unreadable: true,
            media: {
              kind,
              video: null,
              audio: null,
              audio_only: false,
              height: entry.height || 0,
              format: fmt,
              title: entry.title || entry.name || "",
            },
          },
        };
      }
    }
    const inlineForItem = hasInlineManifest ? text.slice(0, 512 * 1024) : null;
    const trimmed = String(text || "").replace(/^\uFEFF/, "").trimStart();
    const looksMpd = isDash || (trimmed.startsWith("<") && (trimmed.includes("<MPD") || trimmed.includes(":MPD")));

    if (looksMpd) {
      const m = RDMMedia.parseMpd(text);
      if (!m) return { qualities: [], drm: false, live: false, unsupported: "", error: "invalid manifest" };
      if (m.protected) return { qualities: [], drm: true, live: false, unsupported: "" };
      if (m.dynamic) return { qualities: [], drm: false, live: true, unsupported: "" };
      const duration = m.duration || entry.duration || 0;
      const mp4Videos = m.videos.filter((v) => !v.mime.toLowerCase().includes("webm"));
      const hasAudio = m.audios.length > 0;
      const mp4Audio = m.audios.find((a) => !a.mime.toLowerCase().includes("webm"));
      const bestAudio = mp4Audio || m.audios[0];
      const usableVideos = hasAudio && mp4Videos.length ? mp4Videos : m.videos;
      const seenV = new Set();
      const qs = [];
      const baseMaster = RDMMedia.stripFragment(entry.url);
      for (const v of usableVideos) {
        const fmt = RDMMedia.formatFromMimeOrUrl(v.mime, entry.url) || "MP4";
        const key = `${v.height || v.bandwidth}|${fmt}`;
        if (seenV.has(key)) continue;
        seenV.add(key);
        const muxAudio = hasAudio && fmt === "MP4" ? mp4Audio || null : null;
        qs.push({
          label: RDMMedia.qualityName(v.height) || RDMMedia.bitrate(v.bandwidth) || "",
          url: baseMaster + "#rdm-video=" + encodeURIComponent(v.id),
          sourceUrl: baseMaster,
          size: RDMMedia.estimate(v.bandwidth + (muxAudio ? muxAudio.bandwidth : 0), duration),
          bitrate: v.bandwidth,
          approx: true,
          kind: "dash",
          format: fmt,
          height: v.height,
          videoOnly: hasAudio && fmt !== "MP4",
          audioOnly: false,
          fromMaster: true,
          media: {
            kind: "dash",
            video: v.id || null,
            audio: muxAudio ? muxAudio.id || null : null,
            audio_only: false,
            height: v.height,
            format: fmt,
            title: entry.title || entry.name || "",
            ...(inlineForItem ? { manifest: inlineForItem } : {}),
          },
        });
      }
      if (bestAudio) {
        const fmt = RDMMedia.formatFromMimeOrUrl(bestAudio.mime, entry.url) || "M4A";
        qs.push({
          label: "",
          url: baseMaster + "#rdm-audio=" + encodeURIComponent(bestAudio.id),
          sourceUrl: baseMaster,
          size: RDMMedia.estimate(bestAudio.bandwidth, duration),
          bitrate: bestAudio.bandwidth,
          approx: true,
          kind: "audio",
          format: fmt,
          height: 0,
          videoOnly: false,
          audioOnly: true,
          fromMaster: true,
          media: {
            kind: "dash",
            video: null,
            audio: bestAudio.id || null,
            audio_only: true,
            height: 0,
            format: fmt,
            title: entry.title || entry.name || "",
            ...(inlineForItem ? { manifest: inlineForItem } : {}),
          },
        });
      }
      return { qualities: qs, drm: false, live: false, unsupported: "", fromMaster: true };
    }

    // HLS
    if (RDMMedia.isHlsDrm(text)) {
      return { qualities: [], drm: true, live: false, unsupported: "" };
    }
    const variants = RDMMedia.parseHlsMaster(text, entry.url);
    if (!variants) {
      if (!/^#EXTM3U/.test(trimmed)) {
        return { qualities: [], drm: false, live: false, unsupported: "", error: "not a playlist" };
      }
      const d = RDMMedia.hlsDuration(text);
      if (!/#EXT-X-ENDLIST/.test(text)) {
        return { qualities: [], drm: false, live: true, unsupported: "" };
      }
      const isFmp4 = /#EXT-X-MAP:/i.test(text);
      const height = entry.height || RDMMedia.heightFromUrl(entry.url);
      const fmt = isFmp4 ? "MP4" : "HLS";
      return {
        qualities: [
          {
            label: RDMMedia.qualityName(height) || "",
            url: entry.url,
            sourceUrl: entry.url,
            size: 0,
            bitrate: entry.bitrate || 0,
            approx: false,
            kind: "hls",
            format: fmt,
            height,
            seconds: d,
            videoOnly: false,
            audioOnly: false,
            fromMaster: false,
            media: {
              kind: "hls",
              video: null,
              audio: null,
              audio_only: false,
              height,
              format: fmt,
              title: entry.title || entry.name || "",
              ...(inlineForItem ? { manifest: inlineForItem } : {}),
            },
          },
        ],
        drm: false,
        live: false,
        unsupported: "",
        fromMaster: false,
      };
    }

    // Always inspect one variant playlist (when allowed) for DRM/live/fMP4 even if entry.duration > 0 (F-22).
    let seconds = entry.duration && Number.isFinite(entry.duration) && entry.duration > 0 ? entry.duration : 0;
    let isLive = false;
    let isDrm = false;
    let isFmp4 = false;
    if (opts.fetchDuration !== false && typeof fetchText === "function") {
      try {
        const sub = await fetchText(variants[variants.length - 1].url, { timeoutMs: 2500 });
        if (RDMMedia.isHlsDrm(sub)) isDrm = true;
        else if (!/#EXT-X-ENDLIST/.test(sub)) isLive = true;
        else {
          if (/#EXT-X-MAP:/i.test(sub)) isFmp4 = true;
          if (!seconds) seconds = RDMMedia.hlsDuration(sub);
        }
      } catch {}
    }
    if (isDrm) return { qualities: [], drm: true, live: false, unsupported: "" };
    if (isLive) return { qualities: [], drm: false, live: true, unsupported: "" };

    const audios = variants.audios || [];
    const audioFor = (v) => {
      if (!audios.length) return null;
      if (v.audioGroup) {
        const grp = audios.filter((a) => a.group === v.audioGroup);
        if (grp.length) return grp.find((a) => a.isDefault) || grp.find((a) => a.autoselect) || grp[0];
      }
      return null;
    };
    const masterBase = RDMMedia.stripFragment(entry.url);
    const fmt = isFmp4 ? "MP4" : "HLS";
    const qs = variants.map((v) => {
      const a = audioFor(v);
      // Keep master URL per CONTRACT.md when separate audio belongs to the picture (or always pass master + media.video/audio).
      const targetUrl = a
        ? `${masterBase}#rdm-hls-video=${encodeURIComponent(v.url)}&rdm-hls-audio=${encodeURIComponent(a.url)}`
        : masterBase;
      return {
        label: RDMMedia.qualityName(v.height) || RDMMedia.bitrate(v.bandwidth) || "",
        url: a ? targetUrl : v.url,
        masterUrl: masterBase,
        sourceUrl: masterBase,
        size: RDMMedia.estimate(v.bandwidth, seconds),
        bitrate: v.bandwidth,
        approx: true,
        kind: "hls",
        format: fmt,
        height: v.height,
        videoOnly: false,
        audioOnly: false,
        fromMaster: true,
        media: {
          kind: "hls",
          video: v.url,
          audio: a ? a.url : null,
          audio_only: false,
          height: v.height,
          format: fmt,
          title: entry.title || entry.name || "",
          ...(inlineForItem ? { manifest: inlineForItem } : {}),
        },
      };
    });
    if (audios.length) {
      const def = audios.find((a) => a.isDefault) || audios[0];
      qs.push({
        label: def.name && def.name.length <= 14 ? def.name : "",
        url: def.url,
        masterUrl: masterBase,
        sourceUrl: masterBase,
        size: 0,
        bitrate: 0,
        approx: true,
        kind: "audio",
        format: isFmp4 ? "M4A" : "HLS",
        height: 0,
        videoOnly: false,
        audioOnly: true,
        fromMaster: true,
        media: {
          kind: "hls",
          video: null,
          audio: def.url,
          audio_only: true,
          height: 0,
          format: isFmp4 ? "M4A" : "HLS",
          title: entry.title || entry.name || "",
          ...(inlineForItem ? { manifest: inlineForItem } : {}),
        },
      });
    }
    return { qualities: qs, drm: false, live: false, unsupported: "", fromMaster: true };
  };

  // Backwards-compatible wrapper returning only the qualities array.
  RDMMedia.qualities = async function (entry, fetchText, opts) {
    const r = await RDMMedia.inspectEntry(entry, fetchText, opts);
    return r.qualities;
  };

  // Deduplicates and sorts quality rows (best first: video+audio, then video-only, then audio-only).
  RDMMedia.dedupeQualities = function (list) {
    const masterUrls = new Set();
    let hasMasterStream = false;
    for (const q of list) {
      if (q && q.fromMaster) {
        hasMasterStream = true;
        masterUrls.add(RDMMedia.stripFragment(q.url));
      }
    }
    const byUrl = new Map();
    for (const q of list) {
      if (!q || !q.url) continue;
      // If a master playlist already listed this exact variant URL, drop the standalone duplicate.
      if (!q.fromMaster && (q.kind === "hls" || q.kind === "dash") && masterUrls.has(RDMMedia.stripFragment(q.url))) continue;
      // If a master playlist expanded to variants, drop unlabelled standalone HLS/DASH media playlists from the same page.
      if (hasMasterStream && !q.fromMaster && (q.kind === "hls" || q.kind === "dash") && !q.height && !q.bitrate && !q.size) continue;
      const urlKey = /#rdm-(?:hls-)?(?:video|audio)=/i.test(q.url) ? q.url : RDMMedia.stripFragment(q.url);
      const prev = byUrl.get(urlKey);
      if (!prev || qualityScore(q) > qualityScore(prev)) {
        byUrl.set(urlKey, q);
      }
    }
    // Drop visually identical rows ONLY within the same sourceUrl / manifest so distinct videos in a feed never erase each other (F-20).
    const bySig = new Map();
    for (const q of byUrl.values()) {
      const srcKey = RDMMedia.stripFragment(q.sourceUrl || q.masterUrl || q.url);
      const sig = `${srcKey}|${q.audioOnly ? "a" : q.videoOnly ? "vo" : "v"}|${q.label || ""}|${q.format || ""}|${q.size || 0}|${q.bitrate || 0}|${q.height || 0}`;
      const prev = bySig.get(sig);
      if (!prev || (q.fromMaster && !prev.fromMaster) || (q.size || 0) > (prev.size || 0)) {
        bySig.set(sig, q);
      }
    }
    const out = Array.from(bySig.values());
    out.sort((a, b) => {
      const group = (q) => (q.audioOnly ? 2 : q.videoOnly ? 1 : 0);
      return (
        group(a) - group(b) ||
        (b.height || 0) - (a.height || 0) ||
        (b.size || 0) - (a.size || 0) ||
        (b.bitrate || 0) - (a.bitrate || 0)
      );
    });
    return out;
  };

  function qualityScore(q) {
    return (q.fromMaster ? 1000 : 0) + (q.height ? 100 : 0) + (q.size ? 50 : 0) + (q.bitrate ? 20 : 0) + (q.format ? 10 : 0);
  }

  // Where the RDM button sits on a player: just above its top-right corner (top-left in RTL) when there is room
  // so it doesn't cover top player controls, falling back inside the corner (and always inside in fullscreen).
  // Null when the player is too small or off screen.
  RDMMedia.buttonPlace = function (r, vw, vh, rtl, bw, opts = {}) {
    const minW = opts.audio ? 120 : 160;
    const minH = opts.audio ? 28 : 90;
    if (!r || r.width < minW || r.height < minH || r.bottom < 0 || r.top > vh || r.right < 0 || r.left > vw) return null;
    const w = bw || 190;
    const h = opts.height || 30;
    // Like a tab on the player's top edge, flush with its right corner, on pages of either direction. Without room above
    // (top of the window, full screen) it hangs from the same edge into the player.
    const x = Math.max(0, Math.min(vw - w, r.right - w));
    const above = !opts.fullscreen && r.top >= h;
    const y = above ? r.top - h : Math.max(0, Math.min(vh - h, r.top));
    return { x: Math.round(x), y: Math.round(y), above };
  };

  // Links worth downloading from a list of hrefs: http(s) only, no same-page anchors, no duplicates.
  RDMMedia.cleanLinks = function (hrefs, pageUrl) {
    const out = [];
    const seen = new Set();
    let page = "";
    try {
      const p = new URL(pageUrl);
      page = p.origin + p.pathname + p.search;
    } catch {}
    for (const h of hrefs) {
      let u;
      try {
        u = new URL(h, pageUrl || undefined);
      } catch {
        continue;
      }
      if (!/^https?:$/.test(u.protocol)) continue;
      const noHash = u.origin + u.pathname + u.search;
      if (noHash === page) continue;
      if (seen.has(noHash)) continue;
      seen.add(noHash);
      out.push(noHash);
      if (out.length >= 200) break;
    }
    return out;
  };

  // Clean video/page titles: strip notification counters "(3) ", play icons "▶ ", and common site suffixes.
  RDMMedia.cleanTitle = function (raw) {
    let s = String(raw || "").trim();
    if (!s) return "";
    s = s.replace(/^\(\d+\+?\)\s*/, "");
    s = s.replace(/^[▶►▷●•·\s]+/, "");
    s = s.replace(
      /\s*(?:[-–—|•·/]\s*)(?:YouTube(?:\s+Music)?|Vimeo|Aparat|آپارات|X|Twitter|Instagram|Facebook|TikTok|Reddit|Twitch|Dailymotion|Telegram(?:\s+Web)?)\s*$/i,
      ""
    );
    return s.replace(/\s+/g, " ").trim().slice(0, 140);
  };

  // Shared error-reason-to-i18n-key mapper covering every CONTRACT.md reason.
  RDMMedia.errorKey = function (reply) {
    if (!reply) return "failed";
    if (reply.__extErr) return /invalidated/i.test(reply.__extErr) ? "reloadPage" : "failed";
    if (reply.missing || reply.reason === "rdm_missing" || reply.reason === "missing") return "notInstalled";
    const map = {
      forbidden: "reasonForbidden",
      not_running: "notRunning",
      starting: "reasonStarting",
      protocol: "updateRdm",
      old_version: "updateRdm",
      login: "reasonLogin",
      blocked: "reasonBlocked",
      needs_component: "reasonNeedsComponent",
      component_loading: "reasonComponentLoading",
      not_media: "notMedia",
      timeout: "noAnswer",
      probe_failed: "probeFailed",
      not_a_file: "notAFile",
      mismatch: "mismatch",
      busy: "busy",
      unsupported: "unsupported",
      closing: "notRunning",
      disabled: "reasonDisabled",
      invalid: "reasonInvalid",
      no_page: "reloadPage",
      no_links: "noLinks",
      not_found: "reasonNotFound",
    };
    return map[reply.reason] || "failed";
  };

  // Sizes for the quality list: "1.2 GB", Persian digits when `fa`.
  RDMMedia.size = function (bytes, fa) {
    if (!bytes) return "";
    const units = ["B", "KB", "MB", "GB", "TB"];
    let v = bytes;
    let u = 0;
    while (v >= 1000 && u < 4) {
      v /= 1024;
      u++;
    }
    let n = u ? (v >= 100 ? v.toFixed(0) : v.toFixed(1).replace(/\.0$/, "")) : String(Math.round(v));
    if (fa) n = n.replace(/\d/g, (d) => "۰۱۲۳۴۵۶۷۸۹"[d]).replace(".", "٫");
    return n + " " + units[u];
  };

  // The card for several marked links: beside the point where the mouse was let go, past the end of the marked text, so
  // it covers none of it. Kept as a distance from the text, which moves when the page scrolls.
  RDMMedia.cardPlace = function (box, point, { w, h, vw, vh, gap = 16 }) {
    const p = point || { x: box.left + w / 2, y: box.bottom };
    let above = p.y - box.top < box.bottom - p.y;
    if (!above && box.bottom + gap + h + 14 > vh && box.top - gap - h > 14) above = true;
    else if (above && box.top - gap - h < 14 && box.bottom + gap + h + 14 < vh) above = false;
    const x = Math.max(12, Math.min(vw - w - 12, p.x - w / 2));
    return { above, gap, dx: x - box.left };
  };

  // "RAR", "RAR · PDF", "RAR · PDF +2", or the site when no link shows its type.
  RDMMedia.linkKinds = function (links) {
    const kinds = new Map();
    let host = "";
    for (const l of links) {
      try {
        const u = new URL(l.url);
        host = host || u.hostname.replace(/^www\./, "");
        const e = /\.([a-z0-9]{2,5})$/i.exec(decodeURIComponent(u.pathname));
        if (e && /[a-z]/i.test(e[1]) && !/^(html?|php|aspx?|jsp)$/i.test(e[1])) kinds.set(e[1].toUpperCase(), (kinds.get(e[1].toUpperCase()) || 0) + 1);
      } catch {}
    }
    const all = [...kinds].sort((a, b) => b[1] - a[1]).map((k) => k[0]);
    if (!all.length) return host;
    return all.slice(0, 2).join(" · ") + (all.length > 2 ? ` +${all.length - 2}` : "");
  };

  // Does the address itself say that it is a file? Only such links are asked about before a click: opening others
  // could do something on the site.
  RDMMedia.isFileLink = function (url) {
    try {
      const e = /\.([a-z0-9]{2,5})$/i.exec(decodeURIComponent(new URL(url).pathname));
      return !!e && /[a-z]/i.test(e[1]) && !/^(html?|xhtml|php\d?|aspx?|jspx?|cgi|do|action|com|org|net|ir)$/i.test(e[1]);
    } catch {
      return false;
    }
  };

  // YouTube's own list (page-hook.js compactYt) as rows, one per height, chosen the way the engine chooses.
  RDMMedia.youtubeRows = function (info, pageUrl) {
    if (!info || !Array.isArray(info.formats)) return [];
    const family = (f) => (/webm/i.test(f.mime) ? "webm" : "mp4");
    const codec = (f) => (/avc1|h264/i.test(f.mime) ? 5 : /vp0?9/i.test(f.mime) ? 3 : /av01/i.test(f.mime) ? 1 : 0);
    const names = { 5: "H.264", 3: "VP9", 1: "AV1", 0: "" };
    const audio = info.formats.filter((f) => /^audio\//i.test(f.mime) && !f.dub && !f.drc);
    const bestAudio = (fam) => audio.filter((f) => family(f) === fam).sort((a, b) => b.rate - a.rate)[0];
    const sound = { mp4: bestAudio("mp4"), webm: bestAudio("webm") };
    const byHeight = new Map();
    for (const f of info.formats) {
      const h = RDMMedia.effectiveHeight(f.w, f.h);
      if (!/^video\//i.test(f.mime) || !h) continue;
      const cur = byHeight.get(h);
      const better = !cur || codec(f) - codec(cur) || f.fps - cur.fps || f.rate - cur.rate;
      if (better === true || better > 0) byHeight.set(h, f);
    }
    const title = RDMMedia.cleanTitle(info.title || "");
    const row = (h, f, size, audioOnly) => {
      const format = audioOnly ? (family(f) === "mp4" ? "M4A" : "OPUS") : family(f) === "mp4" ? "MP4" : "WEBM";
      return {
        label: audioOnly ? "" : RDMMedia.qualityName(h) || "",
        url: pageUrl,
        sourceUrl: pageUrl,
        size,
        approx: true,
        fps: audioOnly ? 0 : f.fps,
        kind: "page",
        format,
        height: h,
        audioOnly,
        videoOnly: false,
        note: audioOnly ? "" : names[codec(f)],
        media: { kind: "page", video: null, audio: null, audio_only: audioOnly, height: h, format, title },
      };
    };
    const rows = [...byHeight.entries()]
      .sort((a, b) => b[0] - a[0])
      .map(([h, f]) => row(h, f, f.len ? f.len + ((sound[family(f)] || {}).len || 0) : 0, false));
    const a = sound.mp4 || sound.webm;
    if (rows.length && a) rows.push(row(0, a, a.len, true));
    return rows;
  };

  // The player of an advert, not the video of the page.
  const AD_HOST =
    /(^|\.)(2mdn\.net|doubleclick\.net|gvt1\.com|googlesyndication\.com|imasdk\.googleapis\.com|fwmrm\.net|freewheel\.tv|innovid\.com|springserve\.com|teads\.tv|smartadserver\.com|adnxs\.com|spotx\.tv|spotxchange\.com)$/i;
  RDMMedia.isAdMedia = function (url) {
    try {
      const u = new URL(url);
      return AD_HOST.test(u.hostname) || /[?&]source=gfp_video_ads\b/.test(u.search) || /\/videoplayback\/id\//.test(u.pathname);
    } catch {
      return false;
    }
  };

  if (typeof module !== "undefined" && module.exports) module.exports = RDMMedia;
  root.RDMMedia = RDMMedia;
})(typeof globalThis !== "undefined" ? globalThis : this);
