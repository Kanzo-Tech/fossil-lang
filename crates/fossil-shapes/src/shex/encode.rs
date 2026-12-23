//! The way back: the neutral vocabulary written as a `ShExJ` document.
//!
//! A program's types are the shapes of the documents it imports, so a host that
//! decides what a graph holds (`fossil_ide::model::write`) writes one.
//! [`encode()`] builds [`OutputShapes`] as `shex_ast`'s [`Schema`] — one shape
//! declaration per shape, one triple constraint per property — and rudof
//! serialises it. It is the inverse of
//! [`super::ShExDescriptor::to_output_shapes`] on what the vocabulary says; the
//! tests below read it back through rudof's parser.
//!
//! `ShExJ` and not `ShExC`, so that no syntax is written here: `shex_ast`'s
//! compact printer is `todo!()` for a language-tagged or typed literal and for
//! a language value set at the rudof rev pinned, which is every annotation and
//! every `LangText` property, and a hand-written `ShExC` encoder was the
//! alternative. `io.shex` reads both, telling them apart by the first byte.
//! What would bring `ShExC` back is that printer completed upstream.
//!
//! What the document cannot say is left out, and named so nobody reads it as an
//! omission:
//!
//! - a property's NAME when it is not the predicate's local name — a decoder
//!   writes [`fossil_graph_schema::local_name`], because a document holds no
//!   other source for one;
//! - a [`fossil_graph_schema::Span`], which points into the program;
//! - the rejections, which a document written here never has.

use fossil_graph_schema::{
    Annotation, AnnotationObject, Occurs, OutputShapes, PropertyConstraint, RDF_LANG_STRING, Term,
};
use prefixmap::IriRef;
use rudof_iri::IriS;
use rudof_rdf::rdf_core::term::literal::{ConcreteLiteral, Lang};
use shex_ast::{
    LangOrWildcard, NodeConstraint, NodeKind, ObjectValue, Schema, Shape, ShapeDecl, ShapeExpr,
    ShapeExprLabel, TripleExpr, ValueSetValue,
};

/// `shapes` as a `ShExJ` document: one shape per shape, in the order given,
/// each property a triple constraint in the order given.
#[must_use]
pub fn encode(shapes: &OutputShapes) -> String {
    let mut schema = Schema::default();
    for shape in shapes.shapes() {
        let mut constraints: Vec<TripleExpr> = shape.properties.iter().map(constraint).collect();
        let expression = match constraints.len() {
            0 => None,
            1 => constraints.pop(),
            _ => Some(TripleExpr::each_of(constraints)),
        };
        let mut body = Shape::new(None, None, expression);
        for a in &shape.annotations {
            body.add_annotation(annotation(a));
        }
        schema.add_shape_decl(&ShapeDecl::new(
            ShapeExprLabel::iri(iri(&shape.iri)),
            ShapeExpr::shape(body),
            false,
        ));
    }
    serde_json::to_string_pretty(&schema).expect("a `shex_ast::Schema` serialises")
}

fn iri(iri: &str) -> IriS {
    IriS::new_unchecked(iri)
}

fn iri_ref(i: &str) -> IriRef {
    IriRef::iri(iri(i))
}

fn constraint(p: &PropertyConstraint) -> TripleExpr {
    let (min, max) = cardinality(p.occurs);
    TripleExpr::triple_constraint(None, None, iri_ref(&p.predicate), value_expr(p), min, max)
        .with_annotations(
            (!p.annotations.is_empty()).then(|| p.annotations.iter().map(annotation).collect()),
        )
}

/// The value a property's object must be. An edge is a reference to each
/// destination shape, `OR`ed when there are several; otherwise the term: a
/// language-tagged string with ranges is the language value set the decoder
/// reads them from (stems, so `en` keeps admitting `en-GB`), a datatype is that
/// datatype, `IRI` an opaque IRI, `LITERAL` a literal of none, and no term at
/// all is no value expression.
fn value_expr(p: &PropertyConstraint) -> Option<ShapeExpr> {
    let reference = |t: &String| ShapeExpr::shape_ref(ShapeExprLabel::iri(iri(t)));
    match p.targets.as_slice() {
        [] => {}
        [one] => return Some(reference(one)),
        many => return Some(ShapeExpr::or(many.iter().map(reference).collect())),
    }
    let nc = match p.term.as_ref()? {
        Term::Iri => NodeConstraint::new().with_node_kind(NodeKind::Iri),
        Term::Literal(None) => NodeConstraint::new().with_node_kind(NodeKind::Literal),
        Term::Literal(Some(dt)) if dt.as_str() == RDF_LANG_STRING && !p.languages.is_empty() => {
            NodeConstraint::new().with_values(p.languages.iter().map(|l| stem(l)).collect())
        }
        Term::Literal(Some(dt)) => NodeConstraint::new().with_datatype(iri_ref(dt.as_str())),
    };
    Some(ShapeExpr::node_constraint(nc))
}

/// A basic language range as a `ShEx` language stem: `*` is the wildcard.
fn stem(range: &str) -> ValueSetValue {
    let stem = if range == "*" {
        LangOrWildcard::Wildcard
    } else {
        // A range the decoder read was a tag `Lang` took; one that is not
        // falls back to the wildcard rather than to a stem nobody matches.
        Lang::new(range).map_or(LangOrWildcard::Wildcard, LangOrWildcard::Lang)
    };
    ValueSetValue::LanguageStem { stem }
}

/// [`super::occurs_from_shex`] read backwards: exactly one writes nothing, and
/// unbounded is `-1`.
fn cardinality(occurs: Occurs) -> (Option<i32>, Option<i32>) {
    let to_i32 = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    match (occurs.min, occurs.max) {
        (1, Some(1)) => (None, None),
        (min, None) => (Some(to_i32(min)), Some(-1)),
        (min, Some(max)) => (Some(to_i32(min)), Some(to_i32(max))),
    }
}

fn annotation(a: &Annotation) -> shex_ast::Annotation {
    let object = match &a.object {
        AnnotationObject::Iri(i) => ObjectValue::iri(iri(i)),
        AnnotationObject::Literal(lit) => match (&lit.language, &lit.datatype) {
            (Some(tag), _) => ObjectValue::Literal(ConcreteLiteral::StringLiteral {
                lexical_form: lit.value.clone(),
                lang: Lang::new(tag.as_str()).ok(),
                direction: None,
            }),
            (None, Some(dt)) => ObjectValue::datatype_literal(&lit.value, &iri_ref(dt)),
            (None, None) => ObjectValue::str(&lit.value),
        },
    };
    shex_ast::Annotation::new(iri_ref(&a.predicate), object)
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
        let text = encode(&shapes);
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
            let text = encode(&shapes);
            let read = crate::shex::ShExDescriptor::from_shex_source(&text)
                .expect("parses")
                .to_output_shapes();
            let p = &read.shapes().next().expect("one shape").properties[0];
            assert_eq!(p.languages, ranges, "{text}");
            assert_eq!(p.term, Some(Term::Literal(Some(Xsd::new(RDF_LANG_STRING)))));
        }
    }
}
