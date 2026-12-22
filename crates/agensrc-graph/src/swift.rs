//! Swift declaration extraction on top of tree-sitter-swift.
//!
//! Everything produced here is syntax-level (`confidence = "syntax"`). Tree-sitter cannot
//! resolve types, overloads, protocol witnesses, or macro expansions. Heuristic tags such as
//! `swiftui_view` are inferred from spelling, never from the compiler.

use crate::extract::{collapse_ws, make_entity_shared as make_entity, node_text_shared as node_text};
use agensrc_core::{DeclFacts, Diagnostic, Entity, EntityKind, ParamFact};
use regex::Regex;
use tree_sitter::Node;

const ACCESS_ORDER: [&str; 6] = [
    "private",
    "fileprivate",
    "internal",
    "package",
    "public",
    "open",
];

fn rank(a: &str) -> usize {
    ACCESS_ORDER.iter().position(|x| *x == a).unwrap_or(2)
}

#[derive(Clone)]
struct Parent {
    id: String,
    qname: String,
    kind: EntityKind,
    access: String,
}

struct Cx<'a> {
    path: &'a str,
    src: &'a str,
}

pub(crate) fn walk(
    path: &str,
    src: &str,
    root: Node,
    out: &mut Vec<Entity>,
    diags: &mut Vec<Diagnostic>,
) {
    let cx = Cx { path, src };
    let mut cond = 0usize;
    walk_container(&cx, root, None, &mut cond, out, diags);
    if path.ends_with("Package.swift") {
        spm_targets(path, src, out);
    }
}

fn walk_container(
    cx: &Cx,
    node: Node,
    parent: Option<&Parent>,
    cond: &mut usize,
    out: &mut Vec<Entity>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "directive" => {
                let t = node_text(cx.src, child);
                if t.starts_with("#if") {
                    *cond += 1;
                } else if t.starts_with("#endif") {
                    *cond = cond.saturating_sub(1);
                }
            }
            "class_declaration" => type_decl(cx, child, parent, *cond, out, diags),
            "protocol_declaration" => protocol_decl(cx, child, parent, *cond, out, diags),
            "function_declaration" | "protocol_function_declaration" => {
                function_decl(cx, child, parent, *cond, out)
            }
            "init_declaration" => init_decl(cx, child, parent, *cond, out),
            "subscript_declaration" => subscript_decl(cx, child, parent, *cond, out),
            "property_declaration" | "protocol_property_declaration" => {
                property_decl(cx, child, parent, *cond, out)
            }
            "typealias_declaration" | "associatedtype_declaration" => {
                alias_decl(cx, child, parent, *cond, out)
            }
            "enum_entry" => enum_entry(cx, child, parent, *cond, out),
            "class_body" | "enum_class_body" | "protocol_body" => {
                walk_container(cx, child, parent, cond, out, diags)
            }
            // Declarations with no API surface we model; skipped on purpose.
            "deinit_declaration" | "import_declaration" => {}
            k if k.ends_with("_declaration") => diags.push(Diagnostic {
                path: cx.path.to_string(),
                language: "swift".into(),
                code: "unsupported_syntax".into(),
                message: format!("`{k}` is not indexed by the Swift extractor"),
                line: child.start_position().row as u32 + 1,
            }),
            _ => {}
        }
    }
}

struct Mods {
    access: Option<String>,
    annotations: Vec<String>,
    modifiers: Vec<String>,
}

fn modifiers(cx: &Cx, node: Node) -> Mods {
    let mut m = Mods {
        access: None,
        annotations: vec![],
        modifiers: vec![],
    };
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() != "modifiers" {
            continue;
        }
        let mut c2 = child.walk();
        for part in child.children(&mut c2) {
            let t = collapse_ws(node_text(cx.src, part));
            match part.kind() {
                "visibility_modifier" => {
                    // `private(set)` keeps the setter scope as a separate modifier.
                    let base = t.split('(').next().unwrap_or(&t).trim().to_string();
                    if t.contains('(') {
                        m.modifiers.push(t.clone());
                    }
                    if m.access.is_none() {
                        m.access = Some(base);
                    }
                }
                "attribute" => m.annotations.push(t),
                _ => m.modifiers.push(t),
            }
        }
    }
    m
}

fn effective_access(explicit: &Option<String>, parent: Option<&Parent>) -> String {
    if let Some(a) = explicit {
        // An explicit access cannot exceed the enclosing type's.
        if let Some(p) = parent {
            if rank(&p.access) < rank(a) && p.kind != EntityKind::Extension {
                return p.access.clone();
            }
        }
        return a.clone();
    }
    match parent {
        Some(p) if p.kind == EntityKind::Protocol => p.access.clone(),
        Some(p) if rank(&p.access) < rank("internal") => p.access.clone(),
        _ => "internal".into(),
    }
}

