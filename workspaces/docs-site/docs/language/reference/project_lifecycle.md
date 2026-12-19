# Project lifecycle reference

## Project root

A source unit's project root is the nearest directory at or above the source's parent containing `loaf.toml`. Nested projects select their nearest manifest. Without a manifest, the source is a standalone unit.

## Source layout

Either `[incan.source].root` or `[build].source-root` selects a project-relative Incan source directory. Declaring both is refused. When neither is declared, `src/` is selected if present. Otherwise the project root is selected.

## Identity and dependencies

`[project] name` and `version` are required manifest strings. Local dependencies name other project roots through `path`. Their aliases define public import namespaces.

## Commands

Without `PATH`, `run`, `check`, and `build` select the Loaf at or above the current directory. `test` and `fmt` default to the current directory. `oven describe-unit` requires a path. See [CLI path selection](../../tooling/reference/cli_reference.md#usage).

The accepted manifest tables and CLI options are specified in [Project configuration](../../tooling/reference/project_configuration.md) and [CLI reference](../../tooling/reference/cli_reference.md).
