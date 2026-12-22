//! Tree-sitter primary extractors with regex fallback.

use agensrc_core::{Diagnostic, Entity, EntityKind};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Parser, Tree};

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("regex")
}

pub fn language_for(path: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(path).extension()?.to_str()?;
    match ext {
        "rs" => Some("rust"),
        "py" => Some("python"),
        "ts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "go" => Some("go"),
        "swift" => Some("swift"),
        "kt" | "kts" => Some("kotlin"),
        _ => None,
    }
}

/// Languages that carry structured declaration facts and structured API diffing.
pub fn has_structured_facts(lang: &str) -> bool {
    matches!(lang, "swift" | "kotlin")
}

fn looks_like_source(lang: &str, src: &str) -> bool {
    match lang {
        "kotlin" => src.contains("fun ") || src.contains("class ") || src.contains("object "),
        "swift" => src.contains("func ") || src.contains("class ") || src.contains("struct "),
        _ => !src.trim().is_empty(),
    }
}

pub fn extract_file(path: &str, lang: &str, src: &str) -> Vec<Entity> {
    extract_file_diag(path, lang, src).0
}

/// Extract entities and report what the analysis could not do.
pub fn extract_file_diag(path: &str, lang: &str, src: &str) -> (Vec<Entity>, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    if has_structured_facts(lang) {
        let kotlin_parse = (lang == "kotlin").then(|| expand_kotlin_same_line_bodies(src));
        let parse_src = kotlin_parse
            .as_ref()
            .map(|(text, _)| text.as_str())
            .unwrap_or(src);
        let byte_map = kotlin_parse
            .as_ref()
            .map(|(_, map)| map.as_slice())
            .unwrap_or(&[]);
        let ents = match structured_tree(lang, parse_src) {
            Some(tree) => {
                collect_parse_diagnostics(path, lang, parse_src, tree.root_node(), &mut diags);
                if lang == "kotlin" {
                    remap_diagnostic_lines(&mut diags, src, parse_src, byte_map);
                }
                let mut out = Vec::new();
                match lang {
                    "swift" => crate::swift::walk(path, src, tree.root_node(), &mut out, &mut diags),
                    _ => {
                        crate::kotlin::walk(path, parse_src, tree.root_node(), &mut out, &mut diags);
                        remap_kotlin_entities(&mut out, src, byte_map);
                    }
                }
                out
            }
            None => Vec::new(),
        };
        if !ents.is_empty() {
            return (ents, diags);
        }
        let fallback = extract_regex(path, lang, src);
        if !fallback.is_empty() {
            diags.push(Diagnostic {
                path: path.to_string(),
                language: lang.to_string(),
                code: "regex_fallback".into(),
                message: "tree-sitter produced no declarations; names come from a regex fallback and carry no signature facts".into(),
                line: 1,
            });
        } else if looks_like_source(lang, src) {
            diags.push(Diagnostic {
                path: path.to_string(),
                language: lang.to_string(),
                code: "unsupported_syntax".into(),
                message: "no declarations could be indexed; the file uses syntax this extractor does not model".into(),
                line: 1,
            });
        }
        return (fallback, diags);
    }
    match extract_tree_sitter(path, lang, src) {
        Some(ents) if !ents.is_empty() => (ents, diags),
        _ => (extract_regex(path, lang, src), diags),
    }
}

fn structured_tree(lang: &str, src: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    let language = match lang {
        "swift" => tree_sitter_swift::LANGUAGE.into(),
        "kotlin" => tree_sitter_kotlin_ng::LANGUAGE.into(),
        _ => return None,
    };
    parser.set_language(&language).ok()?;
    parser.parse(src, None)
}

