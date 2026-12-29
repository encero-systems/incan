# Build artifact storage

Oven keeps native build artifacts in the project or installed toolchain that owns them. It does not materialize a generated Cargo project or manage a generated-Cargo cache.

The following locations describe host builds. `<profile>` is the selected build profile. `<installation>` is the installed toolchain directory selected by the home's executable entry point.

| Artifact | Location |
| --- | --- |
| Program executable | `<project>/target/incan/<profile>/bin/<executable>` |
| Test executable of one test file | `<project>/target/incan/<profile>/tests/<generated-source>/<generated-crate>` |
| Path dependency library and sidecars | `<consumer>/target/incan/loaves/<generated-package>/<profile>/` |
| Standard package library and sidecars | `<installation>/loaves/<artifact-stem>/<profile>/` |
| Unit input observations | `<project>/target/incan/observations/` |
| Graph inspection cache | `<project>/target/incan/codegraph/` |
| Vocabulary provider lock | `<project>/target/incan/vocabulary/providers.lock.json` |
| Vocabulary response evidence | `<project>/target/incan/vocab-responses/evidence.jsonl` |
| Compiler worker locks and console sinks | `<home>/owners/` |
| Verified release signer record | `<installation>/.admitted/release-signer.json` |

Oven and the native compiler form generated package, test and private compilation names from a readable prefix of at most 16 bytes, followed by a hyphen and the full SHA-256 digest of the complete identity. The prefix keeps ASCII letters, digits, hyphens and underscores and replaces other bytes with underscores. It is only a reading aid: the digest includes the whole identity, including anything beyond the prefix. This keeps long or scoped names inside file-system limits and keeps distinct identities apart even when their readable prefixes match. The generated component is at most 81 bytes before a fixed suffix; readers do not recover an identity from it or try an unshortened name. A test folder uses its source stem as that identity, with `-batch` added for a batch, and its executable uses the native crate name. A dependency folder uses the full package identity.

Public output names retain their spelling. `<executable>` is the native crate name unless a project's multiple program declarations select a script name. Windows adds `.exe` to program and test executables; a `--no-link` build adds `.link-plan` to the selected executable name. Library sidecars use `<artifact-stem>`: an unscoped package's name, or `__incan_loaf_` followed by the unpadded lowercase base32 encoding of a scoped package's complete UTF-8 bytes. The native archive uses the [library's crate name](../reference/package_executable_representation.md). These public names are checked against the file-name byte limit rather than shortened.

For another target, program and test views use `target/incan/<target>/<profile>/`. Dependency libraries use `loaves/<generated-package>/<target>/<profile>/` beneath the consumer's `target/incan/`; Rust facets use `target/incan/rust/<target>/<profile>/`. Standard artifacts come from the selected target's support installation. These generated internal locations may change. Use `oven describe-unit PATH` for the selected Loaf directories, `oven describe-unit PATH --executable` for a program's output path, and `oven build PATH --report json` for the build's reported artifacts.

The home's `bin/incan` entry selects a verified installation under `toolchains/`; `bin/oven` follows the same selection. The installation folder has a generated name, and a verified release's signer record lives with that installation. `incan tools doctor` reports the home and its entry points.

A library's native output and checked sidecars form one artifact set. Copying only an rlib or only an `.incnlib` does not preserve the package. Toolchain packing collects the installed closure and rewrites its path-bearing documents for relocation.

Rebuilding an installed native library needs its shipped source. A missing source is reported as `installed native NAME cannot rebuild because shipped source is missing: PATH`.

A native support producer also retains a content proof alongside its local filesystem stamp. When its artifact store moves, Oven can validate the same source project, pinned compiler and SDK, build arguments, environment, exact dependency bytes and complete output bytes before recording the new filesystem identities. This preserves one native producer without treating copied files as unchanged by their old inode records. Missing proofs or changed inputs and outputs still refuse reuse; a changed graph observer refreshes the checked graph separately.

Input-observation ledgers, source graphs, retained import lists, native dependency scans and Rust unit preparation memos supply no reusable state when their stored representation cannot be read. Their producers then do the missing work. Decoded content checks, including carrier digests and binding validation, still refuse invalid content. Library artifacts and store records use their authenticated admission rules.

Executable reuse depends on observed input and output identities. Replacing a file can invalidate reuse even when its length and modification time match. Owner reuse avoids repeated preparation; it does not skip fresh program or test execution.

Stop commands using a generated tree before removing it. Keep source, manifests and installed standard packages separate from disposable project build output. The Bakery location is selected by `INCAN_BAKERY`, then `[storage] root` in the home's `config.toml`, then `<home>/bakery`; the toolchain selects its store generation inside that location. Its native payload and staging names are generated internals. Active write reservations live under `<bakery>/reservations/` until their bake seals or its staging directory is removed. Execution leases live under `<bakery>/unit-leases/`, and graph exports are linked through `<bakery>/graphs/`. Collection also removes disposable graph-export views at `<home>/cache/codegraph-exports/`. Use `oven bakery status` to report the selected store and `oven bakery gc` to collect eligible entries.

Local Rust unit scheduling keeps one typed `compile-memory-<facet slot>.crumb` record beside the consuming project's Rust compile records for each profile. It holds the most recent successful native Rust compile's process-tree peak and elapsed time. Compiler, target, source owner, home and LLVM worker width bound its reuse; a narrow worker's peak does not supply a wider admission, which uses the conservative default; a replay does not replace a compile measurement. Admission adds a 25 percent margin to that peak. Units without a matching record use a conservative source-size estimate with an 8 GiB debug floor or 12 GiB release floor. These estimates govern concurrent admission; they do not establish that a compile meets a performance budget. Incan facade units retain the source/profile default because their shared compiler may live outside the caller's process tree. A unit larger than the scheduler's memory limit runs alone and reports that fact once. An unreadable estimate record supplies no measurement, so admission uses the conservative default until a successful compile replaces that record. A decoded record with an invalid peak or elapsed time still refuses admission. Removing disposable project build output removes these estimates with it.
