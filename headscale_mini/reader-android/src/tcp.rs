//! A small in-memory IPv4/TCP client carried by the existing WireGuard session.
//!
//! This module does not open host sockets or configure an interface. Smoltcp
//! emits and consumes IPv4 packets which `DirectSession` authenticates and
//! transports to the single hub address.

use anyhow::{Context, Result, bail, ensure};
use reader_client::{DirectSession, Route};
use smoltcp::{
    iface::{Config, Interface, SocketSet},
    phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken},
    socket::tcp,
    time::Instant as StackInstant,
    wire::{HardwareAddress, IpAddress, IpCidr, Ipv4Address},
};
use std::{
    collections::VecDeque,
    net::Ipv4Addr,
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
    time::{Duration, Instant},
};

const HUB_IP: IpAddress = IpAddress::Ipv4(Ipv4Address::new(100, 64, 0, 1));
const HTTP_PORT: u16 = 8080;
const PRINT_ROUTE: &str = "/api/print/v1/render";
const MTU: usize = 1200;
const MAX_TARGET_BYTES: usize = 16 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 12_000_000;
const MAX_JSON_REQUEST_BYTES: usize = 20 * 1024;
// Bound chunk framing overhead as well as the decoded response body.
const MAX_CHUNK_OVERHEAD: usize = 256 * 1024;
const MAX_OUTPUT_PACKETS: usize = 64;
const TCP_BUFFER_BYTES: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const IDLE_TIMEOUT: Duration = Duration::from_secs(25);
const DIRECT_READ_TIMEOUT: Duration = Duration::from_secs(4);
const DIRECT_READ_REKEY_TIMEOUT: Duration = Duration::from_millis(1800);
const RENDER_IDLE_TIMEOUT: Duration = Duration::from_secs(100);
const PREFETCH_TIMEOUT: Duration = Duration::from_secs(2);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(120);

fn read_timeouts(route: Option<Route>) -> (Duration, Duration) {
    match route {
        Some(Route::Cached | Route::Primary | Route::Standby | Route::Derp) => {
            (DIRECT_READ_TIMEOUT, DIRECT_READ_TIMEOUT)
        }
        None | Some(Route::TorFallback) => (CONNECT_TIMEOUT, IDLE_TIMEOUT),
    }
}

struct ResponseProgress {
    requested: Instant,
    last_byte: Instant,
    bytes: usize,
}
impl ResponseProgress {
    fn new(requested: Instant) -> Self {
        Self {
            requested,
            last_byte: requested,
            bytes: 0,
        }
    }

    fn observe(&mut self, bytes: usize, now: Instant) -> Option<Duration> {
        if bytes <= self.bytes {
            return None;
        }
        let first_byte = (self.bytes == 0).then(|| now.duration_since(self.requested));
        self.bytes = bytes;
        self.last_byte = now;
        first_byte
    }

    fn until_stall(&self, now: Instant, idle: Duration) -> Duration {
        idle.saturating_sub(now.duration_since(self.last_byte))
    }

    fn stall_reason(&self) -> &'static str {
        if self.bytes == 0 {
            "virtual TCP first response byte timed out"
        } else {
            "virtual TCP response body stalled"
        }
    }
}

// UDP/onion input wakes the future immediately. Only arm a timer when the
// virtual TCP stack needs service or an application deadline is due.
fn next_wait(delay: Option<smoltcp::time::Duration>, remaining: Duration) -> Duration {
    delay
        .map(Duration::from)
        .unwrap_or(remaining)
        .max(Duration::from_millis(1))
        .min(remaining)
}

static NEXT_SOURCE_PORT: AtomicU32 = AtomicU32::new(49_152);

// JNI serializes the Reader's HTTP calls. A single atomic snapshot lets the
// view observe just the active response without blocking on the tunnel lock.
// High 32 bits = expected body bytes, low 32 = received, no headers or URLs.
static BODY_PROGRESS: AtomicU64 = AtomicU64::new(0);
struct ClearProgress;
impl Drop for ClearProgress {
    fn drop(&mut self) {
        BODY_PROGRESS.store(0, Ordering::Relaxed);
    }
}

#[cfg(target_os = "android")]
pub(crate) fn body_progress() -> u64 {
    BODY_PROGRESS.load(Ordering::Relaxed)
}

