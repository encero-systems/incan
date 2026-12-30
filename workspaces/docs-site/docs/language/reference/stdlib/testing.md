# std.testing (reference)

This page specifies the standard-library testing API exposed by `std.testing`.

!!! info "Related pages"
    - If you are looking for how to run tests (`incan test`, discovery rules, CLI flags), see: [Tooling → Testing].
    - If you want a guided walkthrough, see: [The Incan Book → Unit tests].
    - If you want the language model for writing tests, including inline `module tests:`, see: [Language → How-to → Testing in Incan].

<!-- References -->
[Tooling → Testing]:../../../tooling/how-to/testing.md
[The Incan Book → Unit tests]:../../tutorials/book/13_unit_tests.md
[Language → How-to → Testing in Incan]:../../how-to/testing_stdlib.md

## Importing the testing API

The language `assert` statement is always available and does not require importing `std.testing`.

`std.testing` provides the helper functions and test decorators.

## Assertion functions

All assertion helpers fail the current test when the assertion does not hold. The helper named `assert` is available as `testing.assert(condition, msg?)`.

| Function                                                                                         | Default message                               | Fails when              | Returns |
| ------------------------------------------------------------------------------------------------ | --------------------------------------------- | ----------------------- | ------- |
| `testing.assert(condition: bool, msg: str = "assertion failed")`                                 | `"assertion failed"`                          | `condition` is `False`  | `None`  |
| `assert_true(condition: bool, msg: str = "assertion failed: expected true")`                     | `"assertion failed: expected true"`           | `condition` is `False`  | `None`  |
| `assert_false(condition: bool, msg: str = "assertion failed: expected false")`                   | `"assertion failed: expected false"`          | `condition` is `True`   | `None`  |
| `assert_eq[T](left: T, right: T, msg: str = "assertion failed: left != right")`                  | `"assertion failed: left != right"`           | `left != right`         | `None`  |
| `assert_ne[T](left: T, right: T, msg: str = "assertion failed: left == right")`                  | `"assertion failed: left == right"`           | `left == right`         | `None`  |
| `fail(msg: str)`                                                                                 | n/a                                           | Always                  | `None`  |
| `assert_is_some[T](option: Option[T], msg: str = "assertion failed: expected Some, got None")`   | `"assertion failed: expected Some, got None"` | `option` is `None`      | `T`     |
| `assert_is_none[T](option: Option[T], msg: str = "assertion failed: expected None, got Some")`   | `"assertion failed: expected None, got Some"` | `option` is `Some(...)` | `None`  |
| `assert_is_ok[T, E](result: Result[T, E], msg: str = "assertion failed: expected Ok, got Err")`  | `"assertion failed: expected Ok, got Err"`    | `result` is `Err(...)`  | `T`     |
| `assert_is_err[T, E](result: Result[T, E], msg: str = "assertion failed: expected Err, got Ok")` | `"assertion failed: expected Err, got Ok"`    | `result` is `Ok(...)`   | `E`     |

`assert_true(condition, msg?)` is an alias for `testing.assert(condition, msg?)`.

## Test markers (decorators)

The following decorators are recognized by the test runner only when they resolve to `std.testing` APIs. They are not magic global names.

Decorators work in both supported test contexts: top-level tests in conventional `test_*.incn` / `*_test.incn` files, and tests declared inside inline `module tests:` blocks in production files. For inline tests, import the decorators inside `module tests:` so production builds do not see test-only imports.

### `@test`

Marks a function as a test even when its name does not start with `test_`.

### `@skip(reason: str = "")`

Marks a test as skipped.

### `@skipif(condition: bool, reason: str = "")`

Skips a test when a collection-time condition is true. Conditions may use boolean literals/operators, string equality, `platform()`, and `feature("name")`; unsupported runtime expressions are collection errors.

### `@xfail(reason: str = "")`

Marks a test as expected to fail.

### `@xfailif(condition: bool, reason: str = "")`

Marks a test as expected to fail when a collection-time condition is true.

### `platform() -> str`

Returns the stable platform string used by `skipif` / `xfailif` collection probes.

### `feature(name: str) -> bool`

During collection, returns whether `incan test --feature NAME` enabled `name`. At runtime, returns `false`.

### `@slow`

Marks a test for inclusion only when `incan test` receives `--slow`.

