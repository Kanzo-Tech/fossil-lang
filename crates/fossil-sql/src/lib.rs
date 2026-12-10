//! `fossil-sql` — a compiled program as `DuckDB` queries whose rows are its
//! triples, one query a vertex type: [`artefact`].
//!
//! **fossil does not run a program; the host does** (decision of 29 October:
//! "sin executor en fossil"). The compiler is sans-IO and links no engine, so
//! its last representation is SQL, the way rustc's is LLVM IR: the host runs
//! the query on the `DuckDB` it already has, and hands the rows to whatever
//! stores them.
//!
//! The query is lowered straight from the MIR ([`fossil_mir::Op`]), which is
//! Min Oo and Hartig's relational algebra with a type on every schema: each
//! operator is one common table expression, and each column a relation carries
//! is named `"<qualifier>.<column>"`, so the qualification the algebra keeps
//! (`Purchase.id` beside `User.id` after a join) is the column's own name and
//! no operator has to arbitrate between two `id`s.
//!
//! # One query a vertex type
//!
//! A subject is of one vertex type, so the triples of a type — the subjects'
//! own and the edges they leave by — are a part of the graph no other type's
//! query writes, and the run's checks of a type's counts and assertions read
//! only that type's triples. The program is a query per type ([`TypeQuery`]),
//! each one whole: a host runs them one after another and holds one type's
//! triples at a time. The graph as one query held every triple at once, to
//! sort and deduplicate them and to count each subject's values against its
//! shape, and LDBC SNB's ran `DuckDB`-WASM out of memory (keasy, December
//! 2026). A host whose engine holds the whole graph runs every query; the
//! union of their rows is the graph, as one query's were. What would bring one
//! query back is a check that reads two types' triples at once, which none
//! does: an edge reads only the subjects of its target, not its triples.
//!
//! # The rows
//!
//! `(s, type, p, o, datatype, lang)`, ordered by subject:
//!
//! - `s` — the subject: an IRI, or a blank node written `_:` and its label, as
//!   N-Triples writes one (and HDT's dictionary keeps one), which no IRI can be
//!   mistaken for;
//! - `type` — the vertex type the subject belongs to (`Person`): what lets a
//!   reader route a subject's triples to one table without a second pass. It
//!   is the subject's SHAPE, the typing a validator would compute, and never a
//!   triple: a type is a shape and not a class, so no `rdf:type` is written
//!   for it. `rdf:type` is a predicate like any other, written where the shape
//!   declares it as a field and the mapping writes that field;
//! - `p` — the predicate IRI;
//! - `o` — the object: an IRI or a `_:` blank node when `datatype` is NULL, else a literal's lexical
//!   form, every value cast to its fossil type first and never left as the
//!   engine inferred it;
//! - `datatype` — the literal's datatype IRI, `rdf:langString` for a tagged
//!   text;
//! - `lang` — the tag of a tagged text, lower-cased; NULL otherwise.
//!
//! A NULL generates no triple (RML-Core §12.2), and the rows are a set.
//!
//! # What the meaning is held to
//!
//! `tests/conformance.rs` runs the W3C R2RML and KG-Construct RML-Core test
//! suites through this query on `DuckDB` and compares the triples with each
//! case's expected output; `tests/programs.rs` runs every program under
//! `tests/programs/`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use fossil_base::SourceFile;
use fossil_base::location::SourceAnchor;
use fossil_graph_schema::{ConstraintSeverity, Primitive, RDF_LANG_STRING, Term, Xsd};
use fossil_hir::stdlib::{AggFn, LoweringKind};
use fossil_hir::{BinOp, TyKind, UnOp};
use fossil_mir::{Expr, JoinKind, Op, SourceFormat, VProp};
use smol_str::SmolStr;

/// What [`artefact`] gives a host: a query a vertex type, and the shape
/// documents the program names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artefact {
    /// One query a vertex type the program writes, in the order the program
    /// first writes each: together, every triple of the graph.
    pub types: Vec<TypeQuery>,
    /// The shape documents the program's output types come from: each one the
    /// program names, as written, and — when the program DECLARES types — two
    /// more, written for them in `ShEx` and in SHACL ([`ShapeDocument::generated`]).
    pub shapes: Vec<ShapeDocument>,
}

/// The triples of one vertex type: its subjects' and the edges they leave by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeQuery {
    /// The vertex type, by name: what every row's `type` holds.
    pub label: String,
    /// One `DuckDB` query answering `(s, type, p, o, datatype, lang)`, ordered
    /// by subject, that raises an error instead when a subject of the type
    /// breaks its shape's counts or a violation `@assert`.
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

/// Why a program has no query.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The program has errors; its diagnostics say which.
    #[error("the program does not compile")]
    DoesNotCompile,
    /// A construct this backend does not lower yet, named.
    #[error("{0}")]
    Unsupported(String),
}

