//! `fossil-profile` — what a source is: its columns and their types, how many
//! rows it has, which columns are candidate keys, which columns hold another
//! source's keys, and a few of its rows.
//!
//! # Sans-IO
//!
//! This crate decides which queries to run and reads their answers. It runs
//! nothing: [`Profiler::next_query`] hands a host a [`Query`], the host runs it
//! on its own `DuckDB` and gives the rows back with [`Profiler::feed`], and
//! [`Profiler::finish`] is the [`Profile`]. It is the shape of `h11` and
//! `quinn-proto`, for the reason those have it: two hosts — the language
//! server on native `DuckDB`, the browser on `DuckDB-WASM` — and one
//! implementation of the part that is logic. A `DESCRIBE` had no logic to agree
//! on, so `introspect` could be written twice; which pairs of columns to test
//! and what a count means are logic, and two copies of logic drift.
//!
//! # The plan is data
//!
//! Each query is an [`Ask`] — the counts of a relation, the commonest values of
//! a column, an inclusion between two, a sample — and SQL is one rendering of
//! it, [`Ask::sql`], `DuckDB`'s, which the two hosts that profile SOURCES run.
//! Which queries to run, how to prune them and what a count means stay here;
//! only the rendering is per engine.
//!
//! Every engine answers in Arrow, so a query's answer is its fields and its
//! rows: the fields type a source's columns ([`primitive`] reads each
//! [`DataType`](arrow_schema::DataType) into the lattice), and every other
//! query casts what it asks for to text, so its rows are text cells, `None` for
//! SQL `NULL`.
//!
//! [`run`] is the loop for a host that runs one query at a time: it brings the
//! one thing a host owns, a function from SQL to rows, and this crate links no
//! engine — so it is in the wasm closure and the gate watches it.
//!
//! # What a profile claims
//!
//! A key and an inclusion read on a sample are **candidates**, not facts: a
//! column unique in the first rows may repeat later. [`Options::sample`] says how
//! many rows the counts read; `0` reads them whole. The referenced side of an
//! inclusion is always read whole, so a key that a sample cut short cannot
//! refuse a value that is there.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

use arrow_schema::Fields;
use fossil_base::NativeReader;
use fossil_base::sources::{InferredColumn, InferredDescriptor};
use fossil_graph_schema::Primitive;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

mod arrow;
pub mod generated;

pub use arrow::primitive;

/// A query's answer: its rows, each cell the text of a value or `None` for `NULL`.
pub type Rows = Vec<Vec<Option<String>>>;

/// The longest value a profile keeps, in bytes. A longer one is left out,
/// never cut: a prefix is a value the column does not hold, and a reader shows
/// these to a person and filters by them. 64 bytes hold
/// a date, a number, a code or a short name, and not a description.
pub const MAX_VALUE_BYTES: usize = 64;

/// How many of a column's commonest values a profile keeps.
pub const TOP_VALUES: usize = 10;

/// A source to profile, as its host can read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "ProfileSource")]
pub struct Source {
    /// The name the program binds it to (`users` in `users := io.csv(…)`):
    /// what every part of the profile that names a source names it by.
    #[schemars(with = "String")]
    pub binding: SmolStr,
    /// The reference as the program wrote it — what the descriptor is keyed
    /// by, so two bindings of one file share a descriptor.
    #[schemars(with = "String")]
    pub key: SmolStr,
    /// What the host's `DuckDB` reads: the location, or the name the host
    /// attached it under. Storage is the host's; this is only the name.
    pub location: String,
    /// The catalogue row its constructor names (`csv`), which picks the reader.
    pub format: String,
    /// The reader option the binding wrote (`delimiter = "|"`), verbatim.
    #[serde(default)]
    pub option: Option<String>,
    /// The host's validator for the bytes it read: carried into the descriptor.
    #[serde(default)]
    pub etag: String,
}

/// How far a profile goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "ProfileDepth")]
#[serde(rename_all = "lowercase")]
pub enum Depth {
    /// The columns and their types, and nothing else: one query a source, whose
    /// answer is its fields and no row; one more, which columns have an empty
    /// cell ([`Ask::Empties`]), which reads every row because a column's type
    /// is `Option` or not by all of them; and for a CSV source with a column
    /// of numbers one more, which of them are decimals ([`Ask::Decimals`]).
    /// What a host that compiles on every keystroke can afford — the editor.
    Types,
    /// Types, counts, keys, inclusions and a sample.
    #[default]
    Whole,
}

/// How much of a source a profile reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "ProfileOptions")]
#[serde(default)]
pub struct Options {
    /// The rows the counts read from each source; `0` reads every row.
    pub sample: u64,
    /// The rows kept as the profile's sample of each source.
    pub shown: u64,
    /// How far it goes: the types alone, or the whole profile.
    pub depth: Depth,
}

impl Options {
    /// The columns and their types alone: what the compiler's cache takes.
    pub const TYPES: Self = Self {
        sample: 0,
        shown: 0,
        depth: Depth::Types,
    };
}

impl Default for Options {
    fn default() -> Self {
        Self {
            sample: 10_000,
            shown: 5,
            depth: Depth::Whole,
        }
    }
}

/// One query for the host to run, as `DuckDB` SQL — [`Ask::sql`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "ProfileQuery")]
pub struct Query {
    /// What its rows are fed back with.
    pub id: u32,
    pub sql: String,
}

/// What a query reads: a source through its reader,
/// `read_csv_auto('people.csv', delim='|')` — [`relation`]'s rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation(pub String);

impl Relation {
    /// The relation in `DuckDB` SQL.
    #[must_use]
    pub fn sql(&self) -> String {
        self.0.clone()
    }
}

