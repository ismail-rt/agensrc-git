//! Tree-sitter primary extractors with regex fallback.

use agensrc_core::{Entity, EntityKind};
use regex::Regex;
use std::collections::HashSet;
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
        _ => None,
    }
}

pub fn extract_file(path: &str, lang: &str, src: &str) -> Vec<Entity> {
    match extract_tree_sitter(path, lang, src) {
        Some(ents) if !ents.is_empty() => ents,
        _ => extract_regex(path, lang, src),
    }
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
    }
}

fn byte_to_line(src: &str, byte: usize) -> u32 {
    let b = byte.min(src.len());
    (src[..b].bytes().filter(|c| *c == b'\n').count() + 1) as u32
}

fn node_text<'a>(src: &'a str, node: Node) -> &'a str {
    &src[node.start_byte()..node.end_byte().min(src.len())]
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
        _ => vec![],
    };

    let mut out = Vec::new();
    for (pat, kind) in patterns {
        let re = compile(pat);
        for cap in re.captures_iter(src) {
            let m = cap.get(0).unwrap();
            let name = cap.get(1).unwrap().as_str();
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
