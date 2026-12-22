//! Kotlin declaration extraction on top of tree-sitter-kotlin-ng.
//!
//! Syntax-level only. Types are the text as written: no import resolution, no inference of
//! omitted return types, no overload resolution. Android/Room/Compose/serialization tags are
//! inferred from annotation and supertype spelling.

use crate::extract::{collapse_ws, make_entity_shared as make_entity, node_text_shared as node_text};
use agensrc_core::{DeclFacts, Diagnostic, Entity, EntityKind, ParamFact};
use regex::Regex;
use tree_sitter::Node;

const ACCESS_ORDER: [&str; 4] = ["private", "protected", "internal", "public"];

fn rank(a: &str) -> usize {
    ACCESS_ORDER.iter().position(|x| *x == a).unwrap_or(3)
}

#[derive(Clone)]
struct Parent {
    id: String,
    qname: String,
    access: String,
}

struct Cx<'a> {
    path: &'a str,
    src: &'a str,
    package: Option<String>,
}

pub(crate) fn walk(
    path: &str,
    src: &str,
    root: Node,
    out: &mut Vec<Entity>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut package = None;
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() == "package_header" {
            let t = collapse_ws(node_text(src, child));
            package = Some(t.trim_start_matches("package").trim().to_string());
        }
    }
    let cx = Cx { path, src, package };
    walk_container(&cx, root, None, out, diags);
    if path.ends_with("build.gradle.kts") {
        gradle_module(path, src, out);
    }
}

fn walk_container(
    cx: &Cx,
    node: Node,
    parent: Option<&Parent>,
    out: &mut Vec<Entity>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "class_declaration" => class_decl(cx, child, parent, out, diags),
            "object_declaration" => object_decl(cx, child, parent, false, out, diags),
            "companion_object" => object_decl(cx, child, parent, true, out, diags),
            "function_declaration" => function_decl(cx, child, parent, out),
            "secondary_constructor" => constructor_decl(cx, child, parent, out),
            "property_declaration" => property_decl(cx, child, parent, out),
            "type_alias" => alias_decl(cx, child, parent, out),
            "enum_entry" => enum_entry(cx, child, parent, out),
            "class_body" | "enum_class_body" => walk_container(cx, child, parent, out, diags),
            // Recover declarations nested in parse-error regions (fun interface, same-line bodies).
            "ERROR" => walk_container(cx, child, parent, out, diags),
            "package_header"
            | "import"
            | "import_list"
            | "anonymous_initializer"
            | "line_comment"
            | "block_comment"
            | "file_annotation" => {}
            k if k.ends_with("_declaration") && !k.starts_with("function_value") => {
                diags.push(Diagnostic {
                    path: cx.path.to_string(),
                    language: "kotlin".into(),
                    code: "unsupported_syntax".into(),
                    message: format!("`{k}` is not indexed by the Kotlin extractor"),
                    line: child.start_position().row as u32 + 1,
                })
            }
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
                "visibility_modifier" => m.access = Some(t),
                "annotation" => m.annotations.push(t),
                _ => m.modifiers.push(t),
            }
        }
    }
    m
}

fn effective_access(explicit: &Option<String>, parent: Option<&Parent>) -> String {
    let own = explicit.clone().unwrap_or_else(|| "public".into());
    match parent {
        Some(p) if rank(&p.access) < rank(&own) => p.access.clone(),
        _ => own,
    }
}

