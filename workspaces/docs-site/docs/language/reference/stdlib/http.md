# `std.http`

## `get`

```incan
get(url: str) -> Result[HttpResponse, Union[HttpError, CapabilityDenied]]
```

`url` accepts the `http` scheme, a numeric IPv4 or bracketed IPv6 address, and an explicit port. The client sends one HTTP/1.0 GET and reads the response to connection close. It accepts HTTP/1.0 and HTTP/1.1 responses with a close-delimited or fixed-length body. The exchange has a ten-second deadline and a one-MiB response limit including headers. A redirect response is returned with its original status.

`HttpError` reports invalid input, transport failure, or invalid or unsupported response framing. `CapabilityDenied` reports refusal of `host.http.request` for the canonical IP address and `GET` before connecting. A governed launch that would grant outbound HTTP is refused at launch when the host cannot enforce the grant.

## `HttpResponse`

| Field | Type | Meaning |
| --- | --- | --- |
| `status` | `int` | The HTTP status code. |
| `body` | `bytes` | The buffered response body. |

## `HttpError`

`detail: str` and `message() -> str` give the failure detail.

## Host differences

### Refused connection

`get` returns `HttpError` when no server listens on the port.

| Host | Contract |
| --- | --- |
| Windows | A refusal by the same computer arrives after about 2 seconds. |
| macOS | A refused local connection returns without waiting for the exchange deadline. |

### Response that stops arriving

`get` returns `HttpError` with `detail` equal to `"HTTP request deadline elapsed"` when the ten-second exchange deadline expires during connection, request writing, or response reading.

### Address `0.0.0.0`

`0.0.0.0` is an address to listen on. Use `127.0.0.1` to reach a server on the same computer.

| Host | Contract |
| --- | --- |
| Windows | A request to `0.0.0.0` returns `HttpError` with error 10049. |
| macOS | A request to `0.0.0.0` reaches the same computer. |
