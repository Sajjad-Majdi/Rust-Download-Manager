// The RDM button on videos and sound players: appears on the player under the mouse; clicking lists every quality
// the page offers (direct files, HLS variants, DASH tracks, site streams, with format and size/bitrate); clicking
// a row sends it to RDM with clear inline feedback. Built strictly without HTML string sinks (Trusted Types safe),
// runs from document_start across all frames (including about:blank/srcdoc/blob and Shadow DOM), handles
// pointer-events:none players, dynamic players, and fullscreen top-layer/idle-hide.
(() => {
  // Skip non-HTML documents (XML/RSS, SVG) where custom element style / Shadow DOM throw.
  if (
    typeof document !== "undefined" &&
    document.documentElement &&
    document.documentElement.namespaceURI &&
    document.documentElement.namespaceURI !== "http://www.w3.org/1999/xhtml"
  ) {
    return;
  }
  // If re-injected after an extension update/reload, tear down any stale instance cleanly.
  if (typeof window.__rdmPillTeardown === "function") {
    try {
      window.__rdmPillTeardown();
    } catch {}
  }

  const M = globalThis.RDMMedia;
  const S = globalThis.RDMSites;
  const SVG_NS = "http://www.w3.org/2000/svg";
  const FS_IDLE_MS = 2500;

  const t = (key) => {
    try {
      return chrome.i18n.getMessage(key) || key;
    } catch {
      return key;
    }
  };
  let fa = false;
  try {
    fa = (chrome.i18n.getUILanguage() || "").startsWith("fa");
  } catch {}
  const sep = fa ? "، " : " · ";
  const direct = (src) => /^https?:/i.test(src || "");
  const isVideo = (el) => !!el && el.nodeType === 1 && el.tagName === "VIDEO";
  const isAudio = (el) => !!el && el.nodeType === 1 && el.tagName === "AUDIO";
  const isPlayer = (el) => isVideo(el) || isAudio(el);
  const isStreamEntry = (e) => {
    const ty = String((e && e.type) || "").toLowerCase();
    return (
      ty === "video/hls" ||
      ty === "video/dash" ||
      ty.includes("mpegurl") ||
      ty.includes("dash+xml") ||
      /\.(m3u8|mpd)(?:[?#]|$)/i.test((e && e.url) || "")
    );
  };

  function safeDecode(s) {
    try {
      return decodeURIComponent(s);
    } catch {
      return s;
    }
  }

  function safeSend(msg) {
    try {
      return chrome.runtime.sendMessage(msg).catch((e) => ({ __extErr: String((e && e.message) || e) }));
    } catch (e) {
      return Promise.resolve({ __extErr: String((e && e.message) || e) });
    }
  }

  function getFullscreenElement() {
    let fs = document.fullscreenElement || document.webkitFullscreenElement || null;
    while (fs && fs.shadowRoot && (fs.shadowRoot.fullscreenElement || fs.shadowRoot.webkitFullscreenElement)) {
      fs = fs.shadowRoot.fullscreenElement || fs.shadowRoot.webkitFullscreenElement;
    }
    return fs;
  }

  // ───── Trusted-Types-safe SVG & Shadow DOM construction (zero HTML strings) ─────

  function makeSvg(cls, shapes, viewBox = "0 0 24 24", sw = "2.4") {
    const svg = document.createElementNS(SVG_NS, "svg");
    if (cls) svg.setAttribute("class", cls);
    svg.setAttribute("viewBox", viewBox);
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", sw);
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    for (const [tag, attrs] of shapes) {
      const n = document.createElementNS(SVG_NS, tag);
      for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
      svg.appendChild(n);
    }
    return svg;
  }

  const ICONS = {
    dl: () => makeSvg("", [["path", { d: "M12 4v11M7 10.5l5 5 5-5M5 20h14" }]]),
    x: () => makeSvg("", [["path", { d: "M6 6l12 12M18 6L6 18" }]], "0 0 24 24", "2.6"),
    hide: () => makeSvg("go", [["path", { d: "M6 6l12 12M18 6L6 18" }]]),
    off: () => makeSvg("go", [["circle", { cx: "12", cy: "12", r: "9" }], ["path", { d: "M5.8 5.8l12.4 12.4" }]]),
    chev: () => makeSvg("chev", [["path", { d: "M6 9l6 6 6-6" }]], "0 0 24 24", "2.6"),
    go: () => makeSvg("go", [["path", { d: "M12 4v11M7 10.5l5 5 5-5M5 20h14" }]]),
    spin: () => makeSvg("go", [["path", { d: "M12 3a9 9 0 1 0 9 9" }]]),
    done: () => makeSvg("go", [["path", { d: "M5 12.5l4.5 4.5L19 7" }]], "0 0 24 24", "2.6"),
    err: () => makeSvg("go", [["circle", { cx: "12", cy: "12", r: "9" }], ["path", { d: "M12 8v5M12 16.5h.01" }]]),
  };

  const CSS_TEXT = [
    ":host { --acc: #3b6a9c; --acch: #315985; --on: #f7fbff; --bg: #f6faff; --fg: #152435; --fg2: #3b4f66; --line: #d2ddea; --hov: #cde2fa99; --bad: #a72120; --badbg: #fde7e6; --ok: #0b7643; --okbg: #0b76431f; --b1: #fcfdff; --b2: #d7e1ec; --be: #a3b3c6; --bh: #ffffff; --s1: #c8d5e4; --s2: #b1c2d6; --se: #94a7bc; --k1: #4d84c1; --k2: #315884; --ke: #244364; --kh: rgba(255, 255, 255, .38); }",
    "@media (prefers-color-scheme: dark) {",
    "  :host { --acc: #8bc0fc; --acch: #add2fc; --on: #0b1b2d; --bg: #202b38; --fg: #edf3f9; --fg2: #b3bfcd; --line: #405265; --hov: #2c435d; --bad: #fba29b; --badbg: #3e2423; --ok: #71df9c; --okbg: #71df9c24; --b1: #3a4654; --b2: #1c242e; --be: #0e141a; --bh: rgba(255, 255, 255, .17); --s1: #4a5e75; --s2: #3d4e63; --se: #758ba5; --k1: #b7d7fc; --k2: #68a6eb; --ke: #4574a7; --kh: rgba(255, 255, 255, .6); }",
    "}",
    "* { box-sizing: border-box; }",
    ".wrap { font: 500 12.5px/1.3 'Segoe UI Variable Text', 'Segoe UI', Vazirmatn, system-ui, Tahoma, sans-serif; color: var(--fg); position: relative; }",
    ".bar { position: relative; display: flex; align-items: center; gap: 2px; height: 30px; padding: 3px; border-radius: 10px 10px 0 0; white-space: nowrap;",
    "  color: var(--fg); background: linear-gradient(180deg, var(--b1), var(--b2)); border: 1px solid var(--be); border-bottom-width: 0;",
    "  box-shadow: inset 0 1px 0 var(--bh), 0 -3px 10px rgba(6, 17, 30, .22);",
    "  opacity: 0; translate: 0 6px; transition: opacity .16s ease-out, translate .18s cubic-bezier(.2,.8,.2,1); }",
    ".bar.in { border-radius: 0 0 10px 10px; border-width: 0 1px 1px; translate: 0 -6px; box-shadow: inset 0 -1px 0 var(--bh), 0 4px 12px rgba(6, 17, 30, .3); }",
    ".bar:has(.pill.on) { opacity: 1; translate: 0 0; }",
    "button.pill { all: unset; box-sizing: border-box; cursor: pointer; display: flex; align-items: center; gap: 6px; height: 100%; padding: 0 8px 1px 7px; border-radius: 7px;",
    "  font: 600 12.5px/1 'Segoe UI Variable Text', 'Segoe UI', Vazirmatn, system-ui, Tahoma, sans-serif;",
    "  color: var(--on); background: linear-gradient(180deg, var(--k1), var(--k2)); border: 1px solid var(--ke);",
    "  box-shadow: inset 0 1px 0 var(--kh), inset 0 -1px 0 rgba(11, 27, 45, .14), 0 1px 2px rgba(6, 17, 30, .35);",
    "  transition: filter .12s, box-shadow .1s, translate .08s; }",
    "button.pill:hover { filter: brightness(1.07) saturate(1.05); }",
    "button.pill:active { translate: 0 1px; filter: brightness(.95); box-shadow: inset 0 2px 4px rgba(11, 27, 45, .35); }",
    "button.pill:focus-visible, button.x:focus-visible { outline: 2px solid var(--on); outline-offset: -4px; }",
    "button.pill.wait { animation: pulse 1.1s ease-in-out infinite; cursor: progress; }",
    "button.pill.done { color: #f7fbff; background: linear-gradient(180deg, #159457, #0a6a3b); border-color: #075130; }",
    "button.pill.fail { color: #f7fbff; background: linear-gradient(180deg, #c23a30, #98201a); border-color: #74140f; animation: shake .32s ease-out; }",
    "button.x { all: unset; box-sizing: border-box; cursor: pointer; width: 22px; height: 22px; border-radius: 7px; display: grid; place-items: center; color: var(--fg2); transition: background-color .12s, color .12s, scale .1s; }",
    "button.x:hover { background: var(--hov); color: var(--fg); }",
    "button.x:active { scale: .9; }",
    "button.x svg { width: 12px; height: 12px; }",
    ".bar.small .lbl:not(.keep), .bar.small .chev { display: none; }",
    // several links: a small pile of cards that floats beside the marked text
    ".stack { position: fixed; height: 54px; pointer-events: none; opacity: 0; scale: .94; transition: opacity .14s ease-out, scale .24s cubic-bezier(.2,1.2,.3,1); }",
    ".stack.on { opacity: 1; scale: 1; pointer-events: auto; }",
    ".sheet { position: absolute; inset: 0; border-radius: 14px; border: 1px solid var(--se); box-shadow: 0 6px 16px rgba(6, 17, 30, .22); transition: transform .28s cubic-bezier(.2,1.1,.3,1); }",
    ".sheet.s1 { background: var(--s1); }",
    ".sheet.s2 { background: var(--s2); }",
    ".sheet.s1 { transform: translate(14px, 12px) rotate(5deg); }",
    ".sheet.s2 { transform: translate(-14px, 14px) rotate(-6deg); }",
    ".stack.on .sheet.s1 { transform: translate(0, 6px) scaleX(.95); }",
    ".stack.on .sheet.s2 { transform: translate(0, 12px) scaleX(.9); }",
    ".stack.on:has(.card:hover) .sheet.s1 { transform: translate(5px, 6px) rotate(2.2deg); }",
    ".stack.on:has(.card:hover) .sheet.s2 { transform: translate(-5px, 9px) rotate(-2.4deg); }",
    "button.card { all: unset; box-sizing: border-box; position: relative; cursor: pointer; display: flex; align-items: center; gap: 11px; height: 54px; padding: 0 16px 0 7px; border-radius: 14px; white-space: nowrap; color: var(--fg);",
    "  background: linear-gradient(180deg, var(--b1), var(--b2)); border: 1px solid var(--be); box-shadow: inset 0 1px 0 var(--bh), 0 8px 22px rgba(6, 17, 30, .34); transition: translate .1s; }",
    ".stack[dir=rtl] button.card { padding: 0 7px 0 16px; }",
    "button.card:active { translate: 0 2px; }",
    "button.card:focus-visible { outline: 2px solid var(--acc); outline-offset: 2px; }",
    "button.card b { display: grid; place-items: center; min-width: 40px; height: 40px; padding: 0 7px; border-radius: 10px; font: 700 20px/1 'Segoe UI Variable Display', 'Segoe UI', Vazirmatn, system-ui, Tahoma, sans-serif; font-variant-numeric: tabular-nums;",
    "  color: var(--on); background: linear-gradient(180deg, var(--k1), var(--k2)); border: 1px solid var(--ke); box-shadow: inset 0 1px 0 var(--kh); transition: filter .12s; }",
    "button.card b.long { font-size: 16px; }",
    "button.card:hover b { filter: brightness(1.07) saturate(1.05); }",
    "button.card span { display: flex; flex-direction: column; gap: 3px; font: 600 13px/1.2 'Segoe UI Variable Text', 'Segoe UI', Vazirmatn, system-ui, Tahoma, sans-serif; }",
    "button.card small { font-size: 11px; font-weight: 500; color: var(--fg2); max-width: 170px; overflow: hidden; text-overflow: ellipsis; }",
    ".stack[dir=rtl] small { text-align: right; }",
    "button.card svg { width: 17px; height: 17px; flex: none; margin-inline-start: 3px; color: var(--acc); transition: transform .2s ease-out; }",
    "button.card:hover svg { transform: translateY(2px); }",
    ".stack button.x { position: absolute; top: -8px; inset-inline-end: -8px; border-radius: 50%; background: var(--b1); border: 1px solid var(--be); box-shadow: 0 2px 6px rgba(6, 17, 30, .28); }",
    ".stack button.x:hover { background: var(--b2); }",
    ".stack button.x svg { width: 10px; height: 10px; }",
    ".mark { position: fixed; box-sizing: border-box; border: 1.5px solid var(--acc); border-radius: 6px; pointer-events: none; animation: markin .16s ease-out both; }",
    "@keyframes markin { from { opacity: 0; scale: 1.03; } }",
    ".pill svg { width: 15px; height: 15px; flex: none; transition: transform .2s ease-out; }",
    ".pill:hover svg { transform: translateY(1px); }",
    ".pill .chev { width: 11px; height: 11px; opacity: .85; transition: transform .2s ease-out; }",
    ".pill.open .chev { transform: rotate(180deg); }",
    "span.swap { opacity: 0; }",
    ".lbl { transition: opacity .1s; }",
    ".panel {",
    "  position: absolute; top: 34px; min-width: min(240px, calc(100vw - 12px)); max-width: min(360px, calc(100vw - 12px));",
    "  max-height: min(400px, calc(100vh - 56px)); overflow-y: auto; scrollbar-width: thin; scrollbar-color: var(--line) transparent; padding: 6px;",
    "  background: var(--bg); border: 1px solid var(--line); border-radius: 12px;",
    "  box-shadow: 0 12px 32px rgba(9, 18, 28, .35);",
    "  opacity: 0; translate: 0 -6px; scale: .97; transform-origin: top right; pointer-events: none;",
    "  transition: opacity .14s ease-out, translate .16s cubic-bezier(.2,.8,.2,1), scale .16s cubic-bezier(.2,.8,.2,1);",
    "}",
    ".panel.rtl { transform-origin: top left; }",
    ".panel.above { top: auto; bottom: 34px; translate: 0 6px; transform-origin: bottom right; }",
    ".panel.above.rtl { transform-origin: bottom left; }",
    ".panel.open { opacity: 1; translate: 0 0; scale: 1; pointer-events: auto; }",
    ".head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 6px 10px 6px; color: var(--fg2); font-weight: 600; font-size: 11.5px; }",
    ".head-x { all: unset; cursor: pointer; width: 20px; height: 20px; border-radius: 6px; display: grid; place-items: center; color: var(--fg2); font-size: 14px; line-height: 1; transition: background-color .12s, color .12s; }",
    ".head-x:hover { background: var(--hov); color: var(--fg); }",
    ".row {",
    "  all: unset; box-sizing: border-box; display: flex; align-items: center; gap: 10px; width: 100%;",
    "  padding: 8px 10px; border-radius: 8px; cursor: pointer; color: var(--fg);",
    "  transition: background-color .1s, scale .08s ease-out;",
    "  animation: in .16s ease-out both;",
    "}",
    ".row:hover { background: var(--hov); }",
    ".row:active { scale: .985; background: var(--hov); }",
    ".row:focus-visible { outline: 2px solid var(--acc); outline-offset: -2px; }",
    ".row.sending { background: var(--hov); cursor: progress; }",
    ".row.sent { background: var(--okbg); }",
    ".row.fail { background: var(--badbg); }",
    ".info { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 1px; }",
    ".top { display: flex; align-items: center; gap: 6px; min-width: 0; }",
    ".q { font-weight: 700; white-space: nowrap; }",
    ".tag { font-size: 10px; font-weight: 700; letter-spacing: .2px; padding: 1px 5px; border-radius: 4px; background: var(--hov); color: var(--acc); white-space: nowrap; }",
    ".s { color: var(--fg2); font-size: 11.5px; font-variant-numeric: tabular-nums; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }",
    ".row.sent .s { color: var(--ok); font-weight: 600; }",
    ".row.fail .s { color: var(--bad); font-weight: 600; white-space: normal; }",
    ".row.sending .s { color: var(--acc); font-weight: 600; }",
    ".go { width: 18px; height: 18px; color: var(--acc); flex: none; transition: transform .15s; }",
    ".row:hover .go { transform: translateY(1px); }",
    ".row.sent .go { color: var(--ok); }",
    ".row.fail .go { color: var(--bad); }",
    ".row.sending .go { animation: spin .8s linear infinite; transform: none; }",
    ".shim { height: 38px; margin: 4px 6px; border-radius: 8px; background: linear-gradient(90deg, var(--hov), rgba(127,127,127,.18), var(--hov)); background-size: 200% 100%; animation: shim 1.2s linear infinite; }",
    ".more { padding: 6px 10px; font-size: 11px; color: var(--fg2); }",
    ".empty { padding: 10px 12px 12px; color: var(--fg2); line-height: 1.4; animation: in .16s ease-out both; }",
    ".empty.warn { color: var(--bad); }",
    ".act-btn { all: unset; box-sizing: border-box; display: inline-flex; align-items: center; gap: 6px; margin-top: 8px; padding: 7px 12px; border-radius: 8px; cursor: pointer; font-weight: 600; font-size: 12px; color: var(--on); background: var(--acc); transition: filter .12s, scale .1s; }",
    ".act-btn:hover { filter: brightness(1.08); }",
    ".act-btn:active { scale: .97; }",
    ".act-btn:disabled { opacity: .65; cursor: progress; }",
    "@keyframes in { from { opacity: 0; translate: 0 3px; } to { opacity: 1; translate: 0 0; } }",
    ".wait { padding: 4px 10px 8px; font-size: 12px; opacity: 0; animation: waitin .3s ease 1s forwards; }",
    "@keyframes waitin { to { opacity: .75; } }",
    "@keyframes shim { to { background-position: -200% 0; } }",
    "@keyframes pulse { 50% { filter: brightness(1.18); } }",
    "@keyframes spin { to { rotate: 360deg; } }",
    "@keyframes shake { 25% { translate: -3px 0; } 50% { translate: 3px 0; } 75% { translate: -2px 0; } }",
    "@media (prefers-reduced-motion: reduce) { * { transition-duration: .01s !important; animation-duration: .01s !important; } }",
  ].join("\n");

  const HOST_BASE_STYLE =
    "all: initial; position: fixed; inset: auto; margin: 0; padding: 0; border: 0; background: transparent; overflow: visible; z-index: 2147483647; top: 0; left: 0; display: none;";

  const host = document.createElement("rdm-pill");
  const supportsPopover = typeof host.showPopover === "function";
  if (supportsPopover) {
    try {
      host.setAttribute("popover", "manual");
    } catch {}
  }
  host.style.cssText = HOST_BASE_STYLE;

  const root = host.attachShadow({ mode: "closed" });
  const styleEl = document.createElement("style");
  styleEl.textContent = CSS_TEXT;
  // The colour picked in RDM. Read when the first thing of ours is about to show: most frames never need it.
  let accent = RDMTint.BASE;
  let accentAt = 0;
  let chipStyle = null;
  function askAccent() {
    if (!accentAt) {
      RDMTint.follow((a) => {
        if (a === accent) return;
        accent = a;
        for (const s of [styleEl, chipStyle]) if (s) s.textContent = RDMTint.tint(CSS_TEXT, accent);
      });
    }
    if (accentAt && Date.now() - accentAt < 30000) return;
    accentAt = Date.now();
    try { chrome.runtime.sendMessage({ type: "accent" }).catch(() => {}); } catch {}
  }
  const wrap = document.createElement("div");
  wrap.className = "wrap";
  wrap.dir = fa ? "rtl" : "ltr"; // our own texts, whatever direction the page has
  const pill = document.createElement("button");
  pill.type = "button";
  pill.className = "pill";
  pill.title = t("pillTitle");
  const label = document.createElement("span");
  label.className = "lbl";
  const baseLabel = () => t(isAudio(target) ? "downloadSound" : "downloadVideo");
  label.textContent = t("downloadVideo");
  pill.append(ICONS.dl(), label, ICONS.chev());
  const offBtn = document.createElement("button");
  offBtn.type = "button";
  offBtn.className = "x";
  offBtn.title = t("hideButton");
  offBtn.append(ICONS.x());
  const bar = document.createElement("div");
  bar.className = "bar";
  bar.append(pill, offBtn);
  const panel = document.createElement("div");
  panel.className = "panel";
  panel.setAttribute("role", "menu");
  wrap.append(bar, panel);
  root.append(styleEl, wrap);


  function mountHost() {
    const fsEl = getFullscreenElement();
    const desiredParent =
      !supportsPopover && fsEl && fsEl !== document.documentElement && !isPlayer(fsEl)
        ? fsEl
        : document.documentElement || document.body;
    if (!desiredParent) return false;
    if (host.parentNode !== desiredParent) {
      try {
        desiredParent.appendChild(host);
      } catch {
        const fb = document.documentElement || document.body;
        if (fb && host.parentNode !== fb) fb.appendChild(host);
      }
    }
    return host.isConnected;
  }

  function ensureTopLayer() {
    if (!supportsPopover || !host.isConnected) return;
    try {
      if (host.matches(":popover-open")) host.hidePopover();
      host.showPopover();
    } catch {}
  }

  function leaveTopLayer() {
    if (!supportsPopover || !host.isConnected) return;
    try {
      if (host.matches(":popover-open")) host.hidePopover();
    } catch {}
  }

  let target = null;
  let hideTimer = 0;
  let fsIdleTimer = 0;
  let labelTimer = 0;
  let open = false;
  let busy = false;
  let panelSeq = 0;
  let resizeObs = null;
  const ac = new AbortController();

  // ───── Hidden by the user: for one player, or for the whole site ─────

  const dismissed = new WeakSet();
  const dismissedIds = new Set(); // the cards of a feed share one preview player: there the video's id counts
  const cardIds = new WeakMap(); // card element -> the video it showed when the mouse came onto it
  let siteOff = false;
  // the site in the address bar counts, also for a player in an iframe
  const siteHost = (() => {
    try {
      const a = location.ancestorOrigins;
      if (a && a.length) return new URL(a[a.length - 1]).hostname.toLowerCase().replace(/^www\./, "");
    } catch {}
    return location.hostname.toLowerCase().replace(/^www\./, "");
  })();
  const listed = (text) => String(text || "").split(/[\s,]+/).some((h) => h && (siteHost === h || siteHost.endsWith("." + h)));
  try {
    chrome.storage?.local?.get({ hideButtonSites: "" }).then((d) => { siteOff = listed(d && d.hideButtonSites); if (siteOff) hide(true); }).catch(() => {});
    chrome.storage?.onChanged?.addListener((ch, area) => {
      if (area !== "local" || !ch.hideButtonSites) return;
      siteOff = listed(ch.hideButtonSites.newValue);
      if (siteOff) hide(true);
    });
  } catch {}

  // The x: a short list, "this video" or "never on this site" (the popup of the extension turns a site on again).
  function openHideMenu() {
    closePanel();
    open = true;
    pinHere();
    const row = (icon, text, run) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "row";
      b.setAttribute("role", "menuitem");
      const q = document.createElement("span");
      q.className = "info";
      q.textContent = text;
      b.append(icon, q);
      b.addEventListener("click", (e) => {
        e.preventDefault();
        e.stopPropagation();
        if (e.isTrusted) run();
      });
      return b;
    };
    panel.replaceChildren(
      row(ICONS.hide(), t("hideThisVideo"), () => {
        const id = target && cardIds.get(target);
        if (id) dismissedIds.add(id);
        else if (target) dismissed.add(target);
        hide(true);
      }),
      row(ICONS.off(), chrome.i18n.getMessage("neverOnSite", [siteHost]) || siteHost, async () => {
        hide(true);
        siteOff = true;
        await safeSend({ type: "button-site", host: siteHost, off: true });
      })
    );
    place();
    panel.classList.add("open");
  }
  offBtn.addEventListener("click", (e) => {
    e.preventDefault();
    e.stopPropagation();
    if (!e.isTrusted || busy) return;
    if (open) closePanel();
    else openHideMenu();
  });

  // ───── Staying clickable: sites remove a preview (or its links) the moment the mouse leaves the card, and going onto
  // our button counts as leaving. So the way to the button and the button itself count as "still on the video". ─────

  const UI_PAD = 14;
  let mouse = { x: -1, y: -1 };
  let leftFrom = null; // the page element the mouse was on before it came onto our button
  const snaps = new WeakMap(); // player -> its last known links, for when the site empties or removes it

  function remember(el) {
    const sources = sourcesOf(el);
    if (!sources.length && !el.currentSrc) return;
    snaps.set(el, {
      sources,
      currentSrc: el.currentSrc || "",
      duration: playerDuration(el),
      width: el.videoWidth || 0,
      height: el.videoHeight || 0,
    });
  }

  function known(el) {
    if (!el.currentSrc && !sourcesOf(el).length && snaps.has(el)) return snaps.get(el);
    return {
      sources: sourcesOf(el),
      currentSrc: el.currentSrc || "",
      duration: playerDuration(el),
      width: el.videoWidth || 0,
      height: el.videoHeight || 0,
    };
  }

  // Is the mouse on the button, close to it, or between it and its player?
  function nearButton(x = mouse.x, y = mouse.y) {
    if (!target || host.style.display === "none") return false;
    if (host.matches(":hover")) return true;
    const b = bar.getBoundingClientRect();
    if (!b.width) return false;
    let bottom = b.bottom + UI_PAD;
    if (target.isConnected) {
      const r = target.getBoundingClientRect();
      if (r.top > b.bottom) bottom = r.top + 4;
    }
    return x >= b.left - UI_PAD && x <= b.right + UI_PAD && y >= b.top - UI_PAD && y <= bottom;
  }

  // The page does not hear that the mouse left the card for our button ...
  for (const ev of ["pointerout", "pointerleave", "mouseout", "mouseleave"]) {
    addEventListener(
      ev,
      (e) => {
        if (e.relatedTarget !== host || e.target === host) return;
        if (ev === "mouseout") leftFrom = e.target;
        e.stopImmediatePropagation();
      },
      { capture: true, signal: ac.signal }
    );
  }

  // ... it hears it when the mouse leaves our button for a place outside that card.
  function tellLeft(to) {
    const from = leftFrom;
    leftFrom = null;
    if (!from || !from.isConnected || from === to) return;
    const fire = (el, Type, type, bubbles) => {
      try {
        el.dispatchEvent(
          new Type(type, { bubbles, cancelable: bubbles, composed: bubbles, relatedTarget: to || null, clientX: mouse.x, clientY: mouse.y, view: window })
        );
      } catch {}
    };
    const gone = [];
    for (let el = from; el && el.nodeType === 1 && !(to && el.contains(to)); el = el.parentElement) gone.push(el);
    if (!gone.length) return;
    fire(from, PointerEvent, "pointerout", true);
    for (const el of gone) fire(el, PointerEvent, "pointerleave", false);
    fire(from, MouseEvent, "mouseout", true);
    for (const el of gone) fire(el, MouseEvent, "mouseleave", false);
  }

  if (typeof ResizeObserver === "function") {
    resizeObs = new ResizeObserver(() => {
      if (target && host.style.display !== "none") place();
    });
  }

  function setTarget(el) {
    if (target === el) return;
    if (resizeObs && target) {
      try {
        resizeObs.unobserve(target);
      } catch {}
    }
    target = el;
    if (resizeObs && target) {
      try {
        resizeObs.observe(target);
      } catch {}
    }
  }

  function setLabel(text) {
    clearTimeout(labelTimer);
    if (label.textContent === text) {
      label.classList.remove("swap");
      return;
    }
    label.classList.add("swap");
    labelTimer = setTimeout(() => {
      label.textContent = text;
      label.classList.remove("swap");
    }, 90);
  }

  function setState(cls, text) {
    pill.className = "pill on" + (cls ? " " + cls : "") + (open ? " open" : "");
    setLabel(text);
  }

  function armFsIdle() {
    clearTimeout(fsIdleTimer);
    if (!getFullscreenElement()) return;
    if (open || busy || host.matches(":hover")) return;
    fsIdleTimer = setTimeout(() => {
      if (getFullscreenElement() && !open && !busy && !host.matches(":hover")) {
        hide(false, 0);
      }
    }, FS_IDLE_MS);
  }

  // A feed plays all its previews in one <video> that jumps from card to card. The open list belongs to the card it
  // was opened on: it keeps that place (and scrolls with the page) until it is closed.
  let pin = null; // { r, x, y }: the card's box and the page's scroll position when the list opened

  function pinHere() {
    pin = null;
    const site = S && typeof S.match === "function" ? S.match(location.href) : null;
    if (!target || getFullscreenElement() || !site || typeof site.cardUrl !== "function" || !site.cardUrl(target)) return;
    pin = { r: seenRect(target), x: scrollX, y: scrollY };
  }

  function pinnedRect() {
    const [dx, dy, r] = [pin.x - scrollX, pin.y - scrollY, pin.r];
    return { left: r.left + dx, right: r.right + dx, top: r.top + dy, bottom: r.bottom + dy, width: r.width, height: r.height };
  }

  function place() {
    if (!target) return;
    const fs = !!getFullscreenElement();
    const held = pin && !fs && (open || busy);
    const r = held ? pinnedRect() : fs ? target.getBoundingClientRect() : seenRect(target);
    bar.classList.toggle("small", r.width < 230);
    const w = bar.offsetWidth || 190;
    const p = M.buttonPlace(r, innerWidth, innerHeight, false, w, { audio: isAudio(target), fullscreen: fs, height: bar.offsetHeight || 30 });
    if ((!target.isConnected && !held) || !p) {
      // the site took the player away while the mouse is on the button: the button stays where it is
      if (open || busy || nearButton()) return;
      return hide(true);
    }
    host.style.transform = `translate(${p.x}px, ${p.y}px)`;
    bar.classList.toggle("in", !p.above);
    // another label length grows to the left, the right corner stays on the player's corner
    wrap.style.translate = `calc(${w}px - 100%) 0`;
    const panelW = Math.min(290, Math.max(200, innerWidth - 12));
    const fitsLeft = p.x + w - panelW >= 6;
    panel.style.right = fitsLeft ? "0" : "auto";
    panel.style.left = fitsLeft ? "auto" : "0";
    panel.classList.toggle("rtl", !fitsLeft);
    const spaceBelow = innerHeight - (p.y + 36);
    const spaceAbove = p.y - 6;
    panel.classList.toggle("above", spaceBelow < 220 && spaceAbove > spaceBelow);
  }

  function show(el) {
    if (!el || siteOff || dismissed.has(el)) return;
    if (dismissedIds.has(cardIds.get(el))) return target ? hide(false) : undefined;
    clearTimeout(hideTimer);
    if (!mountHost()) return;
    askAccent();
    if (target !== el) {
      if (busy || open) return;
      setTarget(el);
      pill.className = "pill";
      label.textContent = baseLabel();
    }
    remember(el);
    const wasHidden = host.style.display === "none";
    host.style.display = "block";
    if (wasHidden || getFullscreenElement()) ensureTopLayer();
    place();
    requestAnimationFrame(() => pill.classList.add("on"));
    armFsIdle();
  }

  function hide(now, delay = 700) {
    clearTimeout(hideTimer);
    clearTimeout(fsIdleTimer);
    if ((open || busy) && !now) return;
    const go = () => {
      pill.classList.remove("on");
      closePanel();
      hideTimer = setTimeout(() => {
        leaveTopLayer();
        host.style.display = "none";
        setTarget(null);
      }, 170);
    };
    if (now) {
      closePanel();
      pill.classList.remove("on");
      leaveTopLayer();
      host.style.display = "none";
      setTarget(null);
      busy = false;
    } else if (delay <= 0) {
      go();
    } else {
      hideTimer = setTimeout(go, delay);
    }
  }

  const onScroll = () => {
    place();
    relook();
  };
  addEventListener("scroll", onScroll, { passive: true, capture: true, signal: ac.signal });
  addEventListener("resize", place, { passive: true, signal: ac.signal });

  const onFsChange = () => {
    clearTimeout(fsIdleTimer);
    mountHost();
    if (target && host.style.display !== "none") {
      if (getFullscreenElement()) ensureTopLayer();
      place();
      armFsIdle();
    }
  };
  document.addEventListener("fullscreenchange", onFsChange, { signal: ac.signal });
  document.addEventListener("webkitfullscreenchange", onFsChange, { signal: ac.signal });

  // ───── Player discovery: light DOM, open Shadow DOM, pointer-events:none, dynamic & audio ─────

  const trackedPlayers = new Set();
  const observedRoots = new WeakSet();
  const rootObservers = [];
  const reportedUrls = new Set();

  function reportEl(el) {
    if (!isPlayer(el)) return;
    const items = [];
    for (const { src } of sourcesOf(el)) {
      if (reportedUrls.has(src) || M.isAdMedia(src)) continue;
      reportedUrls.add(src);
      const last = src.split(/[?#]/)[0].split("/").pop() || src;
      items.push({
        url: src,
        type: isAudio(el) ? "audio/" : "video/",
        height: isVideo(el) ? M.effectiveHeight(el.videoWidth || 0, el.videoHeight || 0) : 0,
        name: safeDecode(last),
      });
    }
    if (items.length) safeSend({ type: "page-media", items });
  }

  function scanNode(node) {
    if (!node || (node.nodeType !== 1 && node.nodeType !== 9 && node.nodeType !== 11)) return;
    if (isPlayer(node)) {
      trackedPlayers.add(node);
      reportEl(node);
    }
    if (node.shadowRoot) observeRoot(node.shadowRoot);
    if (!node.querySelectorAll) return;
    for (const el of node.querySelectorAll("video, audio")) {
      trackedPlayers.add(el);
      reportEl(el);
    }
    // Descend into any open shadow hosts.
    const all = node.querySelectorAll("*");
    for (let i = 0; i < all.length; i++) {
      if (all[i].shadowRoot) observeRoot(all[i].shadowRoot);
    }
  }

  function observeRoot(rootNode) {
    if (!rootNode || observedRoots.has(rootNode)) return;
    observedRoots.add(rootNode);
    scanNode(rootNode);
    if (typeof MutationObserver !== "function") return;
    const mo = new MutationObserver((muts) => {
      for (const m of muts) {
        if (m.type === "childList") {
          for (const n of m.addedNodes) {
            if (n && n.nodeType === 1) scanNode(n);
          }
          for (const n of m.removedNodes) {
            if (n && n.nodeType === 1) {
              if (trackedPlayers.has(n) && !n.isConnected) trackedPlayers.delete(n);
            }
          }
        }
      }
    });
    try {
      mo.observe(rootNode, { childList: true, subtree: true });
      rootObservers.push(mo);
    } catch {}
  }

  function queryAllDeep(selector, rootNode = document, out = []) {
    if (!rootNode || !rootNode.querySelectorAll) return out;
    for (const el of rootNode.querySelectorAll(selector)) out.push(el);
    const all = rootNode.querySelectorAll("*");
    for (let i = 0; i < all.length; i++) {
      if (all[i].shadowRoot) queryAllDeep(selector, all[i].shadowRoot, out);
    }
    return out;
  }

  // The part of the player one can see: cards and carousels crop a bigger video with overflow.
  function seenRect(el) {
    const r = el.getBoundingClientRect();
    let { left, top, right, bottom } = r;
    let p = el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
    for (let i = 0; p && p !== document.documentElement && p !== document.body && i < 8; i++) {
      const cs = getComputedStyle(p);
      if (cs.overflowX !== "visible" || cs.overflowY !== "visible") {
        const b = p.getBoundingClientRect();
        if (cs.overflowX !== "visible") { left = Math.max(left, b.left); right = Math.min(right, b.right); }
        if (cs.overflowY !== "visible") { top = Math.max(top, b.top); bottom = Math.min(bottom, b.bottom); }
      }
      if (cs.position === "fixed") break;
      p = p.parentElement || (p.getRootNode && p.getRootNode().host) || null;
    }
    // cropped to a sliver (or a fixed player inside a clipped box): take the player itself
    if (right - left < 100 || bottom - top < (isAudio(el) ? 20 : 60)) return r;
    return { left, top, right, bottom, width: Math.max(r.width, right - left), height: Math.max(r.height, bottom - top) };
  }

  function isClippedAway(el, r) {
    let p = el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
    let steps = 0;
    while (p && p !== document.documentElement && steps < 4) {
      const cs = getComputedStyle(p);
      if (cs.overflow === "hidden" || cs.overflowX === "hidden" || cs.overflowY === "hidden" || cs.overflow === "clip") {
        const pr = p.getBoundingClientRect();
        const iw = Math.min(r.right, pr.right) - Math.max(r.left, pr.left);
        const ih = Math.min(r.bottom, pr.bottom) - Math.max(r.top, pr.top);
        if (iw < (isAudio(el) ? 80 : 100) || ih < (isAudio(el) ? 20 : 60)) return true;
      }
      p = p.parentElement || (p.getRootNode && p.getRootNode().host) || null;
      steps++;
    }
    return false;
  }

  function isVisiblePlayer(el) {
    if (!el || !el.isConnected) {
      trackedPlayers.delete(el);
      return false;
    }
    const r = el.getBoundingClientRect();
    const minW = isAudio(el) ? 120 : 160;
    const minH = isAudio(el) ? 28 : 90;
    if (r.width < minW || r.height < minH) return false;
    if (r.bottom < 0 || r.top > innerHeight || r.right < 0 || r.left > innerWidth) return false;
    const cs = getComputedStyle(el);
    if (cs.display === "none" || cs.visibility === "hidden" || parseFloat(cs.opacity) <= 0.05) return false;
    if (isClippedAway(el, r)) return false;
    return true;
  }

  // Is what lies on top there something else than the player's own layers: a menu, a dialog, a sticky header?
  function covered(el, r, top) {
    if (!top || top === host || top === document.documentElement || top === document.body) return false;
    let p = el;
    for (let i = 0; i < 12; i++) {
      p = p.parentElement || (p.getRootNode && p.getRootNode().host) || null;
      if (!p || p === document.body || p === document.documentElement) break;
      const b = p.getBoundingClientRect();
      if (i > 2 && b.width * b.height > r.width * r.height * 2.5) break;
      if (p === top || p.contains(top)) return false;
    }
    // a layer beside the player's box counts as its own only when it lies on the player and nowhere else
    const b = top.getBoundingClientRect();
    return b.left < r.left - 24 || b.right > r.right + 24 || b.top < r.top - 24 || b.bottom > r.bottom + 24 || getComputedStyle(top).position === "fixed";
  }

  // The player under (x, y): first pierce open shadow roots via elementsFromPoint,
  // then fall back to bounding-box hit-test for pointer-events:none videos/audios.
  function playerAt(x, y) {
    const checkStack = (docOrShadow, depth = 0) => {
      if (!docOrShadow || typeof docOrShadow.elementsFromPoint !== "function" || depth > 8) return null;
      const stack = docOrShadow.elementsFromPoint(x, y);
      for (const el of stack) {
        if (el === host) continue;
        if (isPlayer(el) && isVisiblePlayer(el)) return el;
        if (el.shadowRoot) {
          observeRoot(el.shadowRoot);
          const inner = checkStack(el.shadowRoot, depth + 1);
          if (inner) return inner;
        }
      }
      return null;
    };
    const directHit = checkStack(document);
    if (directHit) return directHit;

    // Fallback for pointer-events:none or gesture-overlay players: smallest visible player whose rect contains (x, y).
    let best = null;
    let bestArea = Infinity;
    const top = document.elementFromPoint(x, y);
    for (const el of trackedPlayers) {
      if (!isVisiblePlayer(el)) continue;
      const r = el.getBoundingClientRect();
      if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom && !covered(el, r, top)) {
        const area = r.width * r.height;
        if (area < bestArea) {
          best = el;
          bestArea = area;
        }
      }
    }
    return best;
  }

  // On a feed the button belongs to the card, which is there at once, and not to the preview that starts later.
  function targetAt(x, y) {
    const site = S && typeof S.match === "function" ? S.match(location.href) : null;
    if (site && typeof site.cardAt === "function" && !getFullscreenElement()) {
      let card = null;
      try {
        card = site.cardAt(document, x, y);
      } catch {}
      if (card) {
        // the preview has come over the card: still the same place and video
        if (target && target.isConnected && target !== card.el && cardIds.get(target) === card.videoId) {
          const r = target.getBoundingClientRect();
          if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return target;
        }
        cardIds.set(card.el, card.videoId);
        return card.el;
      }
    }
    return playerAt(x, y);
  }

  function look(x, y) {
    const el = targetAt(x, y);
    mouse = { x, y };
    const onUi = host.matches(":hover");
    if (leftFrom && !onUi) tellLeft(document.elementFromPoint(x, y));
    if (onUi || nearButton(x, y)) {
      clearTimeout(hideTimer);
      pill.classList.add("on");
      if (!onUi) armFsIdle();
      return;
    }
    // an open list stays until it is closed, and no other video gets a button meanwhile
    if (open || busy) return;
    if (el) show(el);
    else if (target) hide(false);
  }

  // The page changed under a resting mouse (a video started, the page scrolled): look again.
  let relookQueued = false;
  function relook() {
    if (relookQueued || pending || mouse.x < 0 || getFullscreenElement()) return;
    relookQueued = true;
    requestAnimationFrame(() => {
      relookQueued = false;
      if (!pending && mouse.x >= 0) look(mouse.x, mouse.y);
    });
  }

  // Reactive discovery of dynamic and shadow-DOM players via media lifecycle events.
  for (const ev of ["loadedmetadata", "play", "playing", "emptied", "durationchange"]) {
    document.addEventListener(
      ev,
      (e) => {
        const path = typeof e.composedPath === "function" ? e.composedPath() : [];
        const el = path[0] || e.target;
        if (isPlayer(el)) {
          trackedPlayers.add(el);
          reportEl(el);
          if (ev === "loadedmetadata" || ev === "playing") relook();
        }
      },
      { capture: true, passive: true, signal: ac.signal }
    );
  }

  // Start observing as soon as document exists (works at document_start).
  observeRoot(document);
  if (document.readyState === "loading") {
    document.addEventListener(
      "DOMContentLoaded",
      () => {
        mountHost();
        scanNode(document);
      },
      { once: true, signal: ac.signal }
    );
  } else {
    mountHost();
  }

  let pending = null;
  document.addEventListener(
    "pointermove",
    (e) => {
      if (e.pointerType === "touch") return;
      const first = !pending;
      pending = { x: e.clientX, y: e.clientY };
      if (!first) return;
      requestAnimationFrame(() => {
        if (!pending) return;
        const { x, y } = pending;
        pending = null;
        look(x, y);
      });
    },
    { passive: true, capture: true, signal: ac.signal }
  );

  document.addEventListener("mouseleave", () => (mouse = { x: -1, y: -1 }), { signal: ac.signal });

  // Touch tap support (F-36).
  document.addEventListener(
    "pointerdown",
    (e) => {
      if (open && !e.composedPath().includes(host)) closeAll();
      if (e.pointerType === "touch" && !e.composedPath().includes(host)) {
        const el = targetAt(e.clientX, e.clientY);
        if (el) show(el);
      }
    },
    { capture: true, passive: true, signal: ac.signal }
  );

  host.addEventListener(
    "mouseenter",
    () => {
      clearTimeout(hideTimer);
      clearTimeout(fsIdleTimer);
    },
    { signal: ac.signal }
  );
  host.addEventListener(
    "mouseleave",
    (e) => {
      mouse = { x: e.clientX, y: e.clientY };
      tellLeft(e.relatedTarget);
      if (getFullscreenElement()) armFsIdle();
      else hide(false);
    },
    { signal: ac.signal }
  );

  function sourcesOf(el) {
    if (!isPlayer(el)) return []; // the card of a feed
    const list = [
      el.currentSrc,
      el.src,
      ...Array.from(el.querySelectorAll("source")).map((s) => ({ src: s.src, type: s.type || "" })),
    ];
    const out = [];
    const seen = new Set();
    for (const item of list) {
      const src = typeof item === "string" ? item : item.src;
      const type = typeof item === "string" ? "" : item.type;
      if (!direct(src) || seen.has(src)) continue;
      seen.add(src);
      out.push({ src, type });
    }
    return out;
  }

  function playerDuration(el) {
    try {
      return Number.isFinite(el.duration) && el.duration > 0 ? el.duration : 0;
    } catch {
      return 0;
    }
  }

  function hasEmeDrm(el) {
    try {
      return !!(el && el.mediaKeys);
    } catch {
      return false;
    }
  }

  // ───── Page-world metadata query bridge (for React Fiber / window config) ─────

  let querySeq = 0;
  const pendingQueries = new Map();

  function queryPageWorld(kind, el, arg) {
    return new Promise((resolve) => {
      const id = ++querySeq;
      let tag = "";
      if (el && el.setAttribute) {
        tag = `q${id}_${Math.random().toString(36).slice(2, 7)}`;
        try {
          el.setAttribute("data-rdm-q", tag);
        } catch {}
      }
      const timer = setTimeout(() => {
        pendingQueries.delete(id);
        if (el && tag) {
          try { el.removeAttribute("data-rdm-q"); } catch {}
        }
        resolve(null);
      }, 220);
      pendingQueries.set(id, (data) => {
        clearTimeout(timer);
        if (el && tag) {
          try { el.removeAttribute("data-rdm-q"); } catch {}
        }
        resolve(data);
      });
      try {
        window.postMessage({ __rdmQuery: 1, id, kind, tag, arg }, "*");
      } catch {
        clearTimeout(timer);
        pendingQueries.delete(id);
        resolve(null);
      }
    });
  }

  // ───── Page-world hook receiver (manifests, blob manifests, API responses) ─────

  const frameManifests = new Map(); // url/blobUrl -> { url, format, text, blobUrl, at }
  window.addEventListener(
    "message",
    (e) => {
      if (e.source !== window || !e.data) return;
      if (e.data.__rdmReply === 1 && pendingQueries.has(e.data.id)) {
        const fn = pendingQueries.get(e.data.id);
        pendingQueries.delete(e.data.id);
        fn(e.data.data || null);
        return;
      }
      if (e.data.__rdmHook !== 1) return;
      const d = e.data;
      if (d.kind === "manifest" && typeof d.text === "string" && d.text.length) {
        const key = d.blobUrl || d.url || location.href;
        frameManifests.set(key, {
          url: d.url || location.href,
          format: d.format || "hls",
          text: d.text.slice(0, 512 * 1024),
          blobUrl: d.blobUrl || "",
          at: Date.now(),
        });
        safeSend({
          type: "hook-manifest",
          format: d.format,
          url: d.url || location.href,
          blobUrl: d.blobUrl || "",
          text: d.text.slice(0, 512 * 1024),
          title: M.cleanTitle(document.title || ""),
        });
      } else if (d.kind === "api" && typeof d.text === "string" && S && typeof S.onApi === "function") {
        try {
          S.onApi(d.url, d.text, location.href);
        } catch {}
      }
    },
    { signal: ac.signal }
  );

  async function entriesOf(el) {
    const kind = isAudio(el) ? "audio" : "video";
    const was = known(el);
    const dur = was.duration;
    const own = was.sources.map(({ src, type }) => ({
      url: src,
      type: type || kind + "/",
      format: M.formatFromMimeOrUrl(type, src),
      size: 0,
      height:
        kind === "audio"
          ? 0
          : (src === was.currentSrc ? M.effectiveHeight(was.width, was.height) : 0) ||
            M.heightFromUrl(src),
      duration: dur,
      audioOnly: kind === "audio",
      name: "",
    }));
    const res = await safeSend({ type: "media" });
    const allMedia = res && Array.isArray(res.media) ? res.media : [];
    // Prefer media captured in THIS frame (so iframe players get only their own frame's streams).
    const sameFrame = allMedia.filter((m) => m.sameFrame);
    const media = sameFrame.length ? sameFrame : allMedia;

    // Check if the player's currentSrc is a blob: URL captured from URL.createObjectURL manifest.
    if (was.currentSrc.startsWith("blob:")) {
      const bm = frameManifests.get(was.currentSrc);
      if (bm) {
        return [
          {
            url: bm.url,
            type: bm.format === "dash" ? "video/dash" : "video/hls",
            format: bm.format === "dash" ? "DASH" : "HLS",
            manifest: bm.text,
            duration: dur,
            name: M.cleanTitle(document.title || ""),
          },
        ];
      }
    }

    const ownMap = new Map(media.map((m) => [M.stripFragment(m.url), m]));
    for (const o of own) {
      const k = ownMap.get(M.stripFragment(o.url));
      if (k) {
        o.size = k.size || 0;
        if (!o.format && k.format) o.format = k.format;
        if (k.type && !k.type.endsWith("/")) o.type = k.type;
        if (k.manifest) o.manifest = k.manifest;
      }
    }
    // A plain file beside a captured stream of the same frame is an advert or a preview: the stream is the video.
    const ownReal = own.filter((o) => !M.isAdMedia(o.url));
    const streamHere = media.some((m) => (isStreamEntry(m) || !!m.manifest) && !m.unsupported);
    if (ownReal.length && !(streamHere && ownReal.every((o) => !isStreamEntry(o) && !o.manifest))) return ownReal;

    const withDur = media.map((m) => ({ ...m, duration: m.duration || dur }));
    const streams = withDur.filter((m) => isStreamEntry(m) || !!m.manifest);
    const directNet = withDur.filter((m) => !isStreamEntry(m) && !m.manifest && !M.isAdMedia(m.url));
    // Keep recency order across feed videos; only prefer master over variant within the same 4s burst.
    streams.sort((a, b) => {
      const dt = (b.at || 0) - (a.at || 0);
      if (Math.abs(dt) > 4000) return dt;
      return masterRank(b.url) - masterRank(a.url) || dt;
    });
    return streams.slice(0, 8).concat(directNet.slice(0, 16));
  }

  function masterRank(url) {
    const u = String(url || "").toLowerCase();
    let score = 0;
    if (/master|manifest|playlist/.test(u)) score += 4;
    if (/\.mpd(?:[?#]|$)/.test(u)) score += 2;
    if (/index\.m3u8/.test(u)) score += 1;
    if (/chunklist|media_|seg_|variant|720p|1080p|480p|360p/.test(u)) score -= 2;
    return score;
  }

  function closePanel() {
    panelSeq++;
    open = false;
    panel.classList.remove("open");
    pill.classList.remove("open");
  }

  // Closed by the user: the button goes too, it comes back with the mouse on a video.
  function closeAll() {
    closePanel();
    if (!busy) hide(false, 0);
  }

  function primaryLabel(q) {
    if (q.audioOnly) return q.label ? `${t("audioOnly")} (${q.label})` : t("audioOnly");
    if (q.label) return q.label;
    if (q.bitrate) return M.bitrate(q.bitrate, fa);
    if (q.format && q.format !== "VIDEO") return q.format;
    if (q.fileHint && !/^(index|master|manifest|playlist|videoplayback)/i.test(q.fileHint)) return q.fileHint;
    return t("best");
  }

  function metaLine(q) {
    const parts = [];
    if (q.format && q.format !== primaryLabel(q)) parts.push(q.format);
    if (q.videoOnly) parts.push(t("videoOnly"));
    const sz = M.size(q.size, fa);
    if (sz) parts.push((q.approx ? "~" : "") + sz);
    else if (q.bitrate && M.bitrate(q.bitrate, fa) !== primaryLabel(q)) parts.push(M.bitrate(q.bitrate, fa));
    if (
      !parts.length &&
      q.fileHint &&
      q.fileHint !== primaryLabel(q) &&
      !/^(index|master|manifest|playlist|videoplayback)/i.test(q.fileHint)
    ) {
      parts.push(q.fileHint);
    }
    return parts.join(sep);
  }

  function errorText(r) {
    if (!r) return t("failed");
    const key = M.errorKey ? M.errorKey(r) : "failed";
    const base = t(key);
    if (r.error && typeof r.error === "string") {
      const http = /HTTP \d{3}[^)]*/i.exec(r.error);
      if (http) return `${base} (${http[0].trim()})`;
      if (r.error.length <= 44 && !/^\s*$/.test(r.error) && r.reason === "error") return r.error.trim();
    }
    return base;
  }

  function makeRow(q, i, title) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "row";
    b.setAttribute("role", "menuitem");
    b.style.animationDelay = `${Math.min(i, 8) * 18}ms`;

    const info = document.createElement("span");
    info.className = "info";
    const top = document.createElement("span");
    top.className = "top";
    const ql = document.createElement("span");
    ql.className = "q";
    ql.textContent = primaryLabel(q);
    top.append(ql);
    if (q.format && q.format !== primaryLabel(q) && q.format !== "VIDEO") {
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.textContent = q.format;
      top.append(tag);
    }
    const sl = document.createElement("span");
    sl.className = "s";
    const defaultMeta = metaLine(q);
    const subParts = [];
    if (q.unreadable) subParts.push(t("manifestUnreadable"));
    if (q.note) subParts.push(q.note);
    if (q.fps && q.fps >= 48) subParts.push(`${Math.round(q.fps)}fps`);
    if (q.videoOnly) subParts.push(t("videoOnly"));
    const sz = M.size(q.size, fa);
    if (sz) subParts.push((q.approx ? "~" : "") + sz);
    else if (q.bitrate && M.bitrate(q.bitrate, fa) !== primaryLabel(q)) subParts.push(M.bitrate(q.bitrate, fa));
    else if (!q.format || q.format === "VIDEO") {
      if (defaultMeta) subParts.push(defaultMeta);
    }
    sl.textContent = subParts.join(sep);
    info.append(top, sl);

    let iconEl = ICONS.go();
    b.append(info, iconEl);
    const setIcon = (kind) => {
      const next = ICONS[kind]();
      iconEl.replaceWith(next);
      iconEl = next;
    };

    const suggestedName =
      q.kind === "hls" || q.kind === "dash" || q.audioOnly || /videoplayback/i.test(q.url)
        ? (title + (q.label ? " " + q.label : "") + (q.audioOnly ? " audio" : "")).trim()
        : q.kind === "page"
          ? title
          : "";

    b.addEventListener("click", async (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (!e.isTrusted || busy) return;
      busy = true;
      const mySeq = panelSeq;
      b.classList.remove("sent", "fail");
      b.classList.add("sending");
      sl.textContent = t("sending");
      setIcon("spin");
      setState("wait", t("waiting"));

      const reply = await safeSend({
        type: "offer-media",
        url: q.url,
        sourceUrl: q.sourceUrl || q.url,
        masterUrl: q.masterUrl || null,
        name: suggestedName,
        size: q.approx && q.kind !== "page" ? 0 : q.size || 0,
        approx: !!q.approx,
        quality: true,
        media: q.media || null,
      });
      busy = false;

      if (reply && reply.taken) {
        b.classList.remove("sending", "fail");
        b.classList.add("sent");
        sl.textContent = t("sent");
        setIcon("done");
        setState("done", t("sent"));
        setTimeout(() => {
          if (open && panelSeq === mySeq) {
            closePanel();
            if (!host.matches(":hover")) hide(false);
          }
        }, 1100);
      } else if (reply && reply.outcome === "declined" && /^(user|cancelled)$/.test(reply.reason)) {
        b.classList.remove("sending", "sent", "fail");
        sl.textContent = t("cancelled");
        setIcon("go");
        setState("", t("cancelled"));
      } else {
        // the address of a file that only the page itself may read
        const inPage = reply && reply.reason === "probe_failed" && q.media && q.media.kind === "direct" && /HTTP 40[13]/.test(reply.error || "");
        const msg = inPage ? t("onlyInBrowser") : errorText(reply);
        b.classList.remove("sending", "sent");
        b.classList.add("fail");
        sl.textContent = msg;
        b.title = (reply && reply.error) || msg;
        setIcon("err");
        setState("fail", t("failed"));
      }
    });
    return b;
  }

  async function openPanel() {
    const seq = ++panelSeq;
    open = true;
    pinHere();
    clearTimeout(fsIdleTimer);
    pill.classList.add("open");
    panel.replaceChildren();
    const head = document.createElement("div");
    head.className = "head";
    const headTxt = document.createElement("span");
    headTxt.textContent = t("qualities");
    const headClose = document.createElement("button");
    headClose.type = "button";
    headClose.className = "head-x";
    headClose.textContent = "×";
    headClose.title = t("closeList");
    headClose.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      closePanel();
    });
    head.append(headTxt, headClose);
    panel.append(head);
    for (let i = 0; i < 2; i++) {
      const s = document.createElement("div");
      s.className = "shim";
      panel.append(s);
    }
    // reading a page takes a few seconds: say so when it is not there at once
    const wait = document.createElement("div");
    wait.className = "wait";
    wait.textContent = t("readingQualities");
    panel.append(wait);
    const listWrap = document.createElement("div");
    listWrap.className = "list";
    panel.append(listWrap);
    place();
    panel.classList.add("open");

    const el = target;
    let title = M.cleanTitle(document.title || "");
    if (!title) {
      const og = document.querySelector('meta[property="og:title"]');
      if (og && og.content) title = M.cleanTitle(og.content);
    }

    // Check modular site adapters first (YouTube page formats, X, Instagram, Facebook, Vimeo, Reddit, TikTok, Aparat, Telegram).
    let siteRes = null;
    if (S && typeof S.match === "function" && S.match(location.href)) {
      S.scanDom(document, location.href);
      const adapter = S.match(location.href);
      let extraMeta = null;
      if (adapter && (adapter.name === "instagram" || adapter.name === "facebook")) {
        extraMeta = await queryPageWorld("video-meta", el);
      } else if (adapter && (adapter.name === "vimeo" || adapter.name === "tiktok" || adapter.name === "aparat")) {
        const ps = await queryPageWorld("page-state", null);
        if (ps && ps.vimeo) S.onApi(location.href, ps.vimeo, location.href);
        if (ps && ps.tiktok) S.onApi(location.href, ps.tiktok, location.href);
        if (ps && ps.nextData) S.onApi(location.href, ps.nextData, location.href);
      }
      if (target !== el || !open || seq !== panelSeq) return;
      siteRes = S.resolve(el, location.href, title, extraMeta);
      if (siteRes && siteRes.title) title = siteRes.title;
    }

    // YouTube (and any engine-opened page site): ask engine via `formats` with kind:"page".
    if (siteRes && siteRes.mode === "page_formats") {
      // YouTube's page holds the list already: show it now, and let RDM read the links meanwhile.
      if (siteRes.site === "youtube") {
        const own = M.youtubeRows(await queryPageWorld("yt-formats", null, siteRes.videoId), siteRes.pageUrl);
        if (target !== el || !open || seq !== panelSeq) return;
        if (own.length) {
          const ahead = safeSend({ type: "formats", prefetch: true, now: true, url: siteRes.pageUrl, title });
          panel.querySelectorAll(".shim, .wait, .more").forEach((s) => s.remove());
          const name = own[0].media.title || siteRes.title || title;
          for (const q of own) q.media.title = name;
          listWrap.replaceChildren(...own.map((q, i) => makeRow(q, i, name)));
          place();
          const a = await ahead;
          if (!a || !/^(needs_component|component_loading)$/.test(a.reason || "")) return;
        }
      }
      // Without a list yet, the best quality can be taken at once.
      const early = setTimeout(() => {
        if (target !== el || !open || seq !== panelSeq || listWrap.firstChild) return;
        const best = { label: t("bestQuality"), url: siteRes.pageUrl, sourceUrl: siteRes.pageUrl, size: 0, kind: "page", format: "", height: 0, audioOnly: false };
        best.media = { kind: "page", video: null, audio: null, audio_only: false, height: 0, format: "", title };
        panel.querySelectorAll(".shim").forEach((s) => s.remove());
        listWrap.replaceChildren(makeRow(best, 0, title));
        place();
      }, 3000);
      const loadPageFormats = async () => {
        if (target !== el || !open || seq !== panelSeq) return;
        const r = await safeSend({
          type: "formats",
          url: siteRes.pageUrl,
          pageUrl: location.href,
          title,
        });
        clearTimeout(early);
        // (the row of the best quality was pressed meanwhile: leave it alone)
        if (target !== el || !open || seq !== panelSeq || busy || listWrap.querySelector(".sent")) return;
        panel.querySelectorAll(".shim, .wait, .more").forEach((s) => s.remove());
        if (r && r.ok && r.data && Array.isArray(r.data.rows) && r.data.rows.length) {
          const cleanT = M.cleanTitle(r.data.title || title);
          const rows = r.data.rows.map((row) => ({
            label: row.audio_only ? "" : M.qualityName(row.height) || "",
            url: siteRes.pageUrl,
            sourceUrl: siteRes.pageUrl,
            size: row.size || 0,
            approx: !!row.approx,
            fps: row.fps || 0,
            kind: "page",
            format: row.format || (row.audio_only ? "M4A" : "MP4"),
            height: row.height || 0,
            audioOnly: !!row.audio_only,
            videoOnly: false,
            note: row.note || "",
            media: {
              kind: "page",
              video: row.id || null,
              audio: null,
              audio_only: !!row.audio_only,
              height: row.height || 0,
              format: row.format || (row.audio_only ? "M4A" : "MP4"),
              title: cleanT,
            },
          }));
          listWrap.replaceChildren(...rows.map((q, i) => makeRow(q, i, cleanT)));
          place();
          return;
        }
        // Component missing: offer ONE clear button to install it (CONTRACT.md).
        if (r && r.reason === "needs_component") {
          const box = document.createElement("div");
          box.className = "empty";
          const msgEl = document.createElement("div");
          const comp = r.data && r.data.component ? ` (${r.data.component}${r.data.size ? sep + M.size(r.data.size, fa) : ""})` : "";
          msgEl.textContent = t("needsComponentHint") + comp;
          const btn = document.createElement("button");
          btn.type = "button";
          btn.className = "act-btn";
          btn.textContent = t("installComponent");
          btn.addEventListener("click", async (ev) => {
            ev.preventDefault();
            ev.stopPropagation();
            if (!ev.isTrusted || btn.disabled) return;
            btn.disabled = true;
            btn.textContent = t("installingComponent");
            const inst = await safeSend({ type: "component", action: "install" });
            if (target !== el || !open || seq !== panelSeq) return;
            const d = inst && inst.data;
            const isInstalled = !!(inst && inst.ok && (!d || d.installed === true || (d.loading === undefined && d.installed === undefined)));
            const isLoading = !!(inst && (inst.reason === "component_loading" || (d && d.loading)));
            if (isInstalled) {
              await loadPageFormats();
            } else if (isLoading) {
              const pct = d && typeof d.percent === "number" ? ` ${Math.round(d.percent)}%` : "";
              msgEl.textContent = t("reasonComponentLoading") + pct;
              pollComponent(msgEl, btn);
            } else {
              btn.disabled = false;
              btn.textContent = t("installComponent");
              msgEl.textContent = (d && d.error) || errorText(inst);
            }
          });
          box.append(msgEl, btn);
          listWrap.replaceChildren(box);
          place();
          return;
        }
        if (r && r.reason === "component_loading") {
          const box = document.createElement("div");
          box.className = "empty";
          const msgEl = document.createElement("div");
          const pct = r.data && typeof r.data.percent === "number" ? ` ${Math.round(r.data.percent)}%` : "";
          msgEl.textContent = t("reasonComponentLoading") + pct;
          box.append(msgEl);
          listWrap.replaceChildren(box);
          place();
          pollComponent(msgEl, null);
          return;
        }
        const p = document.createElement("div");
        p.className = "empty warn";
        p.textContent = errorText(r);
        listWrap.replaceChildren(p);
        place();
      };

      const pollComponent = (msgEl, btn) => {
        const tick = async () => {
          if (target !== el || !open || seq !== panelSeq) return;
          const st = await safeSend({ type: "component", action: "status" });
          if (target !== el || !open || seq !== panelSeq) return;
          const d = st && st.data;
          const isInstalled = !!(st && st.ok && st.reason !== "component_loading" && st.reason !== "needs_component" && (!d || d.installed === true || (d.loading === undefined && d.installed === undefined)));
          const isLoading = !!(st && (st.reason === "component_loading" || (d && d.loading)));
          if (isInstalled) {
            await loadPageFormats();
            return;
          }
          if (isLoading) {
            const pct = d && typeof d.percent === "number" ? ` ${Math.round(d.percent)}%` : "";
            msgEl.textContent = t("reasonComponentLoading") + pct;
            setTimeout(tick, 900);
            return;
          }
          if (btn) {
            btn.disabled = false;
            btn.textContent = t("installComponent");
          }
          msgEl.textContent = (d && d.error) || errorText(st);
        };
        setTimeout(tick, 900);
      };

      await loadPageFormats();
      return;
    }

    if (siteRes && siteRes.mode === "unsupported") {
      panel.querySelectorAll(".shim, .wait, .more").forEach((s) => s.remove());
      const p = document.createElement("div");
      p.className = "empty";
      p.textContent = siteRes.unsupported === "telegram_mtproto" ? t("telegramUnsupported") : t("unsupportedStream");
      listWrap.replaceChildren(p);
      place();
      return;
    }

    const entries =
      siteRes && siteRes.mode === "entries" && Array.isArray(siteRes.entries) && siteRes.entries.length
        ? siteRes.entries.map((e) => ({ ...e, duration: e.duration || playerDuration(el) }))
        : await entriesOf(el);
    if (target !== el || !open || seq !== panelSeq) return;

    const collected = [];
    let sawDrm = hasEmeDrm(el);
    let sawLive = false;
    let sawUnsupported = "";
    let inFlight = 0;
    let renderedSig = "";

    const render = () => {
      if (target !== el || !open || seq !== panelSeq) return;
      const rows = M.dedupeQualities(collected);
      const sig = rows.map((q) => `${q.url}|${q.label}|${q.format}|${q.size}|${q.bitrate}`).join("\n");
      if (rows.length) {
        panel.querySelectorAll(".shim, .wait").forEach((s) => s.remove());
        if (sig !== renderedSig && !busy) {
          renderedSig = sig;
          listWrap.replaceChildren(...rows.map((q, i) => makeRow(q, i, title)));
        }
        let moreEl = panel.querySelector(".more");
        if (inFlight > 0) {
          if (!moreEl) {
            moreEl = document.createElement("div");
            moreEl.className = "more";
            moreEl.textContent = t("checkingMore");
            panel.append(moreEl);
          }
        } else if (moreEl) {
          moreEl.remove();
        }
      } else if (inFlight === 0) {
        panel.querySelectorAll(".shim, .wait, .more").forEach((s) => s.remove());
        const p = document.createElement("div");
        p.className = "empty" + (sawDrm ? " warn" : "");
        if (sawDrm) p.textContent = t("drmProtected");
        else if (sawLive) p.textContent = t("liveNotSupported");
        else if (sawUnsupported) p.textContent = t("unsupportedStream");
        else p.textContent = t("noQualities");
        listWrap.replaceChildren(p);
      }
      place();
    };

    const manifests = [];
    for (const e of entries) {
      if (e.unsupported) {
        sawUnsupported = e.unsupported;
        continue;
      }
      if (!isStreamEntry(e)) {
        const r = await M.inspectEntry(e, () => Promise.reject(new Error("no fetch")));
        if (r.drm) sawDrm = true;
        if (r.unsupported) sawUnsupported = r.unsupported;
        if (r.qualities.length) collected.push(...r.qualities.map((q) => ({ ...q, title: e.name })));
      } else {
        manifests.push(e);
      }
    }
    inFlight = manifests.length;
    render();

    if (manifests.length) {
      await Promise.allSettled(
        manifests.map(async (e) => {
          const r = await safeSend({ type: "qualities", entry: e });
          inFlight = Math.max(0, inFlight - 1);
          if (r && !r.__extErr) {
            if (r.drm) sawDrm = true;
            if (r.live) sawLive = true;
            if (r.unsupported) sawUnsupported = r.unsupported;
            if (Array.isArray(r.qualities) && r.qualities.length) {
              collected.push(...r.qualities.map((q) => ({ ...q, title: e.name })));
            } else if (r.fallback) {
              collected.push({ ...r.fallback, title: e.name });
            }
          }
          render();
        })
      );
      inFlight = 0;
      render();
    }
  }

  pill.addEventListener(
    "click",
    (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (!e.isTrusted || !target || busy) return;
      if (open) closePanel();
      else openPanel();
    },
    { signal: ac.signal }
  );

  // ───── Qualities read ahead: when the video of a page plays, or the mouse rests on the button ─────

  const warmed = new Set();

  function warm(el) {
    if (!el || !el.isConnected || document.visibilityState !== "visible" || siteOff) return;
    if (!S || typeof S.match !== "function" || !S.match(location.href)) return;
    const r = S.resolve(el, location.href, "");
    if (!r || r.mode !== "page_formats" || warmed.has(r.pageUrl)) return;
    warmed.add(r.pageUrl);
    safeSend({ type: "formats", prefetch: true, url: r.pageUrl, title: M.cleanTitle(document.title || "") });
  }

  document.addEventListener(
    "playing",
    (e) => {
      const el = e.target;
      const here = location.href;
      // only the page's own video, not the previews of a feed
      if (!isVideo(el) || !S || typeof S.match !== "function") return;
      const a = S.match(here);
      if (!a || typeof a.watchUrl !== "function" || !a.watchUrl(here) || (typeof a.cardUrl === "function" && a.cardUrl(el))) return;
      setTimeout(async () => {
        if (location.href !== here || el.paused) return;
        // the page has its own list: nothing to read before the mouse comes to the button
        const r = S.resolve(el, here, "");
        if (r?.videoId && M.youtubeRows(await queryPageWorld("yt-formats", null, r.videoId), r.pageUrl).length) return;
        if (location.href === here) warm(el);
      }, 2000);
    },
    { capture: true, passive: true, signal: ac.signal }
  );
  let restTimer = 0;
  pill.addEventListener(
    "pointerenter",
    () => {
      clearTimeout(restTimer);
      const el = target;
      restTimer = setTimeout(() => target === el && warm(el), 150);
    },
    { signal: ac.signal }
  );
  pill.addEventListener("pointerleave", () => clearTimeout(restTimer), { signal: ac.signal });

  // ───── Global Prevent (Alt) & Force (Alt+Shift or Insert) modifier keys + <a download> hints ─────

  const mod = { alt: false, shift: false, ctrl: false, ins: false };
  let lastModSent = "";

  function pushMods() {
    const force = (mod.alt && mod.shift) || mod.ins;
    const prevent = mod.alt && !mod.shift && !mod.ins;
    const sig = `${prevent ? 1 : 0}:${force ? 1 : 0}`;
    if (sig === lastModSent) return;
    lastModSent = sig;
    safeSend({ type: "mod-keys", prevent, force });
  }

  function clearMods() {
    if (!mod.alt && !mod.shift && !mod.ctrl && !mod.ins) return;
    mod.alt = mod.shift = mod.ctrl = mod.ins = false;
    pushMods();
  }

  function updateModsFromEvent(e, down) {
    if (typeof e.altKey === "boolean") mod.alt = e.altKey;
    if (typeof e.shiftKey === "boolean") mod.shift = e.shiftKey;
    if (typeof e.ctrlKey === "boolean") mod.ctrl = e.ctrlKey;
    if (e.key === "Insert") mod.ins = down;
    if (e.key === "Alt") mod.alt = down;
    if (e.key === "Shift") mod.shift = down;
    if (e.key === "Control") mod.ctrl = down;
    pushMods();
  }

  addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && open) closeAll();
      if (!e.isTrusted || e.repeat) return;
      updateModsFromEvent(e, true);
    },
    { capture: true, signal: ac.signal }
  );
  addEventListener(
    "keyup",
    (e) => {
      if (!e.isTrusted) return;
      updateModsFromEvent(e, false);
    },
    { capture: true, signal: ac.signal }
  );
  addEventListener("blur", clearMods, { signal: ac.signal });
  document.addEventListener(
    "visibilitychange",
    () => {
      if (document.hidden) clearMods();
    },
    { signal: ac.signal }
  );

  // Capture modifier state + <a download> filename hint on clicks across buttons, forms, and links.
  document.addEventListener(
    "click",
    (e) => {
      if (!e.isTrusted) return;
      const force = (e.altKey && e.shiftKey) || mod.ins;
      const prevent = e.altKey && !e.shiftKey && !mod.ins;
      if (mod.alt !== e.altKey || mod.shift !== e.shiftKey) {
        mod.alt = e.altKey;
        mod.shift = e.shiftKey;
        pushMods();
      }
      const a = e.composedPath().find((n) => n && n.tagName === "A" && n.href);
      if (a && direct(a.href)) {
        if (prevent) safeSend({ type: "skip", url: a.href });
        const dl = a.hasAttribute("download") ? a.getAttribute("download") || "" : null;
        if (dl !== null || force) {
          safeSend({
            type: "link-click",
            url: a.href,
            download: dl,
            text: (a.title || a.textContent || "").trim().slice(0, 140),
            force,
            prevent,
          });
        }
      }
    },
    { capture: true, signal: ac.signal }
  );

  // ───── Right-click context hint (<a download> / clean title), all/selected links, optional selection chip & toast ─────

  let lastContextEl = null;
  document.addEventListener(
    "contextmenu",
    (e) => {
      const path = typeof e.composedPath === "function" ? e.composedPath() : [];
      lastContextEl = path[0] || e.target || null;
    },
    { capture: true, passive: true, signal: ac.signal }
  );

  // Subtle Shadow-DOM toast for visible answers on right-click menus (Trusted Types safe, zero HTML strings).
  let toastHost = null;
  let toastTimer = 0;

  function showToast(text, kind = "info") {
    if (!text) return;
    const parent = document.documentElement || document.body;
    if (!parent) return;
    if (!toastHost) {
      toastHost = document.createElement("rdm-toast");
      if (typeof toastHost.showPopover === "function") {
        try { toastHost.setAttribute("popover", "manual"); } catch {}
      }
      toastHost.style.cssText =
        "all: initial; position: fixed; inset: auto; bottom: 18px; " +
        (fa ? "left: 18px;" : "right: 18px;") +
        " margin: 0; padding: 0; border: 0; background: transparent; z-index: 2147483647; pointer-events: none;";
      const tr = toastHost.attachShadow({ mode: "closed" });
      const ts = document.createElement("style");
      askAccent();
      ts.textContent = RDMTint.tint([
        ".box { font: 600 12.5px/1.35 'Segoe UI Variable Text', 'Segoe UI', Vazirmatn, system-ui, Tahoma, sans-serif; color: #edf3f9; background: #202b38; border: 1px solid #405265; padding: 9px 14px; border-radius: 10px; box-shadow: 0 10px 28px rgba(11, 27, 45,.34); opacity: 0; translate: 0 8px; transition: opacity .16s ease-out, translate .16s ease-out; max-width: min(320px, calc(100vw - 36px)); }",
        ".box.on { opacity: 1; translate: 0 0; }",
        ".box.ok { background: #0b7643; border-color: transparent; }",
        ".box.err { background: #a72120; border-color: transparent; }",
        "@media (prefers-reduced-motion: reduce) { .box { transition-duration: .01s !important; } }",
      ].join("\n"), accent);
      const box = document.createElement("div");
      box.className = "box";
      box.dir = fa ? "rtl" : "ltr";
      box.setAttribute("role", "status");
      tr.append(ts, box);
      toastHost._box = box;
    }
    if (!toastHost.isConnected) parent.appendChild(toastHost);
    const box = toastHost._box;
    box.textContent = text;
    box.className = "box" + (kind === "ok" ? " ok" : kind === "err" ? " err" : "");
    if (typeof toastHost.showPopover === "function") {
      try { toastHost.showPopover(); } catch {}
    }
    requestAnimationFrame(() => box.classList.add("on"));
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      box.classList.remove("on");
      setTimeout(() => {
        if (toastHost && typeof toastHost.hidePopover === "function") {
          try { toastHost.hidePopover(); } catch {}
        }
        try { toastHost && toastHost.remove(); } catch {}
      }, 180);
    }, 2800);
  }

  function extractPlainUrls(text) {
    const out = [];
    const re = /https?:\/\/[^\s<>"'`)\]]+/gi;
    let m;
    while ((m = re.exec(String(text || "")))) {
      const cleaned = m[0].replace(/[.,;:!?]+$/, "");
      if (cleaned) out.push(cleaned);
    }
    return out;
  }

  // Is some of the link's text or picture really marked? A selection that only touches its edge does not count.
  function markedIn(sel, el) {
    if (!sel.containsNode(el, true)) return false;
    if (sel.containsNode(el, false)) return true;
    try {
      const inner = document.createRange();
      inner.selectNodeContents(el);
      for (let i = 0; i < sel.rangeCount; i++) {
        const cut = sel.getRangeAt(i).cloneRange();
        if (cut.compareBoundaryPoints(Range.START_TO_START, inner) < 0) cut.setStart(inner.startContainer, inner.startOffset);
        if (cut.compareBoundaryPoints(Range.END_TO_END, inner) > 0) cut.setEnd(inner.endContainer, inner.endOffset);
        if (cut.toString().trim() || cut.cloneContents().querySelector("img, svg, video")) return true;
      }
      return false;
    } catch {
      return true;
    }
  }

  function collectRichLinks(selectionOnly, pictures = true) {
    const out = [];
    const seen = new Set();
    const pushLink = (rawUrl, download = "", title = "") => {
      if (!rawUrl) return;
      let u;
      try {
        u = new URL(rawUrl, location.href);
      } catch {
        return;
      }
      if (!/^https?:$/.test(u.protocol)) return;
      const clean = u.origin + u.pathname + u.search;
      if (clean === location.origin + location.pathname + location.search) return;
      if (seen.has(clean)) return;
      seen.add(clean);
      out.push({
        url: clean,
        download: String(download || "").trim().slice(0, 200),
        title: M.cleanTitle(title || "").slice(0, 140),
        page: location.href,
      });
    };

    const sel = typeof getSelection === "function" ? getSelection() : null;
    const active = document.activeElement;
    if (selectionOnly) {
      // Handle selection inside <textarea> / <input> as well as normal DOM selection.
      if (active && (active.tagName === "TEXTAREA" || active.tagName === "INPUT") && active.selectionStart !== active.selectionEnd) {
        const sub = String(active.value || "").slice(active.selectionStart, active.selectionEnd);
        for (const u of extractPlainUrls(sub)) pushLink(u);
      }
      if (sel && !sel.isCollapsed) {
        for (const a of queryAllDeep("a[href]")) {
          if (markedIn(sel, a)) {
            pushLink(a.href, a.getAttribute("download") || "", a.title || a.textContent || "");
          }
        }
        for (const area of queryAllDeep("area[href]")) {
          if (sel.containsNode(area, true)) pushLink(area.href, "", area.alt || "");
        }
        for (const img of pictures ? queryAllDeep("img[src]") : []) {
          if (sel.containsNode(img, true)) pushLink(img.src, "", img.alt || "");
        }
        for (const u of extractPlainUrls(sel.toString())) pushLink(u);
      }
      return out;
    }

    for (const a of queryAllDeep("a[href]")) {
      pushLink(a.href, a.getAttribute("download") || "", a.title || a.textContent || "");
    }
    for (const area of queryAllDeep("area[href]")) {
      pushLink(area.href, "", area.alt || "");
    }
    for (const m of queryAllDeep("video[src], audio[src], source[src]")) {
      pushLink(m.src);
    }
    for (const img of queryAllDeep("img[src]")) {
      pushLink(img.src, "", img.alt || "");
    }
    for (const f of queryAllDeep("iframe[src]")) {
      pushLink(f.src);
    }
    return out;
  }

  // ───── Optional floating chip when highlighting 2+ links (P19) ─────

  let selectionChipEnabled = true;
  try {
    chrome.storage?.local?.get({ selectionChip: true }).then((d) => {
      selectionChipEnabled = !(d && d.selectionChip === false);
    }).catch(() => {});
    chrome.storage?.onChanged?.addListener((changes, area) => {
      if (area === "local" && changes.selectionChip) {
        selectionChipEnabled = changes.selectionChip.newValue !== false;
        if (!selectionChipEnabled) hideChip();
      }
    });
  } catch {}

  let chipHost = null;
  let chipCard = null;
  let chipMarks = null;
  let chipLinks = [];
  let chipShown = false;

  function hideChip() {
    chipLinks = [];
    if (!chipHost || !chipShown) return;
    chipShown = false;
    markLinks(false);
    chipCard.classList.remove("on");
    setTimeout(() => {
      if (chipShown) return;
      try { if (typeof chipHost.hidePopover === "function") chipHost.hidePopover(); } catch {}
      try { chipHost.remove(); } catch {}
    }, 180);
  }

  // At the top right corner of the selection, as far as it is on the screen.
  // Where the card stands, from the nearest corner of the marked text: it goes along when the page scrolls.
  let chipAt = null;
  let chipPoint = null;

  function selectionBox() {
    const sel = getSelection();
    if (!sel || !sel.rangeCount || sel.isCollapsed) return null;
    const b = { left: Infinity, right: -Infinity, top: Infinity, bottom: -Infinity };
    const rects = sel.getRangeAt(0).getClientRects();
    for (let i = 0; i < rects.length && i < 4000; i++) {
      const r = rects[i];
      if (r.width < 2 || r.height < 2) continue;
      b.top = Math.min(b.top, r.top);
      b.bottom = Math.max(b.bottom, r.bottom);
      b.left = Math.min(b.left, r.left);
      b.right = Math.max(b.right, r.right);
    }
    return b.right > b.left ? b : null;
  }

  function placeChip() {
    if (!chipShown) return;
    const b = selectionBox();
    if (!b) return hideChip();
    markLinks(false);
    const out = b.right < 0 || b.bottom < 0 || b.top > innerHeight;
    chipHost.style.visibility = out ? "hidden" : ""; // scrolled away: it comes back with the selection
    if (out) return;
    const w = chipCard.offsetWidth || 210;
    const h = chipCard.offsetHeight || 54;
    if (!chipAt) chipAt = M.cardPlace(b, chipPoint, { w, h, vw: innerWidth, vh: innerHeight });
    const y = chipAt.above ? b.top - h - chipAt.gap : b.bottom + chipAt.gap;
    const x = b.left + chipAt.dx;
    chipCard.style.left = Math.round(Math.max(12, Math.min(innerWidth - w - 12, x))) + "px";
    chipCard.style.top = Math.round(Math.max(14, Math.min(innerHeight - h - 20, y))) + "px";
  }

  // A thin line around every link that is meant, while the pointer is on the card.
  function markLinks(on) {
    if (!chipMarks) return;
    chipMarks.replaceChildren();
    if (!on) return;
    const sel = getSelection();
    if (!sel || !sel.rangeCount) return;
    let n = 0;
    for (const a of queryAllDeep("a[href]")) {
      if (n >= 200) break;
      if (!markedIn(sel, a)) continue;
      const r = a.getBoundingClientRect();
      if (r.width < 4 || r.height < 4 || r.bottom < 0 || r.top > innerHeight || r.right < 0 || r.left > innerWidth) continue;
      const m = document.createElement("i");
      m.className = "mark";
      m.style.cssText = `left:${Math.round(r.left) - 3}px;top:${Math.round(r.top) - 2}px;width:${Math.round(r.width) + 6}px;height:${Math.round(r.height) + 4}px;animation-delay:${Math.min(n, 12) * 14}ms`;
      chipMarks.append(m);
      n++;
    }
  }

  function showChip(links) {
    const parent = document.documentElement || document.body;
    if (!parent || links.length < 2 || siteOff) return hideChip();
    chipLinks = links;
    if (!chipHost) {
      chipHost = document.createElement("rdm-sel-chip");
      if (typeof chipHost.showPopover === "function") {
        try { chipHost.setAttribute("popover", "manual"); } catch {}
      }
      chipHost.style.cssText =
        "all: initial; position: fixed; inset: auto; margin: 0; padding: 0; border: 0; background: transparent; overflow: visible; z-index: 2147483647; top: 0; left: 0;";
      const cr = chipHost.attachShadow({ mode: "closed" });
      const cs = document.createElement("style");
      askAccent();
      cs.textContent = RDMTint.tint(CSS_TEXT, accent);
      chipStyle = cs;
      chipMarks = document.createElement("div");
      chipCard = document.createElement("div");
      chipCard.className = "stack";
      chipCard.dir = fa ? "rtl" : "ltr";
      const sheets = ["s2", "s1"].map((n) => {
        const s = document.createElement("i");
        s.className = "sheet " + n;
        return s;
      });
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "card";
      const num = document.createElement("b");
      const txt = document.createElement("span");
      const main = document.createElement("span");
      main.textContent = t("downloadLinks");
      const kinds = document.createElement("small");
      kinds.dir = "ltr";
      txt.append(main, kinds);
      btn.append(num, txt, ICONS.dl());
      btn.addEventListener("click", async (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        if (!ev.isTrusted || !chipLinks.length) return;
        const batch = chipLinks.slice();
        hideChip();
        const r = await safeSend({ type: "download-links-batch", items: batch, page: location.href });
        if (r && r.ok) showToast(t("sent"), "ok");
        else if (r && r.outcome === "declined" && /^(user|cancelled)$/.test(r.reason)) showToast(t("cancelled"), "info");
        else showToast(errorText(r), "err");
      });
      const x = document.createElement("button");
      x.type = "button";
      x.className = "x";
      x.title = t("closeList");
      x.append(ICONS.x());
      x.addEventListener("click", (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        hideChip();
      });
      btn.addEventListener("mouseenter", () => markLinks(true));
      btn.addEventListener("mouseleave", () => markLinks(false));
      chipCard.append(...sheets, btn, x);
      // a press on the card must not take the selection away
      chipCard.addEventListener("mousedown", (ev) => ev.preventDefault());
      cr.append(cs, chipMarks, chipCard);
      chipCard._num = num;
      chipCard._kinds = kinds;
    }
    const n = String(links.length);
    chipCard._num.textContent = fa ? n.replace(/\d/g, (d) => "۰۱۲۳۴۵۶۷۸۹"[d]) : n;
    chipCard._num.className = n.length > 2 ? "long" : "";
    chipCard._kinds.textContent = M.linkKinds(links);
    if (!chipHost.isConnected) parent.appendChild(chipHost);
    if (typeof chipHost.showPopover === "function") {
      try { if (!chipHost.matches(":popover-open")) chipHost.showPopover(); } catch {}
    }
    chipShown = true;
    chipAt = null;
    placeChip();
    requestAnimationFrame(() => chipShown && chipCard.classList.add("on"));
  }

  // Names and sizes of the marked files, before the card is pressed.
  let askedFor = "";
  let askTimer = 0;
  const askAhead = (links) => {
    clearTimeout(askTimer);
    const sig = links.map((l) => l.url).join("\n");
    if (sig === askedFor) return;
    askTimer = setTimeout(() => {
      if (!chipShown) return;
      askedFor = sig;
      safeSend({ type: "links-marked", items: links, page: location.href });
    }, 120);
  };

  const checkSelection = () => {
    if (!selectionChipEnabled) return;
    const links = collectRichLinks(true, false); // marked text with two pictures in it is no wish to download
    if (links.length >= 2) {
      showChip(links);
      askAhead(links);
    }
    else hideChip();
  };
  document.addEventListener(
    "mouseup",
    (e) => {
      if (e.button !== 0 || !e.isTrusted) return;
      if (chipHost && e.composedPath().includes(chipHost)) return;
      chipPoint = { x: e.clientX, y: e.clientY };
      setTimeout(checkSelection, 20);
    },
    { capture: true, passive: true, signal: ac.signal }
  );
  document.addEventListener(
    "keyup",
    (e) => {
      const el = document.activeElement;
      if (!e.isTrusted || (el && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName)))) return;
      if (chipShown || e.shiftKey || e.key === "Shift" || ((e.ctrlKey || e.metaKey) && e.code === "KeyA")) setTimeout(checkSelection, 20);
    },
    { capture: true, passive: true, signal: ac.signal }
  );
  document.addEventListener(
    "mousedown",
    (e) => {
      if (chipShown && !e.composedPath().includes(chipHost)) hideChip();
    },
    { capture: true, passive: true, signal: ac.signal }
  );
  document.addEventListener(
    "keydown",
    (e) => {
      if (e.isTrusted && e.key === "Escape" && chipShown) hideChip();
      else if (e.isTrusted) chipPoint = null; // marked with the keyboard: no pointer to stand beside
    },
    { capture: true, passive: true, signal: ac.signal }
  );
  addEventListener("scroll", placeChip, { passive: true, capture: true, signal: ac.signal });
  addEventListener("resize", placeChip, { passive: true, signal: ac.signal });

  // ───── Messages from background: frame manifest fetch, context hints, toast & link collection ─────

  const onMessage = (msg, _sender, respond) => {
    if (!msg) return false;
    if (msg.type === "toast") {
      showToast(msg.text, msg.kind);
      respond({ ok: true });
      return false;
    }
    if (msg.type === "context-hint") {
      let el = lastContextEl;
      let a = el && el.closest ? el.closest("a[href]") : null;
      if (!a && msg.url) {
        a = queryAllDeep("a[href]").find((x) => x.href === msg.url) || null;
      }
      const download = a && a.hasAttribute("download") ? a.getAttribute("download") || "" : "";
      const title = M.cleanTitle((a && (a.title || a.textContent)) || document.title || "");
      respond({ download, title });
      return false;
    }
    if (msg.type === "fetch-manifest" && direct(msg.url)) {
      const ctl = new AbortController();
      const timer = setTimeout(() => ctl.abort(), msg.timeoutMs || 4500);
      fetch(msg.url, { credentials: "include", signal: ctl.signal })
        .then(async (r) => {
          if (!r.ok) throw new Error("HTTP " + r.status);
          const text = await r.text();
          respond({ ok: true, text: text.slice(0, 4 * 1024 * 1024) });
        })
        .catch((err) => respond({ ok: false, error: String((err && err.message) || err) }))
        .finally(() => clearTimeout(timer));
      return true;
    }
    if (msg.type !== "links") return false;
    const rich = collectRichLinks(!!msg.selection);
    respond({
      links: rich.map((x) => x.url),
      items: rich,
      page: location.href,
    });
    return false;
  };
  chrome.runtime.onMessage.addListener(onMessage);

  // Teardown hook for clean re-injection on extension update/reload.
  window.__rdmPill = true;
  window.__rdmPillTeardown = () => {
    ac.abort();
    clearTimeout(hideTimer);
    clearTimeout(fsIdleTimer);
    clearTimeout(labelTimer);
    clearTimeout(toastTimer);
    if (resizeObs) resizeObs.disconnect();
    for (const mo of rootObservers) mo.disconnect();
    try {
      chrome.runtime.onMessage.removeListener(onMessage);
    } catch {}
    leaveTopLayer();
    hideChip();
    try { host.remove(); } catch {}
    try { toastHost && toastHost.remove(); } catch {}
    delete window.__rdmPill;
    delete window.__rdmPillTeardown;
  };
})();
