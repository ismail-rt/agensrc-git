use crate::types::*;
use crate::{agensrc_dir, index_path, SESSIONS_DIR};
use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("agensrc not initialized; run `agensrc init`")]
    NotInitialized,
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub struct Store {
    pub repo: PathBuf,
    conn: Connection,
}

impl Store {
    pub fn open(repo: &Path) -> Result<Self, StoreError> {
        let db = index_path(repo);
        if !db.exists() {
            return Err(StoreError::NotInitialized);
        }
        let conn = Connection::open(&db).map_err(|e| StoreError::Other(e.into()))?;
        Ok(Self {
            repo: repo.to_path_buf(),
            conn,
        })
    }

    pub fn init(repo: &Path) -> Result<Self> {
        let dir = agensrc_dir(repo);
        fs::create_dir_all(dir.join(SESSIONS_DIR))?;
        let db = index_path(repo);
        let conn = Connection::open(&db)?;
        let store = Self {
            repo: repo.to_path_buf(),
            conn,
        };
        store.migrate()?;
        let policy = dir.join(crate::POLICY_FILE);
        if !policy.exists() {
            fs::write(
                &policy,
                r#"# Agensrc policy — see docs/protocol.md
require_agensrc_land = false
block_bare_git_commit = false
lease_ttl_secs = 3600
# evidence_commands = ["cargo test -q"]
"#,
            )?;
        }
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS intents (
                id TEXT PRIMARY KEY,
                json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                intent_id TEXT NOT NULL,
                json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS entities (
                id TEXT PRIMARY KEY,
                path TEXT NOT NULL,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                language TEXT NOT NULL,
                json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS edges (
                from_id TEXT NOT NULL,
                to_id TEXT NOT NULL,
                edge TEXT NOT NULL,
                PRIMARY KEY (from_id, to_id, edge)
            );
            CREATE TABLE IF NOT EXISTS leases (
                id TEXT PRIMARY KEY,
                agent_id TEXT NOT NULL,
                intent_id TEXT NOT NULL,
                json TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS evidence (
                id TEXT PRIMARY KEY,
                intent_id TEXT NOT NULL,
                json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS owners (
                path_prefix TEXT PRIMARY KEY,
                owner TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_entities_path ON entities(path);
            CREATE INDEX IF NOT EXISTS idx_entities_name ON entities(name);
            CREATE INDEX IF NOT EXISTS idx_leases_agent ON leases(agent_id);
            "#,
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', '1')",
            [],
        )?;
        Ok(())
    }

    pub fn put_intent(&self, intent: &Intent) -> Result<()> {
        let json = serde_json::to_string(intent)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO intents(id, json) VALUES (?1, ?2)",
            params![intent.id, json],
        )?;
        Ok(())
    }

    pub fn get_intent(&self, id: &str) -> Result<Option<Intent>> {
        let mut stmt = self.conn.prepare("SELECT json FROM intents WHERE id = ?1")?;
        let row: Option<String> = stmt.query_row(params![id], |r| r.get(0)).optional()?;
        Ok(row.map(|j| serde_json::from_str(&j)).transpose()?)
    }

    pub fn list_intents(&self) -> Result<Vec<Intent>> {
        let mut stmt = self.conn.prepare("SELECT json FROM intents")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn put_session(&self, session: &Session) -> Result<()> {
        let json = serde_json::to_string(session)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO sessions(id, intent_id, json) VALUES (?1, ?2, ?3)",
            params![session.id, session.intent_id, json],
        )?;
        let path = agensrc_dir(&self.repo)
            .join(SESSIONS_DIR)
            .join(format!("{}.json", session.id));
        fs::write(path, &json)?;
        Ok(())
    }

    pub fn get_session(&self, id: &str) -> Result<Option<Session>> {
        let mut stmt = self.conn.prepare("SELECT json FROM sessions WHERE id = ?1")?;
        let row: Option<String> = stmt.query_row(params![id], |r| r.get(0)).optional()?;
        Ok(row.map(|j| serde_json::from_str(&j)).transpose()?)
    }

    pub fn clear_entities(&self) -> Result<()> {
        self.conn.execute("DELETE FROM entities", [])?;
        self.conn.execute("DELETE FROM edges", [])?;
        Ok(())
    }

    pub fn put_entity(&self, entity: &Entity) -> Result<()> {
        let json = serde_json::to_string(entity)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO entities(id, path, name, kind, start_line, end_line, language, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                entity.id,
                entity.path,
                entity.name,
                format!("{:?}", entity.kind).to_lowercase(),
                entity.start_line,
                entity.end_line,
                entity.language,
                json
            ],
        )?;
        Ok(())
    }

    pub fn put_edge(&self, edge: &EntityEdge) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO edges(from_id, to_id, edge) VALUES (?1, ?2, ?3)",
            params![edge.from_id, edge.to_id, edge.edge],
        )?;
        Ok(())
    }

