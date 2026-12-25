#!/bin/sh
# Rewrite plugins/index.json from the rule files next to it (run after editing a rule; the
# crazy-diamond-plugins tests check that the index is current).
set -eu
cd "$(dirname "$0")/../plugins"
{
  printf '{\n  "plugins": [\n'
  first=1
  for f in shortlinks.toml github-release.toml pixeldrain.toml pixeldrain-list.toml; do
    [ $first -eq 1 ] || printf ',\n'
    first=0
    printf '    { "file": "%s", "sha256": "%s" }' "$f" "$(sha256sum "$f" | cut -d' ' -f1)"
  done
  printf '\n  ]\n}\n'
} > index.json
