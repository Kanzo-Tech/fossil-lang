# Fossil

A statically typed mapping language that turns tables into RDF. Surface syntax is a small DSL (`.fossil`) with bidirectional type
checking — forward from input descriptors (introspected from the source
itself), backward from target shapes (ShEx). Every vertex has one static type,
the shape its mapping declares. It lowers to a typed operator algebra, and
`fossil_sql::artefact` hands a program over as one DuckDB query whose rows are its triples
`(s, type, p, o, datatype, lang)`, with the shape documents beside it. fossil runs nothing: the
host runs the query.

**Status:** alpha. The `@fossil-lang/*` packages are published to npm under the
`alpha` dist-tag, one version per git tag; the surface is still changing.

## Quick look

```bash
cargo check --workspace
cargo test --workspace
cargo xtask wasm-check   # the WASM gate CI runs; xtask derives the crate set
```

The WASM gate has no hand-maintained crate list. `crates/xtask` walks the
dependency closure of the workspace's cdylib crates and checks exactly that
set against `wasm32-unknown-unknown`, which is what
`.github/workflows/ci.yml` runs.

## The language

A mapping declares how sources become a typed graph. Shapes come from a ShEx
document, the source is a constructor, and every reference is qualified by the
binding it came from:

```fossil
type { Character, Mount } := io.shex("quijote.shex")
Person := io.csv("characters.csv")
Name   := io.csv("names.csv")
Beast  := io.csv("mounts.csv")

Characters : Character from Person.join(Name, on = Person.id == Name.who)
    @subject = "http://ex.org/{Person.id}"
    name     = Name.text.lang(Name.lang)
    age      = Person.age
    rides    = Mount(Person.mount)

Mounts : Mount from Beast
    @subject = "http://ex.org/{Beast.id}"
    name     = Beast.name.lang("es")
    species  = Beast.species
```

That is the paper's example, and it is the one example in the repository:
[`crates/fossil-sql/examples/quijote/`](crates/fossil-sql/examples/quijote/) holds it with its
shape document and its three CSV sources, so it runs as it is written. The surface is the one
[`grammar.bnf`](grammar.bnf) specifies, and the grammar is ahead of the parser on purpose — a
production the parser does not implement yet is work outstanding, not an error in the file.

## What runs

fossil compiles; the host runs. `artefact()` — `FossilProgram.artefact()` in
`@fossil-lang/wasm` — is the query a host hands to its DuckDB. There is no native
CLI.

```sh
cargo run -p fossil-sql --example quijote
```

compiles the example, runs its query on a native DuckDB and prints the graph as N-Triples:
Don Quijote and Sancho Panza with their names in two languages, Rocinante and Rucio, and no
`age` for Sancho, whose cell is empty. `crates/fossil-sql/tests/walking_skeleton.rs` asserts
that output triple by triple — not merely that rows came back — and is the test that goes red
if it stops holding. The language itself is proved by the conformance programs under
`crates/fossil-sql/tests/programs/`, which `crates/fossil-sql/tests/programs.rs` compiles and
runs.

## Foundations

- **Operator algebra**:
  typed extension of [Min Oo & Hartig — *An Algebraic
  Foundation for Knowledge Graph Construction*](https://arxiv.org/abs/2503.10385)
  (ESWC 2025 Best Research Award). Fossil's MIR is a conservative typed elaboration
  of their algebra; the untyped projection is operationally equivalent.
- **Shape semantics**: target type checking via [`rudof`](https://github.com/rudof-project/rudof),
  the WESO group's Rust ShEx implementation (Universidad de Oviedo, José Emilio Labra Gayo).
- **Compiler architecture**: Salsa-based incremental queries (rust-analyzer / ty pattern),
  lossless CST via rowan, LSP from day 1.

## Documentation

There is **one** reference:

- [`grammar.bnf`](grammar.bnf) — the language's syntax, normative. The parser implements it; it does
  not describe the parser.
- [`catalogue.bnf`](catalogue.bnf) — which names exist: the `io.` constructors and every stdlib
  function, with the argument for each row in its commentary.
- [`crates/fossil-sql/tests/programs/`](crates/fossil-sql/tests/programs/) — the conformance
  programs. No count here: `crates/fossil-sql/tests/programs.rs` walks the directory, and the
  number this line used to carry was five behind it.

Plus [`CONTRIBUTING.md`](CONTRIBUTING.md) for the dev cycle and commit policy, and
[`CLAUDE.md`](CLAUDE.md) for project memory.

## Citing

[`CITATION.cff`](CITATION.cff) says how to cite fossil, and GitHub shows it as *Cite this
repository*. Every GitHub Release is archived on [Zenodo](https://zenodo.org), which reads its
metadata from [`.zenodo.json`](.zenodo.json) and gives the release a DOI; one concept DOI names
every version, and it is written into both files once the first release is archived.

## License

Dual-licensed under [Apache-2.0](LICENSE-APACHE) OR [MIT](LICENSE-MIT) at your option.
