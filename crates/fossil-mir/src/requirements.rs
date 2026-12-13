//! The input type's requirements, inferred from the program: the rules
//! **Max** and **Edge** of the core's typing of mappings, and the program
//! rules that make them enough.
//!
//! A relation's type carries the equalities `x.c = y.d` its joins and
//! filters hold, and `≡` is the least equivalence holding them. A mapping's
//! identity reads the columns `Z`; two rows that name the same vertex agree
//! on `Z`, so on everything `≡` ties to `Z`. A source the identity reaches
//! this way is **keyed** by the columns it is reached by, and every column of
//! a keyed source can be carried along by a dependency on that key — which is
//! how the identity reaches a source further down a chain of joins: in
//! `Purchase ⋈ User` with the identity `Purchase.id`, `Purchase.user_id` is
//! carried by `Purchase.id → Purchase.user_id`, and the join ties it to
//! `User.id`, which keys `User`. Then:
//!
//! - **Max.** A single-valued field that reads `x.c`, with `x.c` not tied to
//!   the identity, needs `x` to be keyed — by `K` — and the source to satisfy
//!   the dependency `x.K → x.c`; so does every join column the identity is
//!   carried through on the way. Two rows that name the same vertex then give
//!   it the same value.
//! - **Edge.** An edge `T'(w)` needs a mapping of `T'` over the bare source
//!   `y`, whose identity reads `y.d`, and the inclusion `x.w ⊆ y.d`: every
//!   vertex an edge names is one some row writes.
//! - **Writers agree.** The mappings of a type that write one single-valued
//!   field write the same value from the same identity, each column read from
//!   the same source. Two rows of two of them that name one vertex agree on
//!   the identity's columns and on nothing else they are known to, so each
//!   column `x.c` the value reads needs `x.(Z ∩ x) → x.c`, with `Z ∩ x` the
//!   identity's columns of `x` and not empty.
//! - **Bounds.** A shape bounds a field by 0, 1 or nothing.
//!
//! A key is fixed the first time its source is reached, so every dependency
//! points back at something reached before it, and the chain is acyclic:
//! that is the induction the proof of Max runs on. Nothing else is required,
//! and each requirement is checked when the sources are read (`fossil-sql`):
//! a dependency is a `GROUP BY` whose rows are the groups that break it, an
//! inclusion an anti-join whose rows are the rows that break it.
//!
//! # Rejected, and what would bring each back
//!
//! - **Max through the identity's own equalities only** (the first statement of
//!   the rule, 11 December 2026): a source the identity does not reach by an
//!   equality could not be read by a single-valued field, which refused
//!   `buyer = Person(User.email)` over `Purchase ⋈ User` — a foreign key, the
//!   commonest edge there is. Carrying the identity through a join costs one
//!   more dependency per join and keeps every requirement one the program
//!   needs. It comes back if a carried dependency is ever stronger than an
//!   author can meet where the direct one was not; none has been.
//! - **One writer a field, strictly.** R2RML's many-to-many test (0011b),
//!   `relationship` and `labels` write a type from several mappings, each
//!   repeating the fields the shape requires; one writer would refuse all
//!   three, which agree by construction.
//! - **A run-time check that a single value is one**, in the vertex query
//!   (`min(c) IS DISTINCT FROM max(c)`): it found the conflict only after the
//!   rows were joined, with no row to name. The dependency finds it in the
//!   source, names the rows, and is the check the theorem counts. It comes
//!   back only with a construct this module cannot infer a requirement for.

use std::collections::BTreeMap;

use fossil_base::{Db, Diagnostic, SourceFile, SpanFrame};
use fossil_graph_schema::{Problem, Severity};
use fossil_hir::body::body;
use fossil_hir::def_map::MappingLoc;
use fossil_hir::lower::PropertyKey;
use smol_str::SmolStr;

use crate::op::{Expr, JoinKind, Op};

