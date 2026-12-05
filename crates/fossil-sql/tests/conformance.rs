//! **fossil against the standards' own test suites.** Every case of the W3C
//! RDB2RDF R2RML test suite and of the KG-Construct RML-Core test cases
//! (`conformance/`, vendored unchanged) is translated ONCE into a fossil
//! program, and the triples of its [`artefact`] query, run on `DuckDB`, are
//! compared with the case's expected output as RDF terms. A case fossil cannot
//! express is listed below with the reason, one line each; a case whose
//! expected outcome is an error is held to a refusal: the compile, the
//! artefact or the query. A translated case that does not give the expected
//! output is listed as [`Fails`] with the cause, and held to failing: the
//! change that fixes fossil moves it to [`Run`].
//!
//! # How a case runs
//!
//! - **R2RML** cases read a relational database. Its DDL
//!   (`suite/databases/dNNN.sql`) is loaded into an in-memory `DuckDB`, and
//!   each table exported to `<table>.parquet` beside a copy of the program, so
//!   the program reads the tables with the SQL types they were declared with
//!   (`io.parquet`); CSV would make the reader guess them again. Two types
//!   of the suite's SQL are renamed on the way in, and [`export_database`]
//!   says which and why.
//! - **RML-Core** cases read the case's own JSON file, from the vendored case
//!   directory.
//!
//! The comparison is set equality of triples, each term as RDF defines it: an
//! IRI, or a literal's lexical form with its datatype or language tag. That is
//! graph isomorphism for graphs without blank nodes, and every case whose
//! expected output has one is listed as not expressible (fossil's subjects are
//! IRIs). An expected output in a named graph is listed the same way: the
//! query answers triples, with no graph.
//!
//! **The one departure from isomorphism: a subject with no class.** Every
//! declared fossil type has an `@iri`, its class, and every subject it makes
//! is written `rdf:type` it. A case whose subject map names no class is
//! translated with a class under [`NO_CLASS`], and those `rdf:type` triples,
//! and nothing else, are dropped before the comparison. The report counts the
//! passing cases that needed it.
//!
//! # What it does NOT prove
//!
//! - **That the R2RML or RML document and the fossil program mean the same.**
//!   The translation is by hand, once, and reviewed as code.
//! - **Engines other than `DuckDB`.** The query is `DuckDB`'s dialect.
//! - **The engine's own output.** This is `fossil-sql`'s query; the engine is
//!   held to it by `fossil-exec/tests/oracle.rs`.

#![allow(clippy::future_not_send)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow_schema::Fields;
use fossil_base::test_support::NativeSystem;
use fossil_base::{FossilDb, SourceFile, System};
use fossil_profile::{Options, Rows, Source};
use fossil_sql::artefact;
use oxrdf::{Literal, NamedNode, Term};

