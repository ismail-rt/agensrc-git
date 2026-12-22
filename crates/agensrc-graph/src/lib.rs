//! Deterministic code graph via tree-sitter (regex fallback). No LLM.

mod contracts;
mod apidiff;
mod extract;
mod kotlin;
mod owners;
pub mod schema;
mod swift;

pub use contracts::{diff_contract, is_contract_path, is_lockfile, ContractBreaking};
pub use apidiff::diff_api;
pub use extract::{extract_file, extract_file_diag, has_structured_facts, language_for};

use agensrc_core::{content_id, BlastRadius, Diagnostic, Entity, EntityEdge, EntityKind, Store};
use anyhow::Result;
use extract::{call_names_in_span, extract_imports, resolve_import_path};
use ignore::WalkBuilder;
use owners::seed_owners;
use std::collections::{HashMap, HashSet};
use std::fs;

pub struct GraphIndexer;

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct MapStats {
    pub files: usize,
    pub entities: usize,
    pub edges: usize,
    pub skipped_unchanged: usize,
    /// What the analysis could not do (parse errors, unsupported syntax, regex fallback).
    /// Omitted from JSON when empty so output for existing languages is unchanged.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
}

impl GraphIndexer {
    pub fn map_repo(store: &Store) -> Result<MapStats> {
        let root = &store.repo;
        let mut stats = MapStats::default();
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .git_global(true)
            .build();

        let mut seen_paths = HashSet::new();
        let mut all_entities: Vec<Entity> = Vec::new();
        let mut file_sources: HashMap<String, String> = HashMap::new();

        for entry in walker.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let rel = match path.strip_prefix(root) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            if rel.starts_with(".agensrc/") || rel.starts_with(".git/") {
                continue;
            }
            let Some(lang) = language_for(&rel) else {
                continue;
            };
            let Ok(bytes) = fs::read(path) else {
                continue;
            };
            if bytes.len() > 1_500_000 {
                continue;
            }
            let Ok(src) = String::from_utf8(bytes.clone()) else {
                continue;
            };
            let hash = content_id(&bytes);
            seen_paths.insert(rel.clone());

            if store.file_hash(&rel)?.as_deref() == Some(hash.as_str()) {
                // keep existing entities for this path
                stats.skipped_unchanged += 1;
                for e in store.entities_in_path(&rel)? {
                    all_entities.push(e);
                }
                file_sources.insert(rel, src);
                continue;
            }

            store.delete_entities_for_path(&rel)?;
            stats.files += 1;
            let (entities, diags) = extract_file_diag(&rel, lang, &src);
            store.put_diagnostics(&rel, &diags)?;
            for e in &entities {
                store.put_entity(e)?;
                stats.entities += 1;
            }
            store.put_file_meta(&rel, &hash, lang, bytes.len())?;
            file_sources.insert(rel.clone(), src);
            all_entities.extend(entities);
        }

        // remove files that disappeared
        for old in store.list_indexed_paths()? {
            if !seen_paths.contains(&old) {
                store.delete_entities_for_path(&old)?;
            }
        }

        // Rebuild edges for all entities (calls scoped to body; imports resolved)
        // Clear call/import edges by rewriting from entities — delete all edges then rebuild
        // Only safe after we have entity set; use put_edge upsert.
        // First delete edges that involve current entities
        for e in &all_entities {
            // We'll rebuild by scanning; remove outgoing edges for this entity via re-put only
            let _ = e;
        }

        // Build name index for resolution
        let mut by_name: HashMap<String, Vec<Entity>> = HashMap::new();
        for e in &all_entities {
            by_name.entry(e.name.clone()).or_default().push(e.clone());
        }

