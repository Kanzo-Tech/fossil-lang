//! **Each typing rule of the core, accepted and refused.** One test per rule
//! of the paper's *Typing* section, in its order: a program the rule types,
//! which compiles and writes its graph, and one it does not, which is refused
//! before anything runs, naming why. Every program is the same frame — the
//! shapes `rules/rules.shex`, the sources `rules/people.csv` and
//! `rules/pets.csv`, and a `Pets` mapping — plus the mapping under test.
//!
//! # What it does NOT prove
//!
//! - **What reading checks.** A requirement the types put on the sources
//!   (`R`: an empty cell, a dependency, an inclusion) is refused on reading,
//!   and that is `tests/counts.rs`.
//! - **That the graph conforms.** That is the Theorem, sampled by
//!   `tests/theorem.rs`.
//! - **Agree and the bounds.** Two mappings writing one single-valued field
//!   is `programs/written-twice`; a bound other than 0, 1 or none is
//!   `tests/counts.rs`.

use std::path::Path;

mod support;

/// The frame every case shares. `@TYPES@` stands for the named argument the people
/// source is read with, empty or `, types = { … }`.
const FRAME: &str = "\
type { Person, Pet } := io.shex(\"rules.shex\")

Person(id: Int) := \"http://ex.org/p/{id}\"
Pet(id: Text)   := \"http://ex.org/pet/{id}\"

Row   := io.csv(\"people.csv\"@TYPES@)
Beast := io.csv(\"pets.csv\")

Pets : Pet(Beast.id) from Beast
    species = Beast.species
";

fn run(types: &str, mappings: &str) -> Result<Vec<support::Triple>, String> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/rules");
    let read = |f: &str| std::fs::read_to_string(here.join(f)).expect(f);
    let program = format!("{}\n{mappings}", FRAME.replace("@TYPES@", types));
    let dir = support::write_dir(&[
        ("rules.fossil", &program),
        ("rules.shex", &read("rules.shex")),
        ("people.csv", &read("people.csv")),
        ("pets.csv", &read("pets.csv")),
    ]);
    support::triples(&dir.path().join("rules.fossil"))
}

/// The program types, and its graph is written.
#[track_caller]
fn accepts(types: &str, mappings: &str) -> Vec<support::Triple> {
    run(types, mappings).unwrap_or_else(|e| panic!("refused: {e}\n\n{mappings}"))
}

/// The program is refused by its types, with `why` in the reason.
#[track_caller]
fn refuses(types: &str, mappings: &str, why: &str) {
    match run(types, mappings) {
        Ok(_) => panic!("written, and it should be refused\n\n{mappings}"),
        Err(e) => assert!(
            e.starts_with("compile:") && e.contains(why),
            "refused, but not by its types for `{why}`: {e}\n\n{mappings}"
        ),
    }
}

/// The objects of `p` in the graph, sorted.
fn objects(triples: &[support::Triple], p: &str) -> Vec<String> {
    let mut os: Vec<String> = triples
        .iter()
        .filter(|t| t.p == format!("http://ex.org/{p}"))
        .map(|t| t.o.clone())
        .collect();
    os.sort();
    os
}

// Expressions.

#[test]
fn a_column_has_its_type_in_the_row() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name\n",
    );
    assert_eq!(objects(&g, "name"), ["Ana", "Bo", "Cy"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.surname\n",
        "is not a field of `Row`",
    );
}

#[test]
fn a_literal_has_its_type_and_none_is_an_option() {
    let g = accepts("", "People : Person(Row.id) from Row\n    name = \"x\"\n");
    assert_eq!(objects(&g, "name"), ["x", "x", "x"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = none\n",
        "`name` expects a value, and this is None",
    );
}

#[test]
fn a_function_of_an_option_is_an_option() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name.upper()\n    age = Row.age + 1\n",
    );
    assert_eq!(objects(&g, "name"), ["ANA", "BO", "CY"]);
    assert_eq!(objects(&g, "age"), ["31", "42"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.nick.upper()\n",
        "`name` expects a value, and this is None",
    );
}

#[test]
fn a_division_is_an_option() {
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = \"{Row.score / 2}\"\n",
        "`name` expects a value, and this is None",
    );
}

