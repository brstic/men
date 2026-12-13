# ADR-001 — MEN architecture: durability, identity, handoff

Status: accepted (2026-11-29). Further changes go in ADR-002+.

## Decision

A single Rust binary `men` with four roles: a short-lived CLI, `men hook <Event>` (Claude Code hook process),
`men mcp` (MCP server over stdio) and `men worker` (optional long-running watcher/indexer).
There is no mandatory daemon: every process writes directly to the same store.

Store (`MEN_HOME`, here `/Volumes/WORK/MEN/data`):

```
men.db          SQLite, WAL, synchronous=FULL, foreign_keys=ON  (journal + knowledge + indexes)
objects/<scope>/ab/<sha256>   content-addressed bytes of files and large attachments
spool/*.jsonl   durable fallback record when the database is unavailable (fsync per line)
locks/          flock: worker, scan-<worktree>, gc
```

## Durability model

1. **ACK = commit of a SQLite transaction with `synchronous=FULL` in WAL mode.** Once `COMMIT` returns,
   the event survives a process crash and a power loss (within the limits of fsync on APFS/ext4).
   The cost of fsync is measured by `men bench` (`ack_us`).
2. If the commit fails (locked for longer than 150 ms, disk full, corrupted database), the hook writes the event to
   `spool/` (append + fsync). That is the second form of ACK: "received-into-spool". Every subsequent `men` process
   replays the spool idempotently (by `idem_key`) and deletes the file only after the commit.
   If the spool fails too → the hook returns a `systemMessage` with state `degraded`, exit code 0, and does not block.
3. **Object before reference:** bytes are written to `tmp/`, `fsync`, `rename` to the final path, `fsync`
   of the directory, and only then the transaction that references it. A crash in between → an orphan, which GC deletes only
   after 24 h and only under the exclusive `gc` lock (writers hold a shared lock).
4. **Received ≠ searchable.** Indexing (FTS, symbols) is a consumer of the journal with its own cursor
   in the `cursors` table; writing the index and advancing the cursor happen in the same transaction → replaying is safe.
5. **Deduplication:** `idem_key` UNIQUE. For PostToolUse/PostToolUseFailure the key is
   `session_id + tool_use_id + event` (exact). UserPromptSubmit has no ID: the key is
   `session_id + prompt_id` if present, otherwise `sha256(raw stdin)` — **approximate**: two identical
   prompts with identical stdin in the same session are treated as the same delivery (documented in the status output).
6. A correction never modifies a row: a new version + a `supersedes` link. Deletion happens only through `men forget`
   (a tombstone prevents resurrection on spool replay, import and restore).

## Identities

| Identity | Key | Note |
|---|---|---|
| installation | random ID in `meta` | |
| checkout | UUID written to `<git-common-dir>/men-checkout-id` (or `.men-id` without Git) | survives moving the directory; two clones = two checkouts |
| worktree | UUID in `<absolute-git-dir>/men-worktree-id` | the branch is an attribute, not a key (rename, detached HEAD) |
| project | random ID; a checkout is bound to it on `men init` | `men link <path>` explicitly joins clones |
| session | `session_id` from the hook | subagent: `agent_id` |
| task | `T-…`, bound to a worktree | task state is versioned; a write with a stale version → `CONFLICT` |

Nested repo: the deepest `.git` above cwd. Without Git: the root is the directory where `men init` was run.

## Handoff example (output of the `SessionStart` hook / `men_resume`)

```
[MEN-CONTEXT v1] handoff T-7Q2 "upload retry" · worktree main@a1b2c3d (was 9f8e7d6, +3 commits)
Last user request (2026-11-08): "add exponential backoff to upload_retry"
Still holds:
 - D-41 decision: backoff in the client, not the server (source: user, E-1203) — src/net/retry.rs unchanged
Changed:
 - src/net/retry.rs:upload_retry modified after the checkpoint (hash 5e1… → 77a…), diff: men diff C-88 now
 - `cargo test retry` passed on snapshot S-310 (9f8e7d6); not run again since → UNVERIFIED today
Still open:
 - test_retry_timeout was failing (exit 101, E-1250); cause: unknown (nobody stated it)
Next verifiable action: `cargo test retry` and compare with E-1250
More: men_read C-88 · men_changes C-88 now
```

## The three most serious ways to lose or mix up data, and the defenses

1. **Wrong worktree / wrong task.** A directory or branch name would merge two clones or two
   worktrees. Defense: a UUID in the git dir; resume picks a task only from the same worktree, and when two threads are
   close in score it returns options instead of choosing. Test: `two_worktrees_resume_shows_diff`.
2. **A gap between observation and the durable record.** A hook can crash, the watcher can lose an event, Bash can change
   files without the Edit tool. Defense: spool, a reconciliation scan by stat/hash on every resume and on
   overflow, a coverage manifest (`captured/excluded/redacted/metadata_only/unstable/missing`) and an
   explicit "coverage gap" when an intermediate state was not captured.
3. **A stale claim presented as the current truth** (an old passing test, a decision from another branch,
   a rumor repeated three times). Defense: every claim carries a revision/snapshot and provenance
   (`user_claim | tool_observation | model_inference`), a test passes only as a tool event,
   a repeated claim without new evidence does not increase confidence, and the handoff always compares with the disk as it is now.

## Attacking our own design (before implementation)

- *Two sessions at the same time*: SQLite serializes writers; busy_timeout 150 ms, then spool → no loss.
  Task state uses CAS by version → the second writer gets `CONFLICT`, and its proposal is kept as a
  `conflict` version with a `contradicts` link.
- *Kill after commit, before the response*: the client retries with the same `idem_key` → the existing ID is returned.
- *Kill before commit*: nothing was acknowledged; the spool (if written) is replayed exactly once.
- *Watcher overflow*: triggers reconciliation; debounce never deletes accepted snapshots (it only adds).
- *Injection from a file*: content is returned only as quoted data with provenance; a rule becomes
  permanent only through the user flow (CLI `men rule confirm`, or the user's own prompt
  `men potvrdi R-…` that the hook sees directly).
- *Correction after this review*: a per-snapshot coverage manifest was added, plus the `atomic=false` flag for
  whole-tree scans (the scanner cannot freeze the tree).