/// The query that gives `file`'s triples, and the shapes they conform to.
///
/// A source is read with its columns typed as the PROGRAM types them (the row
/// type the checker holds), never as the engine would infer them: a column of
/// zip codes that a profile called text stays text.
///
/// # Errors
///
/// [`Refusal::DoesNotCompile`] when lowering any mapping is poisoned, and
/// [`Refusal::Unsupported`] for a construct named in it.
pub fn artefact(db: &dyn fossil_base::Db, file: SourceFile) -> Result<Artefact, Refusal> {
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
                    id,
                    dedup,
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
                        let value = if emitted_prop.datatype.is_none() {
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
                        Some(t) => {
                            t.parts.push(part);
                            t.dedup |= *dedup;
                        }
                        None => types.push(VertexType {
                            label: type_name.to_string(),
                            dedup: *dedup,
                            parts: vec![part],
                        }),
                    }
                }
                Op::EmitEdge {
                    input,
                    rdf_uri,
                    src_type,
                    dst_type,
                    src_id,
                    dst_id,
                    ..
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
                        predicate: rdf_uri.as_ref().map(ToString::to_string),
                        src_type: src_type.to_string(),
                        dst_type: dst_type.to_string(),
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

    // Each type's triples: its subjects' own, then the edges they leave by.
    let mut parts: Vec<(String, Vec<String>)> = Vec::new();
    for t in &types {
        let mut triples = Vec::new();
        vertex(t, &mut q, &mut triples);
        parts.push((t.label.clone(), triples));
    }
    for e in &edges {
        let Some(p) = &e.predicate else { continue };
        if !types.iter().any(|t| t.label == e.dst_type) {
            continue;
        }
        let Some((_, triples)) = parts.iter_mut().find(|(label, _)| *label == e.src_type) else {
            continue;
        };
        triples.push(format!(
            "SELECT s, {} AS type, {} AS p, o, NULL AS datatype, NULL AS lang FROM {} \
             WHERE s IS NOT NULL AND o IS NOT NULL \
             AND s IN (SELECT subject FROM {}) AND o IN (SELECT subject FROM {})",
            string(&e.src_type),
            string(p),
            ident(&e.cte),
            ident(&format!("subjects:{}", e.src_type)),
            ident(&format!("subjects:{}", e.dst_type)),
        ));
    }
    let counts = counts(db, file, &types);
    let queries = parts
        .into_iter()
        .map(|(label, triples)| {
            // The CTEs every type shares are defined in each query; `DuckDB`
            // runs only those its own triples reach.
            let mut q = q.clone();
            q.cte(
                "triples",
                if triples.is_empty() {
                    "SELECT NULL::VARCHAR AS s, NULL::VARCHAR AS type, NULL::VARCHAR AS p, \
                     NULL::VARCHAR AS o, NULL::VARCHAR AS datatype, NULL::VARCHAR AS lang WHERE false"
                        .to_string()
                } else {
                    triples.join("\nUNION\n")
                },
            );
            let own: Vec<&str> = counts
                .iter()
                .filter(|(of, _)| *of == label)
                .map(|(_, check)| check.as_str())
                .collect();
            let sql = if own.is_empty() {
                let mut sql = q.render();
                sql.push_str("SELECT s, type, p, o, datatype, lang FROM triples ORDER BY s, type, p, o, datatype, lang\n");
                sql
            } else {
                q.cte("counts", own.join("\nUNION ALL\n"));
                let mut sql = q.render();
                // A row of `counts` is a refused run: selecting it raises the
                // error, so the type answers every triple or none.
                sql.push_str(
                    "SELECT s, type, p, o, datatype, lang FROM triples \
                     UNION ALL SELECT error(message)::VARCHAR, NULL, NULL, NULL, NULL, NULL FROM counts \
                     ORDER BY 1, 2, 3, 4, 5, 6\n",
                );
                sql
            };
            TypeQuery { label, sql }
        })
        .collect();

    Ok(Artefact {
        types: queries,
        shapes: shapes(db, file),
    })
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

struct VertexType {
    label: String,
    dedup: bool,
    parts: Vec<Part>,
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
    primitive: Option<Primitive>,
    /// The datatype IRI, or `None` for an IRI object.
    datatype: Option<String>,
    single: bool,
}

impl Prop {
    fn of(p: &VProp<'_>, primitive: Option<Primitive>) -> Self {
        let term = p
            .term
            .clone()
            .unwrap_or_else(|| Term::of(primitive.unwrap_or(Primitive::Text)));
        let datatype = match term {
            Term::Iri => None,
            Term::Literal(Some(x)) => Some(x.as_str().to_string()),
            Term::Literal(None) => Some(
                Xsd::try_from(primitive.unwrap_or(Primitive::Text)).map_or_else(
                    |_| "http://www.w3.org/2001/XMLSchema#string".to_string(),
                    |x| x.as_str().to_string(),
                ),
            ),
        };
        Self {
            name: p.name.to_string(),
            predicate: p.rdf_uri.as_ref().map(ToString::to_string),
            primitive,
            datatype,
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
/// A subject's values are counted over the triples themselves, after every
/// mapping of its type has written and every dangling edge has been dropped, so
/// a count is the one Definition "conformance" reads: `O`, the objects of the
/// subject on the predicate. A language-tagged field is bounded per tag, as
/// `G` reads it (one value per language); its minimum is over all of them.
///
/// Only a count of severity `violation` refuses the run. A warning or an info
/// is not reported yet, and so is not checked.
fn counts(
    db: &dyn fossil_base::Db,
    file: SourceFile,
    types: &[VertexType],
) -> Vec<(String, String)> {
    let Ok(Some(shapes)) = fossil_hir::graph_type::output_shapes(db, file) else {
        return Vec::new();
    };
    let rules = fossil_hir::lower::lower_to_hir(db, file).rules(db);
    let mut out = Vec::new();
    for shape in shapes.shapes() {
        let label = fossil_graph_schema::shapes::local_name(&shape.iri);
        if !types.iter().any(|t| t.label == label) {
            continue;
        }
        for c in &shape.properties {
            let severity = rules
                .counts
                .iter()
                .find(|r| r.shape == shape.iri.as_str() && r.field == c.name.as_str())
                .map_or(ConstraintSeverity::Violation, |r| r.severity);
            if severity != ConstraintSeverity::Violation {
                continue;
            }
            let tagged = c.datatype() == Some(Primitive::LangText);
            let (min, max) = (c.occurs.min, c.occurs.max);
            let what = format!("`{label}.{}`: ", c.name).replace('\'', "''");
            let on = format!(
                "t.s = v.subject AND t.type = {} AND t.p = {}",
                string(label),
                string(&c.predicate)
            );
            if min > 0 {
                out.push((label.to_string(), format!(
                    "SELECT '{what}' || v.subject || ' has ' || count(t.o) || ' values, and {min} are required' AS message \
                     FROM {} v LEFT JOIN triples t ON {on} GROUP BY v.subject HAVING count(t.o) < {min}",
                    ident(&format!("subjects:{label}")),
                )));
            }
            if let Some(max) = max {
                let per = if tagged { ", t.lang" } else { "" };
                out.push((label.to_string(), format!(
                    "SELECT '{what}' || v.subject || ' has ' || count(DISTINCT t.o) || ' values{}, and at most {max} are allowed' AS message \
                     FROM {} v JOIN triples t ON {on} GROUP BY v.subject{per} HAVING count(DISTINCT t.o) > {max}",
                    if tagged { " in one language" } else { "" },
                    ident(&format!("subjects:{label}")),
                )));
            }
        }
        out.extend(
            asserts(db, rules, shape.iri.as_str(), label, types)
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
    label: &str,
    types: &[VertexType],
) -> Vec<String> {
    let Some(t) = types.iter().find(|t| t.label == label) else {
        return Vec::new();
    };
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

/// A vertex type's subjects and its triples: the union of its mappings'
/// rows, merged per subject for a single-valued property, refused when a
/// subject is given two values of one.
fn vertex(t: &VertexType, q: &mut Query, triples: &mut Vec<String>) {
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

    // A single-valued property of a deduplicated type: the one value its rows
    // offer, or the run fails naming the subject and both values.
    let merged = format!("merged:{}", t.label);
    let single: Vec<&Prop> = props.iter().filter(|p| t.dedup && p.single).collect();
    if !single.is_empty() {
        let cols = single
            .iter()
            .map(|p| {
                let c = ident(&p.name);
                format!(
                    "CASE WHEN min({c}) IS DISTINCT FROM max({c}) THEN error('`{}.{}`: ' || subject || ' has two values, ' || CAST(min({c}) AS VARCHAR) || ' and ' || CAST(max({c}) AS VARCHAR)) ELSE min({c}) END AS {c}",
                    t.label.replace('\'', "''"),
                    p.name.replace('\'', "''"),
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        q.cte(
            &merged,
            format!(
                "SELECT subject, {cols} FROM {} WHERE subject IS NOT NULL GROUP BY subject",
                ident(&rows)
            ),
        );
    }

    let label = string(&t.label);
    for p in &props {
        let Some(predicate) = &p.predicate else {
            continue;
        };
        let from = if t.dedup && p.single { &merged } else { &rows };
        let v = ident(&p.name);
        let (o, datatype, lang) = if p.primitive == Some(Primitive::LangText) {
            (
                format!("struct_extract_at({v}, 1)"),
                string(RDF_LANG_STRING),
                language(&format!("struct_extract_at({v}, 2)"), &t.label, &p.name),
            )
        } else {
            (
                lexical(&v, p.primitive),
                p.datatype
                    .as_deref()
                    .map_or_else(|| "NULL".to_string(), string),
                "NULL".to_string(),
            )
        };
        triples.push(format!(
            "SELECT subject AS s, {label} AS type, {} AS p, {o} AS o, {datatype} AS datatype, {lang} AS lang FROM {} WHERE subject IS NOT NULL AND {o} IS NOT NULL",
            string(predicate),
            ident(from),
        ));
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
    predicate: Option<String>,
    src_type: String,
    dst_type: String,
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