fn progress_bytes(framing: &Framing, received: usize) -> u64 {
    match *framing {
        Framing::Length(total) if received <= total && total <= MAX_RESPONSE_BYTES => {
            (total as u64) << 32 | received as u64
        }
        Framing::CloseDelimited if received <= MAX_RESPONSE_BYTES => received as u64,
        // Chunk framing contains non-payload bytes. Show completed parts instead.
        _ => 0,
    }
}

/// One HTTP response. The body is the decoded HTTP entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Fetch an origin-form path from the hub's in-memory HTTP service.
///
/// Each call creates a fresh smoltcp TCP socket and rotates its source port,
/// while all packets continue to use the caller's existing authenticated
/// `DirectSession`.
pub(crate) async fn get_with_route(
    session: &mut DirectSession,
    target: &str,
    route: Option<Route>,
) -> Result<Response> {
    validate_target(target)?;
    let (connect, idle) = read_timeouts(route);
    let rekey = match route {
        Some(Route::Cached | Route::Primary | Route::Standby) => DIRECT_READ_REKEY_TIMEOUT,
        _ => connect,
    };
    tokio::time::timeout(TOTAL_TIMEOUT, async {
        refresh_before_request(session, rekey).await?;
        request_inner(session, target, None, connect, idle, None).await
    })
    .await
    .map_err(|_| anyhow::anyhow!("HTTP request exceeded its total deadline"))?
}

pub(crate) async fn get_prefetch(
    session: &mut DirectSession,
    target: &str,
    id: u64,
) -> Result<Response> {
    validate_target(target)?;
    request_inner(
        session,
        target,
        None,
        DIRECT_READ_TIMEOUT,
        DIRECT_READ_TIMEOUT,
        Some(id),
    )
    .await
}

/// Send a bounded JSON POST through the same encrypted WireGuard path as GET.
pub async fn post_json(session: &mut DirectSession, target: &str, body: &[u8]) -> Result<Response> {
    validate_target(target)?;
    ensure!(
        target == PRINT_ROUTE,
        "JSON POST is restricted to print render"
    );
    ensure!(!body.is_empty(), "JSON request body is empty");
    ensure!(
        body.len() <= MAX_JSON_REQUEST_BYTES,
        "JSON request body is too large"
    );
    tokio::time::timeout(TOTAL_TIMEOUT, async {
        refresh_before_request(session, CONNECT_TIMEOUT).await?;
        request_inner(
            session,
            target,
            Some(body),
            CONNECT_TIMEOUT,
            RENDER_IDLE_TIMEOUT,
            None,
        )
        .await
    })
    .await
    .map_err(|_| anyhow::anyhow!("HTTP request exceeded its total deadline"))?
}

fn validate_target(target: &str) -> Result<()> {
    ensure!(!target.is_empty(), "HTTP target is empty");
    ensure!(target.len() <= MAX_TARGET_BYTES, "HTTP target is too large");
    ensure!(
        target.starts_with('/') && !target.starts_with("//"),
        "HTTP target must be an origin-form path"
    );
    ensure!(
        target
            .bytes()
            .all(|byte| { (0x21..=0x7e).contains(&byte) && byte != b'#' && byte != b'\\' }),
        "HTTP target contains an invalid byte"
    );
    Ok(())
}

