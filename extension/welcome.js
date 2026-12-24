const t = (key) => chrome.i18n.getMessage(key) || key;
const $ = (id) => document.getElementById(id);

document.documentElement.dir = t("@@bidi_dir") === "rtl" ? "rtl" : "ltr";
document.documentElement.lang = chrome.i18n.getUILanguage();
for (const el of document.querySelectorAll("[data-i18n]")) el.textContent = t(el.dataset.i18n);

async function check() {
  const r = await chrome.runtime.sendMessage({ type: "status" }).catch(() => ({ ok: false, missing: true }));
  const badge = $("state");
  const stTxt = $("state-text");
  const body = $("body-text");
  if (r && r.ok) {
    badge.className = "badge ok";
    stTxt.textContent = t("connected");
    body.textContent = t("welcomeConnected");
  } else if (r && (r.reason === "protocol" || r.reason === "old_version")) {
    badge.className = "badge bad";
    stTxt.textContent = t("updateRdm");
    body.textContent = t("welcomeOldBody");
  } else if (r && r.reason === "forbidden") {
    badge.className = "badge bad";
    stTxt.textContent = t("reasonForbidden");
    body.textContent = t("statusFixForbidden");
  } else if (r && (r.missing || r.reason === "missing" || r.reason === "rdm_missing")) {
    badge.className = "badge bad";
    stTxt.textContent = t("notInstalled");
    body.textContent = t("welcomeMissingBody");
  } else {
    badge.className = "badge bad";
    stTxt.textContent = t("notRunning");
    body.textContent = t("statusFixNotRunning");
  }
}

if (chrome.extension?.isAllowedIncognitoAccess) {
  chrome.extension.isAllowedIncognitoAccess((allowed) => {
    if (!allowed) $("incognito-note").hidden = false;
  });
}

$("check").addEventListener("click", check);
$("dont-show").addEventListener("click", async () => {
  await chrome.storage.local.set({ hideWelcome: true });
  window.close();
});

check();

RDMTint.page();
