# Rust & Workspace Rules

## Crate Boundaries (Strict Acyclic DAG)
- Root kernel `tgtrunk-model` holds pure domain types, `CaptionV1`, `SyncEvent`, `TgTrunkError`, and port traits (`Transport`, `MetadataStore`, `LocalStore`, `WorkspaceStore`, `FileSystem`, `SecretStore`, `Clock`). Zero I/O dependencies.
- Leaf adapters (`tgtrunk-meta`, `tgtrunk-store`, `tgtrunk-fs`, `tgtrunk-secrets`, `tgtrunk-transport-tdlib`) and the pure planner (`tgtrunk-sync`) depend on `tgtrunk-model` only — never on each other or on `tgtrunk-engine`.
- `tgtrunk-engine` wires the ports into one deep module consumed by `tgtrunk-cli` (M1), `apps/desktop` (M3), and `apps/mobile` (M4+).
- No crate below `tgtrunk-cli` may import `clap`, `anyhow`, Tauri, or UI crates.

## Reuse Mature Crates First
Before writing a helper, check whether one of these mature crates already solves it:
- Paths: `relative-path` (POSIX `/` UTF-8 normalized across OSes)
- SQLite & migrations: `rusqlite`, `rusqlite_migration` (`PRAGMA user_version`)
- Filesystem: `walkdir` (or `ignore` when `.tgtrunkignore` is added), `tempfile` (`NamedTempFile::persist`), `notify-debouncer-full`
- CRDT & Telegram: `loro` (`LoroDoc` / `LoroTree`), `tdlib-rs` (`download-tdlib`)
- Utilities: `sha2`, `hex`, `uuid`, `jiff`, `keyring`, `directories`, `tokio`, `tokio-util` (`CancellationToken`), `tracing`, `tracing-subscriber`, `thiserror`, `anyhow` (binaries only), `clap`
- CLI UX & updater (binaries only): `ratatui` + `crossterm` (modular `1B`–`6A` TUI), `tui-input`, `tui-tree-widget`, `ratatui-explorer`, `tui_confirm_dialog` (underscore crate name on crates.io), `opaline`, `termprofile`, `open`, `self_update` (`rustls`/zip, no OpenSSL), `cliclack` (non-TUI setup wizards & prompts), `indicatif` (progress bars & spinners for non-TUI `sync` / `watch`)
- Skip obscure micro-crates for trivial ~5-line predicates (e.g., Windows reserved filename check).

## Deep Modules & Code Hygiene
- Expose small, capability-oriented interfaces; keep implementation details crate-private.
- Return `TgTrunkError` from library crates; reserve `anyhow::Result` for binary entrypoints (`tgtrunk-cli`).
- Build caching & static analysis: `.cargo/config.toml` (`lld` on Windows GNU), `rustfmt.toml`, `clippy.toml`, `[workspace.lints]`, `deny.toml` (`.github/workflows/ci.yml`), and `.github/workflows/analyzers.yml` (`cargo-udeps`, `cargo-semver-checks`, `cargo-bloat`, `cargo-geiger`).
- Never hardcode or commit `api_id`, `api_hash`, TDLib DB keys, `*.db`, `*.db-wal`, `*.db-shm`, or `.env`.
- Never encrypt, compress, wrap, or split synced user files.
