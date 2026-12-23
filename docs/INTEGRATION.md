# Integration with Claude Code

Checked against the official documentation (code.claude.com/docs/en/hooks, /memory, /mcp, /sessions;
modelcontextprotocol.io/specification) on 2026-11-29, installed version **Claude Code 2.1.332**.
Anything not in the documentation is marked *undocumented*, and MEN does not rely on it.

## What `men integrate claude` changes (idempotent, shows a diff)

| File | Content | How MEN entries are identified | Undo |
|---|---|---|---|
| `.claude/settings.local.json` (default; `--shared` → `.claude/settings.json`) | hooks below | the command contains `--men-managed` | `men unintegrate claude` deletes only those entries |
| `.mcp.json` | `mcpServers.men = {type: stdio, command: <absolute path>, args: ["mcp","--men-managed"]}` | `args` contains `--men-managed` | removes only the `men` server |
| `CLAUDE.md` | a block of ≤ 10 lines between `<!-- MEN:BEGIN … -->` and `<!-- MEN:END -->` | markers | removes only the block |
| `.git/info/exclude` | `/Memory/ # men export` | the line | — |

Existing hooks, permissions and user rules are preserved (test `a9_integrate_twice_then_remove_preserves_user_config`).
JSON files do not support comments; if a file is not valid JSON, integration refuses to modify it.
A backup copy of every changed file: `$MEN_HOME/integrations/<worktree>/<time>/`.
**The project MCP server is not approved automatically**: interactive Claude Code asks on first start
(MEN does not set `enableAllProjectMcpServers`).

## Other agents

`men integrate codex | gemini | cursor [--dry-run]` registers the same hooks and the MCP server at user level (every project
of that agent), prints the difference first, keeps a backup, and leaves foreign entries alone; `men unintegrate …` removes
exactly what it added. Events are translated into one form, so a decision made in one agent is known in the others.

| Agent | Files | Checked |
|---|---|---|
| Codex | `~/.codex/hooks.json`, `config.toml` (via `codex mcp add`), `AGENTS.md` | live with codex-cli 0.155.1; it reports no exit code to hooks, so MEN reads it from Codex's own session record, and an outcome that cannot be read stays *unverified*. Codex asks you to trust the hooks once (`/hooks`) |
| Gemini CLI | `~/.gemini/settings.json`, `GEMINI.md` | by tests against the documented format only, **not live** |
| Cursor | `~/.cursor/hooks.json`, `mcp.json` | by tests against the documented format only, **not live** |

The model that chooses records and checks commands and changes (`src/judge.rs`) works for all of them; it runs through the
`claude` command, so without it these agents get word and meaning search.

## Matrix: event → input/output → behavior → fallback

| Hook (matcher) | Input fields used | MEN output | Behavior | Fallback |
|---|---|---|---|---|
| `SessionStart` | `session_id`, `cwd`, `source` (startup/resume/clear/compact/fork), `transcript_path` | `hookSpecificOutput.additionalContext` = handoff (≤ 1,200 tokens) | binds the session to the worktree (UUID in the git dir), checks HEAD, re-observes the files from the last checkpoint, delivers the handoff; on `resume`/`compact` binds the session to the task and increments `context_epoch` | store unavailable → spool + `systemMessage`; project not initialized → no output |
| `UserPromptSubmit` | `prompt`, `prompt_id` (if present) | `additionalContext` (handoff on "continue", otherwise a delta of ≤ 250 tokens only if something genuinely helps) | records the prompt (redacted), binds it to the task; `men potvrdi <KEY>` and `men pravilo: …` in the **user's** prompt are the verified user flow | idempotency: `prompt_id` or a hash of the raw stdin (approximate, documented) |
| `PreToolUse` (`Edit\|Write\|MultiEdit\|NotebookEdit\|Bash`) | `tool_name`, `tool_input`, `tool_use_id` | `permissionDecision: "deny"` in two cases: (1) in every mode, a Bash command that would perform an action reserved for the user (see "Authority boundary"); (2) in strict mode, once per session | opens a tool-call window (for attributing changes made from Bash); a refused attempt stays in the journal with outcome `denied` | outside those two cases it never blocks |
| `PostToolUse` (`*`) | `tool_input`, `tool_response` (`stdout`, `stderr`, `interrupted`), `tool_use_id`, `duration_ms` | nothing (or `systemMessage` when degraded) | tool outcome; Edit/Write: snapshot of the file from `tool_input.file_path` (proven attribution); Bash: background reconcile scan with attribution by window | spool; `interrupted` → outcome "unknown" |
| `PostToolUseFailure` (`*`) | `tool_name`, `tool_input`, `error`, `is_interrupt` | nothing | the failure is stored as `tool_fail` (failed test = open item) | without `tool_use_id`, it is paired with the last open call of the same tool and command |
| `Stop` / `SubagentStop` | `stop_hook_active`, `last_assistant_message` | nothing (never `decision: block`) | an automatic checkpoint from observations if the model did not create one; the assistant's claim is stored as "(model, unconfirmed)" | `stop_hook_active=true` → exit immediately (no loop) |
| `PermissionDenied` | `tool_name`, `tool_input`, `tool_use_id` | nothing | closes the call window with outcome `denied` | if it never arrives, the call stays "outcome unknown" |
| `PreCompact` | `trigger` | nothing | durable checkpoint before compaction | — |
| `SessionEnd` | `reason` | nothing | records the end, starts a background drain + export (the 1.5 s budget is not spent) | after a forced shutdown, state is reconstructed from earlier durable records |

