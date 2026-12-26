# TgTrunk

Cross-platform, multi-device, Google Drive/Dropbox-style two-way folder sync over a private Telegram channel; every synced user file stays raw and unencrypted, byte for byte.

## Commands
- Test workspace: `cargo test --workspace`
- Lint: `cargo clippy --workspace --all-targets -- -D warnings`
- Build CLI (M1): `cargo build -p tgtrunk-cli`

## Read On Demand (Context Pointers)
- Writing or modifying Rust crates, dependencies, or crate imports: read [docs/rust.md](docs/rust.md)
- Writing or running tests, fakes, or smoke checks: read [docs/testing.md](docs/testing.md)
- Touching filesystem, keychain, native binaries, or platform-conditional code: read [docs/os-matrix.md](docs/os-matrix.md)
- Naming types, docs, captions, or discussing sync concepts: read [GLOSSARY.md](GLOSSARY.md)
- Checking Telegram API limits, TDLib quirks, or past mistakes: read [docs/learnings.md](docs/learnings.md)
- Reviewing settled architecture decisions: browse [docs/adr/](docs/adr/)
- Checking product design or active milestone tasks: browse [docs/superpowers/specs/](docs/superpowers/specs/) and [docs/superpowers/plans/](docs/superpowers/plans/)
- Writing git commit messages: follow [.agents/rules/conventional-commits.md](.agents/rules/conventional-commits.md) (Conventional Commits v1.0.0; enforced by `.githooks/commit-msg`)
- Writing any code or comments: follow [.agents/rules/coding-standards.md](.agents/rules/coding-standards.md) (reuse-first, SOLID/DRY, minimal/optimized, concise ADHD-friendly comments)
- Designing modules, error messages, CLI/UI flows, or reviewing PRs: read [docs/patterns-and-ux.md](docs/patterns-and-ux.md)

## Maintenance
- Never run auto-init generators or grow this file into a long rulebook; add new domain rules to the matching `docs/*.md` file and prune stale lines.
- Add nested `apps/desktop/AGENTS.md` (M3) and `apps/mobile/AGENTS.md` (M4+) only when those directories exist.
- Optional: symlink `CLAUDE.md -> AGENTS.md` only if Claude Code is used alongside Antigravity.
