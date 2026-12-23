// `{laureates.id}` is fossil's interpolation hole, not a Rust format argument.
#![allow(clippy::literal_string_with_formatting_args)]

//! What `infer` reads off a profile, and the program `write` makes of a schema, in its one
//! layout. That it compiles and runs over real files is `fossil-sql`'s `tests/written.rs`; here is
//! what it says.

use std::sync::Arc;

use expect_test::expect;
use fossil_base::sources::{InferredColumn, InferredDescriptor};
use fossil_base::test_support::NativeSystem;
use fossil_base::{FossilDb, SourceFile, System};
use fossil_graph_schema::{Occurs, OutputShapes, Primitive, Xsd};
use fossil_ide::model::{Column, Decision, Facet, Inferred, Schema, TableSchema, infer, write};
use fossil_profile::{BUCKETS, ColumnRef, ColumnStats, Inclusion, Profile, SourceProfile};
use fossil_shapes::shex::ShExDescriptor;
use fossil_syntax::parse;

const BASE: &str = "https://acme.example";

/// The parser's diagnostics for `program`.
fn syntax_errors(program: &str) -> Vec<String> {
    let system: Arc<dyn System> = Arc::new(NativeSystem::default());
    let db = FossilDb::new(system);
    let file = SourceFile::new(&db, program.to_string(), "written.fossil".to_string());
    parse(&db, file)
        .diagnostics(&db)
        .iter()
        .map(|d| format!("{d:?}"))
        .collect()
}

// ── write ───────────────────────────────────────────────────────────────────

/// A column of `primitive`, read at it, with a value in every row when `required`.
fn column(name: &str, primitive: Primitive, required: bool) -> Column {
    Column {
        name: name.into(),
        described: Some(primitive),
        required,
        datatype: Some(Xsd::try_from(primitive).unwrap_or_else(|_| Xsd::new("xsd:anyURI"))),
        references: None,
        suppress_output: None,
    }
}

