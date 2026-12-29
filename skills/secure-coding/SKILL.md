---
name: Secure coding and hardening
description: Secure coding — threat-model trust boundaries first, validate and parameterize all input, protect secrets sessions and data, audit dependencies (OWASP basics)
links: code-review
---

Treat every external input as hostile and every secret as sacred.
Spend five minutes on a threat model before hardening anything:

## Map the attack surface
- **Trust boundaries**: where untrusted data enters — HTTP requests,
  forms, file uploads, webhooks, third-party APIs, LLM output, and
  sneaky local channels (filenames, env vars, other processes' output).
  Trust follows who *wrote* a value, not which channel delivered it.
- **Assets**: credentials, personal/payment data, admin actions, money.
- **Abuse cases**: for each feature ask "how would I misuse this?" —
  then make that your first test.

## Always do (no exceptions)
- Validate all external input **at the boundary** (allowlist types,
  ranges, lengths); re-validate anything later treated as trusted.
- Parameterize every query — never concatenate user input into SQL,
  shell commands, HTML or file paths.
- Encode output (use framework auto-escaping; never bypass it) — XSS.
- Hash passwords with bcrypt/scrypt/argon2; never store plaintext.
- Secrets via environment/secret store — never hardcoded, never logged,
  never in chat or committed files.
- Authorization checks on the server for every protected action (being
  logged in ≠ allowed); least privilege everywhere.
- Session cookies: httpOnly + Secure + SameSite. HTTPS for anything real.
- Generic error messages to users; details (stack traces) stay in logs.
- Run the ecosystem audit against the lockfile (`npm audit`,
  `cargo audit`, `pip-audit`) before releases; be suspicious of new
  dependencies (few, pinned, maintained).

## When unsure
Ask the user before adding auth, storing sensitive data, or exposing
anything to a network. Insecure design beats insecure code as the
usual root cause — surface the design question early.

Adapted from `security-and-hardening` in github.com/addyosmani/agent-skills
(MIT), condensed for Teachflow.
