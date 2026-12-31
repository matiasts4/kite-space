use kite_space_core::exec::hidden_command;
use kite_space_mcp::{
    constant_time_eq, generate_ephemeral_token, serve_stdio, spawn_http_server, HttpServerConfig,
    McpHandler, McpServerConfig, ToolProfile, JSONRPC_FORBIDDEN, PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use tempfile::TempDir;

fn init_temp_git_repo() -> TempDir {
    let dir = TempDir::new().expect("create temp dir");
    let root = dir.path();

    run_git(root, &["init", "-b", "main"]);
    run_git(root, &["config", "user.name", "Test Agent"]);
    run_git(root, &["config", "user.email", "test@example.com"]);
    fs::write(root.join("README.md"), "# Test Repo\n").expect("write readme");
    run_git(root, &["add", "."]);
    run_git(root, &["commit", "-m", "init"]);
    dir
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = hidden_command("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn extract_structured(resp: &Value) -> Value {
    resp["result"]["structuredContent"].clone()
}

fn send_http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    host: &str,
    auth: Option<&str>,
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect to http server");
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(tok) = auth {
        req.push_str(&format!("Authorization: {tok}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes()).expect("write request");
    stream.flush().expect("flush request");

    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let (head, resp_body) = raw.split_once("\r\n\r\n").expect("split http response");
    let status_line = head.lines().next().expect("status line");
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("parse status code");
    (status_code, resp_body.to_string())
}

#[test]
fn stdio_newline_full_lifecycle_and_resources() {
    let repo = init_temp_git_repo();
    let cfg = McpServerConfig::new(repo.path().to_path_buf())
        .with_allowed_repos(vec![repo.path().to_path_buf()]);

    // 1. Initialize + notification + ping + tools/list + space_begin
    let input = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "space_begin",
                "arguments": {
                    "agent_id": "agent-alpha",
                    "intent": "Add greeting module",
                    "role": "backend",
                    "target_ref": "refs/heads/kite-space/integration",
                    "deps": "none"
                }
            }
        }),
    ]
    .iter()
    .map(|v| serde_json::to_string(v).unwrap())
    .collect::<Vec<_>>()
    .join("\n");

    let mut output = Vec::new();
    serve_stdio(BufReader::new(input.as_bytes()), &mut output, cfg.clone())
        .expect("serve_stdio step 1");
    let lines: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    // Notification must produce NO response -> exactly 4 responses for ids 1,2,3,4
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[0]["result"]["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(lines[1]["id"], 2);
    assert_eq!(lines[1]["result"], json!({}));

    let tools = lines[2]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "space_begin",
            "space_status",
            "space_claim",
            "space_inspect",
            "space_verify",
            "space_land"
        ]
    );
    let schema_bytes = serde_json::to_string(tools).unwrap().len();
    assert!(
        schema_bytes < 3500,
        "core tool schemas should stay compact, got {schema_bytes} bytes"
    );

    let begin_data = extract_structured(&lines[3]);
    let tx_id = begin_data["tx"]["txId"].as_str().unwrap().to_string();
    let ws_path = begin_data["workspacePath"].as_str().unwrap().to_string();

    // Write a change inside the isolated workspace
    fs::write(Path::new(&ws_path).join("hello.txt"), "hello world\n").expect("write hello.txt");

    // 2. Claim -> Sync -> Status(radar) -> Resources -> Verify -> Land
    let step2 = [
        json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": {
                "name": "space_claim",
                "arguments": { "action": "claim", "tx_id": tx_id, "kind": "path", "target": "hello.txt", "mode": "write" }
            }
        }),
        json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": {
                "name": "space_status",
                "arguments": { "mode": "radar" }
            }
        }),
        json!({"jsonrpc": "2.0", "id": 7, "method": "resources/list"}),
        json!({"jsonrpc": "2.0", "id": 8, "method": "resources/templates/list"}),
        json!({"jsonrpc": "2.0", "id": 9, "method": "resources/read", "params": {"uri": "kitespace://radar"}}),
        json!({"jsonrpc": "2.0", "id": 10, "method": "resources/read", "params": {"uri": "kitespace://probe"}}),
        json!({"jsonrpc": "2.0", "id": 11, "method": "resources/read", "params": {"uri": format!("kitespace://tx/{tx_id}/summary")}}),
        json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": {
                "name": "space_verify",
                "arguments": { "tx_id": tx_id, "check": "unit", "exit_code": 0, "command": "cargo test" }
            }
        }),
        json!({
            "jsonrpc": "2.0", "id": 13, "method": "tools/call",
            "params": {
                "name": "space_land",
                "arguments": {
                    "action": "land",
                    "tx_id": tx_id,
                    "mode": "ref-commit",
                    "target_ref": "refs/heads/kite-space/integration",
                    "message": "feat: add hello.txt",
                    "require_evidence": true
                }
            }
        }),
    ]
    .iter()
    .map(|v| serde_json::to_string(v).unwrap())
    .collect::<Vec<_>>()
    .join("\n");

    let mut output2 = Vec::new();
    serve_stdio(BufReader::new(step2.as_bytes()), &mut output2, cfg).expect("serve_stdio step 2");
    let lines2: Vec<Value> = String::from_utf8(output2)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines2.len(), 9);

    // Check claim succeeded
    assert_eq!(lines2[0]["result"]["isError"], false);
    // Check radar lists agent-alpha
    let radar_text = extract_structured(&lines2[1])["compactText"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(radar_text.contains("agent-alpha"), "radar: {radar_text}");

    // Check resources/list & templates
    assert_eq!(lines2[2]["result"]["resources"].as_array().unwrap().len(), 2);
    assert_eq!(
        lines2[3]["result"]["resourceTemplates"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Check resource reads
    assert_eq!(lines2[4]["result"]["contents"][0]["mimeType"], "text/plain");
    assert_eq!(
        lines2[5]["result"]["contents"][0]["mimeType"],
        "application/json"
    );
    let probe_json: Value =
        serde_json::from_str(lines2[5]["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert!(probe_json.get("probe").is_some());
    assert!(probe_json.get("pool").is_some());
    let summary_text = lines2[6]["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(summary_text.contains("agent-alpha"));

    // Check verify + land
    assert_eq!(lines2[7]["result"]["isError"], false);
    let land = extract_structured(&lines2[8]);
    assert_eq!(land["landed"], true, "land outcome: {land}");
    let landed_sha = land["landedSha"].as_str().unwrap();
    let ref_sha = run_git(repo.path(), &["rev-parse", "refs/heads/kite-space/integration"]);
    assert_eq!(ref_sha, landed_sha);
    let show_file = run_git(repo.path(), &["show", "refs/heads/kite-space/integration:hello.txt"]);
    assert_eq!(show_file, "hello world");
}

#[test]
fn stdio_lsp_content_length_framing() {
    let repo = init_temp_git_repo();
    let cfg = McpServerConfig::new(repo.path().to_path_buf())
        .with_profile(ToolProfile::Full);

    let req = serde_json::to_string(&json!({"jsonrpc": "2.0", "id": 9, "method": "tools/list"}))
        .unwrap();
    let framed = format!("Content-Length: {}\r\n\r\n{}", req.len(), req);

    let mut output = Vec::new();
    serve_stdio(BufReader::new(framed.as_bytes()), &mut output, cfg).expect("serve lsp framing");
    let raw = String::from_utf8(output).unwrap();
    assert!(raw.starts_with("Content-Length: "));
    let (_, body) = raw.split_once("\r\n\r\n").expect("split LSP response");
    let resp: Value = serde_json::from_str(body).unwrap();
    assert_eq!(resp["id"], 9);
    assert_eq!(resp["result"]["tools"].as_array().unwrap().len(), 10);
}

#[test]
fn allowlist_blocks_unapproved_repo_and_traversal() {
    let allowed = init_temp_git_repo();
    let other = init_temp_git_repo();

    let cfg = McpServerConfig::new(allowed.path().to_path_buf())
        .with_allowed_repos(vec![allowed.path().to_path_buf()]);
    let handler = McpHandler::new(cfg);

    let bad_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "space_status",
            "arguments": {
                "mode": "probe",
                "repo": other.path().to_string_lossy()
            }
        }
    });
    let resp = handler.handle_value(bad_req).unwrap();
    assert_eq!(resp["error"]["code"], JSONRPC_FORBIDDEN);

    let traversal = allowed.path().join("..").join(other.path().file_name().unwrap());
    let trav_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "space_status",
            "arguments": {
                "mode": "probe",
                "repo": traversal.to_string_lossy()
            }
        }
    });
    let trav_resp = handler.handle_value(trav_req).unwrap();
    assert_eq!(trav_resp["error"]["code"], JSONRPC_FORBIDDEN);
}

