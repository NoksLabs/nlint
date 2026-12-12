# nlint

A lightweight, type-aware linter for Rust.

**Status: pre-alpha, not usable yet.** The features below are goals, not yet implemented.

- Its own lossless Rust parser, so syntax rules need nothing but the binary.
- Pattern rules such as `$X.unwrap()` with `inside` / `has` / `not`.
- Type-aware rules backed by `rust-analyzer` when it is installed, skipped with a note when it is not.
- Plugins written in TypeScript with an ESLint-like API (needs Node only when a config uses plugins).
- One static binary per platform, installed with `curl` (or PowerShell on Windows), no crate dependencies.

See [PLAN.md](PLAN.md) for the design and milestones.

## License

MIT, see [LICENSE](LICENSE). Code ported from rust-analyzer is credited in [NOTICE](NOTICE).
