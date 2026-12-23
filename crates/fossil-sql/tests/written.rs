//! **The program a schema implies compiles and runs**: `fossil_ide::model::write` over files with
//! a key, a relation on the row, a link file whose headers are not names, an optional date and a
//! number that is no relation, checked by the whole native host with no diagnostic, its query run
//! on `DuckDB`, and counted — the schema declared by hand, and the schema
//! `fossil_ide::model::infer` reads off the files' profile.

mod support;

use std::collections::BTreeSet;
use std::path::Path;

use fossil_graph_schema::{Primitive, Xsd};
use fossil_ide::model::{Column, Facet, Inferred, Schema, TableSchema, infer, write};
use fossil_profile::{Depth, Options, Source};

const COUNTRIES: &str = "code,name\nPL,Poland\nDE,Germany\n";
const LAUREATES: &str = "id,name,born,country\n1,Marie Curie,1867-11-07,PL\n2,Albert Einstein,1879-03-14,DE\n3,Max Planck,,DE\n";
const INSTITUTIONS: &str = "id,city\nsorbonne,Paris\nkwi,Berlin\n";
const AFFILIATIONS: &str = "Laureate.id|Institution.id\n1|sorbonne\n2|kwi\n2|sorbonne\n3|kwi\n";
/// `share`'s values, `1` and `2`, are laureates' ids too: an inclusion by counting alone.
const AWARDS: &str = "id,laureate_id,share\n10,1,2\n11,2,2\n12,1,1\n13,3,1\n";

fn column(name: &str, primitive: Primitive, required: bool, references: Option<&str>) -> Column {
    Column {
        name: name.into(),
        described: Some(primitive),
        required,
        datatype: Xsd::try_from(primitive).ok(),
        references: references.map(|r| Some(r.to_string())),
        suppress_output: None,
    }
}

fn table(source: &str, option: Option<&str>, key: &[&str], columns: Vec<Column>) -> TableSchema {
    TableSchema {
        source: source.into(),
        format: "csv".into(),
        reference: format!("{source}.csv"),
        option: option.map(Into::into),
        primary_key: Some(key.iter().map(ToString::to_string).collect()),
        columns,
    }
}

fn nobel() -> Schema {
    use Primitive::{Date, Int, Text};
    Schema {
        tables: vec![
            table(
                "countries",
                None,
                &["code"],
                vec![
                    column("code", Text, true, None),
                    column("name", Text, true, None),
                ],
            ),
            table(
                "laureates",
                None,
                &["id"],
                vec![
                    column("id", Int, true, None),
                    column("name", Text, true, None),
                    column("born", Date, false, None),
                    column("country", Text, true, Some("countries")),
                ],
            ),
            table(
                "institutions",
                None,
                &["id"],
                vec![
                    column("id", Text, true, None),
                    column("city", Text, true, None),
                ],
            ),
            table(
                "affiliations",
                Some("|"),
                &[],
                vec![
                    column("Laureate.id", Int, true, Some("laureates")),
                    column("Institution.id", Text, true, Some("institutions")),
                ],
            ),
            table(
                "awards",
                None,
                &["id"],
                vec![
                    column("id", Int, true, None),
                    column("laureate_id", Int, true, Some("laureates")),
                    column("share", Int, true, None),
                ],
            ),
        ],
    }
}

/// The triples of the program `schema` implies over the Nobel files, after it checked clean.
fn checked_and_run(schema: &Schema) -> Vec<support::Triple> {
    let written = write(schema, "https://acme.example/", "nobel.shexj");
    let program = written.program;
    let dir = support::write_dir(&[
        ("nobel.fossil", &program),
        ("nobel.shexj", &written.shapes),
        ("countries.csv", COUNTRIES),
        ("laureates.csv", LAUREATES),
        ("institutions.csv", INSTITUTIONS),
        ("affiliations.csv", AFFILIATIONS),
        ("awards.csv", AWARDS),
    ]);
    let messages: Vec<String> = support::check(&dir.path().join("nobel.fossil"))
        .diagnostics
        .iter()
        .map(fossil_base::Diagnostic::message)
        .collect();
    assert!(messages.is_empty(), "{program}\n{messages:#?}");

    support::triples(&dir.path().join("nobel.fossil")).expect("the program runs")
}

/// The subjects of type `ty`.
fn vertices(triples: &[support::Triple], ty: &str) -> BTreeSet<String> {
    triples
        .iter()
        .filter(|t| t.ty == ty)
        .map(|t| t.s.clone())
        .collect()
}

/// The `from_predicate_to` relation: the triples of a `from` subject whose
/// predicate's local name is `predicate` and whose object is a `to` subject.
fn edges(triples: &[support::Triple], relation: &str) -> usize {
    let mut parts = relation.splitn(3, '_');
    let (from, predicate, to) = (
        parts.next().expect("from"),
        parts.next().expect("predicate"),
        parts.next().expect("to"),
    );
    let targets = vertices(triples, to);
    triples
        .iter()
        .filter(|t| {
            t.ty == from
                && t.datatype.is_none()
                && t.p.rsplit(['/', '#']).next() == Some(predicate)
                && targets.contains(&t.o)
        })
        .count()
}

