//! **What a graph's sources are, and the program that maps them** — `infer` and `write`.
//!
//! [`infer`] reads a profile (`fossil_profile`) as the tables of a [`Schema`] — W3C CSVW's words:
//! each column's datatype, each table's primary key, the table each column references — taking
//! every facet a host declared as declared and inferring the rest, each choice between candidates
//! a [`Decision`] with the features it rests on. [`write()`] reads a schema as W3C's Direct
//! Mapping reads a database's keys, and answers the program and the `ShExJ` document its types are
//! imported from, every IRI under the workspace's base: the types imported, the sources bound,
//! each type's constructor, one mapping per type and one more per relation read across a link
//! file. Everything derived from a schema — an IRI, a constructor, a quoted column, a join — is
//! fossil's, because it is knowledge of the language.
//!
//! What `write` is NOT is an oracle. Its output is a program like any other, and the checker reads
//! it: a field whose primitive is not its column's, or a relation to a type with no key, is said at
//! its span, as it would be in a program a person wrote.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use fossil_base::CONSTRUCTOR_PREFIX;
use fossil_base::sources::InferredColumn;
use fossil_graph_schema::{Occurs, OutputShapes, Primitive, PropertyConstraint, Shape, Term, Xsd};
use fossil_hir::def_map::reader_option_of;
use fossil_profile::{ColumnStats, Inclusion, Profile, SourceProfile};
use fossil_syntax::name::{escape, identifier, spell};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod hopf;

/// What a host has decided a graph holds: the sources it reads, the types over them and the
/// relations between them. `write` makes it a program.
#[derive(Debug, Clone)]
struct Model {
    /// The files the program binds, in the order it binds them.
    pub sources: Vec<ModelSource>,
    pub types: Vec<ModelType>,
    pub edges: Vec<ModelEdge>,
}

/// `<name> := io.<format>("<reference>")`.
#[derive(Debug, Clone)]
struct ModelSource {
    /// The binding every reference to it is qualified by: one `IDENT`.
    pub name: String,
    /// The constructor that reads it: `csv`, `parquet`, `json`.
    pub format: String,
    pub reference: String,
    /// The value of the reader option its format's catalogue row declares (`|`, written
    /// `delimiter = "|"` on `csv`), verbatim. A format that declares none writes none.
    pub option: Option<String>,
    /// The type the program reads each column it names at, over the one the reader inferred:
    /// `types = { born: Date }` (`catalogue.bnf`, *`types`, the program's word on a column*).
    /// Reading the source checks it, so a column is named here only when every value of it is
    /// written as one ([`fossil_profile::ColumnStats::written_as`]).
    pub types: BTreeMap<String, Primitive>,
}

/// A type of a [`Model`].
#[derive(Debug, Clone)]
struct ModelType {
    pub name: String,
    /// The binding of the source its rows are read from.
    pub source: String,
    /// The columns of `source` that identify one — a key, or a link file's two ends — each the
    /// parameter of the type's constructor it fills: its `name`, and its `primitive` the
    /// parameter's type. Never optional: every thing has its identity.
    pub identity: Vec<ModelField>,
    pub fields: Vec<ModelField>,
}

/// A column of a source, kept as a field of a [`ModelType`].
#[derive(Debug, Clone)]
struct ModelField {
    /// The name the program writes: one `IDENT`.
    pub name: String,
    /// The column of the type's source it is read from, as the source names it.
    pub column: String,
    pub primitive: Primitive,
    /// The datatype the shape declares when it is not the primitive's own: `xsd:gYear` for an
    /// `Int` that is a year (Int ⇝ gYear). Absent, the primitive's canonical datatype.
    pub datatype: Option<Xsd>,
    /// Some rows have none: the field is `Option<…>`.
    pub optional: bool,
}

/// A relation of a [`Model`], from one type to another: a column holding the `to`'s key, on the
/// `from`'s own source, or on a link file joined to it.
#[derive(Debug, Clone)]
struct ModelEdge {
    /// The field of `from` that holds it.
    pub name: String,
    pub from: String,
    pub to: String,
    /// The binding of the source that holds the `to`'s key: the `from`'s own, or a link file's.
    pub on: String,
    /// The column of `on` that holds the `to`'s key.
    pub column: String,
    /// On a link file, its column that holds the `from`'s key: `on` is joined to the `from`'s
    /// source by it, in a mapping of its own.
    pub join: Option<String>,
    /// Zero or more per `from`: `Seq<Ref<…>>`.
    pub many: bool,
    /// Some `from` has none: `Option<Ref<…>>`.
    pub optional: bool,
}

/// `base` with exactly one trailing `/`: the root every IRI of a workspace is under.
fn root(base: &str) -> String {
    if base.ends_with('/') {
        base.to_string()
    } else {
        format!("{base}/")
    }
}

