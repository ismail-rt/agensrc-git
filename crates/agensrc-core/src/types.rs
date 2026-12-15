use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IntentStatus {
    Open,
    Achieved,
    Abandoned,
    Superseded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Intent {
    pub id: String,
    pub goal: String,
    pub status: IntentStatus,
    pub acceptance: Vec<String>,
    pub constraints: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub session_ids: Vec<String>,
    pub agent_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Explore,
    Edit,
    Tool,
    Verify,
    Note,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvent {
    pub kind: EventKind,
    pub at: DateTime<Utc>,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub intent_id: String,
    pub agent_id: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub goal_summary: String,
    pub events: Vec<SessionEvent>,
    pub files_touched: Vec<String>,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    pub cost_usd: Option<f64>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Function,
    Class,
    Struct,
    Trait,
    Interface,
    Type,
    Module,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entity {
    pub id: String,
    pub path: String,
    pub name: String,
    pub kind: EntityKind,
    pub start_line: u32,
    pub end_line: u32,
    pub language: String,
    #[serde(default)]
    pub qualified_name: String,
    #[serde(default)]
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub start_byte: u32,
    #[serde(default)]
    pub end_byte: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityEdge {
    pub from_id: String,
    pub to_id: String,
    pub edge: String, // calls | imports | defines | references
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lease {
    pub id: String,
    pub agent_id: String,
    pub intent_id: String,
    pub paths: Vec<String>,
    pub symbols: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub id: String,
    pub intent_id: String,
    pub command: String,
    pub exit_code: i32,
    pub passed: bool,
    pub summary: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlastRadius {
    pub entity_count: usize,
    pub path_count: usize,
    pub packages: Vec<String>,
    pub entities: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeCheckResult {
    pub textual_clean: bool,
    pub semantic_risks: Vec<String>,
    pub overlapping_entities: Vec<String>,
    pub overlapping_paths: Vec<String>,
    pub contract_hits: Vec<String>,
    pub breaking_symbols: Vec<String>,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryStatus {
    pub shallow: bool,
    pub depth: Option<u64>,
    pub blobless: bool,
    pub treeless: bool,
    pub safe_for_blame: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyResult {
    pub ok: bool,
    pub checked: usize,
    pub failures: Vec<VerifyFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyFailure {
    pub commit: String,
    pub reason: String,
}