        for e in &all_entities {
            let Some(src) = file_sources.get(&e.path) else {
                continue;
            };
            let start = e.start_byte as usize;
            let end = if e.end_byte > e.start_byte {
                e.end_byte as usize
            } else {
                src.len()
            };

            // defines edge to parent
            if let Some(pid) = &e.parent_id {
                store.put_edge(&EntityEdge {
                    from_id: pid.clone(),
                    to_id: e.id.clone(),
                    edge: "defines".into(),
                })?;
                stats.edges += 1;
            }

            // body-scoped calls
            for other_name in call_names_in_span(src, start, end) {
                if other_name == e.name {
                    continue;
                }
                let targets = resolve_call_targets(&by_name, &e.path, &other_name);
                for target in targets {
                    if target.id != e.id {
                        store.put_edge(&EntityEdge {
                            from_id: e.id.clone(),
                            to_id: target.id.clone(),
                            edge: "calls".into(),
                        })?;
                        stats.edges += 1;
                    }
                }
            }

            // imports once per file — attach to first entity in file or a synthetic
            let lang = language_for(&e.path).unwrap_or("other");
            for imp in extract_imports(lang, src) {
                if let Some(target) = resolve_structured_import(&all_entities, lang, &imp) {
                    store.put_edge(&EntityEdge {
                        from_id: e.id.clone(),
                        to_id: target,
                        edge: "imports".into(),
                    })?;
                    stats.edges += 1;
                    continue;
                }
                let to_id = if let Some(resolved) = resolve_import_path(&e.path, &imp, lang) {
                    // link to entities in resolved path if any
                    let ents = store.entities_in_path(&resolved)?;
                    if let Some(first) = ents.first() {
                        first.id.clone()
                    } else {
                        // try with extensions
                        let mut found = None;
                        for ext in [".ts", ".tsx", ".js", ".rs", ".py", "/mod.rs", "/index.ts"] {
                            let candidate = format!("{resolved}{ext}");
                            let ents = store.entities_in_path(&candidate)?;
                            if let Some(f) = ents.first() {
                                found = Some(f.id.clone());
                                break;
                            }
                        }
                        found.unwrap_or_else(|| format!("module:{imp}"))
                    }
                } else {
                    format!("module:{imp}")
                };
                store.put_edge(&EntityEdge {
                    from_id: e.id.clone(),
                    to_id,
                    edge: "imports".into(),
                })?;
                stats.edges += 1;
            }
        }

        seed_owners(store)?;
        stats.diagnostics = store.list_diagnostics(None)?;
        Ok(stats)
    }
}

/// Swift module / Kotlin package imports resolved against indexed declarations.
/// Returns `None` when unresolved; the caller records `module:<spec>` (an external module).
fn resolve_structured_import(all: &[Entity], lang: &str, spec: &str) -> Option<String> {
    match lang {
        "swift" => {
            let module = spec.split('.').next().unwrap_or(spec);
            // SwiftPM target declared in Package.swift
            if let Some(m) = all.iter().find(|e| {
                e.kind == EntityKind::Module
                    && e.name == module
                    && e.facts.as_ref().is_some_and(|f| f.tags.iter().any(|t| t == "spm_target"))
            }) {
                return Some(m.id.clone());
            }
            let prefix = format!("Sources/{module}/");
            all.iter()
                .find(|e| e.language == "swift" && e.path.starts_with(&prefix))
                .map(|e| e.id.clone())
        }
        "kotlin" => {
            if let Some(p) = spec.strip_suffix(".*") {
                return all
                    .iter()
                    .find(|e| {
                        e.language == "kotlin"
                            && e.parent_id.is_none()
                            && e.facts.as_ref().and_then(|f| f.package.as_deref()) == Some(p)
                    })
                    .map(|e| e.id.clone());
            }
            let (pkg, name) = spec.rsplit_once('.')?;
            all.iter()
                .find(|e| {
                    e.language == "kotlin"
                        && e.parent_id.is_none()
                        && e.name == name
                        && e.facts.as_ref().and_then(|f| f.package.as_deref()) == Some(pkg)
                })
                .map(|e| e.id.clone())
        }
        _ => None,
    }
}

fn resolve_call_targets<'a>(
    by_name: &'a HashMap<String, Vec<Entity>>,
    from_path: &str,
    name: &str,
) -> Vec<&'a Entity> {
    let Some(cands) = by_name.get(name) else {
        return Vec::new();
    };
    // Prefer same file, then unique global name
    let same: Vec<_> = cands.iter().filter(|e| e.path == from_path).collect();
    if !same.is_empty() {
        return same;
    }
    if cands.len() == 1 {
        return cands.iter().collect();
    }
    // Prefer same top-level package
    let top = from_path.split('/').next().unwrap_or("");
    let same_pkg: Vec<_> = cands
        .iter()
        .filter(|e| e.path.starts_with(top))
        .collect();
    if same_pkg.len() == 1 {
        return same_pkg;
    }
    // ambiguous — still return same-pkg or all (capped)
    if !same_pkg.is_empty() {
        return same_pkg.into_iter().take(3).collect();
    }
    cands.iter().take(3).collect()
}

