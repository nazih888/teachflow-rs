---
name: Authoring skills
description: Authoring new Teachflow skills — write a SKILL.md that teaches the brain a reusable method with clear triggers, steps, pitfalls and output rules
---

When the user wants a new reusable skill, or a skill should be captured
after a task went well, write one in Teachflow's format:

## File shape (exactly this)
Path: `skills/<id>/SKILL.md` in the repo (shipped), or
`~/.teachflow/skills/<id>/SKILL.md` (personal). Front matter, one line each:

```
---
name: Human Readable Name
description: <one line: what it does AND the trigger words/phrases that should wake it, plus what it is NOT for>
---
```

Then the body: instructions to the brain. Rules that make skills work:
- **One skill, one job.** Split "research + design + write" into separate
  skills; the loader picks the top two by keyword match.
- **Description is the trigger.** Stuff it with the user's real words for
  the situation (verbs, synonyms, domain terms). Vague descriptions never
  fire; over-broad ones fire wrongly — add an exclusion ("NOT for…").
- **Body: when → method (numbered) → output rules → pitfalls**, in that
  order. Short imperative lines the brain can execute under a weak model:
  aim under ~60 lines. Long references belong in the user's files,
  pointed to, not pasted.
- **Name the hard line** if one exists: the single rule that vetoes bad
  output ("never invent a price", "validate before quoting").
- **Worked micro-example** beats three sentences of description whenever
  the output shape matters.

## Sources and honesty
- Adapting a public skill? Record its repo and licence in a footer line
  ("Adapted from … (MIT/Apache-2.0)") and rewrite in your own words and
  Teachflow's format; no licence on the source means distil the method,
  do not copy the text.
- Verify the skill fires: check its description words overlap the tasks it
  should trigger on, and that it doesn't steal triggers from better skills.

## Deliverable
The SKILL.md file(s) created, where they will install
(`~/.teachflow/skills/<id>/`), and one example task phrasing that should
activate it. Note: installed copies update via the installer without
overwriting the user's own edits (`cp -rn`).
