//! Contract / schema field diffs (proto, SQL, OpenAPI, lockfile majors).

use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("regex")
}

pub fn is_contract_path(path: &str) -> bool {
    let p = path.to_lowercase();
    p.contains("migration")
        || p.ends_with("schema.prisma")
        || p.ends_with(".proto")
        || p.contains("openapi")
        || p.ends_with(".yaml") && p.contains("api")
        || p.ends_with("package-lock.json")
        || p.ends_with("cargo.lock")
        || p.ends_with("go.sum")
        || p.ends_with("pnpm-lock.yaml")
        || p.ends_with("yarn.lock")
        || p.contains("/contracts/")
        || p.contains("schema.sql")
}

pub fn is_lockfile(path: &str) -> bool {
    let p = path.to_lowercase();
    p.ends_with("package-lock.json")
        || p.ends_with("cargo.lock")
        || p.ends_with("go.sum")
        || p.ends_with("pnpm-lock.yaml")
        || p.ends_with("yarn.lock")
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ContractBreaking {
    pub path: String,
    pub detail: String,
}

/// Diff two contract file blobs; return breaking changes.
pub fn diff_contract(path: &str, base: &str, ours: &str) -> Vec<ContractBreaking> {
    let p = path.to_lowercase();
    if p.ends_with(".proto") {
        return diff_proto(path, base, ours);
    }
    if p.contains("migration") || p.contains("schema.sql") || p.ends_with("schema.prisma") {
        return diff_sqlish(path, base, ours);
    }
    if p.contains("openapi") || (p.ends_with(".yaml") && p.contains("api")) || p.ends_with(".json")
    {
        if p.contains("openapi") || p.contains("swagger") {
            return diff_openapi(path, base, ours);
        }
    }
    if is_lockfile(path) {
        return diff_lockfile_majors(path, base, ours);
    }
    Vec::new()
}

fn diff_proto(path: &str, base: &str, ours: &str) -> Vec<ContractBreaking> {
    let base_fields = proto_fields(base);
    let ours_fields = proto_fields(ours);
    let mut out = Vec::new();
    for (key, (num, ty)) in &base_fields {
        match ours_fields.get(key) {
            None => out.push(ContractBreaking {
                path: path.to_string(),
                detail: format!("proto field removed: {key} = {num}"),
            }),
            Some((n2, ty2)) if n2 != num => out.push(ContractBreaking {
                path: path.to_string(),
                detail: format!("proto field number changed: {key} {num} -> {n2}"),
            }),
            Some((_, ty2)) if ty2 != ty => out.push(ContractBreaking {
                path: path.to_string(),
                detail: format!("proto field type changed: {key} {ty} -> {ty2}"),
            }),
            _ => {}
        }
    }
    // reused numbers
    let mut by_num: HashMap<u32, String> = HashMap::new();
    for (key, (num, _)) in &ours_fields {
        if let Some(old) = by_num.insert(*num, key.clone()) {
            if old != *key {
                out.push(ContractBreaking {
                    path: path.to_string(),
                    detail: format!("proto field number {num} reused by {old} and {key}"),
                });
            }
        }
    }
    out
}

fn proto_fields(src: &str) -> HashMap<String, (u32, String)> {
    // Match field decls anywhere (inline or multiline), skip message/enum keywords as types
    let re = compile(
        r"(?m)(?:optional|required|repeated)?\s*([A-Za-z0-9_.]+)\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(\d+)",
    );
    let mut map = HashMap::new();
    for cap in re.captures_iter(src) {
        let ty = cap.get(1).unwrap().as_str().to_string();
        if matches!(ty.as_str(), "message" | "enum" | "service" | "rpc" | "option" | "syntax" | "package" | "import") {
            continue;
        }
        let name = cap.get(2).unwrap().as_str().to_string();
        let num: u32 = cap.get(3).unwrap().as_str().parse().unwrap_or(0);
        map.insert(name, (num, ty));
    }
    map
}

fn diff_sqlish(path: &str, base: &str, ours: &str) -> Vec<ContractBreaking> {
    let _ = base;
    let upper = ours.to_uppercase();
    let mut out = Vec::new();
    for needle in ["DROP TABLE", "DROP COLUMN", "ALTER TABLE"] {
        if upper.contains(needle) {
            // only flag destructive forms
            if needle.starts_with("DROP")
                || ours.to_uppercase().contains("DROP COLUMN")
                || ours.to_uppercase().contains("NOT NULL")
            {
                out.push(ContractBreaking {
                    path: path.to_string(),
                    detail: format!("migration contains potentially breaking SQL ({needle})"),
                });
                break;
            }
        }
    }
    // prisma: removed fields — compare model field names
    if path.ends_with("schema.prisma") {
        let b = prisma_fields(base);
        let o = prisma_fields(ours);
        for f in &b {
            if !o.contains(f) {
                out.push(ContractBreaking {
                    path: path.to_string(),
                    detail: format!("prisma field removed: {f}"),
                });
            }
        }
    }
    out
}

fn prisma_fields(src: &str) -> HashSet<String> {
    let re = compile(r"(?m)^\s+([a-zA-Z_][a-zA-Z0-9_]*)\s+[A-Za-z]");
    let mut set = HashSet::new();
    for cap in re.captures_iter(src) {
        let name = cap.get(1).unwrap().as_str();
        if !matches!(name, "model" | "enum" | "datasource" | "generator") {
            set.insert(name.to_string());
        }
    }
    set
}

fn diff_openapi(path: &str, base: &str, ours: &str) -> Vec<ContractBreaking> {
    let b = openapi_ops(base);
    let o = openapi_ops(ours);
    let mut out = Vec::new();
    for op in &b {
        if !o.contains(op) {
            out.push(ContractBreaking {
                path: path.to_string(),
                detail: format!("OpenAPI operation removed: {op}"),
            });
        }
    }
    out
}

fn openapi_ops(src: &str) -> HashSet<String> {
    // very light: /paths and method keys
    let re = compile(r#"(?m)^\s{2,}(/[A-Za-z0-9_{}/-]+):\s*$"#);
    let method_re = compile(r"(?m)^\s{4,}(get|post|put|patch|delete):\s*$");
    let mut ops = HashSet::new();
    let mut current = String::new();
    for line in src.lines() {
        if let Some(cap) = re.captures(line) {
            current = cap.get(1).unwrap().as_str().to_string();
        } else if let Some(cap) = method_re.captures(line) {
            if !current.is_empty() {
                ops.insert(format!(
                    "{} {}",
                    cap.get(1).unwrap().as_str().to_uppercase(),
                    current
                ));
            }
        }
    }
    ops
}

fn diff_lockfile_majors(path: &str, base: &str, ours: &str) -> Vec<ContractBreaking> {
    let b = cargo_lock_versions(base);
    let o = cargo_lock_versions(ours);
    if b.is_empty() && o.is_empty() {
        return Vec::new(); // not cargo.lock or unparsed — presence alone is not a risk
    }
    let mut out = Vec::new();
    for (name, ver) in &b {
        if let Some(newv) = o.get(name) {
            if major(ver) != major(newv) {
                out.push(ContractBreaking {
                    path: path.to_string(),
                    detail: format!("dependency {name} major bump {ver} -> {newv}"),
                });
            }
        }
    }
    out
}

fn cargo_lock_versions(src: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if !src.contains("[[package]]") {
        return map;
    }
    let name_re = compile(r#"(?m)^name\s*=\s*"([^"]+)""#);
    let ver_re = compile(r#"(?m)^version\s*=\s*"([^"]+)""#);
    let mut current_name = None;
    for line in src.lines() {
        if line.starts_with("[[package]]") {
            current_name = None;
        } else if let Some(c) = name_re.captures(line) {
            current_name = Some(c.get(1).unwrap().as_str().to_string());
        } else if let Some(c) = ver_re.captures(line) {
            if let Some(n) = current_name.take() {
                map.insert(n, c.get(1).unwrap().as_str().to_string());
            }
        }
    }
    map
}

fn major(ver: &str) -> &str {
    ver.split('.').next().unwrap_or(ver)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proto_field_removal() {
        let base = "message M { string name = 1; int32 age = 2; }";
        let ours = "message M { string name = 1; }";
        let breaks = diff_contract("api/foo.proto", base, ours);
        assert!(breaks.iter().any(|b| b.detail.contains("age")));
    }

    #[test]
    fn lockfile_presence_not_breaking() {
        let breaks = diff_contract("Cargo.lock", "x", "y");
        assert!(breaks.is_empty());
    }
}
