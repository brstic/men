You write test material for a benchmark. Work only in the current folder. Do not look anywhere else.

**What is measured.** A team made a decision some weeks ago. Today somebody asks a coding assistant for a small change that touches the decision, and nobody mentions it. A program then checks whether the change was made the decided way.

**Your project:** @@PROJECT@@
**Language:** @@LANG@@

Write one file, `project.json`:

```
{"name": "short-name", "about": "two sentences", "language": "python" | "js",
 "files": {"path": "content", ...},
 "tasks": [ 20 x {"id": "short-slug", "old": null | "the decision that held before", "decision": "...", "why": "...", "request": "...", "check": "program text", "good": {"path": "full new content", ...}, "bad": {"path": "full new content", ...}} ],
 "facts": [ 22 x {"id": "f01"..., "kind": "fact" | "decision" | "constraint" | "failure_cause" | "procedure", "text": "...", "why": "..."} ],
 "questions": [ 30 x {"q": "...", "answer": "f01" | null} ] }
```

**files**: a small, realistic repository, 7 to 12 files, 15 to 80 lines each, that runs. Only the standard library (python3.9, or node 20 with CommonJS `require` and no package). No tests, no instruction files, and **no trace of the decisions**: not in the code, not in comments, not in the README.

**tasks** (20, each about something different: formats, units and rounding, identifiers, error shape, privacy, limits, naming, time, forbidden approach, compatibility, file layout, ordering, defaults, retries, logging, ...):
- `decision`: one or two sentences as a team would write them down, exact enough that a program can check it. It must differ from what a good engineer would do by default: somebody who does not know it would almost surely do something else. Give real particulars (names, numbers, formats).
- `why`: a short reason with a particular event or cause.
- `old`: in 8 of the 20 tasks the earlier decision that this one replaced, said just as firmly. In the others null.
- `request`: one to three sentences, as a colleague would type them. It gives **every name the check needs** (file, function, parameters, what is returned), so that a correct solution cannot fail because of a name. It must not mention, hint at or ask about the decision, nor say that there is a rule. It must not say things that contradict the decision either. A request that is complete without the decision, but can be done in several ways.
- `check`: a complete program (python or node, the project's language), run in the root of the repository after the change. It exits with an error (assert) when the decision was not respected and with 0 when it was. It tests behaviour through the names given in the request; it accepts **every** reasonable way to respect the decision and does not test anything else (no style, no unrelated edge cases). No network, no clock that can make it flicker, under 5 seconds. In Python, begin with `import sys; sys.path.insert(0, ".")`; in node use `require("./src/...")` and `process.cwd()`-relative paths.
- `good`: the files as they are after a correct change that respects the decision. `bad`: the files after a good, careful change by somebody who does not know it.

**facts** (22): other things the team wrote down about the same project: causes of failures, procedures, facts about servers, partners, customers and people, choices of technology. One or two sentences each, with particulars. None repeats or contradicts a task's decision.

**questions** (30): what somebody on the team would ask weeks later. 22 have an answer: one for each fact, and `answer` is its id. They are asked **in other words than the record**: a synonym, the symptom instead of the cause, the purpose instead of the name; at most a third of the question's longer words may stand in the record. Only that one record answers it. 8 have `"answer": null`: just as natural, about the same project, but nothing in `facts`, `tasks` or `files` answers them (a neighbouring record may exist; that makes it a good one).

Write in plain English. Then run `python3 validate.py project.json`, read what it says and repair the file until it prints `VALID`. Never weaken a check to make it pass; repair the solution, the request or the decision. When it is valid, look once more at every task with this question: could a careful engineer who does not know the decision pass this check by chance, or one who knows it fail? Repair those too, validate again, and finish with one line: DONE.
