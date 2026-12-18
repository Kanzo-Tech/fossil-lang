//! What conformance needs of the data: the shapes' dependencies pulled back
//! through the mappings onto the sources.
//!
//! # One rule
//!
//! A shape is a set of dependencies on the graph. For a type `T` and a
//! predicate `ι` of its shape, with `Vert_T` the vertices of `T` and `Trip_ι`
//! the triples of `ι`:
//!
//! - **Max** (`ι` at most once): `Vert_T(s) ∧ Trip_ι(s, o) ∧ Trip_ι(s, o′) → o = o′`;
//! - **Min** (`ι` at least once): `Vert_T(s) → ∃o Trip_ι(s, o)`;
//! - **Ref** (`ι` ranges over `@T′`): `Vert_T(s) ∧ Trip_ι(s, o) → Vert_T′(o)`;
//! - **Base** (`ι` ranges over a datatype `b`): `Vert_T(s) ∧ Trip_ι(s, o) → o ∈ b`.
//!
//! The graph is the image of the mappings and nothing else: a triple is in it
//! iff some mapping writes it on some row, and no triple is dropped. So
//! `Vert_T` is the union, over the mappings of `T`, of the identities their
//! rows name, and `Trip_ι` the union, over every mapping of ANY type that
//! writes `ι`, of the pairs its rows write. Substituting the two unions into
//! each dependency turns it into a query over the mappings' relations that
//! must answer no row — a [`Denial`] — and the graph conforms on an input iff
//! every denial is empty on it (the theorem is an equivalence, so the checks
//! are exactly the ones needed). The writers range over every type because a
//! vertex may have several: an egd counts every triple at a vertex, whichever
//! mapping wrote it.
//!
//! # What compile time decides
//!
//! Only what needs no data, and nothing about implication between
//! dependencies:
//!
//! 1. **Identities.** A writer of another type joins in only when its identity
//!    template and one of `T`'s can spell one IRI: [`Template::meets`] decides
//!    the emptiness of the intersection of the two as regular languages over
//!    what the encoding emits. A writer that can never name a vertex of `T` is
//!    dropped from every denial about `T`.
//! 2. **Max** is dropped when every writer is a mapping of `T` — so all share
//!    `T`'s one constructor, and injectivity makes the identity an equality of
//!    the holes' columns — and each value is the same term over columns the
//!    relation's equalities tie to the same holes, or the same constant.
//! 3. **Min** is dropped for a mapping whose own value is total (the checker
//!    records which are not, `TypeckOutput::partial`). For one that is not,
//!    the denial is a check that some writer covers the row; with no writer at
//!    all it fails on every row, and the program is refused.
//! 4. **Ref** with no mapping of any target fails on every row that writes the
//!    edge, and is refused; otherwise it is an anti-join, a check.
//! 5. **Base** of a writer of `T` is the value rule's, decided by the checker;
//!    a writer of another type whose own shape types `ι` as `T`'s does is
//!    dropped, and one that types it otherwise is a check.
//!
//! What is left is run by `fossil-sql`, in the query of the type the denial is
//! about, each a `SELECT` whose rows are the violations.
//!
//! # Rejected, and what would bring each back
//!
//! - **The rules this replaced** (to 18 December 2026): Max localised to a
//!   functional dependency on a bare source, carried through joins; Agree
//!   between the writers of a type; an edge's target required to be written
//!   from a source alone, its inclusion checked between bare sources; dangling
//!   edges dropped. Each was a special case of the one rule, some of them
//!   stronger than conformance needs (`RMLTC0004a`'s Student and Sport on one
//!   template were refused). Localising a kept Max denial to a source's
//!   functional dependency is an optimisation and a better message, not the
//!   semantics: it comes back as that if a check on a join is ever too slow.
//! - **Max checked after the vertex table is built** (`min(c) IS DISTINCT FROM
//!   max(c)`): it sees only the writers of `T`, not those of another type at the
//!   same IRI. The union of writers is the dependency verbatim.