/// `column`, holding `to`'s key.
fn reference(name: &str, primitive: Primitive, required: bool, to: &str) -> Column {
    Column {
        references: Some(Some(to.into())),
        ..column(name, primitive, required)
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

fn laureates(key: &[&str]) -> TableSchema {
    let mut columns: Vec<Column> = key
        .iter()
        .map(|k| column(k, Primitive::Int, true))
        .collect();
    columns.extend([
        column("name", Primitive::Text, true),
        column("born", Primitive::Date, false),
        reference("country", Primitive::Text, true, "countries"),
    ]);
    table("laureates", None, key, columns)
}

/// Laureates born in a country, affiliated with institutions through a link file whose headers
/// are not names.
fn nobel() -> Schema {
    Schema {
        tables: vec![
            table(
                "countries",
                None,
                &["code"],
                vec![
                    column("code", Primitive::Text, true),
                    column("name", Primitive::Text, true),
                ],
            ),
            laureates(&["id"]),
            table(
                "institutions",
                None,
                &["id"],
                vec![
                    column("id", Primitive::Int, true),
                    column("city", Primitive::Text, false),
                ],
            ),
            table(
                "affiliations",
                Some("|"),
                &[],
                vec![
                    reference("Laureate.id", Primitive::Int, true, "laureates"),
                    reference("Institution.id", Primitive::Int, true, "institutions"),
                ],
            ),
        ],
    }
}

#[test]
fn a_schema_is_written_as_its_types_its_sources_and_a_mapping_per_type_and_link() {
    let written = write(&nobel(), BASE, "nobel.shexj");
    assert!(written.left_out.is_empty(), "{:?}", written.left_out);
    let program = written.program;
    expect![[r#"
        type { Countries, Laureates, Institutions } := io.shex("nobel.shexj")
        Countries(code: Text) := "https://acme.example/id/countries/{code}"
        Laureates(id: Int) := "https://acme.example/id/laureates/{id}"
        Institutions(id: Int) := "https://acme.example/id/institutions/{id}"

        countries := io.csv("countries.csv")
        laureates := io.csv("laureates.csv")
        institutions := io.csv("institutions.csv")
        affiliations := io.csv("affiliations.csv", delimiter = "|")

        CountriesRows : Countries(countries.code) from countries
            name = countries.name

        LaureatesRows : Laureates(laureates.id) from laureates
            name = laureates.name
            born = laureates.born
            country = Countries(laureates.country)

        LaureatesInstitution : Laureates(laureates.id) from laureates.join(affiliations, on = laureates.id == affiliations."Laureate.id")
            name = laureates.name
            country = Countries(laureates.country)
            Institution = Institutions(affiliations."Institution.id")

        InstitutionsRows : Institutions(institutions.id) from institutions
            city = institutions.city
    "#]]
    .assert_eq(&program);
    assert!(syntax_errors(&program).is_empty(), "{program}");
    expect![[r#"
        {
          "@context": "http://www.w3.org/ns/shex.jsonld",
          "type": "Schema",
          "shapes": [
            {
              "type": "ShapeDecl",
              "id": "https://acme.example/vocab/Countries",
              "abstract": false,
              "shapeExpr": {
                "type": "Shape",
                "expression": {
                  "type": "TripleConstraint",
                  "predicate": "https://acme.example/vocab/name",
                  "valueExpr": {
                    "type": "NodeConstraint",
                    "datatype": "http://www.w3.org/2001/XMLSchema#string"
                  }
                }
              }
            },
            {
              "type": "ShapeDecl",
              "id": "https://acme.example/vocab/Institutions",
              "abstract": false,
              "shapeExpr": {
                "type": "Shape",
                "expression": {
                  "type": "TripleConstraint",
                  "predicate": "https://acme.example/vocab/city",
                  "valueExpr": {
                    "type": "NodeConstraint",
                    "datatype": "http://www.w3.org/2001/XMLSchema#string"
                  },
                  "min": 0,
                  "max": 1
                }
              }
            },
            {
              "type": "ShapeDecl",
              "id": "https://acme.example/vocab/Laureates",
              "abstract": false,
              "shapeExpr": {
                "type": "Shape",
                "expression": {
                  "type": "EachOf",
                  "expressions": [
                    {
                      "type": "TripleConstraint",
                      "predicate": "https://acme.example/vocab/name",
                      "valueExpr": {
                        "type": "NodeConstraint",
                        "datatype": "http://www.w3.org/2001/XMLSchema#string"
                      }
                    },
                    {
                      "type": "TripleConstraint",
                      "predicate": "https://acme.example/vocab/born",
                      "valueExpr": {
                        "type": "NodeConstraint",
                        "datatype": "http://www.w3.org/2001/XMLSchema#date"
                      },
                      "min": 0,
                      "max": 1
                    },
                    {
                      "type": "TripleConstraint",
                      "predicate": "https://acme.example/vocab/country",
                      "valueExpr": "https://acme.example/vocab/Countries"
                    },
                    {
                      "type": "TripleConstraint",
                      "predicate": "https://acme.example/vocab/Institution",
                      "valueExpr": "https://acme.example/vocab/Institutions",
                      "min": 0,
                      "max": -1
                    }
                  ]
                }
              }
            }
          ]
        }"#]]
    .assert_eq(&written.shapes);
}

#[test]
fn the_same_schema_writes_the_same_text() {
    assert_eq!(
        write(&nobel(), BASE, "n.shexj"),
        write(&nobel(), BASE, "n.shexj")
    );
    assert_eq!(
        write(&nobel(), BASE, "n.shexj"),
        write(&nobel(), "https://acme.example/", "n.shexj"),
        "a trailing slash on the base is not a second slash"
    );
}

#[test]
fn a_constructor_is_the_workspaces_prefix_the_types_words_and_the_identitys_holes() {
    let constructor = |t: TableSchema| {
        let name = format!("{}(", t.source);
        write(&Schema { tables: vec![t] }, BASE, "n.shexj")
            .program
            .lines()
            .find(|l| {
                l.to_lowercase()
                    .starts_with(&name.to_lowercase().replace('_', ""))
            })
            .expect("a constructor")
            .to_string()
    };
    assert_eq!(
        constructor(laureates(&["laureate_id", "institution_id"])),
        "Laureates(laureate_id: Int, institution_id: Int) := \
         \"https://acme.example/id/laureates/{laureate_id}/{institution_id}\""
    );
    let named = |source: &str| {
        constructor(TableSchema {
            source: source.into(),
            ..laureates(&["id"])
        })
    };
    assert_eq!(
        named("laureate_award"),
        "LaureateAward(id: Int) := \"https://acme.example/id/laureate-award/{id}\""
    );
}

#[test]
fn a_table_nothing_identifies_and_no_relation_crosses_is_left_out() {
    let mut schema = nobel();
    schema.tables.push(table(
        "log",
        None,
        &[],
        vec![
            column("at", Primitive::DateTime, true),
            reference("who", Primitive::Int, true, "laureates"),
        ],
    ));
    let written = write(&schema, BASE, "n.shexj");
    assert_eq!(written.left_out, ["log"]);
    assert!(!written.program.contains("log"), "{}", written.program);
}

/// The shapes as `fossil_shapes` reads them back.
fn read(shapes: &str) -> OutputShapes {
    ShExDescriptor::from_shex_source(shapes)
        .expect("parses")
        .to_output_shapes()
}

#[test]
fn a_relation_is_exactly_one_an_optional_one_or_a_sequence() {
    let occurs = |schema: &Schema, name: &str| {
        let shapes = read(&write(schema, BASE, "n.shexj").shapes);
        let shape = shapes
            .shapes()
            .find(|s| s.iri.ends_with("Laureates"))
            .expect("the laureates' shape");
        let p = shape
            .properties
            .iter()
            .find(|p| p.name == name)
            .expect("the relation is a property");
        p.occurs
    };
    let mut schema = nobel();
    assert_eq!(
        occurs(&schema, "country"),
        Occurs {
            min: 1,
            max: Some(1)
        }
    );
    assert_eq!(occurs(&schema, "Institution"), Occurs { min: 0, max: None });
    schema.tables[1].columns[3].required = false;
    assert_eq!(
        occurs(&schema, "country"),
        Occurs {
            min: 0,
            max: Some(1)
        }
    );
}

/// Every primitive is written as a datatype that reads back as that primitive, so the checker
/// holds a column to the type the schema gave it.
#[test]
fn every_primitive_reads_back_from_the_document() {
    let mut columns = vec![column("id", Primitive::Int, true)];
    columns.extend(
        Primitive::ALL
            .into_iter()
            .enumerate()
            .map(|(i, primitive)| column(&format!("f{i}"), primitive, true)),
    );
    let schema = Schema {
        tables: vec![table("laureates", None, &["id"], columns)],
    };
    let shapes = read(&write(&schema, BASE, "n.shexj").shapes);
    let shape = shapes.shapes().next().expect("one shape");
    for (i, primitive) in Primitive::ALL.into_iter().enumerate() {
        let p = shape
            .properties
            .iter()
            .find(|p| p.name == format!("f{i}"))
            .expect("every field is a property");
        assert_eq!(p.datatype(), Some(primitive), "{primitive}");
    }
}

// ── infer ───────────────────────────────────────────────────────────────────

/// A profiled CSV of three rows: its columns, the ones with `nulls`, and its candidate keys.
fn profiled(
    binding: &str,
    columns: &[(&str, Primitive)],
    nulls: &[&str],
    keys: &[&str],
) -> SourceProfile {
    SourceProfile {
        binding: binding.into(),
        format: Some("csv".into()),
        option: None,
        descriptor: InferredDescriptor {
            key: format!("{binding}.csv").into(),
            columns: columns
                .iter()
                .map(|(c, p)| InferredColumn {
                    name: (*c).into(),
                    primitive: *p,
                    optional: false,
                })
                .collect(),
            etag: String::new(),
        },
        rows: Some(1000),
        sampled: false,
        columns: columns
            .iter()
            .map(|(c, _)| ColumnStats {
                name: (*c).into(),
                null_count: u64::from(nulls.contains(c)),
                distinct_count: 1000,
                min_value: None,
                max_value: None,
                max_length: Some(4),
                written_as: None,
                top_values: Vec::new(),
            })
            .collect(),
        candidate_keys: keys.iter().map(|k| (*k).into()).collect(),
        sample: Vec::new(),
    }
}

fn texts<'a>(columns: &[&'a str]) -> Vec<(&'a str, Primitive)> {
    columns.iter().map(|c| (*c, Primitive::Text)).collect()
}

/// `from`'s values in `to`'s key of a thousand: spread over all of it, or `values` of them in
/// its first share.
fn inclusion(from: (&str, &str), to: (&str, &str), spread: bool) -> Inclusion {
    let at = |(source, column): (&str, &str)| ColumnRef {
        source: source.into(),
        column: column.into(),
    };
    let (values, histogram) = if spread {
        (1000, vec![1000 / BUCKETS as u64; BUCKETS])
    } else {
        let mut corner = vec![0; BUCKETS];
        corner[0] = 4;
        (4, corner)
    };
    Inclusion {
        from: at(from),
        to: at(to),
        values,
        referenced: 1000,
        span: values,
        histogram,
    }
}

fn inferred_of(profile: &Profile) -> Inferred {
    infer(profile, &Schema::default())
}

fn table_of<'a>(inferred: &'a Inferred, source: &str) -> &'a TableSchema {
    inferred
        .schema
        .tables
        .iter()
        .find(|t| t.source == source)
        .expect("a table")
}

fn decision<'a>(
    inferred: &'a Inferred,
    facet: Facet,
    column: Option<&str>,
) -> Option<&'a Decision> {
    inferred
        .decisions
        .iter()
        .find(|d| d.facet == facet && d.column.as_deref() == column)
}

