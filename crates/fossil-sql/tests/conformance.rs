//! **fossil against the standards' own test suites.** Every case of the W3C
//! RDB2RDF R2RML test suite and of the KG-Construct RML-Core test cases
//! (`conformance/`, vendored unchanged) is translated ONCE into a fossil
//! program, and the triples of its [`fossil_sql::triples`] queries, run on `DuckDB`, are
//! compared with the case's expected output as RDF terms. A case fossil cannot
//! express is listed below with the reason, one line each; a case whose
//! expected outcome is an error is held to a refusal: the compile, the
//! plan or the query. A translated case that does not give the expected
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
//! The comparison is graph isomorphism, each term as RDF defines it: an IRI, a
//! blank node, or a literal's lexical form with its datatype or language tag.
//! Both graphs are canonicalised (`oxrdf`'s `Graph::canonicalize`) and
//! compared as sets of triples, which is isomorphism with blank nodes too: a
//! label means nothing, so fossil's and the case's need not agree. An expected output in a named graph is listed the same way: the
//! query answers triples, with no graph.
//!
//! **A class is a field.** A fossil type is a shape of the program's shape
//! document, and it writes no triple. An `rr:class` is translated as an
//! `rdf:type` field the mapping writes, as an `rdf:type` predicate-object map
//! is, so nothing is dropped before the comparison.
//!
//! # What it does NOT prove
//!
//! - **That the R2RML or RML document and the fossil program mean the same.**
//!   The translation is by hand, once, and reviewed as code.
//! - **Engines other than `DuckDB`.** The query is `DuckDB`'s dialect.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use oxrdf::graph::CanonicalizationAlgorithm;
use oxrdf::{BlankNode, Graph, Literal, NamedNode, NamedOrBlankNode, Term, Triple};

