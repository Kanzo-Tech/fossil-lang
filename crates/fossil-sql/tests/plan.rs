//! **The plan's tables, as a host reads them**: the paper's example compiled,
//! each table's query run on a native `DuckDB`, and its answer asserted by
//! column TYPE and by content. The tables are what `GraphAr` stores (a vertex
//! type's subjects with a typed column a property, an edge type's pairs), so
//! a type lost on the way — a tag that stays upper-case, an integer read back
//! as text, a list where one value is — is caught here and not by the
//! triples, which [`fossil_sql::triples`] writes as text either way.

use std::path::Path;

mod support;

/// `sql`'s answer: its columns as `name TYPE`, and every row as its cells' text.
fn answer(conn: &duckdb::Connection, sql: &str) -> (Vec<String>, Vec<String>) {
    let columns = {
        let mut stmt = conn
            .prepare(&format!("DESCRIBE ({sql})"))
            .expect("the query describes");
        stmt.query_map([], |r| {
            Ok(format!(
                "{} {}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?
            ))
        })
        .expect("DESCRIBE runs")
        .collect::<Result<Vec<_>, _>>()
        .expect("a column")
    };
    let n = columns.len();
    let select = (1..=n)
        .map(|i| format!("coalesce(CAST(#{i} AS VARCHAR), 'NULL')"))
        .collect::<Vec<_>>()
        .join(" || ' | ' || ");
    let mut stmt = conn
        .prepare(&format!("SELECT {select} FROM ({sql})"))
        .expect("the query prepares");
    let rows = stmt
        .query_map([], |r| r.get::<_, Option<String>>(0))
        .expect("the query runs")
        .map(|r| {
            r.expect("a row")
                .unwrap_or_else(|| "NULL in a cell".to_string())
        })
        .collect();
    (columns, rows)
}

#[test]
fn the_paper_example_is_a_typed_table_a_type() {
    let quijote = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/quijote/quijote.fossil");
    let (db, file) = support::open_db(&quijote);
    let plan = fossil_sql::compile(&db, file).expect("quijote.fossil compiles");
    let conn = duckdb::Connection::open_in_memory().expect("duckdb");

    let labels: Vec<&str> = plan.vertices.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, ["Character", "Mount"]);
    let nodes: Vec<&str> = plan.schema.nodes.iter().map(|n| n.label.as_str()).collect();
    assert_eq!(nodes, labels, "a table for each node type, in its order");

    let (columns, rows) = answer(&conn, &plan.vertices[0].sql);
    assert_eq!(
        columns,
        [
            "subject VARCHAR",
            r#"name STRUCT("value" VARCHAR, lang VARCHAR)[]"#,
            "age BIGINT",
        ],
        "`name` is `+`, a list of tagged texts; `age` is `?`, one integer",
    );
    // Sancho has no age: a NULL, and a row all the same.
    assert_eq!(
        rows,
        [
            "http://ex.org/quijote | [{'value': Don Quijote, 'lang': es}, {'value': Don Quixote, 'lang': en}] | 50",
            "http://ex.org/sancho | [{'value': Sancho Panza, 'lang': en}, {'value': Sancho Panza, 'lang': es}] | NULL",
        ],
        "a row a subject, ordered; the list sorted",
    );

    let (columns, rows) = answer(&conn, &plan.vertices[1].sql);
    assert_eq!(
        columns,
        [
            "subject VARCHAR",
            r#"name STRUCT("value" VARCHAR, lang VARCHAR)[]"#,
            "species VARCHAR",
        ],
    );
    assert_eq!(
        rows,
        [
            "http://ex.org/rocinante | [{'value': Rocinante, 'lang': es}] | horse",
            "http://ex.org/rucio | [{'value': Rucio, 'lang': es}] | donkey",
        ],
    );

    let [rides] = plan.schema.edges.as_slice() else {
        panic!("one edge type: {:?}", plan.schema.edges);
    };
    assert_eq!(
        (
            rides.source.as_str(),
            rides.iri.as_deref(),
            rides.destination.as_str()
        ),
        ("Character", Some("http://ex.org/rides"), "Mount"),
    );
    let (columns, rows) = answer(&conn, &plan.edges[0].sql);
    assert_eq!(columns, ["source VARCHAR", "destination VARCHAR"]);
    assert_eq!(
        rows,
        [
            "http://ex.org/quijote | http://ex.org/rocinante",
            "http://ex.org/sancho | http://ex.org/rucio",
        ],
    );
}
