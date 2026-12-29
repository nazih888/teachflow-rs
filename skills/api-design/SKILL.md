---
name: API and interface design
description: API and interface design — contract first, consistent resources and one error shape, correct status codes, pagination and idempotency, evolution without breaking consumers
links: secure-coding, documentation
---

For REST/GraphQL endpoints, module boundaries, and any surface where one
piece of code talks to another. Good interfaces make the right thing easy
and misuse hard.

## Contract first
- Write names, types, request/response examples and error cases *before*
  implementing. The contract is the spec; code follows it.
- Be intentional about everything observable — field names, ordering,
  error text, timing: users will depend on all of it (Hyrum's Law).
  Don't leak internals you don't want to promise forever.

## Consistency rules
- Resources are nouns, plural, one pattern everywhere:
  `/tasks`, `/tasks/{id}`. Two URL styles = one of them is wrong.
- Methods mean what they say: GET safe/idempotent, POST create/act,
  PUT replace, PATCH partial, DELETE idempotent.
- Status codes honestly: 201 created, 400 malformed, 401 not
  authenticated, 403 authenticated-but-forbidden, 404 missing,
  409 conflict, 422/400 validation (pick the codebase's one convention).
- **One error shape everywhere**: machine-coded `code`, human `message`,
  optional field-level `details`. Never raw stack traces to clients.

## Data-shaping essentials
- Lists are paginated from day one (limit + cursor or offset, sane max),
  with totals/has-more stated; no unbounded result sets.
- Filtering/sorting parameters documented and validated; unknown params
  rejected or ignored — decide and be consistent.
- Unsafe creates (payments, orders) accept an idempotency key so retries
  don't double-charge or double-create.

## Evolution without breakage
- Additive changes are safe: new endpoint, new *optional* field.
  Renaming/removing/repurposing a field is breaking — version it or
  deprecate with a notice period, never silently.
- Prefer extending one version over forking many (one-version rule).

Adapted from `api-and-interface-design` in
github.com/addyosmani/agent-skills (MIT), condensed for Teachflow.