/// What a program requires of its sources, and why it is refused when no
/// input could repair it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct Requirements {
    /// The dependencies Max infers, each once.
    pub dependencies: Vec<Dependency>,
    /// The inclusions Edge infers, each once.
    pub inclusions: Vec<Inclusion>,
    /// What no input could repair, file-absolute.
    pub diagnostics: Vec<Diagnostic>,
}

/// A source as one mapping reads it: the `Op::Source` at `op` of the mapping
/// at `mapping`, whose columns are qualified by `binding`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct Read {
    pub mapping: usize,
    pub op: usize,
    pub binding: SmolStr,
}

/// `x.from → x.to`: two rows of the source that agree on `from` agree on
/// `to`, `none` a value like any other. Checked in the query of the vertex
/// type `of`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct Dependency {
    pub of: SmolStr,
    pub read: Read,
    pub from: Vec<SmolStr>,
    pub to: SmolStr,
}

/// `x.w ⊆ y.d`: every row of `x` with no `none` in `w` has a row of `y` with
/// the same values in `d`. Checked in the query of the vertex type `of`, whose
/// field `field` is the edge.
#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct Inclusion {
    pub of: SmolStr,
    pub field: SmolStr,
    pub x: Read,
    pub w: Vec<SmolStr>,
    pub y: Read,
    pub d: Vec<SmolStr>,
}

/// The requirements of `file`'s program.
#[salsa::tracked(returns(ref))]
pub fn requirements(db: &dyn Db, file: SourceFile) -> Requirements {
    let mut infer = Infer::default();
    let mappings = fossil_hir::def_map::def_map(db, file).mappings(db);
    for (m, &mapping) in mappings.iter().enumerate() {
        let mir = crate::lower_to_mir_pg(db, mapping);
        if mir.error(db).is_some() {
            // Its error is reported already, and what it would have written
            // is unknown: an edge to its type is not refused for it.
            infer.tainted = true;
            continue;
        }
        infer.mapping(db, m, mapping, mir.ops(db));
    }
    infer.close(db, file, mappings);
    Requirements {
        dependencies: infer.dependencies,
        inclusions: infer.inclusions,
        diagnostics: infer.diagnostics,
    }
}

/// A column, by the qualifier the mapping addresses it with.
type Col = (SmolStr, SmolStr);

/// The identity's columns of source `x`, each with its position in the
/// constructor: what two rows naming one vertex agree on, within `x`.
fn on(identity: &[Col], x: &SmolStr) -> Vec<(usize, SmolStr)> {
    identity
        .iter()
        .enumerate()
        .filter(|(_, z)| z.0 == *x)
        .map(|(i, z)| (i, z.1.clone()))
        .collect()
}

/// What a relation's type knows: its columns, where each qualifier is read,
/// and the equalities its rows hold.
#[derive(Debug, Clone, Default)]
struct Facts {
    cols: Vec<Col>,
    reads: BTreeMap<SmolStr, Read>,
    eqs: Vec<(Col, Col)>,
    /// The relation is a source and nothing else.
    bare: bool,
}

