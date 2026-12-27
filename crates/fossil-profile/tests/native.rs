//! The whole plan, run by the native host on real files: what a profile of a
//! small Nobel-shaped dataset says, as `DuckDB` reads it. CSV only: the
//! bundled native `DuckDB` installs its `json` extension from the network on
//! first use, which a test must not need.

use std::fmt::Write as _;

use arrow_schema::Fields;
use fossil_graph_schema::Primitive;
use fossil_profile::{ColumnRef, Inclusion, Options, Profile, Rows, Source};

/// The host's half: a query on a `duckdb::Connection`, its rows as text.
fn rows(conn: &duckdb::Connection, sql: &str) -> duckdb::Result<Rows> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let n = row.as_ref().column_count();
        out.push(
            (0..n)
                .map(|i| row.get::<_, Option<String>>(i))
                .collect::<duckdb::Result<_>>()?,
        );
    }
    Ok(out)
}

/// The fields of a query's answer, the Arrow types `DuckDB` hands it over in.
fn fields(conn: &duckdb::Connection, sql: &str) -> duckdb::Result<Fields> {
    let mut stmt = conn.prepare(sql)?;
    let schema = stmt.query_arrow([])?.get_schema();
    Ok(schema.fields().clone())
}

fn profile(sources: impl IntoIterator<Item = Source>, options: Options) -> Profile {
    let conn = duckdb::Connection::open_in_memory().expect("in-memory duckdb");
    fossil_profile::run(sources, options, |sql| {
        let answer = || Ok::<_, duckdb::Error>((fields(&conn, sql)?, rows(&conn, sql)?));
        answer().map_err(|e| e.to_string())
    })
}

fn source(dir: &std::path::Path, file: &str, format: &str) -> Source {
    Source {
        binding: file.trim_end_matches(".csv").into(),
        key: file.into(),
        location: dir.join(file).display().to_string(),
        format: format.into(),
        option: None,
        etag: format!("etag:{file}"),
    }
}

fn nobel() -> (tempfile::TempDir, Vec<Source>) {
    let dir = tempfile::tempdir().expect("a tempdir");
    std::fs::write(
        dir.path().join("laureates.csv"),
        "id,name\n1,Marie Curie\n2,Pierre Curie\n3,Linus Pauling\n",
    )
    .expect("laureates");
    std::fs::write(
        dir.path().join("awards.csv"),
        "id,laureate,category,share\n\
         1903-physics-1,1,physics,0.25\n\
         1903-physics-2,2,physics,0.25\n\
         1911-chemistry-1,1,chemistry,1.0\n\
         1954-chemistry-3,3,chemistry,1.0\n",
    )
    .expect("awards");
    let sources = vec![
        source(dir.path(), "awards.csv", "csv"),
        source(dir.path(), "laureates.csv", "csv"),
    ];
    (dir, sources)
}

#[test]
fn a_profile_says_what_the_files_are() {
    let (_dir, sources) = nobel();
    let profile = profile(
        sources,
        Options {
            sample: 0,
            shown: 2,
            ..Options::default()
        },
    );

    assert!(profile.failed.is_empty(), "{:?}", profile.failed);
    let [awards, laureates] = &profile.sources[..] else {
        panic!("two sources: {profile:?}")
    };

    let columns: Vec<(&str, Primitive)> = awards
        .descriptor
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.primitive))
        .collect();
    assert_eq!(
        columns,
        [
            ("id", Primitive::Text),
            ("laureate", Primitive::Int),
            ("category", Primitive::Text),
            ("share", Primitive::Float)
        ]
    );
    assert_eq!(
        awards.descriptor.etag, "etag:awards.csv",
        "the host's validator is carried through"
    );
    assert_eq!(
        (awards.binding.as_str(), awards.descriptor.key.as_str()),
        ("awards", "awards.csv"),
        "a source is named by its binding, and keyed by the reference the program wrote"
    );
    assert_eq!(awards.rows, Some(4));
    assert!(!awards.sampled);
    assert_eq!(
        awards.candidate_keys,
        ["id"],
        "a laureate and a category repeat, and a share is a measurement"
    );
    assert_eq!(laureates.candidate_keys, ["id", "name"]);
    assert_eq!(awards.sample.len(), 2);
    assert_eq!(awards.sample[0][0].as_deref(), Some("1903-physics-1"));

    assert!(profile.inclusions.iter().any(|i| i.from
        == ColumnRef {
            source: "awards".into(),
            column: "laureate".into()
        }
        && i.to
            == ColumnRef {
                source: "laureates".into(),
                column: "id".into()
            }));
}

