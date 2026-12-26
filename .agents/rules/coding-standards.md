---
trigger: always_on
description: "Enforce mature-library reuse, SOLID/DRY minimal optimized code, and ADHD-friendly concise comments across TgTrunk"
---

# Coding Standards

- **Reuse mature libraries first.** Never rebuild a solved problem. Check existing ecosystem libraries before writing helpers (Rust list: `docs/rust.md`). Skip obscure micro-crates for trivial ~5-line predicates.
- **SOLID & DRY, minimal surface.** One responsibility per crate, module, and function; depend on `tgtrunk-model` port traits; extract shared code once used twice (no speculative abstractions, dead code, or extra layers).
- **Small, readable, maintainable.** Prefer early returns, flat control flow, clear names from `GLOSSARY.md`, and the smallest diff that satisfies the task.
- **Optimized by default.** Stream large files in bounded chunks (never buffer whole files into RAM); avoid unnecessary clones/allocations in sync loops and hot paths.
- **ADHD-friendly comments & docstrings.** Lead with the *why* or invariant in one short line. No filler, no restating obvious code, no narrative paragraphs. For OS stubs (`docs/os-matrix.md`), state the missing target and milestone.
