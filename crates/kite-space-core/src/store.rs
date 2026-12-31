use crate::error::{Result, SpaceError};
use crate::store_migrate::{migrate_if_needed, slugify};
use crate::types::{
    ClaimKind, ClaimMode, ClaimRecord, SlotRecord, SlotState, Strategy, TransactionRecord, TxState,
    VerificationEvidence, DB_SCHEMA_VERSION, SCHEMA_VERSION,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS slots (
    slot_id TEXT PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    strategy TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('warm', 'leased', 'dirty', 'broken')),
    base_sha TEXT,
    dep_fingerprint TEXT,
    sparse_hash TEXT,
    last_used_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS transactions (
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

CREATE TABLE IF NOT EXISTS claims (
    claim_id TEXT PRIMARY KEY,
    tx_id TEXT NOT NULL REFERENCES transactions(tx_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('path', 'glob', 'symbol')),
    target TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('write', 'read_dep', 'contract')),
    note TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER
);

CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    tx_id TEXT,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tx_state ON transactions(state);
CREATE INDEX IF NOT EXISTS idx_claims_tx ON claims(tx_id);
CREATE INDEX IF NOT EXISTS idx_claims_target ON claims(target);
"#;

const TX_SELECT_COLS: &str = "t.tx_id, t.slot_id, s.path, t.slug, t.slot_index, t.parent_tx_id, \
    t.agent_id, t.role, t.intent, t.base_sha, t.target_ref, t.strategy, t.state, \
    t.touched_files_json, t.public_deltas_json, t.evidence_json, t.landed_sha, \
    t.heartbeat_at, t.created_at, t.updated_at";

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct SpaceStore {
    db_path: PathBuf,
}

impl SpaceStore {
    pub fn open(state_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(state_dir)?;
        let db_path = state_dir.join("state.db");
        let store = Self { db_path };
        let mut conn = store.connect()?;
        migrate_if_needed(&mut conn)?;
        conn.execute_batch(SCHEMA_SQL)?;
        conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_tx_slug ON transactions(slug);")?;
        conn.execute(
            "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?1)",
            params![DB_SCHEMA_VERSION],
        )?;
        Ok(store)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn connect(&self) -> Result<Connection> {
        let conn = Connection::open(&self.db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(conn)
    }

    pub fn journal_mode(&self) -> Result<String> {
        let conn = self.connect()?;
        let mode: String = conn.query_row("PRAGMA journal_mode;", [], |r| r.get(0))?;
        Ok(mode)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT OR REPLACE INTO schema_meta (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn counts(&self) -> Result<(usize, usize)> {
        let conn = self.connect()?;
        let warm: i64 = conn.query_row(
            "SELECT COUNT(*) FROM slots WHERE state = 'warm'",
            [],
            |r| r.get(0),
        )?;
        let active: i64 = conn.query_row(
            "SELECT COUNT(*) FROM transactions WHERE state IN ('active', 'verifying', 'landing')",
            [],
            |r| r.get(0),
        )?;
        Ok((warm.max(0) as usize, active.max(0) as usize))
    }

    pub fn upsert_slot(&self, slot: &SlotRecord) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO slots (slot_id, path, strategy, state, base_sha, dep_fingerprint, sparse_hash, last_used_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(slot_id) DO UPDATE SET
               path = excluded.path,
               strategy = excluded.strategy,
               state = excluded.state,
               base_sha = excluded.base_sha,
               dep_fingerprint = excluded.dep_fingerprint,
               sparse_hash = excluded.sparse_hash,
               last_used_at = excluded.last_used_at",
            params![
                slot.slot_id,
                slot.path,
                slot.strategy.as_str(),
                slot.state.as_str(),
                slot.base_sha,
                slot.dep_fingerprint,
                slot.sparse_hash,
                slot.last_used_at,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Atomically leases the best matching `warm` slot under `BEGIN IMMEDIATE`.
    pub fn lease_warm_slot(
        &self,
        strategy: Strategy,
        dep_fingerprint: Option<&str>,
        sparse_hash: Option<&str>,
    ) -> Result<Option<SlotRecord>> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let candidate: Option<SlotRecord> = {
            let mut stmt = tx.prepare(
                "SELECT slot_id, path, strategy, state, base_sha, dep_fingerprint, sparse_hash, last_used_at
                 FROM slots
                 WHERE state = 'warm' AND strategy = ?1
                 ORDER BY
                   CASE WHEN COALESCE(sparse_hash, '') = COALESCE(?2, '') THEN 0 ELSE 1 END,
                   CASE WHEN COALESCE(dep_fingerprint, '') = COALESCE(?3, '') THEN 0 ELSE 1 END,
                   last_used_at DESC
                 LIMIT 1",
            )?;
            stmt.query_row(
                params![strategy.as_str(), sparse_hash, dep_fingerprint],
                row_to_slot,
            )
            .optional()?
        };

        if let Some(mut slot) = candidate {
            let now = now_unix_secs();
            tx.execute(
                "UPDATE slots SET state = 'leased', last_used_at = ?1 WHERE slot_id = ?2",
                params![now, slot.slot_id],
            )?;
            tx.commit()?;
            slot.state = SlotState::Leased;
            slot.last_used_at = now;
            Ok(Some(slot))
        } else {
            tx.commit()?;
            Ok(None)
        }
    }

    pub fn get_slot(&self, slot_id: &str) -> Result<Option<SlotRecord>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT slot_id, path, strategy, state, base_sha, dep_fingerprint, sparse_hash, last_used_at
             FROM slots WHERE slot_id = ?1",
        )?;
        Ok(stmt.query_row(params![slot_id], row_to_slot).optional()?)
    }

    pub fn list_slots(&self) -> Result<Vec<SlotRecord>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT slot_id, path, strategy, state, base_sha, dep_fingerprint, sparse_hash, last_used_at
             FROM slots ORDER BY slot_id ASC",
        )?;
        let rows = stmt.query_map([], row_to_slot)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn update_slot_state(
        &self,
        slot_id: &str,
        state: SlotState,
        base_sha: Option<&str>,
        dep_fingerprint: Option<&str>,
        sparse_hash: Option<&str>,
    ) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE slots
             SET state = ?1,
                 base_sha = COALESCE(?2, base_sha),
                 dep_fingerprint = COALESCE(?3, dep_fingerprint),
                 sparse_hash = ?4,
                 last_used_at = ?5
             WHERE slot_id = ?6",
            params![
                state.as_str(),
                base_sha,
                dep_fingerprint,
                sparse_hash,
                now_unix_secs(),
                slot_id,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_slot(&self, slot_id: &str) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE transactions SET slot_id = NULL WHERE slot_id = ?1",
            params![slot_id],
        )?;
        tx.execute("DELETE FROM slots WHERE slot_id = ?1", params![slot_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn insert_transaction(&self, rec: &TransactionRecord) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO transactions (
                tx_id, slot_id, slug, slot_index, parent_tx_id, agent_id, role, intent,
                base_sha, target_ref, strategy, state, touched_files_json, public_deltas_json,
                evidence_json, landed_sha, heartbeat_at, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                rec.tx_id,
                rec.slot_id,
                rec.slug,
                rec.slot_index,
                rec.parent_tx_id,
                rec.agent_id,
                rec.role,
                rec.intent,
                rec.base_sha,
                rec.target_ref,
                rec.strategy.as_str(),
                rec.state.as_str(),
                serde_json::to_string(&rec.touched_files)?,
                serde_json::to_string(&rec.public_deltas)?,
                serde_json::to_string(&rec.evidence)?,
                rec.landed_sha,
                rec.heartbeat_at,
                rec.created_at,
                rec.updated_at,
            ],
        )?;
        append_event_tx(
            &tx,
            Some(&rec.tx_id),
            "tx.begin",
            &serde_json::json!({
                "agentId": rec.agent_id,
                "slug": rec.slug,
                "slotIndex": rec.slot_index,
                "intent": rec.intent,
                "strategy": rec.strategy.as_str(),
                "targetRef": rec.target_ref,
            }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_transaction(&self, tx_id: &str) -> Result<TransactionRecord> {
        let conn = self.connect()?;
        let sql = format!(
            "SELECT {TX_SELECT_COLS} FROM transactions t LEFT JOIN slots s ON s.slot_id = t.slot_id WHERE t.tx_id = ?1"
        );
        let mut stmt = conn.prepare(&sql)?;
        stmt.query_row(params![tx_id], row_to_transaction)
            .optional()?
            .ok_or_else(|| SpaceError::not_found(format!("transaction not found: '{tx_id}'")))
    }

    pub fn get_transaction_by_slug(&self, slug: &str) -> Result<Option<TransactionRecord>> {
        let conn = self.connect()?;
        let sql = format!(
            "SELECT {TX_SELECT_COLS}
             FROM transactions t
             LEFT JOIN slots s ON s.slot_id = t.slot_id
             WHERE t.slug = ?1
             ORDER BY
               CASE WHEN t.state IN ('active', 'verifying', 'landing', 'parked') THEN 0 ELSE 1 END,
               t.updated_at DESC
             LIMIT 1"
        );
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt.query_row(params![slug], row_to_transaction).optional()?)
    }

    pub fn list_transactions(&self, include_closed: bool) -> Result<Vec<TransactionRecord>> {
        let conn = self.connect()?;
        let sql = if include_closed {
            format!(
                "SELECT {TX_SELECT_COLS} FROM transactions t LEFT JOIN slots s ON s.slot_id = t.slot_id ORDER BY t.updated_at DESC, t.tx_id ASC"
            )
        } else {
            format!(
                "SELECT {TX_SELECT_COLS} FROM transactions t LEFT JOIN slots s ON s.slot_id = t.slot_id WHERE t.state IN ('active', 'verifying', 'landing', 'parked') ORDER BY t.updated_at DESC, t.tx_id ASC"
            )
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_transaction)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_live_transactions(&self) -> Result<Vec<TransactionRecord>> {
        let conn = self.connect()?;
        let sql = format!(
            "SELECT {TX_SELECT_COLS} FROM transactions t LEFT JOIN slots s ON s.slot_id = t.slot_id WHERE t.state IN ('active', 'verifying', 'landing') ORDER BY t.tx_id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_transaction)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Lists all live transactions plus stale transactions that still retain an unmerged slot on disk.
    pub fn list_actionable_transactions(&self) -> Result<Vec<TransactionRecord>> {
        let conn = self.connect()?;
        let sql = format!(
            "SELECT {TX_SELECT_COLS}
             FROM transactions t
             LEFT JOIN slots s ON s.slot_id = t.slot_id
             WHERE t.state IN ('active', 'verifying', 'landing', 'parked')
                OR (t.state = 'stale' AND t.slot_id IS NOT NULL)
             ORDER BY t.updated_at DESC, t.tx_id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_transaction)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn allocate_slot_index(&self) -> Result<i64> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT slot_index FROM transactions
             WHERE state IN ('active', 'verifying', 'landing', 'parked')
               AND slot_index IS NOT NULL
             ORDER BY slot_index ASC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
        let mut used = std::collections::BTreeSet::new();
        for r in rows {
            let v = r?;
            if v > 0 {
                used.insert(v);
            }
        }
        let mut candidate = 1i64;
        while used.contains(&candidate) {
            candidate += 1;
        }
        Ok(candidate)
    }

    pub fn generate_unique_slug(&self, raw_or_intent: &str) -> Result<String> {
        let base = slugify(raw_or_intent);
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT slug FROM transactions
             WHERE state IN ('active', 'verifying', 'landing', 'parked')
               AND slug IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut used = std::collections::BTreeSet::new();
        for r in rows {
            used.insert(r?);
        }
        if !used.contains(&base) {
            return Ok(base);
        }
        let mut n = 2usize;
        loop {
            let candidate = format!("{base}-{n}");
            if !used.contains(&candidate) {
                return Ok(candidate);
            }
            n += 1;
        }
    }

    pub fn find_tx_by_cwd(&self, cwd: &Path) -> Result<Option<TransactionRecord>> {
        let norm_cwd = crate::exec::normalize_native_path(cwd);
        let mut best: Option<(usize, TransactionRecord)> = None;
        for tx in self.list_live_transactions()? {
            if let Some(ref wp) = tx.workspace_path {
                let norm_wp = crate::exec::normalize_native_path(Path::new(wp));
                if norm_cwd.starts_with(&norm_wp) {
                    let len = norm_wp.as_os_str().len();
                    if best.as_ref().map(|(bl, _)| len > *bl).unwrap_or(true) {
                        best = Some((len, tx));
                    }
                }
            }
        }
        Ok(best.map(|(_, tx)| tx))
    }

    pub fn set_tx_base_sha(&self, tx_id: &str, base_sha: &str) -> Result<()> {
        let now = now_unix_secs();
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE transactions SET base_sha = ?1, updated_at = ?2, heartbeat_at = ?2 WHERE tx_id = ?3",
            params![base_sha, now, tx_id],
        )?;
        append_event_tx(
            &tx,
            Some(tx_id),
            "tx.rebase",
            &serde_json::json!({ "baseSha": base_sha }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn attach_slot_to_tx(
        &self,
        tx_id: &str,
        slot_id: &str,
        slot_index: i64,
        state: TxState,
    ) -> Result<()> {
        let now = now_unix_secs();
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE transactions
             SET slot_id = ?1, slot_index = ?2, state = ?3, heartbeat_at = ?4, updated_at = ?4
             WHERE tx_id = ?5",
            params![slot_id, slot_index, state.as_str(), now, tx_id],
        )?;
        append_event_tx(
            &tx,
            Some(tx_id),
            "tx.resume",
            &serde_json::json!({ "slotId": slot_id, "slotIndex": slot_index }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn tx_state_counts(&self) -> Result<(usize, usize)> {
        let conn = self.connect()?;
        let stale: i64 = conn.query_row(
            "SELECT COUNT(*) FROM transactions WHERE state = 'stale'",
            [],
            |r| r.get(0),
        )?;
        let parked: i64 = conn.query_row(
            "SELECT COUNT(*) FROM transactions WHERE state = 'parked'",
            [],
            |r| r.get(0),
        )?;
        Ok((stale.max(0) as usize, parked.max(0) as usize))
    }

    pub fn update_sync(
        &self,
        tx_id: &str,
        touched_files: &[String],
        public_deltas: &[String],
    ) -> Result<i64> {
        let now = now_unix_secs();
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE transactions
             SET touched_files_json = ?1,
                 public_deltas_json = ?2,
                 heartbeat_at = ?3,
                 updated_at = ?3
             WHERE tx_id = ?4",
            params![
                serde_json::to_string(touched_files)?,
                serde_json::to_string(public_deltas)?,
                now,
                tx_id,
            ],
        )?;
        if changed == 0 {
            return Err(SpaceError::not_found(format!(
                "transaction not found: '{tx_id}'"
            )));
        }
        append_event_tx(
            &tx,
            Some(tx_id),
            "tx.sync",
            &serde_json::json!({
                "touchedCount": touched_files.len(),
                "deltasCount": public_deltas.len(),
            }),
        )?;
        tx.commit()?;
        Ok(now)
    }

    pub fn append_evidence(
        &self,
        tx_id: &str,
        evidence: VerificationEvidence,
    ) -> Result<TransactionRecord> {
        let mut rec = self.get_transaction(tx_id)?;
        rec.evidence.push(evidence.clone());
        let now = now_unix_secs();
        let next_state = if rec.state == TxState::Active {
            TxState::Verifying
        } else {
            rec.state
        };
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE transactions
             SET state = ?1, evidence_json = ?2, heartbeat_at = ?3, updated_at = ?3
             WHERE tx_id = ?4",
            params![
                next_state.as_str(),
                serde_json::to_string(&rec.evidence)?,
                now,
                tx_id,
            ],
        )?;
        append_event_tx(
            &tx,
            Some(tx_id),
            "tx.verify",
            &serde_json::json!({
                "check": evidence.check,
                "exitCode": evidence.exit_code,
            }),
        )?;
        tx.commit()?;
        rec.state = next_state;
        rec.heartbeat_at = now;
        rec.updated_at = now;
        Ok(rec)
    }

    pub fn set_tx_state(
        &self,
        tx_id: &str,
        state: TxState,
        landed_sha: Option<&str>,
        clear_slot: bool,
    ) -> Result<()> {
        let now = now_unix_secs();
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if clear_slot {
            tx.execute(
                "UPDATE transactions
                 SET state = ?1, landed_sha = COALESCE(?2, landed_sha), slot_id = NULL, updated_at = ?3
                 WHERE tx_id = ?4",
                params![state.as_str(), landed_sha, now, tx_id],
            )?;
        } else {
            tx.execute(
                "UPDATE transactions
                 SET state = ?1, landed_sha = COALESCE(?2, landed_sha), updated_at = ?3
                 WHERE tx_id = ?4",
                params![state.as_str(), landed_sha, now, tx_id],
            )?;
        }
        append_event_tx(
            &tx,
            Some(tx_id),
            &format!("tx.{}", state.as_str()),
            &serde_json::json!({ "landedSha": landed_sha }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn add_claim(&self, claim: &ClaimRecord) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO claims (claim_id, tx_id, kind, target, mode, note, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                claim.claim_id,
                claim.tx_id,
                claim.kind.as_str(),
                claim.target,
                claim.mode.as_str(),
                claim.note,
                claim.created_at,
                claim.expires_at,
            ],
        )?;
        append_event_tx(
            &tx,
            Some(&claim.tx_id),
            "tx.claim",
            &serde_json::json!({
                "claimId": claim.claim_id,
                "kind": claim.kind.as_str(),
                "target": claim.target,
                "mode": claim.mode.as_str(),
            }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_claim(&self, tx_id: &str, claim_id: &str) -> Result<bool> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n = tx.execute(
            "DELETE FROM claims WHERE tx_id = ?1 AND claim_id = ?2",
            params![tx_id, claim_id],
        )?;
        if n > 0 {
            append_event_tx(
                &tx,
                Some(tx_id),
                "tx.unclaim",
                &serde_json::json!({ "claimId": claim_id }),
            )?;
        }
        tx.commit()?;
        Ok(n > 0)
    }

    pub fn list_claims_for_tx(&self, tx_id: &str) -> Result<Vec<ClaimRecord>> {
        let now = now_unix_secs();
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT claim_id, tx_id, kind, target, mode, note, created_at, expires_at
             FROM claims
             WHERE tx_id = ?1 AND (expires_at IS NULL OR expires_at > ?2)
             ORDER BY created_at ASC, claim_id ASC",
        )?;
        let rows = stmt.query_map(params![tx_id, now], row_to_claim)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn list_live_claims(&self) -> Result<Vec<ClaimRecord>> {
        let now = now_unix_secs();
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT c.claim_id, c.tx_id, c.kind, c.target, c.mode, c.note, c.created_at, c.expires_at
             FROM claims c
             INNER JOIN transactions t ON t.tx_id = c.tx_id
             WHERE t.state IN ('active', 'verifying', 'landing')
               AND (c.expires_at IS NULL OR c.expires_at > ?1)
             ORDER BY c.tx_id ASC, c.created_at ASC",
        )?;
        let rows = stmt.query_map(params![now], row_to_claim)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn latest_event_seq(&self) -> Result<i64> {
        let conn = self.connect()?;
        let seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| {
            r.get(0)
        })?;
        Ok(seq)
    }

    pub fn tx_ids_changed_since(&self, since_seq: i64) -> Result<Vec<String>> {
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT tx_id FROM events WHERE seq > ?1 AND tx_id IS NOT NULL ORDER BY tx_id ASC",
        )?;
        let rows = stmt.query_map(params![since_seq], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Marks active transactions whose heartbeat is older than `stale_secs` as `stale`.
    pub fn mark_stale_transactions(&self, stale_secs: i64) -> Result<Vec<TransactionRecord>> {
        let cutoff = now_unix_secs().saturating_sub(stale_secs.max(1));
        let stale_ids: Vec<String> = {
            let conn = self.connect()?;
            let mut stmt = conn.prepare(
                "SELECT tx_id FROM transactions
                 WHERE state IN ('active', 'verifying') AND heartbeat_at < ?1",
            )?;
            let rows = stmt.query_map(params![cutoff], |r| r.get::<_, String>(0))?;
            let mut ids = Vec::new();
            for row in rows {
                ids.push(row?);
            }
            ids
        };
        let mut marked = Vec::new();
        for tx_id in stale_ids {
            let rec = self.get_transaction(&tx_id)?;
            self.set_tx_state(&tx_id, TxState::Stale, None, false)?;
            marked.push(rec);
        }
        Ok(marked)
    }

    /// Serializes critical multi-thread and multi-process sections (such as `land`)
    /// using an in-process mutex paired with an OS-level exclusive lock on `land.lock`,
    /// keeping nested SQLite WAL writes deadlock-free and crash-safe.
    pub fn with_exclusive_land_lock<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce() -> Result<T>,
    {
        use std::fs::OpenOptions;
        use std::sync::{Mutex, OnceLock};

        static IN_PROCESS_LAND_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
        let _mem_guard = IN_PROCESS_LAND_MUTEX
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|p| p.into_inner());

        let lock_path = self
            .db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("land.lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        lock_file.lock()?;
        let outcome = f();
        let _ = lock_file.unlock();
        outcome
    }
}

fn append_event_tx(
    tx: &rusqlite::Transaction<'_>,
    tx_id: Option<&str>,
    kind: &str,
    payload: &Value,
) -> Result<()> {
    tx.execute(
        "INSERT INTO events (tx_id, kind, payload_json, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![
            tx_id,
            kind,
            serde_json::to_string(payload)?,
            now_unix_secs(),
        ],
    )?;
    Ok(())
}

fn row_to_slot(row: &rusqlite::Row<'_>) -> rusqlite::Result<SlotRecord> {
    let strategy_raw: String = row.get(2)?;
    let state_raw: String = row.get(3)?;
    Ok(SlotRecord {
        slot_id: row.get(0)?,
        path: row.get(1)?,
        strategy: Strategy::parse_opt(&strategy_raw).unwrap_or(Strategy::PlainWorktree),
        state: SlotState::parse(&state_raw),
        base_sha: row.get(4)?,
        dep_fingerprint: row.get(5)?,
        sparse_hash: row.get(6)?,
        last_used_at: row.get(7)?,
    })
}

fn row_to_transaction(row: &rusqlite::Row<'_>) -> rusqlite::Result<TransactionRecord> {
    let strategy_raw: String = row.get(11)?;
    let state_raw: String = row.get(12)?;
    let touched_raw: String = row.get(13)?;
    let deltas_raw: String = row.get(14)?;
    let evidence_raw: String = row.get(15)?;
    Ok(TransactionRecord {
        schema_version: SCHEMA_VERSION.to_string(),
        tx_id: row.get(0)?,
        slot_id: row.get(1)?,
        workspace_path: row.get(2)?,
        slug: row.get(3)?,
        slot_index: row.get(4)?,
        parent_tx_id: row.get(5)?,
        agent_id: row.get(6)?,
        role: row.get(7)?,
        intent: row.get(8)?,
        base_sha: row.get(9)?,
        target_ref: row.get(10)?,
        strategy: Strategy::parse_opt(&strategy_raw).unwrap_or(Strategy::PlainWorktree),
        state: TxState::parse(&state_raw),
        touched_files: serde_json::from_str(&touched_raw).unwrap_or_default(),
        public_deltas: serde_json::from_str(&deltas_raw).unwrap_or_default(),
        evidence: serde_json::from_str(&evidence_raw).unwrap_or_default(),
        landed_sha: row.get(16)?,
        heartbeat_at: row.get(17)?,
        created_at: row.get(18)?,
        updated_at: row.get(19)?,
    })
}

fn row_to_claim(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClaimRecord> {
    let kind_raw: String = row.get(2)?;
    let mode_raw: String = row.get(4)?;
    Ok(ClaimRecord {
        claim_id: row.get(0)?,
        tx_id: row.get(1)?,
        kind: ClaimKind::parse(&kind_raw).unwrap_or(ClaimKind::Path),
        target: row.get(3)?,
        mode: ClaimMode::parse(&mode_raw).unwrap_or(ClaimMode::Write),
        note: row.get(5)?,
        created_at: row.get(6)?,
        expires_at: row.get(7)?,
    })
}
