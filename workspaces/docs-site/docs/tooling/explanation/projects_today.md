# Projects and Loaves

An Incan project combines authored source and a `loaf.toml` identity. Oven discovers the source's project, resolves active local dependencies and features, and describes one compilation unit. The compiler receives that description rather than independently interpreting the project manifest.

## One native compilation path

The checker owns semantic facts and Body IR. Incan lowering reads those facts and constructs a native plan; the driver adapts the plan to the pinned Rust compiler's MIR. Normal builds produce machine code without generating a Rust project.

Standard packages follow the same library boundary as other Loaves. They publish compiled native artifacts and checked sidecars. Imports retain their `std.*` spelling, while the toolchain supplies the packages for the selected profile.

## Preparation and reuse

Oven prepares path libraries before their consumers. Unchanged executables, checked records and native results are retained on disk. An engine serves the `run`, `check` and `build` requests of one Bakery and keeps running between commands. It ends once it has served nothing for ten minutes, or when [`oven owner stop`](../reference/cli_reference.md#oven-owner-stop) stops it. `oven test` prepares its test modules in the command itself and uses the engine only for the project library they link. Input changes invalidate reuse; test results themselves are never cached.

`INCAN_ENGINE_TRACE` records `reused` or `compiled (...)` decisions as `reason` records in its directory.

## Project-owned and installed artifacts

Executables belong under the project's `target/incan/<profile>/bin/`. Active path dependency artifacts belong under the root consumer's `target/incan/loaves/<generated-package>/<profile>/`. Standard-package artifacts belong in the selected toolchain home. [Build artifact storage](generated_build_storage.md) explains generated names; `oven describe-unit PATH` reports the selected Loaf directories.

This separates source ownership from reusable native outputs. Editing an artifact is not an edit to its source. Source and manifests remain the inputs to subsequent compilation.

## Source names across hosts

The [source-name rules](../reference/project_configuration.md#names-of-a-sources-files) keep source archives portable across file systems. Windows and macOS can read two such names as one file: a second entry would replace the first or merge into its folder, and the tree on disk would differ from the tree whose digest was checked.

## Source archive boundaries

A source archive carries regular files only. It can materialize a directory only when a selected file lies beneath it. This is why a literal path through an otherwise empty directory cannot be reproduced from the archive, even when `..` cancels that directory before reaching the input file.

Literal C includes and Rust file inputs are interpreted from their original paths before directory cancellation. A link or a path that leaves the Loaf and returns would otherwise hide the source traversal from the copied archive. The [source-input how-to](../how-to/dependencies.md#prepare-source-inputs-for-copying-and-publication) shows how to prepare such inputs.

## Native library boundaries

Rust's dynamic-library format has no stable interface between compiler versions. This is why a local Rust facet excludes `dylib`; [Rust in a Loaf](../reference/rust_in_a_loaf.md#library-and-binary-declarations) lists the accepted library and binary declarations.

For a task-oriented walkthrough, see [Getting started](../tutorials/getting_started.md). For accepted manifest fields and CLI behavior, see [Project configuration](../reference/project_configuration.md) and [CLI reference](../reference/cli_reference.md).
