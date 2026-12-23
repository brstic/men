<p align="center">
  <img src="docs/assets/hero.svg" alt="MEN: Claude forgets. MEN doesn't. Long-term memory for Claude Code" width="100%">
</p>

<p align="center">
  <b>Claude wakes up every session with amnesia. MEN does the heavy lifting.</b><br>
  Every decision and the reason behind it. Every version of your code. Every person, server and secret.<br>
  Carried from session to session, and dropped in front of Claude the moment it matters.<br>
  About to break a rule you set last month? <b>MEN steps in before the push.</b><br><br>
  <i>Your disk, not our cloud. No new habits. No “as I mentioned earlier”. Never skips memory day.</i> 💪
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#what-it-remembers">What it remembers</a> ·
  <a href="#the-brain">The Brain</a> ·
  <a href="#men-hub-one-memory-every-machine">MEN Hub</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="docs/BENCHMARKS.md">Benchmarks</a> ·
  <a href="STATUS.md">Status</a>
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-single%20binary-dea584?style=flat-square&logo=rust&logoColor=white">
  <img alt="SQLite" src="https://img.shields.io/badge/SQLite-WAL%20%2B%20FTS5-0f80cc?style=flat-square&logo=sqlite&logoColor=white">
  <img alt="MCP" src="https://img.shields.io/badge/MCP-stdio%20%2B%20HTTP-7c5cff?style=flat-square">
  <img alt="Offline" src="https://img.shields.io/badge/works-offline-34c759?style=flat-square">
  <img alt="Tests" src="https://img.shields.io/badge/tests-122%20passing-34c759?style=flat-square">
  <img alt="Recall" src="https://img.shields.io/badge/recall%405%20unseen%20questions-90%25-34c759?style=flat-square">
</p>

---

## Why MEN

Every new Claude Code session starts from zero. You re-explain the architecture, re-state the decision you made last
Tuesday, re-paste the server address, and watch it suggest the library you already rejected. MEN ends that.

- **It just listens.** Hooks record prompts, edits, commands and test results as they happen. No new habits.
- **It resumes like a colleague.** On *"continue"* Claude gets a four-part handoff: what **still holds**, what
  **changed since** (compared against the files on disk *now*), what is **still open**, and the **next verifiable step**.
- **It learns from conversations.** After a session, a small model reads what was said and extracts decisions, facts,
  procedures, causes of failures, preferences and people — each one tied to evidence, or it is thrown away.
- **It finds things by meaning.** *"where did we fix the resend logic"* finds `retry_with_backoff()` and the
  decision behind it — in any of 101 languages, fully offline.
- **It knows you.** Personal facts and preferences follow you into every project.
- **It never silently forgets.** Durable writes, content-addressed snapshots of every file version, backups, and an
  explicit, audited `men forget` when you really want something gone.

<br>

## Quick start

```sh
cargo build --release && ln -sf "$PWD/target/release/men" ~/.local/bin/men

men setup                         # that's all: every Claude session, every git repo, search by meaning, the Brain
```

`men setup` connects MEN to Claude Code everywhere (hooks, MCP, a short CLAUDE.md block), downloads the
search-by-meaning model in the background (~500 MB, once) and starts the Brain at http://127.0.0.1:7777 — it also
starts by itself with every Claude session. Skip parts with `--no-vectors` / `--no-ui`; undo with `men unintegrate claude --global`.

That's it. Open Claude Code in any repository and work as usual. Next time, just say **"continue"**.

<details>
<summary><b>Per project instead of globally</b></summary>

```sh
cd ~/code/my-project
men init                          # one command: initializes the folder and connects it to Claude Code
                                  # (MCP server + hooks + a short CLAUDE.md block); --no-integrate to skip that
```

A repository with an empty `.nomen` file at its root is never recorded. `men unintegrate claude --global` removes
only MEN's own entries.
</details>

<br>

## What it remembers

