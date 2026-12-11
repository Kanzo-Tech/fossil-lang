//! **The native test host** — what a host does around the compiler, for the
//! tests that need a whole host and not a hand-built database.
//!
//! - **check** — a [`System`] over the real filesystem, with the whole provider
//!   registry (`fossil_hir::providers::PROVIDERS`), the sources [`profile`]
//!   describes on a native `DuckDB` before the compile, and every shape document
//!   the program names registered from disk. It is the editor's view of a
//!   program: forward-propagated source types, every diagnostic, and
//!   [`render_diagnostics`] drawing them as a terminal host would.
//! - **run** — [`triples`]: the program's [`fossil_sql::compile`]d plan, read as
//!   [`fossil_sql::triples`], run on an in-memory native `DuckDB`, and the rows it answers. The program's
//!   path is absolute, so every relative source resolves beside it, as it would
//!   for any reader of the file.

// These items are `pub(crate)` (a private module ⇒ `unreachable_pub` wants
// `pub(crate)`), which trips the inverse `redundant_pub_crate` nursery lint.
#![allow(clippy::redundant_pub_crate)]
// Shared by several test binaries and no binary uses all of it.
#![allow(dead_code)]

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use arrow_schema::Fields;
use fossil_base::test_support::NativeSystem;
use fossil_base::{Db, Diagnostic, FossilDb, SourceFile, System, file_at};
use fossil_hir::documents::{documents_named, register_missing_documents, registry_key};
use fossil_hir::lineage::Input;
use fossil_profile::{Options, Profile, Rows, Source};
use miette::{GraphicalReportHandler, GraphicalTheme, LabeledSpan, NamedSource, SourceSpan};

// ─────────────────────────────────────────────────────────────────── profile

