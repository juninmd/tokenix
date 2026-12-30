#!/usr/bin/env bash
# Redraws the dashboard images of the README in .github/prints from the real TUI.
# The index, the hook log and the filters live in a throwaway TOKENIX_HOME, so nothing
# from this machine reaches an image. The PNGs need Chrome or Chromium
# (CHROME_PATH) and the DejaVu Sans Mono font.
#
#   ./scripts/readme-prints.sh
set -euo pipefail
cd "$(dirname "$0")/.."

work="$(mktemp -d /tmp/readme-prints.XXXX)"
export TOKENIX_HOME="$work/home" TOKENIX_NO_TUI=1
trap 'rm -rf "$work"' EXIT
chrome="${CHROME_PATH:-$(command -v chromium google-chrome chrome | head -1)}"

cargo build --all-features --locked --quiet
bin="$(realpath "${CARGO_TARGET_DIR:-target}/debug/tokenix")"
tests="$(cargo test --all-features --locked --bin tokenix --no-run 2>&1 | sed -n 's/.*Executable.*(\(.*\))$/\1/p')"
tests="$(realpath "$tests")"

# A clean clone at the last feature or fix, so Blast has something to show.
git clone --quiet . "$work/tokenix"
git -C "$work/tokenix" checkout --quiet "$(git log -1 --format=%H --grep='^feat' --grep='^fix' HEAD -- src)"
pushd "$work/tokenix" >/dev/null
"$bin" index . >/dev/null

# Real commands through the real pipeline: this is what the Gain tab adds up. Diffs stay
# small: one large enough to become an outline would inflate the savings shown.
for cmd in "git status" "git log -20" "git log -5 --stat" "git diff HEAD~1 -- src" "git show HEAD --stat" \
  "cargo test --locked --bin tokenix" "cargo tree" "cargo metadata --format-version 1 --no-deps" "ls -la src" "git log -20" "git branch -a"; do
  "$bin" run "$cmd" >/dev/null 2>&1 || true
done
# Stats and Doctor read the agents of this home, so give them a fresh one, already set up.
# Antigravity is left out: its installer needs its own CLI.
for agent in claude-code codex copilot opencode; do
  HOME="$work/home" "$bin" install-hook --tool "$agent" >/dev/null
done
mkdir -p "$work/home/.local/bin"
HOME="$work/home" PATH="$work/home/.local/bin:$PATH" "$tests" render_docs_svg --ignored --quiet
popd >/dev/null
cp "$work"/tokenix/.github/prints/*.svg .github/prints/

# One fixed font: the cell width above is tuned to it, and a wider one breaks the boxes.
for svg in .github/prints/*.svg; do
  page="$work/$(basename "$svg")"
  sed 's/font-family="[^"]*"/font-family="DejaVu Sans Mono"/' "$svg" >"$page"
  size="$(sed -n '1s/.* width="\([0-9]*\).* height="\([0-9]*\).*/\1,\2/p' "$svg")"
  "$chrome" --headless --no-sandbox --hide-scrollbars --force-device-scale-factor=2 \
    --window-size="$size" --screenshot="$PWD/${svg%.svg}.png" "file://$page" 2>/dev/null
done
