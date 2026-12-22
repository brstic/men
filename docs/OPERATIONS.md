# Operations guide

## Installation / uninstallation

```sh
cargo build --release
men setup                                # = integrate claude --global + model download + web UI autostart
                                         #   (--no-vectors, --no-ui, --no-auto-init, --dry-run)
# or, per project / by hand:
men init --home /Volumes/WORK/MEN/data   # store; --name <name>; --no-scan; also connects the folder to Claude Code
                                         # (skipped when the global integration is on; --no-integrate to skip)
men integrate claude [--dry-run] [--shared]   # the same connection alone (initializes the folder first if needed)
men doctor                               # checks: database, WAL, FTS5, hooks, MCP, CLAUDE.md, spool, git, claude
men unintegrate claude                   # removes only MEN entries
```

A clone of the same repo is a **new checkout** (with its own identity). If `men init` notices the same root commit, it suggests
`men init --link <project>`. Sharing between projects is opt-in and mutual: `men config set share_with '["P-…"]'`
in both projects, then `men search … --scope shared`.

## Project configuration

Stored in the database (`men config get|set`) and can be overridden by a `<root>/.men.json` file (example: [examples/men.json](../examples/men.json)):

| Key | Default | Meaning |
|---|---|---|
| `exclude` | `[]` | glob patterns that are not stored, not even as metadata |
| `metadata_only` | `[]` | path/size/time only, no content (already by default: `.env*`, keys, credentials) |
| `include` | `[]` | exception to the default sensitive patterns |
| `max_file_bytes` | 8 MiB | larger files → `metadata_only(too_large)` |
| `export_dir` | `Memory` | Markdown export (excluded from scanning) |
| `strict` | `false` | strict mode (one-time preflight before a mutation) |
| `resume_budget` / `delta_budget` | 1200 / 250 tokens | context budgets (estimate 1 token ≈ 3 bytes; hard byte limit = 4×budget) |
| `trigram` | `true` | trigram index for exact strings/hex (the largest part of the disk usage; turn off for large repos) |
| `share_with` | `[]` | mutual sharing with other projects |

## Learning from conversations: models, effort, limit

Two steps, both `claude -p` with no tools, no MCP, no settings, a JSON schema, secrets redacted first:

