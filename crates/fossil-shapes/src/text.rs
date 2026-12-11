//! The terms the `ShExC` encoder writes, in the syntax `ShExC` and Turtle share: a
//! prefixed name or a whole `IRIREF`, and a quoted string with its `ECHAR`
//! escapes. `ShEx` 2.1 §6.3 took both productions from Turtle 1.1 §6.4, and
//! Turtle reads the SPARQL-style `PREFIX` line `ShExC` writes, so one
//! spelling serves the two documents.

// `pub(crate)` and not `pub`: `unreachable_pub` refuses a bare `pub` in this
// private module, and `redundant_pub_crate` the other, as in `fossil-syntax`'s
// parser modules.
#![allow(clippy::redundant_pub_crate)]

use std::fmt::Write as _;

use fossil_graph_schema::AnnotationObject;

/// A prefix the document declares: its alias and its namespace.
pub(crate) type Prefix = (&'static str, &'static str);

pub(crate) const RDF: Prefix = ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#");
pub(crate) const RDFS: Prefix = ("rdfs", "http://www.w3.org/2000/01/rdf-schema#");
pub(crate) const XSD: Prefix = ("xsd", "http://www.w3.org/2001/XMLSchema#");

/// One `PREFIX` line per prefix, in the order given.
pub(crate) fn prologue(prefixes: &[Prefix]) -> String {
    let mut out = String::new();
    for (alias, ns) in prefixes {
        let _ = writeln!(out, "PREFIX {alias}: <{ns}>");
    }
    out
}

/// An IRI under one of `prefixes` when the rest is a plain name, else whole.
pub(crate) fn iri(iri: &str, prefixes: &[Prefix]) -> String {
    prefixes
        .iter()
        .find_map(|(alias, ns)| {
            let local = iri.strip_prefix(ns)?;
            let plain = !local.is_empty()
                && local.chars().next().is_some_and(char::is_alphabetic)
                && local.chars().all(|c| c.is_alphanumeric() || c == '_');
            plain.then(|| format!("{alias}:{local}"))
        })
        .unwrap_or_else(|| format!("<{}>", escape_iri(iri)))
}

/// `UCHAR`-escape what `IRIREF` forbids: a control, a space, a backslash, and
/// each of `<`, `>`, `"`, `{`, `}`, `|`, `^` and the backtick.
fn escape_iri(iri: &str) -> String {
    iri.chars()
        .map(|c| {
            if c <= ' ' || "<>\"{}|^`\\".contains(c) {
                format!("\\u{:04X}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// An annotation's object: an IRI, or a literal with its tag or datatype.
pub(crate) fn object(object: &AnnotationObject, prefixes: &[Prefix]) -> String {
    match object {
        AnnotationObject::Iri(i) => iri(i, prefixes),
        AnnotationObject::Literal(lit) => {
            let quoted = string(&lit.value);
            match (&lit.language, &lit.datatype) {
                (Some(tag), _) => format!("{quoted}@{tag}"),
                (None, Some(dt)) => format!("{quoted}^^{}", iri(dt, prefixes)),
                (None, None) => quoted,
            }
        }
    }
}

/// `s` as `STRING_LITERAL_QUOTE`, `ECHAR`-escaped.
pub(crate) fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
