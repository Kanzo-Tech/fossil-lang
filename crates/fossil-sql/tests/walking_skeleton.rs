//! **The walking skeleton**: the paper's example, `examples/quijote/`, whose
//! [`fossil_sql::compile`]d plan, read by [`fossil_sql::triples`] and run on a
//! native `DuckDB`, answers the two
//! characters and their two mounts — asserted by CONTENT, every triple.
//!
//! It is the program `cargo run -p fossil-sql --example quijote` prints, opened
//! at its path so the three CSV sources and `quijote.shex` resolve beside it.
//! The rows are the query's own, read off `DuckDB` and never through a type of
//! fossil's.
//!
//! Content and not existence: any regression that silently changes the
//! produced triples — a lost language tag, a join that drops a name, an absent
//! `age` rendered as a triple, a reference that stops being an IRI — is caught
//! here. A refactor that breaks it for more than three days is reverted and
//! broken into smaller steps (`CLAUDE.md`, "Hard Rules").
//!
//! **The shape document is not optional and its absence is silent.** A
//! property key is the last segment of a predicate IRI the shape declares, so a
//! query that never registered `quijote.shex` answers subjects with no
//! properties and no error — the full listing below is what would catch it.

use std::path::Path;

mod support;

const EX: &str = "http://ex.org/";
const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
const STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

#[test]
fn walking_skeleton_answers_the_paper_example_by_content() {
    let quijote = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/quijote/quijote.fossil");
    let triples = support::triples(&quijote).expect("quijote.fossil runs");

    let mut got: Vec<String> = triples
        .iter()
        .map(|t| {
            let s = t.s.strip_prefix(EX).unwrap_or(&t.s);
            let p = if t.p == TYPE {
                "a"
            } else {
                t.p.strip_prefix(EX).unwrap_or(&t.p)
            };
            let o = match (&t.lang, &t.datatype) {
                (Some(lang), _) => format!("{:?}@{lang}", t.o),
                (None, Some(dt)) if dt == INTEGER => format!("{:?}^^integer", t.o),
                (None, Some(dt)) if dt == STRING => format!("{:?}^^string", t.o),
                (None, Some(dt)) => format!("{:?}^^<{dt}>", t.o),
                (None, None) => t.o.strip_prefix(EX).unwrap_or(&t.o).to_owned(),
            };
            format!("{} {s} {p} {o}", t.ty)
        })
        .collect();
    got.sort();

    // A subject's type is its shape, in the `type` column, and not a class:
    // `quijote.shex` declares no `rdf:type`, so no triple has it.
    assert_eq!(
        got,
        [
            r#"Character quijote age "50"^^integer"#,
            r#"Character quijote name "Don Quijote"@es"#,
            r#"Character quijote name "Don Quixote"@en"#,
            "Character quijote rides rocinante",
            r#"Character sancho name "Sancho Panza"@en"#,
            r#"Character sancho name "Sancho Panza"@es"#,
            "Character sancho rides rucio",
            r#"Mount rocinante name "Rocinante"@es"#,
            r#"Mount rocinante species "horse"^^string"#,
            r#"Mount rucio name "Rucio"@es"#,
            r#"Mount rucio species "donkey"^^string"#,
        ],
        "the paper's example, triple by triple: Sancho has no `age`, every name keeps its tag",
    );
}
