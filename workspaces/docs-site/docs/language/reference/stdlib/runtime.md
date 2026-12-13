# `std.runtime`

## `CapabilityDenied`

A typed error returned when a provider operation is refused before execution.

| Field | Type | Meaning |
| --- | --- | --- |
| `capability` | `str` | The capability required by the operation. |
| `operation` | `str` | The qualified operation name. |
| `reason` | `str` | The runtime decision's reason for refusal. |

`message() -> str` describes the refusal.

## `Restriction`

`Restriction(capability, **scope)` constructs a limit for a runtime dispatch boundary such as [`spawn`](async.md). The first argument names a declared capability. The optional named arguments must match declared scope dimensions and types. A limit intersects the authority already active at the boundary, including in observe and permissive modes. A spawned task inherits its parent's limits.

## `random_bytes`

`random_bytes(count: u16) -> Result[bytes, CapabilityDenied]` produces exactly `count` bytes from the system random source. It checks `host.random` before drawing bytes. The maximum accepted count is 65,535.

## `std.runtime.providers`

`ModelProviders()` and `ToolProviders()` create empty registries. Each exposes the following methods.

```incan
register(mut self, name: str, callback: Callable[(str) -> Result[str, ProviderError]]) -> None
invoke(self, name: str, input: str) -> Result[str, Union[ProviderError, CapabilityDenied]]
```

Registration installs or replaces the callback for `name`. Invocation checks `host.model.invoke` for a model or `host.tool.invoke` for a tool against that name. After admission, it looks up the callback and passes it `input`. `ProviderError` reports a missing registration or propagates a callback's error. It exposes `detail: str` and `message() -> str`.
