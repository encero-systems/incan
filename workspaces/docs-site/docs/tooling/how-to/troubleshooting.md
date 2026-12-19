# Troubleshoot an Incan command

## Verify the executable

Run `incan --version`. `incan --help` lists the command synopses, and `incan COMMAND --help` prints one command's options. The [CLI reference](../reference/cli_reference.md) lists accepted signatures.

## Supply a source path

`run` and `check` default to the Loaf at or above your working directory. `test` defaults to the working directory. Pass a source file to select it explicitly:

```bash
incan check src/main.incn --format json
incan run src/main.incn
incan test tests/test_main.incn
```

`build` also accepts a project directory. Use `incan build src/lib.incn` to build a library.

## Inspect selected dependencies

```bash
oven describe-unit src/main.incn
```

Check the package, source root, profile and Loaf artifact directories. The installed toolchain supplies standard-package sources by default. Compiled artifacts must exist for the selected home and profile. A missing `.incnlib` is an installation or profile mismatch, not a request to download another build system. When a build refuses because the selected sources differ from the sources the installed native generation was built from, it names each such crate: install a toolchain built from those sources, or, for standard packages, unset `INCAN_STDLIB` to select the installed sources.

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
