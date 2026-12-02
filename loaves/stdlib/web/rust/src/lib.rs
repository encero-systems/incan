//! Route registration and HTTP serving runtime: the Rust facet of the `web` standard library component.
//!
//! Web route registration is inventory-driven. The compiler/proc-macro layer emits `inventory::submit!` calls
//! containing `RouteEntry` records, and `App::run` builds the router from those records at runtime.
//!
//! This crate is a transitional host-runtime boundary, not a stable general-purpose web framework API. It exists so
//! generated Incan web programs have a concrete Rust target while the `std.web` surface and runtime ownership model
//! are still settling. Public items here should be treated as generated-code support unless the Incan stdlib stubs and
//! language docs explicitly expose them.

// FIXME: this module needs to be rewritten in Incan once the appropriate RFCs are implemented.

#![deny(clippy::unwrap_used)]

use std::fmt;
use std::net::{AddrParseError, SocketAddr};

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{Html as AxumHtmlInner, IntoResponse, Response as AxumRawResponse};
use incan_std_primitives::errors::raise;
use tokio::runtime::Runtime;

// Re-export axum types so stdlib Incan modules can import them via `incan_std_web::Json`, etc. These are transitional
// generated-code targets for the current host runtime.
pub use axum::Json;

/// An HTML response body: the text is served with `Content-Type: text/html`.
///
/// `std.web` writes this type without a type argument (`-> Html`, `Html("<p>ok</p>")`), so the facet closes axum's
/// generic [`axum::response::Html`] over text here instead of leaving an open generic for every signature to complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Html(pub String);

impl IntoResponse for Html {
    fn into_response(self) -> AxumRawResponse {
        AxumHtmlInner(self.0).into_response()
    }
}

pub const GET: &str = "GET";
pub const POST: &str = "POST";
pub const PUT: &str = "PUT";
pub const DELETE: &str = "DELETE";
pub const PATCH: &str = "PATCH";
pub const HEAD: &str = "HEAD";
pub const OPTIONS: &str = "OPTIONS";

// TODO: make these significantly smaller ints once Incan supports that
pub const HTTP_OK: i64 = 200;
pub const HTTP_CREATED: i64 = 201;
pub const HTTP_NO_CONTENT: i64 = 204;
pub const HTTP_BAD_REQUEST: i64 = 400;
pub const HTTP_UNAUTHORIZED: i64 = 401;
pub const HTTP_FORBIDDEN: i64 = 403;
pub const HTTP_NOT_FOUND: i64 = 404;
pub const HTTP_INTERNAL_ERROR: i64 = 500;

pub struct RouteEntry {
    pub path: &'static str,
    pub method: &'static str,
    pub register: fn(Router) -> Router,
}

impl RouteEntry {
    #[must_use]
    pub const fn new(path: &'static str, method: &'static str, register: fn(Router) -> Router) -> Self {
        Self { path, method, register }
    }
}

inventory::collect!(RouteEntry);

/// Why the web server could not start, or why it stopped serving.
#[derive(Debug)]
pub enum WebServerError {
    /// `host` and `port` do not form a socket address.
    InvalidAddress { address: String, source: AddrParseError },
    /// The Tokio runtime that drives the server could not be created.
    Runtime(std::io::Error),
    /// The TCP listener could not bind the address.
    Bind {
        address: SocketAddr,
        source: std::io::Error,
    },
    /// The server stopped with an I/O error.
    Serve(std::io::Error),
}

impl fmt::Display for WebServerError {
    /// Name the failed step, the address where one is known, and the underlying error.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAddress { address, source } => write!(f, "invalid bind address `{address}`: {source}"),
            Self::Runtime(source) => write!(f, "failed to create tokio runtime: {source}"),
            Self::Bind { address, source } => write!(f, "failed to bind {address}: {source}"),
            Self::Serve(source) => write!(f, "server error: {source}"),
        }
    }
}

