# Run-time authority

`run` and `test`, under `incan` and under `oven`, launch a program with an authority mode and a set of grants. Each host operation of the standard library checks one capability before it acts. A refused operation acts on nothing and either returns [`CapabilityDenied`](../../language/reference/stdlib/runtime.md#capabilitydenied) or stops the current task, as its own reference page specifies.

## Modes

| Mode | An operation no grant covers | Launch | Operation receipts |
| --- | --- | --- | --- |
| `observe` | Runs. | Contained only under a [host ceiling](#host-ceiling). | One per checked operation, refused ones included, with `--report json`. |
| `permissive` | Runs. | Contained only under a host ceiling. | None, with or without `--report`. |
| `governed` | Refused. | [Contained](#contained-launch). | One per checked operation, refused ones included, with `--report json`. |

The default mode is `observe` for `run` and `governed` for `test`. [`--mode`](cli_reference.md#unit-options) and the manifest's [`mode`](project_configuration.md#toolincanauthority) select another. An executable that `run` or `test` did not launch, and that a contained program did not start, runs in `observe` mode with no grants and no ceiling. A child of a contained program receives that program's policy, as [Contained launch](#contained-launch) describes.

A host ceiling and a [lexical restriction](#lexical-restriction) refuse what they exclude in every mode. Under a host ceiling, an operation also needs a grant in every mode. An operation covered by its grants, ceiling and restrictions may proceed in every mode.

`run` and `test` with `--report json` print a run report once the command has ended, or write it to the file `--report-output PATH` names; [Recording by mode](#recording-by-mode) states what it holds for each mode. Without `--report`, no receipt is kept, and a refusal is available only through the operation's `CapabilityDenied` return value or task diagnostic, as its reference specifies.

## Run report

`run` and `test` with `--report json` run the command as they do without the option, with the command's standard output on standard error, and print one JSON document on standard output once the command has ended. `--report-output PATH` writes the document to `PATH` instead. The command's exit status is unchanged. Without `--report`, no program is given a receipt channel, and no mode records anything.

### Recording by mode

A receipt is the record of one checked operation of a launched program, made by that program's own runtime. With `--report json`:

| Mode | A program records | The report prints |
| --- | --- | --- |
| `observe` | One receipt per checked operation: `observed` when the operation may proceed, `denied` when a host ceiling or a lexical restriction refuses it. | `"authority_reporting": "enabled"` and the [evidence fields](#report-fields). |
| `governed` | One receipt per checked operation: `allowed` when the operation may proceed, `denied` when it is refused, also when the program handles the refusal. | `"authority_reporting": "enabled"` and the evidence fields. |
| `permissive` | No receipt, also for an operation that a host ceiling or a lexical restriction refuses. | `"authority_reporting": "disabled"` and no evidence fields, when every launched program ran in `permissive`. |

This is the same for `run` and `test`. They differ in the programs a report covers:

- `run` launches one program, and the report has one entry in `programs`.
- `test` launches each test process, a Loaf's Rust facet tests included, and the report has one entry for each, in launch order. A skipped test has no process, and the process that only lists a Rust facet's tests is not in the report.

With a [member selection](cli_reference.md#member-selection), the members run one after another and one report covers them all: programs are numbered on from one member to the next. A selection of one member prints the report of that member's own run. When more than one member is selected, a report with the evidence fields lists each in `members` with its mode and grants, and each entry in `programs` names its member; when every program ran in `permissive`, the report has neither. When the launched programs ran in different modes, `mode` is `"mixed"`, the report has the evidence fields, and a `permissive` program's entry has `"receipts": 0`.

A command that ends before it launches a program, as one that does not compile, prints `"mode": null`, an empty `programs`, and `"complete": true`.

### Report fields

Every report has these fields:

| Field | Value |
| --- | --- |
| `schema_version` | `1`. |
| `toolchain_version` | The toolchain's version. |
| `command` | `run` or `test`. |
| `entrypoint` | The command's `PATH` as written, or `.` without one. |
| `mode` | The mode of the launched programs, `mixed` when they differ, or `null` when none was launched. |
| `exit_code` | The command's exit status. |
| `authority_reporting` | `enabled` or `disabled`. |
| `diagnostics` | Entries with a `code` and a `message`: `COMMAND_FAILED` when the command returned a failure status, and those under [Incomplete reports](#incomplete-reports). |

A report whose `authority_reporting` is `enabled` also has the evidence fields:

| Field | Value |
| --- | --- |
| `requested_capabilities`, `granted_capabilities` | The grants the launches requested, and the effective ones, from the launcher's own record of the grant it issued to each program. |
| `ceiling` | The host ceiling's grants. Present only when a ceiling applied. |
| `denied_capabilities` | Each refused capability and [reason](#refusal-reasons), with the `id` of every receipt that has them. |
| `members` | Each selected member in the order they run: `member`, its name; `mode`, `null` when it launched no program; `requested_capabilities`, `granted_capabilities` and `ceiling`, as above, of that member; `programs`, how many it launched; and `complete`, whether its evidence is. Present only when more than one member is selected. |
| `programs` | Each launched program in launch order: `program`, its place from `1`; `member`, when more than one member is selected; `mode`; `receipts`, how many the report holds; `records`; and `complete`, or `reason` for one that does not record. |
| `receipts` | Each receipt: `id`, the program's place and the receipt's position in it, as `1.2`; `capability`, as a grant names it; `operation`, the requesting operation; `mode`; `status`; `reason`, when refused; `source_span`, the request's `start` and `end` byte offsets; `ceiling`, whether a host ceiling bounded the decision; and `scope`. |
| `redaction` | How many scope values were withheld, by capability and dimension. |
| `cost` | The run's programs, receipts, receipt batches, receipt bytes and dropped receipts. |
| `complete` | Whether the report has all the evidence of every program that records. |

A receipt keeps no operation's input or result. A scope value, in a receipt or in a capability list, is shown only when it is an environment variable's name (`key` of `host.env.read`) or an HTTP method (`method` of `host.http.request`) and the program's grant names exactly that value for that capability. Every other value is withheld: its entry has the dimension, `"withheld": true` and no `value`. What a program prints or returns when an operation is refused is not part of the report.

### Programs that do not record

A program written in Rust, such as a `[[rust.bin]]` or a Rust test harness, records when it calls Incan code that makes a checked operation. A program that ends without having taken up its channel, as one that runs no Incan code does, has `"records": false` and a `reason` in `programs`, and does not count toward `complete`. Its native code is bound by the launch's containment alone.

A program that takes up its channel closes it to the programs it starts: their operations are not in the report, and `complete` does not account for them. When a launched program starts others without having taken up its own channel, their receipts are recorded under the launched program.

### Incomplete reports

`complete` is `true` when the launcher reported every program it launched and each one that records delivered its final receipts, dropped none, and stayed within the limits. An Incan program with no checked operation delivers a final count of `0` and is complete.

A program's evidence is incomplete when the program:

- was ended before it sent its final receipts, as by a signal or a test's time limit;
- dropped receipts when its channel was full;
- went past one of the limits below;
- left its channel unused but held by a program it started when the command ended;
- had several programs write to its channel at once; or
- was launched while 64 receipt channels were already open.

Its entry in `programs` then has `"complete": false`, and a `RECEIPTS_INCOMPLETE` diagnostic names it by its place and gives the cause. Evidence of the run itself that is over its limit, unreadable, or short of a launched program has that diagnostic without a place. A run whose launcher sent no evidence, as on Windows, has the diagnostic `LAUNCHER_EVIDENCE_MISSING`. A selected member whose launcher did not report how many programs it launched, or whose end was not reported, has that diagnostic with the member's name. A selected member that was not started has a `RECEIPTS_INCOMPLETE` diagnostic with its name. When a launcher ended while it was sending evidence, the report stops there, and each member after it has a `RECEIPTS_INCOMPLETE` diagnostic with its name. Each of these makes `complete` `false`.

| Limit | Value |
| --- | --- |
| Receipt bytes the launcher keeps of one program | 4 MiB |
| Receipt bytes the launcher keeps of all programs whose channels are open at once | 64 MiB |
| Evidence of one run, the receipt bytes of its programs included | 64 MiB |
| Receipts of one program | 16,384 |
| Memory for one program's receipts in the report | 32 MiB |
| Memory for a run's receipts in the report | 64 MiB |
| Scope entries in one receipt | 16 |
| One text in a receipt | 1 KiB |

Receipts are kept up to the limit that was reached. A run's limits apply to its programs in the order their channels close.

## Grant strings

```text
CAPABILITY[:DIMENSION=VALUE[,DIMENSION=VALUE]...][,GRANT]...
```

- `CAPABILITY` names a capability of the launched program, such as `host.env.read`.
- A term after a comma that has the form `DIMENSION=VALUE`, with no `:` before its `=`, adds a dimension to the grant before it. Any other term starts a new grant. Whitespace after a comma is ignored.
- A grant without dimensions covers every scope of its capability.
- A grant with dimensions covers an operation only when every dimension it gives matches the operation.
- Several grants for one capability are alternatives: an operation is covered when one of them covers it.

The launch is refused, with exit `1`, before the program starts when a grant names an unknown capability, has an empty capability or a dimension without `=`, names a dimension its capability does not declare, repeats a dimension, or gives a value its dimension does not accept.

A program's own capability is named `<package>.<module>.<name>` in a grant. For a manifest whose `[project].name` is `app`, a capability `inspect` in `src/main.incn` is granted as `app.main.inspect`; `main.inspect` is refused. If exactly one declared capability ends in the written name and is a package capability outside `host.*`, `INCAN-C0002` names the declared capability and the full name to write. If several declared capabilities end in the written name, the unknown-capability diagnostic gives no replacement. A standalone script with no manifest keeps its module-qualified spelling, such as `audit.inspect` for `audit.incn`. The reserved `host.*` spellings are unchanged.

| Grant string | Covers |
| --- | --- |
| `host.env.read` | Every environment key. |
| `host.env.read:key=APP_MODE` | The key `APP_MODE`. |
| `host.env.read:key=APP_MODE,host.env.read:key=PORT` | The keys `APP_MODE` and `PORT`. |
| `host.http.request:host=127.0.0.1,method=GET` | `GET` requests to `127.0.0.1`. |
| `host.fs.read:path=data` | `data` and everything below it, resolved from the grant's directory. |
| `host.random,host.clock.read` | The random source and the clocks. |
| `host.env.read:key=A,key=B` | Refused: `key` is repeated. |
| `host.env.read:name=APP_MODE` | Refused: `host.env.read` has no `name` dimension. |

## Capabilities

| Capability | Dimensions | Checked by |
| --- | --- | --- |
| `host.env.read` | `key`: text, the variable name | [`std.environ`](../../language/reference/stdlib/environ.md) reads |
| `host.fs.read` | `path`: path | [`std.fs`](../../language/reference/stdlib/fs.md) reads |
| `host.fs.write` | `path`: path | [`std.fs`](../../language/reference/stdlib/fs.md) writes |
| `host.process.spawn` | `executable`: path | [`std.process.run`](../../language/reference/stdlib/process.md) |
| `host.http.request` | `host`: text, the canonical IP address; `method`: text | [`std.http.get`](../../language/reference/stdlib/http.md) |
| `host.model.invoke` | `name`: text, the registered name | [`ModelProviders.invoke`](../../language/reference/stdlib/runtime.md#stdruntimeproviders) |
| `host.tool.invoke` | `name`: text, the registered name | [`ToolProviders.invoke`](../../language/reference/stdlib/runtime.md#stdruntimeproviders) |
| `host.clock.read` | None | [`std.datetime`](../../language/reference/stdlib/datetime.md) clock reads, time-based [`std.uuid`](../../language/reference/stdlib/uuid.md) versions |
| `host.random` | None | [`random_bytes`](../../language/reference/stdlib/runtime.md#random_bytes), [`std.uuid`](../../language/reference/stdlib/uuid.md) generation |

A text value matches the operation's value exactly. A path value resolves against its grant's directory: the working directory for `--allow`, the project directory for a manifest grant, and the ceiling file's directory for a ceiling grant. It must name an existing path, resolves symbolic links, and covers that path and everything below it. An empty path is refused.

## Refusal reasons

The `reason` field of `CapabilityDenied` is one of:

| Reason | The operation |
| --- | --- |
| `not_granted` | Is under `governed` mode or a host ceiling, and no grant names its capability. |
| `out_of_scope` | Is under `governed` mode or a host ceiling, and the grants of its capability do not cover its scope. |
| `outside_ceiling` | Is outside the host ceiling. |
| `outside_restriction` | Is outside an active lexical restriction. |

## Layers

`run` and `test` combine the following layers in this order:

1. The project's [`[tool.incan.authority]`](project_configuration.md#toolincanauthority).
2. `[tool.incan.authority.environments.run]` for `run`, or `[tool.incan.authority.environments.test]` for `test`. Other environment names are accepted and never applied.
3. `[tool.incan.authority.targets.TRIPLE]` for the selected target triple, such as `aarch64-apple-darwin`.
4. `--mode` and each `--allow`.

The last layer that gives a mode selects it. The grants of every layer apply together. `incan run --direct` reads no manifest layer.

```toml
[tool.incan.authority.environments.test]
allow = ["host.env.read:key=APP_MODE"]

[tool.incan.authority.environments.run]
mode = "governed"
```

With this manifest, `incan test` grants the read of `APP_MODE`. `incan run` launches in `governed` mode without that grant and refuses the read with `not_granted`. `incan run --mode observe` runs it.

## Host ceiling

`INCAN_AUTHORITY_CEILING_FILE` names a file of grant strings, one per line. Blank lines are ignored, and each line is trimmed. A program's effective grants are the requested grants of the layers intersected with the ceiling: a grant outside the ceiling has no effect. An operation the ceiling does not cover is refused with `outside_ceiling`. A comma always ends a ceiling term, so a path, key or other value cannot hold one. A ceiling grant of a capability the program does not declare is left out, since the program cannot use it. A word after a comma that is neither a scope nor a capability path, as in `host.fs.read:path=/srv/a,b`, refuses the launch. An undeclared capability that directly follows a path is also refused when that path, a comma and the capability name an existing path, as `/srv/a,b.c` does in `host.fs.read:path=/srv/a,b.c`: that line reads two ways, as a grant of the folder above it or as a renamed path. A ceiling file that cannot be read refuses the launch.

```text
host.env.read:key=APP_MODE
host.random
```

## Contained launch

A launch in `governed` mode, or under a host ceiling, is contained: the operating system limits the program to its effective grants before the program starts. Containment is available on Linux and macOS; elsewhere a contained launch is refused. A contained launch on Linux needs Landlock ABI 3 or newer (Linux 6.2 or later, with Landlock enabled at boot).

| Capability | A contained program |
| --- | --- |
| `host.env.read` | Sees only the granted keys in its environment. A grant without dimensions passes other keys but withholds `LD_PRELOAD`, `LD_LIBRARY_PATH`, and `LD_AUDIT`. |
| `host.fs.read` | Reads only below the granted paths, or anywhere under a grant without dimensions. |
| `host.fs.write` | Writes only below the granted paths. A grant without dimensions refuses a contained launch. |
| `host.process.spawn` | Starts only the granted executable files; code the checks cannot see runs with the launch's OS containment and no more. A grant without dimensions, or one that names a directory, or one that names a file inside a `host.fs.write` grant of the launch, refuses the launch. |
| `host.http.request` | Any effective grant refuses the launch. |
| `host.model.invoke`, `host.tool.invoke`, `host.clock.read`, `host.random` | Needs no host limit. |

The launcher passes a contained program its policy in `INCAN_PROGRAM_AUTHORITY`. The program reads it once, when it starts. A later write to the variable changes nothing for the program, or for the children it starts through `std.process`, which receive the policy the program started with, narrowed by the restrictions in force. `INCAN_AUTHORITY_CEILING_FILE` and the test runner's case list are removed from those children's environment.

On Linux, two routes run code that is not a granted executable, inside the same containment:

- A launch that may start a program is also granted the host's ELF loader, which can run any program file the launch can read.
- The loader honors `LD_PRELOAD`, `LD_LIBRARY_PATH`, and `LD_AUDIT`, so a started program can load a library the launch can read.

Neither route reaches beyond the launch's own grants.

The loader variables reach a contained program differently on each host:

- On Linux, the launcher passes `LD_PRELOAD`, `LD_LIBRARY_PATH`, and `LD_AUDIT` only under a selection of named `host.env.read:key=...` grants. Any unscoped environment grant withholds those three variables. Other `LD_*` variables pass under an environment grant that covers their names.
- On macOS, the launcher starts a contained program through `/usr/bin/sandbox-exec`, a protected system program, and the system loader removes every `DYLD_*` variable when it starts that program. A contained macOS program therefore never receives a `DYLD_*` variable from its launcher, whatever its grants. The same environment selection applies to `LD_*` variables; the macOS loader does not read them.

A child the program starts through `std.process` receives a variable from the program's own environment only under a `host.env.read` grant that covers its name, on both hosts.

For the initial Linux launch, each path in a passed `LD_PRELOAD` or `LD_AUDIT`, and each search directory in `LD_LIBRARY_PATH`, is subject to the startup-path refusal below. `LD_PRELOAD` separates paths by colons or whitespace; `LD_AUDIT` uses colons; `LD_LIBRARY_PATH` uses colons or semicolons. Relative paths and empty search entries are relative to the child's working directory. An empty variable value names no startup location. A library name without a path, loader token expansion, a non-Unicode value, or a path that cannot be checked refuses the launch. For a search directory, these checks cover its direct file entries and files in `glibc-hwcaps/*`, including link targets, and every descendant of its legacy `tls`, `x86_64`, `haswell`, `xeon_phi`, `avx512_1`, `i686`, `i586`, `sse2`, and `aarch64` folders, but no other descendants. A write grant on or inside a legacy folder, a grant holding a link into it, or a grant that can create a missing legacy folder refuses the launch. A dangling search entry is checked against its target; absence alone does not refuse it. Naming a location grants no filesystem read of it.

Recorded library search folders in the program file and each startup library are subject to the same startup-path refusal. On Linux, this covers both `DT_RPATH` and `DT_RUNPATH`, with the search-directory scope above. `$ORIGIN` and `${ORIGIN}` name the folder of the file that records the entry; any other expansion token refuses the launch. Entries split on colons before tokens expand; an origin folder containing a colon refuses the launch. On macOS, this covers `LC_RPATH` in every slice of a universal file or a native 64-bit Mach-O file. A universal magic with more than 44 slices identifies another file kind and adds no recorded folder. An unrecognized file kind adds no recorded folder. Only a leading `@` is a token: `@loader_path` names the recording file's folder and `@executable_path` names the program's folder; any other leading `@` token refuses the launch. An `@` elsewhere is literal. On both hosts, expansions are judged from both the recorded or opened path and the resolved path; relative and empty entries are judged against the child's working directory and the recording file's folder under each spelling. On macOS, the recorded folder and its direct file entries, including link targets and other names for writable files, are judged, with no subfolder search. For each direct folder named `NAME.framework`, a write grant inside its resolved folder or containing that folder refuses the launch; the conventional binary path `NAME.framework/NAME`, when present, receives the same startup-path check, including each folder and link it passes through. No other framework contents are inspected. Invalid recorded metadata, inconsistent ELF dynamic-section file and virtual locations, an out-of-file range, an unterminated string, a string longer than 4,096 bytes, or a non-Unicode entry refuses the launch. A write-overlap refusal names the recording file, the entry, the expanded folder and the write grant. A missing recorded folder is accepted when no write grant covers its path and refused when one does. An existing recorded folder that cannot be listed refuses the launch, naming the recording file, entry and folder. A recorded folder grants no filesystem read of it. A toolchain program or library's recorded home library folder is accepted when no write grant overlaps its judged startup locations.

A launch is refused when its program file or another file it loads to start, such as a shared library, lies inside one of its `host.fs.write` grants, with or without a `host.process.spawn` grant. The check covers the file where it resolves and each folder or link its recorded path passes through, found without following it. A `host.fs.write` grant that names such a link is enough to refuse the launch, wherever the link points. A startup file with multiple hard links is also refused when a write grant holds another name for it. Each write-overlap refusal names the startup file or directory, the write grant, and the change required to exclude that location.

A contained `test` launch may also start its own program file and read it. On Linux, the launch may also start the ELF loader its program header names; that loader can run any program file the launch can read. A program started that way inherits the launch's containment and holds nothing its starter does not. A ceiling or a contained starter bounds these grants as any grant, and a program or loader inside one of the launch's `host.fs.write` grants does not get them.

A `run` or `test` started by a contained program holds no grant that program lacks: what the starting program holds becomes the launch's ceiling, intersected with any ceiling the launch already has. A test run whose private temporary directory, or the variables that name it, fall outside that ceiling is refused before its first launch.

For resolving launch refusals, see [Troubleshoot a contained launch](../how-to/troubleshooting.md#resolve-a-contained-launch-refusal).

## Lexical restriction

[`capabilities.restrict(...)`](../../language/reference/stdlib/runtime.md#capabilitiesrestrict) and [`Restriction(...)`](../../language/reference/stdlib/runtime.md#restriction) narrow the authority of the code they apply to, in every mode. A restriction never adds a grant: under `governed` mode an operation inside a restriction still needs a grant that covers it, and is refused with `not_granted` or `out_of_scope` without one.
