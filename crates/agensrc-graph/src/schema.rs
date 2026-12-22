//! JSON Schema discovery, validation and compatibility analysis.
//!
//! Scope and honesty:
//! * Only **local** `$ref`s are followed (same document, or a relative file inside the repository).
//!   Remote (`http://`) and anchor (`#name`) references are reported as unresolved: the result is
//!   `unknown`, never `compatible`.
//! * Keywords the analysis does not model (`not`, `if/then/else`, `patternProperties`, ...) make the
//!   outcome `unsupported` when they change, and are listed as caveats when they are merely present.
//! * Compatibility is computed on the *set of valid documents*: a change that shrinks it breaks
//!   old data under the new schema (`backward`); one that grows it breaks old readers of new data
//!   (`forward`). `full` requires both.
//! * Regular expressions and `format` are not compared semantically.

use agensrc_core::{SchemaChange, SchemaReport};
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;

/// Loads a repository-relative file as text; `None` when it does not exist.
pub type Loader<'a> = &'a dyn Fn(&str) -> Option<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Backward,
    Forward,
    Full,
}

impl Direction {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "backward" => Some(Self::Backward),
            "forward" => Some(Self::Forward),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Backward => "backward",
            Self::Forward => "forward",
            Self::Full => "full",
        }
    }
}

/// Ordered so that `max` yields the outcome that must be surfaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Sev {
    Compatible,
    Potential,
    Unsupported,
    Unknown,
    Breaking,
}

impl Sev {
    fn as_str(&self) -> &'static str {
        match self {
            Sev::Compatible => "compatible",
            Sev::Potential => "potentially_breaking",
            Sev::Unsupported => "unsupported",
            Sev::Unknown => "unknown",
            Sev::Breaking => "breaking",
        }
    }
}

/// Keywords whose semantics this analysis does not model.
const UNSUPPORTED: &[&str] = &[
    "not",
    "if",
    "then",
    "else",
    "patternProperties",
    "propertyNames",
    "dependentRequired",
    "dependentSchemas",
    "dependencies",
    "unevaluatedProperties",
    "unevaluatedItems",
    "contains",
    "minContains",
    "maxContains",
    "additionalItems",
    "$dynamicRef",
    "$recursiveRef",
    "contentSchema",
    "contentEncoding",
    "contentMediaType",
];

const KNOWN_DRAFTS: &[&str] = &[
    "draft-04/schema",
    "draft-06/schema",
    "draft-07/schema",
    "2019-09/schema",
    "2020-12/schema",
];

