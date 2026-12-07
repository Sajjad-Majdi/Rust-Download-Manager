// Settings shared by the background script and the popup.
// Loaded with importScripts (Chrome service worker), the "scripts" list
// (Firefox) and a <script> tag (popup).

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
  },

  MAX_MIN_SIZE_MB: 100000,

  load() {
    return (globalThis.browser ?? globalThis.chrome).storage.local.get(this.DEFAULTS);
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
};