/// One query of the plan, as data. Each answers in text cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// The relation's columns and their types: the fields of an answer with no
    /// row.
    Describe { relation: Relation },
    /// One row: per column, whether every value of it is written as a decimal
    /// [`DECIMAL_TEXT`] holds — `true`, `false`, or `NULL` with no value. Read
    /// over every row of the source as written.
    Decimals {
        written: Relation,
        columns: Vec<SmolStr>,
    },
    /// One row: per column, whether it has an empty cell — `true` or
    /// `false`. Read over every row: whether a column's type is an `Option`
    /// is a fact about all of them.
    Empties {
        relation: Relation,
        columns: Vec<SmolStr>,
    },
    /// One row: per text column, the primitive every value of it is written
    /// as a literal of ([`written_as`]) — `date`, `date_time`, `instant` or
    /// `int` — or `NULL` for none, or with no value. Read over every row: a
    /// program that reads the column at that type refuses the read on the
    /// one value that is not one.
    WrittenAs {
        relation: Relation,
        columns: Vec<SmolStr>,
    },
    /// One row: the rows read, then per column its distinct non-null values,
    /// its non-null values, its least and its greatest value, and the length
    /// of its longest value as text.
    Counts {
        relation: Relation,
        /// The rows read; `0` reads every row.
        sample: u64,
        columns: Vec<SmolStr>,
    },
    /// A row `[value, count]` for each of the [`TOP_VALUES`] commonest
    /// non-null values that occur at least twice, most frequent first and ties
    /// by value.
    TopValues {
        relation: Relation,
        sample: u64,
        column: SmolStr,
    },
    /// One row: the distinct non-null values of `column`, how many of them
    /// `key` does not hold, how many distinct values `key` has, how many of
    /// those lie from the least of `column`'s to the greatest, in `key`'s own
    /// order, and then, for each of [`BUCKETS`] equal shares of `key`'s values
    /// in that order (`ntile`), how many of `column`'s fall in it — what
    /// [`Inclusion`] keeps of the pair. The referenced side is read whole.
    Inclusion {
        dependent: Relation,
        sample: u64,
        column: SmolStr,
        referenced: Relation,
        key: SmolStr,
    },
    /// The first `shown` rows, every cell as text.
    Sample {
        relation: Relation,
        columns: Vec<SmolStr>,
        shown: u64,
    },
}

impl Ask {
    /// `DuckDB`'s rendering — what both hosts that profile sources run.
    #[must_use]
    pub fn sql(&self) -> String {
        let read = |relation: &Relation, sample: u64| match sample {
            0 => format!("(SELECT * FROM {})", relation.sql()),
            n => format!("(SELECT * FROM {} LIMIT {n})", relation.sql()),
        };
        match self {
            Self::Describe { relation } => format!("SELECT * FROM {} LIMIT 0", relation.sql()),
            Self::Decimals { written, columns } => {
                let select: Vec<String> = columns
                    .iter()
                    .map(|c| {
                        format!(
                            "CAST(bool_and(regexp_full_match(trim({}), '{DECIMAL_TEXT}')) AS VARCHAR)",
                            ident(c)
                        )
                    })
                    .collect();
                format!("SELECT {} FROM {} AS s", select.join(", "), written.sql())
            }
            Self::Empties { relation, columns } => {
                let select: Vec<String> = columns
                    .iter()
                    .map(|c| format!("CAST(count(*) > count({}) AS VARCHAR)", ident(c)))
                    .collect();
                format!("SELECT {} FROM {} AS s", select.join(", "), relation.sql())
            }
            Self::WrittenAs { relation, columns } => {
                let select: Vec<String> = columns.iter().map(|c| written_as(c)).collect();
                format!("SELECT {} FROM {} AS s", select.join(", "), relation.sql())
            }
            Self::Counts {
                relation,
                sample,
                columns,
            } => {
                let mut select = vec!["CAST(count(*) AS VARCHAR)".to_string()];
                for c in columns {
                    let name = ident(c);
                    select.push(format!("CAST(count(DISTINCT {name}) AS VARCHAR)"));
                    select.push(format!("CAST(count({name}) AS VARCHAR)"));
                    select.push(format!("CAST(min({name}) AS VARCHAR)"));
                    select.push(format!("CAST(max({name}) AS VARCHAR)"));
                    select.push(format!("CAST(max(length({})) AS VARCHAR)", text(c)));
                }
                format!(
                    "SELECT {} FROM {} AS s",
                    select.join(", "),
                    read(relation, *sample)
                )
            }
            Self::TopValues {
                relation,
                sample,
                column,
            } => format!(
                "SELECT {text} AS v, CAST(count(*) AS VARCHAR) FROM {from} AS s \
                 WHERE {col} IS NOT NULL GROUP BY {col} HAVING count(*) >= 2 \
                 ORDER BY count(*) DESC, v LIMIT {TOP_VALUES}",
                text = text(column),
                col = ident(column),
                from = read(relation, *sample),
            ),
            Self::Inclusion {
                dependent,
                sample,
                column,
                referenced,
                key,
            } => {
                let mut buckets = String::new();
                for k in 1..=BUCKETS {
                    let _ = write!(
                        buckets,
                        ", CAST(count(*) FILTER (WHERE y.bucket = {k}) AS VARCHAR)"
                    );
                }
                format!(
                    "WITH y AS (SELECT t, row_number() OVER (ORDER BY k) AS rn, ntile({BUCKETS}) OVER (ORDER BY k) AS bucket \
                     FROM (SELECT DISTINCT {key_col} AS k, {to} AS t FROM {referenced} AS b WHERE {key_col} IS NOT NULL)) \
                     SELECT CAST(count(*) AS VARCHAR), CAST(count(*) FILTER (WHERE y.t IS NULL) AS VARCHAR), \
                     (SELECT CAST(count(*) AS VARCHAR) FROM y), CAST(max(y.rn) - min(y.rn) + 1 AS VARCHAR){buckets} \
                     FROM (SELECT DISTINCT {from} AS t FROM {dependent} AS a WHERE {col} IS NOT NULL) AS x \
                     LEFT JOIN y ON x.t = y.t",
                    from = text(column),
                    col = ident(column),
                    dependent = read(dependent, *sample),
                    key_col = ident(key),
                    to = text(key),
                    referenced = read(referenced, 0),
                )
            }
            Self::Sample {
                relation,
                columns,
                shown,
            } => {
                let select: Vec<String> = columns.iter().map(|c| text(c)).collect();
                format!(
                    "SELECT {} FROM {} LIMIT {shown}",
                    select.join(", "),
                    relation.sql()
                )
            }
        }
    }
}

/// A column's counts, over the rows the profile read — Parquet's `Statistics`
/// names, which the graph's chunk footers use for the same facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ColumnStats {
    #[schemars(with = "String")]
    pub name: SmolStr,
    /// Rows with no value.
    pub null_count: u64,
    /// Distinct non-null values.
    pub distinct_count: u64,
    /// The least value, as text; absent with no value, or one longer than
    /// [`MAX_VALUE_BYTES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_value: Option<String>,
    /// The greatest value, on the same terms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_value: Option<String>,
    /// The length of its longest value, as text: `HoPF`'s value length (§4.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u64>,
    /// The primitive every value of a text column is written as a literal of,
    /// read over every row ([`Ask::WrittenAs`]): what the program can read it
    /// at (`types = { born: Date }`) without a refusal. Absent for a column
    /// the reader typed, and for one whose values are no one primitive's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_as: Option<Primitive>,
    /// The commonest values that occur at least twice; absent when none
    /// repeats, or when one of them is longer than [`MAX_VALUE_BYTES`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_values: Vec<TopValue>,
}

