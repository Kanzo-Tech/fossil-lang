# Fossil — Claude Code project memory

This file is loaded into every Claude Code session in this repo.
Keep it under 200 lines, rules-not-context.

## Read These First

- `grammar.bnf` — the syntax, normative, and ahead of the parser on purpose. A production
  written here and absent from `crates/fossil-syntax` is work outstanding, not an error in
  the file.
- `catalogue.bnf` — WHICH NAMES EXIST, both halves: the `io.` constructors and every stdlib
  function with its signature and lowering, and each reader's `text` clause. Generated from, not compared against — `cargo xtask catalogue` writes every
  projection and no Rust or TS states a row a second time. Adding a function is a line here.
  `CONTRIBUTING.md` has the list and the round-trip guard.
- `docs/` — the whole of the documentation, and there is no second site.
  `/docs/book/getting-started` teaches the language; behind a maintainers' divider,
  `/docs/design` is where an argument lives, with `design/discarded` for every rejected
  alternative and what would bring it back, and `design/prior-art` for every source named.
- `docs/programs/` — the conformance programs. Documentation transcludes them; nothing
  retypes a program into prose. No number here: `crates/fossil-sql/tests/programs.rs` walks
  the directory, and the count in this line was already wrong.
- `crates/` — the crate list. There is no number to quote; `cargo xtask wasm-check` prints
  the wasm32 subset it derived from the dependency graph.
- `docs/CLAUDE.md` — the editorial rules for the docs app: which pages declare a
  `direction:` and which simply describe what is there, and why evidence is transclusion
  rather than a cited line number.

**There is no second reference.** When a document disagrees with the tree, the tree wins,
and the document is wrong and gets fixed — not annotated, not superseded by a record kept
somewhere else.

## Checks

**CI runs them. Do not run the whole chain locally for every edit** — it is six gates over a full
CPU build, and running it after each comment change is how an afternoon
disappears. Run the narrowest thing that could catch what you just did: one crate, one test.

The full chain and its flags are in `CONTRIBUTING.md`, and the two that are not obvious live
there with their reasons: `--all-targets` (without it `check` skips `tests/`) and
`--no-fail-fast` (without it `test` stops at the first failing suite and reports what it
happened to reach as if it were the workspace).

The WASM gate is the exception worth running by hand before a commit that touches a
compiler-core crate, because it is the one CI failure that is expensive to discover late. It
needs a wasm-capable `clang`; Apple's is not one. `CONTRIBUTING.md` has the invocation.

## Hard Rules

- **WASM gate is non-negotiable.** A PR that breaks `cargo xtask wasm-check` does not merge.
  No exceptions, no `continue-on-error`. Do not write the gated crate set down anywhere: xtask
  derives it from the cdylib dependency closure and prints it, precisely because the two
  hand-maintained `-p …` lists that preceded it had already drifted apart (9 crates vs 6).
- **Forbidden crates** (banned in `deny.toml`): `serde_yml` (RUSTSEC-2025-0068; `serde_yaml_ng` if YAML ever returns),
  `wasm-pack` (archived; use `wasm-bindgen-cli` + Vite),
  `sqlx` (not WASM-compatible).
- **`tokio` never reaches a wasm build from our own manifests.** A crate may hold it behind
  `cfg(not(target_arch = "wasm32"))`, as a dev-dependency, or unconditionally outside the wasm
  closure. `cargo xtask wasm-check` reads the graph cargo resolves for wasm32 and fails on any
  crate in the closure that still depends on it.
- **No `Box<dyn Trait>` inside Salsa queries.** Salsa interns concrete types; trait objects break
  memoization. Use `&dyn` parameters or enum dispatch.
- **`unsafe_code = "deny"`** at workspace level, not `"forbid"`. Per-item `#[allow(unsafe_code)]` is permitted ONLY at third-party-trait integration boundaries (future FFI — the four Salsa `Update` impls for rowan types went with salsa 0.28, whose `SalsaValue` needs none for a `'static` type, and the workspace holds no `unsafe` today), and MUST carry a one-line justification comment naming what the unsafe is for and why no safe alternative exists. Reviewers reject unjustified additions.
- **Where a decision goes:** any decision between alternatives that took >15 minutes gets written
  down within 24h, **in the reference** — the page that states the rule, with the rejected
  alternative and what would bring it back in `design/discarded`, the sources named in
  `design/prior-art`, and any number beside the claim it supports. `CONTRIBUTING.md` has the
  reasoning, which is 159 dead citations and 18 of 20 pointing at the wrong record. **Do not
  reintroduce a directory of records.**
