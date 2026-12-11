use crate::client::Client;
use anyhow::{ensure, Context, Result};
use iroh::endpoint::RecvStream;
use reader_shared::http;
use reader_shared::updates::{valid_digest, Reply, Request, MAX_APK_BYTES, MAX_FRAME};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

fn request(path: &str) -> Option<Request> {
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        ["release"] => Some(Request::Check),
        ["join", version, sha256] if valid_digest(sha256) => Some(Request::Join {
            version: version.parse().ok()?,
            sha256: (*sha256).to_owned(),
        }),
        ["apk", version, sha256, offset] if valid_digest(sha256) => Some(Request::Fetch {
            version: version.parse().ok()?,
            sha256: (*sha256).to_owned(),
            offset: offset.parse().ok()?,
        }),
        _ => None,
    }
}

async fn exchange(client: &Client, request: &Request) -> Result<(Reply, RecvStream)> {
    let connection = client.update_connection().await?;
    let (mut send, mut recv) = connection.open_bi().await?;
    send.write_all(&postcard::to_allocvec(request)?).await?;
    send.finish()?;
    let mut size = [0; 4];
    recv.read_exact(&mut size).await?;
    let size = u32::from_be_bytes(size) as usize;
    ensure!(size <= MAX_FRAME, "update response too large");
    let mut header = vec![0; size];
    recv.read_exact(&mut header).await?;
    Ok((postcard::from_bytes(&header)?, recv))
}

pub async fn serve(
    client: &Client,
    path: &str,
    output: &mut (impl AsyncWrite + Unpin),
) -> Result<()> {
    let Some(request) = request(path) else {
        output.write_all(&http::empty(404)).await?;
        return Ok(());
    };
    let Ok(Ok((reply, mut recv))) =
        timeout(Duration::from_secs(27), exchange(client, &request)).await
    else {
        output.write_all(&http::empty(503)).await?;
        return Ok(());
    };
    let code = match reply {
        Reply::Release(release) if matches!(request, Request::Check) && release.valid() => {
            let body = format!(
                r#"{{"version_code":{},"version_name":"{}","size":{},"sha256":"{}","paused":{}}}"#,
                release.version_code,
                release.version_name,
                release.size,
                release.sha256,
                release.paused
            );
            output
                .write_all(&http::response(reader_shared::Reply {
                    code: 200,
                    content_type: "application/json",
                    body: body.as_bytes(),
                }))
                .await?;
            return Ok(());
        }
        Reply::Waiting(position) if matches!(request, Request::Join { .. }) => {
            let header = format!("HTTP/1.0 202 Waiting\r\nX-Queue-Position: {position}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            output.write_all(header.as_bytes()).await?;
            return Ok(());
        }
        Reply::Ready if matches!(request, Request::Join { .. }) => 200,
        Reply::Stream(size)
            if matches!(request, Request::Fetch { .. }) && (1..=MAX_APK_BYTES).contains(&size) =>
        {
            let header =
                format!("HTTP/1.0 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n");
            output.write_all(header.as_bytes()).await?;
            // Keep the last chunk until QUIC confirms the stream ended cleanly.
            // The local client may close as soon as it receives the advertised length.
            let bulk = size.saturating_sub(32 * 1024);
            let copied = tokio::io::copy(&mut (&mut recv).take(bulk), output)
                .await
                .context("copy update stream")?;
            ensure!(copied == bulk, "update stream ended early");
            let mut tail = vec![0; (size - bulk) as usize];
            recv.read_exact(&mut tail).await?;
            ensure!(
                recv.read(&mut [0]).await?.is_none(),
                "update stream exceeded its declared size"
            );
            output.write_all(&tail).await?;
            return Ok(());
        }
        Reply::Unavailable => 404,
        Reply::Rejected => 429,
        _ => 503,
    };
    output.write_all(&http::empty(code)).await?;
    Ok(())
}
