//! **Well-typed programs write conforming graphs** (the core's Theorem), held
//! over generated sources.
//!
//! The program is the paper's example. Each case generates its three sources
//! from a seed — few ids, so rows repeat, collide and dangle; empty cells; a
//! tag that is no tag — and the run ends one of three ways: the program is
//! refused (its input type, profiled from these sources, does not type it),
//! reading the sources refuses them (they do not conform to the input type),
//! or it writes a graph. The claim is about the third: every graph written
//! conforms to the shapes, by the Theorem's three clauses — each object of a
//! property is of the property's base, each subject has between `n` and `m`
//! of them, and no edge dangles. A case built to conform (`clean`) must reach
//! the third: what reading refuses is only ever what the input type forbids.
//!
//! `age` is declared `Int`: a clean case may leave every `age` empty, and a
//! column with no value profiles as `Text` — there is nothing to infer from.
//!
//! # What it does NOT prove
//!
//! - **The Theorem.** It is proved in the paper; this samples it, on one
//!   program, over 64 seeded inputs. A failure is a counterexample, and a
//!   pass is evidence.
//! - **That the profiled input type is the weakest.** That is the
//!   requirements' own tests (`fossil_mir::requirements`, `tests/counts.rs`).

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

const PROGRAM: &str = "\
type { Character, Mount } := io.shex(\"quijote.shex\")

Character(id: Text) := \"http://ex.org/{id}\"
Mount(id: Text)     := \"http://ex.org/{id}\"

