//! One client's session over a pair of streams: when it ends, and with which exit code.
//!
//! The protocol library answers `exit` by refusing further messages, but its read loop still waits for one, so on its
//! own a server lives until its client closes the input. The session watches the messages themselves instead.

use std::future::Future;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::Runtime;
use tokio::sync::Notify;
use tower_lsp::jsonrpc::Request;
use tower_lsp::{LspService, Server};
use tower_service::Service;

use crate::IncanLanguageServer;

/// How a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// The client sent `exit` after it had asked for `shutdown`.
    Exited,
    /// The client sent `exit` without asking for `shutdown` first, which the protocol answers with exit code 1.
    ExitedWithoutShutdown,
    /// The client closed the input without sending `exit`.
    InputClosed,
}

impl From<SessionEnd> for ExitCode {
    /// The process exit code the protocol gives this end.
    fn from(end: SessionEnd) -> Self {
        match end {
            SessionEnd::Exited | SessionEnd::InputClosed => Self::SUCCESS,
            SessionEnd::ExitedWithoutShutdown => Self::FAILURE,
        }
    }
}

/// Which of the two messages that end a session the client has sent.
#[derive(Default)]
struct Ending {
    shutdown: AtomicBool,
    exit: Notify,
}

/// A service that records the client's `shutdown` and `exit` and otherwise passes every message on.
struct Watched<S> {
    service: S,
    ending: Arc<Ending>,
}

impl<S: Service<Request>> Service<Request> for Watched<S> {
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    /// Ready when the watched service is.
    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.service.poll_ready(context)
    }

    /// Record a message that ends the session, after the watched service has taken it.
    fn call(&mut self, request: Request) -> Self::Future {
        let shutdown = request.method() == "shutdown";
        let exit = request.method() == "exit";
        let answer = self.service.call(request);
        if shutdown {
            self.ending.shutdown.store(true, Ordering::Release);
        }
        if exit {
            self.ending.exit.notify_one();
        }
        answer
    }
}

/// Serve one client until it sends `exit` or closes its input. `profile` is the artifact profile every unit
/// description of the session uses.
pub async fn serve<I, O>(input: I, output: O, profile: Arc<str>) -> SessionEnd
where
    I: AsyncRead + Unpin,
    O: AsyncWrite,
{
    let (service, socket) = LspService::new(move |client| IncanLanguageServer::new(client, profile));
    let ending = Arc::new(Ending::default());
    let watched = Watched {
        service,
        ending: Arc::clone(&ending),
    };
    tokio::select! {
        biased;
        () = ending.exit.notified() => {
            if ending.shutdown.load(Ordering::Acquire) {
                SessionEnd::Exited
            } else {
                SessionEnd::ExitedWithoutShutdown
            }
        }
        () = Server::new(input, output, socket).serve(watched) => SessionEnd::InputClosed,
    }
}

/// Run `task` to its end and leave the runtime without waiting for its blocking threads. The thread that reads the
/// standard input stays blocked until the client closes it, and a client may keep it open until this process ends.
pub fn run_to_end<T>(runtime: Runtime, task: impl Future<Output = T>) -> T {
    let result = runtime.block_on(task);
    runtime.shutdown_background();
    result
}

#[cfg(test)]
mod tests {
    use super::{Arc, SessionEnd, run_to_end, serve};
    use std::future::Future;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    /// The client's side of a session.
    struct Client {
        input: DuplexStream,
        output: DuplexStream,
        read: Vec<u8>,
        /// The addresses diagnostics were published for, in order.
        published: Vec<String>,
    }

    impl Client {
        /// Send one message, framed as the protocol does.
        async fn send(&mut self, message: serde_json::Value) -> Result<(), Box<dyn std::error::Error>> {
            let body = message.to_string();
            let framed = format!("Content-Length: {}\r\n\r\n{body}", body.len());
            Ok(self.input.write_all(framed.as_bytes()).await?)
        }