/// What a case is, for fossil.
enum Case {
    /// Translated: the program, run and compared with the expected output.
    Run(&'static str),
    /// Translated, and the expected outcome is an error: the program, which
    /// must be refused (compile, artefact or query).
    Refused(&'static str),
    /// Not expressible in fossil, and why.
    Not(&'static str),
    /// Translated, run, and known not to give the expected output, and why.
    /// The test holds it to failing, so the fix that makes it pass moves it to
    /// [`Run`] in the same change.
    Fails(&'static str, &'static str),
}
use Case::{Fails, Not, Refused, Run};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// The class a translation gives a type whose case names none; its `rdf:type`
/// triples are dropped before the comparison.
const NO_CLASS: &str = "urn:fossil-conformance:no-class:";

// ---------------------------------------------------------------- reasons
const BLANK: &str =
    "a blank node: fossil's subjects are IRIs from a template, and it writes no blank node";
const GRAPH: &str =
    "a named graph: the query answers triples, and fossil has no graph to put one in";
const SQL_QUERY: &str = "an `rr:sqlQuery` in SQL fossil does not have: a program reads tables, and its relational operators are fossil's own";
const MAPPING_FORM: &str =
    "the error is in the R2RML document's own form, which a fossil program has no counterpart of";
const CASE_FOLD: &str = "an SQL identifier folded to upper case unless quoted: fossil names a column exactly as it is written";
const COUNT: &str = "an aggregate fossil does not have: `COUNT`";
const BINARY: &str = "a binary column, written in hexadecimal: fossil has no binary type";
// ------------------------------------------------------- why a case fails
const IRI_SAFE: &str =
    "a template's value is not percent-encoded: R2RML §7.3 and RML-Core write it IRI-safe";
const DOUBLE_FORM: &str =
    "an `xsd:double` written as `DuckDB` prints it (`30.0`), not in its canonical form (`3.0E1`)";
const LANG_TAG: &str =
    "a language tag is not checked: `english` is well-formed BCP 47, and not a tag";
const CHAR_PAD: &str = "`DuckDB`'s `CHAR(n)` is `VARCHAR`, so the value is not blank-padded: the harness's database, not fossil";
const COND_SLOT: &str = "the checker types a ternary's condition against the slot it sits in: `Row.job == \"CLERK\"` in an IRI's slot compares `String` with `Uri`";

const DIRECT: &str = "the Direct Mapping, not R2RML: there is no mapping to translate";
const ITERATOR: &str = "a JSONPath iterator below the root: `io.json` reads a document that is an array of objects, and fossil has no iterator";
const NO_SOURCE: &str = "a mapping with no logical source: every fossil mapping reads one";
const DATATYPE_MAP: &str = "a datatype taken from the data or from the mapping in place of the column's type: fossil's datatype is the field's type";
const BASE_IRI: &str = "an IRI made relative and resolved against the base: fossil writes absolute IRIs, from a template or a column";

/// The R2RML suite, in the manifest's order.
const R2RML: &[(&str, Case)] = &[
    ("R2RMLTC0000", Run("R2RMLTC0000.fossil")),
    ("R2RMLTC0001a", Run("R2RMLTC0001a.fossil")),
    ("R2RMLTC0001b", Not(BLANK)),
    ("R2RMLTC0002a", Run("R2RMLTC0002a.fossil")),
    ("R2RMLTC0002b", Not(BLANK)),
    ("R2RMLTC0002c", Refused("R2RMLTC0002c.fossil")),
    ("R2RMLTC0002d", Not(BLANK)),
    ("R2RMLTC0002e", Refused("R2RMLTC0002e.fossil")),
    ("R2RMLTC0002f", Not(CASE_FOLD)),
    ("R2RMLTC0002g", Not(SQL_QUERY)),
    ("R2RMLTC0002h", Not(SQL_QUERY)),
    ("R2RMLTC0002i", Run("R2RMLTC0002i.fossil")),
    ("R2RMLTC0002j", Run("R2RMLTC0002j.fossil")),
    ("R2RMLTC0003b", Run("R2RMLTC0003b.fossil")),
    ("R2RMLTC0003c", Run("R2RMLTC0003c.fossil")),
    ("R2RMLTC0004a", Run("R2RMLTC0004a.fossil")),
    ("R2RMLTC0004b", Not(MAPPING_FORM)),
    ("R2RMLTC0005a", Fails("R2RMLTC0005a.fossil", DOUBLE_FORM)),
    ("R2RMLTC0005b", Not(DIRECT)),
    ("R2RMLTC0006a", Not(GRAPH)),
    ("R2RMLTC0007a", Run("R2RMLTC0007a.fossil")),
    ("R2RMLTC0007b", Not(GRAPH)),
    ("R2RMLTC0007c", Run("R2RMLTC0007c.fossil")),
    ("R2RMLTC0007d", Run("R2RMLTC0007d.fossil")),
    ("R2RMLTC0007e", Not(GRAPH)),
    ("R2RMLTC0007f", Not(GRAPH)),
    ("R2RMLTC0007g", Run("R2RMLTC0007g.fossil")),
    ("R2RMLTC0007h", Not(GRAPH)),
    ("R2RMLTC0008a", Not(GRAPH)),
    ("R2RMLTC0008b", Fails("R2RMLTC0008b.fossil", IRI_SAFE)),
    ("R2RMLTC0008c", Fails("R2RMLTC0008c.fossil", IRI_SAFE)),
    ("R2RMLTC0009a", Run("R2RMLTC0009a.fossil")),
    ("R2RMLTC0009b", Not(GRAPH)),
    ("R2RMLTC0009c", Fails("R2RMLTC0009c.fossil", IRI_SAFE)),
    ("R2RMLTC0009d", Not(COUNT)),
    ("R2RMLTC0010a", Run("R2RMLTC0010a.fossil")),
    ("R2RMLTC0010b", Fails("R2RMLTC0010b.fossil", IRI_SAFE)),
    ("R2RMLTC0010c", Fails("R2RMLTC0010c.fossil", IRI_SAFE)),
    ("R2RMLTC0011a", Run("R2RMLTC0011a.fossil")),
    ("R2RMLTC0011b", Run("R2RMLTC0011b.fossil")),
    ("R2RMLTC0012a", Not(BLANK)),
    ("R2RMLTC0012b", Not(BLANK)),
    ("R2RMLTC0012c", Not(MAPPING_FORM)),
    ("R2RMLTC0012d", Not(MAPPING_FORM)),
    ("R2RMLTC0012e", Not(DIRECT)),
    ("R2RMLTC0013a", Fails("R2RMLTC0013a.fossil", IRI_SAFE)),
    ("R2RMLTC0014a", Not(BLANK)),
    ("R2RMLTC0014b", Not(BLANK)),
    ("R2RMLTC0014c", Not(BLANK)),
    ("R2RMLTC0014d", Fails("R2RMLTC0014d.fossil", COND_SLOT)),
    ("R2RMLTC0015a", Run("R2RMLTC0015a.fossil")),
    ("R2RMLTC0015b", Fails("R2RMLTC0015b.fossil", LANG_TAG)),
    ("R2RMLTC0016a", Run("R2RMLTC0016a.fossil")),
    ("R2RMLTC0016b", Fails("R2RMLTC0016b.fossil", DOUBLE_FORM)),
    ("R2RMLTC0016c", Run("R2RMLTC0016c.fossil")),
    ("R2RMLTC0016d", Run("R2RMLTC0016d.fossil")),
    ("R2RMLTC0016e", Not(BINARY)),
    ("R2RMLTC0018a", Fails("R2RMLTC0018a.fossil", CHAR_PAD)),
    ("R2RMLTC0019a", Not(BASE_IRI)),
    ("R2RMLTC0019b", Not(BASE_IRI)),
    ("R2RMLTC0020a", Not(BASE_IRI)),
    ("R2RMLTC0020b", Not(BASE_IRI)),
];

/// The RML-Core cases, by directory.
const RML_CORE: &[(&str, Case)] = &[
    ("RMLTC0000-JSON", Not(ITERATOR)),
    ("RMLTC0001a-JSON", Not(ITERATOR)),
    ("RMLTC0001b-JSON", Not(ITERATOR)),
    ("RMLTC0002a-JSON", Not(ITERATOR)),
    ("RMLTC0002b-JSON", Not(ITERATOR)),
    ("RMLTC0002e-JSON", Not(ITERATOR)),
    ("RMLTC0002g-JSON", Not(ITERATOR)),
    ("RMLTC0003c-JSON", Not(ITERATOR)),
    ("RMLTC0004a-JSON", Not(ITERATOR)),
    ("RMLTC0004b-JSON", Not(ITERATOR)),
    ("RMLTC0005a-JSON", Not(ITERATOR)),
    ("RMLTC0006a-JSON", Not(ITERATOR)),
    ("RMLTC0007a-JSON", Not(ITERATOR)),
    ("RMLTC0007b-JSON", Not(ITERATOR)),
    ("RMLTC0007c-JSON", Not(ITERATOR)),
    ("RMLTC0007d-JSON", Not(ITERATOR)),
    ("RMLTC0007e-JSON", Not(ITERATOR)),
    ("RMLTC0007f-JSON", Not(ITERATOR)),
    ("RMLTC0007g-JSON", Not(ITERATOR)),
    ("RMLTC0007h-JSON", Not(ITERATOR)),
    ("RMLTC0008a-JSON", Not(ITERATOR)),
    ("RMLTC0008b-JSON", Not(ITERATOR)),
    ("RMLTC0008c-JSON", Not(ITERATOR)),
    ("RMLTC0009a-JSON", Not(ITERATOR)),
    ("RMLTC0009b-JSON", Not(ITERATOR)),
    ("RMLTC0010a-JSON", Not(ITERATOR)),
    ("RMLTC0010b-JSON", Not(ITERATOR)),
    ("RMLTC0010c-JSON", Not(ITERATOR)),
    ("RMLTC0011b-JSON", Not(ITERATOR)),
    ("RMLTC0012a-JSON", Not(ITERATOR)),
    ("RMLTC0012b-JSON", Not(ITERATOR)),
    ("RMLTC0012c-JSON", Not(ITERATOR)),
    ("RMLTC0012d-JSON", Not(ITERATOR)),
    ("RMLTC0012e-JSON", Not(BLANK)),
    ("RMLTC0013a-JSON", Not(ITERATOR)),
    ("RMLTC0015a-JSON", Not(ITERATOR)),
    ("RMLTC0015b-JSON", Not(ITERATOR)),
    ("RMLTC0019a-JSON", Not(ITERATOR)),
    ("RMLTC0019b-JSON", Not(ITERATOR)),
    ("RMLTC0020a-JSON", Not(ITERATOR)),
    ("RMLTC0021a-JSON", Not(ITERATOR)),
    ("RMLTC0022a-JSON", Not(ITERATOR)),
    ("RMLTC0022b-JSON", Not(DATATYPE_MAP)),
    ("RMLTC0022c-JSON", Not(DATATYPE_MAP)),
    ("RMLTC0022d-JSON", Run("RMLTC0022d-JSON.fossil")),
    ("RMLTC0022e-JSON", Not(DATATYPE_MAP)),
    ("RMLTC0023a-JSON", Not(ITERATOR)),
    ("RMLTC0023b-JSON", Not(ITERATOR)),
    ("RMLTC0023c-JSON", Not(ITERATOR)),
    ("RMLTC0023d-JSON", Not(ITERATOR)),
    ("RMLTC0023e-JSON", Not(ITERATOR)),
    ("RMLTC0023f-JSON", Not(ITERATOR)),
    ("RMLTC0024a-JSON", Not(ITERATOR)),
    ("RMLTC0025a-JSON", Not(ITERATOR)),
    ("RMLTC0025b-JSON", Not(ITERATOR)),
    ("RMLTC0025c-JSON", Not(ITERATOR)),
    ("RMLTC0026a-JSON", Not(ITERATOR)),
    ("RMLTC0026b-JSON", Not(ITERATOR)),
    ("RMLTC0026c-JSON", Not(ITERATOR)),
    ("RMLTC0026d-JSON", Not(ITERATOR)),
    ("RMLTC0027a-JSON", Not(ITERATOR)),
    ("RMLTC0027b-JSON", Not(ITERATOR)),
    ("RMLTC0027c-JSON", Not(ITERATOR)),
    ("RMLTC0027d-JSON", Not(ITERATOR)),
    ("RMLTC0028a-JSON", Run("RMLTC0028a-JSON.fossil")),
    ("RMLTC0028b-JSON", Not(GRAPH)),
    ("RMLTC0028c-JSON", Run("RMLTC0028c-JSON.fossil")),
    ("RMLTC0029a-JSON", Run("RMLTC0029a-JSON.fossil")),
    ("RMLTC0030a-JSON", Not(ITERATOR)),
    ("RMLTC0030b-JSON", Not(ITERATOR)),
    ("RMLTC0030c-JSON", Not(ITERATOR)),
    ("RMLTC0030d-JSON", Not(ITERATOR)),
    ("RMLTC0030e-JSON", Not(ITERATOR)),
    ("RMLTC0030f-JSON", Not(ITERATOR)),
    ("RMLTC0031a-JSON", Run("RMLTC0031a-JSON.fossil")),
    ("RMLTC0031b-JSON", Run("RMLTC0031b-JSON.fossil")),
    ("RMLTC0031c-JSON", Run("RMLTC0031c-JSON.fossil")),
    ("RMLTC0032a", Not(NO_SOURCE)),
    ("RMLTC0032b", Not(NO_SOURCE)),
    ("RMLTC0032c", Not(NO_SOURCE)),
    ("RMLTC0032d", Not(BLANK)),
    ("RMLTC0033a-JSON", Run("RMLTC0033a-JSON.fossil")),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

// ---------------------------------------------------------------- the host

/// One query's answer on `conn`: the fields of its answer and every cell as
/// text, what the profiler reads.
fn answer(conn: &duckdb::Connection, sql: &str) -> duckdb::Result<(Fields, Rows)> {
    let mut stmt = conn.prepare(sql)?;
    let fields = stmt.query_arrow([])?.get_schema().fields().clone();
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let n = row.as_ref().column_count();
        out.push(
            (0..n)
                .map(|i| row.get::<_, Option<String>>(i))
                .collect::<duckdb::Result<_>>()?,
        );
    }
    Ok((fields, out))
}

/// The program at `path`, its sources described on `DuckDB` and its shape
/// documents read: what an editor holds before it asks for the artefact.
fn open(path: &Path) -> (FossilDb, SourceFile) {
    let text = std::fs::read_to_string(path).expect("the program");
    let system: Arc<dyn System> = Arc::new(NativeSystem::with_providers(
        fossil_hir::providers::PROVIDERS,
    ));
    let mut db = FossilDb::new(system);
    let file = SourceFile::new(&db, text, path.to_string_lossy().into_owned());
    let mut seen = BTreeSet::new();
    let sources: Vec<Source> = fossil_hir::lineage::inputs(&db, file)
        .into_iter()
        .filter_map(|input| {
            let format = input.format.as_deref()?.to_string();
            fossil_profile::native_reader(&format)?;
            let binding = input.binding.clone()?;
            if !Path::new(&input.location).is_file() || !seen.insert(input.key.clone()) {
                return None;
            }
            Some(Source {
                binding: binding.as_str().into(),
                key: input.key.as_str().into(),
                location: input.location.clone(),
                format,
                option: input.option.clone(),
                etag: String::new(),
            })
        })
        .collect();
    if !sources.is_empty() {
        let conn = duckdb::Connection::open_in_memory().expect("duckdb");
        let profile = fossil_profile::run(sources, Options::TYPES, |sql| {
            answer(&conn, sql).map_err(|e| e.to_string())
        });
        for source in profile.sources {
            fossil_base::describe_columns(&mut db, source.descriptor);
        }
    }
    fossil_hir::documents::register_missing_documents(&mut db, file, &|db, location| {
        db.system()
            .read_file(Path::new(location))
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    });
    (db, file)
}

/// A program's triples: compiled, its artefact asked for, and the query run.
/// `Err` says which of the three refused.
fn triples(program: &Path) -> Result<BTreeSet<String>, String> {
    let (db, file) = open(program);
    let errors: Vec<String> = fossil_mir::program_diagnostics(&db, file)
        .into_iter()
        .filter(|d| d.severity == fossil_graph_schema::Severity::Error)
        .map(|d| d.message())
        .collect();
    if !errors.is_empty() {
        return Err(format!("compile: {}", errors.join("; ")));
    }
    let artefact = artefact(&db, file).map_err(|e| format!("artefact: {e}"))?;
    let conn = duckdb::Connection::open_in_memory().expect("duckdb");
    let mut stmt = conn
        .prepare(&artefact.sql)
        .map_err(|e| format!("query: {e}"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|e| format!("query: {e}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("query: {e}"))?;
    rows.into_iter()
        .map(|(s, p, o, datatype, lang)| {
            let object: Term = match (datatype, lang) {
                (None, _) => NamedNode::new(&o)
                    .map_err(|e| format!("term: an object IRI `{o}`: {e}"))?
                    .into(),
                (Some(_), Some(lang)) => Literal::new_language_tagged_literal(&o, &lang)
                    .map_err(|e| format!("term: a language tag `{lang}`: {e}"))?
                    .into(),
                (Some(dt), None) => Literal::new_typed_literal(
                    &o,
                    NamedNode::new(&dt).map_err(|e| format!("term: a datatype `{dt}`: {e}"))?,
                )
                .into(),
            };
            let s = NamedNode::new(&s).map_err(|e| format!("term: a subject IRI `{s}`: {e}"))?;
            let p = NamedNode::new(&p).map_err(|e| format!("term: a predicate IRI `{p}`: {e}"))?;
            Ok(format!("{s} {p} {object} ."))
        })
        .collect()
}

/// The expected output, one triple per line in the default graph.
fn expected(path: &Path) -> BTreeSet<String> {
    let text = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    oxttl::NQuadsParser::new()
        .for_slice(&text)
        .map(|q| {
            let q = q.unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(
                q.graph_name.is_default_graph(),
                "{}: a named graph, which a translated case cannot have",
                path.display()
            );
            format!("{} {} {} .", q.subject, q.predicate, q.object)
        })
        .collect()
}

/// What one case came to.
enum Outcome {
    /// The triples are the expected ones; `true` when [`NO_CLASS`] triples
    /// were dropped to make them so.
    Pass(bool),
    Fail(String),
    NotExpressible,
}

fn compare(id: &str, got: Result<BTreeSet<String>, String>, want: &BTreeSet<String>) -> Outcome {
    match got {
        Err(e) => Outcome::Fail(e),
        Ok(all) => {
            let got: BTreeSet<String> = all
                .iter()
                .filter(|t| !t.contains(&format!("<{RDF_TYPE}> <{NO_CLASS}")))
                .cloned()
                .collect();
            if &got == want {
                return Outcome::Pass(got.len() != all.len());
            }
            let mut msg = String::new();
            for t in want.difference(&got) {
                let _ = write!(msg, "\n      missing  {t}");
            }
            for t in got.difference(want) {
                let _ = write!(msg, "\n      extra    {t}");
            }
            let _ = id;
            Outcome::Fail(format!("different triples:{msg}"))
        }
    }
}

// ---------------------------------------------------------------- R2RML

/// `<#case>`'s database and expected output, read from the manifest.
fn r2rml_manifest() -> BTreeMap<String, (String, Option<String>)> {
    let path = root().join("r2rml/suite/manifest.ttl");
    let text = std::fs::read(&path).expect("the R2RML manifest");
    let base = "http://www.w3.org/2001/sw/rdb2rdf/test-cases/";
    let mut database = BTreeMap::new();
    let mut output = BTreeMap::new();
    for t in oxttl::TurtleParser::new()
        .with_base_iri(base)
        .expect("a base")
        .for_slice(&text)
    {
        let t = t.expect("the manifest parses");
        let s = t.subject.to_string();
        let id = s
            .trim_start_matches('<')
            .trim_end_matches('>')
            .rsplit('#')
            .next()
            .unwrap_or("")
            .to_string();
        match t.predicate.as_str() {
            "http://purl.org/NET/rdb2rdf-test#database" => {
                let d = t.object.to_string();
                let d = d
                    .trim_end_matches('>')
                    .rsplit('#')
                    .next()
                    .unwrap_or("")
                    .to_string();
                database.insert(id, d);
            }
            "http://purl.org/NET/rdb2rdf-test#output" => {
                if let Term::Literal(l) = t.object {
                    output.insert(id, l.value().to_string());
                }
            }
            _ => {}
        }
    }
    database
        .into_iter()
        .map(|(id, d)| {
            let o = output.get(&id).cloned();
            (id, (d, o))
        })
        .collect()
}

/// The case's database loaded into `DuckDB` and every table written as
/// `<dir>/<table>.parquet`.
fn export_database(sql: &Path, dir: &Path) -> Result<(), String> {
    // The suite's SQL is read by `DuckDB` with two words changed, both types
    // whose meaning there is not the reference implementation's:
    // `VARBINARY(n)` (`d016`), whose length `DuckDB` does not take, is `BLOB`;
    // and `FLOAT` and `REAL` (`d005`, `d012`, `d016`), single precision in
    // `DuckDB`, are `DOUBLE`, the precision the expected `xsd:double` values
    // were written from.
    let ddl = std::fs::read_to_string(sql)
        .map_err(|e| e.to_string())?
        .replace("VARBINARY(200)", "BLOB")
        .replace(" FLOAT,", " DOUBLE,")
        .replace(" FLOAT)", " DOUBLE)")
        .replace(" REAL,", " DOUBLE,");
    let conn = duckdb::Connection::open_in_memory().expect("duckdb");
    conn.execute_batch(&ddl)
        .map_err(|e| format!("the database does not load: {e}"))?;
    let tables: Vec<String> = conn
        .prepare("SELECT table_name FROM information_schema.tables WHERE table_schema = 'main'")
        .and_then(|mut s| {
            s.query_map([], |r| r.get::<_, String>(0))?
                .collect::<duckdb::Result<_>>()
        })
        .map_err(|e| e.to_string())?;
    for table in tables {
        let file = dir.join(format!("{table}.parquet"));
        conn.execute_batch(&format!(
            "COPY \"{}\" TO '{}' (FORMAT parquet)",
            table.replace('"', "\"\""),
            file.display()
        ))
        .map_err(|e| format!("`{table}` does not export: {e}"))?;
    }
    Ok(())
}

fn run_r2rml(
    id: &str,
    case: &Case,
    manifest: &BTreeMap<String, (String, Option<String>)>,
) -> Outcome {
    let (database, output) = manifest
        .get(id)
        .unwrap_or_else(|| panic!("{id} is not in the manifest"));
    let (program, refused) = match case {
        Not(_) => return Outcome::NotExpressible,
        Run(p) => (p, false),
        Refused(p) => (p, true),
        Fails(p, _) => (p, output.is_none()),
    };
    let suite = root().join("r2rml/suite");
    let dir = tempfile::tempdir().expect("a directory");
    if let Err(e) = export_database(&suite.join(format!("databases/{database}.sql")), dir.path()) {
        return Outcome::Fail(e);
    }
    let copy = dir.path().join(program);
    std::fs::copy(root().join("r2rml/programs").join(program), &copy).expect("copy the program");
    let got = triples(&copy);
    if refused {
        return match got {
            Err(e) if !e.starts_with("term:") => {
                eprintln!(
                    "  refused {id}, as it must: {}",
                    e.lines().next().unwrap_or_default()
                );
                Outcome::Pass(false)
            }
            Err(e) => Outcome::Fail(format!(
                "expected a refusal, and it wrote a term RDF refuses ({e})"
            )),
            Ok(t) => Outcome::Fail(format!(
                "expected a refusal, and it wrote {} triples",
                t.len()
            )),
        };
    }
    let output = output
        .as_deref()
        .unwrap_or_else(|| panic!("{id} has no expected output"));
    compare(id, got, &expected(&suite.join(id).join(output)))
}

// ---------------------------------------------------------------- RML-Core

fn run_rml_core(id: &str, case: &Case) -> Outcome {
    let output = root().join("rml-core/suite").join(id).join("output.nq");
    let (program, refused) = match case {
        Not(_) => return Outcome::NotExpressible,
        Run(p) => (p, false),
        Refused(p) => (p, true),
        Fails(p, _) => (p, !output.exists()),
    };
    let got = triples(&root().join("rml-core/programs").join(program));
    if refused {
        return match got {
            Err(e) if !e.starts_with("term:") => {
                eprintln!(
                    "  refused {id}, as it must: {}",
                    e.lines().next().unwrap_or_default()
                );
                Outcome::Pass(false)
            }
            Err(e) => Outcome::Fail(format!(
                "expected a refusal, and it wrote a term RDF refuses ({e})"
            )),
            Ok(t) => Outcome::Fail(format!(
                "expected a refusal, and it wrote {} triples",
                t.len()
            )),
        };
    }
    compare(id, got, &expected(&output))
}

// ---------------------------------------------------------------- the report

fn report(
    suite: &str,
    cases: &[(&str, Case)],
    run: impl Fn(&str, &Case) -> Outcome,
) -> (usize, Vec<String>) {
    let (mut pass, mut classless, mut not, mut known, mut failed) = (0, 0, 0, 0, Vec::new());
    let mut why_not: BTreeMap<&str, usize> = BTreeMap::new();
    for (id, case) in cases {
        match (run(id, case), case) {
            (Outcome::Pass(_), Fails(_, cause)) => {
                failed.push(format!("{id}: passes, and is listed as failing ({cause})"));
            }
            (Outcome::Pass(dropped), _) => {
                pass += 1;
                classless += usize::from(dropped);
            }
            (Outcome::NotExpressible, Not(reason)) => {
                not += 1;
                *why_not.entry(reason).or_default() += 1;
            }
            (Outcome::NotExpressible, _) => unreachable!("only `Not` is not expressible"),
            (Outcome::Fail(why), Fails(_, cause)) => {
                known += 1;
                eprintln!(
                    "  known {id} ({cause}): {}",
                    why.lines().next().unwrap_or_default()
                );
            }
            (Outcome::Fail(why), _) => failed.push(format!("{id}: {why}")),
        }
    }
    eprintln!(
        "{suite}: {} cases, {pass} pass ({classless} of them with no class), {known} fail as listed, {not} not expressible, {} unexpected",
        cases.len(),
        failed.len()
    );
    for (reason, n) in &why_not {
        eprintln!("  not expressible ×{n}: {reason}");
    }
    for f in &failed {
        eprintln!("  FAIL {f}");
    }
    (pass, failed)
}

/// Every case of the suite is listed here, and the list is the manifest's.
fn listed(suite: &str, cases: &[(&str, Case)], ids: &BTreeSet<String>) {
    let listed: BTreeSet<String> = cases.iter().map(|(id, _)| (*id).to_string()).collect();
    assert_eq!(
        &listed, ids,
        "{suite}: the cases listed are not the manifest's"
    );
    assert_eq!(listed.len(), cases.len(), "{suite}: a case is listed twice");
}

#[test]
fn r2rml() {
    let manifest = r2rml_manifest();
    listed("R2RML", R2RML, &manifest.keys().cloned().collect());
    let (_, failed) = report("R2RML", R2RML, |id, case| run_r2rml(id, case, &manifest));
    assert!(failed.is_empty(), "{} R2RML case(s) fail", failed.len());
}

#[test]
fn rml_core() {
    let ids: BTreeSet<String> = std::fs::read_dir(root().join("rml-core/suite"))
        .expect("the RML-Core suite")
        .filter_map(|e| {
            let e = e.ok()?;
            let name = e.file_name().into_string().ok()?;
            (e.path().is_dir() && name.starts_with("RMLTC")).then_some(name)
        })
        .collect();
    listed("RML-Core", RML_CORE, &ids);
    let (_, failed) = report("RML-Core", RML_CORE, run_rml_core);
    assert!(failed.is_empty(), "{} RML-Core case(s) fail", failed.len());
}