/// tree-sitter-kotlin-ng needs a newline (or `;`) after a class member. Members written on
/// the same line as `{` become ERROR nodes; for interfaces that ERROR can swallow the rest
/// of the file. Insert newlines around `{` / `}` outside strings and comments so the
/// original declarations stay visible. `map[expanded_byte] = original_byte`.
fn expand_kotlin_same_line_bodies(src: &str) -> (String, Vec<usize>) {
    let b = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len() + 8);
    let mut map: Vec<usize> = Vec::with_capacity(b.len() + 8);
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() {
                push_orig(&mut out, &mut map, b[i], i);
                if b[i] == b'\n' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            push_orig(&mut out, &mut map, b[i], i);
            push_orig(&mut out, &mut map, b[i + 1], i + 1);
            i += 2;
            while i < b.len() {
                push_orig(&mut out, &mut map, b[i], i);
                if b[i] == b'*' && i + 1 < b.len() && b[i + 1] == b'/' {
                    push_orig(&mut out, &mut map, b[i + 1], i + 1);
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b[i] == b'"' {
            let triple = i + 2 < b.len() && b[i + 1] == b'"' && b[i + 2] == b'"';
            if triple {
                for k in 0..3 {
                    push_orig(&mut out, &mut map, b[i + k], i + k);
                }
                i += 3;
                while i < b.len() {
                    if b[i] == b'"' && i + 2 < b.len() && b[i + 1] == b'"' && b[i + 2] == b'"' {
                        for k in 0..3 {
                            push_orig(&mut out, &mut map, b[i + k], i + k);
                        }
                        i += 3;
                        break;
                    }
                    push_orig(&mut out, &mut map, b[i], i);
                    i += 1;
                }
            } else {
                push_orig(&mut out, &mut map, b[i], i);
                i += 1;
                while i < b.len() {
                    push_orig(&mut out, &mut map, b[i], i);
                    if b[i] == b'\\' && i + 1 < b.len() {
                        push_orig(&mut out, &mut map, b[i + 1], i + 1);
                        i += 2;
                        continue;
                    }
                    if b[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            continue;
        }
        if b[i] == b'\'' {
            push_orig(&mut out, &mut map, b[i], i);
            i += 1;
            while i < b.len() {
                push_orig(&mut out, &mut map, b[i], i);
                if b[i] == b'\\' && i + 1 < b.len() {
                    push_orig(&mut out, &mut map, b[i + 1], i + 1);
                    i += 2;
                    continue;
                }
                if b[i] == b'\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b[i] == b'{' {
            push_orig(&mut out, &mut map, b'{', i);
            let next = next_non_hspace(b, i + 1);
            if !matches!(next, None | Some(b'}') | Some(b'\n') | Some(b'\r')) {
                push_inserted_nl(&mut out, &mut map, i);
            }
            i += 1;
            continue;
        }
        if b[i] == b'}' {
            let prev = prev_non_hspace(&out);
            if !matches!(prev, None | Some(b'{') | Some(b'\n') | Some(b'\r')) {
                push_inserted_nl(&mut out, &mut map, i);
            }
            push_orig(&mut out, &mut map, b'}', i);
            i += 1;
            continue;
        }
        push_orig(&mut out, &mut map, b[i], i);
        i += 1;
    }
    map.push(src.len());
    let text = String::from_utf8(out).unwrap_or_else(|_| src.to_string());
    (text, map)
}

fn push_orig(out: &mut Vec<u8>, map: &mut Vec<usize>, byte: u8, orig: usize) {
    out.push(byte);
    map.push(orig);
}

fn push_inserted_nl(out: &mut Vec<u8>, map: &mut Vec<usize>, orig: usize) {
    out.push(b'\n');
    map.push(orig);
}

fn next_non_hspace(b: &[u8], mut i: usize) -> Option<u8> {
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    b.get(i).copied()
}

fn prev_non_hspace(out: &[u8]) -> Option<u8> {
    let mut i = out.len();
    while i > 0 {
        i -= 1;
        if out[i] != b' ' && out[i] != b'\t' {
            return Some(out[i]);
        }
    }
    None
}

fn remap_kotlin_entities(ents: &mut [Entity], original: &str, map: &[usize]) {
    if map.is_empty() {
        return;
    }
    let mut ids = HashMap::new();
    for e in ents.iter_mut() {
        let old = e.id.clone();
        let sb = map
            .get(e.start_byte as usize)
            .copied()
            .unwrap_or(original.len());
        let mut eb = map
            .get(e.end_byte as usize)
            .copied()
            .unwrap_or(original.len());
        if eb < sb {
            eb = sb;
        }
        e.start_byte = sb as u32;
        e.end_byte = eb as u32;
        e.start_line = byte_to_line(original, sb);
        e.end_line = byte_to_line(original, eb.saturating_sub(1).max(sb));
        e.id = format!(
            "{}#{}#{:?}@{}",
            e.path, e.qualified_name, e.kind, e.start_byte
        )
        .to_lowercase();
        ids.insert(old, e.id.clone());
    }
    for e in ents.iter_mut() {
        if let Some(pid) = e.parent_id.clone() {
            if let Some(nid) = ids.get(&pid) {
                e.parent_id = Some(nid.clone());
            }
        }
    }
}

fn remap_diagnostic_lines(
    diags: &mut [Diagnostic],
    original: &str,
    expanded: &str,
    map: &[usize],
) {
    if original == expanded || map.is_empty() {
        return;
    }
    for d in diags.iter_mut() {
        if d.line == 0 {
            continue;
        }
        let exp_byte = line_to_byte(expanded, d.line);
        let orig_byte = map.get(exp_byte).copied().unwrap_or(original.len());
        d.line = byte_to_line(original, orig_byte);
    }
}

fn line_to_byte(src: &str, line: u32) -> usize {
    if line <= 1 {
        return 0;
    }
    let mut seen = 1u32;
    for (i, c) in src.bytes().enumerate() {
        if c == b'\n' {
            seen += 1;
            if seen == line {
                return i + 1;
            }
        }
    }
    src.len()
}

/// Report syntax errors / missing nodes found by tree-sitter (max 5 per file).
pub(crate) fn collect_parse_diagnostics(
    path: &str,
    lang: &str,
    src: &str,
    root: Node,
    diags: &mut Vec<Diagnostic>,
) {
    if !root.has_error() {
        return;
    }
    let mut found = 0usize;
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if (n.is_error() || n.is_missing()) && found < 5 {
            found += 1;
            let text: String = src[n.start_byte()..n.end_byte().min(src.len())]
                .chars()
                .take(40)
                .collect();
            diags.push(Diagnostic {
                path: path.to_string(),
                language: lang.to_string(),
                code: "parse_error".into(),
                message: format!(
                    "{} node `{}` near `{}`; declarations in this region may be missing or wrong",
                    if n.is_missing() { "missing" } else { "error" },
                    n.kind(),
                    text.replace('\n', " ")
                ),
                line: n.start_position().row as u32 + 1,
            });
            continue;
        }
        if n.has_error() {
            let mut c = n.walk();
            for ch in n.children(&mut c) {
                stack.push(ch);
            }
        }
    }
    if found == 0 {
        diags.push(Diagnostic {
            path: path.to_string(),
            language: lang.to_string(),
            code: "parse_uncertain".into(),
            message: "parser flagged an error without a locatable error node (known grammar edge case, e.g. members on the same line as `{`); declarations were still extracted but may be incomplete".into(),
            line: 1,
        });
    }
}

pub(crate) fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[allow(clippy::too_many_arguments)]
fn make_entity(
    path: &str,
    lang: &str,
    name: &str,
    kind: EntityKind,
    start_byte: usize,
    end_byte: usize,
    src: &str,
    signature: &str,
    parent_id: Option<String>,
    qualified: &str,
) -> Entity {
    let start_line = byte_to_line(src, start_byte);
    let end_line = byte_to_line(src, end_byte.saturating_sub(1).max(start_byte));
    let qn = if qualified.is_empty() {
        name.to_string()
    } else {
        qualified.to_string()
    };
    let id = format!(
        "{path}#{qn}#{:?}@{}",
        kind,
        start_byte
    )
    .to_lowercase();
    Entity {
        id,
        path: path.to_string(),
        name: name.to_string(),
        kind,
        start_line,
        end_line,
        language: lang.to_string(),
        qualified_name: qn,
        signature: signature.to_string(),
        parent_id,
        start_byte: start_byte as u32,
        end_byte: end_byte as u32,
        facts: None,
    }
}

fn byte_to_line(src: &str, byte: usize) -> u32 {
    let b = byte.min(src.len());
    (src[..b].bytes().filter(|c| *c == b'\n').count() + 1) as u32
}

fn node_text<'a>(src: &'a str, node: Node) -> &'a str {
    &src[node.start_byte()..node.end_byte().min(src.len())]
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_entity_shared(
    path: &str,
    lang: &str,
    name: &str,
    kind: EntityKind,
    start_byte: usize,
    end_byte: usize,
    src: &str,
    signature: &str,
    parent_id: Option<String>,
    qualified: &str,
) -> Entity {
    make_entity(
        path, lang, name, kind, start_byte, end_byte, src, signature, parent_id, qualified,
    )
}

pub(crate) fn node_text_shared<'a>(src: &'a str, node: Node) -> &'a str {
    node_text(src, node)
}

#[allow(clippy::manual_find)]
fn first_child_named<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == kind {
            return Some(child);
        }
    }
    None
}

