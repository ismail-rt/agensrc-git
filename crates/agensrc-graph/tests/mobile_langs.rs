//! Fixture-based tests for Swift and Kotlin extraction, API diffing, and graph integration.
//! Everything here is syntax-level; no Xcode, Android Studio, or compiler is involved.

use agensrc_core::{ApiChange, Entity, EntityKind, Store};
use agensrc_graph::{
    ask_callers, ask_importers, ask_imports, ask_search, diff_api, diff_signatures,
    extract_file_diag, language_for, GraphIndexer,
};
use std::fs;
use std::process::Command;

const SW1: &str = include_str!("../fixtures/swift/api_v1.swift");
const SW2: &str = include_str!("../fixtures/swift/api_v2.swift");
const KT1: &str = include_str!("../fixtures/kotlin/api_v1.kt");
const KT2: &str = include_str!("../fixtures/kotlin/api_v2.kt");

const SW_PATH: &str = "Sources/App/Api.swift";
const KT_PATH: &str = "app/src/main/kotlin/Api.kt";

fn ents(path: &str, src: &str) -> Vec<Entity> {
    extract_file_diag(path, language_for(path).unwrap(), src).0
}

fn find<'a>(es: &'a [Entity], q: &str, kind: EntityKind) -> &'a Entity {
    es.iter()
        .find(|e| e.qualified_name == q && e.kind == kind)
        .unwrap_or_else(|| panic!("no {kind:?} {q}"))
}

fn has(changes: &[ApiChange], kind: &str, symbol: &str) -> bool {
    changes.iter().any(|c| c.kind == kind && c.symbol == symbol)
}

// ---- language detection -------------------------------------------------------------------

#[test]
fn language_detection() {
    assert_eq!(language_for("A.swift"), Some("swift"));
    assert_eq!(language_for("A.kt"), Some("kotlin"));
    assert_eq!(language_for("build.gradle.kts"), Some("kotlin"));
    assert_eq!(language_for("a.rs"), Some("rust"));
    assert_eq!(language_for("a.unknown"), None);
}

// ---- Swift extraction ---------------------------------------------------------------------

#[test]
fn swift_declaration_kinds_and_facts() {
    let es = ents(SW_PATH, SW1);
    assert_eq!(
        find(&es, "Greeter", EntityKind::Protocol)
            .facts
            .as_ref()
            .unwrap()
            .inherits,
        ["AnyObject"]
    );
    let svc = find(&es, "Service", EntityKind::Class);
    let f = svc.facts.as_ref().unwrap();
    assert_eq!(f.effective_access, "public");
    assert_eq!(f.inherits, ["Greeter", "Equatable"]);
    assert!(f.tags.contains(&"main_actor".to_string()));
    assert!(f.generics.as_deref().unwrap().contains("Codable"));
    assert_eq!(f.confidence, "syntax");
    find(&es, "Point", EntityKind::Struct);
    find(&es, "Kind", EntityKind::Enum);
    find(&es, "Counter", EntityKind::Actor);
    find(&es, "Handler", EntityKind::Alias);
    find(&es, "Service", EntityKind::Extension);
    find(&es, "Service.id", EntityKind::Property);
    find(&es, "Service.init", EntityKind::Initializer);
    find(&es, "Kind.a", EntityKind::Property);
}

