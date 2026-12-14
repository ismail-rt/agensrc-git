//! Deterministic code graph via regex/tree-shaped extractors (no LLM).
//! Supports Rust, Python, TypeScript/JavaScript, Go for v1.

use agensrc_core::{Entity, EntityEdge, EntityKind, Store};
use anyhow::Result;
use ignore::WalkBuilder;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("regex")
}

pub struct GraphIndexer;

impl GraphIndexer {
    pub fn map_repo(store: &Store) -> Result<MapStats> {
        store.clear_entities()?;
        let root = &store.repo;
        let mut stats = MapStats::default();
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .git_global(true)
            .build();

        let mut all_entities: Vec<Entity> = Vec::new();
        let mut file_defines: HashMap<String, Vec<String>> = HashMap::new();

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
            let lang = match language_for(&rel) {
                Some(l) => l,
                None => continue,
            };
            let Ok(src) = fs::read_to_string(path) else {
                continue;
            };
            if src.len() > 1_500_000 {
                continue;
            }
            stats.files += 1;
            let entities = extract_entities(&rel, lang, &src);
            for e in &entities {
                file_defines
                    .entry(rel.clone())
                    .or_default()
                    .push(e.name.clone());
                store.put_entity(e)?;
                stats.entities += 1;
            }
            all_entities.extend(entities);
        }

        // Build call/import edges heuristically
        for e in &all_entities {
            let Ok(src) = fs::read_to_string(root.join(&e.path)) else {
                continue;
            };
            for other_name in names_referenced(&src, &e.name) {
                // link to entities with that name
                for target in store.search_entities(&other_name, 20)? {
                    if target.name == other_name && target.id != e.id {
                        store.put_edge(&EntityEdge {
                            from_id: e.id.clone(),
                            to_id: target.id.clone(),
                            edge: "calls".into(),
                        })?;
                        stats.edges += 1;
                    }
                }
            }
            // imports
            for imp in extract_imports(&e.path, language_for(&e.path).unwrap_or("other"), &src) {
                store.put_edge(&EntityEdge {
                    from_id: e.id.clone(),
                    to_id: format!("module:{}", imp),
                    edge: "imports".into(),
                })?;
                stats.edges += 1;
            }
        }

        // default owners from top-level dirs
        let mut tops = HashSet::new();
        for e in &all_entities {
            if let Some(top) = e.path.split('/').next() {
                tops.insert(top.to_string());
            }
        }
        for t in tops {
            let _ = store.set_owner(&format!("{t}/"), &format!("team-{t}"));
        }

        Ok(stats)
    }
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct MapStats {
    pub files: usize,
    pub entities: usize,
    pub edges: usize,
}

