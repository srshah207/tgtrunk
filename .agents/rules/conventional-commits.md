---
trigger: always_on
description: "Require Conventional Commits v1.0.0 for all git commit messages in this repository"
---

# Commit Messages — Conventional Commits v1.0.0

Every commit message must follow [Conventional Commits v1.0.0](https://www.conventionalcommits.org/en/v1.0.0/):

```text
<type>[optional scope][optional !]: <description>
```

- **Types:** `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`.
- **Scopes:** optional lowercase crate/area name (e.g., `model`, `meta`, `store`, `fs`, `secrets`, `sync`, `tdlib`, `engine`, `cli`, `desktop`, `mobile`, `docs`, `repo`).
- **Breaking changes:** append `!` before `:` (e.g., `feat(model)!: ...`) or add a `BREAKING CHANGE: ...` footer.
- **Description:** imperative, lowercase, concise, no trailing period.
- Enforced locally by `.githooks/commit-msg` (`git config core.hooksPath .githooks`).
