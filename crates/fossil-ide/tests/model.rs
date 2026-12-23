// `{laureates.id}` is fossil's interpolation hole, not a Rust format argument.
#![allow(clippy::literal_string_with_formatting_args)]

//! The program a model implies, in its one layout. That it compiles and runs over real files is
//! `fossil-sql`'s `tests/written.rs`; here is what it says.

use std::collections::HashMap;
use std::sync::Arc;

use expect_test::expect;
use fossil_base::sources::{InferredColumn, InferredDescriptor};
use fossil_base::test_support::NativeSystem;
use fossil_base::{FossilDb, SourceFile, System};
use fossil_graph_schema::{Occurs, OutputShapes, Primitive};
use fossil_ide::model::{
    Inferred, Model, ModelEdge, ModelField, ModelSource, ModelType, infer, write,
};
use fossil_profile::{ColumnRef, ColumnStats, Inclusion, Profile, SourceProfile};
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

fn source(name: &str, reference: &str, option: Option<&str>) -> ModelSource {
    ModelSource {
        name: name.into(),
        format: "csv".into(),
        reference: reference.into(),
        option: option.map(Into::into),
        types: std::collections::BTreeMap::new(),
    }
}

fn field(name: &str, column: &str, primitive: Primitive, optional: bool) -> ModelField {
    ModelField {
        name: name.into(),
        column: column.into(),
        primitive,
        datatype: None,
        optional,
    }
}

/// The parameter an identity column fills.
fn key(column: &str, primitive: Primitive) -> ModelField {
    field(column, column, primitive, false)
}

fn laureates(identity: &[&str]) -> ModelType {
    ModelType {
        name: "Laureates".into(),
        source: "laureates".into(),
        identity: identity.iter().map(|c| key(c, Primitive::Int)).collect(),
        fields: vec![
            field("name", "name", Primitive::Text, false),
            field("born", "born", Primitive::Date, true),
        ],
    }
}

/// Laureates born in a country, affiliated with institutions through a link file whose headers
/// are not names.
fn nobel() -> Model {
    Model {
        sources: vec![
            source("countries", "countries.csv", None),
            source("laureates", "laureates.csv", None),
            source("institutions", "institutions.csv", None),
            source("affiliations", "affiliations.csv", Some("|")),
        ],
        types: vec![
            ModelType {
                name: "Countries".into(),
                source: "countries".into(),
                identity: vec![key("code", Primitive::Text)],
                fields: vec![field("name", "name", Primitive::Text, false)],
            },
            laureates(&["id"]),
            ModelType {
                name: "Institutions".into(),
                source: "institutions".into(),
                identity: vec![key("id", Primitive::Int)],
                fields: vec![field("city", "city", Primitive::Text, true)],
            },
        ],
        edges: vec![
            ModelEdge {
                name: "country".into(),
                from: "Laureates".into(),
                to: "Countries".into(),
                on: "laureates".into(),
                column: "country".into(),
                join: None,
                many: false,
                optional: false,
            },
            ModelEdge {
                name: "affiliation".into(),
                from: "Laureates".into(),
                to: "Institutions".into(),
                on: "affiliations".into(),
                column: "Institution.id".into(),
                join: Some("Laureate.id".into()),
                many: true,
                optional: false,
            },
        ],
    }
}

