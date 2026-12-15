//! Tailscale's TS2021 HTTP bootstrap and Noise transport.
//!
//! The public key endpoint and the upgrade framing are kept here so the HTTP/2
//! server only sees an authenticated, plaintext byte stream.

use std::{
    io,
    sync::{Arc, Mutex},
};

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chacha20poly1305::{
    aead::{AeadInOut, KeyInit},
    ChaCha20Poly1305, Nonce, Tag,
};
use snow::{
    params::{CipherChoice, DHChoice, HashChoice, NoiseParams},
    resolvers::{CryptoResolver, DefaultResolver},
    types::{Cipher, Dh, Hash, Random},
    TransportState,
};
use tokio::io::{
    self as tokio_io, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream,
};
use x25519_dalek::{PublicKey, StaticSecret};

const NOISE_NAME: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
const PROLOGUE_PREFIX: &str = "Tailscale Control Protocol v";
const UPGRADE: &str = "tailscale-control-protocol";
const HANDSHAKE_HEADER: &str = "X-Tailscale-Handshake";
const MSG_INITIATION: u8 = 1;
const MSG_RESPONSE: u8 = 2;
const MSG_RECORD: u8 = 4;
const HEADER_LEN: usize = 3;
const INITIATION_HEADER_LEN: usize = 5;
const INITIATION_LEN: usize = 101;
const MAX_FRAME_LEN: usize = 4096;
const MAX_CIPHERTEXT_LEN: usize = MAX_FRAME_LEN - HEADER_LEN;
const MAX_PLAINTEXT_LEN: usize = MAX_CIPHERTEXT_LEN - 16;
const TAG_LEN: usize = 16;
const HTTP_HEADERS_LIMIT: usize = 16 * 1024;
const HTTP_HEADER_COUNT: usize = 64;
const H2_PIPE_CAPACITY: usize = 64 * 1024;