/// How a name in the data is said as words: `birth_date` is `birth date` and `LaureateAward` is
/// `laureate award`. A boundary is a lower-case letter or digit before a capital, and a run of
/// `_`, `-` and `.` is one space.
fn spoken(name: &str) -> String {
    let mut spaced = String::with_capacity(name.len() + 4);
    let mut previous = '\0';
    for c in name.chars() {
        if c.is_ascii_uppercase() && (previous.is_ascii_lowercase() || previous.is_ascii_digit()) {
            spaced.push(' ');
        }
        spaced.push(c);
        previous = c;
    }
    let mut words = String::with_capacity(spaced.len());
    let mut in_run = false;
    for c in spaced.chars() {
        if matches!(c, '_' | '-' | '.') {
            if !in_run {
                words.push(' ');
            }
            in_run = true;
        } else {
            in_run = false;
            words.push(c);
        }
    }
    words.trim().to_lowercase()
}

/// `Source.column`, the column spelled as the lexer has it: `Source."a.column"` when it is not
/// a name (`fossil_syntax::name::spell`).
fn column(source: &str, column: &str) -> String {
    format!("{source}.{}", spell(column))
}

/// A type's constructor: its things' IRI prefix under `base`, and one hole per parameter, one
/// per column of its identity — `Laureate(id: Int) := "https://acme.example/id/laureate/{id}"`.
/// The holes are apart by `/`, which IRI encoding escapes inside a value, so the constructor is
/// injective. The prefix is the workspace's and the type's, never the mapping's author's.
fn constructor(ty: &ModelType, base: &str) -> String {
    let params: Vec<String> = ty
        .identity
        .iter()
        .map(|k| format!("{}: {}", k.name, k.primitive))
        .collect();
    let holes: Vec<String> = ty
        .identity
        .iter()
        .map(|k| format!("{{{}}}", k.name))
        .collect();
    format!(
        "{}({}) := \"{}id/{}/{}\"",
        ty.name,
        params.join(", "),
        escape(&root(base)),
        escape(&spoken(&ty.name).replace(' ', "-")),
        holes.join("/")
    )
}

/// A type applied to its identity's columns: `Laureate(laureates.id)`.
fn identity(ty: &ModelType) -> String {
    let args: Vec<String> = ty
        .identity
        .iter()
        .map(|k| column(&ty.source, &k.column))
        .collect();
    format!("{}({})", ty.name, args.join(", "))
}

/// A relation's count: `many` wins over `optional`, as a sequence is already empty.
const fn relation(edge: &ModelEdge) -> Occurs {
    match (edge.many, edge.optional) {
        (true, _) => Occurs { min: 0, max: None },
        (false, true) => Occurs {
            min: 0,
            max: Some(1),
        },
        (false, false) => Occurs {
            min: 1,
            max: Some(1),
        },
    }
}

/// `Award` → `Award`, `affiliation` → `Affiliation`: a mapping's name from a type's and an edge's.
fn upper(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// What [`write()`] answers: the program, and the `ShExJ` document its types are imported
/// from, which the host stores where the program's `io.shex("…")` names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Written {
    pub program: String,
    pub shapes: String,
    /// The tables nothing identifies a row of, which no relation crosses: not bound.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
}

/// The shapes `model` implies, every IRI under `vocab`: one shape `<vocab><Type>` per type, each
/// field a property `<vocab><name>` of its primitive's datatype, optional or exactly one, and
/// each relation a property to the shape of its `to`. A property's name is its predicate's local
/// name, which is the field's name, so the mapping's keys are the shape's.
fn shapes(model: &Model, vocab: &str) -> OutputShapes {
    let property = |name: &str, term, targets, occurs| PropertyConstraint {
        name: name.to_string(),
        predicate: format!("{vocab}{name}"),
        term,
        targets,
        occurs,
        span: None,
        annotations: Vec::new(),
        languages: Vec::new(),
    };
    let types =
        model.types.iter().map(|t| Shape {
            iri: format!("{vocab}{}", t.name),
            properties: t
                .fields
                .iter()
                .map(|f| {
                    // An `Iri` is no literal: it is the IRI node, `ShEx`'s `IRI`.
                    let term = f
                        .datatype
                        .clone()
                        .or_else(|| Xsd::try_from(f.primitive).ok())
                        .map_or(Term::Iri, |dt| Term::Literal(Some(dt)));
                    let occurs = Occurs {
                        min: u32::from(!f.optional),
                        max: Some(1),
                    };
                    property(&f.name, Some(term), Vec::new(), occurs)
                })
                .chain(model.edges.iter().filter(|e| e.from == t.name).map(|e| {
                    property(&e.name, None, vec![format!("{vocab}{}", e.to)], relation(e))
                }))
                .collect(),
            span: None,
            annotations: Vec::new(),
        });
    OutputShapes::new(types.collect(), Vec::new())
}

