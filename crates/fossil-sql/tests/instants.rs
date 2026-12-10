//! **An instant is a point in time; a date-time with no zone is not.**
//!
//! `read_csv_auto` reads `2010-02-19T09:16:53.438+01:00` as a `TIMESTAMPTZ`, a
//! `Time<Instant>`, and `2010-02-19T09:16:53` as a `TIMESTAMP`, a
//! `Time<DateTime>`. An `xsd:dateTimeStamp` slot takes the first and refuses the
//! second, since a date-time with no zone names no instant. An `xsd:dateTime`
//! slot takes both. An instant is written in UTC, in XML Schema's canonical form.

#![allow(clippy::literal_string_with_formatting_args)]

mod support;

const SHAPE: &str = "\
PREFIX ex:  <https://example.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

ex:Post {
  ex:created xsd:dateTimeStamp ;
  ex:seen    xsd:dateTime
}
";

const POSTS: &str = "\
id|zoned|local
1|2010-02-19T09:16:53.438+01:00|2010-02-19T09:16:53
2|2011-07-01T00:00:00.500+00:00|2011-07-01T12:30:00
";

fn program(created: &str, seen: &str) -> String {
    format!(
        "type {{ Post }} := io.shex(\"post.shex\")\n\
         Row := io.csv(\"posts.csv\", delimiter = \"|\")\n\n\
         Posts : Post from Row\n    \
             @subject = \"https://example.org/post/{{Row.id}}\"\n    \
             created = {created}\n    \
             seen    = {seen}\n"
    )
}

fn dir(program: &str) -> tempfile::TempDir {
    support::write_dir(&[
        ("post.shex", SHAPE),
        ("posts.csv", POSTS),
        ("post.fossil", program),
    ])
}

fn messages(program: &str) -> Vec<String> {
    support::check(&dir(program).path().join("post.fossil"))
        .diagnostics
        .iter()
        .map(fossil_base::Diagnostic::message)
        .collect()
}

#[test]
fn a_date_time_with_no_zone_is_no_instant() {
    assert_eq!(
        messages(&program("Row.local", "Row.local")),
        ["`created` expects Time<Instant>, and this is Time<DateTime>"]
    );
}

#[test]
fn an_instant_is_written_in_utc_and_fills_a_date_time_too() {
    let program = program("Row.zoned", "Row.local");
    assert!(messages(&program).is_empty(), "{:#?}", messages(&program));
    assert!(
        messages(&self::program("Row.zoned", "Row.zoned")).is_empty(),
        "an instant is a date-time"
    );

    let dir = dir(&program);
    let mut written: Vec<(String, String, Option<String>)> =
        support::triples(&dir.path().join("post.fossil"))
            .expect("the program runs")
            .into_iter()
            .filter(|t| t.p != "http://www.w3.org/1999/02/22-rdf-syntax-ns#type")
            .map(|t| (t.p, t.o, t.datatype))
            .collect();
    written.sort();
    let xsd = |name: &str| Some(format!("http://www.w3.org/2001/XMLSchema#{name}"));
    assert_eq!(
        written,
        [
            (
                "https://example.org/created".to_string(),
                "2010-02-19T08:16:53.438Z".to_string(),
                xsd("dateTimeStamp"),
            ),
            (
                "https://example.org/created".to_string(),
                "2011-07-01T00:00:00.5Z".to_string(),
                xsd("dateTimeStamp"),
            ),
            (
                "https://example.org/seen".to_string(),
                "2010-02-19T09:16:53".to_string(),
                xsd("dateTime"),
            ),
            (
                "https://example.org/seen".to_string(),
                "2011-07-01T12:30:00".to_string(),
                xsd("dateTime"),
            ),
        ]
    );
}