        /// The server's next message.
        async fn next(&mut self) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
            loop {
                let text = std::str::from_utf8(&self.read).unwrap_or_default();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length: usize = head.rsplit(' ').next().unwrap_or_default().parse()?;
                    if let Some(message) = body.get(..length) {
                        let message: serde_json::Value = serde_json::from_str(message)?;
                        if message["method"] == "textDocument/publishDiagnostics" {
                            let uri = message["params"]["uri"].as_str().unwrap_or_default();
                            self.published.push(uri.to_owned());
                        }
                        self.read.drain(..head.len() + 4 + length);
                        return Ok(message);
                    }
                }
                if self.output.read_buf(&mut self.read).await? == 0 {
                    return Err("the server closed its output".into());
                }
            }
        }

        /// Send one request and return its result, passing over the server's other messages.
        async fn ask(
            &mut self,
            method: &str,
            params: serde_json::Value,
        ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
            let mut request = serde_json::json!({"jsonrpc": "2.0", "id": method, "method": method});
            if !params.is_null() {
                request["params"] = params;
            }
            self.send(request).await?;
            loop {
                let mut message = self.next().await?;
                if message["id"] == method {
                    return Ok(message["result"].take());
                }
            }
        }

        /// Open a document and return the first diagnostic the server publishes next, with the address it is for.
        async fn open(&mut self, uri: &str, text: &str) -> Result<(String, String), Box<dyn std::error::Error>> {
            let document = serde_json::json!({"uri": uri, "languageId": "incan", "version": 1, "text": text});
            let params = serde_json::json!({"textDocument": document});
            self.send(serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": params}))
                .await?;
            loop {
                let message = self.next().await?;
                if message["method"] == "textDocument/publishDiagnostics" {
                    let uri = message["params"]["uri"].as_str().unwrap_or_default();
                    let said = message["params"]["diagnostics"][0]["message"]
                        .as_str()
                        .unwrap_or_default();
                    return Ok((uri.to_owned(), said.to_owned()));
                }
            }
        }
    }

    /// Serve one client whose side `act` plays, and return how the session ended with what `act` returned. What `act`
    /// keeps of the client stays open until the session has ended; a session that does not end is an error.
    fn session<T, F: Future<Output = Result<T, Box<dyn std::error::Error>>>>(
        act: impl FnOnce(Client) -> F,
    ) -> Result<(SessionEnd, T), Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        run_to_end(runtime, async {
            let (input, server_input) = tokio::io::duplex(1 << 16);
            let (server_output, output) = tokio::io::duplex(1 << 16);
            let client = act(Client {
                input,
                output,
                read: Vec::new(),
                published: Vec::new(),
            });
            let served = serve(server_input, server_output, Arc::from("debug"));
            let both = async { tokio::join!(client, served) };
            let (acted, end) = tokio::time::timeout(Duration::from_secs(20), both)
                .await
                .map_err(|_| "the session did not end")?;
            Ok((end, acted?))
        })
    }

    /// Send `requests`, each answered before the next, and then `exit`, keeping the input open.
    fn exit_after(requests: &[&str]) -> Result<SessionEnd, Box<dyn std::error::Error>> {
        let ended = session(|mut client| async move {
            for method in requests {
                let params = match *method {
                    "initialize" => serde_json::json!({"capabilities": {}}),
                    _ => serde_json::Value::Null,
                };
                client.ask(method, params).await?;
            }
            client
                .send(serde_json::json!({"jsonrpc": "2.0", "method": "exit"}))
                .await?;
            Ok(client)
        })?;
        Ok(ended.0)
    }

    /// `exit` ends the session while the client still holds the input open, and only an `exit` that follows `shutdown`
    /// is a success. A client that closes the input ends it too.
    #[test]
    fn a_session_ends_at_exit_with_the_protocols_code() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(exit_after(&["initialize", "shutdown"])?, SessionEnd::Exited);
        assert_eq!(exit_after(&["initialize"])?, SessionEnd::ExitedWithoutShutdown);
        assert_eq!(exit_after(&[])?, SessionEnd::ExitedWithoutShutdown);
        let (closed, ()) = session(|client| async move {
            drop(client);
            Ok(())
        })?;
        assert_eq!(closed, SessionEnd::InputClosed);
        Ok(())
    }

    /// The process does not wait for a blocked read of its input once its session has ended.
    #[test]
    fn the_end_does_not_wait_for_a_blocked_read() -> Result<(), Box<dyn std::error::Error>> {
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let (ended, end) = std::sync::mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        std::thread::spawn(move || {
            run_to_end(runtime, async move {
                let (started, start) = tokio::sync::oneshot::channel();
                drop(tokio::task::spawn_blocking(move || {
                    let _ = started.send(());
                    let _ = blocked.recv();
                }));
                let _ = start.await;
            });
            let _ = ended.send(());
        });
        let outcome = end.recv_timeout(Duration::from_secs(20));
        drop(release);
        outcome.map_err(|_| "the runtime waited for the blocked thread".into())
    }

    /// A document of another scheme at an open file's path changes neither that file's text nor its diagnostics. It is
    /// said not to be a file, and its outline and highlighting come from its own text.
    #[test]
    fn a_document_that_is_no_file_leaves_the_file_at_its_path_alone() -> Result<(), Box<dyn std::error::Error>> {
        /// What the server says of a document it cannot check.
        const NO_FILE: &str = "Incan analyzes documents that are files";

        let path = std::env::temp_dir().join(format!("incan-lsp-session-{}.incn", std::process::id()));
        let file = tower_lsp::lsp_types::Url::from_file_path(path).map_err(|()| "the fixture path is not absolute")?;
        let earlier = format!("git:{}", file.path());
        let file = file.to_string();
        let (_, ()) = session(|mut client| async move {
            client
                .ask("initialize", serde_json::json!({"capabilities": {}}))
                .await?;
            let current = client.open(&file, "def current() -> int:\n    return 1\n").await?;
            // A file is asked about; without an Oven beside the test its answer is that there is none.
            assert_eq!(current.0, file);
            assert_ne!(current.1, NO_FILE);
            let other = client.open(&earlier, "def earlier() -> int:\n    return 2\n").await?;
            assert_eq!(other, (earlier.clone(), NO_FILE.to_owned()));
            for (uri, name) in [(&file, "current"), (&earlier, "earlier")] {
                let document = serde_json::json!({"textDocument": {"uri": uri}});
                let outline = client.ask("textDocument/documentSymbol", document.clone()).await?;
                assert_eq!(outline[0]["name"], name, "{uri}");
                let tokens = client.ask("textDocument/semanticTokens/full", document).await?;
                assert!(tokens["data"].as_array().is_some_and(|data| !data.is_empty()), "{uri}");
            }
            // Every request above was answered after any diagnostics the second document could have caused.
            assert_eq!(client.published, [file, earlier]);
            Ok(())
        })?;
        Ok(())
    }
}
