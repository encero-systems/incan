# Project configuration (`loaf.toml`)

A project manifest is a TOML file named `loaf.toml`. Source commands select the nearest manifest above the source file. Without one, the source is a standalone unit. A directory on the way that holds `incan.toml` and no `loaf.toml` stops the search with an error naming that file; `incan.toml` is never read.

## Root tables

The accepted root tables are `project`, `dependencies`, `build`, `incan`, `rust`, `vocab`, `tool`, `interop`, `c`, `envs` and `workspace`. Unknown root tables are refused. `sdk`, `rust-dependencies` and `rust-dev-dependencies` are not accepted.

## `[project]`

`name` is a required nonempty string. `version` is a required nonempty string or the workspace opt-in `version = { workspace = true }`. An opting member takes the root’s `[workspace.project].version` as its version for intake, locks, Rust’s `CARGO_PKG_VERSION`, inspection and publication. A member that writes a string keeps its own version. Published and admitted members carry the resolved version as a string and stand alone outside the workspace. Accepted metadata fields are `description`, `authors`, `maintainers`, `license`, `license-files`, `readme`, `homepage`, `repository`, `documentation`, `issues`, `keywords`, `classifiers`, `requires-incan` and `private`. `requires-incan` is a version requirement that the active toolchain must satisfy before `run`, `build`, `test`, `lint`, `oven check`, `oven lock`, `oven add`, `oven dependency` and `oven update` compile, run or lock anything; a toolchain it excludes is refused with exit `1`, identifying the command and failed requirement. `incan check` does not enforce it, and neither does `incan run --direct`. A prerelease toolchain satisfies it by its release version: `0.6.0-dev.8` meets `>=0.5` and misses `>=0.5.0,<0.6.0`, as `0.6.0` does, unless the requirement names a prerelease of that release, such as `>=0.6.0-dev.5`.

```toml
[project]
name = "hello"
version = "0.1.0"
```

### `registry-id`

Optional string containing `sha256:` followed by exactly 64 lowercase hexadecimal digits. It declares the identity of the package's registry root key. Oven validates the spelling without contacting a registry or authenticating the declaration. A malformed or non-string value is refused at `[project].registry-id`.

Oven carries this value with the package's own `name` to the compiler and includes it in the compilation key. A compiled library retains the producer's pair; a consumer's dependency alias does not replace it. A persistent record namespace requires a scoped name such as `example/catalog` as well as a registry identity. A bare project name or standalone source has no persistent record namespace.

Omitting the key preserves the existing unit key and records no explicit registry identity. No default registry identity is synthesized when the key is absent. These retained package facts do not by themselves provide generated record walking or stored-type selectors.

### `[project.scripts]`

Maps script names to existing source-path strings. Project intake requires at least one script, an Incan `lib.incn` under the selected source root, a Rust `src/lib.rs`, or a `tests` directory. A script resolving to the conventional Incan library, such as `library = "src/lib.incn"`, is accepted and ignored: the library is built as a library, never as an executable, and `run`, `check`, `build` and `test` print one warning naming the script line. A script does not select what `run`, `check` and `build` compile: without `PATH`, they select the Loaf's `lib.incn` or `main.incn`, as [`oven build`](cli_reference.md#oven-build) states. In a project whose scripts declare more than one program, `main` keeps the package's executable name and every other script is named after its own declaration, so intake refuses a script named after the package's executable that declares a program other than `main`'s, naming both entries.

### `[project.features]`

Features are additive. `default` is selected unless `--no-default-features` is passed. `--features` adds named root features; `--all-features` selects all root features.

The compact form is a string array:

```toml
[project.features]
default = ["text"]
text = []
json = ["dep:serializer", "serializer/json"]
```

An unprefixed entry includes another local feature. `dep:ALIAS` activates an optional dependency. `ALIAS/FEATURE` requests a feature of an active dependency. The expanded form accepts `includes`, `optional-dependencies` and `dependency-features`:

```toml
[project.features.json]
includes = ["text"]
optional-dependencies = ["serializer"]
dependency-features = { serializer = ["json"] }
```

