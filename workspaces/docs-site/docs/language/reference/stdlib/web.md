# `std.web`

The root and `std.web.prelude` export the names below. The module column gives each declaration's narrower import path.

| Module | Name | Contract |
| --- | --- | --- |
| `std.web.app` | `App` | Application server with static method `run(host: str = "127.0.0.1", port: int = 8080) -> None`. It blocks until shutdown. An invalid address, bind failure or server error stops the program with a runtime error. |
| `std.web.routing` | `@route(path: str, methods: list[str] = [GET])` | Registers an async handler for a literal path and the listed HTTP methods. `method` also accepts one method string. An empty method list selects GET. |
| `std.web.routing` | `GET`, `POST`, `PUT`, `DELETE`, `PATCH`, `HEAD`, `OPTIONS` | String constants equal to their names. |
| `std.web.request` | `Query[T]` | Deserializes query parameters to `T`. Rejected query parameters produce HTTP 400. |
| `std.web.request` | `Path[T]` | Deserializes path captures to `T`. A single capture may use a scalar type. |
| `std.web.response` | `Json[T]` | Typed JSON request extractor and response wrapper. Requests require a deserializable `T`, responses a serializable `T`. |
| `std.web.response` | `Html(content: str)` | HTML response with content type `text/html`. |
| `std.web.response` | `Response` | HTTP response type. Its factories are listed below. |
| `std.web.response`, `std.web.macros` | `IntoResponse` | Derive for a one-field wrapper whose payload implements `IntoResponse`. |
| `std.web.macros` | `FromRequestParts` | Derive for a one-field wrapper whose payload implements `FromRequestParts`. |

A route handler must be async. Each scalar parameter must match a named path capture. A typed extractor can supply a parameter directly. A synchronous handler or a parameter that the route cannot supply is refused with `INCAN-T0108`.

## Response factories

| Signature | Response |
| --- | --- |
| `Response.html(content: str) -> Response` | HTTP 200 with an HTML body. |
| `Response.ok() -> Response` | HTTP 200 with an empty body. |
| `Response.status(code: int, body: str) -> Response` | The selected status and text body. An invalid status code uses HTTP 500. |
| `Response.redirect(location: str) -> Response` | HTTP 302 with the selected location. An invalid location header uses HTTP 500. |

## Host differences

The addresses below are values of `host` in `App.run`. On every host, a second server on the same address and port is refused, and the program stops with a runtime error.

### `0.0.0.0` and `127.0.0.1` on one port

| Host | Contract |
| --- | --- |
| Windows | Both can be served at the same time, in either order. A connection to `127.0.0.1` goes to the server on `127.0.0.1`. A successful start on `0.0.0.0` therefore does not show that the port was free. |
| macOS | The second server is refused with "Address already in use", in either order. |
| Linux | The second server is refused with "Address already in use", in either order. <!-- not run: Linux --> |

### IPv6 address `[::]`

| Host | Contract |
| --- | --- |
| Windows | Serves IPv6 only. A connection to `127.0.0.1` is refused. |
| Linux, macOS | Serves IPv6 and IPv4, unless the system is set to keep them apart. <!-- not run: Linux, macOS --> |

### Ports below 1024

| Host | Contract |
| --- | --- |
| Windows | An ordinary account can serve them on `127.0.0.1`. |
| Linux | An ordinary account is refused with "Permission denied", unless the system is set to allow it. <!-- not run: Linux --> |