/// Accepts a Tailscale `/key` request or a TS2021 Noise upgrade.
///
/// A successful upgrade returns the authenticated machine public key and the
/// plaintext side of a duplex stream. The caller can speak HTTP/2 over that
/// stream; this function owns the encrypted socket framing.
pub async fn accept<S>(mut io: S, secret: [u8; 32]) -> Result<Option<([u8; 32], DuplexStream)>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let request = read_http_request(&mut io).await?;
    let method = request.method.as_str();
    let path = request.path.split('?').next().unwrap_or(&request.path);

    if method == "GET" && path == "/key" {
        let public_key = PublicKey::from(&StaticSecret::from(secret)).to_bytes();
        let body = format!("{{\"PublicKey\":\"mkey:{}\"}}", hex_lower(&public_key));
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        io.write_all(response.as_bytes()).await?;
        io.flush().await?;
        return Ok(None);
    }

    if method != "POST" || path != "/ts2021" {
        write_http_status(&mut io, "404 Not Found").await?;
        return Ok(None);
    }

    if request.version != Some(1)
        || !header_token_contains(&request.headers, "Connection", "upgrade")?
        || !header_equals(&request.headers, "Upgrade", UPGRADE)?
        || header_present(&request.headers, "Transfer-Encoding")
        || content_length(&request.headers)?.unwrap_or(0) != 0
    {
        write_http_status(&mut io, "400 Bad Request").await?;
        bail!("invalid TS2021 HTTP upgrade request");
    }

    let encoded_init = match one_header(&request.headers, HANDSHAKE_HEADER)? {
        Some(value) => std::str::from_utf8(value).context("handshake header is not ASCII")?,
        None => {
            write_http_status(&mut io, "400 Bad Request").await?;
            bail!("missing TS2021 handshake header");
        }
    };
    let init = match STANDARD.decode(encoded_init.trim()) {
        Ok(init) => init,
        Err(err) => {
            write_http_status(&mut io, "400 Bad Request").await?;
            return Err(err).context("decoding TS2021 handshake header");
        }
    };
    if init.len() != INITIATION_LEN
        || init[2] != MSG_INITIATION
        || u16::from_be_bytes([init[3], init[4]]) as usize != INITIATION_LEN - INITIATION_HEADER_LEN
    {
        write_http_status(&mut io, "400 Bad Request").await?;
        bail!("malformed TS2021 initiation message");
    }

    let version = u16::from_be_bytes([init[0], init[1]]);
    let prologue = format!("{PROLOGUE_PREFIX}{version}");
    let params: NoiseParams = NOISE_NAME.parse().context("parsing Noise parameters")?;
    let mut handshake = snow::Builder::with_resolver(params, Box::new(Ts2021Resolver::default()))
        .local_private_key(&secret)
        .context("setting TS2021 responder key")?
        .prologue(prologue.as_bytes())
        .context("setting TS2021 prologue")?
        .build_responder()
        .context("building TS2021 Noise responder")?;

    let mut handshake_payload = [0u8; 256];
    handshake
        .read_message(&init[INITIATION_HEADER_LEN..], &mut handshake_payload)
        .context("authenticating TS2021 initiation")?;
    let remote_static = handshake
        .get_remote_static()
        .ok_or_else(|| anyhow!("Noise handshake did not provide a machine key"))?;
    let peer: [u8; 32] = remote_static
        .try_into()
        .map_err(|_| anyhow!("invalid machine public key length"))?;

    let mut noise_response = [0u8; 128];
    let noise_response_len = handshake
        .write_message(&[], &mut noise_response)
        .context("writing TS2021 Noise response")?;
    if noise_response_len != 48 {
        bail!("unexpected TS2021 Noise response length {noise_response_len}");
    }
    let transport = handshake
        .into_transport_mode()
        .context("entering TS2021 transport mode")?;

    io.write_all(
        b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: tailscale-control-protocol\r\n\r\n",
    )
    .await?;
    let mut framed_response = [0u8; HEADER_LEN + 48];
    framed_response[0] = MSG_RESPONSE;
    framed_response[1..3].copy_from_slice(&48u16.to_be_bytes());
    framed_response[3..].copy_from_slice(&noise_response[..noise_response_len]);
    io.write_all(&framed_response).await?;
    io.flush().await?;

    let transport = Arc::new(Mutex::new(transport));
    let (h2_side, app_side) = tokio_io::duplex(H2_PIPE_CAPACITY);
    let (h2_read, h2_write) = tokio_io::split(h2_side);
    let (wire_read, wire_write) = tokio_io::split(io);

    // Tie the two halves together so a dropped client cannot leave a pump behind.
    tokio::spawn(async move {
        tokio::select! {
            _=pump_h2_to_wire(h2_read, wire_write, transport.clone())=>{},
            _=pump_wire_to_h2(wire_read, h2_write, transport)=>{},
            _=tokio::time::sleep(std::time::Duration::from_secs(90))=>{},
        }
    });

    Ok(Some((peer, app_side)))
}

#[derive(Debug)]
struct HttpRequest {
    method: String,
    path: String,
    version: Option<u8>,
    headers: Vec<(String, Vec<u8>)>,
}

async fn read_http_request<S>(io: &mut S) -> Result<HttpRequest>
where
    S: AsyncRead + Unpin,
{
    let mut bytes = Vec::with_capacity(1024);
    while !bytes.ends_with(b"\r\n\r\n") {
        if bytes.len() >= HTTP_HEADERS_LIMIT {
            bail!("HTTP request headers exceed the configured limit");
        }
        let mut byte = [0u8; 1];
        io.read_exact(&mut byte)
            .await
            .context("reading HTTP request")?;
        bytes.push(byte[0]);
    }

    let mut headers = [httparse::EMPTY_HEADER; HTTP_HEADER_COUNT];
    let mut parsed = httparse::Request::new(&mut headers);
    match parsed.parse(&bytes).context("parsing HTTP request")? {
        httparse::Status::Complete(consumed) if consumed == bytes.len() => {}
        _ => bail!("incomplete HTTP request headers"),
    }

    let method = parsed
        .method
        .context("HTTP request has no method")?
        .to_owned();
    let path = parsed.path.context("HTTP request has no path")?.to_owned();
    let version = parsed.version;
    let headers = parsed
        .headers
        .iter()
        .map(|header| (header.name.to_owned(), header.value.to_vec()))
        .collect();
    Ok(HttpRequest {
        method,
        path,
        version,
        headers,
    })
}