impl Facts {
    /// The facts of the op at `i` of the mapping at `m`, given those of its
    /// inputs.
    fn of(
        db: &dyn Db,
        mapping: usize,
        at: usize,
        op: &Op<'_>,
        facts: &BTreeMap<usize, Self>,
    ) -> Self {
        let input = |at: &usize| facts.get(at).cloned().unwrap_or_default();
        match op {
            Op::Source {
                binding, row_type, ..
            } => Self {
                cols: crate::schema::record_field_names(db, *row_type)
                    .into_iter()
                    .map(|c| (binding.clone(), c))
                    .collect(),
                reads: BTreeMap::from([(
                    binding.clone(),
                    Read {
                        mapping,
                        op: at,
                        binding: binding.clone(),
                    },
                )]),
                eqs: Vec::new(),
                bare: true,
            },
            Op::Filter { input: from, pred } => {
                let mut f = input(from);
                f.bare = false;
                let eqs = equalities(pred, &f.cols);
                f.eqs.extend(eqs);
                f
            }
            Op::Extend {
                input: from, field, ..
            } => {
                let mut f = input(from);
                f.bare = false;
                let q = f.cols.first().map(|c| c.0.clone()).unwrap_or_default();
                f.cols.push((q, field.clone()));
                f
            }
            Op::Rename {
                input: from,
                old,
                new,
            } => {
                let mut f = input(from);
                f.bare = false;
                for c in &mut f.cols {
                    if c.1 == *old {
                        c.1 = new.clone();
                    }
                }
                f
            }
            Op::Join {
                left,
                right,
                on,
                kind,
            } => {
                let mut f = input(&left.input);
                let mut r = input(&right.input);
                if let Some(alias) = &right.alias {
                    // A self-join's second name: the side is addressed by the
                    // alias alone, and reads what its one source reads.
                    if let [(old, read)] = r.reads.iter().collect::<Vec<_>>()[..] {
                        let (old, read) = (old.clone(), read.clone());
                        let rename = |c: &Col| {
                            if c.0 == old {
                                (alias.clone(), c.1.clone())
                            } else {
                                c.clone()
                            }
                        };
                        r.eqs = r.eqs.iter().map(|(a, b)| (rename(a), rename(b))).collect();
                        r.reads = BTreeMap::from([(alias.clone(), read)]);
                    }
                    for c in &mut r.cols {
                        c.0 = alias.clone();
                    }
                }
                f.cols.extend(r.cols);
                f.reads.extend(r.reads);
                f.eqs.extend(r.eqs);
                f.bare = false;
                // An outer join's rows hold its condition only where both
                // sides are there.
                if *kind == JoinKind::Inner {
                    let eqs = equalities(on, &f.cols);
                    f.eqs.extend(eqs);
                }
                f
            }
            Op::Empty { .. } | Op::EmitVertex { .. } | Op::EmitEdge { .. } | Op::Sink { .. } => {
                Self::default()
            }
        }
    }

    /// `c` by the source it reads: a self-join's alias by its source's name.
    fn source_of(&self, c: &Col) -> Col {
        self.reads
            .get(&c.0)
            .map_or_else(|| c.clone(), |r| (r.binding.clone(), c.1.clone()))
    }

    /// `e` written with each column by the source it reads, so two mappings
    /// that write one value over one source write the same text.
    fn render(&self, e: &Expr<'_>) -> String {
        let r = |e: &Expr<'_>| self.render(e);
        match e {
            Expr::ColRef { source, column } => {
                let (s, c) = columns(e, &self.cols)
                    .first()
                    .map_or_else(|| (source.clone(), column.clone()), |c| self.source_of(c));
                format!("{s}.{c}")
            }
            Expr::Concat(a, b) => format!("({} || {})", r(a), r(b)),
            Expr::Tagged { value, tag } => format!("({} @ {})", r(value), r(tag)),
            Expr::BinOp { op, lhs, rhs, .. } => format!("({} {op:?} {})", r(lhs), r(rhs)),
            Expr::UnaryOp { op, operand, .. } => format!("({op:?} {})", r(operand)),
            Expr::IsNull { operand, negated } => format!("({} is null {negated})", r(operand)),
            Expr::Call { func, args, .. } => format!(
                "{func}({})",
                args.iter().map(r).collect::<Vec<_>>().join(", ")
            ),
            Expr::Ternary {
                cond,
                then,
                otherwise,
                ..
            } => format!("({} ? {} : {})", r(cond), r(then), r(otherwise)),
            Expr::Assert { name, inner, .. } => format!("assert {name}({})", r(inner)),
            Expr::LitString(_)
            | Expr::LitBool(_)
            | Expr::LitInt(_)
            | Expr::LitFloat(_)
            | Expr::None => format!("{e:?}"),
        }
    }

