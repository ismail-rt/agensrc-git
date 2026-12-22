use crate::hooks::{default_policy_toml, install_hooks, soft_policy_toml};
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
    pub(crate) conn: Connection,
    /// Shared coordination store (leases, agents, worktrees); see `coord.rs`.
    pub(crate) coord: Connection,
    pub(crate) coord_path: PathBuf,
    pub(crate) git: Option<crate::GitContext>,
}

fn open_coord_for(repo: &Path) -> Result<(Connection, PathBuf, Option<crate::GitContext>)> {
    let git = crate::GitContext::discover(repo).ok();
    let path = match &git {
        Some(g) => g.coord_db_path(),
        None => agensrc_dir(repo).join(crate::coord::COORD_DB),
    };
    let conn = crate::coord::open_coord(&path)?;
    Ok((conn, path, git))
}

impl Store {
    pub fn open(repo: &Path) -> Result<Self, StoreError> {
        let db = index_path(repo);
        if !db.exists() {
            return Err(StoreError::NotInitialized);
        }
        let conn = Connection::open(&db).map_err(|e| StoreError::Other(e.into()))?;
        let (coord, coord_path, git) = open_coord_for(repo).map_err(StoreError::Other)?;
        let store = Self {
            repo: repo.to_path_buf(),
            conn,
            coord,
            coord_path,
            git,
        };
        store.migrate().map_err(StoreError::Other)?;
        Ok(store)
    }

    /// Soft init: create store + soft policy, no hooks. Prefer for map/ask trials.
    pub fn init(repo: &Path) -> Result<Self> {
        Self::init_with(repo, false)
    }

    /// Enforce init: create store + enforce policy + install hooks.
    pub fn init_enforce(repo: &Path) -> Result<Self> {
        Self::init_with(repo, true)
    }

    pub fn init_with(repo: &Path, enforce: bool) -> Result<Self> {
        let dir = agensrc_dir(repo);
        fs::create_dir_all(dir.join(SESSIONS_DIR))?;
        let db = index_path(repo);
        let conn = Connection::open(&db)?;
        let (coord, coord_path, git) = open_coord_for(repo)?;
        let store = Self {
            repo: repo.to_path_buf(),
            conn,
            coord,
            coord_path,
            git,
        };
        store.migrate()?;
        let policy = dir.join(crate::POLICY_FILE);
        if !policy.exists() {
            let body = if enforce {
                default_policy_toml()
            } else {
                soft_policy_toml()
            };
            fs::write(&policy, body)?;
        } else if enforce {
            // Opting into enforce: turn land gates on without wiping profile / schema / parity keys.
            let existing = fs::read_to_string(&policy).unwrap_or_default();
            fs::write(&policy, enable_enforce_in_policy(&existing))?;
        }
        if enforce {
            install_hooks(repo)?;
        }
        Ok(store)
    }

