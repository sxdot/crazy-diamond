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

**Crazy Diamond is ready for your everyday downloads.** Paste a link and watch it fly, or let your browser
hand files over for you. Here is what you get:

- **Fast, dependable downloads.** Up to 32 connections per file, pause and resume, live speed graphs, and
  downloads that pick up where they left off.
- **Video and music.** Choose the quality you want, grab whole playlists, or save just the audio (yt-dlp).
- **Torrents.** Pick the files you want before you start, then watch pieces and peers live.
- **Site plugins.** Paste a folder, album, release or short link and get the files behind it; paste a
  file host's page and Crazy Diamond downloads the file itself, with your own account if you have one.
  [More below](#site-plugins).
- **Many files at once.** Paste a list of links, use a numbered pattern, or let the website grabber find
  every file on a site.
- **Peek inside ZIPs** before downloading, and take only the files you need.
- **Automatic extraction** of zip, 7z, rar, tar, cab and iso archives when they finish.
- **Queues and schedules.** Download overnight, wake the computer, and have it sleep or shut down when done.
- **Media tools.** Convert or shrink videos, songs and pictures, or pack files into a ZIP.
- **Hugging Face models.** Search, pick files and download from inside the app.
- **The little things.** Categories, search, statistics, a speed limiter, clipboard links, sounds,
  notifications, a tray icon and a mini window.

The project is young and growing quickly, so ideas and bug reports are very welcome:
[open an issue](https://github.com/sxdot/crazy-diamond/issues) and help shape what comes next.

## Site plugins

Many links don't point at a file. A file host's page shows a download button, a cloud folder or a GitHub
release lists many files, and a short link hides where it goes. A plain download manager can only save
the web page. Site plugins teach Crazy Diamond what that page means, as JDownloader does:

- **Folder plugins** turn a folder, album, release or short link into the files behind it. They open in
  the batch window, so you pick which ones to download.
- **File host plugins** open the host's page right before the download starts and do what the page would:
  read the download link, fill in the form, wait out the timer, and send your sign-in. Each start gets a
  fresh link, so downloads that wait in a queue for hours still work.

Why it helps:

- **Copy a link and you're done.** Plugins work for the clipboard, the browser extension, *Add URL* and
  batches, with no extra step.
- **Your own accounts.** Add your account, API key or browser cookies for a host in **Settings › Plugins ›
  Plugins and accounts**. Sign-in happens once and serves every link from that host.
- **Kind to the sites.** A plugin can set how many downloads a host allows at once and how long to wait
  between requests. The queue keeps to that and holds a host's downloads while it asks you to wait.
- **You stay in charge.** When a host asks for a captcha, Crazy Diamond shows you the picture and you type
  the answer. Nothing solves captchas or gets around a site's bot checks for you.
- **Safe to update.** A plugin is a short rule file, not a program. It can only make web requests through
  the app (with its proxy settings) and read the answers. It can't touch your files or start anything.
  New and fixed plugins arrive from this repository without a new release, each checked against its
  SHA-256.
- **Write your own.** Put a `.toml` rule file in the plugins folder (**Settings › Plugins › Open the
  plugins folder**). Yours always win over a built-in plugin with the same id.

Built in: short links (tinyurl, is.gd, bit.ly, t.co and more), GitHub releases, and Pixeldrain files and
lists. The rule format and how plugins work are in [docs/crazy-diamond/plugins.md](docs/crazy-diamond/plugins.md).

## Screenshots

![The download list with several downloads in progress, categories and queues](docs/crazy-diamond/downloads.png)

| Connections and speed, live | Look inside a ZIP before downloading |
|---|---|
| ![Details window with the connections bar and speed graph](docs/crazy-diamond/details.png) | ![Download file window listing the files inside a ZIP](docs/crazy-diamond/download-file.png) |

| Pick a video quality | Choose files from a torrent |
|---|---|
| ![Video window with a list of qualities](docs/crazy-diamond/video.png) | ![Torrent window with a list of files to pick from](docs/crazy-diamond/torrent.png) |

| Website grabber | Media tools |
|---|---|
| ![Website grabber with the files found on a site](docs/crazy-diamond/grabber.png) | ![Media tools page with a finished conversion](docs/crazy-diamond/media-tools.png) |

| Hugging Face models | Statistics |
|---|---|
| ![Hugging Face window with a model's files](docs/crazy-diamond/hugging-face.png) | ![Statistics page with a chart of the last 30 days](docs/crazy-diamond/statistics.png) |

| Queues and schedules | Settings |
|---|---|
| ![Queues page with scheduled queues](docs/crazy-diamond/queues.png) | ![Settings page](docs/crazy-diamond/settings.png) |

## Layout

| Crate | What it is |
|---|---|
| `crates/crazy-diamond` | The native Slint front end (binary `crazy-diamond`) |
| `crates/crazy-diamond-plugins` | Site plugins: the rule engine, cookies and sessions, updates |
| `plugins/` | The built-in plugin rule files and their update index |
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

The [Crazy Diamond extension](https://github.com/sxdot/crazy-diamond-extension) for Firefox and Chromium browsers sends downloads, videos and links to the
app, and can start the app when it isn't running. It is JavaScript by necessity, so it is a separate
project. Use **Settings › Browser › Connect browsers** once to link your browsers to the app.

Prism's own extension works with Prism only.

## Credits and license

Crazy Diamond is a fork of Prism Download Manager by Jan Sechovec and the Prism contributors, MIT licensed
(see [LICENSE](LICENSE)). The Rust crates are synced from upstream regularly.
