# Rust in a Loaf

A Rust facet is a Rust compilation unit declared by `loaf.toml`. Oven selects the pinned Rust compiler and the Loaf dependency graph. `Cargo.toml`, `Cargo.lock` and a neighboring `build.rs` supply no build instructions. Oven never invokes Cargo.

## Source directories

Incan and Rust source walks skip hidden directories, `node_modules` and nested Loaves, whose directories contain their own `loaf.toml`. A directory named `target` is skipped only when its parent contains `loaf.toml` or `Cargo.toml`. A `target` directory elsewhere, including `src/target`, belongs to the selected source tree.

## Library and binary declarations

| Key | Type and default | Contract |
| --- | --- | --- |
| `rust.name` | String; the project identity's final component with hyphens replaced by underscores | Rust crate name, which `rust::` imports name. When it is the package's native crate name, the Loaf's Incan library is compiled under a distinct crate name ([package executable representation](package_executable_representation.md)), so a unit links both. |
| `rust.type` | String; `lib` | `lib` or `proc-macro`. A procedural macro compiles for the build host. |
| `rust.edition` | String; `build.rust-edition`, otherwise `2024` | `2015`, `2018`, `2021` or `2024`. |
| `rust.source.root` | String; the project directory | Project-relative root containing the library at `src/lib.rs`. Explicit Rust and Incan roots must neither overlap nor contain one another. An explicit Rust root confines all compiler reads. |
| `rust.source.inputs` | Array of distinct file paths; empty | Files the Rust compiler or its procedural macros may read, relative to `loaf.toml`. A file outside the selected `.rs` tree must be listed here unless it is selected by a literal Rust file input or by the selected test unit's inputs described below. Publication and copy admission archive every listed file. Missing files, symbolic links, duplicate paths and files outside the project are refused. Files rustc reads enter the unit's input identity; all declared inputs enter a governed procedural-macro compiler's input identity. |
| `rust.lib` | Table, or a one-element array of tables | A table accepts `unstable_features`. The array form `[[rust.lib]]` requires `path = "src/lib.rs"` and accepts no other field; it names the conventional library under the selected Rust source root. An empty array, multiple entries or another path is refused. |
| `rust.lib.unstable_features` | Array of distinct Rust identifiers; empty | Unstable compiler features enabled for this library and its unit-test harness. Part of the library's compilation identity. `rust.lib` does not replace library source discovery. |
| `rust.build-script` | Boolean; `false` | Upstream build-script inventory. A local `true` is refused; an adopted Loaf requires an exact recorded build fact for its selected binding. This key never authorizes script execution. |
| `rust.bin` | Array of tables; empty | Additional binary roles, with the fields below. |
| `rust.lints` | Table; empty | Per-Loaf Rust and Clippy lint levels, with the fields below. |

