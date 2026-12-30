# Download Pipeline, Full Visibility & Cross-OS Notifications — Design

**Date:** 2026-12-29  
**Branch:** `feat/tui-onboarding` (worktree `telegram-sync-tui`)

## Intent & Goals
- Ensure switching `Telegram only` (`OnDemand`) -> `Telegram & device` (`Mirror`) starts downloading immediately without blocking behind unrelated uploads or hiding Cloud-only files.
- Give downloads the same bounded, cancellable, observable pipeline as uploads (shared `N = 1..=4` pool, default `2`, downloads prioritized on next free slot).
- Guarantee every upload and download is always visible across `Live Sync`, in-app toasts, `Activity`, and optional cross-OS desktop notifications (default: **Silent banner**, zero sound; toggle: `Off | Silent | Sound`).

## Non-Goals / Constraints
- Zero raw numeric IDs or secrets in notifications, user-facing UI, or stage logs.
- Explicit `#[cfg(target_os = "...")]` for `windows`, `macos`, `linux`, and `#[cfg(not(any(...)))]` returning `Err(TgTrunkError::UnsupportedOs)` for M4+ mobile targets (no `#[cfg(unix)]` catch-alls).
- Keep all files encrypted-free, byte-for-byte, `<= 2 GiB`, `unsafe_code = "forbid"`, `unused_must_use = "deny"`.

## Approaches Considered
- **A (Chosen):** Shared `N` transfer pool with download priority + `replay_lock` fix + remote `LoroTree` rows in UI + cross-OS `NotifierPort` (default `Silent`). Balances Telegram rate safety, immediate UX responsiveness, and total visibility.
- **B:** Same pipeline without OS desktop popups (in-app only). Faster, zero new deps, misses alerts when terminal is minimized.
- **C:** Separate `N` upload + `N` download pools. Faster during huge uploads, doubles Wi-Fi contention and flood risk.

## Architecture
1. **`replay_lock` & Delta Cleanup (`tgtrunk-engine`, `tgtrunk-transport-tdlib`):**
   - Release `replay_lock` before calling `transport.upload_bytes(delta)` / snapshot uploads so sibling bindings can replay remote state and start downloads immediately.
   - Track/remove temp `.loro` files on abort/drop only after TDLib send resolves or explicitly delete failed stale temp messages on startup (`code=400` prevention).
   - Remove numeric `channel_id` from `sync stage: start` log.
2. **Remote Index Visibility (`tgtrunk-engine`, `tgtrunk-cli`):**
   - Expose read-only cached remote `FileEntry` list per binding from `MultiBindingCoordinator` (`LoroTree` / channel session) and merge it in `runtime.rs` alongside local `synced_files` so Cloud-only files stay visible during mode switches and offline.
3. **Symmetric Priority Download Pipeline (`tgtrunk-engine`, `tgtrunk-transport-tdlib`):**
   - Shared `PipelineLimiters` (`upload` becomes priority-aware transfer pool `N = 1..=4`, default `2`; downloads acquire ahead of queued uploads).
   - Downloads run concurrently with uploads, support real `Pause` / `Cancel` via `watch::channel` + TDLib `cancel_download_file`, use bounded Stage 2 SHA-256 verification (`N` slots), emit `sync stage: download_*` / `verify_*` logs, and emit a 30s stall heartbeat event when bytes stay flat.
4. **Cross-OS `NotifierPort` (`tgtrunk-model`, `tgtrunk-cli`):**
   - `DesktopNotifyMode::{Off, Silent, Sound}` (default `Silent`) + event toggles (`errors_and_stalls`, `batch_finished`, `every_file`).
   - Explicit `#[cfg(target_os = "windows" | "macos" | "linux")]` adapter (headless Linux/SSH gracefully skips without error) and `UnsupportedOs` fallback on other targets.
   - `FakeNotifier` injected in all tests.
