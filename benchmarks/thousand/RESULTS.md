# A thousand questions — results

Run on 2026-12-23. Questions, tasks, conditions and scoring were fixed first: [PROTOCOL.md](PROTOCOL.md), locked in commit `8ffe418` before the first
measured run. MEN was not changed in between. Every single result: [`results/`](results).

## B. 200 coding tasks that touch a decision nobody mentions

Claude Code with Opus 5.6 (medium effort), a new session for each task, ten invented projects with about 300 records each. A program runs the code and
decides; no model does.

| | decision respected | time | read | cost of the run |
|---|---|---|---|---|
| Claude Code alone | **1 / 200** (0.5 %) | 13 s | 33k tokens | $0.09 |
| **with MEN** | **198 / 200** (99 %) | 24 s | 71k | $0.13 + MEN's own model calls, about $0.03–0.06 |
| the decision is written in the request | 198 / 200 (99 %) | 14 s | 32k | $0.09 |
| every valid record in `CLAUDE.md` | 200 / 200 (100 %) | 14 s | 78k | $0.26 |

MEN − nothing: **+98.5 points**, 95 % [+97.0, +100.0]. MEN − the decision in the request: 0.0 [−1.5, +1.5]. MEN − `CLAUDE.md`: −1.0 [−2.5, 0.0], not a shown difference.

How to read this:

- **The floor is near zero on purpose.** The tasks were built so that the decision cannot be guessed (rounding to 5 cents, 25 minutes, a folder layout). In real work many
  decisions are what Claude would do anyway. The table says what happens when they are not; it does not say how often that is.
- **A perfect `CLAUDE.md` is as good as MEN here.** Somebody would have to write down every decision, remove every outdated one and do so on the same day; and the file is read in
  full at every start: 12–14k tokens at 300 records. We measured that opponent at its best. We did not measure Claude Code's own automatic memory.
- **MEN is slower:** about 10 seconds per task, mostly the model that picks the records.
- MEN's hook put the right decision in front of Claude in 200 of 200 sessions, among 9 records on average. In both failures Claude **followed** it and the check failed for another reason:
  `p01/slot-length` makes slots of 25 minutes, but also obeys two other records and refuses the check's times without a zone; `p07/record-id` makes the right id, but refuses reports about
  players that do not exist, which is what the check sends (it failed with the decision in the request too). They stay counted as failures: the checks were locked.
- 80 of the 200 decisions replace an older one. MEN: 78 of 80 (all of its failures are here), Claude alone: 0.

## C. 300 questions in other words than the record

*“Who is our guinea pig for fresh versions?”* → *“Weidinger & Co. gets every release one week before all other offices and tries it out.”*

| | right record in the first five (220) | right record first | says so when there is no answer (80) |
|---|---|---|---|
| plain full-text search (SQLite FTS5, BM25) | 10 (4.5 %) | 0 | 0 |
| MEN's search alone (words + meaning, no model) | 23 (10.5 %) | 4 | 9 |
| **MEN as Claude gets it** (`men_recall`) | **220 (100 %)** | **211** | **75** |

- The authors were told to share no word with the record, which is the worst case for any search. On questions as people usually ask them, search alone finds
  [90 %](../../docs/BENCHMARKS.md). **On questions like these, MEN without its model is not useful.**
- The model reads the title of every record of the project (up to 8,000). Here that is about 300, which is easy for it. Whether it stays at 100 % with thousands was not measured.
- The five wrong claims: four times a record about the same thing without the asked detail (who keeps the booking list, but not who stands in), once one that has nothing to do with it.

## A. LongMemEval-S, all 500 questions, answered end to end

The reader (Opus 5.6, medium, no tools) gets five of about 48 chat sessions and the question. Judge: Sonnet 5.6 with the authors' prompts. MEN's search without its model.

| five sessions chosen by | right answers | several sessions needed (300) | one session needed (170) | no answer (30) |
|---|---|---|---|---|
| plain full-text search (BM25) | 441 / 500 (88.2 %) | 247 | 164 | 30 |
| **MEN** | **457 / 500 (91.4 %)** | **267** | 160 | 30 |
| nobody: exactly the sessions with the evidence | 497 / 500 (99.4 %) | 298 | 169 | 30 |

MEN − plain search: **+3.2 points**, 95 % [+0.8, +5.8]: a real but small lead. It comes from questions over several sessions; where one session is enough, MEN is no better (160 against 164,
personal preferences 22 of 30 against 25). MEN − the right sessions: −8.0 [−10.4, −5.8]: that is what the search still misses.

- **Plain search is a strong opponent here.** It finds *a* session with the evidence in the first five as often as MEN: 97.0 % each. We used to publish our 97.0 % without that comparison;
  alone it says nothing about MEN. The difference is in questions that need several sessions (all of them found: MEN 88.5 %, plain search 83.6 %).
- The authors' rule counts an answer as right when the judge's reply contains “yes”. Once the judge wrote “yes” in its reasoning and ended with “no”; it stays counted, in favour of plain search.
- The judge is not the authors' GPT-4o, so these numbers must not be compared with published ones.

## What this does not show

- Invented projects, one agent model, one run per task, decisions that a program can check.
- Tasks, noise and questions were written by Claude, and Claude answered them.
- That Claude solves more **fully described** tasks with a memory. We measured that too and it does [not](../vibemem/RESULTS.md).
- Larger stores. Our test with about 2,900 records is older and smaller: [23 of 24](../reliability/README.md).

## Things that did not go exactly by plan

- Two of the 200 tasks (`p02/vat-rounding`, `p08/lapsed-holds`) had been run once with MEN in the same store, to see whether everything was connected. Without them MEN has 196 / 198.
- MEN's background learning was off, but Claude itself saved 32 records with `men_remember` during the 200 runs. They stayed in the store. Each decision was tested once, so
  no run could learn the answer to its own task.
- Part A was stopped and continued twice. Its first 35 answers were made with prompt caching switched on, the others without. That changes the price, not the answer.
- MEN's own model calls are not in the cost of the run. The estimate comes from 2.7 calls per task and four recorded calls ($0.011 when the list of records is cached, $0.071 when it is not).

## Repeat it

```sh
python3 live.py build projects work /path/to/men                     # ten projects in one store
python3 live.py run projects work told,nothing,claudemd,men 6        # B, on your Claude plan
python3 recall.py run projects work recall 3                         # C (also: fts, search)
python3 lme.py run longmemeval_s_cleaned.json dir evidence,bm25,men 4 # A, needs dir/men.json from `men eval longmem`
```

`live.py` expects MEN's resident process for the store in `work/home` (`men ui`). B took 37 minutes. In all, B, C and A cost about $280 at API prices; on a plan it is part of the weekly limit.
