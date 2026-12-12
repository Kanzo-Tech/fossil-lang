//! **A blank node is the value of its key.** A constructor whose template is
//! `"_:{…}"` writes a blank node, as Turtle and N-Triples spell one, keyed by the rest of the
//! template: one key is one node, a subject and an edge's object alike, and
//! the rows say it with a `_:` label no IRI can be mistaken for.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

mod support;

#[test]
fn a_blank_node_is_one_node_per_key_and_edges_reach_it() {
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/blank/blank.fossil");
    let triples = support::triples(&program).expect("blank.fossil runs");

    // The places are blank nodes, one per city: three rows, two keys.
    let places: BTreeMap<&str, &str> = triples
        .iter()
        .filter(|t| t.ty == "Place")
        .map(|t| (t.o.as_str(), t.s.as_str()))
        .collect();
    assert_eq!(places.len(), 2, "{places:?}");
    assert!(
        places.values().all(|s| s.starts_with("_:")),
        "a place is a blank node: {places:?}"
    );
    assert_ne!(places["Madrid"], places["Lyon"]);

    // Each person's home is the blank node of their city, by the same key.
    let homes: BTreeMap<&str, &str> = triples
        .iter()
        .filter(|t| t.p == "http://ex.org/home")
        .map(|t| (t.s.as_str(), t.o.as_str()))
        .collect();
    assert_eq!(homes["http://ex.org/p/1"], places["Madrid"]);
    assert_eq!(homes["http://ex.org/p/2"], places["Lyon"]);
    assert_eq!(homes["http://ex.org/p/3"], places["Madrid"]);

    // The people are IRIs: a subject that does not start `_:` is one.
    let people: BTreeSet<&str> = triples
        .iter()
        .filter(|t| t.ty == "Person")
        .map(|t| t.s.as_str())
        .collect();
    assert!(
        people.iter().all(|s| s.starts_with("http://")),
        "{people:?}"
    );
}