The hook exit code is always 0; a refusal (`deny`) is expressed only through JSON. A MEN error never breaks a Claude turn.

### What a hook can NOT do
- It does not see changes from an external editor as they happen — those are captured by `men worker` (FSEvents/inotify) or by the reconcile scan on the next hook; intermediate states nobody observed are shown as a **coverage gap** (`men history`).
- It cannot prove that the model *understood* the context. MEN records separately: delivered into the context (`delivered`), fetched by the model (`mcp_call` events), cited by the model (visible in the transcript if it is imported).
- It does not control external editors and does not block shutdown.

## Recursion and self-recording
- `MEN_IN_HOOK=1` in the hook process environment → a nested `men hook` (e.g. `claude` started from the Bash tool) exits immediately.
- Injected context carries `[MEN-CONTEXT v1]`; a prompt or transcript containing that marker is not remembered again.
- The export directory (`Memory/`) and `.git` are excluded from scanning and the watcher; `notes/` is imported through a dedicated path.
- Calls to MEN's own MCP tools (`mcp__men__*`) are not recorded through PostToolUse (the MCP server records them itself).

## Authority boundary: the user confirms, the model only proposes

MEN's rule: an instruction becomes a permanent rule only through a user action. From real use: the model ran
`men rule confirm R-…` and `men remember …` itself through the Bash tool, and the CLI treated every caller as the user.
That is why there are now these layers:

1. **The CLI recognizes the agent's shell.** Claude Code sets `CLAUDECODE=1` in every command the model runs.
   When that variable is set (and non-empty):
   - `men remember …` is recorded as a model claim (`model_inference`); `kind=instruction` gets status `proposed`;
   - `men rule add|edit` only **proposes** (the current version of the rule stays in force until the user confirms);
   - `men rule confirm|retract`, `men forget … --yes`, `men config set strict …` and `men unintegrate` are **refused**
     (exit code 3, nothing changes; with `--json`, `{"error": "USER_ONLY"}` goes to stdout);
   - reading (`rule list`, `search`, `show`, `status`, `forget` without `--yes`, `unintegrate --dry-run` …) works as before.
2. **The `PreToolUse` hook refuses a Bash command** (in every mode, not only strict) when the *program* of any pipeline stage is:
   `men` with `rule confirm|retract`, `forget … --yes`, `config set strict`, `unintegrate` or `hook UserPromptSubmit`
   (a manually planted "user" prompt); `curl`/`wget`/an inline script with a URL containing `/api/rule/`, `/api/task/`
   or `/api/backup` (web interface endpoints that change state); or a command that sets `MEN_TRUST_SHELL`, or
   removes `CLAUDECODE` and then runs `men`. It also looks through `sh -c '…'`, `eval`, `xargs`, `$(…)` and backticks, and the
   `hook UserPromptSubmit` form is refused anywhere in the command text (heredoc, `$'…'`, writing into a script), except for plain reading.
3. **A prompt that arrives while a Bash command is running in the project does not confirm a rule.** The hook and the Bash tool
   share the same environment (measured: only `CLAUDE_PROJECT_DIR` tells them apart, and the model can set it itself), so a forged
   `UserPromptSubmit` cannot be recognized by its origin. But it always arrives during the model's own Bash call, however well the
   command is disguised — so "men potvrdi …" / "men pravilo: …" in that window (a Bash call started within the last 10 min, not
   finished) is not executed, and the user gets a message to repeat it after the tool finishes or to confirm in the web interface.
   Not covered: a process left in the background that sends a prompt after the command finishes, and a direct write into SQLite.
4. **Only the user sets the `global` scope for knowledge.** The model's `men_remember` / `men remember` with `scope=global` for a
   decision, fact or constraint is written for the current project (a proposed rule keeps the requested scope, because it only
   takes effect after the user confirms it).
   A mere mention (`grep "men rule confirm" docs/`, `echo`, text in a heredoc) is **not** refused.

The user confirms in person: `men rule confirm <KEY>` in their terminal, `men potvrdi <KEY>` in their prompt, or in the web
interface (http://men.localhost). `MEN_TRUST_SHELL=1` is an explicit escape hatch for the user and the test suite (the CLI then trusts
the shell even though `CLAUDECODE` is set).