/// One query's answer on `conn`: the fields `DuckDB` hands it over in, and
/// every cell as text — the profiler's queries cast what they select to
/// `VARCHAR`.
pub(crate) fn answer(conn: &duckdb::Connection, sql: &str) -> duckdb::Result<(Fields, Rows)> {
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

/// `sources` profiled to `options` on an in-memory `DuckDB`.
pub(crate) fn profile(sources: Vec<Source>, options: Options) -> Profile {
    let conn = duckdb::Connection::open_in_memory().expect("an in-memory DuckDB");
    fossil_profile::run(sources, options, |sql| {
        answer(&conn, sql).map_err(|e| e.to_string())
    })
}

/// Describe each source that reads through a native reader and exists on disk,
/// once per key, and register what came back. A source that cannot be described
/// is skipped: the compile then has no forward propagation for it, which is what
/// the program's expected diagnostics record.
pub(crate) fn profile_and_register(db: &mut dyn Db, sources: &[Input]) {
    let mut seen = HashSet::new();
    let wanted: Vec<Source> = sources
        .iter()
        .filter_map(|input| {
            // A materialised row (`io.rdf`) takes its schema from its shape.
            let format = input.format.as_deref()?;
            fossil_profile::native_reader(format)?;
            let binding = input.binding.as_ref()?;
            if !Path::new(&input.location).is_file() || !seen.insert(input.key.as_str()) {
                return None;
            }
            Some(Source {
                binding: binding.as_str().into(),
                key: input.key.as_str().into(),
                location: input.location.clone(),
                format: format.to_string(),
                option: input.option.clone(),
                etag: String::new(),
            })
        })
        .collect();
    if wanted.is_empty() {
        return;
    }
    for source in profile(wanted, Options::TYPES).sources {
        fossil_base::describe_columns(db, source.descriptor);
    }
}

// ───────────────────────────────────────────────────────────────────── check

/// The host every check here runs on: every row of the provider registry, the
/// types-reading ones included.
pub(crate) fn check_host() -> NativeSystem {
    NativeSystem::with_providers(fossil_hir::providers::PROVIDERS)
}

/// A database over a fresh [`check_host`] holding the program at `path`: its
/// sources described first, then every shape document it names read from
/// disk and registered — parse → which documents → read → register → check,
/// the order the registry forces.
pub(crate) fn open_db(path: &Path) -> (FossilDb, SourceFile) {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let system: Arc<dyn System> = Arc::new(check_host());
    let mut db = FossilDb::new(system);
    let file = SourceFile::new(&db, text, path.to_string_lossy().into_owned());
    let inputs = fossil_hir::lineage::inputs(&db, file);
    profile_and_register(&mut db, &inputs);
    register_shape_documents(&mut db, file);
    (db, file)
}

/// Read and register every shape document `file` names. One that cannot be
/// read is skipped: the checker has the span of the `io.shex("…")` that named
/// it, and says so.
pub(crate) fn register_shape_documents(db: &mut FossilDb, file: SourceFile) {
    register_missing_documents(db, file, &|db, location| {
        db.system()
            .read_file(Path::new(location))
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    });
}

/// What a check of one program answers.
#[derive(Debug)]
pub(crate) struct CheckOutcome {
    pub(crate) source: String,
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// The shape documents the program names, under the program's spelling,
    /// with their text — a diagnostic can point into one.
    pub(crate) documents: Vec<(String, String)>,
    /// How many mappings the file defines.
    pub(crate) mappings: usize,
}

/// Check the program at `path` against the whole native host.
pub(crate) fn check(path: &Path) -> CheckOutcome {
    let (db, file) = open_db(path);
    let documents = documents_named(&db, file)
        .into_iter()
        .filter_map(|document| {
            let key = registry_key(&db, file, &document);
            let text = file_at(&db, &key)?.text(&db).clone();
            Some((document.to_string(), text))
        })
        .collect();
    CheckOutcome {
        source: file.text(&db).clone(),
        diagnostics: fossil_mir::program_diagnostics(&db, file),
        documents,
        mappings: fossil_hir::def_map::def_map(&db, file).mappings(&db).len(),
    }
}

/// A diagnostic in the shape miette renders: its code, labels and an optional
/// `help`.
#[derive(Debug)]
struct Rendered {
    code: &'static str,
    message: String,
    src: NamedSource<String>,
    labels: Vec<LabeledSpan>,
    help: Option<String>,
}

impl std::fmt::Display for Rendered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Rendered {}

impl miette::Diagnostic for Rendered {
    fn code(&self) -> Option<Box<dyn std::fmt::Display + '_>> {
        Some(Box::new(self.code))
    }

    fn source_code(&self) -> Option<&dyn miette::SourceCode> {
        Some(&self.src)
    }

    fn labels(&self) -> Option<Box<dyn Iterator<Item = LabeledSpan> + '_>> {
        Some(Box::new(self.labels.clone().into_iter()))
    }

    fn help(&self) -> Option<Box<dyn std::fmt::Display + '_>> {
        self.help
            .as_ref()
            .map(|h| Box::new(h) as Box<dyn std::fmt::Display>)
    }
}