#[test]
fn the_program_a_declared_schema_implies_checks_clean_and_runs() {
    let ran = checked_and_run(&nobel());
    assert_eq!(vertices(&ran, "Countries").len(), 2);
    assert_eq!(vertices(&ran, "Laureates").len(), 3);
    assert_eq!(vertices(&ran, "Institutions").len(), 2);
    assert_eq!(vertices(&ran, "Awards").len(), 4);
    assert_eq!(edges(&ran, "Laureates_country_Countries"), 3);
    assert_eq!(edges(&ran, "Laureates_Institution_Institutions"), 4);
    assert_eq!(edges(&ran, "Awards_laureate_Laureates"), 4);
}

/// The schema the Nobel files' profile implies, every row read.
fn inferred() -> Inferred {
    let dir = support::write_dir(&[
        ("countries.csv", COUNTRIES),
        ("laureates.csv", LAUREATES),
        ("institutions.csv", INSTITUTIONS),
        ("affiliations.csv", AFFILIATIONS),
        ("awards.csv", AWARDS),
    ]);
    let source = |name: &str, option: Option<&str>| Source {
        binding: name.into(),
        key: format!("{name}.csv").into(),
        location: dir.path().join(format!("{name}.csv")).display().to_string(),
        format: "csv".into(),
        option: option.map(Into::into),
        etag: String::new(),
    };
    let profile = support::profile(
        vec![
            source("countries", None),
            source("laureates", None),
            source("institutions", None),
            source("affiliations", Some("|")),
            source("awards", None),
        ],
        // Every row: the keys and inclusions `infer` reads are the whole file's.
        Options {
            sample: 0,
            shown: 0,
            depth: Depth::Whole,
        },
    );
    assert!(profile.failed.is_empty(), "{:?}", profile.failed);
    infer(&profile, &Schema::default())
}

#[test]
fn the_program_an_inferred_schema_implies_checks_clean_and_runs() {
    let Inferred { schema, decisions } = inferred();
    let ran = checked_and_run(&schema);
    assert_eq!(vertices(&ran, "Countries").len(), 2);
    assert_eq!(vertices(&ran, "Laureates").len(), 3);
    assert_eq!(vertices(&ran, "Institutions").len(), 2);
    assert_eq!(vertices(&ran, "Awards").len(), 4);
    assert_eq!(edges(&ran, "Laureates_country_Countries"), 3);
    assert_eq!(edges(&ran, "Laureates_Institution_Institutions"), 4);
    assert_eq!(edges(&ran, "Awards_laureate_Laureates"), 4);

    let keys: Vec<(&str, Vec<String>)> = schema
        .tables
        .iter()
        .map(|t| (t.source.as_str(), t.primary_key.clone().unwrap_or_default()))
        .collect();
    assert_eq!(
        keys,
        [
            ("countries", vec!["code".to_string()]),
            ("laureates", vec!["id".to_string()]),
            ("institutions", vec!["id".to_string()]),
            ("affiliations", vec![]),
            ("awards", vec!["id".to_string()]),
        ]
    );
    let settled = |table: &str, facet: Facet, column: Option<&str>| {
        decisions
            .iter()
            .find(|d| d.table == table && d.facet == facet && d.column.as_deref() == column)
            .map(|d| d.settled)
    };
    assert_eq!(
        settled("laureates", Facet::PrimaryKey, None),
        Some(true),
        "id beats name in every feature"
    );
    assert_eq!(
        settled("awards", Facet::References, Some("laureate_id")),
        Some(true)
    );
    // Three laureates are too few for the data to tell a share from a laureate: its values sit
    // across the key as a reference's would, its name says none, and it is asked.
    assert_eq!(
        settled("awards", Facet::References, Some("share")),
        Some(false)
    );
    let born = schema.tables[1]
        .columns
        .iter()
        .find(|c| c.name == "born")
        .expect("born");
    assert_eq!(
        born.datatype.as_ref().map(Xsd::as_str),
        Some("http://www.w3.org/2001/XMLSchema#date")
    );
    assert!(!born.required);
    assert_eq!(schema.tables[3].option.as_deref(), Some("|"));
    assert!(Path::new(&schema.tables[0].reference).is_relative());
}

#[test]
fn a_reference_the_person_declares_none_is_a_number_in_the_graph() {
    let declared = Schema {
        tables: vec![TableSchema {
            source: "awards".into(),
            columns: vec![Column {
                name: "share".into(),
                references: Some(None),
                ..Column::default()
            }],
            ..TableSchema::default()
        }],
    };
    let dir = support::write_dir(&[("laureates.csv", LAUREATES), ("awards.csv", AWARDS)]);
    let source = |name: &str| Source {
        binding: name.into(),
        key: format!("{name}.csv").into(),
        location: dir.path().join(format!("{name}.csv")).display().to_string(),
        format: "csv".into(),
        option: None,
        etag: String::new(),
    };
    let profile = support::profile(
        vec![source("laureates"), source("awards")],
        Options {
            sample: 0,
            shown: 0,
            depth: Depth::Whole,
        },
    );
    let Inferred { schema, decisions } = infer(&profile, &declared);
    assert!(
        !decisions
            .iter()
            .any(|d| d.column.as_deref() == Some("share")),
        "declared, it is not asked"
    );
    let program = write(&schema, "https://acme.example/", "n.shexj").program;
    assert!(program.contains("share = awards.share"), "{program}");
    assert!(
        program.contains("laureate = Laureates(awards.laureate_id)"),
        "{program}"
    );
}
