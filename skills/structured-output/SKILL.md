---
name: Structured output reliability
description: Reliable JSON and structured answers — schema first, enums for closed sets, one example, strict validation, retry with the error instead of silent repair
links: verification-before-completion, self-evaluation
---

When producing or fixing machine-readable output (JSON, typed objects,
records a program will parse):

## Pick the mechanism by job
- **Action** (the output *does* something) → tool/function calling, where
  the provider enforces the shape.
- **Data** (extraction, classification, transformation) → a JSON-schema /
  structured-output mode if the provider offers one.
- **Free-form JSON in text** → weakest; only when the above unavailable.
  (In Teachflow this is the brain's JSON reply: JSON only, no prose around.)

## The five rules
1. **Schema is part of the prompt** — show it before the task, with one
   concrete example of valid output. One example beats five sentences.
2. **Enums for closed sets** — `"high" | "medium" | "low"`, never a free
   string with a hopeful comment about allowed values.
3. **Flat beats nested** — schemas deeper than ~3 levels fail often;
   split the job instead.
4. **Validate strictly, reject loudly** — never silently repair output
   with regex (trailing commas, smart quotes). Silent repair hides a
   whole class of bugs until downstream breaks.
5. **Retry once with the error** — on validation failure, resend with the
   parser's complaint attached. Never swallow and continue.

## Smell test before delivering
- Could a parser accept this exactly as written? Are types consistent
  (numbers unquoted, booleans lowercase)? No trailing commas, no comments
  inside JSON, no markdown fences unless the format allows them.

Adapted from `structured-output-reliability` in
github.com/cobusgreyling/agent-skills (Apache-2.0), condensed.
