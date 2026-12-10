//! **What the program is, handed over** — [`fossil_sql::artefact`] as plain
//! data: a `DuckDB` query a vertex type, whose rows together are the program's
//! triples, and the shape documents those triples conform to.
//!
//! The editor runs nothing; the host runs the query on its own engine and hands
//! the triples to whoever stores them. These are
//! the wire rows, declared here and generated into `@fossil-lang/types` by
//! `crates/xtask/tests/wire.rs`, so `fossil-sql` stays free of `serde`.

use fossil_base::SourceFile;
use fossil_graph_schema::{Failure, Problem, Related, Severity};

/// The queries a program is, and the shape documents its triples conform to.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct Artefact {
    /// One query a vertex type the program writes, in the order it first writes
    /// each: run one after another, their rows are every triple of the graph,
    /// and a host holds one type's at a time.
    pub types: Vec<TypeQuery>,
    /// Each shape document the program names, as registered, and — when the
    /// program declares types — the two written for them, in `ShEx` and SHACL.
    pub shapes: Vec<ArtefactShape>,
}

/// The triples of one vertex type: its subjects' own, and the edges they leave by.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct TypeQuery {
    /// The vertex type, by name: what every row's `type` holds.
    #[serde(rename = "type")]
    pub label: String,
    /// One `DuckDB` query answering `(s, type, p, o, datatype, lang)`, ordered
    /// by subject. It raises an error instead when a subject of the type breaks
    /// its shape's counts or a violation `@assert`, so a type is written whole
    /// or not at all.
    pub sql: String,
}

/// One shape document of an [`Artefact`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct ArtefactShape {
    /// Where the program's `io.shex("…")` / `io.shacl("…")` resolves; for a
    /// generated document, the program's location with `.shex` or `.shacl.ttl`
    /// in place of `.fossil` — a name, not a file anything wrote.
    pub location: String,
    /// The language it is written in, when the program says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<ShapeLanguage>,
    /// `true` for a document written for the declared types.
    pub generated: bool,
    /// Its text.
    pub text: String,
}

/// A shape language, by the name a host branches on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShapeLanguage {
    /// `ShExC`.
    Shex,
    /// SHACL, in Turtle.
    Shacl,
}

/// The artefact of `file`, or why it has none.
///
/// A program with an error diagnostic has no artefact: it refuses with
/// `run/does-not-compile`, the program's diagnostics as the failure's
/// `related`, as a run over it would. A construct the query backend cannot
/// lower yet is `unsupported/query`, named.
pub(crate) fn of(db: &dyn fossil_base::Db, file: SourceFile) -> Result<Artefact, Failure> {
    let diagnostics = fossil_mir::program_diagnostics(db, file);
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Err(does_not_compile(diagnostics));
    }
    match fossil_sql::artefact(db, file) {
        Ok(artefact) => Ok(Artefact {
            types: artefact
                .types
                .into_iter()
                .map(|t| TypeQuery {
                    label: t.label,
                    sql: t.sql,
                })
                .collect(),
            shapes: artefact
                .shapes
                .into_iter()
                .map(|s| ArtefactShape {
                    location: s.location,
                    language: s.language.map(|l| match l {
                        fossil_sql::ShapeLanguage::ShEx => ShapeLanguage::Shex,
                        fossil_sql::ShapeLanguage::Shacl => ShapeLanguage::Shacl,
                    }),
                    generated: s.generated,
                    text: s.text,
                })
                .collect(),
        }),
        Err(fossil_sql::Refusal::DoesNotCompile) => {
            Err(does_not_compile(fossil_mir::program_diagnostics(db, file)))
        }
        Err(fossil_sql::Refusal::Unsupported(reason)) => {
            Err(Failure::new(Problem::UnsupportedQuery { reason }))
        }
    }
}

fn does_not_compile(diagnostics: Vec<fossil_base::Diagnostic>) -> Failure {
    Failure::new(Problem::DoesNotCompile {}).with_related(
        diagnostics
            .into_iter()
            .map(|d| Related {
                severity: d.severity,
                problem: d.problem,
                help: d.help,
                span: Some(d.span),
            })
            .collect(),
    )
}
