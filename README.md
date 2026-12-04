# RDM: Rust Download Manager

A fast, tiny download manager for Windows, written in Rust, to replace Internet Download Manager (IDM). It has only the features people really use, a browser extension that downloads anything in one click, and a much better UI/UX than IDM.

## For the agent that reads this

Build RDM from zero in this repo.

1. **App (Windows, Rust).** Very fast start, low RAM, installer under 5 MB. Native UI, no Electron or web view.
2. **Downloads.** Multi-connection segmented downloads, pause/resume (also after a restart), retry on network errors, queue, speed limit, schedule, system/HTTP/SOCKS proxy, sort into folders by file type, checksum check.
3. **Browser extension (Chrome, Edge, Firefox).** Catches normal downloads and video/audio links on a page and hands them to the app in one click (native messaging). Easier than IDM's.
4. **Only the needed features.** No ads, no licence nags, no extra windows. Every screen simpler and nicer than IDM's.
5. **Languages.** Persian (right-to-left) and English.

Before you write code, write the plan and the UI design and get the owner's OK on the design. The download engine can be built and tested at once.
