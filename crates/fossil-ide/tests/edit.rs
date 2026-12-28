//! A change as fossil applies it: the schema a model is held to, and the edits it answers, over
//! the paper's example — `crates/fossil-sql/examples/quijote`, its program, shape document and
//! the columns of its three files.
//!
//! # What these tests do NOT prove
//!
//! - **That a model writes good edits.** That is measured, not tested: the bench in the design
//!   page held Qwen3 4B to this schema.
//! - **That the edited program compiles.** The host asks the checker for the edited text's
//!   diagnostics; `the_checker_reads_the_edited_program` holds one case of it.

use std::path::PathBuf;
use std::sync::Arc;

use expect_test::expect;
use fossil_base::sources::{InferredColumn, InferredDescriptor};
use fossil_base::test_support::NativeSystem;
use fossil_base::{FossilDb, SourceFile};
use fossil_graph_schema::Primitive;
use fossil_ide::edit::{Edit, Op};
use salsa::Setter as _;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fossil-sql/examples/quijote")
}

fn quijote() -> (FossilDb, SourceFile) {
    let mut db = FossilDb::new(Arc::new(NativeSystem::with_providers(
        fossil_hir::providers::PROVIDERS,
    )));
    let col = |name: &str, primitive| InferredColumn {
        name: name.into(),
        primitive,
        optional: false,
    };
    for (file, columns) in [
        (
            "characters.csv",
            vec![
                col("id", Primitive::Text),
                col("age", Primitive::Int),
                col("mount", Primitive::Text),
            ],
        ),
        (
            "names.csv",
            vec![
                col("who", Primitive::Text),
                col("text", Primitive::Text),
                col("lang", Primitive::Lang),
            ],
        ),
        (
            "mounts.csv",
            vec![
                col("id", Primitive::Text),
                col("name", Primitive::Text),
                col("species", Primitive::Text),
            ],
        ),
    ] {
        let key = file.to_string();
        fossil_base::describe_columns(
            &mut db,
            InferredDescriptor {
                key: key.into(),
                columns,
                etag: String::new(),
            },
        );
    }
    let path = dir().join("quijote.fossil");
    let text = std::fs::read_to_string(&path).expect("the example");
    let f = SourceFile::new(&db, text, path.to_string_lossy().into_owned());
    fossil_hir::documents::register_missing_documents(&mut db, f, &|_, location| {
        std::fs::read_to_string(location).ok()
    });
    (db, f)
}