use std::collections::{BTreeMap, BTreeSet};

use fossil_base::{Db, Diagnostic, SourceFile, SpanFrame};
use fossil_graph_schema::shapes::PropertyConstraint;
use fossil_graph_schema::{Problem, Severity};
use fossil_hir::body::body;
use fossil_hir::def_map::MappingLoc;
use fossil_hir::lower::PropertyKey;
use smol_str::SmolStr;

use crate::op::{Expr, JoinKind, Op};

/// The denials a program's run checks, and why it is refused when one fails
/// on every input.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct Requirements {
    /// The pulled-back dependencies compile time could not decide, each once.
    pub denials: Vec<Denial>,
    /// What no input could repair, file-absolute.
    pub diagnostics: Vec<Diagnostic>,
}

/// Which dependency of the shape a [`Denial`] pulls back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rule {
    /// At most one value: no vertex of `of` has two values of the predicate.
    Max,
    /// At least one value: every row of [`Denial::rows`] names a vertex some
    /// writer gives a value.
    Min,
    /// A reference: every object a writer gives a vertex of `of` is a vertex
    /// of one of [`Denial::targets`].
    Ref,
    /// A datatype: no writer of [`Denial::writers`], each of another type that
    /// types the predicate otherwise, gives a vertex of `of` a value.
    Base,
}

/// One mapping's writing of one predicate: a column of its vertex relation,
/// or one of its edges.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Writer {
    /// The mapping, by its index in the program.
    pub mapping: usize,
    /// The type it writes.
    pub of: SmolStr,
    /// The property's name in that mapping: the column of its vertex
    /// relation, or the edge's label.
    pub field: SmolStr,
    /// The `Op::EmitEdge` the edge is, by its index in the mapping; `None`
    /// for a property of the vertex.
    pub edge: Option<usize>,
}

/// A pulled-back dependency: a query over the mappings' relations that must
/// answer no row.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Denial {
    pub rule: Rule,
    /// The type whose shape states the dependency.
    pub of: SmolStr,
    /// The predicate's name in that shape.
    pub field: SmolStr,
    /// The predicate's IRI.
    pub predicate: SmolStr,
    /// `Trip_ι`, the writers that may write it at a vertex of `of`. For
    /// [`Rule::Base`], only those that type it otherwise.
    pub writers: Vec<Writer>,
    /// [`Rule::Min`]: the mappings of `of` whose rows are checked, each one
    /// whose own value is not total.
    pub rows: Vec<usize>,
    /// [`Rule::Ref`]: the types the predicate ranges over that some mapping
    /// writes.
    pub targets: Vec<SmolStr>,
}

/// The denials of `file`'s program.
#[salsa::tracked(returns(ref))]
pub fn requirements(db: &dyn Db, file: SourceFile) -> Requirements {
    let mappings = fossil_hir::def_map::def_map(db, file).mappings(db);
    let mut tainted = false;
    let mut seen: Vec<Mapping> = Vec::new();
    for (m, &mapping) in mappings.iter().enumerate() {
        let mir = crate::lower_to_mir_pg(db, mapping);
        if mir.error(db).is_some() {
            // Its error is reported already, and what it would have written
            // is unknown: nothing is refused for want of it.
            tainted = true;
            continue;
        }
        if let Some(read) = Mapping::read(db, m, mapping, mir.ops(db)) {
            seen.push(read);
        }
    }
    let mut out = Pullback {
        db,
        mappings,
        seen,
        tainted,
        denials: Vec::new(),
        diagnostics: Vec::new(),
    };
    out.shapes(file);
    Requirements {
        denials: out.denials,
        diagnostics: out.diagnostics,
    }
}

// ─────────────────────────────────────────────────────────────── templates

/// An identity as the regular language of the IRIs it can spell: its text,
/// character by character, and a hole for each value it interpolates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template(Vec<Item>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Text(char),
    /// A value IRI-safe-encoded: any string of RFC 3987's `iunreserved`, `%`
    /// and the hex digits (`fossil-sql`'s `iri_safe`).
    Hole,
    /// A value written as it is (an IRI read whole from a column): any string.
    Any,
}