#[test]
fn a_key_is_the_candidate_hopf_scores_best_and_settled_when_no_feature_disagrees() {
    // `id` is first, short and named as a key: better than `name` in every feature.
    let laureates = profiled("laureates", &texts(&["id", "name"]), &[], &["id", "name"]);
    let profile = Profile {
        sources: vec![laureates],
        ..Profile::default()
    };
    let inferred = inferred_of(&profile);
    assert_eq!(
        table_of(&inferred, "laureates").primary_key.as_deref(),
        Some(&["id".to_string()][..])
    );
    let d = decision(&inferred, Facet::PrimaryKey, None).expect("two candidates weighed");
    assert!(d.settled, "{d:?}");

    // `email` comes first, `id` is named as one: the average chooses `id`, a feature disagrees.
    let people = profiled(
        "people",
        &texts(&["email", "id", "name"]),
        &[],
        &["email", "id"],
    );
    let profile = Profile {
        sources: vec![people],
        ..Profile::default()
    };
    let inferred = inferred_of(&profile);
    assert_eq!(
        table_of(&inferred, "people").primary_key.as_deref(),
        Some(&["id".to_string()][..])
    );
    let d = decision(&inferred, Facet::PrimaryKey, None).expect("two candidates weighed");
    assert!(!d.settled, "position prefers email: {d:?}");
    let names: Vec<&str> = d.candidates[0]
        .features
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, ["cardinality", "length", "position", "suffix"]);

    // Declared, it is taken.
    let declared = Schema {
        tables: vec![TableSchema {
            source: "people".into(),
            primary_key: Some(vec!["email".into()]),
            ..TableSchema::default()
        }],
    };
    let inferred = infer(&profile, &declared);
    assert_eq!(
        table_of(&inferred, "people").primary_key.as_deref(),
        Some(&["email".to_string()][..])
    );
    assert!(inferred.decisions.is_empty(), "{:?}", inferred.decisions);
}

