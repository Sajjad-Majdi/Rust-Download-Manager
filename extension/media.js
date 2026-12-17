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

  // Extracts a resolution height hint (e.g. 1080) from a URL/filename when metadata is missing.
  RDMMedia.heightFromUrl = function (url) {
    const s = safePathname(url);
    const dim = /(?:^|[^0-9])(\d{3,4})[xX×](\d{3,4})(?:$|[^0-9])/.exec(s);
    if (dim) {
      const h = parseInt(dim[2], 10);
      if (h >= 144 && h <= 4320) return h;
    }
    const p = /(?:^|[^0-9])(4320|2160|1440|1080|720|576|540|480|360|240|144)[pP](?:$|[^a-zA-Z0-9])/.exec(s);
    if (p) return parseInt(p[1], 10);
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
        pending = {
          bandwidth: parseInt(a["AVERAGE-BANDWIDTH"] || a.BANDWIDTH || "0", 10) || 0,
          width: res ? parseInt(res[1], 10) : 0,
          height: res ? parseInt(res[2], 10) : 0,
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
  // DOMParser). Properly scopes ContentProtection to AdaptationSet vs individual Representation.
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
        if (!self) sets.push({ attrs: a, protected: false });
      } else if (name === "ContentProtection") {
        if (currentRep) currentRep.protected = true;
        else if (sets.length) sets[sets.length - 1].protected = true;
      } else if (name === "Representation") {
        const setEntry = sets[sets.length - 1] || { attrs: {}, protected: false };
        const set = setEntry.attrs;
        const mime = a.mimeType || set.mimeType || "";
        const kind = set.contentType || mime.split("/")[0] || "";
        const r = {
          id: a.id || "",
          bandwidth: parseInt(a.bandwidth || "0", 10) || 0,
          width: parseInt(a.width || set.width || set.maxWidth || "0", 10) || 0,
          height: parseInt(a.height || set.height || set.maxHeight || "0", 10) || 0,
          mime,
          codecs: a.codecs || set.codecs || "",
          lang: set.lang || "",
          protected: setEntry.protected,
        };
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

  // Full inspection of one media entry: { qualities, drm, live, unsupported, error, fromMaster }.
  RDMMedia.inspectEntry = async function (entry, fetchText, opts = {}) {
    if (!entry || !entry.url) return { qualities: [], drm: false, live: false, unsupported: "" };
    if (entry.unsupported) return { qualities: [], drm: false, live: false, unsupported: entry.unsupported };
    if (entry.drm) return { qualities: [], drm: true, live: false, unsupported: "" };

    const isDash = isDashEntry(entry);
    const isHls = !isDash && isHlsEntry(entry);
    if (!isDash && !isHls) {
      const isAudio = entry.audioOnly || (entry.type && entry.type.startsWith("audio")) || /\.(mp3|m4a|aac|oga|opus|flac|wav)(?:[?#]|$)/i.test(entry.url);
      const kind = isAudio ? "audio" : "video";
      const height = isAudio ? 0 : entry.height || RDMMedia.heightFromUrl(entry.url);
      const format = entry.format || RDMMedia.formatFromMimeOrUrl(entry.type, entry.url) || (isAudio ? "AUDIO" : "VIDEO");
      const label = isAudio ? "" : RDMMedia.qualityName(height) || "";
      return {
        qualities: [
          {
            label,
            url: entry.url,
            sourceUrl: entry.url,
            size: entry.size || 0,
            bitrate: entry.bitrate || 0,
            approx: false,
            kind,
            format,
            height,
            videoOnly: !!entry.videoOnly,
            audioOnly: isAudio,
            fileHint: shortNameFromUrl(entry.url),
          },
        ],
        drm: false,
        live: false,
        unsupported: "",
        fromMaster: false,
      };
    }

    const text = await fetchText(entry.url, { timeoutMs: opts.timeoutMs || 5000 });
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
      // RDM can mux separate video + audio only for MP4; when MP4 exists, show MP4 tracks (else all tracks).
      const usableVideos = hasAudio && mp4Videos.length ? mp4Videos : m.videos;
      const seenV = new Set();
      const qs = [];
      for (const v of usableVideos) {
        const fmt = RDMMedia.formatFromMimeOrUrl(v.mime, entry.url) || "MP4";
        const key = `${v.height || v.bandwidth}|${fmt}`;
        if (seenV.has(key)) continue;
        seenV.add(key);
        const muxAudio = hasAudio && fmt === "MP4" ? mp4Audio || null : null;
        qs.push({
          label: RDMMedia.qualityName(v.height) || RDMMedia.bitrate(v.bandwidth) || "",
          url: RDMMedia.stripFragment(entry.url) + "#rdm-video=" + encodeURIComponent(v.id),
          sourceUrl: RDMMedia.stripFragment(entry.url),
          size: RDMMedia.estimate(v.bandwidth + (muxAudio ? muxAudio.bandwidth : 0), duration),
          bitrate: v.bandwidth,
          approx: true,
          kind: "dash",
          format: fmt,
          height: v.height,
          videoOnly: hasAudio && fmt !== "MP4",
          audioOnly: false,
          fromMaster: true,
        });
      }
      if (bestAudio) {
        const fmt = RDMMedia.formatFromMimeOrUrl(bestAudio.mime, entry.url) || "M4A";
        qs.push({
          label: "",
          url: RDMMedia.stripFragment(entry.url) + "#rdm-audio=" + encodeURIComponent(bestAudio.id),
          sourceUrl: RDMMedia.stripFragment(entry.url),
          size: RDMMedia.estimate(bestAudio.bandwidth, duration),
          bitrate: bestAudio.bandwidth,
          approx: true,
          kind: "audio",
          format: fmt,
          height: 0,
          videoOnly: false,
          audioOnly: true,
          fromMaster: true,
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
            format: isFmp4 ? "MP4" : "HLS",
            height,
            seconds: d,
            videoOnly: false,
            audioOnly: false,
            fromMaster: false,
          },
        ],
        drm: false,
        live: false,
        unsupported: "",
        fromMaster: false,
      };
    }

    // Use the player's known duration to avoid a slow second fetch when available.
    let seconds = entry.duration && Number.isFinite(entry.duration) && entry.duration > 0 ? entry.duration : 0;
    let isLive = false;
    let isDrm = false;
    if (!seconds && opts.fetchDuration !== false) {
      try {
        const sub = await fetchText(variants[variants.length - 1].url, { timeoutMs: 2500 });
        if (RDMMedia.isHlsDrm(sub)) isDrm = true;
        else if (!/#EXT-X-ENDLIST/.test(sub)) isLive = true;
        else seconds = RDMMedia.hlsDuration(sub);
      } catch {}
    }
    if (isDrm) return { qualities: [], drm: true, live: false, unsupported: "" };
    if (isLive) return { qualities: [], drm: false, live: true, unsupported: "" };

    const qs = variants.map((v) => ({
      label: RDMMedia.qualityName(v.height) || RDMMedia.bitrate(v.bandwidth) || "",
      url: v.url,
      sourceUrl: entry.url,
      size: RDMMedia.estimate(v.bandwidth, seconds),
      bitrate: v.bandwidth,
      approx: true,
      kind: "hls",
      format: "HLS",
      height: v.height,
      videoOnly: false,
      audioOnly: false,
      fromMaster: true,
    }));
    const audios = variants.audios || [];
    if (audios.length) {
      const def = audios.find((a) => a.isDefault) || audios[0];
      qs.push({
        label: def.name && def.name.length <= 14 ? def.name : "",
        url: def.url,
        sourceUrl: entry.url,
        size: 0,
        bitrate: 0,
        approx: true,
        kind: "audio",
        format: "HLS",
        height: 0,
        videoOnly: false,
        audioOnly: true,
        fromMaster: true,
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
      const urlKey = /#rdm-(?:video|audio)=/i.test(q.url) ? q.url : RDMMedia.stripFragment(q.url);
      const prev = byUrl.get(urlKey);
      if (!prev || qualityScore(q) > qualityScore(prev)) {
        byUrl.set(urlKey, q);
      }
    }
    // Also drop visually identical rows (same audioOnly/videoOnly, label, format, size, bitrate).
    const bySig = new Map();
    for (const q of byUrl.values()) {
      const sig = `${q.audioOnly ? "a" : q.videoOnly ? "vo" : "v"}|${q.label || ""}|${q.format || ""}|${q.size || 0}|${q.bitrate || 0}|${q.height || 0}`;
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

  // Where the RDM button sits on a player: its top-right corner (top-left in a right-to-left page), inside the
  // video and the window. Null when the player is too small or off screen.
  RDMMedia.buttonPlace = function (r, vw, vh, rtl, bw) {
    if (!r || r.width < 160 || r.height < 90 || r.bottom < 0 || r.top > vh || r.right < 0 || r.left > vw) return null;
    const w = bw || 84;
    const x = rtl ? Math.max(6, r.left + 10) : Math.min(vw - w - 6, r.right - w - 10);
    const y = Math.max(6, Math.min(vh - 40, r.top + 10));
    return { x: Math.round(x), y: Math.round(y) };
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

  if (typeof module !== "undefined" && module.exports) module.exports = RDMMedia;
  root.RDMMedia = RDMMedia;
})(typeof globalThis !== "undefined" ? globalThis : this);
