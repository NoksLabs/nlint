#!/bin/sh
# nlint installer for macOS and Linux.
#
#   curl --proto '=https' --tlsv1.2 -fsSL https://github.com/NoksLabs/nlint/releases/latest/download/install.sh | sh
#   curl ... | sh -s -- v0.2.0          # a specific version
#
# Environment:
#   NLINT_VERSION        version to install (`v0.2.0`, `0.2.0` or `latest`); an argument wins over it
#   NLINT_INSTALL_DIR    install directory (default: $XDG_BIN_HOME, else ~/.local/bin)
#   NLINT_DOWNLOAD_BASE  base URL of a directory holding the release assets (for mirrors and tests)
#   GH_TOKEN             GitHub token, used when the repository is private and `gh` is not logged in
#
# Downloads come from, in order: NLINT_DOWNLOAD_BASE; `gh release download` when gh is installed and
# logged in; the GitHub API with GH_TOKEN (or GITHUB_TOKEN); the public release URLs.
# The binary is checked against SHA256SUMS and never installed on a mismatch. Shell rc files are
# never edited: the script prints what to add to PATH instead.
#
# Everything runs inside main() so that a truncated download through a pipe does nothing.

set -eu

REPO="NoksLabs/nlint"

say() { printf 'nlint-install: %s\n' "$*" >&2; }
die() {
    say "error: $*"
    exit 1
}

usage() {
    cat <<'EOF'
Usage: install.sh [VERSION]

Installs the nlint binary. VERSION is `latest` (the default), `v0.2.0` or `0.2.0`.
See the header of this script for the environment variables it reads.
EOF
}

# Prints the release target triple for this machine.
detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$arch" in
        x86_64 | amd64) arch=x86_64 ;;
        arm64 | aarch64) arch=aarch64 ;;
        *) die "unsupported CPU architecture: $arch" ;;
    esac
    case "$os" in
        Darwin)
            # An x86_64 shell under Rosetta 2 on Apple silicon still gets the native build
            # (the same check as rustup-init.sh).
            if [ "$arch" = x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
                arch=aarch64
            fi
            printf '%s-apple-darwin\n' "$arch"
            ;;
        Linux)
            # Always the static musl build: it runs on glibc and musl distributions alike.
            printf '%s-unknown-linux-musl\n' "$arch"
            ;;
        MINGW* | MSYS* | CYGWIN* | Windows_NT)
            die "on Windows, use install.ps1: irm https://github.com/$REPO/releases/latest/download/install.ps1 | iex"
            ;;
        *) die "unsupported operating system: $os" ;;
    esac
}

# Normalises a version argument to a tag (`v0.2.0`) or `latest`. Anything else must match
# ^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ (as in install.ps1 and `nlint upgrade`), so nothing
# but a version reaches the URL path.
normalize_version() {
    case "$1" in
        "" | latest)
            printf 'latest\n'
            return
            ;;
        *"
"*) die "invalid version: $1 (expected latest, v0.2.0 or 0.2.0)" ;;
    esac
    printf '%s\n' "$1" | grep -Eq '^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' ||
        die "invalid version: $1 (expected latest, v0.2.0 or 0.2.0)"
    printf 'v%s\n' "${1#v}"
}

# Succeeds when $1 is an http URL whose authority (up to the first `/`, `?` or `#`, as curl reads
# it) is exactly a loopback host with an optional numeric port. `http://127.0.0.1:80@example.org`
# and `http://localhost.example.com` fail.
is_loopback_http() {
    lb_rest=${1#http://}
    [ "$lb_rest" != "$1" ] || return 1
    lb_auth=${lb_rest%%[/?#]*}
    for lb_host in 127.0.0.1 localhost '[::1]'; do
        [ "$lb_auth" = "$lb_host" ] && return 0
        lb_port=${lb_auth#"$lb_host":}
        if [ "$lb_port" != "$lb_auth" ]; then
            case "$lb_port" in
                "" | *[!0-9]*) ;;
                *) return 0 ;;
            esac
        fi
    done
    return 1
}

# curl with the security flags and timeouts (30 s to connect, 10 minutes per transfer). Plain http
# is allowed only for a loopback NLINT_DOWNLOAD_BASE.
fetch() {
    curl --proto "$PROTO" --tlsv1.2 -fsSL --retry 3 --connect-timeout 30 --max-time 600 "$@"
}

# The same, with the GitHub token passed through a curl config on stdin so it never appears in
# the process list. `\` and `"` are escaped for the quoted config value.
fetch_with_token() {
    printf 'header = "Authorization: Bearer %s"\n' "$TOKEN_ESCAPED" | fetch --config - "$@"
}

# Prints the GitHub API URL of release asset $2 from the release JSON in file $1. Each asset object
# lists its API `url` (…/releases/assets/<id>) before its `name`, so the last such URL seen before
# the matching name is the one. Works on pretty-printed and compact JSON without jq.
asset_api_url() {
    tr ',{}' '\n\n\n' <"$1" | awk -v want="$2" '
        /"url"[ \t]*:[ \t]*"[^"]*\/releases\/assets\/[0-9]+"/ {
            u = $0
            sub(/^[^:]*:[ \t]*"/, "", u)
            sub(/".*$/, "", u)
            last = u
        }
        /"name"[ \t]*:/ {
            n = $0
            sub(/^[^:]*:[ \t]*"/, "", n)
            sub(/".*$/, "", n)
            if (n == want && last != "") { print last; exit }
        }'
}

# Downloads release asset $1 to file $2 using the source chosen in main().
download() {
    # POSIX sh has no `local`, so these names must not clash with main().
    dl_asset=$1
    dl_dest=$2
    case "$SOURCE" in
        base)
            fetch -o "$dl_dest" "$BASE/$dl_asset"
            ;;
        gh)
            if [ "$TAG" = latest ]; then
                gh release download --repo "$REPO" --pattern "$dl_asset" --output "$dl_dest" --clobber
            else
                gh release download "$TAG" --repo "$REPO" --pattern "$dl_asset" --output "$dl_dest" --clobber
            fi
            ;;
        api)
            if [ ! -f "$TMP/release.json" ]; then
                if [ "$TAG" = latest ]; then
                    rel="https://api.github.com/repos/$REPO/releases/latest"
                else
                    rel="https://api.github.com/repos/$REPO/releases/tags/$TAG"
                fi
                fetch_with_token -H 'Accept: application/vnd.github+json' -o "$TMP/release.json" "$rel" ||
                    die "cannot read release $TAG of $REPO with GH_TOKEN (check the token and the version)"
            fi
            url=$(asset_api_url "$TMP/release.json" "$dl_asset")
            [ -n "$url" ] || die "release $TAG has no asset named $dl_asset"
            # curl drops the Authorization header on the redirect to the storage host.
            fetch_with_token -H 'Accept: application/octet-stream' -o "$dl_dest" "$url"
            ;;
        public)
            if [ "$TAG" = latest ]; then
                fetch -o "$dl_dest" "https://github.com/$REPO/releases/latest/download/$dl_asset"
            else
                fetch -o "$dl_dest" "https://github.com/$REPO/releases/download/$TAG/$dl_asset"
            fi
            ;;
    esac
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        die "neither sha256sum nor shasum is installed; cannot verify the download"
    fi
}

