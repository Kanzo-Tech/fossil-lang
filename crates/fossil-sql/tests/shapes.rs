//! **The document written for the declared types says what they say.** Each
//! program's declared types are written as `ShExC` ([`fossil_shapes::shex::encode`]),
//! the text read back by the `ShEx` decoder, and the two vocabularies compared
//! shape by shape: predicates, terms, destinations, counts, language ranges and
//! annotations.
//!
//! # What it does NOT prove
//!
//! - **A field's name.** A document has no place for it, so a decoder names a
//!   property by its predicate's local name; `declared` has a field (`handle`,
//!   `shop:name`) where the two differ, and that one difference is asserted.
//! - **That a reader outside fossil accepts the text.** rudof's parser is the
//!   reader here, and it is the one `graphar-rdf` uses.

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

/// The declared vocabulary, the generated text, and what the decoder reads of it.
fn round_trip(name: &str) -> (OutputShapes, String, OutputShapes) {
    let (db, file) = open(&program(name));
    let declared = fossil_hir::lower::lower_to_hir(&db, file)
        .declared(&db)
        .clone();
    let generated = fossil_shapes::shex::encode(&declared);
    let read = fossil_shapes::shex::ShExDescriptor::from_shex_source(&generated)
        .unwrap_or_else(|e| {
            panic!("{name}: the generated document does not parse: {e:?}\n{generated}")
        })
        .to_output_shapes();
    (declared, generated, read)
}

fn assert_round_trip(name: &str) -> String {
    let (declared, generated, read) = round_trip(name);
    assert!(
        read.rejections().is_empty(),
        "{name}: {:?}",
        read.rejections()
    );
    assert_eq!(
        declared.shapes().count(),
        read.shapes().count(),
        "{name}\n{generated}"
    );
    for shape in declared.shapes() {
        let back = read
            .lookup(&shape.iri)
            .unwrap_or_else(|| panic!("{name}: {} is not in\n{generated}", shape.iri));
        assert_eq!(shape.annotations, back.annotations, "{name}: {}", shape.iri);
        let ours: Vec<_> = shape.properties.iter().map(said).collect();
        let theirs: Vec<_> = back.properties.iter().map(said).collect();
        assert_eq!(ours, theirs, "{name}: {}\n{generated}", shape.iri);
    }
    generated
}

#[test]
fn a_declared_type_reads_back_as_it_was_declared() {
    assert_round_trip("declared");
}

#[test]
fn annotations_and_language_ranges_read_back() {
    assert_round_trip("labels");
}

/// The one thing a document loses: `handle` is `shop:name`, and a decoder can
/// only call it `name`.
#[test]
fn a_field_named_apart_from_its_predicate_loses_its_name() {
    let (declared, _, read) = round_trip("declared");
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

/// A declared type with one mapping, its source described as the editor
/// describes it.
const PEOPLE: &str = "\
@iri(\"https://schema.org/Person\")
type Person
    @iri(\"https://schema.org/name\")  name: String

Row := io.csv(\"people.csv\")

People : Person from Row
    @subject = \"https://ex.org/person/{Row.id}\"
    name     = Row.name
";

#[test]
fn the_artefact_carries_the_generated_document() {
    use fossil_base::test_support::register_inferred;
    use fossil_graph_schema::Primitive;
    let system: Arc<dyn System> = Arc::new(NativeSystem::with_providers(
        fossil_hir::providers::PROVIDERS,
    ));
    let mut db = FossilDb::new(system);
    let file = SourceFile::new(&db, PEOPLE.to_string(), "people.fossil".to_string());
    register_inferred(
        &mut db,
        "people.csv",
        &[("id", Primitive::Integer), ("name", Primitive::STRING)],
    );
    let artefact = artefact(&db, file).expect("the program compiles");
    let [document] = artefact.shapes.as_slice() else {
        panic!("one document: {:?}", artefact.shapes);
    };
    assert!(document.generated);
    assert_eq!(document.language, Some(ShapeLanguage::ShEx));
    assert_eq!(document.location, "people.shex");
    expect_test::expect![[r"
        PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
        PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
        PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

        <https://schema.org/Person> {
          <https://schema.org/name> xsd:string
        }
    "]]
    .assert_eq(&document.text);
}

#[test]
fn the_labels_document_as_written() {
    expect_test::expect_file!["shapes/labels.shex"].assert_eq(&assert_round_trip("labels"));
}
