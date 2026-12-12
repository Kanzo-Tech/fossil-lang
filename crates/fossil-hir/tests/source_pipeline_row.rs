//! The row algebra of a source pipeline: what `where` and `join` do to the
//! type of a row, and to the NAMES it is addressed by.
//!
//! Only this crate can test it, because it needs a real descriptor behind the
//! base binding — a pipeline over a source that declares no columns has no row
//! to transform, and the interesting refusals (a column no side has, a binding
//! the pipeline never drew on) are exactly the ones an untyped source cannot
//! raise.
//!
//! A join keeps its two sides as two entries, each under its own binding, so a
//! joined row holds a shared column name TWICE — once per side — and a body
//! names the one it means with a QUALIFIED column.
//!
//! A join's condition is typed like every other expression: `typecheck_stage`
//! synthesises it against the joined scope, so an equality between an
//! `Integer` key and a `String` one is `type/incomparable`, the same refusal
//! `where` gives it — see `a_join_on_keys_of_types_that_do_not_compare_is_refused`.

use fossil_base::test_support::{db_with_document, register_inferred};
use fossil_base::{Diagnostic, FossilDb, SourceFile};
use fossil_graph_schema::Primitive;
use fossil_hir::body::body;
use fossil_hir::check::typecheck_mapping;
use fossil_hir::def_map::def_map;
use fossil_hir::lower::lower_to_hir;
use fossil_hir::ty::TyKind;

/// One shape, one un-narrowed predicate. The mapping below writes `name`, and
/// what it is checked against is not what this file is about — a narrowed
/// datatype here would make every row assertion depend on the body typing.
const DOCUMENT: &str = "\
shape http://example.org/Persona
prop http://example.org/name - 1 1
";

