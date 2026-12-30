# Troubleshoot an Incan command

## Verify the executable

Run `incan --version`. `incan --help` lists the command synopses, and `incan COMMAND --help` prints one command's options. The [CLI reference](../reference/cli_reference.md) lists accepted signatures.

## Interpret command refusals

Use the refusal condition and exit status in the [CLI reference](../reference/cli_reference.md) when automating a command. The messages below are examples for recognizing a problem; their wording is not a contract and can change. They carry no stable public diagnostic code unless the command reports one separately.

| Example message | What to check next |
| --- | --- |
| `requires exactly one workspace member; select one with --member NAME_OR_PATH` | Select one member for `run` or a member-local version change with `--member NAME_OR_PATH`. |
| ``project name `NAME` is not a Loaf name: REASON; choose one with --name`` | Correct the invalid name using `--name`; the reason identifies the naming constraint. |
| `project directory 'DIR' already exists and is not empty (use --force to reuse it)` | Check the directory before deciding whether `oven new --force` should overwrite its starter files. |
| `manifest already exists at 'PATH'` | Check the existing manifest before choosing whether `oven init --force` should replace it. |
| `no loaf.toml in PATH` | Point the project command at a directory containing `loaf.toml`. |
| ``no loaf.toml found; run `oven init` or `oven new NAME` to create a project`` | Move to an existing project or create the project you intend to use. |
| `PATH: no such source file or Loaf directory` | Correct the supplied path; use a source file to select a unit explicitly. |
| `--codegraph requires an Incan library build` | Select the library's `lib.incn` when requesting `--codegraph`. |
| `segment does not match its digest` | Run `oven bakery verify` to identify damage. Repair a named payload only from replacement bytes matching its committed digest, using `oven bakery repair-payload SHA256 FILE`; that command does not repair record segments. |
| ``checked registry `IDENTITY` was not found; available registries: ...`` | Use one of the reported package-qualified registry identities. |
| ``model `MODEL` was not found in checked model metadata for PATH (available: ...)`` | Select an available model name from the reported library or bundle. |
| `no loaf.toml at or above PATH` | Correct the project location supplied to feature inspection. |
| `OVEN_BODY_REFUSALS must be default or list` | Set the compiler debugging option to `default` or `list`. With `list`, a refusal may start with `compiled body projection refusal list (N):` and include every numbered body projection refusal. |
| `incan: trace incomplete: REASON` | Check the reason and the selected trace destination. A trace warning does not change the command's own exit status. |
| ``Run `oven --help` for usage.`` or ``Run `incan --help` for usage.`` | Check the named command surface and its accepted syntax. |

When a child is ended by a signal, stderr may include ``COMMAND run: the program was ended by signal N (NAME)`` or ``oven env: script `SCRIPT` was ended by signal N (NAME)``. The command returns `128` plus the signal's number. A direct-source run whose process becomes the program ends by the signal itself.

## Resolve a home ownership refusal