    /// What the identity `z` determines.
    ///
    /// One join column is carried at a time, by a dependency on what is known
    /// of its source at that moment, so each column known has one carried
    /// column it owes that to, carried before it: the chain behind a column
    /// is finite and acyclic. Of the columns that can be carried next, the
    /// one whose source is known by the most columns goes first, which is the
    /// weaker dependency.
    fn ties(&self, z: &[Col]) -> Ties {
        let mut prov: BTreeMap<Col, Option<Col>> = BTreeMap::new();
        for c in self.closure(z.to_vec()) {
            prov.insert(c, None);
        }
        let mut carried: BTreeMap<Col, Vec<SmolStr>> = BTreeMap::new();
        loop {
            let known_of = |q: &SmolStr| -> Vec<SmolStr> {
                prov.keys()
                    .filter(|k| k.0 == *q)
                    .map(|k| k.1.clone())
                    .collect()
            };
            let next = self
                .eqs
                .iter()
                .flat_map(|(a, b)| [a, b])
                .filter(|c| self.reads.contains_key(&c.0) && !prov.contains_key(*c))
                .map(|c| (known_of(&c.0), c))
                .filter(|(k, _)| !k.is_empty())
                .max_by_key(|(k, _)| k.len());
            let Some((key, a)) = next else {
                return Ties { prov, carried };
            };
            let a = a.clone();
            carried.insert(a.clone(), key);
            for c in self.closure(vec![a.clone()]) {
                prov.entry(c).or_insert_with(|| Some(a.clone()));
            }
        }
    }

    /// `seed` closed under the equalities.
    fn closure(&self, mut seed: Vec<Col>) -> Vec<Col> {
        loop {
            let before = seed.len();
            for (a, b) in &self.eqs {
                if seed.contains(a) && !seed.contains(b) {
                    seed.push(b.clone());
                }
                if seed.contains(b) && !seed.contains(a) {
                    seed.push(a.clone());
                }
            }
            if seed.len() == before {
                return seed;
            }
        }
    }
}

/// What a mapping's identity determines.
struct Ties {
    /// The columns two rows naming the same vertex agree on, given the
    /// dependencies, each with the join column carried to know it (`None`:
    /// the identity's own equalities).
    prov: BTreeMap<Col, Option<Col>>,
    /// Each carried column, and what was known of its source when it was.
    carried: BTreeMap<Col, Vec<SmolStr>>,
}

impl Ties {
    /// What is known of the source `q`: its key.
    fn key(&self, q: &SmolStr) -> Vec<SmolStr> {
        self.prov
            .keys()
            .filter(|k| k.0 == *q)
            .map(|k| k.1.clone())
            .collect()
    }

    /// The dependencies behind knowing `c`, back to the identity: one for each
    /// column carried on the way, on what was known of its source then.
    fn chain(&self, c: &Col, out: &mut Vec<(Col, Vec<SmolStr>)>) {
        let Some(Some(a)) = self.prov.get(c) else {
            return;
        };
        if out.iter().any(|(x, _)| x == a) {
            return;
        }
        let key = self.carried.get(a).cloned().unwrap_or_default();
        out.push((a.clone(), key.clone()));
        for k in key {
            self.chain(&(a.0.clone(), k), out);
        }
    }
}

/// One single-valued field of a mapping, and what it writes: its value and
/// the identity it names, each column by the source it reads.
struct Writer {
    mapping: usize,
    field: SmolStr,
    value: String,
    identity: Vec<Col>,
    /// The columns the value reads, each by its source and where it is read.
    reads: Vec<(Col, Read)>,
}

/// An edge whose inclusion waits for every mapping to be known.
struct EdgeNeed {
    mapping: usize,
    of: SmolStr,
    field: SmolStr,
    target: SmolStr,
    w: Vec<Col>,
    reads: BTreeMap<SmolStr, Read>,
}