/// The program `model` implies, every IRI under `base`, and the `ShExJ` document it imports its
/// types from, named `document` in the program: the types imported from it, each one's
/// constructor, each source bound, then one mapping per type, applying its constructor, each
/// field from its column and each relation
/// read on its own source; then one more per relation read across a link file, joined to it on
/// the type's first identity column, writing again what the type requires: its fields that are
/// not optional and the relations it holds exactly one of.
///
/// Deterministic: the same model writes the same text.
#[must_use]
fn program(model: &Model, base: &str, document: &str) -> Written {
    let vocab = format!("{}vocab/", root(base));
    let mut out = String::new();

    if !model.types.is_empty() {
        let names: Vec<&str> = model.types.iter().map(|t| t.name.as_str()).collect();
        let _ = writeln!(
            out,
            "type {{ {} }} := io.shex(\"{}\")",
            names.join(", "),
            escape(document)
        );
        for t in &model.types {
            let _ = writeln!(out, "{}", constructor(t, base));
        }
        out.push('\n');
    }

    for s in &model.sources {
        let constructor = format!("{CONSTRUCTOR_PREFIX}{}", s.format);
        let option = s
            .option
            .as_deref()
            .zip(reader_option_of(&constructor))
            .map(|(value, name)| format!(", {name} = \"{}\"", escape(value)))
            .unwrap_or_default();
        let types = if s.types.is_empty() {
            String::new()
        } else {
            let named: Vec<String> = s
                .types
                .iter()
                .map(|(column, primitive)| format!("{}: {primitive}", spell(column)))
                .collect();
            format!(", types = {{ {} }}", named.join(", "))
        };
        let _ = writeln!(
            out,
            "{} := {constructor}(\"{}\"{option}{types})",
            s.name,
            escape(&s.reference)
        );
    }

    for t in &model.types {
        let identity = identity(t);
        let field = |f: &ModelField| format!("    {} = {}", f.name, column(&t.source, &f.column));
        let edge =
            |e: &ModelEdge| format!("    {} = {}({})", e.name, e.to, column(&e.on, &e.column));
        let edges: Vec<&ModelEdge> = model.edges.iter().filter(|e| e.from == t.name).collect();

        let _ = write!(out, "\n{}Rows : {identity} from {}\n", t.name, t.source);
        for f in &t.fields {
            let _ = writeln!(out, "{}", field(f));
        }
        for e in edges.iter().filter(|e| e.join.is_none()) {
            let _ = writeln!(out, "{}", edge(e));
        }

        for e in edges.iter().filter(|e| e.join.is_some()) {
            let (Some(key), Some(join)) = (t.identity.first(), e.join.as_deref()) else {
                continue;
            };
            let _ = write!(
                out,
                "\n{}{} : {identity} from {}.join({}, on = {} == {})\n",
                t.name,
                upper(&e.name),
                t.source,
                e.on,
                column(&t.source, &key.column),
                column(&e.on, join)
            );
            for f in t.fields.iter().filter(|f| !f.optional) {
                let _ = writeln!(out, "{}", field(f));
            }
            for required in edges
                .iter()
                .filter(|r| r.join.is_none() && !r.many && !r.optional)
            {
                let _ = writeln!(out, "{}", edge(required));
            }
            let _ = writeln!(out, "{}", edge(e));
        }
    }
    Written {
        program: out,
        shapes: fossil_shapes::shex::encode(&shapes(model, &vocab)),
        left_out: Vec::new(),
    }
}

/// The program `schema` implies, every IRI under `base`, and the `ShExJ` document it imports its
/// types from, named `document` in the program: the Direct Mapping of its tables ([`direct`]),
/// written as [`program`] lays a model out — and the tables it left out.
///
/// Deterministic: the same schema writes the same text.
#[must_use]
pub fn write(schema: &Schema, base: &str, document: &str) -> Written {
    let (model, left_out) = direct(schema);
    Written {
        left_out,
        ..program(&model, base, document)
    }
}

// ── The schema: what a person declares, and what `infer` fills in ──────────────────────────────

/// What a graph's sources are, in the words of W3C's *Metadata Vocabulary for Tabular Data*
/// (CSVW): each source a table, with its columns' datatypes, the columns that identify a row
/// (`primaryKey`) and the column each foreign key is (`references`, CSVW's `foreignKeys` of one
/// column). It is both what a host declares and what [`infer`] answers: a facet a host declared
/// is taken as declared, and every other is inferred from the profile — as `DuckDB`'s
/// `sniff_csv` answers the `read_csv` call one would write, and the options one passes win.
/// [`write()`] reads it as the W3C *Direct Mapping* reads a database's declared keys.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct Schema {
    #[serde(default)]
    pub tables: Vec<TableSchema>,
}

