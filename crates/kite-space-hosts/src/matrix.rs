use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Supported AI coding hosts for KiteSpace delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostKind {
    ClaudeCode,
    Cursor,
    Codex,
    ChatGpt,
    OpenCode,
    Antigravity,
    Zed,
}

impl HostKind {
    pub const ALL: &'static [HostKind] = &[
        Self::ClaudeCode,
        Self::Cursor,
        Self::Codex,
        Self::ChatGpt,
        Self::OpenCode,
        Self::Antigravity,
        Self::Zed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Cursor => "cursor",
            Self::Codex => "codex",
            Self::ChatGpt => "chatgpt",
            Self::OpenCode => "opencode",
            Self::Antigravity => "antigravity",
            Self::Zed => "zed",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Cursor => "Cursor",
            Self::Codex => "Codex CLI",
            Self::ChatGpt => "ChatGPT Desktop",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Antigravity",
            Self::Zed => "Zed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claude_code" | "claudecode" => Some(Self::ClaudeCode),
            "cursor" => Some(Self::Cursor),
            "codex" | "codex-cli" => Some(Self::Codex),
            "chatgpt" | "chat-gpt" | "chatgpt-desktop" => Some(Self::ChatGpt),
            "opencode" | "open-code" => Some(Self::OpenCode),
            "antigravity" | "agy" => Some(Self::Antigravity),
            "zed" => Some(Self::Zed),
            _ => None,
        }
    }

    pub fn default_tier(self) -> DeliveryTier {
        match self {
            Self::ClaudeCode => DeliveryTier::NativeWorktreeHook,
            Self::Cursor | Self::Codex | Self::OpenCode => DeliveryTier::ConfigAndHooks,
            Self::ChatGpt | Self::Antigravity | Self::Zed => DeliveryTier::CompactMcp,
        }
    }
}

/// Optimal delivery tier balancing turn-0 token overhead and isolation fidelity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryTier {
    /// Tier 1: native worktree lifecycle hooks (~0 turn-0 tokens).
    NativeWorktreeHook,
    /// Tier 2: config files + lifecycle hooks (~0-80 turn-0 tokens).
    ConfigAndHooks,
    /// Tier 3: compact stdio/HTTP MCP tool surface (~220 turn-0 tokens).
    CompactMcp,
}

impl DeliveryTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NativeWorktreeHook => "tier-1:native-hook",
            Self::ConfigAndHooks => "tier-2:config+hooks",
            Self::CompactMcp => "tier-3:compact-mcp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NativeWorktreeHook => "Tier 1 (Native Hook)",
            Self::ConfigAndHooks => "Tier 2 (Config+Hooks)",
            Self::CompactMcp => "Tier 3 (Compact MCP)",
        }
    }
}

/// Setup mode controlling whether hooks, MCP, both, or host-optimal wiring is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SetupMode {
    #[default]
    Optimal,
    Hooks,
    Mcp,
    Full,
}

