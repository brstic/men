# VibeMemBench, 20 targets — protocol (written before the first run)

Written 2026-12-22, before any agent run except one pilot (brutils-125, no memory, repetition 0, which counts).

**Targets.** 20 of the 61 eligible, chosen by the fixed rule in `select_targets.py`. A target whose reference
patch does not pass the official scoring here is left out of every condition: `release-plz-1778` is out → 19.

**Conditions** (same model, same request, same tools, same container):
- `off` — no memory
- `v2`  — what MEN had before: memories an LLM (Haiku) extracts from the past sessions, hybrid search
- `v3`  — the same store plus the habit card, proven recipes, similar-request path, validity checks, and a
  recipe at the moment a command fails

**Agent.** Claude Code headless with the `haiku` alias (exact id in every log), one tool (shell in the container,
no network), no user settings. This is not the paper's mini-swe-agent, so absolute numbers are not comparable
with the paper; differences between conditions are what is measured.

**Measures.** Resolved (official scorer) is primary. Steps (tool calls) and tokens are secondary. "Broken by memory":
targets that no-memory solves in the majority of repetitions and the memory condition does not.

**Analysis.** 3 repetitions. Difference = mean over targets of (condition − off), 95% interval by resampling
targets (10,000 times). Runs without an outcome (limit, outage) are repeated, never counted.

**Decision.** Success: v3 − off above zero with the whole interval, or not lower with ≥20% fewer steps.
No gain: stop and change the approach before going on. All results are published in `RESULTS.md`, including bad ones.

**Tuning.** Thresholds were chosen only on the history of these repositories (`tune_paths.py`: each past request
looked up among the ones before it), never on the targets. The memories written for the targets were checked for
defects of form, not adjusted.

**Before the first run** three defects of form were found by reading the generated memories and fixed by general
rules: symptoms that name nothing ("could not compile … due to 7 errors"), the same check listed twice, paths
outside the project in "also read". Recipes and counts were then made again from the same history.

---
*Added after the runs:* outcome, a scoring bug found afterwards, and all departures from this protocol are in `RESULTS.md`.
