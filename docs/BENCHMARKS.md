# Measurements

**Repeat them yourself:** `benchmarks/run_public.sh` (no account, no model calls, ~10 minutes; your own store is not touched).

**Does it make an agent solve more?** Not shown: 77.2 % solved without memory, 77.2 % with v3, 78.9 % with v2 (19 repository tasks,
3 runs each, all differences within chance). See [benchmarks/vibemem/RESULTS.md](../benchmarks/vibemem/RESULTS.md).

## 2026-12-23 — a thousand questions

Locked in a public commit before the first run; all results, limits and per-question files: [benchmarks/thousand](../benchmarks/thousand/RESULTS.md).

| | MEN | without | best alternative tested |
|---|---|---|---|
| 200 coding tasks that touch a decision nobody mentions (Opus 5.6) | 198 | 1 | 200 (perfect `CLAUDE.md`) |
| 220 questions in other words than the record, first five | 220 (without its model: 23) | | 10 (plain full-text search) |
| 80 questions without an answer: says so | 75 | | 0 |
| LongMemEval-S answered end to end, 500 | 457 | | 441 (BM25); 497 with exactly the right sessions |

## 2026-12-22 — reliability

Are earlier decisions respected by a new session: 23/24 on a project of 2,900 records (the version before: 10/24 and 0/12, no memory: 3/48).
Method, all runs and limits: [benchmarks/reliability](../benchmarks/reliability/README.md).

## 2026-12-22 — MEN v3: search

### Unseen questions, first run

