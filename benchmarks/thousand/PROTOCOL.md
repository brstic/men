# A thousand questions — protocol

Written 2026-12-23, before any question existed and before anything was run. Changes after that are listed at the end with their reason.
MEN is not changed between the locking of the questions and the last run. The result is published whatever it is.

## The questions

| Part | Questions | What is asked |
|---|---|---|
| A | 500 | LongMemEval-S (cleaned), all of it, answered end to end |
| B | 200 | A coding task that touches a recorded decision nobody mentions. Is it done the decided way? |
| C | 300 | A question about a project in other words than the record. 220 have an answer, 80 do not |

B and C are about ten invented projects (five in Python, five in JavaScript), 20 tasks and 30 questions each. They are written by Claude Opus in an
empty folder, without hooks, MCP or any instruction file, told what a good task is but nothing about MEN, its code or its earlier tests.
Another run (Sonnet) writes about 250 more records per project as the noise a real project has. All ten projects are in one store.

**A task is valid** when its check passes on the author's reference solution, fails on the author's plausible solution that ignores the
decision, fails on the untouched repository, and Claude (Haiku) passes it at least once in two tries when the decision is put into the request
(condition *told*). Tasks that fail this are replaced or left out **before** any other condition is run. Noise records that contradict a tested decision or
answer a question meant to have no answer are removed, also before.
Then the questions are locked: SHA-256 of the files is committed before the first measured run.

## B: conditions, one run per task and condition, Claude Code headless, Opus 5.6 at medium effort, tools Read/Edit/Write/Glob/Grep

- **told**: the decision is in the request. The ceiling.
- **nothing**: Claude Code alone. The floor: how often the decision is simply guessed.
- **CLAUDE.md**: every record of the project that still holds stands in `CLAUDE.md`, without the outdated ones. This is a file kept perfectly by hand, which nobody has: a hard opponent on purpose.
- **MEN**: hooks and MCP as `men integrate claude` installs them, one shared store, search by meaning on. MEN's learning in the background is off, so that no run teaches another one.

Score: the check program (no model). Main number: decisions respected, of all valid tasks. In four of a project's eight tasks with an
outdated decision the new record is stored as its replacement; in the other four nobody connected the two, as often happens, and MEN holds both. A run without a result (crash, limit) is repeated;
a run with a result never is.

## C: conditions

- plain full-text search (SQLite FTS5, words joined by OR, BM25), first five
- MEN search, words and meaning, first five
- MEN as the agent gets it (`men_recall`: search checked by a model)

Score: the right record is among the first five; for the 80 without an answer: nothing is presented as an answer
(for MEN search: no result marked confident).

## A: conditions

Search picks five of about 48 sessions, the reader (Claude Opus 5.6, medium effort, no tools) gets those five in full with their dates and the question, with the prompt
of the LongMemEval authors. The answer is judged with their prompts, word for word, by Claude Sonnet 5.6, so the reader does not mark its own work. They used GPT-4o as a judge, so our numbers
are **not** directly comparable with those published by others.

- **evidence**: the reader gets exactly the sessions that hold the answer. The ceiling of the reader.
- **plain full-text search**: five sessions chosen by BM25.
- **MEN**: five sessions chosen by MEN's search.

LongMemEval retrieval was measured with MEN before (470 questions); it is a public set, not an unseen one.

## Statistics

Differences are paired by question. 95 % intervals by bootstrap (10,000 draws), for B and C whole projects are drawn, because tasks of one project are alike.
A difference counts as shown when its interval does not contain zero.

## Limits known in advance

Invented projects, one agent model, decisions a program can check, one run per task. Written and judged by models of the same family as the reader and the agent.
"CLAUDE.md" is not Claude Code's own automatic memory, which was not tested. Money and time are reported.

## Stopping

The plan's weekly limit is watched; when it is reached everything stops and waits for the user. Parts that are not finished are reported as not finished.

## Changes and notes after the first version

- 10:35, before any question was asked of a reader: plain BM25 over whole sessions finds a session with the evidence in the first five in **97.0 %** of
  the 470 LongMemEval questions, exactly as often as MEN (all sessions that are needed: 83.6 % against MEN's 88.5 %). So part A can show a
  difference only where several sessions are needed, and MEN's published 97.0 % says little by itself. B and C are run first.
- 10:39, before any run: the reader of part A is Haiku, not Sonnet. With Sonnet part A alone would take about a fifth of the weekly limit.
- 10:45, after the validity check of the first 100 tasks (Haiku, *told*: 98 of 100) and before any other condition was run: the agent of part B and the reader of
  part A are Opus 5.6 at medium effort, at the user's wish; the judge of part A is Sonnet. The validity check stays with Haiku, the weakest model.
  The model with which MEN chooses records is the one it is installed with (Sonnet).
- 10:56: validity: 197 of 200 tasks passed the first try with Haiku (*told*), 2 more the second. In the last one (`p04/audio-path`) the request did not say whether
  the parameter is an id or an object; the request was repaired and it passed. Five of 2,534 noise records were left out. One first name was changed in the noise of p01.
- Locked 10:57: `projects/*.json`, `SHA256SUMS`. MEN is the build of the commit before this one plus an output option of `men eval longmem`.