fn build_request(target: &str, json_body: Option<&[u8]>) -> Vec<u8> {
    match json_body {
        Some(body) => {
            let mut request = format!(
                "POST {target} HTTP/1.1\r\nHost: 100.64.0.1:8080\r\nAccept-Encoding: identity\r\nConnection: close\r\nAccept: application/json, application/pdf\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .into_bytes();
            request.extend_from_slice(body);
            request
        }
        None => format!(
            "GET {target} HTTP/1.1\r\nHost: 100.64.0.1:8080\r\nAccept-Encoding: identity\r\nConnection: close\r\nAccept: */*\r\n\r\n"
        )
        .into_bytes(),
    }
}

// Refresh between requests and preserve a separate budget for the TCP SYN.
async fn refresh_before_request(session: &mut DirectSession, budget: Duration) -> Result<()> {
    let started = Instant::now();
    match session.rekey_if_due(budget).await {
        Ok(true) => {
            crate::transport::record_rekey();
            crate::transport::connection_stage(
                "WireGuard key refresh completed",
                Some(started.elapsed()),
            );
        }
        Ok(false) => {}
        Err(error) => {
            crate::transport::connection_stage(
                "Existing WireGuard path check failed",
                Some(started.elapsed()),
            );
            return Err(error);
        }
    }
    Ok(())
}

async fn request_inner(
    session: &mut DirectSession,
    target: &str,
    json_body: Option<&[u8]>,
    connect_timeout: Duration,
    idle_timeout: Duration,
    prefetch_id: Option<u64>,
) -> Result<Response> {
    let _clear_progress = ClearProgress;
    // Refresh only at the start of an owned request, on the current path.
    // No background task runs, and print POSTs renew keys before HTTP bytes.
    if session.rekey_if_due(connect_timeout).await? {
        crate::transport::record_rekey();
    }
    let start = Instant::now();
    let mut seed_bytes = [0u8; 8];
    getrandom::fill(&mut seed_bytes).context("secure randomness unavailable")?;
    let mut device = IpDevice::default();
    let mut iface = configured_interface(
        &mut device,
        session.assigned_ip(),
        u64::from_ne_bytes(seed_bytes),
    )?;
    let mut sockets = SocketSet::new(vec![]);
    let tcp_socket = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0; TCP_BUFFER_BYTES]),
        tcp::SocketBuffer::new(vec![0; TCP_BUFFER_BYTES]),
    );
    let handle = sockets.add(tcp_socket);
    // A process restart can encounter a previous four-tuple in TIME_WAIT.
    static INITIAL: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    let offset = INITIAL.get_or_init(|| u16::from_ne_bytes([seed_bytes[0], seed_bytes[1]]));
    let source_port = 49_152 + (next_source_port().wrapping_add(*offset) % 16_384);
    sockets
        .get_mut::<tcp::Socket>(handle)
        .connect(iface.context(), (HUB_IP, HTTP_PORT), source_port)
        .map_err(|_| anyhow::anyhow!("unable to start the virtual TCP connection"))?;

    let request = build_request(target, json_body);
    let mut progress = None::<ResponseProgress>;
    let mut response_bytes = Vec::with_capacity(4096);

    let prefetch_deadline = prefetch_id.map(|_| start + PREFETCH_TIMEOUT);
    let abandoned = loop {
        poll_and_send(session, &mut iface, &mut device, &mut sockets, start).await?;

        if progress.is_none() && sockets.get::<tcp::Socket>(handle).may_send() {
            let socket = sockets.get_mut::<tcp::Socket>(handle);
            let written = socket
                .send_slice(&request)
                .map_err(|_| anyhow::anyhow!("unable to queue HTTP request"))?;
            ensure!(
                written == request.len(),
                "HTTP request was only partly queued"
            );
            crate::transport::connection_stage("in-tunnel TCP connected", Some(start.elapsed()));
            progress = Some(ResponseProgress::new(Instant::now()));
            poll_and_send(session, &mut iface, &mut device, &mut sockets, start).await?;
        }

        let previous_length = response_bytes.len();
        {
            let socket = sockets.get_mut::<tcp::Socket>(handle);
            if socket.can_recv() {
                socket
                    .recv(|bytes| {
                        response_bytes.extend_from_slice(bytes);
                        (bytes.len(), ())
                    })
                    .map_err(|_| anyhow::anyhow!("unable to read HTTP response"))?;
            }
        }
        let received = response_bytes.len() != previous_length;
        if received {
            if let Some(first) = progress
                .as_mut()
                .and_then(|p| p.observe(response_bytes.len(), Instant::now()))
            {
                crate::transport::connection_stage("HTTP first response byte", Some(first));
            }
            let max_wire = MAX_HEADER_BYTES + MAX_RESPONSE_BYTES + MAX_CHUNK_OVERHEAD;
            ensure!(
                response_bytes.len() <= max_wire,
                "HTTP response is too large"
            );
        }

        let (may_recv, can_recv, is_active) = {
            let socket = sockets.get::<tcp::Socket>(handle);
            (socket.may_recv(), socket.can_recv(), socket.is_active())
        };
        // SYN-SENT is active but may_recv() is false until SYN-ACK.
        let closed = !is_active || (progress.is_some() && !may_recv && !can_recv);
        if let Some(response) = if received || closed {
            parse_response(&response_bytes, closed)?
        } else {
            None
        } {
            if let Some(progress) = &progress {
                crate::transport::connection_stage(
                    "HTTP response complete",
                    Some(progress.requested.elapsed()),
                );
            }
            // A complete response has already been authenticated. A failed
            // final ACK or FIN must not discard it and replay the request.
            if !matches!(
                tokio::time::timeout(
                    Duration::from_millis(300),
                    close_and_flush(
                        session,
                        &mut iface,
                        &mut device,
                        &mut sockets,
                        handle,
                        start
                    ),
                )
                .await,
                Ok(Ok(()))
            ) {
                session.mark_stale();
            }
            return Ok(response);
        }
        if closed {
            bail!("virtual TCP connection closed before a complete HTTP response");
        }

        let now = Instant::now();
        let mut remaining = if let Some(progress) = &progress {
            let remaining = progress.until_stall(now, idle_timeout);
            if remaining.is_zero() {
                bail!(progress.stall_reason());
            }
            remaining
        } else {
            let remaining = connect_timeout.saturating_sub(now.duration_since(start));
            if remaining.is_zero() {
                bail!("virtual TCP connection timed out");
            }
            remaining
        };
        if let Some(deadline) = prefetch_deadline {
            let prefetch_time = deadline.saturating_duration_since(now);
            if prefetch_time.is_zero() {
                break "prefetch timed out";
            }
            remaining = remaining.min(prefetch_time);
        }

        if can_recv {
            continue; // drain a wrapped TCP receive buffer before waiting.
        }
        let wait = next_wait(iface.poll_delay(stack_now(start), &sockets), remaining);
        let incoming = tokio::select! {
            biased;
            _ = crate::transport::prefetch_cancelled(prefetch_id.unwrap_or(0)),
                if prefetch_id.is_some() => break "prefetch canceled",
            packet = tokio::time::timeout(wait, session.receive_ipv4()) => packet,
        };
        match incoming {
            Ok(Ok(packet)) => {
                ensure!(
                    packet.len() <= MTU,
                    "virtual IPv4 packet exceeds the configured MTU"
                );
                ensure!(device.rx.is_none(), "virtual TCP receive queue is occupied");
                device.rx = Some(packet);
            }
            Ok(Err(error)) => return Err(error).context("virtual WireGuard receive failed"),
            Err(_) => {}
        }
    };
    sockets.get_mut::<tcp::Socket>(handle).abort();
    let _ = tokio::time::timeout(
        Duration::from_millis(20),
        poll_and_send(session, &mut iface, &mut device, &mut sockets, start),
    )
    .await;
    bail!(abandoned)
}