#[test]
fn an_inclusion_is_a_column_whose_values_are_all_another_sources_key() {
    let dir = tempfile::tempdir().expect("a tempdir");
    std::fs::write(
        dir.path().join("laureates.csv"),
        "id,name\n1,Marie Curie\n2,Pierre Curie\n3,Linus Pauling\n",
    )
    .expect("laureates");
    std::fs::write(
        dir.path().join("awards.csv"),
        "id,laureate\na,1\nb,2\nc,1\nd,3\n",
    )
    .expect("awards");
    std::fs::write(dir.path().join("strays.csv"), "id,laureate\nx,1\ny,9\n").expect("strays");
    let sources =
        ["awards.csv", "laureates.csv", "strays.csv"].map(|f| source(dir.path(), f, "csv"));

    let profile = profile(sources, Options::default());

    // awards.laureate holds 1, 2 and 3 of laureates' 1, 2 and 3: a run of all of them, one in
    // each of the first three shares of the key's values.
    let edge = Inclusion {
        from: ColumnRef {
            source: "awards".into(),
            column: "laureate".into(),
        },
        to: ColumnRef {
            source: "laureates".into(),
            column: "id".into(),
        },
        values: 3,
        referenced: 3,
        span: 3,
        histogram: [1, 1, 1].into_iter().chain([0; 17]).collect(),
    };
    assert!(
        profile.inclusions.contains(&edge),
        "{:?}",
        profile.inclusions
    );
    assert!(
        !profile
            .inclusions
            .iter()
            .any(|i| i.from.source == "strays" && i.from.column == "laureate"),
        "9 is no laureate: {:?}",
        profile.inclusions
    );
}

#[test]
fn a_file_duckdb_cannot_read_is_a_failure_and_the_rest_is_profiled() {
    let (dir, mut sources) = nobel();
    sources.push(source(dir.path(), "missing.csv", "csv"));
    let profile = profile(sources, Options::default());

    assert_eq!(profile.sources.len(), 2);
    assert_eq!(profile.failed.len(), 1);
    assert_eq!(profile.failed[0].source, "missing");
}

#[test]
fn a_sample_reads_the_counts_from_the_first_rows_and_says_so() {
    let dir = tempfile::tempdir().expect("a tempdir");
    let mut body = String::from("id,group\n");
    for i in 0..50 {
        let _ = writeln!(body, "{i},{}", i % 3);
    }
    std::fs::write(dir.path().join("rows.csv"), body).expect("rows");
    let profile = profile(
        [source(dir.path(), "rows.csv", "csv")],
        Options {
            sample: 10,
            shown: 0,
            ..Options::default()
        },
    );

    let rows = &profile.sources[0];
    assert_eq!(rows.rows, Some(10));
    assert!(
        rows.sampled,
        "the counts read a sample, so the keys are candidates"
    );
    assert_eq!(rows.candidate_keys, ["id"]);
    assert!(rows.sample.is_empty(), "shown: 0 keeps no rows");
}

/// Every type `DuckDB` has for an instant maps to an instant.
///
/// **What `DuckDB` answers is asserted, not remembered**: each value is typed
/// by `DuckDB` itself and handed over in Arrow, as every host receives it, so a
/// version that answers a type differently fails here rather than silently
/// widening a column to `String`. That widening is what this test exists for —
/// `read_csv_auto` infers `TIMESTAMP WITH TIME ZONE` for any ISO-8601 string
/// carrying an offset, and the checker compares this answer against the
/// shape's declared `Primitive`. So a missing arm is not a slow path: it makes
/// `xsd:dateTime` a hard type error over every offset-bearing column, which is
/// how LDBC-SNB dates every row. With a zone it is a `Time<Instant>`, which
/// fills an `xsd:dateTime` slot as well as an `xsd:dateTimeStamp` one.
#[test]
fn every_duckdb_instant_is_an_instant() {
    let conn = duckdb::Connection::open_in_memory().expect("in-memory duckdb");
    for (sql, expected) in [
        ("TIMESTAMP '2012-01-01 00:00:00'", Primitive::DateTime),
        ("TIMESTAMPTZ '2012-01-01 00:00:00+01'", Primitive::Instant),
        (
            "CAST('2012-01-01T00:00:00.000+00:00' AS TIMESTAMP WITH TIME ZONE)",
            Primitive::Instant,
        ),
        ("DATE '2012-01-01'", Primitive::Date),
        ("CAST('2012-01-01' AS TIMESTAMP_S)", Primitive::DateTime),
        ("CAST('2012-01-01' AS TIMESTAMP_MS)", Primitive::DateTime),
        ("CAST('2012-01-01' AS TIMESTAMP_NS)", Primitive::DateTime),
        ("TIME '12:00:00'", Primitive::Time),
        ("CAST('12:00:00+01' AS TIMETZ)", Primitive::Time),
        ("CAST(1 AS TINYINT)", Primitive::Int),
        ("CAST(1 AS HUGEINT)", Primitive::Int),
        ("CAST(1.5 AS FLOAT)", Primitive::Float),
        ("CAST(1 AS BIGINT)", Primitive::Int),
        ("CAST(1.5 AS DOUBLE)", Primitive::Float),
        ("CAST(1.5 AS DECIMAL(38,18))", Primitive::Decimal),
        ("true", Primitive::Bool),
        ("'x'", Primitive::Text),
    ] {
        let answered = fields(&conn, &format!("SELECT {sql} AS v")).expect("the query runs");
        let declared = answered[0].data_type();
        assert_eq!(
            fossil_profile::primitive(declared).ok(),
            Some(expected),
            "DuckDB answers `{sql}` as `{declared}`, which must not widen to Text"
        );
    }
}

