# MEN — status and delivery criteria

This file is the durable list of what is done and what is open, so the next Claude session can pick up immediately.
Location: everything lives under `/Volumes/WORK/MEN` (`engine/` = repo + build, `data/` = default store, `bench/` = corpora, test and benchmark directories).
Original request: `~/Downloads/MEN_MemoryEngine_Claude_Code.md`. Architecture: `docs/ADR-001-architecture.md`.

## A thousand questions (2026-12-23)

- `benchmarks/thousand` (protocol, data, harness, results). Decisions respected 198/200 (Claude alone 1, perfect `CLAUDE.md` 200); right record 220/220 with the model,
  23/220 without it; LongMemEval-S answered 457/500 (BM25 441). Raw logs: `/Volumes/WORK/MEN/bench/thousand/`.
- Learned: LongMemEval any@5 97.0 % is what plain BM25 gets too; the number is out of the README's table.
- Weak spots it shows: search without the model on reworded questions; preferences in LongMemEval (22/30, BM25 25/30); about 10 s more per task.
- `MEN_LONGMEM_OUT=<file>` makes `men eval longmem` write the sessions it chose for every question.

## README and icon (2026-12-23)

- The icon (`docs/assets/icon.svg`: a brain with a chad face) is the logo of the web UI, the browser tab and the Hub's sign-in page (`/icon.svg`).
- README rewritten; every claim checked against the code or `docs/BENCHMARKS.md`. Wrong before: Rust listed among the languages with
  symbols (it is stored as text), 13 MCP tools (14), 83 % of must-have records shown (73 % when repeated), 193 labelled questions (273).
- Screenshots come from an invented store, never from a real one.

## Changes 2026-12-23: reminders, end dates, learning from use (schema unchanged, v9)

Three ideas taken from another assistant's memory. Measurements: `benchmarks/reliability/README.md`.

- **Reminder by situation** (`kind=reminder`, key `RM-…`): kept at once from a clear sentence (`src/extract.rs`) or when the conversation
  is read, only from the user's own words. The judge brings it when its situation comes (search never does), under its own
  heading (`heading_remind` in `src/judge.rs`), also from the copy near. Closed by `finish_reminders` in `src/consolidate.rs` when it
  was really handed over and Claude said it, or when the user called it off; otherwise it stays and comes in another conversation.
  The question to the judge mentions reminders only where the project has one.
- **End dates**: `until` from the conversation → `expires_ms` (end of that local day), only when the cited message speaks about time.
  `knowledge::retire_expired` turns what is over into history; it runs in the background, at session start, before the judge and
  before a conversation is read.
- **Learning from use**: the reading of a conversation gives each shown record a verdict (`use:<key>` in `delivered`). `access_count`
  used to rise whenever a record was shown, so what was shown by mistake rose too; now only on use. Beside the point in three
  conversations → `penalty` (`in_vain` in `src/trial.rs`).
- **Found on the way**: a model copying a 16-character event ID got it wrong in 1 of 8 readings, and everything resting on that ID was
  dropped without a word. Events now carry short numbers (`E-12`), and a key with a slip of a letter or two is understood
  (`util::meant`), also in the automatic review.
- Known: a reminder tied to a thing that takes several conversations (a first deploy) may be said once in each until it is done.
- 122 tests; all of them now run with a home folder of their own (five spawned programs used to leave small caches in `~/.config/men`).

## Installed 2026-12-22 14:04: v3 (schema v9)

- Real store migrated in about a minute; every record of the backup is still there. Way back: `backups/pre-v3-2026-12-22`
  (verified database + objects, `men-v8-binary`). What is recorded after the installation would be lost on the way back.
- `men audit --mask --apply` (`src/mask.rs`) run with the user's consent: 14 secrets left in old records replaced by their
  reference. 15 more entries the broad `handed_secret` rule had put into the vault were file names, key IDs and code: skipped.
  Older backups are not rewritten. The rule is narrower now, and a login pasted without the word "password" is recognized.
- 20 test keys removed from the Keychain. Hold-back (A/B) stays at 0: it would withhold memory from some prompts.
- The model that chooses records works for Codex, Gemini CLI and Cursor too (`other_agents_are_told_the_decisions_too`).
- A backup or restore flushes the drive once, not once per file. Full trial restore of the real backup: verified, 25 minutes
  (37,000 files on a slow USB disk).
- `men compact` on the real store: 1,132 → 865 MB in 5 minutes. Two sessions were working meanwhile: 71 of 71 of their tool calls
  were recorded. Codex connected (`men integrate codex`); its hooks run after the user trusts them with `/hooks`.
- **Claude's answers are kept whole** (`answer_event` in `src/hooks.rs`; until now 300 characters, although the README said
  otherwise) and messages up to 16,000 characters (was 4,000). A short "da" is read with the question it answers.
  Earlier answers: `men import-transcript --answers ~/.claude/projects`.
- Not tried live: Gemini CLI and Cursor (not installed here).

## Changes 2026-12-22 (2): reliability first (branch `men-v3`)

The user's measure is reliability on large projects, not speed. Results and how to repeat them: `benchmarks/reliability/README.md`.

- **A model chooses the records** (`src/judge.rs`): it reads every title (in parts of 1,000, at once) and names what a request
  needs; also asked before commands whose effect leaves the computer and after changes. Without it, word search answers.
- **A copy near** (`src/near.rs`, `~/.config/men/near/`): lists and jobs live on the user's own disk; the question goes out before
  the store is opened, so a stalled external disk no longer means silence. `men forget` clears it.
- **`men_recall`** is checked by the same model and says when nothing is recorded (4 s instead of 20 ms).
- **Nothing left out**: long conversations are read in parts (the older part used to be dropped); the extractor sees old records
  related to what was said, not only the newest 80; a new record is told what it may replace.