fn configured_interface(
    device: &mut IpDevice,
    assigned_ip: Ipv4Addr,
    random_seed: u64,
) -> Result<Interface> {
    let mut config = Config::new(HardwareAddress::Ip);
    config.random_seed = random_seed;
    let mut iface = Interface::new(config, device, StackInstant::from_millis(0));
    let mut address_added = false;
    let assigned = assigned_ip.octets();
    let stack_ip = IpAddress::Ipv4(Ipv4Address::new(
        assigned[0],
        assigned[1],
        assigned[2],
        assigned[3],
    ));
    iface.update_ip_addrs(|addresses| {
        address_added = addresses.push(IpCidr::new(stack_ip, 24)).is_ok();
    });
    ensure!(
        address_added,
        "unable to configure the virtual IPv4 address"
    );
    Ok(iface)
}

fn next_source_port() -> u16 {
    let sequence = NEXT_SOURCE_PORT.fetch_add(1, Ordering::Relaxed);
    (49_152 + sequence % 16_384) as u16
}

async fn poll_and_send(
    session: &mut DirectSession,
    iface: &mut Interface,
    device: &mut IpDevice,
    sockets: &mut SocketSet<'_>,
    start: Instant,
) -> Result<()> {
    iface.poll(stack_now(start), device, sockets);
    while let Some(packet) = device.tx.pop_front() {
        ensure!(
            packet.len() <= MTU,
            "smoltcp emitted an oversized IPv4 packet"
        );
        session
            .send_ipv4(&packet)
            .await
            .context("virtual WireGuard send failed")?;
    }
    Ok(())
}

