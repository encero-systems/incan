# CLI reference

An Incan installation provides two commands, `oven` and `incan`, as one program. `oven` is the project command: it runs, checks, tests, builds and describes units, inspects their operational facts, and manages the bakery and its resident processes. `incan` is the language command: compiler diagnostics, formatting, semantic inspection, the context server and the toolchain. Except for explicit direct-source execution, `incan run`, `incan check`, `incan test` and `incan build` perform the same operation as the `oven` command of the same name: the same unit, profile, features, artifacts and exit status.

## Usage

```text
oven --help | -h | help
oven --version
oven new [NAME] [--dir PATH] [--description TEXT] [--author AUTHOR] [--license LICENSE] [--force] [--yes]
oven init [PATH] [--name NAME] [--version VERSION] [--description TEXT] [--author AUTHOR] [--license LICENSE] [--force] [--detect] [--yes]
oven version [BUMP | --set VERSION] [--dry-run] [--keep-prerelease] [--project PATH | --member NAME_OR_PATH | --workspace]
oven lock [--check] [--versions lowest|lowest-direct|newest] [--target TRIPLE] [PATH]
oven add NAME [--version REQUIREMENT] [--key KEY] [--project PATH]
oven dependency add NAME [--version REQUIREMENT] [--key KEY] [--project PATH] | list [--project PATH] | remove NAME [--project PATH]
oven update [NAME] [--project PATH]
oven compile-closure LOCK... --profile debug|release --sources DIR --index DIR --out DIR [--target TRIPLE]
oven trust list | add|remove publisher|loaf|project|repository VALUE | add|remove commit URL COMMIT
oven publish [PATH] [--closure DIR] [--output DIR] [--mirror DIR] [--dry-run]
oven yank NAME VERSION --reason TEXT [--output DIR] [--mirror DIR] [--dry-run]
oven audit [--offline] [--deny yanked|unknown]... [--project PATH]
oven fetch [PATH] [--offline]
oven run [PATH] [UNIT OPTIONS] [--report json [--report-output PATH]] [--argv0 TEXT] [--program-entry PATH]... [-- ARGS...]
oven check [PATH] [--format text|json] [--target TRIPLE] [UNIT OPTIONS]
oven lint [PATH] [UNIT OPTIONS]
oven test [PATH] [RUNNER OPTIONS] [UNIT OPTIONS] [--report json [--report-output PATH]]
oven describe-unit PATH [--unattended] [--executable] [UNIT OPTIONS]
oven build [PATH [OUTPUT_DIR]] [--codegraph] [--substitute NAME=DIR]... [--program-entry PATH]... [--target TRIPLE] [--no-link] [--report json [--report-output PATH]] [UNIT OPTIONS]
oven owner stop
oven bakery gc [--keep-days N] | status [--format text|json] | verify | discard-source DIRECTORY | repair-payload SHA256 FILE | rebind
oven inspect dependencies PATH [UNIT OPTIONS]
oven inspect facts LIBRARY [DECLARATION] [--docs]
oven inspect caller-plan PATH [--profile debug|release]
oven inspect features [PATH] [--format text|json] [--features A,B] [--no-default-features] [--all-features]
oven inspect interop-plan [--target TRIPLE] [--format text|json] [PATH]
oven inspect run ID --proofs
oven interop stage --target TRIPLE --adapter android|ios --output PATH [--locked] [--format text|json] [PATH]
oven workspace inspect [--format text|json] [--workspace] [--member NAME_OR_PATH]... [--exclude NAME_OR_PATH]...
oven env list [--format text|json] [--project PATH] | show [ENV] [--format text|json] [--project PATH] | run ENV SCRIPT [--dry-run] [--project PATH] [-- ARGS...]

incan --help | -h | help
incan --version
incan run [--direct] [PATH | -c CODE] [UNIT OPTIONS] [--report json [--report-output PATH]] [--argv0 TEXT] [--program-entry PATH]... [-- ARGS...]
incan check [PATH] [--format text|json] [--target TRIPLE] [UNIT OPTIONS]
incan lint [PATH] [UNIT OPTIONS]
incan explain CODE [--format text|json]
incan test [PATH] [RUNNER OPTIONS] [UNIT OPTIONS] [--report json [--report-output PATH]]
incan build [PATH [OUTPUT_DIR]] [--codegraph] [--substitute NAME=DIR]... [--program-entry PATH]... [--target TRIPLE] [--no-link] [--report json [--report-output PATH]] [UNIT OPTIONS]
incan fmt [--check] [--diff] [PATH...]
incan inspect codegraph PATH [GRAPH OPTIONS]
incan inspect context --task TASK [GRAPH OPTIONS]
incan inspect caller PATH
incan inspect bindings [--format text|json|receipt] [--target TRIPLE] [--features A,B] [--no-default-features] [--all-features] [PATH]
incan inspect registry IDENTITY [--project PATH] [--format json]
incan tools metadata api [PATH] [--format json|markdown]
incan tools metadata model PATH MODEL [--format incan|json]
incan tools doctor [--format text|json]
incan mcp PATH [--profile NAME] [--coverage-report PATH]
incan toolchain pack OUT
incan toolchain install ARCHIVE
incan toolchain verify ASSET
```

Without `PATH`, `run`, `check`, `lint` and `build` select the Loaf at or above the current directory. `test` and `fmt` use the current directory. Other commands specify a default in their command section or require `PATH`. `incan lock` exits `2` and names `oven lock`. `incan new`, `incan init`, `incan version BUMP`, `incan workspace`, and `incan env` exit `2` and name the corresponding `oven` command. Oven-only commands under `incan` and language-only commands under `oven` exit `2`.

`--sdk-profile NAME` and `--sdk-profile=NAME` are refused with exit `2`. Standard packages require no SDK profile.

## Help and version

`oven --help`, `oven -h` and `oven help` print command synopses for the `oven` surface and the CLI reference location, then exit `0`; `incan --help`, `incan -h` and `incan help` do the same for `incan`. Command help, `COMMAND --help` or `COMMAND -h`, prints usage, options and one example, then exits `0`. `compile-closure` and `inspect context` refuse these help flags. Nested commands include the subcommand: `oven owner stop --help`, `oven bakery status --help`, `oven inspect dependencies --help`, `incan inspect codegraph --help`, `incan toolchain pack --help` and `incan toolchain install --help`. Help does not require a project or installed toolchain. Arguments after `--` and option values are not interpreted as help flags.

`oven --version` prints `oven VERSION` and `incan --version` prints `incan VERSION`, where `VERSION` is the toolchain's version, such as `0.0.0-dev.0`, then exit `0`. `oven version` and `incan version` without arguments print the same. `--version --help` prints its usage and example.

## Unit options

