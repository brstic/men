# Continuing interrupted work — protocol (written before any session-2 run)

Written 2026-12-22 after the first benchmark showed no gain (`RESULTS.md`). That one measures separate, fully described
issues. This one measures what MEN is mostly used for: a new session takes over work that another one left half done.

**Session 1** is not run again: the saved run without memory, repetition 0, is cut after the first half of its steps and
replayed in the target's container. **Session 2** is a new agent (same model, tool and system prompt) in exactly that
state. In every condition it gets the full request and the same sentence saying that an earlier session was interrupted
and that its changes are in the working tree. So the comparison is against a user who repeats the whole request, not
against a bare "continue".

**Conditions**
- `off` — nothing added
- `handoff` — MEN's handoff as it was: request, files, tests, next step
- `desk` — the same handoff plus the lines that were being read (from the disk now), the change so far, the last notes;
  at most 9,800 characters together, the limit for hook output in Claude Code

The store holds only session 1. Hidden tests and reference patches are never given to it.

**Targets**: those of the 19 whose first run took at least 6 steps, 13 in all, ordered by hash. The first 5 are for
development and may be looked at and tuned on; the other 8 are the test, 4 repetitions each, run once with a frozen
binary. The 13 targets themselves were seen in the first benchmark; the desk contains nothing specific to them.

**Measures**: steps of session 2 (primary), resolved by the official scorer, tokens, time.

**Decision** (test set, `desk` against `off`): success = at least 20% fewer steps with the whole 95% interval below zero
(targets resampled 10,000 times), and resolved not lower by more than 5 points. Anything else is "not shown".
`desk` against `handoff` says whether the new part, and not the old handoff, did it.

Known weakness: 8 targets is few for differences in resolved; that number is reported, not claimed.
