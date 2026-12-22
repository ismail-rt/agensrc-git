# JSON Schema compatibility

agensrc can tell you whether a change to a JSON Schema breaks the data and the readers built around it. It targets the contract between a backend and its Swift/Kotlin/TypeScript clients, where "the app in the store" is an old reader of new data.

Scope: **JSON Schema documents** (drafts 04 to 2020-12), local files only. OpenAPI and protobuf are handled by the existing contract checks, not here.

## Commands

```
agensrc schema discover
agensrc schema validate <schema> [--instance <json>...]
agensrc schema diff           --path <schema> [--base REV] [--direction D]    # or --old F --new F
agensrc schema compatibility  --path <schema> [--base REV] [--direction D]    # verdict + exit code
agensrc schema impact         --path <schema> [--base REV] [--direction D]
```

`--path` compares the working-tree file with the same file at `--base` (default `HEAD`). `--old/--new` compare two files under the current directory.

### Direction

| Direction | Question | Typical use |
|-----------|----------|-------------|
| `backward` | Is data valid under the OLD schema still valid under the NEW one? | requests, stored data |
| `forward`  | Is data valid under the NEW schema still valid under the OLD one? | responses read by old app versions |
| `full` (default) | Both | anything that crosses a release boundary |

Every change is reported with both effects (`backward`, `forward`) and the severity for the requested direction. Default direction: policy `schema_direction`, else `full`.

### Outcomes and exit codes (`compatibility`)

| Outcome | Exit | Meaning |
|---------|------|---------|
| `compatible` | 0 | every analysed change is safe in the requested direction |
| `potentially_breaking` | 2 | behaviour may change but validity does not provably break (property removed from an open object, default changed, `pattern`/`format` changed, `oneOf` alternative added) |
| `breaking` | 1 | some valid document stops being valid |
| `unsupported` | 3 | a keyword agensrc does not model changed; **not verified** |
| `unknown` | 3 | a `$ref` could not be resolved, or a file could not be read/parsed; **not verified** |

Precedence when several apply: `breaking` > `unknown` > `unsupported` > `potentially_breaking` > `compatible`. Only `compatible` is a verified pass. `diff` and `impact` print the same report but exit 0.

## What is analysed

* `type` (with `integer` inside `number`), `enum`, `const`
* `required`, `properties`, `additionalProperties` (boolean or schema; adding or removing a property is judged against the open/closed content model)
* `items`, `prefixItems`, tuple-form `items`
* numeric, string, array and object bounds (`minimum`, `exclusiveMaximum`, `minLength`, `maxItems`, `minProperties`, ...), `multipleOf`, `uniqueItems`, `pattern`, `format`
* `allOf`, `anyOf`, `oneOf` (branches matched by `$ref`, else `title`, else position)
* `default`, `readOnly`, `writeOnly`, `deprecated`
* local `$ref`: same document (`#/$defs/X`) and relative files inside the repository, on both sides, with cycle protection

Mobile-relevant defaults: a new enum value is `breaking` forward (a Swift `enum` or Kotlin `sealed`/`enum` decoder built on the old list fails), a new required property is `breaking` backward, and a removed optional property is only `potentially_breaking`.

## What is not

* Not modelled: `not`, `if/then/else`, `patternProperties`, `propertyNames`, `dependentRequired/Schemas`, `dependencies`, `unevaluated*`, `contains`, `additionalItems`, `$dynamicRef`, `$recursiveRef`, `content*`. If one of them **changes** the outcome is `unsupported`. If one is merely **present**, it is listed under `caveats` and does not alter the verdict, so read the caveats.
* Remote (`http://`) and anchor (`#name`) references are not resolved (`unknown`).
* `pattern`/`format` are compared by text, never semantically.
* `$ref` siblings are merged shallowly onto the target.
* Branch matching by position can report a reordering as changes (a caveat says so).
* Instance validation (`validate --instance`) checks the modelled keywords. `format` is not asserted, and any skipped keyword sets `complete: false`; a `valid` result with `complete: false` only means "no violation found among the checked keywords".
* Changes only reachable through unreferenced `$defs` are ignored: they do not affect any document.

## Discovery

`schema discover` lists `.json` files that declare a json-schema.org `$schema`, or are named `*.schema.json`, or sit in a `schema/`/`schemas/` directory and have schema structure. OpenAPI documents, `package.json` and other JSON are not listed. `node_modules`, `build`, `target`, `Pods`, `DerivedData`, `.git`, `.agensrc` are skipped; `.gitignore` is respected.

## Impact

`schema impact` runs the comparison, then searches source (`swift kt kts java ts tsx js jsx rs py go m h dart yaml gradle`) and `json/md/toml` for (a) mentions of the schema file name or its `$id` and (b) the names of properties with a non-compatible change. The matches are **textual**: they point at files to review, not at typed usages. Names shorter than three characters are skipped.

## Policy integration (opt-in, default off)

`.agensrc/policy.toml`:

```toml
schema_compat = "off"        # off | warn | block
schema_direction = "full"    # backward | forward | full
```

With `warn` or `block`, `merge-check` (and therefore `land`) compares every changed schema file with its merge base, and also re-checks schemas whose local `$ref` targets changed. `block` fails `merge-check` for `breaking`. With `schema_strict` (release profile), `unknown` and `unsupported` also block. With `off` nothing changes. When `schema_compat` is on, `agensrc verify` also runs merge-check and fails if that gate fails; trailer checks still run either way.

## MCP

`agensrc_schema_discover`, `agensrc_schema_validate`, `agensrc_schema_diff`, `agensrc_schema_compatibility`, `agensrc_schema_impact`; all read-only.

## Tests

* 28 unit tests in `agensrc-graph/src/schema.rs` (direction semantics, refs incl. cross-file and recursive, unsupported/unknown handling, validation).
* 9 CLI tests in `crates/agensrc/tests/schema_cli.rs` against real git repositories (exit codes, base revisions, policy off/warn/block, impact).
* Verified against hand-written schemas only; not run against a large real-world corpus.
