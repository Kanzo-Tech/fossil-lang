//! The shape-document decoders, and one encoder: a `ShEx` or SHACL document
//! read into the vocabulary a program's types are, and the vocabulary written
//! back as `ShExC` ([`shex::encode()`]) for a host that decides the types itself.
//!
//! A document is the one way to write a type. [`shex`] reads `ShExC` and
//! `ShExJ` through `shex_ast`, [`shacl`] reads Turtle through rudof's
//! `ShaclParser`, and both produce [`fossil_graph_schema::OutputShapes`]. The
//! compiler never names either language: `fossil_hir::providers` installs these
//! two as the decoders of `io.shex` and `io.shacl`.
//!
pub mod shacl;
pub mod shex;
mod text;