fn header(cx: &Cx, node: Node, body_kinds: &[&str]) -> String {
    let mut end = node.end_byte();
    let mut cursor = node.walk();
    for (i, child) in node.children(&mut cursor).enumerate() {
        let by_field = node
            .field_name_for_child(i as u32)
            .map(|f| matches!(f, "body" | "computed_value" | "value"))
            .unwrap_or(false);
        if by_field || body_kinds.contains(&child.kind()) {
            end = child.start_byte();
            break;
        }
    }
    collapse_ws(&cx.src[node.start_byte()..end.min(cx.src.len())])
        .trim_end_matches('=')
        .trim()
        .to_string()
}

fn qualify(parent: Option<&Parent>, name: &str) -> String {
    match parent {
        Some(p) => format!("{}.{}", p.qname, name),
        None => name.to_string(),
    }
}

fn base_name(raw: &str) -> String {
    raw.split('<').next().unwrap_or(raw).trim().to_string()
}

fn inherits_of(cx: &Cx, node: Node) -> Vec<String> {
    let mut v = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "inheritance_specifier" {
            v.push(collapse_ws(node_text(cx.src, child)));
        }
    }
    v
}

fn child_text(cx: &Cx, node: Node, kind: &str) -> Option<String> {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).find(|c| c.kind() == kind);
    found.map(|c| collapse_ws(node_text(cx.src, c)))
}

#[allow(clippy::too_many_arguments)]
fn push(
    cx: &Cx,
    node: Node,
    name: &str,
    kind: EntityKind,
    parent: Option<&Parent>,
    sig: String,
    facts: DeclFacts,
    out: &mut Vec<Entity>,
) -> Entity {
    let qn = qualify(parent, name);
    let mut e = make_entity(
        cx.path,
        "swift",
        name,
        kind,
        node.start_byte(),
        node.end_byte(),
        cx.src,
        &sig,
        parent.map(|p| p.id.clone()),
        &qn,
    );
    e.facts = Some(facts);
    out.push(e.clone());
    e
}

fn base_facts(m: &Mods, parent: Option<&Parent>, cond: usize) -> DeclFacts {
    DeclFacts {
        access: m.access.clone(),
        effective_access: effective_access(&m.access, parent),
        annotations: m.annotations.clone(),
        modifiers: m.modifiers.clone(),
        conditional: cond > 0,
        confidence: "syntax".into(),
        ..Default::default()
    }
}

fn add_tag(f: &mut DeclFacts, t: &str) {
    if !f.tags.iter().any(|x| x == t) {
        f.tags.push(t.to_string());
    }
}

