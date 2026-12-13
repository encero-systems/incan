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

## `capabilities.restrict`

```incan
from std.runtime import capabilities, host

with capabilities.restrict(host.env.read, key="APP_MODE"):
    read_settings()
```

The `with` suite accepts the same capability and scope arguments as `Restriction`. It intersects the active authority in observe, governed, and permissive modes. The limit persists across `await` and ends whenever control leaves the suite. A task spawned inside the suite inherits the limit for its lifetime, even if it runs after the suite has exited.

## `random_bytes`

`random_bytes(count: u16) -> Result[bytes, CapabilityDenied]` produces exactly `count` bytes from the system random source. It checks `host.random` before drawing bytes. The maximum accepted count is 65,535.

## `std.runtime.providers`

`ModelProviders()` and `ToolProviders()` create empty registries. Each exposes the following methods.

```incan
register(mut self, name: str, callback: Callable[(str) -> Result[str, ProviderError]]) -> None
invoke(self, name: str, input: str) -> Result[str, Union[ProviderError, CapabilityDenied]]
```

Registration installs or replaces the callback for `name`. Invocation checks `host.model.invoke` for a model or `host.tool.invoke` for a tool against that name. After admission, it looks up the callback and passes it `input`. `ProviderError` reports a missing registration or propagates a callback's error. It exposes `detail: str` and `message() -> str`.


## `std.runtime.receipts`

| Function | Contract |
| --- | --- |
| `active() -> bool` | True while the innermost checked provider operation is recording a receipt. |
| `public_text(key: str, value: str) -> None` | Record an attribute whose value the publisher designates public. |
| `secret_text(key: str, value: str) -> None` | Record the attribute name, secret sensitivity and keyed commitment to its text. |
| `secret_bytes(key: str, value: bytes) -> None` | Record the attribute name, secret sensitivity and keyed commitment to its bytes. |

Attribute functions act on the innermost reporting-mode `@provider_operation` invocation and do nothing without one. A publisher may update an attribute before its operation returns. An attempt to replace a withheld value with public text fails. The runtime records the checked decision and the operation's `Result` outcome when the invocation settles.

The [runtime receipt ledger](db.md#runtime-receipt-ledgers) stores and follows these operation records in a selected database.
