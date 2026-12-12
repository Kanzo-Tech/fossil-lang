# Fossil

**Statically typed mappings from heterogeneous sources to RDF.** A mapping does not produce an open
graph: it produces a value of a graph type that is known when the mapping is compiled. Fossil makes
that type explicit on both sides. **Input type providers** type the sources from the sources
themselves (CSV, JSON, Parquet, RDF), and **output types** are declared in the program or imported
from a ShEx or SHACL shape document. A program is typed as a function from its sources to a typed
graph, `⊢ P : S₁ × … × Sₙ → Graph⟨G⟩`, and the checker reports every error against that type before
anything runs.

This is the implementation of *Fossil: Statically Typed Mappings from Heterogeneous Sources to RDF*
(ESWC 2027, Research track). It is a compiler, written in Rust, that builds for
`wasm32-unknown-unknown`: the same module runs in a browser and in Node.

## A program

The paper's running example, in [`crates/fossil-sql/examples/quijote/`](crates/fossil-sql/examples/quijote/)
with its shape document and its three CSV files:

```fossil
type { Character, Mount } := io.shex("quijote.shex")

Character(id: Text) := "http://ex.org/{id}"
Mount(id: Text)     := "http://ex.org/{id}"

Person := io.csv("characters.csv")
Name   := io.csv("names.csv")
Beast  := io.csv("mounts.csv")

Characters : Character(Person.id) from Person.join(Name, on = Person.id == Name.who)
    name     = Name.text @ Name.lang
    age      = Person.age
    rides    = Mount(Person.mount)

Mounts : Mount(Beast.id) from Beast
    name     = Beast.name @ "es"
    species  = Beast.species
```

```shex
ex:Character { ex:name rdf:langString + ; ex:age xsd:integer ? ; ex:rides @ex:Mount ? }
ex:Mount     { ex:name rdf:langString + ; ex:species xsd:string }
```

`type { Character, Mount } := io.shex(…)` imports two output types from the shape document.
`Character(id: Text) := "http://ex.org/{id}"` is `Character`'s constructor: the one way a
`Character` is named, from a text column, and it is injective, so two ids are two characters. Each
`io.csv` binding is a source whose row type the input provider reads from the file: its columns and
their types. A mapping `Characters : Character(Person.id) from …` writes values of the output type
`Character`, one per row of its relation, named by the constructor applied to the row, and each
property is checked against the shape: `name` must be a language-tagged string and may repeat,
`age` is optional, and `rides` must be a reference to a `Mount`. `Mount(Person.mount)` is that
reference: `Mount`'s constructor applied to a column, the IRI the `Mounts` mapping names its rows
with.

```sh
cargo run -p fossil-sql --example quijote
```

compiles it, runs the query and prints the graph as N-Triples. The output has fifteen triples:
Don Quijote and Sancho Panza with their names in Spanish and English, Rocinante and Rucio, and no
`age` for Sancho, whose cell is empty.

A program that does not fit its types is refused before it runs, with the source and the shape it
contradicts. This one maps a text column onto a `xsd:float` property
([`errors/type/property-mismatch`](crates/fossil-sql/tests/programs/errors/type/property-mismatch)):

```
  × `total` expects Float, and this is Text
   ╭─[program.fossil:7:16]
 7 │     total    = Purchase.reference
   ·                ─────────┬────────
   ·                         ╰── `Purchase.reference` is Text
   ╰────
  help: `Purchase.amount` fits a Float. If `reference` really holds the value,
        `parse.float(Purchase.reference)` converts it.
```

## The language

- **Sources** are bindings to an input provider: `io.csv`, `io.json`, `io.parquet` and `io.rdf`.
  Each one types its source from the source itself, so every column a mapping reads has a type.
  The relation a mapping reads is built with `where`, `join`, `union`, `select`, `distinct` and
  `group_by`.
- **Output types** are imported from a shape document (`io.shex`, `io.shacl`), and only from one:
  a program declares no type, so the shapes of the graph are a standard artefact that travels
  with it.
- **Constructors** give each type its identity: `Person(id: Int) := "http://ex.org/{id}"`, typed
  parameters and an IRI template the checker holds to be injective. A mapping header and an edge
  apply it to columns, `Person(User.id)`.
- **Mappings** apply their type's constructor and give each property an expression over the
  relation. Cardinality comes from the type: `none` is `Option`'s empty case, and it is only
  accepted where the shape allows zero values. A text in a language is `e @ t`, the value and its
  tag, `name = Beast.name @ "es"`.