/// Laureates, and awards whose `laureate_id` and `share` are each every value of a laureate's id.
fn awards(share_spread: bool) -> Profile {
    let ints = |c: &'static [&'static str]| -> Vec<(&'static str, Primitive)> {
        c.iter().map(|c| (*c, Primitive::Int)).collect()
    };
    let laureates = ints(&["id"]);
    let awards = ints(&["id", "laureate_id", "share"]);
    Profile {
        sources: vec![
            profiled("laureates", &laureates, &[], &["id"]),
            profiled("awards", &awards, &[], &["id"]),
        ],
        inclusions: vec![
            inclusion(("awards", "laureate_id"), ("laureates", "id"), true),
            inclusion(("awards", "share"), ("laureates", "id"), share_spread),
        ],
        ..Profile::default()
    }
}

#[test]
fn a_column_named_for_a_table_and_spread_over_its_key_references_it_and_settles() {
    let inferred = inferred_of(&awards(false));
    let laureate = table_of(&inferred, "awards")
        .columns
        .iter()
        .find(|c| c.name == "laureate_id")
        .expect("a column");
    assert_eq!(laureate.references, Some(Some("laureates".into())));
    let d = decision(&inferred, Facet::References, Some("laureate_id")).expect("weighed");
    assert!(d.settled, "{d:?}");
}

#[test]
fn four_values_in_a_corner_of_a_key_its_name_does_not_point_to_are_a_value() {
    let inferred = inferred_of(&awards(false));
    let share = table_of(&inferred, "awards")
        .columns
        .iter()
        .find(|c| c.name == "share")
        .expect("a column");
    assert_eq!(share.references, Some(None), "a value, not a laureate");
    let d = decision(&inferred, Facet::References, Some("share")).expect("weighed");
    assert!(d.settled, "name and data agree it is none: {d:?}");
    assert_eq!(d.candidates[0].value, Vec::<String>::new());
    let written = write(&inferred.schema, BASE, "n.shexj").program;
    assert!(written.contains("share = awards.share"), "{written}");
}

#[test]
fn a_column_spread_over_a_key_its_name_does_not_point_to_is_asked() {
    let inferred = inferred_of(&awards(true));
    let d = decision(&inferred, Facet::References, Some("share")).expect("weighed");
    assert!(
        !d.settled,
        "the data says a reference, the name says none: {d:?}"
    );
}

