//! Structured API diffing for languages with declaration facts (Swift, Kotlin).
//!
//! Compares two versions of one file. All findings are syntax-level. A finding means "the
//! declaration as written changed", not "the compiler will reject callers".

use crate::extract::{extract_file, language_for};
use agensrc_core::{ApiChange, Entity, EntityKind, ParamFact};
use std::collections::{HashMap, HashSet};

const SWIFT_ACCESS: [&str; 6] = [
    "private",
    "fileprivate",
    "internal",
    "package",
    "public",
    "open",
];
const KOTLIN_ACCESS: [&str; 4] = ["private", "protected", "internal", "public"];

fn rank(lang: &str, a: &str) -> usize {
    let order: &[&str] = if lang == "swift" {
        &SWIFT_ACCESS
    } else {
        &KOTLIN_ACCESS
    };
    order
        .iter()
        .position(|x| *x == a)
        .unwrap_or(order.len() - 1)
}

fn is_api(lang: &str, e: &Entity) -> bool {
    let Some(f) = &e.facts else { return false };
    let a = f.effective_access.as_str();
    !(a == "private" || (lang == "swift" && a == "fileprivate"))
}

fn is_type_kind(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::Class
            | EntityKind::Struct
            | EntityKind::Enum
            | EntityKind::Actor
            | EntityKind::Protocol
            | EntityKind::Interface
            | EntityKind::Object
    )
}

fn api_entity(e: &Entity) -> bool {
    matches!(
        e.kind,
        EntityKind::Function | EntityKind::Initializer | EntityKind::Property | EntityKind::Alias
    ) || is_type_kind(e.kind)
}

fn kind_class(k: EntityKind) -> &'static str {
    match k {
        EntityKind::Function => "fn",
        EntityKind::Initializer => "init",
        EntityKind::Property => "prop",
        EntityKind::Alias => "alias",
        _ => "type",
    }
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn eff_label(lang: &str, p: &ParamFact) -> String {
    if lang == "swift" {
        p.label.clone().unwrap_or_else(|| p.name.clone())
    } else {
        p.name.clone()
    }
}

fn full_key(lang: &str, e: &Entity) -> String {
    let f = e.facts.as_ref().cloned().unwrap_or_default();
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{}:{}", eff_label(lang, p), norm(&p.ty)))
        .collect();
    format!(
        "{}|{}|{}|{}",
        kind_class(e.kind),
        params.join(","),
        norm(f.return_type.as_deref().unwrap_or("")),
        norm(f.type_text.as_deref().unwrap_or(""))
    )
}

fn void_like(t: &str) -> bool {
    matches!(t, "" | "Void" | "()" | "Unit")
}

fn types_equal(a: &str, b: &str) -> bool {
    let (a, b) = (norm(a), norm(b));
    (void_like(&a) && void_like(&b)) || a == b
}

fn nullable(t: &str) -> bool {
    let t = t.trim();
    t.ends_with('?') || t.ends_with('!')
}

fn strip_null(t: &str) -> String {
    t.trim().trim_end_matches(['?', '!']).trim().to_string()
}

struct Cx<'a> {
    path: &'a str,
    lang: &'a str,
    out: Vec<ApiChange>,
}

impl Cx<'_> {
    fn add(&mut self, b: &Entity, o: Option<&Entity>, kind: &str, severity: &str, detail: String) {
        self.out.push(ApiChange {
            path: self.path.to_string(),
            symbol: b.qualified_name.clone(),
            kind: kind.to_string(),
            severity: severity.to_string(),
            detail,
            old_signature: b.signature.clone(),
            new_signature: o.map(|e| e.signature.clone()).unwrap_or_default(),
            confidence: "syntax".into(),
            rename_candidate: None,
        });
    }
}