fn one_header<'a>(headers: &'a [(String, Vec<u8>)], name: &str) -> Result<Option<&'a [u8]>> {
    let mut found = None;
    for (header_name, value) in headers {
        if header_name.eq_ignore_ascii_case(name) {
            if found.is_some() {
                bail!("duplicate {name} header");
            }
            found = Some(value.as_slice());
        }
    }
    Ok(found)
}

fn header_present(headers: &[(String, Vec<u8>)], name: &str) -> bool {
    headers
        .iter()
        .any(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
}

fn header_equals(headers: &[(String, Vec<u8>)], name: &str, expected: &str) -> Result<bool> {
    Ok(one_header(headers, name)?
        .and_then(|value| std::str::from_utf8(value).ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case(expected)))
}

fn header_token_contains(
    headers: &[(String, Vec<u8>)],
    name: &str,
    expected: &str,
) -> Result<bool> {
    Ok(one_header(headers, name)?
        .and_then(|value| std::str::from_utf8(value).ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(expected))
        }))
}

fn content_length(headers: &[(String, Vec<u8>)]) -> Result<Option<usize>> {
    one_header(headers, "Content-Length")?
        .map(|value| {
            std::str::from_utf8(value)
                .context("Content-Length is not ASCII")?
                .trim()
                .parse::<usize>()
                .context("invalid Content-Length")
        })
        .transpose()
}

async fn write_http_status<S>(io: &mut S, status: &str) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let response = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    io.write_all(response.as_bytes()).await?;
    io.flush().await
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

#[derive(Default)]
struct Ts2021Resolver {
    inner: DefaultResolver,
}

impl CryptoResolver for Ts2021Resolver {
    fn resolve_rng(&self) -> Option<Box<dyn Random>> {
        self.inner.resolve_rng()
    }

    fn resolve_dh(&self, choice: &DHChoice) -> Option<Box<dyn Dh>> {
        self.inner.resolve_dh(choice)
    }

    fn resolve_hash(&self, choice: &HashChoice) -> Option<Box<dyn Hash>> {
        self.inner.resolve_hash(choice)
    }

    fn resolve_cipher(&self, choice: &CipherChoice) -> Option<Box<dyn Cipher>> {
        match choice {
            CipherChoice::ChaChaPoly => Some(Box::new(Ts2021ChaChaPoly::default())),
            _ => self.inner.resolve_cipher(choice),
        }
    }
}

/// TS2021 encodes the 64-bit Noise nonce in network byte order. This differs
/// from the little-endian nonce used by the stock Noise transport cipher.
#[derive(Default)]
struct Ts2021ChaChaPoly {
    key: [u8; 32],
}

