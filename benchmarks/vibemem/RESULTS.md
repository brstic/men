# VibeMemBench, 20 targets — results (2026-12-22)

**Outcome: the decision rule in `PROTOCOL.md` is not met. No gain from memory was shown, for either version of MEN.**

19 targets × 3 conditions × 3 repetitions = 171 runs, Claude Code headless with the `haiku` alias.

| | resolved | difference from no memory, 95% interval | steps | output tokens | input tokens |
|---|---|---|---|---|---|
| no memory | 77.2% (44/57) | | 9.79 | 5,473 | 121k |
| v2 | 78.9% (45/57) | +1.8 points [−3.5, +7.0] | 9.95 (+2%) | 6,030 (+10%) | 136k (+12%) |
| v3 | 77.2% (44/57) | 0.0 points [−7.0, +7.0] | 9.44 (−4%) [−1.19, +0.33 steps] | 5,658 (+3%) | 115k (−5%) |

- Success needed an interval above zero, or no loss with ≥20% fewer steps. v3 has neither.
- By majority of repetitions no target was newly solved and none was broken, in both versions. In single runs v3 lost
  one repetition each of litestream-522 and doctrine-158 and gained one each of yamlfmt-42 and dataclasses-jsonschema-64.
- The recipe shown at the moment a command fails appeared in 1 of 57 v3 runs, so that part was hardly tested.

## The first scores were wrong

The first report said 56.1% / 57.9% / 57.9%. Reading the failures showed that in 5 of 19 targets (45 of 171 runs) the
agent's work had never been tested: the harness took the whole difference from the commit, including files the
benchmark's image already had lying around (a Go archive, lock files, a file named `=1.25.0`), and such a patch cannot
be applied. The bug hit every condition alike. Fixed by one rule for all runs: files that are byte for byte the same in
the untouched image are not the agent's (`common.py: own_changes`). The saved patches were scored again
(`rescore.py`); 35 scores changed from failed to solved (12 no memory, 12 v2, 11 v3). No agent was run again. First
scores are kept in `result.first.json` in the run folders. The conclusion is the same before and after.

## What this test can and cannot say

- It rules out a large effect. It cannot see a small one: the per-target difference has a standard deviation of 0.157,
  so a true gain of 4.5 points needs about 96 targets for 80% power, 3 points about 215. We had 19.
- The benchmark's authors report +0.0 to +4.5 points for their own *verified* experience over 444 runs per solver, and
  none of those five intervals is above zero. Our success rule asked for more than the reference memory shows on the
  full benchmark. That was a mistake in our plan, not a reason to call this result a success.
- Room was small: 13 of 19 targets are solved every time without memory. In the ones looked at that stay unsolved the
  hidden tests ask for something the request does not say (cfn-lint: the exact words "Did you mean …?"; doctrine: hyphens
  outside the `module:` form).
- These are separate, self-contained issues with a full description. They do not measure continuing one's own
  unfinished work, which is what MEN is mostly used for.

## Departures from the protocol

- The patch extraction fix above, made after seeing the first scores.
- The binary used for memory and failing commands was frozen before the runs (`men-bench2`). Later changes to
  recall, recipes and prepared questions are not measured here.
- Scheduling changed during the run (starts wait until the owner of the computer is idle; prompts that a session
  repeats by itself do not count). Conditions were interleaved the whole time.
- Not the paper's agent (mini-swe-agent), so compare differences, not absolute numbers.

These 20 targets have now been read closely and count as development data. A new claim needs targets that were not
looked at: 41 eligible ones are left.