Each `[[rust.bin]]` requires `name` and `path` strings. `path` is relative to the project. Its optional arrays `unstable_features`, `toolchain_components` and `sysroot_dependencies` default to empty and have the same value constraints as the corresponding hyphenated [`[build]` fields](project_configuration.md#build). They grant access to that binary only. Other binary fields are refused.

```toml
[project]
name = "counter"
version = "1.0.0"

[rust]
type = "lib"
edition = "2024"

[[rust.bin]]
name = "counter"
path = "src/main.rs"
```

A Rust library is an input to its consumers through the selected Loaf dependency. `cdylib` and `staticlib` products are not supported in 0.6; their declarations are refused. `rlib` is spelled `lib` in the manifest. `dylib` is excluded. See [native library boundaries](../explanation/projects_today.md#native-library-boundaries). Binary roles use `[[rust.bin]]`, never `rust.type = 'bin'`.

## Source inputs

Literal paths in `include_str!`, `include_bytes!`, `include!` and `#[path = "…"]` select existing files relative to the containing Rust file; `#[path]` inside an inline module includes that module's directory. Publication, copy admission and pinned Git source selection carry these files without an `inputs` entry. A compile that can load a procedural macro is contained by default. Of the Loaf's files it may read exactly these, the unit's `.rs` files and the files in `inputs`, each granted by name and never by folder; editing one of them rebuilds the unit. Newly selected `.rs` files select their literal inputs in turn. Plain and raw string literals are recognized after comments are discarded. A file also listed in `inputs` is carried once. Absolute file inputs and absolute inline directory attributes used by a file input are refused. Existing targets outside the Loaf are refused before packing or copying, naming the Rust file, line and literal path. Selected files and every traversed parent, including a parent canceled by `..`, must not be symbolic links. A path that needs an empty directory with no selected file beneath it is refused. `oven.lock` is the generated closure lock and cannot also be a Rust source input. See [source-input preparation](../how-to/dependencies.md#prepare-source-inputs-for-copying-and-publication) and [source-archive boundaries](../explanation/projects_today.md#source-archive-boundaries).

Paths computed with `concat!`, `env!` or another macro are not discovered statically. Their files, and files a procedural macro opens itself, are the only ones that still require `rust.source.inputs`; a contained compile is refused such a file, and when the compiler's message names it the refusal gives the `inputs` line to add. For a Rust filename other than `mod.rs`, inline path inputs are selected in both the ordinary-module and explicitly located module contexts when those targets exist.

Before packing, copy admission and pinned Git selection, the inputs of the code a library always compiles are checked. A Loaf without a library is checked from its `rust.bin` entries. Conditions are not evaluated: an input reached only under an attribute such as `cfg`, `cfg_attr`, `test`, `feature` or a macro's, inside a macro definition or macro call, or in a file no unconditional `mod`, `#[path]` or `include!` reaches is not checked before packing, and rustc reports it if a compilation needs it. An inner attribute of that kind covers the whole file or block it stands in: a file that starts with `#![feature(…)]` or `#![cfg_attr(…)]` is not checked, nor is a file reached only through it. A checked input is refused with its Rust file and line in these cases:

| Input | Refused when |
| --- | --- |
| Literal path | It names no file. |
| `concat!` of string literals, with or without a leading `env!("CARGO_MANIFEST_DIR")` | The file is missing. |
| The same | The file is outside the Loaf. |
| The same | The file is in the Loaf, and is not an `.rs` source, a literal input or listed in `inputs`. |
| Any other expression | `inputs` is empty. |

A path under `env!("OUT_DIR")` names a build product and is not checked. See [source-input refusals](../how-to/troubleshooting.md#resolve-a-rust-source-input-refusal) for repairs.

Literal input paths must match the stored case of every component. `OVEN-SOURCE-CASE` names the stored spelling to use.

## Dependency roles and features

Production requirements use [`[dependencies]`](project_configuration.md#dependencies): the entry key is the Rust extern name, and a requirement identifies a Loaf. Local path origins and selected registry Loaves use that same grammar. Features, optional activation, target conditions and the selected host or target belong to the compilation unit's identity. Procedural-macro dependencies are built for the host. Ordinary builds select compiled registry units already admitted to the installed toolchain without contacting a registry. An unavailable unit is refused with its requirement, identifying that selection used installed compiled units without consulting a registry. See [dependency troubleshooting](../how-to/troubleshooting.md#inspect-selected-dependencies).

Development requirements use `[envs.test.dependencies]`. The root's test overlay applies to its unit-test harness and test roles. An ordinary build omits it; a dependency's test overlay does not propagate to consumers. Build-script dependency roles (`[build-dependencies]` and `[rust.build-dependencies]`) are not supported in 0.6; their declarations are refused. A `build.rs` remains inert even when it contains valid Rust or is present alongside a Rust facet.

## Lock selection and reuse

`oven lock` records the selected graph in `oven.lock`. A Rust build leaves that file unchanged, or absent when no lock exists. `--locked` requires a current lock and refuses a changed feature selection with a request to run `oven lock`. Moving the complete project, including its lock and build view, preserves locked selection and reuse. Editing an unselected `Cargo.toml`, `Cargo.lock` or `build.rs` changes no Rust compilation input; editing the library source selects its corresponding compiled result. See the [lock file contract](lock_file.md).

## Rust tests

`incan test` and `oven test` compile unit-test harnesses for the selected Rust library and binaries. They also select conventional integration harnesses at `tests/<name>.rs` and `tests/<name>/main.rs` beneath the Rust facet root (`rust.source.root`, or the project directory). Integration harness names are `<name>`; selecting both forms with the same name is refused. Each integration harness is a separate target-domain test crate linked to the production library. A procedural macro's production library compiles for the host, while its integration harness compiles for the target.

A selected harness and the files rustc reports it includes are that test unit's inputs without restatement in `rust.source.inputs`. Each additional test input must be a regular file inside the same Loaf, without symbolic links, outside hidden directories, build outputs, vendored packages and nested Loaves. The dependency scan must name the selected harness itself. This rule admits only that harness's observed inputs; neighboring files and directories receive no read admission. Explicit `rust.source.root` confinement and admitted-copy source constraints still apply. An ordinary build selects and admits no test inputs. This test operation selects neither `examples/` nor `benches/`.

The `test` environment applies to the root's harnesses. Test reporting includes passing and failing Rust tests; a failing test makes the command fail. `--rust-only` excludes Incan tests, and `--fail-on-empty` refuses a selection with no tests.

## Native linkage and generated inputs

Native link work is carried by an adopted Loaf's recorded build facts, selected for its exact toolchain, target, profile and feature set. An authenticated publisher may compile the fact's declared C/C++/assembly sources with its identified tool owner and produce the named static archive. The selected archive's publication and digest are inputs to the Rust unit. Consumers use admitted products; they do not execute publisher link work or an upstream build script. See the [publisher command contract](cli_reference.md#oven-compile-closure).

Local `[[rust.link]]` tables are not supported in 0.6; their declarations are refused. Native search folders and arbitrary linker flags are outside the local manifest envelope. A system library is not declared as an absolute machine path in `loaf.toml`. A local manifest cannot authorize publisher work by copying `[[rust.facts]]` from a registry manifest.

## Lint declarations

`[rust.lints]` accepts only `rust` and `clippy` subtables. Each entry is a lint or group name without a tool prefix and maps to `allow`, `warn`, `deny` or `forbid`, or to a table containing required `level` and optional integer `priority` (default `0`). Unknown tools, levels and entry fields are refused. `expect` is a source attribute and has no command-line form.

`oven lint` passes levels after the unit's own arguments as `-A`, `-W`, `-D` and `-F`, lowest priority first and then by lint name. A crate's own lint attributes still apply. A Loaf's table applies to its units only.

```toml
[rust.lints.rust]
unsafe_code = "forbid"
warnings = "deny"

[rust.lints.clippy]
pedantic = { level = "warn", priority = -1 }
needless_return = "allow"
```

## Refusals

Manifest diagnostics identify the manifest location and field. These declarations are refused:

| Declaration | Refusal condition |
| --- | --- |
| `rust.type = 'rlib'` | The accepted manifest spelling is `lib`. |
| `rust.type = 'dylib'` | Dynamic Rust libraries are outside the local manifest contract. |
| `rust.type = 'cdylib'` or `rust.type = 'staticlib'` | These product types are unsupported. |
| Another library type, including `bin` | Only `lib` and `proc-macro` are accepted. Binary roles require `[[rust.bin]]`. |
| `[rust.build-dependencies]` or `[build-dependencies]` | Build-script dependency roles are unsupported, including empty tables. |
| `[[rust.link]]`, including an empty array | Local native-link declarations are unsupported. |
| Local `rust.build-script = true` | A local manifest cannot authorize build-script execution. |
| An unsupported Rust edition | Only the editions listed under [library and binary declarations](#library-and-binary-declarations) are accepted. |
| Another unsupported field | The field is outside the accepted manifest tables. |

See [Rust-facet troubleshooting](../how-to/troubleshooting.md#resolve-a-rust-facet-declaration-refusal) for diagnostic examples and repairs.

Malformed declarations are refused at the field requiring a different type, a required value or a nonempty string, before the corresponding semantic refusal. Retired development-dependency spellings name the replacement `[envs.test.dependencies]` entry. Source, dependency and toolchain access constraints also apply as specified in [project configuration](project_configuration.md).