pub fn ask_search(store: &Store, query: &str, limit: usize) -> Result<Vec<Entity>> {
    store.search_entities(query, limit)
}

pub fn ask_entity(store: &Store, id_or_name: &str) -> Result<Vec<Entity>> {
    if let Some(e) = store.get_entity(id_or_name)? {
        return Ok(vec![e]);
    }
    store.search_entities(id_or_name, 20)
}

pub fn ask_callers(store: &Store, id_or_name: &str) -> Result<Vec<Entity>> {
    let entities = ask_entity(store, id_or_name)?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for e in entities {
        for c in store.callers_of(&e.id)? {
            if seen.insert(c.id.clone()) {
                out.push(c);
            }
        }
    }
    Ok(out)
}

pub fn ask_callees(store: &Store, id_or_name: &str) -> Result<Vec<Entity>> {
    let entities = ask_entity(store, id_or_name)?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for e in entities {
        for c in store.callees_of(&e.id)? {
            if seen.insert(c.id.clone()) {
                out.push(c);
            }
        }
    }
    Ok(out)
}

pub fn ask_references(store: &Store, id_or_name: &str) -> Result<Vec<Entity>> {
    let entities = ask_entity(store, id_or_name)?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for e in entities {
        for edge_kind in ["calls", "imports", "references"] {
            for edge in store.edges_to(&e.id, edge_kind)? {
                if let Some(from) = store.get_entity(&edge.from_id)? {
                    if seen.insert(from.id.clone()) {
                        out.push(from);
                    }
                }
            }
        }
        // also callers
        for c in store.callers_of(&e.id)? {
            if seen.insert(c.id.clone()) {
                out.push(c);
            }
        }
    }
    Ok(out)
}

pub fn ask_imports(store: &Store, id_or_name: &str) -> Result<Vec<EntityEdge>> {
    let entities = ask_entity(store, id_or_name)?;
    let mut out = Vec::new();
    for e in entities {
        out.extend(store.edges_from(&e.id, "imports")?);
    }
    Ok(out)
}

pub fn ask_importers(store: &Store, id_or_name: &str) -> Result<Vec<Entity>> {
    let entities = ask_entity(store, id_or_name)?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for e in entities {
        for edge in store.edges_to(&e.id, "imports")? {
            if let Some(from) = store.get_entity(&edge.from_id)? {
                if seen.insert(from.id.clone()) {
                    out.push(from);
                }
            }
        }
        // also by path module id
        for edge in store.edges_to(&format!("module:{}", e.path), "imports")? {
            if let Some(from) = store.get_entity(&edge.from_id)? {
                if seen.insert(from.id.clone()) {
                    out.push(from);
                }
            }
        }
    }
    Ok(out)
}

pub fn ask_owners(store: &Store, path: &str) -> Result<Option<String>> {
    store.owner_for_path(path)
}

pub fn ask_contracts(store: &Store) -> Result<Vec<Entity>> {
    let all = store.search_entities("", 10_000)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for e in all {
        if is_contract_path(&e.path) && seen.insert(e.path.clone()) {
            out.push(e);
        }
    }
    let root = &store.repo;
    for entry in WalkBuilder::new(root).git_ignore(true).build().flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if is_contract_path(&rel) && seen.insert(rel.clone()) {
            out.push(Entity {
                id: format!("{rel}:file:other"),
                path: rel,
                name: path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default(),
                kind: EntityKind::Other,
                start_line: 1,
                end_line: 1,
                language: "contract".into(),
                qualified_name: String::new(),
                signature: String::new(),
                parent_id: None,
                start_byte: 0,
                end_byte: 0,
                facts: None,
            });
        }
    }
    Ok(out)
}

