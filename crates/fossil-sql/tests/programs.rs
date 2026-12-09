//! **The conformance set, executed.** Every program under `docs/programs/`,
//! compiled by the production path and its [`fossil_sql::artefact`] query run
//! on a native `DuckDB`, each one's reading or diagnostic kept as an artefact
//! the documentation transcludes.
//!
//! # The artefacts
//!
//! Two files per program, under `<program>/expected/`:
//!
//! - `diagnostic.txt` — every diagnostic, rendered as a host renders it (miette
//!   graphical, unicode, no colour, width 100). Empty says the program produces
//!   no diagnostic.
//! - `compiled.txt` — what the compiler understood: type bindings and their
//!   shape IRIs, source bindings with their pipelines, per mapping the
//!   properties written against the properties lowered.
//!
//! `UPDATE_EXPECT=1 cargo test -p fossil-sql --test programs` rewrites them
//! (`expect-test`).
//!
//! # The invariants no blessing can satisfy
//!
//! 1. **No property is lost in silence.** Every mapping's written count equals
//!    its lowered count, or an error diagnostic covers the property.
//! 2. The programs outside `errors/` produce no error; those under it produce
//!    at least one.
//! 3. Every `type { … }` binding outside `errors/` resolves to a shape IRI.
//! 4. Every program outside `errors/` has an artefact whose query runs on a
//!    native `DuckDB` and answers at least one row.
//!
//! Every failure is collected and printed as one map rather than aborting at
//! the first.

/// What the compiler UNDERSTOOD, which is the `compiled.txt` half of every
/// artefact below. This file is its only caller, which is why it is a test
/// module.
mod census;
mod support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use census::ProgramCensus;
use fossil_graph_schema::{Problem, Severity};

/// One program of the set.
struct Program {
    /// `hello`, `errors/type/property-mismatch` — relative to `docs/programs/`, and what
    /// every failure line names.
    name: String,
    /// The `.fossil` file.
    source: PathBuf,
    /// Where the artefacts go.
    expected_dir: PathBuf,
    /// Under `errors/`: the checker is meant to reject it.
    must_fail: bool,
}

fn programs_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/programs")
        .canonicalize()
        .expect("docs/programs is on disk")
}

/// Every `.fossil` under the corpus, discovered rather than listed.
fn discover(root: &Path) -> Vec<Program> {
    let mut found = Vec::new();
    walk(root, &mut found);
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn walk(dir: &Path, out: &mut Vec<Program>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|e| e.expect("dir entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            // `data/` holds CSV and JSON; `expected/` holds what this file
            // writes; `editor/` holds a fixture for a docs widget. None holds a
            // program.
            let base = path.file_name().unwrap_or_default().to_string_lossy();
            if base == "data" || base == "expected" || base == "editor" {
                continue;
            }
            walk(&path, out);
        } else if path.extension().is_some_and(|e| e == "fossil") {
            let program_dir = path.parent().expect("a program has a directory").to_owned();
            let root = programs_root();
            let name = program_dir
                .strip_prefix(&root)
                .unwrap_or(&program_dir)
                .to_string_lossy()
                .into_owned();
            out.push(Program {
                must_fail: name.starts_with("errors/") || name.starts_with("errors\\"),
                name,
                source: path,
                expected_dir: program_dir.join("expected"),
            });
        }
    }
}

// ───────────────────────────────────────────────────────────────── the harness

#[test]
fn the_clean_programs_compile_and_keep_what_they_say() {
    let set = discover(&programs_root());
    assert!(!set.is_empty(), "docs/programs holds no program");

    let mut report = String::new();
    let mut failed = 0usize;
    let mut artefacts: Vec<(PathBuf, String)> = Vec::new();

    for program in &set {
        let mut findings: Vec<String> = Vec::new();
        let file_name = program
            .source
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();

        // ── stage 1: compile, through the check host ──────────────────────────
        let outcome = support::check(&program.source);

        let errors: Vec<_> = outcome
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();

        if program.must_fail && errors.is_empty() {
            findings.push(
                "  CHECK it is under errors/ and the checker accepted it — the diagnostic \
                 this program exists to produce is not produced"
                    .to_string(),
            );
        }
        if !program.must_fail && !errors.is_empty() {
            for d in &errors {
                findings.push(format!("  CHECK {}", d.message()));
            }
        }
        if !program.must_fail && outcome.mappings == 0 {
            findings.push(
                "  PARSE the file yielded no mapping at all — it parsed to nothing, or the \
                 parser recovered nothing"
                    .to_string(),
            );
        }

        // ── stage 2: the census — what survived being read ────────────────────
        let census = census::census(&program.source);

        // The measured trap, and the distinction that makes it precise.
        //
        // A property can be lost two ways and they are not the same defect.
        // `lower_binary` refuses arithmetic with a diagnostic naming the
        // expression and THEN returns `None`: the author is told, the graph is
        // short a column, and the language owes an implementation.
        // `lower_property` returns `None` for a form it cannot read and
        // `body.rs`'s bare `if let Some(prop)` skips it with no diagnostic and
        // no counter: the author is told nothing at all. Only the second is a
        // silent drop, and only the second can pass `check` clean.
        //
        // A drop counts as ANNOUNCED when an error diagnostic's span overlaps
        // the property's. That is best-effort — a diagnostic carries one span,
        // and spans are rebased per mapping — but it is the only correlation
        // available while the lowering does not report what it discarded, and
        // getting it wrong costs a mislabel, never a missed drop.
        for (mapping, key, (start, end)) in census.drops() {
            let announced = errors
                .iter()
                .find(|d| d.span.start < end && d.span.end > start);
            match announced {
                Some(d) => findings.push(format!(
                    "  DROPPED `{mapping}.{key}` is not written to the graph, and the \
                     compiler said so: {}",
                    d.message(),
                )),
                None => findings.push(format!(
                    "  SILENT-DROP `{mapping}` wrote `{key}` and the lowering threw it away \
                     without a word (fossil-hir/src/body.rs, the `if let Some(prop)` with no else)"
                )),
            }
        }

        // Every type binding must bind: a document that decodes to nothing
        // leaves the mapping with no output contract, and without one no
        // property is writable.
        if !program.must_fail {
            for t in &census.types {
                if t.shape_iri.is_none() {
                    findings.push(format!(
                        "  SHAPE `{}` ← {} bound no shape: {:?}",
                        t.name,
                        t.document.as_deref().unwrap_or("no document"),
                        t.error,
                    ));
                }
            }
        }

        // ── stage 3: the artefacts ────────────────────────────────────────────
        let diagnostic = support::render_diagnostics(
            &outcome.source,
            &file_name,
            &outcome.diagnostics,
            &outcome.documents,
        );
        let compiled = census.render();

        // ── stage 4: the query, for the programs that are meant to answer one ──
        //
        // Not attempted when the compile already failed: the query would be
        // refused for the same reason and the second message says nothing the
        // first did not. The program is opened at its own path, so every
        // relative source and document resolves beside it, and nothing consults
        // a working directory.
        if !program.must_fail && errors.is_empty() {
            match support::triples(&program.source) {
                Ok(rows) if rows.is_empty() => findings.push(
                    "  RUN its query ran and answered no row — the program writes nothing"
                        .to_string(),
                ),
                Ok(_) => {}
                Err(e) => findings.push(format!("  RUN {e}")),
            }
        }

        artefacts.push((program.expected_dir.join("diagnostic.txt"), diagnostic));
        artefacts.push((program.expected_dir.join("compiled.txt"), compiled));

        record(&mut report, &mut failed, &program.name, &findings);
    }

    for (path, produced) in &artefacts {
        expect_test::expect_file![path].assert_eq(produced);
    }
    assert!(
        failed == 0,
        "\n{failed} of {} conformance programs are not what they say they are.\n\n{report}",
        set.len(),
    );
}