/// One source, as CSVW describes a table.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TableSchema {
    /// The binding every reference to it is qualified by: one `IDENT`.
    pub source: String,
    /// The constructor that reads it: `csv`, `parquet`, `json`. The profile's; a host declares
    /// none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// The reference the program reads it by. The profile's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reference: String,
    /// The value of the reader option its format's catalogue row declares (`|`, written
    /// `delimiter = "|"` on `csv`), verbatim. The profile's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    /// The columns that identify one row; empty for none. Absent in a declaration: inferred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_key: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<Column>,
}

/// One column of a [`TableSchema`], as CSVW describes one. Each facet absent in a declaration is
/// inferred.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    /// The column as the source names it.
    pub name: String,
    /// The type the source's reader reads it at: the profile's, never declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub described: Option<Primitive>,
    /// Every row has a value. The profile's.
    #[serde(default)]
    pub required: bool,
    /// The datatype its values are written as: `xsd:date`, `xsd:gYear`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datatype: Option<Xsd>,
    /// The source whose primary key it holds, or `null` for a value that holds none. Absent:
    /// inferred, and absent in an answer for a column no source's key holds every value of.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "text_or_null")]
    pub references: Option<Option<String>>,
    /// The graph leaves it out: of two columns whose words make one name, the one that does not
    /// keep it (CSVW's `suppressOutput`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppress_output: Option<bool>,
}

/// `string | null`: what [`Column::references`] holds when present.
fn text_or_null(_: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
    schemars::schema::SchemaObject {
        instance_type: Some(
            vec![
                schemars::schema::InstanceType::String,
                schemars::schema::InstanceType::Null,
            ]
            .into(),
        ),
        ..Default::default()
    }
    .into()
}

/// A field that is present is `Some`, even `null`: absent is `None` by `default`.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// One facet [`infer`] chose between candidates for, and what each candidate rests on. A host
/// shows the person those not `settled` and declares the one they pick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Decision {
    /// The source it is about.
    pub table: String,
    /// The column it is about: for [`Facet::Name`], the name the columns share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    pub facet: Facet,
    /// The evidence chose without a weight choosing for it: the first candidate is no worse than
    /// every other in each feature, or the features agree. Not settled, the schema stands at the
    /// first candidate, and the person may say otherwise.
    pub settled: bool,
    /// Best first; the schema holds the first.
    pub candidates: Vec<Candidate>,
}

/// What a [`Decision`] is about, and what its candidates' values are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Facet {
    /// A table's `primaryKey`: each value its columns, empty for none.
    PrimaryKey,
    /// A column's `datatype`: each value one datatype IRI.
    Datatype,
    /// A column's `references`: each value one source, empty for a value.
    References,
    /// Which of the columns whose words make one name keeps it: each value one column.
    Name,
}

/// One answer a [`Decision`] weighed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Candidate {
    pub value: Vec<String>,
    /// `HoPF`'s score, the average of `features`; absent where nothing is scored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<Feature>,
}

/// One fact a [`Candidate`] rests on, by its name in the paper it comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Feature {
    pub name: String,
    pub value: f64,
}

impl Feature {
    fn new(name: &str, value: f64) -> Self {
        Self {
            name: name.to_string(),
            value,
        }
    }
}

/// What [`infer`] answers: the schema, every facet filled, and each choice it made between
/// candidates.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct Inferred {
    pub schema: Schema,
    pub decisions: Vec<Decision>,
}

/// The words a column's name says a year with, as [`spoken`] splits it: `year`, `award_year`
/// and `yearFounded` do, `years` and `yearly` do not.
pub const YEAR_WORDS: [&str; 3] = ["year", "año", "anio"];

/// A year written with four digits: what `xsd:gYear`'s lexical form writes without padding, and
/// a range a count or an identifier leaves as often as it lands in it.
const YEARS: std::ops::RangeInclusive<i64> = 1000..=9999;

const G_YEAR: &str = "http://www.w3.org/2001/XMLSchema#gYear";
const INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
/// What CSVW calls an IRI's datatype; [`Primitive::Iri`] has no XSD of its own, being a node.
const ANY_URI: &str = "http://www.w3.org/2001/XMLSchema#anyURI";

/// The datatype a value of `primitive` is written as.
fn datatype_of(primitive: Primitive) -> Xsd {
    Xsd::try_from(primitive).unwrap_or_else(|_| Xsd::new(ANY_URI))
}

/// A datatype's local name, however it is spelled: `date` of `xsd:date` and of `http://…#date`.
fn local(datatype: &Xsd) -> &str {
    datatype
        .as_str()
        .rsplit(['#', '/', ':'])
        .next()
        .unwrap_or_default()
}

/// The primitive a value written as `datatype` is, `Text` for one outside the lattice.
fn primitive_of(datatype: &Xsd) -> Primitive {
    if local(datatype) == "anyURI" {
        return Primitive::Iri;
    }
    Primitive::try_from(datatype).unwrap_or(Primitive::Text)
}

