---
name: Implementation planning
description: Implementation planning for multi-step features — map files and responsibilities first, right-sized tasks each ending in a testable deliverable with its own check
links: reading-codebases, test-driven-development, verification-before-completion, writing-good-tests
---

For a spec or feature spanning several steps, plan before touching code.
Write the plan for someone who has not seen this codebase: give them the
decisions (files, names, signatures, values), not just the goal.

## Scope check
- If the work contains independent subsystems, split it into separate
  plans, each producing working, testable software on its own.

## Map files first
- List files to create/modify and each one's single responsibility.
- Small, focused files; code that changes together lives together;
  follow the codebase's existing patterns instead of restructuring
  uninvited.

## Right-size the tasks
- A task is the smallest unit carrying its own test cycle. Fold setup,
  scaffolding and docs into the task whose deliverable needs them.
- Each step is one action with a checkable result: write failing test →
  run it (fails) → minimal code → run tests (pass) → commit.
  Steps sized minutes, not hours.

## Plan header (keep it short)
- Goal: one sentence. Architecture: 2-3 sentences. Tech stack: actuals.
- Then tasks in order, each: files touched, steps, verification command,
  done criteria. YAGNI: no flexibility for futures nobody asked for.

## Executing the plan
- Follow task by task; mark each step done only after its check ran.
- Deviations happen: note what changed and why in the plan/report —
  silently drifting from the plan is how scope gets lost.
- End with whole-change verification (see verification-before-completion)
  and a code review pass (see code-review skill).

Adapted from `writing-plans` in github.com/obra/superpowers (MIT),
condensed for Teachflow.