/// Render every diagnostic as a terminal host renders it, into one stable
/// string: miette graphical, unicode, no colour, width 100.
///
/// The `NamedSource` carries the program's FILE NAME and not its path — an
/// artefact with an absolute path in it only holds on one machine. The header
/// carries the problem's code; the `help:` line is the diagnostic's own prose,
/// else its structured suggestion.
///
/// # The severity is not in the artefact
///
/// Every diagnostic a program can produce is an error, and miette draws `×` for
/// one. The day an emitter raises a warning, [`Rendered`] implements
/// `miette::Diagnostic::severity`, or the artefact calls a warning an error.
pub(crate) fn render_diagnostics(
    source: &str,
    file_name: &str,
    diagnostics: &[Diagnostic],
    documents: &[(String, String)],
) -> String {
    let handler = GraphicalReportHandler::new_themed(GraphicalTheme::unicode_nocolor())
        .with_width(100)
        .with_context_lines(1);
    let named = NamedSource::new(file_name, source.to_string());
    let mut out = String::new();
    let at = |span: fossil_graph_schema::Span, text: &str| {
        LabeledSpan::new_with_span(
            Some(text.to_string()),
            SourceSpan::new(
                (span.start as usize).into(),
                span.end.saturating_sub(span.start) as usize,
            ),
        )
    };
    for d in diagnostics {
        let help = d.help.clone().or_else(|| d.suggestion_source.clone());
        let labels = if d.labels.is_empty() {
            vec![at(d.span, "here")]
        } else {
            d.labels
                .iter()
                .filter(|l| l.document.is_none())
                .map(|l| at(l.span, &l.text))
                .collect()
        };
        let rendered = Rendered {
            code: d.problem.code(),
            message: d.message(),
            src: named.clone(),
            labels,
            help,
        };
        let _ = handler.render_report(&mut out, &rendered);
        // **The other half of a two-file report.** miette resolves every range
        // against the one source its report carries, so a label in `shape.shex`
        // is a SECOND report over that document's text. Rendering it against the
        // program would underline whatever sits at that byte, silently. A label
        // naming a document that could not be read is dropped, which is what the
        // checker saw too.
        for (name, text) in documents {
            let in_this: Vec<LabeledSpan> = d
                .labels
                .iter()
                .filter(|l| l.document.as_deref() == Some(name.as_str()))
                .map(|l| at(l.span, &l.text))
                .collect();
            if in_this.is_empty() {
                continue;
            }
            let rendered = Rendered {
                code: d.problem.code(),
                message: d.message(),
                src: NamedSource::new(name, text.clone()),
                labels: in_this,
                // The `help:` rode on the program's snippet; one repair said
                // twice is not two repairs.
                help: None,
            };
            let _ = handler.render_report(&mut out, &rendered);
        }
        out.push('\n');
    }
    out
}

/// A fresh directory holding each `(relative path, text)`.
pub(crate) fn write_dir(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        std::fs::write(&path, text).unwrap_or_else(|e| panic!("write {rel}: {e}"));
    }
    dir
}

// ─────────────────────────────────────────────────────────────────────── run

/// One row of [`fossil_sql::triples`]: `(s, type, p, o, datatype, lang)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Triple {
    pub(crate) s: String,
    pub(crate) ty: String,
    pub(crate) p: String,
    pub(crate) o: String,
    pub(crate) datatype: Option<String>,
    pub(crate) lang: Option<String>,
}

/// The program at `path`'s triples: compiled on the [`check_host`], its
/// [`fossil_sql::compile`]d plan read by [`fossil_sql::triples`], and those
/// queries run on an in-memory native `DuckDB`. `Err` says which of the three
/// refused.
pub(crate) fn triples(path: &Path) -> Result<Vec<Triple>, String> {
    let (db, file) = open_db(path);
    let errors: Vec<String> = fossil_mir::program_diagnostics(&db, file)
        .into_iter()
        .filter(|d| d.severity == fossil_graph_schema::Severity::Error)
        .map(|d| d.message())
        .collect();
    if !errors.is_empty() {
        return Err(format!("compile: {}", errors.join("; ")));
    }
    let plan = fossil_sql::compile(&db, file).map_err(|e| format!("compile: {e}"))?;
    let conn = duckdb::Connection::open_in_memory().expect("duckdb");
    // Every type's query, one after another, as a host runs them: the union of
    // their rows is the graph.
    let mut triples = Vec::new();
    for query in &fossil_sql::triples(&plan) {
        let mut stmt = conn
            .prepare(&query.sql)
            .map_err(|e| format!("query: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Triple {
                    s: r.get(0)?,
                    ty: r.get(1)?,
                    p: r.get(2)?,
                    o: r.get(3)?,
                    datatype: r.get(4)?,
                    lang: r.get(5)?,
                })
            })
            .map_err(|e| format!("query: {e}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("query: {e}"))?;
        triples.extend(rows);
    }
    Ok(triples)
}