/// The schema a profile implies, every facet `declared` names taken as it is.
///
/// What is inferred, and from what — `HoPF` (Jiang and Naumann, `JIIS` 2020) over the facts
/// `fossil_profile` keeps, then the Direct Mapping's own reading of a key:
///
/// - **A table's key** is one of its candidate keys, scored by `HoPF`'s four features (§4.1:
///   columns, value length, position, a key's suffix, [`hopf::key`]). The best is taken; it is
///   *settled* when it is no worse than every other in each feature, so the average's equal
///   weights chose nothing. `HoPF` prunes candidates below the largest gap in score (its *cliff*,
///   §5.3) and then chooses holistically with the references; here a source's candidates are few
///   and its key is chosen alone, the references then read against it.
/// - **A column's reference** is an inclusion of its values in another table's key, scored by
///   `HoPF`'s two features (§4.2: name similarity and value distribution, [`hopf::reference`]).
///   `HoPF`'s pruning holds (§5.2, §5.4): a column that is its table's key references nothing, one
///   whose values are a run of a key's with none between (`1…5` in `1…24`) references nothing
///   when it is a key in its own right, and a column references one table, its best. It is a
///   reference when its score is at least ½ and *settled* when both features are on that side of
///   ½ — name and data agree; where they do not, the score stands and the person is asked.
///   **Departure:** `HoPF` stops adding references once every table is connected (§5.4, *Schema
///   connectivity*), assuming the schema is a spanning tree; a graph often holds two relations
///   between the same types — born in, died in — and nothing here stops at the first.
/// - **A link file** — no key, two columns each a reference — is a relation across it, as D2RQ
///   and Ontop read one; one that holds more columns is asked, standing at a key of the two, as
///   only a type of its own reads the rest.
/// - **A column's datatype** is the one every value of it is written as
///   ([`ColumnStats::written_as`], over every row), else the reader's; a column of four-digit
///   integers whose name says a year is asked, standing at `xsd:gYear`.
/// - **Two columns whose words make one name** ([`identifier`](fossil_syntax::name::identifier))
///   are asked which keeps it; the other is suppressed. A suffix is not the answer.
///
/// *What would reverse a rule:* graphs whose people change most of its decisions — the features
/// it reads are the place to fix, with the paper's evaluation to measure the fix against.
#[must_use]
#[allow(clippy::too_many_lines)] // one pass per facet, in the order each reads the last
pub fn infer(profile: &Profile, declared: &Schema) -> Inferred {
    let mut decisions: Vec<Decision> = Vec::new();
    let declared_table = |source: &str| declared.tables.iter().find(|t| t.source == source);
    let declared_column = |source: &str, column: &str| {
        declared_table(source).and_then(|t| t.columns.iter().find(|c| c.name == column))
    };
    let sources: Vec<&SourceProfile> = profile
        .sources
        .iter()
        .filter(|s| s.format.is_some())
        .collect();

    // ── datatypes, and each table's columns ──
    let mut tables: Vec<TableSchema> = Vec::new();
    for s in &sources {
        let mut columns = Vec::new();
        for c in &s.descriptor.columns {
            let stats = s.columns.iter().find(|st| st.name == c.name);
            let declared = declared_column(&s.binding, &c.name);
            let datatype = declared
                .and_then(|d| d.datatype.clone())
                .unwrap_or_else(|| datatype(&s.binding, c, stats, &mut decisions));
            columns.push(Column {
                name: c.name.to_string(),
                described: Some(c.primitive),
                required: stats.map_or(!c.optional, |st| st.null_count == 0),
                datatype: Some(datatype),
                references: declared.and_then(|d| d.references.clone()),
                suppress_output: declared.and_then(|d| d.suppress_output),
            });
        }
        tables.push(TableSchema {
            source: s.binding.to_string(),
            format: s.format.clone().unwrap_or_default(),
            reference: s.descriptor.key.to_string(),
            option: s.option.clone(),
            primary_key: declared_table(&s.binding).and_then(|t| t.primary_key.clone()),
            columns,
        });
    }

    // ── keys ──
    for (t, s) in tables.iter_mut().zip(&sources) {
        if t.primary_key.is_some() {
            continue;
        }
        let scored: Vec<(Vec<String>, Vec<Feature>)> = s
            .candidate_keys
            .iter()
            .map(|k| {
                let position = s.descriptor.columns.iter().position(|c| c.name == *k);
                let length = s
                    .columns
                    .iter()
                    .find(|c| c.name == *k)
                    .and_then(|c| c.max_length);
                (
                    vec![k.to_string()],
                    hopf::key(k, position.unwrap_or(0), length),
                )
            })
            .collect();
        t.primary_key = Some(choose(
            &mut decisions,
            t,
            None,
            Facet::PrimaryKey,
            scored,
            |best, rest| rest.iter().all(|other| hopf::dominates(best, other)),
        ));
    }
    let key_of = |tables: &[TableSchema], source: &str| -> Option<String> {
        match tables
            .iter()
            .find(|t| t.source == source)?
            .primary_key
            .as_deref()?
        {
            [one] => Some(one.clone()),
            _ => None,
        }
    };

    // ── references ──
    let snapshot = tables.clone();
    for t in &mut tables {
        let own_key = key_of(&snapshot, &t.source);
        let unique = |column: &str| {
            sources
                .iter()
                .find(|s| s.binding == t.source)
                .is_some_and(|s| s.candidate_keys.iter().any(|k| k == column))
        };
        for c in &mut t.columns {
            if c.references.is_some() || own_key.as_deref() == Some(c.name.as_str()) {
                continue;
            }
            let mut targets: Vec<(&Inclusion, Vec<Feature>)> = profile
                .inclusions
                .iter()
                .filter(|i| i.from.source == t.source && i.from.column == c.name)
                .filter(|i| key_of(&snapshot, &i.to.source).as_deref() == Some(i.to.column.as_str()))
                // `HoPF` §5.2: a key whose values are a run of another key's is a key of its own.
                .filter(|i| !(unique(&c.name) && i.span == i.values))
                .map(|i| (i, hopf::reference(profile, i)))
                .collect();
            if targets.is_empty() {
                continue;
            }
            targets.sort_by(|a, b| hopf::score(&b.1).total_cmp(&hopf::score(&a.1)));
            let (best, features) = &targets[0];
            let score = hopf::score(features);
            let sides: Vec<bool> = features.iter().map(|f| f.value >= 0.5).collect();
            let reference = score >= 0.5;
            let settled = sides.iter().all(|s| *s == reference) && targets.len() == 1;
            let mut candidates: Vec<Candidate> = targets
                .iter()
                .map(|(i, f)| Candidate {
                    value: vec![i.to.source.to_string()],
                    score: Some(hopf::score(f)),
                    features: f.clone(),
                })
                .collect();
            let value = Candidate {
                value: Vec::new(),
                score: Some(1.0 - score),
                features: Vec::new(),
            };
            if reference {
                candidates.push(value);
            } else {
                candidates.insert(0, value);
            }
            c.references = Some(reference.then(|| best.to.source.to_string()));
            decisions.push(Decision {
                table: t.source.clone(),
                column: Some(c.name.clone()),
                facet: Facet::References,
                settled,
                candidates,
            });
        }
    }

    // ── link files: no key, and two columns each a reference ──
    for t in &mut tables {
        if t.primary_key.as_ref().is_none_or(|k| !k.is_empty())
            || declared_table(&t.source).is_some_and(|d| d.primary_key.is_some())
        {
            continue;
        }
        let ends: Vec<String> = t
            .columns
            .iter()
            .filter(|c| matches!(c.references, Some(Some(_))))
            .map(|c| c.name.clone())
            .collect();
        if ends.len() != 2 || t.columns.len() == 2 {
            continue;
        }
        #[allow(clippy::cast_precision_loss)] // a table's columns
        let holds = vec![Feature::new("columns", (t.columns.len() - 2) as f64)];
        decisions.push(Decision {
            table: t.source.clone(),
            column: None,
            facet: Facet::PrimaryKey,
            settled: false,
            candidates: vec![
                Candidate {
                    value: ends.clone(),
                    score: None,
                    features: holds,
                },
                Candidate {
                    value: Vec::new(),
                    score: None,
                    features: Vec::new(),
                },
            ],
        });
        t.primary_key = Some(ends);
    }

    // ── names ──
    for t in &mut tables {
        let mut seen: Vec<String> = Vec::new();
        for i in 0..t.columns.len() {
            let name = identifier(&t.columns[i].name);
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            let sharing: Vec<usize> = (0..t.columns.len())
                .filter(|&j| identifier(&t.columns[j].name) == name)
                .collect();
            if sharing.len() < 2
                || sharing
                    .iter()
                    .any(|&j| t.columns[j].suppress_output.is_some())
            {
                continue;
            }
            decisions.push(Decision {
                table: t.source.clone(),
                column: Some(name),
                facet: Facet::Name,
                settled: false,
                candidates: sharing
                    .iter()
                    .map(|&j| Candidate {
                        value: vec![t.columns[j].name.clone()],
                        score: None,
                        features: Vec::new(),
                    })
                    .collect(),
            });
            for (n, &j) in sharing.iter().enumerate() {
                t.columns[j].suppress_output = Some(n > 0);
            }
        }
    }

    Inferred {
        schema: Schema { tables },
        decisions,
    }
}

