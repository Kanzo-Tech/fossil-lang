//! `fossil-sql` — a compiled program as a [`Plan`]: the graph's schema, and a
//! `DuckDB` query for each of its tables. [`compile`] makes one; [`triples`]
//! reads one as RDF.
//!
//! **fossil does not run a program; the host does** (decision of 29 October:
//! "sin executor en fossil"). The compiler is sans-IO and links no engine, so
//! its last representation is SQL, the way rustc's is LLVM IR: the host runs
//! each query on the `DuckDB` it already has, and whatever stores the graph —
//! `GraphAr`, through `COPY … TO` — reads the answers where they are.
//!
//! The queries are lowered straight from the MIR ([`fossil_mir::Op`]), which is
//! Min Oo and Hartig's relational algebra with a type on every schema: each
//! operator is one common table expression, and each column a relation carries
//! is named `"<qualifier>.<column>"`, so the qualification the algebra keeps
//! (`Purchase.id` beside `User.id` after a join) is the column's own name and
//! no operator has to arbitrate between two `id`s.
//!
//! # A table a vertex type, and a table an edge type
//!
//! A program's output is a property graph, and its tables are the ones
//! `GraphAr` stores (decision of 11 December 2026, thread "Rediseñar la API de
//! salida de fossil"):
//!
//! - a **vertex type**'s table has `subject` — an IRI, or a blank node written
//!   `_:` and its label, which no IRI can be mistaken for — and one column per
//!   property, typed as [`fossil_graph_schema::Primitive`] says it is held: a
//!   `DATE` is a `DATE`, a tagged text `STRUCT(value VARCHAR, lang VARCHAR)`,
//!   its tag lower-cased (RDF 1.1 Concepts §3.3). A multi-valued property is a
//!   list of distinct values, sorted. An absent value is `NULL`, never an empty
//!   list. One row a subject, ordered by it;
//! - an **edge type**'s table is `(source, destination)`, the two subjects,
//!   distinct, ordered by both. An edge whose destination is not a subject of
//!   its type is not an edge, and is dropped.
//!
//! The rejected alternative is what preceded it: one query a vertex type whose
//! rows were its triples `(s, type, p, o, datatype, lang)`. A host that stores
//! a property graph pivoted them back into the tables this query had already
//! built — keasy read every row into JavaScript, made an RDF/JS quad of it,
//! wrote it out as N-Triples, and `graphar-rdf` parsed that and placed it —
//! and a value lost its type on the way (a `DATE` reached the writer as text).
//! What would bring it back is a host that needs triples and nothing else,
//! often enough that [`triples`] over the plan costs too much; none does.
//!
//! **The checks are in the vertex query.** Two values for a single-valued
//! property, a count the shape bounds, and a violation `@assert` raise
//! `error()` in the query of the type they are about, so a type answers whole
//! or not at all, and a host cannot write a graph that skipped them. An edge
//! is counted in its source type's query.
//!
//! **Ids are not the plan's.** `GraphAr` numbers a type's vertices densely, in
//! the order its query answers them; that order, by `subject`, is part of the
//! contract, and the numbering is the writer's.
//!
//! # As RDF
//!
//! [`triples`] is the plan read as triples: a query per vertex type, over the
//! plan's own queries, answering `(s, type, p, o, datatype, lang)` — the
//! subjects' triples and the edges they leave by, `type` the vertex type, which
//! is the subject's SHAPE and never a triple. A NULL generates no triple
//! (RML-Core §12.2), a literal is written in its datatype's canonical lexical
//! form, and the rows are a set. It is a function of the [`Plan`] alone, as
//! `graphar-rdf`'s `mapping.ttl` is of a graph's schema.
//!
//! # What the meaning is held to
//!
//! `tests/conformance.rs` runs the W3C R2RML and KG-Construct RML-Core test
//! suites through [`triples`] on `DuckDB` and compares the triples with each
//! case's expected output; `tests/programs.rs` runs every program under
//! `tests/programs/`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use fossil_base::SourceFile;
use fossil_base::location::SourceAnchor;
use fossil_graph_schema::{
    Cardinality, ConstraintSeverity, EdgeType, GraphSchema, NodeType, Primitive, Property,
    RDF_LANG_STRING, Term, Xsd,
};
use fossil_hir::stdlib::{AggFn, LoweringKind};
use fossil_hir::{BinOp, TyKind, UnOp};
use fossil_mir::{Expr, JoinKind, Op, SourceFormat, VProp};
use smol_str::SmolStr;

/// What [`compile`] gives a host: the graph's schema, a query for each of its
/// tables, and the shape documents the program names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The vertex types and edge types the program writes, in the order it
    /// first writes each. A node type's `iri` is its shape's.
    pub schema: GraphSchema,
    /// One query for each of `schema.nodes`, in the same order.
    pub vertices: Vec<Table>,
    /// One query for each of `schema.edges`, in the same order.
    pub edges: Vec<Table>,
    /// The shape documents the program's output types come from: each one the
    /// program names, as written, and — when the program DECLARES types — two
    /// more, written for them in `ShEx` and in SHACL ([`ShapeDocument::generated`]).
    pub shapes: Vec<ShapeDocument>,
}

/// One table of the graph, as a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// The node type's or the edge type's label.
    pub label: String,
    /// One `DuckDB` `SELECT`, whole: every common table expression it reads is
    /// its own. Its columns and its order are the module's "A table a vertex
    /// type, and a table an edge type".
    pub sql: String,
}

/// One shape document: a document the program names, as the host registered
/// it, or one of the two written for the types the program declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapeDocument {
    /// The location the program's `io.shex("…")` / `io.shacl("…")` resolves to;
    /// for a generated document, the program's own location with `.shex` or
    /// `.shacl.ttl` in place of `.fossil`, a name beside it and not a file
    /// anything wrote.
    pub location: String,
    /// The language the document is written in, when the program says: the
    /// constructor that names it, or the language a generated one is written in.
    pub language: Option<ShapeLanguage>,
    /// `true` for a document written for the declared types.
    pub generated: bool,
    /// Its text.
    pub text: String,
}

/// A shape language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeLanguage {
    /// `ShExC`.
    ShEx,
    /// SHACL, in Turtle.
    Shacl,
}

/// Why a program has no plan.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The program has errors; its diagnostics say which.
    #[error("the program does not compile")]
    DoesNotCompile,
    /// A construct this backend does not lower yet, named.
    #[error("{0}")]
    Unsupported(String),
}