async fn close_and_flush(
    session: &mut DirectSession,
    iface: &mut Interface,
    device: &mut IpDevice,
    sockets: &mut SocketSet<'_>,
    handle: smoltcp::iface::SocketHandle,
    start: Instant,
) -> Result<()> {
    sockets.get_mut::<tcp::Socket>(handle).close();
    poll_and_send(session, iface, device, sockets, start).await
}

fn stack_now(start: Instant) -> StackInstant {
    let millis = start.elapsed().as_millis().min(i64::MAX as u128) as i64;
    StackInstant::from_millis(millis)
}

#[derive(Default)]
struct IpDevice {
    rx: Option<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
}

struct IpRxToken(Vec<u8>);

impl RxToken for IpRxToken {
    fn consume<R, F>(self, function: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        function(&self.0)
    }
}

struct IpTxToken<'a>(&'a mut VecDeque<Vec<u8>>);

impl TxToken for IpTxToken<'_> {
    fn consume<R, F>(self, length: usize, function: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut packet = vec![0; length];
        let result = function(&mut packet);
        if packet.len() <= MTU && self.0.len() < MAX_OUTPUT_PACKETS {
            self.0.push_back(packet);
        }
        result
    }
}

impl Device for IpDevice {
    type RxToken<'a>
        = IpRxToken
    where
        Self: 'a;
    type TxToken<'a>
        = IpTxToken<'a>
    where
        Self: 'a;

    fn receive(
        &mut self,
        _timestamp: StackInstant,
    ) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        if self.tx.len() >= MAX_OUTPUT_PACKETS {
            return None;
        }
        let packet = self.rx.take()?;
        Some((IpRxToken(packet), IpTxToken(&mut self.tx)))
    }

    fn transmit(&mut self, _timestamp: StackInstant) -> Option<Self::TxToken<'_>> {
        (self.tx.len() < MAX_OUTPUT_PACKETS).then_some(IpTxToken(&mut self.tx))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ip;
        capabilities.max_transmission_unit = MTU;
        capabilities.max_burst_size = Some(MAX_OUTPUT_PACKETS);
        capabilities
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Framing {
    Empty,
    Length(usize),
    Chunked,
    CloseDelimited,
}

struct Head {
    bytes: usize,
    status: u16,
    content_type: String,
    framing: Framing,
}

fn parse_head(bytes: &[u8]) -> Result<Option<Head>> {
    let header_end = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|position| position + 4);
    let Some(header_bytes) = header_end else {
        if bytes.len() > MAX_HEADER_BYTES {
            bail!("HTTP response headers are too large");
        }
        return Ok(None);
    };
    if header_bytes > MAX_HEADER_BYTES {
        bail!("HTTP response headers are too large");
    }
    let mut fields = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut fields);
    let parsed_header_bytes = match response.parse(&bytes[..header_bytes]) {
        Ok(httparse::Status::Partial) => bail!("incomplete HTTP response headers"),
        Ok(httparse::Status::Complete(bytes)) => bytes,
        Err(error) => bail!("invalid HTTP response headers: {error}"),
    };
    ensure!(
        parsed_header_bytes == header_bytes,
        "invalid HTTP header boundary"
    );
    let status = response.code.context("HTTP response has no status code")?;
    ensure!(
        !(100..200).contains(&status),
        "informational HTTP response is unsupported"
    );

    let mut content_type: Option<String> = None;
    let mut content_length: Option<usize> = None;
    let mut transfer_encoding: Option<String> = None;
    for field in response.headers.iter() {
        if field.name.eq_ignore_ascii_case("content-type") {
            let value = std::str::from_utf8(field.value)
                .context("HTTP content type is not valid UTF-8")?
                .trim();
            ensure!(value.len() <= 4096, "HTTP content type is too large");
            if let Some(previous) = &content_type {
                ensure!(previous == value, "conflicting HTTP content types");
            } else {
                content_type = Some(value.to_owned());
            }
        } else if field.name.eq_ignore_ascii_case("content-length") {
            let value = std::str::from_utf8(field.value)
                .context("HTTP content length is not ASCII")?
                .trim();
            let length = value
                .parse::<usize>()
                .context("invalid HTTP content length")?;
            if let Some(previous) = content_length {
                ensure!(previous == length, "conflicting HTTP content lengths");
            } else {
                content_length = Some(length);
            }
        } else if field.name.eq_ignore_ascii_case("transfer-encoding") {
            let value = std::str::from_utf8(field.value)
                .context("HTTP transfer encoding is not ASCII")?
                .trim();
            if let Some(previous) = &transfer_encoding {
                ensure!(
                    previous.eq_ignore_ascii_case(value),
                    "conflicting transfer encodings"
                );
            } else {
                transfer_encoding = Some(value.to_owned());
            }
        }
    }

    let framing = if status == 204 || status == 304 {
        Framing::Empty
    } else if let Some(encoding) = transfer_encoding {
        ensure!(
            content_length.is_none(),
            "HTTP response has ambiguous framing"
        );
        ensure!(
            encoding.eq_ignore_ascii_case("chunked"),
            "unsupported HTTP transfer encoding"
        );
        Framing::Chunked
    } else if let Some(length) = content_length {
        ensure!(
            length <= MAX_RESPONSE_BYTES,
            "HTTP response body is too large"
        );
        Framing::Length(length)
    } else {
        Framing::CloseDelimited
    };
    Ok(Some(Head {
        bytes: header_bytes,
        status,
        content_type: content_type.unwrap_or_else(|| "application/octet-stream".to_owned()),
        framing,
    }))
}

