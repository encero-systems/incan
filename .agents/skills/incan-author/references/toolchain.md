# Toolchain, project setup and verification

Use the consumer's selected toolchain. Record `incan --version` and `oven --version`, and read `oven --help` and each command's `--help` before relying on version-sensitive options. Inspect the project's `loaf.toml` and `oven.lock`; `oven inspect dependencies ./src/main.incn` shows its selected dependencies. Development release notes do not prove installed support.

For a new project, run `oven new NAME --dir PATH --yes`, then work from PATH. It creates `loaf.toml`, `./src/main.incn`, a shared module and `./tests/test_main.incn`. Adapt those sources to the task. The first-project tutorial shows public module imports shared by the program and tests; a library root uses `./src/lib.incn`.

Use explicit source paths when the project has both a library and an entry module. From its root, the basic loop is:

```sh
oven check ./src/main.incn
oven build ./src/main.incn
oven run ./src/main.incn -- INPUT
oven test ./tests/test_main.incn
```

Replace INPUT with the program's arguments; omit `-- INPUT` when it takes none. The default profile is debug. Builds require the matching installed compiler and dependency artifacts for the selected profile. Oven is the project command; `incan` also accepts these four operations.

Read these pages at the project's toolchain revision:

- workspaces/docs-site/docs/tooling/tutorials/your_first_project.md: create a manifest, modules and a test.
- workspaces/docs-site/docs/tooling/reference/project_configuration.md: manifest fields and dependency contracts.
- workspaces/docs-site/docs/tooling/reference/cli_reference.md: command, path, profile and argument rules.
- workspaces/docs-site/docs/language/reference/index.md: syntax, types, imports and standard-library API lookup.
- workspaces/docs-site/docs/contributing/explanation/readable-incan.md: readable module and function structure.
- workspaces/docs-site/docs/language/reference/explicit_ownership.md: ownership annotations and obligations.

For an older project, consult workspaces/docs-site/docs/tooling/how-to/move_from_0_5.md before carrying forward `incan.toml` or dependency tables. Do not assume generated Rust is part of the build path.

For declaration discovery, use `incan inspect codegraph PATH --query defs NAME`. For task context or freshness checks, consult workspaces/docs-site/docs/tooling/reference/agent_context_cli.md and installed help for `--task TASK --budget N` and `--stale SNAPSHOT`. Check freshness and unchecked-unit warnings before trusting a graph result.
