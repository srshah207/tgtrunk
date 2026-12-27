# Design Patterns, Engineering & UX Practices

Apply these concrete patterns and standards when designing modules, writing features, or building CLI/desktop/mobile UX.

## Design Patterns (Use Where They Fit — No Speculative Layers)
1. **Ports & Adapters (Hexagonal):** `tgtrunk-model` traits decouple domain logic from `tdlib-rs`, `loro`, `rusqlite`, `keyring`, and disk I/O (enables offline `FakeTransport` tests and future `grammers` swaps).
2. **Functional Core, Imperative Shell:** keep planning pure and deterministic (`tgtrunk-sync::plan_sync`); run I/O, retries, and timers inside `tgtrunk-engine`.
3. **Persistent Command Queue:** record network/destructive jobs in `transfer_queue` before running so crashes resume safely without losing progress.
4. **Checkpoint + Delta Replay (CRDT):** trust pinned `snapshot.loro`, replay `delta-*.loro` with `msg_id > checkpoint_msg_id`, merge order-independently via `LoroDoc`.
5. **Explicit Strategy / OS Dispatch:** use `SyncMode` (`Mirror` | `OnDemand`) and explicit `#[cfg(target_os = "...")]` arms (`docs/os-matrix.md`); never rely on silent fallthroughs.

## Engineering Practices
1. **Parse, don't validate:** wrap raw strings/ints in domain newtypes (`RelPath`, `NodeId`, `DeviceId`, `MessageId`, `Sha256Hex`) at boundaries.
2. **Atomic & idempotent writes:** write via `tempfile::NamedTempFile::persist`, verify SHA-256 before replacing local files, and delete superseded `msg_id`s only after new metadata commits.
3. **Bounded streaming & backpressure:** stream large files in 512 KB chunks and use bounded async queues so RAM stays flat even on 2 GB files.
4. **Typed errors & safe logs:** return `TgTrunkError` (`thiserror`) from libraries; emit structured `tracing` events without secrets, API hashes, tokens, or login codes.
5. **Small, boring diffs:** pick the simplest working pattern; skip factories, deep inheritance-style wrappers, or unused extension points.

## Engineering & User UX
1. **No silent surprises:** show dry-run counts before first sync; explicitly warn on skipped `> 2 GB` files, symlinks, and OS-invalid names.
2. **Actionable errors:** state *what failed*, *which path*, *why*, and *the next command/click* — never bare error codes or raw traces.
3. **Honest live state:** emit typed `SyncEvent`s (`Progress`, `Uploaded`, `Downloaded`, `Skipped`, `Conflict`, `DeleteGuardPaused`, `IndexUnavailable`) consistently across CLI, desktop, and mobile.
4. **Reversible by default:** keep both versions on conflict; edit beats delete; pause deletes if `>= 2` files and `> 50%` would vanish or if `snapshot.loro` is missing.
5. **Fast offline dev loop:** `cargo test --workspace` must stay fast, deterministic, and runnable without Telegram credentials.
6. **UX over bare-minimum UI:** invest in polished, responsive interfaces (`ratatui` + `cliclack` + `indicatif` on CLI; Tauri v2 on desktop) while keeping core engine crates small and modular.
7. **Zero-context user first:** design every interactive flow assuming the user has never used TgTrunk and doesn't know what to run or when — detect missing setup and redirect straight into the wizard (`tgtrunk`, `tui`, `sync`, `watch`, `channel`), explain *where* and *how* to get inputs (links, examples, defaults), offer shortcuts (e.g., open URL in browser, accept pasted quotes), show spinners during waits, and retry recoverable mistakes; keep non-interactive callers fail-fast with exact next commands.
