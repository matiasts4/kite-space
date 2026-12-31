use crate::next_val;
use kite_space_core::error::{Result, SpaceError, EXIT_OK};
use kite_space_mcp::{
    generate_ephemeral_token, run_http_server, serve_process_stdio, HttpServerConfig,
    McpServerConfig, ToolProfile,
};
use std::path::{Path, PathBuf};

pub(crate) fn cmd_mcp(default_repo: &Path, args: &[String]) -> Result<i32> {
    let mut profile = ToolProfile::Core;
    let mut allowed_repos: Vec<PathBuf> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tools" => {
                let raw = next_val(args, i, "--tools")?;
                profile = ToolProfile::parse(&raw)
                    .ok_or_else(|| SpaceError::invalid(format!("invalid tool profile '{raw}'")))?;
                i += 2;
            }
            "--allow-repo" => {
                allowed_repos.push(PathBuf::from(next_val(args, i, "--allow-repo")?));
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for mcp"
                )))
            }
        }
    }

    let mut cfg = McpServerConfig::new(default_repo.to_path_buf()).with_profile(profile);
    if !allowed_repos.is_empty() {
        cfg = cfg.with_allowed_repos(allowed_repos);
    }

    serve_process_stdio(cfg).map_err(|e| SpaceError::invalid(format!("MCP stdio error: {e}")))?;
    Ok(EXIT_OK)
}

pub(crate) fn cmd_serve(default_repo: &Path, args: &[String]) -> Result<i32> {
    let mut http = false;
    let mut bind_addr = "127.0.0.1:7842".to_string();
    let mut token: Option<String> = None;
    let mut profile = ToolProfile::Core;
    let mut allowed_repos: Vec<PathBuf> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--http" => {
                http = true;
                i += 1;
            }
            "--bind" => {
                bind_addr = next_val(args, i, "--bind")?;
                i += 2;
            }
            "--token" => {
                token = Some(next_val(args, i, "--token")?);
                i += 2;
            }
            "--tools" => {
                let raw = next_val(args, i, "--tools")?;
                profile = ToolProfile::parse(&raw)
                    .ok_or_else(|| SpaceError::invalid(format!("invalid tool profile '{raw}'")))?;
                i += 2;
            }
            "--allow-repo" => {
                allowed_repos.push(PathBuf::from(next_val(args, i, "--allow-repo")?));
                i += 2;
            }
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for serve"
                )))
            }
        }
    }

    if !http {
        return Err(SpaceError::invalid("serve requires --http"));
    }
    if allowed_repos.is_empty() {
        return Err(SpaceError::invalid(
            "serve --http requires at least one --allow-repo <path>",
        ));
    }

    let (bearer_token, ephemeral) = match token {
        Some(t) if !t.trim().is_empty() => (t, false),
        _ => (generate_ephemeral_token(), true),
    };

    eprintln!("kite-space HTTP MCP listening on http://{bind_addr}/mcp");
    if ephemeral {
        eprintln!("kite-space ephemeral bearer token: {bearer_token}");
    }

    let mcp_cfg = McpServerConfig::new(default_repo.to_path_buf())
        .with_profile(profile)
        .with_allowed_repos(allowed_repos);
    let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    run_http_server(
        HttpServerConfig {
            bind_addr,
            bearer_token,
            mcp: mcp_cfg,
        },
        shutdown,
    )
    .map_err(|e| SpaceError::invalid(format!("HTTP MCP server error: {e}")))?;

    Ok(EXIT_OK)
}
