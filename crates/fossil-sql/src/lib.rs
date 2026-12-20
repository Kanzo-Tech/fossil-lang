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
//!   distinct, ordered by both. The graph is the image of the mappings, so no
//!   edge is dropped: one whose destination is no subject of its type fails
//!   `Ref`'s check, and the table raises it.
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
//! **The checks are in the vertex query.** What conformance needs of the data
//! is the shapes' dependencies pulled back through the mappings
//! (`fossil_mir::requirements`): each denial left after compile time is a
//! query over the relations the mappings already compute — `Max` a grouping of
//! the union of a predicate's writers by subject, `Min` the rows of a mapping
//! no writer covers, `Ref` an anti-join against the target type's subjects,
//! `Base` the values another type writes at a vertex of this one. Each raises
//! `error()` in the query of the type it is about (and `Ref` in its edge
//! type's too), so a table answers whole or not at all, and a host cannot write
//! a graph that skipped them. The one other check the run makes is reading:
//! a column typed without `Option` has no empty cell, and each cell is a value
//! of its column's type.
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
    Cardinality, EdgeType, GraphSchema, NodeType, Primitive, Property, RDF_LANG_STRING, Term, Xsd,
};
use fossil_hir::stdlib::LoweringKind;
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
    /// program names, as written.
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

/// One shape document the program names, as the host registered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapeDocument {
    /// The location the program's `io.shex("…")` / `io.shacl("…")` resolves to.
    pub location: String,
    /// The syntax the document is written in, when the program says: the
    /// constructor that names it, and for `io.shex` the text, which is `ShExC`
    /// or `ShExJ` by [`fossil_shapes::shex::is_shexj`].
    pub syntax: Option<ShapeSyntax>,
    /// Its text.
    pub text: String,
}

