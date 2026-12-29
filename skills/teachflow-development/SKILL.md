---
name: Developing Teachflow
description: How this codebase is put together and how to extend it safely — crate map, the end-to-end checklist for adding a browser action, learning-kernel invariants, prompt constraints, and validation steps
links: reading-codebases, implementation-planning, documentation, authoring-skills
---

Teachflow is a Rust workspace. Work here with its grain:

## Crate map
- `teachflow-core`: types (`ComputerAction`), protocol parsing
  (JSON + prose), permissions/policy, prompt context, provider trait.
- `teachflow-computer`: Chrome/CDP browser adapter, workspace files,
  screen desk, mock computer for tests/demo.
- `teachflow-app`: engine loop, brains (chat/API/local), the
  learning kernel + Canvas, skills loader, server + web UI, CLI.

## Adding a browser action — the full checklist
1. `types.rs`: variant + `tool_name`, `tab_id()`, `ref_id()`,
   `signature()` arms. Serde tag is snake_case automatically.
2. `permissions.rs`: evaluate arm, `action_is_mutating` list,
   publication group, risky-UI group.
3. `protocol.rs`: tool aliases, normalize arm, supported-tools list,
   `fill_action_defaults` groups, prose-decision phrases.
4. `context.rs`: add to the one-line tool catalog.
5. `browser.rs`: dispatch arm + implementation; mouse actions use
   `verified_click_point` (hit-tested against overlays).
6. `controller.rs` browser group, `mock.rs` arm (demo/tests).
7. `engine.rs`: tab-sync and post-action-observation groups.
8. Tests: JSON parse, prose parse, permissions.

## Learning-kernel invariants (never break these)
- Learning must never panic or fail a run: wrap entry points
  (`catch_unwind`), degrade instead of erroring.
- All writes atomic (temp + rename); heal damaged memory before
  reading it; everything bounded (canvas cap, note/step caps).
- Drafted skills are verified by loading them back, else rolled back.
- Lessons carry Beta-posterior reliability; standing rules rank by
  reliability × log-evidence and always ride along in excerpts.

## Prompt constraint
- Decision prompts must START with the decision header — chat brains
  strip already-sent rules by prefix. Append extras at the END.

## Validate before claiming done
- `cargo test` (CI runs it where no local toolchain exists),
  `node --check` on UI scripts, `git diff --check`.
- One concern per commit; keep README claims honest and minimal.
