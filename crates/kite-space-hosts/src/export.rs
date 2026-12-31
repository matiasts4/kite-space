use crate::matrix::HostKind;
use crate::setup::{claude_hooks_value, opencode_plugin_source};
use kite_space_core::error::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginExportReport {
    pub host: HostKind,
    pub out_dir: String,
    pub files: Vec<String>,
}

fn kite_space_skill_md() -> &'static str {
    r#"---
name: kite-space
description: Isolated multi-agent workspace engine with transactional landing and Level 0 peer radar.
---

# KiteSpace Skill

Use KiteSpace to run parallel coding agents safely without stepping on each other's files:

- Begin an isolated workspace slot: `kite-space begin --agent <id> --intent "<summary>"`
- Check sibling peer activity (~250 tokens): `kite-space radar`
- Record touched paths and check overlaps: `kite-space sync --tx <tx_id>` and `kite-space check-overlap --tx <tx_id>`
- Land atomically onto an integration ref: `kite-space land --tx <tx_id>`
- Abort cleanly (preserves dirty slots unless `--discard-dirty`): `kite-space abort --tx <tx_id>`
"#
}

fn write_bundle_file(out_dir: &Path, rel: &str, content: &str, files: &mut Vec<String>) -> Result<()> {
    let dest = out_dir.join(rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&dest, content.as_bytes())?;
    files.push(rel.replace('\\', "/"));
    Ok(())
}

/// Exports a standalone, installable plugin bundle for `host` into `out_dir`.
pub fn export_plugin(host: HostKind, out_dir: &Path, binary: &str) -> Result<PluginExportReport> {
    let bin = if binary.trim().is_empty() {
        "kite-space"
    } else {
        binary.trim()
    };
    let mut files = Vec::new();

    match host {
        HostKind::ClaudeCode => {
            let plugin_json = json!({
                "name": "kite-space",
                "version": "0.1.0",
                "description": "Isolated multi-agent workspaces and peer overlap radar for Claude Code.",
                "hooks": "./hooks/hooks.json",
                "skills": "./skills/"
            });
            let marketplace_json = json!({
                "name": "kite-space-local",
                "owner": {
                    "name": "KiteSpace"
                },
                "plugins": [{
                    "name": "kite-space",
                    "source": "./",
                    "description": "KiteSpace worktree lifecycle hooks and skill."
                }]
            });
            let hooks_json = json!({
                "hooks": claude_hooks_value(bin)
            });

            write_bundle_file(
                out_dir,
                ".claude-plugin/plugin.json",
                &(serde_json::to_string_pretty(&plugin_json)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                ".claude-plugin/marketplace.json",
                &(serde_json::to_string_pretty(&marketplace_json)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                "hooks/hooks.json",
                &(serde_json::to_string_pretty(&hooks_json)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                "skills/kite-space/SKILL.md",
                kite_space_skill_md(),
                &mut files,
            )?;
        }
        HostKind::OpenCode => {
            write_bundle_file(
                out_dir,
                "plugins/kite-space.ts",
                &opencode_plugin_source(bin),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                "README.md",
                "# KiteSpace OpenCode Plugin\n\nCopy `plugins/kite-space.ts` into `<repo>/.opencode/plugins/`.\n",
                &mut files,
            )?;
        }
        HostKind::Cursor => {
            let worktrees = json!({
                "setup-worktree-unix": [format!("{bin} hook subagent-start --cwd .")],
                "setup-worktree-windows": [format!("{bin} hook subagent-start --cwd .")]
            });
            let hooks = json!({
                "version": 1,
                "hooks": {
                    "subagentStart": [{ "command": format!("{bin} hook subagent-start") }],
                    "afterFileEdit": [{ "command": format!("{bin} hook post-tool-use") }]
                }
            });
            let mcp = json!({
                "mcpServers": {
                    "kite-space": {
                        "command": bin,
                        "args": ["mcp"]
                    }
                }
            });
            write_bundle_file(
                out_dir,
                ".cursor/worktrees.json",
                &(serde_json::to_string_pretty(&worktrees)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                ".cursor/hooks.json",
                &(serde_json::to_string_pretty(&hooks)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                ".cursor/mcp.json",
                &(serde_json::to_string_pretty(&mcp)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                "skills/kite-space/SKILL.md",
                kite_space_skill_md(),
                &mut files,
            )?;
        }
        HostKind::Codex => {
            let toml_cfg = format!(
                "[mcp_servers.kite-space]\ncommand = \"{bin}\"\nargs = [\"mcp\"]\n"
            );
            let hooks = json!({
                "hooks": {
                    "SubagentStart": [{
                        "hooks": [{ "type": "command", "command": format!("{bin} hook subagent-start") }]
                    }],
                    "PostToolUse": [{
                        "hooks": [{ "type": "command", "command": format!("{bin} hook post-tool-use") }]
                    }]
                }
            });
            write_bundle_file(out_dir, "config.toml", &toml_cfg, &mut files)?;
            write_bundle_file(
                out_dir,
                "hooks.json",
                &(serde_json::to_string_pretty(&hooks)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                "skills/kite-space/SKILL.md",
                kite_space_skill_md(),
                &mut files,
            )?;
        }
        HostKind::Antigravity => {
            let mcp = json!({
                "mcpServers": {
                    "kite-space": {
                        "command": bin,
                        "args": ["mcp"]
                    }
                }
            });
            write_bundle_file(
                out_dir,
                "mcp_config.json",
                &(serde_json::to_string_pretty(&mcp)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                "skills/kite-space/SKILL.md",
                kite_space_skill_md(),
                &mut files,
            )?;
        }
        HostKind::ChatGpt => {
            let mcp = json!({
                "mcpServers": {
                    "kite-space": {
                        "transport": "stdio",
                        "command": bin,
                        "args": ["mcp"],
                        "description": "KiteSpace isolated multi-agent workspace engine"
                    }
                }
            });
            write_bundle_file(
                out_dir,
                "chatgpt-mcp-config.json",
                &(serde_json::to_string_pretty(&mcp)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                "README.md",
                "# KiteSpace ChatGPT Desktop MCP Bundle\n\nImport `chatgpt-mcp-config.json` into your MCP server settings.\n",
                &mut files,
            )?;
        }
        HostKind::Zed => {
            let settings = json!({
                "context_servers": {
                    "kite-space": {
                        "command": {
                            "path": bin,
                            "args": ["mcp"]
                        }
                    }
                }
            });
            write_bundle_file(
                out_dir,
                "settings.json",
                &(serde_json::to_string_pretty(&settings)? + "\n"),
                &mut files,
            )?;
            write_bundle_file(
                out_dir,
                "README.md",
                "# KiteSpace Zed Bundle\n\nMerge `context_servers.kite-space` from `settings.json` into your Zed settings.\n",
                &mut files,
            )?;
        }
    }

    Ok(PluginExportReport {
        host,
        out_dir: out_dir.to_string_lossy().to_string(),
        files,
    })
}