/// A types profile reads the same file the run reads: the delimiter the
/// binding wrote, so a pipe-delimited file is three columns and not one called
/// `id|name|city`.
#[test]
fn a_pipe_delimited_source_is_described_with_the_delimiter_it_was_written_with() {
    let dir = tempfile::tempdir().expect("a tempdir");
    std::fs::write(
        dir.path().join("people.csv"),
        "id|name|city\n1|Ada|Kent\n2|Bo|Arles\n",
    )
    .expect("people");
    let piped = Source {
        option: Some("|".into()),
        ..source(dir.path(), "people.csv", "csv")
    };
    let profile = profile([piped], Options::TYPES);
    let names: Vec<&str> = profile.sources[0]
        .descriptor
        .columns
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["id", "name", "city"]);
}

/// A CSV number is the type the engine read it as, whatever its text: a
/// `DOUBLE` is a `Float` (`xsd:double`, R2RML's natural mapping) even when every
/// value is written as a decimal, and `DuckDB`'s sniffer decides what is a number
/// at all — a zero-padded identifier stays `Text` (GTFS writes `agency_id` as
/// `00000000000000000001`) and an integer column is an `Int`.
#[test]
fn a_csv_number_is_the_type_the_engine_reads_it_as() {
    let dir = tempfile::tempdir().expect("a tempdir");
    std::fs::write(
        dir.path().join("stops.csv"),
        "id,price,lat,ratio,fine,seq\n\
         00000000000000000001,12.5,1.5e3,0.25,0.12345678901,1\n\
         00000000000000000002,0.1,40.4,-.5,1.5,2\n\
         00000000000000000003,,40.41,3,2,3\n",
    )
    .expect("stops");
    let profile = profile([source(dir.path(), "stops.csv", "csv")], Options::TYPES);
    let columns: Vec<(&str, Primitive)> = profile.sources[0]
        .descriptor
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.primitive))
        .collect();
    assert_eq!(
        columns,
        [
            ("id", Primitive::Text),
            ("price", Primitive::Float),
            ("lat", Primitive::Float),
            ("ratio", Primitive::Float),
            ("fine", Primitive::Float),
            ("seq", Primitive::Int),
        ]
    );
    assert!(profile.failed.is_empty(), "{:?}", profile.failed);
}

/// A JSON string is text to the reader (`catalogue.bnf`, the `json` row's `text`), and the
/// profile says what every value of it is written as: a date, a date-time, an instant or an
/// integer, by its XSD lexical form and a cast `DuckDB` makes — or nothing, when one value is
/// none (`1867-02-30`, a space, a leading zero) or the column has no value.
#[test]
fn a_text_column_says_what_every_value_of_it_is_written_as() {
    let dir = tempfile::tempdir().expect("a tempdir");
    std::fs::write(
        dir.path().join("written.json"),
        r#"[
  {"date":"1867-11-07","stamp":"2010-02-14T20:30:21","instant":"2010-02-14T20:30:21+01:00","int":"1903","bad_date":"1867-02-30","padded":"007","spaced":" 42","none":null},
  {"date":null,"stamp":"2010-02-14 20:30:21.5","instant":"2010-02-14T19:30:21Z","int":"-4","bad_date":"1867-02-28","padded":"7","spaced":"42","none":null}
]"#,
    )
    .expect("written.json");
    let profile = profile(
        [source(dir.path(), "written.json", "json")],
        Options {
            sample: 0,
            shown: 0,
            ..Options::default()
        },
    );
    assert!(profile.failed.is_empty(), "{:?}", profile.failed);
    let written: Vec<(&str, Option<Primitive>)> = profile.sources[0]
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.written_as))
        .collect();
    assert_eq!(
        written,
        [
            ("date", Some(Primitive::Date)),
            ("stamp", Some(Primitive::DateTime)),
            ("instant", Some(Primitive::Instant)),
            ("int", Some(Primitive::Int)),
            ("bad_date", None),
            ("padded", None),
            ("spaced", None),
            ("none", None),
        ]
    );
}
