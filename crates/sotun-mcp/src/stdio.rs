//! stdio transport: one JSON-RPC message per line on stdin, one per line on stdout.
//! Logs go to stderr (never stdout, it belongs to the protocol).

use sotun_kernel::Kernel;
use sotun_types::{Error, Principal, Result};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::task::JoinSet;

use crate::{Caller, McpServer};

/// Run the MCP stdio loop until stdin closes. `principal` was authenticated by the CLI (API token).
pub async fn serve_stdio(kernel: Kernel, principal: Principal) -> Result<()> {
    serve_io(
        McpServer::new(kernel),
        Caller::new(principal),
        tokio::io::stdin(),
        tokio::io::stdout(),
    )
    .await
}

/// The loop over any reader/writer pair. Requests run concurrently, so a slow tool call does not
/// block `ping`; replies are written one line at a time.
pub async fn serve_io<R, W>(
    server: McpServer,
    caller: Caller,
    input: R,
    mut output: W,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if output.write_all(line.as_bytes()).await.is_err()
                || output.write_all(b"\n").await.is_err()
                || output.flush().await.is_err()
            {
                break;
            }
        }
    });
    let mut lines = BufReader::new(input).lines();
    let mut inflight = JoinSet::new();
    loop {
        let line = lines
            .next_line()
            .await
            .map_err(|e| Error::internal().detail(format!("stdin: {e}")))?;
        let Some(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let (server, caller, tx) = (server.clone(), caller.clone(), tx.clone());
        inflight.spawn(async move {
            if let Some(reply) = server.handle_bytes(&caller, line.as_bytes()).await {
                let _ = tx.send(serde_json::to_string(&reply).unwrap_or_default());
            }
        });
    }
    while inflight.join_next().await.is_some() {}
    drop(tx);
    let _ = writer.await;
    Ok(())
}