pub fn ask_what_changed(
    store: &Store,
    session_files: &[String],
    hunks: &[(String, u32, u32)],
) -> Result<Vec<Entity>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (path, start, end) in hunks {
        for e in store.entities_overlapping_lines(path, *start, *end)? {
            if seen.insert(e.id.clone()) {
                out.push(e);
            }
        }
    }
    for p in session_files {
        for e in store.entities_in_path(p)? {
            if seen.insert(e.id.clone()) {
                out.push(e);
            }
        }
    }
    Ok(out)
}

pub fn blast_radius(store: &Store, paths: &[String]) -> Result<BlastRadius> {
    blast_radius_hops(store, paths, 1)
}

pub fn blast_radius_hops(store: &Store, paths: &[String], hops: usize) -> Result<BlastRadius> {
    let mut entities = store.all_entity_ids_for_paths(paths)?;
    let mut packages = HashSet::new();
    for p in paths {
        if let Some(top) = p.split('/').next() {
            packages.insert(top.to_string());
        }
    }
    let mut frontier = entities.clone();
    for _ in 0..hops {
        let mut next = Vec::new();
        for id in &frontier {
            for c in store.callers_of(id)? {
                next.push(c.id);
            }
        }
        for id in next {
            if !entities.contains(&id) {
                entities.push(id.clone());
            }
        }
        frontier = entities.clone();
    }
    entities.sort();
    entities.dedup();
    let mut pkgs: Vec<_> = packages.into_iter().collect();
    pkgs.sort();
    Ok(BlastRadius {
        entity_count: entities.len(),
        path_count: paths.len(),
        packages: pkgs,
        entities,
    })
}

/// Extract public-ish declarations for signature diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclSig {
    pub name: String,
    pub signature: String,
    pub kind: String,
}

pub fn declarations_from_source(path: &str, src: &str) -> Vec<DeclSig> {
    let Some(lang) = language_for(path) else {
        return Vec::new();
    };
    extract_file(path, lang, src)
        .into_iter()
        .filter(|e| matches!(
            e.kind,
            EntityKind::Function
                | EntityKind::Struct
                | EntityKind::Trait
                | EntityKind::Interface
                | EntityKind::Class
                | EntityKind::Type
        ))
        .map(|e| DeclSig {
            name: e.name,
            signature: e.signature,
            kind: format!("{:?}", e.kind),
        })
        .collect()
}

pub fn diff_signatures(
    path: &str,
    base: &str,
    ours: &str,
) -> Vec<String> {
    if language_for(path).is_some_and(has_structured_facts) {
        // Swift / Kotlin: structured facts. Only breaking findings use the legacy string format
        // that merge-check parses (`removed <name>` / `signature changed <name>: 'a' -> 'b'`).
        return diff_api(path, base, ours)
            .into_iter()
            .filter(|c| c.severity == "breaking")
            .map(|c| {
                let name = c.symbol.rsplit('.').next().unwrap_or(&c.symbol).to_string();
                if matches!(c.kind.as_str(), "removed" | "renamed") {
                    format!("{path}: removed {name}")
                } else if c.old_signature.is_empty() || c.new_signature.is_empty() {
                    format!("{path}: signature changed {name}: [{}: {}]", c.kind, c.detail)
                } else {
                    format!(
                        "{path}: signature changed {name}: '{}' -> '{}' [{}: {}]",
                        c.old_signature, c.new_signature, c.kind, c.detail
                    )
                }
            })
            .collect();
    }
    let b = declarations_from_source(path, base);
    let o = declarations_from_source(path, ours);
    let bmap: HashMap<_, _> = b.iter().map(|d| (d.name.clone(), d)).collect();
    let omap: HashMap<_, _> = o.iter().map(|d| (d.name.clone(), d)).collect();
    let mut breaks = Vec::new();
    for (name, bd) in &bmap {
        match omap.get(name) {
            None => breaks.push(format!("{path}: removed {name}")),
            Some(od) if normalize_sig(&bd.signature) != normalize_sig(&od.signature) => {
                breaks.push(format!(
                    "{path}: signature changed {name}: '{}' -> '{}'",
                    bd.signature, od.signature
                ));
            }
            _ => {}
        }
    }
    breaks
}

