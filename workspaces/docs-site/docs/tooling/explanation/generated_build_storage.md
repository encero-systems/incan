# Build artifact storage

Oven keeps native build artifacts in the project or installed toolchain that owns them. It does not materialize a generated Cargo project or manage a generated-Cargo cache.

| Artifact | Location |
| --- | --- |
| Program executable | `<project>/target/incan/<profile>/bin/<crate>` |
| Test executable of one test file | `<project>/target/incan/<profile>/tests/<file stem>/<crate>` |
| Path dependency library and sidecars | `<consumer>/target/incan/loaves/<package>/<profile>/` |
| Standard package library and sidecars | `<home>/toolchains/<version>/loaves/<package>/<profile>/` |
| Unit input observations | `<project>/target/incan/observations/` |
| Graph inspection cache | `<project>/target/incan/codegraph/` |
| Compiler worker locks and console sinks | `<home>/owners/` |

A library's native output and checked sidecars form one artifact set. Copying only an rlib or only an `.incnlib` does not preserve the package. Toolchain packing collects the installed closure and rewrites its path-bearing documents for relocation.

A native support producer also retains a content proof alongside its local filesystem stamp. When its artifact store moves, Oven can validate the same source project, pinned compiler and SDK, build arguments, environment, exact dependency bytes and complete output bytes before recording the new filesystem identities. This preserves one native producer without treating copied files as unchanged by their old inode records. Missing proofs or changed inputs and outputs still refuse reuse; a changed graph observer refreshes the checked graph separately.

Input-observation ledgers, source graphs, retained import lists, native dependency scans and Rust unit preparation memos supply no reusable state when their stored representation cannot be read. Their producers then do the missing work. Decoded content checks, including carrier digests and binding validation, still refuse invalid content. Library artifacts and store records use their authenticated admission rules.

Executable reuse depends on observed input and output identities. Replacing a file can invalidate reuse even when its length and modification time match. Owner reuse avoids repeated preparation; it does not skip fresh program or test execution.

Stop commands using a generated tree before removing it. Keep source, manifests and installed standard packages separate from disposable project build output. Use `oven bakery status` to inspect the shared Bakery and `oven bakery gc` to collect eligible entries.

Local Rust unit scheduling keeps one typed `compile-memory-<facet slot>.crumb` record beside the consuming project's Rust compile records for each profile. It holds the most recent successful native Rust compile's process-tree peak and elapsed time. Compiler, target, source owner, home and LLVM worker width bound its reuse; a narrow worker's peak does not supply a wider admission, which uses the conservative default; a replay does not replace a compile measurement. Admission adds a 25 percent margin to that peak. Units without a matching record use a conservative source-size estimate with an 8 GiB debug floor or 12 GiB release floor. These estimates govern concurrent admission; they do not establish that a compile meets a performance budget. Incan facade units retain the source/profile default because their shared compiler may live outside the caller's process tree. A unit larger than the scheduler's memory limit runs alone and reports that fact once. An unreadable estimate record supplies no measurement, so admission uses the conservative default until a successful compile replaces that record. A decoded record with an invalid peak or elapsed time still refuses admission. Removing disposable project build output removes these estimates with it.