/// What a case is, for fossil.
enum Case {
    /// Translated: the program, run and compared with the expected output.
    Run(&'static str),
    /// Translated, and the expected outcome is an error: the program, which
    /// must be refused (compile, plan or query).
    Refused(&'static str),
    /// Not expressible in fossil, and why.
    Not(&'static str),
    /// Translated, run, and known not to give the expected output, and why.
    /// The test holds it to failing, so the fix that makes it pass moves it to
    /// [`Run`] in the same change.
    Fails(&'static str, &'static str),
}
use Case::{Fails, Not, Refused, Run};

// ---------------------------------------------------------------- reasons
const FRESH: &str = "a fresh blank node per row, with no key: a fossil blank node is the value of the key its template writes, `_:{…}`";
const GRAPH: &str =
    "a named graph: the query answers triples, and fossil has no graph to put one in";
const SQL_QUERY: &str = "an `rr:sqlQuery` in SQL fossil does not have: a program reads tables, and its relational operators are fossil's own";
const MAPPING_FORM: &str =
    "the error is in the mapping document's own form, which a fossil program has no counterpart of";
const CASE_FOLD: &str = "an SQL identifier folded to upper case unless quoted: fossil names a column exactly as it is written";
const COUNT: &str = "an aggregate fossil does not have: `COUNT`";
const LOCAL_NAME: &str = "two predicates with one local name in one shape: a property is named by the local name of its predicate in the shape document";
const FLOAT_KEY: &str = "an identity keyed by a floating-point column: a constructor takes no `Float`, whose one value has many spellings and whose spellings are not one value";
const BINARY: &str = "a binary column, written in hexadecimal: fossil has no binary type";
// ------------------------------------------------------- why a case fails
const CHAR_PAD: &str = "`DuckDB`'s `CHAR(n)` is `VARCHAR`, so the value is not blank-padded: the harness's database, not fossil";

const DIRECT: &str = "the Direct Mapping, not R2RML: there is no mapping to translate";
const EMPTY_ARRAY: &str = "an empty array: JSON states no type for a column, and no row gives one to infer, so the source has no columns to read";
const ARRAY_VALUE: &str = "a reference to an array, one term per element: a fossil value is a scalar, and its relations have no unnest";
const UNSAFE_IRI: &str = "an IRI written from a template without percent-encoding: a fossil template encodes what it interpolates";
const CROSS: &str = "a join whose condition relates no column of one side to one of the other, a cross product: a fossil join is on equalities between its two sides";
const BRACED_NAME: &str = "a column named with braces, `{Name}`: a quoted member is a string, and a brace in one interpolates";
const URI: &str = "a URI (`rml:URI`), whose non-ASCII characters are percent-encoded too: a fossil template writes an IRI, which keeps them";
const NO_SOURCE: &str = "a mapping with no logical source: every fossil mapping reads one";
const DATATYPE_MAP: &str = "a datatype taken from the data or from the mapping in place of the column's type: fossil's datatype is the field's type";
const COMPUTED_TAG: &str = "a language tag built from text by a template: a tag is a `Lang`, a constant or a column its source declares one, so it is checked where it is written or read and never computed";
const BASE_IRI: &str = "an IRI made relative and resolved against the base: fossil writes absolute IRIs, from a template or a column";

/// The R2RML suite, in the manifest's order.
const R2RML: &[(&str, Case)] = &[
    ("R2RMLTC0000", Run("R2RMLTC0000.fossil")),
    ("R2RMLTC0001a", Run("R2RMLTC0001a.fossil")),
    ("R2RMLTC0001b", Run("R2RMLTC0001b.fossil")),
    ("R2RMLTC0002a", Run("R2RMLTC0002a.fossil")),
    ("R2RMLTC0002b", Run("R2RMLTC0002b.fossil")),
    ("R2RMLTC0002c", Refused("R2RMLTC0002c.fossil")),
    ("R2RMLTC0002d", Run("R2RMLTC0002d.fossil")),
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
    ("R2RMLTC0005a", Run("R2RMLTC0005a.fossil")),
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
    ("R2RMLTC0008b", Run("R2RMLTC0008b.fossil")),
    ("R2RMLTC0008c", Not(LOCAL_NAME)),
    ("R2RMLTC0009a", Run("R2RMLTC0009a.fossil")),
    ("R2RMLTC0009b", Not(GRAPH)),
    ("R2RMLTC0009c", Run("R2RMLTC0009c.fossil")),
    ("R2RMLTC0009d", Not(COUNT)),
    ("R2RMLTC0010a", Run("R2RMLTC0010a.fossil")),
    ("R2RMLTC0010b", Run("R2RMLTC0010b.fossil")),
    ("R2RMLTC0010c", Run("R2RMLTC0010c.fossil")),
    ("R2RMLTC0011a", Run("R2RMLTC0011a.fossil")),
    ("R2RMLTC0011b", Run("R2RMLTC0011b.fossil")),
    ("R2RMLTC0012a", Not(FLOAT_KEY)),
    ("R2RMLTC0012b", Run("R2RMLTC0012b.fossil")),
    ("R2RMLTC0012c", Not(MAPPING_FORM)),
    ("R2RMLTC0012d", Not(MAPPING_FORM)),
    ("R2RMLTC0012e", Not(DIRECT)),
    ("R2RMLTC0013a", Run("R2RMLTC0013a.fossil")),
    ("R2RMLTC0014a", Run("R2RMLTC0014a.fossil")),
    ("R2RMLTC0014b", Not(SQL_QUERY)),
    ("R2RMLTC0014c", Not(SQL_QUERY)),
    ("R2RMLTC0014d", Run("R2RMLTC0014d.fossil")),
    ("R2RMLTC0015a", Run("R2RMLTC0015a.fossil")),
    ("R2RMLTC0015b", Refused("R2RMLTC0015b.fossil")),
    ("R2RMLTC0016a", Run("R2RMLTC0016a.fossil")),
    ("R2RMLTC0016b", Run("R2RMLTC0016b.fossil")),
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
    ("RMLTC0000-JSON", Not(EMPTY_ARRAY)),
    ("RMLTC0001a-JSON", Run("RMLTC0001a-JSON.fossil")),
    ("RMLTC0001b-JSON", Run("RMLTC0001b-JSON.fossil")),
    ("RMLTC0002a-JSON", Run("RMLTC0002a-JSON.fossil")),
    ("RMLTC0002b-JSON", Run("RMLTC0002b-JSON.fossil")),
    ("RMLTC0002e-JSON", Refused("RMLTC0002e-JSON.fossil")),
    ("RMLTC0002g-JSON", Not(MAPPING_FORM)),
    ("RMLTC0003c-JSON", Run("RMLTC0003c-JSON.fossil")),
    ("RMLTC0004a-JSON", Run("RMLTC0004a-JSON.fossil")),
    ("RMLTC0004b-JSON", Not(MAPPING_FORM)),
    ("RMLTC0005a-JSON", Run("RMLTC0005a-JSON.fossil")),
    ("RMLTC0006a-JSON", Not(GRAPH)),
    ("RMLTC0007a-JSON", Run("RMLTC0007a-JSON.fossil")),
    ("RMLTC0007b-JSON", Not(GRAPH)),
    ("RMLTC0007c-JSON", Run("RMLTC0007c-JSON.fossil")),
    ("RMLTC0007d-JSON", Run("RMLTC0007d-JSON.fossil")),
    ("RMLTC0007e-JSON", Not(GRAPH)),
    ("RMLTC0007f-JSON", Not(GRAPH)),
    ("RMLTC0007g-JSON", Run("RMLTC0007g-JSON.fossil")),
    ("RMLTC0007h-JSON", Not(GRAPH)),
    ("RMLTC0008a-JSON", Not(GRAPH)),
    ("RMLTC0008b-JSON", Run("RMLTC0008b-JSON.fossil")),
    ("RMLTC0008c-JSON", Not(LOCAL_NAME)),
    ("RMLTC0009a-JSON", Run("RMLTC0009a-JSON.fossil")),
    ("RMLTC0009b-JSON", Not(GRAPH)),
    ("RMLTC0010a-JSON", Run("RMLTC0010a-JSON.fossil")),
    ("RMLTC0010b-JSON", Run("RMLTC0010b-JSON.fossil")),
    ("RMLTC0010c-JSON", Run("RMLTC0010c-JSON.fossil")),
    ("RMLTC0011b-JSON", Run("RMLTC0011b-JSON.fossil")),
    ("RMLTC0012a-JSON", Not(FLOAT_KEY)),
    ("RMLTC0012b-JSON", Run("RMLTC0012b-JSON.fossil")),
    ("RMLTC0012c-JSON", Not(MAPPING_FORM)),
    ("RMLTC0012d-JSON", Not(MAPPING_FORM)),
    ("RMLTC0012e-JSON", Not(FRESH)),
    ("RMLTC0013a-JSON", Run("RMLTC0013a-JSON.fossil")),
    ("RMLTC0015a-JSON", Run("RMLTC0015a-JSON.fossil")),
    ("RMLTC0015b-JSON", Refused("RMLTC0015b-JSON.fossil")),
    ("RMLTC0019a-JSON", Not(BASE_IRI)),
    ("RMLTC0019b-JSON", Not(BASE_IRI)),
    ("RMLTC0020a-JSON", Not(BASE_IRI)),
    ("RMLTC0021a-JSON", Run("RMLTC0021a-JSON.fossil")),
    ("RMLTC0022a-JSON", Run("RMLTC0022a-JSON.fossil")),
    ("RMLTC0022b-JSON", Not(DATATYPE_MAP)),
    ("RMLTC0022c-JSON", Not(DATATYPE_MAP)),
    ("RMLTC0022d-JSON", Run("RMLTC0022d-JSON.fossil")),
    ("RMLTC0022e-JSON", Not(DATATYPE_MAP)),
    ("RMLTC0023a-JSON", Not(MAPPING_FORM)),
    ("RMLTC0023b-JSON", Not(MAPPING_FORM)),
    ("RMLTC0023c-JSON", Not(MAPPING_FORM)),
    ("RMLTC0023d-JSON", Not(MAPPING_FORM)),
    ("RMLTC0023e-JSON", Not(MAPPING_FORM)),
    ("RMLTC0023f-JSON", Not(BRACED_NAME)),
    ("RMLTC0024a-JSON", Not(MAPPING_FORM)),
    ("RMLTC0025a-JSON", Not(ARRAY_VALUE)),
    ("RMLTC0025b-JSON", Refused("RMLTC0025b-JSON.fossil")),
    ("RMLTC0025c-JSON", Not(ARRAY_VALUE)),
    ("RMLTC0026a-JSON", Not(BASE_IRI)),
    ("RMLTC0026b-JSON", Not(BASE_IRI)),
    ("RMLTC0026c-JSON", Not(BASE_IRI)),
    ("RMLTC0026d-JSON", Not(BASE_IRI)),
    ("RMLTC0027a-JSON", Not(URI)),
    ("RMLTC0027b-JSON", Not(UNSAFE_IRI)),
    ("RMLTC0027c-JSON", Run("RMLTC0027c-JSON.fossil")),
    ("RMLTC0027d-JSON", Run("RMLTC0027d-JSON.fossil")),
    ("RMLTC0028a-JSON", Run("RMLTC0028a-JSON.fossil")),
    ("RMLTC0028b-JSON", Not(GRAPH)),
    ("RMLTC0028c-JSON", Run("RMLTC0028c-JSON.fossil")),
    ("RMLTC0029a-JSON", Run("RMLTC0029a-JSON.fossil")),
    ("RMLTC0030a-JSON", Run("RMLTC0030a-JSON.fossil")),
    ("RMLTC0030b-JSON", Run("RMLTC0030b-JSON.fossil")),
    ("RMLTC0030c-JSON", Not(CROSS)),
    ("RMLTC0030d-JSON", Not(CROSS)),
    ("RMLTC0030e-JSON", Not(CROSS)),
    ("RMLTC0030f-JSON", Not(CROSS)),
    ("RMLTC0031a-JSON", Run("RMLTC0031a-JSON.fossil")),
    ("RMLTC0031b-JSON", Run("RMLTC0031b-JSON.fossil")),
    ("RMLTC0031c-JSON", Not(COMPUTED_TAG)),
    ("RMLTC0032a", Not(NO_SOURCE)),
    ("RMLTC0032b", Not(NO_SOURCE)),
    ("RMLTC0032c", Not(NO_SOURCE)),
    ("RMLTC0032d", Not(NO_SOURCE)),
    ("RMLTC0033a-JSON", Run("RMLTC0033a-JSON.fossil")),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

// ---------------------------------------------------------------- the host

/// A program's triples, as RDF terms: compiled, its plan read as triples, and
/// the query run ([`support::triples`]). `Err` says which of the three
/// refused, or which term RDF refuses.
fn triples(program: &Path) -> Result<BTreeSet<String>, String> {
    let triples = support::triples(program)?
        .into_iter()
        .map(
            |support::Triple {
                 s,
                 p,
                 o,
                 datatype,
                 lang,
                 ..
             }| {
                let object: Term = match (datatype, lang) {
                    (None, _) => node(&o)?.into(),
                    (Some(_), Some(lang)) => Literal::new_language_tagged_literal(&o, &lang)
                        .map_err(|e| format!("term: a language tag `{lang}`: {e}"))?
                        .into(),
                    (Some(dt), None) => Literal::new_typed_literal(
                        &o,
                        NamedNode::new(&dt).map_err(|e| format!("term: a datatype `{dt}`: {e}"))?,
                    )
                    .into(),
                };
                let p =
                    NamedNode::new(&p).map_err(|e| format!("term: a predicate IRI `{p}`: {e}"))?;
                Ok(Triple::new(node(&s)?, p, object))
            },
        )
        .collect::<Result<Vec<_>, String>>()?;
    Ok(canonical(triples))
}

/// A subject or an IRI-valued object as the query answers it: a blank node
/// when it is written `_:` and its label, an IRI otherwise.
fn node(term: &str) -> Result<NamedOrBlankNode, String> {
    term.strip_prefix("_:").map_or_else(
        || {
            NamedNode::new(term)
                .map(Into::into)
                .map_err(|e| format!("term: an IRI `{term}`: {e}"))
        },
        |label| {
            BlankNode::new(label)
                .map(Into::into)
                .map_err(|e| format!("term: a blank node `{term}`: {e}"))
        },
    )
}

/// The triples with their blank nodes relabelled canonically, one per line.
/// Two graphs are isomorphic exactly when their canonical forms are equal, so
/// set equality of these lines is isomorphism, blank nodes included.
fn canonical(triples: impl IntoIterator<Item = Triple>) -> BTreeSet<String> {
    let mut graph: Graph = triples.into_iter().collect();
    graph.canonicalize(CanonicalizationAlgorithm::Unstable);
    graph.iter().map(|t| format!("{t} .")).collect()
}

/// The expected output, one triple per line in the default graph.
fn expected(path: &Path) -> BTreeSet<String> {
    let text = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    canonical(oxttl::NQuadsParser::new().for_slice(&text).map(|q| {
        let q = q.unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(
            q.graph_name.is_default_graph(),
            "{}: a named graph, which a translated case cannot have",
            path.display()
        );
        Triple::from(q)
    }))
}

/// What one case came to.
enum Outcome {
    /// The triples are the expected ones.
    Pass,
    Fail(String),
    NotExpressible,
}

fn compare(id: &str, got: Result<BTreeSet<String>, String>, want: &BTreeSet<String>) -> Outcome {
    match got {
        Err(e) => Outcome::Fail(e),
        Ok(got) => {
            if &got == want {
                return Outcome::Pass;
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
    let programs = root().join("r2rml/programs");
    std::fs::copy(programs.join(program), &copy).expect("copy the program");
    // The shape document it imports its types from, beside it.
    let shapes = Path::new(program).with_extension("shex");
    std::fs::copy(programs.join(&shapes), dir.path().join(&shapes)).expect("copy its shapes");
    let got = triples(&copy);
    if refused {
        return match got {
            Err(e) if !e.starts_with("term:") => {
                eprintln!(
                    "  refused {id}, as it must: {}",
                    e.lines().next().unwrap_or_default()
                );
                Outcome::Pass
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
                Outcome::Pass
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
    let (mut pass, mut not, mut known, mut failed) = (0, 0, 0, Vec::new());
    let mut why_not: BTreeMap<&str, usize> = BTreeMap::new();
    for (id, case) in cases {
        match (run(id, case), case) {
            (Outcome::Pass, Fails(_, cause)) => {
                failed.push(format!("{id}: passes, and is listed as failing ({cause})"));
            }
            (Outcome::Pass, _) => pass += 1,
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
        "{suite}: {} cases, {pass} pass, {known} fail as listed, {not} not expressible, {} unexpected",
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
