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

## Host differences

### Interrupt while a program starts

On Windows, Ctrl+C and Ctrl+Break do not reach a program that is still starting, which takes a few milliseconds; it then runs on until it ends by itself or its console is closed.

### Program that is ended from outside

On Windows, a program that is ended from outside, as by Task Manager, does not end the child it started with `run`. The child runs on until it ends by itself or the console it shares is closed.

On macOS, a program that is ended from outside, as by `kill`, does not end the child it started with `run`. The child continues until it exits or is ended separately.
