# Testing Strategy

## Loop
Follow TDD for every behavior change: failing test → confirm failure → minimal implementation → confirm pass → commit.

## Test Layer per Crate
| Crate | Test Approach | External Deps |
| :--- | :--- | :--- |
| `tgtrunk-model` | Pure unit tests (`RelPath`, `CaptionV1` 1,024-char cap, `SnapshotCaptionV1`) | None |
| `tgtrunk-meta` | Pure unit tests (snapshot round-trip, out-of-order delta merge, cycle-free concurrent folder moves) | None |
| `tgtrunk-sync` | Pure unit tests (3-tree diff, `Mirror` vs `OnDemand`, 0-byte meta-only, `> 2 GB` skip, conflicts, mass-delete guard) | None |
| `tgtrunk-store` | `rusqlite` `:memory:` tests (idempotent migrations, CRUD, retry queue, `os_skipped_nodes`) | None |
| `tgtrunk-fs` | `tempfile` directory tests (symlink skip, streaming SHA-256, hash-mismatch safety, `EchoGuard`, Windows invalid-name checks) | Disk temp dir only |
| `tgtrunk-secrets` | `InMemorySecretStore` unit tests (never mutate host keychain in CI) | None |
| `tgtrunk-transport-tdlib` | Pure unit tests for message mapping and `files_dir` deletion boundary; real TDLib smoke test is opt-in/manual | Opt-in only |
| `tgtrunk-engine` | End-to-end multi-device tests using `FakeTransport` + `tempfile` + `:memory:` SQLite | None |
| `tgtrunk-cli` | `clap::CommandFactory::debug_assert()` and subcommand parsing tests | None |

## Required Regression Guards
- `CaptionV1::encode` always outputs `<= 1024` UTF-8 chars while preserving all fields except trimmed/omitted `path:`.
- `EchoGuard` suppresses re-upload immediately after an atomic download write, and stops suppressing after a subsequent user edit.
- Missing or corrupt `snapshot.loro` never triggers local file deletion; emits `SyncEvent::IndexUnavailable`.
- 0-byte files never invoke `Transport::upload_document`.
- `remove_staged_file` refuses any path outside TDLib's canonical `files_dir`.
