const api = globalThis.browser ?? globalThis.chrome;
const t = (key, sub) => api.i18n.getMessage(key, sub) || key;

document.documentElement.dir = t("@@bidi_dir") === "rtl" ? "rtl" : "ltr";
document.documentElement.lang = api.i18n.getUILanguage();
for (const el of document.querySelectorAll("[data-i18n]")) el.textContent = t(el.dataset.i18n);

const persian = api.i18n.getUILanguage().startsWith("fa");
function size(bytes) {
  if (!bytes) return "";
  const units = persian ? ["بایت", "کیلوبایت", "مگابایت", "گیگابایت"] : ["B", "KB", "MB", "GB"];
  let v = bytes, u = 0;
  while (v >= 1000 && u < 3) { v /= 1024; u++; }
  const n = u ? v.toFixed(v >= 100 ? 0 : 1).replace(/\.0$/, "") : String(Math.round(v));
  return `${persian ? n.replace(/\d/g, (d) => "۰۱۲۳۴۵۶۷۸۹"[d]).replace(".", "٫") : n} ${units[u]}`;
}

async function status() {
  const el = document.getElementById("status");
  const text = document.getElementById("status-text");
  const r = (await api.runtime.sendMessage({ type: "status" })) || {};
  el.className = "status " + (r.ok ? "ok" : "bad");
  text.textContent = r.ok ? t("connected") : r.missing ? t("notInstalled") : t("notRunning");
}

async function media() {
  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  const { media = [] } = (await api.runtime.sendMessage({ type: "media", tabId: tab && tab.id })) || {};
  const list = document.getElementById("media");
  document.getElementById("media-empty").hidden = media.length > 0;
  list.replaceChildren(
    ...media.map((m) => {
      const li = document.createElement("li");
      const name = document.createElement("span");
      name.className = "name";
      const b = document.createElement("b");
      b.textContent = m.name;
      b.title = m.url;
      const small = document.createElement("small");
      small.textContent = [m.type.replace(/\/$/, ""), size(m.size)].filter(Boolean).join(" · ");
      name.append(b, small);
      const go = document.createElement("button");
      go.textContent = t("download");
      go.addEventListener("click", async () => {
        const r = await api.runtime.sendMessage({ type: "send", ask: false, items: [{ url: m.url, referrer: tab && tab.url }] });
        go.textContent = r && r.ok ? t("sent") : t("failed");
        go.className = r && r.ok ? "sent" : "";
      });
      li.append(name, go);
      return li;
    })
  );
}

const box = document.getElementById("catch");
api.storage.local.get({ catchDownloads: true }).then((s) => (box.checked = s.catchDownloads));
box.addEventListener("change", () => api.storage.local.set({ catchDownloads: box.checked }));

document.getElementById("open").addEventListener("click", async () => {
  await api.runtime.sendMessage({ type: "show" });
  window.close();
});

status();
media();
