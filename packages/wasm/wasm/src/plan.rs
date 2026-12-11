//! **What the program is, handed over** — [`fossil_sql::compile`]'s
//! [`fossil_sql::Plan`] as plain data: the graph's schema, a `DuckDB` query for
//! each of its tables, and the shape documents the graph conforms to.
//!
//! The editor runs nothing; the host runs each query on its own engine, and
//! whatever stores the graph reads the answers there — `GraphAr` with
//! `COPY … TO`. These are the wire rows, declared here and generated into
//! `@fossil-lang/types` by `crates/xtask/tests/wire.rs`, so `fossil-sql` stays
//! free of `serde`.

use fossil_base::SourceFile;
use fossil_graph_schema::{Failure, GraphSchema, Problem, Related, Severity};

/// A program's graph: its schema, the query of each table, and its shapes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct Plan {
    /// The vertex types and edge types the program writes, in the order it
    /// first writes each. A node type's `iri` is its shape's.
    pub schema: GraphSchema,
    /// One query for each of `schema.nodes`, in the same order: `subject`, and
    /// a column a property, typed — a multi-valued property a list of distinct
    /// values, a tagged text `STRUCT(value, lang)` — one row a subject, ordered
    /// by it. It raises an error instead when a subject breaks its shape's
    /// counts or a violation `@assert`, so a type is written whole or not at all.
    pub vertices: Vec<TableQuery>,
    /// One query for each of `schema.edges`, in the same order:
    /// `(source, destination)`, distinct, ordered by both.
    pub edges: Vec<TableQuery>,
    /// Each shape document the program names, as registered, and — when the
    /// program declares types — the two written for them, in `ShEx` and SHACL.
    pub shapes: Vec<ShapeDocument>,
}

/// One table of a [`Plan`], as a query. Not `Table`, which is an engine's
/// answer in `@fossil-lang/types`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct TableQuery {
    /// The node type's or the edge type's label.
    pub label: String,
    /// One `DuckDB` `SELECT`, whole.
    pub sql: String,
}

/// One shape document of a [`Plan`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct ShapeDocument {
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

/// The plan of `file`, or why it has none.
///
/// A program with an error diagnostic has no plan: it refuses with
/// `run/does-not-compile`, the program's diagnostics as the failure's
/// `related`, as a run over it would. A construct the query backend cannot
/// lower yet is `unsupported/query`, named.
pub(crate) fn of(db: &dyn fossil_base::Db, file: SourceFile) -> Result<Plan, Failure> {
    let diagnostics = fossil_mir::program_diagnostics(db, file);
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Err(does_not_compile(diagnostics));
    }
    let table = |t: fossil_sql::Table| TableQuery {
        label: t.label,
        sql: t.sql,
    };
    match fossil_sql::compile(db, file) {
        Ok(plan) => Ok(Plan {
            schema: plan.schema,
            vertices: plan.vertices.into_iter().map(table).collect(),
            edges: plan.edges.into_iter().map(table).collect(),
            shapes: plan
                .shapes
                .into_iter()
                .map(|s| ShapeDocument {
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