/// The datatype a column is inferred at: what [`read_as`] reads it at, and a year asked of
/// four-digit integers whose name says one ([`year`]).
fn datatype(
    table: &str,
    c: &InferredColumn,
    stats: Option<&ColumnStats>,
    decisions: &mut Vec<Decision>,
) -> Xsd {
    match read_as(c.primitive, stats) {
        Primitive::Int => {
            let Some((min, max)) = year(&c.name, stats) else {
                // A column of whole numbers written as text that is no year stays text: a code
                // like `0412` is no number, and only a year is read as one.
                return datatype_of(c.primitive);
            };
            #[allow(clippy::cast_precision_loss)] // a four-digit year
            let range = vec![
                Feature::new("min", min as f64),
                Feature::new("max", max as f64),
            ];
            decisions.push(Decision {
                table: table.to_string(),
                column: Some(c.name.to_string()),
                facet: Facet::Datatype,
                settled: false,
                candidates: [G_YEAR, INTEGER]
                    .iter()
                    .map(|d| Candidate {
                        value: vec![(*d).to_string()],
                        score: None,
                        features: range.clone(),
                    })
                    .collect(),
            });
            Xsd::new(G_YEAR)
        }
        read => datatype_of(read),
    }
}

/// The best of `scored` by `HoPF`'s score, and the decision it was when there was more than one:
/// settled when `settles` says the best needed no weight to win.
fn choose(
    decisions: &mut Vec<Decision>,
    table: &TableSchema,
    column: Option<&str>,
    facet: Facet,
    mut scored: Vec<(Vec<String>, Vec<Feature>)>,
    settles: impl Fn(&[Feature], &[Vec<Feature>]) -> bool,
) -> Vec<String> {
    scored.sort_by(|a, b| hopf::score(&b.1).total_cmp(&hopf::score(&a.1)));
    let Some((best, features)) = scored.first().cloned() else {
        return Vec::new();
    };
    if scored.len() > 1 {
        let rest: Vec<Vec<Feature>> = scored[1..].iter().map(|(_, f)| f.clone()).collect();
        decisions.push(Decision {
            table: table.source.clone(),
            column: column.map(ToString::to_string),
            facet,
            settled: settles(&features, &rest),
            candidates: scored
                .into_iter()
                .map(|(value, features)| Candidate {
                    value,
                    score: Some(hopf::score(&features)),
                    features,
                })
                .collect(),
        });
    }
    best
}

