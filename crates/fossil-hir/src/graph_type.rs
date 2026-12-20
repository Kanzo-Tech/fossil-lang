//! The graph a program writes, as a TYPE: `⊢ P : S₁ × … × Sₙ → Graph⟨G⟩`, and
//! [`graph_type`] is `G`.
//!
//! `G` is a property-graph type in the sense of PG-Schema: vertex types keyed by
//! their subject, properties with a datatype and a cardinality, and edge types
//! with a source and a destination. It is computed once per program, as the
//! checker computes any other type, and it is plain data: every consumer — the
//! lowering that emits the edges, the run, the editor's `mapping.ttl`, a sink —
//! reads this one value, so no two of them can disagree about the graph.
//!
//! One place gives it: **the program's types**, imported
//! (`type { … } := io.shex("shop.shex")`), as
//! [`program_shapes`](crate::shapes::program_shapes) gathers them. They are
//! what the checker resolves every mapping against, so they are the graph's.
//!
//! A program importing none has the empty type, under which every property a
//! mapping writes is a column of its vertex.

use fossil_base::{Db, SourceFile};
use fossil_graph_schema::{GraphSchema, OutputShapes, Problem};

use crate::shapes::program_shapes;

/// `G`, the type of the graph `file` writes.
///
/// # Errors
///
/// A document the type names that does not decode — unregistered, named by no
/// provider or by one that reads no types, or unparseable; the checker reports
/// each at the span that named it.
#[salsa::tracked(returns(clone))]
pub fn graph_type(db: &dyn Db, file: SourceFile) -> Result<GraphSchema, Problem> {
    Ok(output_shapes(db, file)?.map_or_else(GraphSchema::default, |s| s.to_graph_schema()))
}

/// The shapes `G` is made from, before [`OutputShapes::to_graph_schema`]
/// collapses each field's `(min, max)` into a cardinality: what a run checks a
/// subject's count of values against. `None` when the program imports no
/// type, and `G` is empty.
///
/// # Errors
///
/// As [`graph_type`].
#[salsa::tracked(returns(clone))]
pub fn output_shapes(db: &dyn Db, file: SourceFile) -> Result<Option<OutputShapes>, Problem> {
    program_shapes(db, file)
}
