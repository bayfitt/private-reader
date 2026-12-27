//! Bounded HTTP/1 responder on a userspace IPv4 interface.
//!
//! The caller supplies and receives decrypted IPv4 packets. This module owns
//! no host sockets, interfaces, routes, or files.

pub use crate::catalog::QueryRequest;
use peer_wire::Peer;
use reader_snapshot::api::Response;
use smoltcp::{
    iface::{Config, Interface, SocketHandle, SocketSet},
    phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken},
    socket::tcp,
    time::Instant,
    wire::{HardwareAddress, IpAddress, IpCidr, Ipv4Address, Ipv4Cidr},
};
use std::{collections::VecDeque, fmt::Write as _, time::Duration as StdDuration};

const HUB_ADDR: Ipv4Address = Ipv4Address::new(100, 64, 0, 1);
const HUB_PORT: u16 = 8080;
const MTU: usize = 1200;
const MAX_CONNECTIONS: usize = 16;
const MAX_PEER_CONNECTIONS: usize = 2;
const MAX_SOCKETS: usize = MAX_CONNECTIONS + 1;
const MAX_JOBS: usize = 4;
const MAX_OUTPUT_PACKETS: usize = 32;
const MAX_HEADERS: usize = 32;
const MAX_TARGET_BYTES: usize = 16 * 1024;
const MAX_RENDER_BODY_BYTES: usize = 20 * 1024;
const MAX_REQUEST_HEADER_BYTES: usize = 16 * 1024;
const MAX_REQUEST_BYTES: usize = MAX_RENDER_BODY_BYTES + MAX_REQUEST_HEADER_BYTES;
const TCP_RX_BYTES: usize = MAX_REQUEST_BYTES;
const TCP_TX_BYTES: usize = 32 * 1024;
const MAX_RESPONSE_BYTES: usize = 12_000_000;
const PRINT_ROUTE: &str = "/api/print/v1/render";
const ROUTES_ROUTE: &str = "/api/private-reader/routes";
const MAX_ROUTE_PROFILE_BYTES: usize = 64 * 1024;
const IDLE_TIMEOUT_MS: i64 = 30_000;
const REQUEST_TIMEOUT_MS: i64 = 20_000;
const WORKER_TIMEOUT_MS: i64 = 100_000;
const CONNECTION_TIMEOUT_MS: i64 = 120_000;
const TCP_TIMEOUT: StdDuration = StdDuration::from_secs(30);

/// A bounded responder for catalog and passage requests.
pub struct Web {
    device: PacketDevice,
    iface: Interface,
    sockets: SocketSet<'static>,
    connections: Vec<Connection>,
    next_ticket: Option<u64>,
    last_now_ms: i64,
    route_profile: Option<Vec<u8>>,
}

impl Web {
    pub fn new(seed: u64) -> Self {
        let mut device = PacketDevice::default();
        let iface = make_interface(&mut device, seed, 0);
        let mut web = Self {
            iface,
            sockets: SocketSet::new(Vec::new()),
            connections: Vec::new(),
            device,
            next_ticket: Some(1),
            last_now_ms: 0,
            route_profile: None,
        };
        web.init_sockets();
        web
    }

    /// Install an already signed route profile for authenticated WireGuard
    /// readers. The app verifies its signature and bootstrap binding.
    pub fn set_route_profile(&mut self, profile: Option<Vec<u8>>) -> anyhow::Result<()> {
        if profile
            .as_ref()
            .is_some_and(|bytes| bytes.is_empty() || bytes.len() > MAX_ROUTE_PROFILE_BYTES)
        {
            anyhow::bail!("invalid signed route profile size");
        }
        self.route_profile = profile;
        Ok(())
    }

    /// Drop all sockets and pending work on loss of all grants.
    /// Ticket allocation deliberately does not reset, so late completions from
    /// the previous generation can never match a new request.
    pub fn clear(&mut self, seed: u64) {
        self.device = PacketDevice::default();
        self.sockets = SocketSet::new(Vec::new());
        self.connections.clear();
        self.iface = make_interface(&mut self.device, seed, self.last_now_ms);
        self.init_sockets();
    }

    /// A reader keeps its stream only while both its public key and /32
    /// remain authorized. The same address may be reassigned to a new key.
    pub fn retain_authorized(&mut self, before: &[Peer], after: &[Peer]) {
        let kept = |ip: Ipv4Address| {
            before
                .iter()
                .find(|old| old.ip == ip.octets())
                .is_some_and(|old| after.contains(old))
        };
        // No input, queued response or TCP reset from a former owner may go
        // to the next holder of its IP. IPv4 source is at 12, destination at 16.
        let allowed = |packet: &[u8], start: usize| {
            packet
                .get(start..start + 4)
                .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                .is_some_and(|ip| kept(Ipv4Address::from(ip)))
        };
        if self.device.rx.as_deref().is_some_and(|ip| !allowed(ip, 12)) {
            self.device.rx = None;
        }
        self.device.tx.retain(|ip| allowed(ip, 16));
        for connection in &mut self.connections {
            let socket = self.sockets.get_mut::<tcp::Socket>(connection.handle);
            let remote = socket.remote_endpoint().map(|ep| {
                let IpAddress::Ipv4(ip) = ep.addr;
                ip
            });
            if connection.peer.is_some_and(|ip| !kept(ip))
                || remote.is_some_and(|ip| !kept(ip))
                || (connection.peer.is_none() && !matches!(connection.phase, Phase::Listening))
            {
                // Replace the entire TCP state (including half-open sockets
                // and unacknowledged bytes). Keep the global ticket counter.
                *socket = Self::listener();
                connection.reset_request_state();
            }
        }
    }

