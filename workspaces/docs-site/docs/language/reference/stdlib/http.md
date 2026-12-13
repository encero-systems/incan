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
