//! **A field whose range is `@A OR @B` names the alternative its constructor
//! does.** `rule = Q(…)` is an edge to a `Q` and to no `R`: the inclusion it
//! requires is into `Q`'s source, and its identity is `Q`'s columns.
//!
//! # What it does NOT prove
//!
//! - **A value that is no constructor application.** A hand-written IRI in an
//!   edge slot names no type, and keeps one edge per alternative.

mod support;

const SHAPE: &str = "\
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
<http://ex/S> { <http://ex/rule> @<http://ex/R> OR @<http://ex/Q> * }
<http://ex/R> { <http://ex/d> xsd:integer ? }
<http://ex/Q> { <http://ex/d> xsd:integer ? }
";

fn run(program: &str, r: &str, q: &str) -> Result<Vec<support::Triple>, String> {
    let dir = support::write_dir(&[
        ("p.fossil", program),
        ("p.shex", SHAPE),
        ("r.csv", r),
        ("q.csv", q),
    ]);
    support::triples(&dir.path().join("p.fossil"))
}

const HEAD: &str = "\
type { S, R, Q } := io.shex(\"p.shex\")
S(id: Text) := \"http://ex/s/{id}\"
R(id: Text) := \"http://ex/r/{id}\"
C := io.csv(\"r.csv\")
D := io.csv(\"q.csv\")
Rs : R(C.id) from C
";

#[test]
fn an_edge_to_one_alternative_requires_its_inclusion_and_no_other() {
    // `x` is a `Q` and no `R`: checked against `R`'s source as well, the read
    // would refuse a reference that does not dangle.
    let program = format!(
        "{HEAD}Q(id: Text) := \"http://ex/q/{{id}}\"\n\
         Qs : Q(D.id) from D\n\
         Ss : S(D.id) from D\n    rule = Q(D.id)\n"
    );
    let triples = run(&program, "id\na\n", "id\nx\n").expect("`x` is a `Q`");
    let rules: Vec<_> = triples.iter().filter(|t| t.p == "http://ex/rule").collect();
    assert_eq!(rules.len(), 1, "{triples:?}");
    assert_eq!(rules[0].o, "http://ex/q/x");
}

#[test]
fn an_edge_to_an_alternative_of_two_columns_is_named_by_both() {
    let program = format!(
        "{HEAD}Q(id: Text, n: Int) := \"http://ex/q/{{id}}/{{n}}\"\n\
         Qs : Q(D.id, D.n) from D\n\
         Ss : S(D.id) from D\n    rule = Q(D.id, D.n)\n"
    );
    let triples = run(&program, "id\na\n", "id,n\nx,1\n").expect("`(x, 1)` is a `Q`");
    assert!(
        triples
            .iter()
            .any(|t| t.p == "http://ex/rule" && t.o == "http://ex/q/x/1"),
        "{triples:?}"
    );
}
