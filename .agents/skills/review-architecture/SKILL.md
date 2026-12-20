---
name: review-architecture
description: Review touched subsystems for layering, crate boundaries, single-source-of-truth rules, registry-driven behavior, compiler/runtime separation, and whether each design is deliberate: its cost per operation, needless work, and resource lifetimes. Use when a broad review needs a dedicated architecture pass or when the user asks for architectural review specifically.
---

# Review Architecture — Incan Compiler

## Purpose

`/review-architecture` is a cross-file report-only reviewer for subsystem architecture.

Own:

- wrong-layer implementation
- dependency direction and crate-boundary mistakes
- duplicated policy across layers
- hardcoded behavior that should extend canonical registries
- compiler/runtime semantic drift
- split-brain decision surfaces where local/imported/reexported/package/test/vocab paths can make different decisions for the same semantic concept
- design records that log mechanisms instead of decisions: a record changes only when a decision changes, in a sentence or two, and keeps decisions, boundaries, consequences, and non-goals under about 1,000 words; mechanisms belong in commit messages and rustdoc, never a paragraph per commit
- designs that are not deliberate: a mechanism whose cost, ownership, or choice over the obvious alternative nobody can state; a fix stacked on fixes in the same mechanism where the mechanism itself should be rethought; complexity out of proportion to the problem it solves
- needless work: the same data read or parsed again inside a loop whose selecting inputs do not change; a whole-store, whole-collection, or whole-record pass where the operation needs only what it owns or reads; cost that grows with history or store size rather than with the operation's own work; a string or value built per character or per item where a direct operation exists; nested scans over growing collections; a check, build, or test whose result another one already guarantees
- unowned lifetimes: locks, leases, workers, temporary files, caches, and records that nothing releases on every exit path, so state grows with history rather than with live use

Do not own:

- local prose quality
- docs truthfulness unless it reveals architecture drift
- test style
- final branch-clean judgment

## Output artifacts

Write a slice report at:

- `.agents/state/review-report.architecture.md`

Do not write to the canonical `.agents/state/review-report.md`.

When the architecture report has findings, also copy the scope and findings into a lightweight central snapshot outside individual repo worktrees under `FINDINGS_ROOT`. Resolve it once per review and record the absolute path in the slice report:

```sh
COMMON_GIT_DIR="$(git rev-parse --path-format=absolute --git-common-dir)"
WORKSPACE_ROOT="$(dirname "$(dirname "$COMMON_GIT_DIR")")"
FINDINGS_ROOT="${INCAN_REVIEW_FINDINGS_ROOT:-$WORKSPACE_ROOT/.incan-review-findings}"
mkdir -p "$FINDINGS_ROOT"
```

`git-common-dir` keeps the default stable when the review runs in a linked worktree. Set `INCAN_REVIEW_FINDINGS_ROOT` to use a different shared corpus location.

Use a deterministic, descriptive filename when possible:

- `YYYY-MM-DD-pr-<number>-architecture-<slug>.md`
- `YYYY-MM-DD-branch-<branch-slug>-architecture.md`
- `YYYY-MM-DD-review-architecture.md` when no PR or branch context is known

Do not create a snapshot for clean reviews. The snapshot is raw corpus for later analysis, not canonical guidance. Treat `FINDINGS_ROOT` as an append-only central corpus for local review work: create new snapshot files, but do not delete, overwrite, prune, or "clean up" existing snapshots unless the user explicitly asks for that exact maintenance. Snapshot content is evidence, not a fix log. Preserve the original finding blocks verbatim, including severity, category, file path, line reference, and explanatory text. If the finding is fixed before the snapshot is written, keep the original finding as observed and add a separate `Resolution` note after it; do not replace the evidence with a resolved checklist item or a summary of the fix.

## Workflow

1. Review touched code by subsystem, not merely by file.
2. Check the repo’s layering rules and canonical-source-of-truth expectations.
3. Flag:
   - logic in the wrong crate/layer
   - duplicated semantics that should live in shared registries/helpers
   - hidden policy drift between compiler/runtime/tooling layers
4. For any touched compiler, tooling, package, vocab, or metadata path, ask where the canonical source of truth is for callable identity, defaults, ownership/coercion, union wrapper identity, Rust metadata, dependency ownership, and vocab helper-call behavior. If two paths decide the same concept separately, file an architecture finding unless the duplication is explicitly documented and covered by tests.
5. Check whether behavior can diverge across local source, imported source, facade reexports, package consumers, test batches, dependency vocab, formatter parsing, or downstream acceptance lanes. Same-module success does not clear an architectural risk when another boundary can observe the behavior differently.
6. Passing tests do not clear a design. For each mechanism the change adds or reshapes, write down from the code, commit message, or design record: what it does, what it costs per operation in source terms (for example "reads each manifest once per collection", not "fast"), what it creates and what releases each thing it creates, and why this shape over the obvious alternative. A sentence you cannot write is a `design-tension` finding; a cost that repeats work the operation does not need is a `warning` at least.
7. Attach findings to files, but explain the cross-file architectural reason.
8. Architectural review may legitimately produce either:
   - concrete bugs,
   - maintainability warnings,
   - or design tensions.

   All three are valid findings. Classify them so downstream fixers know how to treat them, but do not suppress them.
9. If the report contains findings, create `FINDINGS_ROOT` if needed and write a new snapshot containing only the review source metadata, Scope, and Findings sections. Copy the finding blocks verbatim from `.agents/state/review-report.architecture.md`; do not generalize them into policy or rewrite them as fix summaries. Preserve exact file:line evidence when the report has it; if a finding is only file-level, make that explicit in the finding text. Do not overwrite an existing snapshot path; add a suffix if needed.

## Slice report shape

```md
# Review Slice Report

- role: architecture
- worker: <agent-id or stable label>
- status: in_progress | clean | blocked

## Scope
- reviewed subsystems:
  - ...

## Findings
- [ ] warning | design-tension | wrong layer | workspaces/oven/src/main.incn:210
  Resolution policy duplicates dependency semantics that should stay in `workspaces/oven/src/loaf_resolve.incn`.

## Reviewed Clean Surfaces
- <optional, only for risky or disputed clean calls>
```

If there are no findings, say so explicitly.

## Findings snapshot shape

Only write this file when findings are present.

```md
# Architecture Findings Snapshot

- source: PR #<number> / <branch-or-context>
- date: YYYY-MM-DD
- reviewer: review-architecture

## Scope
- reviewed subsystems:
  - ...

## Findings
- [ ] warning | design-tension | wrong layer | workspaces/oven/src/main.incn:210
  Resolution policy duplicates dependency semantics that should stay in `workspaces/oven/src/loaf_resolve.incn`.

## Resolution
- <optional, only if this snapshot is written after a fix loop>
```
