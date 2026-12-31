use crate::protocol::{McpHandler, McpServerConfig, JSONRPC_FORBIDDEN};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Maximum accepted HTTP request body size (1 MiB).
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(5);

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Configuration for the opt-in localhost Streamable HTTP MCP server.
#[derive(Debug, Clone)]
pub struct HttpServerConfig {
    pub bind_addr: String,
    pub bearer_token: String,
    pub mcp: McpServerConfig,
}

/// Handle for a background HTTP server spawned by [`spawn_http_server`].
pub struct HttpServerHandle {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl HttpServerHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Signals the listener loop to stop and waits for the thread to exit.
    pub fn shutdown(mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(200));
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for HttpServerHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

/// Generates a 64-character hex ephemeral bearer token using SHA-256 over
/// timestamp, PID, thread hash, and a monotonic counter.
pub fn generate_ephemeral_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tid = format!("{:?}", thread::current().id());

    let mut hasher = Sha256::new();
    hasher.update(nanos.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(tid.as_bytes());
    hex::encode(hasher.finalize())
}

/// Constant-time byte comparison to prevent bearer-token timing side channels.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff: u8 = (a.len() != b.len()) as u8;
    for i in 0..max_len {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        diff |= x ^ y;
    }
    diff == 0
}

/// Validates and binds a loopback-only HTTP listener enforcing fail-closed defaults.
fn bind_validated_listener(config: &HttpServerConfig) -> io::Result<TcpListener> {
    let addr = resolve_loopback_addr(&config.bind_addr)?;
    if config.bearer_token.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "HTTP MCP server requires a non-empty bearer_token",
        ));
    }
    match &config.mcp.allowed_repos {
        Some(list) if !list.is_empty() => {}
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "HTTP MCP server requires non-empty allowed_repos (fail-closed)",
            ));
        }
    }
    TcpListener::bind(addr)
}

/// Starts the HTTP MCP server on a background thread and returns a controllable handle.
pub fn spawn_http_server(config: HttpServerConfig) -> io::Result<HttpServerHandle> {
    let listener = bind_validated_listener(&config)?;
    let local_addr = listener.local_addr()?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_clone = Arc::clone(&shutdown);

    let join = thread::spawn(move || {
        let _ = serve_listener(listener, config, shutdown_clone);
    });

    Ok(HttpServerHandle {
        local_addr,
        shutdown,
        join: Some(join),
    })
}

/// Runs the HTTP MCP server on the calling thread until `shutdown` is set to `true`.
pub fn run_http_server(config: HttpServerConfig, shutdown: Arc<AtomicBool>) -> io::Result<()> {
    let listener = bind_validated_listener(&config)?;
    serve_listener(listener, config, shutdown)
}

fn serve_listener(
    listener: TcpListener,
    config: HttpServerConfig,
    shutdown: Arc<AtomicBool>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let handler = Arc::new(McpHandler::new(config.mcp));
    let expected_token = Arc::new(config.bearer_token);

    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let h = Arc::clone(&handler);
                let tok = Arc::clone(&expected_token);
                let _ = thread::spawn(move || {
                    let _ = handle_connection(stream, &h, &tok);
                });
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn handle_connection(
    stream: TcpStream,
    handler: &McpHandler,
    expected_token: &str,
) -> io::Result<()> {
    stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT))?;

    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let result = dispatch_http_request(&mut reader, &mut writer, handler, expected_token);
    // Avoid Windows TCP RST (WSAECONNRESET 10054) when replying early (e.g. 401/403)
    // before reading the request body: signal write-EOF and discard bounded unread input.
    let _ = writer.flush();
    let _ = writer.shutdown(Shutdown::Write);
    let _ = drain_unread(&mut reader, 64 * 1024);
    result
}

fn drain_unread<R: Read>(reader: &mut R, limit: usize) -> io::Result<()> {
    let mut remaining = limit;
    let mut buf = [0u8; 4096];
    while remaining > 0 {
        let to_read = remaining.min(buf.len());
        match reader.read(&mut buf[..to_read]) {
            Ok(0) => break,
            Ok(n) => remaining -= n,
            Err(_) => break,
        }
    }
    Ok(())
}

