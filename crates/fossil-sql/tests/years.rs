//! **A year is an `Int` written as `xsd:gYear`.**
//!
//! `Int ⇝ xsd:gYear`: a year computes, compares and is stored as its integer,
//! so it is no primitive of its own, and the shape's datatype decides how it
//! is written. The lexical form is XML Schema 1.1 Part 2 §3.3.11's: at least
//! four digits, so `44` is written `0044` and `12345` is written whole.

#![allow(clippy::literal_string_with_formatting_args)]

mod support;

const SHAPE: &str = "\
PREFIX ex:  <https://example.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

ex:Book {
  ex:published xsd:gYear ;
  ex:copies    xsd:integer
}
";

const BOOKS: &str = "\
id|year|copies
1|1605|3
2|44|1
3|-44|2
4|12345|5
";

fn program(published: &str) -> String {
    format!(
        "type {{ Book }} := io.shex(\"book.shex\")\n\
         Book(id: Int) := \"https://example.org/book/{{id}}\"\n\
         Row := io.csv(\"books.csv\", delimiter = \"|\")\n\n\
         Books : Book(Row.id) from Row\n    \
             published = {published}\n    \
             copies    = Row.copies\n"
    )
}

fn dir(program: &str) -> tempfile::TempDir {
    support::write_dir(&[
        ("book.shex", SHAPE),
        ("books.csv", BOOKS),
        ("book.fossil", program),
    ])
}

fn messages(program: &str) -> Vec<String> {
    support::check(&dir(program).path().join("book.fossil"))
        .diagnostics
        .iter()
        .map(fossil_base::Diagnostic::message)
        .collect()
}

#[test]
fn a_year_field_takes_an_int_and_not_a_text() {
    assert!(messages(&program("Row.year")).is_empty());
    assert_eq!(
        messages(&program("str.trim(\"1605\")")),
        ["`published` expects Int, and this is Text"]
    );
}

#[test]
fn a_year_is_written_with_the_shapes_datatype_and_four_digits() {
    let dir = dir(&program("Row.year"));
    let mut written: Vec<(String, String, Option<String>)> =
        support::triples(&dir.path().join("book.fossil"))
            .expect("the program runs")
            .into_iter()
            .filter(|t| t.p == "https://example.org/published")
            .map(|t| (t.s, t.o, t.datatype))
            .collect();
    written.sort();
    let year = Some("http://www.w3.org/2001/XMLSchema#gYear".to_string());
    let book = |n: u8| format!("https://example.org/book/{n}");
    assert_eq!(
        written,
        [
            (book(1), "1605".to_string(), year.clone()),
            (book(2), "0044".to_string(), year.clone()),
            (book(3), "-0044".to_string(), year.clone()),
            (book(4), "12345".to_string(), year),
        ]
    );
}
