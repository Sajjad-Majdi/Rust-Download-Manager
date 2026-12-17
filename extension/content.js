// The RDM button on videos and sound players: appears on the player under the mouse; clicking lists every quality
// the page offers (direct files, HLS variants, DASH tracks, YouTube streams, with format and size/bitrate); clicking
// a row sends it to RDM with clear inline feedback. Also: Alt+click keeps one download in the browser, and the top
// frame collects links for "Download all links with RDM".
(() => {
  if (window.__rdmPill) return;
  window.__rdmPill = true;

  const M = globalThis.RDMMedia;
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
  const isPlayer = (el) => el instanceof HTMLVideoElement || el instanceof HTMLAudioElement;
  const isStreamEntry = (e) => {
    const ty = String((e && e.type) || "").toLowerCase();
    return ty === "video/hls" || ty === "video/dash" || ty.includes("mpegurl") || ty.includes("dash+xml") || /\.(m3u8|mpd)(?:[?#]|$)/i.test((e && e.url) || "");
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

  // ───── The button and its quality list (in a closed shadow root, so the page can't touch them) ─────

  const host = document.createElement("rdm-pill");
  host.style.cssText = "all: initial; position: fixed; z-index: 2147483647; top: 0; left: 0; display: none;";
  const root = host.attachShadow({ mode: "closed" });
  root.innerHTML = `
    <style>
      :host { --acc: #0f8f84; --acc2: #2ec4b6; --bg: #f3f8f7; --fg: #14262a; --fg2: #4d6266; --line: #d3e1df; --hov: rgba(15,143,132,.10); --bad: #d0453a; --badbg: rgba(208,69,58,.10); --ok: #1c9656; --okbg: rgba(28,150,86,.10); }
      @media (prefers-color-scheme: dark) {
        :host { --acc: #2ec4b6; --acc2: #7fe3d8; --bg: #172326; --fg: #e8f1f0; --fg2: #a5b8b6; --line: #2a3a3d; --hov: rgba(46,196,182,.14); --bad: #ff6b61; --badbg: rgba(255,107,97,.14); --ok: #38c97e; --okbg: rgba(56,201,126,.14); }
      }
      * { box-sizing: border-box; }
      .wrap { font: 500 12.5px/1.3 system-ui, "Segoe UI", Vazirmatn, Tahoma, sans-serif; color: var(--fg); position: relative; }
      button.pill {
        all: unset; box-sizing: border-box; cursor: pointer;
        display: flex; align-items: center; gap: 6px; white-space: nowrap;
        height: 30px; padding: 0 12px 0 9px; border-radius: 15px;
        font: 600 12.5px/1 system-ui, "Segoe UI", Vazirmatn, Tahoma, sans-serif;
        color: #fff; background-color: var(--acc);
        background-image: linear-gradient(135deg, var(--acc), var(--acc2));
        box-shadow: 0 4px 14px rgba(10, 30, 30, .35);
        opacity: 0; translate: 0 -4px; scale: .96;
        transition: opacity .16s ease-out, translate .16s ease-out, scale .12s ease-out, filter .12s, box-shadow .2s, background-color .16s;
      }
      button.pill.on { opacity: 1; translate: 0 0; scale: 1; }
      button.pill:hover { filter: brightness(1.08); box-shadow: 0 6px 18px rgba(10, 30, 30, .42); }
      button.pill:active { scale: .96; }
      button.pill:focus-visible { outline: 2px solid #fff; outline-offset: 2px; }
      button.pill.wait { animation: pulse 1.1s ease-in-out infinite; cursor: progress; }
      button.pill.done { background-image: none; background-color: #1c9656; }
      button.pill.fail { background-image: none; background-color: #d0453a; animation: shake .32s ease-out; }
      .pill svg { width: 15px; height: 15px; flex: none; transition: transform .2s ease-out; }
      .pill:hover svg { transform: translateY(1px); }
      .pill .chev { width: 11px; height: 11px; opacity: .85; transition: transform .2s ease-out; }
      .pill.open .chev { transform: rotate(180deg); }
      span.swap { opacity: 0; }
      .lbl { transition: opacity .1s; }
      .panel {
        position: absolute; top: 36px; min-width: 270px; max-width: min(360px, calc(100vw - 16px));
        max-height: min(360px, calc(100vh - 56px)); overflow-y: auto; padding: 6px;
        background: var(--bg); border: 1px solid var(--line); border-radius: 14px;
        box-shadow: 0 12px 32px rgba(5, 20, 22, .35);
        opacity: 0; translate: 0 -6px; scale: .97; transform-origin: top right; pointer-events: none;
        transition: opacity .14s ease-out, translate .16s cubic-bezier(.2,.8,.2,1), scale .16s cubic-bezier(.2,.8,.2,1);
      }
      .panel.rtl { transform-origin: top left; }
      .panel.above { top: auto; bottom: 36px; translate: 0 6px; transform-origin: bottom right; }
      .panel.above.rtl { transform-origin: bottom left; }
      .panel.open { opacity: 1; translate: 0 0; scale: 1; pointer-events: auto; }
      .head { padding: 6px 10px 6px; color: var(--fg2); font-weight: 600; font-size: 11.5px; }
      .row {
        all: unset; box-sizing: border-box; display: flex; align-items: center; gap: 10px; width: 100%;
        padding: 8px 10px; border-radius: 9px; cursor: pointer; color: var(--fg);
        transition: background-color .1s, scale .08s ease-out;
        animation: in .16s ease-out both;
      }
      .row:hover { background: var(--hov); }
      .row:active { scale: .985; background: var(--hov); }
      .row:focus-visible { outline: 2px solid var(--acc); outline-offset: -2px; }
      .row.sending { background: var(--hov); cursor: progress; }
      .row.sent { background: var(--okbg); }
      .row.fail { background: var(--badbg); }
      .info { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 1px; }
      .top { display: flex; align-items: center; gap: 6px; min-width: 0; }
      .q { font-weight: 700; white-space: nowrap; }
      .tag { font-size: 10px; font-weight: 700; letter-spacing: .2px; padding: 1px 5px; border-radius: 4px; background: var(--hov); color: var(--acc); white-space: nowrap; }
      .s { color: var(--fg2); font-size: 11.5px; font-variant-numeric: tabular-nums; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
      .row.sent .s { color: var(--ok); font-weight: 600; }
      .row.fail .s { color: var(--bad); font-weight: 600; white-space: normal; }
      .row.sending .s { color: var(--acc); font-weight: 600; }
      .go { width: 18px; height: 18px; color: var(--acc); flex: none; transition: transform .15s; }
      .row:hover .go { transform: translateY(1px); }
      .row.sent .go { color: var(--ok); }
      .row.fail .go { color: var(--bad); }
      .row.sending .go { animation: spin .8s linear infinite; transform: none; }
      .shim { height: 38px; margin: 4px 6px; border-radius: 8px; background: linear-gradient(90deg, var(--hov), rgba(127,127,127,.18), var(--hov)); background-size: 200% 100%; animation: shim 1.2s linear infinite; }
      .more { padding: 6px 10px; font-size: 11px; color: var(--fg2); }
      .empty { padding: 10px 12px 12px; color: var(--fg2); line-height: 1.4; animation: in .16s ease-out both; }
      .empty.warn { color: var(--bad); }
      @keyframes in { from { opacity: 0; translate: 0 3px; } to { opacity: 1; translate: 0 0; } }
      @keyframes shim { to { background-position: -200% 0; } }
      @keyframes pulse { 50% { filter: brightness(1.18); } }
      @keyframes spin { to { rotate: 360deg; } }
      @keyframes shake { 25% { translate: -3px 0; } 50% { translate: 3px 0; } 75% { translate: -2px 0; } }
      @media (prefers-reduced-motion: reduce) {
        * { transition-duration: .01s !important; animation-duration: .01s !important; }
      }
    </style>
    <div class="wrap">
      <button type="button" class="pill">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v11M7 10.5l5 5 5-5M5 20h14"/></svg>
        <span class="lbl">RDM</span>
        <svg class="chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 9l6 6 6-6"/></svg>
      </button>
      <div class="panel" role="menu"></div>
    </div>`;
  const pill = root.querySelector(".pill");
  const label = root.querySelector(".lbl");
  const panel = root.querySelector(".panel");
  const rtlPage = () => document.dir === "rtl" || document.documentElement.dir === "rtl";
  pill.title = t("pillTitle");
  (document.body || document.documentElement).appendChild(host);

  let target = null;
  let hideTimer = 0;
  let labelTimer = 0;
  let open = false;
  let busy = false;
  let panelSeq = 0;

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

  function place() {
    if (!target) return;
    const r = target.getBoundingClientRect();
    const p = M.buttonPlace(r, innerWidth, innerHeight, rtlPage(), pill.offsetWidth || 84);
    if (!target.isConnected || !p) return hide(true);
    host.style.transform = `translate(${p.x}px, ${p.y}px)`;
    const rtl = rtlPage();
    panel.classList.toggle("rtl", rtl);
    // Align panel horizontally so it stays inside the viewport.
    if (rtl) {
      const fitsRight = p.x + 290 <= innerWidth - 6;
      panel.style.left = fitsRight ? "0" : "auto";
      panel.style.right = fitsRight ? "auto" : "0";
    } else {
      const fitsLeft = p.x + (pill.offsetWidth || 84) - 290 >= 6;
      panel.style.right = fitsLeft ? "0" : "auto";
      panel.style.left = fitsLeft ? "auto" : "0";
    }
    // Open upward if the pill is near the bottom of the viewport.
    const spaceBelow = innerHeight - (p.y + 36);
    const spaceAbove = p.y - 6;
    panel.classList.toggle("above", spaceBelow < 220 && spaceAbove > spaceBelow);
  }

  function show(el) {
    clearTimeout(hideTimer);
    if (target !== el) {
      if (busy || open) return;
      target = el;
      pill.className = "pill";
      label.textContent = "RDM";
    }
    host.style.display = "block";
    place();
    requestAnimationFrame(() => pill.classList.add("on"));
  }

  function hide(now) {
    clearTimeout(hideTimer);
    if ((open || busy) && !now) return;
    const go = () => {
      pill.classList.remove("on");
      closePanel();
      hideTimer = setTimeout(() => {
        host.style.display = "none";
        target = null;
      }, 170);
    };
    if (now) {
      closePanel();
      pill.classList.remove("on");
      host.style.display = "none";
      target = null;
      busy = false;
    } else {
      hideTimer = setTimeout(go, 700);
    }
  }

  addEventListener("scroll", place, { passive: true, capture: true });
  addEventListener("resize", place, { passive: true });

  // The player under the mouse, also when the site lays its own controls over it.
  function playerAt(x, y) {
    for (const el of document.elementsFromPoint(x, y)) {
      if (el === host) continue;
      if (isPlayer(el)) return el;
    }
    return null;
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
        const { x, y } = pending;
        pending = null;
        const el = playerAt(x, y);
        if (el) show(el);
        else if (target && !host.matches(":hover")) hide(false);
      });
    },
    { passive: true, capture: true }
  );
  host.addEventListener("mouseenter", () => clearTimeout(hideTimer));
  host.addEventListener("mouseleave", () => hide(false));

  function sourcesOf(el) {
    const list = [el.currentSrc, el.src, ...Array.from(el.querySelectorAll("source")).map((s) => ({ src: s.src, type: s.type || "" }))];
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

  // The streams and files this player may be: its own links first, and (for a blob:/MSE player) the streams and
  // network media captured for this tab (with master manifests prioritized).
  async function entriesOf(el) {
    const kind = el instanceof HTMLAudioElement ? "audio" : "video";
    const dur = playerDuration(el);
    const own = sourcesOf(el).map(({ src, type }) => ({
      url: src,
      type: type || kind + "/",
      format: M.formatFromMimeOrUrl(type, src),
      size: 0,
      height: kind === "audio" ? 0 : (src === el.currentSrc ? el.videoHeight || 0 : 0) || M.heightFromUrl(src),
      duration: dur,
      audioOnly: kind === "audio",
      name: "",
    }));
    const res = await safeSend({ type: "media" });
    const media = (res && Array.isArray(res.media)) ? res.media : [];
    const ownMap = new Map(media.map((m) => [M.stripFragment(m.url), m]));
    for (const o of own) {
      const k = ownMap.get(M.stripFragment(o.url));
      if (k) {
        o.size = k.size || 0;
        if (!o.format && k.format) o.format = k.format;
        if (k.type && !k.type.endsWith("/")) o.type = k.type;
      }
    }
    if (own.length) return own;

    const withDur = media.map((m) => ({ ...m, duration: m.duration || dur }));
    const streams = withDur.filter((m) => isStreamEntry(m));
    const directNet = withDur.filter((m) => !isStreamEntry(m));
    // Prefer likely master playlists first (master/manifest/index or shorter path) so variants get deduplicated.
    streams.sort((a, b) => masterRank(b.url) - masterRank(a.url));
    const combined = streams.slice(0, 8).concat(directNet.slice(0, 16));
    if (combined.length) return combined;
    return [];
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

  const goIcon = '<svg class="go" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v11M7 10.5l5 5 5-5M5 20h14"/></svg>';
  const spinIcon = '<svg class="go" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M12 3a9 9 0 1 0 9 9"/></svg>';
  const doneIcon = '<svg class="go" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.5l4.5 4.5L19 7"/></svg>';
  const errIcon = '<svg class="go" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 8v5M12 16.5h.01"/></svg>';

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
    if (!parts.length && q.fileHint && q.fileHint !== primaryLabel(q) && !/^(index|master|manifest|playlist|videoplayback)/i.test(q.fileHint)) {
      parts.push(q.fileHint);
    }
    return parts.join(sep);
  }

  function errorText(r) {
    if (!r) return t("failed");
    if (r.__extErr) {
      if (/invalidated/i.test(r.__extErr)) return t("reloadPage");
      return t("failed");
    }
    if (r.missing) return t("notInstalled");
    const map = {
      not_running: "notRunning",
      protocol: "updateRdm",
      not_media: "notMedia",
      timeout: "noAnswer",
      probe_failed: "probeFailed",
      not_a_file: "notAFile",
      mismatch: "mismatch",
      busy: "busy",
      unsupported: "unsupported",
      closing: "notRunning",
    };
    const base = map[r.reason] ? t(map[r.reason]) : t("failed");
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
    // Avoid repeating the format badge right at the start of the subtitle.
    const subParts = [];
    if (q.videoOnly) subParts.push(t("videoOnly"));
    const sz = M.size(q.size, fa);
    if (sz) subParts.push((q.approx ? "~" : "") + sz);
    else if (q.bitrate && M.bitrate(q.bitrate, fa) !== primaryLabel(q)) subParts.push(M.bitrate(q.bitrate, fa));
    else if (!q.format || q.format === "VIDEO") {
      if (defaultMeta) subParts.push(defaultMeta);
    }
    const initialSub = subParts.join(sep);
    sl.textContent = initialSub;
    info.append(top, sl);
    b.append(info);
    b.insertAdjacentHTML("beforeend", goIcon);

    const setIcon = (svg) => {
      const old = b.querySelector(".go");
      if (old) old.outerHTML = svg;
    };

    const suggestedName =
      q.kind === "hls" || q.kind === "dash" || q.audioOnly || /videoplayback/i.test(q.url)
        ? (title + (q.label ? " " + q.label : "") + (q.audioOnly ? " audio" : "")).trim()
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
      setIcon(spinIcon);
      setState("wait", t("waiting"));

      const reply = await safeSend({
        type: "offer-media",
        url: q.url,
        sourceUrl: q.sourceUrl || q.url,
        name: suggestedName,
        size: q.approx ? 0 : q.size || 0,
        approx: !!q.approx,
        quality: true,
      });
      busy = false;

      if (reply && reply.taken) {
        b.classList.remove("sending", "fail");
        b.classList.add("sent");
        sl.textContent = t("sent");
        setIcon(doneIcon);
        setState("done", t("sent"));
        setTimeout(() => {
          if (open && panelSeq === mySeq) closePanel();
        }, 1100);
      } else if (reply && reply.outcome === "declined" && reply.reason === "user") {
        b.classList.remove("sending", "sent", "fail");
        sl.textContent = t("cancelled");
        setIcon(goIcon);
        setState("", t("cancelled"));
      } else {
        const msg = errorText(reply);
        b.classList.remove("sending", "sent");
        b.classList.add("fail");
        sl.textContent = msg;
        b.title = (reply && reply.error) || msg;
        setIcon(errIcon);
        setState("fail", msg);
      }
    });
    return b;
  }

  async function openPanel() {
    const seq = ++panelSeq;
    open = true;
    pill.classList.add("open");
    panel.replaceChildren();
    const head = document.createElement("div");
    head.className = "head";
    head.textContent = t("qualities");
    panel.append(head);
    for (let i = 0; i < 2; i++) {
      const s = document.createElement("div");
      s.className = "shim";
      panel.append(s);
    }
    const listWrap = document.createElement("div");
    listWrap.className = "list";
    panel.append(listWrap);
    place();
    panel.classList.add("open");

    const el = target;
    const title = (document.title || "").trim().slice(0, 120);
    const entries = await entriesOf(el);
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
        panel.querySelectorAll(".shim").forEach((s) => s.remove());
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
        panel.querySelectorAll(".shim, .more").forEach((s) => s.remove());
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
        // Direct file / YouTube videoplayback: render immediately without round-trip delay.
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
            if (Array.isArray(r.qualities)) {
              collected.push(...r.qualities.map((q) => ({ ...q, title: e.name })));
            }
          }
          render();
        })
      );
      inFlight = 0;
      render();
    }
  }

  pill.addEventListener("click", (e) => {
    e.preventDefault();
    e.stopPropagation();
    // Only a real click by the user, never one a page script made.
    if (!e.isTrusted || !target || busy) return;
    if (open) closePanel();
    else openPanel();
  });
  addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && open) closePanel();
    },
    true
  );
  document.addEventListener(
    "pointerdown",
    (e) => {
      if (open && !e.composedPath().includes(host)) closePanel();
    },
    true
  );

  // ───── Alt+click on a link: this download stays in the browser ─────

  document.addEventListener(
    "click",
    (e) => {
      if (!e.altKey || !e.isTrusted) return;
      const a = e.composedPath().find((n) => n instanceof HTMLAnchorElement && n.href);
      if (a && direct(a.href)) safeSend({ type: "skip", url: a.href });
    },
    true
  );

  // ───── The page's links, for "Download all links with RDM" (top frame only) ─────

  if (window.top === window) {
    chrome.runtime.onMessage.addListener((msg, sender, respond) => {
      if (!msg || msg.type !== "links") return false;
      const sel = getSelection();
      const inSel = msg.selection && sel && !sel.isCollapsed;
      const anchors = Array.from(document.querySelectorAll("a[href]")).filter((a) => !inSel || sel.containsNode(a, true));
      const media = msg.selection ? [] : Array.from(document.querySelectorAll("video[src], audio[src], source[src]")).map((m) => m.src);
      respond({ links: M.cleanLinks(anchors.map((a) => a.href).concat(media), location.href), page: location.href });
      return false;
    });
  }

  // ───── Tell the extension about direct media links already in the page ─────

  function report() {
    const items = [];
    for (const el of document.querySelectorAll("video, audio")) {
      for (const { src } of sourcesOf(el)) {
        const last = src.split(/[?#]/)[0].split("/").pop() || src;
        items.push({
          url: src,
          type: el instanceof HTMLAudioElement ? "audio/" : "video/",
          height: el instanceof HTMLVideoElement ? el.videoHeight || 0 : 0,
          name: safeDecode(last),
        });
      }
    }
    if (items.length) safeSend({ type: "page-media", items });
  }
  try {
    report();
  } catch {}
  setTimeout(() => {
    try {
      report();
    } catch {}
  }, 3000);
})();