Unknown features, unknown dependency aliases and dependency-feature requests against inactive optional dependencies are refused. Feature inclusion cycles are finite and accepted. Source declarations are conditioned by `when feature("NAME"):`.

## `[dependencies]`

Every project dependency is a table under `[dependencies]`. A local Incan dependency names the source project, relative to this manifest:

```toml
[dependencies]
pricing = { path = "../producer" }
```

Accepted local-edge fields are `path`, `optional` (default `false`), `default-features` (default `true`) and `features` (default empty). A local edge with `loaf` names a sibling Rust facet. An Incan dependency's alias is its `pub::ALIAS` namespace.

Oven admits both Incan and Rust-facet path dependencies outside the root project's workspace by copying the dependency's source archive into the Bakery under its archive digest. The archive contains the dependency's `loaf.toml`, the sources and native inputs its facets select, and its `oven.lock`, license and README when present. Selected links and other nonregular files are refused by name. Every directory between the named Loaf root and a selected file must be a real directory; a selected source link is refused without following it to infer its contents, naming the link and the Loaf. A Rust facet's source reads must stay within the files selected for its archive. The author's own build refuses an undeclared compiler read, naming the file, the Loaf and the `[rust.source] inputs` declaration to add. A failed Rust compile of a source copy that cannot read an omitted file adds its Loaf-relative name, the Loaf and the `[rust.source] inputs` declaration; a local admitted copy points at the author's manifest. After that manifest changes, the consumer admits the new archive with `oven update NAME`.

Declared C include directories are static archive selections: each directory selects its complete file tree, including every header, whether or not a compile reads it. Header filenames have no required suffix. A file of the Loaf that a selected C source or header includes by a quoted path relative to itself is selected too, without an include directory. Conditions are not evaluated. An include of a file of the Loaf is refused when its path passes through a linked directory, leaves the Loaf and returns to it, or ends at a link. Every directory traversed by the original path, including a directory canceled by `..`, must hold a selected file. An absolute quoted path, an existing quoted input outside the Loaf, or a quoted input selecting the generated `oven.lock` is refused. Literal C and Rust input paths must match each component's stored case; `OVEN-SOURCE-CASE` names the stored spelling to use. A quoted include that names no file there, an angle-bracket include and an include computed by a macro select nothing; the C compiler reports one it cannot find. `#include_next`, `#embed`, `#import` and assembler `.incbin` do not select files either. Executable representations are publication products and are not selected by copy admission. Consumers of admitted copies build from source. See [source-input preparation](../how-to/dependencies.md#prepare-source-inputs-for-copying-and-publication) and [source-archive boundaries](../explanation/projects_today.md#source-archive-boundaries).