#[derive(Default)]
struct Infer {
    dependencies: Vec<Dependency>,
    inclusions: Vec<Inclusion>,
    diagnostics: Vec<Diagnostic>,
    edges: Vec<EdgeNeed>,
    /// Each mapping over a bare source: its type, where it reads, and the
    /// columns its identity reads, in the constructor's order.
    bare: Vec<(SmolStr, Read, Vec<SmolStr>)>,
    /// Each type's single-valued fields, by the mappings that write them.
    writers: BTreeMap<(SmolStr, SmolStr), Vec<Writer>>,
    /// Each type, and the first mapping of it.
    types: BTreeMap<SmolStr, usize>,
    /// A mapping did not lower.
    tainted: bool,
}

impl Infer {
    fn mapping(&mut self, db: &dyn Db, m: usize, mapping: MappingLoc<'_>, ops: &[Op<'_>]) {
        let mut facts: BTreeMap<usize, Facts> = BTreeMap::new();
        for (i, op) in ops.iter().enumerate() {
            match op {
                Op::EmitVertex {
                    input,
                    type_name,
                    id,
                    props,
                    ..
                } => {
                    let f = facts.get(input).cloned().unwrap_or_default();
                    let z = columns(id, &f.cols);
                    self.types.entry(type_name.clone()).or_insert(m);
                    if let (true, Some(read)) = (f.bare, f.reads.values().next()) {
                        self.bare.push((
                            type_name.clone(),
                            read.clone(),
                            z.iter().map(|c| c.1.clone()).collect(),
                        ));
                    }
                    let fields = props.iter().filter(|p| p.single_valued).map(|p| {
                        (
                            p.name.clone(),
                            columns(&p.value, &f.cols),
                            f.render(&p.value),
                        )
                    });
                    self.max(db, m, mapping, type_name, &f, &z, fields);
                }
                Op::EmitEdge {
                    input,
                    edge_type,
                    src_type,
                    dst_type,
                    src_id,
                    dst_id,
                    single_valued,
                    ..
                } => {
                    let f = facts.get(input).cloned().unwrap_or_default();
                    let w = columns(dst_id, &f.cols);
                    if *single_valued {
                        let z = columns(src_id, &f.cols);
                        self.max(
                            db,
                            m,
                            mapping,
                            src_type,
                            &f,
                            &z,
                            std::iter::once((edge_type.clone(), w.clone(), f.render(dst_id))),
                        );
                    }
                    self.edges.push(EdgeNeed {
                        mapping: m,
                        of: src_type.clone(),
                        field: edge_type.clone(),
                        target: dst_type.clone(),
                        w,
                        reads: f.reads.clone(),
                    });
                }
                Op::Sink { .. } => {}
                _ => {
                    let f = Facts::of(db, m, i, op, &facts);
                    facts.insert(i, f);
                }
            }
        }
    }

    /// Max, for a mapping of `of` whose identity reads `z`, over each
    /// single-valued field and the columns its value reads.
    #[allow(clippy::too_many_arguments)]
    fn max(
        &mut self,
        db: &dyn Db,
        m: usize,
        mapping: MappingLoc<'_>,
        of: &SmolStr,
        f: &Facts,
        z: &[Col],
        fields: impl Iterator<Item = (SmolStr, Vec<Col>, String)>,
    ) {
        let ties = f.ties(z);
        let mut needed: Vec<(Col, Vec<SmolStr>)> = Vec::new();
        let identity: Vec<Col> = z.iter().map(|c| f.source_of(c)).collect();
        for (field, cols, value) in fields {
            self.writers
                .entry((of.clone(), field.clone()))
                .or_default()
                .push(Writer {
                    mapping: m,
                    field: field.clone(),
                    value,
                    identity: identity.clone(),
                    reads: Vec::new(),
                });
            let reads = cols
                .iter()
                .filter_map(|c| f.reads.get(&c.0).map(|r| (f.source_of(c), r.clone())))
                .collect();
            if let Some(w) = self
                .writers
                .get_mut(&(of.clone(), field.clone()))
                .and_then(|w| w.last_mut())
            {
                w.reads = reads;
            }
            for c in cols {
                if !f.reads.contains_key(&c.0) {
                    continue;
                }
                if ties.prov.contains_key(&c) {
                    ties.chain(&c, &mut needed);
                    continue;
                }
                let key = ties.key(&c.0);
                if !key.is_empty() {
                    for k in &key {
                        ties.chain(&(c.0.clone(), k.clone()), &mut needed);
                    }
                    if !needed.iter().any(|(x, _)| *x == c) {
                        needed.push((c, key));
                    }
                    continue;
                }
                let span = field_span(db, mapping, &field, Some(&c));
                let d = Diagnostic::new(
                    Severity::Error,
                    Problem::Untied {
                        field: field.to_string(),
                        column: format!("{}.{}", c.0, c.1),
                        relation: c.0.to_string(),
                    },
                    span,
                )
                .with_help(format!(
                    "a vertex takes one `{field}`, so the rows that name it must agree on \
                     `{}.{}`; join `{}` on a column the identity reaches, or make `{field}` \
                     many-valued in the shape",
                    c.0, c.1, c.0
                ));
                self.diagnostics
                    .extend(fossil_hir::spans::rebase_to_file(db, mapping, [d]));
            }
        }
        for (c, from) in needed {
            let Some(read) = f.reads.get(&c.0) else {
                continue;
            };
            let d = Dependency {
                of: of.clone(),
                read: read.clone(),
                from,
                to: c.1,
            };
            // One source read by two mappings is one source: a dependency is
            // checked on it once.
            if !self.dependencies.iter().any(|x| {
                x.of == d.of && x.read.binding == d.read.binding && x.from == d.from && x.to == d.to
            }) {
                self.dependencies.push(d);
            }
        }
    }

    /// Edge, One writer and the bounds, once every mapping is known.
    fn close(&mut self, db: &dyn Db, file: SourceFile, mappings: &[MappingLoc<'_>]) {
        for e in std::mem::take(&mut self.edges) {
            let mapping = mappings[e.mapping];
            let Some((_, y, d)) = self.bare.iter().find(|(t, _, _)| *t == e.target) else {
                if self.tainted {
                    continue;
                }
                let d = Diagnostic::new(
                    Severity::Error,
                    Problem::NoBareTarget {
                        field: e.field.to_string(),
                        target: e.target.to_string(),
                    },
                    field_span(db, mapping, &e.field, None),
                )
                .with_help(format!(
                    "add a mapping of `{}` over a source alone, with no `where` or `join`: \
                     the vertices it writes are the ones an edge may name",
                    e.target
                ));
                self.diagnostics
                    .extend(fossil_hir::spans::rebase_to_file(db, mapping, [d]));
                continue;
            };
            let x = e.w.first().and_then(|c| e.reads.get(&c.0));
            let one_source = e.w.iter().all(|c| e.w.first().is_some_and(|f| f.0 == c.0));
            let (Some(x), true, true) = (x, one_source, d.len() == e.w.len()) else {
                let d = Diagnostic::new(
                    Severity::Error,
                    Problem::SplitTarget {
                        field: e.field.to_string(),
                        target: e.target.to_string(),
                    },
                    field_span(db, mapping, &e.field, None),
                );
                self.diagnostics
                    .extend(fossil_hir::spans::rebase_to_file(db, mapping, [d]));
                continue;
            };
            let inc = Inclusion {
                of: e.of.clone(),
                field: e.field.clone(),
                x: x.clone(),
                w: e.w.iter().map(|c| c.1.clone()).collect(),
                y: y.clone(),
                d: d.clone(),
            };
            if !self.inclusions.contains(&inc) {
                self.inclusions.push(inc);
            }
        }

        for ((of, field), writers) in &self.writers {
            // Agree: every writer writes one expression, and each column it
            // reads, of a source `x`, is a column of `x` that every writer
            // reads and that the identity's columns of `x` determine. Two rows
            // naming one vertex carry equal values at every position of the
            // constructor, so where the writers put the same columns of `x`
            // at the same positions, the two rows of `x` agree on them, and
            // the dependency gives the value's column. A value that reads no
            // column asks nothing of the identities: the quantifier is empty.
            let agree = writers.iter().all(|w| {
                w.value == writers[0].value
                    && writers[0].reads.iter().all(|((x, _), _)| {
                        let here = on(&w.identity, x);
                        !here.is_empty() && here == on(&writers[0].identity, x)
                    })
            });
            let mut by: Vec<usize> = writers.iter().map(|w| w.mapping).collect();
            by.dedup();
            if by.len() < 2 {
                continue;
            }
            // Two rows of two mappings that name one vertex agree on the
            // identity and on nothing else they are known to: each column the
            // value reads must follow from the identity's columns of its own
            // source.
            let across: Option<Vec<Dependency>> = agree
                .then(|| {
                    writers[0]
                        .reads
                        .iter()
                        .map(|((x, c), read)| {
                            let from: Vec<SmolStr> = writers[0]
                                .identity
                                .iter()
                                .filter(|z| z.0 == *x)
                                .map(|z| z.1.clone())
                                .collect();
                            (!from.is_empty()).then(|| Dependency {
                                of: of.clone(),
                                read: read.clone(),
                                from: from.clone(),
                                to: c.clone(),
                            })
                        })
                        .collect()
                })
                .flatten();
            if let Some(across) = across {
                for d in across {
                    if from_identity(&d.from, &d.to) {
                        continue;
                    }
                    if !self.dependencies.iter().any(|x| {
                        x.of == d.of
                            && x.read.binding == d.read.binding
                            && x.from == d.from
                            && x.to == d.to
                    }) {
                        self.dependencies.push(d);
                    }
                }
                continue;
            }
            let [first, second, ..] = by[..] else {
                continue;
            };

            let names: Vec<String> = by
                .iter()
                .map(|&i| {
                    fossil_hir::lower::lower_to_hir(db, file)
                        .mapping(db, i)
                        .map_or_else(|| format!("mapping {i}"), |h| h.name.to_string())
                })
                .collect();
            let w = writers
                .iter()
                .find(|w| w.mapping == second)
                .map_or(field, |w| &w.field);
            let d = Diagnostic::new(
                Severity::Error,
                Problem::WrittenTwice {
                    shape: of.to_string(),
                    field: field.to_string(),
                    mappings: names,
                },
                field_span(db, mappings[second], w, None),
            )
            .with_label(
                field_span(db, mappings[second], w, None),
                "and written here",
                SpanFrame::MappingRelative,
            )
            .with_label(
                field_span(db, mappings[first], field, None)
                    .shifted(fossil_hir::spans::mapping_start_offset(db, mappings[first])),
                "written here first",
                SpanFrame::FileAbsolute,
            )
            .with_help(format!(
                "write `{field}` in one mapping, choosing the value with `? :` if it depends \
                 on the row"
            ));
            self.diagnostics
                .extend(fossil_hir::spans::rebase_to_file(db, mappings[second], [d]));
        }

        // A bound of 0, 1 or nothing is the only kind a type decides: any
        // other would be a count the run makes.
        let Ok(Some(shapes)) = fossil_hir::graph_type::output_shapes(db, file) else {
            return;
        };
        for shape in shapes.shapes() {
            let label = fossil_graph_schema::shapes::local_name(&shape.iri);
            let Some(&m) = self.types.get(label) else {
                continue;
            };
            for c in &shape.properties {
                let (min, max) = (c.occurs.min, c.occurs.max);
                if min <= 1 && max.is_none_or(|x| x <= 1) {
                    continue;
                }
                let bounds = format!(
                    "{{{min},{}}}",
                    max.map_or_else(String::new, |x| x.to_string())
                );
                let d = Diagnostic::new(
                    Severity::Error,
                    Problem::UnsupportedBound {
                        shape: label.to_string(),
                        field: c.name.clone(),
                        bounds,
                    },
                    fossil_hir::spans::mapping_header_span(db, mappings[m]),
                );
                self.diagnostics
                    .extend(fossil_hir::spans::rebase_to_file(db, mappings[m], [d]));
            }
        }
    }
}

