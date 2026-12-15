use crate::{
    noise,
    state::{node_key, Config, Key, Registry},
};
use anyhow::{ensure, Result};
use bytes::Bytes;
use http::{Method, Request, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::watch,
    time::timeout,
};

pub struct Controller {
    pub config: Config,
    pub secret: Key,
    pub db: Mutex<Registry>,
    pub updates: watch::Sender<(u64, Vec<peer_wire::Peer>)>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct Auth {
    #[serde(default)]
    auth_key: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Message {
    node_key: String,
    #[serde(default)]
    auth: Option<Auth>,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    compress: String,
    endpoints: Option<Vec<SocketAddr>>,
}

fn node(ip: Ipv4Addr, key: &str, name: &str) -> Value {
    let id = ip.octets()[3];
    let prefix = format!("{ip}/32");
    json!({"ID":id,"StableID":format!("reader-{id}"),"Name":format!("{name}.reader."),
        "User":id,"Key":key,"Addresses":[prefix],"AllowedIPs":[prefix],
        "MachineAuthorized":true,"Online":true})
}

impl Controller {
    pub(crate) fn relay_authorized(&self, machine: Key, node: Key) -> Result<bool> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("registry unavailable"))?;
        db.contains_device(machine, node)
    }

    pub(crate) fn route(&self, machine: Key, path: &str, body: &[u8]) -> Result<Bytes> {
        let msg: Message = serde_json::from_slice(body)?;
        let key = node_key(&msg.node_key)?;
        ensure!(key != node_key(&self.config.hub_key)?, "reserved key");
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("registry unavailable"))?;
        if path == "/machine/register" {
            let ip = db.register(machine, key, &msg.auth.unwrap_or_default().auth_key)?;
            self.updates.send_replace(db.table());
            let id = ip[3];
            return Ok(
                serde_json::to_vec(&json!({"User":{"ID":id,"DisplayName":"Reader"},
                "Login":{"ID":id,"Provider":"reader","LoginName":"reader","DisplayName":"Reader"},
                "MachineAuthorized":true,"NodeKeyExpired":false,"AuthURL":""}))?
                .into(),
            );
        }
        ensure!(path == "/machine/map", "unsupported route");
        let ip = db.lookup(machine, key, if msg.stream { None } else { msg.endpoints })?;
        drop(db);
        if !msg.stream {
            return Ok(Bytes::new());
        }
        let mut hub = node(Ipv4Addr::new(100, 64, 0, 1), &self.config.hub_key, "hub");
        hub["Endpoints"] = json!([self.config.endpoint]);
        // No registered peer table enters this response. Both routes are /32.
        let response =
            json!({"Node":node(ip.into(),&msg.node_key,"device"),"Peers":[hub],"Domain":"reader"});
        let data = serde_json::to_vec(&response)?;
        let frame = match msg.compress.as_str() {
            "" => data,
            "zstd" => ruzstd::encoding::compress_to_vec(
                data.as_slice(),
                ruzstd::encoding::CompressionLevel::Fastest,
            ),
            _ => anyhow::bail!("unsupported compression"),
        };
        let mut bytes = Vec::with_capacity(frame.len() + 4);
        bytes.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&frame);
        Ok(bytes.into())
    }

    async fn request(self: Arc<Self>, machine: Key, req: Request<h2::RecvStream>) -> (u16, Bytes) {
        if req.method() != Method::POST
            || !matches!(req.uri().path(), "/machine/register" | "/machine/map")
        {
            return (404, Bytes::new());
        }
        let (parts, mut input) = req.into_parts();
        let mut body = Vec::new();
        while let Some(chunk) = input.data().await {
            let Ok(chunk) = chunk else {
                return (400, Bytes::new());
            };
            if body.len() + chunk.len() > 65536 {
                return (413, Bytes::new());
            }
            body.extend_from_slice(&chunk);
            if input.flow_control().release_capacity(chunk.len()).is_err() {
                return (400, Bytes::new());
            }
        }
        // fsync and compression stay off the asynchronous circuit task.
        match tokio::task::spawn_blocking(move || self.route(machine, parts.uri.path(), &body))
            .await
        {
            Ok(Ok(bytes)) => (200, bytes),
            _ => (403, Bytes::new()),
        }
    }

    pub async fn serve<S>(self: Arc<Self>, io: S) -> Result<()>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let Some((machine, pipe)) =
            timeout(Duration::from_secs(20), noise::accept(io, self.secret)).await??
        else {
            return Ok(());
        };
        let mut conn = h2::server::Builder::new()
            .max_concurrent_streams(4)
            .max_header_list_size(8192)
            .handshake::<_, Bytes>(pipe)
            .await?;
        while let Some(incoming) = conn.accept().await {
            let (req, mut tx) = incoming?;
            let app = self.clone();
            tokio::spawn(async move {
                let (code, data) = timeout(Duration::from_secs(20), app.request(machine, req))
                    .await
                    .unwrap_or((408, Bytes::new()));
                let Ok(resp) = Response::builder()
                    .status(code)
                    .header("content-length", data.len())
                    .body(())
                else {
                    return;
                };
                if let Ok(mut send) = tx.send_response(resp, data.is_empty()) {
                    if !data.is_empty() {
                        let _ = send.send_data(data, true);
                    }
                }
            });
        }
        Ok(())
    }
}
