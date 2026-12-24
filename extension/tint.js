// The colour picked in RDM (Settings > General > Colour) also colours the extension. The style sheets are written in
// RDM's blue; for another colour every bluish value in them gets the new hue and keeps its lightness, as the app's
// own theme does (crates/rdm-app/src/theme.rs). Red, green and grey stay.
(() => {
  // hue in degrees and chroma factor, the same as ACCENTS in theme.rs
  const ACCENTS = {
    turquoise: [205, 1], blue: [252, 1.1], violet: [296, 1.1], rose: [356, 1.05],
    coral: [36, 1.05], amber: [76, 1], green: [154, 1], slate: [250, 0.32],
  };
  const BASE = "blue";
  const cbrt = Math.cbrt;
  const toLin = (v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  const toGamma = (v) => (v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055);

  function toLch(rgb) {
    const [r, g, b] = rgb.map((v) => toLin(v / 255));
    const l = cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
    const m = cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
    const s = cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
    const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
    const B = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
    return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, Math.hypot(A, B), ((Math.atan2(B, A) * 180) / Math.PI + 360) % 360];
  }

  function toRgb(L, C, H) {
    const h = (H * Math.PI) / 180;
    for (let c = C, i = 0; ; c *= 0.93, i++) {
      const [a, b] = [c * Math.cos(h), c * Math.sin(h)];
      const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
      const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
      const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
      const out = [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
      ];
      if (i > 40 || out.every((v) => v > -0.002 && v < 1.002)) return out.map((v) => Math.round(255 * toGamma(Math.min(1, Math.max(0, v)))));
    }
  }

  const known = (name) => (Object.hasOwn(ACCENTS, name) ? name : BASE);

  /** One colour or a whole style sheet in the hue of `to`. */
  function tint(css, to, from = BASE) {
    const [h0, k0] = ACCENTS[known(from)];
    const [h1, k1] = ACCENTS[known(to)];
    if (h0 === h1 && k0 === k1) return css;
    const turn = (rgb) => {
      const [l, c, h] = toLch(rgb);
      const off = Math.abs(((h - h0 + 540) % 360) - 180);
      return c < 0.002 || off > 32 ? null : toRgb(l, (c * k1) / k0, h1);
    };
    return css
      .replace(/#([0-9a-f]{6})([0-9a-f]{2})?\b/gi, (all, hex, alpha) => {
        const v = turn([0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16)));
        return v ? `#${v.map((x) => x.toString(16).padStart(2, "0")).join("")}${alpha || ""}` : all;
      })
      .replace(/rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,/g, (all, r, g, b) => {
        const v = turn([+r, +g, +b]);
        return v ? `rgba(${v.join(", ")},` : all;
      });
  }

  /** Calls `use(accent)` now and at every change of the colour in RDM. */
  function follow(use) {
    try {
      chrome.storage.onChanged.addListener((c, area) => {
        if (area === "local" && c.accent) use(known(c.accent.newValue));
      });
      chrome.storage.local.get({ accent: BASE }).then((s) => use(known(s.accent)), () => {});
    } catch {}
  }

  /** For our own pages: their style sheet in RDM's colour. */
  async function page() {
    const link = document.querySelector('link[rel="stylesheet"]');
    const css = await (await fetch(link.href)).text();
    let style = null;
    follow((accent) => {
      if (accent === BASE && !style) return;
      if (!style) document.head.append((style = document.createElement("style")));
      // only the colours: the rest of the sheet already works, and twice would start its movements again
      style.textContent = tint((css.match(/^:root \{[^}]*\}|^@media \(prefers-color-scheme: dark\) \{\s*:root \{[^}]*\}\s*\}/gm) || []).join("\n"), accent);
    });
  }

  const api = { ACCENTS, BASE, known, tint, follow, page };
  globalThis.RDMTint = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})();
