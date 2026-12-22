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

## Changes after the first development repetition (2026-12-22, before any test run)

The first repetition on the 5 development targets: steps off 12.4, handoff 12.2, desk 8.4; resolved off 4/5, handoff 5/5,
desk 3/5. What was changed because of it:

- **Desk text**: one sentence added, that it does not say what is left and that every case in the request counts. In
  `doctrine-158` the agent with the desk was done in 5 steps and never tried the second example of the request (`off`
  failed the same target). The first desk's runs are kept as `desk-v0` and are not counted for the new one.
- **Second score, reported next to the official one, for every condition**: when the official scoring fails, the same
  patch is scored again without its edits to the files the hidden tests change. In `hdmf-839` the agent's fix was right,
  but the tests it had added collided with the hidden ones. The decision still uses the official score.
- **Pinned Claude CLI** (`VMB_CLAUDE`, 2.1.355): the installed one updated itself in the middle and stopped the run after
  the first repetition. That repetition ran on the version before it.
- **`VMB_POLITE_IDLE=0`**: runs no longer wait until the owner of the computer has been away for 10 minutes, only until
  the disk is fast. Times are therefore less reliable than steps and tokens.