    pub fn migrate(&self) -> Result<()> {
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
            CREATE TABLE IF NOT EXISTS files (
                path TEXT PRIMARY KEY,
                content_hash TEXT NOT NULL,
                language TEXT NOT NULL,
                byte_len INTEGER NOT NULL,
                indexed_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS diagnostics (
                path TEXT NOT NULL,
                json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_diagnostics_path ON diagnostics(path);
            CREATE INDEX IF NOT EXISTS idx_entities_path ON entities(path);
            CREATE INDEX IF NOT EXISTS idx_entities_name ON entities(name);
            CREATE INDEX IF NOT EXISTS idx_leases_agent ON leases(agent_id);
            CREATE INDEX IF NOT EXISTS idx_edges_to ON edges(to_id, edge);
            CREATE INDEX IF NOT EXISTS idx_edges_from ON edges(from_id, edge);
            "#,
        )?;

        // FTS5 for ranked search (ignore if already exists / unsupported)
        let _ = self.conn.execute_batch(
            r#"
            CREATE VIRTUAL TABLE IF NOT EXISTS entities_fts USING fts5(
                name, qualified_name, signature, path, content='entities', content_rowid='rowid'
            );
            "#,
        );

        // Schema ladder: 2 -> 3 moves leases into the shared coordination store.
        self.import_legacy_leases()?;
        self.conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('schema_version', '3')",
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

    pub fn list_sessions(&self) -> Result<Vec<Session>> {
        let mut stmt = self.conn.prepare("SELECT json FROM sessions")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    /// Directory with the on-disk JSON mirror of sessions (`.agensrc/sessions`).
    pub fn sessions_dir(&self) -> PathBuf {
        agensrc_dir(&self.repo).join(SESSIONS_DIR)
    }

    pub fn clear_entities(&self) -> Result<()> {
        self.conn.execute("DELETE FROM entities", [])?;
        self.conn.execute("DELETE FROM edges", [])?;
        self.conn.execute("DELETE FROM files", [])?;
        self.conn.execute("DELETE FROM diagnostics", [])?;
        let _ = self.conn.execute("DELETE FROM entities_fts", []);
        Ok(())
    }

    pub fn delete_entities_for_path(&self, path: &str) -> Result<()> {
        // collect ids first
        let ents = self.entities_in_path(path)?;
        for e in &ents {
            self.conn
                .execute("DELETE FROM edges WHERE from_id = ?1 OR to_id = ?1", params![e.id])?;
            self.conn
                .execute("DELETE FROM entities WHERE id = ?1", params![e.id])?;
        }
        self.conn
            .execute("DELETE FROM files WHERE path = ?1", params![path])?;
        self.conn
            .execute("DELETE FROM diagnostics WHERE path = ?1", params![path])?;
        Ok(())
    }

    /// Replace stored diagnostics for one path.
    pub fn put_diagnostics(&self, path: &str, diags: &[Diagnostic]) -> Result<()> {
        self.conn
            .execute("DELETE FROM diagnostics WHERE path = ?1", params![path])?;
        for d in diags {
            self.conn.execute(
                "INSERT INTO diagnostics(path, json) VALUES (?1, ?2)",
                params![path, serde_json::to_string(d)?],
            )?;
        }
        Ok(())
    }

    pub fn list_diagnostics(&self, path: Option<&str>) -> Result<Vec<Diagnostic>> {
        let mut out = Vec::new();
        match path {
            Some(p) => {
                let mut stmt = self
                    .conn
                    .prepare("SELECT json FROM diagnostics WHERE path = ?1 ORDER BY rowid")?;
                for row in stmt.query_map(params![p], |r| r.get::<_, String>(0))? {
                    out.push(serde_json::from_str(&row?)?);
                }
            }
            None => {
                let mut stmt = self
                    .conn
                    .prepare("SELECT json FROM diagnostics ORDER BY path, rowid")?;
                for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                    out.push(serde_json::from_str(&row?)?);
                }
            }
        }
        Ok(out)
    }

    pub fn file_hash(&self, path: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT content_hash FROM files WHERE path = ?1")?;
        let row: Option<String> = stmt.query_row(params![path], |r| r.get(0)).optional()?;
        Ok(row)
    }

    pub fn put_file_meta(
        &self,
        path: &str,
        content_hash: &str,
        language: &str,
        byte_len: usize,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO files(path, content_hash, language, byte_len, indexed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                path,
                content_hash,
                language,
                byte_len as i64,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn list_indexed_paths(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT path FROM files")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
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
        // Prefer exact name matches, then prefix, then substring
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();

        let mut exact = self
            .conn
            .prepare("SELECT json FROM entities WHERE name = ?1 LIMIT ?2")?;
        for row in exact.query_map(params![query, limit as i64], |r| r.get::<_, String>(0))? {
            let e: Entity = serde_json::from_str(&row?)?;
            if seen.insert(e.id.clone()) {
                out.push(e);
            }
        }
        // qualified_name lives in json
        if out.len() < limit {
            let qn = format!("%\"qualified_name\":\"{}%", query);
            let mut qstmt = self.conn.prepare(
                "SELECT json FROM entities WHERE json LIKE ?1 LIMIT ?2",
            )?;
            for row in qstmt.query_map(params![qn, (limit - out.len()) as i64], |r| {
                r.get::<_, String>(0)
            })? {
                let e: Entity = serde_json::from_str(&row?)?;
                if (e.qualified_name == query || e.name == query) && seen.insert(e.id.clone()) {
                    out.push(e);
                }
            }
        }

        if out.len() < limit {
            let prefix = format!("{}%", query);
            let mut pref = self.conn.prepare(
                "SELECT json FROM entities WHERE name LIKE ?1 OR path LIKE ?1 LIMIT ?2",
            )?;
            for row in pref.query_map(params![prefix, (limit - out.len()) as i64], |r| {
                r.get::<_, String>(0)
            })? {
                let e: Entity = serde_json::from_str(&row?)?;
                if seen.insert(e.id.clone()) {
                    out.push(e);
                }
            }
        }

        if out.len() < limit && !query.is_empty() {
            let q = format!("%{}%", query);
            let mut stmt = self.conn.prepare(
                "SELECT json FROM entities WHERE name LIKE ?1 OR path LIKE ?1 OR id LIKE ?1 OR json LIKE ?1 LIMIT ?2",
            )?;
            for row in stmt.query_map(params![q, (limit - out.len()) as i64], |r| {
                r.get::<_, String>(0)
            })? {
                let e: Entity = serde_json::from_str(&row?)?;
                if seen.insert(e.id.clone()) {
                    out.push(e);
                }
            }
        }

        // empty query: return capped sample
        if query.is_empty() {
            let mut stmt = self
                .conn
                .prepare("SELECT json FROM entities LIMIT ?1")?;
            let rows = stmt.query_map(params![limit as i64], |r| r.get::<_, String>(0))?;
            for row in rows {
                out.push(serde_json::from_str(&row?)?);
            }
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

    pub fn entities_overlapping_lines(
        &self,
        path: &str,
        start_line: u32,
        end_line: u32,
    ) -> Result<Vec<Entity>> {
        let ents = self.entities_in_path(path)?;
        Ok(ents
            .into_iter()
            .filter(|e| e.start_line <= end_line && e.end_line >= start_line)
            .collect())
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

    pub fn callees_of(&self, entity_id: &str) -> Result<Vec<Entity>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.json FROM edges ed JOIN entities e ON e.id = ed.to_id
             WHERE ed.from_id = ?1 AND ed.edge = 'calls'",
        )?;
        let rows = stmt.query_map(params![entity_id], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn edges_from(&self, entity_id: &str, edge: &str) -> Result<Vec<EntityEdge>> {
        let mut stmt = self
            .conn
            .prepare("SELECT from_id, to_id, edge FROM edges WHERE from_id = ?1 AND edge = ?2")?;
        let rows = stmt.query_map(params![entity_id, edge], |r| {
            Ok(EntityEdge {
                from_id: r.get(0)?,
                to_id: r.get(1)?,
                edge: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn edges_to(&self, entity_id: &str, edge: &str) -> Result<Vec<EntityEdge>> {
        let mut stmt = self
            .conn
            .prepare("SELECT from_id, to_id, edge FROM edges WHERE to_id = ?1 AND edge = ?2")?;
        let rows = stmt.query_map(params![entity_id, edge], |r| {
            Ok(EntityEdge {
                from_id: r.get(0)?,
                to_id: r.get(1)?,
                edge: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn find_entities_by_name(&self, name: &str) -> Result<Vec<Entity>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM entities WHERE name = ?1")?;
        let rows = stmt.query_map(params![name], |r| r.get::<_, String>(0))?;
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

    pub fn clear_owners(&self) -> Result<()> {
        self.conn.execute("DELETE FROM owners", [])?;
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
            if path.starts_with(&prefix) || path == prefix.trim_end_matches('/') {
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

    /// Open existing store, or soft-init (never installs hooks).
    pub fn ensure_initialized(repo: &Path) -> Result<Self, StoreError> {
        Self::open(repo).or_else(|_| {
            Store::init_with(repo, false)
                .context("failed to soft-init store")
                .map_err(StoreError::Other)
        })
    }

    pub fn put_lease(&self, lease: &Lease) -> Result<()> {
        crate::coord::put_lease_conn(&self.coord, lease)
    }

    pub fn get_lease(&self, id: &str) -> Result<Option<Lease>> {
        let mut stmt = self
            .coord
            .prepare("SELECT json FROM leases WHERE id = ?1")?;
        let row: Option<String> = stmt.query_row(params![id], |r| r.get(0)).optional()?;
        Ok(row.map(|j| serde_json::from_str(&j)).transpose()?)
    }

    pub fn delete_lease(&self, id: &str) -> Result<()> {
        self.coord
            .execute("DELETE FROM leases WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Unexpired leases from **every** worktree sharing this coordination store.
    pub fn active_leases(&self) -> Result<Vec<Lease>> {
        crate::coord::active_leases_conn(&self.coord)
    }
}

/// Turn land gates on in an existing policy file without dropping other keys.
fn enable_enforce_in_policy(existing: &str) -> String {
    if existing.trim().is_empty() {
        return default_policy_toml().to_string();
    }
    let mut out = existing.to_string();
    out = set_toml_bool(&out, "require_agensrc_land", true);
    out = set_toml_bool(&out, "block_bare_git_commit", true);
    out
}

fn set_toml_bool(text: &str, key: &str, value: bool) -> String {
    let rendered = format!("{key} = {value}");
    let mut found = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') {
                return line.to_string();
            }
            if let Some(rest) = trimmed.strip_prefix(key) {
                if rest.trim_start().starts_with('=') {
                    found = true;
                    return rendered.clone();
                }
            }
            line.to_string()
        })
        .collect();
    if !found {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.is_empty()) {
            lines.push(String::new());
        }
        lines.push(rendered);
    }
    let mut s = lines.join("\n");
    if text.ends_with('\n') || !s.ends_with('\n') {
        s.push('\n');
    }
    s
}