fn parse_response(bytes: &[u8], closed: bool) -> Result<Option<Response>> {
    let Some(head) = parse_head(bytes)? else {
        if closed {
            bail!("HTTP connection closed before response headers completed");
        }
        return Ok(None);
    };
    let body = &bytes[head.bytes..];
    BODY_PROGRESS.store(progress_bytes(&head.framing, body.len()), Ordering::Relaxed);
    match head.framing {
        Framing::Empty => Ok(Some(Response {
            status: head.status,
            content_type: head.content_type,
            body: Vec::new(),
        })),
        Framing::Length(length) => {
            ensure!(
                body.len() <= length,
                "trailing bytes after HTTP content length"
            );
            if body.len() == length {
                Ok(Some(Response {
                    status: head.status,
                    content_type: head.content_type,
                    body: body.to_vec(),
                }))
            } else if closed {
                bail!("HTTP connection closed before content length was met");
            } else {
                Ok(None)
            }
        }
        Framing::Chunked => {
            ensure!(
                body.len() <= MAX_RESPONSE_BYTES + MAX_CHUNK_OVERHEAD,
                "chunked HTTP body is too large"
            );
            match decode_chunked(body)? {
                Some((decoded, consumed)) => {
                    ensure!(
                        consumed == body.len(),
                        "trailing bytes after chunked HTTP body"
                    );
                    Ok(Some(Response {
                        status: head.status,
                        content_type: head.content_type,
                        body: decoded,
                    }))
                }
                None if closed => bail!("HTTP connection closed during chunked body"),
                None => Ok(None),
            }
        }
        Framing::CloseDelimited => {
            ensure!(
                body.len() <= MAX_RESPONSE_BYTES,
                "HTTP response body is too large"
            );
            if closed {
                Ok(Some(Response {
                    status: head.status,
                    content_type: head.content_type,
                    body: body.to_vec(),
                }))
            } else {
                Ok(None)
            }
        }
    }
}

