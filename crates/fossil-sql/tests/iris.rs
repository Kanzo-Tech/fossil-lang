//! **An IRI read from a source is an `Iri` because the source says so.**
//!
//! A column is read at the type `types =` gives it, and an `Iri` is held as
//! text and matched against an absolute IRI's outline when it is read: a cell
//! that is not one refuses the read, and the value goes into a slot whose node
//! kind is IRI as the IRI it is.

mod support;

const SHAPE: &str = "\
PREFIX ex:  <https://example.org/>

ex:Page {
  ex:seeAlso IRI
}
";

fn program(types: &str) -> String {
    format!(
        "type {{ Page }} := io.shex(\"page.shex\")\n\
         Page(id: Int) := \"https://example.org/page/{{id}}\"\n\
         Row := io.csv(\"pages.csv\"{types})\n\n\
         Pages : Page(Row.id) from Row\n    \
             seeAlso = Row.url\n"
    )
}

fn run(types: &str, csv: &str) -> Result<Vec<support::Triple>, String> {
    let program = program(types);
    let dir = support::write_dir(&[
        ("page.shex", SHAPE),
        ("pages.csv", csv),
        ("page.fossil", program.as_str()),
    ]);
    support::triples(&dir.path().join("page.fossil"))
}

#[test]
fn a_column_declared_iri_is_written_as_one() {
    let triples = run(
        ", types = { url: Iri }",
        "id,url\n1,https://example.org/elsewhere\n",
    )
    .expect("the program runs");
    let seen: Vec<(&str, &str, Option<&str>)> = triples
        .iter()
        .filter(|t| t.p == "https://example.org/seeAlso")
        .map(|t| (t.s.as_str(), t.o.as_str(), t.datatype.as_deref()))
        .collect();
    assert_eq!(
        seen,
        [(
            "https://example.org/page/1",
            "https://example.org/elsewhere",
            None
        )]
    );
}

#[test]
fn a_text_column_is_no_iri() {
    let err = run("", "id,url\n1,https://example.org/elsewhere\n").expect_err("`url` is Text");
    assert!(
        err.contains("`seeAlso` expects Iri, and this is Text"),
        "{err}"
    );
}

#[test]
fn a_cell_that_is_no_iri_refuses_the_read() {
    let err = run(", types = { url: Iri }", "id,url\n1,not an iri\n").expect_err("a space");
    assert!(
        err.contains("`Row.url`: `not an iri` is not an absolute IRI, and its type is Iri"),
        "{err}"
    );
}
