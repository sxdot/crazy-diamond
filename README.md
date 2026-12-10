<p align="center"><img src="docs/crazy-diamond/banner.png" alt="Crazy Diamond: a native download manager for Linux and Windows" width="100%"></p>

**A native Linux and Windows fork of [Prism Download Manager](https://github.com/FortoGraphy/prism-download-manager), with no JavaScript or React.**

Upstream Prism has a fast Rust download engine behind a Tauri + React web view. Crazy Diamond keeps all
of that Rust (engine, core, video, torrent, browser bridge) and replaces the web front end with a native
[Slint](https://slint.dev) UI. On Linux it uses Slint's Qt backend, so it looks and feels at home on KDE
Plasma and other Linux desktops; on Windows it uses Slint's own renderer, so no Qt is needed.

- **Linux and Windows.** Both are built on every push by GitHub Actions. No macOS builds are planned.
- **No JavaScript, TypeScript, React, Node or web view** anywhere in this repository.
- **Same engine as upstream:** multi-connection segmented downloads with work stealing, crash-safe resume,
  queues and scheduler, categories, site grabber, yt-dlp/ffmpeg video, torrents (librqbit), HLS/DASH, FTP.

> Status: early, but usable. Working so far: the download list with live progress, the
> "Download file" dialog (name, folder, login), a details window (connection segments and speed
> graph), the video picker (yt-dlp qualities, playlists), queues, the main settings, browser
> capture through the upstream extension, a tray icon and desktop notifications.

## Screenshots

![The download list with a download in progress](docs/crazy-diamond/downloads.png)

| Download file dialog | Details window |
|---|---|
| ![Download file dialog with the file name and folder](docs/crazy-diamond/download-dialog.png) | ![Details window with connections bar and speed graph](docs/crazy-diamond/details.png) |

| Queues | Settings |
|---|---|
| ![Queues page](docs/crazy-diamond/queues.png) | ![Settings page](docs/crazy-diamond/settings.png) |

## Layout

| Crate | What it is |
|---|---|
| `crates/crazy-diamond` | The native Slint front end (binary `crazy-diamond`) |
| `crates/prism-engine` | Segmented download engine (from upstream) |
| `crates/prism-core` | Application core: database, queues, scheduler, grabber, IPC (from upstream) |
| `crates/prism-video` | yt-dlp / ffmpeg video downloads and media tools (from upstream) |
| `crates/prism-torrent` | Torrent support (from upstream) |
| `crates/prism-native-host` | Browser native-messaging host (from upstream) |
| `crates/prism-testserver` | Local HTTP test server for tests and benchmarks (from upstream) |

## Building

Needs Rust 1.88+ and Qt 6 development packages (`qt6-base` on Arch, `qt6-base-dev` on Debian/Ubuntu).

```bash
cargo build --release -p crazy-diamond
./target/release/crazy-diamond
```

Or in a container, using `packaging/container/Containerfile`.

On Windows, only Rust (MSVC toolchain) is needed:

```powershell
cargo build --release -p crazy-diamond -p prism-native-host
.\target\release\crazy-diamond.exe
```

Keep `prism-native-host.exe` next to `crazy-diamond.exe`: it is the bridge to the browser extension.

## Browser integration

The browser extension is JavaScript by necessity and is not part of this repository. The upstream
extension works with this app through `prism-native-host` once the native front end handles capture
requests.

## Credits and license

Crazy Diamond is a fork of Prism Download Manager by Jan Sechovec and the Prism contributors, MIT licensed
(see [LICENSE](LICENSE)). The Rust crates are synced from upstream regularly.
