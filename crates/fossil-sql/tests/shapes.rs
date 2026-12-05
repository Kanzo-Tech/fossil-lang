//! **The documents written for the declared types say what they say, and say
//! the same.** Each program's declared types are written as `ShExC`
//! ([`fossil_shapes::shex::encode()`]) and as SHACL
//! ([`fossil_shapes::shacl::encode()`]), each text read back by its own
//! decoder, and the vocabularies compared shape by shape with the declared one
//! and with each other: predicates, terms, destinations, counts, language
//! ranges and annotations. The second comparison is the interoperability the
//! two documents exist for: a reader of either gets one vocabulary.
//!
//! # What it does NOT prove
//!
//! - **A field's name.** A document has no place for it, so a decoder names a
//!   property by its predicate's local name; `declared` has a field (`handle`,
//!   `shop:name`) where the two differ, and that one difference is asserted.
//! - **That a reader outside fossil accepts the text.** rudof's parsers are the
//!   readers here, and they are the ones `graphar-rdf` uses.
//! - **What a decoder does not read**: `sh:severity`, and an `IMPORT`'s
//!   document. Both are asserted on the text.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fossil_base::test_support::NativeSystem;
use fossil_base::{FossilDb, SourceFile, System};
use fossil_graph_schema::{OutputShapes, PropertyConstraint};
use fossil_sql::{ShapeLanguage, artefact};

fn program(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/programs")
        .join(name)
        .join(format!("{name}.fossil"))
}

/// The program at `path` on a host with the whole provider registry, every
/// shape document it names read from disk.
fn open(path: &Path) -> (FossilDb, SourceFile) {
    let text = std::fs::read_to_string(path).expect("the program");
    let system: Arc<dyn System> = Arc::new(NativeSystem::with_providers(
        fossil_hir::providers::PROVIDERS,
    ));
    let mut db = FossilDb::new(system);
    let file = SourceFile::new(&db, text, path.to_string_lossy().into_owned());
    fossil_hir::documents::register_missing_documents(&mut db, file, &|db, location| {
        db.system()
            .read_file(Path::new(location))
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    });
    (db, file)
}

/// What survives a document: everything but the name and the span.
fn said(p: &PropertyConstraint) -> PropertyConstraint {
    PropertyConstraint {
        name: String::new(),
        span: None,
        ..p.clone()
    }
}

/// A shape language, as the test writes and reads it.
#[derive(Clone, Copy, Debug)]
enum Language {
    ShEx,
    Shacl,
}

fn encode(language: Language, shapes: &OutputShapes) -> String {
    match language {
        Language::ShEx => fossil_shapes::shex::encode(shapes, &[]),
        Language::Shacl => fossil_shapes::shacl::encode(shapes, &|_, _| None),
    }
}

fn decode(language: Language, text: &str) -> OutputShapes {
    match language {
        Language::ShEx => fossil_shapes::shex::ShExDescriptor::from_shex_source(text)
            .unwrap_or_else(|e| panic!("the generated ShEx does not parse: {e:?}\n{text}"))
            .to_output_shapes(),
        Language::Shacl => fossil_shapes::shacl::decode_shacl("generated.shacl.ttl", text)
            .unwrap_or_else(|e| panic!("the generated SHACL does not parse: {e:?}\n{text}")),
    }
}

fn declared(name: &str) -> OutputShapes {
    let (db, file) = open(&program(name));
    fossil_hir::lower::lower_to_hir(&db, file)
        .declared(&db)
        .clone()
}

/// The declared vocabulary, the generated text, and what the decoder reads of it.
fn round_trip(name: &str, language: Language) -> (OutputShapes, String, OutputShapes) {
    let declared = declared(name);
    let generated = encode(language, &declared);
    let read = decode(language, &generated);
    (declared, generated, read)
}

/// `a` and `b` say the same, shape by shape, but for names and spans.
fn assert_same(a: &OutputShapes, b: &OutputShapes, context: &str) {
    assert!(b.rejections().is_empty(), "{context}: {:?}", b.rejections());
    assert_eq!(a.shapes().count(), b.shapes().count(), "{context}");
    for shape in a.shapes() {
        let back = b
            .lookup(&shape.iri)
            .unwrap_or_else(|| panic!("{context}: {} is missing", shape.iri));
        assert_eq!(
            shape.annotations, back.annotations,
            "{context}: {}",
            shape.iri
        );
        let ours: Vec<_> = shape.properties.iter().map(said).collect();
        let theirs: Vec<_> = back.properties.iter().map(said).collect();
        assert_eq!(ours, theirs, "{context}: {}", shape.iri);
    }
}

fn assert_round_trip(name: &str, language: Language) -> String {
    let (declared, generated, read) = round_trip(name, language);
    assert_same(
        &declared,
        &read,
        &format!("{name} as {language:?}\n{generated}"),
    );
    generated
}

#[test]
fn a_declared_type_reads_back_as_it_was_declared() {
    assert_round_trip("declared", Language::ShEx);
    assert_round_trip("declared", Language::Shacl);
}

