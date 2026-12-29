//! What the one drain answers that a per-mapping loop cannot.
//!
//! [`fossil_mir::program_diagnostics`] exists because the question «what is
//! wrong with this program» must have one answer, and a host's per-mapping loop
//! gives a smaller one. Each test below is one class of diagnostic such a loop
//! cannot reach, phrased as the user-visible consequence rather than as the
//! query that produces it.
//!
//! **What this file cannot prove:** that any diagnostic here is the RIGHT
//! diagnostic. It asserts reachability — that the drain gets to a message at
//! all — because unreachability is the failure it exists against, and every
//! message's own wording is fixed where it is emitted (`fossil-syntax`'s
//! recovery corpus, `fossil-hir`'s diagnostic corpus). It also does not prove
//! the hosts keep calling it: nothing stops someone writing a loop of their
//! own. What makes that visible is that there is one `pub fn`, not a test.

// `{Row.id}` is fossil's interpolation hole, not a Rust format argument.
#![allow(clippy::literal_string_with_formatting_args)]

use fossil_base::test_support;
use fossil_graph_schema::Problem;
use fossil_mir::program_diagnostics;

/// One un-narrowed `name` predicate — enough for a mapping to type-check.
const SHAPE: &str = "\
shape https://example.org/Person
prop https://example.org/name - 1 1
";

/// A constructor whose two holes nothing an IRI escapes separates: one file,
/// one mistake, and a mapping-keyed drain never reaches the item it is in.
const NOT_INJECTIVE: &str = "\
type { Person } := io.shex(\"p.shex\")
Person(a: Text, b: Text) := \"https://example.org/person/{a}-{b}\"

