//! The way back: the neutral vocabulary written as a `ShExC` document.
//!
//! A type the program DECLARES (`/docs/design/declared`) has no document of its
//! own, and a reader outside fossil needs one: between repositories only a
//! standard artefact travels, never a crate. [`encode()`] writes [`OutputShapes`]
//! as `ShExC` — one shape per shape, one triple constraint per property — and
//! is the inverse of [`super::ShExDescriptor::to_output_shapes`] on what the
//! vocabulary says. `fossil-sql`'s `tests/shapes.rs` reads every conformance
//! program's declared types back through rudof's parser and holds the two to
//! that.
//!
//! A destination the document does not hold — a shape of a document the
//! program names, `Ref<City>` to an imported `Place` — is an `IMPORT` of that
//! document (`ShEx` 2.1 §5.2), which the caller lists: the vocabulary does not
//! say where a shape came from.
//!
//! The text is written here and not by `shex_ast`'s compact printer, which is
//! the obvious tool and does not print a language-tagged or typed literal (its
//! `pp_literal` is `todo!()` for both, at the rudof rev pinned) nor escape a
//! string; an annotation is exactly such a literal. The subset written is
//! small and fixed — `ShEx` 2.1 §5's `importDecl`, `shapeExprDecl`, `tripleConstraint`,
//! `valueSet` of language stems, `cardinality` and `annotation` — and the
//! parser is the check on it.
//!
//! What the document cannot say is left out, and named so nobody reads it as an
//! omission:
//!
//! - a property's NAME when it is not the predicate's local name — a decoder
//!   writes [`fossil_graph_schema::local_name`], because a document holds no
//!   other source for one;
//! - a [`fossil_graph_schema::Span`], which points into the program;
//! - the rejections, which a declaration never produces.

use std::fmt::Write as _;

use fossil_graph_schema::{
    Annotation, Occurs, OutputShapes, PropertyConstraint, RDF_LANG_STRING, Term,
};

use crate::text::{self, Prefix, RDF, RDFS, XSD};

/// The prefixes the document declares, and spells an IRI under when one is a
/// prefix of it and the rest is a plain local name.
const PREFIXES: [Prefix; 3] = [RDF, RDFS, XSD];

/// `shapes` as a `ShExC` document: an `IMPORT` of each of `imports`, the
/// documents that hold the shapes a reference here points at, then one shape
/// per shape, in the order given, each property a triple constraint in the
/// order given.
#[must_use]
pub fn encode(shapes: &OutputShapes, imports: &[String]) -> String {
    let mut out = text::prologue(&PREFIXES);
    for import in imports {
        let _ = writeln!(out, "IMPORT {}", text::iri(import, &[]));
    }
    for shape in shapes.shapes() {
        let _ = write!(out, "\n{} {{", iri(&shape.iri));
        for (i, p) in shape.properties.iter().enumerate() {
            let sep = if i + 1 < shape.properties.len() {
                " ;"
            } else {
                ""
            };
            let _ = write!(out, "\n  {}{sep}", constraint(p));
        }
        if !shape.properties.is_empty() {
            out.push('\n');
        }
        out.push('}');
        out.push_str(&annotations(&shape.annotations));
        out.push('\n');
    }
    out
}

fn iri(iri: &str) -> String {
    text::iri(iri, &PREFIXES)
}

fn constraint(p: &PropertyConstraint) -> String {
    format!(
        "{} {}{}{}",
        iri(&p.predicate),
        value_expr(p),
        cardinality(p.occurs),
        annotations(&p.annotations)
    )
}

/// The value a property's object must be. An edge is a reference to each
/// destination shape, `OR`ed when there are several; otherwise the term: a
/// language-tagged string with ranges is the language value set the decoder
/// reads them from (stems, so `en` keeps admitting `en-GB`), a datatype is that
/// datatype, `IRI` an opaque IRI, `LITERAL` a literal of none, and no term at
/// all is `.`.
fn value_expr(p: &PropertyConstraint) -> String {
    if !p.targets.is_empty() {
        return p
            .targets
            .iter()
            .map(|t| format!("@{}", iri(t)))
            .collect::<Vec<_>>()
            .join(" OR ");
    }
    match &p.term {
        None => ".".to_string(),
        Some(Term::Iri) => "IRI".to_string(),
        Some(Term::Literal(None)) => "LITERAL".to_string(),
        Some(Term::Literal(Some(dt)))
            if dt.as_str() == RDF_LANG_STRING && !p.languages.is_empty() =>
        {
            let stems: Vec<String> = p
                .languages
                .iter()
                .map(|l| {
                    if l == "*" {
                        "@~".to_string()
                    } else {
                        format!("@{l}~")
                    }
                })
                .collect();
            format!("[{}]", stems.join(" "))
        }
        Some(Term::Literal(Some(dt))) => iri(dt.as_str()),
    }
}