/// One of a column's commonest values, and how many rows hold it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TopValue {
    pub value: String,
    pub count: u64,
}

/// One source, profiled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SourceProfile {
    /// The binding it was given: what [`ColumnRef::source`] and
    /// [`Failure::source`] name it by. The descriptor's `key` is the
    /// reference, which a second binding of the same file shares.
    #[schemars(with = "String")]
    pub binding: SmolStr,
    /// The catalogue row it was read with (`csv`), as its [`Source`] named it;
    /// absent for a table the host held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// The value of the reader option its binding wrote (`|` for
    /// `delimiter = "|"`), verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    /// Its columns and their types: what the compiler's cache takes.
    pub descriptor: InferredDescriptor,
    /// The rows the counts read, and whether that was a sample.
    pub rows: Option<u64>,
    pub sampled: bool,
    pub columns: Vec<ColumnStats>,
    /// The columns that are candidate keys: of a type a key can be, never null,
    /// never repeated.
    #[schemars(with = "Vec<String>")]
    pub candidate_keys: Vec<SmolStr>,
    /// Its first rows, every cell as text, in the descriptor's column order.
    pub sample: Rows,
}

/// A column of one source and a column of the same or another.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ColumnRef {
    /// The source's binding.
    #[schemars(with = "String")]
    pub source: SmolStr,
    #[schemars(with = "String")]
    pub column: SmolStr,
}

/// Every value of `from` is a value of `to`, which is a candidate key: the
/// shape of an edge — and what tells a foreign key from an inclusion by
/// chance, the facts Rostin et al. (`WebDB` 2009) and `HoPF` (Jiang and
/// Naumann, `JIIS` 2020) score one by. The scoring is the reader's.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Inclusion {
    pub from: ColumnRef,
    pub to: ColumnRef,
    /// `from`'s distinct values, over the rows the counts read.
    #[serde(default)]
    pub values: u64,
    /// `to`'s distinct values, over every row.
    #[serde(default)]
    pub referenced: u64,
    /// `to`'s values from the least of `from`'s to the greatest, in `to`'s
    /// order: `values` when `from`'s are a run of `to`'s with none between,
    /// as `1…5` is of a key `1…24` — `HoPF`'s sign of a key that is no
    /// reference (§5.2).
    #[serde(default)]
    pub span: u64,
    /// `from`'s values in each of [`BUCKETS`] equal shares of `to`'s values,
    /// in `to`'s order: how `from` is spread over what it references — `HoPF`'s
    /// data distribution (§4.2), over shares of `to`'s values (`ntile`)
    /// rather than equal widths of its range, so a text key has them too.
    #[serde(default)]
    pub histogram: Vec<u64>,
}

/// The shares of a key's values an [`Inclusion`]'s histogram counts in:
/// `HoPF`'s default, twenty (§7.2 measures it).
pub const BUCKETS: usize = 20;

/// A query the host could not run, and what it said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "ProfileFailure")]
pub struct Failure {
    /// The binding of the source it was about: for an inclusion, the dependent
    /// side's.
    #[schemars(with = "String")]
    pub source: SmolStr,
    pub reason: String,
}

/// What the profiler found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Profile {
    /// Every source that could be described, in the order given.
    pub sources: Vec<SourceProfile>,
    pub inclusions: Vec<Inclusion>,
    /// A source that could not be described is here and not in `sources`; a
    /// later query that failed leaves its source with less in it.
    pub failed: Vec<Failure>,
}

/// The reader a catalogue row reads rows with — every row that reads rows
/// reads them through a native `DuckDB` table function. A row that reads types
/// (`io.shex`) has nothing to describe.
#[must_use]
pub fn native_reader(format: &str) -> Option<NativeReader> {
    fossil_base::providers::DATA
        .iter()
        .find(|p| p.name == format)
        .and_then(|p| p.reads_rows)
}

/// What `DuckDB` reads a source as: `read_csv_auto('people.csv', delim='|')`.
#[must_use]
pub fn relation(reader: NativeReader, name: &str, option: Option<&str>) -> String {
    render(reader, name, option, "")
}

/// The same source with every cell its text as written:
/// `read_csv_auto('people.csv', header=true, all_varchar=true)` — what
/// [`Ask::Decimals`] reads. `header=true` is what the run reads with
/// (`fossil-sql`'s `reader`), so the rows are the run's rows.
fn written(reader: NativeReader, name: &str, option: Option<&str>) -> String {
    render(reader, name, option, ", header=true, all_varchar=true")
}

fn render(reader: NativeReader, name: &str, option: Option<&str>, more: &str) -> String {
    let args = match (option, reader.option_keyword()) {
        (Some(value), Some(keyword)) => format!(", {keyword}='{}'", value.replace('\'', "''")),
        _ => String::new(),
    };
    let read = format!(
        "{}('{}'{args}{more})",
        reader.table_function(),
        name.replace('\'', "''")
    );
    // `io.json`'s `rows` has no parameter to be: the array under the key is
    // one column, and its elements are the rows (`catalogue.bnf`).
    match (reader, option) {
        (NativeReader::JsonAuto, Some(key)) => {
            format!(
                "(SELECT unnest({}, max_depth := 2) FROM {read})",
                ident(key)
            )
        }
        _ => read,
    }
}

/// An `xsd:decimal` lexical form that a `DECIMAL(38, 10)` holds exactly: at
/// most 28 digits before the point and 10 after, no exponent. A CSV column
/// `DuckDB` sniffs as `DOUBLE` whose every value matches it is a `Decimal`,
/// read at that type (`fossil-sql`'s `reader`), and still fills a `Float` slot
/// by promotion; one value that does not (`1.5e3`, a 29th digit, an 11th
/// decimal) leaves it a `Float`.
///
/// The sniffer is `DuckDB`'s own, with its default candidates. Putting
/// `DECIMAL(38, 10)` among them (0.3.0-alpha.38) was rejected: the candidate
/// skips the sniffer's refusal of a leading zero, so a zero-padded identifier
/// (`00000000000000000001`, GTFS's `agency_id`) became a number, and it took
/// exponents. Only a sniffer that kept that refusal for decimals would bring it
/// back.
const DECIMAL_TEXT: &str = r"[+-]?([0-9]{1,28}(\.[0-9]{0,10})?|\.[0-9]{1,10})";

