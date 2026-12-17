set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# Build the release binary (target/release/nlint)
b:
    cargo build --release --locked

# Format check, clippy and the no-dependencies check
l:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    bash scripts/check-no-deps.sh

# Run the golden suites that need no network and no rust-analyzer
t:
    cargo build --locked
    ./target/debug/nlint dev json --golden tests/golden/json
    ./target/debug/nlint dev glob --golden tests/golden/glob
    ./target/debug/nlint dev config --golden tests/golden/config
    ./target/debug/nlint dev directives --golden tests/golden/directives
    ./target/debug/nlint dev check --golden tests/golden/check
    NLINT_THREADS=1 ./target/debug/nlint dev check --golden tests/golden/check
    ./target/debug/nlint dev pattern --golden tests/golden/pattern
    ./target/debug/nlint dev flow --golden tests/golden/flow
    ./target/debug/nlint dev check --golden tests/golden/flow/check
    ./target/debug/nlint dev parse --golden tests/golden/syntax
    ./target/debug/nlint dev upgrade --golden tests/golden/install/upgrade
    NLINT_THREADS=1 ./target/debug/nlint dev plugins --golden tests/golden/plugins
    NLINT_THREADS=4 ./target/debug/nlint dev plugins --golden tests/golden/plugins
    ./target/debug/nlint dev lsp --golden tests/golden/lsp
    NLINT_RUST_ANALYZER=/nonexistent ./target/debug/nlint dev types tests/golden/types/unavailable.rs 37 38 --implements ::core::clone::Clone --locations | diff -u tests/golden/types/unavailable.out -
    sh tests/golden/install/install-sh.sh target/debug/nlint

# Bump the version, check, commit, tag and push: just release init|patch|minor|major
release kind:
    #!/usr/bin/env bash
    set -euo pipefail
    current=$(sed -n 's/^version = "\([0-9]*\.[0-9]*\.[0-9]*\)"$/\1/p' Cargo.toml | head -n 1)
    IFS=. read -r major minor patch <<<"$current"
    case "{{kind}}" in
        init)
            [ "$current" = "0.0.0" ] || { echo "release init: version is $current, not 0.0.0" >&2; exit 1; }
            next=0.1.0 ;;
        patch) next="$major.$minor.$((patch + 1))" ;;
        minor) next="$major.$((minor + 1)).0" ;;
        major) next="$((major + 1)).0.0" ;;
        *) echo "usage: just release init|patch|minor|major" >&2; exit 1 ;;
    esac
    [ "$(git branch --show-current)" = main ] || { echo "release: not on main" >&2; exit 1; }
    [ -z "$(git status --porcelain)" ] || { echo "release: the working tree is not clean" >&2; exit 1; }
    git fetch -q origin main
    [ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || { echo "release: main is not in sync with origin/main" >&2; exit 1; }
    ! git rev-parse -q --verify "refs/tags/v$next" >/dev/null || { echo "release: tag v$next already exists" >&2; exit 1; }
    read -r -p "Release v$next (from $current)? [y/N] " answer
    [ "$answer" = y ] || { echo "release: cancelled"; exit 1; }
    awk -v cur="version = \"$current\"" -v new="version = \"$next\"" \
        '!done && $0 == cur { print new; done = 1; next } { print }' Cargo.toml >Cargo.toml.next
    mv Cargo.toml.next Cargo.toml
    cargo update -p nlint --offline
    just l
    just t
    git add Cargo.toml Cargo.lock
    git commit -m "release: v$next"
    git tag "v$next"
    git push origin main "v$next"
    echo "pushed v$next: watch it with gh run watch"
