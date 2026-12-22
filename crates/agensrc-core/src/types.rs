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
    /// Agent harness that drove the session (`codex`, `cursor`, `claude-code`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `HEAD` when the session started; recovery compares it with the current HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_head: Option<String>,
    /// Session this one continues after an interruption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumes: Option<String>,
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
    // Added for Swift/Kotlin. Existing languages never emit these kinds.
    Protocol,
    Enum,
    Extension,
    Actor,
    Property,
    Alias,
    Initializer,
    Object,
}

/// One declared parameter (Swift or Kotlin). Syntax-level only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamFact {
    /// Swift external argument label; `None` means "same as name", `Some("_")` means unlabeled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub name: String,
    #[serde(default)]
    pub ty: String,
    /// Source text of the default value, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default)]
    pub variadic: bool,
    /// Kotlin `val` / `var` constructor properties.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutability: Option<String>,
    /// Explicit visibility on a parameter / constructor property, when written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<String>,
}

/// Syntax-derived declaration facts. Nothing here is compiler-verified.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclFacts {
    /// Explicit access modifier text, or `None` when the source omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    /// Access level after applying the language default (Swift: internal, Kotlin: public).
    #[serde(default)]
    pub effective_access: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamFact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_type: Option<String>,
    /// Property / typealias target type text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_text: Option<String>,
    /// Swift `async`, Kotlin `suspend`.
    #[serde(default)]
    pub is_async: bool,
    #[serde(default)]
    pub throws: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generics: Option<String>,
    /// Supertypes / conformances / interfaces as written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inherits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<String>,
    /// Inside `#if` (Swift) conditional compilation.
    #[serde(default)]
    pub conditional: bool,
    /// Heuristic labels such as `swiftui_view`, `composable`, `room_entity`. Always inferred.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Build-module dependencies (SwiftPM target deps, Gradle `project(":x")` / coordinates).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    /// Enclosing package / module path when known (Kotlin package).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// `syntax` for tree-sitter facts. Never `compiler`.
    #[serde(default = "default_confidence")]
    pub confidence: String,
}

fn default_confidence() -> String {
    "syntax".into()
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
    /// Present only for languages with structured declaration extraction (Swift, Kotlin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<DeclFacts>,
}

/// Explicit statement that analysis was partial, fell back, or hit unsupported syntax.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub path: String,
    pub language: String,
    /// `parse_error` | `parse_uncertain` | `regex_fallback` | `unsupported_syntax` | `unresolved_reference` | `info`
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub line: u32,
}

/// One classified public-API change found by structured diffing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiChange {
    pub path: String,
    pub symbol: String,
    /// removed | renamed | signature_changed | label_changed | param_type_changed |
    /// return_type_changed | access_changed | async_added | throws_added | suspend_changed |
    /// nullability_changed | default_changed | protocol_requirement_added |
    /// conformance_removed | initializer_changed | serialization_name_changed |
    /// room_entity_changed | data_class_constructor_changed
    pub kind: String,
    /// `breaking` (callers or conformers can stop compiling) or `risk` (behavior or review concern).
    pub severity: String,
    pub detail: String,
    pub old_signature: String,
    pub new_signature: String,
    /// Always `syntax` today. A rename pairing is additionally `inferred`.
    pub confidence: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rename_candidate: Option<String>,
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
    /// Worktree that holds the lease (empty for leases written before schema 3).
    #[serde(default)]
    pub worktree_id: String,
    #[serde(default)]
    pub mode: LeaseMode,
    /// path | symbol | schema | feature | generated | lockfile | build_config
    #[serde(default = "default_resource_kind")]
    pub resource_kind: String,
    /// Last liveness signal; `None` on pre-schema-3 leases (treated as `created_at`).
    #[serde(default)]
    pub heartbeat_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub branch: Option<String>,
}

fn default_resource_kind() -> String {
    "path".into()
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LeaseMode {
    /// Reads/reviews; compatible with other shared_read leases.
    SharedRead,
    /// Edits; conflicts with every other overlapping lease from another agent or worktree.
    #[default]
    ExclusiveWrite,
}

impl LeaseMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            LeaseMode::SharedRead => "shared_read",
            LeaseMode::ExclusiveWrite => "exclusive_write",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "shared_read" | "shared-read" | "read" => Some(LeaseMode::SharedRead),
            "exclusive_write" | "exclusive-write" | "write" | "exclusive" => {
                Some(LeaseMode::ExclusiveWrite)
            }
            _ => None,
        }
    }
}

/// An agent registered in the shared coordination store (one row per agent per worktree).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRecord {
    pub agent_id: String,
    pub worktree_id: String,
    #[serde(default)]
    pub intent_id: Option<String>,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub host: Option<String>,
    pub started_at: DateTime<Utc>,
    pub last_heartbeat: DateTime<Utc>,
    /// active | idle | ended
    pub status: String,
}

/// A git worktree known to agensrc (main or linked).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeRecord {
    pub worktree_id: String,
    pub path: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub head: Option<String>,
    /// main | linked
    pub kind: String,
    pub registered_at: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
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
    /// Provider evidence (`xcode`, `gradle`, ...). `None` for plain `evidence --command` records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// build | test | analyze | lint | connected-test
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// See `agensrc-evidence`: `build_passed`, `tests_failed`, `unavailable`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Working-tree state the evidence was produced against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SnapshotRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// Identifies the exact source state a piece of evidence belongs to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotRef {
    pub id: String,
    pub head: String,
    pub dirty: bool,
    pub changed_files: usize,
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
    /// Structured, classified API changes (Swift/Kotlin). Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub api_changes: Vec<ApiChange>,
    /// Limits of the analysis that ran (parse errors, unsupported syntax, inferred relations).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub analysis_notes: Vec<String>,
    /// JSON Schema compatibility reports for changed schema files (opt-in via `schema_compat`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schema_reports: Vec<SchemaReport>,
}

/// One structural change between two versions of a JSON Schema.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaChange {
    /// JSON pointer into the (reference-resolved) schema, e.g. `/properties/age/type`.
    pub pointer: String,
    pub kind: String,
    /// Effect on data written under the OLD schema when read with the NEW one.
    pub backward: String,
    /// Effect on data written under the NEW schema when read with the OLD one.
    pub forward: String,
    /// Severity under the requested direction: compatible | potentially_breaking | breaking | unsupported | unknown.
    pub severity: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaReport {
    pub path: String,
    /// backward | forward | full
    pub direction: String,
    /// compatible | potentially_breaking | breaking | unsupported | unknown
    pub outcome: String,
    pub changes: Vec<SchemaChange>,
    /// Limits of the analysis (unsupported keywords present, unresolved refs, positional matching, ...).
    pub caveats: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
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