/// What a text column is written as, and the order it is asked in: the
/// lexical forms XML Schema gives `xsd:date`, `xsd:dateTime` and
/// `xsd:dateTimeStamp` (a `T` or, as SQL and ISO 8601's profile RFC 3339 allow,
/// a space between the date and the time) and `xsd:integer`'s, each a value
/// `DuckDB` casts to its type. A form, and not the cast alone: `DuckDB` casts
/// `'  42'` and `'2024-1-5'`, which are no `xsd:` literal. An integer has no
/// leading zero, as `read_csv_auto`'s sniffer has none — `007` is an
/// identifier — and at most 18 digits, which a `BIGINT` holds. An offset may be `+01`, as
/// `DuckDB` writes a `TIMESTAMPTZ` it guessed from a JSON string back as text. A JSON reader
/// calls every one of them text (`catalogue.bnf`, the `json` row's `text`);
/// this is the data saying what the text is, over every row and not a guess.
const WRITTEN_AS: [(Primitive, &str, &str); 4] = [
    (Primitive::Date, "date", DATE_TEXT),
    (Primitive::DateTime, "date_time", DATE_TIME_TEXT),
    (Primitive::Instant, "instant", INSTANT_TEXT),
    (Primitive::Int, "int", INT_TEXT),
];
const DATE_TEXT: &str = "-?[0-9]{4}-[0-9]{2}-[0-9]{2}";
const DATE_TIME_TEXT: &str =
    "-?[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?";
const INSTANT_TEXT: &str = "-?[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]+)?(Z|[+-][0-9]{2}(:?[0-9]{2})?)";
const INT_TEXT: &str = "-?(0|[1-9][0-9]{0,17})";

/// The `DuckDB` type a value written as `p` is cast to, to see that it is one.
const fn cast_type(p: Primitive) -> &'static str {
    match p {
        Primitive::Date => "DATE",
        Primitive::DateTime => "TIMESTAMP",
        Primitive::Instant => "TIMESTAMPTZ",
        _ => "BIGINT",
    }
}

/// [`Ask::WrittenAs`]'s cell for `column`: the first of [`WRITTEN_AS`] every
/// value is written as, else `NULL`.
fn written_as(column: &str) -> String {
    let value = text(column);
    let mut arms = String::new();
    for (p, name, form) in WRITTEN_AS {
        let _ = write!(
            arms,
            " WHEN bool_and(regexp_full_match({value}, '{form}') AND try_cast({value} AS {}) IS NOT NULL) FILTER (WHERE {value} IS NOT NULL) THEN '{name}'",
            cast_type(p)
        );
    }
    format!("CASE WHEN count({value}) = 0 THEN NULL{arms} END")
}

/// The primitive [`Ask::WrittenAs`] answered `cell` with.
fn read_written_as(cell: Option<&str>) -> Option<Primitive> {
    WRITTEN_AS
        .iter()
        .find(|(_, name, _)| Some(*name) == cell)
        .map(|(p, _, _)| *p)
}

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn text(column: &str) -> String {
    format!("CAST({} AS VARCHAR)", ident(column))
}

/// A column a key can be: not a measurement, whose equality is exact.
const fn keyable(p: Primitive) -> bool {
    !matches!(p, Primitive::Float | Primitive::Bool)
}

/// A value the profile keeps: present, and no longer than [`MAX_VALUE_BYTES`].
fn kept(cell: Option<&Option<String>>) -> Option<String> {
    cell.cloned()
        .flatten()
        .filter(|v| v.len() <= MAX_VALUE_BYTES)
}

#[derive(Debug)]
struct State {
    binding: SmolStr,
    key: SmolStr,
    etag: String,
    format: Option<String>,
    option: Option<String>,
    relation: Relation,
    /// The source as written, when its numbers are text ([`Ask::Decimals`]).
    written: Option<Relation>,
    described: bool,
    columns: Vec<InferredColumn>,
    /// What [`Ask::WrittenAs`] answered of each text column.
    written_as: Vec<(SmolStr, Primitive)>,
    rows: Option<u64>,
    stats: Vec<ColumnStats>,
    sample: Rows,
}

impl State {
    /// The columns read as a `Float`: those [`Ask::Decimals`] asks about.
    fn floats(&self) -> Vec<SmolStr> {
        self.columns
            .iter()
            .filter(|c| c.primitive == Primitive::Float)
            .map(|c| c.name.clone())
            .collect()
    }

    /// The columns read as `Text`: those [`Ask::WrittenAs`] asks about.
    fn texts(&self) -> Vec<SmolStr> {
        self.columns
            .iter()
            .filter(|c| c.primitive == Primitive::Text)
            .map(|c| c.name.clone())
            .collect()
    }
}

#[derive(Debug, Clone, Copy)]
enum Pending {
    Describe(usize),
    Decimals(usize),
    WrittenAs(usize),
    Empties(usize),
    Stats(usize),
    Top(usize, usize),
    Inclusion {
        from: (usize, usize),
        to: (usize, usize),
    },
    Sample(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Describe,
    Decimals,
    Stats,
    Top,
    Inclusions,
    Sample,
    Done,
}

/// The plan: describe every source, count each one's columns, find the
/// commonest values of a column whose values repeat, test the inclusions the
/// types allow, keep a sample. A phase's queries are handed out together, so a
/// host may run them at once; the next phase begins once all of them are
/// answered.
#[derive(Debug)]
pub struct Profiler {
    options: Options,
    states: Vec<State>,
    phase: Phase,
    queue: VecDeque<(u32, Ask)>,
    pending: HashMap<u32, Pending>,
    next_id: u32,
    inclusions: Vec<Inclusion>,
    failed: Vec<Failure>,
}

impl Profiler {
    /// A plan over `sources`. One per binding: a program binds a name once, so
    /// a second source with a binding already given is the same source and is
    /// not read again. Two bindings of one file are two sources, each profiled
    /// under its own name. A source whose format reads through no native
    /// function is left out — there is nothing to describe.
    #[must_use]
    pub fn new(sources: impl IntoIterator<Item = Source>, options: Options) -> Self {
        let mut states: Vec<State> = Vec::new();
        for source in sources {
            let Some(reader) = native_reader(&source.format) else {
                continue;
            };
            if states.iter().any(|s| s.binding == source.binding) {
                continue;
            }
            let relation = Relation(relation(reader, &source.location, source.option.as_deref()));
            let written = matches!(reader, NativeReader::CsvAuto)
                .then(|| Relation(written(reader, &source.location, source.option.as_deref())));
            states.push(State {
                binding: source.binding,
                key: source.key,
                etag: source.etag,
                format: Some(source.format),
                option: source.option,
                relation,
                written,
                described: false,
                columns: Vec::new(),
                written_as: Vec::new(),
                rows: None,
                stats: Vec::new(),
                sample: Vec::new(),
            });
        }
        let mut plan = Self::with(states, options);
        for i in 0..plan.states.len() {
            let relation = plan.states[i].relation.clone();
            plan.ask(Ask::Describe { relation }, Pending::Describe(i));
        }
        plan
    }