[`grammar.bnf`](grammar.bnf) is the syntax, normative. [`catalogue.bnf`](catalogue.bnf) lists every
provider and every library function with its signature, and the compiler's tables are generated
from it.

## Compilation

A program is compiled incrementally, query by query, over a lossless syntax tree. It is lowered to
a typed operator algebra that extends the mapping algebra of Min Oo and Hartig (ESWC 2025), and
the algebra is compiled to a **plan**: the graph's schema and one DuckDB query for each of its
tables — a vertex type's subjects with a typed column a property, an edge type's pairs — the tables
GraphAr stores, with the shape documents beside them (`fossil_sql::compile`). Read as RDF, the plan is
a query a vertex type whose rows are `(s, type, p, o, datatype, lang)` (`fossil_sql::triples`). Fossil itself reads no data and runs nothing: the host runs the queries on
its own DuckDB, native or WebAssembly. The npm packages in [`packages/`](packages/) are that host
side for the browser.

## What is checked

Every claim below is a test that runs in CI.

| claim | checked by |
| --- | --- |
| The example produces exactly its graph | `crates/fossil-sql/tests/walking_skeleton.rs` compares all fifteen triples, by content |
| Programs that type-check run, and programs that do not are refused with the right error | Every program under [`crates/fossil-sql/tests/programs/`](crates/fossil-sql/tests/programs/) is compiled and its query run on DuckDB. Those under `errors/` must be refused, and each keeps its expected diagnostic in `expected/diagnostic.txt` |
| No property is lost in silence | The same test: every property a mapping writes is lowered, or an error covers it |
| Fossil agrees with the standards' test suites | The W3C R2RML test cases and the KG-Construct RML-Core test cases, vendored unchanged in [`conformance/`](conformance/). Each case is translated once into a Fossil program and its triples compared with the expected output by graph isomorphism. A case Fossil cannot express is listed with the reason, and a case it gets wrong is listed with the cause ([`conformance.rs`](crates/fossil-sql/tests/conformance.rs)) |
| ShExC and SHACL say the same | `crates/fossil-sql/tests/shapes.rs` writes each program's declared types in both languages, reads each back, and compares them shape by shape |
| The compiler runs in WebAssembly | `cargo xtask wasm-check` builds every crate the WebAssembly modules depend on for `wasm32-unknown-unknown` |

## Reproducing the evaluation

Requires Rust (the version in `rust-toolchain.toml`). The tests build DuckDB from source, and the
conformance cases that read JSON or Parquet download those DuckDB extensions on first use. The
paper's figures were measured at fossil commit `9e368b3`.

**RQ2 (ii), the R2RML and RML-Core test suites**, run here. The command prints how many cases pass,
how many cannot be expressed and why, and the one that fails:

```sh
cargo test -p fossil-sql --test conformance -- --nocapture
```

**RQ1 (Table 4, when each defect is reported) and RQ2 (i) and RQ3 (GTFS-Madrid-Bench)** run in
the benchmark harness, [`rdf-bench`](https://anonymous.4open.science/r/rdf-bench-6BD7/), a separate
repository with its own README (`mapping/`). It
builds a native host for this compiler pinned to `9e368b3`, installs RMLMapper 8.1.0, SDM-RDFizer
4.7.5.15.4.1 and Morph-KGC 2.10.0, and writes `results/defects.json` and `results/mapping.json`, the
files every figure of Section 7 is copied from. From its root:

```sh
bash mapping/setup.sh                                   # the three RML processors
(cd mapping/driver && cargo build --release)            # this compiler's host, at 9e368b3
mapping/.tools/venv/bin/python mapping/defects/defects.py --tools mapping/.tools   # Table 4
python3 mapping/run.py --tools mapping/.tools --workloads gtfs --sizes 1 --repeat 3
python3 mapping/record.py mapping/results > results/mapping.json                   # GTFS
```

**Everything else** in the table above:

```sh
cargo run -p fossil-sql --example quijote               # the paper's example
cargo test --workspace                                  # every test
cargo xtask wasm-check                                  # the WebAssembly build
```

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs these. The npm packages need Node 20,
pnpm 9 and `wasm-bindgen-cli` 0.2.120: `pnpm install && pnpm build:wasm && pnpm build && pnpm test`,
as [`pnpm-ci.yml`](.github/workflows/pnpm-ci.yml) runs it.

## License

Dual-licensed under [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option. The
programs under `conformance/rml-core/programs/` adapt the RML-Core test cases and are distributed
under CC BY-SA 4.0, as [`conformance/README.md`](conformance/README.md) explains.