fn decode_chunked(bytes: &[u8]) -> Result<Option<(Vec<u8>, usize)>> {
    let mut position = 0usize;
    let mut decoded = Vec::new();
    loop {
        let Some(line_end) = find_crlf(bytes, position) else {
            return Ok(None);
        };
        let line = &bytes[position..line_end];
        let size = line.split(|byte| *byte == b';').next().unwrap_or_default();
        ensure!(
            !size.is_empty() && size.len() <= 16,
            "invalid HTTP chunk size"
        );
        let size_text = std::str::from_utf8(size).context("invalid HTTP chunk size")?;
        ensure!(
            size_text.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid HTTP chunk size"
        );
        let size = usize::from_str_radix(size_text, 16).context("invalid HTTP chunk size")?;
        position = line_end + 2;

        if size == 0 {
            let trailer_start = position;
            loop {
                let Some(trailer_end) = find_crlf(bytes, position) else {
                    return Ok(None);
                };
                if trailer_end == position {
                    return Ok(Some((decoded, trailer_end + 2)));
                }
                let trailer = &bytes[position..trailer_end];
                ensure!(
                    trailer.iter().any(|byte| *byte == b':')
                        && trailer.iter().all(|byte| *byte >= 0x20 && *byte != 0x7f),
                    "invalid HTTP chunk trailer"
                );
                position = trailer_end + 2;
                ensure!(
                    position - trailer_start <= MAX_CHUNK_OVERHEAD,
                    "HTTP chunk trailers are too large"
                );
            }
        }

        ensure!(
            decoded
                .len()
                .checked_add(size)
                .is_some_and(|n| n <= MAX_RESPONSE_BYTES),
            "HTTP response body is too large"
        );
        let data_end = position
            .checked_add(size)
            .context("HTTP chunk size overflow")?;
        let framed_end = data_end
            .checked_add(2)
            .context("HTTP chunk size overflow")?;
        if bytes.len() < framed_end {
            return Ok(None);
        }
        ensure!(
            &bytes[data_end..framed_end] == b"\r\n",
            "invalid HTTP chunk terminator"
        );
        decoded.extend_from_slice(&bytes[position..data_end]);
        position = framed_end;
        ensure!(
            position <= MAX_RESPONSE_BYTES + MAX_CHUNK_OVERHEAD,
            "chunked HTTP body is too large"
        );
    }
}

