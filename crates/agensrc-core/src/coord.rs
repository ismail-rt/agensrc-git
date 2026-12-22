//! Shared coordination store: leases, agents and worktrees across linked git worktrees.
//!
//! One SQLite database (`<git-common-dir>/agensrc/coord.db`, WAL) is shared by every worktree
//! of a repository on the same machine. It is **not** a distributed system: processes on other
//! hosts (or other clones) do not see it. Cross-machine coordination still goes through git.

use crate::store::Store;
use crate::types::*;
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::path::Path;

pub const COORD_DB: &str = "coord.db";
pub const COORD_SCHEMA_VERSION: &str = "1";

pub(crate) fn open_coord(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    // journal_mode returns a row; ignore failure on filesystems without WAL support.
    let _ = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0));
    conn.execute_batch("PRAGMA synchronous=NORMAL;")?;
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS leases (
            id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            intent_id TEXT NOT NULL,
            worktree_id TEXT NOT NULL DEFAULT '',
            mode TEXT NOT NULL DEFAULT 'exclusive_write',
            resource_kind TEXT NOT NULL DEFAULT 'path',
            json TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            heartbeat_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_coord_leases_agent ON leases(agent_id, worktree_id);
        CREATE INDEX IF NOT EXISTS idx_coord_leases_exp ON leases(expires_at);
        CREATE TABLE IF NOT EXISTS agents (
            agent_id TEXT NOT NULL,
            worktree_id TEXT NOT NULL,
            intent_id TEXT,
            goal TEXT,
            pid INTEGER,
            host TEXT,
            started_at TEXT NOT NULL,
            last_heartbeat TEXT NOT NULL,
            status TEXT NOT NULL,
            PRIMARY KEY (agent_id, worktree_id)
        );
        CREATE TABLE IF NOT EXISTS worktrees (
            worktree_id TEXT PRIMARY KEY,
            path TEXT NOT NULL,
            branch TEXT,
            head TEXT,
            kind TEXT NOT NULL,
            registered_at TEXT NOT NULL,
            last_seen TEXT NOT NULL
        );
        "#,
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES ('schema_version', ?1)",
        params![COORD_SCHEMA_VERSION],
    )?;
    Ok(conn)
}

fn parse_ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

pub(crate) fn put_lease_conn(conn: &Connection, lease: &Lease) -> Result<()> {
    let json = serde_json::to_string(lease)?;
    let hb = lease.heartbeat_at.unwrap_or(lease.created_at);
    conn.execute(
        "INSERT OR REPLACE INTO leases(id, agent_id, intent_id, worktree_id, mode, resource_kind, json, expires_at, heartbeat_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            lease.id,
            lease.agent_id,
            lease.intent_id,
            lease.worktree_id,
            lease.mode.as_str(),
            lease.resource_kind,
            json,
            lease.expires_at.to_rfc3339(),
            hb.to_rfc3339(),
        ],
    )?;
    Ok(())
}

pub(crate) fn active_leases_conn(conn: &Connection) -> Result<Vec<Lease>> {
    let now = Utc::now().to_rfc3339();
    let mut stmt = conn.prepare("SELECT json FROM leases WHERE expires_at > ?1 ORDER BY rowid")?;
    let rows = stmt.query_map(params![now], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(serde_json::from_str(&row?)?);
    }
    Ok(out)
}

/// Transaction on the coordination store (`BEGIN IMMEDIATE`, so two claimers serialize).
pub struct CoordTx<'a> {
    tx: Transaction<'a>,
}

impl CoordTx<'_> {
    pub fn active_leases(&self) -> Result<Vec<Lease>> {
        active_leases_conn(&self.tx)
    }

    pub fn put_lease(&self, lease: &Lease) -> Result<()> {
        put_lease_conn(&self.tx, lease)
    }

    pub fn delete_lease(&self, id: &str) -> Result<()> {
        self.tx
            .execute("DELETE FROM leases WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn upsert_agent(&self, agent: &AgentRecord) -> Result<()> {
        upsert_agent_conn(&self.tx, agent)
    }
}