impl Cipher for Ts2021ChaChaPoly {
    fn name(&self) -> &'static str {
        "ChaChaPoly"
    }

    fn set(&mut self, key: &[u8; 32]) {
        self.key.copy_from_slice(key);
    }

    fn encrypt(&self, nonce: u64, authtext: &[u8], plaintext: &[u8], out: &mut [u8]) -> usize {
        let Some(output_len) = plaintext.len().checked_add(TAG_LEN) else {
            return 0;
        };
        if out.len() < output_len {
            return 0;
        }
        let cipher = ChaCha20Poly1305::new_from_slice(&self.key)
            .expect("ChaCha20Poly1305 accepts a 32-byte key");
        out[..plaintext.len()].copy_from_slice(plaintext);
        let nonce_bytes = ts_nonce(nonce);
        let tag = match cipher.encrypt_inout_detached(
            &Nonce::from(nonce_bytes),
            authtext,
            (&mut out[..plaintext.len()]).into(),
        ) {
            Ok(tag) => tag,
            Err(_) => return 0,
        };
        out[plaintext.len()..output_len].copy_from_slice(tag.as_ref());
        output_len
    }

    fn decrypt(
        &self,
        nonce: u64,
        authtext: &[u8],
        ciphertext: &[u8],
        out: &mut [u8],
    ) -> std::result::Result<usize, snow::Error> {
        let Some(plaintext_len) = ciphertext.len().checked_sub(TAG_LEN) else {
            return Err(snow::Error::Decrypt);
        };
        if out.len() < plaintext_len {
            return Err(snow::Error::Decrypt);
        }
        let cipher = ChaCha20Poly1305::new_from_slice(&self.key)
            .expect("ChaCha20Poly1305 accepts a 32-byte key");
        out[..plaintext_len].copy_from_slice(&ciphertext[..plaintext_len]);
        let nonce_bytes = ts_nonce(nonce);
        let tag = Tag::try_from(&ciphertext[plaintext_len..]).map_err(|_| snow::Error::Decrypt)?;
        cipher
            .decrypt_inout_detached(
                &Nonce::from(nonce_bytes),
                authtext,
                (&mut out[..plaintext_len]).into(),
                &tag,
            )
            .map_err(|_| snow::Error::Decrypt)?;
        Ok(plaintext_len)
    }
}

fn ts_nonce(counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    nonce
}

async fn pump_h2_to_wire<R, W>(
    mut h2: R,
    mut wire: W,
    transport: Arc<Mutex<TransportState>>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut plaintext = vec![0u8; MAX_PLAINTEXT_LEN];
    loop {
        let count = h2.read(&mut plaintext).await?;
        if count == 0 {
            return wire.shutdown().await;
        }
        let mut ciphertext = vec![0u8; count + TAG_LEN];
        let ciphertext_len = transport
            .lock()
            .map_err(|_| io::Error::other("Noise transport lock poisoned"))?
            .write_message(&plaintext[..count], &mut ciphertext)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if ciphertext_len > MAX_CIPHERTEXT_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Noise frame exceeds limit",
            ));
        }
        let mut header = [0u8; HEADER_LEN];
        header[0] = MSG_RECORD;
        header[1..].copy_from_slice(&(ciphertext_len as u16).to_be_bytes());
        wire.write_all(&header).await?;
        wire.write_all(&ciphertext[..ciphertext_len]).await?;
        wire.flush().await?;
    }
}

