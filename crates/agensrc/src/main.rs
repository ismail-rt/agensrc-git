use agensrc_core::{
    find_repo_root, install_hooks, load_policy, EventKind, IntentStatus, LeaseMode, Store,
};
use agensrc_git::GitRepo;
use agensrc_graph::{
    ask_callees, ask_callers, ask_contracts, ask_entity, ask_importers, ask_imports, ask_owners,
    ask_references, ask_search, ask_what_changed, blast_radius, expand_paths_via_graph,
    GraphIndexer,
};
use agensrc_land::{repair_advice, EvidenceService, LandService, MergeCheckService};
use agensrc_lease::{ClaimRequest, LeaseConflictError, LeaseService, WaitPolicy};
use agensrc_session::{IntentService, SessionService};
use anyhow::Result;
use clap::{Parser, Subcommand};
use std::env;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "agensrc", version, about = "Source for agents — on git")]
struct Cli {
    #[arg(long, global = true)]
    repo: Option<PathBuf>,
    #[arg(long, global = true, default_value = "false")]
    json: bool,
    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Attach agensrc to a git repository (soft by default; --enforce for hooks + land policy)
    Init {
        /// Install hooks and turn on land / bare-commit policy
        #[arg(long, default_value_t = false)]
        enforce: bool,
        /// Also set up Codex: managed AGENTS.md block + project .codex/config.toml (see `codex setup`)
        #[arg(long, default_value_t = false)]
        codex: bool,
    },
    /// Codex integration (project-scoped; never touches ~/.codex)
    Codex {
        #[command(subcommand)]
        op: CodexOp,
    },
    /// Install / refresh git + harness hooks
    Hooks {
        #[command(subcommand)]
        op: HooksOp,
    },
    /// Refresh the code graph
    Map,
    /// Supported languages, parsers, and detected optional toolchains
    Languages,
    /// Cross-platform feature parity from .agensrc/features.yaml
    Parity {
        #[command(subcommand)]
        op: ParityOp,
    },
    /// JSON Schema: discover, validate, diff, compatibility and impact (local $refs only)
    Schema {
        #[command(subcommand)]
        op: SchemaOp,
    },
    /// Query the code graph
    Ask {
        #[command(subcommand)]
        query: AskQuery,
    },
    /// Start an intent + session
    Begin {
        #[arg(long)]
        goal: String,
        #[arg(long, default_value = "agensrc/cli")]
        agent: String,
        #[arg(long = "acceptance")]
        acceptance: Vec<String>,
        #[arg(long = "constraint")]
        constraints: Vec<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        provider: Option<String>,
        /// Agent harness driving this session (codex, cursor, claude-code); or $AGENSRC_HARNESS
        #[arg(long)]
        harness: Option<String>,
    },
    Intent {
        #[command(subcommand)]
        op: IntentOp,
    },
    Session {
        #[command(subcommand)]
        op: SessionOp,
    },
    Lease {
        #[command(subcommand)]
        op: LeaseOp,
    },
    Claim {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        intent: String,
        #[arg(long = "path")]
        paths: Vec<String>,
        #[arg(long = "symbol")]
        symbols: Vec<String>,
        #[arg(long, default_value = "fail")]
        on_conflict: String,
        /// exclusive_write (default) or shared_read
        #[arg(long, default_value = "exclusive_write")]
        mode: String,
        /// Override inferred resource kind (path, symbol, schema, feature, ...)
        #[arg(long)]
        resource_kind: Option<String>,
        /// Release conflicting leases first if all holders are stale or orphaned
        #[arg(long)]
        reclaim_stale: bool,
    },
    /// Git worktrees: list, status, register, cross-worktree conflicts, cleanup
    Worktree {
        #[command(subcommand)]
        op: WorktreeOp,
    },
    /// Agents registered in the shared coordination store
    Agents {
        #[command(subcommand)]
        op: AgentsOp,
    },
    /// Leases across all worktrees of this repository
    Leases {
        #[command(subcommand)]
        op: LeasesOp,
    },
    Serialize {
        #[arg(long)]
        agent: String,
        #[arg(long = "path")]
        paths: Vec<String>,
        #[arg(long = "symbol")]
        symbols: Vec<String>,
    },
    #[command(name = "commute-check")]
    CommuteCheck {
        #[arg(long = "path-a")]
        path_a: Vec<String>,
        #[arg(long = "path-b")]
        path_b: Vec<String>,
        #[arg(long = "symbol-a")]
        symbol_a: Vec<String>,
        #[arg(long = "symbol-b")]
        symbol_b: Vec<String>,
    },
    /// Run gate commands or provider evidence (Xcode, Gradle) bound to a source snapshot.
    /// Plain form: `evidence --intent I --command C` or `--policy`.
    #[command(args_conflicts_with_subcommands = true)]
    Evidence {
        #[arg(long)]
        intent: Option<String>,
        #[arg(long)]
        command: Option<String>,
        #[arg(long)]
        policy: bool,
        #[command(subcommand)]
        sub: Option<EvidenceSub>,
    },
    #[command(name = "merge-check")]
    MergeCheck {
        #[arg(long)]
        ours: Option<String>,
        #[arg(long)]
        theirs: Option<String>,
    },
    #[command(name = "blast-radius")]
    BlastRadius {
        #[arg(long = "path")]
        paths: Vec<String>,
    },
    Land {
        #[arg(long)]
        intent: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        skip_evidence: bool,
        #[arg(long)]
        force: bool,
    },
    Repair {
        #[arg(long)]
        ours: Option<String>,
        #[arg(long)]
        theirs: Option<String>,
    },
    History {
        #[command(subcommand)]
        op: HistoryOp,
    },
    /// Verify land trailers on a commit range
    Verify {
        #[arg(long, default_value = "HEAD")]
        range: String,
    },
    /// Show the effective policy; `policy explain` evaluates profile rules against the current changes
    Policy {
        #[command(subcommand)]
        op: Option<PolicyOp>,
    },
}

#[derive(Subcommand)]
enum PolicyOp {
    /// Evaluate impact rules and the parity gate against the working-tree changes. Exit 1 if blocked.
    Explain {
        /// Intent whose evidence satisfies the rules (default: latest open intent)
        #[arg(long)]
        intent: Option<String>,
    },
    /// List the policy profiles and what each sets
    Profiles,
}

#[derive(clap::Args, Clone)]
struct SchemaCmpArgs {
    /// Schema file in the repository; compared against `--base` (default HEAD)
    #[arg(long)]
    path: Option<String>,
    /// Revision to compare the working-tree file against
    #[arg(long, default_value = "HEAD")]
    base: String,
    /// Compare two files instead (relative to the current directory)
    #[arg(long, requires = "new")]
    old: Option<String>,
    #[arg(long, requires = "old")]
    new: Option<String>,
    /// backward | forward | full (default: policy `schema_direction`, else full)
    #[arg(long)]
    direction: Option<String>,
}

#[derive(Subcommand)]
enum ParityOp {
    /// Write a starter .agensrc/features.yaml (never overwrites without --force)
    Init {
        #[arg(long)]
        force: bool,
    },
    /// Features and the statuses written in the manifest (no file checks)
    List,
    /// Manifest claims checked against files on disk
    Status {
        #[arg(long)]
        feature: Option<String>,
    },
    /// Gate: exit 1 on errors (and on warnings with --strict)
    Check {
        #[arg(long)]
        strict: bool,
    },
    /// Manifest changes since a revision, and features changed on some platforms but not others
    Diff {
        #[arg(long, default_value = "HEAD")]
        base: String,
    },
    /// Report as terminal text, markdown (for PR comments) or json
    Report {
        #[arg(long, default_value = "terminal")]
        format: String,
    },
    /// One feature: status, drift and schema compatibility of its schemas
    Feature { id: String },
}