| Option | Value and default | Contract |
| --- | --- | --- |
| `--profile NAME` | String, `debug` | Selects the artifact profile. Standard packages must have artifacts for that profile. In `debug`, every Incan unit keeps line tables: a panic or failing test shows a backtrace with functions, files and lines. `INCAN_DEBUG_INFO=full` selects full debug information instead. |
| `--features A,B` | Comma-separated names, empty | Adds public root-package features. |
| `--no-default-features` | Boolean, false | Disables selection of the root package's `default` feature. |
| `--all-features` | Boolean, false | Selects every declared root-package feature. |
| `--mode observe\|permissive\|governed` | Default `observe` for `run`, `governed` for `test` | Overrides [launch policy](project_configuration.md#toolincanauthority) on `run` and `test`. An unknown mode is refused. Each mode is specified in [Run-time authority](run_time_authority.md#modes). |
| `--allow GRANT` | Grant string, repeatable | Adds a requested launch grant on `run` and `test`. Relative paths resolve from the working directory. The grant form is specified in [Run-time authority](run_time_authority.md#grant-strings). |
| `--locked` | Boolean, false | On `oven run`, `oven build` and `oven test`, refuses a missing lock or any resolution that would change it. |
| `--offline` | Boolean, false | On `run`, `build` and `test`, permits only registry sources already admitted to the selected Bakery. A missing registry source is refused with `INCAN-C0005`, its name and version, and an `oven fetch` remedy. Other unit commands and `incan run --direct` refuse the option with exit `2`. Git dependency fetching is unchanged. |
| `--engine-report` | Boolean, false | On `run`, `build` and `check`, retains and prints the request's [work report](#oven-inspect-run-id-proofs). Direct-source execution and other unit commands refuse it with exit `2`. |
| `--direct` | Boolean, false | On `incan run`, runs `PATH` as one source file without Oven planning, even when a Loaf is discovered. |
| `--release` | Not accepted | Refused with exit `2`, naming its spelling `--profile release`. |
| `--interop-target TRIPLE` | Target triple, the host | On `check`, `build`, `test` and `run`, verifies checked C bindings against the package's declared [`[[interop.c.targets]]`](project_configuration.md#interopc) entry for `TRIPLE`: its ABI, definitions and toolchain and SDK requirements. The unit is still built for the host; nothing is cross-compiled. A target the package does not declare, and a requirement the selected C toolchain or SDK does not meet, are refused by name. |

Unknown features, invalid feature edges and unknown options fail the command. Feature-selection options require an owning project. Unsupported command-option combinations exit `2` before dependency preparation. Unit commands accept one path; `build` also accepts an `OUTPUT_DIR` after it. Package features are specified in [Project configuration](project_configuration.md#projectfeatures).

`incan run --direct` accepts `--profile`, `--argv0` and program arguments after `--`. It refuses feature selection, substitutions, additional program entries, `--interop-target`, `--locked`, `--offline` and `--engine-report`.

## Member selection

`run`, `check`, `test` and `build` on either name, `incan fmt`, `oven version` and `oven workspace inspect` accept a member selection inside a workspace, a `loaf.toml` with a [`[workspace]`](project_configuration.md#workspace) table at or above the current directory:

| Option | Contract |
| --- | --- |
| `--workspace` | Selects every member. |
| `--member NAME_OR_PATH`, `-p NAME_OR_PATH` | Selects a member by its project name or root-relative path. Repeatable. |
| `--exclude NAME_OR_PATH` | Removes a member from the selection. Repeatable. |

Without `--workspace` or `--member`, the selection is the implicit scope, reported by `oven workspace inspect` as its origin:

| Working directory | Scope | Origin |
| --- | --- | --- |
| Inside a member other than the root project | That member | `current_member` |
| A workspace root with `default-members` | The default members | `default_members` |
| A rooted workspace's root without `default-members` | The root project | `implicit_root_member` |
| A virtual workspace's root without `default-members` | Every member | `workspace` |

`--workspace` reports `workspace` and `--member` reports `explicit_members`. A source command with a member selection, or at a workspace root whose implicit scope is its default members or every member, runs once per selected member in declaration order. Before each it prints `workspace member NAME: PATH`; it exits with the first failing member's status. A command that names a `PATH` at such a root acts on that `PATH`. `run` and member-local `oven version` act on one project: a selection of more than one member exits `1`. `oven version --workspace` changes the shared root version as specified below. A selector that names no member, a selection outside a workspace and a member without a `loaf.toml` exit `1` before any member runs.

## Targets

`build`, `check`, `oven lock` and `oven compile-closure` compile for the build host unless `--target TRIPLE` selects another platform. `TRIPLE` is one literal Rust target triple, such as `x86_64-unknown-linux-gnu`. A value without at least three `-`-separated parts and a second `--target` exit `2`. [`oven inspect interop-plan`](#oven-inspect-interop-plan), [`oven interop stage`](#oven-interop-stage) and [`incan inspect bindings`](#incan-inspect-bindings) give `--target` their own meaning, a C interop target of the project; every other command refuses it as an unknown option.

A target other than the host must be one the installed release lists in its `targets`, and its support component must be installed with the release in the selected home. Otherwise the command exits `1` before it reads a project, naming the targets the release supports or the missing support. The support installation location is generated and may change; `incan tools doctor` reports the home and its installed toolchains. The command then runs with the selection in [`INCAN_TARGET`](#environment-variables). A build for another target keeps its outputs apart from the host's in generated locations under the project's `target/`. Their internal layout may change. `oven build PATH --target TRIPLE --report json` reports the build's artifact paths. Procedural macros run on the build host while a unit compiles; the unit records the target's builds of them, which the target's support provides.

`build --no-link` and `build --target TRIPLE --no-link` omit the selected program's final link for any supported target, including the build host. Each program's output is a `.link-plan` with its input files in the adjacent `.link-plan.inputs/` directory; it is not an executable. A successful build reports that it compiled without linking. Plans for links on the build host retain its local linker environment and platform paths. Target-host plans retain their target support's SDK contract. Required host tools, procedural macros and vocabulary desugarers still link, and required compile inputs, including C headers and SDK inputs, must be available. The flag defaults to absent. Without it, a target requiring a final link on its own host is refused, naming `--no-link`.

`incan toolchain pack OUT` with `INCAN_TARGET` set packs that target's support as the target's own installation, with the target's compiler driver and registry closure, for the target host to install.

## `oven new` and `oven init`

`oven new` creates a project in `--dir PATH`, or else in `./NAME` with each space in `NAME` written as `_`; one of them is required. `oven init` makes the directory `PATH`, the current directory by default, a project. Neither prompts: `--yes` and `-y` are accepted and change nothing. `--dir` is accepted only by `oven new`, and `--name`, `--version` and `--detect` only by `oven init`.

The project name is `--name`, otherwise `NAME` on `oven new`, otherwise the directory's name, lowercased, with each space written as `_`. A name that is not a valid Loaf name is refused with exit `1`, identifying the name and validation reason. `--version VERSION`, `0.1.0` by default, must be a SemVer version.

Both write the same starter project: `loaf.toml`, `src/main.incn`, `src/greetings.incn`, `tests/test_main.incn`, `README.md` and a `.gitignore` that ignores `target/`. The manifest's `[project]` table has `name`, `version`, `description`, `authors` (`--author`, as a one-element array) and `license` when given, `readme = "README.md"` and `requires-incan` for the running toolchain's minor line, at least the running version and below the next minor release, such as `>=0.0.0-dev.0, <0.1.0` on a `0.0.0-dev.0` toolchain. `[project.scripts]` maps `main` to `src/main.incn`.

Without `--force`, `oven new` refuses a directory that exists and is not empty, and `oven init` refuses a directory that has a `loaf.toml`; both exit `1`. `oven init` writes the manifest and leaves every other starter file that already exists; with `--force` it overwrites them, except that `--detect` keeps an existing `src/main.incn`. When `src/main.incn` is kept, `src/greetings.incn` and `tests/test_main.incn` are not written. `oven new --force` overwrites the starter files in the existing directory.

Success prints the following and exits `0`:

```text
Created project 'NAME' at DIR

  loaf.toml              Project manifest
  src/main.incn          Entry point
  tests/test_main.incn   Starter test

Run it:     incan run src/main.incn
Test it:    incan test tests/test_main.incn
Release it: incan build src/main.incn --profile release
```

An unknown option, a missing option value or an extra operand exits `2`. A refusal exits `1`.

## `oven version`

Without arguments, `oven version` prints the toolchain version, as `oven --version` does. With `BUMP` or `--set VERSION`, exactly one of them, it changes a member-local version or the shared workspace version:

| Selection | Manifest changed |
| --- | --- |
| `--project PATH` | `PATH/loaf.toml`; a directory without one is refused with exit `1` |
| `--member NAME_OR_PATH` or `-p NAME_OR_PATH` | The one workspace member the [member selection](#member-selection) selects |
| `--workspace` | Only `[workspace.project].version` in the workspace root; lists the members that inherit it |
| None, at a workspace root whose implicit scope is its default members or every member | The one member that scope selects |
| None, elsewhere | The nearest `loaf.toml` at or above the current directory; absence is refused with exit `1` |

A member-local selection of more than one member exits `1`.

A member-local operation requires a string SemVer version. A member that declares `version = { workspace = true }` refuses a member-local bump or `--set`, names the root manifest and directs the caller to `oven version --workspace BUMP` or `oven version --workspace --set V`. The workspace operation refuses `--member` and `--exclude`, checks member version declarations before writing, and leaves member manifests and locks unchanged. When the shared root value is absent, `--set V` creates it; a bump refuses and names `oven version --workspace --set V`. An existing shared value may change with no inheriting members. `major`, `minor` and `patch` increment that component and set the lower ones to `0`; they drop the prerelease identifiers unless `--keep-prerelease` is given. `alpha`, `beta`, `rc` and `dev` advance `CHANNEL.N` to `CHANNEL.N+1` when the version's prerelease is that channel with a number, and otherwise set the prerelease to `CHANNEL.1`, leaving the release components. A bump drops build metadata. `--set VERSION` writes `VERSION`, which must be a SemVer version. An existing selected TOML version value is replaced; an absent shared value is inserted into `[workspace.project]`. Every other authored byte of `loaf.toml` stays. `--dry-run` writes nothing.

The command prints `dry-run: true` first for a dry run, then `old version: OLD` (`(absent)` when introducing the shared value), `new version: NEW`, `modified files:` and the manifest's path indented by two spaces, and exits `0`. A workspace operation appends `inheriting members:` and one `  NAME: MANIFEST` line per opting member, in workspace member order, including for a dry run. An unknown bump, a bump given with `--set`, neither of them, an unknown option and a missing option value exit `2`. A refusal exits `1`. `incan version` with arguments exits `2` naming `oven version`.

## `oven workspace inspect`

Reports the workspace at or above the current directory and the members a [member selection](#member-selection) selects. The text report is `Workspace: ROOT`, `Manifest: PATH`, `Selected scope (ORIGIN)`, one `  - NAME (ROOT)` line per selected member with its absolute root, and `Canonical lock: ROOT/oven.lock`; when a member other than the root project has an `oven.lock` of its own, `Stale member-local locks:` follows, with one `  - PATH` line per such lock: the workspace root holds the one lock. `--format json` prints an object with `schema_version` `1`, `workspace` (`root`, `manifest_path`), `members`, `default_members`, `exclusions` (the declared `exclude`), `invocation` (`current_dir`), `selected_scope` (`origin` and its `members`, each `name` and absolute `root`), `lock`, `capabilities`, `warnings` and the root's shared tables `shared_dependencies`, `shared_environments`, `shared_policy` and `shared_sources` ([`[workspace]`](project_configuration.md#workspace)). Each entry of `members` has the resolved string `version`, `version_manifest_path` (the absolute member manifest for a literal version, or the owning workspace manifest for an inherited version), `name`, `path`, `root`, `manifest_path`, `is_root_member`, `effective_dependencies`, `workspace_environment_extends` and `capabilities`:

- `effective_dependencies` splits the member's `[dependencies]` as `shared_dependencies` does: `libraries` holds each local `path` entry as its `origin` and absolute `path`; `rust` holds each registry Loaf with `crate_name`, `default_features`, `features`, `loaf`, `optional`, `package`, `source`, `version`, `origin`, `member_features` and `workspace_features`; `rust_dev` is empty. `origin` is `workspace` for an entry inherited with `workspace = true`, whose fields and path come from the root's entry, and `member` otherwise. `features` is the union of the member's and the workspace's features.
- `workspace_environment_extends` maps each of the member's environments that extends a `[workspace.envs.NAME]` fragment to its `workspace:NAME` parents.
- `capabilities` is an empty array.

The other fields:

- `lock` has `canonical_path`, `exists` (whether it is a file), `stale_member_local_locks` (the path of each member-local lock) and `state`. `state` has `status` `missing`; `invalid`, with the reader's `error`; or `present`, with the lock's graph identity as `fingerprint`.
- `capabilities` is `status` `member_local_only` with its `reason`: capabilities apply to each member, not to the workspace.
- `warnings` holds an `unused_shared_dependency` warning for each `[workspace.dependencies]` entry no member inherits, in name order, local libraries first: `kind`, `dependency_kind` (`library` for a `path` entry, `rust` for a registry Loaf) and `name`.

Outside a workspace it exits `1`.

## `oven env`

Acts on the environments of the project at or above the current directory, or of `--project PATH`: the standard `dev`, `test`, `lint` and `docs`, then each one [`[envs.NAME]`](project_configuration.md#envsname) declares.

- `oven env list` prints each environment's name, one per line; `--format json` prints them as a JSON array of strings.
- `oven env show` prints one row per environment: its name, effective `requires-incan`, whether the active toolchain satisfies it, its `cwd` and its numbers of variables, scripts and dependencies. `--format json` prints an array with one object per environment, with `name`, `requires_incan`, `toolchain_status`, `cwd`, and the counts `env_vars`, `scripts` and `dependencies`.
- `oven env show ENV` prints the resolved environment: its overlay chain, effective `requires-incan`, the active toolchain and whether it satisfies the requirement, `cwd`, numbers of variables, scripts and dependencies, then each variable and script. `--format json` prints an object with `env`; `overlay_chain`, starting at `project`; `requires_incan`; `cwd` as an absolute path; `env_vars`; `scripts`, each an argument array; and `dependencies`, each declared entry by alias. `requires_incan` has `active_version`, `effective`, which is null when nothing constrains the toolchain, `layers`, each a `source` and `requirement`, and Boolean `satisfied`.
- `oven env run ENV SCRIPT [-- ARGS...]` runs the script with `ARGS` appended, in the environment's `cwd` with its variables set, and exits with the script's status; a script that a signal ended reports its signal on stderr and exits `128` plus the signal's number. It first requires the active toolchain to satisfy every `requires-incan` along the overlay chain. `--dry-run` prints the environment, requirement, `cwd`, variables and command instead of running it.

An unknown environment or script exits `1` before anything runs.

## `oven lock`

Resolves the root project at `PATH` and atomically publishes its generated [`oven.lock`](lock_file.md) when it changes. `PATH` defaults to the current directory. Success prints `locked NAME VERSION (MODE)` and exits `0`. A change in the toolchain build identity alone adds a `toolchain build identity (RECORDED -> ACTIVE)` line.

`--check` compares the recorded lock with the current resolution and toolchain build identity. A current lock prints `lock NAME VERSION (MODE) is current` and exits `0`. A missing lock exits `1` and tells you to run `oven lock`. A stale lock exits `1` and reports the first difference on stderr. A change in the toolchain build identity alone reports `toolchain build identity (RECORDED -> ACTIVE)`. The command leaves the existing file byte-for-byte unchanged and leaves a missing file absent.

On success, lines for admitted local Loaves precede the summary. Each untested lower bound adds an `untested lower bound: LOAF BOUND is not published; locked VERSION` line after the summary and any build identity line. A requirement's lower bound is the version its `^`, `~`, `>=`, `=` or partial wildcard comparator names, with a missing minor or patch as `0`.

`--versions` accepts `lowest`, `lowest-direct` or `newest`. `lowest` selects the lowest published version that satisfies a requirement and `newest` the highest. `lowest-direct` selects the lowest for a requirement the root project declares and the highest for one only a path dependency declares. Without the option, an existing lock keeps its recorded mode, under any toolchain; without a lock, the mode is `lowest`. An exact producer recorded in the lock is kept when it satisfies the request, preferring the consumer's profile among compatible recorded entries and enforcing the release target-domain profile requirement. Otherwise, a qualifying entry already pinned in the unit's selection takes precedence over version-mode selection: it is an installed producer the unit links or part of the closure of a root already selected in that request. Only an unbound request applies the version mode before the remaining producer and profile tie-breaks.

A project with a registry requirement that no version the toolchain supplies satisfies is locked from the signed index of a [registered registry](#storage-policy), over HTTPS, as `oven add` selects it. The lock then records each registry Loaf's source with the origin `registry`, its registry's identity, revision and archive digest. When the toolchain's compiled Loaves satisfy every requirement, `oven lock` records those and drops registry sources an earlier lock recorded.

This command is available only as `oven lock`. `incan lock` is an unknown command.

## `oven add`

Adds one registry dependency to the `[dependencies]` table of the root project at or above `--project PATH`, which defaults to the current directory, then locks the project as `oven lock` does. `NAME` is a full Loaf name, `SCOPE/NAME`. A name with a capital letter is refused, not folded. Several Loaves can share a short name, so a name without a scope is never guessed. When standard input and standard error are both terminals and the toolchain's registry publishes full names that end in it, `oven add` prints each of them, numbered, on standard error, asks `Which one? Its number or full name: `, and reads one line: a listed number or full name is the `NAME` it adds, and any other answer, an empty one included, adds nothing and exits `1` with the full names. Otherwise a name without a scope is refused with every published full name that ends in it.

The requirement is `--version REQUIREMENT`, or else the newest version the registry publishes, spelled in full. The registry is the toolchain's own set of compiled Loaves when it supplies a version that every registry requirement of the project admits, the new one included; otherwise it is the first [registered registry](#storage-policy), in alias order, whose signed index publishes all of them; a project with a lock from a registry stays with that one, and is refused while that registry is not registered. A project's registry dependencies come from one registry: when none has them all, the command is refused with what each lacks, and a registration that cannot be read ends the command. The first lock made from a registry names it. A project already locked from the toolchain's Loaves keeps each version when it moves to a registry: the version, the registry and the archive must match a signed index entry, and otherwise the command is refused with the Loaf's name. Without a registration, no registry is contacted. A name without a scope is completed from the toolchain's own Loaves only. The key is `--key KEY`, or else the name's last part with `-` as `_`. A key the table already has is refused. When that key names the same Loaf, the refusal names `oven update`; when it names another Loaf, it names `--key`.

One line, `KEY = { loaf = "NAME", version = "REQUIREMENT" }`, is written after the table's last entry. A manifest without the table gains it at its end. Nothing else in `loaf.toml` changes. Success prints `added NAME, version = "REQUIREMENT"`, then the lock's report, and exits `0`. When the lock is refused, `loaf.toml` is restored to its exact text, and the command exits `1` with the lock's reason.

`oven add` is the shorthand of `oven dependency add`: the two spellings take the same operands and options and perform the same operation. It runs only on a toolchain the project's `requires-incan` admits. Neither spelling is available on `incan`.

## `oven dependency`

`oven dependency add NAME [--version REQUIREMENT] [--key KEY] [--project PATH]` is [`oven add`](#oven-add).

`oven dependency list [--project PATH]` prints one line per entry of the `[dependencies]` table of the root project at or above `PATH`, which defaults to the current directory, in key order. A registry entry prints `KEY: NAME REQUIREMENT`. A local entry prints `KEY: path DIR`, or `KEY: NAME, path DIR` when it names a Loaf. A project without entries prints `no dependencies`. It reads only `loaf.toml` and exits `0`.

`oven dependency remove NAME [--project PATH]` removes every `[dependencies]` entry whose `loaf` is `NAME`, then locks the project as `oven lock` does. `NAME` is a full Loaf name. A name with a capital letter is refused, and a name without a scope is refused with the project's dependencies that end in it. A name no entry has is refused. An inline entry loses its one line, and a `[dependencies.KEY]` table loses its header and its lines up to the next table. Nothing else in `loaf.toml` changes. Success prints one `removed KEY: NAME REQUIREMENT` line per entry, then the lock's report, and exits `0`. When the lock is refused, `loaf.toml` is restored to its exact text, and the command exits `1` with the lock's reason.

`oven dependency` without a subcommand, or with one other than `add`, `list` and `remove`, exits `2`. Each subcommand runs only on a toolchain the project's `requires-incan` admits.

## `oven update`

Raises registry requirements in the `[dependencies]` table of the root project at or above `--project PATH`, which defaults to the current directory, then locks the project as `oven lock` does. With `NAME`, a full Loaf name, only the entries naming that Loaf are raised; without it, every registry entry is. A name with a capital letter is refused, and a name without a scope is refused with the project's registry dependencies that end in it.

A requirement is raised only when it has exactly one `^`, `~` or `>=` comparator; a bare version is `^`. That comparator's version becomes the newest published version the requirement already admits, so a raise never crosses an incompatible release. In a project whose dependencies come from a registered registry, an update declines a newer version that another repository published than the locked one, `untrusted publisher OWNER/REPOSITORY`, or that has no signed build facts for a profile the locked version has them for with this toolchain and target, `wrong profile`. With `NAME`, the versions of every Loaf it links are held to the same rule, and a version that only a declined one can satisfy is declined with it. When the registry's index does not list the locked version, every other version is declined. The newest declined version is reported with its reason and the version to write in `loaf.toml` to take it anyway. A yanked version is never raised to, and an update gives up a locked one. The operator stays, and so does the upper bound: a raise that would lower it, such as `~1` to `~1.4.2`, is not made. Only the requirement's quoted value changes. Every other line of `loaf.toml` stays, and the lock keeps every other locked version.

`oven update` also moves the pins of Git dependencies, which `loaf.toml` does not record. With `NAME` naming a Git dependency of the root project by its key, only that dependency's tag or branch resolves again; without `NAME`, every Git dependency's does. The lock records the commit it names now, and `loaf.toml` is not changed.

`oven update` also admits again the local Loaves that the project builds from [admitted copies](project_configuration.md#dependencies): path dependencies outside the root project's workspace, and theirs in turn. With `NAME` naming such a Loaf by the `name` in its manifest, only that Loaf is admitted again from its directory; without `NAME`, every one is. The lock records the digest of the new copy, and `loaf.toml` is not changed. `oven update` also moves the lock off a registry version that a signed revocation [excludes](lock_file.md): with `NAME`, that Loaf's locked version and the versions it links; without `NAME`, every one. `loaf.toml` changes only when the requirement is raised. When every version a requirement of the project admits is refused, the command is refused with the reason, and says to change the requirement or remove the dependency in `loaf.toml` and run `oven update` again.

A `NAME` is taken as a Git dependency's key first, then as a local Loaf's name, then as a registry Loaf's name.

Success prints one `NAME OLD → NEW` line per raised requirement, one `NAME REQUIREMENT: kept, REASON` line per requirement it can't raise, one `NAME REQUIREMENT: not raised further, REASON` line per raised one with a newer refused version, or `nothing to raise`, one `NAME: locked OLD → NEW` or `NAME OLD: no longer locked` line per Loaf from a registered registry whose locked version changed, with the withdrawal that moved it, one `NAME: REPOSITORY KIND REVISION resolved again` line per moved Git pin, and one `NAME: admitted again from PATH` line per local Loaf. The lock's report follows, except when `NAME` names a registry Loaf, no requirement was raised and the project has no lock: then nothing is written or locked. The command then exits `0`. When the lock is refused, `loaf.toml` is restored to its exact text, and the command exits `1` with the lock's reason.

It runs only on a toolchain the project's `requires-incan` admits. This command is available only as `oven update`.

## `oven compile-closure`

`oven compile-closure LOCK... --profile debug|release --sources DIR --index DIR --out DIR` compiles the registry Loaves the locks name, from their source archives, into a registry closure. Each registry lock entry records the Loaf name and version, registry identity, revision and issued source archive checksum. An adopted entry records `adopted = true` and its adopted revision, from 1; an authored version, which has no adopted revision, is recorded at revision 0 without `adopted`. An entry whose revision and `adopted` disagree is refused. An authored version is selected only when the registry's signed event feed (`audit/v2/`) verifies in the index, the statements beside its index file (`index/SCOPE/NAME.statement`) and beside its manifest (`SCOPE/NAME/VERSION/loaf.toml.statement`) cover those files, and its line records its publisher's workflow identity, `https://github.com/OWNER/REPOSITORY/.github/workflows/FILE@REF`. Neither that publisher nor the archive may be revoked, and a publisher or archive revocation that is not in its canonical form is refused as malformed. `--index` is a registry index checkout whose `keys/root` contains exactly one typed `RegistryRoot` record: `registry` is the bare registry identity, and `root` is its algorithm-prefixed base64 SubjectPublicKeyInfo public key. The typed index record and manifest for each Loaf version must agree with the lock. `--sources` holds the archives as `blobs/sha256/<hex>.tar`. An archive is admitted only when its bytes have the lock's digest and form a canonical source Loaf archive: an uncompressed tar whose entries are sorted by path, with modes 0644 or 0755 and zeroed times and owners.

Each compiled registry entry carries its library's compiler record set and original producer publications beside its native library, graph and portable inputs. Missing or mismatched compiler companions are refused with `OVEN-CLOSURE-COMPANION`, naming the entry and requiring a complete producer publication. A successful closure preserves the original compiler-record bytes and payload digests.

Target-domain units are always compiled in the `release` profile, including when `--profile debug` is requested. Host-domain units use the host producer policy. The command writes `--out`, which must not exist, holding the typed closure record `closure.comic` and an `entries/` directory. Every unit names the identity this Oven computed, its payload digest, the lock's registry, revision and archive checksum, its profile and features, and the entries it links. On success it prints `compiled N units into DIR; refused M` and exits `0`. A missing or mislabeled archive, a lock whose dependency graph differs from the one the manifests resolve, and two locks that bind one Loaf version to different revisions are refused before `--out` is written.

A Loaf whose build fact for the selected binding has `[[rust.facts.link]]` records has its C objects compiled by the declared compiler from an owner named in `INCAN_OVEN_LINK_OWNERS`. The owner's inventory must have the recorded identity and its compiler the recorded digest. A fact none of the listed owners proves is compiled with the owner `INCAN_OVEN_LINK_OWNER_SUBSTITUTE` names, when it is set, and refused otherwise. When the registry recorded the binding's fact under several owners, the one a listed owner proves is used; the command is refused when none or more than one is proven, and a substitute does not decide between them. For each native library it produces the command prints `native link LOAF VERSION LIBRARY: recorded owner IDENTITY`, or `substitute owner IDENTITY, recorded owner IDENTITY`, and the unit's record names the same owners in `native_owners`. Oven writes the static archive in process and links it into the Loaf's library. A link fact in a local project's manifest is refused.

## `oven trust`

`oven trust list` lists the effective compile-time trust entries and each entry's source. `oven trust add KIND VALUE` and `oven trust remove KIND VALUE` update the user's `config.toml` atomically, where `KIND` is `publisher`, `loaf`, `project`, `repository` or `commit`. A publisher value is one package scope; `crates-io` is an adopted scope and accepts only individual Loaf entries. A project value is stored as an absolute project root. A project manifest, workspace or lock file cannot add trust. Registry sources, like installed registry units, have no project root for trust matching: even a project entry above the Bakery does not cover them. Direct coverage requires a Loaf or applicable publisher entry.

A [Git dependency](project_configuration.md#dependencies) has no registry publisher, so publisher, Loaf and project entries do not cover it. `oven trust add repository URL` covers every commit a lock pins from that repository, and `oven trust add commit URL COMMIT` covers that full commit id alone: a lock that moves to another commit leaves the entry behind, and the code is untrusted until an entry covers the new commit. The URL is stored as a Git dependency's lock entry spells it, without a trailing slash. `config.toml` records them under `[trust]` as `repositories = ["URL"]` and `commits = [{ git = "URL", rev = "COMMIT" }]`, and `oven trust list` prints them as `repository URL` and `commit URL COMMIT`. A stop for untrusted compile-time code from a Git dependency offers both entries.

The installed toolchain may carry default publisher entries; a release toolchain carries `incan` and `encero-systems`. They apply only while neither the user's nor the organization's `config.toml` has a `publishers` key in `[trust]`; that key, even an empty array, replaces them. They are listed as `toolchain VERSION` entries and are removable like other entries. A publisher entry in 0.6 matches the scope name; binding it to the registry-recorded publisher identity requires signed scope-claim records.

Trust controls only whether unattended preparation and the language server may run compile-time code. It does not select or widen that code's execution mode. Explicit `run`, `build` and `test` requests execute as documented for those commands.

## `oven publish`

Prepares the source Loaf of the root project at or above `PATH`, which defaults to the current directory, checks that its packed bytes build on their own, and hands it to a local registry mirror. The command prints the name, version and archive digest before any hand-off.

The project's name must be `SCOPE/NAME` with a SemVer version. A bare name, an adoption scope (`crates-io`, `c`) and the standard library's `std` scope are refused before any work. Whether a publisher may use any other scope, `incan` and `oven` included, is the registry's decision, from the trusted publishers it recorded for that scope. A path or Git dependency is refused, and so is an archive without a license file and a README (see [Source Loaves](project_configuration.md#publication)). The project's lock must exist and be current: a missing or stale lock is refused with the words `oven lock --check` uses, and the command never writes it.

The archive holds exactly the files copy admission selects for the Loaf, with its closure lock. The verification build uses only the packed archive's files and closure, and does not receive `ACTIONS_ID_TOKEN_REQUEST_URL` or `ACTIONS_ID_TOKEN_REQUEST_TOKEN`. A file the build reads that the archive lacks is refused, naming the file, the Loaf and the required input declaration; any other failure is refused with the build's output. When the Loaf has an Incan library, the library's executable representation, `STEM.incnbody`, is added to the archive. The command prints `prepared NAME VERSION`, then the archive's path, digest, byte count, facets, member count, its executable representation member or `none`, the number of compiled units, the hand-off's path and, on a line that starts with `attest:`, the files the publishing workflow attests.

The release assets are written to `SCOPE/NAME/VERSION/` below `--output DIR`, by default the project's `target/publication/`:

| File | Contents |
| --- | --- |
| `NAME-VERSION.tar` | The source Loaf. |
| `NAME-VERSION-UNIT.loaf` | With `--closure`, one archive for each compiled unit of the version, where `UNIT` is the hexadecimal unit identity: `artifact.comic`, the library as `payload`, and the unit's other files under `artifacts/`. |
| `closure.comic` | With `--closure`, the closure record that lists the units. |
| `publication.comic` | One `PublicationHandoff` record: the package, the version, and the name and `sha256:` digest of each file above. |

The publishing workflow attests every file `publication.comic` names, `closure.comic` included. `publication.comic` itself is not attested. The closure's record of a unit equals the `artifact.comic` in that unit's archive; a closure that differs is refused.

An asset name holds letters, digits, `.`, `_` and `-`, and starts with a letter or digit. A `+` in `VERSION` is written `_` in an asset name; the folder and the `PublicationHandoff` record keep the version. A folder whose `publication.comic` is of another version is refused. A later run removes the earlier `publication.comic`, the files it names, and files with exactly the names above that no `publication.comic` names. Another file whose name starts with `NAME-VERSION` or ends in `.loaf` or `.tar` is refused before anything is removed; every other file stays. A `publication.comic` that does not read is refused. Every compiled unit is checked before the folder changes.

`--closure DIR` names a folder [`oven compile-closure`](#oven-compile-closure) wrote. A closure without a unit of the version, one that refused the version, and a unit compiled from a source Loaf with another digest are refused. Units of other Loaves in the closure are not released, but `closure.comic` names those Loaves and the ones it refused; the command lists them on a line that starts with `closure.comic also names:`. `--closure` does not take `--mirror`.

`--mirror DIR` names a registry index checkout, with a typed `keys/root` and the typed sparse index `oven compile-closure` reads. A version its index already holds is refused before the build. The archive is placed at `blobs/sha256/HEX.tar`, and the command prints `handed to the mirror DIR: PATH`. The index line, the rendered manifest and the `publish` event are the registry's to write.

Without `--mirror`, the command is a dry run unless the publishing workflow's OpenID Connect identity is available (`ACTIONS_ID_TOKEN_REQUEST_URL` and `ACTIONS_ID_TOKEN_REQUEST_TOKEN`). A dry run prints `dry run: nothing was sent` and what would be sent, and exits `0`; `--dry-run` asks for one explicitly and does not take `--mirror`. With the identity and neither option, the command exits `1` before any work: this toolchain sends nothing to a hosted registry itself, and makes no signature. See [Prepare a Loaf for publication](../how-to/dependencies.md#prepare-a-loaf-for-publication) for workflow steps. A refusal exits `1`; a command line that does not parse exits `2`.

## `oven yank`

Writes the publisher's request to withdraw `NAME` `VERSION` from new resolutions, with `--reason TEXT`, which is required. The request is the registry contract's `YankRequest` record, one COMIC document. It is written as `NAME-VERSION.yank.comic` to `SCOPE/NAME/yank/VERSION/` below `--output DIR`, by default the current directory, beside a `publication.comic` that names it and nothing else; the command prints both paths, the request's digest and the `attest:` line, which names the request. The name follows `oven publish`'s rules and the version must be exact SemVer. A lock that already pins a yanked version keeps it; a new resolution skips it and refuses the yanked version.

`--mirror DIR` refuses a version the mirror's index does not hold or already shows as yanked, and places the request at `content/sha256/HEX`, where the registry keeps it. The registry records the signed yank event and projects `yanked` into the index line. Without `--mirror`, the identity and dry-run rules of `oven publish` apply.

## `oven audit`

Checks every package in the lock of the root project at or above `--project PATH`, which defaults to the current directory, against the registries that issued it. It reads `oven.lock` and changes neither it nor `loaf.toml`. A project without a lock is refused and told to run `oven lock`; online, the feeds are fetched first.

The registries are those the locked packages come from: the one a package records, or the toolchain's own registry for a Loaf the toolchain compiled. A lock without a registry package is audited against the toolchain's own. Online, every registration with `checkpoint-max-age` is read as well, which renews its feed. Each is read from the endpoints of its [registration](#storage-policy); the toolchain's own registry needs none, and is read from `https://loaves.pub` under the root key identity the toolchain pins. Oven fetches and verifies each registry's signed feed, keeps it in the home, and reads the signed index page of each locked package. A registry that cannot be read is an error, never a clean result. What the home learns here also applies to every later command.

| State | Meaning | Fails the audit |
| --- | --- | --- |
| `revoked` | A build refuses the package: a signed revocation names its source archive, its compiled unit or its publisher, or it links such a package. For a package the toolchain compiled from the crates.io archive, this includes the registry archives adopted from that archive. | Always |
| `vulnerable` | A signed advisory that has not been withdrawn names this version. | Always |
| `yanked` | The publisher withdrew this version from new resolutions. | With `--deny yanked` |
| `unknown` | The package names a registry that is neither registered nor pinned by the toolchain, or its registry's signed index has no entry for this version. | With `--deny unknown` |

`--offline` fetches nothing and uses the feeds this home has already verified. It does not check yanked versions. Of revoked publishers it checks those of the packages that the installed toolchain records, and it says so. A registry this home has never read, or whose feed is older than its `checkpoint-max-age`, is an error.

Each finding prints as `NAME VERSION: STATE: REASON`, a vulnerable one as `NAME VERSION: vulnerable (ADVISORY): REASON`. Each locked package then has a line with the registry and the checkpoint it was checked at, or why it was not checked: a path or Git dependency comes from no registry. The command exits `0` when no finding fails the audit and `1` otherwise. This command is available only as `oven audit`.

## `oven fetch`

`oven fetch [PATH] [--offline]` prepares every registry source named by the lock of the root project at or above `PATH`, which defaults to the current directory. It requires an existing `oven.lock` with a valid graph identity, selects no versions, and writes neither the lock nor the manifest. Each prepared source prints `source ready: NAME VERSION CHECKSUM`. Success exits `0`, including when the lock names no registry sources. An unknown option or a second path exits `2`. The command is available only as `oven fetch`.

Without `--offline`, a missing source is fetched from an operator-registered endpoint whose pinned registry identity matches the lock. The selected signed row must match the locked name, version, revision and archive digest. An admitted source is reused without an index or archive transfer. `--offline`, false by default, refuses a source absent from the selected Bakery. A missing project or lock, an absent offline source, or a refused source admission exits `1` with `INCAN-C0005`, the relevant path or Loaf identity and a recovery command.

The archive digest is checked before its contents are read. A noncanonical archive, a link, an escaping or unselected member, and a manifest name or version that differs from the lock are refused with `INCAN-C0005` and the locked Loaf's name. Retained artifact and publisher revocations refuse an admitted source too. An operator's explicit checkpoint age bound applies to retained trust; advisory findings are reported without refusing the source.

## `oven run`

`PATH` names an Incan entry source or a directory. A directory, or no `PATH`, selects the Loaf at or above it, whose program is selected as for [`oven build`](#oven-build); outside a Loaf the command exits `1`. On `incan run`, `-c CODE` or `--command CODE` runs `CODE`, a whole module, as direct source, as `--direct` runs a file; when `CODE` does not contain `def main`, the module also gets a `main` that does nothing. `oven run` refuses it. Arguments after `--` are passed to the program. `--report json` prints the run's [authority report](run_time_authority.md#run-report) on stdout once the program has ended, with the program's stdout on stderr; `--report-output PATH` writes it to `PATH` instead. `test` takes the same two options. `--argv0 TEXT` sets the program's argument zero. Repeatable `--program-entry PATH` adds program entries. The compiled program inherits stdin, stdout and stderr; its exit status is the command's exit status. When a signal ends the program, the command reports the signal on stderr and exits `128` plus its number. A direct-source run whose process becomes the program ends by that signal itself.

An uncaught bounds failure on a list read prints the `IndexError` message and the authored `path:line:column` when that location is available.

The profile must be `debug` or `release`. Build and run select the same compiled unit. `--engine-report` retains a [work report](#oven-inspect-run-id-proofs) and prints one JSON line before any program output. Without that flag, proof reporting adds no console output. [Unit reuse](../explanation/generated_build_storage.md#unit-reuse) explains the compilation behavior.

## `oven check`

Checks the source at `PATH` without producing an executable. A directory, or no `PATH`, selects the Loaf at or above it and checks the entry [`oven build`](#oven-build) selects for it; a Loaf without an Incan entry is refused. `--format` accepts `text` (default) or `json`. Successful checks exit zero; errors exit nonzero. A successful check determines the type of every value expression and binding. If the check has no other error, it refuses an unresolved value where the missing type originates (`INCAN-T0139`). Unexpanded vocabulary blocks and embedded fragments are exempt from `INCAN-T0139`.

The JSON report has `schema_version: 2`, Boolean `ok`, and a `diagnostics` array. Diagnostic entries carry `code`, `severity`, `phase`, `origin`, `message`, `primary_span`, `notes`, `hints` and `explain`, with additional related or comparison fields when applicable. `explain` is always the string `incan explain CODE`, with the diagnostic's code. Message wording is not stable. A span carries its source file and positions, including byte offsets.

Diagnostics from a Loaf's authored Rust facet retain Rust codes such as `E0425`, their source locations, severity and notes, with `explain` set to `incan explain E0425` for that code; a Rust diagnostic without a native code uses `INCAN-R0001`.

`--engine-report` retains and prints the request's [work report](#oven-inspect-run-id-proofs). With an editor buffer, the report is the response's `work` field.

`PATH` selects a unit as [`run`](#oven-run) does, and the check writes no lock. Checking produces no executable. An editor check uses its open buffers; a save builds in the same editor view.

A project program declared in `[project.scripts]` must have a `main` entry; checking one without it is refused. A source file that is not a declared program is checked as a module. A conventional test module (`test_*.incn`, `*_test.incn` or `conftest.incn`) is checked with the project’s test dependencies; other modules use production dependencies.

## `oven lint`

Checks the Rust libraries of the Loaf at `PATH`, or of the Loaf at or above the current directory, with `clippy-driver` from the installed toolchain's pinned Rust toolchain; `incan lint` runs the same command. It first builds the Loaf's Rust graph as [`oven build`](#oven-build) does, then checks each local Rust library unit in that graph once, with the arguments the build compiled it with, emitting metadata only and adding the unit's Loaf's [`[rust.lints]`](project_configuration.md#rust) levels last. Nothing it writes is a build product, and it launches no Cargo. A Rust library the installed toolchain ships prebuilt whose sources in the graph differ from the ones it was built from is still checked from those sources, while the libraries that depend on it build against the prebuilt one; where [`oven build`](#oven-build) refuses that graph, `oven lint` does not. It prints each library's findings, then one line per library, `lint CRATE (PATH): N warnings, M errors`, then `lint: N findings`. It exits `0` when no library reported an error, and `1` when one did, naming the crates; a unit that does not compile fails the build step first. Without clippy in the pinned Rust toolchain it exits `1` and names the two steps that add it: `rustup component add --toolchain 1.98.0 clippy`, then installing the toolchain again with [`incan toolchain install`](#incan-toolchain-pack-install-and-verify), as specified by [Install and run](../how-to/install_and_run.md#install-a-toolchain-archive).

## `incan explain`

`CODE` names a stable diagnostic in the installed compiler's catalog, matched without regard to ASCII case. The command prints its title, severity, phase, summary, explanation, examples, common causes, fixes and documentation link when present, then exits `0`. An unknown code exits `1` and names the three nearest catalog codes. Missing or extra operands, unknown options and a `--format` other than `text` or `json` exit `2`. No project is required.

Rust error codes such as `E0425`, matched without regard to ASCII case, return the installed Rust compiler's explanation in either format, with phase `rustc`, severity `error` and empty optional catalog lists; unknown Rust codes exit `1`.

`--format json` prints the same entry as one JSON object with `schema_version` `1`, Boolean `found` `true` and `entry`: `code`, `title`, `severity`, `phase`, `summary`, `explanation`, the string arrays `examples`, `common_causes` and `fixes`, and `docs_url`, a string or null. For an unknown code it prints `schema_version` `1`, `found` `false`, `code` as given and `close_matches`, the nearest catalog codes, and exits `1`.

| Callable diagnostic | Condition |
| --- | --- |
| `INCAN-T0001` | A supplied callable fails a parameter, result, or receiver requirement of the requested signature. |
| `INCAN-T0106` | `Fn`, `FnMut`, or `FnOnce` bounds a type parameter of a nominal declaration or type alias. |
| `INCAN-T0146` | A removed callable trait name or an invalid `Callable` argument list was written. |
| `INCAN-T0147` | A callable value annotation uses a bare arrow signature. |
| `INCAN-T0148` | A closure that captures a value that is not `Send` (or `Sync` for a shared view) is stored as a callable. |

| Capability diagnostic | Condition |
| --- | --- |
| `INCAN-T0157` | A capability declaration outside the compiler's bundled `std.runtime` source claims the reserved `host.*` namespace. Package-defined capabilities belong under their own package namespace; bundled host capabilities can be named in `requires`. Requiring a host capability does not grant its authority. |

### Preview dict diagnostic

`incan explain INCAN-T0152` describes the `map_entry` hint for a dict presence test followed by an insert or index of the same key. The corresponding single-call forms are `table.setdefault(key, default)` for test-then-insert and `match table.get(key)` for test-then-index. This preview hint is not emitted by `incan check` or `oven lint`.

## `oven test`

`PATH` names a source file containing test functions, a Loaf directory or another directory; without `PATH` it is the current directory. For a Loaf directory, the command runs the Loaf's Rust facet tests when it declares a Rust facet, then every test module below its source root and its `tests` directory; a Loaf with neither is refused. For another directory, it runs every test module below it and prints `No tests collected` when there is none. A test module is a `test_*.incn` or `*_test.incn` file; hidden directories, `target` directories and nested Loaves are not searched. The command compiles the collected tests and executes each in its own process on every invocation; the tests of a file that uses a module- or session-scoped fixture run in one process for that file. A test process starts in the root of the project its file belongs to, a Rust facet test in its Loaf's root, so a relative path in a test names the same file wherever the command runs; a test file that belongs to no project starts in the current directory. The compiled tests of each source file have separate generated locations under the project's `target/`, so invocations for different files of one project can run at once. Their internal folder and executable names may change. Each test prints one line: `FILE::TEST` followed by `PASSED`, `FAILED`, `SKIPPED (REASON)`, `XFAIL (REASON)` or `XPASS (REASON)`, where `FILE` is the source file's name. A test that a signal ended is `FAILED (ended by signal N (NAME))`. A failed test's output follows on stderr. A compilation error, a failing test, a test that exceeds `--timeout` or an `XPASS` returns nonzero. Every module is compiled before any test runs.

Runner options select, order and report the collected tests. Each option that takes a value also accepts `--OPTION=VALUE`.

| Option | Value and default | Contract |
| --- | --- | --- |
| `--rust-only` | Boolean, false | Runs only Rust facet tests. Requires a Loaf directory with a Rust facet. |
| `--list` | Boolean, false | Prints each selected test as `MODULE::TEST`, `MODULE` relative to the selected directory, and runs none. |
| `-k EXPR` | Expression, empty | Selects tests for which the expression holds; a term holds when `MODULE::TEST` contains it, ignoring case. A test module whose top-level functions give no test the expression can select is not compiled, so its compilation errors are not reported. |
| `-m`, `--markers EXPR` | Expression, empty | Selects tests whose markers satisfy the expression: `skip`, `xfail`, `slow` and each `@mark` name. |
| `--strict-markers` | Boolean, false | Refuses a run in which a test carries a `@mark` name its module does not register in `TEST_MARKERS`. |
| `--slow` | Boolean, false | Includes tests marked `@slow`, which are otherwise not selected. |
| `-x`, `--exitfirst` | Boolean, false | Starts no test after the first failure. |
| `--fail-on-empty` | Boolean, false | Returns nonzero when no test is selected. |
| `--run-xfail` | Boolean, false | Runs `@xfail` tests as ordinary tests. |
| `--shuffle` | Boolean, false | Runs the selected tests in a random order and prints `shuffle seed: N`. |
| `--seed N` | Integer, from the clock | Fixes the `--shuffle` order. Requires `--shuffle`. |
| `-j`, `--jobs N` | Positive integer, `1` | Runs at most `N` tests at once. Outcomes print in selection order. |
| `--timeout DURATION` | `250ms`, `5s`, `2m` or seconds, none | Stops a test that runs longer and reports it as `FAILED (timed out after Nms)`. |
| `--durations N` | Integer, `0` | Prints the `N` slowest tests after the run. |
| `--nocapture` | Boolean, false | Prints what passing tests print. |
| `-v`, `--verbose` | Boolean, false | Prints `collected N test(s)` before the run and a summary line after it. |
| `--format console\|json` | `console` | `json` prints one `incan.test.v1` record per test, naming its module relative to the working directory, and a final summary record instead of console lines. A parametrized case's record also carries `parameters`, its argument values as strings. |
| `--junit PATH` | Path, none | Writes a JUnit XML report whose class names are modules relative to the working directory. Skipped tests and expected failures are skipped cases. |
| `--feature NAME` | Name, repeatable | Enables a testing feature that `std.testing.feature(NAME)` observes during collection. A testing feature is no package feature: it needs no `[features]` entry, and the project's own modules beside its tests are built without it. With or without a testing feature, the command prepares each test module itself, and an [engine](#engine-resources) prepares only the project library that test modules link. |

An expression combines terms with `and`, `or`, `not` and parentheses. With no test selected, the command prints `No tests collected`, also with `--list`, or only the summary record with `--format json`. Marker selection and `--strict-markers` require a compiler that reports test markers; another compiler's report is refused.

Collected test functions return `None` or `Result[None, E]`, and each of their parameters names a fixture or a `@parametrize` argument (see [`std.testing`](../../language/reference/stdlib/testing.md#fixtures-and-parametrization)). A result-returning test passes with `Ok(None)` and fails with `Err(error)`; `E` must satisfy the `Debug` trait bound. `@skip`, `@skipif`, `@xfail` and `@xfailif` set a test's outcome policy. `@slow` leaves a test out of a run without `--slow`, and `@mark(NAME)` gives it a marker that `-m` selects; a module registers its marker names in `TEST_MARKERS`. `@timeout(DURATION)` gives a test its own time limit in place of `--timeout`. Tests that share a `@resource(NAME)` never run at once, and a `@serial` test runs with no other test. `@test` is accepted and does not change execution.

## `oven build`

An explicit source file selects that unit. A directory, or no `PATH`, selects the Loaf at or above it. A `PATH` that names neither a file nor a directory is refused with exit `1`. For that Loaf, `lib.incn` in the project's source root selects a library; otherwise `main.incn` there selects a program. The source root is `[build] source-root`, otherwise `src` when present, otherwise the project directory. Other project directories select the Rust facet build.

A library source named `lib.incn` produces an rlib and checked library sidecars. Path dependency artifacts have generated locations under the consumer project's `target/`; their internal layout may change. `oven describe-unit PATH` reports the selected Loaf directories. A program's generated output location may change too; `oven describe-unit PATH --executable` reports its executable path. In a project whose `[project.scripts]` declares more than one program, each program but `main` is named after its own declaration instead, so no two programs of one project share an executable. `--substitute NAME=DIR` supplies local Rust dependency substitutions for a Rust-project build. `--program-entry` is accepted for Incan programs. `--argv0` is refused by builds. `OUTPUT_DIR`, after `PATH`, receives a copy of a program build's executable under the same name, replacing a file of that name; a library or Rust-project build refuses it. `--lib` is not accepted.

`--codegraph` also publishes a library's checked graph as an `.incngraph` file in its artifact directory, for inspection without its sources. It requires a build that selects a `lib.incn` library; any other build exits `2`.

`--source-identity` resolves the selected Loaf's project graph without compiling or writing `oven.lock`. It prints one JSON object with `rule` and `digest` strings. The digest covers the resolved project and dependency sources, registry package checksums, and the libraries supplied by the toolchain. Identical source selections give the same digest across directories. When `INCAN_STDLIB` names a checkout's standard Loaves, the question takes the supplied library sources from that checkout. Otherwise it reads the selected installation's source records. Missing compatible evidence exits `3` and names the Loaf on stderr. A refused project exits `1`. The option accepts the project path, profile, feature, substitution, and lock options.

`--report json` runs the same build and prints one JSON build report on stdout, or writes it to `--report-output PATH`. The build's own output goes to stderr, and the command exits with the build's status. The report has `schema_version` `1`, `command` `build`, `incan_version`, `path` (the given `PATH`, empty without one), `profile` (the `--profile` value, `debug` without one), `status` (`succeeded` or `failed`), `exit_code`, `artifacts`, each with `kind` (`executable` or `library`), `path` and, when the file exists, `size` and `sha256`, and `timings` with `total_milliseconds`. Without `PATH` the artifacts are those of the project at the working directory. A `--report` other than `json`, and `--report-output` without `--report json`, exit `2`.

Both `debug` and `release` require release-built target-domain registry units. Missing producers are baked from admitted source when available, once per complete producer identity; a reused producer does no native work. A requested `--engine-report` includes these bakes in `native_bakes` and `rust_unit_builds`. A missing producer without admitted source is refused with its unit, version, features, required producer profile and available profiles. So is one whose build fact links C objects, with its version, target, features and profile: only `compile-closure` compiles those, and a build needs the finished unit of a toolchain release. Host-domain units may reuse either producer profile. See [build profiles](project_configuration.md#build).

An active registry dependency pinned by the root lock can be built from its exact source archive, including its transitive dependencies and selected Incan, Rust and C facets. A compatible compiled toolchain unit remains eligible. The build selects no newer version. An admitted source requires no index or archive transfer; a missing source uses the [`oven fetch`](#oven-fetch) admission rules. `--offline` refuses a missing registry source with `INCAN-C0005`, its name and version, and the fetch remedy. `run` and `test` use the same source selection and offline policy.

`PATH` selects a unit as [`run`](#oven-run) does, with the same `--engine-report` behavior, and `OUTPUT_DIR` receives a fresh copy of the built program. A `PATH` without an Incan entry builds its Rust project against the installed registry. Build does not execute the selected program; program arguments and `--argv0` exit `2`.

## `oven describe-unit`

Writes the selected source's unit description, the typed unit record `incan.compiler-unit/5`, as COMIC text: the record's declarations, then its one value. Oven gives the compiler the same record as Crumb bytes; the compiler also reads this text. Execution-only options are refused. `--unattended` prevents preparation from running compile-time code unless user or organization trust covers its Loaf; the command writes `INCAN-T0134` to standard error when trust is missing and retains the code-free description on standard output. `--executable` writes only the path of the executable a build of the selected program writes, one line, instead of the description.

Every field is present. An optional field holds `None` when absent.

| Fields | Type | Contract |
| --- | --- | --- |
| `source`, `project_root`, `source_root` | Strings | Entry file, owning project directory and authored source directory. |
| `kind` | Enum | `program`, `library` or `test`. |
| `program_entries` | List of strings | Additional selected program-entry paths. |
| `test_batch`, `excluded_sources` | Lists of strings | Further test modules a test unit compiles beside its entry, and the test modules a project's shared library leaves out. |
| `project_library` | Optional string | The key a test unit binds its project's shared library under. |
| `program_checks`, `standalone_script` | Booleans | Whether a library is checked as its project's program is, and whether the unit is a standalone script. |
| `package`, `version`, `profile` | Strings | Package identity, package version and selected artifact profile. |
| `native_crate` | String | Native crate name of the selected unit. |
| `registry_id` | Optional string | The registry the unit's own package declares. |
| `checked_context`, `checked_products` | Optional strings | Checked semantic context and private callable-product directory. |
| `declared_features`, `active_features` | Lists of strings | Declared root features and the selected root features. |
| `loaves` | List of records | Each entry has string `key`, `name` and `dir`, Boolean `standard` and `toolchain_provided`, and optional string `source_root`, absent when authored source is unavailable. `toolchain_provided` says the toolchain supplies the facade rather than the project declaring a dependency. String `native_crate` names the Loaf’s library crate. Boolean `admitted_copy` says the unit reads the Loaf from a copy admitted from a local directory; a missing public module of such a Loaf is refused with `oven update NAME`, which admits the directory's newer files. |
| `rust_crates` | List of strings | Declared Rust crate aliases. |
| `contract_models`, `c_headers` | Lists of strings | Selected model-bundle paths and C header paths. |
| `cloves` | List of records | The Cloves the unit reaches, each with its compiled configurations. |
| `c_abi_target` | Optional record | The `[[interop.c.targets]]` entry `--interop-target` selects. |
| `vocab`, `vocab_entry` | Optional strings | Prepared vocabulary registration path and declared vocabulary entry path. |
| `vocabulary`, `vocab_desugarer` | Booleans | Whether vocabulary is active and whether this unit supplies its desugarer. |
| `vocab_admissions` | List of strings | Admitted vocabulary dependency keys. |
| `vocab_policy` | String | Vocabulary policy identity. |
| `covered_by` | List of records | Each entry has string `loaf`, a compile-time Loaf package identity, and string `authority`, the trust entry, installed-toolchain digest or `explicit-request` that authorized execution. Coverage through a published lock appends `through NAME's published lock`, where `NAME` is the directly covered Loaf whose exact identity, version and source digest pin authorized the selected package. |
| `not_prepared_loaves` | List of strings | Selected Loaf identities not prepared under the unattended trust policy. |
| `trust_stop` | String | Empty when preparation is complete; otherwise the stable `INCAN-T0134` stop also written to standard error. |
| `rust_admission_refusals` | List of records | Local Rust crates whose facts checked metadata may not read, each with string `crate`, enum `reason` (`missing` or `stale`), list `changed` of input-kind enums (`compiler`, `command`, `sources`, `artifacts` or `environment`) and list `linked` of linked artifact paths. |
| `externs` | List of records | Exact native bindings, each with string `name` and `path`. |
| `search`, `rust_abi` | Lists of strings | Additional native search directories and Rust ABI cache paths. |
| `search_index` | Optional string | The toolchain generation's search index path. The index is `incan.search-index/2` Crumb. The filename contains the SHA-256 of the file bytes. The compiler refuses indexes larger than 64 MiB or whose bytes do not match that digest. `search` lists directories beyond this index. |
| `graph_rust_demand` | Optional string | The selected Rust record set the compiler reads. |
| `toolchain_access` | Record | The rustc-internal access the Loaf declares: lists of strings `unstable_features`, `toolchain_components` and `sysroot_dependencies`. |

## `incan fmt`

Formats one or more files or directory trees, or the current directory without `PATH`, printing `Formatted: FILE` for each file it changes, then one summary for the whole invocation, `✓ N file(s) formatted, E error(s)`. `--check` leaves files unchanged and prints `Would reformat: FILE` for each file formatting would change; then it prints `N file(s) would be reformatted` to stderr and exits `1`, or prints `✓ N file(s) already formatted` and exits `0`. `FILE` is relative to the working directory when it is below it. `--diff` leaves files unchanged, prints each file formatting would change as `--- FILE`, `--- original` and `+++ formatted` followed by its removed lines as `-   N | TEXT` and added lines as `+   N | TEXT`, with each line's number in its own version, then `N file(s) need formatting`, and exits `1`; when no file would change it prints `✓ N file(s) already formatted` and exits `0`. `--` ends option parsing. Only `.incn` files are selected; hidden directories, `target`, `node_modules` and nested symbolic links are skipped. Explicitly named files retain their single-file selection. Directory-read errors and no discovered source files are errors. Files that cannot be formatted are reported; other selected files are still processed. Formatting changes layout only: a formatted file reads as the same program, with its comments and docstrings kept. A single-line string literal is written between double quotes: a single-quoted literal is respelled, with `\'` unescaped and a bare `"` escaped. Every other escape keeps its spelling, so `"\u{1b}"` stays an escape, and a triple-quoted literal is written verbatim. The [code style](../../language/reference/code_style.md) specifies formatting rules.

## `oven owner stop`

Stops every engine serving the selected Bakery, whatever toolchain generation started it. `INCAN_BAKERY` selects the Bakery for this invocation when set. An engine finishes the request it is serving before it exits. The command waits for the engines to exit and exits `1` when an engine still runs after 600 seconds. While it waits, it writes to standard error which engine it waits for and each request that engine is still finishing: its command, its requested path and profile, and whether its caller still waits for it, as in `waiting for engine 4242, which is finishing build /work/app (release) for a caller that has ended (waited 15 s)`. It writes that at once when the engine names a request and every 15 seconds after that; the failure after 600 seconds names the same. It withdraws the sockets of the compiler workers owned by the selected Bakery and by the Incan home. Those workers finish the requests they already hold and retire. On success the command prints `stopped N engine(s) and M compiler worker(s)`. An engine also retires on its own once it has served nothing for 600 seconds; one that `oven test` started retires as soon as nothing uses it.

## Engine resources

An engine selects its budget once, when it starts, from the host it runs on and the environment of the command that started it:

| Limit | Default | Lowered by |
| --- | --- | --- |
| CPU tokens | The CPUs the operating system allows the engine | `INCAN_JOBS` |
| Working memory | Three quarters of the host's usable memory, or of the deployment's memory limit when that is lower | `INCAN_WORKING_MEMORY_BYTES` |

Usable memory is `hw.memsize_usable` on macOS and `MemTotal` on Linux. The deployment's memory limit is the `memory.max` of the engine's cgroup v2 group on Linux. macOS publishes no deployment memory limit for a process, so the engine reports that limit as unavailable, with that reason, and assumes none. When the host does not report its CPUs or its memory, the matching variable is required; without it, the engine refuses each build with that reason.

Each workload reserves one CPU token and its last positive peak from a successful run. Without a recorded peak, a native workload reserves 2 GiB and runs exclusively, while a check reserves 256 MiB. Reservations are capped at the engine's working memory and released when the work completes, is refused, or its engine process ends. A build that does not fit waits; a build is always admitted while no other runs. On macOS the engine also reads the kernel's memory pressure: at a warning, new builds may reserve up to half the working memory, and at a critical level, or once the pressure cannot be read, a new build starts only while no other runs. With [`INCAN_ENGINE_TRACE`](#tracing) set, the engine records its budget and the pressure level, each new reason a build waits (`ordering`, `caller-backlog`, `settlement-slots`, `cpu-tokens`, `memory` or `memory-pressure`), and, for each finished build, its reservation beside the peak memory and the CPU time its processes used.

An engine runs its builds in settlement processes, one build at a time in each. A settlement process ends once it has been idle for 30 seconds, which means no build runs in it and no caller holds a result lease from it. Its exit returns the memory it kept, and a later build starts another. `INCAN_ENGINE_SETTLEMENT_IDLE_MILLIS`, read when the engine starts, sets that time in milliseconds, `0` for an end as soon as it is idle; a value that is not a whole number refuses the engine's start.

## `oven bakery gc`

Removes superseded manifests, index pages and record segments that no current view or live snapshot lease reaches. A leased old snapshot remains readable, including unopened values. Once collection expires an unleased historical view, a later attempt to lease that descriptor fails. Unreferenced unit and sealed-set payloads are removed unless a live preparation guard protects their digest. Staging is removed, with its reservation, only when its producer's claim is free: the claim its [reservation](#storage-admission) names or, for staging without one, the claim of the identity named in the directory, such as a unit or native compiler exchange. Staging whose producer is not known, or whose claim cannot be checked, remains retained. A project's registration holds the units its latest successful result of each unit uses, until a newer result of that unit replaces it or the project's directory is removed. A unit record that only a replaced registration or a removed project used leaves the store with the name entries that select it, so its payloads are removed in the same collection. A record that a current registration reaches, directly or through the records it reaches, stays however long ago it was registered; so does a record that no registration has named, such as one the installed toolchain supplied. A unit a running program was started from stays, with what it reaches, until the program and every program it started have exited: The execution lease ends with the last of those processes, whatever happens to the owner that made the executable. Its location is generated and may change. Collection also removes obsolete graph-export views from the home. Graph exports have generated store locations whose internal layout may change. Nothing expires by age: `--keep-days N` accepts one through six decimal digits, from `0` through `999999`, and does not change what collection keeps. Collection applies to the bakery the [storage policy](#storage-policy) selects. In the home's default location, collection then removes the store of each older [store generation](#store-generations) once every toolchain installed in the home is of this toolchain's generation and no engine still serves it, and prints one line for each store it removed or kept for an engine.

Each retained staging directory also has a line with its path, its bytes and the reason it stays. Success exits `0` and reports retained and expired unit counts, retired projects, cleared staging directories and their bytes, retained staging directories with their bytes and how many have a live or an ambiguous owner, and removed layout and payload files and their bytes. A collection checks each reachable index page against its digest, except a page the previous collection checked whose pack still has the file stamp recorded then: device, inode, size, mode, and modification and change times. A pack that changed since it was checked is hashed again. Damage found that way or in any other layout the collection reads, a corrupt live lease descriptor, an I/O failure, or continuous arrival of new snapshot leases returns nonzero. A collection does not look for damage on the storage medium that changes no file stamp. A deferred collection removes no layout files. Publication waits during collection; reads through registered snapshots remain available.

Each byte count sums the logical lengths of removed regular files in its category. The counts exclude replacement manifests, filesystem allocation and shared extents.


## `oven bakery verify`

Reads every record segment the bakery's current views reach, every unit record and every byte of every payload file in the selected bakery. A segment whose bytes do not match its named digest is reported by its path. A damaged record is named. A payload file that does not match its committed digest is reported by its canonical object path. Each damaged object is reported once. Verification also reads every extracted Git tree and admitted local source copy and recomputes its canonical source archive digest. A changed tree, missing or unreadable source record, unreadable source file, link or nonregular source member is reported with the placed directory, the recorded digest (or `unavailable` when its record cannot supply one), and `oven bakery discard-source DIRECTORY` with the placed directory quoted as its operand. Links are reported without following them. After explicit discard, the next pinned command attempts to reconstruct the placement and refuses source bytes that differ from its pin. Verification does not change records, payloads or placed sources. Exits `0` when nothing is damaged and `1` otherwise.


## `oven bakery discard-source DIRECTORY`

Removes one extracted Git tree or admitted local source copy and its placement record from the selected bakery. `DIRECTORY` is the exact placed source root named by `oven bakery verify`. A missing record does not prevent removal of its source directory; a missing directory does not prevent removal of its record. An undamaged placement is also accepted. Paths outside the selected bakery's Git store, paths that do not name a placement root, links in the placement path or record, and absent placements with no record are refused. Links inside a removed tree are removed without following their targets. The command prints one line naming the discarded source, exits `0` on success and exits `1` on refusal or an I/O failure.

Discard attempts the source-store exclusion once and refuses while a source reader holds it. Readers retain their shared hold until their command or resident process exits. The next pinned resolve attempts to reconstruct the source from its mirror, origin or local Loaf and checks its digest against the pin. Reconstruction requires those pinned source bytes to remain available.

## `oven bakery repair-payload SHA256 FILE`

Re-admits an explicit replacement file only when its full SHA-256 digest matches the committed payload name. A mismatched replacement is refused before changing the store. Existing damaged bytes are moved to quarantine; frozen payloads are never edited in place. This command does not select another record revision or namespace.

## `oven bakery rebind`

Binds the home to the bakery its [storage policy](#storage-policy) selects when another bakery has taken the place of the bakery that the home's view file names. The [store generation](#store-generations) decides that file's name: `bakery-g5.view` for generation 5, `bakery.view` for generation 4. A build refuses a home whose view file names another bakery's identity, and its refusal names this command. The home gets a new view of the selected bakery; the replaced bakery's records stay in that bakery. A home that already binds the selected bakery keeps its view. A bakery that `INCAN_BAKERY` selects is refused. Success exits `0` and names the bound view.

## `oven bakery status`

Reports where the selected bakery's bytes are and why they remain. Reading the status writes no registration, record, reservation or staging directory. `--format` accepts `text` (default) or `json`; both state the same facts. The text also lists each [store generation](#store-generations) in the bakery's location with its folder and size, and says when that store can be deleted. Success exits `0`; an unreadable store or an invalid [storage policy](#storage-policy) exits `1`.

Byte counts are logical file lengths. A payload that several projects reach counts once in the live total and once in each of those projects' totals. Filesystem allocation and copy-on-write sharing are not measured.

| Field | JSON type | Contract |
| --- | --- | --- |
| `schema` | String | `incan.oven.store-status/1`. |
| `store` | String | The bakery directory. |
| `store_source` | String | What selected the bakery directory: `INCAN_BAKERY`, the configuration file whose `storage.root` names it, or `default`. |
| `observed_at` | Integer | Seconds since the Unix epoch at which the status was observed. |
| `accounting` | String | The basis of the byte counts. |
| `policy` | Object | The effective storage policy: `file`, the configuration file that was read or an empty string, and `root`, `min_free_bytes`, `failed_attempt_ttl_seconds` and `history_ttl_seconds`, each an object with its `value` and its `source`, `default` or the file. `root` is the resolved path the configuration selects, also when `INCAN_BAKERY` overrides it. |
| `admission` | Object | `available_bytes` observed on the bakery's filesystem, `reserve_bytes`, `reserved_bytes` held by live reservations, and `admissible_bytes`, the largest write admitted now, negative inside the reserve. |
| `total_bytes` | Integer | Logical bytes of the regular files of this toolchain's store, without the other store generations in its location. |
| `units` | Object | `units`, the unit records, and `payload_bytes`, the unique payload bytes they name. |
| `live` | Object | `projects` whose directory exists, and the `units` and unique `payload_bytes` their registrations reach. |
| `roots` | Array | One object per registered project, largest first: `project`, `orphaned` (its directory is gone), `registrations`, and the `units` and `payload_bytes` its registrations reach. |
| `unregistered` | Object | `units` and `payload_bytes` of the records no live registration reaches and collection keeps, such as those the installed toolchain supplied. |
| `collectable` | Object | What `oven bakery gc` would reclaim now: `units`, orphaned `projects`, `payload_bytes` with no remaining record or lease, ended `staging_directories` and their `staging_bytes`, the sum of both byte counts in `bytes`, and `estimate`, the basis. The estimate excludes superseded layout files. |
| `payloads` | Object | Physical payload inventory. `total_bytes` is the sum of `live_bytes` and `collectable.payload_bytes`. Each entry in `entries` gives the content `digest`, the `file` name in the digest's directory, its logical `bytes`, and one retaining `reference` or null if collectable. Current view records, leased snapshots, and active preparations can retain payloads. An interrupted preparation file stays only while its digest's preparation lock is held. |
| `staging` | Object | `active`, the reservations of live bakes; `ended`, each ended attempt's `staging`, `work`, `bytes`, `end_observed_at` and `reclaimable_at`, both null until an admission observes the end; and `unrecorded`, the `directories` and `bytes` of staging without a reservation. |

A reservation object has `staging`, `work`, `reserved_bytes`, `basis` (`estimate`, `exact` or `unknown`), `phase` (`staging`, `sealing` or `ended`), `live`, `allocated_bytes`, `outstanding_bytes` and `created`.

## Storage admission

A bake is admitted against free space before it writes. A write is admitted when the bakery filesystem's observed free space, minus the bytes live concurrent reservations still hold, minus the free-space reserve `storage.min-free-bytes`, covers it. Admission in one bakery is serialized, so concurrent commands never count the same free bytes. An Incan unit or Rust library is admitted before it stages for the payload size of the unit last baked under its name. Other bakes, and bakes with no earlier unit of their name, are admitted before they stage while the bakery's filesystem is outside the reserve. Every bake is admitted for its exact staged size before its staged files are stored. A command that bakes nothing is not admitted and is never refused. Admission never removes content to make room.

An admitted bake holds a reservation in a generated store location until it seals or its staging directory is removed. Its internal path may change; `oven bakery status` reports active reservations. The reservation holds space while its producer holds its claim. Bytes already in its staging directory are part of the observed free space and are not counted again.

A refused admission stops the command with exit status `3` and a decision-required outcome. Nothing prompts. With `--format json` the outcome is one JSON document on stdout; otherwise its readable explanation is printed on stderr. A bake refused before storing its staged files removes its staging directory and its reservation. A later command observes free space, reservations and the store again.

| Field | JSON type | Contract |
| --- | --- | --- |
| `schema` | String | `incan.oven.storage-decision/1`. |
| `outcome` | String | `decision-required`. |
| `store` | String | The bakery directory. |
| `observed_at` | Integer | Seconds since the Unix epoch at which the pressure was observed. |
| `operation` | Object | `work`, the bake or seal and its unit identity; `required_bytes`; and `basis`: `estimate` (the unit last baked under the same name), `exact` (the staged bytes) or `unknown`. |
| `policy` | Object | The effective storage policy, as in `oven bakery status`. |
| `available_bytes` | Integer | Free bytes observed on the bakery's filesystem. |
| `reserved_bytes` | Integer | Bytes live concurrent reservations hold. |
| `reservations` | Array | The concurrent reservations holding space, as in `oven bakery status`. |
| `admissible_bytes` | Integer | Available minus reserved minus the reserve; negative inside the reserve. |
| `shortfall_bytes` | Integer | Required minus admissible. |
| `collectable` | Object | What `oven bakery gc` would reclaim, as in `oven bakery status`. |
| `actions` | Array | The actions that can change the outcome, each with `action` and `consequence`. `collect` has `command` (`oven bakery gc`) and `reclaims_bytes`; `wait` has `reserved_bytes`; `lower-reserve` has `key`, `file` and `current_bytes`; `free-space` has no further fields. `resolves` states whether the action alone covers the shortfall by the observed numbers. `collect` is listed only when collection would reclaim bytes, `wait` only when concurrent reservations hold space, and `lower-reserve` only when the reserve is above zero. |

A bake whose producer released its claim without sealing has ended. Its staging directory is kept for `storage.failed-attempt-ttl` after an admission first observes that end, then an admission removes it with its reservation. A clock reading earlier than the recorded end restarts the window at that reading. Staging without a reservation is removed only by `oven bakery gc`. Admission and this window never remove a unit record, a payload or a registration.

## Storage policy

`config.toml` in the Incan home may hold `[trust]`, `[storage]`, `[macro-authority]` and `[registries.ALIAS]` tables. The read-only organization file is `/Library/Application Support/Incan/config.toml` on macOS and `/etc/incan/config.toml` on Linux; on a host with no known location for it, a command that decides external authority is refused and names the host. Authority entries from a configuration file inside the consuming project, in any folder below its root, are refused.

`[macro-authority]` accepts a `mode` string and an `artifacts` array of distinct lowercase `sha256:` digests. The default mode is `governed`. An applicable policy must name every macro artifact in the compiler process. When both files select a mode for that process, their modes must agree. `observe` and `permissive` select uncontained compilation and produce no reusable build result. Build evidence records the selected mode. A governed product carries its compiler containment receipt.

| Trust key | Type | Meaning |
| --- | --- | --- |
| `publishers` | Array of scope strings | Every Loaf published under each non-adopted scope |
| `loaves` | Array of Loaf identity strings | The named Loaves only |
| `projects` | Array of path strings | Compile-time code authored below each project root. Relative paths resolve beside the configuration file and `~` resolves through `HOME`. |
| `repositories` | Array of repository URL strings | Compile-time code from each named repository. |
| `commits` | Array of `{ git = URL, rev = COMMIT }` tables | Compile-time code from each exact repository and commit. |

Each `[registries.ALIAS]` table registers one Loaf registry. When both files register an alias, their `id` must agree, the organization's settings hold and the user's `endpoints` are added to them.

| Registry key | Type | Meaning |
| --- | --- | --- |
| `kind` | String | `loaf` |
| `trust` | String | `require-signature`, the only accepted value |
| `id` | String | `sha256:` and the lowercase SHA-256 digest of the 32 raw bytes of the root public key, not of their SubjectPublicKeyInfo form |
| `root-keys` | Array of one string | `ed25519:` and the base64 SubjectPublicKeyInfo root public key |
| `endpoints` | Array of HTTPS URL strings | Bases that serve the registry's signed content, without credentials, query or fragment |
| `certificates` | String | Optional absolute path of a PEM file whose certificate authorities vouch for the servers of this registration's endpoints. Without it, the host's do. |
| `checkpoint-max-age` | Duration string | The greatest age of the registry's signed checkpoint. When set, it bounds every selection from the registry, offline selection included. When omitted, a feed fetched from an endpoint may be 7 days old, a new selection of an authored version from an index needs a checkpoint of at most 7 days, and nothing else is bounded by age. |

Oven fetches from an endpoint over HTTPS only, follows no redirect, and checks the server's certificate against the authorities the host trusts, or those `certificates` names. Every fetched file is then verified under `root-keys`: the feed by its signed checkpoint and events, and each index page and manifest by its signed statement. An endpoint that does not answer or whose feed does not verify is passed over for the next one; when none is left, the command is refused with each endpoint's reason. Index pages and manifests come from the endpoint whose feed verified. A page the endpoint does not have, of a Loaf the signed feed names, is an error. HTTPS transfers use the operating system's own `curl` program, version 7.75 or later, at `/usr/bin/curl` or, on Windows, `C:/Windows/System32/curl.exe`. `PATH` is not searched, and a host without the program is told to install it.

Omitting `[storage]` or one of its keys selects the storage default.

| Key | Type | Meaning | Default |
| --- | --- | --- | --- |
| `root` | Nonempty path string | Bakery directory; a relative path is resolved against the directory that holds `config.toml` | `bakery` in the Incan home |
| `min-free-bytes` | Nonnegative integer | Free filesystem bytes that admission leaves untouched | `6442450944` (6 GiB) |
| `failed-attempt-ttl` | Duration string | How long an ended attempt's staging is kept after its end is observed | `"24h"` |
| `history-ttl` | Duration string | Maximum automatic diagnostic-history window | `"24h"` |

A command uses the bakery that `INCAN_BAKERY` names when it is set and nonempty, then `storage.root`, then `bakery` in the Incan home. `INCAN_BAKERY` applies to that invocation only and never changes `config.toml`. `oven bakery status` reports the bakery directory and which of the three selected it.

### Store generations

The location `INCAN_BAKERY`, `storage.root` or the default selects holds one store per store generation, and a toolchain uses the store of its own generation. Generation 4, the generation of every toolchain released before generations had folders, is the location itself. A later generation `N` is the folder `gN` in the location; a location that already is that folder is the store itself. Each generation reads only its own store, so toolchains of two generations can use the same location in turn without a manual step: a toolchain of generation 4 leaves an entry of the location it does not know alone. The home's installed facts follow the same rule in `bakery` in the home, and so does the file in the home that binds its view of the store: `bakery.view` for generation 4 and `bakery-gN.view` for a later generation `N`. The command a developer runs that creates its generation's folder while another generation's store is in the location says so in one line on standard error as it finishes. When an engine created the folder, nothing is printed; `oven bakery status` lists the generations. A store whose format its own generation does not know is refused and names the store to remove.

In the home's default location, `oven bakery gc` removes the store of an older generation once every toolchain installed in the home is of the collecting toolchain's generation: one whose installation that generation's catalog records. A store that an engine recorded in its own `engine` directory still serves stays, and the collection says so in one line; a later collection removes it once that engine has ended. A compiler worker or command of a toolchain that was uninstalled while it still ran is not detected; if it reads the store as it is removed, that one build fails and running it again repairs it. An installed toolchain it does not record states no generation it can read and counts as generation 4, which keeps every older store. A store of a newer generation is never removed by an older toolchain. In a location `INCAN_BAKERY` or `storage.root` selects, nothing is removed: `oven bakery status` lists each generation's store and its size, and an older store can be deleted once no toolchain of its generation uses it.

A duration is a nonnegative integer of at most twelve digits followed by `s`, `m`, `h` or `d`, for seconds, minutes, hours or 24-hour days. An unknown key, a value of another type, an empty `root`, a negative reserve or a malformed duration fails the command that reads the policy, naming the file, the key and the accepted form. Without `INCAN_BAKERY`, selecting the bakery reads the policy, so an invalid configuration fails every command that uses the bakery. A zero reserve adds no reserve; a write must still fit in observed free space. A zero `failed-attempt-ttl` makes an ended attempt reclaimable when its end is first observed. Other tables of the file are not part of this policy.

## `incan inspect codegraph`

Graph options, schemas, queries, context packs and snapshot checks are specified in [Agent context CLI and MCP](agent_context_cli.md). `--profile NAME` selects the artifact profile as specified under [Unit options](#unit-options). A plain raw export requires each selected unit to pass checking by default. `--strict` selects the same checked mode explicitly. `--allow-errors` returns available facts and warns about unchecked units.

## `incan inspect context`

`incan inspect context` returns a [ranked context pack](agent_context_cli.md#context-selection) for the task in the current directory. Context options and result formats are specified by that contract.

```bash
incan inspect context --task "add strict padding validation to base32 decoding" --budget 8000 --format compact
```

## `oven inspect facts`

`oven inspect facts LIBRARY [DECLARATION] [--docs]` prints facts from a compiled library without building it. `LIBRARY` is an `.incnlib` publication path or a single name resolved against local and installed artifacts. A scoped Loaf name containing `/` requires the explicit publication path. `DECLARATION` selects one declaration. `--docs` includes documentation. Missing or extra operands, unknown options, repeated `--docs`, and an unavailable library are refused.

## `incan inspect caller`

`incan inspect caller PATH` prints JSON caller eligibility for an Incan library using the debug profile, without building a Rust caller artifact. A missing or extra path, an unsupported option, and an unavailable checked library are refused.

## `oven inspect caller-plan`

`oven inspect caller-plan PATH [--profile debug|release]` prints the JSON caller plan from a successful native project preparation or Rust project build. The plan includes the selected caller assets, source maps and `registry_units`, each with `loaf`, `version`, `checksum` (source archive digest), `domain` (`host` or `target`), `features` (sorted enabled features), `target` (compiled target triple), `profile` (producer profile), `entry` (exact registry entry identity), `producer` (authenticated compiled unit identity), `dependencies` (exact producer entries), `artifact` and `payload` (authenticated artifact digest). Target-domain rows have producer profile `release` for both consumer profiles. Host-domain rows may have either producer profile. A preparation with only registry inputs has empty caller maps. The profile defaults to `debug`. An invalid profile, a missing build receipt, and missing or invalid caller assets are refused.

## `incan inspect bindings`

`incan inspect bindings [--format text|json|receipt] [--target TRIPLE] [--features A,B] [--no-default-features] [--all-features] [PATH]` prints the checked C bindings (see [`std.interop`](../../language/reference/stdlib/interop.md)) of the source or project at `PATH` (default `.`), from the `c_binding` records of its codegraph export, ordered by file and name. The feature options select the root package features the export is checked with, as for [`incan inspect codegraph`](agent_context_cli.md). The text report is:

```text
binding NAME in FILE: header HEADER, link CAPABILITY("LIBRARY")
  symbol NAME(PARAMETER: TYPE, ...) -> TYPE is NATIVE
  enum NAME: CARRIER
    VARIANT is NATIVE
  struct NAME is NATIVE
  resource NAME is NATIVE
```

`FILE` is relative to the project. A source or project that declares no binding prints `No checked C bindings.`. `--format json` prints `incan.bindings/1`: each binding's `file`, `name`, `header`, `link_capability`, `system_library`, `binding_identity`, `symbols`, `enums`, `structs` and `resources`, as the codegraph records them.

`--format receipt` prints a binding-use receipt, `schema_version` 2, with no source locations or paths: `bindings` (each binding's `module`, `name` and descriptor `identity`), `calls` (each direct native call's `binding_identity`, `symbol` and calling function `owner`, with its `name` and `visibility`), `facades` (each public function over a private raw bridge, with the bridge's calls), and `compatibility`. `--target TRIPLE` joins the project's `[[interop.c.targets]]` contract for `TRIPLE` as the current `oven.lock` records it: the receipt adds `target` with its `locked_target_identity`, and each binding's declared `target_artifacts`. `--target` requires `--format receipt`. Refused: a `--target` without a lock or with a stale one (`run oven lock`), an undeclared target, and a binding relation that names a binding the compilation did not produce.

## `incan inspect registry`

`incan inspect registry IDENTITY [--project PATH] [--format json]` prints one typed registry (see [checked and loaded registries](../../language/explanation/checked_and_loaded_registries.md)) as the compiler checks it, without running any module: one of the project at `PATH` (default `.`), private ones included, or a public one of a dependency Loaf it uses. `IDENTITY` is the registry's `<module>::<binding>`, where the module of the package's entry is its file name (`lib` or `main`), or the same prefixed with the package name. The document has `schema_version` `1`, `provenance` `checked`, `package` (`name`, `version`), `registry` (the definition: `identity`, `binding`, `public`, `key_type`, `descriptor_type`, `subjects`, and `reexport_paths` when nonempty) and `entries`, each with `registry_identity`, `registry_public`, `key`, `descriptor`, `subject_kind`, `subject_identity`, `registration_anchor`, `subject_anchor` and `provenance`. An identity the package does not define exits `1` and lists available package-qualified identities.

## `incan tools metadata api` and `model`

`incan tools metadata api [PATH] [--format json|markdown]` prints the [checked API metadata](checked_api_metadata.md) of the source or project at `PATH` (default `.`): the `contract_metadata.api` its library manifest would carry, checked as a dependent sees it, without native compilation. `markdown` renders it as a reference: a ``# PACKAGE API`` title, a ``Version: `VERSION` `` line, a ``## Module `PATH` `` section per module and, per declaration, a ``### `NAME` `` heading with its signature in an `incan` code block; a function's docstring follows its signature, and a partial lists its target and presets.

A generic function's Markdown signature shows its checked type parameters and bounds. Overloads appear in separate sections, as with `pub def convert[T with Int](value: int) -> int` and `pub def convert[T with Float](value: int) -> float`.

`incan tools metadata model PATH MODEL [--format incan|json]` prints one [contract-backed model](contract_metadata.md) by its `logical_type_name` or `stable_model_id`. `PATH` is a project directory or source, whose declared bundles are all read, publishable or not, in their declared order and validated as one set; a bundle JSON file; or a `.incnlib` artifact, which carries only publishable bundles. `incan` (default) prints the formatted model source; `json` prints the canonical bundle. An unknown model exits `1` and lists available model names.

## `incan tools doctor`

`incan tools doctor [--format text|json]` reports how this installation resolves: the toolchain version, the running program, the current directory, the Incan home and the toolchain versions installed in it, whether the running toolchain is one of them, where `incan`, `oven` and `incan-lsp` resolve on `PATH` and in the home's `bin` directory, and notes for editor setup. Each location states whether the file exists, whether it is executable and the target of a symbolic link. A missing home or toolchain is reported, not refused: the command exits `0`.

The text report starts with `Incan tools doctor`, then `version:`, `current_exe:`, `cwd:`, `home:`, `active toolchain:` with `installed` or ``not installed; run `incan toolchain install ARCHIVE` ``, and `installed toolchains:`, followed by a `PATH PROGRAM:` block per program, a `home bin:` block and an `editor setup:` block.

`--format json` prints an object with `schema_version` `1`, `version`, `current_exe`, `cwd`, `home`, `installed_toolchains`, Boolean `active_toolchain_installed`, `path`, `home_bin` and `editor_setup`, an array of strings. `path` maps each program to its first executable match on `PATH`, or null, and `home_bin` maps each program to its file in the home's `bin`; a location has `path`, Boolean `exists` and `executable`, and `symlink_target`, a string or null. An unknown option exits `2`; a `--format` other than `text` or `json` and an extra operand exit `1`.

## `oven inspect dependencies`

Prints the packages the unit at `PATH` reaches, as a build of the same unit links them. The unit is checked and planned as for `oven build`; nothing is generated or published. Execution-only options are refused. The text report is:

```text
KIND `PACKAGE` reaches N package(s)
LIBRARY
  DECLARATION
    via REQUESTER -> ... -> REQUESTER
    requested by ORIGIN
```

`KIND` is `program`, `library` or `test`. Packages are listed by name in ascending order. Under each package, every declaration that entered it from the unit or from another package is listed as its kind and canonical path, for example `function pub::std/codecs::encoding::hex::hexlify`. The `via` line lists the declarations that requested it, starting at the requested root, and is omitted when the declaration is itself a root. `ORIGIN` is `checked source`, `a selected comparison default`, `a selected primitive adapter`, or `runtime operation NAME at FILE:LINE:COLUMN`, with `FILE` relative to the project. A package that a requested but uncovered root selects is listed with `selected by an uncovered root; no declaration is loaded`. Declared dependencies and standard packages the closure does not reach are not listed; [`oven describe-unit`](#oven-describe-unit) lists everything available. A failure exits `1` with the same diagnostic a build reports.

## `oven inspect features`

Prints the package features that a feature selection activates for the project at or above `PATH` (default `.`; a source file selects its project) and for each package that selection reaches, and the dependency edges those features select. `--features`, `--no-default-features` and `--all-features` select the root package's features as the [unit options](#unit-options) do. The text report is one `Package NAME: FEATURE, ...` line per reached package, then one `Edge REQUESTER -> DEPENDENCY (as ALIAS)` line per selected edge.

`--format json` prints an object with `schema_version` `1`, `packages` and `edges`. Each package has `package`, `project_root`, `active_features` in ascending order and `reasons`, which maps each active feature to an array of reasons. A reason's `kind` is `default` for the root's `default` feature, `requested` for a root feature `--features` or `--all-features` selects, `included_by`, with the including feature of the same package as `source`, or `requested_by_dependent`. Each edge has `requester`, `alias` and `dependency`.

A path without a `loaf.toml` at or above it exits `1`. Unknown options exit `2`. `incan inspect features` exits `2` naming `oven inspect features`.

## `oven inspect interop-plan`

`oven inspect interop-plan [--target TRIPLE] [--format text|json] [PATH]` prints what a build for `TRIPLE` (default: the host) links for C interop, from the manifests of the project at or above `PATH` (default `.`) and its path dependencies, without building. For each project it lists its [`[c]` facet](project_configuration.md#c) (library, public headers, and each configuration with its resolved definitions), the target's requirements, the static archives the target declares under [`[interop.c]`](project_configuration.md#interopc) in link order, its binding relations and its headers. The text report is:

```text
target TRIPLE
project NAME
  clove library LIBRARY: public headers HEADER, ...
    configuration NAME: DEFINITION ...
  toolchain CAPABILITY REQUIREMENT
  sdk CAPABILITY REQUIREMENT
  platform android api-level N | platform ios DEPLOYMENT-TARGET
  definition DEFINITION
  system artifact NAME: CAPABILITY
  bundled artifact NAME: PATH as RUNTIME-NAME, placement PLACEMENT, minimum platform MINIMUM
  static archive NAME: PATH (links as LINK), before DEPENDENCY, ...
  binding MODULE.NAME: ARTIFACT, ...
  header HEADER
```

`--format json` prints `incan.interop-plan/1` with the same facts (the target's under `requirements`), each archive's `identity` (`sha256:` of its bytes, or `missing`) and `origin`, and for each configuration the profiles it was compiled for with their unit identities.

## `oven interop stage`

`oven interop stage --target TRIPLE --adapter android|ios --output PATH [--locked] [--format text|json] [PATH]` copies the bundled artifacts that the project at or above `PATH` (default `.`; `--project PATH` also selects the project) declares for `TRIPLE` under [`[interop.c]`](project_configuration.md#interopc) into a new directory `--output`, in the fixed layout a platform packager consumes. It first refreshes the project's `oven.lock`, as `build` does; with `--locked` it refuses a missing lock or one that would change, so it stages only files whose digests the lock records:

| Adapter | Target | Staged file |
| --- | --- | --- |
| `android` | `aarch64-linux-android` with Android platform facts | `jniLibs/arm64-v8a/<runtime-name>` |
| `ios` | `aarch64-apple-ios` or `aarch64-apple-ios-sim` with iOS platform facts | `Frameworks/<runtime-name>` |

Each copy is verified against the SHA-256 digest the lock records. Beside the files, `incan-interop-adapter.json` records `schema-version` (`1`), `adapter`, the lock's graph identity as `lock`, `target`, each bundle's `name`, `runtime-name`, `declared-placement`, `minimum-platform`, `digest` and `staged-path` (output-relative), and the target's `system-capabilities`. The directory is assembled beside `--output` and moved into place whole. The report is:

```text
staged TRIPLE for the ADAPTER adapter in PATH
  STAGED-PATH sha256:DIGEST
  incan-interop-adapter.json
```

It never starts Gradle, Xcode or a signing tool, and produces no installable application. Refused: a target the project does not declare; with `--locked`, a missing `oven.lock` or a changed contract or bundled file, named by the lock refusal; an adapter whose target or platform facts do not match; an existing `--output`, which is never replaced; a bundled artifact that is not a regular file; and two bundled artifacts with one staged path.

`--format json` reports `target`, `adapter`, `manifest` (the manifest path), `lock` (the lock's graph identity), `bundled_files`, `cargo_process_started` and `platform_build_process_started`. Both process fields are `false`. `--base-receipt` and `--store` exit `2`.

| Refused invocation (exit `2`) | Replacement |
| --- | --- |
| `incan oven interop bake`, `oven interop bake`, `incan oven bake` | `oven build` |
| `incan oven compiler-libtests`, `incan oven plan`, `incan oven import` | No equivalent command. |
| `incan oven store inspect`, `incan cache inspect` | `oven bakery status` |
| `incan oven store prune`, `incan cache prune` | `oven bakery gc` |
| Other `incan oven COMMAND` invocations | `oven COMMAND` |
| `incan inspect interop-plan` | `oven inspect interop-plan` |

## `incan mcp`

Serves the selected project's graph through newline-delimited JSON-RPC on stdin/stdout. Closing stdin ends the server. Protocol methods, tools, resources and errors are specified in the [MCP reference](agent_context_cli.md#mcp-transport).

## `oven inspect run ID --proofs`

`ID` is the 32-character lowercase hexadecimal `run` field printed by a command with `--engine-report`. The command prints that retained report as one JSON object; an unknown or malformed id is an error. Reports are retained only when explicitly requested. `incan inspect oven` and `oven inspect oven` exit `2` and name `oven inspect run ID --proofs`.

| Field | JSON type | Contract |
| --- | --- | --- |
| `schema` | String | `incan.engine.proofs/3`. |
| `run` | String | The run id. |
| `granularity` | String | `unit-record`. |
| `unit_evaluations` | Integer | Whole-unit producer evaluations performed for this request; a compiled-unit hit is zero. |
| `whole_unit_compiles` | Integer | `1` when this request compiled a unit whole, otherwise `0`. |
| `body_evaluations` | Integer | Body owners checked by this request rather than restored. |
| `body_reuses` | Integer | Checked bodies restored from the request view's records instead of being checked. |
| `body_page_writes`, `body_page_decodes` | Integers | Checked-body pages this request encoded and wrote, and restored pages the compiler decoded. |
| `body_ir_evaluations` | Integer | Fresh executable owner frames and fallback owners reported by compiler-output admission; checking-only pairs contribute zero. |
| `native_bakes` | Integer | Successful native units published by this request. |
| `rust_unit_builds` | Integer | Rust library units compiled for this request. |
| `reusable_declarations`, `all_declarations` | Integers | The declarations the checker could reuse, and all declarations it checked. |
| `checker_reuse` | String | The checker's summary, `N/M reusable declarations`, or `whole-unit: REASON` for a unit compiled whole. When a program's shared project library was refused, the reason names that library and its first error. |
| `artifact_refusals` | Object | Each checked-artifact family the checker could not record for reuse, with its count. |
| `source_stats`, `source_reads`, `source_hashes`, `source_listings` | Integers | Editable-input operations counted by request capture, including configuration and the toolchain pin. |
| `epoch_reads` | Integer | `1` when the request's source epoch was read from the bakery rather than taken from its own capture, otherwise `0`. |
| `stale_retries` | Integer | Requests repeated after a retained record failed validation. |
| `stale_readers_retired` | Integer | Retired evaluations that read a record this request changed or removed. |
| `unit_validations` | Integer | Full unit validations performed before the unit was trusted. |
| `graph_view_moves`, `graph_view_validations`, `graph_conflict_reruns` | Integers | Publications that found a changed shared graph view, evaluations validated against that view, and request reruns caused by conflicting inputs. |
| `frozen_stats`, `frozen_reads`, `frozen_hashes` | Integers | Frozen-input operations counted by request capture. These counters do not count compiler reads of admitted facts. |
| `plan_function_evaluations`, `plan_function_reuses` | Integers | Plan products the lowering evaluated, and those it reused, for this request. |
| `lowering_demand_evaluations`, `lowering_demand_reuses` | Integers | The same counts without the products of entry roles. |
| `native_interface_evaluations` | Integer | `1` when the lowering produced the unit's native interface for this request, otherwise `0`. |
| `native_interface_bytes`, `native_interface_write_ns`, `native_interface_parts_written` | Integers | Native interface bytes written, write time in nanoseconds, and parts written. |
| `index_pages`, `keys_listed` | Integers | Bakery index pages read and keys listed while producing the unit, before the request commits. |
| `plan_module_reuses` | Integer | Modules whose function plans were restored without lowering their bodies. |
| `store_frames_read`, `store_frame_bytes` | Integers | Store record frames found and frame bytes checked for this request. |
| `store_decoded_bytes` | Integer | Found value bytes copied into owned values. |
| `store_metadata_bytes_copied` | Integer | Metadata bytes copied from mapped index pages during lookups. |
| `store_index_bytes_checked` | Integer | Immutable index-page bytes checked on first access. |
| `store_digest_only_payload_bytes`, `store_digest_only_reads` | Integers | Complete value bytes hashed in place and the number of such reads for payload-free binding queries. |
| `store_reads` | Array of objects | Store observations in captured order, including repeated keys. Each has string `key` and `revision`, and integer `reads`, `frame_bytes` and `value_bytes`. |
| `graph_demands` | Array of objects | Graph observations in captured order, including repeated keys. Each has string `role`, `store`, `manifest`, `view` and `key`, and integer `generation`. |
| `worker_retirements`, `worker_waits` | Optional arrays of strings | Recorded worker retirement and wait reasons. A field is absent when no corresponding evidence was retained. |
| `lowering_work` | Optional object | Complete lowering evidence for a live request's selected snapshot and view. Absent when that evidence or live selection is unavailable, including inspection by retained run id alone. |

When present, `lowering_work` has string `snapshot`, `view` and `request`, an array `body_roots`, and an array `functions`. Each body root has string `owner`, `function` and `root`, and `authority`: `compiler-published`, `compiler-restored`, `graph-retained` or `whole-module`. Each function has string `key` and `owner`, `kind`: `ordinary`, `entry`, `synthesized`, `recovery` or `finalization`, and `disposition`: `evaluated`, `admitted` or `reused`. An ordinary function's owner names one of the selected body roots; other function kinds may have an empty owner. Body owners and function keys are distinct within their arrays.

## `incan toolchain pack`, `install` and `verify`

`pack OUT` archives the installed toolchain closure. Supported extensions are `.tar`, `.tar.gz` and `.tar.zst`. Paths in the packed toolchain manifest are relative; the local Rust sysroot is excluded.

Compiled registry entries retain the canonical placement `registry/entries/ENTRY/artifacts`. Compiler-record export and selection preserve each entry's library records. The Rust declarations of a registry crate stay in its entry, beside its graph, and are not repeated in the exported set. A compiler companion in that placement that no typed unit claims is refused with `OVEN-ADMISSION-COMPANION`, naming the file and entry and requiring a complete producer record. Conflicting profiles for the same companion are refused with `OVEN-ADMISSION-PROFILE`. The profile must be one [portable filename component](project_configuration.md#names-of-a-sources-files); an invalid component is refused with [`OVEN-ADMISSION-PROFILE`](../how-to/install_and_run.md#pack-an-installed-toolchain).

Local export, toolchain bundles and compiled registry entries preserve a selected library's producer identity, native payload digest, record-content digest and semantic facts digest. Admitting the same selected closure through any route preserves its complete compiler-record membership, record revisions, profile, producer identity and producer receipt. [Build artifact storage](../explanation/generated_build_storage.md#library-relocation) describes relocation.

`install ARCHIVE` first requires Rust `1.98.0` with `rustc-dev`; without either it fails naming the `rustup` command that installs it. It stages and verifies the archive before publishing it under `INCAN_HOME/toolchains/`, in a folder of its own. Installation of a `.tar.zst` archive requires no external `zstd` program; any temporary decompressed copy is removed on success and failure. Absolute archive members, parent traversal and any member whose root component is `sysroot` are refused. The whole listing is admitted before anything is unpacked, by the [rules for the names of a source's files](project_configuration.md#names-of-a-sources-files); a member that is not a folder, a file or a hard link is refused. Nested directories such as a bundled C environment's `c/sysroot` are accepted. Manifest paths must be portable, the toolchain name must match this Oven, and named artifacts must exist. Installation binds a local Rust sysroot and verifies the driver's compiler identity. A refused archive preserves the existing installation. Successful installation exposes `incan` and `oven` in the home's `bin` directory, both selecting the same verified installation, then prints `entry points: oven and incan in DIR`. The installation directory is generated and may change; `incan tools doctor` reports the home and its executable entry points. A different file with either name is refused and left in place.

An installation or archive without its required compiled registry record is refused, naming the record's file; an installation gets the record from a toolchain archive that holds it. A registry unit naming a library requires a recorded payload digest and one extern with the same entry, artifact path and digest. An extern naming a payload also requires its digest. Missing or conflicting evidence is refused with `INCAN-REGISTRY-PAYLOAD`, naming the entry and requiring a complete producer record.

A named compiler-record pin whose sealed manifest is absent is refused with `OVEN-ADMISSION-PIN`, whether or not the pin names a selector directory. Recovery requires an archive containing that complete pinned set.

An archive holding a native library with only an earlier-form compiler receipt is refused before installation. See [Install a toolchain archive](../how-to/install_and_run.md#install-a-toolchain-archive) for recovery.

A release build of `incan` carries a release signer, stamped into the program by the release that built it: the workflow that signs releases, its token issuer and the Sigstore trust root. With such a program, in a fresh home as in any other, `install ARCHIVE` first requires the signature bundle `ARCHIVE.sigstore.json` beside the archive and verifies it before unpacking anything: the bundle signs the archive's SHA-256 digest, its certificate chains to a certificate authority in the trust root and names the stamped workflow at a tag and the stamped issuer, and a transparency log in the trust root recorded the signature while the certificate was valid. An archive without a bundle, or whose bundle fails any of these, is refused with the reason and exit status `1`, and the existing installation is preserved. After a verified installation the selected installation retains the `release-signer.json` the archive ships at a generated location that may change. Later installations and `verify` by a release build in that home verify against that record instead of the stamp. The signer changes only through a signed release that states the new one. A program built any other way carries no signer: it installs without verifying a signature, reports that the installation is unverified, and records no signer. `pack OUT` includes the installed toolchain's `release-signer.json` in the archive.

`verify ASSET` verifies `ASSET.sigstore.json` for any release asset the same way and prints the signer and the transparency log entry. It exits `1` with the reason when verification fails, and when the program carries no release signer.

## Environment variables

| Name | Contract |
| --- | --- |
| `INCAN_HOME` | Toolchain, bakery and cache home. Default: `.incan` under `HOME`, or `USERPROFILE` when `HOME` is absent. A home is used by the user who owns it: every command except `--version` refuses a home, or a bakery, that another user owns before it reads or starts anything, and says whose it is and what to do: select a home you own, or, for a command that `sudo` started, run it without `sudo`. A home or bakery given through a link is judged at the folder the link leads to. A home, bakery or store that anyone but its owner may change is refused the same way, naming who may change it and the command that ends that (`chmod` on Unix, `icacls` on Windows); on a volume that keeps no Unix modes, such as a Windows drive seen from WSL, it names another volume instead. Every folder that holds a home or bakery must belong to its user or to the system, and must not let others replace what it holds, and on Unix so must every folder that holds a link on the way to it: a folder another user owns, or one others may change, is refused with its name and owner, and a command running as root creates nothing in a folder another user owns. On Unix the same holds for a folder's access list, which its mode does not show: on Linux a home, bakery or holding folder whose access list has any entry beyond its owner, group and others, in its access or its default list, is refused, naming `setfacl -b`; on macOS one whose list allows anyone but its owner to add, delete, or change attributes, the list or the owner is refused, naming `chmod -N`, while deny entries, which macOS puts on user folders, are ignored. A list that cannot be read is refused too. On Unix a sticky folder passes, and a folder's group counts among the others unless no account besides the user and root is found in it, whether listed by any entry of the group's number, having it as primary group, or on macOS counted in it by the directory. That answer is trusted only where every account source of the host is local (on Linux, the `passwd` and `group` lines of `/etc/nsswitch.conf` name only `files`, `compat`, `systemd`, `altfiles` or `db`, and `compat` only while `/etc/passwd` or `/etc/group`, as that line reads, has no line that begins with `+`; on macOS, the Directory Services search path holds only local nodes), or for the user's private group: the user's primary group, when it bears the user's name. A group whose complete membership cannot be established counts among the others, and the refusal identifies that account-source limitation. A folder that such a group may change is refused, naming the group and `chmod g-w`, and so is one whose group's members cannot be read, as under a directory service that does not list its accounts; a user that the host's local account sources do not name, as a container started with a bare user number runs, does not make them unreadable. A home or bakery is judged when a command resolves it, not at each use: each later resolution in the same process compares the folder's identity and refuses one replaced meanwhile. On Windows a home, bakery or store that the Administrators group owns is used, and taken over by the user's account at the first command that writes into it, when it is empty or holds only what Oven puts there, nobody else may change it, no part of its path as written is a link, a `subst` or a mapped drive, and it is not a drive's root; otherwise it is refused. A drive's root is no home or bakery, and a volume that keeps no access lists holds none. A missing home or bakery is not created by a command that only reads; the first command that writes into it, a cache of the home included, creates it, its user's own and private from its creation, one checked level at a time. A home holds the file `HOME` with the line `incan.home/1`: the command that creates it writes it, and a home without it gets it at its next writing command. Not defended: a home or bakery replaced between a resolution and a use, or replaced and put back before the next resolution, by root or by the user's own processes; a user who removes their own store while its engine runs. |
| `INCAN_STDLIB` | Optional directory containing standard-package source directories with `loaf.toml`; otherwise the installed toolchain's `stdlib` directory is selected. Compiled artifacts belong to the installed toolchain and selected profile. Its sources, like those of any standard, runtime or compiler Loaf a build reaches through a path, must be the ones the installed native generation was built from: a build that reaches an installed native crate whose selected sources differ is refused before anything compiles, naming each such crate. A standard Loaf whose registry dependency the installation cannot supply is refused before compilation, naming the standard Loaf, crate, declared version requirement, installed toolchain version and any supplied crate versions, with instructions to install a toolchain built from those sources or unset `INCAN_STDLIB`. |
| `OVEN_BODY_REFUSALS` | `default` or `list`. With `list`, a records-mode compile checks every compiled body's source projection before publishing and fails, reporting all numbered refusals; `default` stops at the first. Another value fails the command. |
| `INCAN_JOBS` | A positive integer: how many ready Rust units a build compiles at once, how many compiler workers one compiler generation runs, and at most how many [CPU tokens](#engine-resources) an engine reserves. Default: the CPU count. The worker count never exceeds what physical memory holds at the workers' footprint ceiling. Another value selects the default. |
| `INCAN_WORKING_MEMORY_BYTES` | A positive integer number of bytes: at most how much [working memory](#engine-resources) an engine reserves for the builds it runs at once. Required when the host does not report its memory. Another value makes the engine refuse each build, naming the variable. |
| `INCAN_C_COMPILER` | `host` selects the host C compiler for [`[c]`](project_configuration.md#c) Cloves. A build that compiles a Clove without it is refused. |
| `INCAN_C_ABI_CLANG` | The Clang executable that verifies checked C bindings, in place of the installed toolchain's own Clang or the platform's; see [`std.interop`](../../language/reference/stdlib/interop.md). |
| `INCAN_OVEN_LINK_OWNERS` | Colon-separated compiler owner directories that [`compile-closure`](#oven-compile-closure) may use for a Loaf's link facts. The first owner whose inventory and compiler digest match the record is used; with none, `INCAN_OVEN_LINK_OWNER_SUBSTITUTE` applies when set, and the Loaf is refused otherwise. |
| `INCAN_OVEN_LINK_OWNER_SUBSTITUTE` | One local compiler owner directory used for a link fact whose recorded owner this host cannot provide, such as one recorded with another host's Clang. It must hold the recorded roles; its own inventory, not the recorded one, keys what it compiles. A non-portable override for that host only. |
| `INCAN_TARGET` | The target a command compiles for, as [`--target`](#targets) sets it; empty or unset selects the build host. |
| `INCAN_DEBUG_INFO` | Debug information of the `debug` profile's Incan units. Unset or `lines`: line tables, enough for a backtrace with functions, files and lines. `full`: also the types, variables and scopes a debugger uses to show values and step through code. Another value selects `lines`. The value is part of each unit's identity and of what a request selects, so changing it builds the affected units again and never serves one built with the other value; changing it back selects the earlier build again. It does not change `release`, Rust facets or the installed standard Loaves. |
| `INCAN_TOOLCHAIN_HOST` | The host whose installation a build of host-domain units alone produces, when that is not the build host: such units are compiled to ship with that installation and never run here. Release production only. |
| `INCAN_BAKERY` | Optional bakery directory for one invocation. It overrides `storage.root` in the home's `config.toml` without changing the file; otherwise the [storage policy](#storage-policy) selects the bakery, `<INCAN_HOME>/bakery` by default. The toolchain uses the store of its [generation](#store-generations) in that directory. The bakery and the folders that hold it are held to the rule of `INCAN_HOME`. The home's installed facts stay in `bakery` in the home, which the first command that writes them creates as a home's folder is created. |
| `INCAN_SYSROOT` | Explicit local Rust sysroot for installation. Otherwise installation probes Rustup `1.98.0`, then `rustc`. Identity verification is required. |
| `INCAN_ENGINE_TRACE` | Existing directory, the [tracing](#tracing) channel. |

## Tracing

`INCAN_ENGINE_TRACE` names an existing directory, the tracing channel. Every process of a command writes its records to its own file there: Oven to `engine-oven-<pid>.jsonl`, the compiler to `engine-compiler-<pid>.jsonl`, the editor server to `engine-lsp-<pid>.jsonl`. Each line is one JSON object with `schema` `incan.engine.trace/1`, its `producer`, its `process` and an `operation` that names its category. `kind` is `span` for a timed operation, `line` for a text record (its text in `key`), and `invocation` records, from the compiler, carry their own fields. Tracing never writes the console: a command prints the same stdout and stderr bytes and exits the same with tracing on or off.

| Category (`operation`) | Producer | What it records |
| --- | --- | --- |
| `reason` | Oven | Why a unit was compiled, reused or refused, as `oven: …` text in `key`. |
| `cli_start`, `file_read`, `file_hash`, `file_stat`, `manifest_parse`, `unit_description`, and the other work operations | Oven, compiler worker | One span per operation, with its input in `key`, its bytes and its duration. |
| `invocation` | compiler | Instrumented compiler boundaries and their fields. |
| `rust_facts` | compiler | Rust ABI fact extraction and reads. |
| `typecheck_memory` | compiler | Memory at checker module boundaries. |
| `lowering` | compiler | Lowering stages and bodies. |
| `lowering_footprint` | compiler | Memory at lowering boundaries. |
| `native_timing` | compiler | Native phase timings, when `INCAN_NATIVE_TIMING` is set. |
| `vocab_runtime` | compiler | Vocabulary desugarer responses. |
| `redo` | compiler | Lowering requests repeated within one invocation. |

These variables select parts of the same records. Each variable that is set produces a notice at its output destination naming its replacement.

| Variable | Replaced by |
| --- | --- |
| `OVEN_TRACE` | `INCAN_ENGINE_TRACE`, categories `reason`, `native_timing`, `vocab_runtime`, `redo` |
| `INCAN_JEC_TRACE` | `INCAN_ENGINE_TRACE`, the work operation categories |
| `INCAN_TRACE_DIR` | `INCAN_ENGINE_TRACE`, category `invocation` |
| `INCAN_TRACE_RUST_FACTS` | `INCAN_ENGINE_TRACE`, category `rust_facts` |
| `INCAN_TRACE_TYPECHECK_MEMORY` | `INCAN_ENGINE_TRACE`, category `typecheck_memory` |
| `INCAN_TRACE_LOWERING` | `INCAN_ENGINE_TRACE`, category `lowering` |
| `INCAN_TRACE_LOWERING_FOOTPRINT` | `INCAN_ENGINE_TRACE`, category `lowering_footprint` |
| `INCAN_TRACE_GRAPH` | Nothing: the editor checks and navigates through Oven, whose records `INCAN_ENGINE_TRACE` keeps |
| `INCAN_VERIFY_TRACES` | `INCAN_ENGINE_TRACE` for installation verification, which keeps each phase's channel under the run's `traces/` |
| `INCAN_RELINK_TRACE` | `INCAN_ENGINE_TRACE`, category `relink`, for the driver relink script |

`INCAN_TRACE_PARENT`, `INCAN_ENGINE_RUN` and `INCAN_ENGINE_REQUEST` are set by the programs that start other processes, to link their records, and `INCAN_RELEASE_TRACE_DIR` and `INCAN_RELEASE_TRACE_PARENT` by the release script, to file the spans of the verification it starts with its own; none of them is a switch to set by hand.

A requested trace that cannot be written produces one warning on stderr after command or program output. Write, text-bound, record-bound and invalid-span failures are reported without changing the command's exit status. A program terminated by a signal while Oven waits to report a failed trace returns the shell status `128 + signal`.

## Text encoding of output

On macOS, the commands, and `println` in a program, write UTF-8 to a file or a pipe.

On Windows, the commands, and `println` in a program, write UTF-8 to a file or a pipe. A console shows the text whole whatever its code page is.

Windows PowerShell 5.1 decodes native-program output with the console's code page for piping and redirection. [Preserve text in Windows PowerShell](../how-to/troubleshooting.md#preserve-text-in-windows-powershell) describes its UTF-8 setup.

`cmd` hands the bytes on as they are.

## Standard input of a program

On macOS, a program reads the bytes of a file or a pipe as they are. A line ending in CRLF keeps its carriage return, and a byte-order mark at the start stays as the first character, `U+FEFF`. Text that is not UTF-8 ends the read with an error.

On Windows, a program reads the bytes of a file or a pipe as they are. A line that ends in CRLF keeps the carriage return. A byte-order mark at the start stays as the first character, `U+FEFF`. Text that is not UTF-8 ends the read with an error. A console delivers typed and pasted letters whole at any code page, and Ctrl+Z at the start of a line followed by Enter ends the input. Windows PowerShell 5.1 replaces letters outside ASCII with `?` when it pipes text into a program, unless `$OutputEncoding` selects UTF-8.

## Exit codes

`0` indicates success, including help. Unknown commands, unknown options and commands given to the other name exit `2`; the error includes a help hint naming the invoked command. Invalid unit-command syntax also exits `2`. Other argument-value refusals, preparation and compilation failures return nonzero. `run` returns the program's status. `test` returns nonzero when any collected test fails.

`3` is a decision-required outcome: [storage admission](#storage-admission) refused a write, and the command stopped before writing it without removing stored content to make room. It is distinct from success and from failure; under `--format json` its document is printed on stdout.

[Diagnostic examples and recovery procedures](../how-to/troubleshooting.md#interpret-command-refusals) are documented separately.

The interrupt that ends `oven run` or `incan run` ends the program it started on every host. A launcher ended by force ends its program on Windows; on macOS and Linux the program keeps running.

macOS and Linux keep the lowest 8 bits of a program's exit code: `256` reads as `0`, and `-1` reads as `255`. `oven run` and `incan run` return those same statuses on macOS and Linux. A panic exits `101`.

Windows keeps all 32 bits of a program's exit code: `256` stays `256`, and `-1` reads as `4294967295` or `-1`, depending on the reader. A panic exits `101`. `oven run` and `incan run` return every bit of the program's code as the host reports it. Windows has no signals; a program that did not end by itself has one of these codes when it is started directly:

| Windows exit code | Meaning |
| --- | --- |
| `0xC000013A` | Ended by Ctrl+C or Ctrl+Break. |
| `0xC0000005` | Invalid memory access. |
| `0xC00000FD` | Stack overflow. |
| `0xC0000409` | Aborted. |
| `0xE0494E43` | Ended by Incan, for example at a time limit. |
| `1` | Ended by Task Manager or `taskkill`, or an ordinary failure of the program: the code does not tell them apart. |