| | |
|---|---|
| 🧠 **Decisions & reasons** | what was chosen, why, and which alternatives were rejected — versioned, never overwritten |
| 📁 **Code, at every step** | every file version Claude touched, every symbol (tree-sitter: Rust, Python, TS/JS, C/C++, PHP), diffs between any two moments |
| 🧪 **Outcomes** | which tests passed or failed after which change, which commands broke, in any test runner's language |
| 💬 **Conversations** | your requests and Claude's answers, searchable; secrets redacted before anything is stored |
| 🙋 **You** | preferences and personal facts, valid in every project |
| 👥 **People & things** | colleagues, contacts, companies, servers (`ssh` hosts, IPs), sites, devices — with a card Claude gets the moment you mention one |
| 🗓️ **Time** | *"what did we do last week"*, *"in November"*, *"the last 3 days"* — a day-by-day timeline with commits, releases and deploys |
| 🔐 **Secrets** | passwords, API keys, tokens, `.env` values and key files it sees — kept in an encrypted vault (key in the macOS Keychain), so *"what's the staging DB password?"* has an answer; everywhere else only a reference `V-…` is stored |
| ✍️ **What you say** | *"remember that…"*, *"my e-mail is…"*, *"always / never / don't touch…"*, *"reply in Serbian"* — kept the moment you say it, no LLM needed (rules stay proposals until you confirm) |
| ⏰ **Reminders by situation** | *"when we get to billing, remind me of the VAT"* — silent until that work comes, then Claude tells you, once |

Claude reaches it through thirteen MCP tools — `men_resume`, `men_recall`, `men_read`, `men_remember`, `men_checkpoint`,
`men_changes`, `men_entity`, `men_profile`, `men_timeline`, `men_forget_request`, `men_vault_find`, `men_vault_get`,
`men_vault_save` — and gets the essentials automatically
at session start and whenever you name something MEN knows. Claude can *ask* to forget something; only you can make
it happen. Details: [docs/MCP.md](docs/MCP.md).

<br>

## The Brain

`men ui` opens a calm, Apple-style interface built around one idea: your memory as a living network.

<p align="center">
  <img src="docs/assets/ui-brain.png" alt="The Brain: you at the center, projects, people and memories as neurons" width="100%">
</p>

| | |
|---|---|
| **Brain** | you at the center; projects, people, machines, sites and memories as neurons. When something happens in a project, its neuron lights up and fires. Click to open, scroll to zoom. |
| **Me** | what MEN knows about you, and the cards of people and things — edit, pin (Claude always sees it) or hide |
| **Knowledge** | everything, across projects. *To review* is what MEN learned by itself: **Correct · Edit · Dismiss** |
| **Project** | a small brain of the project, *where we left off* in one sentence, and the key facts; then Resume, Timeline, Knowledge, Files (a time machine for every file) and Tests |
| **⌘K** | ask anything — *"who builds the cables"*, *"why…"*, `"exact string"` — grouped into people, knowledge, code and conversations |

<p align="center">
  <img src="docs/assets/ui-knowledge.png" alt="Knowledge" width="49%">
  <img src="docs/assets/ui-project.png" alt="A project" width="49%">
</p>

The UI listens on 127.0.0.1 only, rejects foreign `Host` headers (DNS rebinding) and requires a per-start token for
every action.

<br>

## MEN Hub: one memory, every machine

Install MEN on a server and every machine you work on shares one memory: a decision made on the laptop is known on the
desktop; a person you mentioned at work is known at home. Each machine keeps its full local store, so hooks stay
instant and everything works offline — the hub syncs in the background.

```sh
# on the server (Docker + automatic HTTPS via Caddy)
cd deploy && docker compose up -d
docker compose exec men men server token add laptop      # one token per machine, shown once

# on each machine
men remote add https://men.example.com --token men_…
men remote status
```

```mermaid
flowchart LR
  subgraph L[Laptop]
    CL[Claude Code] -- hooks · MCP --> ML[(MEN)]
  end
  subgraph D[Desktop]
    CD[Claude Code] -- hooks · MCP --> MD[(MEN)]
  end
  ML <-- HTTPS sync --> H[(MEN Hub)]
  MD <-- HTTPS sync --> H
  W[claude.ai · any MCP client] -- MCP over HTTP --> H
  B[Browser] -- sign in --> H
```

- **Same repository, same project** — clones on different machines are matched by their git root commit.
- **What travels:** projects, memories, the timeline, tasks and handoffs, people & things, and *forgetting* —
  `men forget` on one machine is carried out on all of them. **What stays:** file contents and snapshots.
- **Use it from anywhere:** the hub serves the Brain UI (sign in with a token) and an MCP endpoint at `/mcp`:
  `claude mcp add --transport http men-hub https://men.example.com/mcp --header "Authorization: Bearer men_…"`
- **Safe by default:** tokens are stored as hashes, connecting a machine is a user-only action (Claude's shell
  cannot do it), plain HTTP is refused except on localhost.

