# Run project checks in CI

Install a matching toolchain archive on the runner and put its `bin` directory on `PATH`. Set `INCAN_HOME` if you installed in a separate home. Use the installed standard library with `INCAN_STDLIB` unset. See [Install and run](install_and_run.md).

## Check a project

From the project root:

```bash
incan --version
incan fmt --check src tests
incan check src/main.incn --format json
incan test tests --junit report.xml
incan build src/main.incn --report json --report-output build.json
```

The test runner discovers tests under `tests` recursively. Retain the JUnit and build reports as artifacts and preserve the commands' exit statuses as the CI result.

## Select a release profile

```bash
incan build src/main.incn --profile release
```

The toolchain must include standard-package artifacts for `release`. A home containing only `debug` artifacts cannot satisfy this build.

## Retain evidence

Capture `incan check src/main.incn --format json` for diagnostics and `oven describe-unit src/main.incn` for the selected unit, features and Loaf paths. Program output is under `target/incan/<profile>/bin/`. Use `incan test tests --format json` when the CI consumer expects JSON test results.

For graph consumers, use `incan inspect codegraph . --format jsonl --strict` to refuse unchecked units. Without `--strict`, inspect warnings and degraded records before interpreting an empty query as absence of references. [Agent context CLI and MCP](../reference/agent_context_cli.md) specifies schemas and freshness.

Repository contributors use the [repository checks](../../contributing/how-to/ci_and_automation.md).
