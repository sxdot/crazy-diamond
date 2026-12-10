# Prism Native

**A native Linux fork of [Prism Download Manager](https://github.com/FortoGraphy/prism-download-manager), with no JavaScript or React.**

Upstream Prism has a fast Rust download engine behind a Tauri + React web view. Prism Native keeps all
of that Rust (engine, core, video, torrent, browser bridge) and replaces the web front end with a native
[Slint](https://slint.dev) UI using its Qt backend, so it looks and feels at home on KDE Plasma and other
Linux desktops.

- **Linux only.** No Windows or macOS builds are planned.
- **No JavaScript, TypeScript, React, Node or web view** anywhere in this repository.
- **Same engine as upstream:** multi-connection segmented downloads with work stealing, crash-safe resume,
  queues and scheduler, categories, site grabber, yt-dlp/ffmpeg video, torrents (librqbit), HLS/DASH, FTP.

> Status: early. `crates/prism-slint` currently opens a main window listing your downloads with
> pause/resume all. The rest of the UI is being rebuilt.

## Layout

| Crate | What it is |
|---|---|
| `crates/prism-slint` | The native Slint front end (binary `prism-native`) |
| `crates/prism-engine` | Segmented download engine (from upstream) |
| `crates/prism-core` | Application core: database, queues, scheduler, grabber, IPC (from upstream) |
| `crates/prism-video` | yt-dlp / ffmpeg video downloads and media tools (from upstream) |
| `crates/prism-torrent` | Torrent support (from upstream) |
| `crates/prism-native-host` | Browser native-messaging host (from upstream) |
| `crates/prism-testserver` | Local HTTP test server for tests and benchmarks (from upstream) |

## Building

Needs Rust 1.88+ and Qt 6 development packages (`qt6-base` on Arch, `qt6-base-dev` on Debian/Ubuntu).

```bash
cargo build --release -p prism-slint
./target/release/prism-native
```

Or in a container, using `packaging/container/Containerfile`.

## Browser integration

The browser extension is JavaScript by necessity and is not part of this repository. The upstream
extension works with this app through `prism-native-host` once the native front end handles capture
requests.

## Credits and license

Prism Native is a fork of Prism Download Manager by Jan Sechovec and the Prism contributors, MIT licensed
(see [LICENSE](LICENSE)). The Rust crates are synced from upstream regularly.