A := io.csv(\"a.csv\")

First : Person(A.a, A.b) from A
    name = A.name
";

/// A top-level binding naming a constructor no host installs, in a file with a
/// perfectly good mapping beside it. `lower_to_hir` raises this, and
/// `lower_to_hir` is not in `def_map`'s dependency subtree.
const BAD_PROVIDER: &str = "\
type { Person } := io.shex(\"p.shex\")
Person(id: Text) := \"https://example.org/person/{id}\"

Rows := io.nonesuch(\"rows.xyz\")
Users := io.csv(\"users.csv\")

People : Person(Users.id) from Users
    name = Users.name
";

/// Garbage. The parser recovers no mapping at all, so a per-mapping loop runs
/// zero times and reports a clean file.
const NO_MAPPING: &str = "@@@ ??? := := :=\n";

fn diagnose(program: &str) -> Vec<Problem> {
    let (db, file) = test_support::db_with_document_at("t.fossil", program, "p.shex", SHAPE);
    program_diagnostics(&db, file)
        .into_iter()
        .map(|d| d.problem)
        .collect()
}

fn names_nonesuch(p: &Problem) -> bool {
    matches!(p, Problem::UnknownProvider { constructor } if constructor == "io.nonesuch")
}

/// **The parse errors were present and unreachable.** A per-mapping loop never
/// reaches `parse`, so a file with no mapping had them computed and never
/// read. An editor showed a clean document for a file that does not parse.
#[test]
fn a_file_the_parser_recovered_no_mapping_from_still_reports() {
    let (db, file) = test_support::db_with_document_at("t.fossil", NO_MAPPING, "p.shex", SHAPE);
    assert!(
        fossil_hir::def_map::def_map(&db, file)
            .mappings(&db)
            .is_empty(),
        "the fixture must actually yield no mapping, or it proves nothing"
    );
    assert!(
        !program_diagnostics(&db, file).is_empty(),
        "a file that does not parse must not report clean"
    );
}

/// **A top-level binding's own diagnostics are not a mapping's.** They come out
/// of `lower_to_hir`, which a `def_map`-keyed drain never reaches and a
/// mapping-keyed one reaches only by accident.
#[test]
fn a_binding_that_names_no_provider_is_reported_beside_a_healthy_mapping() {
    let messages = diagnose(BAD_PROVIDER);
    assert!(
        messages.iter().any(names_nonesuch),
        "the binding names a constructor no host installs and nothing said so; got {messages:?}"
    );
}

/// **A constructor is a fact about the FILE.** It is a top-level item, so only
/// a file-keyed query reads it, and a constructor that names two rows one way
/// is two entities where there were two — reported.
#[test]
fn a_constructor_that_is_not_injective_is_reported() {
    let messages = diagnose(NOT_INJECTIVE);
    assert!(
        messages
            .iter()
            .any(|p| matches!(p, Problem::NotInjective { .. })),
        "a constructor that is not injective must be reported; got {messages:?}"
    );
}

/// **One mistake, printed once.** The file-keyed queries sit in every mapping's
/// dependency subtree, so before the dedup a program with N mappings reported
/// each top-level mistake N times. `BAD_PROVIDER` has one bad binding and one
/// mapping; this asserts the general rule at the smallest size that can fail,
/// by counting occurrences of the one message rather than the length of the
/// list.
#[test]
fn a_file_level_mistake_is_reported_once_not_once_per_mapping() {
    let messages = diagnose(BAD_PROVIDER);
    let about_binding = messages.iter().filter(|p| names_nonesuch(p)).count();
    assert_eq!(
        about_binding, 1,
        "one mistake about one binding, reported once; got {messages:?}"
    );
}

/// And the converse the dedup must not break: two DIFFERENT places with the
/// same complaint are two mistakes, and both survive. The key is
/// `(severity, message, span)` precisely so this does not collapse.
#[test]
fn one_message_at_two_spans_is_two_mistakes() {
    let program = "\
type { Person } := io.shex(\"p.shex\")
Person(id: Text) := \"https://example.org/person/{id}\"

A := io.nonesuch(\"a.xyz\")
B := io.nonesuch(\"b.xyz\")

People : Person(A.id) from A
    name = A.name
";
    let (db, file) = test_support::db_with_document_at("t.fossil", program, "p.shex", SHAPE);
    let spans: Vec<_> = program_diagnostics(&db, file)
        .into_iter()
        .filter(|d| names_nonesuch(&d.problem))
        .map(|d| d.span)
        .collect();
    let unique: std::collections::HashSet<_> = spans.iter().collect();
    assert_eq!(
        spans.len(),
        unique.len(),
        "the dedup must key on the span too, or two mistakes become one"
    );
    assert!(
        spans.len() >= 2,
        "two bindings, two complaints; got {spans:?}"
    );
}

/// The lowering's diagnostics ride out too, and rebased. `check` drains from
/// `lower_to_mir_pg` and not from `typecheck_mapping` for this reason: draining
/// the typechecker alone reported `ok` for programs `run` then refused.
///
/// The span assertion is what makes it a rebase test and not a presence test: a
/// mapping-relative span would point at the top of the file.
#[test]
fn a_mapping_diagnostic_comes_out_rebased_onto_the_file() {
    let program = "\
type { Person } := io.shex(\"p.shex\")
Person(id: Text) := \"https://example.org/person/{id}\"

Users := io.csv(\"users.csv\")

People : Person(Users.id) from Nowhere
    name = Users.name
";
    let (db, file) = test_support::db_with_document_at("t.fossil", program, "p.shex", SHAPE);
    let at = u32::try_from(program.find("Nowhere").expect("fixture")).expect("fixture fits");
    let diagnostics = program_diagnostics(&db, file);
    assert!(
        diagnostics.iter().any(|d| d.span.start >= at),
        "a diagnostic about `from Nowhere` must land at or after byte {at} of \
         the file, not at a mapping-relative offset; got {:?}",
        diagnostics
            .iter()
            .map(|d| (d.span, d.problem.code()))
            .collect::<Vec<_>>()
    );
}

/// A clean program is clean — the guard against a drain that reports something
/// for everything, which would satisfy every test above and be useless.
#[test]
fn a_program_with_nothing_wrong_reports_nothing() {
    let program = "\
type { Person } := io.shex(\"p.shex\")
Person(id: Text) := \"https://example.org/person/{id}\"

Users := io.csv(\"users.csv\")

People : Person(Users.id) from Users
    name = Users.name
";
    let (mut db, file) = test_support::db_with_document_at("t.fossil", program, "p.shex", SHAPE);
    test_support::register_inferred(
        &mut db,
        "users.csv",
        &[
            ("id", fossil_graph_schema::Primitive::Text),
            ("name", fossil_graph_schema::Primitive::Text),
        ],
    );
    let errors: Vec<_> = program_diagnostics(&db, file)
        .into_iter()
        .filter(|d| d.severity == fossil_graph_schema::Severity::Error)
        .map(|d| d.problem)
        .collect();
    assert!(errors.is_empty(), "a clean program reported {errors:?}");
}

/// **A source nobody described is not checked, and says so.** Without its
/// columns every field written against it checks against an open row, and a
/// program checked against nothing must not read as clean: the run describes
/// first and would refuse what this passed.
#[test]
fn a_source_not_described_is_an_error_at_its_call() {
    let program = "\
type { Person } := io.shex(\"p.shex\")
Person(id: Text) := \"https://example.org/person/{id}\"

Users := io.csv(\"users.csv\")

People : Person(Users.id) from Users
    name = Users.nmae
";
    let (db, file) = test_support::db_with_document_at("t.fossil", program, "p.shex", SHAPE);
    let errors: Vec<_> = program_diagnostics(&db, file)
        .into_iter()
        .filter(|d| d.severity == fossil_graph_schema::Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].problem,
        Problem::NotDescribed {
            source_name: "Users".into(),
            location: "users.csv".into(),
        }
    );
    let at = errors[0].span;
    assert_eq!(
        &program[at.start as usize..at.end as usize],
        "io.csv(\"users.csv\")"
    );
}

/// **Garbage reaches no internal compiler error.**
///
/// A `ShEx` shape document drained as a program — not fossil at all — has
/// three lines that recovery turns into a `MAPPING`: the two `PREFIX` lines and
/// the shape declaration. Reduced, the input is FOUR BYTES: `a:b` is a mapping
/// header the parser recovers and `lower_to_hir` then declines, because there
/// is no `from`. A slot per header that lowered, rather than per `MAPPING`
/// node, would turn each into `internal compiler error: mapping has no HIR at
/// its DefMap index`.
///
/// Whatever else it deserves, garbage deserves a syntax error and not a claim
/// that the compiler is broken. This asserts the class, not a count: no
/// diagnostic anywhere in the drain says `internal compiler error`.
///
/// **What this cannot prove** is that the ICE is unreachable in general. It is
/// one `bug()` call among several, and it fires if `def_map` and
/// `lower_to_hir` ever count `MAPPING` nodes differently — which is the only
/// thing it is entitled to mean.
#[test]
fn four_bytes_of_non_fossil_do_not_reach_an_internal_compiler_error() {
    for source in [
        "a:b\n",
        "A : B\n",
        "A : B from\n",
        // The `ShExC` document of `fossil-wasm/tests/shape_document.rs`,
        // verbatim.
        "PREFIX ex:  <http://example.org/>\n\
         PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n\
         \n\
         ex:Person {\n\
         \x20 ex:name xsd:integer\n\
         }\n",
    ] {
        let (db, file) = test_support::db_with_document_at("t.fossil", source, "p.shex", SHAPE);
        let messages: Vec<_> = program_diagnostics(&db, file)
            .into_iter()
            .map(|d| d.problem)
            .collect();
        assert!(
            !messages.iter().any(|p| matches!(p, Problem::Bug { .. })),
            "{source:?} claimed a compiler bug: {messages:#?}"
        );
        assert!(
            !messages.is_empty(),
            "{source:?} is not a fossil program and must not report clean"
        );
    }
}

/// **A broken mapping takes no neighbour's signature.**
///
/// `HirFile::mappings` is read by position, so built with a filter, one header
/// that did not lower would shift every later mapping's signature onto its
/// predecessor: `Broken`'s body lowered against `Good`'s header, and `Good` —
/// the mapping with nothing wrong with it — running off the end of the vector
/// into the `bug()`.
///
/// So this asserts the positive: the healthy sibling of a broken mapping still
/// produces a graph. A test that only asserted the absence of the ICE would
/// pass on a compiler that lowered nothing.
#[test]
fn a_broken_mapping_does_not_poison_the_one_after_it() {
    let program = "\
type { Person } := io.shex(\"p.shex\")
Person(id: Text) := \"https://example.org/person/{id}\"
Users := io.csv(\"users.csv\")

Broken : Person
    name = Users.name

Good : Person(Users.id) from Users
    name = Users.name
";
    let (db, file) = test_support::db_with_document_at("t.fossil", program, "p.shex", SHAPE);
    let mappings = fossil_hir::def_map::def_map(&db, file)
        .mappings(&db)
        .clone();
    assert_eq!(mappings.len(), 2, "the fixture must recover both mappings");

    let good = fossil_mir::lower_to_mir_pg(&db, mappings[1]);
    assert!(
        good.error(&db).is_none(),
        "the healthy mapping is not poisoned by its broken neighbour"
    );
    assert_eq!(
        fossil_hir::lower::lower_to_hir(&db, file)
            .mapping(&db, 1)
            .expect("`Good` lowers")
            .name
            .as_str(),
        "Good",
        "and it was lowered from its OWN header"
    );

    // And the broken one is still reported, in words about the program.
    let messages: Vec<_> = program_diagnostics(&db, file)
        .into_iter()
        .map(|d| d.problem)
        .collect();
    assert!(
        messages
            .iter()
            .any(|p| matches!(p, Problem::InvalidMappingHeader { .. })),
        "got {messages:#?}"
    );
    // The body under a declined header is still checked — `lower_to_mir_pg`
    // forces `body` before it poisons, which is the only thing keeping those
    // lines from going silent.
    assert!(
        messages
            .iter()
            .any(|p| matches!(p, Problem::MissingArguments { .. })),
        "got {messages:#?}"
    );
}
