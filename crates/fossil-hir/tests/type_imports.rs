//! **Types imported by name** — what the checker owes an import, one titled
//! test per refusal. A program's types are the shapes of the documents it
//! imports; there is no other way to have one.
//!
//! # What it does NOT prove
//!
//! - **That the decoder of a real `ShEx` document names its shapes as the line
//!   decoder here does.** Both write the shape's full IRI and the import reads
//!   its last segment; `fossil_shapes::shex`'s own tests hold the IRIs it writes.

use fossil_base::test_support::{db_with_document, register_inferred};
use fossil_base::{Diagnostic, FossilDb, SourceFile};
use fossil_graph_schema::{Primitive, Problem};
use fossil_hir::def_map::def_map;
use fossil_hir::lower::lower_to_hir;
use fossil_hir::typecheck_mapping;

/// The document every import below reads: a `Place` and a `Tag`, plus a second
/// `Tag` in another vocabulary, so a local name can be shared.
const PLACES: &str = "\
shape https://geo.example/Place
prop https://geo.example/name string 1 1
shape https://geo.example/Tag
shape https://other.example/Tag
";

const COLUMNS: &[(&str, Primitive)] = &[
    ("id", Primitive::Int),
    ("name", Primitive::Text),
    ("nick", Primitive::Text),
    ("city", Primitive::Int),
];

fn open(src: &str) -> (FossilDb, SourceFile) {
    let (mut db, file) = db_with_document(src, "places.shex", PLACES);
    register_inferred(&mut db, "u.csv", COLUMNS);
    (db, file)
}

/// Every diagnostic the program produces: the parse's, the file's, and each
/// mapping's body and check.
fn diagnostics(src: &str) -> Vec<Diagnostic> {
    let (db, file) = open(src);
    let mut out: Vec<Diagnostic> = fossil_syntax::parse(&db, file).diagnostics(&db).clone();
    out.extend(lower_to_hir(&db, file).diagnostics(&db).iter().cloned());
    for m in def_map(&db, file).mappings(&db) {
        out.extend(
            fossil_hir::body::body(&db, *m)
                .diagnostics(&db)
                .iter()
                .cloned(),
        );
        out.extend(typecheck_mapping(&db, *m).diagnostics(&db).iter().cloned());
    }
    out
}

/// The problems, for a test that asserts on the code and its data.
fn problems(src: &str) -> Vec<Problem> {
    diagnostics(src).into_iter().map(|d| d.problem).collect()
}

/// Exactly one problem matching `want`, so a test cannot pass by finding it in
/// a list of twenty.
fn the_one(src: &str, want: impl Fn(&Problem) -> bool) -> Problem {
    let all = problems(src);
    let hits: Vec<&Problem> = all.iter().filter(|p| want(p)).collect();
    assert_eq!(
        hits.len(),
        1,
        "expected exactly one, got {}:\n{all:#?}",
        hits.len()
    );
    hits[0].clone()
}

/// `shape/not-in-document` — an import names a local name the document does
/// not declare, and the refusal lists the ones it does.
#[test]
fn an_import_the_document_does_not_declare_is_refused_listing_the_ones_it_does() {
    let p = the_one(
        "type { Town } := io.shex(\"places.shex\")\n\
         Town(city: Text) := \"https://geo.example/place/{city}\"\n\
         rows := io.csv(\"u.csv\")\n\
         Towns : Town(rows.city) from rows\n    \
",
        |p| matches!(p, Problem::NotInDocument { .. }),
    );
    assert_eq!(
        p,
        Problem::NotInDocument {
            name: "Town".into(),
            document: "places.shex".into(),
            declared: vec!["Place".into(), "Tag".into()],
        }
    );
}

/// `shape/ambiguous-import` — two shapes of the document share the imported
/// local name, and the refusal names both IRIs.
#[test]
fn two_shapes_sharing_an_imported_local_name_are_refused_naming_both() {
    let p = the_one(
        "type { Tag } := io.shex(\"places.shex\")\n\
         Tag(id: Text) := \"https://geo.example/tag/{id}\"\n\
         rows := io.csv(\"u.csv\")\n\
         Tags : Tag(rows.id) from rows\n    \
",
        |p| matches!(p, Problem::AmbiguousImport { .. }),
    );
    assert_eq!(
        p,
        Problem::AmbiguousImport {
            name: "Tag".into(),
            document: "places.shex".into(),
            first: "https://geo.example/Tag".into(),
            second: "https://other.example/Tag".into(),
        }
    );
}

/// `name/duplicate-type` — one name imported twice is refused at the second,
/// whether the two members are in one import or in two.
#[test]
fn a_type_name_imported_twice_is_refused() {
    let p = the_one(
        "type { Place } := io.shex(\"places.shex\")\n\
         type { Place } := io.shex(\"places.shex\")\n",
        |p| matches!(p, Problem::DuplicateType { .. }),
    );
    assert_eq!(
        p,
        Problem::DuplicateType {
            name: "Place".into()
        }
    );
    the_one(
        "type { Place, Tag as Place } := io.shex(\"places.shex\")\n",
        |p| matches!(p, Problem::DuplicateType { .. }),
    );
}
