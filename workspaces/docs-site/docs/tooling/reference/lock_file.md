# Lock file (`oven.lock`)

`oven.lock` is generated TOML at a root project's directory. The root lock records the entire resolved graph. Path dependencies do not contribute another lock. `oven lock`, `oven add`, `oven dependency add` and `remove`, `oven update` and `oven interop stage` write the file atomically. [`oven lock --check`](cli_reference.md#oven-lock) exits `0` for a current lock and `1` for a missing or stale lock. It leaves the existing file byte-for-byte unchanged and leaves a missing file absent. Run, build, test and lint use the selected resolution in memory and leave the lock file intact. `oven check`, `oven describe-unit` and `oven inspect dependencies` may also read it.

## Root fields

| Field | Type | Contract |
| --- | --- | --- |
| `format` | Integer | Required. Format 1 is accepted; every other value is refused. |
| `mode` | String | Required. `lowest`, `lowest-direct` and `newest` are accepted. |
| `graph` | String | Required. `sha256:` followed by the resolved root closure's digest. A mismatch is refused, also by `oven lock`; removing the file and running `oven lock` makes a new one. |
| `toolchain` | Table | Required. The selected Incan version and compiler identity. |
| `loaf` | Array of tables | Required. Exactly one entry has `origin = "root"`; every other entry is reachable from it. |
| `interop` | Array of tables | Present when the root project or a local path dependency declares [`[[interop.c.targets]]`](project_configuration.md#interopc). One entry per declared target; see [C interop entries](#c-interop-entries). |

Unknown fields are refused.

## Toolchain table

`toolchain.version` is required. `toolchain.identity` records the content identity of the compiler, Rust fact caches, linked native units, target and selected SDK facts. A different build identity within the same version leaves the lock current for ordinary execution when the selected graph is identical. `--locked` and `oven lock --check` require the recorded version and build identity. When the build identity is the only difference, `oven lock --check` reports the recorded and active identities on stderr and `oven lock` reports them on stdout. See [lock troubleshooting](../how-to/troubleshooting.md#resolve-a-lock-mismatch). `oven lock` records the active identity, keeps the recorded mode unless `--versions` selects another, and retains exact producer selections that still satisfy the graph.

## Loaf entries

Every `[[loaf]]` requires `name`, `version`, `origin` and `dependencies`. `origin` is one of `root`, `path`, `registry`, `toolchain` or `git`.

| Field | Type | Contract |
| --- | --- | --- |
| `path` | String | A path-origin Loaf's path relative to the lock directory. A git-origin Loaf's directory within its repository, omitted for the repository's root. Generated paths are never absolute. |
| `registry` | String | Registry identity. Until a registry has a content-derived id, its configured name is recorded. A toolchain-origin Loaf records the registry its toolchain registry unit names. |
| `protocol` | String | Registry provider protocol. Reserved in format 1. |
| `revision` | Integer | Exact registry record revision. Zero when absent. |
| `checksum` | String | Immutable registry source digest. A toolchain-origin Loaf records the source digest the toolchain's registry closure records for its unit, and none when the closure records none. For a `crates-io` Loaf the toolchain ships, that digest is `sha256:` and the checksum the crates.io index publishes for its package archive. |
| `source` | String | Immutable registry source reference. |
| `trust` | String | Trust outcome reached for the selected content. |
| `adopted` | Boolean | Whether the registry version was adopted locally. False when absent. |
| `entry` | String | Exact compiled producer identity for a toolchain-origin Loaf. |
| `rev`, `tag`, `branch` | String | A git-origin Loaf's revision as its dependency names it. Exactly one is present. |
| `commit` | String | The commit a git-origin Loaf's revision resolved to when it was locked. |
| `git-archive` | Integer | Git source archive selection profile. Current selections record `1`. Absent or `0` identifies a legacy whole-repository checksum; other values are refused. |
| `git-loaf` | String | The named Loaf whose path closure selected the Git archive. Omitted for an unnamed single-Loaf request. Path descendants retain the selecting Loaf, which may differ from their own `name`. Requires a nonzero `git-archive`. |
| `dependencies` | Array of inline tables | Exact outgoing edges. Empty when the entry has no dependencies. |

An authored registry version omits `revision` and `adopted`, which read as `0` and `false`. An adopted version has a positive `revision` and `adopted = true`; locking from a registry index and `oven compile-closure` refuse a `registry`-origin entry in which the two disagree. A statement signed by a key the registry's root has revoked authenticates no index file or manifest, whatever feed position it names. A release's plan for locking a target from an index refuses a candidate whose `revision` is not positive, and selects no authored version. A project locked from a registered registry can select one. That lock and `oven compile-closure` take an authored version's source only under the registry's signed index file and manifest. Every one of these refuses a version when the index's verified feed revokes its archive or the publisher its index line records. Once a home has verified a registry's feed, an artifact revocation in it excludes from the selection of compiled units that registry's unit with the named identity and each of its units built from the named source archive. When a home verifies a revocation it had not seen, it removes the unit with the named identity, every unit that holds a file with the named digest, and every unit that links one of those from its Bakery; their stored bytes are freed by ordinary collection. A unit that links an excluded one, directly or through others, is excluded with it, and an index version whose `[dependencies]` entry, neither optional nor for a named `target`, only excluded versions satisfy likewise. A new selection passes over excluded versions and takes the version its `mode` selects among the rest. An excluded target-domain unit is never replaced by a host-domain unit. A version the lock records that is excluded is refused with the revocation's reason, even when the lock records another version that satisfies the requirement or the installed closure or index does not offer the recorded one. The lock moves off it only by [`oven update`](cli_reference.md#oven-update), by an explicit change of mode, or when the requirement does not admit it. This holds for an entry of either origin, `registry` or `toolchain`, also when the project is now locked from the other. A requirement that only excluded versions satisfy is refused with the same reason. A compiled library whose native closure links an excluded unit is refused where a program links it. A program built before its home verified a revocation is checked again.

A git-origin Loaf records its repository's URL as `source` and, as `checksum`, `sha256:` followed by the digest of its selected files in the canonical source-archive encoding. It requires `source`, `commit`, `checksum` and one revision field. A Loaf of another origin records no revision field, no `commit` and no nonzero Git archive profile or selecting Loaf. The commit moves only when `oven update` moves it or the dependency's revision is edited: a tag or branch that moves upstream changes nothing. A command run with `--locked` resolves no revision: one the lock does not record is refused. A selected archive fetched again whose digest differs from `checksum` is refused. Two commits of one Loaf from one repository are refused, naming both revisions, and a Loaf whose lock reaches a git-origin Loaf cannot be published.

A legacy Git entry is refreshed at its recorded full commit when the lock is next resolved; its old whole-repository checksum does not authenticate the new selection. The refreshed entry records `git-archive`, `git-loaf` when named, and the selected archive's checksum. `--locked` refuses this refresh and names `oven lock`. The old whole-repository placement is not read.

A path-origin Loaf admitted by copy records, as `checksum`, `sha256:` followed by the digest of its copy in the same canonical source-archive encoding. A workspace member records none. `oven update NAME` admits the Loaf again from its directory and records the new digest.

An edge requires `key`, `loaf` and `version`. `domain` defaults to `target`; `target` records a target predicate or triple; `entry` disambiguates a compiled producer. Two entries may have the same Loaf name when their exact versions differ. A refresh keeps each recorded producer that still satisfies its requirement. A requirement that no recorded version of its Loaf satisfies is resolved as a fresh lock would resolve it, and its version is locked beside the recorded ones; another producer of a recorded version is refused. A `name` or edge `loaf` with a capital letter is refused, never folded. An edge must resolve to exactly one entry in its domain.

Each `[[loaf.features]]` table requires `target` and `domain`. `requested`, `enabled` and `predicates` are arrays of strings and default to empty. Host and target feature closures are separate entries.

## C interop entries

Each `[[interop]]` table records one declared C interop target contract, ordered by package and then target.

| Field | Type | Contract |
| --- | --- | --- |
| `package` | String | The local path dependency that declares the target. Omitted for the root project's targets. |
| `target` | String | Required. The declared target triple. |
| `requirements` | String | Required. The target's requirements as one line of `; `-separated facts, in this order: `toolchain=CAPABILITY VERSION`, `sdk=CAPABILITY VERSION`, `platform=KIND API-LEVEL DEPLOYMENT-TARGET`, one `definition=DEFINITION` per definition, one `needs=ARTIFACT:DEPENDENCY,...:MINIMUM-PLATFORM` per artifact and one `binding=MODULE.NAME:ARTIFACT,...` per binding relation. |
| `headers` | Array of strings | One `PATH sha256:DIGEST` per declared header, in ascending path order. |
| `artifact` | Array of tables | One `[[interop.artifact]]` table per declared artifact, in declaration order. |

Each `[[interop.artifact]]` table requires `name` and `kind`, which is `static`, `bundled` or `system`. A field without a value is omitted.

| Field | Type | Contract |
| --- | --- | --- |
| `path` | String | A `static` or `bundled` artifact's file, relative to the declaring project. |
| `digest` | String | `sha256:` followed by the SHA-256 digest of that file's bytes, or `missing` when the file is absent. |
| `runtime-name`, `placement` | Strings | A `bundled` artifact's declared runtime name and placement. |
| `capability` | String | A `system` artifact's toolchain or SDK capability. |
| `origin` | Inline table | The artifact's declared origin: `source`, `revision` and `license`, all required. |

A digest of a header or artifact file, as of every other interop fact, is part of `graph`. With `--locked`, a changed contract is refused, naming its target and, for an artifact, its kind and name. A path dependency's target also names its package. Unknown fields in `[[interop]]`, `[[interop.artifact]]` and `origin` are refused.

## Graph identity

Each Loaf digest covers length-prefixed values for its origin, name, version, origin fields, feature closures, and the toolchain identity or the Git revision and commit when applicable. For a selected Git archive, the origin fields include its selection profile and selecting Loaf. Its dependency edges are ordered by key, domain, target, Loaf, version and compiled entry. Each edge is followed by the digest of the entry it reaches. Without `[[interop]]` entries, `graph` is the root entry's digest. With them, `graph` is the digest of the root entry's digest and the interop entries' facts, each length-prefixed.

Reordering `[[loaf]]` tables, dependency edges or feature names does not change `graph`. Changing a semantic field, an exact edge or any reached entry changes `graph`. Cycles, unresolved or ambiguous edges, multiple roots and entries outside the root closure are refused.

## Published Loaf lock

A source-Loaf archive carries `oven.lock` inside its archive digest: the slice of the publishing project's lock that its published Loaf reaches, with that Loaf as the slice's only root. The slice keeps every reached entry's identity, version, digests, feature selections and exact edges, and omits the root's workspace-relative location. An adopted source Loaf carries no lock. The archive’s lock is generated. A project’s own `oven.lock` among the selected files is refused, and a lock that names the published Loaf at its version other than once is refused. A consumer reads the published lock as checked data and never resolves from it; compile-time trust that covers the published Loaf extends to the Loaves its lock pins, as [`oven describe-unit`](cli_reference.md#oven-describe-unit) reports under `covered_by`.

## Accepted example

```toml
# Generated by Oven. Do not edit.
format = 1
mode = "lowest"
graph = "sha256:0123456789abcdef"

[toolchain]
version = "0.6.0"
identity = "sha256:compiler"

[[loaf]]
name = "app"
version = "0.1.0"
origin = "root"
dependencies = [
  { key = "pricing", loaf = "pricing", version = "0.2.0" },
]

[[loaf.features]]
target = "aarch64-apple-darwin"
domain = "target"
requested = []
enabled = []
predicates = []

[[loaf]]
name = "pricing"
version = "0.2.0"
origin = "path"
path = "../pricing"
dependencies = []

[[loaf.features]]
target = "aarch64-apple-darwin"
domain = "target"
requested = []
enabled = []
predicates = []
```

Accepted only when `graph` equals the digest computed from the complete entries.

## Refused examples

```toml
format = 2
```

Refused: unsupported format.

```toml
format = 1
mode = "fastest"
```

Refused: unsupported version-selection mode.

```toml
format = 1
mode = "lowest"
graph = "sha256:edited"
```

Refused: the stored graph identity does not authenticate the entries.
