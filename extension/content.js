// Puts a small "RDM" button on the video (or audio player) under the mouse,
// so it can be downloaded in one click, and tells the extension about direct
// media links in the page.
(() => {
  if (window.top !== window || window.__rdmPill) return;
  window.__rdmPill = true;

  const api = globalThis.browser ?? globalThis.chrome;
  const t = (key) => api.i18n.getMessage(key) || key;
  const direct = (src) => /^https?:/i.test(src || "");
  const isPlayer = (el) => el instanceof HTMLVideoElement || el instanceof HTMLAudioElement;

  // ───── The floating button (in a closed shadow root, so the page can't touch it) ─────

  const host = document.createElement("rdm-pill");
  host.style.cssText = "all: initial; position: fixed; z-index: 2147483647; top: 0; left: 0; display: none;";
  const root = host.attachShadow({ mode: "closed" });
  root.innerHTML = `
    <style>
      button {
        all: unset; box-sizing: border-box; cursor: pointer;
        display: flex; align-items: center; gap: 6px;
        height: 30px; padding: 0 12px 0 9px; border-radius: 15px;
        font: 600 12.5px/1 system-ui, "Segoe UI", Vazirmatn, Tahoma, sans-serif;
        color: #fff; background-color: #5a60f2;
        background-image: linear-gradient(135deg, #4a63f0, #7c5cf5);
        box-shadow: 0 4px 14px rgba(20, 20, 40, .35);
        opacity: 0; transform: translateY(-4px) scale(.96);
        transition: opacity .16s ease-out, transform .16s ease-out, filter .12s, background-color .2s, box-shadow .2s;
      }
      button.on { opacity: 1; transform: none; }
      button:hover { filter: brightness(1.08); box-shadow: 0 6px 18px rgba(20, 20, 40, .42); }
      button:active { transform: scale(.97); }
      button:focus-visible { outline: 2px solid #fff; outline-offset: 2px; }
      button.wait { background-image: none; cursor: progress; animation: pulse 1.1s ease-in-out infinite; }
      button.done { background-image: none; background-color: #16a368; }
      button.fail { background-image: none; background-color: #e0484e; animation: shake .32s ease-out; }
      button.off { background-image: none; background-color: #6b6b75; }
      span { transition: opacity .12s; }
      span.swap { opacity: 0; }
      svg { width: 15px; height: 15px; flex: none; transition: transform .2s ease-out; }
      button:hover svg { transform: translateY(1px); }
      @keyframes pulse { 50% { filter: brightness(1.18); } }
      @keyframes shake { 25% { translate: -3px 0; } 50% { translate: 3px 0; } 75% { translate: -2px 0; } }
      @media (prefers-reduced-motion: reduce) {
        button, span, svg { transition-duration: .01s; }
        button.wait, button.fail { animation: none; }
      }
    </style>
    <button type="button">
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round">
        <path d="M12 4v11M7 10.5l5 5 5-5M5 20h14"/>
      </svg>
      <span>RDM</span>
    </button>`;
  const button = root.querySelector("button");
  const label = root.querySelector("span");
  button.title = t("pillTitle");
  (document.body || document.documentElement).appendChild(host);

  let target = null;
  let hideTimer = 0;
  let busy = false;
  let answeredAt = 0;

  // Fades the label out, swaps the text, fades it back in.
  function setState(cls, text) {
    button.className = "on " + cls;
    if (label.textContent === text) return;
    label.classList.add("swap");
    setTimeout(() => {
      label.textContent = text;
      label.classList.remove("swap");
    }, 120);
  }

  function place() {
    if (!target) return;
    const r = target.getBoundingClientRect();
    if (!target.isConnected || r.width < 160 || r.height < 36 || r.bottom < 0 || r.top > innerHeight) return hide(true);
    const rtl = document.dir === "rtl" || document.documentElement.dir === "rtl";
    const x = rtl ? Math.max(4, r.left + 10) : Math.min(innerWidth - 90, r.right - 86);
    host.style.transform = `translate(${Math.round(x)}px, ${Math.round(Math.max(4, r.top + 10))}px)`;
  }

  function show(el) {
    clearTimeout(hideTimer);
    if (target !== el) {
      if (busy) return; // keep showing the answer for the player that asked
      target = el;
      button.className = "";
      label.textContent = "RDM";
    }
    host.style.display = "block";
    place();
    requestAnimationFrame(() => button.classList.add("on"));
  }

  function hide(now) {
    clearTimeout(hideTimer);
    const go = () => {
      button.classList.remove("on");
      // Let the fade finish before the button leaves the layout.
      hideTimer = setTimeout(() => {
        host.style.display = "none";
        target = null;
      }, 170);
    };
    if (now) {
      button.classList.remove("on");
      host.style.display = "none";
      target = null;
      busy = false;
    } else if (busy) {
      // Stay until RDM answers, so the answer can be seen.
      hideTimer = setTimeout(() => hide(false), 500);
    } else {
      // A fresh answer stays readable a little longer.
      hideTimer = setTimeout(go, Date.now() - answeredAt < 2000 ? 2500 : 700);
    }
  }

  addEventListener("scroll", place, { passive: true, capture: true });
  addEventListener("resize", place, { passive: true });

  // The player under the mouse, also when the site lays its controls over it.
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
    const list = [el.currentSrc, el.src, ...Array.from(el.querySelectorAll("source")).map((s) => s.src)];
    return list.filter(direct);
  }

  // The file of this player. Its own link when it has one. A streamed player
  // (blob:) hides the file: then only guess when it is the only player of its
  // kind on the page, so another video or an ad is never taken by mistake.
  async function urlOf(el) {
    const own = sourcesOf(el)[0];
    if (own) return own;
    const kind = el instanceof HTMLAudioElement ? "audio" : "video";
    const players = Array.from(document.querySelectorAll(kind)).filter((p) => p.getClientRects().length > 0);
    if (players.length !== 1 || players[0] !== el) return null;
    const { media = [] } = (await api.runtime.sendMessage({ type: "media" })) || {};
    const pick = media.filter((m) => m.type.startsWith(kind + "/")).sort((a, b) => (b.size || 0) - (a.size || 0));
    return pick.length ? pick[0].url : null;
  }

  button.addEventListener("click", async (e) => {
    e.preventDefault();
    e.stopPropagation();
    // Only a real click by the user, never one a page script made.
    if (!e.isTrusted || !target || busy) return;
    const el = target;
    const url = await urlOf(el);
    if (!url) return setState("fail", t("noDirectLink"));
    busy = true;
    setState("wait", t("waiting"));
    let reply = null;
    try {
      reply = await api.runtime.sendMessage({ type: "offer-media", url });
    } catch {}
    busy = false;
    answeredAt = Date.now();
    if (target !== el) return;
    if (reply && reply.taken) setState("done", t("sent"));
    else if (reply && reply.outcome === "declined" && reply.reason === "user") setState("off", t("cancelled"));
    else setState("fail", t(failKey(reply)));
  });

  function failKey(r) {
    if (!r) return "failed";
    if (r.missing) return "notInstalled";
    if (r.reason === "not_running") return "notRunning";
    if (r.reason === "protocol") return "updateRdm";
    if (r.reason === "not_media") return "notMedia";
    if (r.reason === "timeout") return "noAnswer";
    return "failed";
  }

  // ───── Report direct media links already in the page ─────

  function report() {
    const items = [];
    for (const el of document.querySelectorAll("video, audio")) {
      for (const url of sourcesOf(el)) {
        items.push({
          url,
          type: el instanceof HTMLAudioElement ? "audio/" : "video/",
          name: decodeURIComponent(url.split(/[?#]/)[0].split("/").pop() || url),
        });
      }
    }
    if (items.length) api.runtime.sendMessage({ type: "page-media", items }).catch(() => {});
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