#[derive(Subcommand)]
enum SchemaOp {
    /// List JSON Schema files in the repository
    Discover,
    /// Check a schema document; with --instance also validate JSON documents against it
    Validate {
        schema: String,
        #[arg(long)]
        instance: Vec<String>,
    },
    /// List structural changes between two versions of a schema (informational, exit 0)
    Diff(SchemaCmpArgs),
    /// Verdict for the same comparison. Exit 0 compatible, 2 potentially_breaking, 1 breaking, 3 unknown/unsupported
    Compatibility(SchemaCmpArgs),
    /// Compatibility plus textual impact: files that mention the schema or changed properties
    Impact(SchemaCmpArgs),
}

#[derive(Subcommand)]
enum EvidenceSub {
    /// xcodebuild build / test / analyze, parsed from the .xcresult
    Xcode {
        #[command(subcommand)]
        op: XcodeOp,
    },
    /// Gradle build / test / lint / connected-test (Android and JVM)
    Gradle {
        #[command(subcommand)]
        op: GradleOp,
    },
    /// Evidence recorded for an intent, with freshness against the current tree
    List {
        #[arg(long)]
        intent: String,
    },
}

#[derive(clap::Args, Clone)]
struct CommonEvidenceArgs {
    /// Intent to attach to (default: the latest open intent)
    #[arg(long)]
    intent: Option<String>,
    /// Print the result without storing it
    #[arg(long)]
    no_record: bool,
    #[arg(long)]
    timeout_secs: Option<u64>,
}

#[derive(clap::Args, Clone)]
struct XcodeArgs {
    #[command(flatten)]
    common: CommonEvidenceArgs,
    #[arg(long)]
    workspace: Option<String>,
    #[arg(long)]
    project: Option<String>,
    #[arg(long)]
    scheme: Option<String>,
    #[arg(long)]
    destination: Option<String>,
    #[arg(long)]
    configuration: Option<String>,
    /// Extra xcodebuild arguments after `--`
    #[arg(last = true)]
    extra: Vec<String>,
}

#[derive(clap::Args, Clone)]
struct GradleArgs {
    #[command(flatten)]
    common: CommonEvidenceArgs,
    #[arg(long)]
    project_dir: Option<String>,
    /// Override the Gradle task(s)
    #[arg(long)]
    task: Option<String>,
    #[arg(last = true)]
    extra: Vec<String>,
}

#[derive(Subcommand)]
enum XcodeOp {
    Build(XcodeArgs),
    Test(XcodeArgs),
    Analyze(XcodeArgs),
    /// Detect Xcode, simulators and projects (no build)
    Status,
}

#[derive(Subcommand)]
enum GradleOp {
    Build(GradleArgs),
    Test(GradleArgs),
    Lint(GradleArgs),
    #[command(name = "connected-test")]
    ConnectedTest(GradleArgs),
    /// Detect Gradle, JDK, Android SDK and devices (no build)
    Status,
}

