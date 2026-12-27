# RFC 183: Workspace-shared version

- **Status:** Implemented
- **Created:** 2026-12-26
- **Author(s):** Danny Meijer (@dannymeijer)
- **Related:**
    - RFC 077 (workspace and multi-package projects)
    - RFC 117 (Loaf project and dependency authority)
    - RFC 118 (Incan and Oven command-line surfaces)
- **Issue:** —
- **RFC PR:** [#4759](https://github.com/encero-systems/incan/pull/4759)
- **Written against:** v0.6
- **Shipped in:** v0.6

## Summary

A workspace root may declare one version under `[workspace.project]`. Each member chooses whether to inherit it with `version = { workspace = true }` in `[project]`. Members with literal versions keep them. `oven version --workspace` changes the shared value and lists the inheriting members; publication remains per member.

## Motivation

Loaves that move together currently repeat their version in every manifest. One missed edit leaves them on different versions. An optional shared value removes that repetition using the opt-in spelling members already use for shared dependencies.

## Goals

- Let a workspace root declare one shared version and let each member opt into it explicitly.
- Resolve an inherited version once, so every reader of a member's version sees the same value and nothing published depends on the root.
- Change the shared version with one command that names the members it affects.
- Refuse every malformed declaration at the manifest that holds it, with its remedy.

## Non-Goals

- Requiring a shared version or changing members that keep their own versions.
- A workspace release, coordinated publication, or atomic multi-package publication.
- Inheriting any other project identity field.

## Guide-level explanation

A virtual workspace's root `loaf.toml` may contain:

```toml
[workspace]
members = ["packages/core", "packages/cli"]

[workspace.project]
version = "1.2.0"
```

The member `packages/core/loaf.toml` opts in:

```toml
[project]
name = "core"
version = { workspace = true }
```

The member `packages/cli/loaf.toml` keeps its own version:

```toml
[project]
name = "cli"
version = "0.4.0"
```

`core` has version `1.2.0`; `cli` has version `0.4.0`. `oven version --workspace patch` changes only the root's value to `1.2.1` and lists `core`. `oven version --workspace --set 2.0.0` sets the same root value explicitly. Neither command rewrites a member manifest.

## Reference-level explanation

### Manifest and resolution

`[workspace.project].version` is optional and must be a quoted SemVer version. A member's `[project].version` must be either its existing literal form or exactly `{ workspace = true }`. Every member, including RFC 077's implicit root member, may opt in. An inheriting project takes its version from the nearest workspace root at or above it; when that workspace does not hold the project as a member, the inheritance is refused (refusal 1) and no workspace further up is consulted. An ancestor workspace that does not contain a project has no authority over its version.

Every reader of a member's project version must use the resolved value: project intake, locking, inspection, Rust's `CARGO_PKG_VERSION`, and publishing included. A lock or published record must carry that resolved version, never the opt-in table. A published member must stand alone without the workspace root supplying its version.

### Refusals

Each refusal must identify the manifest, explain what is wrong, and give the remedy:

1. Inheritance outside workspace membership must be refused at the project's manifest; declare a literal version or make the project a workspace member.
2. Inheritance without a root `[workspace.project].version` must be refused, naming both manifests; add the root value or use a member-local literal version.
3. Any additional key beside `workspace = true` in an inherited version must be refused at the member manifest; remove the extra key or use a literal version. Inheritance takes the whole version.
4. Any key other than `version` in `[workspace.project]` must be refused at the root manifest, naming the key; keep that field in the member's `[project]` instead.
5. An invalid root version must be refused at the root manifest once, rather than once per inheriting member; write a quoted SemVer version.

`[workspace.project]` declares its manifest a workspace root whether or not a `[workspace]` table is also written, because a dotted table declares its parent table. It is never refused for lacking one. It enrolls no project: membership follows RFC 077, and refusal 1 applies to a project outside it.

### Version commands

`oven version --workspace BUMP` and `oven version --workspace --set V` must change only `[workspace.project].version` in the workspace root and list the members that inherit it, in workspace order. An existing shared value may be changed even when that list is empty. When the root declares no shared value yet, `--set V` creates it and `BUMP` refuses, naming the `--set` form. Existing bump, explicit-version validation, dry-run, and rules for mutually exclusive selectors apply. `--workspace` must refuse `--member` and `--exclude`, because it changes the root rather than a selection of members. The command must check every member's version declaration before it writes, so a malformed member leaves the root unchanged. Member manifests and locks must not be rewritten by the command.

On an inheriting member, `oven version BUMP` or `oven version --set V` must refuse to write, name the member manifest, explain that the version belongs to the workspace, and point to `oven version --workspace BUMP` or `oven version --workspace --set V`, respectively. Commands on a member with a literal version retain their existing behavior. With no arguments, `oven version` still reports the toolchain version.

### Inspection

Workspace inspection must show each member's resolved version and the manifest it comes from: the member's own manifest for a literal version, the workspace root's for an inherited one. Version changes expose their affected members through the command's list. Refusals point to the declarations that need correction.

## Design details

### Compatibility

This RFC supersedes the clause “Workspace members keep independent `[project].version` values” in RFC 077 only for opting-in members. Its non-goal “Requiring all workspace members to share one package version” stands. Each publication remains separately validated, with its own identity and result.

For `oven version --workspace`, this RFC also replaces RFC 077's rule that `version` must reject a multi-member scope: this explicit form edits the shared root value, rather than each selected member. Other commands and unqualified member selection retain their existing scope rules. Manifest and lock names follow RFC 117: `loaf.toml` and `oven.lock`.

## Alternatives considered

- Keep repeated literal versions: coordinated edits remain the caller's responsibility.
- Make the root version apply automatically: merely adding it would change members that never opted in.

## Drawbacks

A member's authored version may require reading the root manifest. Changing one value changes every inheriting member's version, making the command's member list necessary.

## Layers affected

- **Manifest / Oven:** must validate the two version forms and resolve inheritance for every version reader.
- **CLI / tooling:** must implement the root mutation and member refusal contracts and show resolved versions through inspection.
- **Locking / publication / Rust interop:** must consume resolved versions; published version metadata must not depend on the workspace root.

## Progress Checklist

### Manifest / Oven

- [x] Accept `[workspace.project].version` and the member opt-in `version = { workspace = true }`, with mixed literal and inheriting members.
- [x] Resolve an inherited version from the nearest owning workspace for intake, locking, inspection, Rust's `CARGO_PKG_VERSION` and publication.
- [x] The five manifest refusals, each at its manifest with its remedy.

### CLI / tooling

- [x] `oven version --workspace BUMP` and `oven version --workspace --set V`, listing the inheriting members; `--set` introduces a missing shared value and a bump refuses without one.
- [x] The member-local refusal on an inheriting member, naming the workspace command.
- [x] Workspace inspection reports each resolved version and its source manifest.

### Locking / publication

- [x] Locks and published metadata carry the resolved version and stand alone without the root.

### Tests and docs

- [x] Existing literal-version projects keep their behavior.
- [x] The manifest, command-line and workspace how-to pages and the release notes describe the shared version.

## Design Decisions

- When the workspace root declares a workspace but no shared version yet, `oven version --workspace --set V` must create `[workspace.project].version` with `V`. That is how a workspace introduces its shared version; members then opt in one by one. `oven version --workspace BUMP` must refuse in that case, because there is no value to bump, and must name `oven version --workspace --set V`.