/// [`super::occurs_from_shex`] read backwards: exactly one writes nothing.
fn cardinality(occurs: Occurs) -> String {
    match (occurs.min, occurs.max) {
        (1, Some(1)) => String::new(),
        (0, Some(1)) => " ?".to_string(),
        (0, None) => " *".to_string(),
        (1, None) => " +".to_string(),
        (min, None) => format!(" {{{min},}}"),
        (min, Some(max)) if min == max => format!(" {{{min}}}"),
        (min, Some(max)) => format!(" {{{min},{max}}}"),
    }
}

fn annotations(annotations: &[Annotation]) -> String {
    let mut out = String::new();
    for a in annotations {
        let _ = write!(
            out,
            " // {} {}",
            iri(&a.predicate),
            text::object(&a.object, &PREFIXES)
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use fossil_graph_schema::{Shape, Xsd};

    /// A quote, a backslash and a newline in an annotation come back as written.
    #[test]
    fn a_string_with_quotes_and_a_newline_reads_back() {
        let label = "say \"hi\"\\\nbye";
        let shapes = OutputShapes::new(
            vec![Shape {
                iri: "https://ex.org/P".into(),
                properties: vec![PropertyConstraint {
                    name: "n".into(),
                    predicate: "https://ex.org/n".into(),
                    term: Some(Term::Literal(Some(Xsd::new(
                        "http://www.w3.org/2001/XMLSchema#integer",
                    )))),
                    targets: Vec::new(),
                    occurs: Occurs {
                        min: 2,
                        max: Some(5),
                    },
                    span: None,
                    annotations: vec![Annotation::literal(
                        "http://www.w3.org/2000/01/rdf-schema#label",
                        label,
                        None,
                    )],
                    languages: Vec::new(),
                }],
                span: None,
                annotations: Vec::new(),
            }],
            Vec::new(),
        );
        let text = encode(&shapes, &[]);
        let read = crate::shex::ShExDescriptor::from_shex_source(&text)
            .expect("parses")
            .to_output_shapes();
        let p = &read.shapes().next().expect("one shape").properties[0];
        assert_eq!(
            p.occurs,
            Occurs {
                min: 2,
                max: Some(5)
            }
        );
        assert_eq!(
            p.annotations,
            [Annotation::literal(
                "http://www.w3.org/2000/01/rdf-schema#label",
                label,
                None
            )],
            "{text}"
        );
    }

    /// Language ranges are stems, so a range keeps admitting its subtags, and
    /// `*` is the wildcard stem.
    #[test]
    fn language_ranges_read_back() {
        for ranges in [
            vec!["en".to_string(), "es".to_string()],
            vec!["*".to_string()],
        ] {
            let shapes = OutputShapes::new(
                vec![Shape {
                    iri: "https://ex.org/P".into(),
                    properties: vec![PropertyConstraint {
                        name: "n".into(),
                        predicate: "https://ex.org/n".into(),
                        term: Some(Term::Literal(Some(Xsd::new(RDF_LANG_STRING)))),
                        targets: Vec::new(),
                        occurs: Occurs::ONE,
                        span: None,
                        annotations: Vec::new(),
                        languages: ranges.clone(),
                    }],
                    span: None,
                    annotations: Vec::new(),
                }],
                Vec::new(),
            );
            let text = encode(&shapes, &[]);
            let read = crate::shex::ShExDescriptor::from_shex_source(&text)
                .expect("parses")
                .to_output_shapes();
            let p = &read.shapes().next().expect("one shape").properties[0];
            assert_eq!(p.languages, ranges, "{text}");
            assert_eq!(p.term, Some(Term::Literal(Some(Xsd::new(RDF_LANG_STRING)))));
        }
    }
}