#[derive(Subcommand)]
enum CodexOp {
    /// Add the managed AGENTS.md block and project MCP config (idempotent)
    Setup {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        no_agents_md: bool,
        #[arg(long)]
        no_mcp_config: bool,
        /// Command Codex should run for the MCP server
        #[arg(long, default_value = "agensrc-mcp")]
        mcp_command: String,
    },
    /// What is configured (read-only)
    Status,
    /// Diagnose the setup; exits 1 on failures (read-only)
    Doctor,
    /// Remove only what `setup` added
    Remove {
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum HooksOp {
    /// Install commit-msg, pre-push, Cursor + Claude harness hooks
    Install,
}

#[derive(Subcommand)]
enum AskQuery {
    Search {
        query: String,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    Entity {
        id_or_name: String,
    },
    Callers {
        id_or_name: String,
    },
    Callees {
        id_or_name: String,
    },
    References {
        id_or_name: String,
    },
    Imports {
        id_or_name: String,
    },
    Importers {
        id_or_name: String,
    },
    Owners {
        path: String,
    },
    Contracts,
    /// What the analysis could not do (parse errors, unsupported syntax, regex fallback)
    Diagnostics {
        #[arg(long)]
        path: Option<String>,
    },
    #[command(name = "what-changed")]
    WhatChanged {
        #[arg(long)]
        intent: Option<String>,
    },
}

#[derive(Subcommand)]
enum IntentOp {
    Get { id: String },
    List,
    Status {
        id: String,
        #[arg(value_enum)]
        status: StatusArg,
    },
}

#[derive(Clone, clap::ValueEnum)]
enum StatusArg {
    Open,
    Achieved,
    Abandoned,
    Superseded,
}

#[derive(Subcommand)]
enum SessionOp {
    Event {
        id: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        detail: String,
        #[arg(long)]
        path: Option<String>,
    },
    End { id: String },
    Get { id: String },
    /// Find unfinished work after an interruption; resume or abandon it
    Recover {
        #[arg(long)]
        agent: Option<String>,
        /// Also list achieved/abandoned intents
        #[arg(long)]
        all: bool,
        /// Re-import sessions from .agensrc/sessions/*.json (after index.db loss)
        #[arg(long)]
        rebuild: bool,
        /// Continue this intent (opens a continuation session if the last one ended)
        #[arg(long, conflicts_with = "abandon")]
        resume: Option<String>,
        /// With --resume: re-claim expired leases whose paths are still free
        #[arg(long)]
        reclaim: bool,
        /// With --resume: lease extension in seconds (default: policy lease_ttl_secs)
        #[arg(long)]
        extend_secs: Option<u64>,
        /// Abandon this intent: end sessions, release leases (files untouched)
        #[arg(long)]
        abandon: Option<String>,
        #[arg(long)]
        harness: Option<String>,
    },
}

#[derive(Subcommand)]
enum LeaseOp {
    Claim {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        intent: String,
        #[arg(long = "path")]
        paths: Vec<String>,
        #[arg(long = "symbol")]
        symbols: Vec<String>,
        #[arg(long, default_value = "exclusive_write")]
        mode: String,
        #[arg(long)]
        resource_kind: Option<String>,
        #[arg(long)]
        reclaim_stale: bool,
    },
    Release {
        id: String,
    },
    List,
}

#[derive(Subcommand)]
enum WorktreeOp {
    /// All git worktrees with agensrc state (leases, agents, enforcement)
    List,
    /// Current worktree: leases, other worktrees' leases, conflicts, warnings
    Status,
    /// Record the current worktree in the shared store
    Register {
        /// Copy the main worktree's policy into a linked worktree that has none
        #[arg(long)]
        bootstrap: bool,
    },
    /// Overlapping leases / uncommitted edits across worktrees
    Conflicts,
    /// Remove dead coordination rows (dry run unless --apply; never touches files)
    Cleanup {
        #[arg(long)]
        apply: bool,
        /// Also release leases whose holder stopped heart-beating
        #[arg(long)]
        include_stale: bool,
    },
}

#[derive(Subcommand)]
enum AgentsOp {
    List,
    Status {
        #[arg(long)]
        agent: Option<String>,
    },
    /// Refresh this agent's liveness (and optionally extend its leases)
    Heartbeat {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        intent: Option<String>,
        /// Push lease expiry to now + SECS
        #[arg(long)]
        extend_secs: Option<u64>,
    },
}

#[derive(Subcommand)]
enum LeasesOp {
    List {
        #[arg(long)]
        agent: Option<String>,
        /// Only leases held from the current worktree
        #[arg(long)]
        mine: bool,
    },
    /// Release leases of dead holders (dry run unless --apply)
    Reclaim {
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Subcommand)]
enum HistoryOp {
    Status,
    Log {
        #[arg(long, default_value_t = 20)]
        n: usize,
        #[arg(long)]
        path: Option<String>,
    },
    Blame {
        path: String,
    },
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let cwd = env::current_dir()?;
    let repo = match &cli.repo {
        Some(p) => p.clone(),
        None => find_repo_root(&cwd).unwrap_or(cwd),
    };
    let json = cli.json;

    match cli.cmd {
        Commands::Init { enforce, codex } => {
            let store = Store::init_with(&repo, enforce)?;
            let codex_report = if codex {
                Some(agensrc_core::codex::setup(&repo, &agensrc_core::codex::CodexOptions::default())?)
            } else {
                None
            };
            let msg = if enforce {
                format!(
                    "initialized agensrc in {} (hooks + policy on)",
                    store.repo.display()
                )
            } else {
                format!(
                    "initialized agensrc in {} (policy off · map/ask ready)",
                    store.repo.display()
                )
            };
            print_out(
                json,
                &serde_json::json!({
                    "ok": true,
                    "repo": store.repo,
                    "agensrc": store.repo.join(".agensrc"),
                    "enforce": enforce,
                    "hooks": if enforce { "installed" } else { "skipped" },
                    "codex": codex_report,
                }),
                &msg,
            );
        }
        Commands::Codex { op } => match op {
            CodexOp::Setup {
                dry_run,
                no_agents_md,
                no_mcp_config,
                mcp_command,
            } => {
                // soft init so map/ask/claim work; never enables enforcement
                let initialized = Store::open(&repo).is_ok();
                if !initialized && !dry_run {
                    Store::init_with(&repo, false)?;
                }
                let mut r = agensrc_core::codex::setup(
                    &repo,
                    &agensrc_core::codex::CodexOptions {
                        dry_run,
                        agents_md: !no_agents_md,
                        mcp_config: !no_mcp_config,
                        mcp_command,
                    },
                )?;
                if !initialized {
                    r.actions.insert(
                        0,
                        agensrc_core::codex::CodexAction {
                            target: ".agensrc/".into(),
                            action: "init".into(),
                            detail: "soft init (policy off, no hooks)".into(),
                        },
                    );
                }
                let human: Vec<String> = r
                    .actions
                    .iter()
                    .map(|a| format!("{}{:<8} {}  {}", if dry_run { "(dry-run) " } else { "" }, a.action, a.target, a.detail))
                    .collect();
                print_out(json, &r, &human.join("\n"));
            }
            CodexOp::Status => {
                let s = agensrc_core::codex::status(&repo)?;
                print_out(
                    json,
                    &s,
                    &format!(
                        "init={} AGENTS.md={} .codex/config.toml={} hooks={} codex={} mcp={}",
                        s.initialized,
                        s.agents_md,
                        s.project_config,
                        s.hooks_installed,
                        s.codex_binary.is_some(),
                        s.mcp_binary.is_some()
                    ),
                );
            }
            CodexOp::Doctor => {
                let d = agensrc_core::codex::doctor(&repo)?;
                let human: Vec<String> = d
                    .checks
                    .iter()
                    .map(|c| {
                        format!(
                            "[{:<4}] {:<14} {}{}",
                            c.status,
                            c.id,
                            c.message,
                            c.fix.as_ref().map(|f| format!("\n         fix: {f}")).unwrap_or_default()
                        )
                    })
                    .collect();
                print_out(json, &d, &human.join("\n"));
                if !d.ok {
                    std::process::exit(1);
                }
            }
            CodexOp::Remove { dry_run } => {
                let r = agensrc_core::codex::remove(&repo, dry_run)?;
                let human: Vec<String> = r
                    .actions
                    .iter()
                    .map(|a| format!("{}{:<9} {}  {}", if dry_run { "(dry-run) " } else { "" }, a.action, a.target, a.detail))
                    .collect();
                print_out(json, &r, &human.join("\n"));
            }
        },
        Commands::Hooks { op } => match op {
            HooksOp::Install => {
                install_hooks(&repo)?;
                print_out(
                    json,
                    &serde_json::json!({"ok": true}),
                    "hooks installed (.agensrc/hooks, core.hooksPath, Cursor/Claude)",
                );
            }
        },
        Commands::Parity { op } => {
            use agensrc_parity as parity;
            let mpath = repo.join(parity::MANIFEST_PATH);
            if let ParityOp::Init { force } = &op {
                if mpath.exists() && !*force {
                    anyhow::bail!("{} already exists (use --force to overwrite)", parity::MANIFEST_PATH);
                }
                std::fs::create_dir_all(mpath.parent().unwrap())?;
                std::fs::write(&mpath, parity::TEMPLATE)?;
                print_out(
                    json,
                    &serde_json::json!({"created": parity::MANIFEST_PATH}),
                    &format!("wrote {}; edit it, then run `agensrc parity status`", parity::MANIFEST_PATH),
                );
                return Ok(());
            }
            let manifest = parity::Manifest::load(&repo)?;
            let files = parity::list_files(&repo);
            let store = Store::open(&repo).ok().filter(|s| s.entity_count().unwrap_or(0) > 0);
            let lookup = store.as_ref().map(|s| {
                move |name: &str| s.find_entities_by_name(name).map(|v| !v.is_empty()).unwrap_or(false)
            });
            let lookup_ref: Option<&dyn Fn(&str) -> bool> = lookup.as_ref().map(|f| f as &dyn Fn(&str) -> bool);
            match op {
                ParityOp::Init { .. } => unreachable!(),
                ParityOp::List => {
                    let rows: Vec<serde_json::Value> = manifest
                        .features
                        .iter()
                        .map(|f| {
                            serde_json::json!({
                                "id": f.id, "name": f.name, "owner": f.owner,
                                "status": f.status, "require": f.require,
                                "platforms": f.platforms.iter().map(|(p, e)| (p.clone(), e.status.as_str())).collect::<std::collections::BTreeMap<_, _>>(),
                            })
                        })
                        .collect();
                    let human: Vec<String> = manifest
                        .features
                        .iter()
                        .map(|f| {
                            format!(
                                "{:<24} {}",
                                f.id,
                                f.platforms.iter().map(|(p, e)| format!("{p}={}", e.status.as_str())).collect::<Vec<_>>().join("  ")
                            )
                        })
                        .collect();
                    print_out(json, &rows, &human.join("\n"));
                }
                ParityOp::Status { feature } => {
                    let r = parity::status(&manifest, &files, lookup_ref, feature.as_deref())?;
                    print_out(json, &r, &parity::render_terminal(&r));
                }
                ParityOp::Check { strict } => {
                    let r = parity::status(&manifest, &files, lookup_ref, None)?;
                    print_out(json, &r, &parity::render_terminal(&r));
                    if r.summary.errors > 0 || (strict && r.summary.warnings > 0) {
                        std::process::exit(1);
                    }
                }
                ParityOp::Report { format } => {
                    let r = parity::status(&manifest, &files, lookup_ref, None)?;
                    match format.as_str() {
                        "json" => println!("{}", serde_json::to_string_pretty(&r)?),
                        "markdown" | "md" => println!("{}", parity::render_markdown(&r)),
                        "terminal" if json => println!("{}", serde_json::to_string_pretty(&r)?),
                        "terminal" => print!("{}", parity::render_terminal(&r)),
                        other => anyhow::bail!("--format must be terminal, markdown or json (got {other})"),
                    }
                }
                ParityOp::Diff { base } => {
                    let (changes, drift) = parity_diff(&repo, &manifest, &base)?;
                    let mut human = vec![format!("manifest changes since {base}: {}", changes.len())];
                    for c in &changes {
                        human.push(format!(
                            "  {} {}{} {} -> {}",
                            c.kind,
                            c.feature,
                            c.platform.as_ref().map(|p| format!("/{p}")).unwrap_or_default(),
                            c.from.clone().unwrap_or_else(|| "-".into()),
                            c.to.clone().unwrap_or_else(|| "-".into())
                        ));
                    }
                    human.push(format!("features changed on some platforms only: {}", drift.iter().filter(|d| !d.untouched.is_empty()).count()));
                    for d in &drift {
                        human.push(format!(
                            "  {}: touched [{}], untouched [{}]{}",
                            d.feature,
                            d.touched.join(", "),
                            d.untouched.join(", "),
                            if d.schemas_changed.is_empty() { String::new() } else { format!(", schemas changed: {}", d.schemas_changed.join(", ")) }
                        ));
                    }
                    print_out(json, &serde_json::json!({"base": base, "manifest_changes": changes, "drift": drift}), &human.join("\n"));
                }
                ParityOp::Feature { id } => {
                    let r = parity::status(&manifest, &files, lookup_ref, Some(&id))?;
                    let f = manifest.feature(&id).unwrap();
                    let git = GitRepo::open(&repo).ok();
                    let policy = load_policy(&repo);
                    let mut schema_reports = Vec::new();
                    for sp in &f.schemas {
                        if let Ok((rep, _)) = schema_compare(
                            &repo,
                            git.as_ref(),
                            &policy,
                            &SchemaCmpArgs { path: Some(sp.clone()), base: "HEAD".into(), old: None, new: None, direction: None },
                        ) {
                            schema_reports.push(rep);
                        }
                    }
                    let mut human = parity::render_terminal(&r);
                    for rep in &schema_reports {
                        human.push_str(&format!("schema {}: {} vs HEAD\n", rep.path, rep.outcome));
                    }
                    print_out(
                        json,
                        &serde_json::json!({"status": r, "feature": f, "schema_reports": schema_reports}),
                        &human,
                    );
                }
            }
        }
        Commands::Schema { op } => {
            let policy = load_policy(&repo);
            let git = GitRepo::open(&repo).ok();
            let fs_read = |p: &str| std::fs::read_to_string(repo.join(p)).ok();
            match op {
                SchemaOp::Discover => {
                    let found = agensrc_graph::schema::discover(&repo);
                    let human: Vec<String> = found
                        .iter()
                        .map(|f| format!("{}  ({}, {} refs)", f.path, f.why, f.refs))
                        .collect();
                    print_out(
                        json,
                        &found,
                        &if found.is_empty() { "no JSON Schema files found".to_string() } else { human.join("\n") },
                    );
                }
                SchemaOp::Validate { schema, instance } => {
                    let v = agensrc_graph::schema::validate_schema(&schema, &fs_read);
                    let mut instances = Vec::new();
                    for i in &instance {
                        let text = std::fs::read_to_string(i)
                            .or_else(|_| std::fs::read_to_string(repo.join(i)))
                            .map_err(|e| anyhow::anyhow!("cannot read instance {i}: {e}"))?;
                        let doc: serde_json::Value = serde_json::from_str(&text)
                            .map_err(|e| anyhow::anyhow!("instance {i} is not valid JSON: {e}"))?;
                        let r = agensrc_graph::schema::validate_instance(&schema, &fs_read, &doc);
                        instances.push((i.clone(), r));
                    }
                    let all_ok = v.valid && instances.iter().all(|(_, r)| r.valid);
                    let payload = serde_json::json!({
                        "schema": v,
                        "instances": instances.iter().map(|(p, r)| serde_json::json!({"instance": p, "result": r})).collect::<Vec<_>>(),
                        "ok": all_ok,
                    });
                    let mut human = vec![format!("{}: {}", schema, if v.valid { "valid schema" } else { "INVALID schema" })];
                    human.extend(v.errors.iter().map(|e| format!("  error: {e}")));
                    human.extend(v.warnings.iter().map(|e| format!("  warning: {e}")));
                    for (p, r) in &instances {
                        human.push(format!(
                            "{p}: {}{}",
                            if r.valid { "valid" } else { "INVALID" },
                            if r.complete { "" } else { " (incomplete: some keywords not checked)" }
                        ));
                        human.extend(r.errors.iter().map(|e| format!("  {} {}", e.pointer, e.message)));
                        human.extend(r.skipped.iter().map(|s| format!("  not checked: {s}")));
                    }
                    print_out(json, &payload, &human.join("\n"));
                    if !all_ok {
                        std::process::exit(1);
                    }
                }
                SchemaOp::Diff(a) => {
                    let (report, _) = schema_compare(&repo, git.as_ref(), &policy, &a)?;
                    print_out(json, &report, &schema_human(&report));
                }
                SchemaOp::Compatibility(a) => {
                    let (report, _) = schema_compare(&repo, git.as_ref(), &policy, &a)?;
                    print_out(json, &report, &schema_human(&report));
                    let code = match report.outcome.as_str() {
                        "compatible" => 0,
                        "potentially_breaking" => 2,
                        "breaking" => 1,
                        _ => 3,
                    };
                    if code != 0 {
                        std::process::exit(code);
                    }
                }
                SchemaOp::Impact(a) => {
                    let (report, new_text) = schema_compare(&repo, git.as_ref(), &policy, &a)?;
                    let imp = agensrc_graph::schema::impact(&repo, &report.path, &report, new_text.as_deref());
                    let mut human = vec![schema_human(&report)];
                    human.push(format!("{} file reference(s) to the schema", imp.references.len()));
                    for h in imp.references.iter().take(20) {
                        human.push(format!("  {}:{}  {}", h.file, h.line, h.text));
                    }
                    for p in &imp.property_impact {
                        human.push(format!("property `{}` [{}]: {} textual match(es)", p.property, p.severity, p.hits.len()));
                        for h in p.hits.iter().take(5) {
                            human.push(format!("  {}:{}  {}", h.file, h.line, h.text));
                        }
                    }
                    human.extend(imp.caveats.iter().map(|c| format!("note: {c}")));
                    print_out(json, &serde_json::json!({"report": report, "impact": imp}), &human.join("\n"));
                }
            }
        }
        Commands::Languages => {
            let rows = agensrc_graph::language_support();
            let human: Vec<String> = rows
                .iter()
                .map(|r| {
                    format!(
                        "{:<11} {:<24} facts={} assist={}",
                        r.id,
                        r.parser,
                        r.structured_facts,
                        r.compiler_assist
                            .as_ref()
                            .map(|a| format!("{}:{}", a.tool, if a.available { "found(unused)" } else { "missing" }))
                            .unwrap_or_else(|| "-".into())
                    )
                })
                .collect();
            print_out(json, &rows, &human.join("\n"));
        }
        Commands::Map => {
            let store = Store::ensure_initialized(&repo)?;
            let stats = GraphIndexer::map_repo(&store)?;
            let mut human = format!(
                "mapped {} files ({} unchanged), {} entities, {} edges",
                stats.files, stats.skipped_unchanged, stats.entities, stats.edges
            );
            if !stats.diagnostics.is_empty() {
                human.push_str(&format!(
                    "\n{} analysis diagnostics (run `agensrc ask diagnostics`)",
                    stats.diagnostics.len()
                ));
            }
            print_out(json, &stats, &human);
        }
        Commands::Ask { query } => {
            let store = Store::ensure_initialized(&repo)?;
            match query {
                AskQuery::Search { query, limit } => {
                    let r = ask_search(&store, &query, limit)?;
                    print_out(json, &r, &format!("{} hits", r.len()));
                }
                AskQuery::Entity { id_or_name } => {
                    let r = ask_entity(&store, &id_or_name)?;
                    print_out(json, &r, &format!("{} entities", r.len()));
                }
                AskQuery::Callers { id_or_name } => {
                    let r = ask_callers(&store, &id_or_name)?;
                    print_out(json, &r, &format!("{} callers", r.len()));
                }
                AskQuery::Callees { id_or_name } => {
                    let r = ask_callees(&store, &id_or_name)?;
                    print_out(json, &r, &format!("{} callees", r.len()));
                }
                AskQuery::References { id_or_name } => {
                    let r = ask_references(&store, &id_or_name)?;
                    print_out(json, &r, &format!("{} references", r.len()));
                }
                AskQuery::Imports { id_or_name } => {
                    let r = ask_imports(&store, &id_or_name)?;
                    print_out(json, &r, &format!("{} imports", r.len()));
                }
                AskQuery::Importers { id_or_name } => {
                    let r = ask_importers(&store, &id_or_name)?;
                    print_out(json, &r, &format!("{} importers", r.len()));
                }
                AskQuery::Owners { path } => {
                    let r = ask_owners(&store, &path)?;
                    print_out(json, &r, &format!("{:?}", r));
                }
                AskQuery::Contracts => {
                    let r = ask_contracts(&store)?;
                    print_out(json, &r, &format!("{} contract files/entities", r.len()));
                }
                AskQuery::Diagnostics { path } => {
                    let r = store.list_diagnostics(path.as_deref())?;
                    print_out(json, &r, &format!("{} diagnostics", r.len()));
                }
                AskQuery::WhatChanged { intent } => {
                    let git = GitRepo::open(&repo)?;
                    let mut session_files = Vec::new();
                    if let Some(intent_id) = intent {
                        let intent = IntentService::get(&store, &intent_id)?;
                        for sid in &intent.session_ids {
                            if let Ok(s) = SessionService::get(&store, sid) {
                                session_files.extend(s.files_touched);
                            }
                        }
                    }
                    let hunks = git.diff_hunks_head().unwrap_or_default();
                    let r = ask_what_changed(&store, &session_files, &hunks)?;
                    print_out(json, &r, &format!("{} entities changed", r.len()));
                }
            }
        }
        Commands::Begin {
            goal,
            agent,
            acceptance,
            constraints,
            model,
            provider,
            harness,
        } => {
            let store = Store::open(&repo)?;
            let b = IntentService::begin_with(
                &store,
                &goal,
                &agent,
                agensrc_session::BeginOptions {
                    acceptance,
                    constraints,
                    model,
                    provider,
                    harness,
                },
            )?;
            print_out(
                json,
                &serde_json::json!({
                    "intent_id": b.intent.id,
                    "session_id": b.session.id,
                    "goal": b.intent.goal,
                    "agent_id": b.intent.agent_id,
                }),
                &format!("intent={} session={}", b.intent.id, b.session.id),
            );
        }
        Commands::Intent { op } => {
            let store = Store::open(&repo)?;
            match op {
                IntentOp::Get { id } => {
                    let i = IntentService::get(&store, &id)?;
                    print_out(json, &i, &format!("{:?}", i.status));
                }
                IntentOp::List => {
                    let i = IntentService::list(&store)?;
                    print_out(json, &i, &format!("{} intents", i.len()));
                }
                IntentOp::Status { id, status } => {
                    let st = match status {
                        StatusArg::Open => IntentStatus::Open,
                        StatusArg::Achieved => IntentStatus::Achieved,
                        StatusArg::Abandoned => IntentStatus::Abandoned,
                        StatusArg::Superseded => IntentStatus::Superseded,
                    };
                    let i = IntentService::set_status(&store, &id, st)?;
                    print_out(json, &i, "updated");
                }
            }
        }
        Commands::Session { op } => {
            let store = Store::open(&repo)?;
            match op {
                SessionOp::Event {
                    id,
                    kind,
                    detail,
                    path,
                } => {
                    let kind = parse_kind(&kind)?;
                    let s = SessionService::event(&store, &id, kind, &detail, path)?;
                    print_out(json, &s, "event recorded");
                }
                SessionOp::End { id } => {
                    let s = SessionService::end(&store, &id)?;
                    print_out(json, &s, "session ended");
                }
                SessionOp::Get { id } => {
                    let s = SessionService::get(&store, &id)?;
                    print_out(json, &s, &s.id);
                }
                SessionOp::Recover {
                    agent,
                    all,
                    rebuild,
                    resume,
                    reclaim,
                    extend_secs,
                    abandon,
                    harness,
                } => {
                    use agensrc_session::recover;
                    if let Some(id) = abandon {
                        let r = recover::abandon(&store, &id)?;
                        print_out(
                            json,
                            &r,
                            &format!("abandoned {}: {} session(s) ended, {} lease(s) released (files untouched)", r.intent_id, r.sessions_ended, r.leases_released),
                        );
                    } else if let Some(id) = resume {
                        let ttl = extend_secs.unwrap_or(load_policy(&repo).lease_ttl_secs);
                        let r = recover::resume(&store, &id, agent.as_deref(), ttl, reclaim, harness)?;
                        print_out(
                            json,
                            &r,
                            &format!(
                                "resumed {} in session {}{} · {} lease(s) refreshed, {} re-claimed, {} conflict(s)",
                                r.intent_id,
                                r.session_id,
                                if r.new_session { " (new continuation session)" } else { "" },
                                r.leases_refreshed,
                                r.reclaimed.len(),
                                r.conflicts.len()
                            ),
                        );
                    } else {
                        let rebuilt = if rebuild {
                            Some(recover::rebuild_from_files(&store)?)
                        } else {
                            None
                        };
                        let mut rep = recover::scan(&store, agent.as_deref(), all)?;
                        rep.rebuilt = rebuilt;
                        let human: Vec<String> = rep
                            .items
                            .iter()
                            .map(|i| {
                                format!(
                                    "{} [{}] {} (agent {}){}",
                                    &i.intent_id[..12.min(i.intent_id.len())],
                                    i.state,
                                    i.goal,
                                    i.agent_id,
                                    if i.uncovered_dirty_paths.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" · {} uncovered edit(s)", i.uncovered_dirty_paths.len())
                                    }
                                )
                            })
                            .collect();
                        print_out(
                            json,
                            &rep,
                            &if human.is_empty() {
                                "nothing to recover".to_string()
                            } else {
                                human.join("\n")
                            },
                        );
                    }
                }
            }
        }
        Commands::Lease { op } => {
            let store = Store::open(&repo)?;
            let policy = load_policy(&repo);
            match op {
                LeaseOp::Claim {
                    agent,
                    intent,
                    paths,
                    symbols,
                    mode,
                    resource_kind,
                    reclaim_stale,
                } => {
                    let r = claim_cmd(
                        json,
                        &store,
                        &policy,
                        ClaimArgs {
                            agent,
                            intent,
                            paths,
                            symbols,
                            wait: WaitPolicy::Fail,
                            mode,
                            resource_kind,
                            reclaim_stale,
                        },
                    )?;
                    print_out(json, &r, &format!("lease {}", r.lease.id));
                }
                LeaseOp::Release { id } => {
                    LeaseService::release(&store, &id)?;
                    print_out(json, &serde_json::json!({"released": id}), "released");
                }
                LeaseOp::List => {
                    let l = LeaseService::list(&store)?;
                    print_out(json, &l, &format!("{} active leases", l.len()));
                }
            }
        }
        Commands::Claim {
            agent,
            intent,
            paths,
            symbols,
            on_conflict,
            mode,
            resource_kind,
            reclaim_stale,
        } => {
            let store = Store::open(&repo)?;
            let policy = load_policy(&repo);
            let wp = if on_conflict == "serialize" {
                WaitPolicy::Serialize
            } else {
                WaitPolicy::Fail
            };
            let r = claim_cmd(
                json,
                &store,
                &policy,
                ClaimArgs {
                    agent,
                    intent,
                    paths,
                    symbols,
                    wait: wp,
                    mode,
                    resource_kind,
                    reclaim_stale,
                },
            )?;
            print_out(json, &r, "claimed");
        }
        Commands::Worktree { op } => {
            let store = Store::ensure_initialized(&repo)?;
            match op {
                WorktreeOp::List => {
                    let w = agensrc_lease::list_worktrees(&store)?;
                    let human: Vec<String> = w
                        .iter()
                        .map(|x| {
                            format!(
                                "{}{} {:<6} {:<20} leases={} agents={} enforcement={} {}",
                                if x.current { "*" } else { " " },
                                x.worktree_id,
                                x.kind,
                                x.branch.clone().unwrap_or_else(|| "(detached)".into()),
                                x.leases,
                                x.agents,
                                x.enforcement,
                                x.path
                            )
                        })
                        .collect();
                    print_out(json, &w, &human.join("\n"));
                }
                WorktreeOp::Status => {
                    let s = agensrc_lease::worktree_status(&store)?;
                    let mut human = format!(
                        "worktree {} ({}) on {} · {} own lease(s), {} from other worktrees, {} conflict(s)\ncoord: {}",
                        s.current.worktree_id,
                        s.current.kind,
                        s.current.branch.clone().unwrap_or_else(|| "(detached)".into()),
                        s.my_leases.len(),
                        s.other_leases.len(),
                        s.conflicts.len(),
                        s.coord_db
                    );
                    for w in &s.warnings {
                        human.push_str(&format!("\nwarning: {w}"));
                    }
                    print_out(json, &s, &human);
                }
                WorktreeOp::Register { bootstrap } => {
                    let (rec, notes) = agensrc_lease::register_current(&store, bootstrap)?;
                    print_out(
                        json,
                        &serde_json::json!({"worktree": rec, "notes": notes}),
                        &format!("registered {} ({})", rec.worktree_id, rec.path),
                    );
                }
                WorktreeOp::Conflicts => {
                    let c = agensrc_lease::worktree_conflicts(&store)?;
                    print_out(json, &c, &format!("{} cross-worktree conflict(s)", c.len()));
                }
                WorktreeOp::Cleanup { apply, include_stale } => {
                    let r = agensrc_lease::cleanup(&store, apply, include_stale)?;
                    print_out(
                        json,
                        &r,
                        &format!(
                            "{}: {} expired lease(s), {} worktree(s) gone, {} lease(s) released, {} agent row(s)",
                            if apply { "cleaned" } else { "dry run" },
                            r.expired_leases_removed,
                            r.worktrees_forgotten.len(),
                            r.leases_released.len(),
                            r.agents_removed
                        ),
                    );
                }
            }
        }
        Commands::Agents { op } => {
            let store = Store::ensure_initialized(&repo)?;
            let policy = load_policy(&repo);
            match op {
                AgentsOp::List => {
                    let a = agensrc_lease::agents(&store, policy.heartbeat_timeout_secs)?;
                    print_out(json, &a, &format!("{} agent(s)", a.len()));
                }
                AgentsOp::Status { agent } => {
                    let mut a = agensrc_lease::agents(&store, policy.heartbeat_timeout_secs)?;
                    if let Some(id) = agent {
                        a.retain(|x| x.record.agent_id == id);
                    }
                    let human: Vec<String> = a
                        .iter()
                        .map(|x| {
                            format!(
                                "{} wt={} {} leases={} heartbeat {}s ago",
                                x.record.agent_id,
                                x.record.worktree_id,
                                x.health,
                                x.leases,
                                x.heartbeat_age_secs
                            )
                        })
                        .collect();
                    print_out(json, &a, &human.join("\n"));
                }
                AgentsOp::Heartbeat {
                    agent,
                    intent,
                    extend_secs,
                } => {
                    let n = store.heartbeat(&agent, intent.as_deref(), extend_secs)?;
                    print_out(
                        json,
                        &serde_json::json!({"agent": agent, "leases_refreshed": n}),
                        &format!("heartbeat ok ({n} lease(s) refreshed)"),
                    );
                }
            }
        }
        Commands::Leases { op } => {
            let store = Store::ensure_initialized(&repo)?;
            let policy = load_policy(&repo);
            match op {
                LeasesOp::List { agent, mine } => {
                    let wt = store.worktree_id();
                    let records = store.list_worktree_records()?;
                    let now = chrono::Utc::now();
                    let rows: Vec<serde_json::Value> = store
                        .active_leases()?
                        .into_iter()
                        .filter(|l| agent.as_deref().is_none_or(|a| a == l.agent_id))
                        .filter(|l| !mine || l.worktree_id == wt || l.worktree_id.is_empty())
                        .map(|l| {
                            let st = agensrc_lease::holder_status_with(
                                &l,
                                now,
                                policy.heartbeat_timeout_secs,
                                &records,
                            );
                            let mut v = serde_json::to_value(&l).unwrap();
                            v["holder_status"] = st.into();
                            v
                        })
                        .collect();
                    print_out(json, &rows, &format!("{} active lease(s) across worktrees", rows.len()));
                }
                LeasesOp::Reclaim { apply } => {
                    let r = agensrc_lease::cleanup(&store, apply, true)?;
                    print_out(
                        json,
                        &r,
                        &format!(
                            "{}: {} lease(s) of dead holders",
                            if apply { "released" } else { "dry run" },
                            r.leases_released.len()
                        ),
                    );
                }
            }
        }
        Commands::Serialize {
            agent,
            paths,
            symbols,
        } => {
            let store = Store::open(&repo)?;
            let r = LeaseService::serialize_check(&store, &agent, &paths, &symbols)?;
            print_out(json, &r, if r.can_proceed { "ok" } else { "wait" });
        }
        Commands::CommuteCheck {
            path_a,
            path_b,
            symbol_a,
            symbol_b,
        } => {
            let store = Store::open(&repo).ok();
            let r = if let Some(store) = store.as_ref() {
                let ea = expand_paths_via_graph(store, &path_a).unwrap_or_else(|_| path_a.clone());
                let eb = expand_paths_via_graph(store, &path_b).unwrap_or_else(|_| path_b.clone());
                LeaseService::commute_check_expanded(
                    &path_a, &symbol_a, &path_b, &symbol_b, &ea, &eb,
                )
            } else {
                LeaseService::commute_check(&path_a, &symbol_a, &path_b, &symbol_b)
            };
            print_out(json, &r, if r.commute { "commute" } else { "conflict" });
        }
        Commands::Evidence {
            intent,
            command,
            policy,
            sub,
        } => {
            let store = Store::open(&repo)?;
            match sub {
                Some(EvidenceSub::Xcode { op }) => match op {
                    XcodeOp::Status => {
                        let st = agensrc_evidence::xcode_status(&store, &agensrc_evidence::runner::SystemRunner)?;
                        print_out(
                            json,
                            &st,
                            &if st.available {
                                format!(
                                    "xcode available: {} · {} simulator(s) · {} container(s)",
                                    st.xcode_version.clone().unwrap_or_default(),
                                    st.simulators_available,
                                    st.containers.len()
                                )
                            } else {
                                format!("xcode UNAVAILABLE: {}", st.reason.clone().unwrap_or_default())
                            },
                        );
                    }
                    XcodeOp::Build(a) => run_provider(json, &store, agensrc_evidence::Provider::Xcode, "build", xcode_opts(a))?,
                    XcodeOp::Test(a) => run_provider(json, &store, agensrc_evidence::Provider::Xcode, "test", xcode_opts(a))?,
                    XcodeOp::Analyze(a) => run_provider(json, &store, agensrc_evidence::Provider::Xcode, "analyze", xcode_opts(a))?,
                },
                Some(EvidenceSub::Gradle { op }) => match op {
                    GradleOp::Status => {
                        let st = agensrc_evidence::gradle_status(&store, &agensrc_evidence::runner::SystemRunner)?;
                        print_out(
                            json,
                            &st,
                            &if st.available {
                                format!(
                                    "gradle available via {} · android={} · {} device(s)",
                                    st.launcher.clone().unwrap_or_default(),
                                    st.android,
                                    st.connected_devices.len()
                                )
                            } else {
                                format!("gradle UNAVAILABLE: {}", st.reason.clone().unwrap_or_default())
                            },
                        );
                    }
                    GradleOp::Build(a) => run_provider(json, &store, agensrc_evidence::Provider::Gradle, "build", gradle_opts(a))?,
                    GradleOp::Test(a) => run_provider(json, &store, agensrc_evidence::Provider::Gradle, "test", gradle_opts(a))?,
                    GradleOp::Lint(a) => run_provider(json, &store, agensrc_evidence::Provider::Gradle, "lint", gradle_opts(a))?,
                    GradleOp::ConnectedTest(a) => run_provider(json, &store, agensrc_evidence::Provider::Gradle, "connected-test", gradle_opts(a))?,
                },
                Some(EvidenceSub::List { intent }) => {
                    let rows = agensrc_evidence::list(&store, &intent)?;
                    let human: Vec<String> = rows
                        .iter()
                        .map(|r| {
                            format!(
                                "{} {:<8} {:<14} {:<16} {:<7} {}",
                                &r.evidence.id[..8.min(r.evidence.id.len())],
                                r.evidence.provider.clone().unwrap_or_else(|| "shell".into()),
                                r.evidence.kind.clone().unwrap_or_default(),
                                r.evidence.status.clone().unwrap_or_else(|| if r.evidence.passed { "passed".into() } else { "failed".into() }),
                                r.freshness,
                                if r.verified { "VERIFIED" } else { "" }
                            )
                        })
                        .collect();
                    print_out(json, &rows, &human.join("\n"));
                }
                None => {
                    let intent = intent.ok_or_else(|| anyhow::anyhow!("--intent required"))?;
                    if policy {
                        let evs = EvidenceService::run_policy_gates(&store, &intent)?;
                        print_out(json, &evs, &format!("{} evidence records", evs.len()));
                    } else {
                        let cmd = command.ok_or_else(|| anyhow::anyhow!("--command required"))?;
                        let ev = EvidenceService::run(&store, &intent, &cmd)?;
                        print_out(json, &ev, if ev.passed { "pass" } else { "fail" });
                    }
                }
            }
        }
        Commands::MergeCheck { ours, theirs } => {
            let store = Store::open(&repo)?;
            let git = GitRepo::open(&repo)?;
            let r = MergeCheckService::check(
                &store,
                &git,
                ours.as_deref(),
                theirs.as_deref(),
                None,
            )?;
            print_out(json, &r, if r.ok { "ok" } else { "risk" });
        }
        Commands::BlastRadius { paths } => {
            let store = Store::open(&repo)?;
            let git = GitRepo::open(&repo)?;
            let paths = if paths.is_empty() {
                git.diff_name_only_head()?
            } else {
                paths
            };
            let r = blast_radius(&store, &paths)?;
            print_out(json, &r, &format!("{} entities", r.entity_count));
        }
        Commands::Land {
            intent,
            session,
            subject,
            skip_evidence,
            force,
        } => {
            let store = Store::open(&repo)?;
            let git = GitRepo::open(&repo)?;
            let r = LandService::land(
                &store,
                &git,
                &intent,
                &session,
                subject.as_deref(),
                skip_evidence,
                force,
            )?;
            print_out(json, &r, &format!("landed {}", r.commit));
        }
        Commands::Repair { ours, theirs } => {
            let store = Store::open(&repo)?;
            let git = GitRepo::open(&repo)?;
            let check = MergeCheckService::check(
                &store,
                &git,
                ours.as_deref(),
                theirs.as_deref(),
                None,
            )?;
            let advice = repair_advice(&check);
            print_out(json, &advice, &advice.suggestion);
        }
        Commands::History { op } => {
            let git = GitRepo::open(&repo)?;
            match op {
                HistoryOp::Status => {
                    let s = git.history_status()?;
                    print_out(json, &s, &s.message);
                }
                HistoryOp::Log { n, path } => {
                    let lines = git.log_oneline(n, path.as_deref())?;
                    print_out(json, &lines, &lines.join("\n"));
                }
                HistoryOp::Blame { path } => {
                    let text = git.blame_file(&path)?;
                    if json {
                        println!("{}", serde_json::json!({ "blame": text }));
                    } else {
                        print!("{text}");
                    }
                }
            }
        }
        Commands::Verify { range } => {
            let git = GitRepo::open(&repo)?;
            let mut r = git.verify_agensrc_commits(&range)?;
            let policy = load_policy(&repo);
            let mut extra = serde_json::Map::new();
            extra.insert("ok".into(), serde_json::json!(r.ok));
            extra.insert("checked".into(), serde_json::json!(r.checked));
            extra.insert("failures".into(), serde_json::to_value(&r.failures)?);

            let (from, to) = if let Some((a, b)) = range.split_once("..") {
                (a.to_string(), if b.is_empty() { "HEAD".into() } else { b.to_string() })
            } else {
                (format!("{range}~1"), range.clone())
            };
            let paths = git.diff_paths_between(&from, &to).unwrap_or_default();

            if policy.schema_compat != "off" {
                if let Ok(store) = Store::open(&repo) {
                    match MergeCheckService::check(&store, &git, None, None, None) {
                        Ok(check) => {
                            extra.insert("merge_check_ok".into(), serde_json::json!(check.ok));
                            extra.insert(
                                "schema_reports".into(),
                                serde_json::to_value(&check.schema_reports)
                                    .unwrap_or(serde_json::json!([])),
                            );
                            if !check.ok {
                                r.ok = false;
                                r.failures.push(agensrc_core::VerifyFailure {
                                    commit: to.clone(),
                                    reason: "merge-check failed (schema or semantic gate)".into(),
                                });
                            }
                        }
                        Err(e) => {
                            extra.insert(
                                "merge_check_error".into(),
                                serde_json::json!(format!("{e:#}")),
                            );
                        }
                    }
                }
            }
            if policy.parity != "off" || !policy.impact_rules.is_empty() {
                if let Ok(store) = Store::open(&repo) {
                    if let Ok(eval) = agensrc_land::policy_eval::evaluate(&store, None, &paths) {
                        extra.insert("policy".into(), serde_json::to_value(&eval)?);
                        if eval.blocked {
                            r.ok = false;
                            r.failures.push(agensrc_core::VerifyFailure {
                                commit: to.clone(),
                                reason: "policy evaluation blocked".into(),
                            });
                        }
                    }
                }
            }
            extra.insert("ok".into(), serde_json::json!(r.ok));
            extra.insert("failures".into(), serde_json::to_value(&r.failures)?);
            let payload = serde_json::Value::Object(extra);
            if !r.ok {
                print_out(json, &payload, &format!("verify FAILED ({} commits)", r.checked));
                std::process::exit(1);
            }
            print_out(json, &payload, &format!("verify ok ({} commits)", r.checked));
        }
        Commands::Policy { op: None } => {
            let p = load_policy(&repo);
            print_out(json, &p, &format!("{:?}", p));
        }
        Commands::Policy { op: Some(PolicyOp::Profiles) } => {
            let rows: Vec<serde_json::Value> = agensrc_core::PROFILES
                .iter()
                .map(|n| {
                    let (c, s, p, i) = agensrc_core::profile_defaults(n).unwrap();
                    serde_json::json!({"profile": n, "schema_compat": c, "schema_strict": s, "parity": p, "impact_rule_severity": i})
                })
                .collect();
            let human: Vec<String> = rows
                .iter()
                .map(|r| {
                    format!(
                        "{:<13} schema_compat={} schema_strict={} parity={} impact_rules={}",
                        r["profile"].as_str().unwrap(),
                        r["schema_compat"].as_str().unwrap(),
                        r["schema_strict"],
                        r["parity"].as_str().unwrap(),
                        r["impact_rule_severity"].as_str().unwrap()
                    )
                })
                .collect();
            print_out(json, &rows, &human.join("\n"));
        }
        Commands::Policy { op: Some(PolicyOp::Explain { intent }) } => {
            let store = Store::open(&repo)?;
            let git = GitRepo::open(&repo)?;
            let intent = match intent {
                Some(i) => Some(i),
                None => {
                    let mut open: Vec<_> = store
                        .list_intents()?
                        .into_iter()
                        .filter(|i| i.status == IntentStatus::Open)
                        .collect();
                    open.sort_by_key(|i| std::cmp::Reverse(i.updated_at));
                    open.first().map(|i| i.id.clone())
                }
            };
            let paths: Vec<String> = git
                .diff_name_only_head()?
                .into_iter()
                .filter(|p| !p.starts_with(".agensrc/"))
                .collect();
            let eval = agensrc_land::policy_eval::evaluate(&store, intent.as_deref(), &paths)?;
            print_out(json, &eval, &eval.render());
            if eval.blocked {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

fn parity_diff(
    repo: &std::path::Path,
    manifest: &agensrc_parity::Manifest,
    base: &str,
) -> Result<(Vec<agensrc_parity::ManifestChange>, Vec<agensrc_parity::Drift>)> {
    let git = GitRepo::open(repo)?;
    let old = match git.show_blob(base, agensrc_parity::MANIFEST_PATH)? {
        Some(t) => agensrc_parity::Manifest::parse(&t)?,
        None => agensrc_parity::Manifest { version: 1, platforms: vec![], features: vec![] },
    };
    let changes = agensrc_parity::diff_manifests(&old, manifest);
    let mut changed = git.diff_paths_between(base, "HEAD").unwrap_or_default();
    for p in git.diff_name_only_head().unwrap_or_default() {
        if !changed.contains(&p) {
            changed.push(p);
        }
    }
    let drift = agensrc_parity::drift(manifest, &changed)?;
    Ok((changes, drift))
}

fn schema_human(r: &agensrc_core::SchemaReport) -> String {
    let mut v = vec![format!("{}: {} ({})", r.path, r.outcome, r.direction)];
    for c in &r.changes {
        v.push(format!("  [{}] {} {}  (backward={}, forward={})", c.severity, c.kind, c.message, c.backward, c.forward));
    }
    for c in &r.caveats {
        v.push(format!("  note: {c}"));
    }
    v.join("\n")
}

/// Resolve the old/new sides from the CLI args and compare. Returns the report and the new schema text.
fn schema_compare(
    repo: &std::path::Path,
    git: Option<&GitRepo>,
    policy: &agensrc_core::Policy,
    a: &SchemaCmpArgs,
) -> Result<(agensrc_core::SchemaReport, Option<String>)> {
    use agensrc_graph::schema::{compare, Direction, Side};
    let dir_name = a.direction.clone().unwrap_or_else(|| policy.schema_direction.clone());
    let dir = Direction::parse(&dir_name)
        .ok_or_else(|| anyhow::anyhow!("--direction must be backward, forward or full"))?;
    let fs_read = |p: &str| std::fs::read_to_string(repo.join(p)).ok();
    match (&a.old, &a.new, &a.path) {
        (Some(o), Some(n), _) => {
            let cwd = std::env::current_dir()?;
            let rel = |p: &str| -> Result<String> {
                let path = std::path::Path::new(p);
                let abs = if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) };
                abs.strip_prefix(&cwd)
                    .map(|x| x.to_string_lossy().to_string())
                    .map_err(|_| anyhow::anyhow!("{p} must be inside the current directory"))
            };
            let (op, np) = (rel(o)?, rel(n)?);
            let read = |p: &str| std::fs::read_to_string(cwd.join(p)).ok();
            let new_text = read(&np);
            let r = compare(Side { path: &op, load: &read }, Side { path: &np, load: &read }, dir, &np);
            Ok((r, new_text))
        }
        (None, None, Some(p)) => {
            let git = git.ok_or_else(|| anyhow::anyhow!("--base needs a git repository"))?;
            let base = a.base.clone();
            let base_read = |q: &str| git.show_blob(&base, q).ok().flatten();
            let new_text = fs_read(p);
            let mut r = compare(Side { path: p, load: &base_read }, Side { path: p, load: &fs_read }, dir, p);
            r.base = Some(a.base.clone());
            Ok((r, new_text))
        }
        _ => anyhow::bail!("give --path <schema> [--base REV], or --old <file> --new <file>"),
    }
}

fn xcode_opts(a: XcodeArgs) -> agensrc_evidence::RunOptions {
    agensrc_evidence::RunOptions {
        intent_id: a.common.intent,
        record: !a.common.no_record,
        xcode: agensrc_evidence::xcode::XcodeOverrides {
            workspace: a.workspace,
            project: a.project,
            scheme: a.scheme,
            destination: a.destination,
            configuration: a.configuration,
            timeout_secs: a.common.timeout_secs,
            extra_args: a.extra,
        },
        ..Default::default()
    }
}

fn gradle_opts(a: GradleArgs) -> agensrc_evidence::RunOptions {
    agensrc_evidence::RunOptions {
        intent_id: a.common.intent,
        record: !a.common.no_record,
        gradle: agensrc_evidence::gradle::GradleOverrides {
            project_dir: a.project_dir,
            task: a.task,
            timeout_secs: a.common.timeout_secs,
            extra_args: a.extra,
        },
        ..Default::default()
    }
}

/// Run a provider, print the result, and exit 1 (failed) / 3 (not verified) unless it passed.
fn run_provider(
    json: bool,
    store: &Store,
    provider: agensrc_evidence::Provider,
    kind: &str,
    opts: agensrc_evidence::RunOptions,
) -> Result<()> {
    let ev = agensrc_evidence::run(store, provider, kind, &opts)?;
    let st = ev.status.clone().unwrap_or_default();
    print_out(
        json,
        &ev,
        &format!("{}:{} -> {}  {}", provider.as_str(), kind, st, ev.summary),
    );
    let code = agensrc_evidence::status::exit_code(&st);
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

struct ClaimArgs {
    agent: String,
    intent: String,
    paths: Vec<String>,
    symbols: Vec<String>,
    wait: WaitPolicy,
    mode: String,
    resource_kind: Option<String>,
    reclaim_stale: bool,
}

fn claim_cmd(
    json: bool,
    store: &Store,
    policy: &agensrc_core::Policy,
    a: ClaimArgs,
) -> Result<agensrc_lease::ClaimResult> {
    let mode = LeaseMode::parse(&a.mode)
        .ok_or_else(|| anyhow::anyhow!("unknown --mode {} (exclusive_write | shared_read)", a.mode))?;
    let mut req = ClaimRequest::new(&a.agent, &a.intent, a.paths, a.symbols);
    req.ttl_secs = policy.lease_ttl_secs;
    req.wait_policy = a.wait;
    req.mode = mode;
    req.resource_kind = a.resource_kind;
    req.reclaim_stale = a.reclaim_stale;
    req.heartbeat_timeout_secs = policy.heartbeat_timeout_secs;
    match LeaseService::claim_with(store, req) {
        Ok(r) => Ok(r),
        Err(e) => {
            if json {
                if let Some(c) = e.downcast_ref::<LeaseConflictError>() {
                    // structured conflict on stdout for agents; message on stderr via main()
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "error": if c.serialize { "serialize" } else { "lease_conflict" },
                            "conflict": c.conflict,
                        }))
                        .unwrap()
                    );
                }
            }
            Err(e)
        }
    }
}

fn parse_kind(s: &str) -> Result<EventKind> {
    Ok(match s {
        "explore" => EventKind::Explore,
        "edit" => EventKind::Edit,
        "tool" => EventKind::Tool,
        "verify" => EventKind::Verify,
        "note" => EventKind::Note,
        other => anyhow::bail!("unknown event kind: {other}"),
    })
}

fn print_out<T: serde::Serialize>(json: bool, value: &T, human: &str) {
    if json {
        println!("{}", serde_json::to_string_pretty(value).unwrap());
    } else {
        println!("{human}");
        if let Ok(s) = serde_json::to_string_pretty(value) {
            if s.len() < 4000 {
                println!("{s}");
            }
        }
    }
}
