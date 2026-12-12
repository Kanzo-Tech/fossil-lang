//! **A text in a language is not a text.**
//!
//! `LangText` is a text and its tag, `rdf:langString`; `Text` is `xsd:string`.
//! Neither stands where the other is asked (RDF 1.1 Concepts §3.3:
//! `"hidalgo"@es` is not `"hidalgo"`). `str.lang` adds a tag, and `t.text()` and
//! `t.tag()` take one apart, as SPARQL's `STRLANG`, `STR` and `LANG` do.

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
         Row := io.csv(\"words.csv\", delimiter = \"|\")\n\n\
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
        messages(&program("Row.name", "Row.name.lang(Row.l)", "Row.l")),
        [
            "`label` expects LangText, and this is Text",
            "`plain` expects Text, and this is LangText"
        ]
    );
}

#[test]
fn a_tag_is_added_and_taken_apart_explicitly() {
    let program = program(
        "Row.name.lang(Row.l)",
        "Row.name.lang(Row.l).text()",
        "lang.tag(Row.name.lang(Row.l))",
    );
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