### `@mark(name: str)`

Attaches a user-defined marker. `incan test -m EXPR` selects tests by marker expression. See [runner options](../../../tooling/reference/cli_reference.md#oven-test).

### `@resource(name: str)`

Prevents overlapping scheduled execution with other tests that declare the same resource key.

### `@serial`

Runs the test alone against all other scheduled units.

### `@timeout(duration: str)`

Overrides the timeout for the generated test batch that contains this test. Durations use strings such as `"250ms"`, `"5s"`, or `"2m"`.

`@timeout` is test-batch policy, not fixture policy. Fixtures do not have a separate per-fixture timeout decorator or argument. A timeout is reported for the affected generated batch if setup, the test body, or teardown exceeds the deadline; if timeout enforcement terminates the worker process, remaining teardown is best-effort and may be bypassed.

## `assert_raises`

`std.testing.assert_raises[E](block, msg = "")` asserts that a zero-argument callable raises or panics with the runtime error kind `E`.

`assert call() raises ErrorType[, msg]` performs the same runtime check. Panic payloads match either the exact error kind name or the standard `Kind: message` prefix.

## Fixtures and parametrization

The `std.testing` module also defines the surface API for:

- `@fixture` (fixtures + dependency injection)
- `@parametrize` (parameterized tests)
- `param_case(...)` (per-case ids and marks for parameterized tests)

These are implemented by the `incan test` runner in both supported test contexts: top-level tests in conventional test files and tests inside inline `module tests:` blocks. For discovery rules, CLI flags, and current runner behavior, see: [Tooling → Testing].

Built-in fixtures are provided by parameter name:

- `tmp_path`
- `tmp_workdir`
- `env`

`tmp_path` is a fresh directory under the temporary directory; `tmp_workdir` is one that is also the working directory. Each is removed when its test process exits, also after a failed test, so a test run leaves nothing in the temporary directory. `env` restores environment changes at the fixture's scope boundary.

Fixture scopes:

- `@fixture` / `@fixture(scope="function")`: created for each test that uses it.
- `@fixture(scope="module")`: set up once per test file, at its first use, and torn down after the file's last test.
- `@fixture(scope="session")`: set up once per test process, at its first use, and torn down after the process's last test. `incan test` runs the tests of a file that uses a module- or session-scoped fixture in one process for that file. Under one job (`--jobs 1`, the default), the test files that use the same plain session fixture of a `conftest.incn` run in one process and share one instance of that fixture. Test files share no other session fixture.

`@fixture(autouse=true)` applies the fixture to every test in its scope without the test naming it.

A test file also receives the fixtures of every `conftest.incn` from its own directory up to the nearest `tests` directory above it. A fixture the test file declares takes precedence over a conftest's, and a nearer conftest's over a farther one's. A conftest fixture may depend on the fixtures of the conftests above it.

Each case of a `@parametrize` test is named `TEST[ID]`. `ID` is the case's `param_case(id=...)`, otherwise its entry in the decorator's `ids=[...]`, otherwise its argument values joined with `-`, as in `test_add[1-2-3]`.

Fixtures may use one top-level `yield` statement. Statements before `yield` are setup, the yielded value is injected, its literals take their expected type from the fixture's declared result, and statements after `yield` run as teardown at the fixture scope boundary. Teardown can reference setup locals and fixture parameters, runs after failing tests when the worker remains alive, and fails the run if teardown itself fails. Timeout-enforced worker termination can bypass teardown.

Async fixtures use the same `@fixture` decorator.

Async fixture contract:

- Async fixtures are declared with `async def`; there is no separate async fixture decorator.
- Async fixtures use `yield` exactly once. The yielded value is injected into dependent tests and fixtures.
- Setup before `yield` is awaited before dependent fixtures or tests run.
- Teardown after `yield` is awaited before the runner continues to the next dependent teardown.
- Synchronous and asynchronous fixtures compose in the same dependency graph under function, module, and session scopes.
- Parametrized tests expand into separate cases before fixture resolution. Function-scoped fixtures resolve per expanded case; module and session fixtures keep their normal cache boundaries.
- Teardown order is reverse dependency order. If an async fixture depends on a sync fixture, or a sync fixture depends on an async fixture, the runner still tears down dependents before dependencies.