fn annotation_names(f: &DeclFacts) -> Vec<String> {
    f.annotations
        .iter()
        .map(|a| {
            a.trim_start_matches('@')
                .split('(')
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .collect()
}

fn type_tags(f: &mut DeclFacts) {
    let names = annotation_names(f);
    let inherits: Vec<String> = f.inherits.iter().map(|i| base_name(i)).collect();
    if inherits
        .iter()
        .any(|i| i == "View" || i == "App" || i == "Scene")
    {
        add_tag(f, "swiftui_view");
    }
    if names.iter().any(|n| n == "Observable") || inherits.iter().any(|i| i == "ObservableObject") {
        add_tag(f, "observable");
    }
    if names.iter().any(|n| n == "MainActor") {
        add_tag(f, "main_actor");
    }
    if names.iter().any(|n| n == "resultBuilder") {
        add_tag(f, "result_builder");
    }
}

fn type_decl(
    cx: &Cx,
    node: Node,
    parent: Option<&Parent>,
    cond: usize,
    out: &mut Vec<Entity>,
    diags: &mut Vec<Diagnostic>,
) {
    let kw = node
        .child_by_field_name("declaration_kind")
        .map(|n| node_text(cx.src, n).to_string())
        .unwrap_or_default();
    let kind = match kw.as_str() {
        "class" => EntityKind::Class,
        "struct" => EntityKind::Struct,
        "enum" => EntityKind::Enum,
        "actor" => EntityKind::Actor,
        "extension" => EntityKind::Extension,
        _ => {
            diags.push(Diagnostic {
                path: cx.path.to_string(),
                language: "swift".into(),
                code: "unsupported_syntax".into(),
                message: format!("class_declaration kind `{kw}` is not indexed"),
                line: node.start_position().row as u32 + 1,
            });
            return;
        }
    };
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let name = collapse_ws(node_text(cx.src, name_node));
    let m = modifiers(cx, node);
    let mut facts = base_facts(&m, parent, cond);
    if kind == EntityKind::Extension {
        // An extension's own access applies to members that omit one.
        facts.effective_access = m.access.clone().unwrap_or_else(|| "internal".into());
        add_tag(&mut facts, "extension");
    }
    facts.generics = child_text(cx, node, "type_parameters");
    facts.inherits = inherits_of(cx, node);
    if let Some(w) = child_text(cx, node, "type_constraints") {
        facts.modifiers.push(w);
    }
    type_tags(&mut facts);
    if kind == EntityKind::Actor {
        add_tag(&mut facts, "actor");
    }
    let sig = header(cx, node, &["class_body", "enum_class_body"]);
    let ent_name = if kind == EntityKind::Extension {
        base_name(&name)
    } else {
        name.clone()
    };
    let e = push(cx, node, &ent_name, kind, parent, sig, facts.clone(), out);
    let p = Parent {
        id: e.id,
        qname: e.qualified_name,
        kind,
        access: facts.effective_access.clone(),
    };
    let mut cond2 = cond;
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(child.kind(), "class_body" | "enum_class_body") {
            walk_container(cx, child, Some(&p), &mut cond2, out, diags);
        }
    }
}

fn protocol_decl(
    cx: &Cx,
    node: Node,
    parent: Option<&Parent>,
    cond: usize,
    out: &mut Vec<Entity>,
    diags: &mut Vec<Diagnostic>,
) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let name = collapse_ws(node_text(cx.src, name_node));
    let m = modifiers(cx, node);
    let mut facts = base_facts(&m, parent, cond);
    facts.inherits = inherits_of(cx, node);
    facts.generics = child_text(cx, node, "type_parameters");
    type_tags(&mut facts);
    let sig = header(cx, node, &["protocol_body"]);
    let e = push(
        cx,
        node,
        &name,
        EntityKind::Protocol,
        parent,
        sig,
        facts.clone(),
        out,
    );
    let p = Parent {
        id: e.id,
        qname: e.qualified_name,
        kind: EntityKind::Protocol,
        access: facts.effective_access.clone(),
    };
    let mut cond2 = cond;
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "protocol_body" {
            walk_container(cx, child, Some(&p), &mut cond2, out, diags);
        }
    }
}

fn parse_params(cx: &Cx, node: Node) -> Vec<ParamFact> {
    let mut params: Vec<ParamFact> = Vec::new();
    let mut cursor = node.walk();
    let mut pending_default = false;
    for (i, child) in node.children(&mut cursor).enumerate() {
        match child.kind() {
            "parameter" => {
                let mut idents: Vec<String> = Vec::new();
                let mut ty = String::new();
                let mut external: Option<String> = None;
                let mut c2 = child.walk();
                let mut after_colon = false;
                for (j, p) in child.children(&mut c2).enumerate() {
                    if after_colon {
                        let t = &cx.src[p.start_byte()..child.end_byte().min(cx.src.len())];
                        ty = collapse_ws(t);
                        break;
                    }
                    if p.kind() == ":" {
                        after_colon = true;
                    } else if p.kind() == "simple_identifier" {
                        let t = node_text(cx.src, p).to_string();
                        if child.field_name_for_child(j as u32) == Some("external_name") {
                            external = Some(t);
                        } else {
                            idents.push(t);
                        }
                    }
                }
                let name = idents.last().cloned().unwrap_or_default();
                let variadic = ty.ends_with("...");
                params.push(ParamFact {
                    label: external,
                    name,
                    ty,
                    default: None,
                    variadic,
                    mutability: None,
                    access: None,
                    annotations: vec![],
                });
                pending_default = false;
            }
            "=" => pending_default = true,
            _ => {
                if pending_default {
                    if node.field_name_for_child(i as u32) == Some("default_value")
                        || child.is_named()
                    {
                        if let Some(last) = params.last_mut() {
                            last.default = Some(collapse_ws(node_text(cx.src, child)));
                        }
                    }
                    pending_default = false;
                }
            }
        }
    }
    params
}