fn dispatch_http_request(
    reader: &mut BufReader<TcpStream>,
    writer: &mut TcpStream,
    handler: &McpHandler,
    expected_token: &str,
) -> io::Result<()> {

    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    if request_line.len() > MAX_HEADER_BYTES {
        return write_http_json(writer, 400, "Bad Request", r#"{"error":"request line too long"}"#);
    }

    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return write_http_json(writer, 400, "Bad Request", r#"{"error":"malformed request line"}"#);
    }
    let method = parts[0];
    let path = parts[1];

    let mut host: Option<String> = None;
    let mut authorization: Option<String> = None;
    let mut content_length: usize = 0;
    let mut total_header_bytes: usize = request_line.len();
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        total_header_bytes += n;
        if total_header_bytes > MAX_HEADER_BYTES {
            return write_http_json(writer, 431, "Request Header Fields Too Large", r#"{"error":"headers too large"}"#);
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let val = value.trim();
            match key.as_str() {
                "host" => host = Some(val.to_string()),
                "authorization" => authorization = Some(val.to_string()),
                "content-length" => {
                    content_length = match val.parse::<usize>() {
                        Ok(len) => len,
                        Err(_) => {
                            return write_http_json(writer, 400, "Bad Request", r#"{"error":"invalid content-length"}"#);
                        }
                    };
                }
                _ => {}
            }
        }
    }

    // DNS rebinding guard: Host header must strictly match loopback.
    match host.as_deref() {
        Some(h) if is_loopback_host_header(h) => {}
        _ => {
            return write_http_json(
                writer,
                403,
                "Forbidden",
                r#"{"error":"forbidden host header"}"#,
            );
        }
    }

    // Health endpoint reveals no token or filesystem path.
    if method == "GET" && path == "/health" {
        return write_http_json(writer, 200, "OK", r#"{"ok":true}"#);
    }

    if path != "/mcp" {
        return write_http_json(writer, 404, "Not Found", r#"{"error":"not found"}"#);
    }

    if method != "POST" {
        return write_http_json(writer, 405, "Method Not Allowed", r#"{"error":"method not allowed"}"#);
    }

    // Bearer token check (constant-time).
    let provided = authorization
        .as_deref()
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .unwrap_or("");
    if !constant_time_eq(provided.as_bytes(), expected_token.as_bytes()) {
        return write_http_json(
            writer,
            401,
            "Unauthorized",
            r#"{"error":"unauthorized"}"#,
        );
    }

    if content_length > MAX_BODY_BYTES {
        return write_http_json(
            writer,
            413,
            "Payload Too Large",
            r#"{"error":"request body exceeds 1 MiB limit"}"#,
        );
    }

    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;
    let body_text = match String::from_utf8(body) {
        Ok(s) => s,
        Err(_) => {
            return write_http_json(writer, 400, "Bad Request", r#"{"error":"invalid UTF-8 body"}"#);
        }
    };

    match handler.handle_raw(&body_text) {
        None => write_http_empty(writer, 202, "Accepted"),
        Some(resp) => {
            let err_code = resp
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(|c| c.as_i64());
            let encoded = serde_json::to_string(&resp).map_err(io::Error::other)?;
            if err_code == Some(JSONRPC_FORBIDDEN) {
                write_http_json(writer, 403, "Forbidden", &encoded)
            } else {
                write_http_json(writer, 200, "OK", &encoded)
            }
        }
    }
}

fn resolve_loopback_addr(bind_addr: &str) -> io::Result<SocketAddr> {
    let trimmed = bind_addr.trim();
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        if !addr.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing non-loopback bind_addr: {trimmed}"),
            ));
        }
        return Ok(addr);
    }

    let addrs: Vec<SocketAddr> = trimmed
        .to_socket_addrs()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid bind_addr '{trimmed}': {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("bind_addr resolved to no addresses: {trimmed}"),
        ));
    }
    for addr in &addrs {
        if !addr.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing non-loopback bind_addr: {trimmed}"),
            ));
        }
    }
    Ok(addrs[0])
}

fn is_loopback_host_header(raw: &str) -> bool {
    let host_only = if let Some(rest) = raw.strip_prefix('[') {
        match rest.split_once(']') {
            Some((addr, suffix)) => {
                if !suffix.is_empty() && !suffix.starts_with(':') {
                    return false;
                }
                addr
            }
            None => return false,
        }
    } else if let Some((h, _port)) = raw.rsplit_once(':') {
        // Avoid mis-parsing bare IPv6 without brackets.
        if h.contains(':') {
            raw
        } else {
            h
        }
    } else {
        raw
    };

    if host_only.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match host_only.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => false,
    }
}

fn write_http_json<W: Write>(
    writer: &mut W,
    status: u16,
    reason: &str,
    body: &str,
) -> io::Result<()> {
    write!(
        writer,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    writer.flush()
}

fn write_http_empty<W: Write>(writer: &mut W, status: u16, reason: &str) -> io::Result<()> {
    write!(
        writer,
        "HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    writer.flush()
}
