//! **Max over two mappings of a type**: the denial ranges over the union of
//! the writers, so two mappings of a type that write a single-valued field are
//! checked together on the rows that name one vertex. Compile time drops the
//! check only when the writers write one constant, or one term over the holes
//! of the identity; otherwise reading decides, and only a vertex both name
//! with two values fails.

mod support;

const SHAPE: &str = "\
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
<http://ex/Service> { <http://ex/kind> xsd:string ; <http://ex/note> xsd:string ? }
";

fn run(mappings: &str) -> Result<Vec<support::Triple>, String> {
    let program = format!(
        "type {{ Service }} := io.shex(\"p.shex\")\n\
         Service(id: Text) := \"http://ex/s/{{id}}\"\n\
         C := io.csv(\"c.csv\")\n\
         D := io.csv(\"d.csv\")\n{mappings}"
    );
    let dir = support::write_dir(&[
        ("p.fossil", &program),
        ("p.shex", SHAPE),
        ("c.csv", "id,note\na,x\nb,y\n"),
        ("d.csv", "id,note\nb,z\nc,w\n"),
    ]);
    support::triples(&dir.path().join("p.fossil"))
}

#[test]
fn a_constant_written_from_two_sources_agrees() {
    let triples = run("ByC : Service(C.id) from C\n    kind = \"service\"\n\n\
         ByD : Service(D.id) from D\n    kind = \"service\"\n")
    .expect("one constant, written the same by both");
    let kinds = triples.iter().filter(|t| t.p == "http://ex/kind").count();
    assert_eq!(kinds, 3, "a, b and c, b once: {triples:?}");
}

#[test]
fn a_column_written_from_two_sources_is_checked_on_reading() {
    let err = run(
        "ByC : Service(C.id) from C\n    kind = \"service\"\n    note = C.note\n\n\
         ByD : Service(D.id) from D\n    kind = \"service\"\n    note = D.note\n",
    )
    .expect_err("`b` would have two notes");
    assert!(
        !err.starts_with("compile:")
            && err.contains("`Service.note`: http://ex/s/b has y, z, and a `Service` takes one"),
        "{err}"
    );
}

const PAIR: &str = "\
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
<http://ex/Service> { <http://ex/note> xsd:string ? }
";

fn pair(mappings: &str) -> Result<Vec<support::Triple>, String> {
    let program = format!(
        "type {{ Service }} := io.shex(\"p.shex\")\n\
         Service(id: Text, k: Text) := \"http://ex/s/{{id}}/{{k}}\"\n\
         L := io.csv(\"l.csv\")\n\
         C := io.csv(\"c.csv\")\n\
         D := io.csv(\"d.csv\")\n{mappings}"
    );
    let dir = support::write_dir(&[
        ("p.fossil", &program),
        ("p.shex", PAIR),
        ("l.csv", "id,note\na,x\nb,y\n"),
        ("c.csv", "id,k\na,p\nb,q\n"),
        ("d.csv", "id,k\na,p\nb,r\n"),
    ]);
    support::triples(&dir.path().join("p.fossil"))
}

/// The identities differ in `C` and `D` and agree in `L`, the one source the
/// value reads: `L.id → L.note` is what the writers need.
#[test]
fn writers_agree_on_the_source_the_value_reads() {
    let triples = pair(
        "ByC : Service(L.id, C.k) from L.join(C, on = L.id == C.id)\n    note = L.note\n\n\
         ByD : Service(L.id, D.k) from L.join(D, on = L.id == D.id)\n    note = L.note\n",
    )
    .expect("the identity puts `L.id` first in both");
    let notes = triples.iter().filter(|t| t.p == "http://ex/note").count();
    assert_eq!(notes, 3, "a/p once, b/q and b/r: {triples:?}");
}

/// `L.id` is the first value of one identity and the second of the other, so
/// two rows that name one vertex need not agree on it — and on these rows no
/// vertex is named by both, so the check finds nothing.
#[test]
fn writers_that_put_the_source_at_other_positions_are_checked() {
    let triples = pair(
        "ByC : Service(L.id, C.k) from L.join(C, on = L.id == C.id)\n    note = L.note\n\n\
         ByD : Service(D.k, L.id) from L.join(D, on = L.id == D.id)\n    note = L.note\n",
    )
    .expect("no vertex is named twice");
    let notes = triples.iter().filter(|t| t.p == "http://ex/note").count();
    assert_eq!(notes, 4, "{triples:?}");
}
