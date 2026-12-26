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
| Linux, macOS | A refusal by the same computer arrives at once. <!-- not run: Linux, macOS --> |

### Response that stops arriving

`get` returns `HttpError` when the deadline expires while it waits for the response. `detail` holds the host's own text, so do not compare it.

| Host | `detail` |
| --- | --- |
| Windows | Error 10060, whose text describes a failed connection attempt although the connection was made. The text is in the language of the system. |
| Linux, macOS | The text of `EAGAIN`, such as "Resource temporarily unavailable". <!-- not run: Linux, macOS --> |

### Address `0.0.0.0`

`0.0.0.0` is an address to listen on. Use `127.0.0.1` to reach a server on the same computer.

| Host | Contract |
| --- | --- |
| Windows | A request to `0.0.0.0` returns `HttpError` with error 10049. |
| Linux, macOS | A request to `0.0.0.0` reaches the same computer. <!-- not run: Linux, macOS --> |