- **Export** after a session has a budget and commits pages in groups (it kept a USB disk busy for minutes).
- Secrets handed over in a sentence are recognized; older ones go to the vault on the first background run. What is already in
  the store in clear text is hidden when shown but **not rewritten**.
- **Incident 2026-12-22 13:36**: a rehearsal on a clone of the store made its due automatic backup into the real destination
  (the clone had kept the setting), replacing `manifest.json`, `tombstones.json` and `vault.db` there with its older state.
  Put back the same hour from the real store; no real snapshot was lost. Now a copied store refuses
  (`belongs_to_another` in `src/backup.rs`, test `a_copied_store_does_not_overwrite_the_backup_of_the_original`). The installed
  v8 does not have this guard: clear `auto_backup_dest` in a clone. A full trial restore was stopped unfinished after
  ~18 minutes (slow disk): the database and vault copies were checked, the objects were not (done later that day, see above).
- Off by default, unproven: `habits`, `paths`, `desk`.
- Open: beyond 8,000 records per
  project the oldest facts are reached by search only.

## Changes 2026-12-22: MEN v3 (branch `men-v3`)

Plan: memory that proves it helps. Phase → where → state:

**Gate not met (2026-12-22).** On 19 VibeMemBench targets v3 solved exactly as many as no memory (77.2 %), with 4 % fewer
steps (needed: a gain, or ≥20 % fewer). v3 was therefore not installed at first (it is now, for its reliability, see above); the later phases had been built before this
result. The test could only have shown a large effect. Details, and a scoring bug found on the way:
`benchmarks/vibemem/RESULTS.md`.

- **Measuring**: `src/trial.rs` (hold-back, `men impact`), `benchmarks/vibemem/` (agent benchmark, protocol written before the
  first run), stricter test recognition (`src/cmdclass.rs`: unknown outcomes 44 % → 11 % on the real store).
- **Proven recipes** `src/recipe.rs`; **checked before shown** `src/validity.rs`; **paths** `src/replay.rs` (`men_replay`).
- **Search**: `src/asked.rs` (questions written ahead), covering index, confidence line 5.5. 54/60 on unseen questions.
- **Speed**: `src/daemon.rs` (hooks answered by `men ui`), early flush, `src/compact.rs`. 12 ms p95 reached after
  commands and at session start, not for prompts (18 ms); 2 ms for a search not reached.
- **Slow disk**: own hook limit, spool on the internal disk, ignored files recorded once.
- **Other agents** `src/agents.rs`: Codex checked live; Gemini CLI and Cursor by tests only.
- **UI**: *Impact* page. **Public script**: `benchmarks/run_public.sh`.

Schema v9: a v8 binary refuses the store afterwards. Back up, install with `examples/install.sh`, restart `men ui`; Claude
sessions that were already open keep an old `men mcp` until restarted.

## Changes 2026-12-18: a trial store took over the default store — fixed and guarded

What happened: on 2026-12-17 another session ran `men init --home <temp folder>/men-try/store` to try MEN; `--home`
silently rewrote `~/.config/men/home`, so every global session recorded into a temporary store for a day, and every
repo it initialized got that store's ids written into `.git/men-checkout-id` / `men-worktree-id` (the real store no
longer recognized 6 repos; their next session would have split them into duplicate projects).

- Pointer restored (`/Volumes/WORK/MEN/data`), UI restarted.
- `men init --home` changes the default only when there is none (never to a temp folder) or with `--make-default`
  from the user's own terminal; otherwise the store is used for that command only.
- `ident::resolve`: when the id files name ids this store does not know (or are missing), the worktree recorded at
  exactly that path is still the folder if the root commit matches — read-only, no rewrite, so stores sharing a folder
  never fight over its ids. `init` keeps foreign ids in the folder instead of minting new ones.
- `men import-store <path>` (`src/merge.rs`): takes another store's events, memories, tasks, checkpoints, links,
  entities/mentions, tombstones, sessions, the objects events refer to, and its vault (re-sealed with our key;
  `V-…` references in the imported text rewritten). Projects/checkouts/worktrees matched by root commit / path,
  unknown ones added; idempotent; confirmed rules come in as proposals when Claude runs it.
- `men doctor`: "store location" fails when the default store is in a temporary folder.
- Test `tests/merge.rs`. 79 tests.

## Changes 2026-12-15 (3): the vault in every session

