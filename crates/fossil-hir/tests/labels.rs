//! **Language-tagged strings** — what the checker owes, one titled test per
//! claim.
//!
//! # What it does NOT prove
//!
//! - **That the query writes the language.** That is the conformance
//!   program `crates/fossil-sql/tests/programs/labels`, whose query `fossil-sql`'s
//!   `tests/programs.rs` runs on `DuckDB`.
//! - **That a shape document's annotations are read.** `fossil_shapes::shex`'s and
//!   `fossil_shapes::shacl`'s own tests hold the two decoders.

use fossil_base::test_support::{db_with_document, register_inferred};
use fossil_base::{FossilDb, SourceFile};
use fossil_graph_schema::{Primitive, Problem};
use fossil_hir::def_map::def_map;
use fossil_hir::lower::lower_to_hir;
use fossil_hir::typecheck_mapping;

const COLUMNS: &[(&str, Primitive)] = &[
    ("id", Primitive::Int),
    ("name", Primitive::Text),
    ("lang", Primitive::Text),
];

/// A laureate's shape: a multilingual name and an optional alias.
const LAUREATE_SHEX: &str = "\
shape https://schema.org/Person
prop https://schema.org/name langString 0 *
prop https://schema.org/alternateName string 0 1
";

const LAUREATE: &str = "\
type { Person as Laureate } := io.shex(\"laureate.shex\")
Laureate(id: Int) := \"https://nobel.example/laureate/{{id}}\"
rows := io.csv(\"u.csv\", types = { lang: Lang })
";

fn open(src: &str) -> (FossilDb, SourceFile) {
    let (mut db, file) = db_with_document(src, "laureate.shex", LAUREATE_SHEX);
    register_inferred(&mut db, "u.csv", COLUMNS);
    (db, file)
}

fn problems(src: &str) -> Vec<Problem> {
    let (db, file) = open(src);
    let mut out: Vec<Problem> = fossil_syntax::parse(&db, file)
        .diagnostics(&db)
        .iter()
        .map(|d| d.problem.clone())
        .collect();
    out.extend(
        lower_to_hir(&db, file)
            .diagnostics(&db)
            .iter()
            .map(|d| d.problem.clone()),
    );
    for m in def_map(&db, file).mappings(&db) {
        out.extend(
            fossil_hir::body::body(&db, *m)
                .diagnostics(&db)
                .iter()
                .map(|d| d.problem.clone()),
        );
        out.extend(
            typecheck_mapping(&db, *m)
                .diagnostics(&db)
                .iter()
                .map(|d| d.problem.clone()),
        );
    }
    out
}

fn mapping(value: &str) -> String {
    format!(
        "{LAUREATE}
Laureates : Laureate(rows.id) from rows
    name     = {value}
"
    )
}

/// A `LangText` property takes `e @ t`, the tag a column its source declares a
/// `Lang` — `rml:languageMap` — or a constant, `rr:language`, and the program
/// is clean.
#[test]
fn a_tag_is_a_column_or_a_constant() {
    assert_eq!(problems(&mapping("rows.name @ rows.lang")), []);
    assert_eq!(problems(&mapping("rows.name @ \"en\"")), []);
    assert_eq!(problems(&mapping("\"Marie Curie\" @ \"en\"")), []);
}

/// A `Text` where a `LangText` belongs is a property mismatch.
#[test]
fn a_string_is_not_a_lang_string() {
    let all = problems(&mapping("rows.name"));
    assert!(
        all.iter()
            .any(|p| matches!(p, Problem::PropertyMismatch { property, .. } if property == "name")),
        "{all:#?}"
    );
}

/// `type/expected-text` — the value of `@` is a `Text`, and `type/expected-lang`
/// — its tag is a `Lang`, which a `Text` column is not until its source says so.
#[test]
fn the_value_is_text_and_the_tag_is_lang() {
    let all = problems(&mapping("rows.id @ \"en\""));
    assert!(
        all.contains(&Problem::ExpectedText {
            operand: "the value before `@`".to_string(),
            actual: "Int".to_string(),
        }),
        "{all:#?}"
    );
    let all = problems(&mapping("rows.name @ rows.id"));
    assert!(
        all.contains(&Problem::ExpectedLang {
            actual: "Int".to_string(),
        }),
        "{all:#?}"
    );
    let all = problems(&mapping("rows.lang @ rows.name"));
    assert!(
        all.contains(&Problem::ExpectedLang {
            actual: "Text".to_string(),
        }),
        "{all:#?}"
    );
}

/// `syntax/invalid-language-tag` — a constant tag is held to BCP 47 at compile
/// time.
#[test]
fn an_ill_formed_constant_tag_is_refused() {
    let bad = |p: &Problem| matches!(p, Problem::InvalidLanguageTag { tag } if tag == "abcdefghi");
    assert_eq!(
        problems(&mapping("rows.name @ \"abcdefghi\""))
            .iter()
            .filter(|p| bad(p))
            .count(),
        1
    );
}