fn find_crlf(bytes: &[u8], from: usize) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(2)
        .position(|window| window == b"\r\n")
        .map(|relative| from + relative)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_progress_excludes_headers_and_never_invents_totals() {
        let snap = progress_bytes(&Framing::Length(6000), 1800);
        assert_eq!(snap >> 32, 6000);
        assert_eq!(snap as u32, 1800);
        assert_eq!(progress_bytes(&Framing::CloseDelimited, 270), 270);
        assert_eq!(progress_bytes(&Framing::Chunked, 70), 0);
        assert_eq!(progress_bytes(&Framing::Length(5), 12), 0);
        assert_eq!(progress_bytes(&Framing::Length(usize::MAX), 0), 0);
    }

    #[test]
    fn tcp_and_response_waits_use_the_connected_route() {
        for route in [Route::Cached, Route::Primary, Route::Standby, Route::Derp] {
            assert_eq!(
                read_timeouts(Some(route)),
                (DIRECT_READ_TIMEOUT, DIRECT_READ_TIMEOUT)
            );
        }
        assert_eq!(read_timeouts(None), (CONNECT_TIMEOUT, IDLE_TIMEOUT));
        assert_eq!(read_timeouts(Some(Route::TorFallback)), (CONNECT_TIMEOUT, IDLE_TIMEOUT));
    }

    #[test]
    fn tcp_packets_without_response_bytes_do_not_extend_either_stall_deadline() {
        let start = Instant::now();
        let mut progress = ResponseProgress::new(start);
        let idle = DIRECT_READ_TIMEOUT;
        let just_before = start + idle - Duration::from_millis(1);
        assert_eq!(progress.observe(0, just_before), None);
        assert_eq!(progress.until_stall(start + idle, idle), Duration::ZERO);
        assert_eq!(progress.stall_reason(), "virtual TCP first response byte timed out");

        assert_eq!(progress.observe(40, just_before), Some(idle - Duration::from_millis(1)));
        assert_eq!(progress.observe(40, just_before + idle), None);
        assert_eq!(progress.until_stall(just_before + idle, idle), Duration::ZERO);
        assert_eq!(progress.stall_reason(), "virtual TCP response body stalled");
    }

    #[test]
    fn tcp_wait_follows_protocol_timers_and_application_deadlines() {
        let remaining = Duration::from_secs(20);
        let delay = smoltcp::time::Duration::from_millis;
        assert_eq!(next_wait(None, remaining), remaining);
        assert_eq!(
            next_wait(Some(delay(0)), remaining),
            Duration::from_millis(1)
        );
        assert_eq!(
            next_wait(Some(delay(250)), remaining),
            Duration::from_millis(250)
        );
        assert_eq!(next_wait(Some(delay(60_000)), remaining), remaining);
        assert_eq!(next_wait(None, Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn configured_stack_uses_the_minted_reader_address() {
        let mut device = IpDevice::default();
        let mut iface = configured_interface(
            &mut device,
            Ipv4Addr::new(100, 64, 0, 3),
            0x1234_5678_9abc_def0,
        )
        .unwrap();
        let mut sockets = SocketSet::new(vec![]);
        let socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; TCP_BUFFER_BYTES]),
            tcp::SocketBuffer::new(vec![0; TCP_BUFFER_BYTES]),
        );
        let handle = sockets.add(socket);
        sockets
            .get_mut::<tcp::Socket>(handle)
            .connect(iface.context(), (HUB_IP, HTTP_PORT), 49_152)
            .unwrap();
        iface.poll(StackInstant::from_millis(1), &mut device, &mut sockets);
        let syn = device.tx.pop_front().expect("TCP SYN packet");
        assert_eq!(&syn[12..16], &[100, 64, 0, 3]);
        assert_eq!(&syn[16..20], &[100, 64, 0, 1]);
    }

    #[test]
    fn each_request_rotates_its_virtual_tcp_source_port() {
        let first = next_source_port();
        let second = next_source_port();
        assert_ne!(first, second);
        assert!((49_152..=65_535).contains(&first));
        assert!((49_152..=65_535).contains(&second));
    }

    #[test]
    fn target_is_bounded_origin_form_without_header_injection() {
        assert!(validate_target("/library/book?id=42").is_ok());
        assert!(validate_target("https://example.invalid/reader").is_err());
        assert!(validate_target("//example.invalid/reader").is_err());
        assert!(validate_target("/reader\r\nHost: attacker.invalid").is_err());
        assert!(validate_target("/reader#fragment").is_err());
        assert!(validate_target(&format!("/{}", "a".repeat(MAX_TARGET_BYTES - 1))).is_ok());
        assert!(validate_target(&format!("/{}", "a".repeat(MAX_TARGET_BYTES))).is_err());
    }

    #[test]
    fn json_post_is_framed_for_only_the_render_route() {
        let body = br#"{"format":"reader-print-v1","mode":"metadata"}"#;
        let request = build_request(PRINT_ROUTE, Some(body));
        let split = request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap()
            + 4;
        let headers = std::str::from_utf8(&request[..split]).unwrap();
        assert!(headers.starts_with("POST /api/print/v1/render HTTP/1.1\r\n"));
        assert!(headers.contains("Content-Type: application/json\r\n"));
        assert!(headers.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert_eq!(&request[split..], body);
    }

    #[test]
    fn parses_binary_content_length_response() {
        let bytes = b"HTTP/1.1 206 Partial Content\r\ncontent-type: application/octet-stream\r\nContent-Length: 4\r\n\r\n\0\xffA\n";
        let response = parse_response(bytes, false).unwrap().unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.content_type, "application/octet-stream");
        assert_eq!(response.body, b"\0\xffA\n");
    }

    #[test]
    fn response_body_can_exceed_the_header_limit() {
        let body = vec![b'x'; MAX_HEADER_BYTES + 1];
        let mut bytes =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        bytes.extend_from_slice(&body);
        let response = parse_response(&bytes, false).unwrap().unwrap();
        assert_eq!(response.body, body);
    }

    #[test]
    fn parses_chunked_response_with_trailers() {
        let bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n4\r\nWiki\r\n5;ext=x\r\npedia\r\n0\r\nX-Checksum: ok\r\n\r\n";
        let response = parse_response(bytes, false).unwrap().unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.content_type, "text/plain; charset=utf-8");
        assert_eq!(response.body, b"Wikipedia");
    }

    #[test]
    fn incomplete_and_invalid_chunk_streams_are_distinguished() {
        let partial = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nab";
        assert!(parse_response(partial, false).unwrap().is_none());
        assert!(parse_response(partial, true).is_err());

        let invalid = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\naXX";
        assert!(parse_response(invalid, false).is_err());
    }

    #[test]
    fn rejects_ambiguous_and_oversized_responses() {
        let ambiguous =
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        assert!(parse_response(ambiguous, false).is_err());
        let oversized = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_RESPONSE_BYTES + 1
        );
        assert!(parse_response(oversized.as_bytes(), false).is_err());
    }
}
