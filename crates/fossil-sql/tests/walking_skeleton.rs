//! **The walking skeleton**: `examples/hello.fossil`'s [`fossil_sql::artefact`]
//! query, run on a native `DuckDB`, answers five `Person` subjects — asserted by
//! CONTENT.
//!
//! The program is opened where a reader of the file would open it: at its path
//! in `examples/`, so `users.csv` and `hello.shex` resolve beside it. The rows
//! are the query's own, read off `DuckDB` and never through a type of fossil's.
//!
//! Content and not existence: any regression that silently changes the
//! produced triples — wrong template substitution, a dropped property, an
//! off-by-one row drop — is caught here. A refactor that breaks it for more
//! than three days is reverted and broken into smaller steps (`CLAUDE.md`,
//! "Hard Rules").
//!
//! **The shape document is not optional and its absence is silent.** A
//! property key is the last segment of a predicate IRI the shape declares, so a
//! query that never registered `hello.shex` answers five `Person`s with no
//! `name` and no error — the name assertions below are what would catch it.

use std::path::Path;

mod support;

#[test]
fn walking_skeleton_answers_5_person_subjects_with_expected_content() {
    let hello = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/hello.fossil");
    let triples = support::triples(&hello).expect("hello.fossil runs");

    // One vertex type, `Person` — the local name of the shape's IRI, never the
    // mapping's own name.
    let mut subjects: Vec<&str> = triples
        .iter()
        .map(|t| {
            assert_eq!(t.ty, "Person", "{t:?}");
            t.s.as_str()
        })
        .collect();
    subjects.dedup();
    assert_eq!(
        subjects,
        [
            "https://example.org/user/1",
            "https://example.org/user/2",
            "https://example.org/user/3",
            "https://example.org/user/4",
            "https://example.org/user/5",
        ],
        "the subjects are the five expanded user IRIs, in order",
    );

    // A subject's type is its shape, in the `type` column, and not a class:
    // `hello.shex` declares no `rdf:type`, so no triple has it. Every subject
    // is named from users.csv.
    assert!(
        triples
            .iter()
            .all(|t| t.p != "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"),
        "no `rdf:type` the shape does not declare"
    );
    let names: Vec<(&str, &str, Option<&str>)> = triples
        .iter()
        .filter(|t| t.p.ends_with("name"))
        .map(|t| (t.s.as_str(), t.o.as_str(), t.datatype.as_deref()))
        .collect();
    let string = Some("http://www.w3.org/2001/XMLSchema#string");
    assert_eq!(
        names,
        [
            ("https://example.org/user/1", "Alice", string),
            ("https://example.org/user/2", "Bob", string),
            ("https://example.org/user/3", "Carol", string),
            ("https://example.org/user/4", "Dave", string),
            ("https://example.org/user/5", "Eve", string),
        ],
        "`name` carries the five names from users.csv",
    );
}