impl SetupMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Optimal => "optimal",
            Self::Hooks => "hooks",
            Self::Mcp => "mcp",
            Self::Full => "full",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "optimal" | "auto" => Some(Self::Optimal),
            "hooks" | "hook" => Some(Self::Hooks),
            "mcp" => Some(Self::Mcp),
            "full" | "all" => Some(Self::Full),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostMatrixEntry {
    pub host: HostKind,
    pub display_name: String,
    pub detected: bool,
    pub config_path: Option<String>,
    pub hooks_wired: bool,
    pub mcp_wired: bool,
    pub tier: DeliveryTier,
    pub estimated_turn0_tokens: usize,
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostMatrixReport {
    pub home_dir: String,
    pub repo_root: Option<String>,
    pub entries: Vec<HostMatrixEntry>,
    pub detected_count: usize,
    pub wired_count: usize,
    pub total_estimated_turn0_tokens: usize,
}

pub(crate) fn zed_settings_path(home_dir: &Path) -> PathBuf {
    let xdg = home_dir.join(".config").join("zed").join("settings.json");
    if xdg.exists() {
        return xdg;
    }
    let win = home_dir
        .join("AppData")
        .join("Roaming")
        .join("Zed")
        .join("settings.json");
    if win.exists() {
        return win;
    }
    xdg
}

fn read_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn json_has_kite_space_in_key(path: &Path, key: &str) -> bool {
    let Some(raw) = read_text(path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    val.get(key)
        .map(|sub| sub.to_string().contains("kite-space"))
        .unwrap_or(false)
}

fn text_contains_kite_space(path: &Path) -> bool {
    read_text(path)
        .map(|s| s.contains("kite-space"))
        .unwrap_or(false)
}

fn toml_has_mcp_kite_space(path: &Path) -> bool {
    let Some(raw) = read_text(path) else {
        return false;
    };
    let Ok(val) = toml::from_str::<toml::Value>(&raw) else {
        return false;
    };
    val.get("mcp_servers")
        .and_then(|t| t.as_table())
        .map(|t| t.contains_key("kite-space"))
        .unwrap_or(false)
}

fn detect_entry(host: HostKind, home_dir: &Path, repo_root: Option<&Path>) -> HostMatrixEntry {
    let (detected, config_path, hooks_wired, mcp_wired, base_tokens, rationale) = match host {
        HostKind::ClaudeCode => {
            let dir = home_dir.join(".claude");
            let settings = dir.join("settings.json");
            let detected = dir.is_dir() || settings.is_file();
            let hooks = json_has_kite_space_in_key(&settings, "hooks");
            let mcp = json_has_kite_space_in_key(&settings, "mcpServers");
            (
                detected,
                Some(settings),
                hooks,
                mcp,
                0usize,
                "Native WorktreeCreate/WorktreeRemove/SubagentStart/PostToolUse hooks (~0 turn-0 tokens).",
            )
        }
        HostKind::Cursor => {
            let home_cursor = home_dir.join(".cursor");
            let repo_cursor = repo_root.map(|r| r.join(".cursor"));
            let detected = home_cursor.is_dir()
                || repo_cursor.as_ref().is_some_and(|p| p.is_dir());
            let config = repo_cursor
                .as_ref()
                .map(|p| p.join("worktrees.json"))
                .unwrap_or_else(|| home_cursor.join("worktrees.json"));
            let hooks = repo_cursor.as_ref().is_some_and(|p| {
                text_contains_kite_space(&p.join("worktrees.json"))
                    || text_contains_kite_space(&p.join("hooks.json"))
            }) || text_contains_kite_space(&home_cursor.join("hooks.json"));
            let mcp = repo_cursor
                .as_ref()
                .is_some_and(|p| json_has_kite_space_in_key(&p.join("mcp.json"), "mcpServers"))
                || json_has_kite_space_in_key(&home_cursor.join("mcp.json"), "mcpServers");
            (
                detected,
                Some(config),
                hooks,
                mcp,
                40usize,
                "Repo worktrees.json + lifecycle hooks keep context compact (~40 turn-0 tokens).",
            )
        }
        HostKind::Codex => {
            let dir = home_dir.join(".codex");
            let config = dir.join("config.toml");
            let hooks_path = dir.join("hooks.json");
            let detected = dir.is_dir() || config.is_file();
            let hooks = text_contains_kite_space(&hooks_path);
            let mcp = toml_has_mcp_kite_space(&config);
            (
                detected,
                Some(config),
                hooks,
                mcp,
                60usize,
                "TOML config + hooks.json provide structured lifecycle and peer coordination.",
            )
        }
        HostKind::ChatGpt => {
            let manifest = home_dir.join(".kite-space").join("chatgpt-mcp-config.json");
            let dir = home_dir.join(".chatgpt");
            let detected = dir.is_dir() || manifest.is_file();
            let mcp = text_contains_kite_space(&manifest);
            (
                detected,
                Some(manifest),
                false,
                mcp,
                220usize,
                "Portable stdio/HTTP MCP manifest for ChatGPT Desktop (~220 turn-0 tokens).",
            )
        }
        HostKind::OpenCode => {
            let home_cfg = home_dir.join(".config").join("opencode");
            let repo_dir = repo_root.map(|r| r.join(".opencode"));
            let plugin = repo_dir
                .as_ref()
                .map(|p| p.join("plugins").join("kite-space.ts"));
            let detected = home_cfg.is_dir() || repo_dir.as_ref().is_some_and(|p| p.is_dir());
            let hooks = plugin.as_ref().is_some_and(|p| p.is_file());
            let config = plugin.unwrap_or_else(|| home_cfg.join("plugins").join("kite-space.ts"));
            (
                detected,
                Some(config),
                hooks,
                false,
                40usize,
                "TypeScript plugin hooks inject radar and overlap advisories on demand.",
            )
        }
        HostKind::Antigravity => {
            let dir = home_dir.join(".gemini").join("antigravity-cli");
            let alt = home_dir.join(".gemini").join("antigravity");
            let config = dir.join("mcp_config.json");
            let detected = dir.is_dir() || alt.is_dir() || config.is_file();
            let mcp = json_has_kite_space_in_key(&config, "mcpServers");
            (
                detected,
                Some(config),
                false,
                mcp,
                220usize,
                "Compact MCP config preserving unrelated mcpServers (~220 turn-0 tokens).",
            )
        }
        HostKind::Zed => {
            let config = zed_settings_path(home_dir);
            let detected = config.parent().is_some_and(|p| p.is_dir()) || config.is_file();
            let mcp = json_has_kite_space_in_key(&config, "context_servers");
            (
                detected,
                Some(config),
                false,
                mcp,
                220usize,
                "Zed context_servers MCP entry for isolated workspaces (~220 turn-0 tokens).",
            )
        }
    };

    let estimated_turn0_tokens = if mcp_wired { 220 } else { base_tokens };

    HostMatrixEntry {
        host,
        display_name: host.display_name().to_string(),
        detected,
        config_path: config_path.map(|p| p.to_string_lossy().to_string()),
        hooks_wired,
        mcp_wired,
        tier: host.default_tier(),
        estimated_turn0_tokens,
        rationale: rationale.to_string(),
    }
}

/// Detects installed host config paths and KiteSpace wiring strictly under `home_dir` / `repo_root`.
pub fn detect_host_matrix(home_dir: &Path, repo_root: Option<&Path>) -> HostMatrixReport {
    let entries: Vec<HostMatrixEntry> = HostKind::ALL
        .iter()
        .map(|host| detect_entry(*host, home_dir, repo_root))
        .collect();
    let detected_count = entries.iter().filter(|e| e.detected).count();
    let wired_count = entries
        .iter()
        .filter(|e| e.hooks_wired || e.mcp_wired)
        .count();
    let total_estimated_turn0_tokens = entries
        .iter()
        .filter(|e| e.hooks_wired || e.mcp_wired)
        .map(|e| e.estimated_turn0_tokens)
        .sum();

    HostMatrixReport {
        home_dir: home_dir.to_string_lossy().to_string(),
        repo_root: repo_root.map(|p| p.to_string_lossy().to_string()),
        entries,
        detected_count,
        wired_count,
        total_estimated_turn0_tokens,
    }
}

/// Formats a crisp aligned CLI table summarizing the host delivery matrix.
pub fn format_matrix_table(report: &HostMatrixReport) -> String {
    let mut lines = Vec::with_capacity(report.entries.len() + 4);
    lines.push(format!(
        "{:<16} {:<9} {:<22} {:<6} {:<5} {:<8} {}",
        "HOST", "DETECTED", "TIER", "HOOKS", "MCP", "TOKENS", "RATIONALE"
    ));
    lines.push("-".repeat(108));
    for e in &report.entries {
        let detected = if e.detected { "yes" } else { "no" };
        let hooks = if e.hooks_wired { "yes" } else { "no" };
        let mcp = if e.mcp_wired { "yes" } else { "no" };
        lines.push(format!(
            "{:<16} {:<9} {:<22} {:<6} {:<5} {:<8} {}",
            e.display_name,
            detected,
            e.tier.label(),
            hooks,
            mcp,
            format!("~{}", e.estimated_turn0_tokens),
            e.rationale
        ));
    }
    lines.push(format!(
        "\nDetected: {}/{} | Wired: {} | Wired turn-0 budget: ~{} tokens",
        report.detected_count,
        report.entries.len(),
        report.wired_count,
        report.total_estimated_turn0_tokens
    ));
    lines.join("\n")
}
