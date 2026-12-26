# Run-time authority

`run` and `test`, under `incan` and under `oven`, launch a program with an authority mode and a set of grants. Each host operation of the standard library checks one capability before it acts. A refused operation acts on nothing and either returns [`CapabilityDenied`](../../language/reference/stdlib/runtime.md#capabilitydenied) or stops the current task, as its own reference page specifies.

## Modes

| Mode | An operation no grant covers | Launch |
| --- | --- | --- |
| `observe` | Runs. | Contained only under a [host ceiling](#host-ceiling). |
| `permissive` | Runs. | Contained only under a host ceiling. |
| `governed` | Refused. | [Contained](#contained-launch). |

The default mode is `observe` for `run` and `governed` for `test`. [`--mode`](cli_reference.md#unit-options) and the manifest's [`mode`](project_configuration.md#toolincanauthority) select another. An executable that `run` or `test` did not launch, and that a contained program did not start, runs in `observe` mode with no grants and no ceiling. A child of a contained program receives that program's policy, as [Contained launch](#contained-launch) describes.

A host ceiling and a [lexical restriction](#lexical-restriction) refuse what they exclude in every mode. Under a host ceiling, an operation also needs a grant in every mode.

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

`INCAN_AUTHORITY_CEILING_FILE` names a file of grant strings, one per line. Blank lines are ignored, and each line is trimmed. A program's effective grants are the requested grants of the layers intersected with the ceiling: a grant outside the ceiling has no effect. An operation the ceiling does not cover is refused with `outside_ceiling`. A comma always ends a ceiling term, so a path, key or other value cannot hold one. A ceiling grant of a capability the program does not declare is left out, since the program cannot use it. A word after a comma that is neither a scope nor a capability path, as in `host.fs.read:path=/srv/a,b`, refuses the launch. An undeclared capability that directly follows a path is also refused when that path, a comma and the capability name an existing path, as `/srv/a,b.c` does in `host.fs.read:path=/srv/a,b.c`, because the line then reads two ways: grant the folder above it, or rename the path. A ceiling file that cannot be read refuses the launch.

```text
host.env.read:key=APP_MODE
host.random
```

## Contained launch

A launch in `governed` mode, or under a host ceiling, is contained: the operating system limits the program to its effective grants before the program starts. Containment is available on Linux and macOS; elsewhere a contained launch is refused.

| Capability | A contained program |
| --- | --- |
| `host.env.read` | Sees only the granted keys in its environment, or the whole environment under a grant without dimensions. |
| `host.fs.read`, `host.fs.write` | Reads or writes only below the granted paths, or anywhere under a grant without dimensions. |
| `host.process.spawn` | Starts only the granted executable files; code the checks cannot see runs with the launch's OS containment and no more. A grant without dimensions, or one that names a directory, or one that names a file inside a `host.fs.write` grant of the launch, refuses the launch. |
| `host.http.request` | Any effective grant refuses the launch. |
| `host.model.invoke`, `host.tool.invoke`, `host.clock.read`, `host.random` | Needs no host limit. |

The launcher passes a contained program its policy in `INCAN_PROGRAM_AUTHORITY`. The program reads it once, when it starts. A later write to the variable changes nothing for the program, or for the children it starts through `std.process`, which receive the policy the program started with, narrowed by the restrictions in force. `INCAN_AUTHORITY_CEILING_FILE` and the test runner's case list are removed from those children's environment.

On Linux, two routes run code that is not a granted executable, inside the same containment:

- A launch that may start a program is also granted the host's ELF loader, which can run any program file the launch can read.
- The loader honors `LD_PRELOAD` and `LD_LIBRARY_PATH`, so a started program can load a library the launch can read.

Neither route reaches beyond the launch's own grants.

The loader variables reach a contained program differently on each host:

- On Linux, the launcher passes an `LD_*` variable like any other variable, only under a `host.env.read` grant that covers its name, and the loader honors it.
- On macOS, the launcher starts a contained program through `/usr/bin/sandbox-exec`, a protected system program, and the system loader removes every `DYLD_*` variable when it starts that program. A contained macOS program therefore never receives a `DYLD_*` variable from its launcher, whatever its grants. An `LD_*` variable passes under a covering grant, as on Linux, and the macOS loader does not read it.

A child the program starts through `std.process` receives a variable from the program's own environment only under a `host.env.read` grant that covers its name, on both hosts. The launcher and `std.process` add, remove, and check no loader variable beyond that rule.

A launch is refused when a file its program loads to start, such as a shared library, lies inside one of its `host.fs.write` grants, with or without a `host.process.spawn` grant. The check covers the file where it resolves and each folder or link its recorded path passes through, found without following it. A `host.fs.write` grant that names such a link is enough to refuse the launch, wherever the link points.

A contained `test` launch may also start its own program file and read it, so a test can run its executable again to check what a process does when it ends. On Linux, a dynamically linked program starts through the ELF loader its header names, so the launch may also start that loader, which can run any program file the launch can read. A program started that way holds nothing its starter does not, because it inherits the launch's containment. A ceiling or a contained starter bounds these grants as any grant, and a program or loader inside one of the launch's `host.fs.write` grants does not get them.

A `run` or `test` started by a contained program holds no grant that program lacks: what the starting program holds becomes the launch's ceiling, intersected with any ceiling the launch already has. A test run whose private temporary directory, or the variables that name it, fall outside that ceiling is refused before its first launch.

## Lexical restriction

[`capabilities.restrict(...)`](../../language/reference/stdlib/runtime.md#capabilitiesrestrict) and [`Restriction(...)`](../../language/reference/stdlib/runtime.md#restriction) narrow the authority of the code they apply to, in every mode. A restriction never adds a grant: under `governed` mode an operation inside a restriction still needs a grant that covers it, and is refused with `not_granted` or `out_of_scope` without one.
