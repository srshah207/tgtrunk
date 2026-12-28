# Glossary

Canonical terms for `TgTrunk`. Use these exact words in code, captions, docs, and commits.

## Sync Concepts
- **Raw File:** A synced user file stored byte-for-byte identical locally and in Telegram — no encryption, compression, wrapping, or splitting. _Avoid:_ encrypted blob, vault item, chunk.
- **Channel:** The dedicated private Telegram channel paired with one or more local folders (flat message stream). Shown by **title** on default UI screens; numeric IDs stay in Technical info. _Avoid:_ bucket, room, chat.
- **Binding (`SyncBinding`):** One machine-local link mapping a local folder (`local_root`) to a Telegram channel (`channel_id`) and optional `remote_prefix` subtree, with its own `sync_mode`, `delete_policy`, and pause flag. _Avoid:_ pair, mount, mirror config.
- **ChannelSession:** The per-channel runtime shared across all bindings pointing to the same `channel_id`, owning one `LoroMetadataStore` and `CachedSnapshot`.
- **DryRunPreview:** Read-only plan computed before saving a new binding showing upload, download, cloud-only, and skipped counts without modifying `local.db`, disk, or Telegram.
- **Node:** An entry in `LoroTree` representing either a folder (`kind: "dir"`) or a file (`kind: "file"`), identified by a stable `NodeId`. _Avoid:_ record, item.
- **Snapshot (`snapshot.loro`):** The single pinned document in the channel holding a `LoroDoc` checkpoint and `checkpoint_msg_id`. Updated in place via `editMessageMedia`. _Avoid:_ manifest, master index, DB dump.
- **Delta (`delta-*.loro`):** A small binary channel message containing incremental `LoroDoc` updates since the last snapshot (`msg_id > checkpoint_msg_id`). _Avoid:_ patch, diff file.

## Local State & Modes
- **`local.db`:** Machine-only SQLite DB (`channels`, `sync_bindings`, `ui_preferences`, plus `binding_id`-scoped `synced_files`, `transfer_queue`, `os_skipped_nodes`, `local_dismissed_nodes`). Never uploaded to Telegram. _Avoid:_ shared DB, remote DB.
- **Staging File / TDLib Cache:** Temporary copy downloaded by TDLib inside `files_directory`, deleted immediately after verified commit into the sync folder. _Avoid:_ mirror copy, temp sync file.
- **`Mirror` mode:** Full bidirectional folder sync ("Two-way", desktop default); absent local files represent deletions (honoring `DeletePolicy`).
- **`OnDemand` mode:** "Browse only" mode — lists remote files as Cloud rows and downloads/uploads explicitly without treating absent local files as deletions.
- **EchoGuard:** Suppression tracker ensuring atomic download writes do not trigger immediate re-uploads.
- **Mass-Delete Guard:** Safety gate pausing deletes only when one sync cycle would delete `>= 2` files AND `> 50%` of the synced tree.

## Background Runtime & IPC
- **Daemon (`tgtrunkd`):** Windowless background process owning TDLib, `local.db`, OS keychain reads, and `MultiBindingCoordinator::watch()` so clients stay stateless. _Avoid:_ server, agent, service wrapper.
- **IPC (`tgtrunk-ipc`):** Local-only, user-scoped length-prefixed (`u32` LE) JSON protocol over OS local sockets carrying typed `DaemonCommand`, `DaemonResponse`, and `DaemonEvent` frames (never secrets). _Avoid:_ REST API, localhost HTTP, TCP port.
- **Named Pipe / Unix Domain Socket:** OS local-socket transport backing `tgtrunk-ipc` — `\\.\pipe\tgtrunk-<hash>` on Windows; `0600` `tgtrunkd.sock` inside a `0700` dir on macOS/Linux.
- **Lockfile (`tgtrunkd.lock`):** Exclusive advisory file lock acquired via `std::fs::File::try_lock()` guaranteeing a single `tgtrunkd` owner per `data_dir` (owner metadata sits beside it in `tgtrunkd.json`).
- **Auto-start (`start_at_login`):** Per-OS login startup registration managed by `tgtrunkd` via `auto-launch` and persisted in `ui_preferences.start_at_login` (default `true`, migration `0004`).
- **System Tray (`tgtrunk-tray`):** Stateless OS tray binary built with `tray-icon` + `muda` talking solely to `tgtrunkd` over `tgtrunk-ipc`. Closing the tray icon leaves `tgtrunkd` running.

## Virtual Mount (`M3.5a`)
- **Virtual Mount (`~/TgTrunk` / `%USERPROFILE%\TgTrunk`):** Separate `$0` OS-integrated folder presenting bound channels by title (never numeric IDs). Uses one canonical path per binding (`sync_bindings.local_root IS NULL` for mount-only bindings, migration `0005`).
- **`VirtualDriveProvider`:** In-process port trait in `tgtrunk-model` hosted inside `tgtrunkd` for Windows `cfapi` (`tgtrunk-mount-windows`), Linux FUSE 3 (`tgtrunk-mount-linux`), and macOS Finder Tags/Comments (`macos_mount`).
- **Hydration State (`HydrationState`):** Persisted per-node virtual mount lifecycle (`Cloud`, `Hydrating`, `Synced`, `PinnedOffline`, `DirtyLocal`, `Error`) stored in `mount_node_state` (`0005`).
- **Ownership Marker (`.tgtrunk-mount`):** Marker file required before mounting over an existing non-empty `TgTrunk` directory so user folders are never overwritten.
