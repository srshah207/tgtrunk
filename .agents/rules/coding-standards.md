---
trigger: always_on
description: "Enforce mature-library reuse, SOLID/DRY minimal optimized code, and ADHD-friendly concise comments across TgTrunk"
---

# Coding Standards

- **Reuse mature libraries first.** Never rebuild a solved problem. Check existing ecosystem libraries before writing helpers (Rust list: `docs/rust.md`). Skip obscure micro-crates for trivial ~5-line predicates.
- **SOLID & DRY, minimal surface.** One responsibility per crate, module, and function; depend on `tgtrunk-model` port traits; extract shared code once used twice (no speculative abstractions, dead code, or extra layers).
- **Strict types always.** Use domain newtypes and enums (`NodeId`, `DeviceId`, `MessageId`, `RelPath`, `Sha256Hex`, `SyncMode`, `QueueJobKind`) — no bare `String`/`i64` for IDs, paths, hashes, or flags.
- **Descriptive, behavior-justified names.** Name every crate, module, type, trait, function, field, and test for *what it does, owns, or uses* (e.g., `tgtrunk-transport-tdlib`, `remove_staged_file`, `confirm_blocked_deletes`). Ban vague names (`util`, `helper`, `manager`, `data`, `handler`, `misc`, `info`) and cryptic abbreviations in APIs.
- **Versioned SQL migrations only.** Store each schema change as paired numbered files (`migrations/000N_<name>.up.sql` and `000N_<name>.down.sql`) via `rusqlite_migration` (`PRAGMA user_version`). Never edit a shipped migration; test `Migrations::validate()` and `up → down → up` round-trips.
- **Small, readable, maintainable.** Prefer early returns, flat control flow, clear names from `GLOSSARY.md`, and the smallest diff that satisfies the task.
- **Optimized by default.** Stream large files in bounded chunks (never buffer whole files into RAM); avoid unnecessary clones/allocations in sync loops and hot paths.
- **ADHD-friendly comments & docstrings.** Lead with the *why* or invariant in one short line. No filler, no restating obvious code, no narrative paragraphs. For OS stubs (`docs/os-matrix.md`), state the missing target and milestone.
- **Design for a zero-context first-time user.** Assume the user does not know what to run, where to get inputs, or what happens next. In every CLI/UI/onboarding flow and error path: guide or auto-redirect to the next step on interactive sessions, show *where/how* to get required values (links, examples, defaults), give live progress feedback during waits, and retry recoverable mistakes instead of failing cold.
