//! CODEOWNERS seeding.

use agensrc_core::Store;
use anyhow::Result;
use std::fs;
use std::path::Path;

pub fn seed_owners(store: &Store) -> Result<()> {
    store.clear_owners()?;
    let root = &store.repo;
    let candidates = [
        root.join("CODEOWNERS"),
        root.join(".github/CODEOWNERS"),
        root.join("docs/CODEOWNERS"),
    ];
    for path in candidates {
        if path.is_file() {
            load_codeowners(store, &path)?;
            return Ok(());
        }
    }
    Ok(())
}

fn load_codeowners(store: &Store, path: &Path) -> Result<()> {
    let text = fs::read_to_string(path)?;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(pattern) = parts.next() else {
            continue;
        };
        let owners: Vec<_> = parts.collect();
        if owners.is_empty() {
            continue;
        }
        let prefix = pattern.trim_start_matches('/').replace("*", "");
        let prefix = if prefix.is_empty() {
            "/".to_string()
        } else if pattern.ends_with('/') || pattern.contains('*') {
            prefix
        } else {
            // file pattern — use directory
            std::path::Path::new(&prefix)
                .parent()
                .map(|p| {
                    let s = p.to_string_lossy().to_string();
                    if s.is_empty() {
                        prefix.clone()
                    } else {
                        s + "/"
                    }
                })
                .unwrap_or(prefix)
        };
        store.set_owner(&prefix, &owners.join(" "))?;
    }
    Ok(())
}
