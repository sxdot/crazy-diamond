# Link plugins

Crazy Diamond has JDownloader 2's two kinds of site plugin:

- **Crawlers** (decrypters) take a folder, album, release or short link and return the links
  behind it. They run when a link is added (Add URL, the clipboard, the browser extension, a
  batch); the links they find open in the batch window, and each is matched again, so a folder of
  file-host pages goes on to that host's plugin.
- **Hosters** take a file host's page. When the link is added they check it (name, size, gone or
  not) for the "Download file" window. Right before the download starts they make the requests
  the page itself makes (forms and hidden fields, session cookies, the host's API) and hand the
  engine the direct link with its cookies and headers. Each start finds a fresh link.

## Rule files

A plugin is a TOML rule file: data, not code. The format is documented at the top of
`crates/crazy-diamond-plugins/src/rule.rs`; the built-in rules are in `plugins/`:

| File | Kind | Site |
|---|---|---|
| `shortlinks.toml` | crawler | tinyurl, is.gd, v.gd, bit.ly, t.co, rb.gy: the target of a short link (or a meta-refresh page) |
| `github-release.toml` | crawler | a GitHub release's files, from GitHub's public REST API |
| `pixeldrain.toml` | hoster | a Pixeldrain file, from its documented public API (an API key is optional) |
| `pixeldrain-list.toml` | crawler | a Pixeldrain list's files |

Why rules rather than a scripting language: a rule can only describe HTTP requests and pull
values out of the answers (regular expressions, CSS selectors, JSON paths, headers). The rule
engine sends every request through the app's own client (its proxy and user agent, `http` and
`https` only, answers capped at 8 MiB, at most 32 steps), the `regex` crate runs in linear time,
and nothing in a rule can read or write files or start a program. That makes rules safe to
update from the network, simple to review, and easy to fix when a site changes: most fixes are a
new selector. The `Plugin` trait in `src/lib.rs` is the seam for anything rules cannot express:
a plugin compiled into the app, or a later WebAssembly adapter with the same host functions.

## Where plugins come from

1. `<data>/plugins/*.toml`: the user's own rules. They always win over a plugin with the same id.
2. `<data>/plugins/updates/*.toml`: rules fetched from the update address (Settings › Plugins).
   The index (`plugins/index.json` in this repository by default) lists each file with its
   SHA-256; a file is saved only when its checksum matches and it loads as a rule.
3. The rules built into the app. Between 2 and 3 the higher `version` wins.

After editing a built-in rule, run `scripts/plugin-index.sh`; a test checks the index.

## Sessions, accounts and captchas

- One cookie jar is shared by every plugin for as long as the app runs, by domain as a browser
  keeps them, so an account signed in or a captcha solved for one file serves the rest.
- Settings › Plugins › *Plugins and accounts…* keeps the user's own accounts (user name and
  password, or an API key) and browser cookies (a `Cookie` header or a `cookies.txt` export) per
  host, in `<data>/plugins/settings.json`. That file is plain text, not the system keyring: keep
  the data folder to yourself. A rule's `[login]` steps sign in once per session; a
  rule's `auth = true` sends the account as HTTP Basic credentials.
- A captcha is shown to the user as the site sent it (a window with the picture); the plugin goes
  on with the answer. There is no automatic solving, no solving service, no OCR and no evasion of
  bot detection.

## Waits and limits

- A timer the server enforces is slept in the background (`sleep_var`), shown in the download's
  row; a timer only the page's JavaScript runs needs no step at all.
- A host's cooldown (`cooldown`, or a wait over five minutes) holds that host's downloads as
  queued until it passes; other hosts go on.
- `[limits]`: `max_concurrent_downloads` per host (the queue holds the rest as queued),
  `min_interval_ms` between requests, `max_connections` per download.

## Tests

`cargo test -p crazy-diamond-plugins` runs the built-in rules and the engine (forms, cookies,
captcha, waits, login, cooldown, updates) against recorded answers in
`crates/crazy-diamond-plugins/tests/fixtures`; nothing reaches the network.