fn language_for(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?;
    match ext {
        "rs" => Some("rust"),
        "py" => Some("python"),
        "ts" | "tsx" => Some("typescript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "go" => Some("go"),
        _ => None,
    }
}

fn extract_entities(path: &str, lang: &str, src: &str) -> Vec<Entity> {
    let patterns: Vec<(&str, EntityKind)> = match lang {
        "rust" => vec![
            (r"(?m)^(?:pub\s+)?(?:async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Function),
            (r"(?m)^(?:pub\s+)?struct\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Struct),
            (r"(?m)^(?:pub\s+)?enum\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Type),
            (r"(?m)^(?:pub\s+)?trait\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Trait),
            (r"(?m)^(?:pub\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Module),
        ],
        "python" => vec![
            (r"(?m)^(?:async\s+)?def\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Function),
            (r"(?m)^class\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Class),
        ],
        "typescript" | "javascript" => vec![
            (r"(?m)^(?:export\s+)?(?:async\s+)?function\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Function),
            (r"(?m)^(?:export\s+)?class\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Class),
            (r"(?m)^(?:export\s+)?(?:type|interface)\s+([A-Za-z_][A-Za-z0-9_]*)", EntityKind::Interface),
            (r"(?m)^(?:export\s+)?const\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(?:async\s*)?\(", EntityKind::Function),
        ],
        "go" => vec![
            (r"(?m)^func\s+(?:\([^)]+\)\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*\(", EntityKind::Function),
            (r"(?m)^type\s+([A-Za-z_][A-Za-z0-9_]*)\s+struct", EntityKind::Struct),
            (r"(?m)^type\s+([A-Za-z_][A-Za-z0-9_]*)\s+interface", EntityKind::Interface),
        ],
        _ => vec![],
    };

    let mut out = Vec::new();
    for (pat, kind) in patterns {
        let re = compile(pat);
        for cap in re.captures_iter(src) {
            let name = cap.get(1).unwrap().as_str().to_string();
            let start = cap.get(0).unwrap().start();
            let line = (src[..start].bytes().filter(|b| *b == b'\n').count() + 1) as u32;
            let id = format!("{path}:{name}:{:?}", kind).to_lowercase();
            out.push(Entity {
                id,
                path: path.to_string(),
                name,
                kind: kind.clone(),
                start_line: line,
                end_line: line,
                language: lang.to_string(),
            });
        }
    }
    out
}

fn names_referenced(src: &str, self_name: &str) -> HashSet<String> {
    let re = compile(r"\b([A-Za-z_][A-Za-z0-9_]{2,})\s*\(");
    let mut set = HashSet::new();
    for cap in re.captures_iter(src) {
        let n = cap.get(1).unwrap().as_str();
        if n != self_name
            && !matches!(
                n,
                "if" | "for" | "while" | "match" | "return" | "self" | "Super" | "printf" | "println"
                    | "format" | "Ok" | "Err" | "Some" | "None" | "vec" | "String" | "print"
                    | "len" | "range" | "async" | "await"
            )
        {
            set.insert(n.to_string());
        }
    }
    set
}

fn extract_imports(path: &str, lang: &str, src: &str) -> Vec<String> {
    let _ = path;
    let mut out = Vec::new();
    let patterns = match lang {
        "rust" => vec![r#"(?m)^use\s+([A-Za-z0-9_:`:{} ,\*]+);"#],
        "python" => vec![r"(?m)^(?:from\s+(\S+)\s+import|import\s+(\S+))"],
        "typescript" | "javascript" => vec![r#"(?m)^import\s+.+?\s+from\s+['\"]([^'\"]+)['\"]"#],
        "go" => vec![r#"(?m)^\s*"([^"]+)""#],
        _ => vec![],
    };
    for pat in patterns {
        let re = compile(pat);
        for cap in re.captures_iter(src) {
            for i in 1..cap.len() {
                if let Some(m) = cap.get(i) {
                    out.push(m.as_str().to_string());
                }
            }
        }
    }
    out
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
    for e in entities {
        out.extend(store.callers_of(&e.id)?);
    }
    Ok(out)
}

pub fn ask_owners(store: &Store, path: &str) -> Result<Option<String>> {
    store.owner_for_path(path)
}

/// Contract-ish paths: schemas, migrations, lockfiles, OpenAPI, protobufs.
pub fn is_contract_path(path: &str) -> bool {
    let p = path.to_lowercase();
    p.contains("migration")
        || p.ends_with("schema.prisma")
        || p.ends_with(".proto")
        || p.contains("openapi")
        || p.ends_with("package-lock.json")
        || p.ends_with("cargo.lock")
        || p.ends_with("go.sum")
        || p.ends_with("pnpm-lock.yaml")
        || p.ends_with("yarn.lock")
        || p.contains("/contracts/")
        || p.contains("schema.sql")
}

pub fn ask_contracts(store: &Store) -> Result<Vec<Entity>> {
    let all = store.search_entities("", 10_000)?;
    // search with empty returns limited; scan via path heuristic from entities
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for e in all {
        if is_contract_path(&e.path) && seen.insert(e.path.clone()) {
            out.push(e);
        }
    }
    // also walk for contract files without entities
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
            });
        }
    }
    Ok(out)
}

pub fn blast_radius(store: &Store, paths: &[String]) -> Result<agensrc_core::BlastRadius> {
    let mut entities = store.all_entity_ids_for_paths(paths)?;
    let mut packages = HashSet::new();
    for p in paths {
        if let Some(top) = p.split('/').next() {
            packages.insert(top.to_string());
        }
        // include callers one hop
        for e in store.entities_in_path(p)? {
            for c in store.callers_of(&e.id)? {
                entities.push(c.id);
            }
        }
    }
    entities.sort();
    entities.dedup();
    let mut pkgs: Vec<_> = packages.into_iter().collect();
    pkgs.sort();
    Ok(agensrc_core::BlastRadius {
        entity_count: entities.len(),
        path_count: paths.len(),
        packages: pkgs,
        entities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extracts_rust_fn() {
        let src = "pub fn hello() {}\nfn world() {}\n";
        let ents = extract_entities("src/lib.rs", "rust", src);
        assert!(ents.iter().any(|e| e.name == "hello"));
        assert!(ents.iter().any(|e| e.name == "world"));
    }

    #[test]
    fn map_smoke() {
        let dir = tempdir().unwrap();
        std::process::Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main() {}\nfn helper() { main(); }\n").unwrap();
        let store = Store::init(dir.path()).unwrap();
        let stats = GraphIndexer::map_repo(&store).unwrap();
        assert!(stats.entities >= 2);
    }
}
