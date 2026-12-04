// Puts a small "RDM" button on videos (and audio players) so they can be
// downloaded in one click, and tells the extension about direct media links.
(() => {
  if (window.top !== window || window.__rdmPill) return;
  window.__rdmPill = true;

  const api = globalThis.browser ?? globalThis.chrome;
  const t = (key) => api.i18n.getMessage(key) || key;
  const direct = (src) => /^https?:/i.test(src || "");

  // ───── The floating button (in a shadow root, so page styles can't touch it) ─────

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
        color: #fff; background: linear-gradient(135deg, #4a63f0, #7c5cf5);
        box-shadow: 0 4px 14px rgba(20, 20, 40, .35);
        opacity: 0; transform: translateY(-4px); transition: opacity .15s, transform .15s, filter .15s;
      }
      button.on { opacity: 1; transform: none; }
      button:hover { filter: brightness(1.08); }
      button.done { background: #16a368; }
      button.fail { background: #e0484e; }
      svg { width: 15px; height: 15px; flex: none; }
    </style>
    <button type="button" part="b">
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

  function place() {
    if (!target) return;
    const r = target.getBoundingClientRect();
    if (r.width < 160 || r.height < 36 || r.bottom < 0 || r.top > innerHeight) return hide(true);
    const rtl = document.dir === "rtl" || document.documentElement.dir === "rtl";
    const x = rtl ? Math.max(4, r.left + 10) : Math.min(innerWidth - 90, r.right - 86);
    host.style.transform = `translate(${Math.round(x)}px, ${Math.round(Math.max(4, r.top + 10))}px)`;
  }

  function show(el) {
    clearTimeout(hideTimer);
    if (target !== el) {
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
      host.style.display = "none";
      target = null;
    };
    if (now) go();
    else hideTimer = setTimeout(go, 700);
  }

  addEventListener("scroll", place, { passive: true, capture: true });
  addEventListener("resize", place, { passive: true });

  document.addEventListener(
    "mouseover",
    (e) => {
      const el = e.target;
      if (el instanceof HTMLVideoElement || el instanceof HTMLAudioElement) show(el);
      else if (el === host) clearTimeout(hideTimer);
    },
    true
  );
  document.addEventListener(
    "mouseout",
    (e) => {
      if (e.target === target && e.relatedTarget !== host) hide(false);
    },
    true
  );
  host.addEventListener("mouseenter", () => clearTimeout(hideTimer));
  host.addEventListener("mouseleave", () => hide(false));

  function sourcesOf(el) {
    const list = [el.currentSrc, el.src, ...Array.from(el.querySelectorAll("source")).map((s) => s.src)];
    return list.filter(direct);
  }

  async function bestUrl(el) {
    const own = sourcesOf(el)[0];
    if (own) return own;
    // Streamed players hide the file; use the biggest media the page loaded.
    const { media = [] } = (await api.runtime.sendMessage({ type: "media" })) || {};
    const kind = el instanceof HTMLAudioElement ? "audio/" : "video/";
    const pick = media.filter((m) => m.type.startsWith(kind)).sort((a, b) => (b.size || 0) - (a.size || 0))[0];
    return (pick || media[0] || {}).url;
  }

  button.addEventListener("click", async (e) => {
    e.preventDefault();
    e.stopPropagation();
    if (!target) return;
    const el = target;
    const url = await bestUrl(el);
    if (!url) {
      button.className = "on fail";
      label.textContent = t("noDirectLink");
      return;
    }
    const name = (document.title || "").trim();
    const reply = await api.runtime.sendMessage({
      type: "send",
      ask: false,
      items: [{ url, referrer: location.href, fileName: guessName(url, name) }],
    });
    button.className = reply && reply.ok ? "on done" : "on fail";
    label.textContent = reply && reply.ok ? t("sent") : t(reply && reply.missing ? "notInstalled" : "notRunning");
  });

  // A file name from the page title when the link has none worth keeping.
  function guessName(url, title) {
    let last = "";
    try {
      last = decodeURIComponent(new URL(url).pathname.split("/").pop() || "");
    } catch {}
    const ext = (/\.([a-z0-9]{2,4})$/i.exec(last) || [])[1];
    if (ext && last.length > 6 && !/^(video|audio|media|playback|file|index)\./i.test(last)) return null;
    if (!title) return null;
    const clean = title.replace(/[\\/:*?"<>|]+/g, " ").replace(/\s+/g, " ").trim().slice(0, 120);
    return ext ? `${clean}.${ext}` : null;
  }

  // ───── Report direct media links already in the page ─────

  function report() {
    const items = [];
    for (const el of document.querySelectorAll("video, audio")) {
      for (const url of sourcesOf(el)) {
        items.push({
          url,
          type: el instanceof HTMLAudioElement ? "audio/" : "video/",
          size: 0,
          name: decodeURIComponent(url.split(/[?#]/)[0].split("/").pop() || url),
        });
      }
    }
    if (items.length) api.runtime.sendMessage({ type: "page-media", items }).catch(() => {});
  }
  report();
  setTimeout(report, 3000);
})();
