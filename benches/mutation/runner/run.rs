//! The evaluation's runner: `run PROGRAM [OVERLAY]` compiles PROGRAM against the
//! sources beside it, then, if OVERLAY is given, copies every file under it
//! over the program's directory before the plan runs, so that a plan
//! compiled on one data set reads another. Prints the graph as N-Triples.
//! Exit 0 written, 2 refused by its types, 3 refused on reading.

#[path = "../tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn overlay(from: &Path, to: &Path) {
    for e in std::fs::read_dir(from).expect("overlay") {
        let e = e.expect("entry");
        let t = to.join(e.file_name());
        if e.file_type().expect("type").is_dir() {
            std::fs::create_dir_all(&t).expect("dir");
            overlay(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), &t).expect("copy");
        }
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let program = PathBuf::from(args.next().expect("a program"));
    let over = args.next().map(PathBuf::from);
    let (db, file) = support::open_db(&program);
    let errors: Vec<String> = fossil_mir::program_diagnostics(&db, file)
        .into_iter()
        .filter(|d| d.severity == fossil_graph_schema::Severity::Error)
        .map(|d| d.message())
        .collect();
    if !errors.is_empty() {
        eprintln!("compile: {}", errors.join("; "));
        return ExitCode::from(2);
    }
    let plan = match fossil_sql::compile(&db, file) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("compile: {e}");
            return ExitCode::from(2);
        }
    };
    if let Some(o) = over {
        overlay(&o, program.parent().expect("a directory"));
    }
    let conn = duckdb::Connection::open_in_memory().expect("duckdb");
    let mut out = String::new();
    for query in &fossil_sql::triples(&plan) {
        let mut run = || -> duckdb::Result<()> {
            let mut stmt = conn.prepare(&query.sql)?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let s: String = r.get(0)?;
                let p: String = r.get(2)?;
                let o: String = r.get(3)?;
                let dt: Option<String> = r.get(4)?;
                let lang: Option<String> = r.get(5)?;
                let s = s.strip_prefix("_:").map_or_else(|| format!("<{s}>"), |b| format!("_:{b}"));
                let lit = |v: &str| {
                    format!(
                        "\"{}\"",
                        v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r")
                    )
                };
                let o = match (lang, dt) {
                    (Some(l), _) => format!("{}@{l}", lit(&o)),
                    (None, Some(d)) => format!("{}^^<{d}>", lit(&o)),
                    (None, None) => o.strip_prefix("_:").map_or_else(|| format!("<{o}>"), |b| format!("_:{b}")),
                };
                out.push_str(&format!("{s} <{p}> {o} .\n"));
            }
            Ok(())
        };
        if let Err(e) = run() {
            eprintln!("query: {e}");
            return ExitCode::from(3);
        }
    }
    print!("{out}");
    ExitCode::SUCCESS
}
