# Language support

`agensrc languages` prints this matrix from the binary, including which optional toolchains it found.

| Language | Extensions | Parser | Declaration facts | API diff in `merge-check` |
|----------|------------|--------|-------------------|---------------------------|
| Rust | `.rs` | tree-sitter-rust 0.23 | first-line signature | removed / signature text changed |
| Python | `.py` | tree-sitter-python 0.23 | first-line signature | same |
| JavaScript | `.js .jsx .mjs .cjs` | tree-sitter-javascript 0.23 | first-line signature | same |
| TypeScript | `.ts .tsx` | tree-sitter-typescript 0.23 | first-line signature | same |
| Go | `.go` | tree-sitter-go 0.23 | first-line signature | same |
| Swift | `.swift` | tree-sitter-swift 0.7 | structured (`facts`) | classified `api_changes` |
| Kotlin | `.kt .kts` | tree-sitter-kotlin-ng 1.1 | structured (`facts`) | classified `api_changes` |

Neither Swift nor Kotlin needs Xcode, Android Studio, or a compiler to index. Parsing uses the tree-sitter runtime `0.25` (required by the Swift grammar, which ships ABI 15); the existing 0.23 grammars load unchanged.

## What "syntax-level" means

Everything extracted for Swift and Kotlin comes from the parse tree. Every entity's `facts.confidence` is `"syntax"`. agensrc does **not**:

- resolve types, overloads, protocol witnesses, extensions' effective members, or macro expansions
- infer omitted return types (Kotlin expression bodies, Swift opaque types are kept as written)
- prove that a call edge is the right overload. `calls` edges are name-based and therefore *inferred*
- see calls written as trailing closures without parentheses (`foo { }`) or Kotlin infix calls
- follow `#if` branches: declarations in conditional blocks are indexed with `facts.conditional = true`, all branches included
- resolve Kotlin imports beyond `package + name`, or Swift imports beyond the SwiftPM target / `Sources/<Module>/` directory

Heuristic `facts.tags` (`swiftui_view`, `observable`, `main_actor`, `property_wrapper`, `result_builder`, `composable`, `viewmodel`, `room_entity`, `room_dao`, `serializable`, `flow`, `dependency_injection`, `gradle_module`, `spm_target`, …) are derived from spelling and are always *inferred*.

Rename detection pairs one removed and one added declaration of the same shape in the same container. It is labelled `"confidence": "inferred"` and is only emitted when the pairing is unambiguous.

## Diagnostics: unsupported or partial analysis is reported

`agensrc map --json` adds a `diagnostics` array **only when non-empty** (existing languages keep their output). `agensrc ask diagnostics [--path P]` reads them back, also for unchanged files.

| code | meaning |
|------|---------|
| `parse_error` | tree-sitter produced an error/missing node at `line`; declarations near it may be missing |
| `parse_uncertain` | parser flagged an error but no node could be located; declarations were still extracted |
| `unsupported_syntax` | a declaration kind the extractor does not model (Swift `operator`, `macro`, …) |
| `regex_fallback` | tree-sitter yielded nothing; names come from a regex and carry no facts |

`merge-check` copies parse diagnostics for the *changed* Swift/Kotlin files into `analysis_notes` and always adds a note that the analysis is syntax-level.

## Swift

Indexed: classes, structs, enums (and cases as `property` + `case` modifier), protocols, extensions, actors, functions, methods, initializers (`init`, `failable` modifier), subscripts, properties, typealiases/associatedtypes, `Package.swift` targets (`module` entities tagged `spm_target`, with `dependencies`).

Facts per declaration: `access` / `effective_access` (members default to `internal`, protocol members inherit the protocol, never wider than the enclosing type), `params[]` (`label`, `name`, `ty`, `default`, `variadic`), `return_type`, `is_async`, `throws`, `generics`, `inherits` (conformances/superclass as written), `annotations` (`@MainActor`, property wrappers…), `modifiers`, `conditional`, `tags`.

Signatures are the declaration header (modifiers through return type) with whitespace collapsed, so multi-line signatures compare correctly.

### Swift semantic risks (`api_changes[].kind`)

`removed`, `renamed` (inferred), `label_changed`, `param_type_changed`, `return_type_changed`, `nullability_changed`, `default_changed`, `access_changed`, `async_added`, `throws_added`, `initializer_changed`, `protocol_requirement_added`, `conformance_removed`, `signature_changed`.

`severity` is `breaking` (callers/conformers can stop compiling) or `risk` (review concern, e.g. a default value changed, a parameter became optional). Private/fileprivate declarations are not API. Adding a defaulted parameter or a new declaration is not reported as breaking.

## Kotlin

Indexed: packages (as `facts.package`), classes, data/sealed/enum classes (and entries), objects, companion objects, interfaces, functions, extension functions (`extension_function` tag + `receiver=` modifier), `suspend` functions (`is_async`), secondary constructors, primary-constructor properties (`val`/`var` become `property` entities and `facts.params` on the class), properties, typealiases, annotations, and one `module` entity per `build.gradle.kts` (dependencies incl. `project(":x")`, `android_application` / `android_library` tags).

Nullability is the trailing `?` of the type as written.

### Kotlin semantic risks

All of the Swift kinds that apply, plus `suspend_changed`, `data_class_constructor_changed`, `serialization_name_changed` (`@SerialName`, `@SerializedName`, `@JsonProperty`, `@Json`), and `room_entity_changed` (constructor columns, `@Entity` arguments, `@PrimaryKey`/`@ColumnInfo` annotations). Changing parameter *names* is a `risk` (named-argument callers).

Nullability direction matters: a return becoming nullable or a parameter becoming non-null is `breaking`; the opposite is a `risk`.

## Optional compiler assistance (evaluated, not enabled)

SourceKit-LSP (Swift) and `kotlinc`/`kotlin-language-server` (Kotlin) could resolve overloads and types, but they need a buildable project, a toolchain, and often minutes of startup. `agensrc languages` only reports whether they exist and states `used_by_agensrc: false`. A future opt-in provider can add `confidence: "compiler"` facts without changing the schema.

## Known limitations

- Kotlin members written on the same line as `{` are parsed after inserting newlines around those braces (outside strings and comments), because tree-sitter-kotlin-ng otherwise drops later declarations, especially after an interface body.
- Entity ids embed the start byte, so unrelated edits above a declaration change its id (as for other languages). API diffing matches by qualified name and shape, not id.
- Overloads with the same name and identical shape cannot be told apart.
- Swift extension members are keyed `Type.member`; two extensions declaring the same member name are paired in source order.
