# Rust & Workspace Rules

## Crate Boundaries (Strict Acyclic DAG)
- Root kernel `tgtrunk-model` holds pure domain types, `CaptionV1`, `SyncEvent`, `TgTrunkError`, and port traits (`Transport`, `MetadataStore`, `LocalStore`, `WorkspaceStore`, `FileSystem`, `SecretStore`, `Clock`). Zero I/O dependencies.
- Leaf adapters (`tgtrunk-meta`, `tgtrunk-store`, `tgtrunk-fs`, `tgtrunk-secrets`, `tgtrunk-transport-tdlib`), the pure planner (`tgtrunk-sync`), and the shared IPC transport (`tgtrunk-ipc`) depend on `tgtrunk-model` only — never on each other or on `tgtrunk-engine`.
- `tgtrunk-engine` wires the ports into one deep module consumed by `tgtrunk-daemon` (`tgtrunkd`), `tgtrunk-cli` (M1/M2.5), `apps/desktop` (M3), and `apps/mobile` (M4+).
- `tgtrunk-daemon` owns `SqliteWorkspaceStore`, `TdlibTransport`, `MultiBindingCoordinator`, `auto-launch`, macOS Finder Tags helper (`macos_mount`), and hosts OS-gated `tgtrunk-mount-windows` / `tgtrunk-mount-linux` (`auto-launch` and mount adapters never enter `tgtrunk-model`, `tgtrunk-engine`, or `tgtrunk-ipc`).
- `tgtrunk-tray` is a stateless binary depending only on `tgtrunk-model`, `tgtrunk-ipc`, `tray-icon`, and `muda` (zero SQLite or TDLib access).
- `tgtrunk-cli` depends on `tgtrunk-ipc` for daemon attach/spawn/control (`tgtrunk daemon`, smart `sync`/`watch` routing, and safe updater handoff).
- No crate below `tgtrunk-cli` / `tgtrunk-daemon` may import `clap`, `anyhow`, Tauri, or UI crates.

## Reuse Mature Crates First
Before writing a helper, check whether one of these mature crates already solves it:
- Paths: `relative-path` (POSIX `/` UTF-8 normalized across OSes)
- SQLite & migrations: `rusqlite`, `rusqlite_migration` (`PRAGMA user_version`)
- Filesystem: `walkdir` (or `ignore` when `.tgtrunkignore` is added), `tempfile` (`NamedTempFile::persist`), `notify-debouncer-full`
- CRDT & Telegram: `loro` (`LoroDoc` / `LoroTree`), `tdlib-rs` (`download-tdlib`)
- IPC & daemon: `interprocess` (`2.4.11`, Tokio local sockets; `0BSD` allowed in `deny.toml` for its transitive deps alongside `Apache-2.0`/`MIT`), `serde_json` (`u32` LE length-prefixed frames), `auto-launch` (`0.6.1`, strictly in `tgtrunk-daemon`), stdlib `std::fs::File::try_lock()` for single-instance lockfiles
- Tray & virtual mounts (`M3`/`M3.5a`): `tray-icon` (`0.29.0`) + `muda` (`0.22.3`, strictly in `tgtrunk-tray`), `cloud-filter` (`0.0.6`, Windows-only in `tgtrunk-mount-windows`), `fuser` (`0.19.0`, Linux-only in `tgtrunk-mount-linux`), paired reversible `0005_mount_state` migration (`mount_node_state` + nullable `sync_bindings.local_root`)
- Utilities: `sha2`, `hex`, `uuid`, `jiff`, `keyring`, `directories`, `tokio`, `tokio-util` (`CancellationToken`), `tracing`, `tracing-subscriber`, `thiserror`, `anyhow` (binaries only), `clap`
- CLI UX & updater (binaries only): `ratatui` + `crossterm` (modular `1B`–`6A` TUI), `tui-input`, `tui-tree-widget`, `ratatui-explorer`, `tui_confirm_dialog` (underscore crate name on crates.io), `rat-theme4`, `termprofile`, `open`, `self_update` (`rustls`/zip, no OpenSSL), `cliclack` (non-TUI setup wizards & prompts), `indicatif` (progress bars & spinners for non-TUI `sync` / `watch`)
- Skip obscure micro-crates for trivial ~5-line predicates (e.g., Windows reserved filename check).

## Deep Modules & Code Hygiene
- Expose small, capability-oriented interfaces; keep implementation details crate-private.
- Return `TgTrunkError` from library crates; reserve `anyhow::Result` for binary entrypoints (`tgtrunk-cli`, `tgtrunk-daemon`).
- Build caching & static analysis: `.cargo/config.toml` (`lld` on Windows GNU), `rustfmt.toml`, `clippy.toml`, `[workspace.lints]`, `taplo.toml`, `_typos.toml`, `deny.toml` (`.github/workflows/ci.yml`), `.github/workflows/analyzers.yml` (`cargo-udeps`, `cargo-semver-checks`, `cargo-bloat`, `cargo-geiger`), and local `ub-mode` gates (`crapper`, `dryer`, `mutator`, pinned to `tree-sitter-language-pack<2`).
- Never hardcode or commit `api_id`, `api_hash`, TDLib DB keys, `*.db`, `*.db-wal`, `*.db-shm`, or `.env`.
- Never encrypt, compress, wrap, or split synced user files.