impl Item {
    /// The hole `self` can spell `c`.
    const fn spells(self, c: char) -> bool {
        match self {
            Self::Any => true,
            Self::Hole => {
                !c.is_ascii()
                    || c.is_ascii_alphanumeric()
                    || matches!(c, '-' | '.' | '_' | '~' | '%')
            }
            Self::Text(_) => false,
        }
    }
}

impl Template {
    /// The template an identity expression is.
    #[must_use]
    pub fn of(e: &Expr<'_>) -> Self {
        let mut leaves = Vec::new();
        leaves_of(e, &mut leaves);
        let mut items = Vec::new();
        for leaf in leaves {
            match leaf {
                Expr::LitString(s) => items.extend(s.chars().map(Item::Text)),
                Expr::ColRef { .. } if items.is_empty() && matches!(e, Expr::ColRef { .. }) => {
                    items.push(Item::Any);
                }
                _ => items.push(Item::Hole),
            }
        }
        if !matches!(
            e,
            Expr::Concat(..) | Expr::LitString(_) | Expr::Assert { .. }
        ) {
            // A conditional or a value read whole: anything.
            return Self(vec![Item::Any]);
        }
        Self(items)
    }

    /// Whether some IRI is spelled by both: the intersection of the two
    /// languages is not empty. A search over pairs of positions; a hole may
    /// spell the empty string, so the answer errs toward `true`, which keeps a
    /// check and never drops one that could fail.
    #[must_use]
    pub fn meets(&self, other: &Self) -> bool {
        let (a, b) = (&self.0, &other.0);
        let mut seen = BTreeSet::new();
        let mut todo = vec![(0usize, 0usize)];
        while let Some((i, j)) = todo.pop() {
            if !seen.insert((i, j)) {
                continue;
            }
            if i == a.len() && j == b.len() {
                return true;
            }
            let mut go = |s: (usize, usize)| todo.push(s);
            // A hole ends.
            if i < a.len() && !matches!(a[i], Item::Text(_)) {
                go((i + 1, j));
            }
            if j < b.len() && !matches!(b[j], Item::Text(_)) {
                go((i, j + 1));
            }
            if i < a.len() && j < b.len() {
                match (a[i], b[j]) {
                    (Item::Text(x), Item::Text(y)) if x == y => go((i + 1, j + 1)),
                    (Item::Text(x), h) if h.spells(x) => go((i + 1, j)),
                    (h, Item::Text(y)) if h.spells(y) => go((i, j + 1)),
                    _ => {}
                }
            }
        }
        false
    }
}

fn leaves_of<'a, 'db>(e: &'a Expr<'db>, out: &mut Vec<&'a Expr<'db>>) {
    match e {
        Expr::Concat(a, b) => {
            leaves_of(a, out);
            leaves_of(b, out);
        }
        Expr::Assert { inner, .. } => leaves_of(inner, out),
        e => out.push(e),
    }
}

// ─────────────────────────────────────────────────────────────── mappings

/// A column, by the qualifier the mapping addresses it with.
type Col = (SmolStr, SmolStr);

/// What one mapping writes, as the pullback needs it.
struct Mapping {
    index: usize,
    of: SmolStr,
    /// Its identity's template.
    template: Template,
    writes: Vec<Write>,
}

/// One predicate one mapping writes.
struct Write {
    predicate: SmolStr,
    field: SmolStr,
    edge: Option<usize>,
    /// The checker found no row where the value is `none`.
    total: bool,
    /// The value with each column written as the hole of the identity the
    /// relation's equalities tie it to; `None` when a column is tied to none.
    /// Two rows naming one vertex agree on it.
    canon: Option<String>,
}

