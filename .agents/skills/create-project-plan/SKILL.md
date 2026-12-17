---
name: create-project-plan
description: Drafts a project plan for work larger than one implementation plan, such as a release, a dev line, a milestone, or an RFC-wide effort. The plan names the destination, non-goals, acceptance contract, open decisions, what is not yet specified, and the slices. Use when the user asks for a project, release, or milestone plan, or when multi-slice work is about to start without one. Plans only; it never implements.
---

# Create project plan

## When to use

Apply when the work spans several slices, issues, or sessions and someone has to decide what the pieces are before any of them is built: a release or dev line, a milestone, an RFC-wide implementation, or a loose idea that is clearly bigger than one change.

Do **not** use it for one bounded change. If the survey in step 2 finds a single slice and no open decision, say so and stop: that work needs an implementation plan, not a project plan.

**Identify the repository root** from the user's path or context. Follow that repo's **`AGENTS.md`** and **`CONTRIBUTING.md`** for commands, budgets, and boundaries.

## Plan, don't do

The output is a plan. This skill writes no production code, creates no implementation branch or worktree, and opens no PR. A probe that answers a decision is allowed; it is thrown away once its result is recorded.

Nothing written in the plan can lift this rule. If the plan seems to need execution to move forward, it has reached its edge: record what is open and hand it back.

## Inputs

- **A goal, release, dev line, or milestone**: plan it from the issues, RFCs, and code it names.
- **An RFC**: the RFC's `Implementation Plan` and `Progress Checklist` are the slice list. Do not write a second one. Strengthen them in the RFC when they are weak, and add only what the RFC lacks: the acceptance contract and the open decisions. The RFC's unresolved questions are open decisions of type `maintainer`; do not settle design here that belongs in the RFC.
- **An existing issue tree**: read it and point at it. Restate nothing an issue already holds.

## Workflow

1. **Name the destination.** One or two sentences on what is true when the project is done, and the explicit non-goals. The destination fixes the scope every later item is measured against, so settle it first. If it is ambiguous, ask a short numbered list and stop.
2. **Survey breadth-first.** Fan out across the whole space before going deep on any thread: the issues and RFCs in scope, the code areas they touch, the boundaries that can observe the change, and the downstream consumers.
3. **Sort what the survey found** into four places: decided, open decision, not yet specified, out of scope. See [Open decisions](#open-decisions) and [Not yet specified](#not-yet-specified).
4. **Close what can be closed now.** Run the `research` and `probe` decisions. Put the `maintainer` decisions to the maintainer in one numbered list, each with a recommendation and its evidence.
5. **Write the acceptance contract.** See [Acceptance contract](#acceptance-contract).
6. **Define the slices** that are sharp enough to define. See [Slices](#slices).
7. **Hand over the plan and stop.** State what is still open and which slices it blocks.

## Open decisions

A decision is a question whose answer changes the slices. It is not a piece of the build. Any item that reads "build the X" is a slice, not a decision.

Give each open decision a type, which says who can close it:

| Type | Closed by | Use when |
| --- | --- | --- |
| `research` | An agent alone | A fact is missing: documentation, an upstream API, existing behavior in the code |
| `probe` | A small experiment | "Can it express this" or "how does it behave" is the question. Record the capability evidence, as plans for Incan work already require |
| `maintainer` | The maintainer, in their own words | The answer is a preference, a priority, or a design choice |

An agent never answers a `maintainer` decision on the maintainer's behalf, and never closes one by choosing among its own alternatives. It prepares the question, the options, and a recommendation.

Each open decision records the question, its type, and the slices it blocks. `research` decisions are independent of each other and may be run at the same time.

A closed decision becomes one line: the answer, and a link to where the detail lives (the RFC, the design record, the issue). The plan is an index of decisions, not their store. A decision lives in exactly one place.

## Not yet specified

A project plan is deliberately incomplete. Do not plan what cannot yet be seen.

The test is whether the question can be stated precisely **now**, not whether it can be answered now:

- **Open decision** when the question is already sharp, even if it is blocked.
- **Not yet specified** when it cannot be phrased that sharply yet. Write the suspected question and the area to revisit, as loosely as the view allows. Do not cut it into slice-sized pieces: one patch may later become several slices, or none.

Everything in this section is in scope. Work beyond the destination goes under non-goals instead and does not come back unless the destination is redrawn.

Later slices that rest on assumptions an earlier slice may overturn are a sign that too much was specified. Move them here.

## Acceptance contract

Define the acceptance contract before any slice is built. It is not a release-branch checklist: it tells implementers which tests, downstream checks, and docs are needed before the project can be called done, so that the release branch verifies the contract instead of discovering it.

Include:

- the direct/local behavior under test;
- each boundary that can observe the same behavior: import, reexport/facade, package consumer, dependency-owned type, test batch, vocab/desugarer, formatter, or Rust metadata;
- downstream acceptance lanes such as IncQL when the changed surface is exercised there;
- performance/progress expectations when touching prewarm, metadata, test runner, CI, or cache behavior;
- docs, rustdocs, generated references, release notes, and RFC lifecycle work;
- boundaries explicitly not applicable, with the reason.

Mark each item with the slice that carries it. An item no slice carries is a gap in the plan.

## Slices

Define a slice only when it is sharp. Each slice states:

- its goal, as an observable end-state;
- the files or directories it owns, without overlap with any other slice;
- its non-goals;
- what it depends on: other slices, and any open decision that blocks it;
- the acceptance-contract items it carries;
- the verification that proves it, as an exact command from the target repo. Do not invent targets.

Size a slice so that one implementation plan can cover it. Say which slices have disjoint ownership and no dependency between them, because those can be worked at the same time. Leave how they are executed out of the plan.

When the maintainer keeps the plan on GitHub as a parent issue with one sub-issue per slice, give each sub-issue body `Scope`, `Acceptance`, and `Depends on`, and give the parent a `Done when` list. Write to GitHub only when asked.

## Revising a plan

A plan is revised when execution shows it was wrong, by this skill, not by whoever is executing it.

- State what changed, then update the destination, decisions, and slices that follow from it.
- A closed decision that turned out wrong is reopened explicitly. Do not design around it.
- A slice that turns out to sit beyond the destination moves to non-goals with one line on why.
- Clear each item from **Not yet specified** when it becomes a decision or a slice, so it lives in one place.

## Output

Produce a **single markdown plan** (a `.project-plan.md` file, or the body of a parent issue). Skeleton: [reference.md](reference.md).

Keep it short. Follow the design-record rule: decisions, boundaries, consequences, and non-goals, with a sentence or two per decision. Mechanism belongs in the slices' own implementation plans, commit messages, and rustdoc.

## Checklist

- [ ] The destination and non-goals were settled before anything else
- [ ] Every open decision is a question, has a type, and names the slices it blocks
- [ ] No `maintainer` decision was answered by an agent
- [ ] Closed decisions are one line each, with a link to where the detail lives
- [ ] Nothing appears in both **Not yet specified** and another section
- [ ] The acceptance contract exists and every item names the slice that carries it
- [ ] Slice ownership does not overlap, and every verification command exists in the target repo
- [ ] For an RFC, the slice list is the RFC's own plan and checklist, not a copy
- [ ] No production code, implementation branch, worktree, or PR was created