1. **Extraction** (`llm_model`, default `haiku`; `llm_effort`, default: none) — after a session ends or goes quiet.
2. **Automatic review** (`auto_review` on/off, `review_model` default `opus`, `review_effort` default `medium`) — the
   background tick (`men maintain`, the UI's own loop) reviews up to 40 new `auto:*` entries per call, at most every 10
   minutes: keep (`reviewed=2`), edit (a new version, `origin=auto:review`), merge (`duplicate_of`), drop (retracted, link
   `auto_dropped`, `men review restore <key>` or *Restore* in the UI), unsure (`reviewed=-1`, the only ones shown to the
   user). Rules (`instruction`) are never reviewed here. The last 20 runs: `men review status`.

`llm_daily_limit` (default 40) counts both steps together. Set everything in *System → Models* or with
`men settings set <key> <value>` (refused from Claude's own shell). Models: `haiku`, `sonnet`, `opus` (CLI also accepts a
full `claude-…` id); effort: `default`, `low`, `medium`, `high`, `xhigh`, `max`.

## Questions a record answers

A third background call (same model as extraction, inside the same daily limit, and only while less than half of it is
used): for 24 memories or 12 files at a time it writes down which questions each of them answers. The text sent is what a
session has already read or changed, with secrets removed. The questions have an index of their own, are never shown, and
disappear when the record changes or is forgotten. `men feature questions off` stops it; `men questions --calls N` runs it now.

## Does it help: the quiet trial, switches

`men impact --hold-back 15` (or *Impact* in the UI): in 15 % of prompts MEN notes what it would have added and does not add
it. Rules, personal knowledge, handoffs and vault references are never held back. `men impact` compares tool calls, failed
calls, failed tests and corrections, with a 95 % interval over sessions. `men feature` lists what can be switched off
(`habits`, `recipes`, `paths`, `validity`, `questions`).

## A slow or busy disk

Hooks have a limit of their own: when the store does not answer in time, the event is written to a spool on the internal
disk (`~/.config/men/spool/<store>`) and the next drain moves it into the store; the session is not held up. What is
written is all the hook was told, with secrets taken out by the rules (they do not reach the vault this way, because it is
on the disk that does not answer); it becomes the usual event when the store is back, once, also if the hook or the
resident process managed to record it after all. While `men ui`
runs, hooks are answered by that process, which keeps the database and the vectors open; the durable write is the same, and
without it hooks do the work themselves. `men compact` merges repeated file records and rebuilds the database file (safe to
interrupt; needs free space for a second copy).

## Background work

Everything works without a daemon: hooks write directly, and a bounded background `men drain` (spool replay, reconcile scan,
indexing, export) is started by the hooks themselves (a separate process, no waiting). `men worker` (optional, one per
store) watches files via FSEvents/inotify; a watcher overflow or error triggers a reconciliation scan.

## Backup and restore

```sh
men backup /Volumes/BACKUP/men            # consistent database snapshot (SQLite online backup) + incremental objects (hash check)
men status                                # "last backup … events_not_covered" = events after the backup
men restore /Volumes/BACKUP/men --into /Volumes/WORK/MEN/data-new --tombstones /Volumes/WORK/MEN/data/tombstones-ledger.json
MEN_HOME=/Volumes/WORK/MEN/data-new men verify
```

Automatic backup (opt-in): in the web interface **System → Backup → Enable** (or `sqlite3 $MEN_HOME/men.db "INSERT OR REPLACE INTO meta VALUES('auto_backup_dest','/path')"`).
The background `men drain` (which the hooks start themselves) makes an incremental backup to the same destination when the last one is older than 24 h and there are
new events; if the destination is unavailable (e.g. the disk is not attached), it tries again next time and shows this in the interface.

A second destination (optional; another disk, an iCloud Drive folder, a mounted StorageBox): **System → Backup →
Second destination → Add**, or `men settings set auto_backup_dest2 /path` (`""` removes it). It is backed up on the same
schedule, tracked separately; because such a disk is often detached, it turns red only on an error or when nothing has
reached it for 7 days.

Rotation of the database snapshots in an automatic-backup destination: the newest one, the newest per day for 7 days and the
newest per week for 4 weeks are kept (objects are content-addressed and shared, so they are not rotated). The web interface and
`men status` turn red only when the last backup is more than **48 h** late, or when the automatic backup failed.
A manual `men backup <dir>` keeps the newest 3 database copies in that directory.

Before every schema migration MEN copies the database to `<store>/backups/pre-migration/men-v<old>-to-v<new>-<ms>.db`
(the newest 3 are kept; `MEN_NO_PREMIGRATION_COPY=1` turns it off, e.g. for tests).
Hooks never upgrade a store: until another process has done it (they start one in the background) their events wait in the
spool. One process upgrades, the others wait for it.

**Going back to the previous version.** The write-ahead log belongs to the database file next to it, so never copy an old
`men.db` over a new one:

1. Run `men drain` with the new version, so nothing waits in a spool.
2. Close the sessions and stop every process that uses the store (the web UI, `men mcp`); `lsof $MEN_HOME/men.db` prints nothing.
3. Move `men.db`, `men.db-wal` and `men.db-shm` **together** into another folder.
4. Copy `backups/pre-migration/men-v<old>-….db` to `men.db` and install the previous binary.

What was recorded after the upgrade stays in the files set aside in step 3.

Restore works only into an **empty** installation and verifies the hash of every object. A damaged object in the source is not copied (it is reported).

## Deletion (`men forget`)

A whole project: `men forget project <name|id>` — shows what goes (files, events, knowledge, stored bytes), then on a
terminal asks you to type the project's name (or `--yes` in scripts; refused from Claude's own shell). Records,
indexes, stored file contents and the `.men-id` marker go; your files on disk and personal/global knowledge stay.
`men init` refuses a folder that holds projects (home, Desktop/Documents/Downloads, the disk root, or a folder with
several project folders inside) unless you confirm on the terminal or pass `--force`.