/// Each action's branch, per type, with the names it holds: the shape's fields and the columns
/// in each type's scope, a join's two sides both. `Mount` has no link field, so no `link`.
#[test]
fn the_schema_holds_the_names_the_program_has() {
    let (db, f) = quijote();
    let written = serde_json::to_string(&fossil_ide::edit_schema(&db, f)).unwrap();
    let at = |key: &str| written.find(&format!("\"{key}\":")).unwrap();
    assert!(
        at("meaning") < at("edits"),
        "the model writes what it understood first: {written}"
    );
    assert!(
        at("action") < at("field"),
        "and an edit's action before its names: {written}"
    );
    let schema: serde_json::Value = serde_json::from_str(&written).unwrap();
    let branches: Vec<String> = schema["properties"]["edits"]["items"]["anyOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            b["properties"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| {
                    v["enum"].as_array().map_or_else(
                        || k.clone(),
                        |e| {
                            format!(
                                "{k}={}",
                                e.iter()
                                    .map(|x| x.as_str().unwrap())
                                    .collect::<Vec<_>>()
                                    .join("|")
                            )
                        },
                    )
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    expect![[r"
        action=read column=Name.lang|Name.text|Name.who|Person.age|Person.id|Person.mount field=Character.age|Character.name
        action=drop field=Character.age|Character.name|Character.rides
        action=link column=Name.lang|Name.text|Name.who|Person.age|Person.id|Person.mount field=Character.rides
        action=language field=Character.name language
        action=keep column=Name.lang|Name.text|Name.who|Person.age|Person.id|Person.mount op===|!=|<|<=|>|>= type=Character value
        action=iri template type=Character
        action=read column=Beast.id|Beast.name|Beast.species field=Mount.name|Mount.species
        action=drop field=Mount.name|Mount.species
        action=language field=Mount.name language
        action=keep column=Beast.id|Beast.name|Beast.species op===|!=|<|<=|>|>= type=Mount value
        action=iri template type=Mount"]]
    .assert_eq(&branches.join("\n"));
}

/// Every instance of the schema is a `ProgramEdit`: the narrowed schema is the derived one with
/// names put in, so what a model held to it writes, serde reads.
#[test]
fn what_the_schema_admits_is_a_program_edit() {
    let edit: fossil_ide::ProgramEdit = serde_json::from_value(serde_json::json!({
        "meaning": "Only horses, and no species",
        "edits": [
            { "action": "keep", "type": "Mount", "column": "Beast.species", "op": "==", "value": "horse" },
            { "action": "drop", "field": "Mount.species" }
        ]
    }))
    .expect("a ProgramEdit");
    assert_eq!(edit.edits.len(), 2);
}

fn applied(edits: &[Edit]) -> String {
    let (db, f) = quijote();
    match fossil_ide::apply_edits(&db, f, edits) {
        Ok(edited) => edited.text,
        Err(refused) => refused
            .iter()
            .map(|r| format!("refused {}: {}", r.edit, r.problem))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[test]
fn drop_removes_the_line_in_every_mapping_that_writes_it() {
    expect![[r#"
        type { Character, Mount } := io.shex("quijote.shex")

        Character(id: Text) := "http://ex.org/{id}"
        Mount(id: Text)     := "http://ex.org/{id}"

        Person := io.csv("characters.csv")
        Name   := io.csv("names.csv", types = { lang: Lang })
        Beast  := io.csv("mounts.csv")

        Characters : Character(Person.id) from Person.join(Name, on = Person.id == Name.who)
            name     = Name.text @ Name.lang
            rides    = Mount(Person.mount)

        Mounts : Mount(Beast.id) from Beast
            name     = Beast.name @ "es"
            species  = Beast.species
    "#]]
    .assert_eq(&applied(&[Edit::Drop {
        field: "Character.age".into(),
    }]));
}

/// `read` replaces the column a written field reads, and adds the line where it is not written,
/// aligned on the mapping's `=`. Dropping the last line and adding one puts the new line in its
/// place.
#[test]
fn read_replaces_or_adds() {
    let text = applied(&[
        Edit::Read {
            field: "Mount.species".into(),
            column: "Beast.name".into(),
        },
        Edit::Drop {
            field: "Character.rides".into(),
        },
        Edit::Link {
            field: "Character.rides".into(),
            column: "Name.who".into(),
        },
    ]);
    expect![[r"refused 2: two edits change `Character.rides`: a change edits each thing once"]]
        .assert_eq(&text);
    let text = applied(&[
        Edit::Read {
            field: "Mount.species".into(),
            column: "Beast.name".into(),
        },
        Edit::Drop {
            field: "Character.rides".into(),
        },
        Edit::Drop {
            field: "Character.age".into(),
        },
    ]);
    assert!(text.contains("    species  = Beast.name\n"), "{text}");
    assert!(
        text.contains("    name     = Name.text @ Name.lang\n\nMounts"),
        "{text}"
    );

    let (mut db, f) = quijote();
    let without_age = f.text(&db).replace("    age      = Person.age\n", "");
    f.set_text(&mut db).to(without_age);
    let edited = fossil_ide::apply_edits(
        &db,
        f,
        &[Edit::Read {
            field: "Character.age".into(),
            column: "Person.age".into(),
        }],
    )
    .expect("applied");
    assert!(
        edited
            .text
            .contains("    rides    = Mount(Person.mount)\n    age      = Person.age\n"),
        "{}",
        edited.text
    );
    expect![[r#"[TextEdit { range: Range { start: Position { line: 11, character: 34 }, end: Position { line: 11, character: 34 } }, new_text: "\n    age      = Person.age" }]"#]]
        .assert_eq(&format!("{:?}", edited.text_edits));
}

#[test]
fn language_tags_keep_filters_iri_templates() {
    expect![[r#"
        type { Character, Mount } := io.shex("quijote.shex")

        Character(id: Text) := "https://quijote.example/persona/{id}"
        Mount(id: Text)     := "http://ex.org/{id}"

        Person := io.csv("characters.csv")
        Name   := io.csv("names.csv", types = { lang: Lang })
        Beast  := io.csv("mounts.csv")

        Characters : Character(Person.id) from Person.join(Name, on = Person.id == Name.who).where(Person.age > 30)
            name     = Name.text @ Name.lang
            age      = Person.age
            rides    = Mount(Person.mount)

        Mounts : Mount(Beast.id) from Beast.where(Beast.species == "horse")
            name     = Beast.name @ "en"
            species  = Beast.species
    "#]]
    .assert_eq(&applied(&[
        Edit::Language { field: "Mount.name".into(), language: "en".into() },
        Edit::Keep { type_name: "Mount".into(), column: "Beast.species".into(), op: Op::Eq, value: "horse".into() },
        Edit::Keep { type_name: "Character".into(), column: "Person.age".into(), op: Op::Gt, value: "30".into() },
        Edit::Iri { type_name: "Character".into(), template: "https://quijote.example/persona/{id}".into() },
    ]));
}

/// A name the program does not have, and a column no mapping of the type reads, are refused
/// with what the program has there — the words the model reads to correct itself.
#[test]
fn what_no_text_could_make_is_refused() {
    expect![[r"
        refused 0: the program has no field `Mount.age` — it has `Mount.name`, `Mount.species`
        refused 1: `read Person.age` changes nothing: no mapping of `Mount` reads `Person.age`; they read `Beast.id`, `Beast.name`, `Beast.species`"]]
    .assert_eq(&applied(&[
        Edit::Drop { field: "Mount.age".into() },
        Edit::Read { field: "Mount.species".into(), column: "Person.age".into() },
    ]));
}

/// An edit given twice is one edit, as a model padding its list writes it (Qwen3 4B under
/// `WebLLM`'s grammar, every edit twice); two different edits of one field still conflict.
#[test]
fn an_edit_given_twice_is_one_and_two_of_one_field_conflict() {
    let drop = Edit::Drop {
        field: "Character.age".into(),
    };
    assert_eq!(
        applied(&[drop.clone(), drop.clone()]),
        applied(std::slice::from_ref(&drop))
    );
    expect![[r"
        refused 1: two edits change `Character.age`: a change edits each thing once"]]
    .assert_eq(&applied(&[
        drop,
        Edit::Read {
            field: "Character.age".into(),
            column: "Person.mount".into(),
        },
    ]));
}

/// An edit the program already says is refused as unchanged: the IRI template the type has, the
/// language a field is already tagged with.
#[test]
fn an_edit_that_changes_nothing_is_refused() {
    expect![[r#"
        refused 0: `iri Mount "http://ex.org/{id}"` is what the program already says
        refused 1: `language Mount.name es` is what the program already says"#]]
    .assert_eq(&applied(&[
        Edit::Iri {
            type_name: "Mount".into(),
            template: "http://ex.org/{id}".into(),
        },
        Edit::Language {
            field: "Mount.name".into(),
            language: "es".into(),
        },
    ]));
}

/// What fossil applies, the checker reads as any program: an integer field read from a text
/// column is applied, and then said at its span.
#[test]
fn the_checker_reads_the_edited_program() {
    let (mut db, f) = quijote();
    assert!(
        fossil_ide::diagnostics(&db, f).is_empty(),
        "the example compiles"
    );
    let edited = fossil_ide::apply_edits(
        &db,
        f,
        &[Edit::Read {
            field: "Character.age".into(),
            column: "Name.text".into(),
        }],
    )
    .expect("applied");
    f.set_text(&mut db).to(edited.text);
    let codes: Vec<&str> = fossil_ide::diagnostics(&db, f)
        .iter()
        .map(|d| d.problem.code())
        .collect();
    expect![[r#"["type/property-mismatch"]"#]].assert_eq(&format!("{codes:?}"));
}

/// The shop of keasy's end-to-end files: a shape that asks `Order.total` for an `xsd:decimal`,
/// and an `orders.csv` whose `total_eur` the reader infers as `Float`. `sales` is how the program
/// reads the file.
fn shop(sales: &str) -> (FossilDb, SourceFile) {
    const SHAPES: &str = "PREFIX ex:  <https://example.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ex:Order { ex:product xsd:string ; ex:quantity xsd:integer ; ex:total xsd:decimal }
";
    let mut db = FossilDb::new(Arc::new(NativeSystem::with_providers(
        fossil_hir::providers::PROVIDERS,
    )));
    let col = |name: &str, primitive| InferredColumn {
        name: name.into(),
        primitive,
        optional: false,
    };
    fossil_base::describe_columns(
        &mut db,
        InferredDescriptor {
            key: "orders.csv".into(),
            columns: vec![
                col("order_id", Primitive::Text),
                col("product", Primitive::Text),
                col("quantity", Primitive::Int),
                col("total_eur", Primitive::Float),
            ],
            etag: String::new(),
        },
    );
    let text = format!(
        "type {{ Order }} := io.shex(\"shop.shex\")

Order(id: Text) := \"https://example.org/order/{{id}}\"

Sales := {sales}

Orders : Order(Sales.order_id) from Sales
    product  = Sales.product
    quantity = Sales.quantity
"
    );
    let f = SourceFile::new(&db, text, "/shop/shop.fossil".into());
    fossil_hir::documents::register_missing_documents(&mut db, f, &|_, _| Some(SHAPES.to_string()));
    (db, f)
}

/// A `Decimal` field read from a column the reader infers `Float` tells the reader the column's
/// type in the same change — added to `types = { … }`, or the type it had replaced — and the
/// checker reads the edited program without an error.
#[test]
fn a_decimal_read_from_a_float_column_types_the_column() {
    let read = [Edit::Read {
        field: "Order.total".into(),
        column: "Sales.total_eur".into(),
    }];
    let edited = |sales: &str| {
        let (mut db, f) = shop(sales);
        let edited = fossil_ide::apply_edits(&db, f, &read).expect("applied");
        let text = edited.text.clone();
        f.set_text(&mut db).to(edited.text);
        let codes: Vec<&str> = fossil_ide::diagnostics(&db, f)
            .iter()
            .map(|d| d.problem.code())
            .collect();
        let source = text
            .lines()
            .find(|l| l.starts_with("Sales"))
            .unwrap_or_default()
            .to_string();
        let line = text
            .lines()
            .find(|l| l.contains("total") && !l.starts_with("Sales"))
            .unwrap_or_default()
            .to_string();
        format!("{source}\n{line}\n{codes:?}")
    };
    expect![[r#"
        Sales := io.csv("orders.csv", types = { total_eur: Decimal })
            total    = Sales.total_eur
        []"#]]
    .assert_eq(&edited(r#"io.csv("orders.csv")"#));
    expect![[r#"
        Sales := io.csv("orders.csv", types = { quantity: Int, total_eur: Decimal })
            total    = Sales.total_eur
        []"#]]
    .assert_eq(&edited(
        r#"io.csv("orders.csv", types = { quantity: Int })"#,
    ));
    expect![[r#"
        Sales := io.csv("orders.csv", types = { total_eur: Decimal })
            total    = Sales.total_eur
        []"#]]
    .assert_eq(&edited(
        r#"io.csv("orders.csv", types = { total_eur: Float })"#,
    ));
}

/// A line added to a mapping follows the mapping's style: aligned on `=` where its lines are,
/// `name = value` where they are not.
#[test]
fn an_added_line_follows_the_mapping_style() {
    let read = [Edit::Read {
        field: "Order.total".into(),
        column: "Sales.quantity".into(),
    }];
    let added = |body: &str| {
        let (mut db, f) = shop(r#"io.csv("orders.csv")"#);
        let text = f.text(&db).replace(
            "    product  = Sales.product\n    quantity = Sales.quantity\n",
            body,
        );
        f.set_text(&mut db).to(text);
        let edited = fossil_ide::apply_edits(&db, f, &read).expect("applied");
        edited.text_edits[0].new_text.clone()
    };
    assert_eq!(
        added("    product  = Sales.product\n    quantity = Sales.quantity\n"),
        "\n    total    = Sales.quantity"
    );
    assert_eq!(
        added("    product = Sales.product\n    quantity = Sales.quantity\n"),
        "\n    total = Sales.quantity"
    );
}