Select a home and bakery owned by the account running the command, and inspect any ownership or access restriction the refusal names. On Unix a sticky folder passes because others may only add their own entries there. Complete group membership matters: a directory service may leave accounts of a group out of its list, so an incomplete list cannot establish that the group contains only the user and root. The [home contract](../reference/cli_reference.md#environment-variables) defines the accepted account sources and private-group conditions.

## Supply a source path

`run` and `check` default to the Loaf at or above your working directory. `test` defaults to the working directory. Pass a source file to select it explicitly:

```bash
incan check src/main.incn --format json
incan run src/main.incn
incan test tests/test_main.incn
```

`build` also accepts a project directory. Use `incan build src/lib.incn` to build a library.

## Repair a refused source filename

When source admission refuses a decomposed Unicode filename, rename it to its composed (NFC) spelling before retrying. Git and registry archives require printable ASCII names instead. The [source-name contract](../reference/project_configuration.md#names-of-a-sources-files) lists the accepted forms.

## Inspect selected dependencies

```bash
oven describe-unit src/main.incn
```

The note `the registry was not consulted; this build selects installed compiled units` means the requested unit must already be in the installed closure. Check the package, source root, profile and Loaf artifact directories. The installed toolchain supplies standard-package sources by default. Compiled artifacts must exist for the selected home and profile. A missing `.incnlib` is an installation or profile mismatch, not a request to download another build system. When a build refuses because the selected sources differ from the sources the installed native generation was built from, it names each such crate: install a toolchain built from those sources, or, for standard packages, unset `INCAN_STDLIB` to select the installed sources.

## Inspect declarations and calls

```bash
incan inspect codegraph . --query defs main
```

An unchecked-unit warning means reference and call information may be incomplete. Use `--strict` when that must fail the command.

## Observe rebuilds

```bash
mkdir -p trace && INCAN_ENGINE_TRACE=trace incan run src/main.incn
```

Oven's `reason` records in `trace/engine-oven-<pid>.jsonl` say what happened: a `reused` reason means the executable was retained, and a `compiled (...)` reason records why it was rebuilt. Tests always execute; their outcomes are not cached.

## Resolve a contained launch refusal

Check the [run-time authority reference](../reference/run_time_authority.md#contained-launch) for the scope the launch refuses, then adjust the named grant or path:

1. Replace an unscoped `host.fs.write` grant with `host.fs.write:path=...` for the data directory the program needs to change.
2. For a write grant on or inside a legacy loader search folder, a grant holding a link into it, or a grant that can create a missing legacy folder, narrow the grant to a data directory outside those folders.
3. For a write-overlap refusal, narrow or move the write grant so it excludes the named startup locations, including the program file, shared libraries and recorded library search folders.
4. If a recorded library search folder cannot be listed, make the folder readable to the launching user or record another folder.

To check what a process does when it ends, a test can run its own executable again: a contained `test` launch may start and read its own program file. On Linux, a dynamically linked program starts through the ELF loader its header names, so the launch may also start that loader. These grants remain bounded by the launch's ceiling and writable-startup-file refusals.

## Preserve text in Windows PowerShell

Windows PowerShell 5.1 decodes the output of every native program with the console's code page, so a letter outside ASCII is changed by `|` and by `>`: at code page 437, `größe` becomes `gr├╢├ƒe` in the file that `Out-File` writes.

Before piping native-program output or redirecting it to a file in Windows PowerShell 5.1, select UTF-8:

```powershell
[Console]::OutputEncoding = $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
```

This also preserves letters outside ASCII when PowerShell pipes text into an Incan program. When comparing a line read from a file or pipe, strip its line ending first: CRLF input keeps its carriage return. See [Text encoding of output](../reference/cli_reference.md#text-encoding-of-output) and [Standard input of a program](../reference/cli_reference.md#standard-input-of-a-program) for the byte and console behavior.

## Resolve a manifest environment refusal

A toolchain excluded by `requires-incan` reports `COMMAND refused: REASON` and exits with status `1`. Check the requirement named in the reason and select a compatible toolchain.

For ``environment `NAME` extends itself through A -> B -> NAME``, remove an `extends` edge from the named cycle. For ``environment `NAME` is not configured``, correct the name or declare it under `[envs.NAME]`.

## Resolve a lock mismatch

A toolchain build mismatch can appear as `toolchain build identity (RECORDED -> ACTIVE)`. `oven lock --check` prints this on stderr; `oven lock` prints it on stdout. Inspect the active toolchain before running `oven lock` to save its identity.

A changed C contract names ``the C interop contract of `TARGET` ``; a changed artifact names ``KIND artifact `NAME` of `TARGET` ``. A target belonging to a path dependency adds `` in `PACKAGE` ``. Review the named target or artifact and regenerate the lock after accepting the change.

## Resolve a Rust facet declaration refusal

These diagnostic examples name the authored declaration: `VALUE`, `NAME`, `KIND` and `KEY` stand for its value or key. Follow the named replacement or dependency declaration.

| Declaration | Detail |
| --- | --- |
| `rust.type = 'rlib'` | `rust.type = 'rlib' is refused; write rust.type = 'lib'` |
| `rust.type = 'dylib'` | `rust.type = 'dylib' is refused: Rust's dynamic library format has no stable interface between compiler versions; write rust.type = 'lib'` |
| `rust.type = 'cdylib'` or `rust.type = 'staticlib'` | `rust.type = 'VALUE' is not supported in 0.6; write 'lib' or 'proc-macro', or declare [[rust.bin]] for a binary` |
| Another library type, including `bin` | `unsupported rust.type = 'VALUE'; write 'lib' or 'proc-macro', or declare [[rust.bin]] for a binary` |
| `[rust.build-dependencies] KEY = ...` | `rust.build-dependencies dependency 'KEY' is not supported in 0.6: build scripts are inert; consume a registry-adopted Loaf with recorded build facts; declare test-only requirements under [envs.test.dependencies]` |
| `[build-dependencies] KEY = ...` | The same detail with `build-dependencies` as the field. An empty table names the table without a dependency key. |
| `[[rust.link]] name='NAME', kind='KIND'` | `rust.link library 'NAME' with kind 'KIND' is not supported in 0.6; consume a registry-adopted Loaf with a recorded link fact` |
| An empty `rust.link` array | `rust.link is not supported in 0.6; consume a registry-adopted Loaf with a recorded link fact` |
| Local `rust.build-script = true` | `rust.build-script = true: NAME requires a recorded build fact for this exact binding; consume a registry-adopted Loaf with that fact; local build scripts are inert` |
| An unsupported Rust edition | `unsupported Rust edition` |
| Another unsupported field | `intent is outside local intake` |

## Resolve a Rust source-input refusal

For a refusal naming an unconditional Rust file input, apply the corresponding repair:

| Input | Refused when | Remedy |
| --- | --- | --- |
| Literal path | It names no file. | Add the file inside the Loaf at that path. |
| `concat!` of string literals, with or without a leading `env!("CARGO_MANIFEST_DIR")` | The file is missing. | Add the file inside the Loaf at that path. |
| The same | The file is outside the Loaf. | Move the file inside the Loaf. |
| The same | The file is in the Loaf, and is not an `.rs` source, a literal input or listed in `inputs`. | List the file in `inputs`. |
| Any other expression | `inputs` is empty. | List the file in `inputs`. |