    /// Process one decrypted IPv4 packet and advance TCP timers.
    ///
    /// `submit` must enqueue the target for snapshot lookup and return `false`
    /// when its bounded worker queue is full. Responses are returned later via
    /// `complete`. `send` receives only IPv4 packets no larger than the virtual
    /// interface MTU.
    pub fn poll(
        &mut self,
        now_ms: i64,
        input: Option<&[u8]>,
        mut submit: impl FnMut(u64, QueryRequest) -> bool,
        mut send: impl FnMut(&[u8]),
    ) {
        let now_ms = self.monotonic_now(now_ms);
        let now = Instant::from_millis(now_ms);

        if self.device.rx.is_none()
            && let Some(packet) = input.filter(|packet| is_http_packet(packet))
        {
            self.device.rx = Some(packet.to_vec());
        }

        self.expire(now_ms);
        self.iface.poll(now, &mut self.device, &mut self.sockets);
        self.flush_output(&mut send);
        self.accept_connections(now_ms);
        self.process_requests(now_ms, &mut submit);
        self.write_responses(now_ms);
        self.iface
            .poll_egress(now, &mut self.device, &mut self.sockets);
        self.flush_output(&mut send);
        self.recycle_closed_sockets();
    }

    /// Complete a queued snapshot lookup. Unknown, expired, duplicate, and
    /// pre-clear tickets are discarded without affecting another connection.
    pub fn complete(&mut self, ticket: u64, response: Response) {
        let response = validated_response(response);
        for connection in &mut self.connections {
            if matches!(connection.phase, Phase::Waiting { ticket: active } if active == ticket) {
                connection.ticket = Some(ticket);
                connection.phase = Phase::Sending(response);
                return;
            }
        }
    }

    fn monotonic_now(&mut self, now_ms: i64) -> i64 {
        self.last_now_ms = now_ms.max(0).max(self.last_now_ms);
        self.last_now_ms
    }