    fn with(states: Vec<State>, options: Options) -> Self {
        Self {
            options,
            states,
            phase: Phase::Describe,
            queue: VecDeque::new(),
            pending: HashMap::new(),
            next_id: 0,
            inclusions: Vec::new(),
            failed: Vec::new(),
        }
    }

    fn ask(&mut self, ask: Ask, what: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, what);
        self.queue.push_back((id, ask));
    }

    /// The next query to run as `DuckDB` SQL, or `None` when there is none to
    /// hand out now: either the profile is done, or the phase waits on answers
    /// still out.
    pub fn next_query(&mut self) -> Option<Query> {
        self.next_ask()
            .map(|(id, ask)| Query { id, sql: ask.sql() })
    }

    /// The next query to run, as data, for a host that renders it itself.
    pub fn next_ask(&mut self) -> Option<(u32, Ask)> {
        while self.queue.is_empty() && self.pending.is_empty() && self.phase != Phase::Done {
            self.advance();
        }
        self.queue.pop_front()
    }

    /// Whether every query has been answered and none is left to ask.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.phase == Phase::Done && self.pending.is_empty()
    }

    fn advance(&mut self) {
        self.phase = match self.phase {
            Phase::Describe => {
                for i in 0..self.states.len() {
                    let state = &self.states[i];
                    let columns = state.floats();
                    if let Some(written) = state.written.clone().filter(|_| !columns.is_empty()) {
                        self.ask(Ask::Decimals { written, columns }, Pending::Decimals(i));
                    }
                    // Over every row and not the sample `Counts` reads: a
                    // column's type is `Option` or not by all of them.
                    let state = &self.states[i];
                    if !state.columns.is_empty() {
                        let ask = Ask::Empties {
                            relation: state.relation.clone(),
                            columns: state.columns.iter().map(|c| c.name.clone()).collect(),
                        };
                        self.ask(ask, Pending::Empties(i));
                    }
                }
                Phase::Decimals
            }
            Phase::Decimals if self.options.depth == Depth::Types => Phase::Done,
            Phase::Decimals => {
                for i in 0..self.states.len() {
                    let state = &self.states[i];
                    if state.columns.is_empty() {
                        continue;
                    }
                    let ask = Ask::Counts {
                        relation: state.relation.clone(),
                        sample: self.options.sample,
                        columns: state.columns.iter().map(|c| c.name.clone()).collect(),
                    };
                    self.ask(ask, Pending::Stats(i));
                    let state = &self.states[i];
                    let columns = state.texts();
                    if !columns.is_empty() {
                        let ask = Ask::WrittenAs {
                            relation: state.relation.clone(),
                            columns,
                        };
                        self.ask(ask, Pending::WrittenAs(i));
                    }
                }
                Phase::Stats
            }
            Phase::Stats => {
                // Only a column whose values repeat has commonest values: one
                // with as many distinct values as values has none to find.
                let mut asks = Vec::new();
                for (i, state) in self.states.iter().enumerate() {
                    for (c, stats) in state.stats.iter().enumerate() {
                        let present = state
                            .rows
                            .unwrap_or_default()
                            .saturating_sub(stats.null_count);
                        if stats.distinct_count < present {
                            asks.push((
                                Ask::TopValues {
                                    relation: state.relation.clone(),
                                    sample: self.options.sample,
                                    column: stats.name.clone(),
                                },
                                Pending::Top(i, c),
                            ));
                        }
                    }
                }
                for (ask, what) in asks {
                    self.ask(ask, what);
                }
                Phase::Top
            }
            Phase::Top => {
                self.plan_inclusions();
                Phase::Inclusions
            }
            Phase::Inclusions => {
                for i in 0..self.states.len() {
                    let state = &self.states[i];
                    if state.columns.is_empty() || self.options.shown == 0 {
                        continue;
                    }
                    let ask = Ask::Sample {
                        relation: state.relation.clone(),
                        columns: state.columns.iter().map(|c| c.name.clone()).collect(),
                        shown: self.options.shown,
                    };
                    self.ask(ask, Pending::Sample(i));
                }
                Phase::Sample
            }
            Phase::Sample | Phase::Done => Phase::Done,
        };
    }

    /// Every pair the types allow: a dependent column with values, and a
    /// candidate key of another column of the same primitive.
    fn plan_inclusions(&mut self) {
        let mut asks = Vec::new();
        for (b, target) in self.states.iter().enumerate() {
            for key in self.candidate_keys(b) {
                let Some(k) = target.columns.iter().position(|c| c.name == key) else {
                    continue;
                };
                let primitive = target.columns[k].primitive;
                for (a, dependent) in self.states.iter().enumerate() {
                    for (c, column) in dependent.columns.iter().enumerate() {
                        let has_values = dependent.stats.get(c).is_some_and(|s| {
                            dependent.rows.is_some_and(|rows| s.null_count < rows)
                        });
                        if (a, c) == (b, k) || column.primitive != primitive || !has_values {
                            continue;
                        }
                        asks.push((
                            Ask::Inclusion {
                                dependent: dependent.relation.clone(),
                                sample: self.options.sample,
                                column: column.name.clone(),
                                referenced: target.relation.clone(),
                                key: key.clone(),
                            },
                            Pending::Inclusion {
                                from: (a, c),
                                to: (b, k),
                            },
                        ));
                    }
                }
            }
        }
        for (ask, what) in asks {
            self.ask(ask, what);
        }
    }

    /// Source `i`'s candidate keys: columns a key can be, never null and never
    /// repeated in the rows read — and there were rows.
    fn candidate_keys(&self, i: usize) -> Vec<SmolStr> {
        let state = &self.states[i];
        let Some(rows) = state.rows.filter(|&r| r > 0) else {
            return Vec::new();
        };
        state
            .columns
            .iter()
            .zip(&state.stats)
            .filter(|(c, s)| keyable(c.primitive) && s.null_count == 0 && s.distinct_count == rows)
            .map(|(c, _)| c.name.clone())
            .collect()
    }

    /// What query `id` answered: the fields of its answer and its rows.
    pub fn feed(&mut self, id: u32, fields: &Fields, rows: &[Vec<Option<String>>]) {
        let Some(what) = self.pending.remove(&id) else {
            return;
        };
        let count = |cell: Option<&Option<String>>| {
            cell.and_then(|c| c.as_deref())
                .and_then(|c| c.parse::<u64>().ok())
        };
        match what {
            Pending::Describe(i) => {
                let state = &mut self.states[i];
                let reader = state.format.as_deref().and_then(native_reader);
                state.described = true;
                state.columns = fields
                    .iter()
                    .filter(|field| !field.name().is_empty())
                    .map(|field| InferredColumn {
                        name: field.name().into(),
                        primitive: reader.map_or(Primitive::Text, |r| {
                            generated::read_primitive(r, field.data_type())
                        }),
                        // Until [`Ask::Empties`] answers: a column is not
                        // said to be total before it is read.
                        optional: true,
                    })
                    .collect();
            }
            Pending::Decimals(i) => {
                let Some(row) = rows.first() else { return };
                let state = &mut self.states[i];
                let floats = state.floats();
                for (name, cell) in floats.iter().zip(row) {
                    if cell.as_deref() == Some("true")
                        && let Some(c) = state.columns.iter_mut().find(|c| &c.name == name)
                    {
                        c.primitive = Primitive::Decimal;
                    }
                }
            }
            Pending::WrittenAs(i) => {
                let Some(row) = rows.first() else { return };
                let state = &mut self.states[i];
                state.written_as = state
                    .texts()
                    .into_iter()
                    .zip(row)
                    .filter_map(|(name, cell)| Some((name, read_written_as(cell.as_deref())?)))
                    .collect();
            }
            Pending::Empties(i) => {
                let Some(row) = rows.first() else { return };
                let state = &mut self.states[i];
                for (c, cell) in state.columns.iter_mut().zip(row) {
                    c.optional = cell.as_deref() != Some("false");
                }
            }
            Pending::Stats(i) => {
                let Some(row) = rows.first() else { return };
                let state = &mut self.states[i];
                let Some(total) = count(row.first()) else {
                    return;
                };
                state.rows = Some(total);
                state.stats = state
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(n, c)| {
                        let at = 1 + 5 * n;
                        let present = count(row.get(at + 1)).unwrap_or(0);
                        ColumnStats {
                            name: c.name.clone(),
                            null_count: total.saturating_sub(present),
                            distinct_count: count(row.get(at)).unwrap_or(0),
                            min_value: kept(row.get(at + 2)),
                            max_value: kept(row.get(at + 3)),
                            max_length: count(row.get(at + 4)),
                            written_as: None,
                            top_values: Vec::new(),
                        }
                    })
                    .collect();
            }
            Pending::Top(i, c) => {
                let top: Option<Vec<TopValue>> = rows
                    .iter()
                    .take(TOP_VALUES)
                    .map(|row| {
                        Some(TopValue {
                            value: kept(row.first())?,
                            count: count(row.get(1))?,
                        })
                    })
                    .collect();
                if let Some(stats) = self.states[i].stats.get_mut(c) {
                    // One value too long and the list goes whole: ten values
                    // with a hole are not the ten commonest.
                    stats.top_values = top.unwrap_or_default();
                }
            }
            Pending::Inclusion { from, to } => {
                let Some(row) = rows.first() else { return };
                let (Some(values), Some(missing)) = (count(row.first()), count(row.get(1))) else {
                    return;
                };
                if values > 0 && missing == 0 {
                    let at = |(s, c): (usize, usize)| ColumnRef {
                        source: self.states[s].binding.clone(),
                        column: self.states[s].columns[c].name.clone(),
                    };
                    self.inclusions.push(Inclusion {
                        from: at(from),
                        to: at(to),
                        values,
                        referenced: count(row.get(2)).unwrap_or(0),
                        span: count(row.get(3)).unwrap_or(0),
                        histogram: (4..4 + BUCKETS)
                            .map(|n| count(row.get(n)).unwrap_or(0))
                            .collect(),
                    });
                }
            }
            Pending::Sample(i) => self.states[i].sample = rows.to_vec(),
        }
    }

    /// Query `id` could not be run, and `reason` is what the host said.
    pub fn fail(&mut self, id: u32, reason: impl Into<String>) {
        let Some(what) = self.pending.remove(&id) else {
            return;
        };
        let i = match what {
            Pending::Describe(i)
            | Pending::Decimals(i)
            | Pending::Empties(i)
            | Pending::WrittenAs(i)
            | Pending::Stats(i)
            | Pending::Sample(i)
            | Pending::Top(i, _) => i,
            Pending::Inclusion { from: (a, _), .. } => a,
        };
        self.failed.push(Failure {
            source: self.states[i].binding.clone(),
            reason: reason.into(),
        });
    }

    /// The profile. Called before [`Profiler::is_done`], it holds what was
    /// answered so far.
    #[must_use]
    pub fn finish(self) -> Profile {
        let keys: Vec<Vec<SmolStr>> = (0..self.states.len())
            .map(|i| self.candidate_keys(i))
            .collect();
        let sampled = self.options.sample;
        let sources = self
            .states
            .into_iter()
            .zip(keys)
            .filter(|(s, _)| s.described)
            .map(|(mut s, candidate_keys)| {
                for stats in &mut s.stats {
                    stats.written_as = s
                        .written_as
                        .iter()
                        .find(|(name, _)| *name == stats.name)
                        .map(|(_, p)| *p);
                }
                SourceProfile {
                    binding: s.binding,
                    format: s.format,
                    option: s.option,
                    sampled: sampled > 0 && s.rows.is_some_and(|r| r >= sampled),
                    rows: s.rows,
                    columns: s.stats,
                    candidate_keys,
                    sample: s.sample,
                    descriptor: InferredDescriptor {
                        key: s.key,
                        columns: s.columns,
                        etag: s.etag,
                    },
                }
            })
            .collect();
        Profile {
            sources,
            inclusions: self.inclusions,
            failed: self.failed,
        }
    }
}