/// `from → to` holds of every source: `to` is one of `from`.
fn from_identity(from: &[SmolStr], to: &SmolStr) -> bool {
    from.contains(to)
}

/// Where `field` is written in `mapping`, mapping-relative: the reference to
/// `column` in its value when there is one, else the value, else the header.
fn field_span(
    db: &dyn Db,
    mapping: MappingLoc<'_>,
    field: &str,
    column: Option<&Col>,
) -> fossil_graph_schema::Span {
    let props = body(db, mapping).properties(db);
    let Some(i) = props
        .iter()
        .position(|p| matches!(&p.key, PropertyKey::Name(n) if n == field))
    else {
        return fossil_hir::spans::mapping_header_span(db, mapping);
    };
    let id = fossil_hir::body::ExprId(u32::try_from(i).unwrap_or(u32::MAX));
    let spans = fossil_hir::spans::spans(db, mapping);
    column
        .and_then(|c| spans.ref_span(db, id, Some(&c.0), &c.1))
        .or_else(|| spans.get(db, id))
        .unwrap_or_else(|| fossil_hir::spans::mapping_header_span(db, mapping))
}

/// The columns `e` reads, in the order it reads them, each by the qualifier
/// the relation `cols` gives it; an unqualified one is the one column of its
/// name.
fn columns(e: &Expr<'_>, cols: &[Col]) -> Vec<Col> {
    let mut out = Vec::new();
    walk(e, cols, &mut out);
    out
}

