//! **What the type of a value cannot decide, reading the sources checks.** A
//! field's minimum is decided by the types: a column with an empty cell is an
//! `Option`, and a required field written from one is refused before anything
//! runs. Its maximum is a bound of 0, 1 or none, and for a single value the
//! dependency the program infers. What reading checks is what the types rest
//! on: no empty cell in a column typed without `Option`, the dependencies, and
//! the inclusions an edge needs. A failure refuses the run, naming the field
//! or the column, the rows, and what failed. Each test is one claim, on a
//! program beside it in `tests/counts/`.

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
fn a_required_field_from_a_column_with_an_empty_cell_refuses_the_program() {
    let err = run("noname.fossil").expect_err("p/2 has no name");
    assert!(
        err.contains("compile: `name` expects a value, and this is None"),
        "{err}"
    );
}

#[test]
fn an_empty_cell_in_a_column_typed_without_option_refuses_the_read() {
    // Profiled with every name written, so `name` is `Text`; read after a
    // name went missing, which the type no longer says.
    let dir = support::write_dir(&[
        ("noname.shex", include_str!("counts/noname.shex")),
        ("noname.fossil", include_str!("counts/noname.fossil")),
        ("noname.csv", "id,name,age\n1,Ana,30\n2,Bo,41\n"),
    ]);
    let (db, file) = support::open_db(&dir.path().join("noname.fossil"));
    let plan = fossil_sql::compile(&db, file).expect("every name is written");
    std::fs::write(
        dir.path().join("noname.csv"),
        "id,name,age\n1,Ana,30\n2,,41\n",
    )
    .expect("rewrite");
    let conn = duckdb::Connection::open_in_memory().expect("duckdb");
    let err = fossil_sql::triples(&plan)
        .iter()
        .find_map(|q| {
            conn.prepare(&q.sql)
                .and_then(|mut stmt| {
                    stmt.query_map([], |_| Ok(()))?
                        .collect::<Result<Vec<_>, _>>()
                })
                .err()
        })
        .expect("the empty cell refuses the read")
        .to_string();
    assert!(
        err.contains("`Row.name` has an empty cell, and its type is not Option"),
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