/// The whole plan over `sources`, each query run by `exec` — the host's engine,
/// one query at a time, answering the fields and the rows. A query `exec`
/// refuses is a [`Failure`] in the profile, and the plan goes on.
pub fn run(
    sources: impl IntoIterator<Item = Source>,
    options: Options,
    mut exec: impl FnMut(&str) -> Result<(Fields, Rows), String>,
) -> Profile {
    let mut plan = Profiler::new(sources, options);
    while let Some(query) = plan.next_query() {
        match exec(&query.sql) {
            Ok((fields, rows)) => plan.feed(query.id, &fields, &rows),
            Err(reason) => plan.fail(query.id, reason),
        }
    }
    plan.finish()
}

#[cfg(test)]
mod tests {
    use arrow_schema::{DataType, Field};

    use super::*;

    /// A CSV file bound by its stem: `awards.csv` is `awards`.
    fn csv(key: &str) -> Source {
        Source {
            binding: key.trim_end_matches(".csv").into(),
            key: key.into(),
            location: key.into(),
            format: "csv".into(),
            option: None,
            etag: String::new(),
        }
    }

    /// An answer's fields: the columns a source is described by.
    fn fields(columns: &[(&str, DataType)]) -> Fields {
        columns
            .iter()
            .map(|(name, t)| Field::new(*name, t.clone(), true))
            .collect()
    }

