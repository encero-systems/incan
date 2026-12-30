# Project lifecycle reference

## Project root

A source unit's project root is the nearest directory at or above the source's parent containing `loaf.toml`. Nested projects select their nearest manifest. Without a manifest, the source is a standalone unit.

## Source layout

Either `[incan.source].root` or `[build].source-root` selects a project-relative Incan source directory. Declaring both is refused. When neither is declared, `src/` is selected if present. Otherwise the project root is selected.

## Programs and modules

A program is a module that defines `main`, selected as the program's entry: a source that `[project.scripts]` declares, or the source a command names. Running the program runs its entry module's `main`.

- An entry module is an ordinary module of its project. Other modules and tests import its `pub` names like any module's, `main.incn` included, and an entry module may import a module that imports it back.
- `main` needs no `pub` to run its program. Like any other name, a `main` without `pub` is not importable; a `pub def main` is also an ordinary importable function. A test or function may call `main` under the same visibility rules. The call runs its body and returns its declared value to the caller, including an integer or `Result`; process exit handling applies when starting the program.
- Importing a module runs nothing.
- A program whose entry module defines no `main` is refused when it runs or builds.
- A root `lib.incn` is the package's library root: `incan build src/lib.incn` publishes its declarations as the package itself, `pub::name`.

See [compile time and runtime](../explanation/compile_time_and_runtime.md) for project compilation and program startup.

## Identity and dependencies

`[project] name` and `version` are required manifest strings. Local dependencies name other project roots through `path`. Their aliases define public import namespaces.

## Commands

Without `PATH`, `run`, `check`, and `build` select the Loaf at or above the current directory. `test` and `fmt` default to the current directory. `oven describe-unit` requires a path. See [CLI path selection](../../tooling/reference/cli_reference.md#usage).

The accepted manifest tables and CLI options are specified in [Project configuration](../../tooling/reference/project_configuration.md) and [CLI reference](../../tooling/reference/cli_reference.md).