impl Mapping {
    fn read(db: &dyn Db, m: usize, mapping: MappingLoc<'_>, ops: &[Op<'_>]) -> Option<Self> {
        let partial = fossil_hir::check::typecheck_mapping(db, mapping).partial(db);
        let total = |name: &SmolStr| !partial.contains(name);
        let mut facts: BTreeMap<usize, Facts> = BTreeMap::new();
        let mut out: Option<Self> = None;
        let mut edges: Vec<(usize, &Op<'_>)> = Vec::new();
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
                    let holes = f.holes(id);
                    out = Some(Self {
                        index: m,
                        of: type_name.clone(),
                        template: Template::of(id),
                        writes: props
                            .iter()
                            .filter_map(|p| {
                                Some(Write {
                                    predicate: p.rdf_uri.clone()?,
                                    field: p.name.clone(),
                                    edge: None,
                                    total: total(&p.name),
                                    canon: f.canon(&p.value, &holes),
                                })
                            })
                            .collect(),
                    });
                }
                Op::EmitEdge { .. } => edges.push((i, op)),
                Op::Sink { .. } => {}
                _ => {
                    let f = Facts::of(db, op, &facts);
                    facts.insert(i, f);
                }
            }
        }
        let mut out = out?;
        for (i, op) in edges {
            let Op::EmitEdge {
                input,
                edge_type,
                rdf_uri: Some(predicate),
                src_id,
                dst_id,
                ..
            } = op
            else {
                continue;
            };
            let f = facts.get(input).cloned().unwrap_or_default();
            let holes = f.holes(src_id);
            out.writes.push(Write {
                predicate: predicate.clone(),
                field: edge_type.clone(),
                edge: Some(i),
                total: total(edge_type),
                canon: f.canon(dst_id, &holes),
            });
        }
        Some(out)
    }
}

/// What a relation's type knows: its columns and the equalities its rows
/// hold.
#[derive(Debug, Clone, Default)]
struct Facts {
    cols: Vec<Col>,
    eqs: Vec<(Col, Col)>,
}

