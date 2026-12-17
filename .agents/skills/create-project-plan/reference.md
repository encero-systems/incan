# Project plan template (copy-paste)

Replace bracketed sections. Remove sections that do not apply. Take every verification command from the target repo.

```markdown
# Project plan: [short title] ([issue, RFC, milestone, or dev line])

## Destination

[What is true when this project is done. One or two sentences.]

## Non-goals

- [Work ruled beyond the destination] — [why]

## Decisions

- [Decision, as a short name]: [one-line answer] ([link to where the detail lives])

## Open decisions

| Question | Type | Blocks |
| --- | --- | --- |
| [A precise question] | `research` / `probe` / `maintainer` | [slice names] |

## Not yet specified

- [Suspected question or area to revisit, as loosely as the view allows]

## Acceptance contract

| Item | Carried by |
| --- | --- |
| [Direct/local behavior] | [slice] |
| [Boundary that can observe it] | [slice] |
| [Downstream acceptance lane] | [slice] |
| [Performance/progress expectation] | [slice] |
| [Docs, rustdocs, generated references, release notes, RFC lifecycle] | [slice] |
| [Boundary not applicable] | n/a — [reason] |

## Slices

### [Slice name]

- **Goal**: [observable end-state]
- **Owns**: [files or directories]
- **Non-goals**: [what this slice leaves alone]
- **Depends on**: [slices, open decisions, or none]
- **Acceptance**: [contract items this slice carries]
- **Verification**: `[exact command from the target repo]`

## Can be worked at the same time

- [Slice names with disjoint ownership and no dependency between them]
```
