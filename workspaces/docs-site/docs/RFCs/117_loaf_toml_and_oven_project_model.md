# RFC 117: `loaf.toml` and Oven's language-neutral project model

- **Status:** Planned
- **Created:** 2026-08-04
- **Author(s):** Danny Meijer (@dannymeijer)
- **Related:**
    - RFC 013 (Rust crate dependencies)
    - RFC 015 (hatch-like tooling and project lifecycle CLI)
    - RFC 020 (offline, locked, and reproducible builds)
    - RFC 023 (compilable stdlib and Rust module binding)
    - RFC 031 (Incan library system)
    - RFC 125 (`loaves.pub` Loaf registry and baked asset distribution; supersedes RFC 034)
    - RFC 073 (environment matrices and toolchain constraints)
    - RFC 076 (project mutation policy and recovery)
    - RFC 077 (workspace and multi-package projects)
    - RFC 078 (tool execution and typed workflow actions)
    - RFC 079 (`loaves.pub` artifact graph)
    - RFC 097 (Rust-hosted Incan caller)
    - RFC 104 (ambient runtime capabilities and receipts)
    - RFC 112 (crash-safe local publication and file coordination)
    - RFC 114 (compiled providers, SDK components, and package features)
    - RFC 116 (typed C ABI interop)
    - RFC 118 (Incan and Oven command-line surfaces)
    - RFC 119 (Oven-native Rust build facets and Cargo interoperation)