    pub fn search_entities(&self, query: &str, limit: usize) -> Result<Vec<Entity>> {
        let q = format!("%{}%", query);
        let mut stmt = self.conn.prepare(
            "SELECT json FROM entities WHERE name LIKE ?1 OR path LIKE ?1 OR id LIKE ?1 LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![q, limit as i64], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn get_entity(&self, id: &str) -> Result<Option<Entity>> {
        let mut stmt = self.conn.prepare("SELECT json FROM entities WHERE id = ?1")?;
        let row: Option<String> = stmt.query_row(params![id], |r| r.get(0)).optional()?;
        Ok(row.map(|j| serde_json::from_str(&j)).transpose()?)
    }

    pub fn entities_in_path(&self, path: &str) -> Result<Vec<Entity>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM entities WHERE path = ?1")?;
        let rows = stmt.query_map(params![path], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn callers_of(&self, entity_id: &str) -> Result<Vec<Entity>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.json FROM edges ed JOIN entities e ON e.id = ed.from_id
             WHERE ed.to_id = ?1 AND ed.edge = 'calls'",
        )?;
        let rows = stmt.query_map(params![entity_id], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn all_entity_ids_for_paths(&self, paths: &[String]) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for p in paths {
            for e in self.entities_in_path(p)? {
                ids.push(e.id);
            }
        }
        Ok(ids)
    }

    pub fn put_lease(&self, lease: &Lease) -> Result<()> {
        let json = serde_json::to_string(lease)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO leases(id, agent_id, intent_id, json, expires_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                lease.id,
                lease.agent_id,
                lease.intent_id,
                json,
                lease.expires_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn get_lease(&self, id: &str) -> Result<Option<Lease>> {
        let mut stmt = self.conn.prepare("SELECT json FROM leases WHERE id = ?1")?;
        let row: Option<String> = stmt.query_row(params![id], |r| r.get(0)).optional()?;
        Ok(row.map(|j| serde_json::from_str(&j)).transpose()?)
    }

    pub fn delete_lease(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM leases WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn active_leases(&self) -> Result<Vec<Lease>> {
        let now = Utc::now().to_rfc3339();
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM leases WHERE expires_at > ?1")?;
        let rows = stmt.query_map(params![now], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn put_evidence(&self, evidence: &Evidence) -> Result<()> {
        let json = serde_json::to_string(evidence)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO evidence(id, intent_id, json) VALUES (?1, ?2, ?3)",
            params![evidence.id, evidence.intent_id, json],
        )?;
        Ok(())
    }

    pub fn evidence_for_intent(&self, intent_id: &str) -> Result<Vec<Evidence>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM evidence WHERE intent_id = ?1")?;
        let rows = stmt.query_map(params![intent_id], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn set_owner(&self, path_prefix: &str, owner: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO owners(path_prefix, owner) VALUES (?1, ?2)",
            params![path_prefix, owner],
        )?;
        Ok(())
    }

    pub fn owner_for_path(&self, path: &str) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT owner, path_prefix FROM owners ORDER BY length(path_prefix) DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (owner, prefix) = row?;
            if path.starts_with(&prefix) || path == prefix {
                return Ok(Some(owner));
            }
        }
        Ok(None)
    }

    pub fn entity_count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM entities", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    pub fn ensure_initialized(repo: &Path) -> Result<Self, StoreError> {
        Self::open(repo).or_else(|_| {
            Store::init(repo)
                .context("failed to init store")
                .map_err(StoreError::Other)
        })
    }
}
