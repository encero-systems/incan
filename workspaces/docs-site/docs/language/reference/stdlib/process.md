# `std.process`

## `run`

```incan
run(executable: Path, arguments: list[str] = []) -> Result[ProcessOutput, Union[IoError, CapabilityDenied]]
```

`executable` names a file. Relative paths resolve from the current working directory. The operation launches the resolved file directly with the supplied argument vector. Standard input is closed, and standard output and standard error are captured until the child exits. A nonzero exit is returned as `Ok(ProcessOutput)`.

`IoError` reports a path resolution, launch, or capture failure. `CapabilityDenied` reports refusal of `host.process.spawn` for the resolved executable before launch.

## `ProcessOutput`

| Field | Type | Meaning |
| --- | --- | --- |
| `success` | `bool` | Whether the child terminated successfully. |
| `code` | `Option[int]` | The exit code when the host reports one. |
| `stdout` | `bytes` | The captured standard output. |
| `stderr` | `bytes` | The captured standard error. |
