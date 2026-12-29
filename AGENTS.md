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
- Exchanging proposals, plans, reviews, or research with Neon (browser orchestrator): follow [.agents/rules/orchestrator-exchange.md](.agents/rules/orchestrator-exchange.md) (shared Drive hub `14NMhf6jkCY1gotpjjOdhMQImr7h9J2JE`)
- Designing modules, error messages, CLI/UI flows, or reviewing PRs: read [docs/patterns-and-ux.md](docs/patterns-and-ux.md)
- Running `ub-mode` (First Make it Work → Then Make it Right → Practice) with `crapper` / `dryer` / `mutator`: follow [.agents/skills/ub-mode/SKILL.md](.agents/skills/ub-mode/SKILL.md)

## Maintenance
- Keep docs in sync with code: update the matching `docs/*.md`, `GLOSSARY.md`, `README.md`, or a new `docs/adr/NNNN-<slug>.md` in the same change whenever behavior, schema, public APIs, OS support, or settled decisions change.
- Create new `docs/<topic>.md` files (with a 1-line context pointer above) only when a distinct domain emerges, and prune stale lines instead of duplicating rules or bloating this file.
- Never run auto-init generators; add nested `apps/desktop/AGENTS.md` (M3) and `apps/mobile/AGENTS.md` (M4+) only when those directories exist.
- Optional: symlink `CLAUDE.md -> AGENTS.md` only if Claude Code is used alongside Antigravity.
