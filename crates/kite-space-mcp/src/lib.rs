//! Compact stdio & opt-in localhost Streamable HTTP MCP server for KiteSpace.

pub mod http;
pub mod protocol;
pub mod stdio;

pub use http::{
    constant_time_eq, generate_ephemeral_token, run_http_server, spawn_http_server,
    HttpServerConfig, HttpServerHandle, MAX_BODY_BYTES,
};
pub use protocol::{
    McpHandler, McpServerConfig, ToolProfile, JSONRPC_FORBIDDEN, JSONRPC_INTERNAL_ERROR,
    JSONRPC_INVALID_PARAMS, JSONRPC_INVALID_REQUEST, JSONRPC_METHOD_NOT_FOUND,
    JSONRPC_PARSE_ERROR, PROTOCOL_VERSION,
};
pub use stdio::{serve_process_stdio, serve_stdio};