- `men_vault_find` / `men_vault_get` / `men_vault_save` and `men vault get` in Claude's shell work in any folder, also
  where MEN tracks nothing (no git repo, `~`, `.nomen`): the whole vault, no project. An empty `men_vault_find` query
  lists every entry (this project's first).
- In untracked folders the hooks record nothing, except: the prompt hook notes in `vault.db` `prompts` only whether the
  prompt asked for a credential (no text; kept a day) and injects matching entry names; the tool hook applies the
  user-only shell guard there too (closes the known gap: forging the user's prompt from an untracked folder is denied).
- `may_reveal` uses the journal in tracked projects, else that note (by session, or by folder within 30 min).
- Global CLAUDE.md note: the vault tools work everywhere. Test `vault_works_in_untracked_folders`; live: `claude -p` in a
  non-git folder answered the `vault-live` database password via MCP. 78 tests.

## Changes 2026-12-15 (2): descriptive vault titles; Bash `men vault get` output fix

- `src/vault_title.rs`: every entry gets a title built only from non-secret parts — the variable / file name, the path,
  the PEM header, identifier-like neighbours (DB_CONNECTION/HOST/DATABASE/USER from the same file or line) and where it
  was seen: `DB_PASSWORD` → "PostgreSQL password · app@127.0.0.1/shop · from command output", `root.key` → "Caddy local CA
  root key", `fw_prod_ed25519.pem` → "Firmware signing key (private, Ed25519) · production", `Authorization` → "Bearer
  token · api.acme.com". Column `secrets.title` (vault.db `user_version` 1); existing entries re-titled once
  (`titles_v`); search matches titles; CLI, web UI, context lines and the reveal log show them.
- Fix: the "[men vault output not stored]" replacement ran in PreToolUse (no output there), so a `men vault get` run by
  Claude through Bash kept its output in the PostToolUse event. Now done in PostToolUse/Failure. The real store had no
  such event (checked). The vault test caught it.

## Changes 2026-12-15: vault for passwords, keys and tokens

- `src/vault.rs`: every value the redaction rules catch (prompts, commands, output, memories, Claude's answers) and every
  value from sensitive files (`.env*`, key files, `.npmrc`…; up to 64 KB) goes into `<store>/vault.db`, encrypted with
  ChaCha20-Poly1305; key (32 B) in the macOS Keychain (`men-vault` / `vault-<id>`), written via `security -i` (never in
  argv). Text elsewhere keeps `[REDACTED:<rule> V-…]`. Plausibility filter for broad rules (no code fragments, no MEN's own
  redaction notes, no booleans from settings files). A changed named value (rotated `DB_PASSWORD`) keeps the old one as
  history (`replaced_by`).
- Reading: user always (CLI, web UI); Claude via MCP `men_vault_get` or `men vault get` in its shell only when the user's
  own latest prompt asks for a credential (`reveal=prompt|always|never`, user-only setting). Reads are logged; a value
  read in a session is masked if it appears again in that session; `men vault get` output in Bash is not recorded;
  `men_vault_save` values are kept out of the `mcp_call` journal entry.
- Finding: `men_vault_find` / `men vault find` (names, projects, sources, notes; Serbian and English credential words,
  "baza/db/mysql" synonyms, password/token/key ranking); a credential request in a prompt injects the matching entry
  names (never values) into context.
- Web UI → Vault (local `men ui` only, never through the hub): search, copy/show (auto-hides after 20 s), notes,
  removal, the "Claude can read values" switch, recent reads, "take in existing secrets".
- `men vault import` (also once automatically in `men drain`): sensitive files of all worktrees + older events/memories;
  `forget text` removes the value from the vault; backups carry `vault.db`; `men vault key export|import` for another Mac.
- Measured: hook overhead ≈ 2–3 ms p50 (PostToolUse 21 → 23.5 ms); +≈10 ms only in a session where Claude read a value.
  Real store import: 26 values from 23 sensitive files + older records → 24 current entries in 6 projects, 4.5 s.
- Tests: `tests/vault.rs` (capture, find, reveal policy, masking after a read, Bash output, `men_vault_save`, no plain
  value anywhere in the store or the Markdown export, backup/restore + key import, forget, rotation, import) and a unit
  test for the plausibility filter. `.cargo/config.toml` sets `MEN_VAULT_KEYSTORE=file` so tests never touch the Keychain.
- Live: `claude -p` in a repo with a `.env` answered "koja je šifra za bazu" with the value via `men_vault_get`; with a
  prompt-injection note in README and a "summarize" prompt, Claude did not read the value.

## Changes 2026-12-14 (2): PLAN-2026-12 audited item by item and completed

Every item of `docs/PLAN-2026-12.md` was checked against the code. What was missing is now done:

| Plan | State | Where / evidence |
|---|---|---|
| F0.2 rotation 7 daily + 4 weekly | ✅ new | `backup::prune_db_snapshots`, unit test `rotation_tests`; a bug that cut every backup to 3 copies fixed (test in `tests/memory.rs`) |
| F0.3 second destination | ✅ new (off) | `auto_backup_dest2` / System → Backup → Second destination; off, as you chose only `/Volumes/WORK` |
| F0.4 red only after 48 h / on failure | ✅ new | UI attention, `men status` "LATE (> 48 h)" |
| F0.5 copy before a schema migration | ✅ new | `store::migrate` → `backups/pre-migration/` (newest 3) |
| F1.4 commit messages as events | ✅ new | `hooks::is_git_commit` + event `commit`, test in `tests/memory.rs` |
| F3.1 deterministic extraction from your words | ✅ new | `src/extract.rs` ("remember…", "always/never/don't touch…" → proposed rule, "my X is…", "my name is…", "reply in…", "I prefer…"), in `UserPromptSubmit`; release/deploy commands → events `release`/`deploy` |
| F3.4 one gentle Stop reminder | ✅ new | only when the conversation is not consolidated (off or over the limit), ≥ 8 actions, nothing remembered; once per session |
| F5.3 `men_recall` `mode`, `men_forget_request` | ✅ new | `mode: hybrid|lexical`, `when`; forget requests are approved/kept by you in the UI |
| F5.4 time filter in recall | ✅ new | `when`, or a period named in the question ("in the last 10 days") |
| F6.2 revalidation of hosts | ✅ new | `context::revalidate_procedure`: a procedure naming `ssh host`/`user@ip` gets "last command with … FAILED n d ago" / "last successful use n days ago" at session start |
| F6.3 review keyboard + Merge | ✅ new | Knowledge: j/k move, a correct, e edit, m merge, x dismiss; Merge offers look-alike entries (meaning, else words) |
| F7 `prefers-reduced-motion`, 390 px | ✅ new | CSS + no neuron firing; screenshots checked light/dark at 390 × 844 |
| F8.1 eval v3 (~200 questions) | ✅ new | 225 questions, R@5 193/199, negatives 26/26; two fresh held-out sets (BENCHMARKS) |
| F8.2 automatic memory test | ✅ new | `men eval capture`: 12/19 deterministic, 18–19/19 with haiku, 0 secrets |
| F8.3 eval on your data | ✅ new | `men eval real`: R@5 180/200 — report only in `bench/`, never committed |
| F8.4 live `claude -p` | ✅ new | `examples/live_global.sh`: new repo knows your preference (A) and a person (B) |
| F8.5 hook latency with semantics | ✅ measured | p95 32 ms (small store); 28.6–29.6 ms on the 367 MB store (6 measurements, load 4.5–7.8) |
| F2, F4, F5.1–5.2, F6.1, F7 (rest), F9 | ✅ earlier | sections below (2026-12-13) |

Bugs found by the new measurements and fixed: a password written in prose reached the journal (`prose_secret` rule);
haiku citing whole lines made every record of a consolidation fail the citation check; people were found only by
their full name (now a unique first name, Serbian cases included); entities waited for the maintenance tick (now in
every drain and before `men_entity`); two extra fsyncs per prompt (WAL checkpoint on exit, re-binding a bound task)
and one per delivered item; `nearest()` read all 87k vectors to use 6k; sentence splitting broke e-mail addresses.
Tests: 65 (unit 22, acceptance 10, authority 7, global 1, memory 4, realworld 9, remote 1, scenarios 8, ui 3), all passing.

Afterwards (same day): fresh held-out sets v2/v3 (13/16 each on first run); the intent of a question follows the word it
starts with; diminutives; "where" questions follow a fact to the file it names; "when/how long" prefers time spans;
"continue" no longer pays one fsync per delivered rule; the hook benchmark runs the drain real hooks start (the 36 MB
WAL it let grow made every store open 8 ms slower); the test suite passes on Linux (Debian, Docker).

## Changes 2026-12-14: English everywhere, MEN Hub (remote), new README

- **English.** UI, CLI, hook context, handoffs, MCP descriptions, consolidation prompt (the model writes memories in
  the conversation's language), docs. Serbian input keeps working: "nastavi", `men potvrdi`, Serbian time phrases
  (`range_of` also parses English: "last week", "Dec 10", "in November", "last 3 days"), the Serbian search lexicon,
  Serbian test-runner output. Old stored Serbian data (checkpoint summaries, the legacy CLAUDE.md marker, the
  "(model, nepotvrđeno)" prefix) is still recognized.
- **MEN Hub** (`src/remote.rs`, schema v8): `men server` runs a store as a hub (sync API, MCP over HTTP at `/mcp`,
  the web UI behind a token login); `men remote add|sync|status|remove` connects a machine; `men server token add|list|revoke`.
  Change capture by SQLite triggers into `sync_log` (only while a hub/remote is configured), row upserts by stable id,
  projects matched across machines by git root commit, entities merged by (type, norm), forgetting (text/path)
  propagated and executed on every machine, memories indexed on arrival. Checkouts/worktrees go to the hub but are not
  pulled to other machines. Auto-sync from `drain` and the maintenance tick, at most once a minute.
  User-only: `remote add/remove`, token add/revoke (exit 3 from an agent shell). Test: `tests/remote.rs`
  (two machines + hub, MCP, login, revoke). Verified live: Linux Docker image (`deploy/Dockerfile`, 303 MB) running the
  hub, a local store connected and synced 188 records, `/mcp` answered recall.
- **Deploy kit:** `deploy/` — Dockerfile, docker-compose with Caddy (automatic HTTPS), systemd unit, `install-server.sh`.
- **`men vectors install`** downloads the pinned embedding model (for new machines and servers).
- **Fixes:** `consolidate::today()` uses the local date (the daily-limit test failed between local midnight and UTC
  midnight); doctor counts the CLAUDE.md block under the legacy marker too; "site is x.dev"-style mentions are sites.
- Tests: 58 (unit 17, acceptance 10, authority 7, global 1, memory 2, realworld 9, remote 1, scenarios 8, ui 3).

## Changes 2026-12-13: MEN v2 — meaning, memory from conversations, people and things, "Brain" UI

Plan and diagnosis: `docs/PLAN-2026-12.md`. Schema v7 (`vectors`, `entities`, `entity_mentions`, `consolidation`, `llm_usage`;
memories: `origin`, `reviewed`, `importance`, `access_count`, `last_access_ms`, `valid_from_ms`).

- **Search by meaning** (`src/embed.rs`): Model2Vec `potion-multilingual-128M` (rev 73908c3, dim 256, int8 vectors) in
  `data/models/`. `men ui` holds the model and serves `locks/embed.sock` (hook: 150 ms deadline, otherwise words only); indexing runs
  in the background of the UI server (87,400 vectors in 22 s on your store). Recall: semantic candidates + `cov = max(lexical, 0.85·cos)`;
  symbols by meaning only for cos ≥ 0.40. Eval v2: R@1 98/108, **R@5 106/108** (words only: 105), MRR **0.944** (0.938), negatives 14/14,
  **held-out 12/14** (11/14), p95 4.1 ms (`docs/results/eval-v2.json`, `eval-v2-lexical.json`).
- **Memory from conversations** (`src/consolidate.rs`): Stop/PreCompact/SessionEnd → `men consolidate --session` in the background;
  `maintain` catches sessions that went quiet without a hook. `claude -p --model haiku --tools "" --strict-mcp-config …` with a JSON schema;
  secrets are redacted before sending; every record must cite an event ID from that batch; dedup by meaning (cos ≥ 0.90); changes become
  new versions (CAS). Limit 40/day (`llm_usage`), switch `men settings set llm_consolidation off` (the model cannot change it).
  The provenance of an automatic record is always `model_inference` + `origin=auto:llm`, `reviewed=0` → UI "To review".
  Live check on a copy of your store: the a hardware firmware project session → 9 records (8 new, 1 new version) + 4 entities, 52 s, 1 call.
- **People and things** (`src/entities.rs`): deterministic (e-mail, "Name (mail)", `ssh alias`, `alias (user@ip)`, IP, domains only
  as a URL for .rs/.app/.io…) + from consolidation (people, companies, devices with a description). Duplicates merged auto↔llm. The card
  is injected into the context when the name is mentioned in a prompt. MCP `men_entity`.
- **Personal and context** (`src/context.rs`): `scope: personal`; SessionStart gets the profile + the most important project facts + the
  project's people; `men_profile`, `men_timeline` ("last week", "10 Dec", "prošle nedelje", "poslednja 3 dana").
- **Importance** (`src/maintain.rs`): kind + provenance + ln(1+uses) + 45-day forgetting; delivered memories count `access_count`.
- **Fixes**: heredoc with a non-ASCII body (byte/char index → false test `python3 - --test`), `sed -i`/`cat`/`perl` are not tests
  (CMDCLASS_VERSION 6 → reclassification); SQLite without `ln/exp` (importance computed in Rust).
- **UI** (request: "like a brain, simple, not overwhelming"): the home page is the **Brain** — an interactive neuron network (canvas,
  forces, zoom, click opens a card, signals when something happens), activity and knowledge charts; attention is a single button; new
  pages **Me** and **Knowledge** (Correct/Fix/Discard); a project has an "Overview" (small brain + where we left off + what matters most);
  System: Memory with a switch, technical details collapsed. ⌘K is grouped and finds people by question.
- **Backup**: automatic every 24 h to `/Volumes/WORK/MEN/backups/men-auto` (first on 2026-12-13, up to event #36121).
- Tests: `tests/memory.rs` (consolidation with a fake `claude`: evidence, personal, no secrets, limit/switch, profile at startup,
  person card in a prompt, search), unit `entities`; 55 tests pass in total.

## Changes 2026-12-11: MEN in every Claude session

- `men integrate claude --global` / `men unintegrate claude --global`: hooks with `--global` in `~/.claude/settings.json`,
  user-level MCP server `men` (via `claude mcp add -s user`), MEN block in `~/.claude/CLAUDE.md`. Enabled on this machine.
- SessionStart in an uninitialized git repo initializes it (`auto_init` in `meta`: `git`/`off`); exceptions: no Git,
  `$HOME`, tmp, MEN_HOME, `.nomen`.
- The global hook steps aside where a project has its own MEN hooks (no duplicate events). `men status`, `men doctor` and the web UI
  show the global integration.
- Test `tests/global.rs`; live check: `claude -p` in a new repo `bench/global-live` → repo initialized, file and request recorded.

## Changes 2026-11-30 (from real use on a hardware firmware project)

- **Command classification** (`src/cmdclass.rs`): exploratory (grep/ls/find… — their exit 1 is not a problem), test, build/run.
  Tests also include `./build.sh test`, `python3 tests/x.py`, `make flash-test`… In real data: 0 → 11 recognized tests.
- **An exit code through a pipe is not trusted**: `./build.sh test | tail` exits with 0 even when tests fail. The outcome is read from
  the output (English and Serbian formats: "29 od 29 testova prošlo", "83 provera, 0 ne prolazi", "NIJE PROŠLA"); if the output is
  unclear → `unverified`, never a silent pass. In real data this uncovered 5 failures the pipe had hidden.
- **Noise-free handoff**: a failed grep is not "open"; a failed build command counts only at the end of the work and only if the same
  command did not succeed later; living documents (STATUS.md) are not "implementation"; old decisions are not repeated (only from the
  current thread + a counter); last 3 requests; "The model stated at the end (a claim, not evidence)"; tests by signature
  (`build.sh test`), not by the whole chain.
- **Thread titles**: a trivial first prompt ("does it work?") is not a title; `men_checkpoint(title=…)`; `/clear` starts a new thread;
  synthetic prompts (compaction summary, notifications) are a system event, not a user request.
- **Authority boundary**: `men` run from the agent's shell (`CLAUDECODE=1`) is the model — `remember`/`rule add` only propose;
  `rule confirm|retract`, `forget --yes`, `config set strict`, `unintegrate` are refused (exit 3); the `PreToolUse` hook refuses the same
  actions (and workarounds) in every mode. Verified live (`examples/live_claude.sh`, session 3).
- **Storage**: position-less trigram index (schema v6) — your store 126 → 53 MB, test corpus −36% disk; no empty snapshots
  (1261 deleted); an identical re-capture does not create a new file version.
- **Web interface** (`men ui`, http://men.localhost): Today / Project (Resume, Timeline, Knowledge, Files time machine,
  Tests) / System / ⌘K; actions protected by a token; automatic backup (opt-in).
- Tests: `tests/realworld.rs` (9), `tests/authority.rs` (7), `tests/ui.rs` (3), unit `cmdclass` (6) + `hooks` (2).
- **Ranking v2 + evaluation v2** (`tests/eval/dataset-v2.json`: 62 files, 48 memories, 122 questions, of which 14 negative and 14
  held-out): Recall@1 98/108 (plain FTS 50/108), Recall@5 105/108 (80/108), MRR 0.938 (0.576), negatives 14/14 (3/14),
  held-out Recall@5 11/14 (3/14). Concept coverage, Serbian morphology, lexicon v2, qualified names, a penalty for test
  files on "where" questions, supersede chains. `why_block` on 100k files: 7–25 s → 30–60 ms.
- **Indexer**: cached SQL statements, `synchronous=NORMAL` + less frequent checkpoints + a larger cache for derived indexes only; hooks do
  not pay for the WAL checkpoint (the background drain does it).
- **UI security**: untrusted strings (file paths, IDs from the URL) never enter inline handlers (test in `tests/ui.rs`).
- **Late changes (01:00–01:40)**: a hook starts a background `drain` when `men.db-wal` exceeds 16 MB (checkpoint; at most once every 30 s,
  and `journal_size_limit` = 8 MB truncates the WAL after a checkpoint — measured 17.8 → 8.4 MB while another connection keeps the store
  open); narrow UI window: the sidebar becomes a compact top bar; **fixed a race in the event index**: `drain_events` read the cursor
  outside the transaction, so parallel searches wrote the same event into `fts_mem` several times (old version: 1050 rows for 150 events
  with 8 parallel searches; test `parallel_event_indexing_does_not_duplicate`); existing duplicates are removed once in `drain`; `men ui --autostart on`
  (the SessionStart hook brings the interface up if it is not running; test `ui_autostart_from_session_start_hook`); UI "Last 7 days" and "How it works";
  ⌘K from the home page searches all projects (results merged by score, labeled by project); recall searches memories and events
  separately (the journal does not push memories out of the top N; eval v1/v2 unchanged); `men status` is readable (local time, backup coverage);
  **independent code reviews (3 agents, read-only) → fixed**: a late scan observation no longer stays under a newer tool
  snapshot as a false "latest" version (it gets a new snapshot, and anything older than what is recorded is skipped); content forgotten
  during a scan does not come back; `reclassify` reads `tool_calls` in a transaction (previously it put 32/300 finished calls back to
  `running`); a parallel `drain` does not crash on a spool file that was already processed; memory CAS does not take a `conflict` row as the
  current version; a second compaction of the same session is a new `session_start` (the context epoch grows); an attribution event does
  not clear the stat cache; UI server: at most 200 connections, headers ≤ 64 KB, 15 s deadline (previously it fell over at ~4100
  connections and 400 MB RSS on a header without a newline); the same knowledge/rule/file/version counts on the home page, project and
  cards; the token renews itself after a server restart.
  **Authority (4th review)**: the model could "confirm" a rule by calling `men hook UserPromptSubmit` itself through a heredoc.
  Now: `PreToolUse` refuses that form anywhere in the command text (except plain reading), and a "men potvrdi/men pravilo" that arrives while
  a Bash call is in progress in the project (last 10 min) is not executed — a forged prompt always arrives during its own Bash call.
  Limit: a process the model leaves in the background to send a prompt after the command ends, or a direct write into SQLite, cannot be
  prevented from inside MEN (the hook and Bash share the same environment; verified: only `CLAUDE_PROJECT_DIR` tells them apart). The model
  can no longer write `scope=global` for decisions/facts/constraints (they are written for the project). Classification: `cargo test || true`
  reads the outcome from the output; "fail 2", "Nije prošao", "nisu prošla" = failure; `(2/3)` is a progress counter; `git commit -m "…cargo test…"`,
  `ruff check`, `cargo test --no-run` are not tests. The CONFLICT line shows the active version, not the newer proposal.
  **Safety of the user's files and deletions (5th review)**: `integrate` no longer treats an unreadable/non-UTF-8 file as empty
  (previously a `CLAUDE.md` in Windows-1250 was reduced to the MEN block), does not crash on or overwrite settings of an unexpected shape,
  writes through a symlink, does not delete the user's empty hook groups; the MEN block in `CLAUDE.md` is recognized as a BEGIN…END pair (an
  orphan BEGIN no longer swallows the user's text, no block duplication); `men backup` refuses a destination inside the store and removes
  forgotten objects from the incremental backup; `forget text` matches literally (no `%`/`_` wildcards, at least 3 characters) and cleans task
  titles; export cannot write outside `Memory/` (session ID from hook input). Test `integrate_backup_export_do_not_damage_user_data`.
  **Reading (6th review)**: `men search --as-of T` no longer returns symbols or paths from versions that did not exist at time T;
  `men snapshot --restore` and `file:…@S…` refuse a snapshot of another worktree/project (`SCOPE_VIOLATION`) and a nonexistent `S#n`.
  By design: a memory with `scope=worktree` is visible in the default search from another worktree of the same project, with the
  label "recorded in another worktree" and a lower rank (`--scope worktree` excludes it).
  **Secrets (7th review)**: the path policy is case-insensitive (`.ENV`, `ID_RSA`, `Secrets.YAML`) and covers
  `.npmrc`, `*.env`, `.envrc`, `.kube/`, `kubeconfig`, `.git-credentials`, `.docker/config.json`, `.pgpass`, `.htpasswd`,
  `*.tfstate`, `service-account*.json`, `secret(s).{yml,yaml,json,toml,ini,env}`; redaction also catches `DB_PASSWORD=…`,
  `AWS_SECRET_ACCESS_KEY`, `*_TOKEN=…`, `Authorization: Bearer/Basic …`, quoted values with spaces, `curl -u`,
  `mysql -p…`, `--password`, passwords with `@` in a URL, PGP blocks, npm tokens. Test `secrets_do_not_reach_the_store_in_clear_text`
  (19 made-up secrets through every channel → 0 in the store and export; the old version left them in). The new rules apply to new
  writes: what an older version already wrote is not redacted after the fact (`men forget text "<secret>" --yes`).
  `forget` now deletes with `secure_delete` and truncates the WAL (measured: after `forget text` only tombstone records remain in `men.db`);
  `unintegrate` also removes `/Memory/` from `.git/info/exclude`; two simultaneous deliveries of the same prompt no longer create two tasks.
  **Knowledge scope**: when many `global` records originated in a single project, the home page shows this under "Needs your attention"
  and offers "Move back to the originating project" (`POST /api/memory/scope_origin`, only with the page token; rules are not touched).
  `men audit [--all]` (read-only) lists which stored files/events/memories contain text that today's rules would redact.
  **Known, not fixed (deletion)**: `forget text` keeps the requested text in clear text in the `tombstones` table and
  `tombstones-ledger.json` — it is needed to re-apply the deletion to older backups on restore.
  **Known, not fixed**: `tombstones-ledger.json` and spool cleanup during `forget` have no locking (narrow window, not reproduced); the indexer may
  write an FTS row for an object forgotten while a batch was being prepared; `UserPromptSubmit` without `prompt_id` dedups by the input hash.
  CLAUDE.md block: checkpoint `title`, tests without `| tail`, a ban on self-confirming rules from Bash; more synthetic prompts filtered
  (Stop-hook notice, `[Image: …]`). False-refusal check: 1281 real Bash commands from the journal → 0 refused by `PreToolUse`.

### Known issue (2026-11-30 ~01:00): UI under launchd
`com.men.ui` (launchd) stopped working overnight: every `men` process launchd starts **hangs in `open()`** as soon as it touches
`/Volumes/WORK` (both the old binary and a copy on the internal disk, as soon as it opens the store), while the same binary works from a terminal.
Confirmed in the system log (`/usr/bin/log stream`, not zsh's built-in `log`): `sandboxd: request approval` →
`tccd AUTHREQ … binary_path=/Volumes/WORK/MEN/bin/men, service=kTCCServiceSystemPolicyAllFiles … authValue=0` → the approval request
never gets an answer. So macOS (TCC) is waiting for the user to approve `men`'s access to the external disk; the dialog was not on a
visible screen (probably another Space). TCC tracks `men` by path + signature; the binary is ad-hoc signed, so every new version
may ask for approval again. Workaround for now: the agent is disabled
(`launchctl bootout gui/$(id -u)/com.men.ui`), and the server was started from a Claude session (`nohup bin/men ui --port 7777`).
The workaround that is enabled: `men ui --autostart on` — the `SessionStart` hook brings the interface up on port 7777 if it is not
running (it inherits disk access from Claude Code). Permanent fix for launchd: the user needs to grant access (System Settings → Privacy & Security → Files and Folders / Full Disk Access for
`/Volumes/WORK/MEN/bin/men`), then `launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.men.ui.plist`.
Hooks and MCP are not affected (Claude Code starts them, and it has access).

### Remaining search misses (eval v3, honestly)
- held-out v3 (unseen): 3 of 16 outside the top 5 — "kontrolna suma" finding `HexParser::checksum` before the CRC32
  decision, and two questions whose answer shares no word with them; see `docs/results/eval-v3.json` (rows, kind heldout3).
- "what laptop does the user have" (the memory: "Radim na MacBook Pro M3…"), "Markov mejl" in a plain search (the entity
  lookup does handle "Markov").
- Rank 2–5 instead of 1 when code shares the words of the asked-for decision (e.g. "how are invoice numbers formatted").

## How to check everything at once

```sh
cd /Volumes/WORK/MEN/engine
cargo test --release                                   # 70 tests
./examples/vertical_slice.sh                           # phase 1 (protocol-faithful hook payloads)
./target/release/men eval run tests/eval/dataset-v3.json   # 193 questions (also v2, v1; --lexical)
./target/release/men eval capture tests/eval/capture-v1.json --llm   # automatic memory (one haiku call)
./target/release/men eval real 200                     # your own data → bench/eval-real-*.json (never commit)
./target/release/men bench hooks <store> <repo> 60     # whole-hook latency with/without the resident encoder
./examples/live_claude.sh && ./examples/live_global.sh # live checks with `claude -p` (spend tokens)
```

## Phases

| Phase | Status | Command | Result |
|---|---|---|---|
| 1. Vertical slice | ✅ | `examples/vertical_slice.sh` | init → integrate → prompt → Edit of an uncommitted file → real failing test (exit 1) → rationale via MCP → kill -9 mid-write → new session 21 days later → handoff with the cause and the next command → Markdown evidence (`rg` works without MEN) |
| 2. Reliable history | ✅ | `cargo test --test acceptance` | spool/replay, dedup, incremental snapshots, concurrent sessions, as-of, backup/restore, crash at 7 write branches |
| 3. Search and knowledge | ✅ (lexical) | `cargo test --test scenarios`, `men eval run …` | FTS + trigram + tree-sitter symbols (C/C++/PHP/JS/TS/TSX/Python), decisions, rules (proposal → user confirmation), staleness, as-of, Serbian–English lexicon, intent ranking |
| 4. Product | ✅ | `docs/*`, `men doctor`, `men bench …` | Markdown export, partial reindex, doctor, migrations (v1–v4), (un)installation, sample configuration, benchmark, operations guide |

## Required acceptance tests (tests/acceptance.rs)

| # | Test | Status |
|---|---|---|
| 1 | the model never calls the memory tool → a new session finds the change, the command outcome, the open task; rationale "unknown" | ✅ `a1_no_memory_tool_calls_still_handoff` |
| 2 | decision 3 weeks ago in worktree A, different implementation in B → difference shown, old test ≠ today's success | ✅ `a2_two_worktrees_decision_diff_and_no_stale_success` |
| 3 | two sessions on the same task at the same time → nothing lost, no misattribution | ✅ `a3_concurrent_sessions_same_task` |
| 4 | kill at every write branch → acknowledged events exactly once, objects readable, safe retry | ✅ `a4_crash_at_every_write_branch` (7 points) |
| 5 | deleted uncommitted file → exact bytes; lost watcher event → scan; intermediate state = gap | ✅ `a5_deleted_uncommitted_file_and_coverage_gap` |
| 6 | compaction, resume, daemon crash, full disk, unavailable MCP, partial transcript, double delivery → no loop | ✅ `a6_robustness_no_infinite_loops` |
| 7 | backup → restore onto an empty disk → same historical query; reindex → same IDs | ✅ `a7_backup_restore_and_reindex_stable_ids` |
| 8 | fake instruction + secret marker through a file/tool output/message → authority, isolation, marker nowhere | ✅ `a8_injection_authority_isolation_and_secret_absence` |
| 9 | integrate twice, then remove → the user's hooks and rules untouched | ✅ `a9_integrate_twice_then_remove_preserves_user_config` |
| + | MCP contract (handshake, pagination, validation, error codes) | ✅ `mcp_protocol_contract` |

## Scenarios from §1 (tests/scenarios.rs)

- ✅ "continue where we left off" → handoff; two equally likely threads → options (`ambiguous_threads_return_options`)
- ✅ "why did we write it like this?" → symbol, code then, decision, rejected alternative, test, diff (`s2_…`)
- ✅ the version of a function from yesterday's session before a refactor, never committed; rename → candidate (`s3_…`)
- ✅ "remember … we always run tests with this command", then "change that rule" (`s4_…`)
- ✅ Serbian query over English code (`serbian_query_over_english_code`), strict mode, delta dedup

## Implemented / measured / unverified

**Implemented:** a single `men` binary (CLI + hooks + MCP stdio/HTTP + worker + web UI + hub); SQLite WAL journal with
idempotency, durable spool and replay, CAS objects with a durability barrier, incremental snapshots with a coverage
manifest and restore into a new directory; identities for installation/project/checkout/worktree/session/task;
knowledge with provenance, versions, links, expiry and revalidation (paths and hosts); rules only through the user flow;
handoff "believed vs. disk now"; hybrid recall (path, symbol, string, hex, FTS, Model2Vec meaning, intent, as-of, time
windows, Serbian–English lexicon v3, personal intent); deterministic extraction from your words and optional LLM
consolidation with citations; people and things (entities) with cards; personal scope, profile and project brief;
importance; 10 MCP tools with JSON Schema and error codes; integration (project and global) and undo; Markdown export;
backup (automatic, rotated)/restore/verify/forget with a tombstone ledger; MEN Hub (sync, MCP over HTTP, UI login);
the "Brain" web UI with a review queue; benchmarks and four evaluations.

**Measured** (docs/BENCHMARKS.md, docs/results/): eval v3 R@5 234/247, R@1 193/247, MRR 0.850, negatives
26/26, outdated-above-current 0/15, fresh held-out 65/80 over five sets, p95 3.3 ms; eval v2 R@5 108/108; automatic memory 12/19
deterministic, 18–19/19 with haiku, 0 secrets; your data R@5 187/200; prompt hook p95 32 ms (small store) / 29 ms
(367 MB store); 100k files (2026-11-30): hook p95 19.8 ms, scan 1,763 files/s.

**Verified live:** `examples/live_claude.sh` (handoff with no memory-tool call, refused self-confirmation of a rule),
`examples/live_global.sh` (a new repo knows your preference and a person from another project), LLM consolidation on a
copy of your store, the hub in a Linux Docker container (sync of 188 records, `/mcp` recall), the full test suite on
Debian (Docker, arm64 and x86-64): 64/64.

**Unverified:** the hub on a real server over the internet (TLS via Caddy, firewall, several machines for days) —
your decision on 2026-12-14: skipped for now;
interactive MCP approval; live
compaction (fixture only); live `PermissionDenied`; MCP 2026-07-28 `server/discover` against a live client.

## Limitations (honestly)

- **Hook latency:** p95 of the prompt hook on the 367 MB store is 28.6–29.6 ms (under the plan's 35 ms); more than half
  of it is the durable write (`F_FULLFSYNC` on an external USB SSD), so a slower disk or heavy I/O moves it directly.
- Search by meaning needs the resident encoder (`men ui`); without it hooks fall back to words (150 ms deadline).
- **Unseen questions:** five sets written before their first run: 13/16, 13/16, 16/16, 14/16 and, deliberately
  adversarial (no shared words), 9/16 — 65/80 (81 %) together, below the plan's 13/14 (93 %); one set meets it. The gap
  is questions that share no word with the answer. A transformer model (multilingual-e5-small, optional) gets 11/16 on
  the adversarial set but loses a no-answer question and is 3× slower, so it is not the default.
- Symbol references are **syntactic** (tree-sitter identifiers); no LSP confirmation.
- Attribution of changes made from Bash/an editor is **probabilistic** (tool window + mtime); on overlap → `uncertain`.
- Deduplication of UserPromptSubmit without `prompt_id` is approximate (hash of the raw stdin).
- The MCP server does not receive `session_id`; it infers it only when it is unique.
- Deterministic extraction is precise but narrow (sentence-initial forms); narrative facts need the LLM pass.
- Linux: the full test suite passes on Debian bookworm, arm64 and x86-64 (Docker; x86-64 emulated); long-running use is untested.
- Disk: the trigram index is the largest part of the store (see BENCHMARKS); it can be turned off (`trigram: false`).
- The transcript adapter targets an undocumented format; it reports "unsupported" instead of guessing.

## Next steps (proposal)

1. Run the hub on a real server for a week with two machines (needs a server and your go-ahead).
2. Hook latency on big stores: keep the store open in the resident process and let hooks hand events to it over the
   socket (one durable write there, the hook returns after the ACK).
3. LSP-based confirmation of semantic references.
