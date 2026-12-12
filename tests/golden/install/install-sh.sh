#!/bin/sh
# End-to-end golden test for install.sh and `nlint upgrade`.
#
#   sh tests/golden/install/install-sh.sh BINARY [--bless]
#
# Builds fake releases from BINARY (an nlint build for this machine) in a temporary directory,
# serves them with `python3 -m http.server` on a free loopback port, and runs install.sh and
# `nlint upgrade` against them through NLINT_DOWNLOAD_BASE: a good release, a corrupted binary,
# a SHA256SUMS without the entry, a missing asset, a binary that does not run and bad settings. The transcript, with paths,
# ports, hashes and the version masked, must equal tests/golden/install/install-sh.out.
# Needs curl, python3 and sha256sum or shasum.

set -eu

bin=${1:?usage: install-sh.sh BINARY [--bless]}
bless=${2:-}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd -P)
expected="$here/install-sh.out"

work=$(mktemp -d 2>/dev/null || mktemp -d -t nlint-install-test)
work=$(cd "$work" && pwd -P)
server_pid=
cleanup() {
    if [ -n "$server_pid" ]; then kill "$server_pid" 2>/dev/null || true; fi
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

if command -v sha256sum >/dev/null 2>&1; then
    sha() { sha256sum "$@"; }
else
    sha() { shasum -a 256 "$@"; }
fi

# The asset name install.sh picks on this machine.
case "$(uname -s)" in
    Darwin) os=apple-darwin ;;
    Linux) os=unknown-linux-musl ;;
    *) echo "install-sh.sh: unsupported OS" >&2; exit 2 ;;
esac
case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    arm64 | aarch64) arch=aarch64 ;;
    *) echo "install-sh.sh: unsupported CPU" >&2; exit 2 ;;
esac
if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
    arch=aarch64
fi
asset="nlint-$arch-$os"

# Releases: good, bad (binary corrupted after hashing), nosum (no entry), empty (SHA256SUMS only),
# broken (a correctly hashed binary that fails to run).
srv="$work/srv"
mkdir -p "$srv/good" "$srv/bad" "$srv/nosum" "$srv/empty" "$srv/broken"
cp "$bin" "$srv/good/$asset"
(cd "$srv/good" && sha "$asset" >SHA256SUMS)
cp "$srv/good/$asset" "$srv/good/SHA256SUMS" "$srv/bad/"
printf 'corrupted' >>"$srv/bad/$asset"
cp "$bin" "$srv/nosum/$asset"
(cd "$srv/nosum" && sha "$asset" | sed 's/  nlint-/  other-/' >SHA256SUMS)
cp "$srv/good/SHA256SUMS" "$srv/empty/"
printf '#!/bin/sh\nexit 1\n' >"$srv/broken/$asset"
(cd "$srv/broken" && sha "$asset" >SHA256SUMS)

python3 -I -u -m http.server 0 --bind 127.0.0.1 --directory "$srv" >"$work/server.log" 2>&1 &
server_pid=$!
port=
i=0
while [ -z "$port" ] && [ $i -lt 600 ] && kill -0 "$server_pid" 2>/dev/null; do
    port=$(sed -n 's/.*port \([0-9][0-9]*\).*/\1/p' "$work/server.log" | head -n 1)
    [ -n "$port" ] || sleep 0.1
    i=$((i + 1))
done
[ -n "$port" ] || { echo "install-sh.sh: the HTTP server did not start" >&2; cat "$work/server.log" >&2; exit 2; }
base="http://127.0.0.1:$port"

out="$work/transcript"
: >"$out"

# step TITLE COMMAND...: runs COMMAND with a clean environment and records its output and status.
step() {
    printf '$ %s\n' "$1" >>"$out"
    shift
    status=0
    env -u NLINT_VERSION -u NLINT_INSTALL_DIR -u NLINT_DOWNLOAD_BASE -u XDG_BIN_HOME \
        -u GH_TOKEN -u GITHUB_TOKEN PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="$work/home" \
        "$@" >>"$out" 2>&1 || status=$?
    printf 'exit: %s\n' "$status" >>"$out"
}

listing() {
    printf '$ ls %s\n' "$1" >>"$out"
    if [ -d "$work/$1" ]; then
        (cd "$work/$1" && ls -A | sed 's/^/  /') >>"$out"
    else
        printf '  (no such directory)\n' >>"$out"
    fi
}

install="$root/install.sh"
# INSTALL_SH_SHELL picks the shell that runs install.sh (for example dash, the strictest POSIX sh).
shell=${INSTALL_SH_SHELL:-sh}
step "install latest into NLINT_INSTALL_DIR" \
    NLINT_DOWNLOAD_BASE="$base/good" NLINT_INSTALL_DIR="$work/a" $shell "$install"
