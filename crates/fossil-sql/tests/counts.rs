//! **What the type of a value cannot decide, the run checks.** A field's
//! minimum and maximum are counted per subject over the triples the run
//! writes, and a declared `@assert` is evaluated on every value read from the
//! data; a failure refuses the run, naming the field, the subject and what
//! failed. Each test is one claim, on a program beside it in `tests/counts/`.

use std::path::Path;

mod support;

fn run(program: &str) -> Result<Vec<support::Triple>, String> {
    support::triples(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/counts")
            .join(program),
    )
}

#[test]
fn a_program_within_its_counts_and_assertions_runs() {
    let triples = run("ok.fossil").expect("ok.fossil runs");
    // Bo has no age, which `Option<Integer>` allows: two names, one age.
    assert_eq!(triples.len(), 3, "{triples:?}");
}

#[test]
fn a_subject_without_a_required_value_refuses_the_run() {
    let err = run("noname.fossil").expect_err("p/2 has no name");
    assert!(
        err.contains("`Person.name`: http://ex.org/p/2 has 0 values, and 1 are required"),
        "{err}"
    );
}

#[test]
fn a_subject_with_more_values_than_its_maximum_refuses_the_run() {
    let err = run("nicks.fossil").expect_err("three mappings write three nicks");
    assert!(
        err.contains("has 3 values, and at most 2 are allowed"),
        "{err}"
    );
}

#[test]
fn a_value_that_fails_its_assertion_refuses_the_run() {
    let err = run("negative.fossil").expect_err("p/1 is -1 years old");
    assert!(
        err.contains("`Person.age`: http://ex.org/p/1 fails `age >= 0`"),
        "{err}"
    );
}