fn ann_names(anns: &[String]) -> Vec<String> {
    anns.iter()
        .map(|a| {
            a.trim_start_matches('@')
                .trim_start_matches("field:")
                .trim_start_matches("get:")
                .trim_start_matches("set:")
                .trim_start_matches("param:")
                .split('(')
                .next()
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .collect()
}

fn add_tag(f: &mut DeclFacts, t: &str) {
    if !f.tags.iter().any(|x| x == t) {
        f.tags.push(t.to_string());
    }
}

fn facts_base(cx: &Cx, m: &Mods, parent: Option<&Parent>) -> DeclFacts {
    DeclFacts {
        access: m.access.clone(),
        effective_access: effective_access(&m.access, parent),
        annotations: m.annotations.clone(),
        modifiers: m.modifiers.clone(),
        package: cx.package.clone(),
        confidence: "syntax".into(),
        ..Default::default()
    }
}

fn qualify(parent: Option<&Parent>, name: &str) -> String {
    match parent {
        Some(p) => format!("{}.{}", p.qname, name),
        None => name.to_string(),
    }
}

fn header(cx: &Cx, node: Node, body_kinds: &[&str]) -> String {
    let mut end = node.end_byte();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if body_kinds.contains(&child.kind()) {
            end = child.start_byte();
            break;
        }
    }
    collapse_ws(&cx.src[node.start_byte()..end.min(cx.src.len())])
        .trim_end_matches('=')
        .trim()
        .to_string()
}

fn name_of(cx: &Cx, node: Node) -> Option<String> {
    node.child_by_field_name("name")
        .map(|n| node_text(cx.src, n).to_string())
}

fn is_type_kind(k: &str) -> bool {
    matches!(
        k,
        "user_type"
            | "nullable_type"
            | "function_type"
            | "parenthesized_type"
            | "not_nullable_type"
    )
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
    let mut e = make_entity(
        cx.path,
        "kotlin",
        name,
        kind,
        node.start_byte(),
        node.end_byte(),
        cx.src,
        &sig,
        parent.map(|p| p.id.clone()),
        &qualify(parent, name),
    );
    e.facts = Some(facts);
    out.push(e.clone());
    e
}

fn supertypes(cx: &Cx, node: Node) -> Vec<String> {
    let mut v = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "delegation_specifiers" {
            let mut c2 = child.walk();
            for d in child.children(&mut c2) {
                if d.kind() == "delegation_specifier" {
                    v.push(collapse_ws(node_text(cx.src, d)));
                }
            }
        }
    }
    v
}

fn base_name(raw: &str) -> String {
    raw.split(['<', '('])
        .next()
        .unwrap_or(raw)
        .trim()
        .to_string()
}

fn class_tags(f: &mut DeclFacts, is_interface: bool) {
    let names = ann_names(&f.annotations);
    let sup: Vec<String> = f.inherits.iter().map(|s| base_name(s)).collect();
    let has = |n: &str| names.iter().any(|x| x == n);
    if has("Entity") {
        add_tag(f, "room_entity");
    }
    if has("Dao") || (is_interface && has("Dao")) {
        add_tag(f, "room_dao");
    }
    if has("Database") {
        add_tag(f, "room_database");
    }
    if has("Serializable") || has("JsonClass") || has("Parcelize") {
        add_tag(f, "serializable");
    }
    if has("HiltViewModel") || sup.iter().any(|s| s.ends_with("ViewModel")) {
        add_tag(f, "viewmodel");
    }
    for di in [
        "Inject",
        "Module",
        "Provides",
        "Binds",
        "Singleton",
        "InstallIn",
        "HiltAndroidApp",
        "AndroidEntryPoint",
    ] {
        if has(di) {
            add_tag(f, "dependency_injection");
        }
    }
}

fn class_decl(
    cx: &Cx,
    node: Node,
    parent: Option<&Parent>,
    out: &mut Vec<Entity>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut is_interface = false;
    let mut cursor = node.walk();
    for c in node.children(&mut cursor) {
        if c.kind() == "interface" {
            is_interface = true;
        }
    }
    let Some(name) = name_of(cx, node) else {
        return;
    };
    let m = modifiers(cx, node);
    let mut facts = facts_base(cx, &m, parent);
    facts.inherits = supertypes(cx, node);
    facts.generics = {
        let mut c = node.walk();
        let found = node
            .children(&mut c)
            .find(|c| c.kind() == "type_parameters");
        found.map(|c| collapse_ws(node_text(cx.src, c)))
    };
    let is_enum = m.modifiers.iter().any(|x| x == "enum");
    let kind = if is_interface {
        EntityKind::Interface
    } else if is_enum {
        EntityKind::Enum
    } else {
        EntityKind::Class
    };
    class_tags(&mut facts, is_interface);
    // Primary constructor parameters -> constructor facts + member properties.
    let mut ctor_props: Vec<(ParamFact, Node)> = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "primary_constructor" {
            let mut c2 = child.walk();
            for cp in child.children(&mut c2) {
                if cp.kind() == "class_parameters" {
                    let mut c3 = cp.walk();
                    for p in cp.children(&mut c3) {
                        if p.kind() == "class_parameter" {
                            let pf = class_param(cx, p);
                            facts.params.push(pf.clone());
                            ctor_props.push((pf, p));
                        }
                    }
                }
            }
        }
    }
    let sig = header(cx, node, &["class_body", "enum_class_body"]);
    let e = push(cx, node, &name, kind, parent, sig, facts.clone(), out);
    let p = Parent {
        id: e.id.clone(),
        qname: e.qualified_name.clone(),
        access: facts.effective_access.clone(),
    };
    for (pf, pnode) in ctor_props {
        if pf.mutability.is_none() {
            continue;
        }
        let access = pf.access.clone().unwrap_or_else(|| p.access.clone());
        let mut pfacts = DeclFacts {
            access: pf.access.clone(),
            effective_access: access,
            type_text: Some(pf.ty.clone()),
            annotations: pf.annotations.clone(),
            modifiers: vec![
                pf.mutability.clone().unwrap_or_default(),
                "constructor_property".into(),
            ],
            package: cx.package.clone(),
            confidence: "syntax".into(),
            ..Default::default()
        };
        if let Some(d) = &pf.default {
            pfacts.modifiers.push(format!("default={d}"));
        }
        let sig = format!(
            "{} {}: {}",
            pf.mutability.clone().unwrap_or_default(),
            pf.name,
            pf.ty
        );
        push(
            cx,
            pnode,
            &pf.name,
            EntityKind::Property,
            Some(&p),
            sig,
            pfacts,
            out,
        );
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if matches!(child.kind(), "class_body" | "enum_class_body") {
            walk_container(cx, child, Some(&p), out, diags);
        }
    }
}