async fn pump_wire_to_h2<R, W>(
    mut wire: R,
    mut h2: W,
    transport: Arc<Mutex<TransportState>>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let result = async {
        loop {
            let mut header = [0u8; HEADER_LEN];
            wire.read_exact(&mut header).await?;
            if header[0] != MSG_RECORD {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected TS2021 frame type",
                ));
            }
            let ciphertext_len = u16::from_be_bytes([header[1], header[2]]) as usize;
            if !(TAG_LEN..=MAX_CIPHERTEXT_LEN).contains(&ciphertext_len) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid TS2021 frame length",
                ));
            }
            let mut ciphertext = vec![0u8; ciphertext_len];
            wire.read_exact(&mut ciphertext).await?;
            let mut plaintext = vec![0u8; ciphertext_len - TAG_LEN];
            let plaintext_len = transport
                .lock()
                .map_err(|_| io::Error::other("Noise transport lock poisoned"))?
                .read_message(&ciphertext, &mut plaintext)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            h2.write_all(&plaintext[..plaintext_len]).await?;
        }
    }
    .await;
    let _ = h2.shutdown().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const TEST_VERSION: u16 = 93;

    #[tokio::test]
    async fn key_endpoint_returns_mkey_hex() {
        let server_secret = [7u8; 32];
        let expected = hex_lower(&PublicKey::from(&StaticSecret::from(server_secret)).to_bytes());
        let (mut client, server) = tokio_io::duplex(4096);
        let task = tokio::spawn(accept(server, server_secret));
        client
            .write_all(b"GET /key?v=93 HTTP/1.1\r\nHost: control.test\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains(&format!("\"PublicKey\":\"mkey:{expected}\"")));
        assert!(task.await.unwrap().unwrap().is_none());
    }

    #[tokio::test]
    async fn malformed_initiation_is_rejected_before_upgrade() {
        let (mut client, server) = tokio_io::duplex(4096);
        let task = tokio::spawn(accept(server, [9u8; 32]));
        let request = format!(
            "POST /ts2021 HTTP/1.1\r\nHost: control.test\r\nConnection: Upgrade\r\nUpgrade: {UPGRADE}\r\n{HANDSHAKE_HEADER}: {}\r\n\r\n",
            STANDARD.encode([0u8; 8])
        );
        client.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        assert!(response.starts_with(b"HTTP/1.1 400 Bad Request\r\n"));
        assert!(task.await.unwrap().is_err());
    }

    async fn start_noise_client(
        client: &mut tokio_io::DuplexStream,
        server_secret: [u8; 32],
        client_secret: [u8; 32],
    ) -> (snow::TransportState, [u8; 32]) {
        let server_public = PublicKey::from(&StaticSecret::from(server_secret)).to_bytes();
        let client_public = PublicKey::from(&StaticSecret::from(client_secret)).to_bytes();
        let params: NoiseParams = NOISE_NAME.parse().unwrap();
        let prologue = format!("{PROLOGUE_PREFIX}{TEST_VERSION}");
        let mut handshake = snow::Builder::new(params)
            .local_private_key(&client_secret)
            .unwrap()
            .remote_public_key(&server_public)
            .unwrap()
            .prologue(prologue.as_bytes())
            .unwrap()
            .build_initiator()
            .unwrap();
        let mut payload = [0u8; 256];
        let payload_len = handshake.write_message(&[], &mut payload).unwrap();
        let mut init = vec![0u8; INITIATION_HEADER_LEN + payload_len];
        init[..2].copy_from_slice(&TEST_VERSION.to_be_bytes());
        init[2] = MSG_INITIATION;
        init[3..5].copy_from_slice(&(payload_len as u16).to_be_bytes());
        init[5..].copy_from_slice(&payload[..payload_len]);
        let request = format!(
            "POST /ts2021 HTTP/1.1\r\nHost: control.test\r\nConnection: Upgrade\r\nUpgrade: {UPGRADE}\r\n{HANDSHAKE_HEADER}: {}\r\n\r\n",
            STANDARD.encode(init)
        );
        client.write_all(request.as_bytes()).await.unwrap();

        let mut response_head = Vec::new();
        while !response_head.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            client.read_exact(&mut byte).await.unwrap();
            response_head.push(byte[0]);
        }
        assert!(response_head.starts_with(b"HTTP/1.1 101 Switching Protocols\r\n"));

        let mut response_frame = [0u8; HEADER_LEN + 48];
        client.read_exact(&mut response_frame).await.unwrap();
        assert_eq!(response_frame[0], MSG_RESPONSE);
        assert_eq!(
            u16::from_be_bytes([response_frame[1], response_frame[2]]),
            48
        );
        handshake
            .read_message(&response_frame[3..], &mut payload)
            .unwrap();
        (handshake.into_transport_mode().unwrap(), client_public)
    }

    #[tokio::test]
    async fn handshake_authenticates_machine_and_carries_first_h2_record() {
        let server_secret = [3u8; 32];
        let client_secret = [4u8; 32];
        let expected_peer = PublicKey::from(&StaticSecret::from(client_secret)).to_bytes();
        let (mut client, server) = tokio_io::duplex(64 * 1024);
        let task = tokio::spawn(accept(server, server_secret));
        let (mut client_noise, _client_public) =
            start_noise_client(&mut client, server_secret, client_secret).await;
        let (peer, mut app) = task.await.unwrap().unwrap().unwrap();
        assert_eq!(peer, expected_peer);

        let request = b"client h2 bytes";
        let mut ciphertext = [0u8; 128];
        let ciphertext_len = client_noise
            .write_message(request, &mut ciphertext)
            .unwrap();
        let mut frame = [0u8; HEADER_LEN + 128];
        frame[0] = MSG_RECORD;
        frame[1..3].copy_from_slice(&(ciphertext_len as u16).to_be_bytes());
        frame[3..3 + ciphertext_len].copy_from_slice(&ciphertext[..ciphertext_len]);
        client
            .write_all(&frame[..3 + ciphertext_len])
            .await
            .unwrap();
        let mut plaintext = vec![0u8; request.len()];
        app.read_exact(&mut plaintext).await.unwrap();
        assert_eq!(plaintext, request);

        let reply = b"server h2 bytes";
        app.write_all(reply).await.unwrap();
        let mut header = [0u8; HEADER_LEN];
        client.read_exact(&mut header).await.unwrap();
        assert_eq!(header[0], MSG_RECORD);
        let encrypted_len = u16::from_be_bytes([header[1], header[2]]) as usize;
        let mut encrypted = vec![0u8; encrypted_len];
        client.read_exact(&mut encrypted).await.unwrap();
        let mut received = [0u8; 128];
        let received_len = client_noise
            .read_message(&encrypted, &mut received)
            .unwrap();
        assert_eq!(&received[..received_len], reply);
    }

    #[tokio::test]
    async fn invalid_record_frame_is_not_forwarded_to_h2() {
        let server_secret = [5u8; 32];
        let client_secret = [6u8; 32];
        let (mut client, server) = tokio_io::duplex(64 * 1024);
        let task = tokio::spawn(accept(server, server_secret));
        let (_client_noise, _) =
            start_noise_client(&mut client, server_secret, client_secret).await;
        let (_peer, mut app) = task.await.unwrap().unwrap().unwrap();

        let mut invalid = [0u8; HEADER_LEN + TAG_LEN];
        invalid[0] = MSG_RESPONSE; // Post-handshake frames must be records (type 4).
        invalid[1..3].copy_from_slice(&(TAG_LEN as u16).to_be_bytes());
        client.write_all(&invalid).await.unwrap();
        let mut byte = [0u8; 1];
        let read = app.read(&mut byte).await;
        assert!(matches!(read, Ok(0) | Err(_)));
    }

    #[test]
    fn chacha_nonce_matches_tailscale_big_endian_encoding() {
        let key = [0x42u8; 32];
        let plaintext = b"independent nonce check";
        let aad = b"ts2021 record";
        let mut actual = [0u8; 128];
        let mut cipher = Ts2021ChaChaPoly::default();
        cipher.set(&key);
        let actual_len = cipher.encrypt(0x0102_0304_0506_0708, aad, plaintext, &mut actual);

        let independent = ChaCha20Poly1305::new_from_slice(&key).unwrap();
        let nonce = [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        let mut expected = plaintext.to_vec();
        let tag = independent
            .encrypt_inout_detached(&Nonce::from(nonce), aad, (&mut expected[..]).into())
            .unwrap();
        expected.extend_from_slice(tag.as_ref());
        assert_eq!(&actual[..actual_len], expected);
        assert_eq!(ts_nonce(1), [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);

        let mut decrypted = [0u8; 128];
        let decrypted_len = cipher
            .decrypt(
                0x0102_0304_0506_0708,
                aad,
                &actual[..actual_len],
                &mut decrypted,
            )
            .unwrap();
        assert_eq!(&decrypted[..decrypted_len], plaintext);
    }
}