    /// What a query with no row answers: the columns of one `id BIGINT`.
    fn id() -> Fields {
        fields(&[("id", DataType::Int64)])
    }

    fn rows(cells: &[&[&str]]) -> Rows {
        cells
            .iter()
            .map(|r| r.iter().map(|c| Some((*c).to_string())).collect())
            .collect()
    }

    /// `io.json`'s `rows` is no parameter of the reader: the array under the
    /// key is one column, unnested into the rows and their members.
    #[test]
    fn a_json_source_with_rows_is_the_array_under_the_key_unnested() {
        let mut plan = Profiler::new(
            [Source {
                binding: "s".into(),
                key: "s.json".into(),
                location: "s.json".into(),
                format: "json".into(),
                option: Some("students".into()),
                etag: String::new(),
            }],
            Options::default(),
        );
        let q = plan.next_query().expect("the columns");
        assert_eq!(
            q.sql,
            "SELECT * FROM (SELECT unnest(\"students\", max_depth := 2) FROM \
             read_json_auto('s.json')) LIMIT 0"
        );
    }

    #[test]
    fn a_source_is_read_with_its_rows_reader_and_the_option_its_binding_wrote() {
        let mut plan = Profiler::new(
            [Source {
                option: Some("|".into()),
                ..csv("o'brien.csv")
            }],
            Options::default(),
        );
        let q = plan.next_query().expect("the columns");
        assert_eq!(
            q.sql,
            "SELECT * FROM read_csv_auto('o''brien.csv', delim='|') LIMIT 0"
        );
    }

    #[test]
    fn a_source_no_row_reads_and_a_repeated_binding_are_not_read() {
        let mut plan = Profiler::new(
            [
                csv("a.csv"),
                csv("a.csv"),
                Source {
                    format: "shex".into(),
                    ..csv("g.shex")
                },
            ],
            Options::default(),
        );
        assert!(plan.next_query().is_some());
        assert!(
            plan.next_query().is_none(),
            "one source: the repeat and the shape document are left out"
        );
    }

    #[test]
    fn two_bindings_of_one_file_are_two_sources_under_their_own_names() {
        let mut plan = Profiler::new(
            [
                csv("people.csv"),
                Source {
                    binding: "staff".into(),
                    ..csv("people.csv")
                },
            ],
            Options::TYPES,
        );
        while let Some(query) = plan.next_query() {
            plan.feed(query.id, &id(), &[]);
        }
        let profile = plan.finish();
        let named: Vec<(&str, &str)> = profile
            .sources
            .iter()
            .map(|s| (s.binding.as_str(), s.descriptor.key.as_str()))
            .collect();
        assert_eq!(named, [("people", "people.csv"), ("staff", "people.csv")]);
    }

    #[test]
    fn a_phase_waits_for_every_answer_before_the_next_begins() {
        let mut plan = Profiler::new([csv("a.csv"), csv("b.csv")], Options::default());
        let a = plan.next_query().expect("a's columns");
        let b = plan.next_query().expect("b's columns");
        plan.feed(a.id, &id(), &[]);
        assert!(plan.next_query().is_none(), "b is still out");
        plan.feed(b.id, &id(), &[]);
        assert!(
            plan.next_query()
                .expect("a count")
                .sql
                .starts_with("SELECT CAST(count(*)")
        );
    }

    /// The whole plan over two sources, answered by hand: what each count means.
    #[test]
    fn keys_and_inclusions_are_read_from_the_counts() {
        let mut plan = Profiler::new(
            [csv("awards.csv"), csv("laureates.csv")],
            Options {
                sample: 0,
                shown: 2,
                ..Options::default()
            },
        );
        let mut described: HashMap<&str, Fields> = HashMap::from([
            (
                "SELECT * FROM read_csv_auto('awards.csv') LIMIT 0",
                fields(&[
                    ("id", DataType::Utf8),
                    ("laureate", DataType::Int64),
                    ("share", DataType::Float64),
                ]),
            ),
            (
                "SELECT * FROM read_csv_auto('laureates.csv') LIMIT 0",
                fields(&[("id", DataType::Int64), ("name", DataType::Utf8)]),
            ),
        ]);
        let mut asked = Vec::new();
        while let Some(q) = plan.next_query() {
            asked.push(q.sql.clone());
            if let Some(columns) = described.remove(q.sql.as_str()) {
                plan.feed(q.id, &columns, &[]);
                continue;
            }
            let answer = if q.sql.contains("count(DISTINCT \"id\")") && q.sql.contains("awards.csv")
            {
                // 4 awards: ids unique, 3 laureates among them, one share repeated.
                rows(&[&[
                    "4",
                    "4",
                    "4",
                    "1903-physics-1",
                    "1954-chemistry-3",
                    "16",
                    "3",
                    "4",
                    "1",
                    "3",
                    "1",
                    "2",
                    "4",
                    "0.25",
                    "1.0",
                    "4",
                ]])
            } else if q.sql.contains("count(DISTINCT \"id\")") {
                // 3 laureates, ids and names unique.
                rows(&[&[
                    "3",
                    "3",
                    "3",
                    "1",
                    "3",
                    "1",
                    "3",
                    "3",
                    "Linus Pauling",
                    "Pierre Curie",
                    "13",
                ]])
            } else if q.sql.contains("LEFT JOIN")
                && q.sql.contains("CAST(\"laureate\"")
                && q.sql.contains("laureates.csv")
            {
                // 3 distinct laureates, all held, of 3 ids — a run of all three, one in each of
                // the first three shares.
                let mut answer = vec!["3", "0", "3", "3", "1", "1", "1"];
                answer.resize(4 + BUCKETS, "0");
                rows(&[&answer])
            } else if q.sql.contains("LEFT JOIN") {
                rows(&[&["3", "2"]])
            } else if q.sql.contains("GROUP BY \"laureate\"") {
                rows(&[&["1", "2"]])
            } else if q.sql.contains("GROUP BY") {
                rows(&[&["1.0", "2"], &["0.25", "2"]])
            } else {
                rows(&[&["x", "1"]])
            };
            plan.feed(q.id, &Fields::empty(), &answer);
        }
        assert!(plan.is_done());
        let profile = plan.finish();
        let awards = &profile.sources[0];
        assert_eq!(
            awards
                .descriptor
                .columns
                .iter()
                .map(|c| c.primitive)
                .collect::<Vec<_>>(),
            [Primitive::Text, Primitive::Int, Primitive::Float]
        );
        assert_eq!(
            awards.candidate_keys,
            ["id"],
            "laureate repeats; a float is never a key"
        );
        assert_eq!(profile.sources[1].candidate_keys, ["id", "name"]);
        let laureate = &awards.columns[1];
        assert_eq!(
            (laureate.min_value.as_deref(), laureate.max_value.as_deref()),
            (Some("1"), Some("3"))
        );
        assert_eq!(
            laureate.top_values,
            [TopValue {
                value: "1".into(),
                count: 2
            }],
            "a repeated value is one of the commonest"
        );
        assert!(
            awards.columns[0].top_values.is_empty(),
            "a key repeats nothing, and nothing was asked of it"
        );
        assert_eq!(awards.columns[2].top_values.len(), 2);
        assert_eq!(
            profile.inclusions,
            [Inclusion {
                from: ColumnRef {
                    source: "awards".into(),
                    column: "laureate".into()
                },
                to: ColumnRef {
                    source: "laureates".into(),
                    column: "id".into()
                },
                values: 3,
                referenced: 3,
                span: 3,
                histogram: [1, 1, 1].into_iter().chain([0; 17]).collect(),
            }],
        );
        // Only pairs of one primitive are tested: no float, and no string against an integer key.
        assert!(
            asked
                .iter()
                .filter(|q| q.contains("LEFT JOIN"))
                .all(|q| !q.contains("CAST(\"share\" AS VARCHAR) AS v"))
        );
        assert_eq!(awards.sample.len(), 1);
    }