impl std::error::Error for WebServerError {
    /// Return the address-parse or I/O error behind the failure.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidAddress { source, .. } => Some(source),
            Self::Runtime(source) | Self::Bind { source, .. } | Self::Serve(source) => Some(source),
        }
    }
}

/// Minimal application handle for generated web programs.
///
/// This handle is part of the transitional web runtime. It is intentionally small and should not be extended as a
/// general stable application framework without first moving that contract into the Incan stdlib surface.
#[derive(Default)]
pub struct App {}

impl App {
    /// Create a new app handle.
    pub fn new() -> Self {
        Self {}
    }

    /// Blocking run helper so sync `main` functions can start the server.
    ///
    /// # Errors
    ///
    /// Returns a [`WebServerError`] if the bind address is invalid, the Tokio runtime cannot be created, the TCP
    /// listener fails to bind, or the server returns an error.
    pub fn run(&self, host: &str, port: i64) -> Result<(), WebServerError> {
        let address = format!("{host}:{port}");
        let addr: SocketAddr = address
            .parse()
            .map_err(|source| WebServerError::InvalidAddress { address, source })?;

        let mut router = Router::new();
        for entry in inventory::iter::<RouteEntry> {
            router = (entry.register)(router);
        }

        let rt = Runtime::new().map_err(WebServerError::Runtime)?;
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind(addr)
                .await
                .map_err(|source| WebServerError::Bind { address: addr, source })?;
            axum::serve(listener, router).await.map_err(WebServerError::Serve)
        })
    }
}

/// Start the web server.
///
/// This is the directly imported host function called by the `App::run` wrapper in `app.incn`. It creates a temporary
/// `App` instance and delegates to the instance method without requiring an instance in Incan source.
///
/// `std.web` declares `run` as returning `None`, so a server that cannot start or stops with an error is an Incan
/// runtime error: the failure is raised through the runtime's error helper with the [`WebServerError`] text, and the
/// program stops.
pub fn run(host: String, port: i64) {
    if let Err(error) = App::new().run(&host, port) {
        raise(error);
    }
}

#[must_use]
pub fn response_html(content: String) -> AxumRawResponse {
    AxumHtmlInner(content).into_response()
}

#[must_use]
pub fn response_ok() -> AxumRawResponse {
    AxumRawResponse::new(axum::body::Body::empty())
}

#[must_use]
pub fn response_status(code: i64, body: String) -> AxumRawResponse {
    let status = u16::try_from(code)
        .ok()
        .and_then(|value| StatusCode::from_u16(value).ok())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, body).into_response()
}

#[must_use]
pub fn response_redirect(location: String) -> AxumRawResponse {
    match axum::response::Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location)
        .body(axum::body::Body::empty())
    {
        Ok(response) => response,
        Err(_err) => (StatusCode::INTERNAL_SERVER_ERROR, "failed to build redirect response").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::{App, WebServerError};

    /// A host and port that do not form a socket address are reported with the address, not raised.
    #[test]
    fn run_reports_an_invalid_bind_address() -> Result<(), Box<dyn std::error::Error>> {
        match App::new().run("not a host", 8080) {
            Err(error @ WebServerError::InvalidAddress { .. }) => {
                assert!(
                    error
                        .to_string()
                        .starts_with("invalid bind address `not a host:8080`: ")
                );
                Ok(())
            }
            other => Err(format!("expected an invalid bind address, got {other:?}").into()),
        }
    }

    /// A port another listener holds is reported as a bind failure on that address, not raised.
    #[test]
    fn run_reports_a_port_it_cannot_bind() -> Result<(), Box<dyn std::error::Error>> {
        let taken = std::net::TcpListener::bind("127.0.0.1:0")?;
        let held = taken.local_addr()?;
        match App::new().run("127.0.0.1", i64::from(held.port())) {
            Err(error @ WebServerError::Bind { address, .. }) => {
                assert_eq!(address, held);
                assert!(error.to_string().starts_with(&format!("failed to bind {held}: ")));
                Ok(())
            }
            other => Err(format!("expected a bind failure, got {other:?}").into()),
        }
    }
}
