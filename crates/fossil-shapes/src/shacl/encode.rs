//! The way back in SHACL: the neutral vocabulary written as a Turtle shapes
//! graph, the same function over the same shapes as [`crate::shex::encode()`].
//!
//! It is the inverse of [`super::decode_shacl`] on what the vocabulary says,
//! and `fossil-sql`'s `tests/shapes.rs` holds it to that, and holds the two
//! documents to one vocabulary: the SHACL decoder's reading of this text and
//! the `ShEx` decoder's reading of the other are compared shape by shape.
//!
//! One node shape per shape, its IRI the shape's and no `sh:targetClass`: a
//! declared type's IRI (`@iri` above `type`) names the shape and is not a
//! class, so a target class would select the nodes typed with a class nobody
//! writes. A node has an `rdf:type` only where its shape declares the
//! predicate as a field, and the decoder names a shape with no target by its
//! own IRI, so the round trip holds. A validator is told which nodes to check
//! against which shape by the typing the query answers (its `type` column), as
//! `ShEx`'s shape map is. One property shape per property:
//!
//! - `sh:path`, and `sh:order` its position, which the decoder orders by;
//! - the term: `sh:datatype`, `sh:nodeKind sh:IRI`, or `sh:nodeKind sh:Literal`;
//! - a destination: `sh:node` the shape, `sh:or` of one `sh:node` each when
//!   there are several — `sh:node` and not `sh:class`, because `ShEx`'s
//!   `@<T>` is a shape reference too and a node of `T` need not carry an
//!   `rdf:type`;
//! - `sh:minCount` when it is above SHACL's 0 and `sh:maxCount` when bounded;
//! - `sh:languageIn` for language ranges. A range is a basic language range,
//!   matched as SPARQL's `langMatches`, so `en` admits `en-GB` as `ShEx`'s stem
//!   `@en~` does, and `*` any tag;
//! - `sh:severity`, when the caller says the property's counts are a warning
//!   or information. It qualifies every constraint of the property shape,
//!   where fossil's `@severity` qualifies the count alone; the type is the
//!   other constraint, and a fossil graph meets it by construction;
//! - each annotation as a triple of its own predicate, which SHACL §2.3.2
//!   calls a non-validating property. It is not renamed to `sh:name`: the
//!   decoder reads `sh:name` as `rdfs:label`, so `rdfs:label` comes back as
//!   itself either way, and any other predicate only this way.
//!
//! What it does not write, beside a property's name and a span as for `ShEx`:
//!
//! - an `@assert`: its condition is an expression over the row, which SHACL
//!   says only through SPARQL-based constraints, a second query language;
//! - an import: a destination in a `ShEx` document has no `owl:imports` a
//!   SHACL processor would follow, so a reference to one is an `sh:node` to
//!   an IRI this graph does not define.

use std::fmt::Write as _;

use fossil_graph_schema::{
    Annotation, ConstraintSeverity, OutputShapes, PropertyConstraint, RDF_LANG_STRING, Term,
};

use crate::text::{self, Prefix, RDF, RDFS, XSD};

const SH: Prefix = ("sh", "http://www.w3.org/ns/shacl#");
const PREFIXES: [Prefix; 4] = [SH, RDF, RDFS, XSD];

/// `shapes` as a SHACL shapes graph in Turtle. `severity` says how a
/// property's counts are enforced, given its shape's IRI and the property;
/// `None` and [`ConstraintSeverity::Violation`] write nothing, SHACL's default.
#[must_use]
pub fn encode(
    shapes: &OutputShapes,
    severity: &dyn Fn(&str, &PropertyConstraint) -> Option<ConstraintSeverity>,
) -> String {
    let mut out = text::prologue(&PREFIXES);
    for shape in shapes.shapes() {
        let me = iri(&shape.iri);
        let _ = write!(out, "\n{me} a sh:NodeShape");
        for a in &shape.annotations {
            let _ = write!(out, " ;\n    {}", annotation(a));
        }
        for (order, p) in shape.properties.iter().enumerate() {
            let _ = write!(
                out,
                " ;\n    sh:property [\n{}\n    ]",
                property(p, order, severity(&shape.iri, p))
            );
        }
        out.push_str(" .\n");
    }
    out
}

fn iri(iri: &str) -> String {
    text::iri(iri, &PREFIXES)
}

fn annotation(a: &Annotation) -> String {
    format!(
        "{} {}",
        iri(&a.predicate),
        text::object(&a.object, &PREFIXES)
    )
}

fn property(p: &PropertyConstraint, order: usize, severity: Option<ConstraintSeverity>) -> String {
    let mut lines = vec![
        format!("sh:path {}", iri(&p.predicate)),
        format!("sh:order {order}"),
    ];
    match &p.term {
        None => {}
        Some(Term::Iri) => lines.push("sh:nodeKind sh:IRI".into()),
        Some(Term::Literal(None)) => lines.push("sh:nodeKind sh:Literal".into()),
        Some(Term::Literal(Some(dt))) => lines.push(format!("sh:datatype {}", iri(dt.as_str()))),
    }
    match p.targets.as_slice() {
        [] => {}
        [one] => lines.push(format!("sh:node {}", iri(one))),
        many => lines.push(format!(
            "sh:or ( {} )",
            many.iter()
                .map(|t| format!("[ sh:node {} ]", iri(t)))
                .collect::<Vec<_>>()
                .join(" ")
        )),
    }
    if p.occurs.min > 0 {
        lines.push(format!("sh:minCount {}", p.occurs.min));
    }
    if let Some(max) = p.occurs.max {
        lines.push(format!("sh:maxCount {max}"));
    }
    if matches!(&p.term, Some(Term::Literal(Some(dt))) if dt.as_str() == RDF_LANG_STRING)
        && !p.languages.is_empty()
    {
        let ranges: Vec<String> = p.languages.iter().map(|l| text::string(l)).collect();
        lines.push(format!("sh:languageIn ( {} )", ranges.join(" ")));
    }
    match severity {
        Some(ConstraintSeverity::Warning) => lines.push("sh:severity sh:Warning".into()),
        Some(ConstraintSeverity::Info) => lines.push("sh:severity sh:Info".into()),
        Some(ConstraintSeverity::Violation) | None => {}
    }
    lines.extend(p.annotations.iter().map(annotation));
    lines
        .iter()
        .map(|l| format!("        {l}"))
        .collect::<Vec<_>>()
        .join(" ;\n")
}
