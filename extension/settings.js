// Settings and download-type helpers shared by the background service worker and the popup (Chrome and Edge).
// Loaded with importScripts (service worker) and a <script> tag (popup).

globalThis.RDM = {
  DEFAULTS: {
    catchDownloads: true,
    // Smaller browser downloads stay in the browser.
    minSizeMB: 1,
    // Extensions to catch; empty = every type.
    fileTypes:
      "3gp 7z aac apk appimage arj avi bin bz2 cab deb dmg exe flac flv gz img iso jar lz lzh m4a m4v mkv mov " +
      "mp3 mp4 mpeg mpg msi msix msu ogg ogv opus pdf pkg rar rpm tar tgz vob wav webm wma wmv xz zip zst",
    // One host per line; subdomains count too.
    excludeSites: "",
    // Synced with RDM when RDM supports catch_settings.
    askEach: false,
    // Catch downloads in Incognito/InPrivate when browser grants access.
    catchIncognito: true,
    // Optional floating chip when highlighting multiple links.
    selectionChip: false,
    // Suppress first-install setup page (e.g. synced profile without RDM).
    hideWelcome: false,
    // Sites where the floating video button is hidden by the user.
    hideButtonSites: "",
  },

  MAX_MIN_SIZE_MB: 100000,

  MIME_TO_EXT: {
    "application/zip": "zip",
    "application/x-zip-compressed": "zip",
    "application/x-7z-compressed": "7z",
    "application/x-rar-compressed": "rar",
    "application/vnd.rar": "rar",
    "application/gzip": "gz",
    "application/x-gzip": "gz",
    "application/x-tar": "tar",
    "application/x-bzip2": "bz2",
    "application/x-xz": "xz",
    "application/zstd": "zst",
    "application/x-lzh-compressed": "lzh",
    "application/x-arj": "arj",
    "application/vnd.ms-cab-compressed": "cab",
    "application/x-msdownload": "exe",
    "application/x-dosexec": "exe",
    "application/x-msdos-program": "exe",
    "application/x-msi": "msi",
    "application/msix": "msix",
    "application/vnd.android.package-archive": "apk",
    "application/vnd.debian.binary-package": "deb",
    "application/x-debian-package": "deb",
    "application/x-rpm": "rpm",
    "application/x-apple-diskimage": "dmg",
    "application/x-newton-compatible-pkg": "pkg",
    "application/x-iso9660-image": "iso",
    "application/java-archive": "jar",
    "application/pdf": "pdf",
    "application/epub+zip": "epub",
    "application/msword": "doc",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document": "docx",
    "application/vnd.ms-excel": "xls",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet": "xlsx",
    "application/vnd.ms-powerpoint": "ppt",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation": "pptx",
    "application/rtf": "rtf",
    "application/x-bittorrent": "torrent",
    "application/vnd.sqlite3": "sqlite",
    "application/x-sqlite3": "sqlite",
    "application/wasm": "wasm",
    "application/x-shockwave-flash": "swf",
    "application/octet-stream": "bin",
    "video/mp4": "mp4",
    "video/x-m4v": "m4v",
    "video/webm": "webm",
    "video/x-matroska": "mkv",
    "video/quicktime": "mov",
    "video/x-msvideo": "avi",
    "video/x-flv": "flv",
    "video/mpeg": "mpg",
    "video/ogg": "ogv",
    "video/3gpp": "3gp",
    "video/3gpp2": "3g2",
    "video/x-ms-wmv": "wmv",
    "video/mp2t": "ts",
    "audio/mpeg": "mp3",
    "audio/mp3": "mp3",
    "audio/mp4": "m4a",
    "audio/x-m4a": "m4a",
    "audio/aac": "aac",
    "audio/ogg": "ogg",
    "audio/opus": "opus",
    "audio/flac": "flac",
    "audio/x-flac": "flac",
    "audio/wav": "wav",
    "audio/x-wav": "wav",
    "audio/webm": "webm",
    "audio/x-ms-wma": "wma",
    "image/jpeg": "jpg",
    "image/png": "png",
    "image/gif": "gif",
    "image/webp": "webp",
    "image/avif": "avif",
    "image/svg+xml": "svg",
    "image/bmp": "bmp",
    "image/tiff": "tiff",
    "image/x-icon": "ico",
    "image/vnd.adobe.photoshop": "psd",
    "font/ttf": "ttf",
    "font/otf": "otf",
    "font/woff": "woff",
    "font/woff2": "woff2",
    "text/csv": "csv",
    "text/plain": "txt",
    "text/markdown": "md",
    "text/vtt": "vtt",
    "application/x-subrip": "srt",
    "application/json": "json",
    "application/xml": "xml",
    "text/xml": "xml",
    "application/sql": "sql",
  },

  load() {
    return chrome.storage.local.get(this.DEFAULTS);
  },

  // "۱٫۵" and "1,5" both mean 1.5. Returns null when invalid.
  parseSize(text) {
    const s = String(text ?? "")
      .trim()
      .replace(/[۰-۹]/g, (d) => "۰۱۲۳۴۵۶۷۸۹".indexOf(d))
      .replace(/[٫,]/g, ".");
    if (!/^\d+(\.\d+)?$/.test(s)) return null;
    const n = Number(s);
    return n >= 0 && n <= this.MAX_MIN_SIZE_MB ? n : null;
  },

  parseTypes(text) {
    return new Set(
      String(text || "")
        .toLowerCase()
        .split(/[\s,;]+/)
        .map((t) => t.replace(/^\*?\./, ""))
        .filter((t) => /^[a-z0-9]{1,10}$/.test(t))
    );
  },

  parseSites(text) {
    return String(text || "")
      .split(/[\s,;]+/)
      .map((s) =>
        s
          .trim()
          .toLowerCase()
          .replace(/^[a-z]+:\/\//, "")
          .replace(/[/?#].*$/, "")
          .replace(/:\d+$/, "")
          .replace(/^\*?\./, "")
      )
      .filter((s) => /^[a-z0-9.-]+$/.test(s) && s.includes("."));
  },

  siteExcluded(url, sites) {
    let host = "";
    try {
      host = new URL(url).hostname.toLowerCase();
    } catch {
      return false;
    }
    return sites.some((s) => host === s || host.endsWith("." + s));
  },

  extOf(name) {
    const last = String(name || "").split(/[\\/]/).pop().split(/[?#]/)[0];
    const m = /\.([a-z0-9]{1,10})$/i.exec(last);
    return m ? m[1].toLowerCase() : "";
  },

  extFromMime(mime) {
    const clean = String(mime || "").split(";")[0].trim().toLowerCase();
    return (clean && this.MIME_TO_EXT[clean]) || "";
  },

  // Parses Content-Disposition header (RFC 5987 filename*= and standard filename=).
  parseContentDisposition(header) {
    const raw = String(header || "").trim();
    if (!raw) return { isAttachment: false, filename: "" };
    const isAttachment = /^attachment\b/i.test(raw);
    let filename = "";
    // Prefer RFC 5987 filename*=charset'lang'value
    const extM = /;\s*filename\*\s*=\s*([^;\s]+)/i.exec(raw);
    if (extM) {
      const val = extM[1].replace(/^"|"$/g, "");
      const parts = val.split("'");
      const encoded = parts.length >= 3 ? parts.slice(2).join("'") : val;
      try {
        filename = decodeURIComponent(encoded);
      } catch {
        filename = encoded;
      }
    }
    if (!filename) {
      const stdM = /;\s*filename\s*=\s*(?:"((?:\\.|[^"\\])*)"|([^;\r\n]+))/i.exec(raw);
      if (stdM) {
        filename = (stdM[1] !== undefined ? stdM[1].replace(/\\(.)/g, "$1") : stdM[2]).trim();
      }
    }
    if (filename) filename = filename.split(/[\\/]/).pop().trim();
    return { isAttachment, filename };
  },

  filenameFromContentType(ct) {
    const raw = String(ct || "");
    const m = /;\s*name\s*=\s*(?:"((?:\\.|[^"\\])*)"|([^;\r\n]+))/i.exec(raw);
    if (!m) return "";
    const name = (m[1] !== undefined ? m[1].replace(/\\(.)/g, "$1") : m[2]).trim();
    return name.split(/[\\/]/).pop().trim();
  },
};
