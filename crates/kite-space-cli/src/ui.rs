use crate::emit_ok;
use kite_space_core::error::{Result, SpaceError};
use kite_space_core::KiteSpaceEngine;
use serde_json::json;

pub(crate) fn cmd_ui(engine: &KiteSpaceEngine, args: &[String], json_mode: bool) -> Result<i32> {
    let mut once = false;
    for a in args {
        match a.as_str() {
            "--once" => once = true,
            other => {
                return Err(SpaceError::invalid(format!(
                    "unexpected flag '{other}' for ui"
                )))
            }
        }
    }

    let render_once = || -> Result<(serde_json::Value, String)> {
        let probe = engine.probe()?;
        let pool = engine.pool_status()?;
        let txs = engine.list_transactions(false)?;
        let radar = engine.radar(None, None, Some(250))?;

        let active_count = txs.iter().filter(|t| t.state.is_live()).count();
        let parked_count = txs
            .iter()
            .filter(|t| t.state == kite_space_core::types::TxState::Parked)
            .count();

        let mut lines = Vec::new();
        lines.push("\x1b[1mKiteSpace Dashboard\x1b[0m".to_string());
        lines.push(format!(
            "repo: {} | strategy: {} | os/fs: {}/{}",
            probe.repo_root,
            probe.recommended_strategy.as_str(),
            probe.os,
            probe.filesystem
        ));
        lines.push(format!(
            "pool: warm={} leased={} dirty={} broken={} | spaces: active={} parked={}",
            pool.warm, pool.leased, pool.dirty, pool.broken, active_count, parked_count
        ));
        lines.push(String::new());
        lines.push("\x1b[1mSpaces:\x1b[0m".to_string());
        if txs.is_empty() {
            lines.push("  (no active or parked spaces)".to_string());
        } else {
            for tx in &txs {
                lines.push(format!(
                    "  {:<14} {:<14} {:<8} touched={} {}",
                    tx.slug.as_deref().unwrap_or("-"),
                    tx.tx_id,
                    tx.state.as_str(),
                    tx.touched_files.len(),
                    tx.intent
                ));
            }
        }
        lines.push(String::new());
        lines.push("\x1b[1mRadar:\x1b[0m".to_string());
        if radar.compact_text.trim().is_empty() {
            lines.push("  (quiet)".to_string());
        } else {
            for rline in radar.compact_text.lines() {
                lines.push(format!("  {rline}"));
            }
        }

        let payload = json!({
            "probe": probe,
            "pool": pool,
            "spaces": txs,
            "radar": radar,
        });
        Ok((payload, lines.join("\n")))
    };

    if once || json_mode {
        let (payload, human) = render_once()?;
        return Ok(emit_ok("ui", json_mode, &payload, &human));
    }

    // Without --once in non-JSON mode, print a single snapshot instead of blocking stdin/TTY forever.
    let (payload, human) = render_once()?;
    Ok(emit_ok("ui", false, &payload, &human))
}