/// Classified API changes between two versions of one file. Empty for unsupported languages.
pub fn diff_api(path: &str, base: &str, ours: &str) -> Vec<ApiChange> {
    let Some(lang) = language_for(path) else {
        return Vec::new();
    };
    if !crate::extract::has_structured_facts(lang) {
        return Vec::new();
    }
    let b_all = extract_file(path, lang, base);
    let o_all = extract_file(path, lang, ours);
    let mut cx = Cx {
        path,
        lang,
        out: Vec::new(),
    };

    let b_ents: Vec<&Entity> = b_all
        .iter()
        .filter(|e| api_entity(e) && is_api(lang, e))
        .collect();
    let o_ents: Vec<&Entity> = o_all.iter().filter(|e| api_entity(e)).collect();

    let mut o_groups: HashMap<(String, &'static str), Vec<&Entity>> = HashMap::new();
    for e in &o_ents {
        o_groups
            .entry((e.qualified_name.clone(), kind_class(e.kind)))
            .or_default()
            .push(e);
    }
    let mut b_groups: Vec<((String, &'static str), Vec<&Entity>)> = Vec::new();
    {
        let mut tmp: HashMap<(String, &'static str), Vec<&Entity>> = HashMap::new();
        for e in &b_ents {
            tmp.entry((e.qualified_name.clone(), kind_class(e.kind)))
                .or_default()
                .push(e);
        }
        b_groups.extend(tmp);
        b_groups.sort_by(|a, b| a.0.cmp(&b.0));
    }

    let mut removed: Vec<&Entity> = Vec::new();
    let mut matched_ours: HashSet<String> = HashSet::new();
    for (key, bs) in &b_groups {
        let os = o_groups.get(key).cloned().unwrap_or_default();
        let mut used = vec![false; os.len()];
        let mut left: Vec<&Entity> = Vec::new();
        // exact structural matches first
        for b in bs {
            let bk = full_key(lang, b);
            if let Some(i) = (0..os.len()).find(|i| !used[*i] && full_key(lang, os[*i]) == bk) {
                used[i] = true;
                matched_ours.insert(os[i].id.clone());
                compare(&mut cx, b, os[i]);
            } else {
                left.push(b);
            }
        }
        // pair leftovers in order
        for b in left {
            if let Some(i) = (0..os.len()).find(|i| !used[*i]) {
                used[i] = true;
                matched_ours.insert(os[i].id.clone());
                compare(&mut cx, b, os[i]);
            } else {
                removed.push(b);
            }
        }
    }

    // removed vs rename candidate
    let added: Vec<&Entity> = o_ents
        .iter()
        .copied()
        .filter(|e| !matched_ours.contains(&e.id))
        .filter(|e| {
            !b_groups
                .iter()
                .any(|(k, _)| k.0 == e.qualified_name && k.1 == kind_class(e.kind))
        })
        .collect();
    let mut taken: HashSet<String> = HashSet::new();
    for r in &removed {
        let parent = r.parent_id.clone();
        let cands: Vec<&&Entity> = added
            .iter()
            .filter(|a| {
                !taken.contains(&a.id)
                    && a.kind == r.kind
                    && a.name != r.name
                    && same_container(&b_all, &o_all, r, a, &parent)
                    && shape_without_name(lang, a) == shape_without_name(lang, r)
            })
            .collect();
        // Only pair when unambiguous; otherwise report a plain removal.
        let cand = if cands.len() == 1 {
            cands.first().copied()
        } else {
            None
        };
        let kind = if r.kind == EntityKind::Initializer {
            "initializer_changed"
        } else {
            "removed"
        };
        let mut ch = ApiChange {
            path: path.to_string(),
            symbol: r.qualified_name.clone(),
            kind: kind.to_string(),
            severity: "breaking".into(),
            detail: format!("declaration `{}` no longer present", r.name),
            old_signature: r.signature.clone(),
            new_signature: String::new(),
            confidence: "syntax".into(),
            rename_candidate: None,
        };
        if let Some(a) = cand {
            taken.insert(a.id.clone());
            ch.kind = "renamed".into();
            ch.detail = format!(
                "`{}` removed and `{}` added with the same shape (rename is inferred)",
                r.name, a.name
            );
            ch.new_signature = a.signature.clone();
            ch.rename_candidate = Some(a.qualified_name.clone());
            ch.confidence = "inferred".into();
        }
        cx.out.push(ch);
    }

    // protocol / interface requirements added
    let b_type_qnames: HashSet<String> = b_all
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Protocol | EntityKind::Interface))
        .map(|e| e.qualified_name.clone())
        .collect();
    for a in &added {
        let Some(pid) = &a.parent_id else { continue };
        let Some(parent) = o_all.iter().find(|e| &e.id == pid) else {
            continue;
        };
        if !b_type_qnames.contains(&parent.qualified_name) {
            continue;
        }
        if !matches!(parent.kind, EntityKind::Protocol | EntityKind::Interface) {
            continue;
        }
        if taken.contains(&a.id) {
            continue;
        }
        let dup = o_groups
            .get(&(a.qualified_name.clone(), kind_class(a.kind)))
            .map(|v| v.len() > 1)
            .unwrap_or(false);
        let has_default = a
            .facts
            .as_ref()
            .is_some_and(|f| f.modifiers.iter().any(|m| m == "has_body"));
        let (sev, note) = if dup || (lang == "kotlin" && has_default) {
            (
                "risk",
                "a default implementation may exist (inferred from syntax)",
            )
        } else {
            ("breaking", "conformers must now implement it")
        };
        cx.out.push(ApiChange {
            path: path.to_string(),
            symbol: a.qualified_name.clone(),
            kind: "protocol_requirement_added".into(),
            severity: sev.into(),
            detail: format!(
                "requirement `{}` added to `{}`; {note}",
                a.name, parent.name
            ),
            old_signature: String::new(),
            new_signature: a.signature.clone(),
            confidence: "syntax".into(),
            rename_candidate: None,
        });
    }

    // conformances / supertypes removed (union across type + extensions)
    let conf = |all: &[Entity]| -> HashMap<String, HashSet<String>> {
        let mut m: HashMap<String, HashSet<String>> = HashMap::new();
        for e in all {
            if is_type_kind(e.kind) || e.kind == EntityKind::Extension {
                if let Some(f) = &e.facts {
                    let ent = m.entry(e.qualified_name.clone()).or_default();
                    for i in &f.inherits {
                        ent.insert(supertype_name(i));
                    }
                }
            }
        }
        m
    };
    let bc = conf(&b_all);
    let oc = conf(&o_all);
    let api_types: HashSet<String> = b_ents
        .iter()
        .filter(|e| is_type_kind(e.kind) || e.kind == EntityKind::Extension)
        .map(|e| e.qualified_name.clone())
        .collect();
    let mut names: Vec<_> = bc.keys().cloned().collect();
    names.sort();
    for q in names {
        if !api_types.contains(&q) || !oc.contains_key(&q) {
            continue;
        }
        let mut gone: Vec<_> = bc[&q].difference(&oc[&q]).cloned().collect();
        gone.sort();
        for g in gone {
            cx.out.push(ApiChange {
                path: path.to_string(),
                symbol: q.clone(),
                kind: "conformance_removed".into(),
                severity: "breaking".into(),
                detail: format!("`{q}` no longer declares `{g}`"),
                old_signature: g.clone(),
                new_signature: String::new(),
                confidence: "syntax".into(),
                rename_candidate: None,
            });
        }
    }
    cx.out
}

fn supertype_name(raw: &str) -> String {
    let t = raw.trim();
    // Kotlin `Base()` constructor call -> Base ; generics are kept (`Repo<User>`)
    t.trim_end_matches("()").trim().to_string()
}

fn same_container(
    _b: &[Entity],
    _o: &[Entity],
    r: &Entity,
    a: &Entity,
    _parent: &Option<String>,
) -> bool {
    let rp = r.qualified_name.rsplit_once('.').map(|x| x.0).unwrap_or("");
    let ap = a.qualified_name.rsplit_once('.').map(|x| x.0).unwrap_or("");
    rp == ap
}

fn shape_without_name(lang: &str, e: &Entity) -> String {
    full_key(lang, e)
}

fn compare(cx: &mut Cx, b: &Entity, o: &Entity) {
    let lang = cx.lang;
    let (Some(bf), Some(of)) = (&b.facts, &o.facts) else {
        return;
    };
    let init_kind = b.kind == EntityKind::Initializer;
    let sig_kind = if init_kind {
        "initializer_changed"
    } else {
        "signature_changed"
    };

    // access narrowing
    if rank(lang, &of.effective_access) != rank(lang, &bf.effective_access) {
        let narrowed = rank(lang, &of.effective_access) < rank(lang, &bf.effective_access);
        cx.add(
            b,
            Some(o),
            "access_changed",
            if narrowed { "breaking" } else { "risk" },
            format!(
                "access `{}` -> `{}`",
                bf.effective_access, of.effective_access
            ),
        );
    }

    // type declarations: kind / generics / constructor
    if is_type_kind(b.kind) {
        if b.kind != o.kind {
            cx.add(
                b,
                Some(o),
                "signature_changed",
                "breaking",
                format!("kind {:?} -> {:?}", b.kind, o.kind).to_lowercase(),
            );
        }
        if norm(bf.generics.as_deref().unwrap_or("")) != norm(of.generics.as_deref().unwrap_or(""))
        {
            cx.add(
                b,
                Some(o),
                "signature_changed",
                "breaking",
                "generic parameters changed".into(),
            );
        }
        let data = bf.modifiers.iter().any(|m| m == "data");
        if bf.params != of.params {
            let room = bf.tags.iter().any(|t| t == "room_entity");
            let detail = param_list_detail(lang, &bf.params, &of.params);
            if data {
                cx.add(
                    b,
                    Some(o),
                    "data_class_constructor_changed",
                    "breaking",
                    detail.clone(),
                );
            } else if !bf.params.is_empty() || !of.params.is_empty() {
                cx.add(
                    b,
                    Some(o),
                    "initializer_changed",
                    "breaking",
                    detail.clone(),
                );
            }
            if room {
                cx.add(
                    b,
                    Some(o),
                    "room_entity_changed",
                    "breaking",
                    format!("entity columns changed: {detail}"),
                );
            }
            serialization_changes(cx, b, o, &bf.params, &of.params);
        }
        if bf.tags.iter().any(|t| t == "room_entity") {
            let ba = annotation_arg_map(&bf.annotations);
            let oa = annotation_arg_map(&of.annotations);
            if ba != oa {
                cx.add(
                    b,
                    Some(o),
                    "room_entity_changed",
                    "breaking",
                    "@Entity annotation arguments changed (table/indices/keys)".into(),
                );
            }
        }
        return;
    }

    // property
    if b.kind == EntityKind::Property {
        let bt = bf.type_text.clone().unwrap_or_default();
        let ot = of.type_text.clone().unwrap_or_default();
        if !types_equal(&bt, &ot) {
            if strip_null(&bt) == strip_null(&ot) {
                // reading a property: T -> T? is breaking, T? -> T is compatible
                let sev = if !nullable(&bt) && nullable(&ot) {
                    "breaking"
                } else {
                    "risk"
                };
                cx.add(
                    b,
                    Some(o),
                    "nullability_changed",
                    sev,
                    format!("type `{bt}` -> `{ot}`"),
                );
            } else {
                cx.add(
                    b,
                    Some(o),
                    "return_type_changed",
                    "breaking",
                    format!("type `{bt}` -> `{ot}`"),
                );
            }
        }
        let bm = bf
            .modifiers
            .iter()
            .find(|m| *m == "let" || *m == "val" || *m == "var");
        let om = of
            .modifiers
            .iter()
            .find(|m| *m == "let" || *m == "val" || *m == "var");
        let was_mut = bm.is_some_and(|m| m == "var");
        let now_mut = om.is_some_and(|m| m == "var");
        if was_mut && !now_mut {
            cx.add(
                b,
                Some(o),
                "signature_changed",
                "breaking",
                "property is no longer mutable".into(),
            );
        }
        let b_names = annotation_arg_map(&bf.annotations);
        let o_names = annotation_arg_map(&of.annotations);
        for key in ["SerialName", "SerializedName", "JsonProperty", "Json"] {
            if b_names.get(key) != o_names.get(key)
                && (b_names.contains_key(key) || o_names.contains_key(key))
            {
                cx.add(
                    b,
                    Some(o),
                    "serialization_name_changed",
                    "breaking",
                    format!("@{key} changed on `{}`", b.name),
                );
            }
        }
        if bf.tags.iter().any(|t| t == "room_column") && b_names != o_names {
            cx.add(
                b,
                Some(o),
                "room_entity_changed",
                "breaking",
                format!("column annotations changed on `{}`", b.name),
            );
        }
        return;
    }

    if b.kind == EntityKind::Alias {
        if !types_equal(
            bf.type_text.as_deref().unwrap_or(""),
            of.type_text.as_deref().unwrap_or(""),
        ) {
            cx.add(
                b,
                Some(o),
                "signature_changed",
                "breaking",
                "typealias target changed".into(),
            );
        }
        return;
    }

    // functions / initializers
    if norm(bf.generics.as_deref().unwrap_or("")) != norm(of.generics.as_deref().unwrap_or("")) {
        cx.add(
            b,
            Some(o),
            "signature_changed",
            "breaking",
            "generic parameters changed".into(),
        );
    }
    let b_where: Vec<_> = bf
        .modifiers
        .iter()
        .filter(|m| m.starts_with("where"))
        .cloned()
        .collect();
    let o_where: Vec<_> = of
        .modifiers
        .iter()
        .filter(|m| m.starts_with("where"))
        .cloned()
        .collect();
    if b_where != o_where
        && (bf.generics.is_some() || of.generics.is_some() || !b_where.is_empty() || !o_where.is_empty())
    {
        cx.add(
            b,
            Some(o),
            "signature_changed",
            "breaking",
            "generic constraints changed".into(),
        );
    }
    if bf.params.len() != of.params.len() {
        let extra_with_defaults = of.params.len() > bf.params.len()
            && of.params[bf.params.len()..]
                .iter()
                .all(|p| p.default.is_some() || p.variadic);
        if !extra_with_defaults {
            cx.add(
                b,
                Some(o),
                sig_kind,
                "breaking",
                format!("parameter count {} -> {}", bf.params.len(), of.params.len()),
            );
        }
    }
    for (bp, op) in bf.params.iter().zip(of.params.iter()) {
        if lang == "swift" && eff_label(lang, bp) != eff_label(lang, op) {
            cx.add(
                b,
                Some(o),
                if init_kind {
                    "initializer_changed"
                } else {
                    "label_changed"
                },
                "breaking",
                format!(
                    "argument label `{}` -> `{}`",
                    eff_label(lang, bp),
                    eff_label(lang, op)
                ),
            );
        } else if lang == "kotlin" && bp.name != op.name {
            cx.add(
                b,
                Some(o),
                sig_kind,
                "risk",
                format!(
                    "parameter name `{}` -> `{}` (breaks named-argument callers)",
                    bp.name, op.name
                ),
            );
        }
        if !types_equal(&bp.ty, &op.ty) {
            if strip_null(&bp.ty) == strip_null(&op.ty) {
                // parameter: T -> T? is compatible; T? -> T is breaking
                let sev = if nullable(&bp.ty) && !nullable(&op.ty) {
                    "breaking"
                } else {
                    "risk"
                };
                cx.add(
                    b,
                    Some(o),
                    "nullability_changed",
                    sev,
                    format!("parameter `{}` type `{}` -> `{}`", bp.name, bp.ty, op.ty),
                );
            } else {
                cx.add(
                    b,
                    Some(o),
                    if init_kind {
                        "initializer_changed"
                    } else {
                        "param_type_changed"
                    },
                    "breaking",
                    format!("parameter `{}` type `{}` -> `{}`", bp.name, bp.ty, op.ty),
                );
            }
        }
        match (&bp.default, &op.default) {
            (Some(_), None) => cx.add(
                b,
                Some(o),
                "default_changed",
                "breaking",
                format!("default for `{}` removed", bp.name),
            ),
            (Some(x), Some(y)) if norm(x) != norm(y) => cx.add(
                b,
                Some(o),
                "default_changed",
                "risk",
                format!("default for `{}` `{x}` -> `{y}`", bp.name),
            ),
            _ => {}
        }
    }
    if !init_kind {
        let br = bf.return_type.clone().unwrap_or_default();
        let or = of.return_type.clone().unwrap_or_default();
        if !types_equal(&br, &or) {
            if strip_null(&br) == strip_null(&or) && !void_like(&strip_null(&br)) {
                // result: T -> T? is breaking, T? -> T is compatible
                let sev = if !nullable(&br) && nullable(&or) {
                    "breaking"
                } else {
                    "risk"
                };
                cx.add(
                    b,
                    Some(o),
                    "nullability_changed",
                    sev,
                    format!("return `{br}` -> `{or}`"),
                );
            } else {
                cx.add(
                    b,
                    Some(o),
                    "return_type_changed",
                    "breaking",
                    format!("return `{br}` -> `{or}`"),
                );
            }
        }
    }
    if lang == "swift" {
        if !bf.is_async && of.is_async {
            cx.add(
                b,
                Some(o),
                "async_added",
                "breaking",
                "declaration became `async`".into(),
            );
        }
        if !bf.throws && of.throws {
            cx.add(
                b,
                Some(o),
                "throws_added",
                "breaking",
                "declaration became `throws`".into(),
            );
        }
    } else if bf.is_async != of.is_async {
        cx.add(
            b,
            Some(o),
            "suspend_changed",
            "breaking",
            if of.is_async {
                "function became `suspend`".into()
            } else {
                "function is no longer `suspend`".into()
            },
        );
    }
}

fn param_list_detail(lang: &str, a: &[ParamFact], b: &[ParamFact]) -> String {
    let f = |v: &[ParamFact]| {
        v.iter()
            .map(|p| format!("{}: {}", eff_label(lang, p), p.ty))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("({}) -> ({})", f(a), f(b))
}

/// `@SerialName("x")` -> ("SerialName", "x"); annotation without args -> "".
fn annotation_arg_map(anns: &[String]) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for a in anns {
        let t = a
            .trim_start_matches('@')
            .trim_start_matches("field:")
            .trim_start_matches("get:")
            .trim_start_matches("param:");
        let (name, args) = match t.split_once('(') {
            Some((n, rest)) => (n.trim().to_string(), rest.trim_end_matches(')').to_string()),
            None => (t.trim().to_string(), String::new()),
        };
        m.insert(name, norm(&args));
    }
    m
}

fn serialization_changes(cx: &mut Cx, b: &Entity, o: &Entity, bp: &[ParamFact], op: &[ParamFact]) {
    for p in bp {
        let Some(q) = op.iter().find(|q| q.name == p.name) else {
            continue;
        };
        let pm = annotation_arg_map(&p.annotations);
        let qm = annotation_arg_map(&q.annotations);
        for key in ["SerialName", "SerializedName", "JsonProperty", "Json"] {
            if pm.get(key) != qm.get(key) && (pm.contains_key(key) || qm.contains_key(key)) {
                cx.add(
                    b,
                    Some(o),
                    "serialization_name_changed",
                    "breaking",
                    format!("@{key} changed on constructor parameter `{}`", p.name),
                );
            }
        }
    }
}
