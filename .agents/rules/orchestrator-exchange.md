# Orchestrator (Neon) Exchange Protocol

Always exchange proposals, plans, reviews, and research with the browser orchestrator (**Neon**) through the shared Google Drive hub — never rely on ad-hoc pastes or cluttered single-tab docs.

## Hub & Folder IDs
- **Root:** `https://drive.google.com/drive/u/0/folders/14NMhf6jkCY1gotpjjOdhMQImr7h9J2JE` (`14NMhf6jkCY1gotpjjOdhMQImr7h9J2JE`)
- **`BACKEND/`** (`1ViY4-wZ08_69by8Yv4c6n1LVtaWwgoCs`) — daemon, IPC, sync engine, CRDT, TDLib, SQLite, virtual mounts, tray
- **`FRONTEND/`** (`1pPpw0SEcAsBpJVIBnKa5Xklcfle1uVZm`) — TUI / Tauri v2 desktop UI reviews, wireframes, UX specs
- **`MOBILE/`** (create inside root when M4+ starts) — Android/iOS architecture
- **Reference:** `EXCHANGE-PROTOCOL.md` (`1lPQMpc4maRRUMG44CClkP2trPjWlgSaX`) in root folder

## File Naming Convention
Always use descriptive, timestamped, immutable filenames:
```text
<TYPE>-<SCOPE>-<TOPIC>-<YYYY-MM-DD-HHMM>.md
```
- Examples: `PROPOSAL-FRONTEND-STEP3-MULTIMAPPING-AND-SETTINGS-2026-12-28-1838.md`, `ORCHESTRATOR-REVIEW-FRONTEND-STEP3-MULTIMAPPING-2026-12-28-1900.md`, `PLAN-BACKEND-M35B-WRITEBACK-AND-TRAY-2026-12-28-1915.md`
- Never use bare `PROPOSAL.md`, `PLAN.md`, or `NOTES.md`.
- Never overwrite or edit another agent's uploaded file — always upload a new timestamped file.

## Required Content & Workflow
1. **Include current-state context every time:** attach exact built UI tokens (`theme.rs`), single-source brand (`brand.rs`), current wireframe/snapshot, existing `tgtrunk-model` / `tdlib-rs` types, and hard constraints so Neon never invents duplicates or mismatched styles.
2. **Apply UX lens for frontend:** instruct Neon to evaluate UI decisions like Steve Jobs designing for iPhone/Mac users, adapted faithfully to the target medium (TUI / desktop / mobile), with zero jargon and row-counted `80×24` + `110×32` wireframes.
3. **Upload via `gdrive` CLI:** run `gdrive readonly ls` / `tree` first (follow `gdrive` skill), then `gdrive mutate upload <file.md> --mime-type "text/markdown" --parent <FOLDER_ID>`.
4. **Always hand back both:** (a) clickable Drive folder + file links, and (b) a copy-paste prompt telling Neon the exact input file ID, exact output folder ID, and exact reply filename pattern so the next turn downloads only that one reply file.
5. **Security:** never upload secrets (`api_id`, `api_hash`, `local.db`, `.env`, tokens, OTPs, or unmasked phone numbers).
