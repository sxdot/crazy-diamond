Recorded answers for the plugin tests; the tests never reach the network.

- `github-release-ripgrep-14.1.1.json`: `GET https://api.github.com/repos/BurntSushi/ripgrep/releases/tags/14.1.1`, recorded 2026-12-25 and cut to its first three assets.
- `pixeldrain-not-found.json`: what `GET https://pixeldrain.com/api/file/<unknown id>/info` and `/api/list/<unknown id>` answered (HTTP 404) on 2026-12-25.
- `pixeldrain-file-info.json`, `pixeldrain-list.json`: answers in the shape the Pixeldrain API documents for `/api/file/{id}/info` and `/api/list/{id}`, for made-up ids.
- The tinyurl test uses the status and `Location` header `HEAD https://tinyurl.com/2p8a7c6k` answered on 2026-12-25 (HTTP 308).