    fn listener() -> tcp::Socket<'static> {
        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; TCP_RX_BYTES]),
            tcp::SocketBuffer::new(vec![0; TCP_TX_BYTES]),
        );
        socket.set_timeout(Some(TCP_TIMEOUT.into()));
        socket.set_nagle_enabled(false);
        let _ = socket.listen(HUB_PORT);
        socket
    }

    fn init_sockets(&mut self) {
        // smoltcp supports multiple passive-open sockets on one port.
        self.connections.reserve(MAX_SOCKETS);
        for _ in 0..MAX_SOCKETS {
            let handle = self.sockets.add(Self::listener());
            self.connections.push(Connection::listening(handle));
        }
    }

    fn accept_connections(&mut self, now_ms: i64) {
        let mut newly_accepted = Vec::new();
        for (index, connection) in self.connections.iter().enumerate() {
            if !matches!(connection.phase, Phase::Listening) {
                continue;
            }
            let endpoint = self
                .sockets
                .get::<tcp::Socket>(connection.handle)
                .remote_endpoint();
            let Some(endpoint) = endpoint else { continue };
            let IpAddress::Ipv4(peer) = endpoint.addr;
            newly_accepted.push((index, Some(peer)));
        }

        for (index, peer) in newly_accepted {
            let connection_count = self
                .connections
                .iter()
                .filter(|connection| {
                    connection.peer.is_some() && !matches!(connection.phase, Phase::Closing)
                })
                .count();
            let peer_count = peer.map_or(0, |peer| {
                self.connections
                    .iter()
                    .filter(|connection| {
                        connection.peer == Some(peer) && !matches!(connection.phase, Phase::Closing)
                    })
                    .count()
            });
            let connection = &mut self.connections[index];
            let socket = self.sockets.get_mut::<tcp::Socket>(connection.handle);
            if connection_count >= MAX_CONNECTIONS
                || peer.is_none()
                || peer.is_some_and(|peer| !is_client_address(peer))
                || peer_count >= MAX_PEER_CONNECTIONS
            {
                socket.abort();
                connection.phase = Phase::Closing;
                connection.ticket = None;
                continue;
            }
            connection.peer = peer;
            connection.accepted_ms = Some(now_ms);
            connection.last_progress_ms = now_ms;
            connection.phase = Phase::Reading;
        }
    }

    fn process_requests(
        &mut self,
        now_ms: i64,
        submit: &mut impl FnMut(u64, QueryRequest) -> bool,
    ) {
        let mut actions = Vec::new();
        for (index, connection) in self.connections.iter_mut().enumerate() {
            let handle = connection.handle;
            let socket = self.sockets.get_mut::<tcp::Socket>(handle);

            match connection.phase {
                Phase::Reading => match read_request(socket, connection, now_ms) {
                    RequestRead::Pending => {}
                    RequestRead::Complete(mut query) => {
                        let Some(peer) = connection.peer else {
                            actions.push((index, RequestAction::Respond(empty_response(400))));
                            continue;
                        };
                        query.peer = peer.octets();
                        actions.push((index, RequestAction::Submit(query)));
                    }
                    RequestRead::Respond(response) => {
                        actions.push((index, RequestAction::Respond(response)));
                    }
                },
                Phase::Waiting { .. } | Phase::Sending(_) => {
                    // GET has no body and the connection serves exactly one
                    // request. Reject later bytes instead of parsing a second
                    // request or leaving a body queued behind the headers.
                    if socket.can_recv() {
                        socket.abort();
                        connection.phase = Phase::Closing;
                        connection.ticket = None;
                    }
                }
                Phase::Listening | Phase::Closing => {}
            }
        }

        for (index, action) in actions {
            match action {
                RequestAction::Respond(response) => {
                    self.connections[index].phase = Phase::Sending(response);
                }
                RequestAction::Submit(query) => {
                    if query.target == ROUTES_ROUTE {
                        let response = self.route_profile.as_ref().map_or_else(
                            || empty_response(404),
                            |profile| {
                                response_with_parts(
                                    200,
                                    "application/octet-stream",
                                    profile.clone(),
                                )
                            },
                        );
                        self.connections[index].phase = Phase::Sending(response);
                        continue;
                    }
                    let peer = self.connections[index].peer;
                    let active_jobs = self
                        .connections
                        .iter()
                        .filter(|connection| connection.ticket.is_some())
                        .count();
                    let peer_jobs = self
                        .connections
                        .iter()
                        .filter(|connection| connection.ticket.is_some() && connection.peer == peer)
                        .count();
                    if active_jobs >= MAX_JOBS || peer_jobs >= MAX_PEER_CONNECTIONS {
                        self.connections[index].phase = Phase::Sending(empty_response(503));
                        continue;
                    }
                    let Some(ticket) = self.allocate_ticket() else {
                        self.connections[index].phase = Phase::Sending(empty_response(503));
                        continue;
                    };
                    self.connections[index].phase = Phase::Waiting { ticket };
                    self.connections[index].ticket = Some(ticket);
                    if !submit(ticket, query) {
                        self.connections[index].ticket = None;
                        self.connections[index].phase = Phase::Sending(empty_response(503));
                    } else {
                        self.connections[index].last_progress_ms = now_ms;
                    }
                }
            }
        }
    }

    fn write_responses(&mut self, now_ms: i64) {
        for connection in &mut self.connections {
            let mut close = false;
            let mut abort = false;
            let mut progressed = false;
            {
                let Phase::Sending(response) = &mut connection.phase else {
                    continue;
                };
                let socket = self.sockets.get_mut::<tcp::Socket>(connection.handle);
                loop {
                    if !socket.can_send() {
                        break;
                    }
                    if let Some((bytes, header)) = response.next_chunk() {
                        let remaining = bytes.len();
                        match socket.send_slice(bytes) {
                            Ok(0) => break,
                            Ok(n) => {
                                if header {
                                    response.header_offset += n;
                                } else {
                                    response.body_offset += n;
                                }
                                progressed = true;
                                close = response.is_complete();
                                if close || n < remaining {
                                    break;
                                }
                            }
                            Err(_) => {
                                abort = true;
                                break;
                            }
                        }
                    } else {
                        close = true;
                        break;
                    }
                }
                if abort {
                    socket.abort();
                } else if close {
                    socket.close();
                }
            }
            if progressed || close {
                connection.last_progress_ms = now_ms;
            }
            if close || abort {
                connection.phase = Phase::Closing;
                connection.ticket = None;
            }
        }
    }

    fn expire(&mut self, now_ms: i64) {
        for connection in &mut self.connections {
            let Some(accepted_ms) = connection.accepted_ms else {
                continue;
            };
            if matches!(connection.phase, Phase::Listening) {
                continue;
            }
            let age = now_ms.saturating_sub(accepted_ms);
            let idle = now_ms.saturating_sub(connection.last_progress_ms);
            let timeout = match &connection.phase {
                Phase::Reading => idle > REQUEST_TIMEOUT_MS,
                Phase::Waiting { .. } => idle > WORKER_TIMEOUT_MS,
                Phase::Sending(_) => idle > IDLE_TIMEOUT_MS,
                Phase::Listening | Phase::Closing => false,
            };
            if age > CONNECTION_TIMEOUT_MS || timeout {
                self.sockets
                    .get_mut::<tcp::Socket>(connection.handle)
                    .abort();
                connection.phase = Phase::Closing;
                connection.ticket = None;
            }
        }
    }

    fn recycle_closed_sockets(&mut self) {
        for connection in &mut self.connections {
            let socket = self.sockets.get_mut::<tcp::Socket>(connection.handle);
            if !matches!(socket.state(), tcp::State::Closed | tcp::State::TimeWait) {
                continue;
            }
            if !matches!(connection.phase, Phase::Listening) {
                let _ = socket.listen(HUB_PORT);
                connection.reset_request_state();
            }
        }
    }

    fn allocate_ticket(&mut self) -> Option<u64> {
        let ticket = self.next_ticket?;
        self.next_ticket = ticket.checked_add(1);
        Some(ticket)
    }

    fn flush_output(&mut self, send: &mut impl FnMut(&[u8])) {
        while let Some(packet) = self.device.tx.pop_front() {
            if packet.len() <= MTU {
                send(&packet);
            }
        }
    }
}

fn make_interface(device: &mut PacketDevice, seed: u64, now_ms: i64) -> Interface {
    let mut config = Config::new(HardwareAddress::Ip);
    config.random_seed = seed;
    let mut iface = Interface::new(config, device, Instant::from_millis(now_ms));
    iface.update_ip_addrs(|addresses| {
        addresses
            .push(IpCidr::Ipv4(Ipv4Cidr::new(HUB_ADDR, 24)))
            .expect("one interface address fits");
    });
    iface
}

#[derive(Default)]
struct PacketDevice {
    rx: Option<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
}