fn normalize_sig(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn expand_paths_via_graph(store: &Store, paths: &[String]) -> Result<Vec<String>> {
    let mut out: HashSet<String> = paths.iter().cloned().collect();
    for p in paths {
        for e in store.entities_in_path(p)? {
            for c in store.callers_of(&e.id)? {
                out.insert(c.path.clone());
            }
            for c in store.callees_of(&e.id)? {
                out.insert(c.path.clone());
            }
        }
        if is_contract_path(p) {
            // keep contract path; callers may reference names — leave as path set
        }
    }
    let mut v: Vec<_> = out.into_iter().collect();
    v.sort();
    Ok(v)
}

/// One row of the language support matrix (`agensrc languages`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct LanguageSupport {
    pub id: &'static str,
    pub extensions: &'static [&'static str],
    pub parser: &'static str,
    /// Declaration facts (params, access, async/throws, supertypes) feed API diffing.
    pub structured_facts: bool,
    pub incremental_index: bool,
    /// Optional compiler/LSP assistance that was *detected*. agensrc does not use it to index.
    pub compiler_assist: Option<CompilerAssist>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CompilerAssist {
    pub tool: &'static str,
    pub available: bool,
    pub used_by_agensrc: bool,
    pub note: &'static str,
}

fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
        .unwrap_or(false)
}

/// Supported languages and detected optional toolchains. Indexing never requires the toolchains.
pub fn language_support() -> Vec<LanguageSupport> {
    let swift_tool = on_path("sourcekit-lsp")
        || std::process::Command::new("xcrun")
            .args(["--find", "sourcekit-lsp"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    let kotlin_tool = on_path("kotlinc") || on_path("kotlin-language-server");
    let plain = |id, extensions, parser| LanguageSupport {
        id,
        extensions,
        parser,
        structured_facts: false,
        incremental_index: true,
        compiler_assist: None,
    };
    vec![
        plain("rust", &["rs"], "tree-sitter-rust 0.23"),
        plain("python", &["py"], "tree-sitter-python 0.23"),
        plain("javascript", &["js", "jsx", "mjs", "cjs"], "tree-sitter-javascript 0.23"),
        plain("typescript", &["ts", "tsx"], "tree-sitter-typescript 0.23"),
        plain("go", &["go"], "tree-sitter-go 0.23"),
        LanguageSupport {
            id: "swift",
            extensions: &["swift"],
            parser: "tree-sitter-swift 0.7",
            structured_facts: true,
            incremental_index: true,
            compiler_assist: Some(CompilerAssist {
                tool: "sourcekit-lsp",
                available: swift_tool,
                used_by_agensrc: false,
                note: "not used: indexing is syntax-level; overloads and type inference are unresolved",
            }),
        },
        LanguageSupport {
            id: "kotlin",
            extensions: &["kt", "kts"],
            parser: "tree-sitter-kotlin-ng 1.1",
            structured_facts: true,
            incremental_index: true,
            compiler_assist: Some(CompilerAssist {
                tool: "kotlinc / kotlin-language-server",
                available: kotlin_tool,
                used_by_agensrc: false,
                note: "not used: indexing is syntax-level; types are as written, no import resolution",
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extracts_rust_fn() {
        let src = "pub fn hello() {}\nfn world() {}\n";
        let ents = extract_file("src/lib.rs", "rust", src);
        assert!(ents.iter().any(|e| e.name == "hello"));
        assert!(ents.iter().any(|e| e.name == "world"));
    }

    #[test]
    fn signature_break_detected() {
        let base = "pub fn charge(amount: i64) {}\n";
        let ours = "pub fn charge(amount: i64, currency: &str) {}\n";
        let breaks = diff_signatures("src/pay.rs", base, ours);
        assert!(!breaks.is_empty());
    }

    #[test]
    fn map_smoke_with_calls() {
        let dir = tempdir().unwrap();
        std::process::Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        // avoid hooks interfering
        std::process::Command::new("git")
            .args(["config", "core.hooksPath", "/dev/null"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/main.rs"),
            "fn main() { helper(); }\nfn helper() {}\n",
        )
        .unwrap();
        let store = Store::init(dir.path()).unwrap();
        let stats = GraphIndexer::map_repo(&store).unwrap();
        assert!(stats.entities >= 2);
        let callers = ask_callers(&store, "helper").unwrap();
        assert!(
            callers.iter().any(|c| c.name == "main"),
            "expected main to call helper, got {:?}",
            callers
        );
    }
}