fn function_decl(cx: &Cx, node: Node, parent: Option<&Parent>, cond: usize, out: &mut Vec<Entity>) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let name = node_text(cx.src, name_node).to_string();
    let m = modifiers(cx, node);
    let mut facts = base_facts(&m, parent, cond);
    facts.params = parse_params(cx, node);
    facts.generics = child_text(cx, node, "type_parameters");
    if let Some(w) = child_text(cx, node, "type_constraints") {
        facts.modifiers.push(w);
    }
    let mut after_arrow = false;
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "async" => facts.is_async = true,
            "throws" => facts.throws = true,
            "->" => after_arrow = true,
            k if after_arrow && child.is_named() && k != "function_body" => {
                facts.return_type = Some(collapse_ws(node_text(cx.src, child)));
                after_arrow = false;
            }
            _ => {}
        }
    }
    let names = annotation_names(&facts);
    if names.iter().any(|n| n == "MainActor") {
        add_tag(&mut facts, "main_actor");
    }
    if names.iter().any(|n| n == "ViewBuilder") {
        add_tag(&mut facts, "result_builder");
    }
    if facts.params.iter().any(|p| p.ty.contains("@ViewBuilder")) {
        add_tag(&mut facts, "result_builder");
    }
    let sig = header(cx, node, &["function_body"]);
    push(
        cx,
        node,
        &name,
        EntityKind::Function,
        parent,
        sig,
        facts,
        out,
    );
}

fn init_decl(cx: &Cx, node: Node, parent: Option<&Parent>, cond: usize, out: &mut Vec<Entity>) {
    let m = modifiers(cx, node);
    let mut facts = base_facts(&m, parent, cond);
    facts.params = parse_params(cx, node);
    facts.generics = child_text(cx, node, "type_parameters");
    if let Some(w) = child_text(cx, node, "type_constraints") {
        facts.modifiers.push(w);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "async" => facts.is_async = true,
            "throws" => facts.throws = true,
            "?" | "!" => facts.modifiers.push("failable".into()),
            _ => {}
        }
    }
    let sig = header(cx, node, &["function_body"]);
    push(
        cx,
        node,
        "init",
        EntityKind::Initializer,
        parent,
        sig,
        facts,
        out,
    );
}

fn subscript_decl(
    cx: &Cx,
    node: Node,
    parent: Option<&Parent>,
    cond: usize,
    out: &mut Vec<Entity>,
) {
    let m = modifiers(cx, node);
    let mut facts = base_facts(&m, parent, cond);
    facts.params = parse_params(cx, node);
    let mut after_arrow = false;
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "->" => after_arrow = true,
            k if after_arrow && child.is_named() && k != "computed_property" && k != "function_body"
            => {
                facts.return_type = Some(collapse_ws(node_text(cx.src, child)));
                after_arrow = false;
            }
            _ => {}
        }
    }
    let sig = header(cx, node, &["computed_property", "function_body"]);
    push(
        cx,
        node,
        "subscript",
        EntityKind::Function,
        parent,
        sig,
        facts,
        out,
    );
}

fn first_descendant<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        if let Some(n) = first_descendant(ch, kind) {
            return Some(n);
        }
    }
    None
}

fn property_decl(cx: &Cx, node: Node, parent: Option<&Parent>, cond: usize, out: &mut Vec<Entity>) {
    let pattern = node.child_by_field_name("name");
    let Some(pattern) = pattern else { return };
    let Some(id_node) = first_descendant(pattern, "simple_identifier") else {
        return;
    };
    let name = node_text(cx.src, id_node).to_string();
    let m = modifiers(cx, node);
    let mut facts = base_facts(&m, parent, cond);
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "value_binding_pattern" => {
                facts.modifiers.push(collapse_ws(node_text(cx.src, child)));
            }
            "type_annotation" => {
                let t = collapse_ws(node_text(cx.src, child));
                facts.type_text = Some(t.trim_start_matches(':').trim().to_string());
            }
            "computed_property" => facts.modifiers.push("computed".into()),
            "protocol_property_requirements" => {
                facts.modifiers.push(collapse_ws(node_text(cx.src, child)));
            }
            _ => {}
        }
    }
    let wrappers = annotation_names(&facts);
    let non_wrappers = [
        "objc",
        "available",
        "discardableResult",
        "nonobjc",
        "inlinable",
        "MainActor",
    ];
    if wrappers.iter().any(|w| !non_wrappers.contains(&w.as_str())) {
        add_tag(&mut facts, "property_wrapper");
    }
    if wrappers.iter().any(|w| w == "MainActor") {
        add_tag(&mut facts, "main_actor");
    }
    if name == "body"
        && facts
            .type_text
            .as_deref()
            .is_some_and(|t| t.contains("some View") || t.contains("some Scene"))
    {
        add_tag(&mut facts, "swiftui_body");
    }
    let sig = header(cx, node, &["computed_property"]);
    push(
        cx,
        node,
        &name,
        EntityKind::Property,
        parent,
        sig,
        facts,
        out,
    );
}