- **Issue:** [#1009](https://github.com/encero-systems/incan/issues/1009) (implementation); [#1063](https://github.com/encero-systems/incan/issues/1063) (design closure)
- **RFC PR:** —
- **Written against:** v0.5
- **Shipped in:** —

## Summary

This RFC replaces `incan.toml` with `loaf.toml` as the sole authored manifest for an Oven-managed project. A `loaf.toml` may describe one project, a rooted workspace, or a virtual workspace. Its package, target, lock, cache, and receipt model is language-neutral. Incan and Rust are the built-in authored source facets; checked C interop remains under `[interop.c]`; other foreign integrations require their own explicit interop RFC rather than becoming ambient source languages.

`[project]` remains the familiar metadata table. `[workspace]` remains the explicit repository-coordination table. Dependencies use one typed graph whose unit kind and origin are explicit when the defaults are insufficient: every package dependency is a Loaf and defaults to `loaves.pub`, including third-party Rust packages, which `loaves.pub` adopts into Loaves (RFC 125), and foreign/system requirements use Oven-managed providers. Oven resolves authored intent into `oven.lock`, then bakes the selected target into immutable, verified `*.loaf` assets and receipts. Oven never runs Cargo; a repository with only `Cargo.toml` becomes a Loaf through a one-time, explicit conversion.

This RFC also rehomes the authored configuration boundaries of existing environment, matrix, action, workspace, provider, and interop RFCs. It does not define the final command spelling or a general-purpose task shell.

## Core model

Read this RFC as thirteen foundations:

1. **One authored manifest:** `loaf.toml` is the only Incan/Oven project manifest. `incan.toml` is not read as a compatibility format.
2. **A familiar project table:** `[project]` owns package identity and publication metadata. The filename carries the Loaf vocabulary; the metadata table remains ordinary and legible.
3. **A workspace is an optional hierarchy:** `[workspace]` declares explicit members and shared policy. A root with both `[project]` and `[workspace]` is a rooted workspace; a root with only `[workspace]` is virtual. Members may form explicit structural child groups, but the root remains the sole authority for resolution, locking, registry trust, target policy, and receipts.
4. **The package graph is language-neutral:** every dependency is one logical requirement with a typed provider contract. The author does not choose a separate Incan-versus-Rust dependency table.
5. **Origins are configurable:** Loaf packages default to `loaves.pub`. There is no crate dependency kind: a third-party Rust package is consumed as the Loaf `loaves.pub` adopted it into (RFC 125). A project may explicitly select registered private Loaf registries, Git, path, or other supported controlled sources.
6. **Provider semantics stay visible:** a Loaf contributes what its facets declare (checked Incan semantic/provider facts, Rust units and their implementation requirements, or both), and a system/foreign provider contributes a verified target requirement. Oven must not flatten those differences or expose backend details as public Incan API.
7. **Core source facets are convention-first and unambiguous:** a conventional single-language project uses the ordinary `src/` layout. A mixed or nonstandard project declares non-overlapping `[incan.source]` and `[rust.source]` roots; `.incn` and `.rs` files never compete within one undiscriminated source root. C source inputs, headers, shims, and artifacts remain deliberate `[interop.c]` concerns. A Loaf never implicitly consumes a neighboring `Cargo.toml`.
8. **Targets have three scopes:** a Loaf declares supported target/interface combinations; a workspace declares shared delivery policy; a bake invocation chooses one concrete target, carrier, profile, and feature closure that produces a target-bound `*.loaf` asset.
9. **Plans precede effects:** resolution, import, installation, or the presence of a file must not execute package code. Oven exposes a plan before baking and records the actual execution in a receipt.
10. **Named environments and actions are explicit Loaf intent:** the standard `dev`, `test`, `lint`, and `docs` environments always exist; authored environment and typed-action configuration moves out of `[tool.incan.*]` and into the Loaf model. Environments select named, reproducible command contexts; they do not silently change a production bake.
11. **Derived state is separate:** `oven.lock`, immutable `*.loaf` assets, the artifact store, selected host toolchains, caches, staged outputs, generated code, and receipts are not authored Loaf configuration.
12. **Distribution assets are verifiable and reusable:** a `*.loaf` asset is immutable and target-bound. It identifies the selected project/facet, target, carrier, profile, resolved graph, payload digest, and receipt; those facts reserve the compatibility boundary through which an `loaves.pub` consumer can safely reuse a pre-warmed asset rather than rebuild it. Its wire or bundle format is outside this RFC.
13. **Oven never runs Cargo:** a directory with only `Cargo.toml` is not an Oven project; it becomes one through a one-time, explicit conversion that writes `loaf.toml` (RFC 119). A directory containing `loaf.toml` is a Loaf project; Cargo files there are ignored with a diagnostic.

## Motivation

The current `incan.toml` correctly introduced project identity, dependency declarations, SDK selection, build configuration, workspaces, environment configuration, Rust dependency declarations, and Oven interop requirements. It now carries an assumption that no longer fits the intended architecture: that a project's identity is primarily Incan source and that Rust is a special external implementation substrate.

That assumption is constraining in both directions. An Incan-authored package may need a Rust crate, a C ABI library, a C++ shim, a target SDK, or a JNI/Python carrier without ceasing to be one package. A Rust-authored project that elects to use Oven should be able to adopt the same package, target, receipt, and workspace model without being forced to rewrite its sources into Incan. Cargo must remain runnable where Cargo is explicitly authoritative, but Cargo's implicit build scripts, proc macros, target conventions, and workspace semantics must not become accidental Loaf semantics.

The same pressure exists at the repository root. A separate `oven.toml` would distinguish package metadata from workspace orchestration, but introduces two canonical files and an ownership/discovery boundary without a demonstrated capability need. Cargo already demonstrates that one manifest can express a root package, a virtual workspace, or both. `loaf.toml` can do the same when its table scopes are explicit.

Oven is more than a package resolver. It must plan target-specific C ABI, JNI, Python, Rust-host, and other carrier builds; select and verify toolchains; materialize controlled environments; protect shared artifact stores; and describe exactly what happened. That requires a manifest that captures desired inputs, not hidden host discovery or arbitrary execution.

## Goals

- Replace `incan.toml` with `loaf.toml` wholesale.
- Preserve `[project]` as the familiar package-metadata surface.
- Preserve rooted and virtual workspace forms using optional `[workspace]`.
- Give Incan packages, Rust crates, and foreign/system providers one dependency grammar while retaining their distinct resolver and linkage contracts.
- Make `loaves.pub` the default origin for every package dependency, Rust packages included, while allowing registered alternative Loaf registries and explicit sources.
- Define safe discovery when `loaf.toml` and `Cargo.toml` coexist.
- Permit explicitly declared hierarchical sub-Loaves under one inherited root-workspace authority.
- Keep source-language choice out of the package identity while avoiding implicit Cargo participation.
- Define a target model that distinguishes platform target, deployable carrier, profile, and delivery policy.
- Distinguish authored intent (`loaf.toml`), resolved graph (`oven.lock`), and immutable target-bound distribution assets (`*.loaf`) without making any of them hidden state.
- Make plans, declared effects, selected inputs, output artifacts, and receipts inspectable.
- Rehome environment/matrix/action configuration ownership to Oven without re-specifying the semantics already owned by RFCs 073 and 078.
- Rehome package-level C ABI configuration from `[oven.interop]` into `[interop]`, a direct semantic root that other binding kinds may share, while retaining RFC 116 as the owner of C safety semantics.
- Establish `[incan.source]` and `[rust.source]` as the built-in source-facet roots for mixed or nonstandard projects, while retaining convention-first simple projects.
- Reserve `[interop.*]` for other typed binding integrations without defining a plugin system, arbitrary foreign-tool execution, or a Python/JNI/Go/Ruby source model.
- Keep locks, caches, credentials, selected SDK paths, staged artifacts, and generated output out of the authored manifest.
- Leave command spelling and CLI ergonomics to RFC 118.

## Non-Goals

- Defining a separate `oven.toml` root manifest.
- Preserving `incan.toml`, `incan.lock`, or `[tool.incan.*]` as legacy compatibility formats.
- Defining the final `oven` versus `incan` command-line binary, aliases, or command hierarchy.
- Reimplementing arbitrary Cargo behavior, including implicit `build.rs` execution, proc-macro execution policy, or Cargo workspace discovery, for Loaf projects.
- Defining the full `loaves.pub` registry protocol, how `loaves.pub` adopts packages from crates.io, registry hosting, or publishing UX (RFC 125).
- Defining C ABI safety rules, direct C++ ABI interop, JNI safety rules, Python extension safety rules, or a universal foreign-runtime type system.
- Defining pluggable interop registration, installation, discovery, or execution. Other binding kinds require their own RFC and implementation work.
- Defining remote execution, distributed builds, or a general-purpose shell/task runner.
- Defining the `*.loaf` wire or bundle format, registry transport, or archive layout; a dedicated artifact-format RFC owns those details.
- Allowing packages to run arbitrary installation, import, or lifecycle hooks.
- Giving cold, warm, and hot Loaves normative compiler or package semantics in this RFC.

## Prospective supersession of closed RFC decisions

Closed RFCs remain historical records and are not retroactively edited. This RFC explicitly supersedes the following decisions for implementations that adopt the Loaf/Oven project model:

- **RFC 013 and RFC 031:** separate authored `[dependencies]` and `[rust-dependencies]` tables, and the assumption that a consumer's dependency graph is authored as Cargo wiring. `loaf.toml` has one typed dependency graph; provider-specific Rust requirements remain visible facts rather than a second authoring domain.
- **RFC 015:** `incan.toml` as the project manifest, nearest-manifest root discovery, project generation that writes `incan.toml`, and `[tool.incan.envs]` as the environment-configuration home. `loaf.toml` is the sole authored manifest, while environment semantics remain owned by their dedicated RFCs.
- **RFC 020:** `incan.lock` as the generated resolution identity. The reproducibility and locked/offline requirements remain; their generated artifact is `oven.lock`.
- **RFC 077:** a flat workspace that forbids nested workspaces. Explicit membership, rooted and virtual workspace forms, and one shared resolution boundary remain; a member may now declare explicit sub-Loaves within a single inherited root-workspace authority.
- **RFC 112:** the public lockfile path used by its publication examples. Crash-safe publication and coordination requirements remain unchanged, but the published lockfile is `oven.lock` and its companion coordination identity follows that name.
- **RFC 114:** references to the canonical `incan.lock` graph. Its distinction between public Loaf features and provider-specific implementation features remains unchanged; the resolved graph is recorded in `oven.lock`.

This RFC does not supersede the retained semantic contracts in those RFCs: reproducibility, explicit workspace membership, crash-safe publication, checked library surfaces, and public package-feature meaning remain requirements. It changes the authored manifest, authority hierarchy, dependency presentation, and derived-state names through which those contracts are implemented.

## Terminology and mental model

The user-facing contract is intentionally small: authors write `loaf.toml`; Oven plans and bakes it. The surrounding bread vocabulary is a guide-level model and an Oven inspection affordance, not a second vocabulary users must configure.

```text
loaf.toml + declared sources + declared inputs
  -> Doughball (internal source-and-input mass)
  -> Oven shapes one or more Loaves (resolved logical build units)
  -> Oven bakes a selected Loaf for a selected target
  -> immutable target-bound *.loaf asset + execution receipt
```

- A **project** is the independently named and versioned unit described by `[project]`.
- A **workspace** is the explicit repository coordination boundary described by `[workspace]`; it is not itself a compiled package unless it also has `[project]`.
- A **`loaves/` group** is the repository convention for non-root workspace members. It may be nested, for example `loaves/stdlib/web/`; its path is not a dependency, publication, or Rust-crate identity.
- A **Doughball** is Oven's internal representation of the selected sources, declared dependencies, features, interop inputs, and policy before target shaping.
- A **Loaf** is the resolved logical build unit Oven obtains by shaping a Doughball for a selected package facet and target-compatible plan.
- A **`*.loaf` asset** is the immutable, verified, target-bound build and distribution asset emitted by a bake of a loaf-shaped carrier. It carries the selected Loaf identity, target/carrier/profile, resolved-graph identity, payload digest, and receipt identity. Its archive or wire format is outside this RFC.
- To **bake** is the operation that executes a resolved plan for a selected target/carrier/profile and produces a build artifact plus a receipt. "Bake" is a verb, not a required artifact type. The produced artifact's packaging depends on the selected carrier's shape (see below): a loaf-shaped carrier yields a `*.loaf` asset, a terminal carrier yields a plain build artifact. Both shapes still go through the same plan, policy decision, and receipt; only downstream-reuse packaging differs.
- **Cold**, **warm**, and **hot** Loaves may be shown by Oven's internal inspection and cache-status UX. Their precise state semantics are intentionally not specified here.
- A **carrier** is the target deliverable form: for example, a static library, framework, JNI shared library, Python wheel, Rust-host caller projection, executable, or another declared artifact family. Every carrier has a **shape**: **loaf-shaped** carriers (static library, framework, JNI shared library, Python wheel, Rust-host caller projection) produce a `*.loaf` asset meant for another Oven consumer to depend on or reuse; the **terminal** carrier `executable` produces a plain build artifact meant to be run or deployed directly, never depended on as a package. A carrier's shape is fixed by whichever RFC defines that carrier kind, not chosen per invocation.

## Guide-level explanation

### A single project

An ordinary project needs only `loaf.toml`:

```toml
[project]
name = "weather_service"
version = "0.6.0"
description = "A service that happens to use Incan and Rust sources"
requires-incan = ">=0.6,<0.7"
requires-oven = ">=0.6"

[dependencies]
web = { loaf = "incan/web", version = "0.1" }
serde = { loaf = "crates-io/serde", version = "1", features = ["derive"] }

[incan.source]
root = "sources/incan"

[rust.source]
root = "sources/rust"
```

Both dependencies resolve against `loaves.pub`. `crates-io/serde` is the Loaf `loaves.pub` adopted from the crates.io package `serde`; its Rust crate name stays `serde`. Neither the project identity nor the command to bake it changes because its implementation contains Incan, Rust, or both. The public package feature graph remains an Incan/Loaf contract. A requested feature of `crates-io/serde` is a request on that dependency; it does not automatically become a public feature of `weather_service`.

This example is mixed, so it names separate roots. An Incan-only project conventionally uses `src/*.incn`; a Rust-only project conventionally uses `src/lib.rs` or `src/main.rs`. Neither needs a source table. A mixed project must declare separate roots rather than placing `main.incn` and `main.rs` beside one another.

### A workspace of Loaves

The root `loaf.toml` can be a project and a workspace:

```toml
[project]
name = "incan"
version = "0.6.0"

[workspace]
members = [
  "loaves/compiler/syntax",
  "loaves/compiler/semantics",
  "loaves/stdlib/web",
  "loaves/stdlib/io",
]
default-members = [".", "loaves/compiler/semantics"]

[workspace.delivery.mobile]
members = ["loaves/stdlib/web"]
targets = ["aarch64-apple-ios", "aarch64-linux-android"]
profile = "release"
```

A virtual workspace omits `[project]` and retains `[workspace]`. Every member has its own `loaf.toml`; no member is inferred merely because it lives under `loaves/` or a nested group beneath it. A Rust-only member remains a Rust crate in its own source facet; `loaves/` is the repository's package hierarchy, not a replacement name for Rust compilation units.

The directory name is a repository convention, not an identity rule. A member can live anywhere inside the workspace root if it is explicitly included by `members`. `default-members` is what an Oven command acts on when no member is selected; the selection flags themselves (`-p`, `--workspace`, `--exclude`, `--delivery`) are defined once in RFC 118 and shared by every command.

### Nested `loaves/` groups

A workspace can group members recursively without flattening its repository layout. A group directory does not itself need a manifest:

```text
incan/
├── loaf.toml                         # root authority and oven.lock
└── loaves/
    ├── compiler/
    │   ├── syntax/loaf.toml
    │   └── semantics/loaf.toml
    └── stdlib/
        ├── io/loaf.toml
        └── web/loaf.toml
```

If a group itself needs a local member-selection boundary or narrower local requirements, it may declare a structural parent `loaf.toml` with explicit children. That parent inherits the root's resolved graph, lock, registry trust, target/delivery policy, and receipt boundary. It cannot create a second `oven.lock`, rebind a registry, widen target policy, or form a second publication authority.

Membership hierarchy is not a dependency graph. Parent/child placement, a shared workspace, and a selected closure create no runtime, linkage, or publication dependency between packages; those relationships exist only through declared typed dependencies. For example, `incql-core`, `incql-db`, and `incql-datafusion` can remain independently versioned packages whether or not one is structurally nested below another; any dependency between them is explicit in the consuming package's dependency table.

This hierarchy also permits efficient cache-status inspection: Oven can compare a receipt-bound aggregate for a parent before it descends into a child's declared closure. The exact cold/warm/hot definitions remain an Oven inspection concern rather than this RFC's package contract.

### Core source facets and deliberate interop

The source-root contract is intentionally small. A conventional single-language project requires no configuration. A mixed root names the two built-in source facets directly:

```toml
[incan.source]
root = "sources/incan"

[rust.source]
root = "sources/rust"
```

The roots must not overlap. Generated output is not an authored source root. The root's package/target authority remains in `loaf.toml`; neither source facet can select a different lock, registry, target, policy, or carrier.

Each built-in facet participates in a bake through one contract, the **facet provider**: given the selected sources, the resolved dependency graph, and the plan's target and profile facts, a facet provider contributes units to the RFC 119 unit graph, each with its role, host or target domain, declared inputs, and the identity facts RFC 124 requires, and nothing else. The Rust facet provider is RFC 119's native Rust build. The Incan facet provider consumes the compiler service (checked analysis, emitted Rust, and the RFC 123 representation) and contributes the resulting units. Oven's resolver, planner, store, executor, and registry client depend on the facet-provider contract only, never on a facet's compiler, so a Loaf with no Incan facet is built by an Oven that links no Incan compiler.

C is not a peer top-level source namespace. When a C integration needs authored shim source, it remains behind the deliberate C interop contract:

```toml
[interop.c.source]
root = "sources/c"
```

`[interop.c]` also owns C headers, ABI declarations, checked shims, linker artifacts, selected toolchain/provider facts, and their receipts. `[interop.python]`, `[interop.jni]`, `[interop.go]`, and similar names are reserved for their own concrete interop RFCs; this RFC does not define their schemas, plugin installation, or arbitrary foreign-language execution.

### Registries without ambient trust

`loaves.pub` is the authoritative and default backend for every Loaf, third-party Rust packages included (as the Loaves `loaves.pub` adopted them into). Beside it, every Oven installation has its **local store**, which is always available. The local store keeps what came from `loaves.pub`, and it is also where Oven keeps what it had to bake itself because `loaves.pub` did not have it yet: a compiled unit, or a build fact for a particular target and feature selection. Oven always looks in the local store first, then asks `loaves.pub`, and bakes into the local store only when neither has what it needs. The local store is a cache in front of the authority, never a second authority: it never overrides which published version a dependency resolves to. Only when no published version satisfies a requirement can a local provider adopt one, as a separate visible step that `oven.lock` marks (RFC 125).

Users or organizations explicitly register additional registries in Oven-controlled user or organization configuration. Registry configuration identifies the registry kind, its identity (a registry id derived from a pinned root public key, or from the two keys of a paired root, per RFC 125), one or more endpoints that serve that registry's signed content, trust policy, and a reference to credentials held outside the project. Endpoints are transport: any endpoint whose content verifies under the pinned root is the registry, so a mirror is an additional endpoint, not a separate trust decision.

```toml
# Illustrative Oven user/organization configuration, not loaf.toml.
[registries.encero]
kind = "loaf"
id = "sha256:9f3a…"                 # digest of the root key; never changes
root-keys = ["ed25519:MCow…"]       # pinned; rotated only through signed events; a move to a pair is a new id
endpoints = ["https://packages.encero.dev", "https://mirror.example.org/encero"]
trust = "require-signature"
```

A registry whose root is a pair of keys (RFC 125) is registered with both of them, in either order, and with the id that covers both:

```toml
[registries.acme]
kind = "loaf"
id = "sha256:41d7…"                 # digest of both root keys and their algorithms
root-keys = ["ed25519:MCow…", "slh-dsa-sha2-128s:MDAw…"]
endpoints = ["https://loaves.acme.example"]
trust = "require-signature"
```

`root-keys` names one Ed25519 key, or one Ed25519 key and one SLH-DSA-SHA2-128s key. A registration that names one key of a pair is an error and is never read as a registry with a single root key.

The project can select a registered source and the workspace can allow-list source identities:

```toml
[dependencies]
web = { loaf = "acme/web", registry = "acme" }

[workspace.registries]
allow = ["acme"]
```

The registry alias is convenience, not the security identity. `oven.lock` records the canonical registry endpoint and protocol, exact package identity, immutable digest, and observed signature/trust result. Credentials never enter `loaf.toml` or the lock. A project cannot silently register, rebind, or trust a registry on a developer's machine.

### A Loaf from a Git repository

A Loaf that is not on a registry can be used straight from its Git repository:

```toml
[dependencies]
helper = { git = "https://github.com/acme/helper", tag = "v1.2.0" }
```

The entry names the repository and exactly one of `rev`, `tag` or `branch`. Oven fetches that revision, reads the Loaf's `loaf.toml`, and resolves it like any other Loaf. `oven.lock` records the repository, the exact commit and a digest of the Loaf's sources, so a tag or branch that moves upstream changes nothing until `oven update` is asked to move it.

When a repository holds more than one Loaf, `loaf` names the one that is meant:

```toml
[dependencies]
parser = { loaf = "parser", git = "https://github.com/acme/tools", rev = "3f2a9c41d0c85e7a6b1f4d2c9e8a7b6c5d4e3f2a" }
```

A Git source holds a Loaf. A repository without a `loaf.toml` is refused. When it holds a Rust crate, the diagnostic names the two ways forward: depend on the Loaf a registry adopted from that crate, or convert the repository into a Loaf (RFC 119).

### Trusting compile-time code

Building a project runs code from its dependencies before the program itself runs: procedural macros (RFC 119), and vocabulary registration and desugarers (RFC 160). That code runs governed under RFC 104, with a grant that allows no network and no view of the user's files or credentials. Vocabulary code has no exception. Procedural macros have one: the user or organization may relax containment explicitly, under RFC 119's rules. The editor and Oven also run this code without being asked. The editor expands macros while a file is edited, and Oven prepares dependencies as soon as `loaf.toml` changes. They do that only for code the user trusts.

Trust is kept in Oven-controlled user or organization configuration, never in a project:

```toml
# Illustrative Oven user/organization configuration, not loaf.toml.
[trust]
publishers = ["acme"]                 # every Loaf that acme publishes
loaves = ["crates-io/serde_derive"]   # one adopted Loaf
projects = ["~/work/inventory"]       # this project's own sources
repositories = ["https://github.com/acme/helper"]   # every commit a lock pins from this repository
commits = [{ git = "https://github.com/acme/tools", rev = "3f2a9c41d0c85e7a6b1f4d2c9e8a7b6c5d4e3f2a" }]   # that commit alone
```

Trusting a publisher covers every Loaf it publishes, so a new package or version from `acme` does not ask again. A scope that holds adopted packages, such as `crates-io`, cannot be trusted as a whole, because its packages come from many unrelated authors; its Loaves are trusted one at a time. Trusting a Loaf also trusts its own lock: the Loaves it was published with, at exactly the versions and digests that lock pins. Trusting `acme` therefore covers the `crates-io` Loaves that acme's packages were built with, but not another version of one that the project's own resolution selects, and not a Loaf the project adds itself. Loaves that ship inside the signed toolchain, such as the standard library, need no entry, and their locks count the same way. A toolchain release may carry default trusted publishers. They appear in the configuration like any other entry and can be removed.

A Loaf from Git has no registry publisher, so it is trusted through its repository or through one commit. A repository entry covers every commit a lock pins from that repository. A commit entry covers that commit alone, so moving the lock to another commit asks again. Oven offers both when trust is missing.

When trust is missing, Oven names the publishers and Loaves that lack it and offers to trust each publisher, so one answer covers all of that publisher's Loaves. Until then, the editor checks the project without expanding macros or running desugarers, and Oven stops preparing once dependencies are fetched and verified. An explicit `oven build`, `oven run` or `oven test` is the user's own request and runs the code in its usual execution mode. Trust and execution mode are separate settings: trust decides whether code runs without an explicit request, the mode decides how it runs, and neither one implies the other.

### Declaring C ABI and carriers

A package declares interface intent and physical input requirements. Oven resolves the concrete target toolchain, SDK, artifacts, and deployment placement when it plans a bake.

```toml
[project]
name = "vision_runtime"
version = "0.6.0"

[interop.c]
headers = ["interop/include/vision.h"]
requires = ["vision-runtime"]

[targets.ios]
platforms = ["aarch64-apple-ios"]
carrier = "framework"

[targets.android]
platforms = ["aarch64-linux-android"]
carrier = "jni-library"
```

This example is intentionally schematic. `[interop]` is Loaf-owned requirement data; `[interop.c]` is the direct successor to RFC 116's C envelope. RFC 116 continues to define C declarations, ownership, buffers, verification, and checked shims. A JNI or Python interop RFC defines the corresponding language/runtime safety contract. They all reuse the same package-envelope distinctions: declared requirement, selected provider/toolchain, target-compatible carrier, lock identity, plan, `*.loaf` asset, and receipt.

### Baking and inspecting

Before Oven performs external work, it can show a plan containing selected members, dependencies, providers, target, carrier, profile, capabilities, declared inputs/outputs, and expected effect classes. Baking executes only that plan and emits a target-bound build artifact plus a receipt — a `*.loaf` asset for a loaf-shaped carrier, or a plain build artifact for a terminal carrier such as `executable`.

The exact CLI spelling is intentionally outside this RFC. The semantic operation is:

```text
select project/workspace member(s)
select target, carrier, profile, and features
resolve the locked provider graph
show/approve the plan when policy requires it
bake
inspect artifacts and receipt
```

### A Cargo project is converted, never run

Oven never runs Cargo. A repository containing only `Cargo.toml` is not an Oven project; an Oven operation there names the one-time conversion command (RFC 119), which reads the Cargo manifest and writes a `loaf.toml` once the user accepts it.

If both files are present, Oven must continue as a Loaf project and issue a warning equivalent to:

```text
Found loaf.toml and Cargo.toml. loaf.toml is authoritative; Cargo configuration
was ignored.
```

Oven must not parse, merge, or infer dependency, feature, source, workspace, build-script, or target policy from the adjacent Cargo manifest.

## Reference-level explanation

### Manifest discovery and shapes

1. `loaf.toml` is the canonical manifest filename. Project-aware discovery walks upward from the working directory or source path to the nearest directory containing it.
2. A manifest containing `[project]` and no `[workspace]` describes one project.
3. A manifest containing `[project]` and `[workspace]` describes a rooted workspace. The root project is a member without requiring `"."` in `members`.
4. A manifest containing `[workspace]` and no `[project]` describes a virtual workspace. It must declare at least one resolved member.
5. Workspace membership is explicit. The root's selected closure is formed by recursively expanding each selected member's explicit `members` declaration, subject to `exclude`; a path dependency does not imply membership.
6. A member may declare explicit child members, producing hierarchical sub-Loaves. Each non-root member has exactly one direct parent in the selected closure.
7. Membership and parent/child hierarchy are never dependency, linkage, or publication edges. Those edges arise only from declared typed dependency requirements; a path dependency does not imply membership, and membership does not imply a dependency.
8. The root workspace is the sole authority for the resolved graph, `oven.lock`, registry trust, workspace delivery policy, and receipt boundary. Child workspace declarations may add local membership and narrow local requirements, but may not create a lock, rebind registries, weaken trust, broaden target policy, or establish an independent publication authority.
9. A manifest containing neither `[project]` nor `[workspace]` is invalid.
10. `incan.toml` is not a project manifest after this RFC. A directory that contains it but no `loaf.toml` must receive a targeted diagnostic rather than legacy parsing.
11. If a `loaf.toml` project also contains `Cargo.toml`, Oven must warn and ignore Cargo configuration. The diagnostic must name the ignored file.

### Project metadata and source domains

`[project]` retains the project identity and publication fields from RFC 015: name, version, description, authors, maintainers, license, license files, readme, homepage, repository, documentation, issues, keywords, classifiers, toolchain constraint, privacy, entry points, and public features.

A project's canonical identity is its `name` and the registry it publishes to, and RFC 165 derives persistent model identities from it. A `name` written `<scope>/<name>` is an RFC 125 scoped name. A bare name, such as `weather_service` above, is a local name: it gives the project no canonical identity, and it cannot be published. `registry-id` names the registry the project publishes to by its registry id, as registry configuration records it, never by an alias or an endpoint. Without it, the registry is `loaves.pub`, whose root every toolchain release ships (RFC 125).

`requires-incan` remains an enforceable project compatibility requirement under RFC 073. It is a language/toolchain compatibility fact, not a claim that all implementation sources must be Incan. `requires-oven` states the minimum Oven version whose plan, lock, and receipt contracts the project relies on; a Rust-only Loaf may declare it without `requires-incan`. Both are published to the registry index so a resolver can skip versions the installed toolchain cannot build (RFC 125).

An Incan-only or Rust-only project uses its conventional `src/` layout without a source declaration. A project that contains both built-in source languages, uses nonstandard roots, or needs an authored C shim must declare the relevant non-overlapping root: `[incan.source]`, `[rust.source]`, or `[interop.c.source]`. A Loaf must diagnose `.incn` and `.rs` files in one undiscriminated root; it must not apply filename precedence. Generated inputs remain declared provider outputs rather than source roots.

When a Loaf project contains Rust source, Oven determines its compilation/linkage path from the Loaf plan and its declared Loaf and provider requirements. The presence of `Cargo.toml`, `build.rs`, or another Cargo convention does not grant that file execution or planning authority.

### Rust source facet

A Rust-bearing Loaf has a bounded, inspectable Rust facet. `[rust.source]` declares its root only when convention cannot. Rust-specific exceptions live beneath `rust.*`, not in a generic source table. The planner must know, either through the conventional default or an explicit declaration, every compiled crate's package name, crate root, edition, crate type, entry point where applicable, enabled feature set, and linkage/dependency requirements. A conventional `src/lib.rs` or `src/main.rs` may supply a default root only when it yields one unambiguous crate; multiple crates, nonstandard roots, nondefault crate names, nondefault editions, additional crate types, binary entry points, or feature mapping require explicit facet data.

The root spelling is settled; the compact `rust.*` exception fields remain RFC 119 work. No Rust compilation plan may be inferred from Cargo metadata. `oven.lock` and the receipt must record the selected Rust facet, compiler/toolchain identity, Rust-unit dependency closure, feature choices, and all provider-produced inputs that affect the resulting `*.loaf` asset.

The existence of `build.rs` must never execute it. A Loaf may support its intent only through an explicitly selected Oven provider or typed action whose inputs, outputs, capabilities, target/host role, policy decision, and receipt effects are declared and inspectable. Likewise, a procedural macro must be an explicitly resolved compiler-time provider with a recorded host identity and execution policy; an unsupported macro is a diagnostic, not a fallback to Cargo.

RFC 119 owns the detailed native-Rust facet grammar, the resolution of Rust-facet Loaves into compiled units, the direct-`rustc` planner, build-time provider envelope, Rust test/IDE projections, and explicit Cargo interoperation. This RFC retains the one-manifest, one-lock, one-workspace-authority boundary those facilities must obey.

### Typed dependencies and features

Every dependency requirement has a **unit kind** and an **origin**.

| Unit kind    | Default origin                      | Contributes                                                                 | Does not become                                 |
| ------------ | ----------------------------------- | --------------------------------------------------------------------------- | ----------------------------------------------- |
| `loaf`       | `loaves.pub`                         | the Loaf's facets: checked Incan semantic/provider facts, Rust units (RFC 119), and public package features | a Cargo crate or generated Rust source contract |
| `provider`   | Oven-managed system/foreign catalog | target-specific library, SDK, toolchain, runtime, or deployment requirement | an ambient host discovery result                |

There is no `crate` unit kind. A third-party Rust package is consumed as the Loaf a Loaf registry adopted it into (RFC 125): a Loaf with a Rust facet, its features, and its dependencies as Loaf dependencies, so its graph resolves like any other Loaf's. A manifest that names `crate` as a dependency key must be refused with a diagnostic that names the adopted Loaf form. Oven never reads a crates.io index, a crate's `Cargo.toml`, or a `Cargo.lock` to resolve or plan a Loaf.

An entry may override its default origin through a registered Loaf registry, Git, path, or another supported source form. The resolved provider contract determines the legal source forms. A Git origin follows "Git sources" below.

Project features remain additive public Loaf features as defined by RFC 114. They may enable optional Loaf dependencies and request public features from Loaf dependencies, including the features of an adopted Rust package's Loaf. A requested dependency feature is not exposed as a public project feature unless the project explicitly maps it through its public feature definition. Generated crate names and backend module paths remain implementation details.

Workspace inheritance remains explicit. A workspace may own a dependency identity and members may opt into it. A member may refine only the usage properties RFC 114 and the selected dependency kind allow; it may not silently replace the source, registry, package identity, or trust policy selected by the workspace.

### Git sources

1. A `loaf` dependency entry may name a Git source with `git`, the repository's URL, and exactly one of `rev` (a full commit id), `tag` or `branch`. An entry with `git` and none of the three, or more than one of them, must be refused. `git` excludes `registry` and `path`.
2. The URL must use `https` or `ssh` and must not carry credentials. Oven authenticates with credentials held outside the project, and they never enter `loaf.toml` or the lock.
3. The selected revision must hold a Loaf: a `loaf.toml` at the repository's root, or, when the entry gives `loaf`, the member of the repository's workspace with that project name. `loaf` is required when the repository holds more than one Loaf. A repository that holds no Loaf must be refused. When it holds a `Cargo.toml`, the diagnostic must name the adopted Loaf form and the conversion of RFC 119.
4. The fetched Loaf resolves like any other. Its facets, features and dependencies come from its manifest, and its dependencies resolve in the consumer's graph. A path dependency inside the fetched repository must stay inside it. When the entry gives `version`, the fetched manifest's version must satisfy it.
5. Two requirements on one Git-sourced Loaf, the same repository and project name, must select the same commit. Oven does not place two commits of one Loaf in a graph, and it must refuse with both requirements named.
6. The lock records the canonical repository URL, the revision as written, the resolved commit id, the Loaf's location in the repository, and a content digest of the Loaf's source tree.
7. A lock entry moves only on request: `oven update`, or an edit of the entry's revision. Resolution in locked or offline mode must use the recorded commit and digest and must not resolve a tag or branch again. A fetched tree whose digest differs from the lock must be refused.
8. Compile-time code from a Git source is trusted through a repository entry or a commit entry (see "Compile-time code trust").
9. A Loaf whose dependencies include a Git source must not be published to a registry (RFC 125), because a published Loaf's dependencies resolve from registries.

### Registry registration and trust

1. `loaves.pub` is the built-in, authoritative origin for `loaf` dependencies. The local store (see "Registries without ambient trust") sits in front of every registry as a cache and on-demand bake target; it is not a registry and cannot be selected as one.
2. Additional registries are registered through Oven-controlled user or organization configuration, never by an unreviewed dependency or an implicit network lookup.
3. A registry registration must declare a stable identity, unit kind/protocol, endpoint/index, and trust policy. The identity is a registry id derived from a pinned root public key, and the registration may list several endpoints, all equivalent once their content verifies (RFC 125). Credentials are referenced from secure user/organization storage rather than copied into project files.
4. A Loaf or workspace may allow-list registered registry identities. It may select an allowed alias but may not define credentials, rebind an alias, or weaken a user/organization trust policy.
5. The lock records canonical registry identity, protocol, exact resolved package/provider identity, version, immutable digest, source reference, and signature/trust outcome. An alias alone is insufficient for reproducibility or audit.
6. Resolution in locked or offline mode must not query an unrecorded registry, substitute an ambient local package, or accept a source with different trust facts.

RFC 125 (superseding RFC 034) is the protocol and publication authority for `loaves.pub`, including how it adopts packages from crates.io into Loaves; this RFC defines how `loaves.pub` participates in the generic Loaf graph. No Cargo registry participates in it.

### Compile-time code trust

1. Compile-time code is code from a Loaf that runs while a project is checked, built or prepared: procedural macros (RFC 119), and vocabulary registration and desugarers (RFC 160). Its authority is an RFC 104 grant, run in governed mode. The grant is empty for a desugarer, and covers the declared inputs for vocabulary registration and procedural macros. Governed execution enforces the grant with capability checks for Incan code and the Rust code it calls, and with operating-system containment generated from the grant for native code that in-process checks cannot see. The one exception is a relaxed mode for procedural macros, which only user or organization policy may select, under RFC 119's rules for a compiler process; vocabulary code has no exception (RFC 160). Trust and execution mode are separate. Trust decides only whether the language server and eager preparation run the code without an explicit request. It never selects, widens or implies a relaxed mode, and a relaxed mode never implies trust.
2. Trust entries live only in Oven-controlled user or organization configuration. A Loaf, a workspace or a lock must not add, widen or imply one.
3. An entry names a publisher, a Loaf, a project root, a Git repository, or one commit of a Git repository. A publisher entry is bound to the publisher's identity as its registry records the scope claim (RFC 125), not to the scope's name alone, so a scope later claimed by a different owner does not inherit it. A scope that holds adopted packages accepts only Loaf entries.
4. A Loaf's compile-time code is trusted when an entry covers its publisher or the Loaf itself, when it is a Loaf that the installed signed toolchain ships, matched by digest, or when the published lock of such a Loaf pins it with the same identity, version and digest. A Loaf that only carries a reserved name, such as `std`, is not exempt. A published lock is the `oven.lock` a source Loaf carries (RFC 125); an adopted Loaf carries none. Coverage through a lock does not chain: a Loaf trusted through another Loaf's lock extends nothing through its own, because the first lock already pins that Loaf's whole closure. A Loaf that the project's own resolution adds, or resolves to another version or digest, needs its own entry.
5. Default publisher entries that a toolchain release carries are ordinary entries. Oven lists them with the others, the user or organization can remove them, and they are bound to publisher identity in the same way.
6. A project's compile-time code is trusted when its root is trusted and every Loaf in its locked closure that carries compile-time code is trusted. A lock change that brings in untrusted compile-time code leaves that code untrusted until an entry covers it.
7. Without trust, the language server performs only the checks that need no compile-time code, and eager preparation stops after fetching and verifying. Neither runs compile-time code for an unsaved editor buffer.
8. A stop for missing trust must name each publisher and Loaf that lacks it, and offer a publisher entry wherever one is allowed.
9. Build evidence records which entry covered each Loaf's compile-time code, and for a Loaf covered through a lock, the Loaf whose lock pinned it, or that an explicit request ran it without one.
10. A Loaf from a Git source has no registry publisher. Its compile-time code is trusted when a repository entry names its repository, when a commit entry names its repository and the commit the lock pins, or through a trusted Loaf's published lock as in rule 4. A repository entry covers every Loaf fetched from that repository, at whichever commit the lock pins. A commit entry covers that commit alone, so a lock that moves to another commit leaves the code untrusted until an entry covers it. The `oven.lock` committed at the pinned commit is that Loaf's published lock. A stop for missing trust must offer both entries.

### Targets, carriers, profiles, and delivery policy

Target selection has three distinct levels:

| Level           | Responsibility                                                                                         | Constraint rule                                              |
| --------------- | ------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------ |
| Loaf            | Declares supported platform/interface/carrier combinations and package requirements                    | Defines the maximum compatibility surface the package claims |
| Workspace       | Declares named delivery policy, allowed targets, selected members, shared provider rules, and defaults | May narrow a member's support; must not broaden it           |
| Bake invocation | Selects the concrete target, carrier, profile, feature closure, and optional delivery policy           | Must satisfy both workspace policy and every selected Loaf   |

The resolved plan must distinguish:

- the **build host** on which Oven executes;
- the **platform target** such as `aarch64-apple-ios`;
- the **carrier** such as framework, static library, JNI shared library, Python wheel, executable, or Rust-host caller projection;
- the **profile** such as development or release;
- the enabled public features and selected provider requirements; and
- the destination/deployment policy when relevant.

An explicit invocation has the highest selection precedence but cannot override package support or workspace policy. A workspace delivery policy may narrow a project choice but cannot make a package claim an unsupported target. An unqualified local bake may choose a deterministic host-development target and profile, and the receipt must record that choice. Publication or deployment must require an explicit target/carrier or named delivery policy; it must not silently publish a host-default artifact.

### Carrier shape and bake output

A carrier's **shape** determines what packaging, if any, a bake of it produces:

| Carrier                     | Shape       | Bake output                                                 |
| ---------------------------- | ----------- | -------------------------------------------------------------- |
| static library                | loaf-shaped | `*.loaf` asset, verified and reusable by another Oven bake     |
| framework                     | loaf-shaped | `*.loaf` asset, verified and reusable by another Oven bake     |
| JNI shared library             | loaf-shaped | `*.loaf` asset, verified and reusable by another Oven bake     |
| Python wheel                  | loaf-shaped | `*.loaf` asset, verified and reusable by another Oven bake     |
| Rust-host caller projection    | loaf-shaped | `*.loaf` asset, verified and reusable by another Oven bake     |
| executable                    | terminal    | plain build artifact, no `.loaf` packaging                     |

A loaf-shaped carrier's output is meant for another Oven consumer to depend on or reuse: it is the shape a package published for downstream consumption needs. A terminal carrier's output is meant to be run or deployed directly and is never depended on as a package, so packaging it as a reusable `*.loaf` would carry no meaning — nothing will ever declare a dependency on it. Both shapes go through the same plan, policy decision, and receipt; shape changes packaging for downstream reuse, not plan rigor, policy gating, or audit requirements. A carrier RFC declares its own carrier's shape alongside its other properties; shape is fixed per carrier kind, not selectable per invocation.

### Plans, effects, extensions, and receipts

Oven uses the following boundary:

```text
authored Loaf configuration
  -> resolution
  -> inspectable plan
  -> policy/capability decision
  -> bake
  -> artifacts and receipt
```

The resolver may fetch, verify, and stage immutable declared inputs according to the selected mode, but it must not execute package-provided code merely to resolve a dependency, inspect an import, discover a source file, or find a manifest.

Every execution edge in a bake must belong to one of these categories:

1. **Oven-managed provider operation:** a known provider kind performs typed work, such as compiling declared Rust sources, verifying C headers, compiling a declared C/C++ shim, or materializing a selected SDK component.
2. **Declared generator operation:** a generator is a typed Incan (or `rust::`-interop) function with typed inputs, outputs, declaring-package identity, target constraints, capability requirements, and generated-output ownership. It may not overwrite authored source through an ordinary bake.
3. **Explicit workflow action:** an action from RFC 078 is selected by the user or an authorized tool and is evaluated under RFC 076 policy before execution.

An extension must have a versioned, typed schema and a known provider/action identity. Unknown extension kinds are invalid; they are not a generic `[tool.*]` escape hatch. A provider or action may advertise a required capability, network requirement, external executable, or mutation class, but it must not gain authority merely by being selected as a dependency.

Before executing a nontrivial plan, Oven must be able to inspect the selected members, dependency/provider identities, target/carrier/profile, toolchains, declared inputs and outputs, execution categories, capabilities, mutation classes, and expected receipt facts. Policy may require approval for a plan according to RFC 076. After execution, the receipt must identify the actual provider/toolchain selections, input identities, output artifacts, declared and observed effects, and deviations or denials.

RFC 104 owns capability-enforcement and receipt semantics. RFC 112 owns crash-safe publication and file coordination. This RFC requires their identities to be included in the Loaf/Oven plan rather than recreated through hidden backend behavior.

### Environments and actions

The following authored concepts move into `loaf.toml` under Oven ownership. Their table roots are intentionally typed and reserved; arbitrary `[tool.*]` namespaces do not carry forward:

| Concept                                       | Semantic owner | Oven responsibility                                                            |
| --------------------------------------------- | -------------- | ------------------------------------------------------------------------------ |
| project and environment toolchain constraints | RFC 073        | resolve and enforce compatible toolchains                                      |
| named environments and matrices               | RFC 073        | materialize the resolved environment and expand matrix cells deterministically |
| typed workflow actions                        | RFC 078        | resolve scope, show plan, policy-gate, and execute explicit actions            |
| mutation policy                               | RFC 076        | evaluate receiver authority over planned changes/effects                       |

RFC 015 is implemented, so RFC 117 supersedes its `incan.toml` discovery and `[tool.incan.envs]` configuration placement. RFCs 073, 076, and 078 are amended to name the `[envs]`, `[policy]`, and `[actions]` roots and RFC 118 command surfaces; they carry no legacy configuration compatibility.

The table roots are `[envs]`, `[actions]`, `[policy]`, `[mixes]`, `[templates]`, and `[assets]`. Their dedicated RFCs own the detailed schema and semantics. No `[oven.*]` prefix is needed: a `loaf.toml` is already Oven's authored project document, and roots should name their semantic domain instead. They must remain explicit, scoped, inspectable, and free of implicit lifecycle execution. RFC 118 owns whether users invoke those semantics through `incan`, `oven`, aliases, or another command arrangement.

### Standard environments

Every Loaf has the standard named environments `dev`, `test`, `lint`, and `docs`, even when no `[envs.*]` tables are authored. `dev` is the local host-development context. `test`, `lint`, and `docs` extend it conceptually and add only the roles and dependencies selected by their operation. A project adds a table only to declare an addition or override:

```toml
[envs.test]
extends = "dev"

[envs.test.dependencies]
assert_cmd = { loaf = "crates-io/assert_cmd", version = "2" }

[envs.docs]
extends = "dev"

[envs.docs.dependencies]
mdbook = { loaf = "crates-io/mdbook", version = "0.4" }
```

An environment is a named, reproducible command context. It may select extra development tools and project features, but it must not silently alter the selected target, carrier, profile, provider closure, or release dependency closure of an ordinary bake. `bake` is therefore not a standard environment: a bake records its target, carrier, profile, and feature selection directly in the plan and receipt. Dependencies needed to compile or execute a provider belong to that provider; target-specific dependencies belong to the target. Environment inheritance must diagnose conflicting bindings in the selected closure rather than silently choose one.

Project scaffolding must generate a valid, minimal `loaf.toml` and include the four standard environments as commented examples. The comments must explain that the defaults already exist and show where test, lint, and documentation dependencies belong; they must not materialize active configuration that merely duplicates the defaults.

### Interop package envelope

RFC 116's current `[oven.interop]` shape is package-owned requirement data, not a record of a host toolchain already selected. Under this RFC it moves to the Loaf-level `[interop]` namespace: C declarations use `[interop.c]`. The file name changes from `incan.toml` to `loaf.toml`; the ownership boundary does not.

The interop envelope must be binding-kind neutral. It represents declared headers, shims, foreign artifacts, toolchain/SDK provider requirements, target variants, carrier requirements, lock identities, plan inputs, generated verification records, artifact staging, and receipts. It does not make C pointer types, C ownership, JNI handles, Python reference counts, or another runtime's safety rules universal. Each binding-kind RFC continues to define its own source vocabulary and checking rules. Loaf-facing configuration uses precise terms such as `interop.c`, `host`, `target`, and declared linker artifact form; it does not introduce a catch-all `native` configuration namespace. Existing RFC 116 source syntax remains historical unless a language-level proposal changes it.

### Locks and derived state

`oven.lock` is the canonical generated resolution state for a project or workspace. A workspace has one root lock that represents every member's selected dependency/provider graph and target-relevant resolution facts. `incan.lock` is not read after this RFC. Both the authored manifest and this generated lock use lowercase filenames — `loaf.toml` and `oven.lock` — for the portability reason recorded under Design decisions.

The lock must include every semantic or physical input whose change can alter checking, linking, target compatibility, generated output, or the baked artifact closure. It must not contain credentials, mutable cache paths, arbitrary environment values, or unreviewed host discovery output.

`*.loaf` is the immutable, target-bound distribution/build asset derived from the lock and the selected bake plan for a loaf-shaped carrier. It must identify its project/facet, target, carrier, profile, resolved graph identity, payload digest, and receipt identity; it is not an editable project manifest or a replacement lockfile. A bake of a terminal carrier such as `executable` instead produces a plain build artifact identified by the same lock and receipt, without `.loaf` packaging (see "Carrier shape and bake output"). The artifact store, provider payload store, staged deployment files, generated Rust, target intermediates, and receipts are separate from the lock. They are inspectable and may be content-addressed, but they are not user-authored package configuration or semantic authority.

### Registry-supplied warm reuse

The advantage of a package published as a Loaf is that `loaves.pub` can offer a verified, target-compatible pre-warmed closure rather than only source material. A consumer selects such a closure only when its package identity, trust facts, resolved features and graph, target, carrier, profile, toolchain/ABI, native-link requirements, provider receipts, and policy constraints are compatible with the selected plan. On a match, Oven verifies and materializes the existing assets; it does not repeat the package or dependency compilation merely because the consumer is a different project, clean worktree, or implementation slice. The local store may retain the result under the same receipt-compatible identity.

This is not a promise that one published binary works on every machine, nor that every `loaves.pub` package ships a pre-warmed closure for every selection. A mismatch is a normal targeted miss: Oven resolves the checked source/provider closure and builds only the missing compatible units. Cargo crates remain valid ecosystem inputs, but they do not gain this Loaf-native distribution advantage merely by being consumed. This RFC does not require registry-supplied warm closures; it requires the identity, trust, receipt, and target model that lets a registry/artifact protocol provide them without reopening package authority.

## Design details

### Manifest ownership map

`loaf.toml` is the authored envelope. Existing RFCs continue to own the meaning of their respective content:

```text
loaf.toml
├── [project]                 RFC 117
├── [workspace]               RFC 117; prospectively supersedes RFC 077's flat-workspace restriction
├── dependencies/features     RFC 117 + RFC 114
├── registry selection        RFC 117 + RFC 125
├── [envs]                    RFC 073, rehomed by RFC 117
├── [actions]                 RFC 078, rehomed by RFC 117
├── [policy]                  RFC 076, rehomed by RFC 117
├── [mixes]                   RFC 075, governed by RFC 076
├── [templates]               RFC 074, governed by RFC 076
├── [assets]                  RFC 080, governed by RFC 076
├── [incan.source]            built-in Incan source facet
├── [rust.source] / [rust.*]  built-in Rust source facet; RFC 119 owns exceptions
├── [interop.c]               RFC 116's checked C interop envelope
├── [interop.*]               reserved for concrete binding RFCs; no plugin system
├── oven.lock                 resolved graph, RFCs 020, 104, 112, and 114
└── *.loaf + receipt          immutable target-bound artifact, RFC 117
```

This map does not make RFC 117 the owner of every detailed sub-schema. It establishes one manifest root and prevents every feature family from inventing its own root file, discovery rule, or source-language split.

### Source language and authored Rust

The Loaf package model is language-neutral in package and build authority; it does not claim that every language is an equivalent source facet or relax Incan's authoring policy. Incan products and dogfooding projects should remain Incan-authored and use `rust::` interop for existing Rust capabilities. New authored Rust still requires a demonstrated Incan limitation and a tracked removal path.

That policy is distinct from the manifest contract. Oven must be capable of baking a Loaf whose implementation is Rust, Incan, or mixed because the build system cannot make a package's identity depend on the language mix. Project governance can constrain which sources its maintainers choose to author.

The Rust facet is the language-neutral planner contract for Rust-authored or mixed Loaves. It does not license authored Rust in Incan products without the demonstrated limitation and tracked removal path required above.

### Cargo boundary

A directory is in one of two states:

1. **Cargo project:** a directory has `Cargo.toml` and no `loaf.toml`. It is not an Oven project. Oven never runs Cargo on it; the one-time conversion of RFC 119 is the only Oven operation that reads its manifest.
2. **Loaf project:** a directory has `loaf.toml`, with or without `Cargo.toml`. Oven uses only the Loaf graph. Cargo is not an implicit source of build policy.

There is no mixed automatic state. In particular, Oven must not merge dependency tables, inherit Cargo workspace membership, execute a discovered `build.rs`, or allow a Cargo feature to silently change a Loaf's public feature API.

### Inspectability and diagnostics

Oven must make the following facts inspectable without reading generated Rust, private compiler IR, a cache directory, or an implementation-specific backend manifest:

- discovered manifest root, project/workspace shape, members, and selected scope;
- source roots and ignored adjacent `Cargo.toml` files;
- each dependency's unit kind, configured/default origin, resolved canonical source, integrity/trust facts, and public feature closure;
- registry registrations and allow-list/policy decision, with credentials redacted;
- selected target, build host, carrier, profile, delivery policy, toolchain/SDK/provider identities, and compatibility constraints;
- planned execution categories, inputs, outputs, capabilities, mutation classes, policy outcome, and expected receipts;
- actual baked artifacts, receipt identities, cache status, and declared-versus-observed effects.

For each `*.loaf` asset, inspection must report the project/facet, target, carrier, profile, resolved graph identity, payload digest, signature/trust facts where applicable, and receipt identity without requiring an author to inspect a cache path or container implementation.

Diagnostics must distinguish configuration errors, unsupported target/carrier combinations, unmet package requirements, unavailable registered registries, trust failures, stale or incompatible locks, missing provider/toolchain capabilities, a Cargo-only directory, and accidental Cargo coexistence. They must explain which declaration or policy constraint led to the outcome.

## Compatibility and migration

This RFC is intentionally breaking.

- `incan.toml` is replaced wholesale with `loaf.toml`.
- `incan.lock` is replaced with `oven.lock`.
- Existing implemented project/workspace/environment code must be updated to discover and write the new schema; it must not retain a legacy `incan.toml` parser.
- Existing Draft RFCs that refer to `[tool.incan.*]` must be amended before their implementation is scheduled.
- Existing project authors must explicitly adopt the Loaf contract; a raw rename is valid only when the resulting tables satisfy the new schema.
- Cargo-only repositories become Loaf projects only through the explicit one-time conversion of RFC 119; Oven never runs Cargo on them.
- Rust crates named by Git repository, which `[rust-dependencies]` allowed, are not carried over. A Git source holds a Loaf: the crate comes from a registry as an adopted Loaf, or its repository becomes a Loaf through the conversion of RFC 119.

The tool should emit a targeted diagnostic when it finds `incan.toml` without `loaf.toml`, but it must not silently interpret the old file. This keeps the authority transition explicit and avoids supporting every interaction between old Incan configuration, Cargo configuration, and the new Oven model.

## Alternatives considered

### Add `oven.toml` beside `loaf.toml`

Rejected. A separate root file makes the package-versus-workspace vocabulary literal, but it creates two canonical documents, discovery precedence, and synchronization questions. A single `loaf.toml` with explicit `[project]` and `[workspace]` scopes supports single projects, rooted workspaces, and virtual workspaces without losing capability.

### Keep `incan.toml` and add Loaf concepts inside it

Rejected. The filename embeds a source-language assumption that the package model is deliberately outgrowing. Keeping it would make Rust-authored and mixed projects second-class by name even when the model is technically neutral.

### Keep separate Incan and Rust dependency tables

Rejected. The package graph must be one user-facing graph. Resolver, feature, semantic-provider, and linkage differences remain typed provider facts, but should not force authors to split their logical dependencies by implementation language.

### Treat all registries as equivalent URLs

Rejected. `loaves.pub` packages, Cargo ecosystem crates, and foreign/system catalogs have different package formats, integrity, semantic metadata, and execution/linkage contracts. Registry identity requires a kind/protocol and trust policy, not only an endpoint string.

### Infer workspace members or build behavior from the directory tree

Rejected. A `loaves/` directory is a useful convention, not authority. Implicit membership and implicit Cargo conventions make plans surprising and make receipt identity incomplete.

### Run dependency hooks like Cargo `build.rs` or npm lifecycle scripts

Rejected. Oven must know what it intends to execute before it executes it. Typed provider operations, declared generators, and explicit policy-gated actions preserve practical integration without hidden lifecycle behavior.

### Let `[tool.*]` be an unbounded extension namespace

Rejected. Unconstrained tool tables make the canonical manifest a dumping ground and prevent Oven from planning effects or validating ownership. Extensions need versioned schemas and explicit provider/action identities.

## Drawbacks

- This is a breaking configuration change touching project creation, discovery, documentation, workspaces, locking, environments, package resolution, interop, and tooling.
- Typed dependencies and registered registries are more explicit than one string version requirement; good defaults and concise syntax are necessary for everyday use.
- A strict Cargo boundary means Rust projects that adopt `loaf.toml` cannot rely on arbitrary Cargo manifest behavior without an explicit supported Oven provider/action model.
- Plans, policies, and receipts impose vocabulary and implementation work beyond a simple compiler wrapper.
- One manifest filename means a virtual workspace has a `loaf.toml` without a `[project]` table. The explicit table scopes must make that form obvious.

## Layers affected

- **Manifest discovery and validation** — must recognize only `loaf.toml`, validate rooted/virtual workspace shapes, reject unknown or conflicting scope, and diagnose legacy or coexisting manifests precisely.
- **Workspace resolution** — must preserve explicit membership, shared lock ownership, scoped command selection, and typed dependency inheritance while replacing `incan.toml` paths and tables.
- **Provider and dependency resolution** — must normalize typed dependencies, apply default origins, resolve registered registries, preserve provider-specific semantics, verify trust/integrity, and construct one session-owned plan.
- **Source and backend planning** — must discover one conventional built-in source facet, require `[incan.source]` and `[rust.source]` for mixed or nonstandard roots, diagnose ambiguous mixed roots, define the bounded Rust facet needed to plan Rust compilation, and prevent Cargo conventions from participating in Loaf planning.
- **Target and interop planning** — must resolve host/target/carrier/profile/delivery combinations, select providers/toolchains, and reuse RFC 116's checked `[interop.c]` facts without turning C or another foreign ecosystem into an ambient top-level source language.
- **Environment and action tooling** — must rehome RFC 073 and RFC 078 configuration to Loaf/Oven while retaining matrix, scope, dry-run, policy, and receipt contracts.
- **Locking, stores, and publication** — must rename the canonical lock to `oven.lock`, preserve deterministic whole-workspace resolution, reserve immutable target-bound `*.loaf` identities, and keep locks, receipts, caches, and publication artifacts distinct.
- **Cargo-project conversion** — must read a Cargo manifest only when the one-time conversion is explicitly selected, never invoke Cargo, and never act as a fallback inside a Loaf build.
- **CLI and inspection** — must expose manifest shape, plan, target selection, registry/trust facts, effects, `*.loaf` assets, and receipts; RFC 118 owns final binary/subcommand spelling and alias behavior.
- **Compile-time trust** — must keep trust entries in user/organization configuration, bind publisher entries to registry-recorded identity, exempt toolchain-shipped Loaves by digest, extend trust through a trusted Loaf's published lock by identity, version and digest, and make the language server and eager preparation consult trust before running compile-time code.
- **Documentation, templates, LSP, and IDEs** — must create, discover, edit, display, and diagnose `loaf.toml` consistently without making generated Rust or hidden backend state the public model.

## Acceptance criteria

The following cases verify the manifest contract across project tooling and Oven:

| Case | Observable result |
| --- | --- |
| Manifest discovery | CLI operations, project templates, documentation and editor tooling discover `loaf.toml`. An obsolete `incan.toml` gives a migration diagnostic. A standalone project, rooted workspace and virtual workspace each have one manifest authority. |
| Workspace selection | Rooted and virtual workspaces select explicit members. Nested `loaves/` groups do not introduce members implicitly. A structural parent contributes only a child selection or local requirements. |
| Source roots and interop | Incan-only and Rust-only Loaves use conventional roots. Mixed Loaves can set non-overlapping `[incan.source]` and `[rust.source]` roots. Ambiguous co-located sources receive a diagnostic. C ABI integrations use RFC 116 through `[interop.c]`. |
| Dependency resolution | The same resolver graph distinguishes Loaf packages and provider requirements from their origins. The default Loaf origin is `loaves.pub`. A registered private registry must satisfy workspace, integrity and trust policy. RFC 125 governs the registry and RFC 114 governs public features. A retired `crate` key receives a diagnostic identifying the adopted Loaf form. A Git source resolves a Loaf at the revision its entry names, the lock pins its commit and content digest, a locked build ignores a tag or branch that moved, and a repository that holds no Loaf is refused. |
| Target selection | Target, carrier, profile, workspace delivery policy and invocation precedence resolve to a recorded plan. The lock is `oven.lock`. Receipts bind the selected identity and all controlled effects. |
| Providers and generators | Operations and outputs are visible in the plan under RFCs 076 and 104. A provider, action or generator cannot acquire an ambient effect from manifest discovery. |
| Environments and actions | `loaf.toml` supplies RFC 073 environment and matrix configuration and RFC 078 typed action configuration. Fixtures cover `dev`, `test`, `lint` and `docs`, explicit inheritance, selection, dependency closure, conflicts and commented scaffold defaults. Materialization, dry-run and policy checks use the shared plan; an ordinary bake does not activate an environment implicitly. |
| Cargo coexistence and conversion | A Cargo-only project receives a conversion diagnostic. Conversion is an explicit one-time operation. A coexisting Cargo project does not participate in ordinary Loaf resolution. |
| Ownership across RFCs | RFCs 015, 073, 076, 077, 078, 114 and 116 identify the affected manifest and discovery clauses. RFC 118 owns the command spellings and aliases for this project model. |

## Design decisions

- **Compile-time code runs unasked only when trusted, and trust is granted per publisher:** the editor and eager preparation run procedural macros and desugarers only for trusted code, so cloning and opening a project runs none of it. Trusting a publisher covers all of its Loaves and the Loaves their published locks pin, so the question comes once per publisher rather than once per package, and Loaves that ship inside the signed toolchain need no trust. Trust lives in user or organization configuration and is a separate setting from the execution mode. It never relaxes containment, so neither a project nor a default entry opens a path around it.
- **Loafified-package distribution advantage:** the `loaves.pub` value proposition is a verified, target-compatible pre-warmed Loaf closure that Oven can reuse across consumers after compatibility and trust verification. It is not universal-binary distribution or an implicit network effect. The package/lock/receipt model must preserve the identities needed to make it a registry capability rather than a new authority model.
- **Nested Loaf topology:** `loaves/` is the conventional home for all non-root workspace member projects, including Rust-only members. It supports arbitrary nested groups such as `loaves/stdlib/web`; paths are never implicit membership, dependency, linkage, or publication edges. A group gains a `loaf.toml` only when it needs a real structural parent contract, and it always inherits the root authority.
- **Built-in source facets:** Incan and Rust are the built-in authored source facets. Simple one-language projects use `src/` by convention. Mixed or nonstandard projects use `[incan.source]` and `[rust.source]` with non-overlapping roots; the compiler diagnoses co-located `.incn` and `.rs` source files instead of imposing precedence. Rust exceptions remain beneath `rust.*`.
- **Deliberate interop boundary:** C remains behind the existing `[interop.c]` facade, including any authored C shim root. `[interop.*]` is reserved for other concrete integrations such as JNI or Python; this RFC does not define a plugin system, automatic foreign-tool discovery, or generic foreign-source execution.
- **Precise C configuration terminology:** Loaf configuration names C interop, host, target, and linker artifact form directly. It does not use `native` as an interop configuration keyword or a generic foreign-language category. Any change to RFC 116's existing source-level binding spelling requires its own language proposal rather than a retroactive edit to that closed RFC.
- **Provider requirements:** the `[dependencies]` unit kind for target-specific library, SDK, toolchain, runtime, or deployment requirements is named `provider`, matching the vocabulary this RFC already uses pervasively ("provider semantics," "Oven-managed provider operation") rather than inventing a fourth word. `capability` is reserved: RFC 104 already owns it for checked runtime-authority grants, and reusing it here for a build-time provisioning concept created a real three-way terminology collision with RFC 104's runtime capabilities and RFC 075's project-scaffolding descriptor (also renamed, to `mix`, for the same reason). The `[capabilities]` table root this RFC reserved for RFC 075's descriptor-enablement record is renamed to `[mixes]` to match.
- **Provider-kind dependencies have a full and a bare form:** a `provider`-kind requirement that needs real version or feature constraints is declared as an ordinary `[dependencies]` entry, the same shape as a `loaf` entry: `vision-runtime = { provider = "vision-runtime", version = ">=2.0" }`. A `provider`-kind requirement that only needs to exist, with no constraints, may instead be referenced bare from the owning domain table that needs it, for example `[interop.c].requires = ["vision-runtime"]`. The bare form is implicit shorthand that resolves against a fuller `[dependencies]` declaration when one is present; the two are not competing syntaxes. This mirrors the "simple shorthand plus full explicit form, both valid" shape RFC 118 uses for its CLI surface.
- **Detailed environment/action/policy subtable shapes belong to their owning RFCs:** RFC 117 reserves and rehomes the top-level `[envs]`, `[actions]`, and `[policy]` table roots (see "Environments and actions"), but the detailed subtable schema beneath each root is RFC 073's, RFC 078's, and RFC 076's own decision, respectively. RFC 117 does not need to specify those shapes to reach Planned; it only needs the roots and the standard-environment/explicit-effect boundaries it already defines to hold.
- **Compact `rust.*` exception fields belong to RFC 119:** the core source-root contract (`[incan.source]`, `[rust.source]`, non-overlapping roots, convention-first defaults) is this RFC's own settled surface. The detailed native-Rust facet grammar, including generated-input declarations and the compact `rust.*` exception fields, is RFC 119's work, as this RFC's own "Rust source facet" section already states.
- **Target declarations use `[targets.<name>]` blocks with a list-only `platforms` field and a toolchain-owned `carrier` field:** `platforms` is always a list of literal Rust target triples (for example `aarch64-apple-ios`), reusing Rust's own target vocabulary instead of inventing a parallel one, and matching this RFC's existing list-only convention for `members`/`targets`. `carrier` is a single value naming the deliverable form (static library, framework, JNI shared library, Python wheel, executable, Rust-host caller projection, or another declared family). Carrier kinds are toolchain-owned and extensible only across releases: a new carrier kind lands through an official RFC (RFC 119 for Rust-hosted carriers, a dedicated RFC for others), never through package-defined extension. Whether a given platform/carrier combination is valid (for example, `framework` only makes sense for Apple platforms) is not this RFC's concern; it is owned by whichever RFC defines that carrier kind. Tooling support for validating combinations and offering editor autocomplete is tracked separately (issue #1064) and is not required for this RFC to reach Planned.
- **`*.loaf` wire/container format stays out of scope, as already stated in Non-Goals:** this RFC reserves the identity a dedicated artifact-format RFC must carry — project/facet, target, carrier, profile, resolved-graph identity, payload digest, and receipt identity — but does not define the container, registry transport, or multi-asset publication protocol itself. Asking this RFC to also settle the wire format was a category error: Non-Goals already assigns it to a dedicated RFC.
- **Cold/warm/hot Loaf states stay out of scope, as already stated in Non-Goals and Terminology:** this RFC's Terminology section already flags that their precise state semantics are intentionally not specified here. Giving them normative inspection meaning is a dedicated Oven cache/lifecycle RFC's decision, not a gap in this RFC's own model.
- **Registry trust distribution/administration is out of scope:** this RFC defines the registration contract — registries are declared in Oven-controlled user or organization configuration outside the project, and a Loaf or workspace may only allow-list from what is already registered, never define, rebind, or weaken trust (see "Registry registration and trust"). That non-overwrite guarantee already holds without any additional distribution mechanism, because a project has no registration authority at all. How an organization gets the same trusted-registry configuration onto every developer machine and CI runner — through existing device-management tooling, a self-hosted convention, or another means the operator chooses — is an operational concern for whoever runs the registry, not a capability this RFC or Oven itself needs to provide. `loaves.pub` remains the trusted, secure default origin for the open ecosystem; RFC 125 defines its registry trust contract.
- **Generators are ordinary typed Incan functions, not a bespoke plugin format:** a generator is not a new sandboxed runtime, wire protocol, or component model. It is a typed Incan (or `rust::`-interop) function with a declared input/output signature that Oven resolves and calls as part of planning or baking, reusing the same execution substrate Incan's own interactive and notebook ambitions already require rather than inventing a second one. Its capability needs — network access, filesystem beyond its declared outputs, a live database, or any other ambient authority — are ordinary RFC 104 capability grants like any other code path; there is no generator-specific security model, because RFC 104 already owns "what can this code touch" regardless of who is asking. A generator's output may legitimately vary between two otherwise-identical builds when it consults an external, changing source; that variability is a capability its declaring package consciously requests and its consumer consciously grants, not a defect this RFC needs to guard against. A generator's declared outputs remain generated, ownership-tracked files that an ordinary bake must not overwrite authored source with.
- **Providers remain closed and toolchain-owned, not a third-party extension point:** unlike generators, providers (compiling Rust, verifying C headers, materializing an SDK component) are deep native toolchain integrations that Oven implements itself, not expressible as a typed function signature. A new provider kind lands only through an official RFC, the same governance already settled for carrier kinds.
- **Authored and derived filenames are lowercase:** the manifest is `loaf.toml` and the lock is `oven.lock`. Uppercase in a filename is a portability hazard rather than a style preference. Windows and macOS use case-insensitive filesystems by default, so a case-only difference between two spellings is meaningless there and significant on Linux and in CI: a tree that ever contains both resolves to one file locally and two remotely, and a rename that changes only case is invisible to git on those hosts without deliberate handling. Incan already carries this cost elsewhere — the parser performs ASCII case-insensitive path-segment checks so that editor URIs which normalize path casing still resolve — and the toolchain should not add a new instance of it at the two filenames every project contains. `Cargo.toml` demonstrates the convention Incan is deliberately not copying; that cost lands on every contributor's checkout rather than on the toolchain. This RFC originally spelled the lock `Oven.lock`. That spelling is superseded here and no longer appears in the active RFC set; closed RFCs retain it as historical record.
- **Carriers have a shape, and a terminal carrier's bake output is not a `*.loaf`:** found while working RFC 118's command-surface decisions and folded back here, since carrier semantics are this RFC's job, not RFC 118's. A `*.loaf`'s entire value proposition, as this RFC's own "Registry-supplied warm reuse" section describes it, is reuse by another Oven consumer. A terminal artifact such as an executable — for example a data pipeline's final ETL binary — is never depended on as a package by anything, so packaging it as a reusable `*.loaf` carries no meaning. Every carrier therefore has a fixed **shape**: loaf-shaped carriers (static library, framework, JNI shared library, Python wheel, Rust-host caller projection) bake to a `*.loaf` asset; the terminal carrier (`executable`) bakes to a plain build artifact with no `.loaf` packaging. Both shapes still go through the same plan, policy decision, and receipt; shape changes only downstream-reuse packaging, not plan rigor or audit requirements. See "Carrier shape and bake output."
- **A Git source holds a Loaf, and the lock pins it (2026-11-29):** a dependency may name a Loaf by repository and one of `rev`, `tag` or `branch`. The lock pins the commit and a content digest, and only an explicit update moves it. Rust crates are not fetched from Git: a crate comes from a registry as an adopted Loaf, or its repository becomes a Loaf. Trust is by repository or by single commit, whichever the user or organization chooses. A repository is the nearest thing a Git source has to a publisher, and a commit entry serves whoever wants each move reviewed.
