# Measure an Oven command

Use the same installed compiler, source, package features and artifact profile for repeated measurements.

## Establish and measure reuse

From the repository root:

```bash
incan build examples/simple/hello.incn
time incan build examples/simple/hello.incn
mkdir -p trace && INCAN_ENGINE_TRACE=trace incan build examples/simple/hello.incn
```

Measure with tracing disabled; use the separate traced invocation to explain the decision. `reused` means the executable was retained. `compiled (...)` explains an invalidation. Record the compiler version and whether an [engine](../../tooling/reference/cli_reference.md#oven-owner-stop) was already running for the Bakery; `oven owner stop` ends it.

## Separate execution from compilation

```bash
time incan run examples/simple/hello.incn
```

A run includes program execution. Tests always execute even when their compilation is reused. Changing the source or replacing the executable establishes a different measurement condition.

On macOS, first execution of a new binary can include a system assessment. Record that condition separately from warm compilation reuse. Retain exact commands, trace output and program results rather than attributing all elapsed time to the compiler.