#[test]
fn a_conditional_is_total_when_both_branches_are() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row\n    name = Row.nick != none ? Row.name : \"anon\"\n",
    );
    assert_eq!(objects(&g, "name"), ["Ana", "Cy", "anon"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.age > 35 ? Row.nick : \"young\"\n",
        "`name` expects a value, and this is None",
    );
}

#[test]
fn an_interpolation_of_an_option_is_an_option() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row\n    name = \"n{Row.id}\"\n",
    );
    assert_eq!(objects(&g, "name"), ["n1", "n2", "n3"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = \"n{Row.nick}\"\n",
        "`name` expects a value, and this is None",
    );
}

// Relations.

#[test]
fn a_selection_refines_the_columns_it_tests() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row.where(Row.nick != none)\n    name = Row.nick\n",
    );
    assert_eq!(objects(&g, "name"), ["an", "cy"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.nick\n",
        "`name` expects a value, and this is None",
    );
}

#[test]
fn a_join_refines_the_columns_it_equates() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row.join(Beast, on = Row.mount == Beast.id)\n    name = Row.mount\n",
    );
    assert_eq!(objects(&g, "name"), ["r", "x"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.mount\n",
        "`name` expects a value, and this is None",
    );
}

// Values.

#[test]
fn a_value_is_written_at_the_datatype_its_primitive_leads_to() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name\n    age = Row.age\n",
    );
    assert_eq!(objects(&g, "age"), ["30", "41"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name\n    age = Row.name\n",
        "`age` expects Int, and this is Text",
    );
}

#[test]
fn a_tag_is_a_lang_and_the_value_text() {
    let g = accepts(
        ", types = { tag: Lang }",
        "People : Person(Row.id) from Row\n    name = Row.name\n    label = Row.name @ Row.tag\n",
    );
    assert_eq!(objects(&g, "label"), ["Ana", "Bo", "Cy"]);
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name\n    label = Row.name @ Row.tag\n",
        "the tag after `@` must be Lang, and it is Text",
    );
    refuses(
        ", types = { tag: Lang }",
        "People : Person(Row.id) from Row\n    name = Row.name\n    label = Row.age @ Row.tag\n",
        "the value before `@` must be Text, and it is Int",
    );
}

#[test]
fn a_reference_applies_a_constructor_to_columns_of_its_parameters() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name\n    pet = Pet(Row.mount)\n",
    );
    assert_eq!(
        objects(&g, "pet"),
        ["http://ex.org/pet/r", "http://ex.org/pet/x"]
    );
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name\n    knows = Person(Row.name)\n",
        "argument 1 of `Person` expects Int, and this is Text",
    );
}

// Mappings.

#[test]
fn an_identity_is_total() {
    refuses(
        "",
        "People : Person(Row.age) from Row\n    name = Row.name\n",
        "`@subject` expects a value, and this is None",
    );
}

#[test]
fn min_a_required_field_is_total() {
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.nick\n",
        "`name` expects a value, and this is None",
    );
}

#[test]
fn max_a_single_value_read_through_a_join_is_carried_by_an_equality() {
    // `Row.id → Row.mount` and `Beast.id → Beast.species` are required, and
    // these sources hold them. A join on anything but equalities is refused
    // at the join, so Max never finds a source the identity does not reach.
    let g = accepts(
        "",
        "People : Person(Row.id) from Row.join(Beast, on = Row.mount == Beast.id)\n    name = Row.name\n    kind = Beast.species\n",
    );
    assert_eq!(objects(&g, "kind"), ["donkey", "horse"]);
    refuses(
        "",
        "People : Person(Row.id) from Row.join(Beast, on = Row.score > 0)\n    name = Row.name\n    kind = Beast.species\n",
        "is not one",
    );
}

#[test]
fn edge_a_reference_names_a_vertex_some_mapping_writes_from_its_source() {
    let g = accepts(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name\n    knows = Person(Row.id)\n",
    );
    assert_eq!(objects(&g, "knows").len(), 3);
    refuses(
        "",
        "People : Person(Row.id) from Row.where(Row.score > 1)\n    name = Row.name\n    knows = Person(Row.id)\n",
        "no mapping writes `Person` from a source alone",
    );
}

// Programs.

#[test]
fn every_mapping_of_a_type_writes_its_required_fields() {
    refuses(
        "",
        "People : Person(Row.id) from Row\n    name = Row.name\n\nAged : Person(Row.id) from Row\n    age = Row.age\n",
        "`Aged` never writes `name`, and Person requires it",
    );
}