fn upsert_agent_conn(conn: &Connection, a: &AgentRecord) -> Result<()> {
    // keep the original started_at when the row already exists
    conn.execute(
        "INSERT INTO agents(agent_id, worktree_id, intent_id, goal, pid, host, started_at, last_heartbeat, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(agent_id, worktree_id) DO UPDATE SET
            intent_id = COALESCE(excluded.intent_id, agents.intent_id),
            goal = COALESCE(excluded.goal, agents.goal),
            pid = COALESCE(excluded.pid, agents.pid),
            host = COALESCE(excluded.host, agents.host),
            last_heartbeat = excluded.last_heartbeat,
            status = excluded.status",
        params![
            a.agent_id,
            a.worktree_id,
            a.intent_id,
            a.goal,
            a.pid,
            a.host,
            a.started_at.to_rfc3339(),
            a.last_heartbeat.to_rfc3339(),
            a.status,
        ],
    )?;
    Ok(())
}

impl Store {
    /// Run `f` inside `BEGIN IMMEDIATE` on the coordination store. Commits when `f` returns Ok.
    pub fn coord_tx<T>(&self, f: impl FnOnce(&CoordTx<'_>) -> Result<T>) -> Result<T> {
        let tx = Transaction::new_unchecked(&self.coord, TransactionBehavior::Immediate)?;
        let ctx = CoordTx { tx };
        let out = f(&ctx)?;
        ctx.tx.commit()?;
        Ok(out)
    }

    /// Path of the coordination database in use.
    pub fn coord_db_path(&self) -> std::path::PathBuf {
        self.coord_path.clone()
    }

    /// Id of the worktree this store was opened from.
    pub fn worktree_id(&self) -> String {
        match &self.git {
            Some(g) => g.worktree_id(),
            None => crate::GitContext::worktree_id_for(&self.repo),
        }
    }

    pub fn is_linked_worktree(&self) -> bool {
        self.git.as_ref().map(|g| g.is_linked).unwrap_or(false)
    }

    pub fn git_context(&self) -> Option<&crate::GitContext> {
        self.git.as_ref()
    }

    /// Delete expired leases; returns how many were removed.
    pub fn purge_expired_leases(&self) -> Result<usize> {
        let now = Utc::now().to_rfc3339();
        Ok(self
            .coord
            .execute("DELETE FROM leases WHERE expires_at <= ?1", params![now])?)
    }

    /// Every lease row recorded for an intent, **including expired ones** (used by recovery).
    pub fn leases_for_intent(&self, intent_id: &str) -> Result<Vec<Lease>> {
        let mut stmt = self
            .coord
            .prepare("SELECT json FROM leases WHERE intent_id = ?1 ORDER BY rowid")?;
        let rows = stmt.query_map(params![intent_id], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn count_expired_leases(&self) -> Result<usize> {
        let now = Utc::now().to_rfc3339();
        let n: i64 = self.coord.query_row(
            "SELECT COUNT(*) FROM leases WHERE expires_at <= ?1",
            params![now],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Refresh liveness of an agent in this worktree: agent row + its leases.
    /// With `extend_secs`, each lease's expiry is also pushed to `now + extend_secs`.
    pub fn heartbeat(
        &self,
        agent_id: &str,
        intent_id: Option<&str>,
        extend_secs: Option<u64>,
    ) -> Result<usize> {
        let now = Utc::now();
        let wt = self.worktree_id();
        self.coord_tx(|tx| {
            let rec = AgentRecord {
                agent_id: agent_id.to_string(),
                worktree_id: wt.clone(),
                intent_id: intent_id.map(str::to_string),
                goal: None,
                pid: Some(std::process::id()),
                host: hostname(),
                started_at: now,
                last_heartbeat: now,
                status: "active".into(),
            };
            tx.upsert_agent(&rec)?;
            let mut n = 0;
            for mut l in tx.active_leases()? {
                if l.agent_id == agent_id && l.worktree_id == wt {
                    l.heartbeat_at = Some(now);
                    if let Some(s) = extend_secs {
                        l.expires_at = now + chrono::Duration::seconds(s as i64);
                    }
                    tx.put_lease(&l)?;
                    n += 1;
                }
            }
            Ok(n)
        })
    }

    pub fn upsert_agent(&self, agent: &AgentRecord) -> Result<()> {
        upsert_agent_conn(&self.coord, agent)
    }

    pub fn list_agents(&self) -> Result<Vec<AgentRecord>> {
        let mut stmt = self.coord.prepare(
            "SELECT agent_id, worktree_id, intent_id, goal, pid, host, started_at, last_heartbeat, status
             FROM agents ORDER BY last_heartbeat DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(AgentRecord {
                agent_id: r.get(0)?,
                worktree_id: r.get(1)?,
                intent_id: r.get(2)?,
                goal: r.get(3)?,
                pid: r.get(4)?,
                host: r.get(5)?,
                started_at: parse_ts(&r.get::<_, String>(6)?),
                last_heartbeat: parse_ts(&r.get::<_, String>(7)?),
                status: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_agent(&self, agent_id: &str, worktree_id: &str) -> Result<()> {
        self.coord.execute(
            "DELETE FROM agents WHERE agent_id = ?1 AND worktree_id = ?2",
            params![agent_id, worktree_id],
        )?;
        Ok(())
    }

    pub fn upsert_worktree(&self, w: &WorktreeRecord) -> Result<()> {
        self.coord.execute(
            "INSERT INTO worktrees(worktree_id, path, branch, head, kind, registered_at, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(worktree_id) DO UPDATE SET
                path = excluded.path, branch = excluded.branch, head = excluded.head,
                kind = excluded.kind, last_seen = excluded.last_seen",
            params![
                w.worktree_id,
                w.path,
                w.branch,
                w.head,
                w.kind,
                w.registered_at.to_rfc3339(),
                w.last_seen.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_worktree_records(&self) -> Result<Vec<WorktreeRecord>> {
        let mut stmt = self.coord.prepare(
            "SELECT worktree_id, path, branch, head, kind, registered_at, last_seen
             FROM worktrees ORDER BY registered_at",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(WorktreeRecord {
                worktree_id: r.get(0)?,
                path: r.get(1)?,
                branch: r.get(2)?,
                head: r.get(3)?,
                kind: r.get(4)?,
                registered_at: parse_ts(&r.get::<_, String>(5)?),
                last_seen: parse_ts(&r.get::<_, String>(6)?),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Remove a worktree's coordination rows (leases, agents, registry). Never touches files.
    pub fn forget_worktree(&self, worktree_id: &str) -> Result<(usize, usize)> {
        self.coord_tx(|tx| {
            let l = tx.tx.execute(
                "DELETE FROM leases WHERE worktree_id = ?1",
                params![worktree_id],
            )?;
            let a = tx.tx.execute(
                "DELETE FROM agents WHERE worktree_id = ?1",
                params![worktree_id],
            )?;
            tx.tx.execute(
                "DELETE FROM worktrees WHERE worktree_id = ?1",
                params![worktree_id],
            )?;
            Ok((l, a))
        })
    }

    /// Schema step 3: move unexpired leases from the per-worktree index.db into the shared store.
    pub(crate) fn import_legacy_leases(&self) -> Result<usize> {
        let already: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'leases_migrated_at'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if already.is_some() {
            return Ok(0);
        }
        let now = Utc::now();
        let rows: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT json FROM leases WHERE expires_at > ?1")?;
            let it = stmt.query_map(params![now.to_rfc3339()], |r| r.get::<_, String>(0))?;
            it.collect::<std::result::Result<Vec<_>, _>>()?
        };
        let wt = self.worktree_id();
        let mut n = 0;
        for j in rows {
            let mut l: Lease = match serde_json::from_str(&j) {
                Ok(l) => l,
                Err(_) => continue,
            };
            if l.worktree_id.is_empty() {
                l.worktree_id = wt.clone();
            }
            if l.heartbeat_at.is_none() {
                l.heartbeat_at = Some(l.created_at);
            }
            let exists: i64 = self.coord.query_row(
                "SELECT COUNT(*) FROM leases WHERE id = ?1",
                params![l.id],
                |r| r.get(0),
            )?;
            if exists == 0 {
                put_lease_conn(&self.coord, &l)?;
                n += 1;
            }
        }
        self.conn.execute("DELETE FROM leases", [])?;
        self.conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('leases_migrated_at', ?1)",
            params![now.to_rfc3339()],
        )?;
        Ok(n)
    }
}

fn hostname() -> Option<String> {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("HOST").ok())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn git_init(dir: &std::path::Path) {
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap();
    }

    #[test]
    fn coord_db_lives_in_git_common_dir() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        let store = Store::init(dir.path()).unwrap();
        let p = store.coord_db_path();
        assert!(p.ends_with("agensrc/coord.db"), "{p:?}");
        assert!(p.to_string_lossy().contains(".git"));
        assert!(p.exists());
    }

    #[test]
    fn migrates_v2_index_leases_into_shared_store() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        let store = Store::init(dir.path()).unwrap();
        // fabricate a schema-2 state: lease only in index.db, no migration marker
        let now = Utc::now();
        let legacy = serde_json::json!({
            "id": "legacy1", "agent_id": "old-agent", "intent_id": "i0",
            "paths": ["src/old.rs"], "symbols": [],
            "created_at": now, "expires_at": now + chrono::Duration::hours(1)
        });
        store
            .conn
            .execute(
                "INSERT INTO leases(id, agent_id, intent_id, json, expires_at) VALUES ('legacy1','old-agent','i0',?1,?2)",
                params![legacy.to_string(), (now + chrono::Duration::hours(1)).to_rfc3339()],
            )
            .unwrap();
        store
            .conn
            .execute("DELETE FROM meta WHERE key = 'leases_migrated_at'", [])
            .unwrap();
        store
            .conn
            .execute(
                "UPDATE meta SET value = '2' WHERE key = 'schema_version'",
                [],
            )
            .unwrap();
        drop(store);

        let store = Store::open(dir.path()).unwrap();
        let leases = store.active_leases().unwrap();
        assert_eq!(leases.len(), 1);
        assert_eq!(leases[0].id, "legacy1");
        assert_eq!(leases[0].worktree_id, store.worktree_id());
        assert_eq!(leases[0].mode, LeaseMode::ExclusiveWrite);
        assert_eq!(leases[0].resource_kind, "path");
        let left: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM leases", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "legacy rows are moved, not duplicated");
        let v: String = store
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key='schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(v, "3");
        // idempotent
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.active_leases().unwrap().len(), 1);
    }

    #[test]
    fn heartbeat_refreshes_only_own_leases() {
        let dir = tempdir().unwrap();
        git_init(dir.path());
        let store = Store::init(dir.path()).unwrap();
        let now = Utc::now();
        let mk = |id: &str, agent: &str| Lease {
            id: id.into(),
            agent_id: agent.into(),
            intent_id: "i".into(),
            paths: vec!["a".into()],
            symbols: vec![],
            created_at: now - chrono::Duration::seconds(1000),
            expires_at: now + chrono::Duration::seconds(1000),
            worktree_id: store.worktree_id(),
            mode: LeaseMode::ExclusiveWrite,
            resource_kind: "path".into(),
            heartbeat_at: Some(now - chrono::Duration::seconds(1000)),
            branch: None,
        };
        store.put_lease(&mk("l1", "a1")).unwrap();
        store.put_lease(&mk("l2", "a2")).unwrap();
        assert_eq!(store.heartbeat("a1", None, Some(7200)).unwrap(), 1);
        let l1 = store.get_lease("l1").unwrap().unwrap();
        let l2 = store.get_lease("l2").unwrap().unwrap();
        assert!(l1.heartbeat_at.unwrap() > now - chrono::Duration::seconds(5));
        assert!(l1.expires_at > now + chrono::Duration::seconds(7000));
        assert!(l2.heartbeat_at.unwrap() < now - chrono::Duration::seconds(900));
        assert_eq!(store.list_agents().unwrap().len(), 1);
    }
}