impl Device for PacketDevice {
    type RxToken<'a> = PacketRxToken;
    type TxToken<'a> = PacketTxToken<'a>;

    fn receive(&mut self, _timestamp: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        if self.tx.len() >= MAX_OUTPUT_PACKETS {
            return None;
        }
        let packet = self.rx.take()?;
        Some((PacketRxToken(packet), PacketTxToken(&mut self.tx)))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<Self::TxToken<'_>> {
        (self.tx.len() < MAX_OUTPUT_PACKETS).then_some(PacketTxToken(&mut self.tx))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ip;
        capabilities.max_transmission_unit = MTU;
        capabilities.max_burst_size = Some(8);
        capabilities
    }
}

struct PacketRxToken(Vec<u8>);

impl RxToken for PacketRxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.0)
    }
}

struct PacketTxToken<'a>(&'a mut VecDeque<Vec<u8>>);

impl TxToken for PacketTxToken<'_> {
    fn consume<R, F>(self, length: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut packet = vec![0; length];
        let result = f(&mut packet);
        if packet.len() <= MTU && self.0.len() < MAX_OUTPUT_PACKETS {
            self.0.push_back(packet);
        }
        result
    }
}

struct Connection {
    handle: SocketHandle,
    peer: Option<Ipv4Address>,
    accepted_ms: Option<i64>,
    last_progress_ms: i64,
    request: Vec<u8>,
    phase: Phase,
    ticket: Option<u64>,
}

impl Connection {
    fn listening(handle: SocketHandle) -> Self {
        Self {
            handle,
            peer: None,
            accepted_ms: None,
            last_progress_ms: 0,
            request: Vec::with_capacity(MAX_REQUEST_BYTES),
            phase: Phase::Listening,
            ticket: None,
        }
    }

    fn reset_request_state(&mut self) {
        self.peer = None;
        self.accepted_ms = None;
        self.last_progress_ms = 0;
        self.request.clear();
        self.phase = Phase::Listening;
        self.ticket = None;
    }
}

enum Phase {
    Listening,
    Reading,
    Waiting { ticket: u64 },
    Sending(WireResponse),
    Closing,
}

enum RequestAction {
    Submit(QueryRequest),
    Respond(WireResponse),
}

enum RequestRead {
    Pending,
    Complete(QueryRequest),
    Respond(WireResponse),
}

fn read_request(
    socket: &mut tcp::Socket<'_>,
    connection: &mut Connection,
    now_ms: i64,
) -> RequestRead {
    let mut read_error = false;
    while socket.can_recv() {
        let available = MAX_REQUEST_BYTES.saturating_sub(connection.request.len());
        if available == 0 {
            read_error = true;
            break;
        }
        let start = connection.request.len();
        connection.request.resize(start + available.min(2048), 0);
        match socket.recv_slice(&mut connection.request[start..]) {
            Ok(0) => {
                connection.request.truncate(start);
                break;
            }
            Ok(length) => {
                connection.request.truncate(start + length);
                connection.last_progress_ms = now_ms;
            }
            Err(_) => {
                connection.request.truncate(start);
                break;
            }
        }
    }
    if read_error {
        return RequestRead::Respond(empty_response(431));
    }
    match parse_request(&connection.request) {
        ParseRequest::Incomplete => RequestRead::Pending,
        ParseRequest::Invalid(status) => RequestRead::Respond(empty_response(status)),
        ParseRequest::Query(query) => RequestRead::Complete(query),
    }
}

enum ParseRequest {
    Incomplete,
    Query(QueryRequest),
    Invalid(u16),
}

fn parse_request(bytes: &[u8]) -> ParseRequest {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    let parsed = match request.parse(bytes) {
        Ok(httparse::Status::Partial) => return ParseRequest::Incomplete,
        Ok(httparse::Status::Complete(length)) => length,
        Err(httparse::Error::TooManyHeaders) => return ParseRequest::Invalid(431),
        Err(_) => return ParseRequest::Invalid(400),
    };
    if !matches!(request.version, Some(0 | 1)) {
        return ParseRequest::Invalid(505);
    }
    let Some(target) = request.path else {
        return ParseRequest::Invalid(400);
    };
    if target.len() > MAX_TARGET_BYTES
        || !target.starts_with('/')
        || !target.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return ParseRequest::Invalid(400);
    }
    let mut content_length = None;
    let mut content_type = None;
    let mut host_seen = false;
    for header in request.headers {
        if header.name.eq_ignore_ascii_case("transfer-encoding")
            || header.name.eq_ignore_ascii_case("expect")
        {
            return ParseRequest::Invalid(400);
        }
        if header.name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some() {
                return ParseRequest::Invalid(400);
            }
            let value = trim_ows(header.value);
            let Ok(value) = std::str::from_utf8(value) else {
                return ParseRequest::Invalid(400);
            };
            let Ok(length) = value.parse::<usize>() else {
                return ParseRequest::Invalid(400);
            };
            if length > MAX_RENDER_BODY_BYTES {
                return ParseRequest::Invalid(413);
            }
            content_length = Some(length);
        }
        if header.name.eq_ignore_ascii_case("content-type") {
            if content_type.is_some() {
                return ParseRequest::Invalid(400);
            }
            content_type = Some(trim_ows(header.value));
        }
        if header.name.eq_ignore_ascii_case("host") {
            if host_seen || header.value.is_empty() || header.value.len() > 255 {
                return ParseRequest::Invalid(400);
            }
            host_seen = true;
        }
    }
    if !target_allowed(target) {
        return ParseRequest::Invalid(404);
    }
    let Some(method) = request.method else {
        return ParseRequest::Invalid(400);
    };
    let body_len = content_length.unwrap_or(0);
    let Some(expected) = parsed.checked_add(body_len) else {
        return ParseRequest::Invalid(413);
    };
    if expected > MAX_REQUEST_BYTES {
        return ParseRequest::Invalid(413);
    }
    if bytes.len() < expected {
        return ParseRequest::Incomplete;
    }
    if bytes.len() != expected {
        return ParseRequest::Invalid(400);
    }
    let body = match method {
        "GET" => {
            if body_len != 0 {
                return ParseRequest::Invalid(400);
            }
            if target == PRINT_ROUTE {
                return ParseRequest::Invalid(405);
            }
            None
        }
        "POST" if target == PRINT_ROUTE => {
            if content_length.is_none() || body_len == 0 {
                return ParseRequest::Invalid(400);
            }
            if !content_type.is_some_and(|value| value.eq_ignore_ascii_case(b"application/json")) {
                return ParseRequest::Invalid(415);
            }
            Some(bytes[parsed..expected].to_vec())
        }
        "POST" => return ParseRequest::Invalid(405),
        _ => return ParseRequest::Invalid(405),
    };
    ParseRequest::Query(QueryRequest {
        peer: [0; 4],
        target: target.to_owned(),
        body,
    })
}

