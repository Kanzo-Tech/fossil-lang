//! **A decimal is exact, and is written as one.**
//!
//! A CSV column of numbers is what the engine reads it as: `12.50` in a column
//! `DuckDB` reads as `DOUBLE` is a `Float`, `xsd:double` by R2RML's natural
//! mapping, whatever its text (`fossil-profile`'s `Pending::Describe`). A
//! `Float` does not fill a decimal slot, since a binary64 is not exact, so a
//! decimal is said: `parse.decimal`, or a source whose engine type is a
//! `DECIMAL`. It is written `"12.5"^^xsd:decimal`, XML Schema 1.1's canonical
//! form. An `Int` fills a decimal slot (`Int <: Decimal`). An `xsd:double` slot
//! takes all three, by promotion.

#![allow(clippy::literal_string_with_formatting_args)]

mod support;

const SHAPE: &str = "\
PREFIX ex:  <https://example.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

ex:Item {
  ex:price  xsd:decimal ;
  ex:weight xsd:double
}
";

const ITEMS: &str = "\
id|price|count|ratio
1|12.50|3|0.25
2|0.1|40|1.5
";

fn program(price: &str, weight: &str) -> String {
    format!(
        "type {{ Item }} := io.shex(\"item.shex\")\n\
         Item(id: Int) := \"https://example.org/item/{{id}}\"\n\
         Row := io.csv(\"items.csv\", delimiter = \"|\")\n\n\
         Items : Item(Row.id) from Row\n    \
             price  = {price}\n    \
             weight = {weight}\n"
    )
}

fn dir(program: &str) -> tempfile::TempDir {
    support::write_dir(&[
        ("item.shex", SHAPE),
        ("items.csv", ITEMS),
        ("item.fossil", program),
    ])
}

fn messages(program: &str) -> Vec<String> {
    support::check(&dir(program).path().join("item.fossil"))
        .diagnostics
        .iter()
        .map(fossil_base::Diagnostic::message)
        .collect()
}

fn written(program: &str, predicate: &str) -> Vec<(String, Option<String>)> {
    let dir = dir(program);
    let mut out: Vec<(String, Option<String>)> = support::triples(&dir.path().join("item.fossil"))
        .expect("the program runs")
        .into_iter()
        .filter(|t| t.p == format!("https://example.org/{predicate}"))
        .map(|t| (t.o, t.datatype))
        .collect();
    out.sort();
    out
}

#[test]
fn a_float_is_no_decimal() {
    assert_eq!(
        messages(&program("Row.ratio / 2", "Row.ratio")),
        ["`price` expects Decimal, and this is Float"]
    );
}

#[test]
fn a_csv_number_is_a_float_and_a_decimal_is_said() {
    assert_eq!(
        messages(&program("Row.price", "Row.price")),
        ["`price` expects Decimal, and this is Float"]
    );
    let xsd = |name: &str| Some(format!("http://www.w3.org/2001/XMLSchema#{name}"));
    let parsed = program("parse.decimal(\"{Row.id}.50\")", "Row.price");
    assert!(messages(&parsed).is_empty(), "{:#?}", messages(&parsed));
    assert_eq!(
        written(&parsed, "price"),
        [
            ("1.5".to_string(), xsd("decimal")),
            ("2.5".to_string(), xsd("decimal"))
        ]
    );
    assert_eq!(
        written(&parsed, "weight"),
        [
            ("1.0E-1".to_string(), xsd("double")),
            ("1.25E1".to_string(), xsd("double"))
        ]
    );
}

#[test]
fn an_int_fills_a_decimal_and_promotes_to_a_float() {
    let program = program("Row.count", "Row.count");
    assert!(messages(&program).is_empty(), "{:#?}", messages(&program));
    let xsd = |name: &str| Some(format!("http://www.w3.org/2001/XMLSchema#{name}"));
    assert_eq!(
        written(&program, "price"),
        [
            ("3".to_string(), xsd("decimal")),
            ("40".to_string(), xsd("decimal"))
        ]
    );
    assert_eq!(
        written(&program, "weight"),
        [
            ("3.0E0".to_string(), xsd("double")),
            ("4.0E1".to_string(), xsd("double"))
        ]
    );
}