/// What a column is read at: a text column every value of which is written as a date, a
/// date-time, an instant or an integer ([`ColumnStats::written_as`], over every row) at that,
/// and every other column at the reader's type. The integer is read so only as a year
/// ([`year`]); the caller decides.
fn read_as(described: Primitive, stats: Option<&ColumnStats>) -> Primitive {
    match stats.and_then(|s| s.written_as) {
        Some(written) if described == Primitive::Text => written,
        _ => described,
    }
}

/// The least and greatest value of a column `column` whose name says a year and whose values
/// all have four digits ([`YEAR_WORDS`], [`YEARS`]); `None` for any other. The two are the
/// profile's `min_value` and `max_value`, read on its sample; a text column's are its text's,
/// whose order is the numbers' when every value has four digits — and a shorter one sorts last
/// or first and fails the range.
fn year(column: &str, stats: Option<&ColumnStats>) -> Option<(i64, i64)> {
    let says = spoken(column).split(' ').any(|w| YEAR_WORDS.contains(&w));
    let stats = stats?;
    let read = |v: &Option<String>| {
        v.as_deref()?
            .parse::<i64>()
            .ok()
            .filter(|y| YEARS.contains(y))
    };
    let (min, max) = (read(&stats.min_value)?, read(&stats.max_value)?);
    (says && min <= max).then_some((min, max))
}

// ── The Direct Mapping: a schema as the model `program` writes ───────────────────────────────

