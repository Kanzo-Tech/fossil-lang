//! **What a stage of a source pipeline is told when it does not lower.**
//!
//! Every verb the catalogue declares has a lowering, so a stage that does not
//! lower has a name the catalogue does not have, or arguments its row refuses.
//! This file owns those refusals; `source_pipeline_row.rs` owns the row
//! algebra of the verbs that do lower.
//!
//! # What this file does NOT prove
//!
//! - **That a new `PlanOp` is lowered.** That is the compiler's: the `match`
//!   in `lower_source_stage` is exhaustive and has no wildcard, so a new
//!   variant fails to build.

use fossil_base::test_support::{db_with_document, register_inferred};
use fossil_base::{FossilDb, SourceFile};
use fossil_graph_schema::Primitive;
use fossil_hir::lower::lower_to_hir;

const DOCUMENT: &str = "\
shape http://example.org/Persona
prop http://example.org/name - 1 1
";

const COLUMNS: &[(&str, Primitive)] = &[("id", Primitive::Int), ("persona_id", Primitive::Int)];

/// A program whose only interesting line is the pipeline under test.
///
/// Naming a shape document is mandatory and the identity is a required
/// assignment on the body's first line, so neither is optional scaffolding —
/// a program missing either never reaches the lowering of a pipeline at all.
fn program(pipe: &str) -> String {
    format!(
        "type {{ Persona }} := io.shex(\"v.shex\")\n\
         Persona(id: Text) := \"https://example.org/v/{{id}}\"\n\
         pedidos := io.csv(\"o.csv\")\n\
         personas := io.csv(\"p.csv\")\n\
         {pipe}\n\
         Venta : Persona(pedidos.id) from derived\n    \
         name = pedidos.id\n"
    )
}

fn diagnostics(pipe: &str) -> Vec<String> {
    let (mut db, file): (FossilDb, SourceFile) =
        db_with_document(&program(pipe), "v.shex", DOCUMENT);
    register_inferred(&mut db, "o.csv", COLUMNS);
    register_inferred(&mut db, "p.csv", COLUMNS);
    // The lowering's own, then the parse's it reads.
    lower_to_hir(&db, file)
        .diagnostics(&db)
        .iter()
        .chain(fossil_syntax::parse(&db, file).diagnostics(&db))
        .map(|d| {
            d.help.as_ref().map_or_else(
                || d.message(),
                |help| format!("{}\nhelp: {help}", d.message()),
            )
        })
        .collect()
}

/// The message names one message and only one, so a test that greps a list of
/// twenty cannot pass by accident.
fn one_about(pipe: &str, needle: &str) -> String {
    let all = diagnostics(pipe);
    let hits: Vec<&String> = all.iter().filter(|m| m.contains(needle)).collect();
    assert_eq!(
        hits.len(),
        1,
        "expected exactly one diagnostic containing {needle:?}, got {}:\n{all:#?}",
        hits.len()
    );
    hits[0].clone()
}

#[test]
fn a_name_the_catalogue_does_not_have_is_a_different_answer() {
    let m = one_about(
        "derived := pedidos.slugify(pedidos.id)",
        "is not a relation verb",
    );
    assert!(
        m.contains("`slugify` is not a relation verb"),
        "an uncatalogued name is refused by name: {m}"
    );
    // And it is told what there IS, from the table — the names, not a count.
    assert!(
        m.contains("the catalogue has `join`, `where`"),
        "the catalogue's own list is what a reader needs here: {m}"
    );
}

#[test]
fn a_verb_the_catalogue_dropped_is_not_a_relation_verb() {
    // `sort` was never catalogued, and `select`, `distinct`, `union` and
    // `group_by` left the core; each is refused like any other name the
    // catalogue does not have.
    for verb in ["sort", "select", "distinct", "union", "group_by"] {
        let m = one_about(
            &format!("derived := pedidos.{verb}(pedidos.id)"),
            "is not a relation verb",
        );
        assert!(
            m.contains(&format!("`{verb}` is not a relation verb")),
            "{m}"
        );
    }
}

#[test]
fn a_joins_condition_is_written_with_its_name() {
    // `ParamSpec::named` exists for this line. Without it the binder would fill
    // `on` from the second positional slot and this program would start
    // compiling — a widening of the language arrived at by accident.
    let m = one_about(
        "derived := pedidos.join(personas, pedidos.persona_id == personas.persona_id)",
        "needs `on =",
    );
    assert!(
        m.contains("`join` in `derived` needs `on = <predicate>`"),
        "the refusal names the parameter and its spelling: {m}"
    );
}

#[test]
fn the_example_in_a_message_names_the_binding_the_program_wrote() {
    // Rendered from the signature, not hardcoded: a fixed
    // `e.g. where(User.id == 1)` would name a `User` this program does not
    // have.
    let m = one_about("derived := pedidos.where()", "where");
    assert!(
        m.contains("pedidos."),
        "an example that names a binding the program does not have is noise: {m}"
    );
    assert!(
        !m.contains("User."),
        "`User` is the hardcoded example, and no program here declares one: {m}"
    );
}