fn find_named_descendant<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(n) = find_named_descendant(child, kind) {
            return Some(n);
        }
    }
    None
}

fn collect_rust_functions(
    path: &str,
    lang: &str,
    src: &str,
    node: Node,
    parent_id: Option<String>,
    type_name: Option<&str>,
    out: &mut Vec<Entity>,
) {
    if node.kind() == "function_item" {
        if let Some(name_node) = first_child_named(node, "identifier") {
            let name = node_text(src, name_node);
            let sig = first_line_sig(src, node.start_byte(), node.end_byte());
            let qn = match type_name {
                Some(t) => format!("{t}::{name}"),
                None => name.to_string(),
            };
            let e = make_entity(
                path,
                lang,
                name,
                EntityKind::Function,
                node.start_byte(),
                node.end_byte(),
                src,
                &sig,
                parent_id.clone(),
                &qn,
            );
            out.push(e);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_rust_functions(path, lang, src, child, parent_id.clone(), type_name, out);
    }
}

fn extract_tree_sitter(path: &str, lang: &str, src: &str) -> Option<Vec<Entity>> {
    let mut parser = Parser::new();
    let language = match lang {
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        _ => return None,
    };
    parser.set_language(&language).ok()?;
    let tree = parser.parse(src, None)?;
    let mut out = Vec::new();
    walk_decls(path, lang, src, tree.root_node(), None, &mut out);
    Some(out)
}

fn walk_decls(
    path: &str,
    lang: &str,
    src: &str,
    node: Node,
    parent_id: Option<String>,
    out: &mut Vec<Entity>,
) {
    match lang {
        "rust" => walk_rust(path, lang, src, node, parent_id, out),
        "python" => walk_python(path, lang, src, node, parent_id, out),
        "javascript" | "typescript" | "tsx" => walk_js(path, lang, src, node, parent_id, out),
        "go" => walk_go(path, lang, src, node, parent_id, out),
        _ => {}
    }
}

fn walk_rust(
    path: &str,
    lang: &str,
    src: &str,
    node: Node,
    parent_id: Option<String>,
    out: &mut Vec<Entity>,
) {
    let kind = node.kind();
    if matches!(
        kind,
        "function_item" | "struct_item" | "enum_item" | "trait_item" | "mod_item" | "impl_item"
    ) {
        if kind == "impl_item" {
            // walk methods inside impl (may be nested under declaration_list)
            let type_name = find_named_descendant(node, "type_identifier")
                .map(|n| node_text(src, n).to_string())
                .unwrap_or_else(|| "impl".into());
            collect_rust_functions(path, lang, src, node, parent_id.clone(), Some(&type_name), out);
            return;
        }

        let name_node = first_child_named(node, "identifier")
            .or_else(|| first_child_named(node, "type_identifier"));
        if let Some(name_node) = name_node {
            let name = node_text(src, name_node);
            let ek = match kind {
                "function_item" => EntityKind::Function,
                "struct_item" => EntityKind::Struct,
                "enum_item" => EntityKind::Type,
                "trait_item" => EntityKind::Trait,
                "mod_item" => EntityKind::Module,
                _ => EntityKind::Other,
            };
            let sig = first_line_sig(src, node.start_byte(), node.end_byte());
            let e = make_entity(
                path,
                lang,
                name,
                ek,
                node.start_byte(),
                node.end_byte(),
                src,
                &sig,
                parent_id.clone(),
                name,
            );
            let id = e.id.clone();
            out.push(e);
            // recurse into body for nested items
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                walk_rust(path, lang, src, child, Some(id.clone()), out);
            }
            return;
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_rust(path, lang, src, child, parent_id.clone(), out);
    }
}

fn walk_python(
    path: &str,
    lang: &str,
    src: &str,
    node: Node,
    parent_id: Option<String>,
    out: &mut Vec<Entity>,
) {
    let kind = node.kind();
    if kind == "function_definition" || kind == "class_definition" {
        if let Some(name_node) = first_child_named(node, "identifier") {
            let name = node_text(src, name_node);
            let ek = if kind == "class_definition" {
                EntityKind::Class
            } else {
                EntityKind::Function
            };
            let sig = first_line_sig(src, node.start_byte(), node.end_byte());
            let e = make_entity(
                path,
                lang,
                name,
                ek,
                node.start_byte(),
                node.end_byte(),
                src,
                &sig,
                parent_id.clone(),
                name,
            );
            let id = e.id.clone();
            out.push(e);
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                walk_python(path, lang, src, child, Some(id.clone()), out);
            }
            return;
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_python(path, lang, src, child, parent_id.clone(), out);
    }
}

fn walk_js(
    path: &str,
    lang: &str,
    src: &str,
    node: Node,
    parent_id: Option<String>,
    out: &mut Vec<Entity>,
) {
    let kind = node.kind();
    if matches!(
        kind,
        "function_declaration" | "class_declaration" | "method_definition" | "interface_declaration" | "type_alias_declaration"
    ) {
        let name_node = first_child_named(node, "identifier")
            .or_else(|| first_child_named(node, "property_identifier"))
            .or_else(|| first_child_named(node, "type_identifier"));
        if let Some(name_node) = name_node {
            let name = node_text(src, name_node);
            let ek = match kind {
                "class_declaration" => EntityKind::Class,
                "interface_declaration" | "type_alias_declaration" => EntityKind::Interface,
                _ => EntityKind::Function,
            };
            let sig = first_line_sig(src, node.start_byte(), node.end_byte());
            let e = make_entity(
                path,
                lang,
                name,
                ek,
                node.start_byte(),
                node.end_byte(),
                src,
                &sig,
                parent_id.clone(),
                name,
            );
            let id = e.id.clone();
            out.push(e);
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                walk_js(path, lang, src, child, Some(id.clone()), out);
            }
            return;
        }
    }
    // const foo = (...) =>
    if kind == "lexical_declaration" || kind == "variable_declaration" {
        // handled loosely via regex fallback for arrows
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_js(path, lang, src, child, parent_id.clone(), out);
    }
}