/// The model a schema implies — W3C's Direct Mapping, with the bridge rule D2RQ and Ontop add: a
/// table with a key is a type, named by its binding in `PascalCase` (`laureates` → `Laureates`,
/// never singularised), identified by its key; a column that references a type is a relation to
/// it, named by the column without a trailing `id` (`country_id` → `country`); a table with no
/// key whose two columns reference types is a relation across it, `Seq<Ref<…>>`; every other
/// column not suppressed is a field, named by its own words. A table that is none of these is
/// left out: nothing identifies one of its rows.
#[allow(clippy::too_many_lines)] // the mapping, rule by rule
fn direct(schema: &Schema) -> (Model, Vec<String>) {
    let keyed: Vec<&TableSchema> = schema
        .tables
        .iter()
        .filter(|t| t.primary_key.as_ref().is_some_and(|k| !k.is_empty()))
        .collect();
    let mut names: HashMap<&str, String> = HashMap::new();
    for t in &keyed {
        let name = pascal(&t.source);
        let name = if names.values().any(|n| *n == name) {
            t.source.clone()
        } else {
            name
        };
        names.insert(&t.source, name);
    }
    let target = |c: &Column| match &c.references {
        Some(Some(to)) => names.get(to.as_str()).cloned(),
        _ => None,
    };
    let field = |c: &Column| {
        let datatype = c
            .datatype
            .clone()
            .unwrap_or_else(|| datatype_of(Primitive::Text));
        let primitive = primitive_of(&datatype);
        ModelField {
            name: identifier(&c.name),
            column: c.name.clone(),
            primitive,
            // Its own datatype only where it is not the primitive's, by local name: `xsd:date` is
            // `http://…#date`, and an IRI is a node with none.
            datatype: (primitive != Primitive::Iri
                && local(&datatype_of(primitive)) != local(&datatype))
            .then_some(datatype),
            optional: !c.required,
        }
    };

    let mut types: Vec<ModelType> = Vec::new();
    let mut edges: Vec<ModelEdge> = Vec::new();
    for t in &keyed {
        let key = t.primary_key.as_deref().unwrap_or_default();
        let name = names[t.source.as_str()].clone();
        let mut identity = Vec::new();
        let mut fields = Vec::new();
        for c in t
            .columns
            .iter()
            .filter(|c| c.suppress_output != Some(true) || key.contains(&c.name))
        {
            let in_key = key.contains(&c.name);
            if in_key {
                identity.push(ModelField {
                    optional: false,
                    ..field(c)
                });
            }
            // A one-column key references nothing (`HoPF` §5.2); a key of two ends is its relations.
            match target(c) {
                Some(to) if !in_key || key.len() > 1 => edges.push(ModelEdge {
                    name: String::new(),
                    from: name.clone(),
                    to,
                    on: t.source.clone(),
                    column: c.name.clone(),
                    join: None,
                    many: false,
                    optional: !c.required,
                }),
                _ if in_key => {}
                _ => fields.push(field(c)),
            }
        }
        types.push(ModelType {
            name,
            source: t.source.clone(),
            identity,
            fields,
        });
    }
    let mut linked: Vec<&str> = Vec::new();
    for t in schema
        .tables
        .iter()
        .filter(|t| t.primary_key.as_ref().is_none_or(Vec::is_empty))
    {
        let ends: Vec<(&Column, String)> = t
            .columns
            .iter()
            .filter_map(|c| Some((c, target(c)?)))
            .collect();
        let [(back, from), (via, to)] = ends.as_slice() else {
            continue;
        };
        linked.push(&t.source);
        edges.push(ModelEdge {
            name: String::new(),
            from: from.clone(),
            to: to.clone(),
            on: t.source.clone(),
            column: via.name.clone(),
            join: Some(back.name.clone()),
            many: true,
            optional: false,
        });
    }

    // Each relation named, by its column without its id unless a field or another relation of
    // the type holds that name.
    for t in &types {
        let own: Vec<usize> = (0..edges.len())
            .filter(|&i| edges[i].from == t.name)
            .collect();
        for &i in &own {
            let spoken = identifier(&without_id(&edges[i].column));
            let taken = t.fields.iter().any(|f| f.name == spoken)
                || own
                    .iter()
                    .any(|&j| j != i && identifier(&without_id(&edges[j].column)) == spoken);
            edges[i].name = if taken {
                identifier(&edges[i].column)
            } else {
                spoken
            };
        }
    }

    let used = |source: &str| types.iter().any(|t| t.source == source) || linked.contains(&source);
    let sources = schema
        .tables
        .iter()
        .filter(|t| used(&t.source))
        .map(|t| {
            // Each column read at a type other than its reader's, which the binding names.
            let types = t
                .columns
                .iter()
                .filter_map(|c| {
                    let primitive = primitive_of(c.datatype.as_ref()?);
                    (c.described.is_some_and(|d| d != primitive))
                        .then(|| (c.name.clone(), primitive))
                })
                .collect();
            ModelSource {
                name: t.source.clone(),
                format: t.format.clone(),
                reference: t.reference.clone(),
                option: t.option.clone(),
                types,
            }
        })
        .collect();
    let left_out = schema
        .tables
        .iter()
        .filter(|t| !used(&t.source))
        .map(|t| t.source.clone())
        .collect();
    (
        Model {
            sources,
            types,
            edges,
        },
        left_out,
    )
}

/// A binding's words as a type's name: `nobel_prizes` → `NobelPrizes`. Not singularised: a
/// heuristic for it made `Purchasis`.
fn pascal(binding: &str) -> String {
    identifier(&binding.split('_').map(upper).collect::<String>())
}

/// A column that holds another's key, said without its trailing `id`: `country_id` → `country`,
/// `Institution.id` → `Institution`, `laureateId` → `laureate`; a column that is only `id`, or
/// has none, is itself.
fn without_id(column: &str) -> String {
    for suffix in ["_id", ".id", "-id", " id", "_ID", ".ID", "Id"] {
        if let Some(rest) = column.strip_suffix(suffix)
            && !rest.is_empty()
        {
            return rest.to_string();
        }
    }
    column.to_string()
}