/// `pedidos` and `personas`, joinable on `persona_id` and sharing nothing else.
fn two_sources() -> Vec<(&'static str, &'static [(&'static str, Primitive)])> {
    vec![
        (
            "o.csv",
            &[
                ("id", Primitive::Int),
                ("persona_id", Primitive::Int),
                ("total", Primitive::Int),
            ],
        ),
        (
            "p.csv",
            &[("persona_id", Primitive::Int), ("nombre", Primitive::Text)],
        ),
    ]
}

/// The whole program: the shape binding, the two sources, the pipeline under
/// test, and a mapping that reads it through `row.column`.
///
/// The identity is a required assignment on the body's first line, and naming a
/// shape document is mandatory — a program missing either does not reach the
/// row algebra at all, so neither is optional scaffolding here.
///
fn program(pipe: &str, row: &str, column: &str) -> String {
    format!(
        "type {{ Persona }} := io.shex(\"v.shex\")\n\
         Persona(id: Int) := \"https://example.org/v/{{id}}\"\n\
         pedidos := io.csv(\"o.csv\")\n\
         personas := io.csv(\"p.csv\")\n\
         {pipe}\n\
         Venta : Persona({row}.id) from ventas\n    \
         name = {row}.{column}\n"
    )
}

fn db_reading(
    pipe: &str,
    row: &str,
    column: &str,
    descriptors: Vec<(&'static str, &'static [(&'static str, Primitive)])>,
) -> (FossilDb, SourceFile) {
    let (mut db, file) = db_with_document(&program(pipe, row, column), "v.shex", DOCUMENT);
    for (uri, columns) in descriptors {
        register_inferred(&mut db, uri, columns);
    }
    (db, file)
}

fn db_with(
    pipe: &str,
    descriptors: Vec<(&'static str, &'static [(&'static str, Primitive)])>,
) -> (FossilDb, SourceFile) {
    db_reading(pipe, "pedidos", "id", descriptors)
}

/// Column names of the row the mapping sees, or the diagnostics that stopped it:
/// the check's, and those of the body, the lowering and the parse it reads — a
/// pipeline stage the lowering refused is why its row could not be built.
fn row_of(db: &FossilDb, file: SourceFile) -> Result<Vec<String>, Vec<String>> {
    let mappings = def_map(db, file).mappings(db).clone();
    let mapping = *mappings.first().expect("one mapping");
    let checked = typecheck_mapping(db, mapping);
    match checked.checked(db) {
        Ok(out) => {
            let Some(row) = out.source_row(db) else {
                return Ok(Vec::new());
            };
            let TyKind::Record(rec) = row.kind(db) else {
                panic!("a source row is a Record");
            };
            Ok(rec.fields(db).iter().map(|f| f.name.to_string()).collect())
        }
        Err(_) => Err(checked
            .diagnostics(db)
            .iter()
            .chain(body(db, mapping).diagnostics(db))
            .chain(lower_to_hir(db, file).diagnostics(db))
            .chain(fossil_syntax::parse(db, file).diagnostics(db))
            .map(Diagnostic::message)
            .collect()),
    }
}

/// `where` keeps the row, and `join` concatenates it with the key appearing
/// ONCE PER BINDING.
///
/// The `persona_id` twice is the assertion this test is here for. It is not a
/// duplicate the flattening failed to notice: the two sides are two entries of
/// the scope, `pedidos.persona_id` and `personas.persona_id` are two columns,
/// and flattening them into one list is what the mapping body never does. The
/// condition is an equality naming both sides, and a predicate relating two
/// columns does not merge them the way `USING (k)` would.
#[test]
fn the_verbs_compose_and_the_join_key_appears_once_per_binding() {
    let (db, file) = db_with(
        "ventas := pedidos.join(personas, on = pedidos.persona_id == personas.persona_id)\
         .where(pedidos.total >= 100)",
        two_sources(),
    );
    assert_eq!(
        row_of(&db, file).expect("types"),
        ["id", "persona_id", "total", "persona_id", "nombre"]
    );
}

/// A column the row does not have, read by `where`, is a compile error rather
/// than a filter that kept everything.
#[test]
fn a_column_the_row_does_not_have_is_an_error() {
    let (db, file) = db_with(
        "ventas := pedidos.where(pedidos.apellido >= 18)",
        two_sources(),
    );
    let errs = row_of(&db, file).expect_err("an unknown column in a predicate must refuse");
    assert!(errs.iter().any(|m| m.contains("apellido")), "got {errs:?}");
}

/// A `join` whose condition names a row the pipeline does not carry is refused,
/// and the message says which.
///
/// A shared column name means nothing, so what is left to get wrong is the
/// QUALIFIER: the question a condition must answer is not "does some side have
/// this column" but "does the row it names carry it".
#[test]
fn a_join_condition_naming_a_row_the_pipeline_lacks_is_an_error() {
    let (db, file) = db_with(
        "ventas := pedidos.join(personas, on = pedidos.persona_id == nadie.persona_id)",
        two_sources(),
    );
    let errs = row_of(&db, file).expect_err("an unknown row must refuse");
    assert!(
        errs.iter().any(|m| m.contains("nadie")),
        "the diagnostic must name the row that is not there, got {errs:?}"
    );
}

/// Two sources that share a column name JOIN, and both columns survive: the
/// qualified reference removes the ambiguity a collision rule would have
/// guarded, so there is no collision rule.
#[test]
fn two_sources_sharing_a_column_name_both_keep_it() {
    let (db, file) = db_with(
        "ventas := pedidos.join(personas, on = pedidos.persona_id == personas.persona_id)",
        vec![
            (
                "o.csv",
                &[
                    ("id", Primitive::Int),
                    ("persona_id", Primitive::Int),
                    ("nombre", Primitive::Text),
                ],
            ),
            (
                "p.csv",
                &[("persona_id", Primitive::Int), ("nombre", Primitive::Text)],
            ),
        ],
    );
    assert_eq!(
        row_of(&db, file).expect("two sources sharing a column name now join"),
        ["id", "persona_id", "nombre", "persona_id", "nombre"]
    );
}

/// The keys of a join are compared by the rule every `==` is: `Integer` and
/// `Float` compare, a number and a string do not. A join on `persona_id ==
/// nombre` would run and pair nothing — or, with an engine that casts, pair the
/// wrong rows — so it is refused where it is written.
#[test]
fn a_join_on_keys_of_types_that_do_not_compare_is_refused() {
    let (db, file) = db_with(
        "ventas := pedidos.join(personas, on = pedidos.persona_id == personas.nombre)",
        two_sources(),
    );
    let errs = row_of(&db, file).expect_err("an Int key against a Text one must refuse");
    assert!(
        errs.iter()
            .any(|m| m == "cannot compare Int with Text using `==`"),
        "got {errs:?}"
    );
}
