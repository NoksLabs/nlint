#!/usr/bin/env bash
# Fails if Cargo.toml declares any dependency or Cargo.lock lists a package other than nlint.
set -euo pipefail
cd "$(dirname "$0")/.."

status=0

# Any entry inside a dependency table ([dependencies], [dev-dependencies], [build-dependencies],
# [target.'...'.dependencies], [workspace.dependencies], [dependencies.foo], ...) or a dotted
# key such as `dependencies.foo = ...` is an error. CRs are stripped for Windows checkouts.
toml_hits=$(awk '
  { sub(/\r$/, "") }
  /^[ \t]*\[/ {
    header = $0
    in_deps = (header ~ /dependencies/)
    if (header ~ /dependencies[ \t]*\.[^]]/ || header ~ /dependencies\.[^]]*\]/) print NR": "$0
    next
  }
  /^[ \t]*(#|$)/ { next }
  in_deps { print NR": "$0; next }
  /^[ \t]*[A-Za-z0-9_.\x27"-]*dependencies[ \t]*[.=]/ { print NR": "$0 }
' Cargo.toml)
if [ -n "$toml_hits" ]; then
  echo "error: Cargo.toml declares dependencies:" >&2
  echo "$toml_hits" >&2
  status=1
fi

if [ ! -f Cargo.lock ]; then
  echo "error: Cargo.lock is missing" >&2
  status=1
else
  lock_hits=$(tr -d '\r' < Cargo.lock | awk -F'"' '/^name = / && $2 != "nlint" { print $2 }')
  if [ -n "$lock_hits" ]; then
    echo "error: Cargo.lock lists packages other than nlint:" >&2
    echo "$lock_hits" >&2
    status=1
  fi
fi

if [ "$status" -eq 0 ]; then
  echo "ok: no dependencies"
fi
exit "$status"