**Honest limitation.** This protects against accidental or prompt-injection self-confirmation, not against a determined local process:
an agent with a shell can still modify the SQLite file in `MEN_HOME` directly, run `men` from a script it wrote itself
(the hook sees only the command text, not what the script does), or change the environment in a way the parser does not recognize.
`CLAUDECODE` is a Claude Code convention, not a security boundary; other agents that do not set it are not recognized.
The web interface listens only on 127.0.0.1 and has no authentication — the hook refuses known clients, not every possible HTTP call.

## Strict mode (`men config set strict true`)
At the supported boundary (`PreToolUse` for mutations and Bash) it checks: (1) that a fresh handoff was delivered for the current context epoch and (2) that the initial record was durably acknowledged. If not — once per session it returns `deny` with a clear reason and a way out (`men_resume`, or turn it off). After the reminder it does not block again (no loop). Only the user turns strict
mode on and off (`men config set strict …` from the agent's shell is refused).

## MCP
See [MCP.md](MCP.md). Server: `men mcp` (stdio, newline-delimited JSON-RPC; only protocol messages on stdout).
Claude Code sets `CLAUDE_PROJECT_DIR` in the server's environment; MEN uses that (or cwd) as the only allowed project.
The MCP server does not receive `session_id` through the protocol. In order: (1) `MEN_SESSION_ID` if explicitly set;
(2) `CLAUDE_CODE_SESSION_ID` from the environment — *undocumented* in Claude Code, so it is treated only as a **hint**:
it is accepted only if the hooks have already recorded that exact session in the `sessions` table for this worktree, with `last_seen` within
the last 6 hours (checked on every tool call); (3) otherwise inference as before — only when exactly one session in the worktree
has been active in the last 30 min. If none applies, the call stays without a session.

Protocol versions: the `initialize` handshake for 2024-11-05 … 2025-11-25; `server/discover` and `_meta.protocolVersion`
(error `-32022`) for 2026-07-28. **The `server/discover` response has not been verified against a live 2026-07-28 client.**

## Transcript (optional)
The JSONL transcript format is **not documented** ("internal, changes between versions"). `men import-transcript <path>`
uses the versioned adapter `claude-jsonl-v1`: only user/assistant text, offset + inode (rotation), a partial
last line is not processed, `uuid` lines for deduplication, MEN's own context is skipped. If > 20% of lines are not
recognized, the import is reported as `supported: false`. The core system works without the transcript.

## Live check (2026-11-29, Claude Code 2.1.332, `claude -p --model haiku`)

`examples/live_claude.sh`: session 1 creates an uncommitted `calc.py` and runs a deliberately failing command; the model calls
no memory tool at all. Through the real hooks, MEN recorded: `SessionStart`, `UserPromptSubmit`, `PreToolUse`/`PostToolUse`
(Write + file snapshot), `PreToolUseFailure`→`PostToolUseFailure` (Exit code 1, `AssertionError`), an automatic checkpoint on
`Stop` and `SessionEnd`. Session 2, with the prompt "continue where we left off", received the handoff through the hook and answered with the exact
open item, the evidence ID (`E-…`) and the next verifiable action. Confirmed live: field names (`session_id`, `cwd`,
`source`, `prompt`, `tool_name`, `tool_input`, `tool_use_id`, `tool_response`, `error`, `last_assistant_message`, `reason`),
`hookSpecificOutput.additionalContext` for SessionStart/UserPromptSubmit, and loading of the project `.mcp.json` in `-p` mode.
Not confirmed live: interactive MCP server approval, `PreCompact`/`compact` (covered by protocol fixture tests),
`PermissionDenied` (in `-p` mode with `--allowedTools` it did not arrive for a refused call; the call stayed "outcome unknown").

## v2 (2026-12-13): what the hooks also do

| Hook | New |
|---|---|
| SessionStart | before the handoff: "MEN — durable knowledge": the user profile (`scope: personal`), what matters most about the project, the project's people/machines (≈700 tokens) |
| UserPromptSubmit | delta via hybrid search (words + meaning); cards for people/things mentioned in the request (`access_count` rises only when a record was used, see `learn` in `src/consolidate.rs`) |
| Stop | in the background, `men consolidate --session <id>` (debounce 15 min, threshold 1200 new characters) |
| PreCompact, SessionEnd | `men consolidate --session <id> --final` |

Consolidation calls `claude -p --model haiku` with `MEN_IN_HOOK=1` and `MEN_CONSOLIDATING=1` (the hooks of that nested session record
nothing), without tools or MCP servers, without saving the session, in a temporary directory. `MEN_CLAUDE_BIN` overrides the binary (tests).
Authority boundary: from the agent's shell, `men consolidate --force` and `men settings set` are refused.