fn class_param(cx: &Cx, p: Node) -> ParamFact {
    let mut pf = ParamFact::default();
    let mut after_colon = false;
    let mut cursor = p.walk();
    let mut pending_default = false;
    for child in p.children(&mut cursor) {
        match child.kind() {
            "modifiers" => {
                let mut c2 = child.walk();
                for a in child.children(&mut c2) {
                    if a.kind() == "annotation" {
                        pf.annotations.push(collapse_ws(node_text(cx.src, a)));
                    } else if a.kind() == "visibility_modifier" {
                        pf.access = Some(collapse_ws(node_text(cx.src, a)));
                    }
                }
            }
            "val" | "var" => pf.mutability = Some(child.kind().to_string()),
            "identifier" if !after_colon && pf.name.is_empty() => {
                pf.name = node_text(cx.src, child).to_string()
            }
            ":" => after_colon = true,
            "=" => pending_default = true,
            k if after_colon && pf.ty.is_empty() && is_type_kind(k) => {
                pf.ty = collapse_ws(node_text(cx.src, child))
            }
            _ => {
                if pending_default {
                    pf.default = Some(collapse_ws(node_text(cx.src, child)));
                    pending_default = false;
                }
            }
        }
    }
    pf
}

fn object_decl(
    cx: &Cx,
    node: Node,
    parent: Option<&Parent>,
    companion: bool,
    out: &mut Vec<Entity>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut name = name_of(cx, node).unwrap_or_default();
    if companion {
        // `companion object Named { }` keeps the name; anonymous is `Companion`.
        if name.is_empty() {
            let mut c = node.walk();
            let found = node
                .children(&mut c)
                .find(|c| c.kind() == "identifier")
                .map(|c| node_text(cx.src, c).to_string());
            name = found.unwrap_or_else(|| "Companion".into());
        }
    }
    if name.is_empty() {
        return;
    }
    let m = modifiers(cx, node);
    let mut facts = facts_base(cx, &m, parent);
    facts.inherits = supertypes(cx, node);
    if companion {
        add_tag(&mut facts, "companion_object");
    }
    class_tags(&mut facts, false);
    let sig = header(cx, node, &["class_body"]);
    let e = push(
        cx,
        node,
        &name,
        EntityKind::Object,
        parent,
        sig,
        facts.clone(),
        out,
    );
    let p = Parent {
        id: e.id,
        qname: e.qualified_name,
        access: facts.effective_access.clone(),
    };
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "class_body" {
            walk_container(cx, child, Some(&p), out, diags);
        }
    }
}