Person := io.csv(\"characters.csv\", types = { age: Int })
Name   := io.csv(\"names.csv\", types = { lang: Lang })
Beast  := io.csv(\"mounts.csv\")

Characters : Character(Person.id) from Person.join(Name, on = Person.id == Name.who)
    name     = Name.text @ Name.lang
    age      = Person.age
    rides    = Mount(Person.mount)

Mounts : Mount(Beast.id) from Beast
    name     = Beast.name @ \"es\"
    species  = Beast.species
";

const SHAPE: &str = "\
PREFIX ex:  <http://ex.org/>
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ex:Character { ex:name rdf:langString + ; ex:age xsd:integer ? ;
               ex:rides @ex:Mount ? }
ex:Mount     { ex:name rdf:langString + ; ex:species xsd:string }
";

/// What a property's objects must be: the Theorem's base `b`.
#[derive(Clone, Copy)]
enum Base {
    /// A literal of this datatype.
    Datatype(&'static str),
    /// A tagged string.
    LangString,
    /// The IRI of a vertex of this type.
    Ref(&'static str),
}

/// `δ(T)`, as the shape document above states it: per type, each property's
/// base and bounds (`None` is unbounded).
/// A property, its base, and its bounds `[n, m]`.
type Property = (&'static str, Base, usize, Option<usize>);

const DELTA: &[(&str, &[Property])] = &[
    (
        "Character",
        &[
            ("http://ex.org/name", Base::LangString, 1, None),
            (
                "http://ex.org/age",
                Base::Datatype("http://www.w3.org/2001/XMLSchema#integer"),
                0,
                Some(1),
            ),
            ("http://ex.org/rides", Base::Ref("Mount"), 0, Some(1)),
        ],
    ),
    (
        "Mount",
        &[
            ("http://ex.org/name", Base::LangString, 1, None),
            (
                "http://ex.org/species",
                Base::Datatype("http://www.w3.org/2001/XMLSchema#string"),
                1,
                Some(1),
            ),
        ],
    ),
];

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// A small deterministic generator: xorshift64*, so a failing seed is a case
/// anyone can run again.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    const fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).expect("small")
    }
    /// True with probability `p` percent.
    fn chance(&mut self, p: usize) -> bool {
        self.below(100) < p
    }
    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

/// One case's three sources. `clean` builds them to conform to the input
/// type the program needs; otherwise each defect has a chance.
fn sources(rng: &mut Rng, clean: bool) -> [String; 3] {
    let defect = |rng: &mut Rng, p: usize| !clean && rng.chance(p);
    let beasts = ["rocinante", "rucio", "clavileno"];

    let mut mounts = String::from("id,name,species\n");
    let n_mounts = 1 + rng.below(3);
    for (i, id) in beasts.iter().take(n_mounts).enumerate() {
        let species = rng.pick(&["horse", "donkey", "wood"]);
        let name = if defect(rng, 5) { "" } else { id };
        let species = if defect(rng, 5) { "" } else { species };
        let _ = writeln!(mounts, "{id},{name},{species}");
        // The same mount again, with another species: two values for one.
        if i == 0 && defect(rng, 10) {
            let _ = writeln!(mounts, "{id},{name},stone");
        }
    }

    let mut people = String::from("id,age,mount\n");
    let mut ids = Vec::new();
    for id in ["quijote", "sancho", "dulcinea", "teresa"] {
        if !rng.chance(70) {
            continue;
        }
        ids.push(id);
        let age = if rng.chance(30) {
            String::new()
        } else {
            (20 + rng.below(40)).to_string()
        };
        let mount = if rng.chance(30) {
            ""
        } else if defect(rng, 10) {
            "pegaso" // no row of `Beast` writes it
        } else {
            beasts[rng.below(n_mounts)]
        };
        let id_cell = if defect(rng, 4) { "" } else { id };
        let _ = writeln!(people, "{id_cell},{age},{mount}");
        // The same character again, older: two ages for one.
        if defect(rng, 10) {
            let _ = writeln!(people, "{id},{},{mount}", 70 + rng.below(9));
        }
    }

    let mut names = String::from("who,text,lang\n");
    for id in &ids {
        for _ in 0..=rng.below(2) {
            let lang = if defect(rng, 5) {
                "español" // no BCP 47 tag
            } else if defect(rng, 4) {
                ""
            } else {
                rng.pick(&["es", "en", "fr"])
            };
            let text = if defect(rng, 4) { "" } else { id };
            let _ = writeln!(names, "{id},{text} {lang},{lang}");
        }
    }
    [people, names, mounts]
}

/// Every way `triples` breaks the Theorem, as sentences; empty when it
/// conforms.
fn violations(triples: &[support::Triple]) -> Vec<String> {
    let mut of_type: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for t in triples {
        of_type
            .entry(t.ty.as_str())
            .or_default()
            .insert(t.s.as_str());
    }
    let mut out = Vec::new();
    for (ty, properties) in DELTA {
        for subject in of_type.get(ty).into_iter().flatten() {
            for (predicate, base, min, max) in *properties {
                let objects: Vec<&support::Triple> = triples
                    .iter()
                    .filter(|t| t.s == *subject && t.p == *predicate && t.p != RDF_TYPE)
                    .collect();
                let n = objects.len();
                if n < *min || max.is_some_and(|m| n > m) {
                    out.push(format!(
                        "{subject} has {n} `{predicate}`, outside [{min}, {max:?}]"
                    ));
                }
                for o in objects {
                    let fits = match base {
                        Base::Datatype(d) => o.datatype.as_deref() == Some(*d) && o.lang.is_none(),
                        Base::LangString => o.lang.as_deref().is_some_and(|l| !l.is_empty()),
                        Base::Ref(target) => of_type
                            .get(target)
                            .is_some_and(|subjects| subjects.contains(o.o.as_str())),
                    };
                    if !fits {
                        out.push(format!(
                            "{subject} `{predicate}` {:?} is not of its base",
                            o.o
                        ));
                    }
                }
            }
        }
    }
    out
}

#[test]
fn every_graph_a_well_typed_program_writes_conforms() {
    let mut outcomes: BTreeMap<&str, usize> = BTreeMap::new();
    for seed in 0..64_u64 {
        let mut rng = Rng::new(seed);
        let clean = seed % 4 == 0;
        let [people, names, mounts] = sources(&mut rng, clean);
        let dir = support::write_dir(&[
            ("quijote.fossil", PROGRAM),
            ("quijote.shex", SHAPE),
            ("characters.csv", &people),
            ("names.csv", &names),
            ("mounts.csv", &mounts),
        ]);
        let result = support::triples(&dir.path().join("quijote.fossil"));
        let refusal = result.as_ref().err().cloned().unwrap_or_default();
        let outcome = match result {
            Ok(triples) => {
                let broken = violations(&triples);
                assert!(
                    broken.is_empty(),
                    "seed {seed}: a graph that does not conform:\n{}\n\n{people}\n{names}\n{mounts}",
                    broken.join("\n")
                );
                "written"
            }
            Err(e) if e.starts_with("compile:") => "refused by its type",
            Err(_) => "refused on reading",
        };
        assert!(
            !clean || outcome == "written",
            "seed {seed}: sources built to conform were refused: {refusal}\n\n{people}\n{names}\n{mounts}"
        );
        *outcomes.entry(outcome).or_default() += 1;
    }
    // The generator reaches all three ends, or it samples less than it says.
    for end in ["written", "refused by its type", "refused on reading"] {
        assert!(outcomes.get(end).copied().unwrap_or(0) > 0, "{outcomes:?}");
    }
}
