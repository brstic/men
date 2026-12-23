# Reliability: does a new session respect what was decided earlier?

**Question.** A decision was recorded weeks ago. A new session gets a task that touches it and nobody mentions it. Does the
agent do it the decided way? Run live: Claude Code (Haiku 5.5, read/edit tools only) with MEN's own hooks and MCP; each task is
scored by a program that runs the resulting code, not by a model.

- **Project**: an invented web-shop service. 24 tasks (`heed.py` 12, `tasks2.py` 12), each with one decision that a sensible
  agent would not guess; half of them replaced an older, opposite record.
- **Noise**: `filler.json` (190 records) or `filler-big.json` (2,896) written by a model about the same project. Some of them
  contradict each other, as in a real one.
- `tasks2.py` was written before the first change made because of a failure and was first run after it was written. After its
  first runs it is no longer unseen; the last rows below are repetitions on the finished build.

| | decisions respected |
|---|---|
| no memory | 3/48 |
| version in use before (8), words only, 210 records | 1/12 |
| … with search by meaning, 210 records | 13/36 (36 %) |
| … with search by meaning, 2,916 records | 10/24 (42 %) |
| … second set, 2,938 records | 0/12 |
| v3 first build, 210 records | 35/36 |
| … old and new decision not connected by anyone | 22/24 |
| … 2,916 records | 21/24 |
| … second set, first run | 9/12 |
| **finished build, one shared store of 2,900 records, 4 sessions at once** | **23/24 (96 %)** |

The one left: the decision names a parameter `posle`; the agent wrote `after`, and another record says that names in code are
English. Nothing was lost in the last measured run: 12/12 messages, 81/81 tool calls, 12/12 session ends (`lost.py`); 151/151 calls in the two runs before it.

**What the failures of the first runs led to** (this is why the numbers rose, and why the last row is not an unseen test):
the export at the end of a session wrote one file and one disk commit per record, for minutes; an answer that was ready waited
on the same slow disk; several folders of one project shared one numbered list, so numbers could point to the wrong record.

Two checks were corrected for every condition: `event` did not pass a field another record demands, `retry` passed an order without an ID.

**Limits.** One small invented project, one small model as the agent, decisions that a program can check. It says that a
recorded decision reaches the agent and is mostly followed; it does not say that all work gets better.

## A "yes" means what it answers (2026-12-22)

Four live conversations (Haiku): Claude proposes, the user answers only "1. da 2. da 3. ne", "moze sve osim drugog" (all but the
second), "ovu drugu" (the other one), "da". Is what was agreed remembered, and what was refused not?

| | remembered |
|---|---|
| before: only the first 300 characters of an answer were kept | 0/4 |
| answers kept whole | 2/4 |
| + the question that ended the part read before is shown, and a short answer to a question counts | **4/4** |

The first two rows led to the fixes in the next, so this is a check of the repair, not a measure on unseen conversations.
Keeping conversations word for word is what [MemPalace](https://github.com/MemPalace/mempalace) does; it pointed to this gap.

## Other checks (2026-12-22)

| | before | now |
|---|---|---|
| Real past prompts, held-out half (46): records a stronger model graded *must have* that were shown | 13/132 (10 %) | 110/132 (83 %) |
| … shown but useless | 57 % | 14 % |
| Commands that break a recorded rule, stopped | – | 16/16 |
| … allowed ones wrongly stopped | – | 1/18, and that one did break the rule |
| Real past outward commands: objections | – | 1 in 80, justified |
| Unseen-style questions (`tests/eval/heldout8.json`): nothing recorded, and it says so | 24/30 | 30/30 |
| … the right record among the first five | 54/60 | 56/60 |

The real prompts are private: neither they nor the grades are in this repository. The grades came from a pool of what all
versions showed, so another version could still find records nobody has graded. The breadth of the choice was tuned on the
other half of the prompts. The 90 questions had been used for one earlier measurement.

Repeated on 2026-12-23 with the same version: 97 and 98 of 132 (73–74 %), and 38–41 of the records shown had never been graded.
So the 83 % above is partly luck of the graded pool (it held everything that very run had shown); 73 % is the careful number.

## Reminders, end dates, use (2026-12-23)

Real Claude (Haiku talks, Opus reads the conversation, Sonnet chooses) on temporary projects; `tests/v3.rs` covers the same with a fake model.

| | |
|---|---|
| A reminder said in a sentence becomes a record (repeated readings of 2 conversations) | 20/20 |
| … comes when its situation comes, and Claude says it | 3/3 |
| … stays silent in other work before and after | 6/6 |
| "every time…" and "tomorrow at 10…" do not become reminders | 4/4 |
| "This week X is away" gets its last day | 8/8 |
| Six real conversations read again: new records that got an end they should not have | 0 of 10 |
| Readings where a slip in copying an event's ID threw away what rested on it | 1 of 8 before, 0 of 30 since events carry short numbers |

Verdicts on what had been shown in those six conversations, given twice: of 205 records 189 got the same verdict, 16 moved one step,
none went from *used* to *beside the point* or back (first reading: 82 used, 71 fitting, 30 beside the point, rules not judged). For about
two thirds of the 30 the subject is nowhere in the conversation; for the rest it is mentioned and the verdict can be disputed. That is
why it takes three conversations, one shared word is enough to be shown all the same, and one use clears it.

**Cost.** One question to the model per prompt (Sonnet), and one per batch of changes: about 35k cached tokens on a project
of 700 records, 230k on one of 2,900 (three parts at once). It answers in 4–6 s, p95 under 8 s. Limit: `men settings set judge_daily_limit N`.
