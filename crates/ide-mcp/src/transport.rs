//! MCP transports. Both use newline-delimited JSON (one JSON-RPC message per line), as the MCP
//! stdio transport specifies; TCP simply carries the same stream per connection.
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

use crate::protocol::{Server, ToolHost};

/// Longest accepted message line.
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportEvent {
    ClientConnected(SocketAddr),
    ClientDisconnected(SocketAddr),
}

/// Serve one client until it closes the stream. Requests are handled concurrently (a slow tool
/// does not block `ping`), and replies are written in completion order.
pub async fn serve_stream<H, R, W>(server: Arc<Server<H>>, reader: R, writer: W) -> io::Result<()>
where
    H: ToolHost,
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer_task = tokio::spawn(async move {
        let mut w = writer;
        while let Some(line) = out_rx.recv().await {
            if w.write_all(line.as_bytes()).await.is_err() || w.write_all(b"\n").await.is_err() || w.flush().await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    });

    let mut reader = BufReader::new(reader);
    let mut inflight = JoinSet::new();
    let mut result = Ok(());
    loop {
        let mut buf = Vec::new();
        // Limit how much a single line may buffer before we give up on the client.
        let n = match (&mut reader).take(MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut buf).await {
            Ok(n) => n,
            Err(e) => {
                result = Err(e);
                break;
            }
        };
        if n == 0 {
            break;
        }
        if buf.len() > MAX_LINE_BYTES && !buf.ends_with(b"\n") {
            let err = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"message too large"}}"#;
            let _ = out_tx.send(err.to_string());
            break;
        }
        let line = String::from_utf8_lossy(&buf).trim().to_string();
        if line.is_empty() {
            continue;
        }
        let server = server.clone();
        let tx = out_tx.clone();
        inflight.spawn(async move {
            if let Some(response) = server.handle_message(&line).await {
                let _ = tx.send(response);
            }
        });
    }
    // Let calls that are already running deliver their replies before closing.
    while inflight.join_next().await.is_some() {}
    drop(out_tx);
    let _ = writer_task.await;
    result
}

/// Serve MCP over this process's stdin/stdout. Nothing else may write to stdout while this runs.
pub async fn serve_stdio<H: ToolHost>(server: Arc<Server<H>>) -> io::Result<()> {
    serve_stream(server, tokio::io::stdin(), tokio::io::stdout()).await
}

