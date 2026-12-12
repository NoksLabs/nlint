#!/usr/bin/env bash
# Downloads rust-analyzer's parser golden tests (crates/parser/test_data) at a pinned commit.
#
# Usage: scripts/fetch-ra-testdata.sh [DEST]   (default: target/ra-test-data)
#        scripts/fetch-ra-testdata.sh --print-commit
#
# rust-analyzer lives in the rust-lang/rust repository as src/tools/rust-analyzer, so the pin is a
# rust-lang/rust commit. Only the test_data directory is fetched (shallow, sparse, blobless).
# The data is not vendored (PLAN.md, decision 3); CI caches DEST keyed by RA_COMMIT.
set -euo pipefail
cd "$(dirname "$0")/.."

RA_COMMIT="8f1368f4836a330b160b483dbf2ee8dcc82e7786"
RA_REPO="https://github.com/rust-lang/rust.git"
RA_PATH="src/tools/rust-analyzer/crates/parser/test_data"

# `--print-commit` prints the pin (used as the CI cache key) and exits.
if [ "${1:-}" = "--print-commit" ]; then
  echo "$RA_COMMIT"
  exit 0
fi

dest="${1:-target/ra-test-data}"
stamp="$dest/.commit"

if [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$RA_COMMIT" ]; then
  echo "ok: $dest is at $RA_COMMIT"
  exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git -C "$work" init -q
git -C "$work" config core.autocrlf false
git -C "$work" remote add origin "$RA_REPO"
printf '/%s/\n' "$RA_PATH" | git -C "$work" sparse-checkout set --no-cone --stdin
git -C "$work" fetch -q --depth 1 --filter=blob:none origin "$RA_COMMIT"
git -C "$work" checkout -q FETCH_HEAD

rm -rf "$dest"
mkdir -p "$(dirname "$dest")"
mv "$work/$RA_PATH" "$dest"
echo "$RA_COMMIT" > "$stamp"
echo "ok: fetched rust-analyzer test_data at $RA_COMMIT into $dest"