```sh
men forget memory D-…        # preview of the consequences
men forget path secrets.txt --yes --exclude
men forget text "password123" --yes
men forget event E-… --yes
```

Covers: the primary record (the event/memory content is deleted, the row stays as a tombstone to preserve ordering),
derived indexes (FTS code/trigram/symbols/memory), objects nobody references any more, lines in the spool,
Markdown export pages (regenerated). The tombstone (`tombstones` table + `tombstones-ledger.json`) prevents
resurrection on spool replay, transcript import or restore.

**Existing offline backups** still contain the deleted data — MEN does not modify them (they may be on a disk that is not
attached). On `men restore`, MEN re-applies all deletions from the backup's ledger and from the ledger you pass
with `--tombstones` (take it from the live installation), so deleted data does not come back even from an older backup.
To remove it permanently from backups too: make a new backup after the deletion and delete the old `db/*.db` copies.

### Checking for secrets stored under older rules

```sh
men audit          # this project; --all for all of them. Read-only: paths, rule kinds and counts — never values.
```

The secret rules apply to new writes. `men audit` shows what was stored earlier that today's rules would redact (some of the
hits are ordinary assignments in code, e.g. `secret_key = get_option(…)`). Removal: `men forget path <path> --yes`, then
`men snapshot` (also deletes the version history of that file), or `men forget text "<secret>" --yes`.

`men audit --mask` lists secrets that are in the vault and still stand in clear text in older records (entry and number of
times, never the value); `--apply` replaces each by its reference, `--skip V-…` leaves one alone. Only exact values from the
vault are replaced, so nothing is lost. It does not touch stored versions of files, nor older backups.

## Embedding model

The default is `potion-multilingual-128M` (static, fast). An optional transformer, `multilingual-e5-small`, finds more
answers that share no word with the question but is ~3× slower per search and needs ~1.5 GB of RAM in `men ui`:

```sh
men vectors install multilingual-e5-small   # ~470 MB, pinned revision
men vectors use multilingual-e5-small       # user only (refused from an agent's shell); back: men vectors use potion-multilingual-128M
men vectors build                           # re-embed now (otherwise the background drain does it)
```

Vectors of the other model are ignored until re-embedded. `MEN_DEBUG_SEM=1` prints the semantic neighbours of a search.

## Vault (passwords, keys, tokens)

Everything the secret rules catch — in your messages, commands, tool output, memories — and every value in a sensitive
file (`.env*`, `.npmrc`, `.pgpass`, `*.pem`, `*.key`, …) is kept, encrypted, in `<store>/vault.db`. The rest of MEN
stores only a reference: `[REDACTED:<rule> V-…]`. Broad rules (`password = …`, "the password is …") still mask
everything, but only plausible values enter the vault (not `get_option(…)`, `self.password`, `string`, `true`).

| | |
|---|---|
| Encryption | ChaCha20-Poly1305 per value (random nonce, the entry id as AAD); lookup by HMAC-SHA256 fingerprint |
| Key | 32 random bytes in the macOS Keychain (service `men-vault`, account `vault-<id>`). Not in backups. `MEN_VAULT_KEYSTORE=file` keeps it in `<store>/vault.key` (Linux, tests); `off` disables the vault |
| Who reads values | you: always (`men vault get`, web UI → Vault). Claude: only when **your own latest message** asks for a password/key/token (`reveal=prompt`, default); `men vault reveal always|never` changes it (only you can) |
| Logging | every read (who, how, when) — `men vault log`, web UI → Vault → Recently read |
| Leaks after a read | a value Claude read is replaced by its reference wherever it shows up again in that session (its answer, a later command); what `men vault get` prints in Claude's Bash is not recorded |
| Where | every Claude session, in any folder — also outside git repos / projects MEN tracks: `men_vault_find`, `men_vault_get`, `men vault get` in Claude's shell; a credential question there gets the matching entry names. Nothing else is recorded in such folders (the hook notes only whether the latest prompt asked for a credential, not its text) |
| Hub | the vault never leaves the computer: not synced, and its pages are not served through `men server` |