main() {
    version=${NLINT_VERSION:-}
    while [ $# -gt 0 ]; do
        case "$1" in
            -h | --help)
                usage
                return 0
                ;;
            -*) die "unknown option: $1 (see --help)" ;;
            *) version=$1 ;;
        esac
        shift
    done
    TAG=$(normalize_version "$version")

    command -v curl >/dev/null 2>&1 || die "curl is required"
    target=$(detect_target)
    asset="nlint-$target"

    PROTO='=https'
    BASE=${NLINT_DOWNLOAD_BASE:-}
    TOKEN=${GH_TOKEN:-${GITHUB_TOKEN:-}}
    if [ -n "$BASE" ]; then
        BASE=${BASE%/}
        case "$BASE" in
            https://*) ;;
            *)
                is_loopback_http "$BASE" ||
                    die "NLINT_DOWNLOAD_BASE must be an https URL (or http on loopback): $BASE"
                PROTO='=http,https'
                ;;
        esac
        SOURCE=base
    elif command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
        SOURCE=gh
    elif [ -n "$TOKEN" ]; then
        # A line break in the token would start a new curl option.
        case "$TOKEN" in
            *"$(printf '\r')"* | *"
"*) die "GH_TOKEN contains a line break" ;;
        esac
        TOKEN_ESCAPED=$(printf '%s' "$TOKEN" | sed 's/[\\"]/\\&/g')
        SOURCE=api
    else
        SOURCE=public
    fi

    install_dir=${NLINT_INSTALL_DIR:-${XDG_BIN_HOME:-}}
    if [ -z "$install_dir" ]; then
        [ -n "${HOME:-}" ] || die "HOME is not set; set NLINT_INSTALL_DIR"
        install_dir="$HOME/.local/bin"
    fi

    TMP=$(mktemp -d 2>/dev/null || mktemp -d -t nlint-install)
    trap 'rm -rf "$TMP"' EXIT
    trap 'exit 130' INT TERM

    say "installing $asset ($TAG) from $SOURCE"
    if ! download SHA256SUMS "$TMP/SHA256SUMS" || ! download "$asset" "$TMP/$asset"; then
        if [ "$SOURCE" = public ]; then
            say "if the repository is private, run \`gh auth login\` or set GH_TOKEN and try again"
        fi
        die "download failed"
    fi

    expected=$(awk -v f="$asset" '$2 == f || $2 == "*" f { print $1; exit }' "$TMP/SHA256SUMS" | tr 'A-F' 'a-f')
    [ -n "$expected" ] || die "SHA256SUMS has no entry for $asset"
    actual=$(sha256_of "$TMP/$asset")
    if [ "$expected" != "$actual" ]; then
        die "checksum mismatch for $asset: expected $expected, got $actual; nothing was installed"
    fi
    say "checksum ok ($actual)"

    mkdir -p "$install_dir" || die "cannot create $install_dir"
    # Copy next to the destination, then rename, so a running nlint is never half-written.
    staged="$install_dir/.nlint.$$.tmp"
    cp "$TMP/$asset" "$staged" || die "cannot write to $install_dir"
    chmod 755 "$staged"
    # Check that the new binary runs before it replaces anything.
    if ! installed=$("$staged" --version 2>/dev/null) || [ -z "$installed" ]; then
        rm -f "$staged"
        die "the downloaded $asset does not run on this machine; nothing was installed"
    fi
    if ! mv -f "$staged" "$install_dir/nlint"; then
        rm -f "$staged"
        die "cannot install into $install_dir"
    fi
    say "installed $installed to $install_dir/nlint"

    case ":${PATH:-}:" in
        *":$install_dir:"*) ;;
        *)
            say "$install_dir is not on your PATH. Add it in your shell profile, for example:"
            say "  sh/bash/zsh:  export PATH=\"$install_dir:\$PATH\""
            say "  fish:         fish_add_path $install_dir"
            ;;
    esac
}

main "$@"