fn esc(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

/// Resolve a relative `$ref` path. `None` if the result would leave the repository.
fn join_path_checked(dir_of: &str, rel: &str) -> Option<String> {
    if rel.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = match dir_of.rsplit_once('/') {
        Some((d, _)) => d.split('/').collect(),
        None => vec![],
    };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

// ------------------------------------------------------------------ documents and $ref

struct Docs<'a> {
    load: Loader<'a>,
    cache: RefCell<HashMap<String, Option<Value>>>,
}

impl<'a> Docs<'a> {
    fn new(load: Loader<'a>) -> Self {
        Self {
            load,
            cache: RefCell::new(HashMap::new()),
        }
    }

    fn get(&self, path: &str) -> Option<Value> {
        if let Some(v) = self.cache.borrow().get(path) {
            return v.clone();
        }
        let v = (self.load)(path).and_then(|t| serde_json::from_str::<Value>(&t).ok());
        self.cache.borrow_mut().insert(path.to_string(), v.clone());
        v
    }

    /// Follow `$ref` chains at `v`. Sibling keywords are overlaid on the target (shallow).
    fn resolve(&self, doc: &str, v: &Value) -> Result<(String, Value), String> {
        let mut doc = doc.to_string();
        let mut cur = v.clone();
        let mut seen = HashSet::new();
        for _ in 0..32 {
            let Some(obj) = cur.as_object() else {
                return Ok((doc, cur));
            };
            let Some(r) = obj.get("$ref").and_then(Value::as_str) else {
                return Ok((doc, cur));
            };
            let (file, frag) = r.split_once('#').unwrap_or((r, ""));
            if file.contains("://") {
                return Err(format!("remote $ref not resolved: {r}"));
            }
            if !frag.is_empty() && !frag.starts_with('/') {
                return Err(format!("anchor $ref not resolved: {r}"));
            }
            let target_doc = if file.is_empty() {
                doc.clone()
            } else {
                join_path_checked(&doc, file)
                    .ok_or_else(|| format!("$ref {r} leaves the repository"))?
            };
            let hop = format!("{target_doc}#{frag}");
            if !seen.insert(hop) {
                // Cycle: stop expanding. Callers compare the $ref identity via `active`.
                return Ok((doc, cur));
            }
            let root = self
                .get(&target_doc)
                .ok_or_else(|| format!("cannot load {target_doc} for $ref {r}"))?;
            let target = if frag.is_empty() {
                Some(&root)
            } else {
                root.pointer(&percent_decode(frag))
            };
            let Some(target) = target else {
                return Err(format!("$ref {r} does not resolve inside {target_doc}"));
            };
            let siblings: Vec<(&String, &Value)> = obj
                .iter()
                .filter(|(k, _)| {
                    !matches!(
                        k.as_str(),
                        "$ref" | "description" | "title" | "$comment" | "examples"
                    )
                })
                .collect();
            let mut next = target.clone();
            if !siblings.is_empty() {
                if let Some(m) = next.as_object_mut() {
                    for (k, val) in siblings {
                        m.insert(k.clone(), val.clone());
                    }
                }
            }
            cur = next;
            doc = target_doc;
        }
        Err("$ref chain too deep (possible cycle)".into())
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(h) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(h);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

// ------------------------------------------------------------------ compatibility diff

struct Raw {
    pointer: String,
    kind: &'static str,
    b: Sev,
    f: Sev,
    message: String,
}

struct Differ<'a> {
    old: &'a Docs<'a>,
    new: &'a Docs<'a>,
    changes: Vec<Raw>,
    caveats: BTreeSet<String>,
    active: HashSet<u64>,
}

fn is_false(v: &Value) -> bool {
    matches!(v, Value::Bool(false))
}

fn contains_ref(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.contains_key("$ref") || m.values().any(contains_ref),
        Value::Array(a) => a.iter().any(contains_ref),
        _ => false,
    }
}

fn type_set(v: Option<&Value>) -> Option<BTreeSet<String>> {
    match v {
        Some(Value::String(s)) => Some([s.clone()].into()),
        Some(Value::Array(a)) => Some(
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect(),
        ),
        _ => None,
    }
}

/// Does `a` accept at least every type `b` accepts? (`integer` is a subset of `number`.)
fn covers(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    b.iter()
        .all(|t| a.contains(t) || (t == "integer" && a.contains("number")))
}

fn str_list(v: Option<&Value>) -> BTreeSet<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn hash_key(parts: &[&str]) -> u64 {
    let mut h = DefaultHasher::new();
    for p in parts {
        p.hash(&mut h);
    }
    h.finish()
}

impl<'a> Differ<'a> {
    fn push(&mut self, pointer: &str, kind: &'static str, b: Sev, f: Sev, message: String) {
        self.changes.push(Raw {
            pointer: pointer.to_string(),
            kind,
            b,
            f,
            message,
        });
    }
    /// Valid set shrinks: old data may fail under the new schema.
    fn narrow(&mut self, p: &str, kind: &'static str, m: String) {
        self.push(p, kind, Sev::Breaking, Sev::Compatible, m);
    }
    /// Valid set grows: new data may fail under the old schema (old readers).
    fn widen(&mut self, p: &str, kind: &'static str, m: String) {
        self.push(p, kind, Sev::Compatible, Sev::Breaking, m);
    }
    fn maybe_narrow(&mut self, p: &str, kind: &'static str, m: String) {
        self.push(p, kind, Sev::Potential, Sev::Compatible, m);
    }
    fn maybe_widen(&mut self, p: &str, kind: &'static str, m: String) {
        self.push(p, kind, Sev::Compatible, Sev::Potential, m);
    }
    fn both(&mut self, p: &str, kind: &'static str, s: Sev, m: String) {
        self.push(p, kind, s, s, m);
    }
    fn note(&mut self, p: &str, kind: &'static str, m: String) {
        self.push(p, kind, Sev::Compatible, Sev::Compatible, m);
    }

    fn diff_node(&mut self, ptr: &str, odoc: &str, o: &Value, ndoc: &str, n: &Value, depth: usize) {
        if depth > 64 {
            self.caveats.insert(format!(
                "{ptr}: schema nesting too deep, remainder not compared"
            ));
            return;
        }
        let (odoc, o) = match self.old.resolve(odoc, o) {
            Ok(x) => x,
            Err(e) => {
                self.both(
                    ptr,
                    "unresolved_ref",
                    Sev::Unknown,
                    format!("old schema: {e}"),
                );
                return;
            }
        };
        let (ndoc, n) = match self.new.resolve(ndoc, n) {
            Ok(x) => x,
            Err(e) => {
                self.both(
                    ptr,
                    "unresolved_ref",
                    Sev::Unknown,
                    format!("new schema: {e}"),
                );
                return;
            }
        };
        if o == n && !contains_ref(&o) {
            return;
        }
        let key = hash_key(&[&odoc, &o.to_string(), &ndoc, &n.to_string()]);
        if !self.active.insert(key) {
            return; // recursive schema: this pair is already being compared
        }
        self.diff_resolved(ptr, &odoc, &o, &ndoc, &n, depth);
        self.active.remove(&key);
    }

    fn diff_resolved(
        &mut self,
        ptr: &str,
        odoc: &str,
        o: &Value,
        ndoc: &str,
        n: &Value,
        depth: usize,
    ) {
        if is_false(o) && is_false(n) {
            return;
        }
        if is_false(n) {
            self.narrow(
                ptr,
                "schema_forbidden",
                format!("{ptr}: nothing is valid any more"),
            );
            return;
        }
        if is_false(o) {
            self.widen(
                ptr,
                "schema_allowed",
                format!("{ptr}: previously nothing was valid, now values are accepted"),
            );
            return;
        }
        let empty = Map::new();
        let om = match o {
            Value::Object(m) => m,
            Value::Bool(true) => &empty,
            _ => {
                self.both(
                    ptr,
                    "invalid_schema",
                    Sev::Unknown,
                    "old schema node is not an object or boolean".into(),
                );
                return;
            }
        };
        let nm = match n {
            Value::Object(m) => m,
            Value::Bool(true) => &empty,
            _ => {
                self.both(
                    ptr,
                    "invalid_schema",
                    Sev::Unknown,
                    "new schema node is not an object or boolean".into(),
                );
                return;
            }
        };

        self.diff_type(ptr, om, nm);
        self.diff_enum_const(ptr, om, nm);
        self.diff_required(ptr, om, nm);
        self.diff_properties(ptr, odoc, om, ndoc, nm, depth);
        self.diff_items(ptr, odoc, om, ndoc, nm, depth);
        self.diff_bounds(ptr, om, nm);
        for kw in ["allOf", "anyOf", "oneOf"] {
            self.diff_composite(ptr, kw, odoc, om, ndoc, nm, depth);
        }
        self.diff_unsupported(ptr, om, nm);
        self.diff_annotations(ptr, om, nm);
    }

    fn diff_type(&mut self, ptr: &str, om: &Map<String, Value>, nm: &Map<String, Value>) {
        let (ot, nt) = (type_set(om.get("type")), type_set(nm.get("type")));
        let p = format!("{ptr}/type");
        match (ot, nt) {
            (None, None) => {}
            (None, Some(n)) => {
                self.narrow(&p, "type_added", format!("{p}: now restricted to {n:?}"))
            }
            (Some(o), None) => self.widen(
                &p,
                "type_removed",
                format!("{p}: type restriction {o:?} removed"),
            ),
            (Some(o), Some(n)) if o == n => {}
            (Some(o), Some(n)) => {
                let (nc, oc) = (covers(&n, &o), covers(&o, &n));
                if nc && !oc {
                    self.widen(&p, "type_widened", format!("{p}: {o:?} -> {n:?}"));
                } else if oc && !nc {
                    self.narrow(&p, "type_narrowed", format!("{p}: {o:?} -> {n:?}"));
                } else {
                    self.both(
                        &p,
                        "type_changed",
                        Sev::Breaking,
                        format!("{p}: {o:?} -> {n:?}"),
                    );
                }
            }
        }
    }

    fn diff_enum_const(&mut self, ptr: &str, om: &Map<String, Value>, nm: &Map<String, Value>) {
        let p = format!("{ptr}/enum");
        let oe = om.get("enum").and_then(Value::as_array);
        let ne = nm.get("enum").and_then(Value::as_array);
        match (oe, ne) {
            (None, None) => {}
            (None, Some(_)) => self.narrow(
                &p,
                "enum_added",
                format!("{p}: values are now restricted to an enum"),
            ),
            (Some(_), None) => {
                self.widen(&p, "enum_removed", format!("{p}: enum restriction removed"))
            }
            (Some(o), Some(n)) => {
                let removed: Vec<&Value> = o.iter().filter(|x| !n.contains(x)).collect();
                let added: Vec<&Value> = n.iter().filter(|x| !o.contains(x)).collect();
                match (removed.is_empty(), added.is_empty()) {
                    (true, true) => {}
                    (false, true) => self.narrow(
                        &p,
                        "enum_value_removed",
                        format!("{p}: removed {}", join_vals(&removed)),
                    ),
                    (true, false) => self.widen(
                        &p,
                        "enum_value_added",
                        format!(
                            "{p}: added {} (readers built on the old enum may fail to decode it)",
                            join_vals(&added)
                        ),
                    ),
                    (false, false) => self.both(
                        &p,
                        "enum_changed",
                        Sev::Breaking,
                        format!(
                            "{p}: removed {}, added {}",
                            join_vals(&removed),
                            join_vals(&added)
                        ),
                    ),
                }
            }
        }
        let p = format!("{ptr}/const");
        match (om.get("const"), nm.get("const")) {
            (None, None) => {}
            (None, Some(_)) => self.narrow(&p, "const_added", format!("{p}: value is now fixed")),
            (Some(_), None) => self.widen(
                &p,
                "const_removed",
                format!("{p}: fixed value restriction removed"),
            ),
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => self.both(
                &p,
                "const_changed",
                Sev::Breaking,
                format!("{p}: {a} -> {b}"),
            ),
        }
    }

    fn diff_required(&mut self, ptr: &str, om: &Map<String, Value>, nm: &Map<String, Value>) {
        let (o, n) = (str_list(om.get("required")), str_list(nm.get("required")));
        let at = if ptr.is_empty() {
            "root object".to_string()
        } else {
            ptr.to_string()
        };
        for name in n.difference(&o) {
            let p = format!("{ptr}/required/{}", esc(name));
            self.narrow(
                &p,
                "required_added",
                format!("{at}: property `{name}` is now required (old data may lack it)"),
            );
        }
        for name in o.difference(&n) {
            let p = format!("{ptr}/required/{}", esc(name));
            self.widen(&p, "required_removed", format!("{at}: property `{name}` is no longer required (readers of the old schema expect it)"));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn diff_properties(
        &mut self,
        ptr: &str,
        odoc: &str,
        om: &Map<String, Value>,
        ndoc: &str,
        nm: &Map<String, Value>,
        depth: usize,
    ) {
        let empty = Map::new();
        let op = om
            .get("properties")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let np = nm
            .get("properties")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let oap = om
            .get("additionalProperties")
            .cloned()
            .unwrap_or(Value::Bool(true));
        let nap = nm
            .get("additionalProperties")
            .cloned()
            .unwrap_or(Value::Bool(true));
        let names: BTreeSet<&String> = op.keys().chain(np.keys()).collect();
        for k in names {
            let p = format!("{ptr}/properties/{}", esc(k));
            match (op.get(k), np.get(k)) {
                (Some(a), Some(b)) => self.diff_node(&p, odoc, a, ndoc, b, depth + 1),
                (None, Some(b)) => {
                    if is_false(&oap) {
                        self.widen(
                            &p,
                            "property_added_to_closed_object",
                            format!(
                                "{p}: `{k}` added but the old schema forbids unknown properties"
                            ),
                        );
                    } else if oap.is_object() {
                        self.diff_node(&p, odoc, &oap, ndoc, b, depth + 1);
                    } else {
                        self.note(
                            &p,
                            "property_added",
                            format!("{p}: optional property `{k}` added"),
                        );
                    }
                }
                (Some(a), None) => {
                    if is_false(&nap) {
                        self.narrow(
                            &p,
                            "property_removed_from_closed_object",
                            format!(
                                "{p}: `{k}` removed and the new schema rejects unknown properties"
                            ),
                        );
                    } else if nap.is_object() {
                        self.diff_node(&p, odoc, a, ndoc, &nap, depth + 1);
                    } else {
                        self.maybe_narrow(
                            &p,
                            "property_removed",
                            format!(
                                "{p}: property `{k}` removed (consumers may still send or read it)"
                            ),
                        );
                    }
                }
                (None, None) => {}
            }
        }
        if oap != nap {
            self.diff_node(
                &format!("{ptr}/additionalProperties"),
                odoc,
                &oap,
                ndoc,
                &nap,
                depth + 1,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn diff_items(
        &mut self,
        ptr: &str,
        odoc: &str,
        om: &Map<String, Value>,
        ndoc: &str,
        nm: &Map<String, Value>,
        depth: usize,
    ) {
        let t = Value::Bool(true);
        let p = format!("{ptr}/items");
        match (om.get("items"), nm.get("items")) {
            (None, None) => {}
            (Some(Value::Array(a)), Some(Value::Array(b))) => {
                self.positional(&p, odoc, a, ndoc, b, depth)
            }
            (Some(a), Some(b)) if a.is_array() != b.is_array() => {
                self.both(
                    &p,
                    "items_form_changed",
                    Sev::Unsupported,
                    format!("{p}: switched between tuple and list form"),
                );
            }
            (Some(a), Some(b)) => self.diff_node(&p, odoc, a, ndoc, b, depth + 1),
            (None, Some(b)) => self.diff_node(&p, odoc, &t, ndoc, b, depth + 1),
            (Some(a), None) => self.diff_node(&p, odoc, a, ndoc, &t, depth + 1),
        }
        let p = format!("{ptr}/prefixItems");
        let empty = vec![];
        let a = om
            .get("prefixItems")
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        let b = nm
            .get("prefixItems")
            .and_then(Value::as_array)
            .unwrap_or(&empty);
        if !(a.is_empty() && b.is_empty()) {
            self.positional(&p, odoc, a, ndoc, b, depth);
        }
    }

    fn positional(
        &mut self,
        p: &str,
        odoc: &str,
        a: &[Value],
        ndoc: &str,
        b: &[Value],
        depth: usize,
    ) {
        let t = Value::Bool(true);
        for i in 0..a.len().max(b.len()) {
            let ip = format!("{p}/{i}");
            self.diff_node(
                &ip,
                odoc,
                a.get(i).unwrap_or(&t),
                ndoc,
                b.get(i).unwrap_or(&t),
                depth + 1,
            );
        }
    }

    fn diff_bounds(&mut self, ptr: &str, om: &Map<String, Value>, nm: &Map<String, Value>) {
        for (kw, is_min) in [
            ("minimum", true),
            ("exclusiveMinimum", true),
            ("minLength", true),
            ("minItems", true),
            ("minProperties", true),
            ("maximum", false),
            ("exclusiveMaximum", false),
            ("maxLength", false),
            ("maxItems", false),
            ("maxProperties", false),
        ] {
            let (o, n) = (om.get(kw), nm.get(kw));
            if o == n {
                continue;
            }
            let p = format!("{ptr}/{kw}");
            let (ov, nv) = (o.and_then(Value::as_f64), n.and_then(Value::as_f64));
            if (o.is_some() && ov.is_none()) || (n.is_some() && nv.is_none()) {
                self.both(
                    &p,
                    "bound_form_unsupported",
                    Sev::Unsupported,
                    format!("{p}: non-numeric bound (draft-04 style?) not analysed"),
                );
                continue;
            }
            match (ov, nv) {
                (None, Some(b)) => self.narrow(&p, "bound_added", format!("{p}: new limit {b}")),
                (Some(a), None) => {
                    self.widen(&p, "bound_removed", format!("{p}: limit {a} removed"))
                }
                (Some(a), Some(b)) => {
                    let tighter = if is_min { b > a } else { b < a };
                    if tighter {
                        self.narrow(&p, "bound_tightened", format!("{p}: {a} -> {b}"));
                    } else {
                        self.widen(&p, "bound_loosened", format!("{p}: {a} -> {b}"));
                    }
                }
                (None, None) => {}
            }
        }
        let p = format!("{ptr}/pattern");
        match (om.get("pattern"), nm.get("pattern")) {
            (None, None) => {}
            (None, Some(b)) => self.narrow(&p, "pattern_added", format!("{p}: now must match {b}")),
            (Some(_), None) => self.widen(
                &p,
                "pattern_removed",
                format!("{p}: pattern restriction removed"),
            ),
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => self.both(
                &p,
                "pattern_changed",
                Sev::Potential,
                format!("{p}: {a} -> {b} (regexes are not compared semantically)"),
            ),
        }
        let p = format!("{ptr}/format");
        match (om.get("format"), nm.get("format")) {
            (None, None) => {}
            (None, Some(b)) => {
                self.maybe_narrow(&p, "format_added", format!("{p}: format {b} added"))
            }
            (Some(a), None) => {
                self.maybe_widen(&p, "format_removed", format!("{p}: format {a} removed"))
            }
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => self.both(
                &p,
                "format_changed",
                Sev::Potential,
                format!("{p}: {a} -> {b}"),
            ),
        }
        let p = format!("{ptr}/multipleOf");
        match (om.get("multipleOf"), nm.get("multipleOf")) {
            (None, None) => {}
            (None, Some(b)) => self.narrow(
                &p,
                "multiple_of_added",
                format!("{p}: now a multiple of {b}"),
            ),
            (Some(_), None) => self.widen(
                &p,
                "multiple_of_removed",
                format!("{p}: restriction removed"),
            ),
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => self.both(
                &p,
                "multiple_of_changed",
                Sev::Potential,
                format!("{p}: {a} -> {b}"),
            ),
        }
        let p = format!("{ptr}/uniqueItems");
        let (ou, nu) = (
            om.get("uniqueItems") == Some(&Value::Bool(true)),
            nm.get("uniqueItems") == Some(&Value::Bool(true)),
        );
        if !ou && nu {
            self.narrow(
                &p,
                "unique_items_added",
                format!("{p}: items must now be unique"),
            );
        } else if ou && !nu {
            self.widen(
                &p,
                "unique_items_removed",
                format!("{p}: uniqueness no longer required"),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn diff_composite(
        &mut self,
        ptr: &str,
        kw: &str,
        odoc: &str,
        om: &Map<String, Value>,
        ndoc: &str,
        nm: &Map<String, Value>,
        depth: usize,
    ) {
        let empty = vec![];
        let ob = om.get(kw).and_then(Value::as_array).unwrap_or(&empty);
        let nb = nm.get(kw).and_then(Value::as_array).unwrap_or(&empty);
        if ob.is_empty() && nb.is_empty() {
            return;
        }
        let keyed = |bs: &[Value]| -> Option<Vec<String>> {
            let keys: Vec<String> = bs
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    if let Some(r) = b.get("$ref").and_then(Value::as_str) {
                        format!("ref:{r}")
                    } else if let Some(t) = b.get("title").and_then(Value::as_str) {
                        format!("title:{t}")
                    } else {
                        format!("#{i}")
                    }
                })
                .collect();
            let uniq: HashSet<&String> = keys.iter().collect();
            if uniq.len() == keys.len() {
                Some(keys)
            } else {
                None
            }
        };
        let (ok, nk) = match (keyed(ob), keyed(nb)) {
            (Some(a), Some(b)) => (a, b),
            _ => {
                self.caveats.insert(format!(
                    "{ptr}/{kw}: duplicate branch identities, matched by position"
                ));
                (
                    (0..ob.len()).map(|i| format!("#{i}")).collect(),
                    (0..nb.len()).map(|i| format!("#{i}")).collect(),
                )
            }
        };
        if ok.iter().chain(nk.iter()).any(|k| k.starts_with('#')) {
            self.caveats.insert(format!("{ptr}/{kw}: untitled branches without $ref are matched by position; reordering shows up as changes"));
        }
        let oi: BTreeMap<&String, usize> = ok.iter().enumerate().map(|(i, k)| (k, i)).collect();
        let ni: BTreeMap<&String, usize> = nk.iter().enumerate().map(|(i, k)| (k, i)).collect();
        for (k, &i) in &ni {
            let p = format!("{ptr}/{kw}/{i}");
            match oi.get(k) {
                Some(&j) => self.diff_node(&p, odoc, &ob[j], ndoc, &nb[i], depth + 1),
                None => match kw {
                    "allOf" => self.narrow(
                        &p,
                        "all_of_branch_added",
                        format!("{p}: extra constraint `{k}` added"),
                    ),
                    "anyOf" => self.widen(
                        &p,
                        "any_of_branch_added",
                        format!("{p}: alternative `{k}` added (old readers do not know it)"),
                    ),
                    _ => self.push(
                        &p,
                        "one_of_branch_added",
                        Sev::Potential,
                        Sev::Breaking,
                        format!("{p}: alternative `{k}` added (old readers do not know it)"),
                    ),
                },
            }
        }
        for (k, &j) in &oi {
            if ni.contains_key(k) {
                continue;
            }
            let p = format!("{ptr}/{kw}/{j}");
            match kw {
                "allOf" => self.widen(
                    &p,
                    "all_of_branch_removed",
                    format!("{p}: constraint `{k}` removed"),
                ),
                "anyOf" => self.narrow(
                    &p,
                    "any_of_branch_removed",
                    format!("{p}: alternative `{k}` removed"),
                ),
                _ => self.narrow(
                    &p,
                    "one_of_branch_removed",
                    format!("{p}: alternative `{k}` removed"),
                ),
            }
        }
    }

    fn diff_unsupported(&mut self, ptr: &str, om: &Map<String, Value>, nm: &Map<String, Value>) {
        for kw in UNSUPPORTED {
            let (o, n) = (om.get(*kw), nm.get(*kw));
            if o.is_none() && n.is_none() {
                continue;
            }
            let p = format!("{ptr}/{kw}");
            if o != n {
                self.both(
                    &p,
                    "unsupported_keyword_changed",
                    Sev::Unsupported,
                    format!("{p}: `{kw}` changed; its effect on compatibility is not analysed"),
                );
            }
        }
    }

    fn diff_annotations(&mut self, ptr: &str, om: &Map<String, Value>, nm: &Map<String, Value>) {
        let p = format!("{ptr}/default");
        match (om.get("default"), nm.get("default")) {
            (None, None) => {}
            (None, Some(_)) => self.note(&p, "default_added", format!("{p}: default added")),
            (Some(a), Some(b)) if a == b => {}
            (Some(_), _) => self.both(
                &p,
                "default_changed",
                Sev::Potential,
                format!("{p}: default changed or removed; clients may rely on it"),
            ),
        }
        for kw in ["readOnly", "writeOnly"] {
            if om.get(kw) != nm.get(kw) {
                let p = format!("{ptr}/{kw}");
                self.both(
                    &p,
                    "access_changed",
                    Sev::Potential,
                    format!("{p}: changed"),
                );
            }
        }
        if om.get("deprecated") != nm.get("deprecated")
            && nm.get("deprecated") == Some(&Value::Bool(true))
        {
            self.note(
                &format!("{ptr}/deprecated"),
                "deprecated",
                format!("{ptr}: marked deprecated"),
            );
        }
    }
}

/// Record every unsupported keyword present in a schema tree so an unchanged one is still disclosed.
fn scan_unsupported(v: &Value, ptr: &str, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(m) => {
            for (k, sub) in m {
                if UNSUPPORTED.contains(&k.as_str()) {
                    out.insert(format!("{ptr}/{k}: `{k}` present but not analysed"));
                }
                scan_unsupported(sub, &format!("{ptr}/{}", esc(k)), out);
            }
        }
        Value::Array(a) => {
            for (i, sub) in a.iter().enumerate() {
                scan_unsupported(sub, &format!("{ptr}/{i}"), out);
            }
        }
        _ => {}
    }
}

fn join_vals(v: &[&Value]) -> String {
    v.iter()
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// One side of a comparison: the schema's repo-relative path and how to read files on that side.
pub struct Side<'a> {
    pub path: &'a str,
    pub load: Loader<'a>,
}

pub fn compare(old: Side, new: Side, dir: Direction, display_path: &str) -> SchemaReport {
    let od = Docs::new(old.load);
    let nd = Docs::new(new.load);
    let finish = |changes: Vec<SchemaChange>, outcome: Sev, caveats: Vec<String>| SchemaReport {
        path: display_path.to_string(),
        direction: dir.as_str().to_string(),
        outcome: outcome.as_str().to_string(),
        changes,
        caveats,
        base: None,
    };
    let unknown = |msg: String| {
        finish(
            vec![SchemaChange {
                pointer: "".into(),
                kind: "unreadable_schema".into(),
                backward: "unknown".into(),
                forward: "unknown".into(),
                severity: "unknown".into(),
                message: msg,
            }],
            Sev::Unknown,
            vec![],
        )
    };
    let (oraw, nraw) = ((old.load)(old.path), (new.load)(new.path));
    match (&oraw, &nraw) {
        (None, None) => return unknown("schema exists on neither side".into()),
        (None, Some(_)) => {
            let mut r = finish(
                vec![SchemaChange {
                    pointer: "".into(),
                    kind: "schema_added".into(),
                    backward: "compatible".into(),
                    forward: "compatible".into(),
                    severity: "compatible".into(),
                    message: "new schema; nothing to compare against".into(),
                }],
                Sev::Compatible,
                vec![],
            );
            if nd.get(new.path).is_none() {
                r = unknown(format!("{} is not valid JSON", new.path));
            }
            return r;
        }
        (Some(_), None) => {
            return finish(
                vec![SchemaChange {
                    pointer: "".into(),
                    kind: "schema_removed".into(),
                    backward: "potentially_breaking".into(),
                    forward: "potentially_breaking".into(),
                    severity: "potentially_breaking".into(),
                    message:
                        "schema file removed; anything validating against it loses its contract"
                            .into(),
                }],
                Sev::Potential,
                vec![],
            )
        }
        _ => {}
    }
    let (Some(o), Some(n)) = (od.get(old.path), nd.get(new.path)) else {
        return unknown("one side is not valid JSON".into());
    };
    let mut d = Differ {
        old: &od,
        new: &nd,
        changes: vec![],
        caveats: BTreeSet::new(),
        active: HashSet::new(),
    };
    let (os, ns) = (
        o.get("$schema").and_then(Value::as_str),
        n.get("$schema").and_then(Value::as_str),
    );
    if os != ns {
        d.caveats.insert(format!(
            "$schema changed ({} -> {}); keyword semantics may differ between drafts",
            os.unwrap_or("none"),
            ns.unwrap_or("none")
        ));
    }
    scan_unsupported(&n, "", &mut d.caveats);
    d.diff_node("", old.path, &o, new.path, &n, 0);

    let mut worst = Sev::Compatible;
    let mut out = Vec::new();
    for r in d.changes {
        let sev = match dir {
            Direction::Backward => r.b,
            Direction::Forward => r.f,
            Direction::Full => r.b.max(r.f),
        };
        // A change that is only breaking in the *other* direction is not an outcome here.
        worst = worst.max(sev);
        out.push(SchemaChange {
            pointer: r.pointer,
            kind: r.kind.to_string(),
            backward: r.b.as_str().into(),
            forward: r.f.as_str().into(),
            severity: sev.as_str().into(),
            message: r.message,
        });
    }
    out.sort_by(|a, b| a.pointer.cmp(&b.pointer).then(a.kind.cmp(&b.kind)));
    finish(out, worst, d.caveats.into_iter().collect())
}

// ------------------------------------------------------------------ discovery

#[derive(Debug, Clone, Serialize)]
pub struct SchemaFile {
    pub path: String,
    pub draft: Option<String>,
    pub id: Option<String>,
    pub title: Option<String>,
    pub refs: usize,
    pub why: String,
}

const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "build",
    "Pods",
    "DerivedData",
    ".git",
    ".agensrc",
    ".gradle",
    ".build",
    "dist",
];

/// Does this JSON text look like a JSON Schema (and not, say, an OpenAPI document or package.json)?
pub fn looks_like_schema(path: &str, text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    classify(path, &v)
}

fn classify(path: &str, v: &Value) -> Option<String> {
    let m = v.as_object()?;
    if m.contains_key("openapi") || m.contains_key("swagger") {
        return None;
    }
    if let Some(s) = m.get("$schema").and_then(Value::as_str) {
        if s.contains("json-schema.org") {
            return Some("declares a json-schema.org $schema".into());
        }
    }
    let in_schema_dir = path.split('/').any(|c| c == "schema" || c == "schemas");
    let by_name = path.ends_with(".schema.json");
    let structural = [
        "type",
        "properties",
        "$defs",
        "definitions",
        "oneOf",
        "anyOf",
        "allOf",
        "$ref",
        "enum",
    ]
    .iter()
    .any(|k| m.contains_key(*k));
    if (by_name || in_schema_dir) && structural {
        return Some(if by_name {
            "named *.schema.json".into()
        } else {
            "in a schema(s) directory".into()
        });
    }
    None
}

/// Local file paths referenced by `$ref` in `text`, resolved relative to `schema_path`.
pub fn local_ref_paths(schema_path: &str, text: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return vec![];
    };
    let mut out = Vec::new();
    collect_ref_paths(schema_path, &v, &mut out);
    out.sort();
    out.dedup();
    out
}

fn collect_ref_paths(schema_path: &str, v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            if let Some(r) = m.get("$ref").and_then(Value::as_str) {
                let (file, _) = r.split_once('#').unwrap_or((r, ""));
                if !file.is_empty() && !file.contains("://") {
                    if let Some(p) = join_path_checked(schema_path, file) {
                        out.push(p);
                    }
                }
            }
            for child in m.values() {
                collect_ref_paths(schema_path, child, out);
            }
        }
        Value::Array(a) => {
            for child in a {
                collect_ref_paths(schema_path, child, out);
            }
        }
        _ => {}
    }
}

fn count_refs(v: &Value) -> usize {
    match v {
        Value::Object(m) => {
            usize::from(m.contains_key("$ref")) + m.values().map(count_refs).sum::<usize>()
        }
        Value::Array(a) => a.iter().map(count_refs).sum(),
        _ => 0,
    }
}

pub fn discover(repo: &Path) -> Vec<SchemaFile> {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(repo)
        .hidden(false)
        .filter_entry(|e| !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()))
        .build();
    for e in walker.flatten() {
        if !e.file_type().is_some_and(|t| t.is_file())
            || e.path().extension().and_then(|x| x.to_str()) != Some("json")
        {
            continue;
        }
        if e.metadata()
            .map(|m| m.len() > 5 * 1024 * 1024)
            .unwrap_or(true)
        {
            continue;
        }
        let rel = e
            .path()
            .strip_prefix(repo)
            .unwrap_or(e.path())
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if let Some(why) = classify(&rel, &v) {
            out.push(SchemaFile {
                path: rel,
                draft: v.get("$schema").and_then(Value::as_str).map(str::to_string),
                id: v
                    .get("$id")
                    .or_else(|| v.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                title: v.get("title").and_then(Value::as_str).map(str::to_string),
                refs: count_refs(&v),
                why,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

// ------------------------------------------------------------------ validation of a schema document

#[derive(Debug, Clone, Serialize)]
pub struct SchemaValidation {
    pub path: String,
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn validate_schema(path: &str, load: Loader) -> SchemaValidation {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let docs = Docs::new(load);
    match (load)(path) {
        None => errors.push(format!("{path}: file not found")),
        Some(t) => {
            match serde_json::from_str::<Value>(&t) {
                Err(e) => errors.push(format!("{path}: invalid JSON: {e}")),
                Ok(v) => {
                    if let Some(s) = v.get("$schema").and_then(Value::as_str) {
                        if !KNOWN_DRAFTS.iter().any(|d| s.contains(d)) {
                            warnings.push(format!("$schema `{s}` is not a recognised draft (04, 06, 07, 2019-09, 2020-12)"));
                        }
                    } else {
                        warnings.push(
                            "no $schema: the draft is assumed, keyword semantics may differ".into(),
                        );
                    }
                    let mut seen_unsupported = BTreeSet::new();
                    check_node(
                        &v,
                        "",
                        path,
                        &docs,
                        &mut errors,
                        &mut warnings,
                        &mut seen_unsupported,
                        0,
                    );
                    for k in seen_unsupported {
                        warnings.push(format!("keyword `{k}` is valid but not analysed by agensrc compatibility checks"));
                    }
                }
            }
        }
    }
    SchemaValidation {
        path: path.to_string(),
        valid: errors.is_empty(),
        errors,
        warnings,
    }
}

const TYPES: &[&str] = &[
    "null", "boolean", "object", "array", "number", "integer", "string",
];

#[allow(clippy::too_many_arguments)]
fn check_node(
    v: &Value,
    ptr: &str,
    doc: &str,
    docs: &Docs,
    errs: &mut Vec<String>,
    warns: &mut Vec<String>,
    unsupported: &mut BTreeSet<String>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let m = match v {
        Value::Bool(_) => return,
        Value::Object(m) => m,
        _ => {
            errs.push(format!("{ptr}: a schema must be an object or boolean"));
            return;
        }
    };
    if let Some(r) = m.get("$ref") {
        match r.as_str() {
            None => errs.push(format!("{ptr}/$ref: must be a string")),
            Some(rs) => {
                if let Err(e) = docs.resolve(doc, &serde_json::json!({ "$ref": rs })) {
                    if e.starts_with("remote") || e.starts_with("anchor") {
                        warns.push(format!("{ptr}/$ref: {e}"));
                    } else {
                        errs.push(format!("{ptr}/$ref: {e}"));
                    }
                }
            }
        }
    }
    if let Some(t) = m.get("type") {
        let names: Vec<&str> = match t {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        if names.is_empty() {
            errs.push(format!(
                "{ptr}/type: must be a type name or a non-empty array of names"
            ));
        }
        for n in names {
            if !TYPES.contains(&n) {
                errs.push(format!("{ptr}/type: unknown type `{n}`"));
            }
        }
    }
    if let Some(r) = m.get("required") {
        if !r.as_array().is_some_and(|a| a.iter().all(Value::is_string)) {
            errs.push(format!("{ptr}/required: must be an array of strings"));
        } else if let Some(props) = m.get("properties").and_then(Value::as_object) {
            for name in r.as_array().unwrap().iter().filter_map(Value::as_str) {
                if !props.contains_key(name)
                    && m.get("additionalProperties") == Some(&Value::Bool(false))
                {
                    errs.push(format!("{ptr}/required: `{name}` is required but not declared and additional properties are forbidden"));
                }
            }
        }
    }
    if let Some(e) = m.get("enum") {
        if !e.as_array().is_some_and(|a| !a.is_empty()) {
            errs.push(format!("{ptr}/enum: must be a non-empty array"));
        }
    }
    for kw in [
        "minimum",
        "maximum",
        "multipleOf",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
        "minProperties",
        "maxProperties",
    ] {
        if let Some(x) = m.get(kw) {
            if !x.is_number() {
                errs.push(format!("{ptr}/{kw}: must be a number"));
            }
        }
    }
    if let (Some(a), Some(b)) = (
        m.get("minimum").and_then(Value::as_f64),
        m.get("maximum").and_then(Value::as_f64),
    ) {
        if a > b {
            errs.push(format!("{ptr}: minimum {a} is greater than maximum {b}"));
        }
    }
    if let Some(p) = m.get("pattern").and_then(Value::as_str) {
        if Regex::new(p).is_err() {
            warns.push(format!("{ptr}/pattern: `{p}` does not compile as a Rust regex (may still be valid ECMA-262)"));
        }
    }
    for kw in UNSUPPORTED {
        if m.contains_key(*kw) {
            unsupported.insert((*kw).to_string());
        }
    }
    if let Some(p) = m.get("properties") {
        match p.as_object() {
            None => errs.push(format!("{ptr}/properties: must be an object")),
            Some(o) => {
                for (k, sub) in o {
                    check_node(
                        sub,
                        &format!("{ptr}/properties/{}", esc(k)),
                        doc,
                        docs,
                        errs,
                        warns,
                        unsupported,
                        depth + 1,
                    );
                }
            }
        }
    }
    for kw in ["$defs", "definitions"] {
        if let Some(o) = m.get(kw).and_then(Value::as_object) {
            for (k, sub) in o {
                check_node(
                    sub,
                    &format!("{ptr}/{kw}/{}", esc(k)),
                    doc,
                    docs,
                    errs,
                    warns,
                    unsupported,
                    depth + 1,
                );
            }
        }
    }
    for kw in [
        "items",
        "additionalProperties",
        "not",
        "if",
        "then",
        "else",
        "contains",
    ] {
        if let Some(sub) = m.get(kw) {
            if let Value::Array(a) = sub {
                for (i, s) in a.iter().enumerate() {
                    check_node(
                        s,
                        &format!("{ptr}/{kw}/{i}"),
                        doc,
                        docs,
                        errs,
                        warns,
                        unsupported,
                        depth + 1,
                    );
                }
            } else {
                check_node(
                    sub,
                    &format!("{ptr}/{kw}"),
                    doc,
                    docs,
                    errs,
                    warns,
                    unsupported,
                    depth + 1,
                );
            }
        }
    }
    for kw in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(sub) = m.get(kw) {
            match sub.as_array() {
                Some(a) if !a.is_empty() => {
                    for (i, s) in a.iter().enumerate() {
                        check_node(
                            s,
                            &format!("{ptr}/{kw}/{i}"),
                            doc,
                            docs,
                            errs,
                            warns,
                            unsupported,
                            depth + 1,
                        );
                    }
                }
                _ => errs.push(format!("{ptr}/{kw}: must be a non-empty array")),
            }
        }
    }
}

// ------------------------------------------------------------------ validation of an instance

#[derive(Debug, Clone, Serialize)]
pub struct InstanceError {
    pub pointer: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstanceReport {
    pub schema: String,
    pub valid: bool,
    pub errors: Vec<InstanceError>,
    /// False when keywords were skipped: `valid: true` then only means "no violation of the analysed keywords".
    pub complete: bool,
    pub skipped: Vec<String>,
}

struct Inst<'a> {
    docs: &'a Docs<'a>,
    errors: Vec<InstanceError>,
    skipped: BTreeSet<String>,
}

pub fn validate_instance(schema_path: &str, load: Loader, instance: &Value) -> InstanceReport {
    let docs = Docs::new(load);
    let Some(root) = docs.get(schema_path) else {
        return InstanceReport {
            schema: schema_path.into(),
            valid: false,
            errors: vec![InstanceError {
                pointer: "".into(),
                message: format!("cannot read schema {schema_path}"),
            }],
            complete: false,
            skipped: vec![],
        };
    };
    let mut i = Inst {
        docs: &docs,
        errors: vec![],
        skipped: BTreeSet::new(),
    };
    i.check(&root, schema_path, instance, "", 0);
    InstanceReport {
        schema: schema_path.into(),
        valid: i.errors.is_empty(),
        errors: i.errors,
        complete: i.skipped.is_empty(),
        skipped: i.skipped.into_iter().collect(),
    }
}

fn json_type_matches(t: &str, v: &Value) -> bool {
    match t {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "number" => v.is_number(),
        "integer" => v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0),
        _ => false,
    }
}

impl<'a> Inst<'a> {
    fn err(&mut self, p: &str, m: String) {
        self.errors.push(InstanceError {
            pointer: p.to_string(),
            message: m,
        });
    }

    fn sub_ok(&mut self, schema: &Value, doc: &str, inst: &Value, depth: usize) -> bool {
        let mut sub = Inst {
            docs: self.docs,
            errors: vec![],
            skipped: BTreeSet::new(),
        };
        sub.check(schema, doc, inst, "", depth + 1);
        self.skipped.extend(sub.skipped);
        sub.errors.is_empty()
    }

    fn check(&mut self, schema: &Value, doc: &str, inst: &Value, p: &str, depth: usize) {
        if depth > 200 {
            self.skipped.insert("recursion depth exceeded".into());
            return;
        }
        let (doc, schema) = match self.docs.resolve(doc, schema) {
            Ok(x) => x,
            Err(e) => {
                self.skipped.insert(e);
                return;
            }
        };
        let m = match &schema {
            Value::Bool(true) => return,
            Value::Bool(false) => {
                return self.err(p, "no value is allowed here (schema is false)".into())
            }
            Value::Object(m) => m,
            _ => return,
        };
        if let Some(t) = type_set(m.get("type")) {
            if !t.iter().any(|x| json_type_matches(x, inst)) {
                self.err(p, format!("expected type {t:?}"));
                return;
            }
        }
        if let Some(e) = m.get("enum").and_then(Value::as_array) {
            if !e.contains(inst) {
                self.err(
                    p,
                    format!("{inst} is not one of {}", Value::Array(e.clone())),
                );
            }
        }
        if let Some(c) = m.get("const") {
            if c != inst {
                self.err(p, format!("expected constant {c}"));
            }
        }
        if let Some(x) = inst.as_f64().filter(|_| inst.is_number()) {
            for (kw, ok) in [
                (
                    "minimum",
                    m.get("minimum").and_then(Value::as_f64).map(|l| x >= l),
                ),
                (
                    "maximum",
                    m.get("maximum").and_then(Value::as_f64).map(|l| x <= l),
                ),
                (
                    "exclusiveMinimum",
                    m.get("exclusiveMinimum")
                        .and_then(Value::as_f64)
                        .map(|l| x > l),
                ),
                (
                    "exclusiveMaximum",
                    m.get("exclusiveMaximum")
                        .and_then(Value::as_f64)
                        .map(|l| x < l),
                ),
                (
                    "multipleOf",
                    m.get("multipleOf")
                        .and_then(Value::as_f64)
                        .filter(|d| *d != 0.0)
                        .map(|d| ((x / d) - (x / d).round()).abs() < 1e-9),
                ),
            ] {
                if ok == Some(false) {
                    self.err(p, format!("{x} violates {kw}"));
                }
            }
        }
        if let Some(s) = inst.as_str() {
            let len = s.chars().count() as f64;
            if m.get("minLength")
                .and_then(Value::as_f64)
                .is_some_and(|l| len < l)
            {
                self.err(p, "string shorter than minLength".into());
            }
            if m.get("maxLength")
                .and_then(Value::as_f64)
                .is_some_and(|l| len > l)
            {
                self.err(p, "string longer than maxLength".into());
            }
            if let Some(pat) = m.get("pattern").and_then(Value::as_str) {
                match Regex::new(pat) {
                    Ok(re) if !re.is_match(s) => {
                        self.err(p, format!("does not match pattern {pat}"))
                    }
                    Ok(_) => {}
                    Err(_) => {
                        self.skipped
                            .insert(format!("pattern `{pat}` (not a valid Rust regex)"));
                    }
                }
            }
            if m.contains_key("format") {
                self.skipped
                    .insert("format (annotation only; not asserted)".into());
            }
        }
        if let Some(a) = inst.as_array() {
            if m.get("minItems")
                .and_then(Value::as_f64)
                .is_some_and(|l| (a.len() as f64) < l)
            {
                self.err(p, "fewer items than minItems".into());
            }
            if m.get("maxItems")
                .and_then(Value::as_f64)
                .is_some_and(|l| (a.len() as f64) > l)
            {
                self.err(p, "more items than maxItems".into());
            }
            if m.get("uniqueItems") == Some(&Value::Bool(true)) {
                for i in 0..a.len() {
                    if a[..i].contains(&a[i]) {
                        self.err(&format!("{p}/{i}"), "duplicate item (uniqueItems)".into());
                    }
                }
            }
            let prefix = m.get("prefixItems").and_then(Value::as_array);
            let tuple = m.get("items").and_then(Value::as_array);
            let positional = prefix.or(tuple);
            let n_pos = positional.map(Vec::len).unwrap_or(0);
            if let Some(ps) = positional {
                for (i, item) in a.iter().enumerate().take(ps.len()) {
                    self.check(&ps[i], &doc, item, &format!("{p}/{i}"), depth + 1);
                }
            }
            if let Some(items) = m.get("items").filter(|v| !v.is_array()) {
                for (i, item) in a.iter().enumerate().skip(n_pos) {
                    self.check(items, &doc, item, &format!("{p}/{i}"), depth + 1);
                }
            }
        }
        if let Some(o) = inst.as_object() {
            if m.get("minProperties")
                .and_then(Value::as_f64)
                .is_some_and(|l| (o.len() as f64) < l)
            {
                self.err(p, "fewer properties than minProperties".into());
            }
            if m.get("maxProperties")
                .and_then(Value::as_f64)
                .is_some_and(|l| (o.len() as f64) > l)
            {
                self.err(p, "more properties than maxProperties".into());
            }
            for r in str_list(m.get("required")) {
                if !o.contains_key(&r) {
                    self.err(p, format!("missing required property `{r}`"));
                }
            }
            let empty = Map::new();
            let props = m
                .get("properties")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            for (k, val) in o {
                let kp = format!("{p}/{}", esc(k));
                if let Some(s) = props.get(k) {
                    self.check(s, &doc, val, &kp, depth + 1);
                } else {
                    match m.get("additionalProperties") {
                        Some(Value::Bool(false)) => {
                            self.err(&kp, format!("additional property `{k}` is not allowed"))
                        }
                        Some(s @ Value::Object(_)) => self.check(s, &doc, val, &kp, depth + 1),
                        _ => {}
                    }
                }
            }
        }
        if let Some(all) = m.get("allOf").and_then(Value::as_array) {
            for s in all {
                self.check(s, &doc, inst, p, depth + 1);
            }
        }
        if let Some(any) = m.get("anyOf").and_then(Value::as_array) {
            if !any.iter().any(|s| self.sub_ok(s, &doc, inst, depth)) {
                self.err(p, "does not match any schema in anyOf".into());
            }
        }
        if let Some(one) = m.get("oneOf").and_then(Value::as_array) {
            let n = one
                .iter()
                .filter(|s| self.sub_ok(s, &doc, inst, depth))
                .count();
            if n != 1 {
                self.err(
                    p,
                    format!("matches {n} schemas in oneOf (exactly one required)"),
                );
            }
        }
        for kw in UNSUPPORTED {
            if m.contains_key(*kw) {
                self.skipped.insert(format!("keyword `{kw}`"));
            }
        }
    }
}

// ------------------------------------------------------------------ impact

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub file: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PropertyImpact {
    pub property: String,
    pub severity: String,
    pub hits: Vec<Hit>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImpactReport {
    pub schema: String,
    pub outcome: String,
    /// Files that mention the schema file by name or `$id`.
    pub references: Vec<Hit>,
    /// Source files mentioning a changed property name. Textual matches only.
    pub property_impact: Vec<PropertyImpact>,
    pub caveats: Vec<String>,
}

const CODE_EXT: &[&str] = &[
    "swift", "kt", "kts", "java", "ts", "tsx", "js", "jsx", "rs", "py", "go", "m", "h", "dart",
    "yaml", "yml", "gradle",
];

fn property_name(pointer: &str) -> Option<String> {
    let segs: Vec<&str> = pointer.split('/').collect();
    let i = segs.iter().rposition(|s| *s == "properties")?;
    segs.get(i + 1)
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
}

pub fn impact(
    repo: &Path,
    schema_path: &str,
    report: &SchemaReport,
    schema_text: Option<&str>,
) -> ImpactReport {
    let mut caveats = vec![
        "impact is textual: it finds files that mention the schema or a changed property name, not typed usages".to_string(),
    ];
    let base = schema_path
        .rsplit('/')
        .next()
        .unwrap_or(schema_path)
        .to_string();
    let id = schema_text
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|v| v.get("$id").and_then(Value::as_str).map(str::to_string));
    let mut names: BTreeMap<String, Sev> = BTreeMap::new();
    for c in &report.changes {
        if c.severity == "compatible" {
            continue;
        }
        if let Some(n) = property_name(&c.pointer) {
            let sev = match c.severity.as_str() {
                "breaking" => Sev::Breaking,
                "potentially_breaking" => Sev::Potential,
                "unsupported" => Sev::Unsupported,
                _ => Sev::Unknown,
            };
            let e = names.entry(n).or_insert(Sev::Compatible);
            *e = (*e).max(sev);
        }
    }
    for n in names.keys() {
        if n.len() < 3 {
            caveats.push(format!(
                "property `{n}` is too short to search for reliably and was skipped"
            ));
        }
    }
    let mut references = Vec::new();
    let mut prop_hits: BTreeMap<String, Vec<Hit>> = BTreeMap::new();
    let res: Vec<(String, Regex)> = names
        .keys()
        .filter(|n| n.len() >= 3)
        .filter_map(|n| {
            Regex::new(&format!(r"\b{}\b", regex::escape(n)))
                .ok()
                .map(|r| (n.clone(), r))
        })
        .collect();
    let walker = ignore::WalkBuilder::new(repo)
        .hidden(false)
        .filter_entry(|e| !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()))
        .build();
    for e in walker.flatten() {
        if !e.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = e
            .path()
            .strip_prefix(repo)
            .unwrap_or(e.path())
            .to_string_lossy()
            .replace('\\', "/");
        if rel == schema_path {
            continue;
        }
        let ext = e.path().extension().and_then(|x| x.to_str()).unwrap_or("");
        let is_code = CODE_EXT.contains(&ext);
        if !is_code && ext != "json" && ext != "md" && ext != "toml" {
            continue;
        }
        if e.metadata().map(|m| m.len() > 1024 * 1024).unwrap_or(true) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            if references.len() < 100
                && (line.contains(&base) || id.as_deref().is_some_and(|d| line.contains(d)))
            {
                references.push(Hit {
                    file: rel.clone(),
                    line: i + 1,
                    text: line.trim().chars().take(160).collect(),
                });
            }
            if is_code {
                for (n, re) in &res {
                    let hits = prop_hits.entry(n.clone()).or_default();
                    if hits.len() < 20 && re.is_match(line) {
                        hits.push(Hit {
                            file: rel.clone(),
                            line: i + 1,
                            text: line.trim().chars().take(160).collect(),
                        });
                    }
                }
            }
        }
    }
    let property_impact = names
        .iter()
        .map(|(n, s)| PropertyImpact {
            property: n.clone(),
            severity: s.as_str().into(),
            hits: prop_hits.remove(n).unwrap_or_default(),
        })
        .collect();
    ImpactReport {
        schema: schema_path.into(),
        outcome: report.outcome.clone(),
        references,
        property_impact,
        caveats,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    fn files(pairs: &[(&str, Value)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |p: &str| m.get(p).cloned()
    }

    fn cmp(old: Value, new: Value, dir: Direction) -> SchemaReport {
        let o = files(&[("s.json", old)]);
        let n = files(&[("s.json", new)]);
        compare(
            Side {
                path: "s.json",
                load: &o,
            },
            Side {
                path: "s.json",
                load: &n,
            },
            dir,
            "s.json",
        )
    }

    fn outcome(old: Value, new: Value, dir: Direction) -> String {
        cmp(old, new, dir).outcome
    }

    fn base() -> Value {
        json!({
            "type": "object",
            "required": ["id"],
            "properties": {"id": {"type": "string"}, "age": {"type": "integer", "minimum": 0}}
        })
    }

    #[test]
    fn identical_is_compatible() {
        assert_eq!(outcome(base(), base(), Direction::Full), "compatible");
    }

    #[test]
    fn optional_property_added_is_compatible_both_ways() {
        let mut n = base();
        n["properties"]["nick"] = json!({"type": "string"});
        assert_eq!(outcome(base(), n, Direction::Full), "compatible");
    }

    #[test]
    fn required_added_breaks_backward_only() {
        let mut n = base();
        n["required"] = json!(["id", "age"]);
        assert_eq!(outcome(base(), n.clone(), Direction::Backward), "breaking");
        assert_eq!(outcome(base(), n.clone(), Direction::Forward), "compatible");
        assert_eq!(outcome(base(), n, Direction::Full), "breaking");
    }

    #[test]
    fn required_removed_breaks_forward_only() {
        let mut n = base();
        n["required"] = json!([]);
        assert_eq!(
            outcome(base(), n.clone(), Direction::Backward),
            "compatible"
        );
        assert_eq!(outcome(base(), n, Direction::Forward), "breaking");
    }

    #[test]
    fn enum_value_added_breaks_old_readers() {
        let o = json!({"type": "string", "enum": ["a", "b"]});
        let n = json!({"type": "string", "enum": ["a", "b", "c"]});
        assert_eq!(
            outcome(o.clone(), n.clone(), Direction::Backward),
            "compatible"
        );
        assert_eq!(outcome(o, n, Direction::Forward), "breaking");
    }

    #[test]
    fn enum_value_removed_breaks_old_data() {
        let o = json!({"enum": ["a", "b"]});
        let n = json!({"enum": ["a"]});
        assert_eq!(
            outcome(o.clone(), n.clone(), Direction::Backward),
            "breaking"
        );
        assert_eq!(outcome(o, n, Direction::Forward), "compatible");
    }

    #[test]
    fn type_change_breaks_both_and_integer_to_number_widens() {
        assert_eq!(
            outcome(
                json!({"type": "string"}),
                json!({"type": "integer"}),
                Direction::Backward
            ),
            "breaking"
        );
        assert_eq!(
            outcome(
                json!({"type": "string"}),
                json!({"type": "integer"}),
                Direction::Forward
            ),
            "breaking"
        );
        assert_eq!(
            outcome(
                json!({"type": "integer"}),
                json!({"type": "number"}),
                Direction::Backward
            ),
            "compatible"
        );
        assert_eq!(
            outcome(
                json!({"type": "integer"}),
                json!({"type": "number"}),
                Direction::Forward
            ),
            "breaking"
        );
    }

    #[test]
    fn bound_tightening_and_loosening() {
        let o = json!({"type": "integer", "minimum": 0, "maximum": 10});
        assert_eq!(
            outcome(
                o.clone(),
                json!({"type": "integer", "minimum": 5, "maximum": 10}),
                Direction::Backward
            ),
            "breaking"
        );
        assert_eq!(
            outcome(
                o.clone(),
                json!({"type": "integer", "minimum": 0, "maximum": 20}),
                Direction::Backward
            ),
            "compatible"
        );
        assert_eq!(
            outcome(
                o,
                json!({"type": "integer", "minimum": 0, "maximum": 20}),
                Direction::Forward
            ),
            "breaking"
        );
    }

    #[test]
    fn property_removed_is_potentially_breaking_when_open_and_breaking_when_closed() {
        let mut n = base();
        n["properties"].as_object_mut().unwrap().remove("age");
        assert_eq!(
            outcome(base(), n.clone(), Direction::Backward),
            "potentially_breaking"
        );
        assert_eq!(outcome(base(), n.clone(), Direction::Forward), "compatible");
        let mut closed = n;
        closed["additionalProperties"] = json!(false);
        assert_eq!(outcome(base(), closed, Direction::Backward), "breaking");
    }

    #[test]
    fn property_added_to_closed_object_breaks_old_readers() {
        let mut o = base();
        o["additionalProperties"] = json!(false);
        let mut n = o.clone();
        n["properties"]["nick"] = json!({"type": "string"});
        assert_eq!(
            outcome(o.clone(), n.clone(), Direction::Backward),
            "compatible"
        );
        assert_eq!(outcome(o, n, Direction::Forward), "breaking");
    }

    #[test]
    fn nested_property_change_has_a_pointer() {
        let o = json!({"type":"object","properties":{"a":{"type":"object","properties":{"b":{"type":"string"}}}}});
        let n = json!({"type":"object","properties":{"a":{"type":"object","properties":{"b":{"type":"number"}}}}});
        let r = cmp(o, n, Direction::Full);
        assert_eq!(r.outcome, "breaking");
        assert!(
            r.changes
                .iter()
                .any(|c| c.pointer == "/properties/a/properties/b/type"),
            "{:?}",
            r.changes
        );
    }

    #[test]
    fn local_refs_are_followed_on_both_sides() {
        let o = json!({"$defs": {"U": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}},
                       "type": "object", "properties": {"user": {"$ref": "#/$defs/U"}}});
        let mut n = o.clone();
        n["$defs"]["U"]["properties"]["id"] = json!({"type": "integer"});
        let r = cmp(o, n, Direction::Full);
        assert_eq!(r.outcome, "breaking");
        assert!(r
            .changes
            .iter()
            .any(|c| c.pointer.contains("/properties/user/properties/id/type")));
    }

    #[test]
    fn relative_file_refs_are_followed() {
        let o = files(&[
            (
                "api/s.json",
                json!({"properties": {"u": {"$ref": "types/u.json"}}}),
            ),
            ("api/types/u.json", json!({"type": "string"})),
        ]);
        let n = files(&[
            (
                "api/s.json",
                json!({"properties": {"u": {"$ref": "types/u.json"}}}),
            ),
            ("api/types/u.json", json!({"type": "integer"})),
        ]);
        let r = compare(
            Side {
                path: "api/s.json",
                load: &o,
            },
            Side {
                path: "api/s.json",
                load: &n,
            },
            Direction::Full,
            "api/s.json",
        );
        assert_eq!(r.outcome, "breaking");
    }

    #[test]
    fn remote_ref_is_unknown_not_compatible() {
        let o = json!({"properties": {"u": {"$ref": "https://example.com/u.json"}}});
        let n = json!({"properties": {"u": {"$ref": "https://example.com/u.json"}, "x": {"type": "string"}}});
        assert_eq!(outcome(o, n, Direction::Full), "unknown");
    }

    #[test]
    fn unresolvable_local_ref_is_unknown() {
        let o = json!({"properties": {"u": {"$ref": "#/$defs/Gone"}}});
        let n = json!({"properties": {"u": {"$ref": "#/$defs/Gone"}, "x": {"type": "string"}}});
        let r = cmp(o, n, Direction::Full);
        assert_eq!(r.outcome, "unknown");
    }

    #[test]
    fn recursive_schema_terminates() {
        let o = json!({"$defs": {"N": {"type": "object", "properties": {"next": {"$ref": "#/$defs/N"}, "v": {"type": "string"}}}}, "$ref": "#/$defs/N"});
        let mut n = o.clone();
        n["$defs"]["N"]["properties"]["v"] = json!({"type": "integer"});
        assert_eq!(outcome(o, n, Direction::Full), "breaking");
    }

    #[test]
    fn unsupported_keyword_change_is_unsupported_and_presence_is_a_caveat() {
        let o = json!({"type": "string", "not": {"const": "x"}});
        let n = json!({"type": "string", "not": {"const": "y"}});
        assert_eq!(outcome(o.clone(), n, Direction::Full), "unsupported");
        let same = cmp(o.clone(), o, Direction::Full);
        assert_eq!(same.outcome, "compatible");
        assert!(same.caveats.iter().any(|c| c.contains("not")));
    }

    #[test]
    fn breaking_beats_unsupported() {
        let o = json!({"type": "string", "not": {"const": "x"}});
        let n = json!({"type": "integer", "not": {"const": "y"}});
        assert_eq!(outcome(o, n, Direction::Full), "breaking");
    }

    #[test]
    fn one_of_branch_matching_uses_ref_identity() {
        let o = json!({"oneOf": [{"$ref": "#/$defs/A"}, {"$ref": "#/$defs/B"}],
                       "$defs": {"A": {"type": "string"}, "B": {"type": "integer"}}});
        // reorder: not a change
        let n = json!({"oneOf": [{"$ref": "#/$defs/B"}, {"$ref": "#/$defs/A"}],
                       "$defs": {"A": {"type": "string"}, "B": {"type": "integer"}}});
        assert_eq!(outcome(o.clone(), n, Direction::Full), "compatible");
        // a new alternative breaks old readers
        let n2 = json!({"oneOf": [{"$ref": "#/$defs/A"}, {"$ref": "#/$defs/B"}, {"type": "boolean", "title": "C"}],
                        "$defs": {"A": {"type": "string"}, "B": {"type": "integer"}}});
        assert_eq!(outcome(o, n2, Direction::Forward), "breaking");
    }

    #[test]
    fn schema_added_removed_and_invalid() {
        let none = files(&[]);
        let some = files(&[("s.json", base())]);
        let added = compare(
            Side {
                path: "s.json",
                load: &none,
            },
            Side {
                path: "s.json",
                load: &some,
            },
            Direction::Full,
            "s.json",
        );
        assert_eq!(added.outcome, "compatible");
        let removed = compare(
            Side {
                path: "s.json",
                load: &some,
            },
            Side {
                path: "s.json",
                load: &none,
            },
            Direction::Full,
            "s.json",
        );
        assert_eq!(removed.outcome, "potentially_breaking");
        let bad = |_: &str| Some("{not json".to_string());
        let r = compare(
            Side {
                path: "s.json",
                load: &some,
            },
            Side {
                path: "s.json",
                load: &bad,
            },
            Direction::Full,
            "s.json",
        );
        assert_eq!(r.outcome, "unknown");
    }

    #[test]
    fn default_change_is_potentially_breaking() {
        let o = json!({"type": "integer", "default": 1});
        let n = json!({"type": "integer", "default": 2});
        assert_eq!(outcome(o, n, Direction::Full), "potentially_breaking");
    }

    #[test]
    fn classification_of_files() {
        assert!(looks_like_schema("a/user.schema.json", r#"{"type":"object"}"#).is_some());
        assert!(looks_like_schema(
            "x.json",
            r#"{"$schema":"https://json-schema.org/draft-07/schema#"}"#
        )
        .is_some());
        assert!(looks_like_schema("schemas/a.json", r#"{"properties":{}}"#).is_some());
        assert!(looks_like_schema("package.json", r#"{"name":"x","version":"1"}"#).is_none());
        assert!(
            looks_like_schema("api/openapi.json", r#"{"openapi":"3.0.0","type":"x"}"#).is_none()
        );
        assert!(looks_like_schema("data/list.json", r#"{"type":"object"}"#).is_none());
    }

    #[test]
    fn schema_validation_reports_structural_problems() {
        let l = files(&[(
            "s.json",
            json!({
                "$schema": "http://json-schema.org/draft-07/schema#",
                "type": "objekt",
                "properties": {"a": {"$ref": "#/$defs/missing"}, "n": {"minimum": 5, "maximum": 1}},
                "required": "a"
            }),
        )]);
        let v = validate_schema("s.json", &l);
        assert!(!v.valid);
        let all = v.errors.join("\n");
        assert!(all.contains("unknown type `objekt`"), "{all}");
        assert!(all.contains("does not resolve"), "{all}");
        assert!(all.contains("minimum 5 is greater than maximum 1"), "{all}");
        assert!(all.contains("required: must be an array"), "{all}");
        let ok = validate_schema("s.json", &files(&[("s.json", base())]));
        assert!(ok.valid, "{:?}", ok.errors);
        assert!(!ok.warnings.is_empty(), "missing $schema must warn");
        assert!(!validate_schema("missing.json", &files(&[])).valid);
        let bad = |_: &str| Some("{oops".to_string());
        assert!(!validate_schema("s.json", &bad).valid);
    }

    #[test]
    fn instance_validation() {
        let l = files(&[(
            "s.json",
            json!({
                "type": "object", "required": ["id"], "additionalProperties": false,
                "properties": {
                    "id": {"type": "string", "minLength": 2, "pattern": "^u"},
                    "age": {"type": "integer", "minimum": 0},
                    "tags": {"type": "array", "items": {"enum": ["a", "b"]}, "uniqueItems": true},
                    "kind": {"oneOf": [{"const": 1}, {"const": 2}]}
                }
            }),
        )]);
        let ok = validate_instance(
            "s.json",
            &l,
            &json!({"id": "u1", "age": 3, "tags": ["a"], "kind": 1}),
        );
        assert!(ok.valid, "{:?}", ok.errors);
        assert!(ok.complete);
        let bad = validate_instance(
            "s.json",
            &l,
            &json!({"id": "x", "age": -1, "tags": ["a", "a", "z"], "extra": 1, "kind": 3}),
        );
        assert!(!bad.valid);
        let msgs: Vec<String> = bad
            .errors
            .iter()
            .map(|e| format!("{} {}", e.pointer, e.message))
            .collect();
        let all = msgs.join("\n");
        for needle in [
            "/id string shorter than minLength",
            "/id does not match pattern",
            "/age -1 violates minimum",
            "/tags/1 duplicate",
            "/tags/2 \"z\" is not one of",
            "/extra additional property",
            "/kind matches 0 schemas in oneOf",
        ] {
            assert!(all.contains(needle), "missing `{needle}` in:\n{all}");
        }
        let missing = validate_instance("s.json", &l, &json!({}));
        assert!(missing
            .errors
            .iter()
            .any(|e| e.message.contains("missing required property `id`")));
    }

    #[test]
    fn instance_validation_never_claims_completeness_when_it_skipped_keywords() {
        let l = files(&[(
            "s.json",
            json!({"type": "string", "format": "email", "not": {"const": "x"}}),
        )]);
        let r = validate_instance("s.json", &l, &json!("anything"));
        assert!(r.valid);
        assert!(!r.complete);
        assert!(r.skipped.iter().any(|s| s.contains("not")));
        assert!(r.skipped.iter().any(|s| s.contains("format")));
    }

    #[test]
    fn instance_validation_with_recursive_ref_terminates() {
        let l = files(&[(
            "s.json",
            json!({"$defs": {"T": {"type": "object", "properties": {"c": {"$ref": "#/$defs/T"}}}}, "$ref": "#/$defs/T"}),
        )]);
        let r = validate_instance("s.json", &l, &json!({"c": {"c": {"c": {}}}}));
        assert!(r.valid);
        let r = validate_instance("s.json", &l, &json!({"c": {"c": 5}}));
        assert!(!r.valid);
    }

    #[test]
    fn join_path_normalizes() {
        assert_eq!(
            join_path_checked("a/b/s.json", "../c/x.json").as_deref(),
            Some("a/c/x.json")
        );
        assert_eq!(join_path_checked("s.json", "x.json").as_deref(), Some("x.json"));
        assert_eq!(
            join_path_checked("a/s.json", "./x.json").as_deref(),
            Some("a/x.json")
        );
        assert!(join_path_checked("s.json", "../outside.json").is_none());
        assert!(join_path_checked("a/s.json", "/tmp/x.json").is_none());
    }

    #[test]
    fn identical_circular_refs_are_compatible() {
        let s = json!({
            "$defs": {"A": {"$ref": "#/$defs/B"}, "B": {"$ref": "#/$defs/A"}},
            "$ref": "#/$defs/A"
        });
        assert_eq!(outcome(s.clone(), s, Direction::Full), "compatible");
    }

    #[test]
    fn property_name_from_pointer() {
        assert_eq!(
            property_name("/properties/a/properties/b/type").as_deref(),
            Some("b")
        );
        assert_eq!(property_name("/required/id"), None);
    }
}