fn parse_fn_params(cx: &Cx, node: Node) -> Vec<ParamFact> {
    let mut params: Vec<ParamFact> = Vec::new();
    let mut cursor = node.walk();
    for list in node.children(&mut cursor) {
        if list.kind() != "function_value_parameters" {
            continue;
        }
        let mut c2 = list.walk();
        let mut pending_default = false;
        for child in list.children(&mut c2) {
            match child.kind() {
                "parameter" => {
                    let mut pf = ParamFact::default();
                    let mut after_colon = false;
                    let mut c3 = child.walk();
                    for p in child.children(&mut c3) {
                        match p.kind() {
                            "modifiers" => {
                                let t = collapse_ws(node_text(cx.src, p));
                                if t.contains("vararg") {
                                    pf.variadic = true;
                                }
                                let mut c4 = p.walk();
                                for a in p.children(&mut c4) {
                                    if a.kind() == "annotation" {
                                        pf.annotations.push(collapse_ws(node_text(cx.src, a)));
                                    }
                                }
                            }
                            "identifier" if !after_colon => {
                                pf.name = node_text(cx.src, p).to_string()
                            }
                            ":" => after_colon = true,
                            k if after_colon && pf.ty.is_empty() && is_type_kind(k) => {
                                pf.ty = collapse_ws(node_text(cx.src, p))
                            }
                            _ => {}
                        }
                    }
                    params.push(pf);
                    pending_default = false;
                }
                "=" => pending_default = true,
                _ => {
                    if pending_default && child.is_named() {
                        if let Some(last) = params.last_mut() {
                            last.default = Some(collapse_ws(node_text(cx.src, child)));
                        }
                        pending_default = false;
                    }
                }
            }
        }
    }
    params
}