/// A shape document's syntax: the language and, for `ShEx`, which of its two
/// syntaxes. A host hands it to whatever reads the document next — graphar's
/// writer takes the same three — rather than guessing from the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeSyntax {
    /// `ShEx`, compact syntax.
    ShExC,
    /// `ShEx`, JSON syntax.
    ShExJ,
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
    // A requirement no input could meet refuses the program, as a type error
    // does.
    let requirements = fossil_mir::requirements::requirements(db, file);
    if requirements
        .diagnostics
        .iter()
        .any(|d| d.severity == fossil_graph_schema::Severity::Error)
    {
        return Err(Refusal::DoesNotCompile);
    }
    let mut q = Query::default();
    let mut types: Vec<VertexType> = Vec::new();
    let mut edges: Vec<Edge> = Vec::new();
    // Each property of each mapping, as the term its values are: what tells a
    // literal `"1"` from the integer 1 when two writers' values are compared.
    let mut tags: BTreeMap<(usize, String), String> = BTreeMap::new();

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
                        tags.insert((m, p.name.to_string()), emitted_prop.tag());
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
    // RDF, and one to a type nothing writes was refused (`Ref`). The graph is
    // the image of the mappings: an edge whose destination is no vertex of its
    // type is not dropped, it fails `Ref`'s check.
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
                 WHERE s IS NOT NULL AND o IS NOT NULL"
            ),
        );
    }

    let checks = denials(fossil_mir::requirements::requirements(db, file), &tags);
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
                .filter(|c| c.of == t.label)
                .map(|c| c.sql.as_str())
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
            // An edge table answers whole or not at all, as a vertex table
            // does: `Ref` on its predicate is checked here too, so a host that
            // reads only the edges cannot write one to no vertex.
            let e = &edge_types[i];
            let own: Vec<&str> = checks
                .iter()
                .filter(|c| {
                    c.rule == fossil_mir::Rule::Ref
                        && c.of == e.source
                        && c.predicate == e.predicate
                })
                .map(|c| c.sql.as_str())
                .collect();
            let mut q = q.clone();
            let sql = if own.is_empty() {
                let mut sql = q.render();
                let _ = writeln!(
                    sql,
                    "SELECT source, destination FROM {} ORDER BY source, destination",
                    ident(&edge_cte(i))
                );
                sql
            } else {
                q.cte("checks", own.join("\nUNION ALL\n"));
                let mut sql = q.render();
                let _ = writeln!(
                    sql,
                    "SELECT source, destination FROM {} \
                     UNION ALL SELECT error(message)::VARCHAR, NULL FROM checks \
                     ORDER BY 1, 2",
                    ident(&edge_cte(i))
                );
                sql
            };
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
                    let o = if datatype.as_deref().is_some_and(is_g_year) {
                        g_year(&x)
                    } else {
                        lexical(&x, Some(p.datatype))
                    };
                    (
                        o,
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
            let optional = |name: &str| {
                record
                    .fields(db)
                    .iter()
                    .any(|f| f.name == name && f.optional)
            };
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
            // The checks the run makes of a column, the only ones it makes:
            // each cell is a value of the column's type. The CAST refuses a
            // cell that is not one (and the reader's own `columns` already
            // did); a `Lang` or an `Iri`, held as text, is matched against
            // its form; and a column typed without `Option` has no empty
            // cell. Everything the program decided from the types (`Min`, a
            // total identity, a tag that is a tag) rests on them.
            let select = fields
                .iter()
                .map(|(f, p)| {
                    let value = typed(&ident(f), *p);
                    let value = match form(*p) {
                        Some((pattern, what)) => {
                            let column = qualified(binding, f).replace('\'', "''");
                            format!(
                                "CASE WHEN {c} IS NOT NULL AND NOT regexp_full_match({c}, {}, 'i') \
                                 THEN error('`{column}`: `' || {c} || '` is not {what}, and its type \
                                 is {}') ELSE {value} END",
                                string(&format!("({pattern})")),
                                p.map_or_else(String::new, |p| p.to_string()),
                                c = ident(f),
                            )
                        }
                        None => value,
                    };
                    let value = if optional(f) {
                        value
                    } else {
                        let message = format!(
                            "`{}` has an empty cell, and its type is not Option",
                            qualified(binding, f)
                        )
                        .replace('\'', "''");
                        format!(
                            "CASE WHEN {} IS NULL THEN error('{message}') ELSE {value} END",
                            ident(f)
                        )
                    };
                    format!("{value} AS {}", ident(&qualified(binding, f)))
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
        SourceFormat::Json { rows: None } => {
            format!("read_json({}, columns = {{{columns}}})", string(location))
        }
        // The array under `rows` is one column, a list of structs, and the
        // rows are its elements: unnested twice, the list into rows and each
        // struct into its members (`catalogue.bnf`, `json`'s `rows`).
        SourceFormat::Json { rows: Some(key) } => {
            let members = fields
                .iter()
                .map(|(f, p)| format!("{} {}", ident(f), duck_type(*p)))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "(SELECT unnest({}, max_depth := 2) FROM read_json({}, columns = {{{}: {}}}))",
                ident(key),
                string(location),
                string(key),
                string(&format!("STRUCT({members})[]"))
            )
        }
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
        Some(Primitive::Int) => "BIGINT",
        Some(Primitive::Decimal) => DECIMAL,
        Some(Primitive::Float) => "DOUBLE",
        Some(Primitive::Bool) => "BOOLEAN",
        Some(Primitive::Date) => "DATE",
        Some(Primitive::DateTime) => "TIMESTAMP",
        Some(Primitive::Instant) => "TIMESTAMPTZ",
        Some(Primitive::Time) => "TIME",
        Some(Primitive::Text | Primitive::LangText | Primitive::Lang | Primitive::Iri) | None => {
            "VARCHAR"
        }
    }
}

/// The `DuckDB` type a [`Primitive::Decimal`] is held in: the widest exact
/// decimal `DuckDB` has (38 digits), at a fixed scale of 10, so every decimal of
/// one program adds and compares without a cast. `xsd:decimal` is unbounded;
/// a value with more than 28 integer digits does not fit, and the CAST refuses it.
const DECIMAL: &str = "DECIMAL(38, 10)";

/// `e` cast to the type a primitive is held in — the CAST that makes a column
/// the program's type and not the engine's guess. A tagged text is a struct,
/// and is left as `@` built it.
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
    /// The term a value is, as text that prefixes it: two values are one
    /// object only when this and the text agree.
    fn tag(&self) -> String {
        if self.term == Term::Iri {
            "<".to_string()
        } else {
            format!("{:?}^", self.datatype)
        }
    }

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

/// One denial as the run checks it: a query whose rows are its violations,
/// each with the message the run fails with.
struct Check {
    rule: fossil_mir::Rule,
    /// The type whose query raises it.
    of: String,
    predicate: String,
    sql: String,
}