#[test]
fn http_server_security_and_valid_probe() {
    let allowed = init_temp_git_repo();
    let other = init_temp_git_repo();
    let token = generate_ephemeral_token();
    assert_eq!(token.len(), 64);
    assert!(constant_time_eq(token.as_bytes(), token.as_bytes()));
    assert!(!constant_time_eq(token.as_bytes(), b"wrong"));

    // Refuse non-loopback bind address
    let bad_bind = spawn_http_server(HttpServerConfig {
        bind_addr: "0.0.0.0:0".to_string(),
        bearer_token: token.clone(),
        mcp: McpServerConfig::new(allowed.path().to_path_buf())
            .with_allowed_repos(vec![allowed.path().to_path_buf()]),
    });
    assert!(bad_bind.is_err());

    // Refuse empty bearer token
    let bad_tok = spawn_http_server(HttpServerConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        bearer_token: "   ".to_string(),
        mcp: McpServerConfig::new(allowed.path().to_path_buf())
            .with_allowed_repos(vec![allowed.path().to_path_buf()]),
    });
    assert!(bad_tok.is_err());

    // Refuse empty allowed_repos
    let bad_allow = spawn_http_server(HttpServerConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        bearer_token: token.clone(),
        mcp: McpServerConfig::new(allowed.path().to_path_buf()),
    });
    assert!(bad_allow.is_err());

    let handle = spawn_http_server(HttpServerConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        bearer_token: token.clone(),
        mcp: McpServerConfig::new(allowed.path().to_path_buf())
            .with_allowed_repos(vec![allowed.path().to_path_buf()]),
    })
    .expect("spawn http server");
    let addr = handle.local_addr();
    let host = format!("127.0.0.1:{}", addr.port());
    let bearer = format!("Bearer {token}");

    // GET /health -> 200 without leaking token or paths
    let (status, health_body) = send_http_request(addr, "GET", "/health", &host, None, "");
    assert_eq!(status, 200);
    assert_eq!(health_body, r#"{"ok":true}"#);

    let probe_body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "space_status",
            "arguments": { "mode": "probe" }
        }
    }))
    .unwrap();

    // Missing token -> 401
    let (status, _) = send_http_request(addr, "POST", "/mcp", &host, None, &probe_body);
    assert_eq!(status, 401);

    // Wrong token -> 401
    let (status, _) =
        send_http_request(addr, "POST", "/mcp", &host, Some("Bearer wrong-token"), &probe_body);
    assert_eq!(status, 401);

    // DNS rebinding Host header -> 403
    let (status, _) =
        send_http_request(addr, "POST", "/mcp", "evil.example:8080", Some(&bearer), &probe_body);
    assert_eq!(status, 403);

    // Non-allowlisted repo path -> 403
    let bad_repo_body = serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "space_status",
            "arguments": { "mode": "probe", "repo": other.path().to_string_lossy() }
        }
    }))
    .unwrap();
    let (status, resp_body) =
        send_http_request(addr, "POST", "/mcp", &host, Some(&bearer), &bad_repo_body);
    assert_eq!(status, 403);
    let err_json: Value = serde_json::from_str(&resp_body).unwrap();
    assert_eq!(err_json["error"]["code"], JSONRPC_FORBIDDEN);

    // Valid token + Host + allowlisted repo -> 200
    let (status, ok_body) =
        send_http_request(addr, "POST", "/mcp", &host, Some(&bearer), &probe_body);
    assert_eq!(status, 200);
    let ok_json: Value = serde_json::from_str(&ok_body).unwrap();
    assert_eq!(ok_json["result"]["isError"], false);
    assert!(extract_structured(&ok_json)["recommendedStrategy"].is_string());

    // Notification -> 202
    let notif = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    let (status, _) = send_http_request(addr, "POST", "/mcp", &host, Some(&bearer), notif);
    assert_eq!(status, 202);

    handle.shutdown();
}
