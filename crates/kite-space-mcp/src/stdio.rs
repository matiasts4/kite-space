use crate::protocol::{McpHandler, McpServerConfig};
use std::io::{self, BufRead, Write};

const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    Newline,
    ContentLength,
}

/// Serves MCP JSON-RPC 2.0 over any buffered reader/writer pair.
///
/// Transparently accepts both newline-delimited JSON-RPC lines and LSP-style
/// `Content-Length: N\r\n\r\n` framed payloads.
pub fn serve_stdio<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    config: McpServerConfig,
) -> io::Result<()> {
    let handler = McpHandler::new(config);
    let mut line = String::new();

    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.trim().is_empty() {
            continue;
        }

        let (payload, framing) = if let Some(len) = parse_content_length_header(trimmed) {
            if len > MAX_FRAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Content-Length {len} exceeds limit {MAX_FRAME_BYTES}"),
                ));
            }
            // Drain any remaining headers until the blank line separator.
            loop {
                line.clear();
                let hbytes = reader.read_line(&mut line)?;
                if hbytes == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "unexpected EOF while reading LSP headers",
                    ));
                }
                if line.trim_end_matches(&['\r', '\n'][..]).is_empty() {
                    break;
                }
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body)?;
            let text = String::from_utf8(body).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("invalid UTF-8 frame: {e}"))
            })?;
            (text, Framing::ContentLength)
        } else {
            (trimmed.to_string(), Framing::Newline)
        };

        if let Some(resp) = handler.handle_raw(&payload) {
            let encoded = serde_json::to_string(&resp).map_err(io::Error::other)?;
            write_frame(&mut writer, &encoded, framing)?;
        }
    }

    Ok(())
}

/// Convenience wrapper binding `serve_stdio` to the current process stdin/stdout.
pub fn serve_process_stdio(config: McpServerConfig) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_stdio(stdin.lock(), stdout.lock(), config)
}

fn parse_content_length_header(line: &str) -> Option<usize> {
    let (name, value) = line.split_once(':')?;
    if !name.trim().eq_ignore_ascii_case("content-length") {
        return None;
    }
    value.trim().parse::<usize>().ok()
}

fn write_frame<W: Write>(writer: &mut W, body: &str, framing: Framing) -> io::Result<()> {
    match framing {
        Framing::Newline => {
            writer.write_all(body.as_bytes())?;
            writer.write_all(b"\n")?;
        }
        Framing::ContentLength => {
            write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
        }
    }
    writer.flush()
}
