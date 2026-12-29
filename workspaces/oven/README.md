# Oven

Oven is the build system and the `incan` command line, written in Incan (DD-0008). It reads `loaf.toml`, resolves Loaves, plans each unit's Rust facet, orders and compiles units through `incan-rustc-driver`, and keeps the store. No Rust crate makes an Oven decision.

## Homes

| Module | Owns |
| --- | --- |
| `main.incn` | The `oven` and `incan` command lines: dispatch and failures for every command. |
| `unit_options.incn` | The options of the commands that describe a unit: one PATH, the profile, feature flags, substitutes, program entries and the other unit flags. |
| `surfaces.incn` | Which commands `oven` and which `incan` runs (RFC 118), the refusal for a command given to the other name, and the entry points installation exposes. |
| `graph_inspection.incn`, `graph_dependencies.incn`, `graph_incan.incn`, `graph_rust.incn`, `graph_loaves.incn`, `graph_cache.incn`, `graph_queries.incn` | Selecting inspection units, reading published Loaf graphs, caching legacy exports by input digest, and querying compiler-owned records. Incan facts come from the shared compiler exporter; Rust facts come from analysis in the installed rustc driver. |
| `unit.incn` | The unit description of a program, library or test unit: the typed unit record (`incan.compiler-unit/4`) the compiler reads instead of a manifest (`oven describe-unit PATH` prints its COMIC text). |
| `toolchain.incn` | The installed toolchain (`<installation>/toolchain.json`, `incan.toolchain/1`, with `<installation>` selected by the home's executable entry point): the compiler, the pinned sysroot it was built against, the ABI cache of its standard Rust crates (DD-0009), and the native closure every compiled unit links. |
| `toolchain_archive.incn` | Packing the installed toolchain's named artifacts and rewriting toolchain, registry and standard Loaf paths for relocation. |
| `incan_units.incn` | Preparing path libraries in dependency order, checking and compiling a described unit with the toolchain's compiler, and running the program it compiled (`incan check`, `incan run`, `incan build`). |
| `unit_freshness.incn` | Content fingerprints for prepared path libraries: selected unit inputs, source files, compiler inputs and reached Loaf artifacts. |
| `testing.incn` | Discovering test modules, then selecting, running and reporting the collected tests of compiled Incan and Rust harnesses, each in its own process (`incan test [PATH] [RUNNER OPTIONS] [UNIT OPTIONS]`). |
| `inline_source.incn` | Inline source for `incan run -c CODE`: the digest-named module file a direct run compiles. |
| `runner_options.incn`, `runner_selection.incn`, `runner_reports.incn` | The test runner options 0.5.1 accepts, `-k` and `-m` expressions with the seeded shuffle, and the console, JSON Lines, JUnit and durations reports. |
| `rust_units.incn` | Rust units: a local Loaf's Rust facet and the local facets it reaches, libraries in dependency order, one `rustc` per unit against compiled registry units (`incan build`). |
| `rust_build.incn` | The shared Rust build request: unit ordering, the externs and search directories each unit links, the pinned toolchain's libraries and `rustc` invocation. |
| `rust_binaries.incn` | A facet's binaries. A binary that links the toolchain's own `rustc_driver` gets a runpath to it and the identity it was built against. |
| `rust_manifest.incn` | A Loaf's Rust facet declaration: its library crate, binaries and toolchain requests. |
| `rust_registry.incn` | The registry closure a toolchain ships, and the registry units a build selects from it. |
| `intake.incn`, `manifest_intent.incn`, `manifest_models.incn`, `manifest_fields.incn`, `manifest_dependencies.incn`, `manifest_environments.incn`, `manifest_features.incn`, `manifest_tables.incn`, `manifest_tool.incn`, `manifest_tolerance.incn`, `workspace_inheritance.incn`, `manifest_errors.incn` | Reading `loaf.toml`: the package, its scripts and features, its path, Rust-facet and registry dependencies (standard packages are ambient, never declared), its source root, contract model bundles and C headers. Every refusal names the manifest, the field path and its TOML location. |
| `store_path_conversion.incn` | The one boundary adapter between Oven's `std.fs.Path` values and the private path type of the store substrate in `incan_platform.store`; Oven keeps store policy, while the platform owns snapshots, transactions, payloads, repair and collection. |
| `features.incn` | Project feature requests and the Incan view of the shared local facet graph (RFC 114). |
| `home.incn` | The home (`INCAN_HOME`) and the artifact layout of standard packages and path dependencies; the toolchain's standard packages. |
| `json_fields.incn`, `semver_req.incn` | Typed JSON fields and version requirement checks for prepared registry units. |
| `rust_source.incn`, `rust_activation.incn`, `cfg_predicate.incn`, `loaf_local_graph.incn` | The shared local graph: dependency declarations, `cfg` and target predicates, per-unit activation and feature propagation, keeping host and target separate. |

`test_*.incn` hold each module's tests; `freshness_fixtures.incn` holds the scratch project and toolchain the unit freshness tests share.

## Test units

`incan test tests/test_example.incn` takes the same profile and feature options as `incan run`. Oven describes the file as a `test` unit and compiles it through the same compiler entry as programs and libraries. The compiler writes the collected case names, native entry names and `std.testing` marker metadata beside the binary in `<binary>.tests.crumb`. Oven prints one outcome per case and exits 1 for failures or unexpected passes. Skipped tests are never executed. Oven captures test stdout and stderr by default and reports output from unexpected failures on stderr.

Test parameters name fixtures or arguments supplied by `@parametrize`. Parametrization collects each argument set as a separate named case. Oven normally runs each case in its own native harness process. Cases in a file that uses a module- or session-scoped fixture share a process. With one job, files that use the same plain session-scoped fixture from `conftest.incn` share a process and one fixture instance. The [testing reference](../docs-site/docs/language/reference/stdlib/testing.md#fixtures-and-parametrization) describes fixture lifetimes and case selection.

## Building

`incan toolchain pack OUT` writes the installed toolchain to a `.tar`, `.tar.gz` or `.tar.zst` archive. It includes the named driver and Rust ABI caches, compiled standard Loaves, runtime native dependencies and prepared registry units. Paths in the toolchain manifest, registry closure and Loaf native closures are relative to their containing directories. Rust's sysroot and the driver's local identity proof are not archived. Packing requires `tar` with support for the selected compression format.

`incan toolchain install ARCHIVE` extracts the archive into staging beside `$INCAN_HOME/toolchains/`, refuses a mismatched toolchain name, creates its `sysroot` link and invokes the staged driver with `--identity SYSROOT`. The local sysroot comes from `INCAN_SYSROOT`, otherwise `rustup run 1.98.0 rustc --print sysroot`, otherwise `rustc --print sysroot`. Install the matching Rust 1.98.0 toolchain with `rustc-dev` first. Only successful identity verification replaces an existing installation; a refusal preserves it.

Until a dev.8 toolchain builds itself, the frozen dev.7 compiler builds Oven: `incan build src/main.incn` in this directory produces the `incan` program. Its standard packages come from `INCAN_STDLIB`.

`incan run` and `incan check` need an installed toolchain: its `toolchain.json` names `incan-rustc-driver` and the closure of the runtime and the standard packages' Rust crates, and the standard packages' Loaves sit in the toolchain's `loaves/` directory.

`incan run`, `incan check` and `incan build` compile active path dependencies before their consumer, stopping on the first dependency refusal. Each library receives the features unified across the root project's selected graph, with declared aliases and inactive optional edges preserved, and writes its library artifact set under the root's `target/incan/loaves/<generated-package>/<profile>` directory. The package folder uses the bounded naming rule described in [Build artifact storage](../docs-site/docs/tooling/explanation/generated_build_storage.md); `oven describe-unit PATH` reports its exact directory. A successful input fingerprint beside the complete artifact set allows unchanged libraries to be reused. Source additions, removals, content changes, feature changes and changed dependency artifacts invalidate that fingerprint. `describe-unit` describes units without compiling Incan libraries.

`incan build PATH` compiles an Incan source file without running it. A directory selects `src/lib.incn` when present, otherwise `src/main.incn`. A Rust project uses the prepared registry units named by the installed toolchain.

## Inspecting source relationships

Run `incan inspect codegraph PATH --format jsonl` for a source file or project. `--format json` returns an array of the same records. A Rust source path selects its owning Loaf; a Rust project exports its own units and reads dependency graphs from their Loaf artifacts. A legacy source-backed dependency without a graph receives one cached checking-only export. Registry artifacts that do not yet ship a graph remain external references; source-free artifacts cannot be reconstructed by inspection.

Use `--query defs|refs|callers|callees|imports TERM` instead of `--format` to print one `kind identity file:line` line per hit. A term is an exact short name, qualified declaration name or full exported graph ID; ambiguous short names include their matching declarations. Imports select module names. For example, `incan inspect codegraph loaves/toolchain/incan-rustc-driver --query callers resolve_rust_facts` finds callers across its local closure. Query locations are relative to the repository, or the owning project outside a repository. Queries default to 20 hits; `--limit N` accepts a nonnegative integer and appends `… N more` when hits are omitted. Definitions carry span-free `stable_identity` values. Spans remain source anchors, independent of those identities.

Incan builds skip codegraph projection. Inspection checks source on demand and retains its graph under a key covering the compiler, unit, source and dependency inputs; unchanged requests reuse that graph. The LSP projects its checked editor buffers on request. `incan build path/to/lib.incn --codegraph` explicitly publishes an `.incngraph` file under the package's artifact stem beside the native artifacts for consumers that need inspection without source. A current library exports through the same checked inspection cache without recompiling native code; separate proofs bind both artifacts to their exact inputs. Graphs retain span-free declaration IDs and Loaf-relative source paths. Rust compilation still collects its graph during ordinary rustc analysis. The kernel owns the versioned index of independent Crumb rows; JSON is generated only for query/export output. Inspection rejects unsupported versions and malformed records rather than replacing a published graph with source facts.

Own-unit and legacy graphs are cached under the requesting project's `target/incan/codegraph/`, one entry per unit. Source and dependency digests invalidate changed exports; published dependency graphs remain authoritative until rebuilt. Completed query answers are keyed by graph contents and arguments.

Export is tolerant by default (RFC 106, "Checked and tolerant export"). A unit that fails checking contributes only its parseable facts, with no checked signatures and no resolved call or reference edges; its hits end in `(unchecked)`, it publishes no interface for its dependents, and every inspection prints one stderr warning line naming the unit and its first diagnostic. A Rust unit that rustc refuses has no parse-only facts and contributes none. Either outcome is cached with the unit's digest, so one bad unit never forces another unit to be exported again. `--strict` refuses instead, listing every unchecked unit's diagnostics. The header's `mode` is `allow_errors` or `strict`, and its `degraded` is true while any selected unit is unchecked. An abnormal compiler exit fails the command and caches nothing.

Rust receiver types and signatures use canonical crate-qualified paths so a consumer's method target links to the defining crate's declaration. Rust call records with `kind: indirect` have no proved target; `virtual_method` names a trait requirement rather than a set of possible implementors. These records describe a lower bound on reachability, never proof that an unlisted implementation cannot be called.

Incan libraries without published graphs are checked in dependency order. Each checking pass supplies both its source graph and a checking-only interface under the inspection cache. Vocabulary providers require execution, so their dependency closure is prepared through the ordinary library build before checking the consumer. Other Incan inspection passes produce no native publication. Rust checking may need a native library for an Incan dependency: inspection uses an exact library recorded by the project's successful `incan build` in `target/incan/rust/<profile>/units.crumb`, or an explicitly installed toolchain extern, and refuses if neither is available. A bootstrap-emitted Rust graph cannot replace the authored Incan graph: publication must include the Incan manifest and complete artifact set. Source projections do not assert source/artifact equivalence.

Projects can include source context that their binary does not statically link:

```toml
[tool.incan.codegraph]
sources = ["relative/path/to/runtime"]
```

These projects contribute their Incan graphs without changing compilation dependencies. Paths resolve relative to the declaring project; a cycle is refused. The compiler uses this to include its native runtime's authored source. `--substitute NAME=DIR` remains an explicit build-graph selection, as for `incan build`; inspection uses the installed toolchain's rustc without requiring `RUSTC`. Checking-only export still observes checker admission limits: the current compiler source closure refuses an unadmitted `NativeUnionDeclaration::clone`, and the runtime source refuses slice `to_vec` and `str::split_whitespace`. A published authored Loaf graph avoids rechecking its dependency source.

## Records engine control channel

The Records engine is Oven's only build engine: `run`, `check`, `test`, `build`, `describe-unit` and `inspect run ID --proofs` reach it, and `oven owner stop` and re-admission stop it. `test` and a direct or inline `run` prepare their unit in the command itself.

Oven carries the internal `--internal-engine` service entry. Its inputs are the physical store directory, full store identity, profile, service generation, compiler generation and idle timeout in seconds. The service holds a store-level lifetime lock, authenticates Unix peer credentials and the complete `Hello` identity, and retires after 600 seconds without a client, request, worker, effect or reader pin. Explicit internal timeout arguments support lifecycle tests. Runtime socket names remain short when the store directory is deep. Windows transport has not been qualified.

The transport is the `ipc` module of the platform Loaf, `incan_platform` in `loaves/platform`: Unix connections and listeners, bounded reads and length-framed writes, data-credit windows and OS peer identity. It carries bytes only. `engine_wire.incn` and `engine_messages.incn` define the 64-byte `incan.engine/1` header and every versioned message family. `engine_channel.incn` owns session and sequence checks and keeps eight data credits per direction in the platform's credit windows. Its `Blocked` outcome applies back-pressure before encoding or retaining the caller's message; synchronous control frames bypass exhausted data credits. There is no outgoing message queue.

The service handles negotiation, submission, events, completion, interest cancellation, execution pins, publication resolution, drain and stop. A file submission names its absolute source in `requested_roots`, its project view in `view`, and `debug` or `release` in `input_selection`; additional build options are currently refused. `Accepted` precedes metadata-first capture. `Captured` names the actual epoch identity and committed snapshot. `engine_epochs.incn` stores capture revisions and their selected heads in the same record store, so a service restart can reuse capture evidence without retaining a decoded epoch while idle. The unit producer captures the existing conservative authored inventory, including additions; per-import reach remains a later producer boundary. Build and run capture the same program inputs.

`engine_programs.incn` prepares or reuses the native unit under its RFC 124 identity. A successful build revalidates the inputs before publication. Compiler records include each declaration's checked values and Body IR, plus lowering demands and Plan records. The publication also stores a finalized native descriptor and selects its exact payload in the caller's view. `engine_actions.incn` holds a store lease before returning `Complete`. `Pin` confirms the caller's result, and `Release` or disconnection drops its interest. The CLI keeps that interest while it runs and waits for the child. `Resolve` reports whether a native descriptor publication committed.

`oven bakery gc` explicitly collects unreachable payloads and store layouts and removes abandoned staging. Current views, leased snapshots, and preparations retain the storage they name.

`engine_client.incn` records the compiler's admitted content identity once per installed pin and checks only the pin on an unchanged request. A native descriptor hit avoids native preparation and compiler activation. `--engine-report` explicitly retains and prints a report from `engine_proofs.incn`; an ordinary unchanged request does not retain a report. Its capture counters describe capture operations, not compiler reads of frozen facts. The CLI reference lists the report schema.

Run `incan test src/test_engine_protocol.incn` with the newly built Oven installed in `INCAN_HOME/bin/incan`, or set `OVEN_ENGINE_BINARY` to that Oven executable. The tests exercise real concurrent service starts and idle exit as well as binary framing, all message codecs, credit pressure, identity checks and lifecycle state.