fn walk(e: &Expr<'_>, cols: &[Col], out: &mut Vec<Col>) {
    match e {
        Expr::ColRef { source, column } => {
            let hit = cols
                .iter()
                .find(|(q, c)| c == column && (source.is_empty() || q == source))
                .cloned()
                .unwrap_or_else(|| (source.clone(), column.clone()));
            if !out.contains(&hit) {
                out.push(hit);
            }
        }
        Expr::Concat(a, b) | Expr::Tagged { value: a, tag: b } => {
            walk(a, cols, out);
            walk(b, cols, out);
        }
        Expr::BinOp { lhs, rhs, .. } => {
            walk(lhs, cols, out);
            walk(rhs, cols, out);
        }
        Expr::UnaryOp { operand, .. } | Expr::IsNull { operand, .. } => walk(operand, cols, out),
        Expr::Assert { inner, .. } => walk(inner, cols, out),
        Expr::Call { args, .. } => {
            for a in args {
                walk(a, cols, out);
            }
        }
        Expr::Ternary {
            cond,
            then,
            otherwise,
            ..
        } => {
            walk(cond, cols, out);
            walk(then, cols, out);
            walk(otherwise, cols, out);
        }
        Expr::LitString(_)
        | Expr::LitBool(_)
        | Expr::LitInt(_)
        | Expr::LitFloat(_)
        | Expr::None => {}
    }
}

/// `eq(e)`: the conjuncts of `e` of the form `x.c == y.d`.
fn equalities(e: &Expr<'_>, cols: &[Col]) -> Vec<(Col, Col)> {
    match e {
        Expr::BinOp {
            op: fossil_hir::BinOp::And,
            lhs,
            rhs,
            ..
        } => {
            let mut v = equalities(lhs, cols);
            v.extend(equalities(rhs, cols));
            v
        }
        Expr::BinOp {
            op: fossil_hir::BinOp::Eq,
            lhs,
            rhs,
            ..
        } => match (lhs.as_ref(), rhs.as_ref()) {
            (Expr::ColRef { .. }, Expr::ColRef { .. }) => {
                match (columns(lhs, cols).as_slice(), columns(rhs, cols).as_slice()) {
                    ([l], [r]) => vec![(l.clone(), r.clone())],
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}