/// Bind `bind` (`host:port`) and serve every connection on it. Binding errors (port in use,
/// bad address) are returned immediately; the accept loop then runs on the returned task, and
/// aborting it also drops all client connections.
pub async fn listen_tcp<H: ToolHost>(
    server: Arc<Server<H>>,
    bind: &str,
    on_event: Arc<dyn Fn(TransportEvent) + Send + Sync>,
) -> io::Result<(SocketAddr, JoinHandle<()>)> {
    let listener = TcpListener::bind(bind).await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, peer)) = accepted else { continue };
                    let (r, w) = stream.into_split();
                    let (server, on_event) = (server.clone(), on_event.clone());
                    clients.spawn(async move {
                        on_event(TransportEvent::ClientConnected(peer));
                        if let Err(e) = serve_stream(server, r, w).await {
                            tracing::debug!("MCP client {peer} ended with error: {e}");
                        }
                        on_event(TransportEvent::ClientDisconnected(peer));
                    });
                }
                // Reap finished client tasks so the set does not grow without bound.
                Some(_) = clients.join_next(), if !clients.is_empty() => {}
            }
        }
    });
    Ok((addr, handle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ToolOutput;
    use serde_json::{json, Value};
    use std::time::Duration;
    use tokio::io::duplex;

    struct Host;
    impl ToolHost for Host {
        async fn call(&self, name: String, args: Value) -> ToolOutput {
            if name == "search_text" {
                // A slow tool: later requests must still be answered first.
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            ToolOutput::ok(format!("{name} {args}"))
        }
    }

    fn server() -> Arc<Server<Host>> {
        Arc::new(Server::new(Arc::new(Host)))
    }

    async fn read_json_line<R: AsyncBufReadExt + Unpin>(r: &mut R) -> Value {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), r.read_line(&mut line)).await.expect("reply in time").unwrap();
        serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("bad JSON {line:?}: {e}"))
    }

    #[tokio::test]
    async fn stream_handles_concurrency_blank_lines_and_eof() {
        let (client, srv_side) = duplex(1 << 16);
        let (srv_r, srv_w) = tokio::io::split(srv_side);
        let task = tokio::spawn(serve_stream(server(), srv_r, srv_w));
        let (cr, mut cw) = tokio::io::split(client);
        let mut cr = BufReader::new(cr);

        let slow = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search_text","arguments":{"query":"x"}}});
        let fast = json!({"jsonrpc":"2.0","id":2,"method":"ping"});
        cw.write_all(format!("{slow}\n\n   \n{fast}\n").as_bytes()).await.unwrap();

        let first = read_json_line(&mut cr).await;
        assert_eq!(first["id"], 2, "the quick ping overtakes the slow tool call");
        let second = read_json_line(&mut cr).await;
        assert_eq!(second["id"], 1);
        assert!(second["result"]["content"][0]["text"].as_str().unwrap().starts_with("search_text"));

        cw.write_all(b"{broken\n").await.unwrap();
        let err = read_json_line(&mut cr).await;
        assert_eq!(err["error"]["code"], -32700);

        // Closing the client lets the server finish cleanly.
        drop(cw);
        drop(cr);
        let result = tokio::time::timeout(Duration::from_secs(5), task).await.expect("server stops at EOF").unwrap();
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn pending_replies_are_flushed_before_closing() {
        let (client, srv_side) = duplex(1 << 16);
        let (srv_r, srv_w) = tokio::io::split(srv_side);
        let task = tokio::spawn(serve_stream(server(), srv_r, srv_w));
        let (cr, mut cw) = tokio::io::split(client);
        let mut cr = BufReader::new(cr);
        let slow = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"search_text"}});
        cw.write_all(format!("{slow}\n").as_bytes()).await.unwrap();
        cw.shutdown().await.unwrap(); // EOF while the call is still running
        let reply = read_json_line(&mut cr).await;
        assert_eq!(reply["id"], 7, "the in-flight call still answers after EOF");
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn tcp_round_trip_events_and_shutdown() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = events.clone();
        let (addr, handle) = listen_tcp(server(), "127.0.0.1:0", Arc::new(move |e| sink.lock().unwrap().push(e))).await.unwrap();

        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (r, mut w) = stream.into_split();
        let mut r = BufReader::new(r);
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}});
        let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_files","arguments":{"path":"."}}});
        w.write_all(format!("{init}\n{call}\n").as_bytes()).await.unwrap();
        assert_eq!(read_json_line(&mut r).await["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(read_json_line(&mut r).await["result"]["content"][0]["text"], "list_files {\"path\":\".\"}");

        // A second client at the same time.
        let s2 = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (r2, mut w2) = s2.into_split();
        let mut r2 = BufReader::new(r2);
        w2.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n").await.unwrap();
        assert_eq!(read_json_line(&mut r2).await["id"], 9);

        drop((w, r, w2, r2));
        tokio::time::sleep(Duration::from_millis(300)).await;
        {
            let ev = events.lock().unwrap();
            assert_eq!(ev.iter().filter(|e| matches!(e, TransportEvent::ClientConnected(_))).count(), 2);
            assert_eq!(ev.iter().filter(|e| matches!(e, TransportEvent::ClientDisconnected(_))).count(), 2);
        }

        handle.abort();
        let _ = handle.await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(tokio::net::TcpStream::connect(addr).await.is_err(), "the port is closed after abort");
    }

    #[tokio::test]
    async fn bind_errors_are_reported() {
        let first = listen_tcp(server(), "127.0.0.1:0", Arc::new(|_| {})).await.unwrap();
        let in_use = listen_tcp(server(), &first.0.to_string(), Arc::new(|_| {})).await;
        assert!(in_use.is_err(), "port already in use");
        let bad = listen_tcp(server(), "not-an-address", Arc::new(|_| {})).await;
        assert!(bad.is_err());
        first.1.abort();
    }
}
