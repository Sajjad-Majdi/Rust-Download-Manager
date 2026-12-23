# RDM: Rust Download Manager

A fast, tiny download manager for Windows with a browser extension. The setup is about 2 MB. No ads, no web view, no Electron: plain Win32 and Direct2D.

![RDM](docs/rdm-dark.png)

**[Download the setup](https://github.com/Sajjad-Majdi/Rust-Download-Manager/releases/latest)** (Windows 10 or 11, 64-bit, no admin rights needed). The setup is not signed, so Windows SmartScreen can ask before it starts.

## What it does

- **Fast downloads.** Up to 32 connections per file. When one finishes its part, it takes half of the biggest part left. Downloads go on after a restart, a crash or a lost network.
- **Queues as tabs.** Each queue has its own number of downloads at once, speed limit, daily hours and an action at the end. Rows keep their place while they start, stop or fail.
- **Video and audio from pages.** A button stands on the video. One click shows the qualities with their size. HLS and DASH streams are saved as one file.
- **Several links at once.** Mark links on a page and download them together.
- **Also:** folders by file type, checksums, speed limits, a proxy (Windows settings, HTTP or SOCKS5).
- **English and Persian**, light and dark.

## Browser extension (Chrome and Edge)

The setup copies the extension to `%LOCALAPPDATA%\Programs\RDM\extension`. In RDM, open **Settings > Browser** and follow the steps there:

1. Open `chrome://extensions` or `edge://extensions` and switch on **Developer mode**.
2. Press **Load unpacked** and choose the folder `extension\chrome` or `extension\edge`.

Downloads that start in the browser then go to RDM. If RDM cannot take one, the browser keeps it. A video button that you do not want on a site can be switched off in the panel of the extension.

For YouTube and similar sites RDM uses [yt-dlp](https://github.com/yt-dlp/yt-dlp), which it downloads only after you agree. Download only what you have the right to download.

## Command line and AI agents

`rdm` talks to the same engine as the app. Add `--json` to any command to get one JSON line back.

```
rdm add https://example.com/file.zip --wait
rdm list --state downloading
rdm queue add Night
rdm help
```

**Settings > Agents** has a ready prompt that teaches an AI agent to send every download through RDM.

Exit codes: `0` ok, `1` a download failed or another error, `2` bad command line, `3` no such download, `4` timed out, `5` RDM unreachable, `6` refused.

## Build

Needs Rust 1.88 or newer (target `x86_64-pc-windows-gnu`), Node.js and NSIS.

```sh
node extension/build.js
cargo build --release -p rdm-app -p rdm-host -p rdm-cli
cargo test
node extension/test.js
```

`installer/build.sh` cross-builds everything on Linux and packs the setup.

| Path | What |
| --- | --- |
| `crates/rdm-core` | Download engine |
| `crates/rdm-app` | The Windows app |
| `crates/rdm-control`, `crates/rdm-ipc` | How the app, the extension and the command line talk to the engine |
| `crates/rdm-host` | Bridge between the browser and the app |
| `crates/rdm-cli` | The `rdm` command |
| `extension` | Browser extension (Manifest V3) |
| `installer` | Setup script |

Persian text uses the [Vazirmatn](https://github.com/rastikerdar/vazirmatn) font (SIL Open Font License 1.1).