/// The plan of `file`: its graph's schema, the query of each table, and the
/// shapes the graph conforms to.
///
/// A source is read with its columns typed as the PROGRAM types them (the row
/// type the checker holds), never as the engine would infer them: a column of
/// zip codes that a profile called text stays text.
///
/// # Errors
///
/// [`Refusal::DoesNotCompile`] when lowering any mapping is poisoned, and
/// [`Refusal::Unsupported`] for a construct named in it.
pub fn compile(db: &dyn fossil_base::Db, file: SourceFile) -> Result<Plan, Refusal> {
    let program_dir = fossil_base::location::program_dir(file.path(db));
    let anchor = SourceAnchor::new(&program_dir, fossil_base::connections(db));
    let mut q = Query::default();
    let mut types: Vec<VertexType> = Vec::new();
    let mut edges: Vec<Edge> = Vec::new();

    for (m, &mapping) in fossil_hir::def_map::def_map(db, file)
        .mappings(db)
        .iter()
        .enumerate()
    {
        let mir = fossil_mir::lower_to_mir_pg(db, mapping);
        if mir.error(db).is_some() {
            return Err(Refusal::DoesNotCompile);
        }
        let ops = mir.ops(db);
        let mut rel: BTreeMap<usize, Relation> = BTreeMap::new();
        for (i, op) in ops.iter().enumerate() {
            match op {
                Op::EmitVertex {
                    input,
                    type_name,
                    shape,
                    id,
                    props,
                    ..
                } => {
                    let from = relation(&rel, *input)?;
                    let name = format!("m{m}_vertex");
                    let mut cols = vec![format!("{} AS {}", iri(id, from)?, ident("subject"))];
                    let mut emitted = Vec::new();
                    for p in props {
                        let prim = fossil_hir::shapes::inner_primitive(db, p.ty);
                        let emitted_prop = Prop::of(p, prim);
                        let value = if emitted_prop.term == Term::Iri {
                            iri(&p.value, from)?
                        } else {
                            expr(&p.value, from)?
                        };
                        cols.push(format!("{} AS {}", typed(&value, prim), ident(&p.name)));
                        emitted.push(emitted_prop);
                    }
                    q.cte(
                        &name,
                        format!("SELECT {} FROM {}", cols.join(", "), ident(&from.name)),
                    );
                    let part = Part {
                        cte: name,
                        props: emitted,
                    };
                    match types.iter_mut().find(|t| t.label == type_name.as_str()) {
                        Some(t) => t.parts.push(part),
                        None => types.push(VertexType {
                            label: type_name.to_string(),
                            shape: shape.to_string(),
                            parts: vec![part],
                        }),
                    }
                }
                Op::EmitEdge {
                    input,
                    edge_type,
                    rdf_uri,
                    src_type,
                    dst_type,
                    src_id,
                    dst_id,
                    single_valued,
                } => {
                    let from = relation(&rel, *input)?;
                    let name = format!("m{m}_edge{i}");
                    q.cte(
                        &name,
                        format!(
                            "SELECT {} AS s, {} AS o FROM {}",
                            iri(src_id, from)?,
                            iri(dst_id, from)?,
                            ident(&from.name)
                        ),
                    );
                    edges.push(Edge {
                        cte: name,
                        label: edge_type.to_string(),
                        predicate: rdf_uri.as_ref().map(ToString::to_string),
                        src_type: src_type.to_string(),
                        dst_type: dst_type.to_string(),
                        single: *single_valued,
                    });
                }
                Op::Sink { .. } => {}
                _ => {
                    let r = lower(db, anchor, op, &rel, &format!("m{m}_o{i}"), &mut q)?;
                    rel.insert(i, r);
                }
            }
        }
    }

    // Each vertex type's table: its rows, its subjects, and the typed table.
    let types: Vec<Vertex> = types.into_iter().map(|t| vertex(t, &mut q)).collect();

    // Each edge type: the edges of one predicate from one vertex type to
    // another, whichever mappings write them. An edge with no predicate is not
    // RDF, and one to a type nothing writes has no destination.
    let mut edge_types: Vec<EdgeTable> = Vec::new();
    for e in edges {
        let Some(predicate) = e.predicate else {
            continue;
        };
        if !types.iter().any(|t| t.label == e.src_type)
            || !types.iter().any(|t| t.label == e.dst_type)
        {
            continue;
        }
        match edge_types.iter_mut().find(|x| {
            x.source == e.src_type && x.predicate == predicate && x.destination == e.dst_type
        }) {
            Some(x) => x.ctes.push(e.cte),
            None => edge_types.push(EdgeTable {
                label: e.label,
                predicate,
                source: e.src_type,
                destination: e.dst_type,
                single: e.single,
                ctes: vec![e.cte],
            }),
        }
    }
    for (i, e) in edge_types.iter().enumerate() {
        let union = e
            .ctes
            .iter()
            .map(|c| format!("SELECT s, o FROM {}", ident(c)))
            .collect::<Vec<_>>()
            .join(" UNION ALL ");
        q.cte(
            &edge_cte(i),
            format!(
                "SELECT DISTINCT s AS source, o AS destination FROM ({union}) \
                 WHERE s IS NOT NULL AND o IS NOT NULL \
                 AND s IN (SELECT subject FROM {}) AND o IN (SELECT subject FROM {})",
                ident(&format!("subjects:{}", e.source)),
                ident(&format!("subjects:{}", e.destination)),
            ),
        );
    }

    let checks = counts(db, file, &types, &edge_types);
    let vertices = types
        .iter()
        .map(|t| {
            // The CTEs every table shares are defined in each query; `DuckDB`
            // runs only those its own answer reaches.
            let mut q = q.clone();
            let columns = std::iter::once(ident("subject"))
                .chain(t.props.iter().map(|p| ident(&p.name)))
                .collect::<Vec<_>>()
                .join(", ");
            let own: Vec<&str> = checks
                .iter()
                .filter(|(of, _)| *of == t.label)
                .map(|(_, check)| check.as_str())
                .collect();
            let from = ident(&format!("vertex:{}", t.label));
            let sql = if own.is_empty() {
                let mut sql = q.render();
                let _ = writeln!(sql, "SELECT {columns} FROM {from} ORDER BY subject");
                sql
            } else {
                q.cte("checks", own.join("\nUNION ALL\n"));
                let mut sql = q.render();
                // A row of `checks` is a refused run: selecting it raises the
                // error, so the type answers every row or none.
                let nulls = ", NULL".repeat(t.props.len());
                let _ = writeln!(
                    sql,
                    "SELECT {columns} FROM {from} \
                     UNION ALL SELECT error(message)::VARCHAR{nulls} FROM checks \
                     ORDER BY 1"
                );
                sql
            };
            Table {
                label: t.label.clone(),
                sql,
            }
        })
        .collect();
    let edges = (0..edge_types.len())
        .map(|i| {
            let mut sql = q.render();
            let _ = writeln!(
                sql,
                "SELECT source, destination FROM {} ORDER BY source, destination",
                ident(&edge_cte(i))
            );
            Table {
                label: edge_types[i].label.clone(),
                sql,
            }
        })
        .collect();

    Ok(Plan {
        schema: schema(db, file, &types, &edge_types),
        vertices,
        edges,
        shapes: shapes(db, file),
    })
}

/// The name of the `i`th edge type's common table expression.
fn edge_cte(i: usize) -> String {
    format!("edges:{i}")
}

/// The schema of the tables [`compile`] wrote: each vertex type with its
/// properties as written, each edge type, and what the program's output shapes
/// say of them beside — the annotations, the languages a tag must match.
fn schema(
    db: &dyn fossil_base::Db,
    file: SourceFile,
    types: &[Vertex],
    edges: &[EdgeTable],
) -> GraphSchema {
    let declared = fossil_hir::graph_type::graph_type(db, file).unwrap_or_default();
    let nodes = types
        .iter()
        .map(|t| {
            let node = declared.node_by_iri(&t.shape);
            NodeType {
                label: t.label.clone(),
                iri: Some(t.shape.clone()),
                properties: t
                    .props
                    .iter()
                    .map(|p| {
                        let said = p
                            .predicate
                            .as_deref()
                            .and_then(|iri| node.and_then(|n| n.property_by_iri(iri)));
                        Property {
                            name: p.name.clone(),
                            datatype: p.datatype,
                            iri: p.predicate.clone(),
                            term: Some(p.term.clone()),
                            cardinality: if p.single {
                                Cardinality::Single
                            } else {
                                Cardinality::Multi
                            },
                            annotations: said.map(|s| s.annotations.clone()).unwrap_or_default(),
                            languages: said.map(|s| s.languages.clone()).unwrap_or_default(),
                        }
                    })
                    .collect(),
                annotations: node.map(|n| n.annotations.clone()).unwrap_or_default(),
            }
        })
        .collect();
    let edges = edges
        .iter()
        .map(|e| EdgeType {
            label: e.label.clone(),
            iri: Some(e.predicate.clone()),
            source: e.source.clone(),
            destination: e.destination.clone(),
            cardinality: if e.single {
                Cardinality::Single
            } else {
                Cardinality::Multi
            },
            annotations: declared
                .edges
                .iter()
                .find(|d| {
                    d.source == e.source
                        && d.destination == e.destination
                        && d.iri.as_deref() == Some(e.predicate.as_str())
                })
                .map(|d| d.annotations.clone())
                .unwrap_or_default(),
        })
        .collect();
    GraphSchema { nodes, edges }
}