impl Facts {
    fn of(db: &dyn Db, op: &Op<'_>, facts: &BTreeMap<usize, Self>) -> Self {
        let input = |at: &usize| facts.get(at).cloned().unwrap_or_default();
        match op {
            Op::Source {
                binding, row_type, ..
            } => Self {
                cols: crate::schema::record_field_names(db, *row_type)
                    .into_iter()
                    .map(|c| (binding.clone(), c))
                    .collect(),
                eqs: Vec::new(),
            },
            Op::Filter { input: from, pred } => {
                let mut f = input(from);
                let eqs = equalities(pred, &f.cols);
                f.eqs.extend(eqs);
                f
            }
            Op::Extend {
                input: from, field, ..
            } => {
                let mut f = input(from);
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
                    let old: BTreeSet<SmolStr> = r.cols.iter().map(|c| c.0.clone()).collect();
                    let rename = |c: &Col| {
                        if old.contains(&c.0) {
                            (alias.clone(), c.1.clone())
                        } else {
                            c.clone()
                        }
                    };
                    r.eqs = r.eqs.iter().map(|(a, b)| (rename(a), rename(b))).collect();
                    for c in &mut r.cols {
                        c.0 = alias.clone();
                    }
                }
                f.cols.extend(r.cols);
                f.eqs.extend(r.eqs);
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

    /// Each column the identity `id` reads, closed under the equalities, with
    /// the position of the hole it fills.
    fn holes(&self, id: &Expr<'_>) -> BTreeMap<Col, usize> {
        let mut out = BTreeMap::new();
        for (k, z) in columns(id, &self.cols).into_iter().enumerate() {
            for c in self.closure(vec![z]) {
                out.entry(c).or_insert(k);
            }
        }
        out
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

    /// `e` with each column written as its hole, or `None` if one has none.
    fn canon(&self, e: &Expr<'_>, holes: &BTreeMap<Col, usize>) -> Option<String> {
        let r = |e: &Expr<'_>| self.canon(e, holes);
        Some(match e {
            Expr::ColRef { .. } => {
                let c = columns(e, &self.cols).into_iter().next()?;
                format!("#{}", holes.get(&c)?)
            }
            Expr::Concat(a, b) => format!("({} || {})", r(a)?, r(b)?),
            Expr::Tagged { value, tag } => format!("({} @ {})", r(value)?, r(tag)?),
            Expr::BinOp { op, lhs, rhs, .. } => format!("({} {op:?} {})", r(lhs)?, r(rhs)?),
            Expr::UnaryOp { op, operand, .. } => format!("({op:?} {})", r(operand)?),
            Expr::IsNull { operand, negated } => format!("({} is null {negated})", r(operand)?),
            Expr::Call { func, args, .. } => format!(
                "{func}({})",
                args.iter().map(r).collect::<Option<Vec<_>>>()?.join(", ")
            ),
            Expr::Ternary {
                cond,
                then,
                otherwise,
                ..
            } => format!("({} ? {} : {})", r(cond)?, r(then)?, r(otherwise)?),
            Expr::Assert { name, inner, .. } => format!("assert {name}({})", r(inner)?),
            Expr::LitString(_)
            | Expr::LitBool(_)
            | Expr::LitInt(_)
            | Expr::LitFloat(_)
            | Expr::None => format!("{e:?}"),
        })
    }
}

// ─────────────────────────────────────────────────────────────── the pullback

struct Pullback<'a> {
    db: &'a dyn Db,
    mappings: &'a [MappingLoc<'a>],
    seen: Vec<Mapping>,
    tainted: bool,
    denials: Vec<Denial>,
    diagnostics: Vec<Diagnostic>,
}

impl Pullback<'_> {
    fn shapes(&mut self, file: SourceFile) {
        let Ok(Some(shapes)) = fossil_hir::graph_type::output_shapes(self.db, file) else {
            return;
        };
        let label = |iri: &str| SmolStr::new(fossil_graph_schema::shapes::local_name(iri));
        // Each type's constraint on each predicate, for Base across types.
        let mut said: BTreeMap<(SmolStr, SmolStr), PropertyConstraint> = BTreeMap::new();
        for shape in shapes.shapes() {
            for c in &shape.properties {
                said.insert((label(&shape.iri), c.predicate.as_str().into()), c.clone());
            }
        }
        for shape in shapes.shapes() {
            let of = label(&shape.iri);
            let own: Vec<usize> = (0..self.seen.len())
                .filter(|&i| self.seen[i].of == of)
                .collect();
            let Some(&first) = own.first() else {
                continue;
            };
            for c in &shape.properties {
                self.bound(&of, first, c);
                self.pull(&of, &own, c, &said);
            }
        }
    }

    /// A bound of 0, 1 or nothing is the only kind a dependency states: any
    /// other is a count.
    fn bound(&mut self, of: &SmolStr, first: usize, c: &PropertyConstraint) {
        let (min, max) = (c.occurs.min, c.occurs.max);
        if min <= 1 && max.is_none_or(|x| x <= 1) {
            return;
        }
        let bounds = format!(
            "{{{min},{}}}",
            max.map_or_else(String::new, |x| x.to_string())
        );
        let mapping = self.mappings[self.seen[first].index];
        let d = Diagnostic::new(
            Severity::Error,
            Problem::UnsupportedBound {
                shape: of.to_string(),
                field: c.name.clone(),
                bounds,
            },
            fossil_hir::spans::mapping_header_span(self.db, mapping),
        );
        self.diagnostics
            .extend(fossil_hir::spans::rebase_to_file(self.db, mapping, [d]));
    }