fn trim_ows(mut value: &[u8]) -> &[u8] {
    while value
        .first()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        value = &value[1..];
    }
    while value
        .last()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        value = &value[..value.len() - 1];
    }
    value
}

fn target_allowed(target: &str) -> bool {
    target == "/library-data.js"
        || target == ROUTES_ROUTE
        || target.starts_with("/api/")
        || target.starts_with("/reader-data/")
        // The snapshot API applies a second, exact allowlist to every shell
        // file. Keep this outer parser check prefix-only so `/reader/` can
        // resolve to its index document while unknown assets still return 404.
        || target.starts_with("/reader/")
        || target.starts_with("/static/js/font-cantillation-data/")
}

fn is_http_packet(packet: &[u8]) -> bool {
    if packet.len() > MTU || packet.len() < 40 || packet[0] >> 4 != 4 || packet[9] != 6 {
        return false;
    }
    let header_len = usize::from(packet[0] & 0x0f) * 4;
    let total_len = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
    let fragment = u16::from_be_bytes([packet[6], packet[7]]);
    if header_len < 20
        || header_len > packet.len()
        || total_len != packet.len()
        || fragment & 0x3fff != 0
        || packet[16..20] != HUB_ADDR.octets()
        || !is_client_octets(packet[12..16].try_into().unwrap_or([0; 4]))
    {
        return false;
    }
    let tcp = &packet[header_len..];
    if tcp.len() < 20 || u16::from_be_bytes([tcp[2], tcp[3]]) != HUB_PORT {
        return false;
    }
    let tcp_header_len = usize::from(tcp[12] >> 4) * 4;
    tcp_header_len >= 20 && tcp_header_len <= tcp.len()
}

fn is_client_octets(address: [u8; 4]) -> bool {
    address[0] == 100 && address[1] == 64 && address[2] == 0 && (2..=254).contains(&address[3])
}

fn is_client_address(address: Ipv4Address) -> bool {
    is_client_octets(address.octets())
}

struct WireResponse {
    header: Vec<u8>,
    header_offset: usize,
    body: Vec<u8>,
    body_offset: usize,
}

impl WireResponse {
    fn next_chunk(&self) -> Option<(&[u8], bool)> {
        if self.header_offset < self.header.len() {
            Some((&self.header[self.header_offset..], true))
        } else if self.body_offset < self.body.len() {
            Some((&self.body[self.body_offset..], false))
        } else {
            None
        }
    }

    fn is_complete(&self) -> bool {
        self.header_offset == self.header.len() && self.body_offset == self.body.len()
    }
}

fn validated_response(response: Response) -> WireResponse {
    let content_type = match response.content_type {
        "application/json"
        | "application/javascript"
        | "text/html; charset=utf-8"
        | "text/css; charset=utf-8"
        | "application/manifest+json"
        | "application/wasm"
        | "image/png"
        | "font/ttf"
        | "application/pdf"
        | "text/plain"
        | "application/octet-stream" => response.content_type,
        _ => "text/plain",
    };
    if response.body.len() > MAX_RESPONSE_BYTES {
        return empty_response(503);
    }
    let status = if (200..=599).contains(&response.code) {
        response.code
    } else {
        500
    };
    response_with_parts(status, content_type, response.body)
}

fn empty_response(status: u16) -> WireResponse {
    response_with_parts(status, "text/plain", Vec::new())
}