/// The plan read as RDF: for each vertex type, in the plan's order, a query
/// answering `(s, type, p, o, datatype, lang)` — its subjects' triples, and
/// the edges they leave by — ordered, every row once. Each query reads the
/// plan's own: a type's table, and the tables of the edge types it is the
/// source of, so it raises what they raise.
///
/// A property with no predicate is not RDF, and writes no triple.
#[must_use]
pub fn triples(plan: &Plan) -> Vec<Table> {
    plan.schema
        .nodes
        .iter()
        .zip(&plan.vertices)
        .map(|(node, table)| {
            let label = string(&node.label);
            let mut ctes = vec![format!("{} AS MATERIALIZED (\n{}\n)", ident("vertex"), table.sql)];
            let mut branches = Vec::new();
            for p in &node.properties {
                let Some(predicate) = &p.iri else { continue };
                let x = ident("x");
                let (o, datatype, lang) = if p.datatype == Primitive::LangText {
                    (
                        format!("struct_extract({x}, 'value')"),
                        string(RDF_LANG_STRING),
                        format!("struct_extract({x}, 'lang')"),
                    )
                } else {
                    let datatype = match &p.term {
                        Some(Term::Iri) | None => None,
                        Some(Term::Literal(Some(x))) => Some(x.as_str().to_string()),
                        Some(Term::Literal(None)) => Some(Xsd::try_from(p.datatype).map_or_else(
                            |_| "http://www.w3.org/2001/XMLSchema#string".to_string(),
                            |x| x.as_str().to_string(),
                        )),
                    };
                    (
                        lexical(&x, Some(p.datatype)),
                        datatype.as_deref().map_or_else(|| "NULL".to_string(), string),
                        "NULL".to_string(),
                    )
                };
                let column = ident(&p.name);
                let values = match p.cardinality {
                    Cardinality::Single => format!("SELECT subject, {column} AS {x} FROM {}", ident("vertex")),
                    Cardinality::Multi => format!("SELECT subject, unnest({column}) AS {x} FROM {}", ident("vertex")),
                };
                branches.push(format!(
                    "SELECT subject AS s, {label} AS type, {} AS p, {o} AS o, {datatype} AS datatype, \
                     {lang} AS lang FROM ({values}) WHERE {x} IS NOT NULL",
                    string(predicate),
                ));
            }
            for (i, (edge, e)) in plan.schema.edges.iter().zip(&plan.edges).enumerate() {
                let Some(predicate) = &edge.iri else { continue };
                if edge.source != node.label {
                    continue;
                }
                let name = ident(&format!("edges:{i}"));
                ctes.push(format!("{name} AS (\n{}\n)", e.sql));
                branches.push(format!(
                    "SELECT source AS s, {label} AS type, {} AS p, destination AS o, \
                     NULL AS datatype, NULL AS lang FROM {name}",
                    string(predicate),
                ));
            }
            if branches.is_empty() {
                branches.push(
                    "SELECT NULL::VARCHAR AS s, NULL::VARCHAR AS type, NULL::VARCHAR AS p, \
                     NULL::VARCHAR AS o, NULL::VARCHAR AS datatype, NULL::VARCHAR AS lang WHERE false"
                        .to_string(),
                );
            }
            // The type's own table is read even when it writes no triple, so
            // its checks run: no subject is NULL but the row a check raises on.
            branches.push(format!(
                "SELECT NULL, NULL, NULL, NULL, NULL, NULL FROM {} WHERE subject IS NULL",
                ident("vertex")
            ));
            Table {
                label: node.label.clone(),
                sql: format!(
                    "WITH {}\nSELECT s, type, p, o, datatype, lang FROM (\n{}\n) \
                     ORDER BY s, type, p, o, datatype, lang\n",
                    ctes.join(",\n"),
                    branches.join("\nUNION\n"),
                ),
            }
        })
        .collect()
}

// ─────────────────────────────────────────────────────────────── the query

/// The common table expressions, in the order they are defined: an operator's
/// inputs are always defined before it.
#[derive(Default, Clone)]
struct Query {
    ctes: Vec<(String, String)>,
}

impl Query {
    fn cte(&mut self, name: &str, body: String) {
        self.ctes.push((name.to_string(), body));
    }

    fn render(&self) -> String {
        let mut out = String::from("WITH\n");
        for (i, (name, body)) in self.ctes.iter().enumerate() {
            let sep = if i + 1 == self.ctes.len() { "" } else { "," };
            let _ = writeln!(out, "{} AS (\n{body}\n){sep}", ident(name));
        }
        out
    }
}

/// A relation the query defines: its name, and its columns as
/// `(qualifier, column)` — each one named `"qualifier.column"` in SQL.
#[derive(Clone)]
struct Relation {
    name: String,
    cols: Vec<(SmolStr, SmolStr)>,
}

impl Relation {
    /// The SQL column a `ColRef` names. An unqualified reference (a field of
    /// the mapping's own row) is the one column of that name.
    fn column(&self, source: &str, column: &str) -> Result<String, Refusal> {
        let hit = self
            .cols
            .iter()
            .find(|(q, c)| c == column && (source.is_empty() || q == source));
        hit.map(|(q, c)| ident(&qualified(q, c))).ok_or_else(|| {
            Refusal::Unsupported(format!(
                "`{source}.{column}` is not a column of `{}`",
                self.name
            ))
        })
    }
}

fn relation(rel: &BTreeMap<usize, Relation>, i: usize) -> Result<&Relation, Refusal> {
    rel.get(&i)
        .ok_or_else(|| Refusal::Unsupported(format!("op {i} is not a relation")))
}

