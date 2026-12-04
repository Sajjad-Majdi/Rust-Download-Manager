# RDM: Rust Download Manager

A fast, tiny download manager for Windows, written in Rust, to replace Internet Download Manager (IDM). It has only the features people really use, a browser extension that downloads anything in one click, and a much better UI/UX than IDM.

<p>
  <img src="docs/screenshots/list-en-light.png" width="49%" alt="RDM, English, light">
  <img src="docs/screenshots/list-fa-dark.png" width="49%" alt="RDM, Persian, dark">
</p>

## What it does

- **Fast downloads.** Up to 32 connections per file (8 by default); when one finishes its part it takes half of the biggest part left. Pause and resume, also after a restart or a crash. Retries by itself when the network drops.
- **One window, no clutter.** Paste a link in the top bar (or copy one: RDM offers it when you come back), press Enter, done. Click a download to see its parts, link, folder, speed limit and checksum.
- **Later.** Put downloads on the *Later* list and RDM starts them at the time you pick (for example at night), on the days you pick, and can stop again in the morning.
- **Speed limit** for everything (bottom bar) or for one file.
- **Proxy:** Windows settings, none, HTTP or SOCKS5.
- **Folders by type:** videos, music, documents, archives, programs and pictures each go to their own folder (can be turned off).
- **Checksum:** paste a SHA-256, SHA-512, SHA-1 or MD5 and RDM checks the file when it finishes.
- **Persian and English**, right-to-left done properly, Persian digits and dates. Light and dark follow Windows.
- **Small:** the installer is about 4.3 MB, the app starts in a blink and uses little memory. Native UI (Slint), no Electron, no web view, no ads.

<p>
  <img src="docs/screenshots/expanded-en.png" width="49%" alt="A download opened">
  <img src="docs/screenshots/add-fa.png" width="49%" alt="Adding a download, Persian">
</p>

## Browser extension (Chrome, Edge, Firefox)

- Downloads you start in the browser go to RDM instead (turn it off in the extension popup). If RDM can't take one, the browser keeps it.
- Hover a video or audio player: an **RDM** button appears. One click and it downloads.
- The toolbar button lists the videos and songs the page played. Right-click any link: **Download with RDM**.
- Cookies, referrer and user agent go with the link, so downloads that need a login work too.

The installer copies the extension to `%LOCALAPPDATA%\Programs\RDM\extension` and registers the bridge (`rdm-host.exe`) for Chrome, Edge, Brave, Chromium and Firefox. Settings → *Get the extension* opens that folder.

- **Chrome / Edge / Brave:** open `chrome://extensions` (`edge://extensions`), turn on *Developer mode*, *Load unpacked*, choose the `extension` folder. Its ID is fixed (`ohhfgkpjbdjmpbblkhaakdghjijhiibj`), so the bridge accepts it.
- **Firefox (128+):** `about:debugging` → *This Firefox* → *Load Temporary Add-on* → `extension\manifest.json`. To keep it after a restart, the add-on must be signed on addons.mozilla.org (ID `rdm@rdm-app.org`).

## Build

Needs Rust 1.88 or newer.

```sh
cargo build --release -p rdm-app -p rdm-host   # the app and the browser bridge
cargo test                                      # engine, IPC and bridge tests
cargo run -p rdm-cli -- get <url>               # command-line downloader (same engine)
```

Windows installer, cross-built on Linux (needs `mingw-w64` and `nsis`):

```sh
rustup target add x86_64-pc-windows-gnu
installer/build.sh        # -> target/RDM-Setup-<version>.exe, fails if it is 5 MB or more
```

On Windows with NSIS installed: build for `x86_64-pc-windows-msvc`, then
`makensis -DBIN=..\target\x86_64-pc-windows-msvc\release installer\rdm.nsi`.

The installer is per-user (no admin prompt) and installs to `%LOCALAPPDATA%\Programs\RDM`. Downloads, history and settings live in `%LOCALAPPDATA%\RDM` and stay there after uninstalling.

`cargo run -p rdm-app --features screenshots -- --screenshots <dir>` renders every screen (English and Persian, light and dark) to PNG files without a display.

## Layout

| Path | What |
| --- | --- |
| `crates/rdm-core` | Download engine: segmented downloads, resume, retries, queue, schedule, limits, proxy, checksums |
| `crates/rdm-app` | The Windows app (Slint UI in `ui/`) |
| `crates/rdm-ipc` | How the app, the bridge and a second copy of the app talk (named pipe) |
| `crates/rdm-host` | Native-messaging bridge between the browser extension and the app |
| `crates/rdm-cli` | `rdm` command-line tool |
| `extension` | Browser extension (Manifest V3) |
| `installer` | NSIS installer script |

## Credits

<a href="https://slint.dev"><img src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png" height="48" alt="Made with Slint"></a>

The UI is built with [Slint](https://slint.dev) under its royalty-free license. Persian text uses the [Vazirmatn](https://github.com/rastikerdar/vazirmatn) font (SIL Open Font License 1.1).

## For the agent that reads this

Build RDM from zero in this repo.

1. **App (Windows, Rust).** Very fast start, low RAM, installer under 5 MB. Native UI, no Electron or web view.
2. **Downloads.** Multi-connection segmented downloads, pause/resume (also after a restart), retry on network errors, queue, speed limit, schedule, system/HTTP/SOCKS proxy, sort into folders by file type, checksum check.
3. **Browser extension (Chrome, Edge, Firefox).** Catches normal downloads and video/audio links on a page and hands them to the app in one click (native messaging). Easier than IDM's.
4. **Only the needed features.** No ads, no licence nags, no extra windows. Every screen simpler and nicer than IDM's.
5. **Languages.** Persian (right-to-left) and English.
6. **Design.** RDM must have the best UI/UX of any download manager ever made, and better than any app the user has seen. Unleash your creativity: do not copy IDM or any other tool; invent the cleanest, most beautiful and most effortless way to download things. Every screen, animation and interaction should feel delightful.

Before you write code, write the plan and the UI design and get the owner's OK on the design. The download engine can be built and tested at once.
