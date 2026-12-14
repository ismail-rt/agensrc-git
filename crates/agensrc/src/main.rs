use agensrc_core::{find_repo_root, load_policy, EventKind, IntentStatus, Store};
use agensrc_git::GitRepo;
use agensrc_graph::{
    ask_callers, ask_contracts, ask_entity, ask_owners, ask_search, blast_radius, GraphIndexer,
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
    /// Attach agensrc to a git repository
    Init,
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
    /// Intent operations
    Intent {
        #[command(subcommand)]
        op: IntentOp,
    },
    /// Session events / end
    Session {
        #[command(subcommand)]
        op: SessionOp,
    },
    /// Lease claim / release / list
    Lease {
        #[command(subcommand)]
        op: LeaseOp,
    },
    /// Multi-agent claim / serialize / commute / repair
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
    /// Run evidence command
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
    /// Blast radius for current changes or paths
    #[command(name = "blast-radius")]
    BlastRadius {
        #[arg(long = "path")]
        paths: Vec<String>,
    },
    /// Land intent as a git commit with trailers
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
    /// Repair advice from last-style merge-check
    Repair {
        #[arg(long)]
        ours: Option<String>,
        #[arg(long)]
        theirs: Option<String>,
    },
    /// Agent-safe history
    History {
        #[command(subcommand)]
        op: HistoryOp,
    },
    /// Show policy
    Policy,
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
    Owners {
        path: String,
    },
    Contracts,
    #[command(name = "what-changed")]
    WhatChanged {
        #[arg(long)]
        intent: String,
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
        Commands::Init => {
            let store = Store::init(&repo)?;
            print_out(
                json,
                &serde_json::json!({
                    "ok": true,
                    "repo": store.repo,
                    "agensrc": store.repo.join(".agensrc"),
                }),
                &format!("initialized agensrc in {}", store.repo.display()),
            );
        }
        Commands::Map => {
            let store = Store::open(&repo)?;
            let stats = GraphIndexer::map_repo(&store)?;
            print_out(
                json,
                &stats,
                &format!(
                    "mapped {} files, {} entities, {} edges",
                    stats.files, stats.entities, stats.edges
                ),
            );
        }
        Commands::Ask { query } => {
            let store = Store::open(&repo)?;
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
                AskQuery::Owners { path } => {
                    let r = ask_owners(&store, &path)?;
                    print_out(json, &r, &format!("{:?}", r));
                }
                AskQuery::Contracts => {
                    let r = ask_contracts(&store)?;
                    print_out(json, &r, &format!("{} contract files/entities", r.len()));
                }
                AskQuery::WhatChanged { intent } => {
                    let intent = IntentService::get(&store, &intent)?;
                    let mut files = Vec::new();
                    for sid in &intent.session_ids {
                        if let Ok(s) = SessionService::get(&store, sid) {
                            files.extend(s.files_touched);
                        }
                    }
                    files.sort();
                    files.dedup();
                    print_out(json, &files, &format!("{} paths", files.len()));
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
            let r = LeaseService::commute_check(&path_a, &symbol_a, &path_b, &symbol_b);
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
        // also dump json-ish summary for agents when human is short
        if human.contains('\n') {
            println!("{human}");
        } else {
            println!("{human}");
            if let Ok(s) = serde_json::to_string_pretty(value) {
                if s.len() < 4000 {
                    println!("{s}");
                }
            }
        }
    }
}