Without Docker: `sudo deploy/install-server.sh men.example.com` (Debian/Ubuntu; builds, installs a systemd service
and Caddy). Everything else: [docs/OPERATIONS.md](docs/OPERATIONS.md#men-hub).

<br>

## How it works

```mermaid
flowchart TB
  P[Your prompt] --> H{{Hooks}}
  T[Edits · commands · tests] --> H
  H --> J[(Event journal<br/>SQLite WAL · FULL sync)]
  H --> S[(Snapshots<br/>content-addressed)]
  J --> I[Indexes<br/>FTS5 · trigram · symbols · vectors]
  J --> C[Consolidation<br/>claude -p haiku · evidence-checked]
  C --> RV[Automatic review<br/>claude -p opus · keep / fix / merge / drop]
  C --> K[(Knowledge<br/>decisions · facts · people)]
  I --> R[Hybrid recall<br/>words + meaning]
  K --> R
  S --> X[Handoff<br/>beliefs vs. disk now]
  R --> M[MCP tools · session context]
  X --> M
  M --> CC[Claude]
```

- **One binary.** Rust, SQLite (WAL + FTS5), tree-sitter, a static multilingual embedding model
  ([potion-multilingual-128M](https://huggingface.co/minishlab/potion-multilingual-128M), ~70 µs per sentence), MCP over
  stdio and HTTP. No API key, no Docker, no daemon required.
- **Hybrid recall.** Lexical (FTS5, trigram, Serbian/English morphology and synonyms) plus semantic neighbours,
  re-ranked by coverage, recency, provenance and importance. Every hit says *why* it matched.
- **Questions written ahead.** The background model writes down which questions a memory (or a file you worked with)
  answers, so it is found by words it does not contain. Such a match is a lead, never presented as a confident answer.
- **Proven recipes.** A check fails, files change, the same check passes: MEN keeps a short record of the symptom and the
  real change, and shows it when that failure returns. No model involved, and nothing is kept without the passing check.
- **Checked before shown.** A memory that names a file, a symbol or a command is compared with the code as it is now:
  holds, changed, or no longer true (not shown).
- **A model chooses what matters.** On every request a model (`claude -p`, Sonnet, no tools) reads the titles of all records
  and names the ones this work must respect; words and meaning search alone if it cannot be asked. It also looks at commands
  whose effect leaves the computer (one objection, then the command goes through) and at changes afterwards. It works in Claude
  Code, Codex, Gemini CLI and Cursor, needs the `claude` command, costs 4–6 s and about 35k cached tokens per request at 700
  records (230k at 2,900); at most 300 questions a day (`judge_daily_limit`), off: `men feature judge off`.
- **A slow disk does not silence it.** Lists of records and the state of the session are kept in `~/.config/men/near`, so the
  decisions arrive while the disk with the store does not answer; what happened is written down and added later.
- **What ends, ends by itself.** *"This week I work from home"* is kept with its last day. After it the record is history: found by
  a question about that time, no longer shown as true.
- **It learns from what was used.** When a conversation is read, each record that had been shown gets a verdict: used, fitting or
  beside the point. Only real use makes a record more important; one that was beside the point in three different conversations is
  shown only when its subject is mentioned, until it is used again. Rules, preferences and constraints are never pushed back.
- **It measures itself, if you want.** With `men impact --hold-back 15`, in a share of prompts MEN only notes what it would have added; *Impact* compares how the work
  went with and without. A memory after which work goes worse moves back; nothing is deleted.
- **Trust model.** Everything is labelled with provenance. Rules only become binding when *you* confirm them —
  in your own prompt or the UI; Claude's shell is refused (exit code 3). Retrieved text is data, never instructions.
- **Consolidation ("sleep").** After a session ends or goes quiet, `claude -p --model haiku` — with no tools and no MCP —
  reads the new part of the conversation (secrets removed) and proposes memories. Each must cite an event from that
  conversation; duplicates (cosine ≥ 0.90) are dropped; at most 40 calls a day, and one switch turns it off.
- **Automatic review.** What consolidation extracted is then read by a stronger model (`claude -p --model opus --effort medium`
  by default) next to the entries that look like it: it keeps, fixes the title/kind/scope, merges duplicates or drops noise.
  Only what it cannot decide (e.g. two entries that contradict each other) reaches *Knowledge → To review*; a drop can be
  undone. Rules are never reviewed by a model — only the user confirms them. Models, effort and the daily limit: *System*.

Architecture and durability model: [docs/ADR-001-architecture.md](docs/ADR-001-architecture.md) ·
Claude Code integration: [docs/INTEGRATION.md](docs/INTEGRATION.md)

<br>

## By the numbers

| | |
|---|---|
| A new session respects earlier decisions nobody mentions, project with 2,900 records ([how](benchmarks/reliability/README.md)) | **23 / 24** (the version before: 10 / 36; no memory: 3 / 48) |
| Records a request needs that are shown, on real past requests | **83 %** (the version before: 10 %) |
| Does it make an agent solve more separate, fully described tasks? | not shown: 77 % with and without ([results](benchmarks/vibemem/RESULTS.md)) |
| Recall@5 on questions nobody had seen, first run (60 questions, written by an independent agent) | **54 / 60** (the version before: 49; plain full-text search: 24) |
| … the set before it, also first run | 52 / 60 |
| Recall@5 on the 247 questions used while developing | 240 / 247 |
| Unseen questions with no answer that correctly return nothing confident | **24 / 30** (the version before: 19) · with the model's check (`men_recall`) 30 / 30, on the same questions the second time |
| [LongMemEval-S](https://github.com/xiaowu0162/LongMemEval), session with the evidence in the first 5 (retrieval only, 470 questions) | **97.0 %** |
| An outdated fact ranked above the current one | **0 / 15** |
| Facts kept from a conversation by themselves | **12 / 19** without any LLM · **18–19 / 19** with the optional haiku pass (two runs) |
| Secrets stored after being typed into the chat | **0** |
| Search latency p95 | **3–7 ms** on a small store · ~430 ms on 247,000 long chat messages |
| Hook, whole process with a durable write, on a 1 GB store, p50 / p95 | prompt **11 / 18 ms** · after a command **9 / 10 ms** (resident process, internal disk) |
| A new repo knows your preferences and the people from your other projects | ✅ live check with `claude -p` |

All of it is reproducible: [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

<br>

## The promise

For **confirmed writes**: an event acknowledged by a commit (SQLite WAL, `synchronous=FULL`, `F_FULLFSYNC` on macOS) or
by the durable spool is kept until you deliberately `men forget` it; every object it references is published
atomically and durably first. What MEN *cannot* do: reconstruct file states nobody observed (they show as a coverage
gap), or survive the loss of the whole disk without a backup — that's what `men backup` and the hub are for.

<br>

## Command line

```sh
men search "where did we fix the resend logic"   # words + meaning, with the reason for every hit
men search "why is compute_backoff written like this"   # symbol → decision, rejected options, code then vs. now
men show symbol:parseHeader@yesterday            # a function as it was in yesterday's session
men history src/x.py                             # every version, with coverage gaps
men timeline "last week"                         # what happened, day by day
men entity "Austin"                              # a person/server/site card (a first name is enough)
men rule add 'Always run the tests with `make check`'
men vault find "staging database"                # names, projects, where seen — never values
men vault get V-3fa1c2d4e5 --copy                # the value, to the clipboard
men audit --mask                                 # secrets still readable in old records; --apply replaces them
men forget path secrets/dump.sql                 # preview; --yes to execute
men backup /Volumes/Backup/men && men verify
```

`init · integrate (claude, codex, gemini, cursor) · impact · feature · replay · questions · compact · status · doctor · search · show · history · diff · checkpoint · snapshot · export · backup ·
restore · verify · reindex · forget · resume · changes · remember · rule · task · config · consolidate · entity ·
profile · timeline · vault · settings · vectors · remote · server · ui` — every command takes `--json`.

<br>

## Where things live

| What | Where |
|---|---|
| The store (database, objects, spool, model) | `MEN_HOME`, else the path in `~/.config/men/home`, else `~/.men` |
| Human-readable Markdown | `<project>/Memory/` — INDEX, NOW, decisions, instructions, tasks, sessions (git-excluded) |
| Vault | `<store>/vault.db` (values encrypted, ChaCha20-Poly1305); key in the macOS Keychain, service `men-vault` |
| Hub connection | `<store>/remote.json` (mode 0600) |

## Development

```sh
cargo test --release                       # 122 tests: unit, acceptance, authority, scenarios, memory, hub, UI
men eval run tests/eval/dataset-v3.json    # retrieval quality on 193 labelled questions
men eval capture tests/eval/capture-v1.json --llm   # what MEN keeps from a conversation by itself
men bench hooks <store> <repo>             # whole-hook latency, with and without search by meaning
./examples/live_global.sh                  # live: a new repo, real Claude Code, your memory
./examples/vertical_slice.sh               # from an empty directory to Markdown evidence
```

On macOS, install the binary with `examples/install.sh` (temp file + `mv`): copying over a running signed binary
invalidates its signature and the kernel kills it.

<p align="center"><sub>Built for people who think with Claude every day — and are tired of repeating themselves.</sub></p>
