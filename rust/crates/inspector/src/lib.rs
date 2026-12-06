//! Optional, loopback-only Web 3D Scene Viewer HTTP server and Host Console API.

#![forbid(unsafe_code)]

use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use orpheus_core::service_tcp::{PeerStream, PeerWorkers, accept};
use serde::{Deserialize, Serialize};

const ACCEPT_POLL: Duration = Duration::from_millis(10);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PEERS: usize = 8;
pub const MAX_REQUEST_BYTES: usize = 8192;
pub const MAX_REGION_QUERY_BYTES: usize = 128;
const MAX_COMPARE_QUERY_BYTES: usize = 256;
pub const MAX_CONTROL_BODY_BYTES: usize = 256;
pub const MAX_DEBUG_STEP_BUDGET: u32 = 60;
const HTML: &str = include_str!("../assets/index.html");
const CSS: &str = include_str!("../assets/debug.css");
const SCRIPT: &str = include_str!("../assets/debug.js");

pub use control::{HostConsoleAction, HostConsoleHandler, HostConsoleReply};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoomControlCommand {
    Pause,
    Resume,
    Step(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct RoomControlStatus {
    pub paused: bool,
    pub pending_steps: u32,
    pub sim_tick: u32,
    pub stepped_ticks: u64,
    pub max_step_budget: u32,
}

/// Geometry sampling and dual-collision comparison provider supplied by the
/// host server so `orpheus-inspector` stays decoupled from simulation internals.
pub trait InspectorGeometry: Send + Sync + 'static {
    fn initial_view_json(&self) -> io::Result<Vec<u8>>;
    fn region_view_json(&self, center: [f64; 3], half_extent: f64) -> Option<io::Result<Vec<u8>>>;
    fn collision_compare_json(
        &self,
        origin: [f64; 3],
        direction: [f64; 3],
        length: f64,
        mask: Option<u16>,
        radius: f32,
        top: f32,
    ) -> Option<io::Result<Vec<u8>>>;
}

type StateHandler = Box<dyn Fn() -> io::Result<Vec<u8>> + Send + Sync>;
type ControlHandler =
    Box<dyn Fn([u64; 2], RoomControlCommand) -> io::Result<RoomControlStatus> + Send + Sync>;

pub struct DebugHttp {
    addr: SocketAddr,
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl DebugHttp {
    pub fn bind<G, S>(
        port: u16,
        geometry: G,
        state: impl Fn() -> io::Result<S> + Send + Sync + 'static,
    ) -> io::Result<Self>
    where
        G: InspectorGeometry,
        S: Serialize + 'static,
    {
        Self::bind_inner(
            port,
            Box::new(geometry),
            Box::new(move || {
                let snapshot = state()?;
                serde_json::to_vec(&snapshot).map_err(io::Error::other)
            }),
            None,
            None,
        )
    }

    pub fn bind_with_control<G, S>(
        port: u16,
        geometry: G,
        state: impl Fn() -> io::Result<S> + Send + Sync + 'static,
        control: impl Fn([u64; 2], RoomControlCommand) -> io::Result<RoomControlStatus>
        + Send
        + Sync
        + 'static,
    ) -> io::Result<Self>
    where
        G: InspectorGeometry,
        S: Serialize + 'static,
    {
        Self::bind_inner(
            port,
            Box::new(geometry),
            Box::new(move || {
                let snapshot = state()?;
                serde_json::to_vec(&snapshot).map_err(io::Error::other)
            }),
            Some(Box::new(control)),
            None,
        )
    }

    pub fn bind_with_host_console<G, S>(
        port: u16,
        geometry: G,
        state: impl Fn() -> io::Result<S> + Send + Sync + 'static,
        control: impl Fn([u64; 2], RoomControlCommand) -> io::Result<RoomControlStatus>
        + Send
        + Sync
        + 'static,
        host_console: impl Fn(HostConsoleAction) -> io::Result<HostConsoleReply> + Send + Sync + 'static,
    ) -> io::Result<Self>
    where
        G: InspectorGeometry,
        S: Serialize + 'static,
    {
        Self::bind_inner(
            port,
            Box::new(geometry),
            Box::new(move || {
                let snapshot = state()?;
                serde_json::to_vec(&snapshot).map_err(io::Error::other)
            }),
            Some(Box::new(control)),
            Some(Box::new(host_console)),
        )
    }

    fn bind_inner(
        port: u16,
        geometry: Box<dyn InspectorGeometry>,
        state: StateHandler,
        control: Option<ControlHandler>,
        host_console: Option<HostConsoleHandler>,
    ) -> io::Result<Self> {
        let initial_geometry = geometry.initial_view_json()?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let host = addr.to_string();
        let endpoint = Arc::new(Endpoint {
            origin: format!("http://{host}"),
            host,
            geometry,
            initial_geometry,
            state,
            control,
            host_console,
        });
        let (stop, shutdown) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("debug-http".into())
            .spawn(move || serve(listener, endpoint, shutdown))?;
        Ok(Self {
            addr,
            stop,
            worker: Some(worker),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn stop(&mut self) -> io::Result<()> {
        if let Some(worker) = self.worker.take() {
            let _ = self.stop.send(());
            worker
                .join()
                .map_err(|_| io::Error::other("debug HTTP listener thread panicked"))??;
        }
        Ok(())
    }
}

impl Drop for DebugHttp {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct Endpoint {
    host: String,
    origin: String,
    geometry: Box<dyn InspectorGeometry>,
    initial_geometry: Vec<u8>,
    state: StateHandler,
    control: Option<ControlHandler>,
    host_console: Option<HostConsoleHandler>,
}

struct ParsedHeaders {
    origin_seen: bool,
    cross_site_fetch: bool,
    content_length: Option<usize>,
    content_type_seen: bool,
    content_type_json: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlRequest {
    action: String,
    steps: Option<u32>,
}

enum RoomControlRoute {
    Valid([u64; 2]),
    InvalidId,
    Other,
}

fn serve(
    listener: TcpListener,
    endpoint: Arc<Endpoint>,
    shutdown: mpsc::Receiver<()>,
) -> io::Result<()> {
    let mut peers = PeerWorkers::default();
    while matches!(shutdown.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        peers.reap();
        if peers.len() < MAX_PEERS {
            if let Some((socket, _)) = accept(&listener)? {
                let endpoint = Arc::clone(&endpoint);
                let _ = peers.spawn("debug-http-peer", socket, move |socket| {
                    let _ = serve_peer(socket, &endpoint);
                });
                continue;
            }
        }
        if !matches!(
            shutdown.recv_timeout(ACCEPT_POLL),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
    Ok(())
}

fn serve_peer(mut socket: PeerStream, endpoint: &Endpoint) -> io::Result<()> {
    socket.set_deadline(Some(Instant::now() + REQUEST_TIMEOUT));
    let mut buffer = [0; MAX_REQUEST_BYTES];
    let mut filled = 0_usize;
    loop {
        let read = socket.read(&mut buffer[filled..])?;
        if read == 0 {
            return Ok(());
        }
        let scan_start = filled.saturating_sub(3);
        filled += read;
        if buffer[scan_start..filled]
            .windows(4)
            .any(|bytes| bytes == b"\r\n\r\n")
        {
            break;
        }
        if filled == buffer.len() {
            return error_response(&mut socket, "431 Request Header Fields Too Large");
        }
    }

    let mut raw_headers = [httparse::EMPTY_HEADER; 32];
    let mut request = httparse::Request::new(&mut raw_headers);
    let body_start = match request.parse(&buffer[..filled]) {
        Ok(httparse::Status::Complete(end)) => end,
        Err(httparse::Error::TooManyHeaders) => {
            return error_response(&mut socket, "431 Request Header Fields Too Large");
        }
        _ => return error_response(&mut socket, "400 Bad Request"),
    };

    let Some(headers) = parse_headers(request.headers, endpoint) else {
        return error_response(&mut socket, "400 Bad Request");
    };
    let path = request.path.unwrap_or_default();
    let (route, query) = path
        .split_once('?')
        .map_or((path, None), |(route, query)| (route, Some(query)));

    match request.method {
        Some("GET") => {
            if headers.content_length.unwrap_or(0) != 0 || body_start != filled {
                return error_response(&mut socket, "400 Bad Request");
            }
            if is_room_control_path(route) && query.is_none() {
                if endpoint.control.is_some() {
                    return error_response_allow(
                        &mut socket,
                        "405 Method Not Allowed",
                        Some("POST"),
                    );
                }
                return error_response(&mut socket, "404 Not Found");
            }
            match (route, query) {
                ("/", None) => respond(
                    &mut socket,
                    "200 OK",
                    "text/html; charset=utf-8",
                    HTML.as_bytes(),
                ),
                ("/debug.css", None) => respond(
                    &mut socket,
                    "200 OK",
                    "text/css; charset=utf-8",
                    CSS.as_bytes(),
                ),
                ("/debug.js", None) => respond(
                    &mut socket,
                    "200 OK",
                    "text/javascript; charset=utf-8",
                    SCRIPT.as_bytes(),
                ),
                ("/api/debug/v1/geometry", None) => respond(
                    &mut socket,
                    "200 OK",
                    "application/json",
                    &endpoint.initial_geometry,
                ),
                ("/api/debug/v1/geometry", Some(query)) => {
                    let Some((center, half_extent)) = parse_geometry_region(query) else {
                        return error_response(&mut socket, "400 Bad Request");
                    };
                    let Some(body_res) = endpoint.geometry.region_view_json(center, half_extent)
                    else {
                        return error_response(&mut socket, "400 Bad Request");
                    };
                    let body = body_res?;
                    respond(&mut socket, "200 OK", "application/json", &body)
                }
                ("/api/debug/v1/collision-compare", Some(query)) => {
                    let Some((origin, direction, length, mask, radius, top)) =
                        parse_collision_compare(query)
                    else {
                        return error_response(&mut socket, "400 Bad Request");
                    };
                    let Some(body_res) = endpoint
                        .geometry
                        .collision_compare_json(origin, direction, length, mask, radius, top)
                    else {
                        return error_response(&mut socket, "400 Bad Request");
                    };
                    let body = body_res?;
                    respond(&mut socket, "200 OK", "application/json", &body)
                }
                ("/api/debug/v1/collision-compare", None) => {
                    error_response(&mut socket, "400 Bad Request")
                }
                ("/api/debug/v1/state", None) => {
                    let Ok(body) = (endpoint.state)() else {
                        return error_response(&mut socket, "503 Service Unavailable");
                    };
                    respond(&mut socket, "200 OK", "application/json", &body)
                }
                _ => error_response(&mut socket, "404 Not Found"),
            }
        }
        Some("POST") => {
            if let Some(kind) = control::parse_host_console_route(route, query) {
                let Some(console) = &endpoint.host_console else {
                    return error_response(&mut socket, "403 Forbidden");
                };
                if headers.cross_site_fetch {
                    return error_response(&mut socket, "403 Forbidden");
                }
                if !headers.origin_seen {
                    return error_response(&mut socket, "400 Bad Request");
                }
                if !headers.content_type_seen || !headers.content_type_json {
                    return error_response(&mut socket, "415 Unsupported Media Type");
                }
                let Some(content_length) = headers.content_length else {
                    return error_response(&mut socket, "400 Bad Request");
                };
                if content_length == 0 {
                    return error_response(&mut socket, "400 Bad Request");
                }
                if content_length > control::MAX_HOST_CONSOLE_BODY_BYTES {
                    return error_response(&mut socket, "413 Payload Too Large");
                }
                let initial_body = &buffer[body_start..filled];
                if initial_body.len() > content_length {
                    return error_response(&mut socket, "400 Bad Request");
                }
                let mut body = Vec::with_capacity(content_length);
                body.extend_from_slice(initial_body);
                let mut chunk = [0_u8; control::MAX_HOST_CONSOLE_BODY_BYTES + 1];
                while body.len() < content_length {
                    let remaining = content_length - body.len();
                    let read = socket.read(&mut chunk[..remaining + 1])?;
                    if read == 0 || read > remaining {
                        return error_response(&mut socket, "400 Bad Request");
                    }
                    body.extend_from_slice(&chunk[..read]);
                }
                let Some(action) = control::parse_host_console_action(kind, &body) else {
                    return error_response(&mut socket, "400 Bad Request");
                };
                return match console(action) {
                    Ok(reply) => {
                        let body = serde_json::to_vec(&reply).map_err(io::Error::other)?;
                        respond(&mut socket, "200 OK", "application/json", &body)
                    }
                    Err(error) => {
                        let status = match error.kind() {
                            io::ErrorKind::NotFound => "404 Not Found",
                            io::ErrorKind::InvalidInput => "400 Bad Request",
                            io::ErrorKind::PermissionDenied => "403 Forbidden",
                            _ => "503 Service Unavailable",
                        };
                        error_response(&mut socket, status)
                    }
                };
            }
            let Some(control) = &endpoint.control else {
                return error_response_allow(&mut socket, "405 Method Not Allowed", Some("GET"));
            };
            if headers.cross_site_fetch {
                return error_response(&mut socket, "403 Forbidden");
            }
            if is_read_only_get_route(route) {
                return error_response_allow(&mut socket, "405 Method Not Allowed", Some("GET"));
            }
            let room_id = match parse_room_control_route(route, query) {
                RoomControlRoute::Valid(id) => id,
                RoomControlRoute::InvalidId => {
                    return error_response(&mut socket, "400 Bad Request");
                }
                RoomControlRoute::Other => return error_response(&mut socket, "404 Not Found"),
            };
            if !headers.origin_seen {
                return error_response(&mut socket, "400 Bad Request");
            }
            if !headers.content_type_seen || !headers.content_type_json {
                return error_response(&mut socket, "415 Unsupported Media Type");
            }
            let Some(content_length) = headers.content_length else {
                return error_response(&mut socket, "400 Bad Request");
            };
            if content_length == 0 {
                return error_response(&mut socket, "400 Bad Request");
            }
            if content_length > MAX_CONTROL_BODY_BYTES {
                return error_response(&mut socket, "413 Payload Too Large");
            }
            let initial_body = &buffer[body_start..filled];
            if initial_body.len() > content_length {
                return error_response(&mut socket, "400 Bad Request");
            }
            let mut body = Vec::with_capacity(content_length);
            body.extend_from_slice(initial_body);
            let mut chunk = [0_u8; MAX_CONTROL_BODY_BYTES + 1];
            while body.len() < content_length {
                let remaining = content_length - body.len();
                let read = socket.read(&mut chunk[..remaining + 1])?;
                if read == 0 || read > remaining {
                    return error_response(&mut socket, "400 Bad Request");
                }
                body.extend_from_slice(&chunk[..read]);
            }
            let Some(command) = parse_control_command(&body) else {
                return error_response(&mut socket, "400 Bad Request");
            };
            match control(room_id, command) {
                Ok(status) => {
                    let body = serde_json::to_vec(&status).map_err(io::Error::other)?;
                    respond(&mut socket, "200 OK", "application/json", &body)
                }
                Err(error) => {
                    let status = match error.kind() {
                        io::ErrorKind::NotFound => "404 Not Found",
                        io::ErrorKind::InvalidInput => "400 Bad Request",
                        io::ErrorKind::PermissionDenied => "403 Forbidden",
                        io::ErrorKind::WouldBlock => "429 Too Many Requests",
                        _ => "503 Service Unavailable",
                    };
                    error_response(&mut socket, status)
                }
            }
        }
        _ => {
            if (endpoint.control.is_some() && is_room_control_path(route) && query.is_none())
                || (endpoint.host_console.is_some()
                    && control::is_host_console_path(route)
                    && query.is_none())
            {
                error_response_allow(&mut socket, "405 Method Not Allowed", Some("POST"))
            } else {
                error_response_allow(&mut socket, "405 Method Not Allowed", Some("GET"))
            }
        }
    }
}

fn is_read_only_get_route(route: &str) -> bool {
    matches!(
        route,
        "/" | "/debug.css"
            | "/debug.js"
            | "/api/debug/v1/geometry"
            | "/api/debug/v1/collision-compare"
            | "/api/debug/v1/state"
    )
}

fn is_room_control_path(route: &str) -> bool {
    route
        .strip_prefix("/api/debug/v1/rooms/")
        .and_then(|rest| rest.strip_suffix("/control"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

fn parse_room_control_route(route: &str, query: Option<&str>) -> RoomControlRoute {
    let Some(rest) = route.strip_prefix("/api/debug/v1/rooms/") else {
        return RoomControlRoute::Other;
    };
    let Some(raw) = rest.strip_suffix("/control") else {
        return RoomControlRoute::Other;
    };
    if raw.is_empty() || raw.contains('/') {
        return RoomControlRoute::Other;
    }
    if query.is_some() || raw.len() != 32 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return RoomControlRoute::InvalidId;
    }
    let Ok(hi) = u64::from_str_radix(&raw[..16], 16) else {
        return RoomControlRoute::InvalidId;
    };
    let Ok(lo) = u64::from_str_radix(&raw[16..], 16) else {
        return RoomControlRoute::InvalidId;
    };
    RoomControlRoute::Valid([hi, lo])
}

fn parse_control_command(body: &[u8]) -> Option<RoomControlCommand> {
    let parsed: ControlRequest = serde_json::from_slice(body).ok()?;
    match (parsed.action.as_str(), parsed.steps) {
        ("pause", None) => Some(RoomControlCommand::Pause),
        ("resume", None) => Some(RoomControlCommand::Resume),
        ("step", None) => Some(RoomControlCommand::Step(1)),
        ("step", Some(steps)) if (1..=MAX_DEBUG_STEP_BUDGET).contains(&steps) => {
            Some(RoomControlCommand::Step(steps))
        }
        _ => None,
    }
}

fn parse_geometry_region(query: &str) -> Option<([f64; 3], f64)> {
    if query.len() > MAX_REGION_QUERY_BYTES {
        return None;
    }
    let (mut center, mut half_extent) = (None, None);
    for parameter in query.split('&') {
        match parameter.split_once('=')? {
            ("center", value) if center.is_none() => center = Some(value),
            ("half_extent", value) if half_extent.is_none() => {
                half_extent = Some(value.parse().ok()?)
            }
            _ => return None,
        }
    }
    let mut axes = center?.split(',');
    let center = [
        axes.next()?.parse().ok()?,
        axes.next()?.parse().ok()?,
        axes.next()?.parse().ok()?,
    ];
    if axes.next().is_some() {
        return None;
    }
    Some((center, half_extent?))
}

fn parse_vec3_param(value: &str) -> Option<[f64; 3]> {
    let mut axes = value.split(',');
    let vec = [
        axes.next()?.parse().ok()?,
        axes.next()?.parse().ok()?,
        axes.next()?.parse().ok()?,
    ];
    axes.next().is_none().then_some(vec)
}

fn parse_mask_param(value: &str) -> Option<u16> {
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16).ok()
    } else {
        value.parse().ok()
    }
}

type ParsedCompareQuery = ([f64; 3], [f64; 3], f64, Option<u16>, f32, f32);

fn parse_collision_compare(query: &str) -> Option<ParsedCompareQuery> {
    if query.len() > MAX_COMPARE_QUERY_BYTES {
        return None;
    }
    let (mut origin, mut direction, mut length, mut mask, mut radius, mut top) =
        (None, None, None, None, None, None);
    for parameter in query.split('&') {
        match parameter.split_once('=')? {
            ("origin", value) if origin.is_none() => origin = Some(parse_vec3_param(value)?),
            ("direction", value) if direction.is_none() => {
                direction = Some(parse_vec3_param(value)?)
            }
            ("length", value) if length.is_none() => length = Some(value.parse().ok()?),
            ("mask", value) if mask.is_none() => mask = Some(parse_mask_param(value)?),
            ("radius", value) if radius.is_none() => radius = Some(value.parse().ok()?),
            ("top", value) if top.is_none() => top = Some(value.parse().ok()?),
            _ => return None,
        }
    }
    Some((
        origin?,
        direction?,
        length?,
        mask,
        radius.unwrap_or(0.5),
        top.unwrap_or(1.0),
    ))
}

fn parse_headers(headers: &[httparse::Header<'_>], endpoint: &Endpoint) -> Option<ParsedHeaders> {
    let mut host_seen = false;
    let mut origin_seen = false;
    let mut cross_site_fetch = false;
    let mut content_length = None;
    let mut content_type_seen = false;
    let mut content_type_json = false;
    for header in headers {
        if header.name.eq_ignore_ascii_case("host") {
            if host_seen || header.value != endpoint.host.as_bytes() {
                return None;
            }
            host_seen = true;
        } else if header.name.eq_ignore_ascii_case("origin") {
            if origin_seen || header.value != endpoint.origin.as_bytes() {
                return None;
            }
            origin_seen = true;
        } else if header.name.eq_ignore_ascii_case("sec-fetch-site") {
            let val = std::str::from_utf8(header.value).ok()?.trim();
            if !val.eq_ignore_ascii_case("same-origin") && !val.eq_ignore_ascii_case("none") {
                cross_site_fetch = true;
            }
        } else if header.name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some() {
                return None;
            }
            let raw = std::str::from_utf8(header.value).ok()?;
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            content_length = Some(raw.parse::<usize>().ok()?);
        } else if header.name.eq_ignore_ascii_case("content-type") {
            if content_type_seen {
                return None;
            }
            content_type_seen = true;
            if let Ok(raw) = std::str::from_utf8(header.value) {
                let normalized = raw.trim().to_ascii_lowercase();
                content_type_json = matches!(
                    normalized.as_str(),
                    "application/json"
                        | "application/json; charset=utf-8"
                        | "application/json;charset=utf-8"
                );
            }
        } else if header.name.eq_ignore_ascii_case("transfer-encoding") {
            return None;
        }
    }
    if !host_seen {
        return None;
    }
    Some(ParsedHeaders {
        origin_seen,
        cross_site_fetch,
        content_length,
        content_type_seen,
        content_type_json,
    })
}

fn error_response(socket: &mut PeerStream, status: &str) -> io::Result<()> {
    let allow = if status == "405 Method Not Allowed" {
        Some("GET")
    } else {
        None
    };
    error_response_allow(socket, status, allow)
}

fn error_response_allow(
    socket: &mut PeerStream,
    status: &str,
    allow: Option<&str>,
) -> io::Result<()> {
    respond_with_allow(
        socket,
        status,
        "text/plain; charset=utf-8",
        status.as_bytes(),
        allow,
    )
}

fn respond(
    socket: &mut PeerStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    respond_with_allow(socket, status, content_type, body, None)
}

fn respond_with_allow(
    socket: &mut PeerStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    allow: Option<&str>,
) -> io::Result<()> {
    let allow = match allow {
        Some("POST") => "Allow: POST\r\n",
        Some("GET") => "Allow: GET\r\n",
        _ => "",
    };
    write!(
        socket,
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         Referrer-Policy: no-referrer\r\n\
         {allow}\
         Connection: close\r\n\r\n",
        body.len(),
    )?;
    socket.write_all(body)
}

mod control;

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;

    struct StubGeometry;
    impl InspectorGeometry for StubGeometry {
        fn initial_view_json(&self) -> io::Result<Vec<u8>> {
            Ok(br#"{"ok":true}"#.to_vec())
        }
        fn region_view_json(
            &self,
            _center: [f64; 3],
            _half_extent: f64,
        ) -> Option<io::Result<Vec<u8>>> {
            Some(Ok(br#"{"region":true}"#.to_vec()))
        }
        fn collision_compare_json(
            &self,
            _origin: [f64; 3],
            _direction: [f64; 3],
            _length: f64,
            _mask: Option<u16>,
            _radius: f32,
            _top: f32,
        ) -> Option<io::Result<Vec<u8>>> {
            Some(Ok(br#"{"compare":true}"#.to_vec()))
        }
    }

    #[test]
    fn standalone_inspector_serves_loopback_assets_and_state() {
        let mut http = DebugHttp::bind(0, StubGeometry, || Ok(serde_json::json!({"tick": 1})))
            .expect("bind inspector");
        let addr = http.addr();
        let mut stream = TcpStream::connect(addr).expect("connect");
        write!(
            stream,
            "GET /api/debug/v1/state HTTP/1.1\r\nHost: {addr}\r\n\r\n"
        )
        .expect("write");
        let mut resp = String::new();
        stream.read_to_string(&mut resp).expect("read");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
        assert!(resp.contains(r#"{"tick":1}"#), "{resp}");
        http.stop().expect("stop");
    }
}