step "installed --version" "$work/a/nlint" --version
step "check on a tiny project" sh -c "cd '$here/project' && '$work/a/nlint' check"
step "reinstall v1.2.3 by argument with the dir already on PATH" \
    NLINT_DOWNLOAD_BASE="$base/good/" NLINT_INSTALL_DIR="$work/a" PATH="$work/a:/usr/bin:/bin" $shell "$install" v1.2.3
step "XDG_BIN_HOME" NLINT_DOWNLOAD_BASE="$base/good" XDG_BIN_HOME="$work/xdg" $shell "$install"
step "default ~/.local/bin" NLINT_DOWNLOAD_BASE="$base/good" NLINT_VERSION=0.9.0 $shell "$install"
listing home/.local/bin
step "corrupted binary is refused" NLINT_DOWNLOAD_BASE="$base/bad" NLINT_INSTALL_DIR="$work/b" $shell "$install"
listing b
step "SHA256SUMS without the entry is refused" \
    NLINT_DOWNLOAD_BASE="$base/nosum" NLINT_INSTALL_DIR="$work/b" $shell "$install"
step "missing asset" NLINT_DOWNLOAD_BASE="$base/empty" NLINT_INSTALL_DIR="$work/b" $shell "$install"
listing b
step "a binary that does not run is refused and the old one is kept" \
    NLINT_DOWNLOAD_BASE="$base/broken" NLINT_INSTALL_DIR="$work/a" $shell "$install"
step "kept --version" "$work/a/nlint" --version
listing a
step "plain http off loopback is refused" \
    NLINT_DOWNLOAD_BASE="http://example.com/nlint" NLINT_INSTALL_DIR="$work/b" $shell "$install"
step "http with user info is refused" \
    NLINT_DOWNLOAD_BASE="$base@example.com/good" NLINT_INSTALL_DIR="$work/b" $shell "$install"
step "a version with a path is refused" \
    NLINT_DOWNLOAD_BASE="$base/good" NLINT_INSTALL_DIR="$work/b" $shell "$install" v0/../x
step "bad version" NLINT_DOWNLOAD_BASE="$base/good" NLINT_INSTALL_DIR="$work/b" $shell "$install" next
step "unknown option" $shell "$install" --force

# nlint upgrade against the same releases, on a copy so the original binary is untouched. Its
# downloads go to a private directory under TMPDIR, which must be empty again afterwards.
mkdir -p "$work/u" "$work/tmp"
cp "$bin" "$work/u/nlint"
step "upgrade when already current" NLINT_DOWNLOAD_BASE="$base/good" TMPDIR="$work/tmp" "$work/u/nlint" upgrade
step "upgrade refuses a corrupted binary" NLINT_DOWNLOAD_BASE="$base/bad" TMPDIR="$work/tmp" "$work/u/nlint" upgrade --version 1.2.3
printf 'stale' >>"$work/u/nlint"
step "upgrade refuses a binary that does not run" NLINT_DOWNLOAD_BASE="$base/broken" TMPDIR="$work/tmp" "$work/u/nlint" upgrade
step "upgrade replaces a different binary" NLINT_DOWNLOAD_BASE="$base/good" TMPDIR="$work/tmp" "$work/u/nlint" upgrade --version=v1.2.3
step "upgraded --version" "$work/u/nlint" --version
listing u
listing tmp
step "upgrade without the entry" NLINT_DOWNLOAD_BASE="$base/nosum" "$work/u/nlint" upgrade
step "upgrade with a missing asset" NLINT_DOWNLOAD_BASE="$base/empty" "$work/u/nlint" upgrade
step "upgrade with a bad version" "$work/u/nlint" upgrade --version next

version=$("$bin" --version | sed 's/^nlint //')
actual="$work/actual"
sed -e "s|$work|<tmp>|g" -e "s|$root|<repo>|g" -e "s|127\.0\.0\.1:$port|127.0.0.1:<port>|g" \
    -e "s|$asset|nlint-<target>|g" -e 's/[0-9a-f]\{64\}/<sha256>/g' \
    -e "s|nlint $version|nlint <version>|g" -e 's/\.nlint\.[0-9]*\.tmp/.nlint.<pid>.tmp/g' \
    -e 's/curl failed with exit status: [0-9]*/curl failed with exit status: <n>/' \
    -e 's/^curl: (22) .*/curl: (22) <http error>/' "$out" >"$actual"

if [ "$bless" = --bless ]; then
    cp "$actual" "$expected"
    echo "blessed $expected"
elif diff -u "$expected" "$actual"; then
    echo "install-sh: passed"
else
    echo "install-sh: FAILED" >&2
    exit 1
fi
