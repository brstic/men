<p align="center">
  <img src="docs/assets/hero.svg" alt="MEN: Claude forgets. MEN doesn't. Long-term memory for Claude Code" width="100%">
</p>

<p align="center">
  <b>Claude wakes up every session with amnesia. MEN does the heavy lifting.</b><br>
  Every decision and the reason behind it. Every code change Claude made. Every person, server and site.<br>
  Carried from session to session, and dropped in front of Claude the moment it matters.<br>
  About to break a rule you set last month? <b>MEN steps in before the push.</b><br><br>
  <i>Your disk, not our cloud. No new habits. No “as I mentioned earlier”. Never skips memory day.</i> 💪
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#what-it-remembers">What it remembers</a> ·
  <a href="#the-brain">The Brain</a> ·
  <a href="#by-the-numbers">Numbers</a> ·
  <a href="#men-hub-one-memory-every-machine">MEN Hub</a> ·
  <a href="#what-it-costs-and-what-it-cannot-do">Limits</a> ·
  <a href="docs/BENCHMARKS.md">Benchmarks</a>
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-single%20binary-dea584?style=flat-square&logo=rust&logoColor=white">
  <img alt="SQLite" src="https://img.shields.io/badge/SQLite-WAL%20%2B%20FTS5-0f80cc?style=flat-square&logo=sqlite&logoColor=white">
  <img alt="MCP" src="https://img.shields.io/badge/MCP-stdio%20%2B%20HTTP-7c5cff?style=flat-square">
  <img alt="Search works offline" src="https://img.shields.io/badge/search-offline-34c759?style=flat-square">
  <img alt="Tests" src="https://img.shields.io/badge/tests-122%20passing-34c759?style=flat-square">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-7c5cff?style=flat-square"></a>
  <a href="benchmarks/thousand/RESULTS.md"><img alt="Decisions respected: 198 of 200" src="https://img.shields.io/badge/decisions%20respected-198%2F200-34c759?style=flat-square"></a>
</p>

<p align="center">
  <a href="benchmarks/thousand/RESULTS.md"><img src="docs/assets/score.svg" alt="200 coding tasks, each touches a decision nobody mentions. Claude alone respected 1. Claude with MEN respected 198. Opus 5.6, decisions that cannot be guessed, locked in public before the first run, scored by a program." width="100%"></a>
</p>
<p align="center"><sub>Part of <a href="benchmarks/thousand/RESULTS.md">a benchmark of a thousand questions</a>, with its limits and every single score. <a href="#by-the-numbers">The short version</a>.</sub></p>

<p align="center">
  <img src="docs/assets/before-after.svg" alt="Illustration. Without MEN: Claude adds PayPal refunds in floats and has to be corrected again. With MEN: it gets three earlier decisions (Stripe only, integer cents, refunds to the original payment method) and does it right the first time." width="100%">
</p>

## Why MEN

Every new Claude Code session starts from zero. You explain the architecture again, repeat last Tuesday's decision, paste
the server address, and watch Claude suggest the library you already threw out. **You are the memory.** MEN takes that job.

- 🎧 **It just listens.** Hooks record prompts, edits, commands and test results as they happen. You change nothing.
- 🎯 **It brings the decision before the mistake.** On every request a model reads the titles of everything recorded and hands
  Claude what this task has to respect, with the reason and what was rejected.
- ▶️ **It picks up where you stopped.** Say *"continue"* and Claude gets what still holds, what changed on disk since, what is
  open, and the next step to check.
