//! `FossilWorkspace.compile()`, the Rust half: the walking skeleton handed over
//! as its plan — a typed table a type — and its shape documents, through the workspace
//! an editor holds — its shape document registered and its source described, as
//! `FossilProgram` does before it asks.
//!
//! What the queries MEAN is `fossil-sql`'s, and its tests run it on `DuckDB`;
//! this holds that the workspace reaches it, and refuses a program with an
//! error as `fossil-sql` does.

use fossil_wasm::{FossilWorkspace, ShapeLanguage};

const HELLO: &str = include_str!("../../../../crates/fossil-sql/tests/programs/hello/hello.fossil");
const HELLO_SHEX: &str =
    include_str!("../../../../crates/fossil-sql/tests/programs/hello/hello.shex");
const USERS: &str = r#"{"key":"data/people.csv","columns":[{"name":"id","primitive":"int"},{"name":"name","primitive":"text"}],"etag":""}"#;

fn hello(program: &str) -> (FossilWorkspace, fossil_wasm::FileHandle) {
    let mut ws = FossilWorkspace::new();
    ws.register_inferred_descriptor_native(USERS)
        .expect("descriptor");
    let handle = ws.open_file_native("hello.fossil".into(), program.into());
    for missing in ws.missing_documents_native(handle).expect("open handle") {
        assert_eq!(missing.key, "hello.shex", "hello names one document");
        ws.register_document_native(&missing.key, HELLO_SHEX);
    }
    (ws, handle)
}

#[test]
fn the_walking_skeleton_is_a_table_a_type_and_the_document_it_names() {
    let (ws, handle) = hello(HELLO);
    let plan = ws
        .compile_native(handle)
        .expect("the handle is open")
        .expect("hello has a plan");
    let [person] = plan.vertices.as_slice() else {
        panic!("one type, Person: {:?}", plan.vertices);
    };
    assert_eq!(person.label, "Person");
    assert_eq!(
        plan.schema.nodes[0].label, "Person",
        "the schema names the table"
    );
    for want in ["read_csv(", "https://shop.example/person/", "ORDER BY"] {
        assert!(
            person.sql.contains(want),
            "`{want}` is not in:\n{}",
            person.sql
        );
    }
    assert_eq!(plan.shapes.len(), 1, "{:?}", plan.shapes);
    let shape = &plan.shapes[0];
    assert_eq!(shape.language, Some(ShapeLanguage::Shex));
    assert!(!shape.generated);
    assert_eq!(shape.text, HELLO_SHEX);
}

#[test]
fn a_program_with_an_error_is_refused_with_its_diagnostics() {
    let (ws, handle) = hello(&HELLO.replace("User.name", "User.nombre"));
    let failure = ws
        .compile_native(handle)
        .expect("the handle is open")
        .expect_err("`nombre` is not a column");
    assert_eq!(failure.problem.code(), "run/does-not-compile");
    assert!(
        !failure.related.is_empty(),
        "the diagnostics ride the failure"
    );
}

#[test]
fn the_wire_names_the_language_as_a_host_branches_on_it() {
    let (ws, handle) = hello(HELLO);
    let plan = ws.compile_native(handle).expect("open").expect("a plan");
    let wire = serde_json::to_value(&plan).expect("plain data");
    assert_eq!(wire["shapes"][0]["language"], "shex");
    assert_eq!(wire["shapes"][0]["generated"], false);
    assert_eq!(wire["schema"]["nodes"][0]["label"], "Person");
}

#[test]
fn an_unknown_handle_is_none() {
    let (mut ws, handle) = hello(HELLO);
    ws.close_file_native(handle).expect("close");
    assert!(ws.compile_native(handle).is_none());
}

#[test]
fn declared_types_are_handed_over_in_both_shape_languages() {
    let mut ws = FossilWorkspace::new();
    let handle = ws.open_file_native(
        "declared.fossil".into(),
        r#"
@iri("https://schema.org/Person")
type Laureate
    @iri("https://schema.org/name") name: Text
"#
        .into(),
    );
    let plan = ws.compile_native(handle).expect("open").expect("a plan");
    let generated: Vec<_> = plan
        .shapes
        .iter()
        .filter(|s| s.generated)
        .map(|s| (s.language, s.location.as_str()))
        .collect();
    assert_eq!(
        generated,
        [
            (Some(ShapeLanguage::Shex), "declared.shex"),
            (Some(ShapeLanguage::Shacl), "declared.shacl.ttl"),
        ],
        "{plan:?}"
    );
}
