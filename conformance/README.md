# conformance/ — fossil against the standards' own test suites

Two suites, vendored **unchanged**, and fossil's translation of each case beside them.
`crates/fossil-sql/tests/conformance.rs` compiles every translated program, reads its plan as triples (`fossil_sql::triples`), runs that on
`DuckDB` and compares its triples with the case's expected output; that file lists every case,
the reason a case is not expressible, and the cause a translated case does not match. Run it with
`cargo test -p fossil-sql --test conformance -- --nocapture` for the counts.

**Never edit a file under `suite/`.** A case fossil cannot express is listed in the test with its
reason; a case fossil gets wrong is listed with its cause. Neither is fixed by changing the case.

| directory | source | commit | licence |
|---|---|---|---|
| `r2rml/suite/` | [kg-construct/r2rml-test-cases-support](https://github.com/kg-construct/r2rml-test-cases-support): the `R2RMLTC*` directories, `databases/` and `manifest.ttl` | `976098802e9bb0e297d196b26a4c2e0b95fd7644` (2022-01-13) | Apache-2.0 (`r2rml/suite/LICENSE`) |
| `rml-core/suite/` | [kg-construct/rml-core](https://github.com/kg-construct/rml-core), `test-cases/`: the `RMLTC*` directories, `manifest.ttl` and `metadata.csv` | `304871a73f1f578f9489b350d8ee8af50c39dcb2` (2026-12-02) | CC BY-SA 4.0 (`rml-core/suite/LICENSE`) |

## Where the R2RML cases come from

They are the W3C RDB2RDF Working Group's R2RML test cases (2012). The W3C's own copy — the
`rdb2rdf-tests` repository and `www.w3.org/2001/sw/rdb2rdf/test-cases/` — was not reachable from
the environment this was vendored in, so the cases come from the KG-Construct community group's
repackaging, which carries the same `R2RMLTC*` cases, their databases and the manifest, under
Apache-2.0. The manifest still names the W3C base,
`http://www.w3.org/2001/sw/rdb2rdf/test-cases/`. Only `d016.sql` of the two `d016` variants is
read: it is the one the manifest names.

## Licences

- **R2RML**: Apache-2.0, compatible with fossil's `Apache-2.0 OR MIT`. The programs under
  `r2rml/programs/` are fossil's, under fossil's licence.
- **RML-Core**: CC BY-SA 4.0. The files under `rml-core/suite/` are the KG-Construct community
  group's, with attribution through this README and the commit above. **The programs under
  `rml-core/programs/` are adaptations of those cases and are distributed under CC BY-SA 4.0**,
  not under fossil's licence; nothing else in the repository derives from them.

## How a case runs

- **R2RML** reads a relational database. The harness loads `suite/databases/dNNN.sql` into an
  in-memory `DuckDB`, exports each table to `<table>.parquet` beside a copy of the program, and the
  program reads it with `io.parquet`, so the column types are the ones the DDL declared. Two type
  names are changed on the way in, in the harness and not in the file: `VARBINARY(200)` is `BLOB`
  and `FLOAT`/`REAL` are `DOUBLE` (`export_database` says why).
- **RML-Core** reads the case's own JSON document from `suite/`, by a relative path. An
  iterator `$.students[*]` is `io.json(…, rows = "students")`, the array under that key; `$[*]` is
  the document itself.

The comparison is graph isomorphism: both graphs are canonicalised and compared as sets of triples,
so a blank node's label does not matter. A subject written `_:…` is a blank node, the value of its
key, as an `rr:BlankNode` subject map with a template is; a case with a named graph, or with a fresh
blank node per row and no key, is listed as not expressible. A fossil type
is a shape, declared beside the program in a `ShEx` document under `urn:fossil-conformance:shape/`, and not a class: an `rr:class`
is translated as an `rdf:type` field the mapping writes, like any other predicate-object map, so the
comparison drops nothing.

## Updating a suite

Copy the new commit's files over `suite/` as they are, change the commit here, and run the test:
`listed` fails on a case that appeared or went, and each new case gets a program or a reason.