/// The checks the run makes: one for each denial the pullback left
/// (`fossil_mir::requirements`), over the relations the mappings already
/// compute — each mapping's vertex relation and edges.
fn denials(req: &fossil_mir::Requirements, tags: &BTreeMap<(usize, String), String>) -> Vec<Check> {
    let quote = |v: &str| v.replace('\'', "''");
    let subjects = |t: &str| ident(&format!("subjects:{t}"));
    // `Trip_ι` over these writers: `(s, o, v)`, the subject, the object as
    // text, and the object as the term it is.
    let trip = |ws: &[fossil_mir::Writer]| {
        ws.iter()
            .map(|w| {
                w.edge.map_or_else(
                    || {
                        let c = ident(&w.field);
                        let tag = tags
                            .get(&(w.mapping, w.field.to_string()))
                            .map_or_else(String::new, |t| quote(t));
                        format!(
                            "SELECT subject AS s, CAST({c} AS VARCHAR) AS o, '{tag}' || CAST({c} AS VARCHAR) AS v \
                             FROM {} WHERE subject IS NOT NULL AND {c} IS NOT NULL",
                            ident(&format!("m{}_vertex", w.mapping))
                        )
                    },
                    |i| {
                        format!(
                            "SELECT s, o, '<' || o AS v FROM {} WHERE s IS NOT NULL AND o IS NOT NULL",
                            ident(&format!("m{}_edge{i}", w.mapping))
                        )
                    },
                )
            })
            .collect::<Vec<_>>()
            .join(" UNION ALL ")
    };
    let mut out = Vec::new();
    for d in &req.denials {
        let of = quote(&d.of);
        let field = quote(&d.field);
        let foreign = d.writers.iter().any(|w| w.of != d.of);
        // A writer of another type speaks of a vertex of `of` only where it
        // names one.
        let at = if foreign {
            format!("t.s IN (SELECT subject FROM {})", subjects(&d.of))
        } else {
            "true".to_string()
        };
        let sql = match d.rule {
            fossil_mir::Rule::Max => format!(
                "SELECT '`{of}.{field}`: ' || t.s || ' has ' || string_agg(DISTINCT t.o, ', ' ORDER BY t.o) || \
                 ', and a `{of}` takes one' AS message \
                 FROM ({}) t WHERE {at} GROUP BY t.s HAVING count(DISTINCT t.v) > 1",
                trip(&d.writers)
            ),
            fossil_mir::Rule::Min => format!(
                "SELECT DISTINCT '`{of}.{field}`: ' || r.s || ' has none, and a `{of}` takes one' AS message \
                 FROM ({}) r WHERE r.s IS NOT NULL AND NOT EXISTS (SELECT 1 FROM ({}) t WHERE t.s = r.s)",
                d.rows
                    .iter()
                    .map(|m| format!(
                        "SELECT subject AS s FROM {}",
                        ident(&format!("m{m}_vertex"))
                    ))
                    .collect::<Vec<_>>()
                    .join(" UNION ALL "),
                trip(&d.writers)
            ),
            fossil_mir::Rule::Ref => format!(
                "SELECT DISTINCT '`{of}.{field}`: ' || t.s || ' names ' || t.o || ', which is no {}' AS message \
                 FROM ({}) t WHERE {at} AND {}",
                d.targets
                    .iter()
                    .map(|t| format!("`{}`", quote(t)))
                    .collect::<Vec<_>>()
                    .join(" or "),
                trip(&d.writers),
                d.targets
                    .iter()
                    .map(|t| format!(
                        "NOT EXISTS (SELECT 1 FROM {} y WHERE y.subject = t.o)",
                        subjects(t)
                    ))
                    .collect::<Vec<_>>()
                    .join(" AND ")
            ),
            fossil_mir::Rule::Base => format!(
                "SELECT DISTINCT '`{of}.{field}`: ' || t.s || ' is a `{of}`, and another type gives it ' || t.o || \
                 ', which `{of}` does not type so' AS message FROM ({}) t WHERE {at}",
                trip(&d.writers)
            ),
        };
        out.push(Check {
            rule: d.rule,
            of: d.of.to_string(),
            predicate: d.predicate.to_string(),
            sql,
        });
    }
    out
}