A consumer builds an admitted dependency from its copy even when the dependency's original directory is gone. The root's `oven.lock` pins the archive digest. When the root has no lock, the Bakery supplies its remembered admission. Edits reach consumers only after [`oven update`](cli_reference.md#oven-update) reads the Loaf's current files, admits them under their archive digest, and reports what it admitted: `oven update NAME` for the Loaf of that name, `oven update` for every admitted local Loaf. Workspace members build from their source directories, so edits reach other members on their next build.

A registry dependency requires `loaf` and `version`. It also accepts `features` (default empty), `default-features` (default `true`), `optional` (default `false`) and `target`.

```toml
[dependencies]
regex = { loaf = "crates-io/regex", version = "1" }
serde = { loaf = "crates-io/serde", version = "1", features = ["derive"] }
```

The dependency key is the code-facing alias. `package`, `crate`, bare string values and the `[rust-dependencies]` table are refused with the corresponding `loaf` form. A registry request needs an installed declaration that names the package, offers a compatible version and covers the requested features. Declaration does not download a Loaf. A project may also name a Loaf that only a [registered registry](cli_reference.md#storage-policy) publishes; [`oven lock`](cli_reference.md#oven-lock) locks it, and a build refuses it. `target` accepts an exact target triple or a supported `cfg(...)` predicate. A Cargo manifest is not a dependency source: a `Cargo.toml` beside `loaf.toml` is never read, and `run`, `build`, `test`, `lint` and `check` warn that it was ignored, naming it.

A Git dependency names a Loaf that is not on a registry by its repository's URL, `git`, and exactly one revision: `rev`, a full commit id, `tag` or `branch`. `loaf` names the Loaf when the repository holds more than one, and `version` is a requirement the Loaf's version must satisfy. It also accepts `features` (default empty), `default-features` (default `true`) and `optional` (default `false`), and its alias is its `pub::ALIAS` namespace, as for a local edge. A Loaf whose library is its Rust crate, with a `[rust]` table or a conventional `src/lib.rs` and no Incan library, is linked as that crate, as `loaf` beside `path` links a local one. `oven dependency list` prints the entry as `KEY: git URL KIND REVISION`, followed by `, Loaf NAME` when it names one.

```toml
[dependencies]
helper = { git = "https://github.com/acme/helper", tag = "v1.2.0" }
parser = { git = "https://github.com/acme/tools", rev = "3f2a9c41d0c85e7a6b1f4d2c9e8a7b6c5d4e3f2a", loaf = "parser" }
```

The URL uses `https://`, `ssh://` or `USER@HOST:PATH`; a mirror or a repository on this machine is reached through Git's own `url.<base>.insteadOf` configuration. A URL that carries a password, or for `https` a user name, is refused: Git's own credential helpers supply credentials, which never enter `loaf.toml` or `oven.lock`. An entry with no revision or with two, a `rev` that is not a full commit id, and `path` or `registry` beside `git` are refused. A Rust crate named by Git, with `crate` or `package` or under `[rust-dependencies]`, is refused naming the Loaf a registry adopted from the crate and the repository given a `loaf.toml` whose `[rust]` table declares the crate.

Oven resolves a Git revision with the system `git` and stores only the selected Loaf's source archive files, the files selected for its repository-local path dependencies, and the repository and workspace manifests needed to read them. The file selection is the same as for copy admission, including declared Rust inputs and complete C include trees. Each reached Loaf carries its own closure lock when one is present. Paths retain their place within the repository. Every selected file must be regular; a refused entry names its path and Loaf. Files outside the selection are not extracted.

The repository's root must hold a `loaf.toml`: its project, or the members its `[workspace]` lists. A repository without one is refused, and one that holds a Rust crate is refused with the two ways forward. A requested name that matches no Loaf or more than one Loaf is refused. A path dependency of a fetched Loaf stays inside its repository. [`oven.lock`](lock_file.md#loaf-entries) records the repository, revision, full commit, archive selection profile, selecting Loaf and selected archive digest. Later commands use that immutable selection; a tag or branch that moves upstream changes nothing until `oven update` moves it or the entry's revision is edited. A Git dependency's compile-time code runs unattended only under a `repositories` or `commits` trust entry (see [`oven trust`](cli_reference.md#oven-trust)).

`loaf` accepts an unscoped identity or one scope and name separated by `/`. Components contain 1 through 64 lowercase ASCII letters, digits or hyphens and begin with a letter or digit. Unscoped local identities and exact upstream names under `crates-io/` may also contain underscores. Capitals are refused and are never folded. The default Rust crate name is the identity's final component with hyphens replaced by underscores.

A provider dependency is a `provider`-kind requirement: a target-specific library, SDK, toolchain, runtime or deployment requirement that an Oven-managed provider satisfies. It requires `provider`, which follows the `loaf` identity rules, and `version`, a version requirement. It also accepts `features` (default empty), `optional` (default `false`) and `target`. `loaf` and `path` are refused beside `provider`. `oven dependency list` prints it as `KEY: provider NAME REQUIREMENT`. This toolchain manages no providers, so locking, running, building or testing a project whose graph declares one is refused, naming the manifest, the key and the provider.

```toml
[dependencies]
vision = { provider = "vision-runtime", version = ">=2.0" }
```

### Names of a source's files

Every route that writes a source onto disk admits the names of its files the same way on every host, before it writes the first one: a Git dependency's tree, a path dependency's admitted copy, a registry source Loaf, a toolchain archive and a packed toolchain. A name is a relative path whose components are not empty, `.` or `..`, hold none of `\`, `:`, `<`, `>`, `"`, `|`, `?`, `*` or a control character, do not end in a dot or a space, and are not a Windows device name such as `NUL`. In addition:

- No component has the form of a Windows short name: the part before its first dot ending in `~` and digits, such as `LONGFI~1.TXT`.
- Every component is in Unicode composed form (NFC). A decomposed `é` (`e` and a combining accent) is refused. Git and registry sources admit only printable ASCII names.
- No two entries are one name after letter case is folded, at the whole path or at any folder above it: `Read.txt` and `read.TXT` are refused together, and so are `Lib/a` and `lib/b`.

Every file is then created new, and a name the folder already holds is refused with both entries named, never written over.

## `[build]`

| Field | Type | Contract |
| --- | --- | --- |
| `source-root` | String | Project-relative Incan source directory. Refused when `[incan.source].root` is also present. Without either key, `src` is selected when present, otherwise the project root. |
| `target` | String | Authored compilation-target intent. |
| `profile` | String | Authored profile intent; CLI unit commands default to `debug` and accept `--profile`. |
| `rust-edition` | String | Authored Rust edition intent. |
| `unstable-features` | Array of distinct Rust identifiers | Unstable features of the pinned compiler that the Loaf's Incan units enable, such as `rustc_private`. Empty by default. |
| `toolchain-components` | Array of distinct component names | Components of the pinned toolchain that the Loaf's Incan units require, such as `rustc-dev`. A name uses ASCII letters, digits, `-` and `_`. Empty by default. |
| `sysroot-dependencies` | Array of distinct Rust identifiers | Libraries of the pinned toolchain that the Loaf's Incan units link, such as `rustc_driver`. Empty by default. |

Declaring a target or profile does not install its artifacts.

Every build links only release-built target-domain registry units, including transitive dependencies. If the selected unit has no release producer, Oven builds it from its admitted source archive in the user's Bakery and reuses that producer afterwards. Without the required producer or admitted source, the build is refused with the unit's name, version and features, the required producer profile and the available profiles. A unit that contains compiled C is never built this way; the refusal names the release unit that is missing. An installed native producer's exact dependency entries cannot be replaced under its compiled artifact; an incompatible installed closure is refused.

A `debug` build uses the same release-built registry dependencies; it does not promise debug assertions, overflow checks or debug information for those dependencies. Host-domain registry code runs during compilation and may reuse any available producer profile without rebuilding for the consumer's profile.

`registry-lock` is not an accepted `[build]` field. Exact selected producers are generated in [`oven.lock`](lock_file.md); the project manifest does not name a second producer record.

The Loaf's Incan units are its programs, its tests and its library. A unit enables only the unstable features its Loaf declares and links only the toolchain libraries its Loaf declares; a library the Loaf does not declare is refused when a `rust::` import names it. A declared component that the pinned toolchain does not have installed is refused, as is a declared sysroot dependency that does not name exactly one library in the toolchain's `lib/rustlib/HOST/lib`. A declared library is importable through `rust::`. An executable that links one loads it, with the standard library it was built with, from the pinned toolchain's sysroot, and never links shared development libraries. The declaration is part of each unit's identity: declaring, changing or removing it compiles the unit again.

```toml
[build]
unstable-features = ["rustc_private"]
toolchain-components = ["rustc-dev"]
sysroot-dependencies = ["rustc_driver"]
```

## `[envs.NAME]`

Every Loaf has the standard environments `dev`, `test`, `lint` and `docs` without a table. `[envs.NAME]` adds to one of them or declares another. [`oven env`](cli_reference.md#oven-env) lists, shows and runs them.

| Key | Type | Contract |
| --- | --- | --- |
| `dependencies` | Table | Entries with the edge fields of [`[dependencies]`](#dependencies). `NAME = { workspace = true }` inherits the workspace root's shared entry. |
| `extends` | String or array of strings | The environments this one extends. `workspace:NAME` names the workspace root's `[workspace.envs.NAME]` fragment. |
| `requires-incan` | String | A version requirement on the active toolchain, as `[project].requires-incan`. |
| `cwd` | String | The directory `oven env run` runs a script in, relative to the project. Default `.`. |
| `env-vars` | Table of strings | Variables `oven env run` sets. |
| `scripts` | Table | Each script is a nonempty array of strings, its argument list, or a string, a command without arguments. |
| `detached` | Boolean | `true` leaves `dev` out of the environment's overlay chain. Default `false`. |
| `description` | String | Accepted; no command reads it. |

Other keys are refused. `rust-dependencies` is refused with the `[envs.NAME.dependencies]` form of its entry.

An environment resolves through its overlay chain: the project, then `dev` unless the environment is `dev` or `detached`, then the chain of each environment it `extends`, in order, then the environment itself. An environment appears in a chain once. A cycle is refused, naming the environment and its cycle. An environment that is neither standard nor declared is refused by name. A later layer replaces `cwd` and adds or replaces each variable, script and dependency entry by name. Every `requires-incan` along the chain, the project's included, applies. See [environment refusals](../how-to/troubleshooting.md#resolve-a-manifest-environment-refusal).

`incan test` selects the root project's `test` environment in addition to its production dependencies, including for a Rust facet's unit-test harness. `incan check` of a test module (`test_*.incn`, `*_test.incn` or `conftest.incn`), and an editor's check of one, selects the same environment, so it reports what `incan test` reports for that file. Ordinary builds, and checks of other modules, do not select that overlay, and a dependency's own test environment does not propagate to consumers.

## `[incan]`

The only accepted key is the optional table `source`. When `[incan.source]` is present, its only accepted key is the required nonempty path string `root`, resolved relative to the project. Declaring `[build].source-root` as well is refused. If `[rust.source].root` is also declared, the resolved paths must be different and neither may contain the other.

## `[rust]`

The Rust facet's library and binary declarations, dependency roles, native-link boundary, lint tables and refusals are specified in [Rust in a Loaf](rust_in_a_loaf.md). The facet selects the pinned compiler; a neighboring Cargo manifest supplies no configuration.

## `[vocab]`

Accepts a required nonempty string `entry`; `crate` and other keys are refused. [Vocabulary entries](vocabulary.md) specifies the entry contract.

## `[workspace]`

A manifest with a `[workspace]` table is a workspace root. `members`, `default-members` and `exclude` are arrays of member directories relative to the root. In the tree of a virtual workspace (a root without `[project]`), a file or project that lies in no member stands alone: it gets nothing from the workspace, neither its shared dependencies nor its lock. An entry of `members` or `exclude` may be a glob pattern (`*`, `?`, `[abc]`): it names every directory it matches that holds a `loaf.toml`, a wildcard never crosses a `/`, and a `members` pattern that matches nothing names no member; `oven workspace inspect --format json` lists it under `warnings` as `{"kind": "unmatched_glob", "pattern": PATTERN}`. [Workspaces](../../language/how-to/workspaces.md) covers member selection.

`[workspace.project]` accepts only `version`, a SemVer string. A root may declare a shared version without requiring any member to take it. A member inherits the whole value with `version = { workspace = true }` under `[project]`; no other key is permitted in that value. Other identity fields remain member-local. Publication remains per member; there is no workspace release or atomic publication.

```toml
[workspace]
members = ["catalog", "client"]

[workspace.project]
version = "1.2.3"
```

```toml
[project]
name = "catalog"
version = { workspace = true }
```

Inheritance outside the root’s membership, including an excluded member, is refused at the member manifest with the member-local string form as a remedy. A missing shared version is refused naming both the member and root manifests and the root declaration to add. Extra keys in the member’s version table are refused naming the key and the whole-value opt-in form. Any shared project key other than `version` is refused at the root and must stay per member. An invalid shared version is refused at the root with a SemVer string as the remedy. `[workspace.project]` declares its parent workspace table; a separately written `[workspace]` header is optional. A project outside that workspace’s membership cannot inherit its version.

`[workspace.dependencies]` declares dependencies the members share. Each entry names a local `path`, relative to the root, or a registry `loaf` with its `version`, and accepts the fields of a `[dependencies]` entry. A member inherits one with `NAME = { workspace = true }` in its own `[dependencies]`, optionally with `features`, added to the entry's, and `optional`. The member must be the root or one of its `members`; a local `path` is rebased from the root onto the member. `[workspace.rust-dependencies]` is refused with the corresponding `[workspace.dependencies]` Loaf form. `[workspace.rust-dev-dependencies]` is refused with that form too, and with `NAME = { workspace = true }` for each member's `[envs.test.dependencies]`, which inherits a shared entry as `[dependencies]` does.

`[workspace.envs.NAME]` declares an environment fragment with the keys of `[envs.NAME]`. An environment of the root or a member reaches it only through `extends = ["workspace:NAME"]`, which applies the fragment before the environment's own layer; `oven env list` does not list fragments.

`[workspace.policy]` and `[workspace.sources]` are accepted tables. Their contents do not affect build or selection behavior. `oven workspace inspect --format json` reports the shared tables as `shared_dependencies` (`libraries`, `rust` and an empty `rust_dev`), `shared_environments`, `shared_policy` and `shared_sources`.

## `[tool.incan]`

`metadata`, `codegraph`, and `authority` are recognized. `run`, `check`, `build` and `test` warn once per unrecognized key and ignore it. `[tool.incan.envs]` is refused in favor of `[envs.NAME]`.

## `[tool.incan.metadata]`

`model-bundles` is an array of project-relative model-bundle paths supplied to the checker.

## `[tool.incan.codegraph]`

`sources` is an array of additional project paths for graph inspection. These paths do not add executable dependencies.

## `[tool.incan.authority]`

`mode` is an optional string, one of `observe`, `permissive`, and `governed`. `allow` is an optional array of grant strings. `[tool.incan.authority.environments.NAME]` and `[tool.incan.authority.targets.TRIPLE]` each accept those two keys. An unknown key, an unknown mode, or a value of the wrong type is refused.

Modes, grant strings and the order in which `run` and `test` apply these layers and the [launch options](cli_reference.md#unit-options) are specified in [Run-time authority](run_time_authority.md#layers). Relative paths in a manifest grant resolve from the project directory.

## `[interop.c]`

`[interop.c]` accepts `schema`, which is `1` when given, and `targets`. Each `[[interop.c.targets]]` entry requires `target`, a target triple declared once per package, and accepts the target's requirements, `headers`, an array of project-relative paths supplied to the checker, `artifacts` and `bindings`. Header and binding contracts are specified in [`std.interop`](../../language/reference/stdlib/interop.md).

```toml
[[interop.c.targets]]
target = "aarch64-apple-ios"
toolchain = { capability = "apple-clang", version = ">=17" }
sdk = { capability = "iphoneos", version = ">=18" }
platform = { kind = "ios", deployment-target = "13.0" }
headers = ["interop/include/bridge.h"]
definitions = ["BRIDGE_MOBILE=1"]

[[interop.c.targets.artifacts]]
name = "bridge"
kind = "static"
path = "interop/lib/libbridge.a"
origin = { source = "https://example.invalid/bridge", revision = "v1.2.3", license = "MIT" }
dependencies = ["foundation"]

[[interop.c.targets.artifacts]]
name = "foundation"
kind = "system"
capability = "apple.framework.Foundation"

[[interop.c.targets.bindings]]
module = ["bridge"]
name = "Bridge"
artifacts = ["bridge"]
```

A target's requirements describe what the package needs; they never name an installation:

| Field | Form | Meaning |
| --- | --- | --- |
| `toolchain` | Table of a non-empty `capability` and an optional semantic-version requirement `version`. | The compatible C toolchain: `apple-clang`, `clang` or `android-ndk`. |
| `sdk` | The same form. | The compatible SDK: `macosx`, `iphoneos`, `iphonesimulator` or `android`. |
| `definitions` | Array of non-empty `NAME` or `NAME=VALUE` strings. | Preprocessor definitions for verification against this target. |
| `platform` | `{ kind = "android", api-level = N }` or `{ kind = "ios", deployment-target = "major.minor" }`. | The mobile version fact that completes the target's ABI. |

An Android `platform` belongs to `aarch64-linux-android` only, requires `api-level` 21 or later and the `android` SDK capability. An iOS `platform` belongs to `aarch64-apple-ios`, which requires the `iphoneos` SDK capability, or `aarch64-apple-ios-sim`, which requires `iphonesimulator`; its `deployment-target` is numeric `major.minor`.

Each `[[interop.c.targets.artifacts]]` entry declares a package-owned archive, a package-owned runtime library or a system capability:

| Field | Form | Meaning |
| --- | --- | --- |
| `name` | Required identifier, unique within the target. | The artifact's package-local name. |
| `kind` | Required: `static`, `bundled` or `system`. | A `static` archive is linked into the units that link a binding naming it; a `bundled` dynamic library or framework is staged for a platform packager by [`oven interop stage`](cli_reference.md#oven-interop-stage); a `system` artifact is a library or framework the selected toolchain or SDK supplies. |
| `path` | `static` and `bundled`: required path inside the package; a static archive is named `lib<link>.a`. | The file; `<link>` is the link name a binding's `c.system_library("<link>")` uses. |
| `runtime-name` | `bundled` only: required, one file name. | The name the runtime loader finds the library by; the staged file's name. |
| `placement` | `bundled` only: required, non-empty. | The logical packager placement, such as `jniLibs/arm64-v8a` or `frameworks`. |
| `minimum-platform` | `bundled` only: required, non-empty. | The oldest platform version the library supports. |
| `capability` | `system` only: required, non-empty. | The toolchain or SDK capability, such as `apple.framework.Foundation` or `android.library.log`. |
| `dependencies` | Array of other artifact names of the same target. | Artifacts this one needs; archives link after the archives that need them. |
| `origin` | `static` and `bundled`: table of `source` (an HTTPS URL), `revision` and `license`, all non-empty. | Upstream provenance of the package's copy; never downloaded. |

Each `[[interop.c.targets.bindings]]` entry relates one checked binding, by its `module` (a non-empty array of names) and `name`, to the artifacts (`artifacts`, a non-empty array of distinct declared names) that provide its symbols; the relation is never inferred from a header, library name or file name. A build for the host target links every declared static artifact of the package's units as a static library, an archive before the archives it depends on, and an archive's bytes are part of the identity of each unit that links it. A `bundled` or `system` artifact is recorded in the [interop plan](cli_reference.md#oven-inspect-interop-plan), not linked.

`check`, `build`, `test` and `run` verify checked C bindings against the host. With `--interop-target TRIPLE` they verify them against the package's declared entry for `TRIPLE` instead: its ABI, its `definitions`, and its `toolchain` and `sdk` requirements, which the selected C toolchain and SDK must meet. The unit is still built for the host. See [Checked C bindings](../../language/how-to/checked_c_bindings.md#verify-against-a-declared-target).

The root project's `oven.lock` records each target's contract under `[[interop]]`, its own and each path dependency's, the latter under the dependency's `package`: its requirements, each declared header's digest, and each artifact's kind, path and digest (`missing` for a declared file that is not there), with a package-owned artifact's `origin` (source, revision and license), a bundled artifact's `runtime-name` and `placement` and a system artifact's `capability`. A changed requirement or file changes the lock, so a `--locked` command refuses it and names the artifact or target that changed.

- Refused: an unknown key; a `schema` other than `1`; a `shims` table, naming the [`[c]`](#c) facet that compiles a shim as a Clove (its `library` is the shim's `output`, its `public-headers` the shim's `headers`, its `[[c.compile]]` sources the shim's `sources`), linked with `c.loaf_library`; a missing `target`, `name`, `kind`, `path` or `capability`; a target declared twice; a capability requirement whose `version` is not a version requirement; an empty definition; a `platform` on another target, with an Android API level below 21, a malformed iOS deployment target, or without its SDK capability; a `kind` other than `static`, `bundled` and `system`; a path outside the package; a static path not named `lib<link>.a`; a bundled artifact without `path`, `runtime-name`, `placement` or `minimum-platform`, or whose `runtime-name` is not one file name; a static or bundled artifact with a `capability`; a system artifact with a `path` or `origin`; bundled fields on a static or system artifact; an artifact declared twice; a dependency or relation that names an undeclared artifact; an `origin` without an HTTPS `source`, `revision` or `license`; and, at build time, a declared archive that is not a file.

## `[c]`

A Loaf with a `[c]` table carries a C facet and is a Clove. Every path is relative to the Loaf root.

| Field | Form | Meaning |
| --- | --- | --- |
| `library` | Required string, a C identifier. | The archive's link name: `lib<library>.a`. |
| `public-headers` | Required array of paths. | The headers a [`c.loaf_library`](../../language/reference/stdlib/interop.md#binding-declarations) binding may name. |
| `include` | Array of paths. | Include roots of every compile. |
| `std` | `c89`, `c90`, `c99`, `c11`, `c17`, `c18`, `c23`, or the `gnu` form of one of these. | The language standard of the C sources. |
| `[[c.compile]]` | At least one entry. | Compile units. |
| `[c.configurations.NAME]` | Tables. | Named configurations. |

Each `[[c.compile]]` entry accepts `sources` (required: files, or globs whose `*`, `?` and `[...]` match file names in one directory; a glob follows the path rules below, except that it may hold `*` and `?`, and each file it matches must itself be a portable path), `target` (an exact triple or a `cfg(...)` predicate; the entry applies only where it holds), `include` and `defines` (a table of C identifiers to string values). A source is C (`.c`), assembly (`.S`, `.s`) or C++ (`.cc`, `.cpp`, `.cxx`) behind a C interface.

A configuration accepts `extends` (one other configuration), `sources` and `defines`. It compiles the compile entries' sources and the sources and definitions of its `extends` chain and its own. Without `[c.configurations]`, the facet has one configuration, `default`, with no definitions.

An `oven build`, `run`, `test` or `check` of a unit that reaches a Clove (its own project or a path dependency) compiles every configuration into a static archive under the Clove's own `target/incan/cloves/`, once for every unit that reaches it. Archive members, their order and their metadata are fixed, so identical inputs give identical archive bytes. A configuration is reused while its declared inputs and every file its compiles read are unchanged; a rebuilt archive rebuilds the units that link it. Optimization follows the profile: `-O0` for `debug`, `-O3` for `release`.

A Clove compiles only with the host compiler, which `INCAN_C_COMPILER=host` selects: Xcode's Clang and `libtool` on macOS, `cc`, `c++` and `ar` elsewhere. The unit records the host compiler's identity and is not publishable.

- Refused: a missing `library`, `public-headers` or `[[c.compile]]` entry; a `library` that is not a C identifier; a declared `[c.configurations]` without `default`; an `extends` that names no configuration or forms a cycle; a definition that redefines one inherited through `extends`; a source of another file kind; an absolute path, a path naming an environment variable, or a path that is not a portable relative path inside the Loaf (it leaves the Loaf root, holds a `\`, a `:`, one of `<`, `>`, `"`, `|`, `?`, `*` or a control character, has an empty, `.` or `..` component or one that ends in a dot or a space, or names a Windows device such as `NUL`), refused the same way on every host; a glob that matches nothing, spans directories, or matches a file whose name is not such a path; compiler flags (`flags`, `cflags` and other keys); a build without `INCAN_C_COMPILER=host`; and a compile that reads a file outside the Loaf root.

## Publication

`oven publish` publishes a Loaf as its source Loaf: the files copy admission selects (the manifest, the sources its facets select, literal and declared Rust inputs, and C files), the license file and README, and the lock of its own resolved closure. A published Loaf is named `SCOPE/NAME` with a SemVer version, depends on registry Loaves only, and carries a license file and a README at its root or at the paths `license-files` and `readme` name. When the Loaf has an Incan library, the source Loaf also carries the library's executable representation. Copy admission does not select it, and nothing in `loaf.toml` names it. A file a compile reads must be among the selected files: a Rust facet's compile-time input that [source selection](rust_in_a_loaf.md#source-inputs) does not find is listed in `[rust.source] inputs`, or the publication is refused, naming the file. See [`oven publish`](cli_reference.md#oven-publish) and [`oven yank`](cli_reference.md#oven-yank).

## Related contracts

- [CLI reference](cli_reference.md)
- [Package features and standard packages](sdk_components_and_package_features.md)
- [Project lifecycle](../../language/reference/project_lifecycle.md)