fn function_decl(cx: &Cx, node: Node, parent: Option<&Parent>, out: &mut Vec<Entity>) {
    let Some(name) = name_of(cx, node) else {
        return;
    };
    let m = modifiers(cx, node);
    let mut facts = facts_base(cx, &m, parent);
    facts.params = parse_fn_params(cx, node);
    facts.is_async = m.modifiers.iter().any(|x| x == "suspend");
    // receiver (extension function) and return type
    let mut cursor = node.walk();
    let mut seen_params = false;
    let mut after_colon = false;
    let mut receiver: Option<String> = None;
    for child in node.children(&mut cursor) {
        match child.kind() {
            "type_parameters" => facts.generics = Some(collapse_ws(node_text(cx.src, child))),
            "function_value_parameters" => seen_params = true,
            ":" if seen_params => after_colon = true,
            k if !seen_params && is_type_kind(k) && receiver.is_none() => {
                receiver = Some(collapse_ws(node_text(cx.src, child)));
            }
            k if after_colon && facts.return_type.is_none() && is_type_kind(k) => {
                facts.return_type = Some(collapse_ws(node_text(cx.src, child)));
            }
            _ => {}
        }
    }
    if let Some(r) = &receiver {
        add_tag(&mut facts, "extension_function");
        facts.modifiers.push(format!("receiver={r}"));
    }
    let mut body = node.walk();
    if node.children(&mut body).any(|c| c.kind() == "function_body") {
        facts.modifiers.push("has_body".into());
    }
    let names = ann_names(&facts.annotations);
    if names.iter().any(|n| n == "Composable") {
        add_tag(&mut facts, "composable");
    }
    if names
        .iter()
        .any(|n| n == "Provides" || n == "Binds" || n == "Inject")
    {
        add_tag(&mut facts, "dependency_injection");
    }
    if names
        .iter()
        .any(|n| n == "Query" || n == "Insert" || n == "Update" || n == "Delete")
    {
        add_tag(&mut facts, "room_dao_method");
    }
    if let Some(rt) = &facts.return_type {
        let leaf = rt.rsplit('.').next().unwrap_or(rt);
        if leaf.starts_with("Flow<")
            || leaf.starts_with("StateFlow<")
            || leaf.starts_with("SharedFlow<")
            || leaf.starts_with("MutableStateFlow<")
        {
            add_tag(&mut facts, "flow");
        }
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

fn constructor_decl(cx: &Cx, node: Node, parent: Option<&Parent>, out: &mut Vec<Entity>) {
    let m = modifiers(cx, node);
    let mut facts = facts_base(cx, &m, parent);
    facts.params = parse_fn_params(cx, node);
    let sig = header(cx, node, &["block", "constructor_delegation_call"]);
    push(
        cx,
        node,
        "constructor",
        EntityKind::Initializer,
        parent,
        sig,
        facts,
        out,
    );
}

fn property_decl(cx: &Cx, node: Node, parent: Option<&Parent>, out: &mut Vec<Entity>) {
    let m = modifiers(cx, node);
    let mut facts = facts_base(cx, &m, parent);
    let mut name = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "val" | "var" => facts.modifiers.push(child.kind().to_string()),
            "variable_declaration" => {
                let mut c2 = child.walk();
                let mut after_colon = false;
                for p in child.children(&mut c2) {
                    match p.kind() {
                        "identifier" if name.is_empty() => name = node_text(cx.src, p).to_string(),
                        ":" => after_colon = true,
                        k if after_colon && is_type_kind(k) => {
                            facts.type_text = Some(collapse_ws(node_text(cx.src, p)))
                        }
                        _ => {}
                    }
                }
            }
            "property_delegate" => facts.modifiers.push("delegated".into()),
            _ => {}
        }
    }
    if name.is_empty() {
        return;
    }
    let anns = ann_names(&facts.annotations);
    if anns.iter().any(|a| {
        matches!(
            a.as_str(),
            "PrimaryKey" | "ColumnInfo" | "Embedded" | "Relation"
        )
    }) {
        add_tag(&mut facts, "room_column");
    }
    if anns.iter().any(|a| {
        matches!(
            a.as_str(),
            "SerialName" | "SerializedName" | "JsonProperty" | "Json"
        )
    }) {
        add_tag(&mut facts, "serial_name");
    }
    if let Some(t) = &facts.type_text {
        if t.starts_with("StateFlow<")
            || t.starts_with("MutableStateFlow<")
            || t.starts_with("Flow<")
            || t.starts_with("SharedFlow<")
        {
            add_tag(&mut facts, "flow");
        }
    }
    let sig = header(
        cx,
        node,
        &["function_body", "property_delegate", "getter", "setter"],
    );
    let sig = sig.split(" = ").next().unwrap_or(&sig).to_string();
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

fn alias_decl(cx: &Cx, node: Node, parent: Option<&Parent>, out: &mut Vec<Entity>) {
    let Some(name_node) = node.child_by_field_name("type") else {
        return;
    };
    let name = node_text(cx.src, name_node).to_string();
    let m = modifiers(cx, node);
    let mut facts = facts_base(cx, &m, parent);
    let full = collapse_ws(node_text(cx.src, node));
    facts.type_text = full.split_once('=').map(|(_, t)| t.trim().to_string());
    push(cx, node, &name, EntityKind::Alias, parent, full, facts, out);
}

fn enum_entry(cx: &Cx, node: Node, parent: Option<&Parent>, out: &mut Vec<Entity>) {
    let mut cursor = node.walk();
    let name = node
        .children(&mut cursor)
        .find(|c| c.kind() == "identifier")
        .map(|c| node_text(cx.src, c).to_string());
    let Some(name) = name else { return };
    let facts = DeclFacts {
        effective_access: parent
            .map(|p| p.access.clone())
            .unwrap_or_else(|| "public".into()),
        modifiers: vec!["case".into()],
        package: cx.package.clone(),
        confidence: "syntax".into(),
        ..Default::default()
    };
    push(
        cx,
        node,
        &name,
        EntityKind::Property,
        parent,
        format!("case {name}"),
        facts,
        out,
    );
}

/// One Module entity per `build.gradle.kts` with its declared dependencies.
fn gradle_module(path: &str, src: &str, out: &mut Vec<Entity>) {
    let dir = std::path::Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let name = if dir.is_empty() {
        ":".to_string()
    } else {
        format!(":{}", dir.replace('/', ":"))
    };
    let dep_re = Regex::new(
        r#"(?m)^\s*(?:api|implementation|compileOnly|runtimeOnly|testImplementation|androidTestImplementation|kapt|ksp|debugImplementation)\s*\(\s*(?:project\(\s*"([^"]+)"\s*\)|"([^"]+)"|libs\.[A-Za-z0-9_.]+)"#,
    )
    .expect("regex");
    let mut deps = Vec::new();
    for c in dep_re.captures_iter(src) {
        if let Some(p) = c.get(1) {
            deps.push(format!("project({})", p.as_str()));
        } else if let Some(g) = c.get(2) {
            deps.push(g.as_str().to_string());
        } else {
            deps.push(collapse_ws(c.get(0).unwrap().as_str()));
        }
    }
    let mut tags = vec!["gradle_module".to_string()];
    if src.contains("com.android.application") || src.contains("android.application") {
        tags.push("android_application".into());
    }
    if src.contains("com.android.library") || src.contains("android.library") {
        tags.push("android_library".into());
    }
    let e0 = make_entity(
        path,
        "kotlin",
        &name,
        EntityKind::Module,
        0,
        src.len(),
        src,
        &format!("gradle module {name}"),
        None,
        &name,
    );
    let mut e = e0;
    e.facts = Some(DeclFacts {
        effective_access: "public".into(),
        dependencies: deps,
        tags,
        confidence: "syntax".into(),
        ..Default::default()
    });
    out.push(e);
}