/// A vertex type's table: the union of its mappings' rows, a row a subject.
/// A single-valued property holds the one value its rows offer, which `Max`'s
/// check makes one; a multi-valued one, its
/// distinct values, sorted. A tagged text's tag is lower-cased here, or the run fails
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
    // absent; its tag is a `Lang`, which reading checked.
    let values = format!("values:{}", t.label);
    let cols = std::iter::once(ident("subject"))
        .chain(props.iter().map(|p| {
            let c = ident(&p.name);
            if p.datatype == Primitive::LangText {
                format!(
                    "CASE WHEN struct_extract_at({c}, 1) IS NULL THEN NULL \
                     ELSE struct_pack(value := CAST(struct_extract_at({c}, 1) AS VARCHAR), lang := {}) END AS {c}",
                    language(&format!("struct_extract_at({c}, 2)")),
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
                format!("min({c}) AS {c}")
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

/// An absolute IRI as RFC 3987 §2.2 spells its outline: a scheme, a colon,
/// and no character an IRI excludes (space, `<>"{}|\^` and the backtick).
const IRI: &str = "[a-z][a-z0-9+.-]*:[^\\s<>\"{}|\\\\^`]*";

/// The form a primitive held as text must have, and what it is called: a
/// `Lang` is a valid BCP 47 tag, an `Iri` an absolute IRI. `None` for the
/// rest, whose CAST is their check.
const fn form(p: Option<Primitive>) -> Option<(&'static str, &'static str)> {
    match p {
        Some(Primitive::Lang) => Some((LANGUAGE_TAG, "a valid BCP 47 language tag")),
        Some(Primitive::Iri) => Some((IRI, "an absolute IRI")),
        _ => None,
    }
}

/// A tagged value's tag, lower-cased (RDF 1.1 Concepts §3.3). No check: the
/// tag is a `Lang`, a constant the checker held to BCP 47 or a column reading
/// held to it ([`form`]).
fn language(tag: &str) -> String {
    format!("lower({tag})")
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
        Some(Primitive::Text | Primitive::LangText | Primitive::Lang | Primitive::Iri) => {
            v.to_string()
        }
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

/// Whether `datatype` is `xsd:gYear`, in any spelling [`Xsd`] admits.
fn is_g_year(datatype: &str) -> bool {
    datatype.rsplit(['#', '/', ':']).next() == Some("gYear")
}

/// An `Int` written as `xsd:gYear` (Int ⇝ gYear): at least four digits, and a
/// `-` before a year before 1 CE — XML Schema 1.1 Part 2 §3.3.11's lexical
/// space, where `44` is not a year and `0044` is. Not `lpad`, which cuts a
/// longer text to its width: `12345` is a year.
fn g_year(v: &str) -> String {
    format!("CASE WHEN {v} < 0 THEN '-' || printf('%04d', -{v}) ELSE printf('%04d', {v}) END")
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
        // `e @ t`: the text, then its tag, a struct read by position.
        Expr::Tagged { value, tag } => format!("row({}, {})", expr(value, from)?, expr(tag, from)?),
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
/// and the values it interpolates, each IRI-safe as an IRI's are. A label is
/// never read as an IRI, and the encoding is not for the reader: it is what
/// makes a constructor injective, a separator the encoding escapes being one no
/// value can hold — so one rule holds for both kinds of identity. `None` for
/// anything else.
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
            leaf => iri_safe(&expr(leaf, from)?),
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
    let syntax = |document: &str, text: &str| {
        def_map
            .types(db)
            .iter()
            .find(|entry| entry.document.as_deref() == Some(document))
            .and_then(|entry| match entry.constructor.as_deref() {
                Some("io.shex") if fossil_shapes::shex::is_shexj(text) => Some(ShapeSyntax::ShExJ),
                Some("io.shex") => Some(ShapeSyntax::ShExC),
                Some("io.shacl") => Some(ShapeSyntax::Shacl),
                _ => None,
            })
    };
    fossil_hir::documents::documents_named(db, file)
        .into_iter()
        .filter_map(|document| {
            let location = fossil_hir::documents::registry_key(db, file, &document);
            let text = fossil_base::file_at(db, &location)?.text(db).clone();
            Some(ShapeDocument {
                location,
                syntax: syntax(&document, &text),
                text,
            })
        })
        .collect()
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
