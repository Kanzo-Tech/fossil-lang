//! **What the type of a value cannot decide, reading the sources checks.** A
//! field's maximum is decided: a bound of 0, 1 or none, and for a single value
//! the dependency the program infers, which reading its source checks. A
//! field's minimum is still counted per subject over the triples the run
//! writes. A failure refuses the run, naming the field, the rows or the
//! subject, and what failed. Each test is one claim, on a program beside it in
//! `tests/counts/`.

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
fn a_program_within_its_counts_runs() {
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
fn a_bound_other_than_zero_one_or_none_refuses_the_program() {
    let err = run("nicks.fossil").expect_err("`{1,2}` is a count, not a type");
    assert!(err.contains("`Person.nick` is bounded `{1,2}`"), "{err}");
}

#[test]
fn two_values_for_one_vertex_refuse_the_read() {
    let err = run("twice.fossil").expect_err("two rows give p/1 two nicks");
    assert!(
        err.contains("`Row`: the rows with `id` 1 have ") && err.contains("a `Person` takes one"),
        "{err}"
    );
}

#[test]
fn an_edge_to_a_vertex_no_row_writes_refuses_the_read() {
    let err = run("dangling.fossil").expect_err("p/2 knows p/9, which no row writes");
    assert!(
        err.contains(
            "`Person.knows`: the row of `Row` with `friend` 9 names a vertex no row of `Row` writes"
        ),
        "{err}"
    );
}