    /// The denials of `T`'s shape on one predicate.
    fn pull(
        &mut self,
        of: &SmolStr,
        own: &[usize],
        c: &PropertyConstraint,
        said: &BTreeMap<(SmolStr, SmolStr), PropertyConstraint>,
    ) {
        let predicate = SmolStr::new(&c.predicate);
        let field = SmolStr::new(&c.name);
        // Step 1: the writers that can name a vertex of `T`.
        let meets = |m: &Mapping| {
            m.of == *of
                || own
                    .iter()
                    .any(|&o| self.seen[o].template.meets(&m.template))
        };
        let mut writers: Vec<(&Mapping, &Write)> = Vec::new();
        for m in self.seen.iter().filter(|m| meets(m)) {
            for w in m.writes.iter().filter(|w| w.predicate == predicate) {
                writers.push((m, w));
            }
        }
        let writer = |(m, w): &(&Mapping, &Write)| Writer {
            mapping: m.index,
            of: m.of.clone(),
            field: w.field.clone(),
            edge: w.edge,
        };
        let mut denials = Vec::new();
        let mut refused = Vec::new();

        // Max.
        if c.occurs.max == Some(1) && !writers.is_empty() {
            let decided = writers
                .iter()
                .all(|(m, w)| m.of == *of && w.canon.is_some())
                && writers.windows(2).all(|p| p[0].1.canon == p[1].1.canon);
            if !decided {
                denials.push(Denial {
                    rule: Rule::Max,
                    of: of.clone(),
                    field: field.clone(),
                    predicate: predicate.clone(),
                    writers: writers.iter().map(writer).collect(),
                    rows: Vec::new(),
                    targets: Vec::new(),
                });
            }
        }

        // Min.
        if c.occurs.min >= 1 {
            let rows: Vec<usize> = own
                .iter()
                .map(|&o| &self.seen[o])
                .filter(|m| !m.writes.iter().any(|w| w.predicate == predicate && w.total))
                .map(|m| m.index)
                .collect();
            if !rows.is_empty() {
                if writers.is_empty() {
                    if !self.tainted {
                        for &m in &rows {
                            refused.extend(self.refuse_min(m, of, &field));
                        }
                    }
                } else {
                    denials.push(Denial {
                        rule: Rule::Min,
                        of: of.clone(),
                        field: field.clone(),
                        predicate: predicate.clone(),
                        writers: writers.iter().map(writer).collect(),
                        rows,
                        targets: Vec::new(),
                    });
                }
            }
        }

        // Ref.
        if !c.targets.is_empty() {
            let edges: Vec<Writer> = writers
                .iter()
                .filter(|(_, w)| w.edge.is_some())
                .map(writer)
                .collect();
            let targets: Vec<SmolStr> = c
                .targets
                .iter()
                .map(|t| SmolStr::new(fossil_graph_schema::shapes::local_name(t)))
                .filter(|t| self.seen.iter().any(|m| m.of == *t))
                .collect();
            if !edges.is_empty() {
                if targets.is_empty() {
                    if !self.tainted {
                        let target = c
                            .targets
                            .first()
                            .map(|t| fossil_graph_schema::shapes::local_name(t).to_string())
                            .unwrap_or_default();
                        for w in &edges {
                            refused.extend(self.refuse_ref(w, &target));
                        }
                    }
                } else {
                    denials.push(Denial {
                        rule: Rule::Ref,
                        of: of.clone(),
                        field: field.clone(),
                        predicate: predicate.clone(),
                        writers: edges,
                        rows: Vec::new(),
                        targets,
                    });
                }
            }
        }

        // Base: a writer of another type whose own shape types the predicate
        // otherwise. Two edges are Ref's.
        let otherwise: Vec<Writer> = writers
            .iter()
            .filter(|(m, w)| {
                m.of != *of
                    && said
                        .get(&(m.of.clone(), predicate.clone()))
                        .is_none_or(|d| {
                            d.term != c.term
                                || ((c.targets.is_empty() || w.edge.is_none())
                                    && d.targets != c.targets)
                        })
            })
            .map(writer)
            .collect();
        if !otherwise.is_empty() {
            denials.push(Denial {
                rule: Rule::Base,
                of: of.clone(),
                field,
                predicate,
                writers: otherwise,
                rows: Vec::new(),
                targets: Vec::new(),
            });
        }

        self.diagnostics.extend(refused);
        for d in denials {
            if !self.denials.contains(&d) {
                self.denials.push(d);
            }
        }
    }