fn alias_decl(cx: &Cx, node: Node, parent: Option<&Parent>, cond: usize, out: &mut Vec<Entity>) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let name = node_text(cx.src, name_node).to_string();
    let m = modifiers(cx, node);
    let mut facts = base_facts(&m, parent, cond);
    let full = collapse_ws(node_text(cx.src, node));
    facts.type_text = full.split_once('=').map(|(_, t)| t.trim().to_string());
    if node.kind() == "associatedtype_declaration" {
        facts.modifiers.push("associatedtype".into());
        if facts.type_text.is_none() {
            if let Some((_, rest)) = full.split_once(':') {
                facts.type_text = Some(rest.trim().to_string());
            }
        }
    }
    push(cx, node, &name, EntityKind::Alias, parent, full, facts, out);
}

fn enum_entry(cx: &Cx, node: Node, parent: Option<&Parent>, cond: usize, out: &mut Vec<Entity>) {
    let m = modifiers(cx, node);
    let mut cursor = node.walk();
    let mut raw = String::new();
    let mut names: Vec<(String, Node)> = Vec::new();
    for (i, child) in node.children(&mut cursor).enumerate() {
        if node.field_name_for_child(i as u32) == Some("name")
            && child.kind() == "simple_identifier"
        {
            names.push((node_text(cx.src, child).to_string(), child));
        }
        if node.field_name_for_child(i as u32) == Some("raw_value") {
            raw = collapse_ws(node_text(cx.src, child));
        }
    }
    for (name, nn) in names {
        let mut facts = base_facts(&m, parent, cond);
        facts.modifiers.push("case".into());
        facts.effective_access = parent
            .map(|p| p.access.clone())
            .unwrap_or_else(|| "internal".into());
        if !raw.is_empty() {
            facts.type_text = Some(raw.clone());
        }
        let sig = format!("case {name}");
        let mut e = make_entity(
            cx.path,
            "swift",
            &name,
            EntityKind::Property,
            nn.start_byte(),
            nn.end_byte(),
            cx.src,
            &sig,
            parent.map(|p| p.id.clone()),
            &qualify(parent, &name),
        );
        e.facts = Some(facts);
        out.push(e);
    }
}

/// Swift Package Manager targets from `Package.swift` (regex over the manifest text).
fn spm_targets(path: &str, src: &str, out: &mut Vec<Entity>) {
    let re = Regex::new(
        r#"\.(target|executableTarget|testTarget|macro|plugin|systemLibrary|binaryTarget)\(\s*name:\s*"([^"]+)""#,
    )
    .expect("regex");
    let deps_re = Regex::new(r#"dependencies:\s*\[([^\]]*)\]"#).expect("regex");
    let quoted_re = Regex::new(r#""([^"]+)""#).expect("regex");
    let product_re = Regex::new(r#"\.product\(\s*name:\s*"([^"]+)""#).expect("regex");
    for cap in re.captures_iter(src) {
        let m = cap.get(0).unwrap();
        let kind = cap.get(1).unwrap().as_str();
        let name = cap.get(2).unwrap().as_str();
        // balanced parens from the opening `(`
        let open = m.start() + m.as_str().find('(').unwrap_or(0);
        let bytes = src.as_bytes();
        let mut depth = 0i32;
        let mut end = src.len();
        for (i, b) in bytes.iter().enumerate().skip(open) {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &src[open..end];
        let mut deps = Vec::new();
        if let Some(c) = deps_re.captures(body) {
            let dep_src = c[1].to_string();
            // `.product(name: "X", package: "Y")` depends on product X, not the package label.
            let mut consumed = dep_src.clone();
            for d in product_re.captures_iter(&dep_src) {
                deps.push(d[1].to_string());
                consumed = consumed.replace(d.get(0).unwrap().as_str(), "");
            }
            for d in quoted_re.captures_iter(&consumed) {
                deps.push(d[1].to_string());
            }
        }
        let mut e = make_entity(
            path,
            "swift",
            name,
            EntityKind::Module,
            m.start(),
            end,
            src,
            &collapse_ws(&src[m.start()..(m.start() + 80).min(end)]),
            None,
            name,
        );
        e.facts = Some(DeclFacts {
            effective_access: "public".into(),
            dependencies: deps,
            tags: vec!["spm_target".into(), format!("spm_{kind}")],
            confidence: "syntax".into(),
            ..Default::default()
        });
        out.push(e);
    }
}