#[test]
fn annotations_and_language_ranges_read_back() {
    assert_round_trip("labels", Language::ShEx);
    assert_round_trip("labels", Language::Shacl);
}

/// A reader of either document gets one vocabulary: the `ShEx` decoder's
/// reading of the one and the SHACL decoder's of the other are the same.
#[test]
fn the_shex_and_the_shacl_say_the_same() {
    for name in ["declared", "labels"] {
        let shapes = declared(name);
        let shex = encode(Language::ShEx, &shapes);
        let shacl = encode(Language::Shacl, &shapes);
        assert_same(
            &decode(Language::ShEx, &shex),
            &decode(Language::Shacl, &shacl),
            &format!("{name}\n{shex}\n{shacl}"),
        );
    }
}

/// The one thing a document loses: `handle` is `shop:name`, and a decoder can
/// only call it `name`.
#[test]
fn a_field_named_apart_from_its_predicate_loses_its_name() {
    let (declared, _, read) = round_trip("declared", Language::ShEx);
    let name_of = |shapes: &OutputShapes, predicate: &str| {
        shapes
            .shapes()
            .flat_map(|s| &s.properties)
            .find(|p| p.predicate == predicate)
            .map(|p| p.name.clone())
    };
    let predicate = "https://shop.example/vocab/name";
    assert_eq!(name_of(&declared, predicate).as_deref(), Some("handle"));
    assert_eq!(name_of(&read, predicate).as_deref(), Some("name"));
}

/// A declared type with one mapping and a reference to a shape a document
/// holds, its source described as the editor describes it.
const PEOPLE: &str = "\
type { Place } := io.shex(\"places.shex\")

@iri(\"https://schema.org/Person\")
type Person
    @iri(\"https://schema.org/name\")   @severity(warning)  name: String
    @iri(\"https://schema.org/home\")   home: Option<Ref<Place>>

Row := io.csv(\"people.csv\")

People : Person from Row
    @subject = \"https://ex.org/person/{Row.id}\"
    name     = Row.name
";

const PLACES: &str = "\
PREFIX geo: <https://geo.example/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

geo:Place {
  geo:name xsd:string
}
";

#[test]
fn the_artefact_carries_the_generated_documents() {
    use fossil_base::test_support::register_inferred;
    use fossil_graph_schema::Primitive;
    let system: Arc<dyn System> = Arc::new(NativeSystem::with_providers(
        fossil_hir::providers::PROVIDERS,
    ));
    let mut db = FossilDb::new(system);
    let file = SourceFile::new(&db, PEOPLE.to_string(), "people.fossil".to_string());
    fossil_hir::documents::register_missing_documents(&mut db, file, &|_, location| {
        location
            .ends_with("places.shex")
            .then(|| PLACES.to_string())
    });
    register_inferred(
        &mut db,
        "people.csv",
        &[("id", Primitive::Integer), ("name", Primitive::STRING)],
    );
    let artefact = artefact(&db, file).expect("the program compiles");
    let [places, shex, shacl] = artefact.shapes.as_slice() else {
        panic!("three documents: {:?}", artefact.shapes);
    };
    assert!(!places.generated);
    assert!(shex.generated && shacl.generated);
    assert_eq!(shex.language, Some(ShapeLanguage::ShEx));
    assert_eq!(shex.location, "people.shex");
    assert_eq!(shacl.language, Some(ShapeLanguage::Shacl));
    assert_eq!(shacl.location, "people.shacl.ttl");
    expect_test::expect![[r"
        PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
        PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
        PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        IMPORT <places.shex>

        <https://schema.org/Person> {
          <https://schema.org/name> xsd:string ;
          <https://schema.org/home> @<https://geo.example/Place> ?
        }
    "]]
    .assert_eq(&shex.text);
    expect_test::expect![[r"
        PREFIX sh: <http://www.w3.org/ns/shacl#>
        PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
        PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
        PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

        <https://schema.org/Person> a sh:NodeShape ;
            sh:targetClass <https://schema.org/Person> ;
            sh:property [
                sh:path <https://schema.org/name> ;
                sh:order 0 ;
                sh:datatype xsd:string ;
                sh:minCount 1 ;
                sh:maxCount 1 ;
                sh:severity sh:Warning
            ] ;
            sh:property [
                sh:path <https://schema.org/home> ;
                sh:order 1 ;
                sh:node <https://geo.example/Place> ;
                sh:maxCount 1
            ] .
    "]]
    .assert_eq(&shacl.text);
    // The `IMPORT` parses, and both documents still say one thing.
    assert_same(
        &decode(Language::ShEx, &shex.text),
        &decode(Language::Shacl, &shacl.text),
        "people",
    );
}

#[test]
fn the_labels_documents_as_written() {
    expect_test::expect_file!["shapes/labels.shex"]
        .assert_eq(&assert_round_trip("labels", Language::ShEx));
    expect_test::expect_file!["shapes/labels.shacl.ttl"]
        .assert_eq(&assert_round_trip("labels", Language::Shacl));
}