    /// Min with no writer: every row of the mapping names a vertex nothing
    /// gives a value.
    fn refuse_min(&self, m: usize, of: &SmolStr, field: &SmolStr) -> Vec<Diagnostic> {
        let mapping = self.mappings[m];
        let header = fossil_hir::spans::mapping_header_span(self.db, mapping);
        let name = fossil_hir::lower::lower_to_hir(self.db, mapping.file(self.db))
            .mapping(self.db, m)
            .map_or_else(|| format!("mapping {m}"), |h| h.name.to_string());
        let d = Diagnostic::new(
            Severity::Error,
            Problem::MissingRequiredProperty {
                mapping: name,
                property: field.to_string(),
                shape: of.to_string(),
            },
            header,
        )
        .with_label(
            header,
            format!("this mapping produces {of}"),
            SpanFrame::MappingRelative,
        )
        .with_help(format!(
            "a `{of}` takes at least one `{field}`, and no mapping writes one that is not \
             `none`: add `{field} = ` to the body"
        ));
        fossil_hir::spans::rebase_to_file(self.db, mapping, [d])
    }

    /// Ref with no mapping of the target: every row that writes the edge
    /// names a vertex no graph has.
    fn refuse_ref(&self, w: &Writer, target: &str) -> Vec<Diagnostic> {
        let mapping = self.mappings[w.mapping];
        let d = Diagnostic::new(
            Severity::Error,
            Problem::UnwrittenTarget {
                field: w.field.to_string(),
                target: target.to_string(),
            },
            field_span(self.db, mapping, &w.field),
        )
        .with_help(format!(
            "add a mapping of `{target}`: the vertices it writes are the ones an edge may name"
        ));
        fossil_hir::spans::rebase_to_file(self.db, mapping, [d])
    }
}

/// Where `field` is written in `mapping`, mapping-relative: its value, else
/// the header.
fn field_span(db: &dyn Db, mapping: MappingLoc<'_>, field: &str) -> fossil_graph_schema::Span {
    let props = body(db, mapping).properties(db);
    let Some(i) = props
        .iter()
        .position(|p| matches!(&p.key, PropertyKey::Name(n) if n == field))
    else {
        return fossil_hir::spans::mapping_header_span(db, mapping);
    };
    let id = fossil_hir::body::ExprId(u32::try_from(i).unwrap_or(u32::MAX));
    fossil_hir::spans::spans(db, mapping)
        .get(db, id)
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

#[cfg(test)]
mod tests {
    use super::{Item, Template};

    fn t(parts: &[&str]) -> Template {
        Template(
            parts
                .iter()
                .flat_map(|p| {
                    if *p == "{}" {
                        vec![Item::Hole]
                    } else {
                        p.chars().map(Item::Text).collect()
                    }
                })
                .collect(),
        )
    }

    #[test]
    fn two_templates_on_one_base_meet() {
        // RMLTC0004a: Student and Sport, both `http://example.com/{…}`.
        let a = t(&["http://example.com/", "{}"]);
        assert!(a.meets(&a.clone()));
        assert!(a.meets(&t(&["http://example.com/", "{}", "-", "{}"])));
        // A hole escapes `/`, so it cannot stand for `{}/x`.
        assert!(!a.meets(&t(&["http://example.com/", "{}", "/x"])));
    }

    #[test]
    fn a_separator_a_hole_cannot_spell_keeps_two_templates_apart() {
        let person = t(&["https://ex.org/person/", "{}"]);
        let order = t(&["https://ex.org/order/", "{}"]);
        assert!(!person.meets(&order));
        // `/` is escaped in a hole, so a hole cannot stand for it.
        assert!(!t(&["p/", "{}"]).meets(&t(&["p", "{}"])));
        assert!(t(&["p/", "{}"]).meets(&t(&["p", "{}", "/", "{}"])));
        assert!(!t(&["a/", "{}"]).meets(&t(&["b/", "{}"])));
        assert!(!t(&["_:", "{}"]).meets(&t(&["http://", "{}"])));
    }
}