- **pnpm + cargo coexist at repo root.** Rust contributors don't need pnpm; JS/TS contributors need pnpm 9.x + Node 20+. The Rust workspace (`crates/`) and the pnpm workspace (`packages/`) are independent; CI runs them in parallel matrices.
- **`RETURNING.md` ritual:** before stepping away from the project for >1 week, write/update
  `RETURNING.md` (gitignored, local-only) describing current state, what's broken, next 3 steps,
  what NOT to do because tried-it. Read on return before any code change. Solo plus an open
  timeline means breaks are inevitable, and without the ritual the third one leaves the codebase
  opaque to its own author.
- **Walking-skeleton invariant:** `examples/hello.fossil`'s `fossil_sql::artefact()` query, run
  on native DuckDB, must keep answering the 5 `Person` subjects with their names — asserted by
  content, not by the query running. `crates/fossil-sql/tests/walking_skeleton.rs` is the test
  that goes red. A refactor that
  breaks it for >3 days is reverted and broken into smaller steps.

## Stack Pins

| Component | Version | Notes |
|-----------|---------|-------|
| Rust toolchain | 1.95 | per `rust-toolchain.toml`. CI names it in tandem |
| salsa | 0.28.5, defaults minus `accumulator` | incremental query framework; diagnostics travel in query outputs (`/docs/design/incremental`); ≥0.28.5 for RUSTSEC-2026-0308. 0.28 returns by reference by default, so every tracked item that predates it names `returns(clone)` or `returns(copy)`, the 0.26 default |
| rowan | 0.16 | lossless CST |
| logos | 0.16 | lexer |
| miette | 7.6 | diagnostics |
| duckdb | 1.20001 (`features = ["bundled"]`) | native execution, in tests only: `fossil-sql` runs `artefact()`'s query on it, `fossil-profile` its plan. On arrow 60, as `arrow-schema` is, so a `DuckDB` answer is the profiler's `Fields` as it is |
| wasm-bindgen | =0.2.120 | exact pin; CLI must match |
| wasm-opt (binaryen) | 116 via `cargo install wasm-opt@0.116.1` | NOT apt (ubuntu ships binaryen 108, whose wasm-opt corrupts wasm-bindgen's externref table → `Table.grow(): failed to grow table` instantiating a wasm-bindgen module on Node 20, binaryen #4711; 116 fixes it). `packages/storage/scripts/build-wasm.sh` passes the six wasm32 default features (bulk-memory, sign-ext, mutable-globals, nontrapping-fptoint, reference-types, multivalue — Rust 1.87/LLVM 20). NOT `-all` → no gc/typed-funcref, which break instantiation |
| shex_ast, shacl, rudof_rdf, rudof_iri, prefixmap | Kanzo-Tech/rudof by `git` + `rev` (master after its per-syntax features, R-d; the owner tags it later) | ShEx and SHACL shape documents and the Turtle parser; one git source for all five, `default-features = false`, and `rudof_rdf` with `features = ["turtle"]`, the one syntax fossil reads — the defaults drag in `reqwest`/`tokio` and what wasm32 cannot build |

When bumping: update workspace `Cargo.toml` `[workspace.dependencies]`, run `cargo deny check`,
verify WASM gate, and write the reason down on the page it affects if it is a major version with
API changes.

## Project Layout

`ls crates/ bindings/` and `git ls-files packages` are the lists. This is what each one is for.

```
crates/
  fossil-base/          the Salsa substrate: the `Db` trait and `FossilDb`, every input a host
                        writes, the `Diagnostics` sink, and `location` — the ONE rule turning a
                        written reference into something a reader can open: `@conn`, scheme,
                        absolute, else the program's directory; never the cwd
  fossil-syntax/        lossless CST + parser
  fossil-hir/           types, name resolution, the bidirectional checker, the stdlib catalog,
                        and `lineage`. The ROWS are `catalogue.bnf`; `stdlib/generated.rs` is
                        what `cargo xtask catalogue` makes of them. `providers::PROVIDERS`
  fossil-shapes/        the shape-document decoders and encoders (`shex`, `shacl`); nothing
                        above this crate names either language
  fossil-mir/           typed operator algebra; `src/op.rs` is the operator enum
  fossil-sql/           `artefact()`: a program as ONE DuckDB query whose rows are its triples
                        `(s, type, p, o, datatype, lang)`, with its shape documents. fossil's
                        output; sans-IO, the host runs it. Its tests run it on native DuckDB:
                        `docs/programs/`, the walking skeleton, `conformance/`
  fossil-storage/       a vended `StorageCredential` (Iceberg REST's) → a scoped DuckDB secret,
                        an Azure SAS lend, or (feature `object-store`) an `object_store` store
                        routed by longest prefix and renewed at expires−5min. The one renderer
                        of a `CREATE SECRET`
  fossil-profile/       what a source is — columns, counts, keys, inclusions, a sample — planned
                        as queries and read from their answers, running NOTHING (sans-IO). Its
                        `generated.rs` is `catalogue.bnf`'s `text` clauses
  fossil-graph-schema/  the canonical graph-schema and the error catalogue: `Problem`,
                        `Failure`, and (feature `js`) the one function every wasm crate throws
                        a failure through
  fossil-ide/           hover, completion, goto-def, outline — every one asking `def_map`
  xtask/                `wasm-check` derives the wasm32 subset from the cdylib closure;
                        `catalogue [--check]` regenerates every projection of `catalogue.bnf`.
                        The error catalogue and the wire types in `@fossil-lang/types` are the
                        expect test `tests/wire.rs` (`UPDATE_EXPECT=1`)

bindings/               the wasm-bindgen cdylibs, one per npm package; each keeps its crate name
  editor/               `fossil-wasm`: the workspace under `open` + the tokenizer, for
                        `@fossil-lang/wasm`; `artefact()` is `fossil-sql`'s, as wire rows
  storage/              `fossil-storage-wasm`, for `@fossil-lang/storage`

packages/               npm-published @fossil-lang/* family (pnpm workspace)
  wasm/                 wraps fossil-wasm; `runProfiler` is the loop over its `Profiler`
  types/                `Host` — `connections()` + `credentials(scope, access)` — the one host
                        contract, `StorageCredential`, the `Engine`; `FossilError` over the
                        generated `problem.gen.ts`, and `within`, the one deadline
  storage/              `mount` (scoped DuckDB secret, renewed, refcounted per prefix) and
                        `resolveDocuments`. No host ever signs a URL for fossil
  codemirror-fossil/    the language layer for CodeMirror 6 — EXTENSIONS behind ONE door,
                        `fossil(program, options)`, keyed on the NAMES the wasm legend ships

docs/                   Next.js + fumadocs, ALL of the prose. Not on npm; `docs.yml` checks it
                        and `deploy-docs.yml` publishes it. `docs/CLAUDE.md` has the rules
conformance/            the W3C R2RML and KG-Construct RML-Core suites, vendored under `suite/`,
                        and one fossil program per case; `fossil-sql/tests/conformance.rs`
grammar.bnf             the syntax, normative
catalogue.bnf           which names exist; every projection is generated
```

fossil writes no graph and runs no query: there is no executor, no native CLI and no
native language server (`/docs/design/discarded` says what brings each back). **Fossil ships
no UI** — `packages/codemirror-fossil` is extensions over somebody else's editor, and the
somebody else is `@kanzo-tech/ui`.

## Style

- Prefer enum dispatch over `Box<dyn Trait>`. Salsa interning needs concrete types.
- `Result<T, E>` with thiserror-style enums in lib crates; `miette` only where a host renders a diagnostic.
- `tracing` for structured logs (not `log`). `RUST_LOG=fossil=debug` is the canonical filter.
- Golden files via `expect-test` (`expect!`/`expect_file!`); `UPDATE_EXPECT=1` rewrites them.
- Doc comments on `pub` items in compiler-core crates.

## Common Tasks

- **Add a new dependency:** add to `[workspace.dependencies]` (workspace-level), then per-crate
  `dep = { workspace = true }`. Run `cargo deny check` to confirm no advisory or license issue.
  Run WASM gate to confirm no transitive WASM-incompat leak. If the dep is foundational, say why
  on the page whose claim depends on it.
- **Add a new crate:** `members = ["crates/*", "bindings/*"]` picks it up; copy the shape of an
  existing peer — a wasm-bindgen cdylib goes under `bindings/`, everything else under `crates/`. Do not
  record the new crate count anywhere — nothing should have one to update.
- **Run the WASM smoke test:** build the nodejs bindgen target, then
  `node bindings/editor/test-wasm-workspace.js` — the build precondition is in that file's
  header. `bindings/editor/tests/workspace.rs` is its native mirror and runs on every PR.
- **There are no apps.** fossil is the backend; the views are `@kanzo-tech/graph` and the rest of kanzo-ui. A second viewer here is the thing `apps/playground` was, and it was deleted for it.

## Anti-patterns

- Using `default-features = true` on rudof crates — be explicit about what you opt into; the
  defaults drag in crates that do not build for wasm32.
- Putting compiler logic in `fossil-base` — it is the trait + db substrate, no business logic.
- Skipping the WASM gate locally. CI catches it eventually but the feedback loop is slower.
- Editing a generated file (`packages/wasm/pkg/*`, `bindings/editor/pkg/*`, or `target/*`). They are regenerated.
