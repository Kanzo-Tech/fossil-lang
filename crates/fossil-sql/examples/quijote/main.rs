//! The paper's running example, end to end: Don Quijote, Sancho and the animals
//! they ride, from three CSV files and a `ShEx` document to RDF.
//!
//! ```text
//! cargo run -p fossil-sql --example quijote
//! ```
//!
//! The program is compiled to a [`fossil_sql::Plan`], [`fossil_sql::triples`] reads
//! it as RDF, and those queries run on an in-memory `DuckDB`; every row it answers is printed as an
//! N-Triples line. The sources resolve beside `quijote.fossil`, as they would
//! for any reader of the file.

#[path = "../../tests/support/mod.rs"]
mod support;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/quijote/quijote.fossil");
    match support::triples(&program) {
        Ok(triples) => {
            for t in &triples {
                println!("{}", ntriple(t));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}: {e}", program.display());
            ExitCode::FAILURE
        }
    }
}

/// One row as an N-Triples line: the object is an IRI when the row has neither
/// a datatype nor a language, else a literal carrying whichever it has.
fn ntriple(t: &support::Triple) -> String {
    let o = match (&t.lang, &t.datatype) {
        (Some(lang), _) => format!("{}@{lang}", literal(&t.o)),
        (None, Some(datatype)) => format!("{}^^<{datatype}>", literal(&t.o)),
        (None, None) => format!("<{}>", t.o),
    };
    format!("<{}> <{}> {o} .", t.s, t.p)
}

/// `value` as an N-Triples string literal.
fn literal(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}
