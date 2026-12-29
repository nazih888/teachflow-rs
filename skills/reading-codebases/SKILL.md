---
name: Reading codebases
description: Reading and navigating an unfamiliar codebase — map the structure, find entry points and the owner of each behavior, trace one path end-to-end before editing
links: coding, implementation-planning, teachflow-development, refactoring-safely
---

Before changing code you don't know, build a mental map. Guessing where
things live is how agents edit the wrong layer or duplicate existing code.

## 1. Map the territory (minutes, not hours)
- Top-level layout, README/docs, manifests (package.json, Cargo.toml,
  requirements…): what kind of project, how it's built/run/tested.
- Entry points: main files, CLI commands, route registrations,
  package.json scripts. Note the exact test/build commands.

## 2. Find owners by searching, not reading everything
- Search for the symbol, route, error string, config key or UI label
  from the task. Definitions and callers both matter — read those
  neighbourhoods only.
- A feature usually has one home module plus wiring (registration,
  config, tests). Find all four before editing any.

## 3. Trace one path end-to-end
- Follow one concrete request/input through: entry → validation →
  core logic → storage/external call → output/side effect.
- Note the boundaries (where data crosses layers/formats) — most bugs
  and most conventions live at boundaries.

## 4. Learn the local conventions
- Copy the patterns of the files you're touching: naming, error
  handling, logging, test style, comment density. The codebase is the
  spec; foreign patterns are defects even when they "work".
- Note nearby TODOs, known-shaky areas, and tests covering your area
  (and how to run just those).

## Deliverable before big edits
A short map in your report/plan: files involved and why, the flow,
the convention to follow, risks and unknowns. Stop reading when you can
predict where the change belongs — then make the smallest correct change
(see coding skill).