```sh
men vault                      # this project's entries; --all for every project; --old with replaced values
men vault find staging mysql   # search names, projects, sources, notes
men vault get V-… [--copy]     # the value (printed, or to the clipboard)
men vault add "router admin" --note "TP-Link, office"   # value typed hidden (or from stdin)
men vault import               # take in secrets already in projects and older records (runs once by itself)
men vault rm V-…               # only you; `men forget text "<value>" --yes` also removes it
men vault key export           # keep it in a password manager: needed to open a restored vault on another Mac
men vault key import           # on that Mac, after `men restore`
```

Backups include `vault.db` (encrypted). On the same Mac a restored vault opens with the Keychain key; elsewhere run
`men vault key import` with the exported key.

## Indexes

`men reindex` drops and rebuilds FTS/symbols from the stored objects and the journal (IDs stay the same).
`men reindex --path src/net` works partially. `men gc` deletes unreferenced objects older than 24 h
(writers hold a shared lock, GC an exclusive one — active writes are protected).

## Who may do what (authority boundary)

| Action | User (own terminal / web UI) | Model (MCP or `men` from Claude's Bash) |
|---|---|---|
| `remember` decision/cause/attempt | written as `user_claim` | written as `model_inference` (or `tool_observation` with evidence) |
| rule (`instruction`) | active immediately | only a **proposal** |
| `rule confirm` / `retract`, `forget --yes`, `config set strict`, `unintegrate` | allowed | refused (CLI exit 3 + `PreToolUse` deny) |

`men` recognizes the agent's shell by `CLAUDECODE=1`. The message "men potvrdi R-…" is not executed if it arrives while a Bash
command is running in the project (that is how a prompt forged by the agent itself arrives) — repeat it after the tool finishes, or confirm in the web interface. Only the user can set
`scope=global` for knowledge. This protects against accidental or injected self-confirmation; a process left in the background, or a process that
modifies the SQLite file directly, cannot be prevented from within MEN itself.

## States and diagnostics

| Symptom | What it means | What to do |
|---|---|---|
| `spool_backlog_files > 0` | the database was locked/unavailable; the events are durable in the spool | `men drain` (or the next hook) |
| `DEGRADED` in status | neither the database nor the spool accepted the event (e.g. disk full) | free up space; the event was lost and this was reported |
| `lag_events > 0` | received but not yet searchable | `men drain` |
| scan `running` | the initial scan was interrupted | the next `men snapshot` continues the same snapshot |
| a hook feels slow | | `MEN_TIMING=1` prints the phases of one hook run to stderr (store open, task, durable append, recall) |
| consolidation kept nothing | | `MEN_DEBUG_LLM=1 men consolidate --session <id> --final` writes prompt + answer to `<store>/tmp/`; `MEN_LLM_REPLAY=<that file>` applies it again without a new call; the JSON result lists `rejected` records with the reason |

Claude can ask for a deletion with `men_forget_request` (a memory, an exact text, or a path). Nothing is deleted: the
request shows up on the Overview as **Claude asks to forget**, with **Forget** (carried out like `men forget`, tombstone
included) and **Keep** (a kept text request has its text erased from the request itself).

## MEN Hub

A hub is an ordinary MEN store served by `men server`. Machines keep their own full store and sync with it.

### Server

| Way | Command |
|---|---|
| Docker + Caddy (automatic HTTPS) | edit `deploy/Caddyfile` (your domain), then `cd deploy && docker compose up -d` |
| Plain Docker | `docker build -f deploy/Dockerfile -t men-hub . && docker run -d -p 7777:7777 -v men-data:/data men-hub` |
| systemd (Debian/Ubuntu) | `sudo deploy/install-server.sh men.example.com` — builds from source, installs `men-hub.service` and Caddy |
| By hand | `MEN_HOME=/srv/men men server --bind 127.0.0.1:7777` behind any TLS reverse proxy (SSE needs `flush_interval -1` or equivalent) |

On first start without tokens the server creates an `admin` token and prints it once. Tokens:

```sh
men server token add laptop      # one per machine or person; shown once, stored as a SHA-256 hash
men server token list
men server token revoke laptop   # that machine can no longer sync or sign in
```

Optional, search by meaning on the hub: `men vectors install` (then restart the server; it indexes in the background).
The hub does not run LLM consolidation itself — that happens on the machine where the conversation took place.

### Machines

```sh
men remote add https://men.example.com --token men_…   # user only (Claude's shell gets exit 3)
men remote sync                                       # now; otherwise automatically about once a minute
men remote status                                     # hub, last sync, changes waiting to upload
men remote remove                                     # disconnect; nothing is deleted anywhere
```

Plain `http://` is accepted only for localhost (or with `MEN_ALLOW_HTTP=1` on a network you trust, e.g. Tailscale).
The token is kept in `<store>/remote.json` with mode 0600.

### What is synced

| Synced | Stays on the machine |
|---|---|
| projects (clones matched by git root commit), memories with all versions, events (the timeline), tasks, checkpoints, links, people & things with mentions, tombstones | file contents, snapshots, file history, symbols, vectors (rebuilt locally), sessions, settings |

Changes are captured by SQLite triggers (only while a hub is configured), uploaded as whole rows and applied
idempotently by stable id; the same entity met on two machines is merged by type and normalized name. A
`men forget` (text or path) arriving from another machine is carried out locally as well, so forgetting is global.

### Using the hub directly

- **Web UI:** open the hub's address and sign in with a token (HttpOnly, SameSite=Strict cookie; `Secure` behind HTTPS).
- **MCP over HTTP** at `/mcp` (Streamable HTTP, JSON responses), Bearer token. Tools: `men_projects`, `men_recall`
  (all projects, or one), `men_entity`, `men_profile`, `men_timeline`, `men_remember` (stored as the model's claim,
  origin `hub:<token name>`).

  ```sh
  claude mcp add --transport http men-hub https://men.example.com/mcp --header "Authorization: Bearer men_…"
  ```
- **API:** `GET /v1/hello`, `POST /v1/sync/push`, `GET /v1/sync/pull?inst=…&since=…`, `GET /v1/peers` (Bearer).

## Durability — the cost

macOS: `MEN_DURABILITY=full` (default) uses `F_FULLFSYNC` for commits and objects. `MEN_DURABILITY=fast`
keeps `synchronous=FULL` (fsync), but without flushing the disk cache — faster, at the risk of losing the most recent writes on
power loss. Measured in [BENCHMARKS.md](BENCHMARKS.md).

Per prompt there is one full flush: the prompt event. The task binding just before it and the delivery notes just after it
commit with `synchronous=NORMAL`; in WAL mode the event's full commit makes the earlier frames durable too, and a lost
delivery note only means an item is shown once more. Short-lived processes do not checkpoint the WAL on exit
(`SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE`); SQLite checkpoints automatically every ~4 MB of WAL.

## Another store recorded for a while (trial store, wrong MEN_HOME)

`men doctor` flags a default store in a temporary folder. Point the default back (`men init --home <store>
--make-default` in your own terminal, or edit `~/.config/men/home`), then take over what was recorded elsewhere:

```sh
men import-store /path/to/other/store     # events, memories, tasks, checkpoints, entities, vault; idempotent
```

Repos the other store initialized keep working: a store recognizes a folder it knows by its path (same root commit)
even when another store wrote its own ids into `.git/men-*-id`.
