# Glossary

Canonical terms for `TgTrunk`. Use these exact words in code, captions, docs, and commits.

## Sync Concepts
- **Raw File:** A synced user file stored byte-for-byte identical locally and in Telegram — no encryption, compression, wrapping, or splitting. _Avoid:_ encrypted blob, vault item, chunk.
- **Channel:** The dedicated private Telegram channel paired with one synced folder (flat message stream). _Avoid:_ bucket, room, chat.
- **Node:** An entry in `LoroTree` representing either a folder (`kind: "dir"`) or a file (`kind: "file"`), identified by a stable `NodeId`. _Avoid:_ record, item.
- **Snapshot (`snapshot.loro`):** The single pinned document in the channel holding a `LoroDoc` checkpoint and `checkpoint_msg_id`. Updated in place via `editMessageMedia`. _Avoid:_ manifest, master index, DB dump.
- **Delta (`delta-*.loro`):** A small binary channel message containing incremental `LoroDoc` updates since the last snapshot (`msg_id > checkpoint_msg_id`). _Avoid:_ patch, diff file.

## Local State & Modes
- **`local.db`:** Machine-only SQLite DB (`synced_files`, `transfer_queue`, `app_state`, `os_skipped_nodes`). Never uploaded to Telegram. _Avoid:_ shared DB, remote DB.
- **Staging File / TDLib Cache:** Temporary copy downloaded by TDLib inside `files_directory`, deleted immediately after verified commit into the sync folder. _Avoid:_ mirror copy, temp sync file.
- **`Mirror` mode:** Full bidirectional folder sync (desktop default); absent local files represent deletions.
- **`OnDemand` mode:** Browse and fetch/upload explicitly (M4 mobile / future selective sync); absent local files never trigger remote deletions.
- **EchoGuard:** Suppression tracker ensuring atomic download writes do not trigger immediate re-uploads.
- **Mass-Delete Guard:** Safety gate pausing deletes only when one sync cycle would delete `>= 2` files AND `> 50%` of the synced tree.
