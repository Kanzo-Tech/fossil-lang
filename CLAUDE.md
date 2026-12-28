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
- `crates/fossil-sql/examples/quijote/` — the paper's example, the ONE example, with its shape
  document and data: `cargo run -p fossil-sql --example quijote` prints its graph. A second
  example is a conformance program instead.
- `crates/fossil-sql/tests/programs/` — the conformance programs. No number here:
  `programs.rs` beside it walks the directory, and the count in this line was already wrong.
- `crates/` — the crate list. There is no number to quote; `cargo xtask wasm-check` prints
  the wasm32 subset it derived from the dependency graph.

**There is no second reference.** When a document disagrees with the tree, the tree wins,
and the document is wrong and gets fixed — not annotated, not superseded by a record kept
somewhere else. There is no documentation site; it was deleted to be rewritten from
scratch, and nothing here cites a route on it.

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
  down within 24h, **beside the rule** — `grammar.bnf`, `catalogue.bnf`'s commentary, or the doc
  comment of the code that enforces it — with the rejected alternative and what would bring it
  back, the sources named, and any number beside the claim it supports. That holds until the
  documentation is rewritten. `CONTRIBUTING.md` has the reasoning, which is 159 dead citations
  and 18 of 20 pointing at the wrong record. **Do not reintroduce a directory of records.**
- **pnpm + cargo coexist at repo root.** Rust contributors don't need pnpm; JS/TS contributors need pnpm 9.x + Node 20+. The Rust workspace (`crates/`) and the pnpm workspace (`packages/`) are independent; CI runs them in parallel matrices.
- **`RETURNING.md` ritual:** before stepping away from the project for >1 week, write/update
  `RETURNING.md` (gitignored, local-only) describing current state, what's broken, next 3 steps,
  what NOT to do because tried-it. Read on return before any code change. Solo plus an open
  timeline means breaks are inevitable, and without the ritual the third one leaves the codebase
  opaque to its own author.
- **Walking-skeleton invariant:** the Quijote example's `fossil_sql::compile()` plan, read by
  `fossil_sql::triples` and run on native DuckDB, must keep answering its two characters and two mounts, triple by triple —
  asserted by content, not by the query running. `crates/fossil-sql/tests/walking_skeleton.rs` is the test
  that goes red. A refactor that
  breaks it for >3 days is reverted and broken into smaller steps.

## Stack Pins

