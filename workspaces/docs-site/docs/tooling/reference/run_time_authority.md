# Run-time authority

`run` and `test`, under `incan` and under `oven`, launch a program with an authority mode and a set of grants. Each host operation of the standard library checks one capability before it acts. A refused operation acts on nothing and either returns [`CapabilityDenied`](../../language/reference/stdlib/runtime.md#capabilitydenied) or stops the current task, as its own reference page specifies.

## Modes

| Mode | An operation no grant covers | Launch |
| --- | --- | --- |
| `observe` | Runs. | Contained only under a [host ceiling](#host-ceiling). |
| `permissive` | Runs. | Contained only under a host ceiling. |
| `governed` | Refused. | [Contained](#contained-launch). |

The default mode is `observe` for `run` and `governed` for `test`. [`--mode`](cli_reference.md#unit-options) and the manifest's [`mode`](project_configuration.md#toolincanauthority) select another. An executable that `run` or `test` did not launch runs in `observe` mode with no grants and no ceiling.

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

`INCAN_AUTHORITY_CEILING_FILE` names a file of grant strings, one per line. Blank lines are ignored, and each line is trimmed. A program's effective grants are the requested grants of the layers intersected with the ceiling: a grant outside the ceiling has no effect. An operation the ceiling does not cover is refused with `outside_ceiling`. A ceiling file that cannot be read refuses the launch.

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
| `host.process.spawn` | Starts only the granted executable files. A grant without dimensions, or one that names a directory, refuses the launch. |
| `host.http.request` | Any effective grant refuses the launch. |
| `host.model.invoke`, `host.tool.invoke`, `host.clock.read`, `host.random` | Needs no host limit. |

`INCAN_PROGRAM_AUTHORITY` and `INCAN_AUTHORITY_CEILING_FILE` are never in a contained program's environment.

## Lexical restriction

[`capabilities.restrict(...)`](../../language/reference/stdlib/runtime.md#capabilitiesrestrict) and [`Restriction(...)`](../../language/reference/stdlib/runtime.md#restriction) narrow the authority of the code they apply to, in every mode. A restriction never adds a grant: under `governed` mode an operation inside a restriction still needs a grant that covers it, and is refused with `not_granted` or `out_of_scope` without one.
