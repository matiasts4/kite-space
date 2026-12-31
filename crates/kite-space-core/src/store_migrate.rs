use crate::error::Result;
use rusqlite::{Connection, TransactionBehavior};

const MIGRATE_V1_TO_V2_SQL: &str = r#"
CREATE TABLE transactions_v2 (
    tx_id TEXT PRIMARY KEY,
    slot_id TEXT REFERENCES slots(slot_id),
    slug TEXT,
    slot_index INTEGER,
    parent_tx_id TEXT,
    agent_id TEXT NOT NULL,
    role TEXT,
    intent TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    target_ref TEXT NOT NULL,
    strategy TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('active', 'verifying', 'landing', 'parked', 'landed', 'aborted', 'stale')),
    touched_files_json TEXT NOT NULL DEFAULT '[]',
    public_deltas_json TEXT NOT NULL DEFAULT '[]',
    evidence_json TEXT NOT NULL DEFAULT '[]',
    landed_sha TEXT,
    heartbeat_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
INSERT INTO transactions_v2 (
    tx_id, slot_id, slug, slot_index, parent_tx_id, agent_id, role, intent,
    base_sha, target_ref, strategy, state, touched_files_json, public_deltas_json,
    evidence_json, landed_sha, heartbeat_at, created_at, updated_at
)
SELECT
    tx_id, slot_id, NULL, NULL, NULL, agent_id, role, intent,
    base_sha, target_ref, strategy, state, touched_files_json, public_deltas_json,
    evidence_json, landed_sha, heartbeat_at, created_at, updated_at
FROM transactions;
DROP TABLE transactions;
ALTER TABLE transactions_v2 RENAME TO transactions;
CREATE INDEX IF NOT EXISTS idx_tx_state ON transactions(state);
CREATE INDEX IF NOT EXISTS idx_tx_slug ON transactions(slug);
"#;

pub(crate) fn migrate_if_needed(conn: &mut Connection) -> Result<()> {
    let has_tx_table: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'transactions'",
            [],
            |r| r.get::<_, i64>(0),
        )?
        > 0;
    if !has_tx_table {
        return Ok(());
    }
    let table_sql: String = conn.query_row(
        "SELECT COALESCE(sql, '') FROM sqlite_master WHERE type = 'table' AND name = 'transactions'",
        [],
        |r| r.get(0),
    )?;
    let mut cols = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(transactions)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        for r in rows {
            cols.push(r?);
        }
    }
    let needs_v2 = !cols.iter().any(|c| c == "slug")
        || !cols.iter().any(|c| c == "slot_index")
        || !cols.iter().any(|c| c == "parent_tx_id")
        || !table_sql.contains("'parked'");
    if !needs_v2 {
        return Ok(());
    }

    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(MIGRATE_V1_TO_V2_SQL)?;
    tx.commit()?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

pub fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "tx".to_string()
    } else {
        out
    }
}