#[test]
fn a_reference_declared_none_is_a_value() {
    let declared = Schema {
        tables: vec![TableSchema {
            source: "awards".into(),
            columns: vec![Column {
                name: "laureate_id".into(),
                references: Some(None),
                ..Column::default()
            }],
            ..TableSchema::default()
        }],
    };
    let inferred = infer(&awards(false), &declared);
    let laureate = table_of(&inferred, "awards")
        .columns
        .iter()
        .find(|c| c.name == "laureate_id")
        .expect("a column");
    assert_eq!(laureate.references, Some(None));
    assert!(decision(&inferred, Facet::References, Some("laureate_id")).is_none());
    let json: Schema = serde_json::from_str(
        r#"{"tables":[{"source":"awards","columns":[{"name":"laureate_id","references":null}]}]}"#,
    )
    .expect("a declaration");
    assert_eq!(json, declared, "null is declared none, absent is inferred");
}

/// People, institutions, and a link file between them holding `more` besides its two ends.
fn affiliations(more: &[&str]) -> Profile {
    let mut columns = vec![
        ("person_id", Primitive::Int),
        ("institution_id", Primitive::Int),
    ];
    columns.extend(more.iter().map(|c| (*c, Primitive::Text)));
    Profile {
        sources: vec![
            profiled("people", &[("id", Primitive::Int)], &[], &["id"]),
            profiled("institutions", &[("id", Primitive::Int)], &[], &["id"]),
            profiled("affiliations", &columns, &[], &[]),
        ],
        inclusions: vec![
            inclusion(("affiliations", "person_id"), ("people", "id"), true),
            inclusion(
                ("affiliations", "institution_id"),
                ("institutions", "id"),
                true,
            ),
        ],
        ..Profile::default()
    }
}

#[test]
fn a_link_file_of_two_columns_is_a_relation_and_one_holding_more_is_asked() {
    let inferred = inferred_of(&affiliations(&[]));
    assert_eq!(
        table_of(&inferred, "affiliations").primary_key,
        Some(vec![])
    );
    assert!(decision(&inferred, Facet::PrimaryKey, None).is_none());
    let program = write(&inferred.schema, BASE, "n.shexj").program;
    assert!(
        program.contains("from people.join(affiliations"),
        "{program}"
    );

    let inferred = inferred_of(&affiliations(&["since"]));
    assert_eq!(
        table_of(&inferred, "affiliations").primary_key,
        Some(vec!["person_id".into(), "institution_id".into()]),
        "a type of its own reads `since`"
    );
    let d = decision(&inferred, Facet::PrimaryKey, None).expect("asked");
    assert!(!d.settled);
    assert_eq!(
        d.candidates[1].value,
        Vec::<String>::new(),
        "or only the link"
    );
}

#[test]
fn two_columns_whose_words_make_one_name_are_asked_and_never_suffixed() {
    let profile = Profile {
        sources: vec![profiled(
            "orders",
            &texts(&["id", "order date", "order_date"]),
            &[],
            &["id"],
        )],
        ..Profile::default()
    };
    let inferred = inferred_of(&profile);
    let d = decision(&inferred, Facet::Name, Some("order_date")).expect("asked");
    let kept: Vec<&str> = d.candidates.iter().map(|c| c.value[0].as_str()).collect();
    assert_eq!(kept, ["order date", "order_date"]);
    let suppressed: Vec<Option<bool>> = table_of(&inferred, "orders")
        .columns
        .iter()
        .map(|c| c.suppress_output)
        .collect();
    assert_eq!(suppressed, [None, Some(false), Some(true)]);
    let program = write(&inferred.schema, BASE, "n.shexj").program;
    assert!(
        program.contains("order_date = orders.\"order date\""),
        "{program}"
    );
    assert!(!program.contains("orders.order_date"), "{program}");
}

#[test]
fn a_column_of_four_digit_integers_named_a_year_is_asked_at_g_year() {
    let mut awards = profiled(
        "awards",
        &[("id", Primitive::Int), ("year", Primitive::Int)],
        &[],
        &["id"],
    );
    awards.columns[1].min_value = Some("1901".into());
    awards.columns[1].max_value = Some("2023".into());
    let profile = Profile {
        sources: vec![awards],
        ..Profile::default()
    };
    let inferred = inferred_of(&profile);
    let year = &table_of(&inferred, "awards").columns[1];
    assert_eq!(
        year.datatype.as_ref().map(Xsd::as_str),
        Some("http://www.w3.org/2001/XMLSchema#gYear")
    );
    let d = decision(&inferred, Facet::Datatype, Some("year")).expect("asked");
    assert!(!d.settled);
}
