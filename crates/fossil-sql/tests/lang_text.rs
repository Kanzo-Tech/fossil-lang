//! **A text in a language is not a text.**
//!
//! `LangText` is a text and its tag, `rdf:langString`; `Text` is `xsd:string`.
//! Neither stands where the other is asked (RDF 1.1 Concepts §3.3:
//! `"hidalgo"@es` is not `"hidalgo"`). `e @ t` adds a tag, as SPARQL's
//! `STRLANG` does, and only a property's value is one: a `LangText` is
//! output-only, so nothing takes one apart. The tag is a `Lang`: a constant
//! the checker holds to BCP 47, or a column its source declares one, which
//! reading holds to it.

#![allow(clippy::literal_string_with_formatting_args)]

mod support;

const SHAPE: &str = "\
PREFIX ex:  <https://example.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>

ex:Word {
  ex:label rdf:langString ;
  ex:plain xsd:string ;
  ex:code  xsd:string
}
";

const WORDS: &str = "\
id|name|l
1|hidalgo|es
2|knight|en
";

fn program(label: &str, plain: &str, code: &str) -> String {
    format!(
        "type {{ Word }} := io.shex(\"word.shex\")\n\
         Word(id: Int) := \"https://example.org/word/{{id}}\"\n\
         Row := io.csv(\"words.csv\", delimiter = \"|\", types = {{ l: Lang }})\n\n\
         Words : Word(Row.id) from Row\n    \
             label = {label}\n    \
             plain = {plain}\n    \
             code  = {code}\n"
    )
}

fn dir(program: &str) -> tempfile::TempDir {
    support::write_dir(&[
        ("word.shex", SHAPE),
        ("words.csv", WORDS),
        ("word.fossil", program),
    ])
}

fn messages(program: &str) -> Vec<String> {
    support::check(&dir(program).path().join("word.fossil"))
        .diagnostics
        .iter()
        .map(fossil_base::Diagnostic::message)
        .collect()
}

#[test]
fn neither_stands_for_the_other() {
    assert_eq!(
        messages(&program("Row.name", "Row.name @ Row.l", "Row.l")),
        [
            "`label` expects LangText, and this is Text",
            "`plain` expects Text, and this is LangText"
        ]
    );
}

#[test]
fn a_tag_is_added_by_at() {
    let program = program("Row.name @ Row.l", "Row.name", "Row.l");
    assert!(messages(&program).is_empty(), "{:#?}", messages(&program));
    let dir = dir(&program);
    let mut written: Vec<(String, String, Option<String>, Option<String>)> =
        support::triples(&dir.path().join("word.fossil"))
            .expect("the program runs")
            .into_iter()
            .filter(|t| t.p != "http://www.w3.org/1999/02/22-rdf-syntax-ns#type")
            .map(|t| (t.p, t.o, t.datatype, t.lang))
            .collect();
    written.sort();
    let ex = |p: &str| format!("https://example.org/{p}");
    let string = Some("http://www.w3.org/2001/XMLSchema#string".to_string());
    let lang_string = Some("http://www.w3.org/1999/02/22-rdf-syntax-ns#langString".to_string());
    assert_eq!(
        written,
        [
            (ex("code"), "en".to_string(), string.clone(), None),
            (ex("code"), "es".to_string(), string.clone(), None),
            (
                ex("label"),
                "hidalgo".to_string(),
                lang_string.clone(),
                Some("es".to_string())
            ),
            (
                ex("label"),
                "knight".to_string(),
                lang_string,
                Some("en".to_string())
            ),
            (ex("plain"), "hidalgo".to_string(), string.clone(), None),
            (ex("plain"), "knight".to_string(), string, None),
        ]
    );
}

#[test]
fn a_tag_column_is_a_lang_only_where_its_source_says_so() {
    let undeclared =
        program("Row.name @ Row.l", "Row.name", "Row.l").replace(", types = { l: Lang }", "");
    assert_eq!(
        messages(&undeclared),
        ["the tag after `@` must be Lang, and it is Text"]
    );
}

#[test]
fn a_tag_that_is_no_language_refuses_the_read() {
    let program = program("Row.name @ Row.l", "Row.name", "Row.l");
    let dir = support::write_dir(&[
        ("word.shex", SHAPE),
        ("words.csv", "id|name|l\n1|hidalgo|español\n"),
        ("word.fossil", program.as_str()),
    ]);
    let err = support::triples(&dir.path().join("word.fossil")).expect_err("`español` is no tag");
    assert!(
        err.contains("`Row.l`: `español` is not a valid BCP 47 language tag, and its type is Lang"),
        "{err}"
    );
}

#[test]
fn a_typed_column_the_source_does_not_have_is_refused() {
    let program = program("Row.name @ Row.l", "Row.name", "Row.l").replace(
        "types = { l: Lang }",
        "types = { l: Lang, lang: Lang, n: Nope }",
    );
    assert_eq!(
        messages(&program),
        [
            "`Row` has no column `lang`",
            "`n: Nope` — a column is read at one of `Text`, `Bool`, `Int`, `Decimal`, `Float`, \
             `Date`, `Time`, `DateTime`, `Instant`, `Lang`, `Iri`"
        ]
    );
}