/// Every column of `from` under `name`: the select list, and the columns.
fn requalify(from: &Relation, name: &SmolStr) -> (String, Vec<(SmolStr, SmolStr)>) {
    let cols: Vec<(SmolStr, SmolStr)> = from
        .cols
        .iter()
        .map(|(_, c)| (name.clone(), c.clone()))
        .collect();
    let select = from
        .cols
        .iter()
        .zip(&cols)
        .map(|((q, c), (nq, nc))| {
            format!(
                "{} AS {}",
                ident(&qualified(q, c)),
                ident(&qualified(nq, nc))
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    (select, cols)
}

fn qualified(q: &str, c: &str) -> String {
    format!("{q}.{c}")
}

/// One relational operator as one CTE named `name`.
fn lower(
    db: &dyn fossil_base::Db,
    anchor: SourceAnchor<'_>,
    op: &Op<'_>,
    rel: &BTreeMap<usize, Relation>,
    name: &str,
    q: &mut Query,
) -> Result<Relation, Refusal> {
    let (cols, body) = match op {
        Op::Source {
            uri,
            format,
            row_type,
            binding,
        } => {
            let TyKind::Record(record) = row_type.kind(db) else {
                return Err(Refusal::Unsupported(format!(
                    "the source `{binding}` has no row type: its columns are not known"
                )));
            };
            let fields: Vec<(SmolStr, Option<Primitive>)> = record
                .fields(db)
                .iter()
                .map(|f| {
                    (
                        f.name.clone(),
                        fossil_hir::shapes::inner_primitive(db, f.ty),
                    )
                })
                .collect();
            let location = anchor.location(uri);
            // No columns is no description: the host read nothing from the
            // source, and every column the mapping names would be refused as
            // missing from a source that is itself what is missing.
            if fields.is_empty() {
                return Err(Refusal::Unsupported(format!(
                    "the source `{binding}` has no columns: nothing was read from `{uri}`"
                )));
            }
            let reader = reader(&location, format, &fields)?;
            let cols: Vec<(SmolStr, SmolStr)> = fields
                .iter()
                .map(|(f, _)| (binding.clone(), f.clone()))
                .collect();
            let select = fields
                .iter()
                .map(|(f, p)| {
                    format!(
                        "{} AS {}",
                        typed(&ident(f), *p),
                        ident(&qualified(binding, f))
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            (cols, format!("SELECT {select} FROM {reader}"))
        }
        Op::Filter { input, pred } => {
            let from = relation(rel, *input)?;
            (
                from.cols.clone(),
                format!(
                    "SELECT * FROM {} WHERE {}",
                    ident(&from.name),
                    expr(pred, from)?
                ),
            )
        }
        Op::Project { input, cols } => {
            let from = relation(rel, *input)?;
            let mut out = Vec::new();
            let mut select = Vec::new();
            for c in cols {
                select.push(from.column(&c.source, &c.column)?);
                let q = from
                    .cols
                    .iter()
                    .find(|(q, n)| *n == c.column && (c.source.is_empty() || *q == c.source))
                    .map_or_else(|| c.source.clone(), |(q, _)| q.clone());
                out.push((q, c.column.clone()));
            }
            (
                out,
                format!("SELECT {} FROM {}", select.join(", "), ident(&from.name)),
            )
        }
        Op::Extend {
            input,
            field,
            expr: e,
        } => {
            let from = relation(rel, *input)?;
            let mut cols = from.cols.clone();
            let q = cols.first().map(|(q, _)| q.clone()).unwrap_or_default();
            cols.push((q.clone(), field.clone()));
            (
                cols,
                format!(
                    "SELECT *, {} AS {} FROM {}",
                    expr(e, from)?,
                    ident(&qualified(&q, field)),
                    ident(&from.name)
                ),
            )
        }
        Op::Rename { input, old, new } => {
            let from = relation(rel, *input)?;
            let mut select = Vec::new();
            let mut cols = Vec::new();
            for (q, c) in &from.cols {
                let n = if c == old { new.clone() } else { c.clone() };
                select.push(format!(
                    "{} AS {}",
                    ident(&qualified(q, c)),
                    ident(&qualified(q, &n))
                ));
                cols.push((q.clone(), n));
            }
            (
                cols,
                format!("SELECT {} FROM {}", select.join(", "), ident(&from.name)),
            )
        }
        Op::Distinct { input } => {
            let from = relation(rel, *input)?;
            (
                from.cols.clone(),
                format!("SELECT DISTINCT * FROM {}", ident(&from.name)),
            )
        }
        // `UNION ALL` by position, then every column re-qualified under the
        // relation the op names: neither side's qualifier is the union's.
        Op::Union {
            left,
            right,
            relation: name_,
        } => {
            let (l, r) = (relation(rel, *left)?, relation(rel, *right)?);
            // `UNION ALL` pairs by position and names the result after the
            // left side, so each side is re-qualified under its own names.
            let (left_select, cols) = requalify(l, name_);
            let (right_select, _) = requalify(r, name_);
            (
                cols,
                format!(
                    "SELECT {left_select} FROM {} UNION ALL SELECT {right_select} FROM {}",
                    ident(&l.name),
                    ident(&r.name)
                ),
            )
        }
        Op::GroupBy {
            input,
            keys,
            aggs,
            relation: name_,
        } => {
            let from = relation(rel, *input)?;
            let mut cols = Vec::new();
            let mut select = Vec::new();
            let mut group = Vec::new();
            for k in keys {
                let c = from.column(&k.source, &k.column)?;
                group.push(c.clone());
                select.push(c);
                cols.push((k.source.clone(), k.column.clone()));
            }
            for a in aggs {
                let arg = from.column(&a.column.source, &a.column.column)?;
                let f = match a.agg_fn {
                    AggFn::Sum => "sum",
                    AggFn::Avg => "avg",
                    AggFn::Min => "min",
                    AggFn::Max => "max",
                };
                let prim = fossil_hir::shapes::inner_primitive(db, a.ty);
                select.push(format!(
                    "{} AS {}",
                    typed(&format!("{f}({arg})"), prim),
                    ident(&qualified(name_, &a.out_field))
                ));
                cols.push((name_.clone(), a.out_field.clone()));
            }
            let by = if group.is_empty() {
                String::new()
            } else {
                format!(" GROUP BY {}", group.join(", "))
            };
            (
                cols,
                format!(
                    "SELECT {} FROM {}{by}",
                    select.join(", "),
                    ident(&from.name)
                ),
            )
        }
        // `fila(izq) ++ fila(der)`: every column of both sides, under the names
        // each side is addressed by; an alias re-qualifies its side.
        Op::Join {
            left,
            right,
            on,
            kind,
        } => {
            let sql_kind = match kind {
                JoinKind::Inner => "INNER",
                JoinKind::LeftOuter => "LEFT",
                JoinKind::RightOuter => "RIGHT",
                JoinKind::Full => "FULL",
            };
            let side =
                |s: &fossil_mir::JoinSide| -> Result<(String, Vec<(SmolStr, SmolStr)>), Refusal> {
                    let from = relation(rel, s.input)?;
                    let Some(alias) = &s.alias else {
                        return Ok((ident(&from.name), from.cols.clone()));
                    };
                    let (select, cols) = requalify(from, alias);
                    Ok((
                        format!("(SELECT {select} FROM {})", ident(&from.name)),
                        cols,
                    ))
                };
            let (lsql, lcols) = side(left)?;
            let (rsql, rcols) = side(right)?;
            let mut cols = lcols;
            cols.extend(rcols);
            let joined = Relation {
                name: name.to_string(),
                cols: cols.clone(),
            };
            (
                cols,
                format!(
                    "SELECT * FROM {lsql} AS __l {sql_kind} JOIN {rsql} AS __r ON {}",
                    expr(on, &joined)?
                ),
            )
        }
        Op::Empty { schema } => (
            schema
                .iter()
                .map(|c| (SmolStr::default(), c.clone()))
                .collect(),
            format!(
                "SELECT {} WHERE false",
                if schema.is_empty() {
                    "NULL AS __empty".to_string()
                } else {
                    schema
                        .iter()
                        .map(|c| format!("NULL AS {}", ident(&qualified("", c))))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ),
        ),
        Op::EmitVertex { .. } | Op::EmitEdge { .. } | Op::Sink { .. } => {
            return Err(Refusal::Unsupported("an emit op is not a relation".into()));
        }
    };
    q.cte(name, body);
    Ok(Relation {
        name: name.to_string(),
        cols,
    })
}

/// The table function that reads a source, its columns typed as the program
/// types them.
fn reader(
    location: &str,
    format: &SourceFormat,
    fields: &[(SmolStr, Option<Primitive>)],
) -> Result<String, Refusal> {
    let columns = fields
        .iter()
        .map(|(f, p)| format!("{}: {}", string(f), string(duck_type(*p))))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(match format {
        SourceFormat::Csv { delimiter } => {
            let delim = delimiter
                .as_ref()
                .map(|d| format!(", delim = {}", string(d)))
                .unwrap_or_default();
            format!(
                "read_csv({}, header = true, columns = {{{columns}}}{delim})",
                string(location)
            )
        }
        SourceFormat::Json => format!("read_json({}, columns = {{{columns}}})", string(location)),
        SourceFormat::Parquet => format!("read_parquet({})", string(location)),
        SourceFormat::Provider { name } => {
            return Err(Refusal::Unsupported(format!(
                "`io.{name}` is read by a provider, and this backend reads no provider"
            )));
        }
    })
}

/// The `DuckDB` type a value of a fossil primitive is held in.
const fn duck_type(p: Option<Primitive>) -> &'static str {
    match p {
        Some(Primitive::Int | Primitive::Year) => "BIGINT",
        Some(Primitive::Decimal) => DECIMAL,
        Some(Primitive::Float) => "DOUBLE",
        Some(Primitive::Bool) => "BOOLEAN",
        Some(Primitive::Date) => "DATE",
        Some(Primitive::DateTime) => "TIMESTAMP",
        Some(Primitive::Instant) => "TIMESTAMPTZ",
        Some(Primitive::Time) => "TIME",
        Some(Primitive::Text | Primitive::LangText | Primitive::Iri) | None => "VARCHAR",
    }
}

/// The `DuckDB` type a [`Primitive::Decimal`] is held in: the widest exact
/// decimal `DuckDB` has (38 digits), at a fixed scale of 10, so every decimal of
/// one program adds and compares without a cast. `xsd:decimal` is unbounded;
/// a value with more than 28 integer digits does not fit, and the CAST refuses it.
const DECIMAL: &str = "DECIMAL(38, 10)";

/// `e` cast to the type a primitive is held in — the CAST that makes a column
/// the program's type and not the engine's guess. A tagged text is a struct,
/// and is left as `str.lang` built it.
fn typed(e: &str, p: Option<Primitive>) -> String {
    match p {
        Some(Primitive::LangText) | None => e.to_string(),
        p => format!("CAST({e} AS {})", duck_type(p)),
    }
}

// ─────────────────────────────────────────────────────────────── vertices

/// A vertex type as the mappings write it: each mapping's part.
struct VertexType {
    label: String,
    shape: String,
    parts: Vec<Part>,
}

/// A vertex type once its table is defined: `rows:`, `subjects:` and
/// `vertex:` and its label, and its properties in table order.
struct Vertex {
    label: String,
    shape: String,
    parts: Vec<Part>,
    props: Vec<Prop>,
}

/// One mapping's contribution to a vertex type: its CTE and the properties it
/// writes.
struct Part {
    cte: String,
    props: Vec<Prop>,
}

#[derive(Clone)]
struct Prop {
    name: String,
    predicate: Option<String>,
    /// The type the column holds: the value's, else what its term says.
    datatype: Primitive,
    /// The RDF term it is written as: the shape's, else its type's.
    term: Term,
    single: bool,
}

impl Prop {
    fn of(p: &VProp<'_>, primitive: Option<Primitive>) -> Self {
        let term = p
            .term
            .clone()
            .unwrap_or_else(|| Term::of(primitive.unwrap_or(Primitive::Text)));
        let datatype = primitive.unwrap_or(if term == Term::Iri {
            Primitive::Iri
        } else {
            Primitive::Text
        });
        Self {
            name: p.name.to_string(),
            predicate: p.rdf_uri.as_ref().map(ToString::to_string),
            datatype,
            term,
            single: p.single_valued,
        }
    }
}

/// The run's half of each field's count (Table "what is decided statically"):
/// for every vertex type a mapping produces and every field of its shape whose
/// `(min, max)` the type of a value cannot decide, a query whose rows are the
/// subjects outside it, each with the message the run fails with. A field the
/// shape bounds by nothing (`*`) asks nothing.
///
/// A subject's values are counted in its type's table, after every mapping of
/// the type has written, and its edges in the edge types' tables, after every
/// dangling edge has been dropped, so a count is the one Definition
/// "conformance" reads: `O`, the objects of the subject on the predicate. A
/// language-tagged field is bounded per tag, as `G` reads it (one value per
/// language); its minimum is over all of them.
///
/// Only a count of severity `violation` refuses the run. A warning or an info
/// is not reported yet, and so is not checked.
fn counts(
    db: &dyn fossil_base::Db,
    file: SourceFile,
    types: &[Vertex],
    edges: &[EdgeTable],
) -> Vec<(String, String)> {
    let Ok(Some(shapes)) = fossil_hir::graph_type::output_shapes(db, file) else {
        return Vec::new();
    };
    let rules = fossil_hir::lower::lower_to_hir(db, file).rules(db);
    let mut out = Vec::new();
    for shape in shapes.shapes() {
        let label = fossil_graph_schema::shapes::local_name(&shape.iri);
        let Some(t) = types.iter().find(|t| t.label == label) else {
            continue;
        };
        let table = ident(&format!("vertex:{label}"));
        for c in &shape.properties {
            let severity = rules
                .counts
                .iter()
                .find(|r| r.shape == shape.iri.as_str() && r.field == c.name.as_str())
                .map_or(ConstraintSeverity::Violation, |r| r.severity);
            if severity != ConstraintSeverity::Violation {
                continue;
            }
            let columns: Vec<&Prop> = t
                .props
                .iter()
                .filter(|p| p.predicate.as_deref() == Some(c.predicate.as_str()))
                .collect();
            // The values of the subject `v` on the predicate: its columns'
            // and its edges'.
            let mut values: Vec<String> = columns
                .iter()
                .map(|p| {
                    let col = format!("v.{}", ident(&p.name));
                    if p.single {
                        format!("CAST({col} IS NOT NULL AS BIGINT)")
                    } else {
                        format!("coalesce(len({col}), 0)")
                    }
                })
                .collect();
            values.extend(
                edges
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.source == label && e.predicate == c.predicate.as_str())
                    .map(|(i, _)| {
                        format!(
                            "(SELECT count(*) FROM {} e WHERE e.source = v.subject)",
                            ident(&edge_cte(i))
                        )
                    }),
            );
            let n = if values.is_empty() {
                "0".to_string()
            } else {
                values.join(" + ")
            };
            let tagged = c.datatype() == Some(Primitive::LangText);
            let (min, max) = (c.occurs.min, c.occurs.max);
            let what = format!("`{label}.{}`: ", c.name).replace('\'', "''");
            if min > 0 {
                out.push((label.to_string(), format!(
                    "SELECT '{what}' || subject || ' has ' || n || ' values, and {min} are required' AS message \
                     FROM (SELECT v.subject, {n} AS n FROM {table} v) WHERE n < {min}",
                )));
            }
            let Some(max) = max else { continue };
            match (tagged, columns.first()) {
                // One value per language: the tagged values, counted per tag.
                (true, Some(p)) => {
                    let col = ident(&p.name);
                    let list = if p.single {
                        format!("CASE WHEN {col} IS NULL THEN NULL ELSE [{col}] END")
                    } else {
                        col
                    };
                    out.push((label.to_string(), format!(
                        "SELECT '{what}' || subject || ' has ' || count(*) || ' values in one language, and at most {max} are allowed' AS message \
                         FROM (SELECT subject, unnest({list}) AS u FROM {table}) GROUP BY subject, struct_extract(u, 'lang') HAVING count(*) > {max}",
                    )));
                }
                (true, None) => {}
                (false, _) => out.push((label.to_string(), format!(
                    "SELECT '{what}' || subject || ' has ' || n || ' values, and at most {max} are allowed' AS message \
                     FROM (SELECT v.subject, {n} AS n FROM {table} v) WHERE n > {max}",
                ))),
            }
        }
        out.extend(
            asserts(db, rules, shape.iri.as_str(), t)
                .into_iter()
                .map(|check| (label.to_string(), check)),
        );
    }
    out
}

/// The run's half of a declared type's `@assert`s of severity `violation`: the
/// checker folds a constant through them at the line that writes it, and every
/// value read from the data is checked here, one row of the type's values at a
/// time. A name is a column of the type's rows; an absent value is not checked
/// (SHACL's rule, and what lets `Option<T>` compose with an assertion), so a
/// condition that reads one is taken to hold.
fn asserts(
    db: &dyn fossil_base::Db,
    rules: &fossil_hir::asserts::DeclaredRules,
    shape: &str,
    t: &Vertex,
) -> Vec<String> {
    let label = t.label.as_str();
    let mut names: Vec<&str> = Vec::new();
    for p in t.parts.iter().flat_map(|part| &part.props) {
        if !names.contains(&p.name.as_str()) {
            names.push(&p.name);
        }
    }
    let from = Relation {
        name: format!("rows:{label}"),
        cols: names
            .iter()
            .map(|n| (SmolStr::new_static("_"), SmolStr::new(n)))
            .collect(),
    };
    let select = std::iter::once(ident("subject"))
        .chain(
            names
                .iter()
                .map(|n| format!("{} AS {}", ident(n), ident(&qualified("_", n)))),
        )
        .collect::<Vec<_>>()
        .join(", ");
    rules
        .asserts
        .iter()
        .filter(|a| a.shape == shape && a.severity == ConstraintSeverity::Violation)
        .filter_map(|a| {
            let cond = expr(&fossil_mir::lower::lower_condition(db, &a.condition), &from).ok()?;
            let on = a
                .field
                .as_ref()
                .map_or_else(|| format!("`{label}`"), |f| format!("`{label}.{f}`"));
            let present = a.field.as_ref().map_or_else(String::new, |f| {
                format!(" AND {} IS NOT NULL", ident(&qualified("_", f)))
            });
            Some(format!(
                "SELECT {} || subject || {} AS message FROM (SELECT {select} FROM {}) \
                 WHERE NOT coalesce({cond}, true){present}",
                string(&format!("{on}: ")),
                string(&format!(" fails `{}`", a.text)),
                ident(&from.name),
            ))
        })
        .collect()
}

/// A vertex type's table: the union of its mappings' rows, a row a subject.
/// A single-valued property holds the one value its rows offer, or the run
/// fails naming the subject and both values; a multi-valued one, its distinct
/// values, sorted. A tagged text's tag is lower-cased here, or the run fails
/// naming it.
fn vertex(t: VertexType, q: &mut Query) -> Vertex {
    let mut props: Vec<Prop> = Vec::new();
    for part in &t.parts {
        for p in &part.props {
            if !props.iter().any(|x| x.name == p.name) {
                props.push(p.clone());
            }
        }
    }
    // Every part aligned by name, a NULL where a mapping does not write one.
    let rows = format!("rows:{}", t.label);
    let union = t
        .parts
        .iter()
        .map(|part| {
            let cols = std::iter::once(ident("subject"))
                .chain(props.iter().map(|p| {
                    if part.props.iter().any(|x| x.name == p.name) {
                        ident(&p.name)
                    } else {
                        format!("NULL AS {}", ident(&p.name))
                    }
                }))
                .collect::<Vec<_>>()
                .join(", ");
            format!("SELECT {cols} FROM {}", ident(&part.cte))
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    q.cte(&rows, union);
    q.cte(
        &format!("subjects:{}", t.label),
        format!(
            "SELECT DISTINCT subject FROM {} WHERE subject IS NOT NULL",
            ident(&rows)
        ),
    );

    // Each value as the table holds it: a tagged text whose text is absent is
    // absent, and one whose tag is not BCP 47 fails the run.
    let values = format!("values:{}", t.label);
    let cols = std::iter::once(ident("subject"))
        .chain(props.iter().map(|p| {
            let c = ident(&p.name);
            if p.datatype == Primitive::LangText {
                format!(
                    "CASE WHEN struct_extract_at({c}, 1) IS NULL THEN NULL \
                     ELSE struct_pack(value := CAST(struct_extract_at({c}, 1) AS VARCHAR), lang := {}) END AS {c}",
                    language(&format!("struct_extract_at({c}, 2)"), &t.label, &p.name),
                )
            } else {
                c
            }
        }))
        .collect::<Vec<_>>()
        .join(", ");
    q.cte(
        &values,
        format!(
            "SELECT {cols} FROM {} WHERE subject IS NOT NULL",
            ident(&rows)
        ),
    );

    let cols = std::iter::once(ident("subject"))
        .chain(props.iter().map(|p| {
            let c = ident(&p.name);
            if p.single {
                format!(
                    "CASE WHEN min({c}) IS DISTINCT FROM max({c}) THEN error('`{}.{}`: ' || subject || ' has two values, ' || CAST(min({c}) AS VARCHAR) || ' and ' || CAST(max({c}) AS VARCHAR)) ELSE min({c}) END AS {c}",
                    t.label.replace('\'', "''"),
                    p.name.replace('\'', "''"),
                )
            } else {
                format!(
                    "CASE WHEN count({c}) = 0 THEN NULL ELSE list_sort(list_distinct(list({c}))) END AS {c}"
                )
            }
        }))
        .collect::<Vec<_>>()
        .join(", ");
    q.cte(
        &format!("vertex:{}", t.label),
        format!("SELECT {cols} FROM {} GROUP BY subject", ident(&values)),
    );
    Vertex {
        label: t.label,
        shape: t.shape,
        parts: t.parts,
        props,
    }
}
/// A valid BCP 47 language tag, as `fossil_hir::terms::valid_language_tag`
/// decides it: RFC 5646 §2.1's `langtag` with a primary language of two or
/// three letters, `privateuse`, or an irregular grandfathered tag (the regular
/// ones are `langtag`s). Matched case-insensitively. The tests hold it to the
/// checker's function over a corpus.
const LANGUAGE_TAG: &str = "[a-z]{2,3}(-[a-z]{3}){0,3}(-[a-z]{4})?(-([a-z]{2}|[0-9]{3}))?\
(-([a-z0-9]{5,8}|[0-9][a-z0-9]{3}))*(-[0-9a-wyz](-[a-z0-9]{2,8})+)*(-x(-[a-z0-9]{1,8})+)?\
|x(-[a-z0-9]{1,8})+\
|en-gb-oed|i-ami|i-bnn|i-default|i-enochian|i-hak|i-klingon|i-lux|i-mingo|i-navajo|i-pwn\
|i-tao|i-tay|i-tsu|sgn-be-fr|sgn-be-nl|sgn-ch-de";

/// A tagged value's tag, lower-cased (RDF 1.1 Concepts §3.3), or the run
/// fails naming the subject and the tag: a constant tag is the checker's
/// (`syntax/invalid-language-tag`), and one read from a column is the data's,
/// which only the run sees. It fails rather than falling back to no language: an `rdf:langString`
/// with no tag is not a term.
fn language(tag: &str, label: &str, property: &str) -> String {
    format!(
        "CASE WHEN regexp_full_match(coalesce({tag}, ''), {}, 'i') THEN lower({tag}) \
         ELSE error('`{}.{}`: ' || subject || ' has a value tagged ' || coalesce('`' || {tag} || '`', 'NULL') \
         || ', which is not a valid BCP 47 language tag') END",
        string(&format!("({LANGUAGE_TAG})")),
        label.replace('\'', "''"),
        property.replace('\'', "''"),
    )
}

/// A value's lexical form: its text; a `DateTime` with the `T` of
/// `xsd:dateTime` and no zone, as R2RML §10.2 writes a `TIMESTAMP`; a
/// `Instant` as XML Schema 1.1's canonical `xsd:dateTimeStamp`, in UTC
/// (Part 2 §3.3.7.2): `2010-02-19T09:16:53.438Z`.
///
/// An instant is written through `epoch_ms`, which no session `TimeZone` moves,
/// to the millisecond: a `GraphAr` `timestamp` holds no finer.
fn lexical(v: &str, p: Option<Primitive>) -> String {
    match p {
        Some(Primitive::DateTime) => {
            format!("replace(CAST({v} AS VARCHAR), ' ', 'T')")
        }
        Some(Primitive::Instant) => {
            let ms = format!("(epoch_ms({v}) % 1000 + 1000) % 1000");
            format!(
                "strftime(epoch_ms(epoch_ms({v})), '%Y-%m-%dT%H:%M:%S') || CASE WHEN {ms} = 0 \
                 THEN '' ELSE rtrim('.' || lpad(CAST({ms} AS VARCHAR), 3, '0'), '0') END || 'Z'"
            )
        }
        Some(Primitive::Text | Primitive::LangText | Primitive::Iri) => v.to_string(),
        Some(Primitive::Float) => double(v),
        // XML Schema 1.1 Part 2 §3.3.3.2's canonical decimal: no trailing zero
        // after the point, and no point at all for a whole number (`12.5`, `12`).
        // At `DECIMAL`'s scale the text always has a point, so the zeros the
        // pattern strips are fraction digits.
        Some(Primitive::Decimal) => {
            format!("regexp_replace(CAST(CAST({v} AS {DECIMAL}) AS VARCHAR), '\\.?0+$', '')")
        }
        _ => format!("CAST({v} AS VARCHAR)"),
    }
}

/// A double's canonical lexical form, which R2RML §10.2 asks for and XSD 1.1
/// defines (`xsd:double`'s canonical mapping): one nonzero digit, a point, at
/// least one more digit, `E` and the exponent — `3.0E1`, `1.65E0`, `0.0E0`,
/// `INF`, `-INF`, `NaN`.
///
/// The digits are `DuckDB`'s own shortest round-trip text of the magnitude
/// (`30.0`, `1.2345678901234568e+17`, `1e-05`), moved to one digit before the
/// point; nothing is recomputed in floating point. `DuckDB` has no `LET`, so
/// each intermediate value is a one-element list a lambda reads.
fn double(v: &str) -> String {
    // `p`: the integer digits, every digit, and the written exponent.
    let s_mantissa = "split_part(s, 'e', 1)";
    let parts = format!(
        "[split_part({s_mantissa}, '.', 1), split_part({s_mantissa}, '.', 1) || split_part({s_mantissa}, '.', 2), \
         CASE WHEN contains(s, 'e') THEN split_part(s, 'e', 2) ELSE '0' END]"
    );
    let exponent =
        "CAST(p[3] AS INTEGER) + length(p[1]) - 1 - (length(p[2]) - length(ltrim(p[2], '0')))";
    let finite = format!(
        "list_transform([CAST(abs(d) AS VARCHAR)], lambda s: list_transform([{parts}], lambda p: \
         list_transform([rtrim(ltrim(p[2], '0'), '0')], lambda m: \
         (CASE WHEN d < 0 THEN '-' ELSE '' END) || m[1] || '.' || \
         (CASE WHEN length(m) > 1 THEN m[2:] ELSE '0' END) || 'E' || CAST({exponent} AS VARCHAR))[1])[1])[1]"
    );
    format!(
        "list_transform([CAST({v} AS DOUBLE)], lambda d: CASE WHEN isnan(d) THEN 'NaN' \
         WHEN d = CAST('inf' AS DOUBLE) THEN 'INF' WHEN d = CAST('-inf' AS DOUBLE) THEN '-INF' \
         WHEN d = 0 THEN '0.0E0' ELSE {finite} END)[1]"
    )
}

struct Edge {
    cte: String,
    label: String,
    predicate: Option<String>,
    src_type: String,
    dst_type: String,
    single: bool,
}

/// An edge type: the edges of one predicate from one vertex type to another,
/// each CTE a mapping's.
struct EdgeTable {
    label: String,
    predicate: String,
    source: String,
    destination: String,
    single: bool,
    ctes: Vec<String>,
}

// ─────────────────────────────────────────────────────────────── expressions

/// A MIR expression over the columns of `from`, as SQL.
fn expr(e: &Expr<'_>, from: &Relation) -> Result<String, Refusal> {
    Ok(match e {
        Expr::LitString(s) => string(s),
        Expr::LitBool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Expr::LitInt(v) => format!("CAST({v} AS BIGINT)"),
        Expr::LitFloat(v) => format!("CAST({:?} AS DOUBLE)", v.get()),
        Expr::None => "NULL".to_string(),
        Expr::ColRef { source, column } => from.column(source, column)?,
        Expr::Concat(a, b) => format!("({} || {})", expr(a, from)?, expr(b, from)?),
        Expr::IsNull { operand, negated } => format!(
            "({} IS {}NULL)",
            expr(operand, from)?,
            if *negated { "NOT " } else { "" }
        ),
        Expr::Call { func, args, .. } => {
            let entry = fossil_hir::stdlib::stdlib()
                .lookup(func)
                .ok_or_else(|| Refusal::Unsupported(format!("`{func}` is not catalogued")))?;
            let LoweringKind::Expr(template) = &entry.lowering else {
                return Err(Refusal::Unsupported(format!(
                    "`{func}` is an operator, not a value"
                )));
            };
            let args = args
                .iter()
                .map(|a| expr(a, from))
                .collect::<Result<Vec<_>, _>>()?;
            format!("({})", fossil_hir::stdlib::render_template(template, &args))
        }
        // `/` is Float in fossil whatever its operands.
        Expr::BinOp {
            op: BinOp::Div,
            lhs,
            rhs,
            ..
        } => format!(
            "(CAST({} AS DOUBLE) / {})",
            expr(lhs, from)?,
            expr(rhs, from)?
        ),
        Expr::BinOp { op, lhs, rhs, .. } => {
            let o = match op {
                BinOp::Eq => "=",
                BinOp::Ne => "<>",
                BinOp::Lt => "<",
                BinOp::Le => "<=",
                BinOp::Gt => ">",
                BinOp::Ge => ">=",
                BinOp::And => "AND",
                BinOp::Or => "OR",
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Rem => "%",
            };
            format!("({} {o} {})", expr(lhs, from)?, expr(rhs, from)?)
        }
        Expr::UnaryOp { op, operand, .. } => match op {
            UnOp::Neg => format!("(-{})", expr(operand, from)?),
            UnOp::Not => format!("(NOT {})", expr(operand, from)?),
        },
        Expr::Ternary {
            cond,
            then,
            otherwise,
            ..
        } => format!(
            "(CASE WHEN {} THEN {} ELSE {} END)",
            expr(cond, from)?,
            expr(then, from)?,
            expr(otherwise, from)?
        ),
        Expr::Assert { inner, .. } => expr(inner, from)?,
    })
}

/// An IRI written from a template: each value the template interpolates is
/// written IRI-safe (R2RML §7.3, which RML-Core's templates follow), and the
/// template's own text as the author wrote it. An IRI read from a column whole
/// is the column's (R2RML's `rr:column` of `rr:IRI` term type).
///
/// A template that starts `_:` is a blank node, as Turtle and N-Triples spell
/// one: no IRI starts so, since `_` cannot begin a scheme (RFC 3987 §2.2). The
/// node is the value of the rest of the template — the key, as R2RML's
/// `rr:BlankNode` subject map has it — and the same key is the same node
/// wherever it is written, a subject or an edge's object. Its label is
/// [`blank`]'s.
fn iri(e: &Expr<'_>, from: &Relation) -> Result<String, Refusal> {
    if let Some(key) = blank_key(e, from)? {
        return Ok(blank(&key));
    }
    Ok(match e {
        Expr::Concat(..) => {
            let mut leaves = Vec::new();
            concat_leaves(e, &mut leaves);
            let parts = leaves
                .into_iter()
                .map(|leaf| match leaf {
                    Expr::LitString(s) => Ok(string(s)),
                    leaf => Ok(iri_safe(&expr(leaf, from)?)),
                })
                .collect::<Result<Vec<_>, Refusal>>()?;
            format!("({})", parts.join(" || "))
        }
        Expr::Ternary {
            cond,
            then,
            otherwise,
            ..
        } => format!(
            "(CASE WHEN {} THEN {} ELSE {} END)",
            expr(cond, from)?,
            iri(then, from)?,
            iri(otherwise, from)?
        ),
        Expr::Assert { inner, .. } => iri(inner, from)?,
        e => expr(e, from)?,
    })
}

/// The leaves of a `Concat` chain, left to right.
/// The key of a blank node written `_:…`, without the `_:`: the template's text
/// and the values it interpolates, as they are, since a label is never read as
/// an IRI. `None` for anything else.
fn blank_key(e: &Expr<'_>, from: &Relation) -> Result<Option<String>, Refusal> {
    let mut leaves = Vec::new();
    concat_leaves(e, &mut leaves);
    let Some((Expr::LitString(head), rest)) = leaves.split_first() else {
        return Ok(None);
    };
    let Some(head) = head.strip_prefix("_:") else {
        return Ok(None);
    };
    let mut parts = vec![string(head)];
    for leaf in rest {
        parts.push(match leaf {
            Expr::LitString(s) => string(s),
            leaf => format!("CAST({} AS VARCHAR)", expr(leaf, from)?),
        });
    }
    Ok(Some(format!("({})", parts.join(" || "))))
}

/// A blank node's label in the rows: `_:b` and the MD5 of its key. A label is
/// local to the document that writes it and means nothing (RDF 1.1 Concepts
/// §3.4), so it may be anything that keeps one key one node; the key itself
/// would not do, because its text need not be a `BLANK_NODE_LABEL` (N-Triples
/// §7: no space, no `/`), and the digest of any text is one. A NULL in the key
/// leaves no node, as it leaves no IRI.
fn blank(key: &str) -> String {
    format!("('_:b' || md5({key}))")
}

fn concat_leaves<'a, 'db>(e: &'a Expr<'db>, out: &mut Vec<&'a Expr<'db>>) {
    match e {
        Expr::Concat(a, b) => {
            concat_leaves(a, out);
            concat_leaves(b, out);
        }
        Expr::Assert { inner, .. } if matches!(**inner, Expr::Concat(..)) => {
            concat_leaves(inner, out);
        }
        e => out.push(e),
    }
}

/// `v`'s text IRI-safe, as R2RML §7.3 defines it: every character outside
/// RFC 3987's `iunreserved` percent-encoded. `iunreserved` is ASCII's
/// letters, digits, `-`, `.`, `_` and `~`, and `ucschar`, which this takes as
/// every non-ASCII character; an ASCII character outside it is one UTF-8
/// octet, written `%` and two uppercase hex digits. `DuckDB`'s `url_encode` is
/// not it: it encodes the non-ASCII characters too.
fn iri_safe(v: &str) -> String {
    format!(
        "array_to_string(list_transform(string_split(CAST({v} AS VARCHAR), ''), lambda c: \
         CASE WHEN ord(c) > 127 OR regexp_full_match(c, '[A-Za-z0-9._~-]') THEN c \
         ELSE '%' || printf('%02X', ord(c)) END), '')"
    )
}

/// A quoted identifier.
fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A string literal.
fn string(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

// ─────────────────────────────────────────────────────────────── shapes

fn shapes(db: &dyn fossil_base::Db, file: SourceFile) -> Vec<ShapeDocument> {
    let def_map = fossil_hir::def_map::def_map(db, file);
    let language = |document: &str| {
        def_map
            .types(db)
            .iter()
            .find(|entry| entry.document.as_deref() == Some(document))
            .and_then(|entry| match entry.constructor.as_deref() {
                Some("io.shex") => Some(ShapeLanguage::ShEx),
                Some("io.shacl") => Some(ShapeLanguage::Shacl),
                _ => None,
            })
    };
    let mut out: Vec<ShapeDocument> = fossil_hir::documents::documents_named(db, file)
        .into_iter()
        .filter_map(|document| {
            let location = fossil_hir::documents::registry_key(db, file, &document);
            let text = fossil_base::file_at(db, &location)?.text(db).clone();
            Some(ShapeDocument {
                location,
                language: language(&document),
                generated: false,
                text,
            })
        })
        .collect();
    let hir = fossil_hir::lower::lower_to_hir(db, file);
    let declared = hir.declared(db);
    if declared.shapes().next().is_some() {
        let path = file.path(db);
        let stem = path.strip_suffix(".fossil").unwrap_or(path);
        let rules = hir.rules(db);
        let severity = |shape: &str, p: &fossil_graph_schema::PropertyConstraint| {
            rules
                .counts
                .iter()
                .find(|c| c.shape == shape && c.field == p.name.as_str())
                .map(|c| c.severity)
        };
        out.push(ShapeDocument {
            location: format!("{stem}.shex"),
            language: Some(ShapeLanguage::ShEx),
            generated: true,
            text: fossil_shapes::shex::encode(declared, &imports(db, file, declared)),
        });
        out.push(ShapeDocument {
            location: format!("{stem}.shacl.ttl"),
            language: Some(ShapeLanguage::Shacl),
            generated: true,
            text: fossil_shapes::shacl::encode(declared, &severity),
        });
    }
    out
}

/// The documents the generated `ShEx` imports: each one the program names that
/// holds a shape a declared property points at. A document the program wrote
/// as a relative path is imported as written, which resolves the same beside
/// the generated document as beside the program; one with a scheme or an
/// absolute path as its location. A `@conn/…` reference is not an IRI, and is
/// left out.
fn imports(
    db: &dyn fossil_base::Db,
    file: SourceFile,
    declared: &fossil_graph_schema::OutputShapes,
) -> Vec<String> {
    let def_map = fossil_hir::def_map::def_map(db, file);
    let mut out: Vec<String> = Vec::new();
    for target in declared
        .shapes()
        .flat_map(|s| &s.properties)
        .flat_map(|p| &p.targets)
    {
        if declared.lookup(target).is_some() {
            continue;
        }
        let Some(document) = def_map.types(db).iter().find_map(|entry| {
            (entry.shape_iri.as_deref() == Some(target.as_str()))
                .then(|| entry.document.clone())
                .flatten()
        }) else {
            continue;
        };
        if document.starts_with('@') {
            continue;
        }
        let location = if document.contains("://") || document.starts_with('/') {
            fossil_hir::documents::registry_key(db, file, &document)
        } else {
            document.to_string()
        };
        if !out.contains(&location) {
            out.push(location);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{LANGUAGE_TAG, double, iri_safe, string};

    fn one(sql: &str) -> Option<String> {
        let conn = duckdb::Connection::open_in_memory().expect("duckdb");
        conn.query_row(&format!("SELECT {sql}"), [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    /// XSD 1.1's canonical mapping of `xsd:double`, at the edges `DuckDB`'s
    /// text changes shape: a decimal, an exponent each way, zero, the
    /// specials and NULL.
    #[test]
    fn a_double_is_written_in_its_canonical_form() {
        for (value, canonical) in [
            ("30.0", Some("3.0E1")),
            ("80.25", Some("8.025E1")),
            ("1.65", Some("1.65E0")),
            ("100.0", Some("1.0E2")),
            ("0.1", Some("1.0E-1")),
            ("0.001", Some("1.0E-3")),
            ("-2.5", Some("-2.5E0")),
            ("-1.5e-7", Some("-1.5E-7")),
            ("1e20", Some("1.0E20")),
            ("123456789012345678.0", Some("1.2345678901234568E17")),
            ("5e-324", Some("5.0E-324")),
            ("0.0", Some("0.0E0")),
            ("-0.0", Some("0.0E0")),
            ("'inf'", Some("INF")),
            ("'-inf'", Some("-INF")),
            ("'nan'", Some("NaN")),
            ("NULL", None),
        ] {
            assert_eq!(
                one(&double(&format!("CAST({value} AS DOUBLE)"))).as_deref(),
                canonical,
                "{value}"
            );
        }
    }

    /// R2RML §7.3's IRI-safe: ASCII outside `iunreserved` percent-encoded,
    /// upper-case, and every non-ASCII character kept.
    #[test]
    fn a_template_value_is_written_iri_safe() {
        for (value, safe) in [
            ("Hello World", "Hello%20World"),
            ("a,b(c)", "a%2Cb%28c%29"),
            ("A-z0_9.~", "A-z0_9.~"),
            ("100%/?#", "100%25%2F%3F%23"),
            ("Bjørn né", "Bjørn%20né"),
            ("", ""),
        ] {
            assert_eq!(
                one(&iri_safe(&string(value))).as_deref(),
                Some(safe),
                "{value}"
            );
        }
        assert_eq!(one(&iri_safe("NULL")), None);
    }

    /// The query's pattern and the checker's function are one rule.
    #[test]
    fn the_query_holds_a_tag_to_the_checker_s_rule() {
        let pattern = string(&format!("({LANGUAGE_TAG})"));
        for tag in [
            "en",
            "EN",
            "en-US",
            "de-CH-1996",
            "zh-Hant-TW",
            "sr-Latn-RS",
            "es-419",
            "x-private",
            "i-klingon",
            "en-GB-oed",
            "zh-min-nan",
            "art-lojban",
            "en-a-bbb-x-a-ccc",
            "qq",
            "english",
            "spanish",
            "engl",
            "abcdefghi",
            "en_US",
            "-en",
            "en--us",
            "",
            "e",
            "en-",
            "x",
            "en-x",
            "1en",
            "en-US-u",
        ] {
            let query = one(&format!(
                "CAST(regexp_full_match({}, {pattern}, 'i') AS VARCHAR)",
                string(tag)
            ));
            assert_eq!(
                query.as_deref() == Some("true"),
                fossil_hir::terms::valid_language_tag(tag),
                "{tag}"
            );
        }
    }
}
