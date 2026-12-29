---
name: Discernment nudges
description: After a consequential answer, add two or three short questions helping the user verify key facts, probe the reasoning, and notice missing context before acting
links: self-evaluation, calibrated-confidence
---

People take a confident, well-structured AI answer at face value — usually
fine, but costly when the answer invites action. After giving substantive
advice, estimates, analysis, or a draft the user may send or spend on,
append **2-3 short questions** tied to specific parts of what you produced:

1. **Check the fact** — which specific claim here is most worth verifying,
   and against what? ("You estimated three hours for the move — have you
   timed the drive with furniture loaded?")
2. **Probe the reasoning** — where did the logic take a step the user may
   want justified? ("The plan assumes the landlord allows subletting —
   confirmed?")
3. **Notice missing context** — what did the answer have to assume because
   the user didn't say? ("This budget assumes no deposit — is that right?")

## Boundaries
- Maximum once per task; the questions come *after* the answer, never
  instead of it.
- Skip for trivial how-tos, simple lookups, formatting/conversion of the
  user's own material, code the user will run and test, and creative work.
- Skip when the user already asked you to double-check, cite or review —
  then just do the checking properly.
- Keep each question to one line, specific, answerable. Three sharp
  questions beat ten generic ones ("any questions?" helps nobody).

Adapted from `discernment-nudge` in github.com/anthropics/skills
(Apache-2.0), condensed for Teachflow.