    /// A value longer than 64 bytes is left out, never cut: a bound becomes
    /// absent, and a list of commonest values holding one goes whole.
    #[test]
    fn a_value_longer_than_64_bytes_is_left_out_and_never_cut() {
        let long = "x".repeat(MAX_VALUE_BYTES + 1);
        let mut plan = Profiler::new([csv("a.csv")], Options::default());
        let q = plan.next_query().expect("the columns");
        plan.feed(q.id, &fields(&[("note", DataType::Utf8)]), &[]);
        let no_fields = Fields::empty();
        let q = plan.next_query().expect("which columns have an empty cell");
        plan.feed(q.id, &no_fields, &rows(&[&["false"]]));
        let q = plan.next_query().expect("the counts");
        plan.feed(
            q.id,
            &no_fields,
            &rows(&[&["4", "2", "4", "a", long.as_str()]]),
        );
        let q = plan.next_query().expect("what the text is written as");
        assert!(q.sql.contains("THEN 'date'"), "{}", q.sql);
        plan.feed(q.id, &no_fields, &rows(&[&[]]));
        let q = plan.next_query().expect("the commonest values");
        assert!(q.sql.contains("LIMIT 10"), "{}", q.sql);
        plan.feed(
            q.id,
            &no_fields,
            &rows(&[&[long.as_str(), "2"], &["a", "2"]]),
        );
        while let Some(q) = plan.next_query() {
            plan.feed(q.id, &no_fields, &[]);
        }
        let note = &plan.finish().sources[0].columns[0];
        assert_eq!(note.min_value.as_deref(), Some("a"));
        assert_eq!(note.max_value, None);
        assert!(note.top_values.is_empty());
    }

    #[test]
    fn a_csv_column_of_numbers_asks_which_are_decimals_as_written() {
        let mut plan = Profiler::new([csv("a.csv")], Options::TYPES);
        let q = plan.next_query().expect("the columns");
        let columns = fields(&[("id", DataType::Int64), ("share", DataType::Float64)]);
        plan.feed(q.id, &columns, &[]);
        let q = plan.next_query().expect("which numbers are decimals");
        assert_eq!(
            q.sql,
            "SELECT CAST(bool_and(regexp_full_match(trim(\"share\"), \
             '[+-]?([0-9]{1,28}(\\.[0-9]{0,10})?|\\.[0-9]{1,10})')) AS VARCHAR) \
             FROM read_csv_auto('a.csv', header=true, all_varchar=true) AS s"
        );
        plan.feed(q.id, &id(), &rows(&[&["true"]]));
        let q = plan.next_query().expect("which columns have an empty cell");
        plan.feed(q.id, &id(), &rows(&[&["false", "true"]]));
        assert!(plan.next_query().is_none());
        let profile = plan.finish();
        let [id, share] = profile.sources[0].descriptor.columns.as_slice() else {
            panic!("two columns");
        };
        assert_eq!(share.primitive, Primitive::Decimal);
        assert_eq!((id.optional, share.optional), (false, true));
    }

    #[test]
    fn a_types_profile_of_a_source_with_no_number_is_its_columns_and_their_empties() {
        let mut plan = Profiler::new([csv("a.csv")], Options::TYPES);
        let q = plan.next_query().expect("the columns");
        plan.feed(q.id, &id(), &[]);
        let q = plan.next_query().expect("which columns have an empty cell");
        assert_eq!(
            q.sql,
            "SELECT CAST(count(*) > count(\"id\") AS VARCHAR) \
             FROM read_csv_auto('a.csv') AS s"
        );
        plan.feed(q.id, &id(), &rows(&[&["false"]]));
        assert!(
            plan.next_query().is_none(),
            "no counts, no inclusions, no sample"
        );
        assert!(plan.is_done());
        let profile = plan.finish();
        assert_eq!(profile.sources[0].descriptor.columns.len(), 1);
        assert_eq!(profile.sources[0].rows, None);
    }

    #[test]
    fn a_source_that_cannot_be_described_is_a_failure_and_not_a_profile() {
        let mut plan = Profiler::new([csv("gone.csv")], Options::default());
        let q = plan.next_query().expect("the columns");
        plan.fail(q.id, "No files found that match the pattern");
        assert!(plan.next_query().is_none());
        assert!(plan.is_done());
        let profile = plan.finish();
        assert!(profile.sources.is_empty());
        assert_eq!(
            profile.failed,
            [Failure {
                source: "gone".into(),
                reason: "No files found that match the pattern".into()
            }]
        );
    }
}