fn record(report: &mut String, failed: &mut usize, name: &str, findings: &[String]) {
    if findings.is_empty() {
        return;
    }
    *failed += 1;
    let _ = writeln!(report, "━━ {name}");
    for f in findings {
        let _ = writeln!(report, "{f}");
    }
    report.push('\n');
}

/// The census is a compiler query and is asserted on its own, over a program
/// whose answer is known by reading it: `hello.fossil` writes `@subject` and
/// `name`.
#[test]
fn the_census_counts_hello_by_hand() {
    let hello = programs_root().join("hello/hello.fossil");

    let census: ProgramCensus = census::census(&hello);
    assert_eq!(
        census.written(),
        2,
        "hello.fossil has two PROPERTY nodes; the parser found {}",
        census.written()
    );
    assert_eq!(
        census.lowered(),
        2,
        "hello.fossil lowers to two properties; {} survived, and the ones that did not are {:?}",
        census.lowered(),
        census.drops(),
    );
}

/// A check of `text`, written as the only file of a fresh directory.
fn check_text(text: &str) -> support::CheckOutcome {
    let dir = support::write_dir(&[("subject.fossil", text)]);
    support::check(&dir.path().join("subject.fossil"))
}

/// An EMPTY file: zero mappings, zero diagnostics. Nothing in it is wrong, and
/// it builds no graph — the mapping count is what tells the two apart, because
/// «no errors» on a file that declares nothing is not the same answer as a
/// clean program.
#[test]
fn an_empty_file_has_no_diagnostic_and_no_mapping() {
    let outcome = check_text("");
    assert!(outcome.diagnostics.is_empty(), "{:?}", outcome.diagnostics);
    assert_eq!(outcome.mappings, 0);
}

/// A WHOLLY-UNPARSEABLE file: zero mappings, and parse errors a drain over the
/// mappings alone could not reach. Before the file-level drain it read as clean.
#[test]
fn an_unparseable_file_reports_its_parse_error() {
    let outcome = check_text("!@#$%^&*() )))\n{{{ ]]]\n");
    assert!(
        outcome
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error
                && matches!(
                    d.problem,
                    Problem::UnexpectedToken {} | Problem::UnknownCharacter { .. }
                )),
        "garbage is not a program; got {:?}",
        outcome.diagnostics
    );
}

/// The double-report guard. `def_map` sits in EVERY mapping's dependency
/// subtree, so draining it alongside the per-mapping loop would publish each
/// parse error twice. One mapping, one parse error — a property written without
/// its `=`, which the parser recovers from cleanly — one diagnostic about it.
///
/// The count is `assert_eq!`, never `>= 1`: "at least once" is the assertion
/// this test would pass with the bug it exists to catch.
#[test]
fn a_parse_error_in_a_file_with_a_mapping_is_reported_once() {
    let outcome = check_text(concat!(
        "type { Person } := io.shex(\"person.shex\")\n",
        "\n",
        "users := io.csv(\"users.csv\")\n",
        "\n",
        "User : Person from users\n",
        "    @subject = \"https://example.org/user/{users.id}\"\n",
        "    name users.name\n",
    ));
    let occurrences = outcome
        .diagnostics
        .iter()
        .filter(|d| {
            matches!(&d.problem,
            Problem::ExpectedToken { expected, found } if expected == "ASSIGN" && found == "IDENT")
        })
        .count();
    assert_eq!(
        occurrences, 1,
        "the parse error must be reported exactly once; got {:?}",
        outcome.diagnostics
    );
}
