# TgTrunk

Cross-platform, multi-device, Google Drive/Dropbox-style two-way folder sync over a private Telegram channel. Every synced user file stays **raw and unencrypted, byte for byte**.

## Status
Design and **M1** implementation plan complete. No app code yet.

## Planned Architecture
- **Telegram engine:** `tdlib-rs` (official C++ TDLib)
- **Shared metadata & checkpoint log:** `loro` (`LoroTree` CRDT + pinned `snapshot.loro` + `delta-*.loro`)
- **Local state:** `rusqlite` (`local.db`, machine-only)
- **UI shell:** Tauri v2 (M3 desktop tray, M4+ mobile path) over shared Rust crates

## Milestones
1. **M1:** Modular Rust workspace + headless CLI (`tgtrunk-cli`) for 1 PC, 1 folder
2. **M2:** Multi-device join, conflict copies, mass-delete guard, caption recovery, OS filename checks
3. **M3:** Tauri v2 desktop app (Windows, macOS, Linux) with onboarding wizard and system tray
4. **M4+:** Cross-platform installers/CI and mobile path (Android, iOS)

## Docs
- Design spec: [docs/superpowers/specs/2026-12-26-tgtrunk-design.md](docs/superpowers/specs/2026-12-26-tgtrunk-design.md)
- M1 plan: [docs/superpowers/plans/2026-12-26-tgtrunk-m1.md](docs/superpowers/plans/2026-12-26-tgtrunk-m1.md)
- Domain glossary: [GLOSSARY.md](GLOSSARY.md)
- Decisions: [docs/adr/0001-core-stack.md](docs/adr/0001-core-stack.md)
- Agent index: [AGENTS.md](AGENTS.md)
