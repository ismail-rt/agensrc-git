use agensrc_core::{
    find_repo_root, install_hooks, load_policy, EventKind, IntentStatus, Store,
};
use agensrc_git::GitRepo;
use agensrc_graph::{
    ask_callees, ask_callers, ask_contracts, ask_entity, ask_importers, ask_imports, ask_owners,
    ask_references, ask_search, ask_what_changed, blast_radius, expand_paths_via_graph,
    GraphIndexer,
};
use agensrc_land::{repair_advice, EvidenceService, LandService, MergeCheckService};
use agensrc_lease::{LeaseService, WaitPolicy};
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
    },
    /// Install / refresh git + harness hooks
    Hooks {
        #[command(subcommand)]
        op: HooksOp,
    },
    /// Refresh the code graph
    Map,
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
    Evidence {
        #[arg(long)]
        intent: String,
        #[arg(long)]
        command: Option<String>,
        #[arg(long)]
        policy: bool,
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
    Policy,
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
    },
    Release {
        id: String,
    },
    List,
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
        Commands::Init { enforce } => {
            let store = Store::init_with(&repo, enforce)?;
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
                }),
                &msg,
            );
        }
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
        Commands::Map => {
            let store = Store::ensure_initialized(&repo)?;
            let stats = GraphIndexer::map_repo(&store)?;
            print_out(
                json,
                &stats,
                &format!(
                    "mapped {} files ({} unchanged), {} entities, {} edges",
                    stats.files, stats.skipped_unchanged, stats.entities, stats.edges
                ),
            );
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
        } => {
            let store = Store::open(&repo)?;
            let b = IntentService::begin(
                &store,
                &goal,
                &agent,
                acceptance,
                constraints,
                model,
                provider,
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
                } => {
                    let r = LeaseService::claim(
                        &store,
                        &agent,
                        &intent,
                        paths,
                        symbols,
                        policy.lease_ttl_secs,
                        WaitPolicy::Fail,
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
        } => {
            let store = Store::open(&repo)?;
            let policy = load_policy(&repo);
            let wp = if on_conflict == "serialize" {
                WaitPolicy::Serialize
            } else {
                WaitPolicy::Fail
            };
            let r = LeaseService::claim(
                &store,
                &agent,
                &intent,
                paths,
                symbols,
                policy.lease_ttl_secs,
                wp,
            )?;
            print_out(json, &r, "claimed");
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
        } => {
            let store = Store::open(&repo)?;
            if policy {
                let evs = EvidenceService::run_policy_gates(&store, &intent)?;
                print_out(json, &evs, &format!("{} evidence records", evs.len()));
            } else {
                let cmd = command.ok_or_else(|| anyhow::anyhow!("--command required"))?;
                let ev = EvidenceService::run(&store, &intent, &cmd)?;
                print_out(json, &ev, if ev.passed { "pass" } else { "fail" });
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
            let r = git.verify_agensrc_commits(&range)?;
            if !r.ok {
                print_out(json, &r, &format!("verify FAILED ({} commits)", r.checked));
                std::process::exit(1);
            }
            print_out(json, &r, &format!("verify ok ({} commits)", r.checked));
        }
        Commands::Policy => {
            let p = load_policy(&repo);
            print_out(json, &p, &format!("{:?}", p));
        }
    }
    Ok(())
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