#[test]
fn a_model_is_written_as_its_types_its_sources_and_a_mapping_per_type_and_link() {
    let written = write(&nobel(), BASE, "nobel.shexj");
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

        LaureatesAffiliation : Laureates(laureates.id) from laureates.join(affiliations, on = laureates.id == affiliations."Laureate.id")
            name = laureates.name
            country = Countries(laureates.country)
            affiliation = Institutions(affiliations."Institution.id")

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
                      "predicate": "https://acme.example/vocab/affiliation",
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
fn the_same_model_writes_the_same_text() {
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
    let constructor = |t: ModelType| {
        let name = format!("{}(", t.name);
        let model = Model {
            sources: vec![],
            types: vec![t],
            edges: vec![],
        };
        write(&model, BASE, "n.shexj")
            .program
            .lines()
            .find(|l| l.starts_with(&name))
            .expect("a constructor")
            .to_string()
    };
    assert_eq!(
        constructor(laureates(&["laureate_id", "institution_id"])),
        "Laureates(laureate_id: Int, institution_id: Int) := \
         \"https://acme.example/id/laureates/{laureate_id}/{institution_id}\""
    );
    let named = |name: &str| {
        constructor(ModelType {
            name: name.into(),
            ..laureates(&["id"])
        })
    };
    assert_eq!(
        named("LaureateAward"),
        "LaureateAward(id: Int) := \"https://acme.example/id/laureate-award/{id}\""
    );
    assert_eq!(
        named("birth_date.2nd"),
        "birth_date.2nd(id: Int) := \"https://acme.example/id/birth-date-2nd/{id}\""
    );
}

/// The shapes as `fossil_shapes` reads them back.
fn read(shapes: &str) -> OutputShapes {
    ShExDescriptor::from_shex_source(shapes)
        .expect("parses")
        .to_output_shapes()
}

#[test]
fn a_relation_is_exactly_one_an_optional_one_or_a_sequence() {
    let occurs = |many, optional| {
        let model = Model {
            sources: vec![],
            types: vec![laureates(&["id"])],
            edges: vec![ModelEdge {
                many,
                optional,
                ..nobel().edges[0].clone()
            }],
        };
        let shapes = read(&write(&model, BASE, "n.shexj").shapes);
        let shape = shapes.shapes().next().expect("one shape");
        let country = shape
            .properties
            .iter()
            .find(|p| p.name == "country")
            .expect("the relation is a property");
        assert_eq!(country.targets, ["https://acme.example/vocab/Countries"]);
        country.occurs
    };
    assert_eq!(
        occurs(false, false),
        Occurs {
            min: 1,
            max: Some(1)
        }
    );
    assert_eq!(
        occurs(false, true),
        Occurs {
            min: 0,
            max: Some(1)
        }
    );
    assert_eq!(occurs(true, false), Occurs { min: 0, max: None });
    assert_eq!(occurs(true, true), Occurs { min: 0, max: None });
}

/// Every primitive is written as a datatype that reads back as that primitive, so the checker
/// holds a column to the type the model gave its field.
#[test]
fn every_primitive_reads_back_from_the_document() {
    let fields: Vec<ModelField> = Primitive::ALL
        .into_iter()
        .enumerate()
        .map(|(i, primitive)| field(&format!("f{i}"), "c", primitive, false))
        .collect();
    let model = Model {
        sources: vec![],
        types: vec![ModelType {
            fields,
            ..laureates(&["id"])
        }],
        edges: Vec::new(),
    };
    let shapes = read(&write(&model, BASE, "n.shexj").shapes);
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

/// A profiled CSV: its columns, the ones with `nulls`, and its candidate keys.
fn profiled(binding: &str, columns: &[&str], nulls: &[&str], keys: &[&str]) -> SourceProfile {
    SourceProfile {
        binding: binding.into(),
        format: Some("csv".into()),
        option: None,
        descriptor: InferredDescriptor {
            key: format!("{binding}.csv").into(),
            columns: columns
                .iter()
                .map(|c| InferredColumn {
                    name: (*c).into(),
                    primitive: Primitive::Text,
                    optional: false,
                })
                .collect(),
            etag: String::new(),
        },
        rows: Some(3),
        sampled: false,
        columns: columns
            .iter()
            .map(|c| ColumnStats {
                name: (*c).into(),
                null_count: u64::from(nulls.contains(c)),
                distinct_count: 3,
                min_value: None,
                max_value: None,
                written_as: None,
                top_values: Vec::new(),
            })
            .collect(),
        candidate_keys: keys.iter().map(|k| (*k).into()).collect(),
        sample: Vec::new(),
    }
}

fn inclusion(from: (&str, &str), to: (&str, &str)) -> Inclusion {
    Inclusion {
        from: ColumnRef {
            source: from.0.into(),
            column: from.1.into(),
        },
        to: ColumnRef {
            source: to.0.into(),
            column: to.1.into(),
        },
    }
}

fn inferred(profile: &Profile, choices: &[(&str, &str)]) -> Inferred {
    let choices: HashMap<String, String> = choices
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    infer(profile, &choices)
}

fn fields(t: &ModelType) -> Vec<&str> {
    t.fields.iter().map(|f| f.name.as_str()).collect()
}

/// The columns of a type's identity.
fn identity(t: &ModelType) -> Vec<&str> {
    t.identity.iter().map(|k| k.column.as_str()).collect()
}

#[test]
fn a_key_is_asked_only_where_no_inclusion_lands_on_one() {
    let people = || profiled("people", &["email", "id", "name"], &[], &["email", "id"]);
    let profile = Profile {
        sources: vec![people()],
        ..Profile::default()
    };
    let Inferred { model, ambiguities } = inferred(&profile, &[]);
    assert_eq!(ambiguities.len(), 1);
    assert_eq!(ambiguities[0].id, "key/people");
    assert_eq!(ambiguities[0].options, ["email", "id"]);
    assert_eq!(ambiguities[0].chosen, "email");
    assert_eq!(identity(&model.types[0]), ["email"]);
    assert_eq!(fields(&model.types[0]), ["id", "name"]);

    let model = inferred(&profile, &[("key/people", "id")]).model;
    assert_eq!(identity(&model.types[0]), ["id"]);
    assert_eq!(fields(&model.types[0]), ["email", "name"]);
    assert_eq!(
        identity(&inferred(&profile, &[("key/people", "name")]).model.types[0]),
        ["email"],
        "a choice that is not an option is not taken"
    );

    let fixed = Profile {
        sources: vec![
            people(),
            profiled("posts", &["slug", "author"], &[], &["slug"]),
        ],
        inclusions: vec![inclusion(("posts", "author"), ("people", "id"))],
        ..Profile::default()
    };
    let Inferred { model, ambiguities } = inferred(&fixed, &[]);
    assert!(ambiguities.is_empty(), "{ambiguities:?}");
    assert_eq!(identity(&model.types[0]), ["id"]);
}

#[test]
fn a_type_is_its_binding_in_pascal_case_and_a_relation_its_column_without_its_id() {
    let profile = Profile {
        sources: vec![
            profiled(
                "nobel_prizes",
                &["id", "country_id"],
                &["country_id"],
                &["id"],
            ),
            profiled("countries", &["code"], &[], &["code"]),
        ],
        inclusions: vec![inclusion(
            ("nobel_prizes", "country_id"),
            ("countries", "code"),
        )],
        ..Profile::default()
    };
    let model = inferred(&profile, &[]).model;
    assert_eq!(model.types[0].name, "NobelPrizes");
    assert_eq!(model.edges[0].name, "country");
    assert!(
        model.edges[0].optional,
        "a column with nulls is an optional relation"
    );
    assert!(fields(&model.types[0]).is_empty());

    let taken = Profile {
        sources: vec![
            profiled(
                "nobel_prizes",
                &["id", "country", "country_id"],
                &[],
                &["id"],
            ),
            profiled("countries", &["code"], &[], &["code"]),
        ],
        ..profile
    };
    let model = inferred(&taken, &[]).model;
    assert_eq!(fields(&model.types[0]), ["country"]);
    assert_eq!(
        model.edges[0].name, "country_id",
        "a relation whose short name a field holds keeps its column's"
    );
}

#[test]
fn two_columns_whose_words_make_one_name_are_asked_and_never_suffixed() {
    let profile = Profile {
        sources: vec![profiled(
            "orders",
            &["id", "order date", "order_date"],
            &[],
            &["id"],
        )],
        ..Profile::default()
    };
    let Inferred { model, ambiguities } = inferred(&profile, &[]);
    assert_eq!(ambiguities[0].id, "name/Orders/order_date");
    assert_eq!(ambiguities[0].options, ["order date", "order_date"]);
    let columns =
        |m: &Model| -> Vec<String> { m.types[0].fields.iter().map(|f| f.column.clone()).collect() };
    assert_eq!(columns(&model), ["order date"]);
    let model = inferred(&profile, &[("name/Orders/order_date", "order_date")]).model;
    assert_eq!(columns(&model), ["order_date"]);
}

#[test]
fn a_source_nothing_identifies_is_left_out_and_not_bound() {
    let profile = Profile {
        sources: vec![
            profiled("people", &["id"], &[], &["id"]),
            profiled("log", &["at", "who"], &[], &[]),
        ],
        inclusions: vec![inclusion(("log", "who"), ("people", "id"))],
        ..Profile::default()
    };
    let Inferred { model, ambiguities } = inferred(&profile, &[]);
    assert!(ambiguities.is_empty());
    let bound: Vec<&str> = model.sources.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(bound, ["people"]);
    assert!(model.edges.is_empty());
}
