# Create and maintain a project

## Create a project

Create a starter project and enter its directory:

```bash
oven new greeter
cd greeter
```

Use `oven init` to scaffold an existing directory. The generated `loaf.toml` records the package identity:

```toml
[project]
name = "greeter"
version = "0.1.0"
```

Follow [Getting started](../../tooling/tutorials/getting_started.md) to work through the generated source and tests.

## Choose a source layout

Put application modules under `src/`. For another layout, set `[build] source-root` to a project-relative directory. Keep tests in separate source files and import public application functions from that source root.

## Run the project

```bash
incan run src/main.incn
incan test tests
incan build src/main.incn
```

The test runner discovers the directory's test files recursively.

## Change metadata

Bump the patch version and list the project's environments:

```bash
oven version patch
oven env list
```

Use `oven env show NAME` to inspect an environment and `oven env run NAME SCRIPT` to run a declared script. See the [CLI reference](../../tooling/reference/cli_reference.md#oven-env) for argument and project selection rules.

For several projects in one repository, see [Work with several projects](workspaces.md).