An agent that saw only the fictional project (files, memories, events — not MEN's code, not the earlier questions) wrote two
sets. Each was locked (SHA-256) before anyone read it and before its first run; the code was committed before that run.
R@5: the right record is among the first five. No-answer: nothing is presented as a confident answer.

| Set | R@5 | R@1 | MRR | no-answer |
|---|---|---|---|---|
| **held-out 8** (60 + 30), v3 | **54/60 (90 %)** | 48/60 | 0.840 | 24/30 |
| … v3 without the written questions | 50/60 | 40/60 | 0.730 | 24/30 |
| … v3, words only | 49/60 | 36/60 | 0.683 | 28/30 |
| … the version before (v2) | 49/60 | 39/60 | 0.714 | 19/30 |
| … plain FTS | 24/60 | | | |
| **held-out 7** (60 + 15), v3 as it was then | 52/60 (87 %) | 41/60 | 0.763 | 12/15 |
| … after the fixes its misses led to (no longer unseen) | 56/60 | 45/60 | 0.824 | 15/15 |

The plan's 90 % is reached on the last set, exactly at the line: with 60 questions the uncertainty is about ±8 points, and the
two sets together give 106/120 (88 %). **What is still weak:** one unseen no-answer question in five gets something marked
confident; the 26/26 on the development set was too optimistic. Two attempts to fix it (lower confidence when a word of the
question is recorded nowhere) cost far more right answers than they gained and were dropped.

What changed: questions a record answers are written ahead of time by the background model (`src/asked.rs`) and have their own
index; a match only through them is a lead (score kept below "confident", at most two among the first five); failures are also
found by meaning; a file found by its purpose lists its functions; confident is 5.5 instead of 5.0. Development set (273
questions): R@5 234 → 240/247, R@1 193 → 195, no-answer 26/26, 41 right answers (was 27) below the confidence line.
Files: `tests/eval/heldout7.json`, `heldout8.json`, `docs/results/heldout*-first-run-*.json`; the written questions used in the
runs: `tests/eval/asked-v3.json` (Haiku; it never saw the test questions).

### LongMemEval-S, retrieval only

470 questions, each with its own ~50 chat sessions (246,750 messages in all), every message stored as MEN stores a real
session. Is the session with the evidence found? No model answers anything, so these are **not** the paper's QA scores.

| | any@1 | any@5 | any@10 | all@5 | all@10 |
|---|---|---|---|---|---|
| words + meaning | 87.7 % | **97.0 %** | 98.9 % | 88.5 % | 93.8 % |
| words only | 82.6 % | 96.0 % | 97.4 % | 83.0 % | 90.9 % |
| control: every history is asked somebody else's question | 6.4 % | 22.8 % | 38.7 % | 8.9 % | 15.7 % |

**Plain BM25 over whole sessions (SQLite FTS5, words joined by OR) gets the same any@5: 97.0 %**, and 83.6 % all@5 (measured 2026-12-23,
`benchmarks/thousand/lme.py bm25`). So the 97.0 % shows no advantage of MEN; the 88.5 % for questions that need several sessions does.

Weakest: preferences (30 questions), 76.7 % in the first five. "all": every session the answer needs. **Latency here is bad**:
p50 59 ms, p95 427 ms, because the word index is shared by all 470 projects and is filtered by project afterwards.

### Hook latency on a real store (≈ 1 GB, 90,000 events)

Whole processes on an internal disk, durable write included; other work was running (load average 12–17 on 10 cores).

| | prompt p50 / p95 | after a command p50 / p95 | session start p50 / p95 |
|---|---|---|---|
| answered by the resident process | 11 / **18 ms** | 9 / **10 ms** | 10 / **11–12 ms** |
| each hook by itself | 23 / 37 ms | 17 / 19 ms | 18 / 25 ms |

At a load of 25–45 the resident numbers were 21 / 35 ms and 11 / 19 ms; while it encodes a batch of new vectors, 27 / 70 ms.
The plan's 12 ms (p95) is reached after a command and at session start, **not for prompts**; its 2 ms for a search is
**not reached** either (~3–5 ms at the median). A project column in the word index and a prefix index were tried on a copy of
the store and gave too little to be worth it. On the external USB disk every hook also waits for that disk. Results before and after the speedup are identical on 45 queries
against a copy of the real store. `men compact` made that store 23 % smaller (1,028 → 789 MB), and about
30 MB more with packed checkpoints; **the target was half**. Indexing only the first six repeats of a word per file saved another 73 MB
and changed nothing on the question sets, but on the real store it put older versions of long files above the current one,
so it was dropped.

All measurements are real, produced by the commands listed below. Nothing is estimated.

## Environment

- hardware: Apple M5
- cores: 10
- memory_bytes: 17179869184
- os: 27.2.1
- filesystem: File System Personality: APFS; Protocol: USB; Solid State: Info not available;
- durability: SQLite WAL synchronous=FULL, fullfsync=true ; objects: fsync(F_FULLFSYNC on macOS) + rename + fsync dir
- men_version: 0.1.0

Note: corpora and stores are on `/Volumes/WORK` (external USB APFS SSD). Hook latency includes process startup.

## 10k corpus
- files (examined): **10002**, size 56.1 MB, repetitions: 200
- commands: `men bench gen /Volumes/WORK/MEN/bench/corpus-10k N SEED && men bench run /Volumes/WORK/MEN/bench/corpus-10k /Volumes/WORK/MEN/bench/home-10k-final6 200`

| Measurement | Result | Target |
|---|---|---|
| Cold start (first `men status`) | 3.36 ms |  |
| Warm start `men status` | p50 3.42 · p95 3.58 · p99 3.8 · max 3.8 (n=20) ms |  |
| Whole hook process: PostToolUse(Write) + file snapshot + durable ACK | p50 15.07 · p95 17.38 · p99 19.2 · max 52.39 (n=200) ms | p95 < 50 ms |
| Whole hook process: UserPromptSubmit (+ delta recall) | p50 11.47 · p95 12.83 · p99 13.91 · max 13.91 (n=50) ms | p95 < 50 ms |
| Hook in an uninitialized directory (no-op) | p50 3.34 · p95 3.48 · p99 3.5 · max 3.5 (n=30) ms |  |
| In-process durable ACK (commit, WAL, FULL, F_FULLFSYNC) | p50 0.7 · p95 1.67 · p99 3.03 · max 10.25 (n=200) ms |  |
| Exact symbol lookup (in process) | p50 0.28 · p95 0.3 · p99 0.53 · max 0.79 (n=60) ms | p95 < 50 ms |
| Exact symbol lookup (whole CLI process) | p50 3.89 · p95 4.49 · p99 7.48 · max 7.48 (n=15) ms |  |
| First-result accuracy (exact symbol) | 60/60 |  |
| Lexical recall top-10 (in process) | p50 23.9 · p95 25.43 · p99 25.81 · max 25.81 (n=40) ms | p95 < 150 ms |
| First lexical result (in process) | p50 23.7 · p95 25.45 · p99 25.57 · max 25.57 (n=40) ms |  |
| Time to searchable after changing 1 file (hook + drain + search, 3 processes) | p50 31.41 · p95 112.92 · p99 112.92 · max 112.92 (n=10) ms |  |
| Initial scan (snapshot of all allowed files) | 3731.0 ms · 2681.0 files/s · 15.0 MB/s |  |
| Initial index (FTS + trigram + tree-sitter) | 6618.0 ms · 9538 objects · 314169 symbols · 1441.0 obj/s |  |
| Worker idle CPU (10 s) | 0.1 % |  |
| Peak RSS (largest process) | scan 31680 KB · index 313552 KB |  |
| Object deduplication | 10002 files → 9538 objects |  |
| Disk | MEN_HOME 245 MB (database 192 MB, objects 54 MB) · amplification 4.38× |  |

Four sessions send hooks during the initial scan (25 PostToolUse each):

- session 0: p50 14.86 · p95 35.53 · p99 86.71 · max 86.71 (n=25) ms · parallel second scan skipped (lock): True
- session 1: p50 14.7 · p95 29.46 · p99 122.33 · max 122.33 (n=25) ms
- session 2: p50 15.39 · p95 31.06 · p99 83.61 · max 83.61 (n=25) ms
- session 3: p50 15.06 · p95 37.85 · p99 84.5 · max 84.5 (n=25) ms

## 100k corpus
- files (examined): **100002**, size 575.0 MB, repetitions: 200
- commands: `men bench gen /Volumes/WORK/MEN/bench/corpus-100k N SEED && men bench run /Volumes/WORK/MEN/bench/corpus-100k /Volumes/WORK/MEN/bench/home-100k-final2 200`

| Measurement | Result | Target |
|---|---|---|
| Cold start (first `men status`) | 3.69 ms |  |
| Warm start `men status` | p50 3.37 · p95 3.83 · p99 3.92 · max 3.92 (n=20) ms |  |
| Whole hook process: PostToolUse(Write) + file snapshot + durable ACK | p50 15.87 · p95 19.02 · p99 23.95 · max 34.64 (n=200) ms | p95 < 50 ms |
| Whole hook process: UserPromptSubmit (+ delta recall) | p50 16.2 · p95 17.83 · p99 20.41 · max 20.41 (n=50) ms | p95 < 50 ms |
| Hook in an uninitialized directory (no-op) | p50 3.17 · p95 3.37 · p99 3.37 · max 3.37 (n=30) ms |  |
| In-process durable ACK (commit, WAL, FULL, F_FULLFSYNC) | p50 0.7 · p95 1.93 · p99 3.1 · max 6.75 (n=200) ms |  |
| Exact symbol lookup (in process) | p50 2.13 · p95 2.43 · p99 4.6 · max 6.33 (n=60) ms | p95 < 50 ms |
| Exact symbol lookup (whole CLI process) | p50 8.53 · p95 9.52 · p99 11.85 · max 11.85 (n=15) ms |  |
| First-result accuracy (exact symbol) | 60/60 |  |
| Lexical recall top-10 (in process) | p50 51.17 · p95 57.96 · p99 71.5 · max 71.5 (n=40) ms | p95 < 150 ms |
| First lexical result (in process) | p50 49.99 · p95 52.12 · p99 52.16 · max 52.16 (n=40) ms |  |
| Time to searchable after changing 1 file (hook + drain + search, 3 processes) | p50 64.84 · p95 143.13 · p99 143.13 · max 143.13 (n=10) ms |  |
| Initial scan (snapshot of all allowed files) | 58910.0 ms · 1698.0 files/s · 9.8 MB/s |  |
| Initial index (FTS + trigram + tree-sitter) | 275866.0 ms · 94928 objects · 3128420 symbols · 344.0 obj/s |  |
| Worker idle CPU (10 s) | 0.1 % |  |
| Peak RSS (largest process) | scan 67408 KB · index 424992 KB |  |
| Object deduplication | 100002 files → 94928 objects |  |
| Disk | MEN_HOME 2429 MB (database 1883 MB, objects 546 MB) · amplification 4.22× |  |

Four sessions send hooks during the initial scan (25 PostToolUse each):

- session 0: p50 14.37 · p95 26.48 · p99 101.13 · max 101.13 (n=25) ms · parallel second scan skipped (lock): True
- session 1: p50 11.76 · p95 45.11 · p99 85.61 · max 85.61 (n=25) ms
- session 2: p50 10.19 · p95 33.56 · p99 103.87 · max 103.87 (n=25) ms
- session 3: p50 11.8 · p95 25.05 · p99 91.0 · max 91.0 (n=25) ms

## Search quality — question set v2 (`tests/eval/dataset-v2.json`)

122 questions (108 with a known answer, 14 negative ones that must not get a confident answer). Baseline = plain FTS (bm25, no expansion, intent or authority).

| Metric | MEN (lexical) | Plain FTS |
|---|---|---|
| Recall@1 | **98/108** | 50/108 |
| Recall@5 | **105/108** | 80/108 |
| MRR | **0.938** | 0.576 |
| Negative questions correct (no false hit) | **14/14** | 3/14 |
| Exact symbol in 1st place | 12/12 | — |
| Stale fact shown as active | 0 | — |
| Stale version above the current one (n=6) | 0 | 4 |
| Wrong worktree above the answer (n=4) | 0 | 3 |
| Context used (tokens, estimate) | p50 640.0 · p95 824.0 · p99 881.0 · max 926.0 (n=122) | — |

Handoff: open items carried over 2/2, changes detected 1/1, claims with valid evidence 2/2, 400 tokens.

By question kind (Recall@1 / Recall@5 / MRR):

| Kind | n | MEN | Plain FTS |
|---|---|---|---|
| as_of | 5 | 4/5 / 5/5 / 0.867 | 3/5 / 4/5 / 0.7 |
| constraint | 4 | 4/4 / 4/4 / 1.0 | 3/4 / 4/4 / 0.875 |
| event | 6 | 5/6 / 6/6 / 0.917 | 4/6 / 6/6 / 0.806 |
| exact_string | 5 | 5/5 / 5/5 / 1.0 | 5/5 / 5/5 / 1.0 |
| exact_symbol | 12 | 12/12 / 12/12 / 1.0 | 7/12 / 12/12 / 0.704 |
| heldout | 14 | 8/14 / 11/14 / 0.679 | 0/14 / 3/14 / 0.095 |
| hex | 5 | 5/5 / 5/5 / 1.0 | 4/5 / 5/5 / 0.9 |
| paraphrase | 9 | 9/9 / 9/9 / 1.0 | 1/9 / 2/9 / 0.167 |
| qualified | 8 | 8/8 / 8/8 / 1.0 | 5/8 / 8/8 / 0.792 |
| stale | 6 | 6/6 / 6/6 / 1.0 | 1/6 / 5/6 / 0.472 |
| tried | 6 | 5/6 / 6/6 / 0.917 | 3/6 / 5/6 / 0.611 |
| where | 12 | 12/12 / 12/12 / 1.0 | 3/12 / 6/12 / 0.361 |
| why | 12 | 12/12 / 12/12 / 1.0 | 10/12 / 11/12 / 0.875 |
| worktree | 4 | 3/4 / 4/4 / 0.875 | 1/4 / 4/4 / 0.488 |

`heldout` questions were written after the lexicon and ranking were frozen — the only honest indicator of generalization. The other kinds are overestimated to the extent that the lexicon was extended with knowledge of those questions.

Semantic mode: not installed (only the lexical mode was measured). The set is synthetic; misses are listed in STATUS.md.

## Notes on interpretation (2026-11-30)

- The tables above were re-measured on 2026-11-30 at 02:31–02:37 with the **final version** (after all fixes that night).
  Targets (warm system, 100k files, measured at 02:56): p95 overhead on a small tool hook **19.0 ms** (< 50), p95 exact lookup
  **2.4 ms** (< 50), p95 typical lexical recall **58 ms** (< 150) — met, measured on an external USB SSD. The hook is ~2.5 ms slower than
  in the 01:00 measurement (17.3 ms) because of the additional secret rules; scan 1,763 files/s, index 395 obj/s, disk 4.22×.
- Compared with 2026-11-29: disk 5.8× → **4.2×** the corpus (position-less trigram index), initial index 280 → **357 obj/s** at 100k
  (972 → 1455 obj/s at 10k; cached SQL statements, `synchronous=NORMAL` and less frequent checkpoints for derived indexes only).
  Lexical recall is slower than before (at 10k p95 8 → 26 ms) because ranking v2 does more work (concept coverage, windows,
  supersede chains) — in exchange, Recall@1 on evaluation v2 rises from 64/108 to 98/108.
- **Hook during the initial scan** of a large repo (4 parallel sessions, 100k files): p95 60–230 ms in the main measurement above.
  The cause was SQLite's default busy handler (it sleeps up to 100 ms and oversleeps the short windows between scanner batches).
  With a 2 ms check (hook connections): **p50 7–16 ms, p95 37–78 ms** in a separate measurement, and in the final main measurement
  (table above) **p95 18–20 ms** per session; 0 events in the spool
  (`docs/results/result-100k-scan.json`, `men bench run <corpus> <home> 0 scan-only`). Final version, 10k files, three consecutive
  `scan-only` runs (02:46): **p50 9–13 ms, p95 19–32 ms, max 36 ms**. There is variance: one full run the same night measured
  p95 75–99 ms in this phase (the machine was doing other work), so the 50 ms target holds typically here, not as a guarantee.
- The initial index of 100k files takes ~4.4 min; it is bound by writes to the USB disk (in the `men reindex` measurement: 192 s CPU out of 430 s wall).
  Hooks and the handoff do not wait for the index (received ≠ searchable).
- The synthetic corpus is dense (31 symbols per file, a 45-word vocabulary) — the worst case for FTS and the symbol table. On the real
  store (8 projects, 2.7k files, 8.6k events) the database is 53 MB, and the whole hook process on real data (final version,
  idle machine, after the secret rules were extended): PostToolUse p50 12 ms / p95 15 ms, PreToolUse p50 15 ms / p95 15 ms,
  UserPromptSubmit with a long prompt p50 28 ms / p95 36 ms, SessionStart (with handoff) p50 15 ms. (Before those rules: 10 / 10 / 24 ms;
  the difference is compiling the additional regular expressions at process start.)
- Semantic (embeddings) mode is not implemented and was not measured.
- **First-result accuracy of 59/60** in earlier measurements was a sampling error, not a search error: the sample included a symbol that
  exists only in an old version of a file the benchmark itself modifies (`bench_hot.py`), so the search correctly returns nothing. The sample now takes only
  symbols from current files; both corpora were re-measured (10k at 02:49, 100k at 02:56): **60/60**.


## Eval v2 — hybrid (words + meaning), 2026-12-13

`men eval run tests/eval/dataset-v2.json <dir>` (hybrid) and `… --lexical`:

| | words only | hybrid |
|---|---|---|
| Recall@1 | 98/108 | 98/108 |
| Recall@5 | 105/108 | **106/108** |
| MRR | 0.938 | **0.944** |
| negatives (no false hit) | 14/14 | 14/14 |
| held-out Recall@5 | 11/14 | **12/14** |
| latency p50 / p95 | 1.2 / 2.9 ms | 1.9 / 4.1 ms |

Model: `potion-multilingual-128M` (Model2Vec), loading takes 13.6 s cold / 1.2 s warm (which is why `men ui` keeps it loaded), encoding
~70 µs per sentence. Indexing the real store (87,400 records) takes 22 s.

## 2026-12-14 — eval v3, automatic memory, hook latency, live check

### Eval v3 (`tests/eval/dataset-v3.json`, generated by `gen_v3.py`): 193 questions

v2 plus 71 harder questions: English questions about Serbian knowledge and back (21), the user's own facts (7),
people and servers recorded in facts (10), a time window named in the question (5), facts that changed (6),
code found by description only (10), and 12 more plausible questions with no answer.
`men eval run tests/eval/dataset-v3.json [dir] [--lexical]` → `docs/results/eval-v3.json`, `eval-v3-lexical.json`.

| | hybrid | words only | plain FTS |
|---|---|---|---|
| Recall@5 (167 answerable) | **163** | 159 | 111 |
| Recall@1 | **145** | 143 | 66 |
| MRR | **0.911** | 0.900 | 0.500 |
| no-answer questions with nothing confident | **26/26** | 26/26 | 3/26 |
| outdated version ranked above the current one | **0/15** | 0/15 | 8/15 |
| held-out (14, never used for tuning) | 12/14 | 11/14 | 4/14 |
| search latency p95 | 3.5 ms | 2.5 ms | |

Per category (hybrid, R@5): cross-lingual 21/21, people 9/10, personal 6/7, period 5/5, changed facts 6/6,
description-only code 10/10. Remaining misses: "what laptop does the user have" (the memory says "Radim na MacBook…",
no shared word, and the meaning match is too weak), "Markov mejl" (Serbian possessive of a name in a search, not an
entity lookup), and the two held-out misses below.

What changed to get there (all general, none aimed at a question): the reverse lexicon direction now understands
English inflection (`signed` → `sign` → `potpis*`), lexicon v3 (40 product/ops terms), a boost for the user's own
memories when the question is about the user ("my …", "the user …", "moj …"), and a period in the question
("in the last 10 days") filters results to that window, listing what was recorded there when the question has no
other topic. Honesty note: three lexicon entries that I had added while looking at a held-out question
("ističe", "rok", "važi") were removed again, so held-out stays a held-out: 12/14, the same as v2.
v2 with the same build: R@5 106/108, R@1 97/108 (was 98), MRR 0.940 (was 0.944).

### Automatic memory (`tests/eval/capture-v1.json`): `men eval capture … [--llm]`

24 realistic messages of one session (19 facts to keep, 2 secrets that must not be kept) go through the real hooks.
→ `docs/results/capture-v1.json`

| | kept |
|---|---|
| deterministic (no LLM: "remember that…", "my X is…", "always / never / don't touch…", "reply in…") | **12/19** (63%; target ≥ 40%) |
| + consolidation with `claude -p --model haiku` (one call) | **19/19** and 18/19 in two runs (target ≥ 80%) |
| secrets found anywhere (every table and column, objects, spool) | **0** |

Two bugs found by this test and fixed: a password written in prose ("the password for the staging admin is …")
reached `events.summary` (new redaction rule `prose_secret`, which requires a digit or symbol in the value so
"the password is hashed" stays readable); and haiku sometimes cites the whole line `[E-…] USER: …` as evidence, which
made *every* record of that run fail the citation check (IDs are now taken out of the cited text). Debug aids:
`MEN_DEBUG_LLM=1` writes the prompt and answer to `<store>/tmp/`, `MEN_LLM_REPLAY=<file>` applies a recorded answer.

### Hook latency with search by meaning: `men bench hooks <store> <repo> [reps]`

Whole processes (spawn, store open, durable append, recall, exit); the same runs without and with the resident
encoder (`men ui`). 12 prompts in rotation including one "continue" (full handoff), a new session every 10 prompts.
External USB SSD (APFS) under background load (Spotlight indexing, load average 4–9): a durable commit took p50 10 ms
there vs. 4 ms on the internal SSD. → `docs/results/hooks-latency.json`

| store | UserPromptSubmit p50 / p95 | PostToolUse(Bash) p95 | SessionStart p95 |
|---|---|---|---|
| eval v3 store, with encoder | 20.6 / **32.3 ms** | 18.8 ms | 24.8 ms |
| 367 MB real store (36k events, 87k vectors), with encoder | 32.6 / 148.8 ms | 24.4 ms | 39.2 ms |

A regular prompt on the large store takes ~30 ms; the p95 there comes from the first prompt of a session (task
binding) and "continue" (a full handoff, ~100 ms), plus fsync jitter. The target (p95 ≤ 35 ms) holds on the small store,
not on the large one under load. Found and fixed on the way (the prompt hook went from ~70 ms to ~20–30 ms):
every process checkpointed and deleted the WAL on exit (a second full fsync per hook; now `NO_CKPT_ON_CLOSE`);
an already bound session re-bound its task in a separate commit; delta delivery wrote one commit per delivered item;
the task binding and delivery notes now commit without their own fsync (the prompt event's FULL commit right after
makes them durable — WAL frames are flushed in order — and a lost delivery note only re-delivers an item);
`nearest()` read every vector and filtered by kind afterwards (now an index range); the query vector was encoded twice.
`MEN_TIMING=1` prints phase timings of a hook to stderr.

### Your own data (F8.3): `men eval real [n] [--lexical]`

Questions made from a random sample of your memories (the 4 most specific words of the title, reordered), asked
against a copy of your store in `bench/`. The report quotes your data, so it is written only to
`/Volumes/WORK/MEN/bench/eval-real-*.json` and must never be committed. 2026-12-14, 200 questions:
hybrid R@5 180/200, R@1 149/200, p95 10.7 ms; words only R@5 182/200 (a different random sample). Most misses are
"questions" made of dates and generic words that several memories share.

### Live (F8.4): `examples/live_global.sh` → `docs/results/live-global.txt`

Real Claude Code (`claude -p`, haiku) in a brand-new repo answers in Serbian (a personal preference recorded in
project A) and gives the e-mail and role of a person recorded in project B — through the global hooks and MCP alone.

## 2026-12-14 (2) — fresh held-out sets, the big store, Linux

**Held-out, done properly.** The 14 original held-out questions had been looked at while debugging, so they are no
longer a clean test. Two new sets were written, each *before* its first run and never edited afterwards:

| Set | Written | Hybrid R@5 | Words only | Plain FTS |
|---|---|---|---|---|
| held-out v1 (14) | with dataset v3; seen while debugging | 14/14 (was 12/14) | 13/14 | 4/14 |
| held-out v2 (16) | before the fixes below | **13/16** before the fixes · 15/16 after (no longer clean) | 16/16 | 9/16 |
| held-out v3 (16) | after the fixes, before any run | **13/16** | 12/16 | 9/16 |

The honest generalization figure is the first run on a fresh set: **13/16 (81 %)**, twice. The plan's 13/14 (93 %) is
not reached on unseen questions.

What held-out v2 exposed, fixed as general rules (no words taken from the questions):
- the question word at the start decides the intent ("**where** is the lockout after too many *attempts*" was treated as
  "what did we try");
- Serbian diminutives match their base word (pločica → ploča);
- a "where" question follows a matching fact to the file it names (54 % of real memories name a file);
- "when / how long" questions prefer candidates that contain a time span or a date.

The original 167 questions: R@5 163 → 165, R@1 145 → 144, MRR 0.911 → 0.913, negatives 26/26, outdated-above-current 0/15.
Eval v2: 108/108 (was 106). Your own data (200 questions, the same sample for both builds): 186/200 before and after —
neutral there. Full eval v3 now: 225 questions, R@5 193/199, R@1 163/199, MRR 0.882, p95 3.3 ms
([eval-v3.json](results/eval-v3.json)).

**Hook latency on the 367 MB store** ([hooks-latency-large.json](results/hooks-latency-large.json)). The earlier
149 ms p95 had three causes: "continue" re-bound the task and wrote every delivery note in its own fsync'd commit
(now one relaxed commit, made durable by the prompt event's commit), and the benchmark ran without the background drain
that real hooks start, so the WAL grew to 36 MB and every store open rebuilt its index from it (8 ms; the live store's
WAL is ~170 KB). With an unmeasured `men drain` between iterations, as in real use:

| run (load avg 6–8) | prompt p50 / p95, words only | with the resident encoder |
|---|---|---|
| 1 (cold copy) | 30.2 / 34.4 ms | 31.4 / 37.0 ms |
| 2 | 28.6 / 31.7 ms | 29.4 / 32.8 ms |
| 3 | 28.5 / 31.4 ms | 29.5 / 33.5 ms |

About half of it is the durable write itself (`F_FULLFSYNC` on this external USB SSD: 13–17 ms).

**Linux.** The whole test suite (64 tests) passes on Debian bookworm (arm64, `rust:1-bookworm` in Docker).

### Held-out v4 and a backup rotation bug (2026-12-14, later)

Held-out v3's misses led to three more general rules: "who" questions prefer facts that name a person or carry an
e-mail address; Serbian plurals in -ovi/-evi match the base word (logovi → log); Serbian synonyms meet through the
English word they share (najveći ↔ maksimalni). Held-out v4 (16 questions) was then written and run once:

| Set (first run, never edited) | Hybrid R@5 | Words only | Plain FTS |
|---|---|---|---|
| held-out v2 | 13/16 | 14/16 | 9/16 |
| held-out v3 | 13/16 | 12/16 | 9/16 |
| held-out v4 | **16/16** | 16/16 | 12/16 (an easier set) |
| **all fresh sets together** | **42/48 (88 %)** | 42/48 | 30/48 |

The original 167 questions are unchanged (165/167, R@1 144, MRR 0.913, negatives 26/26); eval v2 108/108. Eval v3 now has
241 questions: R@5 211/215, R@1 179/215, MRR 0.894.

Found while adding the optional second backup destination (plan F0.3): every backup, automatic ones included, kept only
the newest 3 database copies, so the "7 daily + 4 weekly" rotation never had more than 3 to rotate. Automatic backups now
leave the copies to the rotation (test `automatic_backup_keeps_rotation_and_writes_a_second_destination`).

### The prompt hook on the big store, again (2026-12-14, later)

Profiling the steady-state prompt hook (`MEN_TIMING=1`) showed ~10 ms that were not search at all: regular expressions
compiled anew in every hook process (the answer-type checks, the personal-question check, the six statement patterns
run on every prompt even when no clause could match) and a full policy (glob sets) built only to read one budget; and
a memory-only search counting term frequencies in the much larger code index. Now: plain word checks first, regexes only
when a clause can match, configuration without the policy, code frequencies only when code is searched.

| run (load avg 4.5–7.8) | prompt p50 / p95, words only | with the resident encoder |
|---|---|---|
| 1 | 25.0 / 29.2 ms | 26.3 / 29.6 ms |
| 2 | 24.9 / 28.6 ms | 26.3 / 29.3 ms |
| 3 | 24.9 / 29.0 ms | 26.1 / 29.5 ms |

The durable write is ~16 ms of it. Search quality is unchanged (eval v3 211/215, v2 108/108); your own data through the
hook's memory-only path: 187/200 (was 186). x86-64 Linux: the full suite (64 tests at `98be8d5`) passes on Debian under
emulation, as it does on arm64.

### Held-out v5 (deliberately harder)

Written after v4 had no misses, as paraphrases with few shared words (plain FTS 9/16), run once: **14/16** hybrid, 13/16
words only. The two misses: "where is it checked that the file to flash is valid" found `FlashSession::verify` (a fair
answer; the label expected the CRC32 module), and "which hosting plan does the shop run on now" shares no word with
"Produkcioni server prodavnice je na Hetzner CX32". No rule was added for them.

All fresh sets on their first run: v2 13/16, v3 13/16, v4 16/16, v5 14/16 — **56/64 (88 %)**; plain FTS 39/64 (61 %).
Eval v3 is now 257 questions: R@5 225/231, R@1 189/231, MRR 0.883, negatives 26/26.

### Held-out v6 and a second embedding model (2026-12-14, later)

The remaining misses share no word with their answer, so the next lever is the meaning model. Two ideas were tried:

- **Glossing the query with the lexicon** before embedding it (Serbian ↔ English words added): the answer to "which hosting
  plan…" moved into the semantic top 3, but three no-answer questions started returning confident results (negatives
  26/26 → 23/26). Not adopted.
- **A transformer model**, `intfloat/multilingual-e5-small` (BERT, 384 dims, run with candle on the CPU, Accelerate on
  macOS), now supported next to the default static model (`men vectors install multilingual-e5-small`,
  `men vectors use …`). Its cosines sit close together (unrelated text ≈ 0.79–0.87, answers ≈ 0.80–0.85), so the
  calibration (0.82 / 0.88) was chosen on the non-held-out questions only.

Held-out v6 (16 paraphrases with as few shared words as possible) was written to choose between them and run once per model:

| | potion-multilingual-128M (default) | multilingual-e5-small |
|---|---|---|
| held-out v6 R@5 | 9/16 | **11/16** |
| non-held-out questions R@5 | **151/153** | 150/153 |
| no-answer questions correct | **26/26** | 25/26 |
| search p95 | **2.8 ms** | 8.9 ms |
| resident encoder RAM | ~600 MB | ~1.5 GB |
| embedding a store of ~87k vectors | minutes | ~15 min, once |

e5 is better only on the hardest paraphrases and worse or slower everywhere else, so the default stays potion; e5 is
an option. Plain FTS on v6: 3/16.

All fresh sets on their first run with the default model: v2 13/16, v3 13/16, v4 16/16, v5 14/16, v6 9/16 — **65/80
(81 %)**; plain FTS 42/80 (53 %). Eval v3 is now 273 questions: R@5 234/247, R@1 193/247, MRR 0.850, negatives 26/26.
