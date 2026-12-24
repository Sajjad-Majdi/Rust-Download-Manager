#!/usr/bin/env node
// Builds separate Chrome and Edge MV3 extension folders from the shared source.
// Output: extension/dist/chrome and extension/dist/edge.

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");

const ROOT = __dirname;
const DIST = path.join(ROOT, "dist");

const BROWSERS = {
  chrome: {
    id: "ohhfgkpjbdjmpbblkhaakdghjijhiibj",
    key: "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAs4UTiRRy6puoX0v3Xh+ZLWMIeBW/MZjYoVLWi15dCnSrWoZhrrcS4Ud6JZqKK5d2Vxgd3lBRspocRBgIpeBS+BSH+m+zbuxVfSG+LRhbAxDXHH3djh9xdXBjnZIV7XLDEyioGXkkZePjzKq0WbFl8BlDy+I3DqlXYPLBCIt5FsCVYrSk62hycOhoL16z2H44Z6hkDh9IEruTLeq+IQsup/LsE076N+utTuLqPfJh5edP0ScVEx+DTksxDgl6DJx1Qn0UQ/cqq6pX40EA/wvOOl89zqXVVzgUgajFsUnXDAipwQSiPpukyC04RBm9vegQj5euXXCVAD16b3KMuDS0KwIDAQAB",
  },
  edge: {
    id: "ehmbnclaleeimllocdibaalphcmcdmjb",
    key: "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAnc/gmHFoiwkhZA3HUICZdE4kvVlvm/RcILmGhmVWjSwr83NUhdxY17pzLxNLouE2rzJY5YZWisNHNcr9dG63vivfEkUI/YIDd+wu3RfRfM3OS2BMKNx8PaxkrAE7pFSMOF87fNSglAw7ko9x390BTlIfnG82wURQMG8MID+5qs8X3ux8YMjeSviFG+11eRIq7TU8yhzyHzuoRypADo0SCScYGYM7zOD3Q3szrnHzub7dNImfTPBnTc7GOtM4FEffqwskCMpDTp1+Ul9AWjPWXFg4/RJgJ215HA41yroetNJjNhkPN93LUgWrWmL/3HTmisd1ZbC8YhK20up65JCAcwIDAQAB",
  },
};

const FILES = [
  "background.js",
  "content.js",
  "media.js",
  "page-hook.js",
  "popup.css",
  "popup.html",
  "popup.js",
  "settings.js",
  "sites.js",
  "tint.js",
  "welcome.css",
  "welcome.html",
  "welcome.js",
];
const DIRS = ["icons", "_locales"];

function idFromKey(b64) {
  const der = Buffer.from(b64, "base64");
  const hex = crypto.createHash("sha256").update(der).digest("hex").slice(0, 32);
  return hex.replace(/[0-9a-f]/g, (c) => String.fromCharCode(97 + parseInt(c, 16)));
}

function copyFileSafe(src, dst) {
  fs.writeFileSync(dst, fs.readFileSync(src));
}

function copyDir(src, dst) {
  fs.mkdirSync(dst, { recursive: true });
  for (const ent of fs.readdirSync(src, { withFileTypes: true })) {
    const s = path.join(src, ent.name);
    const d = path.join(dst, ent.name);
    if (ent.isDirectory()) copyDir(s, d);
    else copyFileSafe(s, d);
  }
}

function build() {
  const base = JSON.parse(fs.readFileSync(path.join(ROOT, "manifest.json"), "utf8"));
  delete base.browser_specific_settings;
  if (base.background) delete base.background.scripts;

  fs.rmSync(DIST, { recursive: true, force: true });
  fs.mkdirSync(DIST, { recursive: true });

  for (const [name, cfg] of Object.entries(BROWSERS)) {
    const computed = idFromKey(cfg.key);
    if (computed !== cfg.id) {
      throw new Error(`${name} key ID mismatch: expected ${cfg.id}, got ${computed}`);
    }
    const out = path.join(DIST, name);
    fs.mkdirSync(out, { recursive: true });
    for (const f of FILES) copyFileSafe(path.join(ROOT, f), path.join(out, f));
    for (const d of DIRS) copyDir(path.join(ROOT, d), path.join(out, d));
    const manifest = { ...base, key: cfg.key };
    fs.writeFileSync(path.join(out, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n", "utf8");
    console.log(`built ${name}: ${out} (${cfg.id})`);
  }
}

if (require.main === module) build();
module.exports = { BROWSERS, idFromKey, build };