fn response_with_parts(status: u16, content_type: &'static str, body: Vec<u8>) -> WireResponse {
    let mut header = String::with_capacity(192);
    let _ = write!(
        header,
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        reason(status),
        body.len()
    );
    WireResponse {
        header: header.into_bytes(),
        header_offset: 0,
        body,
        body_offset: 0,
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr as StdIpv4Addr;

    const CLIENT_IP: [u8; 4] = [100, 64, 0, 2];
    const CLIENT_PORT: u16 = 40_123;
    const CLIENT_ISN: u32 = 0x1020_3040;

    fn checksum(bytes: &[u8]) -> u16 {
        let mut sum = 0u32;
        for pair in bytes.chunks(2) {
            let word = if pair.len() == 2 {
                u16::from_be_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], 0])
            };
            sum += u32::from(word);
        }
        while sum > u32::from(u16::MAX) {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }

    fn tcp_packet(seq: u32, ack: u32, flags: u8, payload: &[u8]) -> Vec<u8> {
        tcp_from(CLIENT_IP, seq, ack, flags, payload)
    }

    fn tcp_from(ip: [u8; 4], seq: u32, ack: u32, flags: u8, payload: &[u8]) -> Vec<u8> {
        let tcp_len = 20 + payload.len();
        let total_len = 20 + tcp_len;
        let mut packet = vec![0u8; total_len];
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&(total_len as u16).to_be_bytes());
        packet[8] = 64;
        packet[9] = 6;
        packet[12..16].copy_from_slice(&ip);
        packet[16..20].copy_from_slice(&HUB_ADDR.octets());
        let tcp = &mut packet[20..];
        tcp[..2].copy_from_slice(&CLIENT_PORT.to_be_bytes());
        tcp[2..4].copy_from_slice(&HUB_PORT.to_be_bytes());
        tcp[4..8].copy_from_slice(&seq.to_be_bytes());
        tcp[8..12].copy_from_slice(&ack.to_be_bytes());
        tcp[12] = 5 << 4;
        tcp[13] = flags;
        tcp[14..16].copy_from_slice(&u16::MAX.to_be_bytes());
        tcp[20..].copy_from_slice(payload);
        let mut pseudo = Vec::with_capacity(12 + tcp_len);
        pseudo.extend_from_slice(&ip);
        pseudo.extend_from_slice(&HUB_ADDR.octets());
        pseudo.extend_from_slice(&[0, 6]);
        pseudo.extend_from_slice(&(tcp_len as u16).to_be_bytes());
        pseudo.extend_from_slice(tcp);
        let tcp_sum = checksum(&pseudo);
        tcp[16..18].copy_from_slice(&tcp_sum.to_be_bytes());
        let ip_sum = checksum(&packet[..20]);
        packet[10..12].copy_from_slice(&ip_sum.to_be_bytes());
        packet
    }

    fn tcp_fields(packet: &[u8]) -> (u32, u32, u8, &[u8]) {
        let ip_len = usize::from(packet[0] & 0x0f) * 4;
        let tcp = &packet[ip_len..];
        let tcp_len = usize::from(tcp[12] >> 4) * 4;
        (
            u32::from_be_bytes(tcp[4..8].try_into().unwrap()),
            u32::from_be_bytes(tcp[8..12].try_into().unwrap()),
            tcp[13],
            &tcp[tcp_len..],
        )
    }

    fn run(
        web: &mut Web,
        now: i64,
        input: Option<&[u8]>,
        accept: bool,
    ) -> (Vec<Vec<u8>>, Vec<(u64, QueryRequest)>) {
        let mut output = Vec::new();
        let mut submitted = Vec::new();
        web.poll(
            now,
            input,
            |ticket, query| {
                submitted.push((ticket, query));
                accept
            },
            |packet| output.push(packet.to_vec()),
        );
        (output, submitted)
    }

    fn payloads(packets: &[Vec<u8>]) -> Vec<u8> {
        packets
            .iter()
            .flat_map(|packet| tcp_fields(packet).3.iter().copied())
            .collect()
    }

    fn connect(web: &mut Web, mut now: i64) -> u32 {
        let (synack, _) = run(web, now, Some(&tcp_packet(CLIENT_ISN, 0, 0x02, &[])), true);
        now += 1;
        let (server_seq, _, flags, _) = tcp_fields(&synack[0]);
        assert_eq!(flags & 0x12, 0x12, "expected SYN/ACK");
        let ack = tcp_packet(CLIENT_ISN + 1, server_seq + 1, 0x10, &[]);
        let _ = run(web, now, Some(&ack), true);
        server_seq
    }

    fn get(
        web: &mut Web,
        now: i64,
        server_seq: u32,
        path: &str,
        accept: bool,
    ) -> (Vec<Vec<u8>>, Vec<(u64, QueryRequest)>) {
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 100.64.0.1:8080\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
        );
        run(
            web,
            now,
            Some(&tcp_packet(
                CLIENT_ISN + 1,
                server_seq + 1,
                0x18,
                request.as_bytes(),
            )),
            accept,
        )
    }

    fn post_render(
        web: &mut Web,
        now: i64,
        server_seq: u32,
        body: &[u8],
        accept: bool,
    ) -> (Vec<Vec<u8>>, Vec<(u64, QueryRequest)>) {
        let request = format!(
            "POST {PRINT_ROUTE} HTTP/1.1\r\nHost: 100.64.0.1:8080\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut bytes = request.into_bytes();
        bytes.extend_from_slice(body);
        run(
            web,
            now,
            Some(&tcp_packet(CLIENT_ISN + 1, server_seq + 1, 0x18, &bytes)),
            accept,
        )
    }

    #[test]
    fn in_memory_tcp_get_submits_and_streams_snapshot_response() {
        let mut web = Web::new(7);
        let server_seq = connect(&mut web, 1);
        let (_packets, submitted) = get(&mut web, 3, server_seq, "/api/catalog.json", true);
        assert_eq!(submitted.len(), 1);
        assert_eq!(submitted[0].1.target, "/api/catalog.json");
        assert_eq!(submitted[0].1.peer, CLIENT_IP);
        assert!(submitted[0].1.body.is_none());

        web.complete(
            submitted[0].0,
            Response {
                code: 200,
                content_type: "application/json",
                body: br#"{"catalog":["fixture"]}"#.to_vec(),
            },
        );
        let (packets, _) = run(&mut web, 4, None, true);
        let body = String::from_utf8(payloads(&packets)).unwrap();
        assert!(body.contains("HTTP/1.1 200 OK"));
        assert!(body.contains("Content-Type: application/json"));
        assert!(body.ends_with("{\"catalog\":[\"fixture\"]}"), "{body:?}");
    }

    #[test]
    fn private_route_profile_is_served_to_the_wireguard_reader_only() {
        let profile = b"signed-route-fixture".to_vec();
        let mut web = Web::new(11);
        web.set_route_profile(Some(profile.clone())).unwrap();
        let server_seq = connect(&mut web, 1);
        let (packets, submitted) = get(&mut web, 3, server_seq, ROUTES_ROUTE, true);
        assert!(submitted.is_empty(), "route profiles bypass catalog lookup");
        let response = payloads(&packets);
        assert!(response.starts_with(b"HTTP/1.1 200 OK\r\n"));
        assert!(
            response
                .windows(profile.len())
                .any(|window| window == profile)
        );
    }

    #[test]
    fn private_route_profile_rejects_empty_and_oversized_data() {
        let mut web = Web::new(13);
        assert!(web.set_route_profile(Some(Vec::new())).is_err());
        assert!(
            web.set_route_profile(Some(vec![0; MAX_ROUTE_PROFILE_BYTES + 1]))
                .is_err()
        );
        web.set_route_profile(None).unwrap();
    }

    #[test]
    fn unsupported_path_and_rejected_job_return_bounded_statuses() {
        let mut web = Web::new(9);
        let server_seq = connect(&mut web, 1);
        let (packets, submitted) = get(&mut web, 3, server_seq, "/health", true);
        assert!(submitted.is_empty());
        assert!(
            String::from_utf8(payloads(&packets))
                .unwrap()
                .contains("HTTP/1.1 404 Not Found")
        );

        let mut rejected = Web::new(10);
        let rejected_seq = connect(&mut rejected, 1);
        let (packets, submitted) = get(&mut rejected, 3, rejected_seq, "/api/catalog.json", false);
        assert_eq!(submitted.len(), 1);
        assert!(
            String::from_utf8(payloads(&packets))
                .unwrap()
                .contains("HTTP/1.1 503 Service Unavailable")
        );
    }

    #[test]
    fn removing_or_reassigning_one_peer_preserves_other_in_flight_reads() {
        let first = Peer {
            key: [1; 32],
            ip: CLIENT_IP,
        };
        let second = Peer {
            key: [2; 32],
            ip: [100, 64, 0, 3],
        };
        let replacement = Peer {
            key: [3; 32],
            ip: second.ip,
        };
        for after in [vec![first], vec![first, replacement]] {
            let mut web = Web::new(100);
            let seq = connect(&mut web, 0);
            let (_, pending) = get(&mut web, 2, seq, "/api/catalog.json", true);
            let syn = tcp_from(second.ip, CLIENT_ISN, 0, 0x02, &[]);
            let (reply, _) = run(&mut web, 3, Some(&syn), true);
            let ack = tcp_fields(&reply[0]).0 + 1;
            let request = b"GET /api/catalog.json HTTP/1.1\r\nHost: 100.64.0.1:8080\r\n\r\n";
            let second_request = tcp_from(second.ip, CLIENT_ISN + 1, ack, 0x18, request);
            let (_, removed) = run(&mut web, 4, Some(&second_request), true);
            assert_eq!(pending.len(), 1);
            assert_eq!(removed.len(), 1);
            let stale = removed[0].0;
            web.device.rx = Some(second_request);
            web.device.tx.push_back(reply[0].clone());
            web.retain_authorized(&[first, second], &after);
            assert!(web.device.rx.is_none() && web.device.tx.is_empty());
            let response = |text: &[u8]| Response {
                code: 200,
                content_type: "application/json",
                body: text.to_vec(),
            };
            web.complete(stale, response(b"private-removed"));
            web.complete(pending[0].0, response(b"first-reader"));
            let (sent, _) = run(&mut web, 5, None, true);
            assert!(!sent.is_empty());
            assert!(sent.iter().all(|ip| ip[16..20] == CLIENT_IP));
            let text = String::from_utf8(payloads(&sent)).unwrap();
            assert!(text.contains("first-reader"));
            assert!(!text.contains("private-removed"));
            if after.len() == 2 {
                let (reply, _) = run(&mut web, 6, Some(&syn), true);
                let reply = reply.iter().find(|ip| ip[16..20] == second.ip).unwrap();
                let ack = tcp_fields(reply).0 + 1;
                let query = tcp_from(second.ip, CLIENT_ISN + 1, ack, 0x18, request);
                let (_, added) = run(&mut web, 7, Some(&query), true);
                assert_eq!(added.len(), 1);
                assert_ne!(added[0].0, stale);
                web.complete(stale, response(b"private-removed"));
                let (sent, _) = run(&mut web, 8, None, true);
                assert!(payloads(&sent).is_empty());
            }
        }
    }

    #[test]
    fn clear_discards_sockets_and_late_completion_without_reusing_ticket() {
        let mut web = Web::new(11);
        let server_seq = connect(&mut web, 1);
        let (_, submitted) = get(&mut web, 3, server_seq, "/api/catalog.json", true);
        let old_ticket = submitted[0].0;
        web.clear(12);
        web.complete(
            old_ticket,
            Response {
                code: 200,
                content_type: "application/json",
                body: b"stale".to_vec(),
            },
        );
        let (bytes, new_submitted) = run(&mut web, 4, None, true);
        assert!(bytes.is_empty());
        assert!(new_submitted.is_empty());

        let seq = connect(&mut web, 5);
        let (_, new_submitted) = get(
            &mut web,
            7,
            seq,
            "/api/passages/0123456789abcdef0123456789abcdef.json",
            true,
        );
        assert_eq!(new_submitted.len(), 1);
        assert_ne!(new_submitted[0].0, old_ticket);
    }

    #[test]
    fn route_allowlist_includes_reader_shell_data_and_font_data_but_not_health() {
        assert!(target_allowed("/api/catalog.json"));
        assert!(target_allowed(ROUTES_ROUTE));
        assert!(target_allowed("/library-data.js"));
        assert!(target_allowed("/reader-data/private-reader-config.json"));
        assert!(target_allowed("/reader-data/library-pins.json"));
        assert!(target_allowed(
            "/reader-data/library/0123456789abcdef01234567.json"
        ));
        assert!(target_allowed("/reader/"));
        assert!(target_allowed("/reader/styles.css"));
        assert!(target_allowed(
            "/static/js/font-cantillation-data/0123456789abcdef.json"
        ));
        assert!(!target_allowed("/health"));
        assert!(!target_allowed("/static/other.js"));
    }

    #[test]
    fn response_whitelist_preserves_pwa_shell_content_types() {
        for content_type in [
            "text/html; charset=utf-8",
            "text/css; charset=utf-8",
            "application/manifest+json",
            "application/wasm",
            "image/png",
            "font/ttf",
        ] {
            let response = validated_response(Response {
                code: 200,
                content_type,
                body: Vec::new(),
            });
            let header = String::from_utf8(response.header).unwrap();
            assert!(header.contains(&format!("Content-Type: {content_type}\r\n")));
        }
    }

    #[test]
    fn print_post_is_bounded_and_carries_authenticated_peer_and_body() {
        let mut web = Web::new(13);
        let server_seq = connect(&mut web, 1);
        let body = br#"{"format":"reader-print-v1","mode":"metadata"}"#;
        let (_packets, submitted) = post_render(&mut web, 3, server_seq, body, true);
        assert_eq!(submitted.len(), 1);
        assert_eq!(submitted[0].1.target, PRINT_ROUTE);
        assert_eq!(submitted[0].1.peer, CLIENT_IP);
        assert_eq!(submitted[0].1.body.as_deref(), Some(body.as_slice()));
        web.complete(
            submitted[0].0,
            Response {
                code: 200,
                content_type: "application/pdf",
                body: b"%PDF-1.7".to_vec(),
            },
        );
        let (packets, _) = run(&mut web, 4, None, true);
        let wire = payloads(&packets);
        let headers_end = wire
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap()
            + 4;
        let headers = std::str::from_utf8(&wire[..headers_end]).unwrap();
        assert!(headers.contains("Content-Type: application/pdf\r\n"));
        assert_eq!(&wire[headers_end..], b"%PDF-1.7");

        assert!(matches!(
            parse_request(b"POST /api/print/v1/render HTTP/1.1\r\nContent-Length: 20481\r\nContent-Type: application/json\r\n\r\n"),
            ParseRequest::Invalid(413)
        ));
        assert!(matches!(
            parse_request(b"POST /api/print/v1/render HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n"),
            ParseRequest::Invalid(400)
        ));
        assert!(matches!(
            parse_request(b"POST /api/print/v1/render HTTP/1.1\r\nContent-Length: 2\r\nContent-Type: text/plain\r\n\r\n{}"),
            ParseRequest::Invalid(415)
        ));
        assert!(matches!(
            parse_request(b"POST /api/print/v1/render HTTP/1.1\r\nContent-Length: 4\r\nContent-Type: application/json\r\n\r\n{}"),
            ParseRequest::Incomplete
        ));
        assert!(matches!(
            parse_request(b"POST /api/print/v1/render HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}"),
            ParseRequest::Invalid(400)
        ));
    }

    #[test]
    fn print_route_requires_post_and_does_not_accept_pipelined_bytes() {
        assert!(matches!(
            parse_request(b"GET /api/print/v1/render HTTP/1.1\r\n\r\n"),
            ParseRequest::Invalid(405)
        ));
        assert!(matches!(
            parse_request(b"POST /api/catalog.json HTTP/1.1\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}"),
            ParseRequest::Invalid(405)
        ));
        assert!(matches!(
            parse_request(b"POST /api/print/v1/render HTTP/1.1\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}GET /api/catalog.json HTTP/1.1\r\n\r\n"),
            ParseRequest::Invalid(400)
        ));
    }

    #[test]
    fn ingress_is_ipv4_tcp_for_the_hub_web_port_only() {
        let packet = tcp_packet(CLIENT_ISN, 0, 0x02, &[]);
        assert!(is_http_packet(&packet));
        let mut wrong_port = packet.clone();
        wrong_port[22..24].copy_from_slice(&8081u16.to_be_bytes());
        assert!(!is_http_packet(&wrong_port));
        let mut wrong_destination = packet.clone();
        wrong_destination[19] = 2;
        assert!(!is_http_packet(&wrong_destination));
        let mut fragmented = packet;
        fragmented[6..8].copy_from_slice(&0x2000u16.to_be_bytes());
        assert!(!is_http_packet(&fragmented));
        let _ = StdIpv4Addr::from(CLIENT_IP);
    }
}