- 🔎 **Ask like a human.** *"Who is our guinea pig for fresh versions?"* finds the right note without sharing its words ([more below](#ask-like-a-human)).
- 🔐 **It keeps your secrets out of the notes.** Passwords and keys it recognizes go to an encrypted vault; everywhere else only a reference stays.
- 🧾 **It can prove it.** What it learns from a conversation must cite an event from that conversation, or it is thrown away.

<br>

## It steps in

<p align="center">
  <img src="docs/assets/guard.svg" alt="Illustration. Claude is about to run git push --force origin main. MEN stops the command and shows the recorded constraint, Never force-push main, with its reason. Claude opens a pull request instead." width="100%">
</p>

Before a command whose effect leaves your computer (a push, a deploy, a publish, a change on a server), the model checks it
against your records. If it breaks one, the command does not run and Claude is shown the record. It is an objection, not a lock:
if you really asked for this, Claude runs the same command again and it goes through.

<br>

## Quick start

You need [Rust](https://rustup.rs) and [Claude Code](https://claude.com/claude-code). Built and used daily on macOS; the Hub runs on Linux.

```sh
git clone https://github.com/brstic/men && cd men
cargo build --release
mkdir -p ~/.local/bin && ln -sf "$PWD/target/release/men" ~/.local/bin/men    # a folder on your PATH

men setup        # every Claude session, every git repo, search by meaning, the Brain
```

Open Claude Code in any repository and work as usual. Next time, just say **"continue"**.

`men setup` adds hooks, an MCP server and a short `CLAUDE.md` block, downloads the search-by-meaning model in the background
(~500 MB, once) and starts the Brain at http://127.0.0.1:7777. `--dry-run` shows the changes first; `--no-vectors` and
`--no-ui` skip parts; `men unintegrate claude --global` removes only MEN's own entries.

<details>
<summary><b>One project only, or other agents</b></summary>

```sh
cd ~/code/my-project && men init     # this folder only (--no-integrate: do not touch Claude Code's settings)
men integrate codex                  # also: gemini, cursor
```

A repository with an empty `.nomen` file at its root is never recorded. Codex was tried live (confirm the hooks there with
`/hooks`). Gemini CLI and Cursor are covered by tests against their documented formats, **not tried live yet**.
</details>

<br>

## What it remembers

| | |
|---|---|
| 🧠 **Decisions and reasons** | what was chosen, why, and what was rejected. Versioned, never silently overwritten |
| 📁 **Code, step by step** | the file versions it saw while Claude worked, diffs between any two moments, functions and classes in C, C++, PHP, Python, JavaScript and TypeScript (other languages as text) |
| 🧪 **Outcomes** | which tests passed or failed after which change, which commands broke, and the fix that made the same check pass |
| 💬 **Conversations** | your requests and Claude's answers, searchable, with recognized secrets removed before storing |
| 🙋 **You** | preferences and personal facts, valid in every project |
| 👥 **People and things** | colleagues, companies, servers, sites, devices. Mention one and Claude gets its card |
| 🗓️ **Time** | *"what did we do last week"*, *"in November"*: a day-by-day timeline with commits, releases and deploys |
| ⏰ **Reminders by situation** | *"when we get to billing, remind me of the VAT"*: silent until that work comes, then Claude tells you |
| ⌛ **Things that end** | *"this week I work from home"* is kept with its last day and stops being true after it |
| 🔐 **Secrets** | passwords, API keys, tokens and `.env` values in an encrypted vault. Claude gets a value only when your own message asks for it |

*"Remember that…"*, *"always…"*, *"never…"*, *"my e-mail is…"* are kept the moment you say them, without a model. Rules become
binding only when **you** confirm them; Claude can propose a rule or ask to forget something, never do it for you.

<br>

## Ask like a human

You never remember the exact words. Real questions from the benchmark, and the record MEN put first:

| You ask | MEN brings |
|---|---|
| *Who is our guinea pig for fresh versions?* | Weidinger & Co. gets every release one week before all other offices and tries it out. |
| *What made some buyers get billed twice last winter?* | The double charges in January came from the browser's back button, which sent the payment form a second time. |
| *Am I allowed to paste a snippet from a strongly copyleft project?* | The library is under the EUPL 1.2, and code under the GPL-3 must not be copied into it. |
| *Why did the machines keep freezing at the same spot late in the day when the weather was fine?* | Robots stopped in aisle 9 every afternoon because the low sun blinded their front camera. |

Plain full-text search found none of these four, and 10 of all 220. **MEN found 220 of 220.** When nothing recorded answered the
question, it said so 75 of 80 times.

<br>

## The Brain

`men ui` shows your memory as a living network: you in the middle, projects, people, machines and memories as neurons. When
Claude works in a project, its neuron lights up.

<p align="center">
  <img src="docs/assets/ui-brain.webp" alt="The Brain: you in the center, projects, people and memories as neurons (demo data)" width="100%">
</p>
<p align="center">
  <img src="docs/assets/ui-knowledge.webp" alt="Knowledge: every decision, fact and preference across projects (demo data)" width="49%">
  <img src="docs/assets/ui-project.webp" alt="A project: its small brain, where you left off, key facts (demo data)" width="49%">
</p>
<p align="center"><sub>Screenshots show invented demo data.</sub></p>

| | |
|---|---|
| **Me** | what MEN knows about you, and the cards of people and things: edit, pin or hide |
| **Knowledge** | everything, across projects. *To review* holds what MEN could not decide alone: **Correct · Edit · Dismiss** |
| **Vault** | names, projects and where a secret was seen; the value only when you ask for it |
| **Project** | where you left off, key facts, timeline, tests, and a time machine for files |
| **⌘K** | ask anything: *"who builds the cables"*, *"why…"*, `"exact string"` |

It listens on 127.0.0.1 only, rejects foreign `Host` headers and needs a per-start token for every action.

<br>

## By the numbers

<p align="center">
  <img src="docs/assets/numbers.svg" alt="200 coding tasks that touch a decision nobody mentions. Claude alone respects 1 of 200, with MEN 198 of 200, with a perfect CLAUDE.md 200 of 200. 220 of 220 questions found the right record, 75 of 80 questions without an answer were recognized, LongMemEval answers right 91.4 % against 88.2 % with plain search, 16 of 16 rule-breaking commands stopped." width="100%">
</p>

**A thousand questions**, locked in a public commit before the first run and published as they came out
([results, limits, every single score](benchmarks/thousand/RESULTS.md)):

| | with MEN | without | best alternative we tested |
|---|---|---|---|
| **200 coding tasks** that touch a decision nobody mentions | **198** | 1 | 200: a perfect `CLAUDE.md` |
| **220 questions** in other words than the record | **220** | – | 10: plain full-text search |
| **80 questions** nothing recorded answers: says so | **75** | – | 0: plain full-text search |
| **500 questions** of [LongMemEval-S](https://github.com/xiaowu0162/LongMemEval), answered from five sessions picked by search | **457** | – | 441: plain full-text search |

Read them right:

- **The tasks were built so that the decision cannot be guessed.** That is why Claude alone gets almost none. In your project it will guess some.
- **A `CLAUDE.md` that somebody keeps *perfectly* does the job too:** every decision written down, every outdated one removed, the same day.
  MEN is for everyone who does not.
- **MEN took about 10 seconds longer per task,** because a model picks the records. Without that model, search alone finds 23 of those 220.
- **Ten invented projects, about 300 records each,** written by Claude and solved by Claude. With 2,900 records an older, smaller test gave
  [23 of 24](benchmarks/reliability/README.md).
- **It does not make Claude smarter.** On separate, fully described tasks: 77 % solved with and without ([results](benchmarks/vibemem/RESULTS.md)).

<details>
<summary><b>More measurements</b></summary>

| | |
|---|---|
| Must-have records shown, on real past requests | **73 %** (before: 10 %). One run gave 83 %; repeating it gave 73–74 % |
| Commands that break a recorded rule, stopped | **16 / 16**; of 18 allowed ones 1 was stopped, and that one did break the rule |
| Right record in the first five, 60 unseen questions in more ordinary words, search alone | **54 / 60** (before: 49 · plain full-text search: 24) |
| An outdated fact ranked above the current one | **0 / 15** |
| Facts kept from a test conversation | 12 / 19 without a model · 18–19 / 19 with it · 0 of 2 secrets stored |
| Hook with a durable write, 1 GB store, median / p95 | prompt 11 / 18 ms · after a command 9 / 10 ms (without the model's answer, see below) |
| LongMemEval-S, a session with the evidence in the first five | 97.0 %, and **plain full-text search gets the same 97.0 %**. We used to show it as an achievement; it is not |

</details>

Every method, bad result and way to repeat it: [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

<br>

## What it costs and what it cannot do

- **A prompt waits for the model.** It answers in 4–6 s (p95 under 8 s) and reads about 16k tokens at 300 records, 35k at 700 and 230k
  at 2,900, mostly from the cache. It runs on your own Claude plan, at most 300 questions a day. Without it, search alone answers: `men feature judge off`.
- **The store is on your disk, but the model is Claude.** Record titles, your request, outgoing commands, changes and new parts of
  conversations go to it through `claude -p`, with recognized secrets removed. `men settings set llm_consolidation off` turns off every
  such call; recording, search and the Brain keep working.
- **It misses things.** On real past requests it showed 73 % of the records that mattered, not all of them.
- **Secrets are recognized by patterns.** One that looks like ordinary text can slip through; `men audit` looks for them.
- **It cannot rebuild what nobody saw.** File states between two observations show up as a gap, not a guess.
- **It does not survive a dead disk without a copy.** That is what `men backup` and the Hub are for.

<br>

## MEN Hub: one memory, every machine

Install MEN on a server and every machine you work on shares one memory: a decision made on the laptop is known on the
desktop; a person you mentioned at work is known at home. Each machine keeps its full local store, so recording and search
work offline, and the hub syncs in the background.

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

- **Same repository, same project:** clones on different machines are matched by their git root commit.
- **What travels:** projects, memories, the timeline, tasks and handoffs, people and things, and *forgetting*:
  `men forget` on one machine is carried out on all of them. **What stays:** file contents, snapshots and the vault.
- **Use it from anywhere:** the hub serves the Brain UI (sign in with a token) and an MCP endpoint at `/mcp`:
  `claude mcp add --transport http men-hub https://men.example.com/mcp --header "Authorization: Bearer men_…"`
- **Safe by default:** tokens are stored as hashes, connecting a machine is a user-only action (Claude's shell
  cannot do it), plain HTTP is refused except on localhost.

Without Docker: `sudo deploy/install-server.sh men.example.com` (Debian/Ubuntu; builds, installs a systemd service
and Caddy). Everything else: [docs/OPERATIONS.md](docs/OPERATIONS.md#men-hub).

<br>

## How it works

<p align="center">
  <img src="docs/assets/flow.svg" alt="1 Listens: hooks catch prompts, edits, commands and test results. 2 Remembers: journal, file snapshots and an encrypted vault on your own disk. 3 Chooses: a model reads every title and picks what the task has to respect. 4 Steps in: Claude gets the decision and its reason; a bad push gets an objection." width="100%">
</p>

One Rust binary with SQLite inside. No API key, no Docker, no service you have to keep alive.

<details>
<summary><b>The wiring</b></summary>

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
</details>

<details>
<summary><b>What happens under the hood</b></summary>

- **Search.** Words (SQLite FTS5, trigrams, Serbian and English word forms) plus meaning
  ([potion-multilingual-128M](https://huggingface.co/minishlab/potion-multilingual-128M), 101 languages, local). Every hit says why it matched.
- **The model that chooses** (`claude -p`, Sonnet, no tools) names the records a request must respect, checks outgoing commands, and looks
  at changes afterwards.
- **Learning from a conversation.** When a session ends or goes quiet, Haiku reads the new part and proposes memories, at most 40
  calls a day. Near-duplicates are dropped.
- **Automatic review.** Opus reads what was proposed next to similar entries: keeps, fixes, merges or drops. A drop can be undone. Rules
  are never decided by a model.
- **Checked before shown.** A memory that names a file, symbol or command is compared with the code as it is now: holds, changed, or gone.
- **Questions written ahead.** The background model writes which questions a memory answers, so it is found by words it does not contain.
- **Proven recipes.** A check fails, files change, the same check passes: MEN keeps the symptom and the real change, and shows it when
  that failure returns.
- **It learns from use.** Shown records get a verdict: used, fitting or beside the point. Beside the point in three conversations and it
  steps back until its subject comes up. Rules, preferences and constraints never step back.
- **A slow disk does not silence it.** Record lists and session state have a copy in `~/.config/men/near`.
- **It can measure itself.** `men impact --hold-back 15` keeps memory out of 15 % of prompts and compares. Off by default.
</details>

<details>
<summary><b>The 14 MCP tools</b></summary>

`men_resume` · `men_recall` · `men_read` · `men_remember` · `men_checkpoint` · `men_changes` · `men_entity` · `men_profile` ·
`men_timeline` · `men_replay` · `men_forget_request` · `men_vault_find` · `men_vault_get` · `men_vault_save`. Details: [docs/MCP.md](docs/MCP.md).
</details>

**The promise.** An event acknowledged by a commit (SQLite WAL, `synchronous=FULL`, `F_FULLFSYNC` on macOS) or by the durable spool
stays until you deliberately `men forget` it.

Architecture: [docs/ADR-001-architecture.md](docs/ADR-001-architecture.md) · Integration: [docs/INTEGRATION.md](docs/INTEGRATION.md) ·
Running it: [docs/OPERATIONS.md](docs/OPERATIONS.md) · Status: [STATUS.md](STATUS.md)

<br>

## Command line

```sh
men search "where did we fix the resend logic"   # words + meaning, with the reason for every hit
men show symbol:parseHeader@yesterday            # a function as it was yesterday
men history src/x.py                             # every version it saw, with gaps
men timeline "last week"                         # what happened, day by day
men entity "Austin"                              # a person, server or site (a first name is enough)
men rule add 'Always run the tests with `make check`'
men vault find "staging database"                # names, projects, where seen; never values
men vault get V-3fa1c2d4e5 --copy                # the value, to the clipboard
men audit --mask                                 # secrets still readable in old records; --apply replaces them
men forget path secrets/dump.sql                 # preview; --yes to do it
men backup /Volumes/Backup/men && men verify
```

`men --help` lists the rest; every command takes `--json`.

<details>
<summary><b>Where things live</b></summary>

| What | Where |
|---|---|
| The store (database, file versions, model) | `MEN_HOME`, else the path in `~/.config/men/home`, else `~/.men` |
| Readable Markdown | `<project>/Memory/`: index, decisions, instructions, tasks, sessions (kept out of git) |
| Vault | `<store>/vault.db` (ChaCha20-Poly1305). Key in the macOS Keychain; on Linux in `<store>/vault.key`, readable only by you |
| Hub connection | `<store>/remote.json` (mode 0600) |
</details>

<details>
<summary><b>Development</b></summary>

```sh
cargo test --release                                # 122 tests: unit, acceptance, authority, scenarios, memory, hub, UI
men eval run tests/eval/dataset-v3.json             # search quality on 273 labelled questions
men eval capture tests/eval/capture-v1.json --llm   # what MEN keeps from a conversation by itself
men bench hooks <store> <repo>                      # time of a whole hook
./examples/live_global.sh                           # live: a new repo, real Claude Code, your memory
```

On macOS, replace an installed binary with `examples/install.sh`, not `cp`: copying over a running signed binary breaks its
signature and the system kills it.
</details>

<br>

<p align="center">
  <img src="docs/assets/icon.svg" alt="" width="96"><br>
  <b>Stop being Claude's memory.</b><br>
  <sub>Built for people who work with Claude every day and are tired of repeating themselves. <a href="LICENSE">MIT license</a>.</sub>
</p>
