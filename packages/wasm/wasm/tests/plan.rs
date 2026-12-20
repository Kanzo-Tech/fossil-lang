//! `FossilWorkspace.compile()`, the Rust half: the walking skeleton handed over
//! as its plan — a typed table a type — and its shape documents, through the workspace
//! an editor holds — its shape document registered and its source described, as
//! `FossilProgram` does before it asks.
//!
//! What the queries MEAN is `fossil-sql`'s, and its tests run it on `DuckDB`;
//! this holds that the workspace reaches it, and refuses a program with an
//! error as `fossil-sql` does.

use fossil_wasm::{FossilWorkspace, ShapeSyntax};

const HELLO: &str = include_str!("../../../../crates/fossil-sql/tests/programs/hello/hello.fossil");
const HELLO_SHEX: &str =
    include_str!("../../../../crates/fossil-sql/tests/programs/hello/hello.shex");
const USERS: &str = r#"{"key":"data/people.csv","columns":[{"name":"id","primitive":"int", "optional": false},{"name":"name","primitive":"text", "optional": false}],"etag":""}"#;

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
    assert_eq!(shape.syntax, Some(ShapeSyntax::Shexc));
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
fn the_wire_names_the_syntax_as_a_host_passes_it_on() {
    let (ws, handle) = hello(HELLO);
    let plan = ws.compile_native(handle).expect("open").expect("a plan");
    let wire = serde_json::to_value(&plan).expect("plain data");
    assert_eq!(wire["shapes"][0]["syntax"], "shexc");
    assert_eq!(wire["schema"]["nodes"][0]["label"], "Person");
}

#[test]
fn an_unknown_handle_is_none() {
    let (mut ws, handle) = hello(HELLO);
    ws.close_file_native(handle).expect("close");
    assert!(ws.compile_native(handle).is_none());
}

/// `hello.shex` as `ShExJ`, the syntax `model::write` writes.
const HELLO_SHEXJ: &str = r#"{
  "@context": "http://www.w3.org/ns/shex.jsonld",
  "type": "Schema",
  "shapes": [{
    "type": "ShapeDecl",
    "id": "https://shop.example/voc#Person",
    "shapeExpr": {
      "type": "Shape",
      "expression": {
        "type": "TripleConstraint",
        "predicate": "https://shop.example/voc#name",
        "valueExpr": { "type": "NodeConstraint", "datatype": "http://www.w3.org/2001/XMLSchema#string" }
      }
    }
  }]
}"#;

/// The same program over the same shapes in `ShExJ` says so: a host passing
/// the document on must not be left to guess that `io.shex` meant `ShExC`.
#[test]
fn a_shexj_document_is_named_shexj() {
    let mut ws = FossilWorkspace::new();
    ws.register_inferred_descriptor_native(USERS)
        .expect("descriptor");
    let handle = ws.open_file_native(
        "hello.fossil".into(),
        HELLO.replace("hello.shex", "hello.shexj"),
    );
    for missing in ws.missing_documents_native(handle).expect("open handle") {
        ws.register_document_native(&missing.key, HELLO_SHEXJ);
    }
    let plan = ws.compile_native(handle).expect("open").expect("a plan");
    assert_eq!(plan.shapes[0].syntax, Some(ShapeSyntax::Shexj));
}