| Component | Version | Notes |
|-----------|---------|-------|
| Rust toolchain | 1.95 | per `rust-toolchain.toml`. CI names it in tandem |
| salsa | 0.28.5, defaults minus `accumulator` | incremental query framework; diagnostics travel in query outputs; ≥0.28.5 for RUSTSEC-2026-0308. 0.28 returns by reference by default, so every tracked item that predates it names `returns(clone)` or `returns(copy)`, the 0.26 default |
| rowan | 0.16 | lossless CST |
| logos | 0.16 | lexer |
| miette | 7.6 | diagnostics |
| duckdb | 1.20001 (`features = ["bundled"]`) | native execution, in tests only: `fossil-sql` runs its plan's queries on it, `fossil-profile` its plan. On arrow 60, as `arrow-schema` is, so a `DuckDB` answer is the profiler's `Fields` as it is |
| wasm-bindgen | =0.2.120 | exact pin; CLI must match |
| wasm-opt (binaryen) | 116 via `cargo install wasm-opt@0.116.1` | NOT apt (ubuntu ships binaryen 108, whose wasm-opt corrupts wasm-bindgen's externref table → `Table.grow(): failed to grow table` instantiating a wasm-bindgen module on Node 20, binaryen #4711; 116 fixes it). `packages/storage/scripts/build-wasm.sh` passes the six wasm32 default features (bulk-memory, sign-ext, mutable-globals, nontrapping-fptoint, reference-types, multivalue — Rust 1.87/LLVM 20). NOT `-all` → no gc/typed-funcref, which break instantiation |
| shex_ast, shacl, rudof_rdf, rudof_iri, prefixmap | rudof-project/rudof by `git` + `rev` (master; crates.io 0.3.50 links tokio unconditionally, the next release does not) | ShEx and SHACL shape documents and the Turtle parser; one git source for all five, `default-features = false` — the defaults (`sparql`) drag in `reqwest`/`tokio` and what wasm32 cannot build |

When bumping: update workspace `Cargo.toml` `[workspace.dependencies]`, run `cargo deny check`,
verify WASM gate, and write the reason down beside the code it affects if it is a major version with
API changes.

## Project Layout

`ls crates/` and `git ls-files packages` are the lists. This is what each one is for.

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
  fossil-sql/           `compile()`: a program as a `Plan` — its `GraphSchema` and a DuckDB query a
                        vertex type (typed columns) and an edge type, the tables GraphAr stores,
                        with its shape documents. fossil's output; sans-IO, the host runs it.
                        `triples()` reads a plan as `(s, type, p, o, datatype, lang)`. Its tests run it on native DuckDB:
                        `tests/programs/`, the walking skeleton, `conformance/`;
                        `examples/quijote` is the paper's example, runnable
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
  fossil-ide/           hover, completion, goto-def, outline — every one asking `def_map` — and
                        `edit`: a change at a type's field as LSP `TextEdit`s, and the JSON Schema
                        a model is held to, holding only the names the program has
  xtask/                `wasm-check` derives the wasm32 subset from the cdylib closure;
                        `catalogue [--check]` regenerates every projection of `catalogue.bnf`.
                        The error catalogue and the wire types in `@fossil-lang/types` are the
                        expect test `tests/wire.rs` (`UPDATE_EXPECT=1`)

packages/               npm-published @fossil-lang/* family (pnpm workspace). A package that loads
                        wasm holds its wasm-bindgen cdylib in `wasm/`, under its own crate name
  wasm/                 wraps fossil-wasm; `runProfiler` is the loop over its `Profiler`
    wasm/               `fossil-wasm`: the workspace under `open` + the tokenizer; `compile()`
                        is `fossil-sql`'s, as wire rows
  types/                `Host` — `connections()` + `credentials(scope, access)` — the one host
                        contract, `StorageCredential`, the `Engine`; `FossilError` over the
                        generated `problem.gen.ts`, and `within`, the one deadline
  storage/              `mount` (scoped DuckDB secret, renewed, refcounted per prefix) and
                        `resolveDocuments`. No host ever signs a URL for fossil
    wasm/               `fossil-storage-wasm`
  codemirror-fossil/    the language layer for CodeMirror 6 — EXTENSIONS behind ONE door,
                        `fossil(program, options)`, keyed on the NAMES the wasm legend ships

conformance/            the W3C R2RML and KG-Construct RML-Core suites, vendored under `suite/`,
                        and one fossil program per case; `fossil-sql/tests/conformance.rs`
grammar.bnf             the syntax, normative
catalogue.bnf           which names exist; every projection is generated
```

fossil writes no graph and runs no query: there is no executor, no native CLI and no
native language server. **Fossil ships no UI** — `packages/codemirror-fossil` is extensions
over somebody else's editor, and the somebody else is `@kanzo-tech/ui`.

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
  beside the code whose claim depends on it.
- **Add a new crate:** `members = ["crates/*", …]` picks up `crates/`; copy the shape of an
  existing peer — a wasm-bindgen cdylib goes in `wasm/` beside the npm package that loads it, and
  is named in `members`; everything else goes under `crates/`. Do not
  record the new crate count anywhere — nothing should have one to update.
- **Run the WASM smoke test:** build the nodejs bindgen target, then
  `node packages/wasm/wasm/test-wasm-workspace.js` — the build precondition is in that file's
  header. `packages/wasm/wasm/tests/workspace.rs` is its native mirror and runs on every PR.
- **There are no apps.** fossil is the backend; the views are `@kanzo-tech/graph` and the rest of kanzo-ui. A second viewer here is the thing `apps/playground` was, and it was deleted for it.

## Anti-patterns

- Using `default-features = true` on rudof crates — be explicit about what you opt into; the
  defaults drag in crates that do not build for wasm32.
- Putting compiler logic in `fossil-base` — it is the trait + db substrate, no business logic.
- Skipping the WASM gate locally. CI catches it eventually but the feedback loop is slower.
- Editing a generated file (`packages/wasm/pkg/*`, `packages/wasm/wasm/pkg/*`, or `target/*`). They are regenerated.