fn walk_go(
    path: &str,
    lang: &str,
    src: &str,
    node: Node,
    parent_id: Option<String>,
    out: &mut Vec<Entity>,
) {
    let kind = node.kind();
    if kind == "function_declaration" || kind == "method_declaration" {
        if let Some(name_node) = first_child_named(node, "identifier")
            .or_else(|| first_child_named(node, "field_identifier"))
        {
            let name = node_text(src, name_node);
            let sig = first_line_sig(src, node.start_byte(), node.end_byte());
            let e = make_entity(
                path,
                lang,
                name,
                EntityKind::Function,
                node.start_byte(),
                node.end_byte(),
                src,
                &sig,
                parent_id.clone(),
                name,
            );
            out.push(e);
        }
    } else if kind == "type_declaration" {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "type_spec" {
                if let Some(name_node) = first_child_named(child, "type_identifier") {
                    let name = node_text(src, name_node);
                    let sig = first_line_sig(src, child.start_byte(), child.end_byte());
                    let is_iface = node_text(src, child).contains("interface");
                    let ek = if is_iface {
                        EntityKind::Interface
                    } else {
                        EntityKind::Struct
                    };
                    out.push(make_entity(
                        path,
                        lang,
                        name,
                        ek,
                        child.start_byte(),
                        child.end_byte(),
                        src,
                        &sig,
                        parent_id.clone(),
                        name,
                    ));
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_go(path, lang, src, child, parent_id.clone(), out);
    }
}

fn first_line_sig(src: &str, start: usize, end: usize) -> String {
    let slice = &src[start.min(src.len())..end.min(src.len())];
    slice
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('{')
        .trim()
        .to_string()
}

/// Regex fallback with indented methods and brace-based end lines.
pub fn extract_regex(path: &str, lang: &str, src: &str) -> Vec<Entity> {
    let patterns: Vec<(&str, EntityKind)> = match lang {
        "rust" => vec![
            (
                r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Function,
            ),
            (
                r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Struct,
            ),
            (
                r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?enum\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Type,
            ),
            (
                r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?trait\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Trait,
            ),
            (
                r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Module,
            ),
        ],
        "python" => vec![
            (
                r"(?m)^[ \t]*(?:async\s+)?def\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Function,
            ),
            (
                r"(?m)^[ \t]*class\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Class,
            ),
        ],
        "typescript" | "tsx" | "javascript" => vec![
            (
                r"(?m)^[ \t]*(?:export\s+)?(?:async\s+)?function\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Function,
            ),
            (
                r"(?m)^[ \t]*(?:export\s+)?class\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Class,
            ),
            (
                r"(?m)^[ \t]*(?:export\s+)?(?:type|interface)\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Interface,
            ),
            (
                r"(?m)^[ \t]*(?:export\s+)?const\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(?:async\s*)?\(",
                EntityKind::Function,
            ),
        ],
        "go" => vec![
            (
                r"(?m)^func\s+(?:\([^)]+\)\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*\(",
                EntityKind::Function,
            ),
            (
                r"(?m)^type\s+([A-Za-z_][A-Za-z0-9_]*)\s+struct",
                EntityKind::Struct,
            ),
            (
                r"(?m)^type\s+([A-Za-z_][A-Za-z0-9_]*)\s+interface",
                EntityKind::Interface,
            ),
        ],
        "swift" => vec![
            (
                r"(?m)^[ \t]*(?:@\w+\s+)*(?:(?:public|open|internal|fileprivate|private|static|final|override|mutating|nonisolated)\s+)*func\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Function,
            ),
            (
                r"(?m)^[ \t]*(?:@\w+\s+)*(?:(?:public|open|internal|fileprivate|private|final)\s+)*(?:class|struct|enum|actor)\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Class,
            ),
            (
                r"(?m)^[ \t]*(?:(?:public|open|internal|fileprivate|private)\s+)*protocol\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Protocol,
            ),
        ],
        "kotlin" => vec![
            (
                r"(?m)^[ \t]*(?:context\s*\([^)]*\)\s*)?(?:@\w+\s+)*(?:(?:public|private|protected|internal|override|open|suspend|inline|operator|tailrec)\s+)*fun\s+(?:<[^>]*>\s*)?(?:[A-Za-z_][A-Za-z0-9_<>?,. ]*\.)?([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Function,
            ),
            (
                r"(?m)^[ \t]*(?:@\w+\s+)*(?:(?:public|private|protected|internal|open|abstract|sealed|data|enum|inner|annotation|fun)\s+)*(?:class|interface)\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Class,
            ),
            (
                r"(?m)^[ \t]*(?:(?:public|private|internal)\s+)*object\s+([A-Za-z_][A-Za-z0-9_]*)",
                EntityKind::Object,
            ),
        ],
        _ => vec![],
    };

    let mut out = Vec::new();
    for (pat, kind) in patterns {
        let re = compile(pat);
        for cap in re.captures_iter(src) {
            let m = cap.get(0).unwrap();
            let name = cap.get(1).unwrap().as_str();
            if lang == "kotlin" && name == "interface" {
                continue;
            }
            let start = m.start();
            let end = find_block_end(src, start);
            let sig = first_line_sig(src, start, end);
            out.push(make_entity(
                path,
                lang,
                name,
                kind,
                start,
                end,
                src,
                &sig,
                None,
                name,
            ));
        }
    }
    out
}

fn find_block_end(src: &str, start: usize) -> usize {
    let bytes = src.as_bytes();
    let mut i = start;
    // find first { or : (python)
    while i < bytes.len() && bytes[i] != b'{' && bytes[i] != b':' {
        if bytes[i] == b'\n' && !src[start..i].contains('{') {
            // single-line decl without body
            return i;
        }
        i += 1;
    }
    if i >= bytes.len() {
        return src.len();
    }
    if bytes[i] == b':' {
        // python: end at next dedent roughly — use next top-level-ish def/class or EOF
        let line_start_indent = {
            let line_start = src[..start].rfind('\n').map(|n| n + 1).unwrap_or(0);
            src[line_start..start]
                .chars()
                .take_while(|c| c.is_whitespace())
                .count()
        };
        let rest = &src[i + 1..];
        for (off, line) in rest.split_inclusive('\n').scan(0usize, |acc, line| {
            let start_off = *acc;
            *acc += line.len();
            Some((start_off, line))
        }) {
            if line.trim().is_empty() {
                continue;
            }
            let indent = line.chars().take_while(|c| c.is_whitespace()).count();
            if indent <= line_start_indent
                && (line.trim_start().starts_with("def ")
                    || line.trim_start().starts_with("async def ")
                    || line.trim_start().starts_with("class ")
                    || (!line.starts_with(' ') && !line.starts_with('\t') && indent == 0))
            {
                return i + 1 + off;
            }
        }
        return src.len();
    }
    // brace matching
    let mut depth = 0i32;
    let mut j = i;
    while j < bytes.len() {
        match bytes[j] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
        j += 1;
    }
    src.len()
}

pub fn call_names_in_span(src: &str, start_byte: usize, end_byte: usize) -> HashSet<String> {
    let slice = &src[start_byte.min(src.len())..end_byte.min(src.len())];
    let re = compile(r"\b([A-Za-z_][A-Za-z0-9_]{2,})\s*\(");
    let mut set = HashSet::new();
    for cap in re.captures_iter(slice) {
        let n = cap.get(1).unwrap().as_str();
        if !is_keyword(n) {
            set.insert(n.to_string());
        }
    }
    set
}

fn is_keyword(n: &str) -> bool {
    matches!(
        n,
        "if" | "for"
            | "while"
            | "match"
            | "return"
            | "self"
            | "Super"
            | "printf"
            | "println"
            | "format"
            | "Ok"
            | "Err"
            | "Some"
            | "None"
            | "vec"
            | "String"
            | "print"
            | "len"
            | "range"
            | "async"
            | "await"
            | "assert"
            | "typeof"
            | "new"
            | "from"
            | "import"
            | "guard"
            | "switch"
            | "catch"
            | "when"
            | "func"
            | "super"
            | "throw"
            | "throws"
            | "where"
            | "init"
            | "some"
            | "inout"
    )
}

pub fn extract_imports(lang: &str, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let patterns = match lang {
        "rust" => vec![r#"(?m)^use\s+([A-Za-z0-9_:`:{} ,\*]+);"#],
        "python" => vec![r"(?m)^(?:from\s+(\S+)\s+import|import\s+(\S+))"],
        "typescript" | "tsx" | "javascript" => {
            vec![r#"(?m)^import\s+.+?\s+from\s+['\"]([^'\"]+)['\"]"#]
        }
        "go" => vec![r#"(?m)^import\s+(?:\(([^)]+)\)|"([^"]+)")"#],
        // `import Foo`, `@testable import Foo`, `import struct Foo.Bar` -> module Foo
        "swift" => vec![r"(?m)^[ \t]*(?:@\w+\s+)*import\s+(?:(?:typealias|struct|class|enum|protocol|let|var|func)\s+)?([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*)"],
        // `import a.b.C`, `import a.b.*`, `import a.b.C as D`
        "kotlin" => vec![r"(?m)^[ \t]*import\s+([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*(?:\.\*)?)"],
        _ => vec![],
    };
    for pat in patterns {
        let re = compile(pat);
        for cap in re.captures_iter(src) {
            for i in 1..cap.len() {
                if let Some(m) = cap.get(i) {
                    let raw = m.as_str().trim();
                    if lang == "go" && raw.contains('\n') {
                        for line in raw.lines() {
                            let t = line.trim().trim_matches('"');
                            if !t.is_empty() {
                                out.push(t.to_string());
                            }
                        }
                    } else if !raw.is_empty() {
                        out.push(raw.to_string());
                    }
                }
            }
        }
    }
    out
}

/// Resolve a relative import specifier to a repo path hint.
pub fn resolve_import_path(from_path: &str, spec: &str, lang: &str) -> Option<String> {
    match lang {
        "typescript" | "tsx" | "javascript" => {
            if spec.starts_with('.') {
                let parent = std::path::Path::new(from_path).parent()?;
                let joined = parent.join(spec);
                let s = joined.to_string_lossy().replace('\\', "/");
                // try with extensions
                Some(s)
            } else {
                None
            }
        }
        "python" => {
            if spec.starts_with('.') {
                None
            } else {
                Some(spec.replace('.', "/") + ".py")
            }
        }
        "rust" => {
            // crate::foo::bar -> src/foo.rs heuristic
            let cleaned = spec
                .split('{')
                .next()
                .unwrap_or(spec)
                .trim()
                .trim_end_matches(';');
            if let Some(rest) = cleaned.strip_prefix("crate::") {
                let parts: Vec<_> = rest.split("::").collect();
                if parts.is_empty() {
                    return None;
                }
                return Some(format!("src/{}.rs", parts.join("/")));
            }
            None
        }
        _ => None,
    }
}

/// Parse tree for call-site attribution (optional refinement).
#[allow(dead_code)]
pub fn parse_tree(lang: &str, src: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    let language = match lang {
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        _ => return None,
    };
    parser.set_language(&language).ok()?;
    parser.parse(src, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_impl_methods() {
        let src = r#"
pub struct Foo;
impl Foo {
    pub fn bar(&self) {
        helper();
    }
}
fn helper() {}
"#;
        let ents = extract_file("src/lib.rs", "rust", src);
        assert!(ents.iter().any(|e| e.name == "bar"));
        assert!(ents.iter().any(|e| e.name == "helper"));
        let bar = ents.iter().find(|e| e.name == "bar").unwrap();
        assert!(bar.end_line > bar.start_line);
        assert!(!bar.signature.is_empty());
    }

    #[test]
    fn python_methods() {
        let src = "class A:\n    def meth(self):\n        pass\n\ndef top():\n    pass\n";
        let ents = extract_file("a.py", "python", src);
        assert!(ents.iter().any(|e| e.name == "meth"));
        assert!(ents.iter().any(|e| e.name == "top"));
    }
}
