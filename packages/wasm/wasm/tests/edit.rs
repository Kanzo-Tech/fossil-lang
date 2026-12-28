//! Cargo-test mirror of `editSchema` and `editProgram`, over the paper's example: the schema
//! names what the program has, an edit fossil makes comes back with the checker's word on the
//! program it gives, and the open file is left as it was.

use fossil_wasm::{EditOutcome, FossilWorkspace};

fn example(file: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/fossil-sql/examples/quijote")
        .join(file);
    std::fs::read_to_string(path).expect("the example")
}

fn quijote() -> (FossilWorkspace, fossil_wasm::FileHandle) {
    let mut ws = FossilWorkspace::new();
    ws.register_document_native("quijote.shex", &example("quijote.shex"));
    for (key, columns) in [
        (
            "characters.csv",
            r#"[{"name":"id","primitive":"text","optional":false},{"name":"age","primitive":"int","optional":true},{"name":"mount","primitive":"text","optional":true}]"#,
        ),
        (
            "names.csv",
            r#"[{"name":"who","primitive":"text","optional":false},{"name":"text","primitive":"text","optional":false},{"name":"lang","primitive":"lang","optional":false}]"#,
        ),
        (
            "mounts.csv",
            r#"[{"name":"id","primitive":"text","optional":false},{"name":"name","primitive":"text","optional":false},{"name":"species","primitive":"text","optional":false}]"#,
        ),
    ] {
        ws.register_inferred_descriptor_native(&format!(
            r#"{{"key":"{key}","columns":{columns},"etag":""}}"#
        ))
        .expect("a descriptor");
    }
    let h = ws.open_file_native("quijote.fossil".to_string(), example("quijote.fossil"));
    (ws, h)
}

#[test]
fn the_schema_names_the_program_s_fields() {
    let (ws, h) = quijote();
    let schema = serde_json::to_string(&ws.edit_schema_row(h).expect("an open file")).unwrap();
    assert!(
        schema.contains("\"Character.rides\"") && schema.contains("\"Beast.species\""),
        "{schema}"
    );
}

#[test]
fn an_edit_comes_back_checked_and_the_file_as_it_was() {
    let (mut ws, h) = quijote();
    let before = ws.diagnostics_for_rows(h).expect("open");
    assert!(
        before
            .iter()
            .all(|d| d.severity != lsp_types::DiagnosticSeverity::ERROR),
        "{before:?}"
    );

    let edit = fossil_ide::Edit::Read {
        field: "Character.age".into(),
        column: "Name.text".into(),
    };
    let EditOutcome::Edited {
        text, diagnostics, ..
    } = ws.edit_program_native(h, &[edit]).expect("open")
    else {
        panic!("applied");
    };
    assert!(text.contains("age      = Name.text"), "{text}");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.severity == lsp_types::DiagnosticSeverity::ERROR),
        "a Text column cannot fill an integer field: {diagnostics:?}"
    );
    assert_eq!(
        ws.diagnostics_for_rows(h).expect("open"),
        before,
        "the open file is as it was"
    );

    let refused = ws
        .edit_program_native(
            h,
            &[fossil_ide::Edit::Drop {
                field: "Mount.age".into(),
            }],
        )
        .expect("open");
    assert!(
        matches!(refused, EditOutcome::Refused { ref refused } if refused[0].code == "edit/unknown-name"),
        "{refused:?}"
    );
}