#[test]
fn swift_function_facts() {
    let es = ents(SW_PATH, SW1);
    let fetch = find(&es, "Service.fetch", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert_eq!(fetch.params.len(), 2);
    assert_eq!(fetch.params[0].name, "user");
    assert_eq!(fetch.params[1].default.as_deref(), Some("10"));
    assert_eq!(fetch.return_type.as_deref(), Some("[String]"));
    let save = find(&es, "Service.save", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert_eq!(save.params[0].label.as_deref(), Some("_"));
    assert!(save.throws && !save.is_async);
    let greet = find(&es, "Greeter.greet", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert!(greet.throws && greet.is_async);
    assert_eq!(
        greet.effective_access, "public",
        "protocol members inherit protocol access"
    );
    let hidden = find(&es, "Service.hidden", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert_eq!(hidden.effective_access, "private");
}

#[test]
fn swift_swiftui_wrappers_and_conditional_compilation() {
    let es = ents(SW_PATH, SW1);
    let view = find(&es, "ContentView", EntityKind::Struct)
        .facts
        .as_ref()
        .unwrap();
    assert!(view.tags.contains(&"swiftui_view".to_string()));
    assert_eq!(view.effective_access, "internal");
    let body = find(&es, "ContentView.body", EntityKind::Property)
        .facts
        .as_ref()
        .unwrap();
    assert!(body.tags.contains(&"swiftui_body".to_string()));
    let count = find(&es, "Service.count", EntityKind::Property)
        .facts
        .as_ref()
        .unwrap();
    assert!(count.tags.contains(&"property_wrapper".to_string()));
    let ios = find(&es, "iosOnly", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert!(ios.conditional, "declaration inside #if must be flagged");
    assert!(
        !find(&es, "removedLater", EntityKind::Function)
            .facts
            .as_ref()
            .unwrap()
            .conditional
    );
}

#[test]
fn swift_observable_and_result_builder_tags() {
    let src = "import Observation\n@Observable\nfinal class Model { var n = 0 }\n@resultBuilder\nstruct B { static func buildBlock(_ x: Int) -> Int { x } }\n";
    let es = ents("M.swift", src);
    assert!(find(&es, "Model", EntityKind::Class)
        .facts
        .as_ref()
        .unwrap()
        .tags
        .contains(&"observable".to_string()));
    assert!(find(&es, "B", EntityKind::Struct)
        .facts
        .as_ref()
        .unwrap()
        .tags
        .contains(&"result_builder".to_string()));
}

#[test]
fn swift_multiline_signature_is_one_normalized_header() {
    let src = "public func configure(\n    name: String,\n    retries: Int = 3\n) async throws -> Bool {\n    true\n}\n";
    let es = ents("C.swift", src);
    let f = find(&es, "configure", EntityKind::Function);
    assert_eq!(
        f.signature,
        "public func configure( name: String, retries: Int = 3 ) async throws -> Bool"
    );
}

#[test]
fn swift_parse_error_is_reported() {
    let (ents, diags) = extract_file_diag(
        "Bad.swift",
        "swift",
        "public func ok() {}\nfunc broken( {{{\n",
    );
    assert!(ents.iter().any(|e| e.name == "ok"));
    assert!(
        diags.iter().any(|d| d.code == "parse_error" && d.line >= 1),
        "{diags:?}"
    );
}

#[test]
fn swift_unsupported_declaration_is_reported() {
    let (_ents, diags) = extract_file_diag(
        "Op.swift",
        "swift",
        "infix operator **: MultiplicationPrecedence\nfunc a() {}\n",
    );
    assert!(
        diags.iter().any(|d| d.code == "unsupported_syntax"),
        "{diags:?}"
    );
}

#[test]
fn swift_package_manifest_targets() {
    let src = r#"// swift-tools-version:5.9
import PackageDescription
let package = Package(
    name: "Kit",
    targets: [
        .target(name: "Core"),
        .target(name: "Net", dependencies: ["Core"]),
        .testTarget(name: "NetTests", dependencies: ["Net"]),
    ]
)
"#;
    let es = ents("Package.swift", src);
    let net = find(&es, "Net", EntityKind::Module);
    assert_eq!(net.facts.as_ref().unwrap().dependencies, ["Core"]);
    assert!(net
        .facts
        .as_ref()
        .unwrap()
        .tags
        .contains(&"spm_target".to_string()));
    find(&es, "NetTests", EntityKind::Module);
}

// ---- Swift semantic diff ------------------------------------------------------------------

#[test]
fn swift_api_diff_classifies_every_requested_break() {
    let c = diff_api(SW_PATH, SW1, SW2);
    assert!(has(&c, "label_changed", "Service.fetch"), "argument labels");
    assert!(has(&c, "default_changed", "Service.fetch"));
    assert!(
        has(&c, "return_type_changed", "Service.compute"),
        "return type"
    );
    assert!(has(&c, "access_changed", "Service.make"), "access level");
    assert!(has(&c, "async_added", "Service.save"));
    assert!(has(&c, "async_added", "Counter.bump"));
    assert!(has(&c, "initializer_changed", "Service.init"), "init label");
    assert!(
        has(&c, "initializer_changed", "Point.init"),
        "init param type"
    );
    assert!(has(&c, "protocol_requirement_added", "Greeter.extra"));
    assert!(has(&c, "removed", "removedLater"));
    assert!(has(&c, "renamed", "renamedLater"));
    let conf: Vec<_> = c
        .iter()
        .filter(|c| c.kind == "conformance_removed")
        .map(|c| c.detail.as_str())
        .collect();
    assert!(
        conf.iter().any(|d| d.contains("Equatable"))
            && conf.iter().any(|d| d.contains("CustomStringConvertible")),
        "{conf:?}"
    );
}

#[test]
fn swift_rename_is_labelled_inferred() {
    let c = diff_api(SW_PATH, SW1, SW2);
    let r = c.iter().find(|c| c.kind == "renamed").unwrap();
    assert_eq!(r.confidence, "inferred");
    assert_eq!(r.rename_candidate.as_deref(), Some("renamedNow"));
}

#[test]
fn swift_throws_added_and_private_changes_ignored() {
    let base = "public func a() {}\nprivate func p(x: Int) {}\n";
    let ours = "public func a() throws {}\nprivate func p(y: String) {}\n";
    let c = diff_api("X.swift", base, ours);
    assert!(has(&c, "throws_added", "a"));
    assert!(
        !c.iter().any(|c| c.symbol == "p"),
        "private declarations are not API: {c:?}"
    );
}

#[test]
fn swift_compatible_changes_are_not_breaking() {
    let base = "public func a(x: Int) {}\npublic func r() -> Int { 1 }\n";
    let ours = "public func a(x: Int, y: Int = 0) {}\npublic func r() -> Int { 1 }\npublic func extra() {}\n";
    let breaking: Vec<_> = diff_api("X.swift", base, ours)
        .into_iter()
        .filter(|c| c.severity == "breaking")
        .collect();
    assert!(
        breaking.is_empty(),
        "adding a defaulted param / new decl is source compatible: {breaking:?}"
    );
    assert!(diff_signatures("X.swift", base, ours).is_empty());
}

#[test]
fn swift_legacy_strings_keep_merge_check_format() {
    let s = diff_signatures(SW_PATH, SW1, SW2);
    assert!(
        s.iter()
            .any(|x| x == "Sources/App/Api.swift: removed removedLater"),
        "{s:?}"
    );
    assert!(
        s.iter()
            .any(|x| x.starts_with("Sources/App/Api.swift: signature changed fetch: '")),
        "{s:?}"
    );
}

// ---- Kotlin extraction --------------------------------------------------------------------

#[test]
fn kotlin_declaration_kinds_and_facts() {
    let es = ents(KT_PATH, KT1);
    find(&es, "Repo", EntityKind::Interface);
    let user = find(&es, "User", EntityKind::Class).facts.as_ref().unwrap();
    assert!(user.modifiers.contains(&"data".to_string()));
    assert!(user.tags.contains(&"room_entity".to_string()));
    assert_eq!(user.params.len(), 2);
    assert_eq!(user.params[1].default.as_deref(), Some("null"));
    assert_eq!(user.params[1].ty, "String?");
    assert_eq!(user.package.as_deref(), Some("com.example.app"));
    assert_eq!(user.inherits, ["Repo"]);
    find(&es, "User.Companion", EntityKind::Object);
    find(&es, "Registry", EntityKind::Object);
    find(&es, "Color", EntityKind::Enum);
    find(&es, "Handler", EntityKind::Alias);
    find(&es, "User.name", EntityKind::Property);
    let repo = find(&es, "Service.repo", EntityKind::Property)
        .facts
        .as_ref()
        .unwrap();
    assert_eq!(repo.effective_access, "private");
}

#[test]
fn kotlin_function_facts() {
    let es = ents(KT_PATH, KT1);
    let load = find(&es, "Repo.load", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert!(load.is_async, "suspend");
    assert_eq!(load.return_type.as_deref(), Some("String?"));
    let shout = find(&es, "shout", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert!(shout.tags.contains(&"extension_function".to_string()));
    let screen = find(&es, "Screen", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert!(screen.tags.contains(&"composable".to_string()));
    let observe = find(&es, "Service.observe", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert!(observe.tags.contains(&"flow".to_string()));
    let hidden = find(&es, "User.hidden", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert_eq!(hidden.effective_access, "private");
    let greet = find(&es, "User.greet", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap();
    assert_eq!(greet.params[0].default.as_deref(), Some("\"x\""));
}

#[test]
fn kotlin_viewmodel_dao_and_serialization_tags() {
    let src = "package p\n\n@HiltViewModel\nclass HomeVm @Inject constructor(private val repo: Repo) : ViewModel() {\n    val state: StateFlow<Int> = TODO()\n}\n\n@Dao\ninterface UserDao {\n    @Query(\"SELECT * FROM users\")\n    fun all(): List<String>\n}\n\n@Serializable\ndata class Dto(@SerialName(\"a_b\") val ab: Int)\n";
    let es = ents("p/Vm.kt", src);
    let vm = find(&es, "HomeVm", EntityKind::Class)
        .facts
        .as_ref()
        .unwrap();
    assert!(vm.tags.contains(&"viewmodel".to_string()));
    assert!(find(&es, "UserDao", EntityKind::Interface)
        .facts
        .as_ref()
        .unwrap()
        .tags
        .contains(&"room_dao".to_string()));
    assert!(find(&es, "UserDao.all", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap()
        .tags
        .contains(&"room_dao_method".to_string()));
    assert!(find(&es, "Dto", EntityKind::Class)
        .facts
        .as_ref()
        .unwrap()
        .tags
        .contains(&"serializable".to_string()));
    assert!(find(&es, "HomeVm.state", EntityKind::Property)
        .facts
        .as_ref()
        .unwrap()
        .tags
        .contains(&"flow".to_string()));
}

#[test]
fn kotlin_gradle_kts_module_dependencies() {
    let src = "plugins { id(\"com.android.application\") }\ndependencies {\n    implementation(project(\":core:data\"))\n    implementation(\"androidx.core:core-ktx:1.12.0\")\n    testImplementation(\"junit:junit:4.13.2\")\n}\n";
    let es = ents("app/build.gradle.kts", src);
    let m = es
        .iter()
        .find(|e| e.kind == EntityKind::Module)
        .expect("gradle module entity");
    assert_eq!(m.name, ":app");
    let f = m.facts.as_ref().unwrap();
    assert!(
        f.dependencies.contains(&"project(:core:data)".to_string()),
        "{:?}",
        f.dependencies
    );
    assert!(f
        .dependencies
        .contains(&"androidx.core:core-ktx:1.12.0".to_string()));
    assert!(f.tags.contains(&"android_application".to_string()));
}

#[test]
fn kotlin_parse_uncertainty_is_reported() {
    let (ents, diags) = extract_file_diag("A.kt", "kotlin", "class A {\n    fun f( {{{\n");
    let _ = ents;
    assert!(
        diags.iter().any(|d| d.code.starts_with("parse_")),
        "{diags:?}"
    );
}

// ---- Kotlin semantic diff -----------------------------------------------------------------

#[test]
fn kotlin_api_diff_classifies_every_requested_break() {
    let c = diff_api(KT_PATH, KT1, KT2);
    assert!(has(&c, "data_class_constructor_changed", "User"));
    assert!(has(&c, "room_entity_changed", "User"));
    assert!(has(&c, "serialization_name_changed", "User"));
    assert!(has(&c, "param_type_changed", "User.find"));
    assert!(c
        .iter()
        .any(|c| c.kind == "default_changed" && c.symbol == "User.greet" && c.severity == "risk"));
    assert!(has(&c, "suspend_changed", "Service.sync"));
    assert!(has(&c, "conformance_removed", "Service"));
    assert!(has(&c, "access_changed", "Registry.all"));
    assert!(has(&c, "removed", "removedFn"));
    assert!(has(&c, "renamed", "legacyName"));
    assert!(has(&c, "protocol_requirement_added", "Repo.refresh"));
}

#[test]
fn kotlin_nullability_direction() {
    let base = "fun r(): String = \"\"\nfun p(x: String?) {}\nfun q(x: String) {}\n";
    let ours = "fun r(): String? = null\nfun p(x: String) {}\nfun q(x: String?) {}\n";
    let c = diff_api("N.kt", base, ours);
    let sev = |sym: &str| {
        c.iter()
            .find(|c| c.symbol == sym && c.kind == "nullability_changed")
            .map(|c| c.severity.clone())
    };
    assert_eq!(
        sev("r").as_deref(),
        Some("breaking"),
        "return becomes nullable"
    );
    assert_eq!(
        sev("p").as_deref(),
        Some("breaking"),
        "param becomes non-null"
    );
    assert_eq!(
        sev("q").as_deref(),
        Some("risk"),
        "param becomes nullable is compatible"
    );
}

#[test]
fn kotlin_legacy_strings_only_include_breaking() {
    let s = diff_signatures(KT_PATH, KT1, KT2);
    assert!(s.iter().any(|x| x.ends_with("removed removedFn")), "{s:?}");
    assert!(
        !s.iter().any(|x| x.contains("greet")),
        "default-value change is a risk, not a break: {s:?}"
    );
}

// ---- Graph integration --------------------------------------------------------------------

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn mobile_repo() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    git(p, &["init", "-q"]);
    git(p, &["config", "core.hooksPath", "/dev/null"]);
    fs::create_dir_all(p.join("Sources/Core")).unwrap();
    fs::create_dir_all(p.join("Sources/App")).unwrap();
    fs::create_dir_all(p.join("app/src/main/kotlin")).unwrap();
    fs::write(
        p.join("Sources/Core/Pay.swift"),
        "public func charge(amount: Int) -> Int { amount }\n",
    )
    .unwrap();
    fs::write(
        p.join("Sources/App/Checkout.swift"),
        "import Core\n\nfunc checkout() -> Int {\n    return charge(amount: 10)\n}\n",
    )
    .unwrap();
    fs::write(
        p.join("Package.swift"),
        "import PackageDescription\nlet package = Package(name: \"K\", targets: [\n    .target(name: \"Core\"),\n    .target(name: \"App\", dependencies: [\"Core\"]),\n])\n",
    )
    .unwrap();
    fs::write(
        p.join("app/src/main/kotlin/Pay.kt"),
        "package com.example.pay\n\nfun chargeKt(amount: Int): Int = amount\n",
    )
    .unwrap();
    fs::write(
        p.join("app/src/main/kotlin/Checkout.kt"),
        "package com.example.app\n\nimport com.example.pay.chargeKt\n\nfun checkoutKt(): Int {\n    return chargeKt(10)\n}\n",
    )
    .unwrap();
    let store = Store::init(p).unwrap();
    (dir, store)
}

#[test]
fn map_indexes_swift_and_kotlin_and_answers_graph_queries() {
    let (_d, store) = mobile_repo();
    let stats = GraphIndexer::map_repo(&store).unwrap();
    assert!(stats.entities >= 6, "{stats:?}");

    let callers = ask_callers(&store, "charge").unwrap();
    assert!(
        callers.iter().any(|c| c.name == "checkout"),
        "swift callers: {callers:?}"
    );
    let kcallers = ask_callers(&store, "chargeKt").unwrap();
    assert!(
        kcallers.iter().any(|c| c.name == "checkoutKt"),
        "kotlin callers: {kcallers:?}"
    );

    assert!(ask_search(&store, "checkout", 10)
        .unwrap()
        .iter()
        .any(|e| e.language == "swift"));

    // Swift `import Core` resolves to the SwiftPM target declared in Package.swift.
    let checkout = ask_search(&store, "checkout", 10)
        .unwrap()
        .into_iter()
        .find(|e| e.name == "checkout")
        .unwrap();
    let imports = ask_imports(&store, &checkout.id).unwrap();
    assert!(
        imports.iter().any(|e| e.to_id.contains("#core#module")),
        "{imports:?}"
    );
    // Kotlin import resolves to the declaration by package + name.
    let kco = ask_search(&store, "checkoutKt", 10)
        .unwrap()
        .into_iter()
        .find(|e| e.name == "checkoutKt")
        .unwrap();
    let kimports = ask_imports(&store, &kco.id).unwrap();
    assert!(
        kimports.iter().any(|e| e.to_id.contains("chargekt")),
        "{kimports:?}"
    );
    let importers = ask_importers(&store, "chargeKt").unwrap();
    assert!(
        importers.iter().any(|e| e.name == "checkoutKt"),
        "{importers:?}"
    );
}

#[test]
fn map_is_incremental_for_swift_and_kotlin() {
    let (d, store) = mobile_repo();
    let first = GraphIndexer::map_repo(&store).unwrap();
    assert!(first.files >= 5);
    let second = GraphIndexer::map_repo(&store).unwrap();
    assert_eq!(second.files, 0, "{second:?}");
    assert!(second.skipped_unchanged >= 5);
    fs::write(
        d.path().join("Sources/Core/Pay.swift"),
        "public func charge(amount: Int, currency: String) -> Int { amount }\n",
    )
    .unwrap();
    let third = GraphIndexer::map_repo(&store).unwrap();
    assert_eq!(third.files, 1, "{third:?}");
    let e = ask_search(&store, "charge", 5)
        .unwrap()
        .into_iter()
        .find(|e| e.name == "charge")
        .unwrap();
    assert_eq!(e.facts.unwrap().params.len(), 2);
}

#[test]
fn map_reports_diagnostics_even_for_unchanged_files() {
    let (d, store) = mobile_repo();
    fs::write(
        d.path().join("Sources/App/Broken.swift"),
        "func fine() {}\nfunc oops( {{{\n",
    )
    .unwrap();
    let first = GraphIndexer::map_repo(&store).unwrap();
    assert!(first
        .diagnostics
        .iter()
        .any(|x| x.path.ends_with("Broken.swift") && x.code == "parse_error"));
    let second = GraphIndexer::map_repo(&store).unwrap();
    assert_eq!(second.files, 0);
    assert!(
        second
            .diagnostics
            .iter()
            .any(|x| x.path.ends_with("Broken.swift")),
        "diagnostics must persist across incremental runs"
    );
}

#[test]
fn existing_language_map_json_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    git(p, &["init", "-q"]);
    fs::write(p.join("a.rs"), "pub fn a() {}\n").unwrap();
    let store = Store::init(p).unwrap();
    let stats = GraphIndexer::map_repo(&store).unwrap();
    let v = serde_json::to_value(&stats).unwrap();
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        {
            let mut k = keys;
            k.sort();
            k
        },
        ["edges", "entities", "files", "skipped_unchanged"],
        "no new keys when there are no diagnostics"
    );
    let ents = ask_search(&store, "a", 5).unwrap();
    let j = serde_json::to_value(&ents[0]).unwrap();
    assert!(
        j.get("facts").is_none(),
        "Rust entities must not gain a facts key"
    );
}

#[test]
fn kotlin_private_constructor_property_and_same_line_members() {
    let es = ents(
        "A.kt",
        "data class User(private val id: Int, val name: String)\nclass A { fun f() {} }\n",
    );
    assert_eq!(
        find(&es, "User.id", EntityKind::Property)
            .facts
            .as_ref()
            .unwrap()
            .effective_access,
        "private"
    );
    find(&es, "A.f", EntityKind::Function);
}

#[test]
fn kotlin_fun_interface_does_not_hide_later_api() {
    let v1 = "fun interface Fn { fun go() }\nclass Repo { fun extra() {} }\n";
    let v2 = "fun interface Fn { fun go() }\nclass Repo { fun extra(): Int { return 1 } }\n";
    let es = ents("Repo.kt", v1);
    find(&es, "Fn", EntityKind::Interface);
    find(&es, "Fn.go", EntityKind::Function);
    find(&es, "Repo", EntityKind::Class);
    find(&es, "Repo.extra", EntityKind::Function);
    let c = diff_api("Repo.kt", v1, v2);
    assert!(has(&c, "return_type_changed", "Repo.extra"), "{c:?}");
    let added = diff_api(
        "Repo.kt",
        v1,
        "fun interface Fn { fun go(); fun more() }\nclass Repo { fun extra() {} }\n",
    );
    assert!(
        has(&added, "protocol_requirement_added", "Fn.more"),
        "{added:?}"
    );
}

#[test]
fn kotlin_same_line_interface_does_not_hide_later_api() {
    let es = ents(
        "Repo.kt",
        "interface Fn { fun go() }\nclass Repo { fun extra() {} }\n",
    );
    find(&es, "Fn", EntityKind::Interface);
    find(&es, "Fn.go", EntityKind::Function);
    find(&es, "Repo.extra", EntityKind::Function);
}

#[test]
fn kotlin_context_receiver_is_not_silently_empty() {
    let (es, diags) = extract_file_diag("Ctx.kt", "kotlin", "context(Logger) fun f() {}\n");
    assert!(
        !es.is_empty() || diags.iter().any(|d| d.code == "unsupported_syntax" || d.code == "regex_fallback"),
        "ents={es:?} diags={diags:?}"
    );
}

#[test]
fn swift_nested_if_marks_members_conditional() {
    let es = ents(
        "Foo.swift",
        "#if os(iOS)\npublic class Foo {\n  public func bar() {}\n}\n#endif\n",
    );
    assert!(find(&es, "Foo", EntityKind::Class).facts.as_ref().unwrap().conditional);
    assert!(find(&es, "Foo.bar", EntityKind::Function)
        .facts
        .as_ref()
        .unwrap()
        .conditional);
}

#[test]
fn swift_subscript_return_type_is_an_api_break() {
    let v1 = "public struct S {\n  public subscript(i: Int) -> Int { i }\n}\n";
    let v2 = "public struct S {\n  public subscript(i: Int) -> String { \"x\" }\n}\n";
    let c = diff_api("S.swift", v1, v2);
    assert!(has(&c, "return_type_changed", "S.subscript"), "{c:?}");
}
