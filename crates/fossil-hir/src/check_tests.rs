//! Integration tests for the bidirectional checker.
//!
//! Covers: literal-subset regression under widening, forward propagation into
//! the source row + did-you-mean, backward cardinality blame against a target
//! shape, the 5 subtyping rules, value-disjunction rejection, the `expr_types`
//! thin-accessor inversion, and the `ErrorGuaranteed`-implies-diagnostic
//! contract.

use super::*;
use crate::body::ExprId;
use crate::def_map::{MappingLoc, def_map};
use crate::lower::{HirExpr, HirProperty, PropertyKey};
use crate::provenance::{expr_types, ty_origin};
use crate::shapes::ResolvedShape;
use crate::ty::{Ty, TyKind};
use fossil_base::sources::{InferredColumn, InferredDescriptor};
use fossil_base::test_support::NativeSystem;
use fossil_base::{Diagnostic, FossilDb, SourceFile, System};
use fossil_graph_schema::{Occurs, Primitive};
use std::sync::Arc;

const HELLO: &str = "\
type { Person } := io.shex(\"personas.shex\")
Person(id: Text) := \"https://example.org/u/{id}\"
users := io.csv(\"x.csv\")
User : Person(users.id) from users
    name = users.name
";

fn db_with(src: &str) -> (FossilDb, SourceFile) {
    let system: Arc<dyn System> = Arc::new(NativeSystem::default());
    let db = FossilDb::new(system);
    let file = SourceFile::new(&db, src.to_string(), "test.fossil".to_string());
    (db, file)
}

fn first_mapping(db: &FossilDb, file: SourceFile) -> MappingLoc<'_> {
    *def_map(db, file)
        .mappings(db)
        .first()
        .expect("at least one mapping")
}

/// The `users` row every checker test below builds on: `id`/`age` integers, a
/// `name` string.
///
/// It is an INFERRED descriptor — what a host registers after introspecting the
/// file — built here by hand and passed straight to `record_from_inferred`.
fn users_row(db: &dyn fossil_base::Db) -> Ty<'_> {
    crate::infer::record_from_inferred(
        db,
        &InferredDescriptor {
            key: "users.csv".into(),
            columns: vec![
                InferredColumn {
                    name: "id".into(),
                    primitive: Primitive::Int,
                    optional: false,
                },
                InferredColumn {
                    name: "name".into(),
                    primitive: Primitive::Text,
                    optional: false,
                },
                InferredColumn {
                    name: "age".into(),
                    primitive: Primitive::Int,
                    optional: false,
                },
            ],
            etag: String::new(),
        },
    )
}

/// Build a `Checker` over a fixture, with an explicit source row + optional
/// resolved shape. What it raises is in `cx.expr.sink`.
fn build_checker<'db>(
    db: &'db dyn fossil_base::Db,
    mapping: MappingLoc<'db>,
    source_row: Option<Ty<'db>>,
    resolved_shape: Option<ResolvedShape<'db>>,
) -> Checker<'db> {
    // The short-name table `typecheck_mapping` builds for the real path. A
    // bare key resolves against it, so a `Checker` built without one would
    // reject every property in these tests as a name the shape does not
    // declare.
    let predicates = resolved_shape
        .as_ref()
        .map_or_else(Vec::new, |s| s.short_names().0);
    // The scope the `from` clause really puts in the body — resolved by the
    // production path, so `from Adults` presents `User` and not `Adults`. It is
    // NOT derived from `source_row`: the row-name check has to fire with no
    // schema at all, which is what `a_column_ref_naming_a_foreign_row_is_rejected`
    // pins.
    //
    // When a test supplies an explicit row it stands in for the ONE binding
    // these fixtures draw on; a fixture with a join would need its rows named,
    // and there is none here.
    let mut sink = fossil_base::Diagnostics::new();
    let resolved = crate::infer::resolve_source_scope(db, &mut sink, mapping)
        .ok()
        .flatten();
    let source_scope = match (resolved, source_row) {
        (Some(scope), Some(_)) => scope
            .bindings()
            .next()
            .map(|b| crate::ty::Rows::one(b, source_row)),
        (scope, _) => scope,
    };
    Checker {
        expr: crate::check::Expr {
            db,
            file: mapping.file(db),
            flat: source_row,
            rows: source_scope,
            relation: crate::check::source_binding_name(db, mapping),
            spans: crate::check::SpanSource::Table(spans(db, mapping)),
            entries: Vec::new(),
            sink,
            first_error: None,
            expected: None,
        },
        mapping,
        resolved_shape,
        predicates,
        partial: Vec::new(),
    }
}

/// The diagnostics a checker raised about the CODE under test.
///
/// These fixtures name `io.shex("personas.shex")` and the bare `NativeSystem`
/// they run on installs no row that reads types, so the shape name binds
/// nothing and `lower_to_hir` says so. That complaint is in `lower_to_hir`'s
/// output and not the checker's, and this keeps it out if it ever arrives:
/// counting it is a hostage to what the fixture declares.
fn about_the_body(diags: &[Diagnostic]) -> Vec<String> {
    diags
        .iter()
        .filter(|d| !bound_nothing(d))
        .map(fossil_base::Diagnostic::message)
        .collect()
}

/// The fixture's own complaint: a shape name whose binding bound nothing.
fn bound_nothing(d: &Diagnostic) -> bool {
    d.help
        .as_deref()
        .is_some_and(|h| h.contains("is declared and bound nothing"))
}

/// What the check of `mapping` says, and what every query it reads says: the
/// mapping's body, the file's parse and its lowering. A test that asserts a
/// program is clean asserts it of all of them, so a mistake the lowering found
/// cannot read as «it type-checked».
fn read_by_check(db: &dyn fossil_base::Db, mapping: MappingLoc<'_>) -> Vec<Diagnostic> {
    let file = mapping.file(db);
    let mut out = typecheck_mapping(db, mapping).diagnostics(db).clone();
    out.extend(
        crate::body::body(db, mapping)
            .diagnostics(db)
            .iter()
            .cloned(),
    );
    out.extend(
        fossil_syntax::parse(db, file)
            .diagnostics(db)
            .iter()
            .cloned(),
    );
    out.extend(lower_to_hir(db, file).diagnostics(db).iter().cloned());
    out
}

/// What resolving the scope of the binding `name` says, and what the parse and
/// the lowering it reads say.
fn scope_diagnostics(db: &dyn fossil_base::Db, file: SourceFile, name: &str) -> Vec<Diagnostic> {
    let mut sink = fossil_base::Diagnostics::new();
    let _ = crate::infer::resolve_binding_scope(db, &mut sink, file, name, &[]);
    let mut out = sink.into_vec();
    out.extend(
        fossil_syntax::parse(db, file)
            .diagnostics(db)
            .iter()
            .cloned(),
    );
    out.extend(lower_to_hir(db, file).diagnostics(db).iter().cloned());
    out
}

// ── The literal subset ────────────────────────────────────────────────────

#[test]
fn literal_subset_regression() {
    // Property 0 of hello is `@subject = "…{…}…"`. What it means is the
    // identity of the node this mapping produces, so it is a REFERENCE to the
    // shape the mapping targets, not «a string with holes»: the type says what
    // the interpolation is for.
    let (db, file) = db_with(HELLO);
    let m = first_mapping(&db, file);
    let entry = ty_origin(&db, m, ExprId(0)).expect("property 0 (the identity) must have a type");
    // `personas.shex` is not registered in this fixture, so `Person` binds
    // nothing — and an identity whose shape did not resolve is a reference to
    // the empty set, the same answer an edge to an unresolvable target gets.
    assert_eq!(entry.ty, Ty::reference(&db, std::iter::empty()));
}

#[test]
fn a_reference_without_a_schema_synthesises_no_type() {
    // hello's `users` source has NO descriptor registered → source_row = None →
    // the `users.name` reference synthesises no entry, keeping the walking
    // skeleton free of spurious errors.
    let (db, file) = db_with(HELLO);
    let m = first_mapping(&db, file);
    assert!(
        ty_origin(&db, m, ExprId(1)).is_none(),
        "FieldRef with no source schema must not synthesise a type"
    );
    // And the whole mapping type-checks OK (no shape, no schema).
    assert!(typecheck_mapping(&db, m).checked(&db).is_ok());
}

// ── Forward propagation (SC#1) ─────────────────────────────────────────────

#[test]
fn fieldref_propagates_string_from_inferred_descriptor() {
    let (db, file) = db_with(HELLO);
    let m = first_mapping(&db, file);
    let row = users_row(&db);
    let mut cx = build_checker(&db, m, Some(row), None);
    let ty = cx
        .expr
        .lookup_field(ExprId(0), "name")
        .expect("name lookup");
    let rendered = render_ty_kind(&db, ty.kind(&db));
    assert_eq!(
        rendered, "Text",
        "`name` resolves to Text via the inferred row"
    );
}

#[test]
fn fieldref_typo_emits_did_you_mean_against_the_inferred_row() {
    let (db, file) = db_with(HELLO);
    let m = first_mapping(&db, file);
    let row = users_row(&db);
    let mut cx = build_checker(&db, m, Some(row), None);
    let _ = cx.expr.lookup_field(ExprId(0), "naem"); // typo for `name`
    let raised = cx.expr.sink.as_slice();
    let blame: Vec<&Diagnostic> = raised.iter().filter(|d| !bound_nothing(d)).collect();
    assert_eq!(
        blame.len(),
        1,
        "exactly one field-not-found diagnostic, got {blame:#?}"
    );
    let d = blame[0];
    // The relation is named even though the SPELLING did not name it: `naem` is
    // a bare reference resolved against the flat row, and `refuse_column` reads
    // the relation the rows came from. One sentence for both spellings — the
    // qualified path said `unknown column `x` on `Y`` and this one said
    // `unknown column `x``, which is two statements of one fact.
    assert_eq!(
        d.message(),
        "`naem` is not a field of `users`",
        "the refusal names the column and the relation"
    );
    // The repair is a FIELD, not a clause of the message that every reader
    // would have to search for `did you mean` to get back out.
    assert_eq!(
        d.help.as_deref(),
        Some("did you mean `name`?"),
        "the near miss is the `help:`, not part of the sentence"
    );
    assert!(
        !d.message().contains("did you mean"),
        "and it is not in both places: {:?}",
        d.message()
    );
}

/// The caret is the NAME, and the quick-fix replaces exactly it.
///
/// The fixture WRITES the typo, and it has to: the table is read off the CST
/// and keyed by name, so a lookup for a name the source does not contain finds
/// nothing and falls back to the right-hand side. That fallback is the designed
/// behaviour, and not what this test measures.
///
/// Sliced out of the source rather than compared to two numbers — the numbers
/// are what is under test, and `86..96` versus `92..96` is not a difference
/// anyone reads.
///
/// **Both halves rest on `ref_spans`.** Without a range finer than a whole
/// right-hand side the caret would cover `users.name`, and a quick-fix over the
/// wider span — `Diagnostic::did_you_mean`, the structured
/// `(wrong_span, replacement)` pair `fossil_ide::code_action` builds a
/// `WorkspaceEdit` from — would delete `users.` along with the typo, which is
/// why `refuse_column` offers it only when the span IS the name.
#[test]
fn the_caret_and_the_quick_fix_cover_the_name_and_nothing_else() {
    const TYPO: &str = "\
type { Person } := io.shex(\"personas.shex\")
Person(id: Text) := \"https://example.org/u/{id}\"
users := io.csv(\"x.csv\")
User : Person(users.id) from users
    name = users.naem
";
    let (db, file) = db_with(TYPO);
    let m = first_mapping(&db, file);
    let row = users_row(&db);
    let mut cx = build_checker(&db, m, Some(row), None);
    // Property 1 is `name = users.naem`, so `ExprId(1)` is the right-hand
    // side this reference is written in.
    let _ = cx.expr.lookup_column(ExprId(1), "users", "naem");
    let raised = cx.expr.sink.as_slice();
    let d = raised
        .iter()
        .find(|d| d.message().contains("is not a field of"))
        .expect("the column is refused");

    // Mapping-relative, so rebase before slicing: `HELLO`'s mapping starts at
    // the `User :` line.
    let base = crate::spans::mapping_start_offset(&db, first_mapping(&db, file));
    let slice = |s: fossil_graph_schema::Span| {
        let start = (base + s.start) as usize;
        let end = (base + s.end) as usize;
        &TYPO[start..end]
    };

    assert_eq!(
        slice(d.span),
        "naem",
        "the caret is on the column, not on `users.naem`"
    );
    let dym = d
        .did_you_mean
        .as_ref()
        .expect("a near miss carries a quick-fix");
    assert_eq!(
        slice(dym.wrong_span),
        "naem",
        "and the edit replaces exactly the typo — a wider span deletes `users.`"
    );
    assert_eq!(dym.replacement, "name");
}

/// One property writing two rows blames the RIGHT one.
///
/// `ref_span` matches the BINDING as well as the name, and this is why: after a
/// join, `"{Purchase.id}-{User.id}"` writes `id` twice, and a table keyed by
/// name alone answers with the first. Both are spelled `id`, both are real
/// columns of their own row, and only one of them is the reference being
/// refused — so the caret would land on the reference that is CORRECT and the
/// quick-fix would rewrite it.
///
/// The `.expect` is the assertion that matters: the fallback to the whole
/// right-hand side is silent by design, so a lookup that finds the wrong entry
/// and a lookup that finds none are both invisible from the outside.
#[test]
fn two_rows_writing_one_column_name_blame_the_one_that_is_wrong() {
    const JOINED: &str = "\
type { Person } := io.shex(\"personas.shex\")
Person(id: Text, id_: Text) := \"https://example.org/u/{id}-{id_}\"
Purchase := io.csv(\"o.csv\")
users := io.csv(\"x.csv\")
User : Person(Purchase.id, users.id) from users
    name = users.name
";
    let (db, file) = db_with(JOINED);
    let m = first_mapping(&db, file);
    let table = spans(&db, m);
    let base = crate::spans::mapping_start_offset(&db, m);
    let slice = |s: fossil_graph_schema::Span| {
        let start = (base + s.start) as usize;
        &JOINED[start..(base + s.end) as usize]
    };

    // Property 0 is the identity, and both `id`s are written inside it.
    let purchase = table
        .ref_span(&db, ExprId(0), Some("Purchase"), "id")
        .expect("`Purchase.id` is written in the identity");
    let user = table
        .ref_span(&db, ExprId(0), Some("users"), "id")
        .expect("and so is `users.id`");
    assert_ne!(
        purchase, user,
        "two references spelled `id` are two spans, not one"
    );
    assert_eq!(slice(purchase), "id");
    assert_eq!(slice(user), "id");
    assert!(
        purchase.start < user.start,
        "and they are in source order: {purchase:?} then {user:?}"
    );
}

// ── Qualified column references ────────────────────────────────────────────

/// A relation derived from `User`, so that the two tests below can ask the
/// question the equality could not: `User.name` is legal from `from Adults`,
/// and `Orders.name` is not.
const DERIVED: &str = "\
type { Person } := io.shex(\"personas.shex\")
Person(id: Text) := \"https://example.org/u/{id}\"
User := io.csv(\"x.csv\")
Orders := io.csv(\"o.csv\")
Adults := User.where(User.age >= 18)
Users : Person(User.id) from Adults
    name = User.name
";

/// The foreign-row refusals in `diags`, by their text.
///
/// Not `diags.len() == 1`, which would count every diagnostic the FIXTURE
/// raises as well — `personas.shex` is not readable by the bare `NativeSystem`
/// these tests use, so the shape name does not resolve and `lower_to_hir` says
/// so. Counting the refusal under test is the assertion; counting the fixture's
/// own noise is a hostage to whatever the fixture declares next.
fn foreign_row_refusals(diags: &[Diagnostic]) -> Vec<String> {
    diags
        .iter()
        .filter(|d| d.problem.code() == "name/row-not-in-scope")
        .map(fossil_base::Diagnostic::message)
        .collect()
}

#[test]
fn a_column_ref_naming_a_foreign_row_is_rejected() {
    // The check the anonymous `.name` could never make: `Orders.user_id` in a
    // mapping that reads `User` names a row this mapping does not have. It
    // fires before the column is resolved, so it does not need a schema.
    //
    // **`Orders` is a binding this file declares**, and that is the point: the
    // refusal is not about a name nobody bound, it is about a row this RELATION
    // does not carry. That is the case the scope must keep rejecting.
    let (db, file) = db_with(DERIVED);
    let mut cx = build_checker(&db, first_mapping(&db, file), None, None);
    let prop = HirProperty {
        key: PropertyKey::Name(smol_str::SmolStr::from("x")),
        value: HirExpr::ColumnRef {
            binding: smol_str::SmolStr::from("Orders"),
            column: smol_str::SmolStr::from("user_id"),
        },
    };
    cx.check_property(ExprId(0), &prop);
    assert!(
        cx.expr.first_error.is_some(),
        "a foreign row must record an error"
    );
    let refusals = foreign_row_refusals(cx.expr.sink.as_slice());
    assert_eq!(
        refusals.len(),
        1,
        "exactly one foreign-row diagnostic, got {refusals:?}"
    );
    let msg = &refusals[0];
    assert!(
        msg.contains("Orders.user_id") && msg.contains("Adults"),
        "the diagnostic must name the row asked for AND the relation mapped, got {msg:?}"
    );
}

#[test]
fn a_column_ref_naming_a_row_the_relation_derives_from_is_accepted() {
    // **The rule `grammar.bnf` states under `SourceDef`**: *«a mapping body
    // writes `User.name` and never `Adults.name`, even when it draws
    // `from Adults`»*. `Users` draws `from Adults` and writes `User.name`, so
    // an equality against the `from` name would refuse it — and refuse most of
    // the conformance programs with it.
    //
    // `DERIVED` registers no descriptor, so the column synthesises no type,
    // exactly as `a_reference_without_a_schema_synthesises_no_type`
    // describes. What is asserted is that qualifying it raises no error of its
    // own.
    let (db, file) = db_with(DERIVED);
    let mut cx = build_checker(&db, first_mapping(&db, file), None, None);
    let prop = HirProperty {
        key: PropertyKey::Name(smol_str::SmolStr::from("x")),
        value: HirExpr::ColumnRef {
            binding: smol_str::SmolStr::from("User"),
            column: smol_str::SmolStr::from("name"),
        },
    };
    cx.check_property(ExprId(0), &prop);
    assert!(
        cx.expr.first_error.is_none(),
        "the binding the relation derives from must not error"
    );
}

#[test]
fn a_column_ref_naming_the_relations_own_name_is_rejected() {
    // The other half of the same rule, and the half that stops the fix from
    // being «accept anything»: `Adults` is the RELATION, not a row, so
    // `Adults.name` is refused with the same words a stranger's name gets.
    let (db, file) = db_with(DERIVED);
    let mut cx = build_checker(&db, first_mapping(&db, file), None, None);
    let prop = HirProperty {
        key: PropertyKey::Name(smol_str::SmolStr::from("x")),
        value: HirExpr::ColumnRef {
            binding: smol_str::SmolStr::from("Adults"),
            column: smol_str::SmolStr::from("name"),
        },
    };
    cx.check_property(ExprId(0), &prop);
    assert!(
        cx.expr.first_error.is_some(),
        "the relation's own name is not a row"
    );
    let refusals = foreign_row_refusals(cx.expr.sink.as_slice());
    assert_eq!(refusals.len(), 1, "exactly one refusal, got {refusals:?}");
}

// ── Subtyping rules ───────────────────────────────────────────────────────

/// The numeric lattice: `Int <: Decimal` (XSD derivation), `Int` and `Decimal`
/// promote to `Float` (`XPath` 3.1 §B.1), and nothing goes back down; and the
/// one temporal subtyping, `Instant <: DateTime`.
#[test]
fn the_numbers_and_the_instants_relate_as_xsd_derives_them() {
    let (db, _) = db_with("");
    let ty = |p| Ty::new(&db, TyKind::Primitive(p));
    let holds = |a, b| crate::check::subtypes(&db, ty(a), ty(b));
    assert!(holds(Primitive::Int, Primitive::Decimal), "S-IntDec");
    assert!(holds(Primitive::Int, Primitive::Float), "P-Float");
    assert!(holds(Primitive::Decimal, Primitive::Float), "P-Float");
    assert!(
        !holds(Primitive::Decimal, Primitive::Int),
        "a decimal may have a fraction"
    );
    assert!(
        !holds(Primitive::Float, Primitive::Decimal),
        "a float is not exact"
    );
    assert!(!holds(Primitive::Float, Primitive::Int));
    assert!(holds(Primitive::Instant, Primitive::DateTime), "S-InstDT");
    assert!(
        !holds(Primitive::DateTime, Primitive::Instant),
        "no zone is invented"
    );
    assert!(!holds(Primitive::Text, Primitive::LangText));
    assert!(!holds(Primitive::LangText, Primitive::Text));
}

#[test]
fn compatible_int_promotes_to_float() {
    let (db, file) = db_with(HELLO);
    let int = Ty::new(&db, TyKind::Primitive(Primitive::Int));
    let flt = Ty::new(&db, TyKind::Primitive(Primitive::Float));
    let mut cx = build_checker(&db, first_mapping(&db, file), None, None);
    let widens = compatible(
        &mut cx.expr,
        int,
        Some(flt),
        ExprId(0),
        &HirExpr::IntLit(1),
        "age",
        None,
    )
    .is_ok();
    assert!(widens, "Int promotes to Float (P-Float)");
}

#[test]
fn compatible_string_to_integer_fails() {
    let (db, file) = db_with(HELLO);
    let s = Ty::new(&db, TyKind::Primitive(Primitive::Text));
    let i = Ty::new(&db, TyKind::Primitive(Primitive::Int));
    let mut cx = build_checker(&db, first_mapping(&db, file), None, None);
    let value = HirExpr::ColumnRef {
        binding: smol_str::SmolStr::from("users"),
        column: smol_str::SmolStr::from("name"),
    };
    let refused = compatible(&mut cx.expr, s, Some(i), ExprId(0), &value, "age", None).is_err();
    assert!(refused, "Text is not a subtype of Int");
    let diags = about_the_body(cx.expr.sink.as_slice());
    assert_eq!(diags.len(), 1, "got {diags:?}");
    let msg = &diags[0];
    assert!(msg.contains("Text") && msg.contains("Int"), "got {msg:?}");
}

/// A document that mentions `ex:name` and does not narrow its value expects
/// nothing — defaulted to `Iri`, the narrowest type in the lattice, the most
/// ordinary property in the corpus, `name = users.name` against `ex:name .`,
/// would be a type error.
#[test]
fn an_un_narrowed_constraint_accepts_a_string() {
    const SRC: &str = "\
type { Person } := io.shex(\"personas.shex\")
Person(id: Text) := \"https://example.org/c/{id}\"
users := io.csv(\"x.csv\")
Contact : Person(users.id) from users
    name = users.name
";
    /// `value_ty: None`, `occurs` = exactly one. A `String` satisfies it.
    fn accepts(db: &dyn fossil_base::Db, file: SourceFile) -> (bool, Vec<Diagnostic>) {
        let Some(m) = def_map(db, file).mappings(db).first().copied() else {
            return (false, Vec::new());
        };
        let mut cx = build_checker(
            db,
            m,
            Some(row_record(db, &[("name", Primitive::Text)])),
            Some(ResolvedShape {
                constraints: vec![crate::shapes::ShapeConstraint {
                    name: smol_str::SmolStr::from("name"),
                    predicate: smol_str::SmolStr::from("https://example.org/name"),
                    value_ty: None,
                    term: None,
                    occurs: Occurs::ONE,
                    // A hand-built table, not a decoded document: there is no
                    // `.shex` for a range to point into.
                    span: None,
                    languages: Vec::new(),
                    annotations: Vec::new(),
                }],
                rejections: Vec::new(),
                document: smol_str::SmolStr::from("personas.shex"),
                file: None,
                span: None,
            }),
        );
        cx.check_property(
            ExprId(0),
            &HirProperty {
                key: PropertyKey::Name(smol_str::SmolStr::from("name")),
                value: HirExpr::FieldRef(smol_str::SmolStr::from("name")),
            },
        );
        (cx.expr.first_error.is_none(), cx.expr.sink.into_vec())
    }

    let (db, file) = db_with(SRC);
    let (accepted, raised) = accepts(&db, file);
    assert!(
        accepted,
        "a constraint that narrows nothing must accept a Text; it demanded \
         `Iri` until now, so every un-narrowed predicate in the corpus was a \
         type error: {raised:#?}"
    );
    let noise = about_the_body(&raised);
    assert!(
        noise.is_empty(),
        "and it must do so silently, got {noise:?}"
    );
}

/// A refused value names the SLOT in the message and underlines ITSELF in a
/// label — and nothing anywhere prints a `Span` at the author.
///
/// It goes through `check_property` rather than calling `compatible` directly,
/// because half of what is asserted is that the name survives the trip: the
/// key the body wrote reaches the message, and the lowered right-hand side
/// reaches the label.
///
/// # Why the assertions are exact
///
/// `msg.contains("Text")` is true of a message that debug-prints a span as
/// its second location, with `labels` empty, as much as of the right one. So
/// the message, the label and the absence of `Span {` are each asserted.
#[test]
fn a_refused_value_names_the_slot_and_underlines_itself() {
    const SRC: &str = "\
type { Order } := io.shex(\"shape.shex\")
Order(id: Text) := \"https://shop.example/order/{id}\"
Purchase := io.csv(\"orders.csv\")
Orders : Order(Purchase.id) from Purchase
    total = Purchase.reference
";
    fn refuse(db: &dyn fossil_base::Db, file: SourceFile) -> (bool, Vec<Diagnostic>) {
        let Some(m) = def_map(db, file).mappings(db).first().copied() else {
            return (false, Vec::new());
        };
        let mut cx = build_checker(
            db,
            m,
            Some(row_record(db, &[("reference", Primitive::Text)])),
            Some(ResolvedShape {
                constraints: vec![crate::shapes::ShapeConstraint {
                    name: smol_str::SmolStr::from("total"),
                    predicate: smol_str::SmolStr::from("https://shop.example/voc#total"),
                    value_ty: Some(Ty::new(db, TyKind::Primitive(Primitive::Float))),
                    term: None,
                    occurs: Occurs::ONE,
                    // A hand-built table, not a decoded document: there is no
                    // `.shex` for a range to point into.
                    span: None,
                    languages: Vec::new(),
                    annotations: Vec::new(),
                }],
                rejections: Vec::new(),
                document: smol_str::SmolStr::from("personas.shex"),
                file: None,
                span: None,
            }),
        );
        cx.check_property(
            ExprId(0),
            &HirProperty {
                key: PropertyKey::Name(smol_str::SmolStr::from("total")),
                value: HirExpr::ColumnRef {
                    binding: smol_str::SmolStr::from("Purchase"),
                    column: smol_str::SmolStr::from("reference"),
                },
            },
        );
        (cx.expr.first_error.is_some(), cx.expr.sink.into_vec())
    }

    let (db, file) = db_with(SRC);
    let (refused, raised) = refuse(&db, file);
    assert!(refused, "Text does not satisfy Float");

    let blame: Vec<&Diagnostic> = raised.iter().filter(|d| !bound_nothing(d)).collect();
    assert_eq!(blame.len(), 1, "one refusal, got {blame:#?}");
    let d = blame[0];

    assert_eq!(
        d.message(),
        "`total` expects Float, and this is Text",
        "the message names the slot that refused the value"
    );
    let texts: Vec<&str> = d.labels.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        texts,
        ["`Purchase.reference` is Text"],
        "exactly one label, and it reads the value back with its type"
    );
    assert_eq!(
        d.labels[0].span, d.span,
        "the label underlines the value the diagnostic points at"
    );
    // What must not happen: a `Span` reaching an author through `{:?}`. Checked over the message AND
    // the labels because either could carry one.
    for text in std::iter::once(d.message().as_str()).chain(texts) {
        assert!(
            !text.contains("Span {"),
            "a debug-printed span reached the author: {text:?}"
        );
    }
}

/// A refused value points at the SHAPE DOCUMENT as well as at the program.
///
/// The two halves of one sentence — `` `total` expects Float, and this is
/// String `` on the program's line, and where `Float` was required on the
/// document's. `PropertyConstraint::span` is what lets the second half be
/// pointed at rather than travel as prose.
///
/// The document is named by the PROGRAM's spelling, which is what a renderer
/// resolves against `CheckOutcome::documents` and what a reader is looking at.
/// A registry key would be an absolute path resolved against this machine.
#[test]
fn a_refused_value_points_into_the_shape_document_too() {
    const SRC: &str = "\
type { Order } := io.shex(\"shape.shex\")
Order(id: Text) := \"https://shop.example/order/{id}\"
Purchase := io.csv(\"orders.csv\")
Orders : Order(Purchase.id) from Purchase
    total = Purchase.reference
";
    fn refuse(db: &dyn fossil_base::Db, file: SourceFile) -> (bool, Vec<Diagnostic>) {
        let Some(m) = def_map(db, file).mappings(db).first().copied() else {
            return (false, Vec::new());
        };
        let mut cx = build_checker(
            db,
            m,
            Some(row_record(db, &[("reference", Primitive::Text)])),
            Some(ResolvedShape {
                constraints: vec![crate::shapes::ShapeConstraint {
                    name: smol_str::SmolStr::from("total"),
                    predicate: smol_str::SmolStr::from("https://shop.example/voc#total"),
                    value_ty: Some(Ty::new(db, TyKind::Primitive(Primitive::Float))),
                    term: None,
                    occurs: Occurs::ONE,
                    // What the decoder found — see `fossil_shapes::shex::spans`.
                    span: Some(fossil_graph_schema::Span::new(60, 70)),
                    languages: Vec::new(),
                    annotations: Vec::new(),
                }],
                rejections: Vec::new(),
                document: smol_str::SmolStr::from("shape.shex"),
                file: None,
                span: None,
            }),
        );
        cx.check_property(
            ExprId(0),
            &HirProperty {
                key: PropertyKey::Name(smol_str::SmolStr::from("total")),
                value: HirExpr::ColumnRef {
                    binding: smol_str::SmolStr::from("Purchase"),
                    column: smol_str::SmolStr::from("reference"),
                },
            },
        );
        (cx.expr.first_error.is_some(), cx.expr.sink.into_vec())
    }

    // The document is REGISTERED, and it has to be: `target_type_name`
    // resolves the header's shape IRI back to the name a `type { … }` line
    // bound, and with no document there is no IRI and the label would read
    // «`Type` declares», which is the documented fallback and not the sentence
    // under test.
    const DOCUMENT: &str =
        "shape https://shop.example/voc#Order\nprop https://shop.example/voc#total float 1 1\n";
    let (db, file) = fossil_base::test_support::db_with_document(SRC, "shape.shex", DOCUMENT);
    let (refused, raised) = refuse(&db, file);
    assert!(refused, "Text does not satisfy Float");
    let d = raised
        .iter()
        .find(|d| d.message().contains("expects Float"))
        .expect("the value is refused");

    let in_document: Vec<&fossil_base::SpanLabel> =
        d.labels.iter().filter(|l| l.document.is_some()).collect();
    assert_eq!(
        in_document.len(),
        1,
        "one label in the document, got {:#?}",
        d.labels
    );
    let label = in_document[0];
    assert_eq!(label.document.as_deref(), Some("shape.shex"));
    assert_eq!(label.span, fossil_graph_schema::Span::new(60, 70));
    assert_eq!(label.text, "`Order` declares `total` as Float");
    // A document has no mappings, so there is no other frame its offsets could
    // be in — and a label rebased by a mapping's start would land nowhere.
    assert_eq!(label.frame, fossil_base::SpanFrame::FileAbsolute);
    // And the program's own label is still there, still in the program.
    assert!(
        d.labels.iter().any(|l| l.document.is_none()),
        "the half that was already right did not move: {:#?}",
        d.labels
    );
}

/// A value of the wrong type gets told what to DO about it, both ways.
///
/// `errors/type/property-mismatch` reads them as
/// *«`Purchase.amount` fits a Float. If `reference` really holds the number,
/// `parse.float(Purchase.reference)` converts it.»*
///
/// The two halves are independent and both are here because they fail
/// independently — the column search reads the row the checker is holding, and
/// the conversion search reads the stdlib catalogue.
///
/// **The row NAMED after the type wins** when two answer the same conversion.
/// Under that, alphabetical — because
/// `FunctionRegistry::iter` walks a `HashMap` and its order is the process's
/// hash seed, so an unsorted pick would put a different function in a committed
/// artefact on different runs.
#[test]
fn a_wrong_type_is_told_the_column_that_fits_and_the_call_that_converts() {
    const SRC: &str = "\
type { Order } := io.shex(\"shape.shex\")
Order(id: Text) := \"https://shop.example/order/{id}\"
Purchase := io.csv(\"orders.csv\")
Orders : Order(Purchase.id) from Purchase
    total = Purchase.reference
";
    fn refuse(db: &dyn fossil_base::Db, file: SourceFile) -> (bool, Vec<Diagnostic>) {
        let Some(m) = def_map(db, file).mappings(db).first().copied() else {
            return (false, Vec::new());
        };
        let mut cx = build_checker(
            db,
            m,
            // `amount` is the column that FITS, `reference` the one written.
            Some(row_record(
                db,
                &[("reference", Primitive::Text), ("amount", Primitive::Float)],
            )),
            Some(ResolvedShape {
                constraints: vec![crate::shapes::ShapeConstraint {
                    name: smol_str::SmolStr::from("total"),
                    predicate: smol_str::SmolStr::from("https://shop.example/voc#total"),
                    value_ty: Some(Ty::new(db, TyKind::Primitive(Primitive::Float))),
                    term: None,
                    occurs: Occurs::ONE,
                    span: None,
                    languages: Vec::new(),
                    annotations: Vec::new(),
                }],
                rejections: Vec::new(),
                document: smol_str::SmolStr::from("shape.shex"),
                file: None,
                span: None,
            }),
        );
        cx.check_property(
            ExprId(0),
            &HirProperty {
                key: PropertyKey::Name(smol_str::SmolStr::from("total")),
                value: HirExpr::ColumnRef {
                    binding: smol_str::SmolStr::from("Purchase"),
                    column: smol_str::SmolStr::from("reference"),
                },
            },
        );
        (cx.expr.first_error.is_some(), cx.expr.sink.into_vec())
    }

    let (db, file) = db_with(SRC);
    let (refused, raised) = refuse(&db, file);
    assert!(refused, "Text does not satisfy Float");
    let help = raised
        .iter()
        .find(|d| d.message().contains("expects Float"))
        .and_then(|d| d.help.clone())
        .expect("the refusal carries a repair");

    assert_eq!(
        help,
        "`Purchase.amount` fits a Float. If `reference` really holds the value, \
         `parse.float(Purchase.reference)` converts it."
    );
}

/// And it says nothing when there is nothing to say.
///
/// A `help:` that fires on every mismatch is noise, and the two searches can
/// both come up empty: a row with no column of the wanted type, and a pair of
/// types the catalogue bridges with no single-argument function. `Bool` from a
/// `Date` is both.
#[test]
fn a_wrong_type_with_no_repair_says_nothing() {
    fn refuse(db: &dyn fossil_base::Db, file: SourceFile) -> (bool, Vec<Diagnostic>) {
        let Some(m) = def_map(db, file).mappings(db).first().copied() else {
            return (false, Vec::new());
        };
        let mut cx = build_checker(
            db,
            m,
            Some(row_record(db, &[("name", Primitive::Date)])),
            Some(ResolvedShape {
                constraints: vec![crate::shapes::ShapeConstraint {
                    name: smol_str::SmolStr::from("name"),
                    predicate: smol_str::SmolStr::from("https://example.org/name"),
                    value_ty: Some(Ty::new(db, TyKind::Primitive(Primitive::Bool))),
                    term: None,
                    occurs: Occurs::ONE,
                    span: None,
                    languages: Vec::new(),
                    annotations: Vec::new(),
                }],
                rejections: Vec::new(),
                document: smol_str::SmolStr::from("personas.shex"),
                file: None,
                span: None,
            }),
        );
        cx.check_property(
            ExprId(0),
            &HirProperty {
                key: PropertyKey::Name(smol_str::SmolStr::from("name")),
                value: HirExpr::ColumnRef {
                    binding: smol_str::SmolStr::from("users"),
                    column: smol_str::SmolStr::from("name"),
                },
            },
        );
        (cx.expr.first_error.is_some(), cx.expr.sink.into_vec())
    }

    let (db, file) = db_with(HELLO);
    let (refused, raised) = refuse(&db, file);
    assert!(refused, "Date does not satisfy Bool");
    let d = raised
        .into_iter()
        .find(|d| d.message().contains("expects Bool"))
        .expect("the value is refused");
    assert_eq!(d.help, None, "no repair means no `help:`, not an empty one");
}

// ── The five ways a named document fails to produce a shape ────────────────

/// None of them may be a silent `None` — the same answer as "this program
/// names no document".
///
/// # Where the message is
///
/// A header names a bare name, so the document is read where the NAME is bound
/// (`type { Person as T } := io.shex(…)`, `def_map`'s binding by local name)
/// and every one of these failures lands there first; by the time a mapping
/// asks for its target shape there is no shape IRI left to fail with, and
/// `resolve_target_shape` answers `None`. `crate::shapes`'s
/// `a_document_that_cannot_answer_leaves_the_mapping_with_no_shape_clause`
/// pins that.
///
/// The guarantee here — a named document that cannot answer says WHICH WAY it
/// failed, and says it in the lowering's diagnostics — so the expected
/// substrings are `unbound_shape_problem`'s, which name the document and the
/// reason. A bare name that binds nothing is a name nobody declared, which is
/// a different sentence and the last case below.
///
/// # The name row, spelled out to the last word
///
/// A name the document does not declare is the last cause, and its message is
/// held whole — the list included — because a substring that stops before the
/// list is blind to the list being wrong — a message can print «there is no
/// 3th shape» and pass every keyword assertion.
#[test]
fn a_named_document_that_cannot_answer_says_which_way_it_failed() {
    use fossil_base::test_support::{PERSON_DOCUMENT, db_with_document};

    fn program(document: &str, binds: &str, shape: &str) -> String {
        format!(
            "type {{ {binds} }} := io.shex(\"{document}\")\n\
             {shape}(id: Text) := \"http://example.org/u/{{id}}\"\n\
             users := io.csv(\"x.csv\")\n\
             User : {shape}(users.id) from users\n    \
             name = users.name\n"
        )
    }

    // Each row: (the program, what is registered, its text, the substring the
    // message must carry).
    let cases: &[(String, &str, &str, &str)] = &[
        (
            program("missing.shex", "Person as T", "T"),
            "person.shex",
            PERSON_DOCUMENT,
            "the document `missing.shex` is not registered",
        ),
        (
            program("person.unknown", "Person as T", "T"),
            "person.unknown",
            PERSON_DOCUMENT,
            "`io.shex` does not read `person.unknown`",
        ),
        (
            program("broken.shex", "Person as T", "T"),
            "broken.shex",
            "!malformed expected a shape line\n",
            "expected a shape line",
        ),
        (
            program("person.shex", "Person as T", "Persn"),
            "person.shex",
            PERSON_DOCUMENT,
            "`Persn` is not a shape this program declares",
        ),
        (
            // `PERSON_DOCUMENT` declares `Person` and nothing else, so `Third`
            // — the name the header uses — names no shape of it.
            program("person.shex", "Person as T, Third", "Third"),
            "person.shex",
            PERSON_DOCUMENT,
            "`Third` is not a shape `person.shex` declares — it declares `Person`",
        ),
    ];

    for (src, path, text, expected) in cases {
        let (db, file) = db_with_document(src, path, text);
        let m = *def_map(&db, file)
            .mappings(&db)
            .first()
            .expect("one mapping");
        let _ = typecheck_mapping(&db, m);
        let diags = crate::lower::lower_to_hir(&db, file).diagnostics(&db);
        assert!(
            diags.iter().any(|d| d.message().contains(expected)),
            "expected a diagnostic containing {expected:?}, got {diags:#?}"
        );
    }
}

// ── Value-disjunction rejection diagnostic (SC#4) ──────────────────────────

/// The shape whose body is a disjunction the compiler does not support. The
/// decoder rejected it and named the branches; nothing here knows which schema
/// language it was written in, which is the point.
fn disjunction_rejection() -> Rejection {
    Rejection::Disjunction {
        shape_iri: "http://example.org/Person".to_string(),
        disjuncts: vec![
            vec!["http://example.org/email".to_string()],
            vec!["http://example.org/phone".to_string()],
        ],
    }
}

#[test]
fn a_disjunction_rejection_attaches_to_the_consuming_mapping() {
    let (db, file) = db_with(HELLO);
    let shape = ResolvedShape {
        constraints: Vec::new(),
        rejections: vec![disjunction_rejection()],
        document: smol_str::SmolStr::from("personas.shex"),
        file: None,
        span: None,
    };
    let mut cx = build_checker(&db, first_mapping(&db, file), None, Some(shape));
    cx.surface_shape_lowering_errors();
    let diags = cx.expr.sink.as_slice();
    let with_suggestion: Vec<_> = diags
        .iter()
        .filter(|d| d.suggestion_source.is_some())
        .collect();
    assert_eq!(
        with_suggestion.len(),
        1,
        "exactly one disjunction diagnostic carrying a structured \
         suggestion_source, got {} diagnostics: {diags:#?}",
        with_suggestion.len()
    );
    // Assert directly on the TYPED field — NOT the Markdown message.
    let suggestion = with_suggestion[0]
        .suggestion_source
        .as_deref()
        .expect("suggestion_source set");
    // HELLO is `User : Person from users` — the mapping is `User`, the
    // source binding is `users`, and telling them apart is the whole assertion.
    // Production passed the MAPPING name as the `from` clause, so it emitted
    // `User1 : … from User`: a `from` pointing at the mapping being split. This
    // test could not see it — it asserted `contains("from User")`, which the
    // wrong string satisfies and the right one (`from users`) does not, because
    // the capital is the only difference. The corpus could not see it either:
    // it calls `render_split_suggestion` directly and passed `"users"` by hand.
    assert!(
        suggestion.contains("User1 : ") && suggestion.contains("email = "),
        "split suggestion must be Fossil source naming the branch predicates, \
         got {suggestion:?}"
    );
    assert!(
        suggestion.contains("from users"),
        "the `from` clause is the SOURCE BINDING the mapping reads, \
         got {suggestion:?}"
    );
    assert!(
        !suggestion.contains("from User\n"),
        "a `from` naming the mapping itself is the bug this pins; \
         got {suggestion:?}"
    );
    assert!(
        with_suggestion[0].message().contains("disjunction"),
        "message must name the situation, got {:?}",
        with_suggestion[0].message()
    );
}

/// The split suggestion reads the branch predicates, which is all it takes out
/// of a document's disjunction.
///
/// The shape is a BARE NAME and the subject is an interpolated string, because
/// the arguments are what the caller has: `surface_shape_lowering_errors`
/// passes the mapping's own header and subject through verbatim.
///
/// The `from` clause is the binding a body's references are qualified
/// against, so `email` reads `users.email`: a leading `.` would be refused by
/// the parser, and the emitted mapping would come back short a property —
/// **the compiler emitting source it cannot read back**, which
/// `tests/diagnostic_corpus.rs::the_generated_split_suggestion_compiles` is
/// there to catch.
// The `{users.id}` here is LITERAL Fossil source — the subject template the
// suggestion carries through — not a Rust format string.
#[allow(clippy::literal_string_with_formatting_args)]
#[test]
fn the_split_suggestion_is_one_mapping_per_branch() {
    let rendered = crate::check::render_split_suggestion(
        "Contact",
        "Contact",
        "users",
        "users.id",
        &[
            vec!["http://example.org/email".to_string()],
            vec!["http://example.org/phone".to_string()],
        ],
    );
    assert_eq!(
        rendered,
        "Contact1 : Contact(users.id) from users\n    \
         email = users.email\n\n\
         Contact2 : Contact(users.id) from users\n    \
         phone = users.phone\n\n"
    );
}

/// A branch the decoder could not name is a comment, not an empty mapping body
/// the user has to notice is empty.
#[test]
fn a_branch_with_no_named_predicate_says_so() {
    let rendered = crate::check::render_split_suggestion("C", "C", "users", "\"t\"", &[Vec::new()]);
    assert!(rendered.contains("// TODO"), "got {rendered:?}");
}

// ── Query-level inversions + contract ──────────────────────────────────────

#[test]
fn typecheck_mapping_returns_error_guaranteed_on_any_diagnostic() {
    // A mapping whose source has a row but references a missing column would
    // error. We use a direct Checker to force the error path and
    // assert the ErrorGuaranteed-implies-diagnostic contract.
    let (db, file) = db_with(HELLO);
    let row = users_row(&db);
    let mut cx = build_checker(&db, first_mapping(&db, file), Some(row), None);
    let prop = HirProperty {
        key: PropertyKey::Name(smol_str::SmolStr::from("x")),
        value: HirExpr::FieldRef(smol_str::SmolStr::from("nonexistent")),
    };
    cx.check_property(ExprId(0), &prop);
    assert!(
        cx.expr.first_error.is_some(),
        "missing column must record an error"
    );
    let diags = cx.expr.sink.as_slice();
    assert!(!diags.is_empty(), "ErrorGuaranteed implies ≥1 Diagnostic");
}

#[test]
fn expr_types_is_thin_accessor_over_typecheck_mapping() {
    let (db, file) = db_with(HELLO);
    let m = first_mapping(&db, file);
    let via_accessor = expr_types(&db, m);
    let via_typeck = typecheck_mapping(&db, m)
        .checked(&db)
        .expect("hello type-checks ok")
        .expr_types(&db);
    assert_eq!(
        via_accessor.entries(&db),
        via_typeck.entries(&db),
        "expr_types must project typecheck_mapping's expr_types verbatim"
    );
}

#[test]
fn typecheck_mapping_is_memoised() {
    let (db, file) = db_with(HELLO);
    let m = first_mapping(&db, file);
    let a = typecheck_mapping(&db, m);
    let b = typecheck_mapping(&db, m);
    assert_eq!(a, b);
}

// ── Row fixtures ──────────────────────────────────────────────────────────

/// Build a `Record` row `Ty` with the given `(name, primitive)` fields.
fn row_record<'db>(db: &'db dyn fossil_base::Db, fields: &[(&str, Primitive)]) -> Ty<'db> {
    let rec = crate::ty::Record::new(
        db,
        fields
            .iter()
            .map(|(n, p)| crate::ty::RecordField {
                name: smol_str::SmolStr::from(*n),
                ty: Ty::new(db, TyKind::Primitive(*p)),
                optional: false,
            })
            .collect::<Vec<_>>(),
    );
    Ty::new(db, TyKind::Record(rec))
}

// ── Calls and comparisons against the catalog and the row ──────────────────

/// The mistake a mapping actually makes: comparing a text column with a number.
/// With a source row present, the checker has both types and refuses it.
#[test]
fn comparing_a_string_column_with_an_integer_is_an_error() {
    let (db, file) = db_with(HELLO);
    let row = users_row(&db);
    let mut cx = build_checker(&db, first_mapping(&db, file), Some(row), None);
    let e = crate::lower::HirExpr::BinOp {
        op: crate::lower::BinOp::Ge,
        lhs: Box::new(crate::lower::HirExpr::FieldRef("name".into())),
        rhs: Box::new(crate::lower::HirExpr::IntLit(18)),
    };
    let ty = cx.expr.synth(ExprId(0), &e).expect("synth returns a type");
    let rendered = render_ty_kind(&db, ty.kind(&db));
    assert!(
        rendered.starts_with("Error"),
        "a Text/Int comparison must taint, got {rendered}"
    );
    let diags = cx.expr.sink.as_slice();
    assert!(
        diags.iter().any(|d| d.message().contains("cannot compare")),
        "the diagnostic must say what it could not compare, got: {:?}",
        diags
            .iter()
            .map(fossil_base::Diagnostic::message)
            .collect::<Vec<_>>(),
    );
}

/// The same shape, well typed: an integer column against an integer literal.
#[test]
fn comparing_an_integer_column_with_an_integer_is_bool() {
    let (db, file) = db_with(HELLO);
    let row = users_row(&db);
    let mut cx = build_checker(&db, first_mapping(&db, file), Some(row), None);
    let e = crate::lower::HirExpr::BinOp {
        op: crate::lower::BinOp::Ge,
        lhs: Box::new(crate::lower::HirExpr::FieldRef("age".into())),
        rhs: Box::new(crate::lower::HirExpr::IntLit(18)),
    };
    let ty = cx.expr.synth(ExprId(0), &e).expect("synth returns a type");
    let rendered = render_ty_kind(&db, ty.kind(&db));
    assert_eq!(rendered, "Bool");
}

/// A call's argument is checked against the declared parameter type, and the
/// result type is the signature's — not the argument's.
#[test]
fn a_call_takes_its_return_type_and_checks_its_argument() {
    let (db, file) = db_with(HELLO);
    let row = users_row(&db);
    let mut cx = build_checker(&db, first_mapping(&db, file), Some(row), None);
    // `str.trim(String) -> String` applied to the String column: ok.
    let ok = crate::lower::HirExpr::Call {
        func: "str.trim".into(),
        args: vec![crate::lower::HirExpr::FieldRef("name".into())],
    };
    let ok_ty = cx.expr.synth(ExprId(0), &ok).expect("synth");
    // The same function applied to the Integer column: refused.
    let bad = crate::lower::HirExpr::Call {
        func: "str.trim".into(),
        args: vec![crate::lower::HirExpr::FieldRef("age".into())],
    };
    let bad_ty = cx.expr.synth(ExprId(0), &bad).expect("synth");
    let ok = render_ty_kind(&db, ok_ty.kind(&db));
    let bad = render_ty_kind(&db, bad_ty.kind(&db));
    assert_eq!(ok, "Text", "the return type is the signature's");
    assert!(bad.starts_with("Error"), "Int is not a Text, got {bad}");
    let diags = cx.expr.sink.as_slice();
    // Argument 0 of a `Receiver::Scalar` row IS the receiver — `str.trim(x)`
    // and `x.trim()` are one row, and both put the value there — so the message
    // is about what the value IS, not about a position. This asserted
    // "argument 1 of `str.trim`", which is the OTHER branch of `synth_call`:
    // the one that fires for an argument the author actually wrote as one.
    assert!(
        diags
            .iter()
            .any(|d| d.message().contains("`trim` is a member of Text")
                && d.message().contains("this is Int")),
        "the diagnostic must name the member and both types, got: {:?}",
        diags
            .iter()
            .map(fossil_base::Diagnostic::message)
            .collect::<Vec<_>>(),
    );
}

/// Two branches of different types is the error, not a widening. A column whose
/// type depends on the row is a column no shape can check.
#[test]
fn a_conditional_with_mismatched_branches_is_an_error() {
    let (db, file) = db_with(HELLO);
    let row = users_row(&db);
    let mut cx = build_checker(&db, first_mapping(&db, file), Some(row), None);
    let e = crate::lower::HirExpr::Ternary {
        cond: Box::new(crate::lower::HirExpr::BinOp {
            op: crate::lower::BinOp::Ge,
            lhs: Box::new(crate::lower::HirExpr::FieldRef("age".into())),
            rhs: Box::new(crate::lower::HirExpr::IntLit(18)),
        }),
        then: Box::new(crate::lower::HirExpr::StringLit("adult".into())),
        otherwise: Box::new(crate::lower::HirExpr::IntLit(0)),
    };
    let ty = cx.expr.synth(ExprId(0), &e).expect("synth returns a type");
    let rendered = render_ty_kind(&db, ty.kind(&db));
    assert!(
        rendered.starts_with("Error"),
        "Text and Int branches must not unify"
    );
    let diags = cx.expr.sink.as_slice();
    assert!(
        diags.iter().any(|d| d.message().contains("different types")
            && d.help
                .as_deref()
                .is_some_and(|h| h.contains("does not coerce"))),
        "the diagnostic must say both what differs and that fossil will not coerce, got: {:?}",
        diags
            .iter()
            .map(fossil_base::Diagnostic::message)
            .collect::<Vec<_>>(),
    );
}

/// A non-Bool condition is refused before the branches are even considered.
#[test]
fn a_conditional_whose_condition_is_not_bool_is_an_error() {
    let (db, file) = db_with(HELLO);
    let row = users_row(&db);
    let mut cx = build_checker(&db, first_mapping(&db, file), Some(row), None);
    let e = crate::lower::HirExpr::Ternary {
        cond: Box::new(crate::lower::HirExpr::FieldRef("name".into())),
        then: Box::new(crate::lower::HirExpr::StringLit("a".into())),
        otherwise: Box::new(crate::lower::HirExpr::StringLit("b".into())),
    };
    let ty = cx.expr.synth(ExprId(0), &e).expect("synth returns a type");
    let rendered = render_ty_kind(&db, ty.kind(&db));
    assert!(rendered.starts_with("Error"));
    let diags = cx.expr.sink.as_slice();
    assert!(
        diags
            .iter()
            .any(|d| d.message().contains("condition of `? :` must be Bool")),
        "got: {:?}",
        diags
            .iter()
            .map(fossil_base::Diagnostic::message)
            .collect::<Vec<_>>(),
    );
}

/// An IRI slot's expectation is the branches', not the condition's: the
/// `"CLERK"` compared in the condition is a string, and the condition a Bool,
/// even where the ternary itself denotes a Uri.
#[test]
fn a_conditional_in_an_iri_slot_types_its_condition_as_bool() {
    let (db, file) = db_with(HELLO);
    let row = users_row(&db);
    let mut cx = build_checker(&db, first_mapping(&db, file), Some(row), None);
    cx.expr.expected = Some(Ty::new(&db, TyKind::Primitive(Primitive::Iri)));
    let e = crate::lower::HirExpr::Ternary {
        cond: Box::new(crate::lower::HirExpr::BinOp {
            op: crate::lower::BinOp::Eq,
            lhs: Box::new(crate::lower::HirExpr::FieldRef("name".into())),
            rhs: Box::new(crate::lower::HirExpr::StringLit("CLERK".into())),
        }),
        then: Box::new(crate::lower::HirExpr::StringLit(
            "https://example.org/roles/office".into(),
        )),
        otherwise: Box::new(crate::lower::HirExpr::StringLit(
            "https://example.org/roles/other".into(),
        )),
    };
    let ty = cx.expr.synth(ExprId(0), &e).expect("synth returns a type");
    assert_eq!(render_ty_kind(&db, ty.kind(&db)), "Iri");
    assert!(
        cx.expr.sink.as_slice().is_empty(),
        "got: {:?}",
        cx.expr
            .sink
            .as_slice()
            .iter()
            .map(fossil_base::Diagnostic::message)
            .collect::<Vec<_>>(),
    );
}

// ── The reference type ─────────────────────────────────────────────────────

/// Two shapes and an edge between them, so the checker has something to be
/// wrong about.
///
/// `Order` declares `buyer @Person`, and both shapes mint an identity, which is
/// what an edge needs: a target whose `@subject` says how many holes to fill.
const TWO_SHAPES: &str = "\
shape https://example.org/Person
prop https://example.org/email string 1 1
shape https://example.org/Order
prop https://example.org/total float 1 1
prop https://example.org/buyer @https://example.org/Person 1 1
";

fn two_shape_program(edge_rhs: &str) -> String {
    format!(
        "type {{ Person, Order }} := io.shex(\"two.shex\")\n\
         Person(email: Text) := \"https://example.org/p/{{email}}\"\n\
         Order(email: Text) := \"https://example.org/o/{{email}}\"\n\
         U := io.csv(\"u.csv\")\n\
         P : Person(U.email) from U\n    \
         email    = U.email\n\
         O : Order(U.email) from U\n    \
         total    = 1.5\n    \
         buyer    = {edge_rhs}\n"
    )
}

/// Every diagnostic the check of each mapping says, and what the queries it
/// reads said — see [`read_by_check`].
fn diagnostics_of(src: &str) -> Vec<String> {
    use fossil_base::test_support::db_with_document;
    let (db, file) = db_with_document(src, "two.shex", TWO_SHAPES);
    def_map(&db, file)
        .mappings(&db)
        .clone()
        .into_iter()
        .flat_map(|m| {
            read_by_check(&db, m)
                .iter()
                .map(Diagnostic::message)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The check the language exists to make.
///
/// `ex:buyer @ex:Person` says where the edge lands. Were every reference ONE
/// type, `buyer = Order(…)` — an edge to the wrong shape — would type-check
/// clean against `crates/fossil-sql/tests/programs/shop`.
///
/// Both halves are asserted, because a rule that refuses everything would pass
/// the first: the right edge is accepted and the wrong one is refused, naming
/// both shapes.
#[test]
fn an_edge_is_typed_by_the_shape_it_reaches() {
    let right = diagnostics_of(&two_shape_program("Person(U.email)"));
    assert!(
        right.is_empty(),
        "the edge the shape declares must type: {right:#?}"
    );

    let wrong = diagnostics_of(&two_shape_program("Order(U.email)"));
    assert!(
        wrong
            .iter()
            .any(|m| m.contains("Person") && m.contains("Order")),
        "an edge to the wrong shape must be refused, naming both: {wrong:#?}"
    );
}

/// A reference is a set, because `@<A> OR @<B>` is legal, and the subtyping is
/// set inclusion: a member type satisfies the union, as in `GraphQL`.
///
/// Asserted on the types directly. The surface has no spelling for a
/// disjunction-valued predicate that a program can write today — the decoder
/// rejects `OR` bodies — so a program-level version of this test would be
/// asserting on the rejection instead of on the rule.
#[test]
fn a_reference_to_one_shape_satisfies_a_slot_that_accepts_two() {
    use crate::ty::Ty;
    let (db, _) = db_with("");
    let a = SmolStr::new_static("https://example.org/A");
    let b = SmolStr::new_static("https://example.org/B");

    let one = Ty::reference(&db, [a.clone()]);
    let two = Ty::reference(&db, [a.clone(), b.clone()]);
    let other = Ty::reference(&db, [b.clone()]);

    assert!(crate::check::subtypes(&db, one, two), "A <: A|B");
    assert!(crate::check::subtypes(&db, other, two), "B <: A|B");
    assert!(!crate::check::subtypes(&db, two, one), "A|B is not <: A");
    assert!(!crate::check::subtypes(&db, one, other), "A is not <: B");

    // The set is the type: the order a document wrote it in is not part of it.
    assert_eq!(two, Ty::reference(&db, [b, a]), "canonicalised");
}

/// A string written where the shape wants an IRI IS that IRI, as an
/// interpolation under `@subject` is the identity: `kind =
/// "https://example.org/kind/{U.code}"` mints one per row, which is RML's
/// `rr:template` with `rr:termType rr:IRI`.
///
/// Both halves, because a rule that accepts everything would pass the first:
/// the interpolation and the constant are accepted, and a number is still
/// refused.
#[test]
fn a_string_in_an_iris_slot_denotes_the_iri() {
    const KIND: &str = "\
shape https://example.org/Thing
prop https://example.org/kind iri 1 1
";
    fn diagnostics(rhs: &str) -> Vec<String> {
        use fossil_base::test_support::db_with_document;
        let src = format!(
            "type {{ Thing }} := io.shex(\"kind.shex\")\n\
             Thing(code: Text) := \"https://example.org/t/{{code}}\"\n\
             U := io.csv(\"u.csv\")\n\
             T : Thing(U.code) from U\n    \
             kind     = {rhs}\n"
        );
        let (db, file) = db_with_document(&src, "kind.shex", KIND);
        def_map(&db, file)
            .mappings(&db)
            .clone()
            .into_iter()
            .flat_map(|m| {
                read_by_check(&db, m)
                    .iter()
                    .map(Diagnostic::message)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    for iri in [
        "\"https://example.org/kind/{U.code}\"",
        "\"https://example.org/kind/constant\"",
    ] {
        let said = diagnostics(iri);
        assert!(said.is_empty(), "`{iri}` must denote the IRI: {said:#?}");
    }
    let number = diagnostics("1");
    assert!(
        number.iter().any(|m| m.contains("kind")),
        "a number is not an IRI: {number:#?}"
    );
}

// ── The condition of a stage ───────────────────────────────────────────────

/// A stage's condition is TYPED, not walked for the column NAMES it mentions.
///
/// `Row.celsius > "abc"` in a `where` and `parse.float(Row.celsius)` in a body
/// are the same mismatch on the same column, and both are refused.
///
/// Both halves, because a rule that refuses everything would pass the first:
/// the well-typed comparison is accepted, the ill-typed one is refused, and the
/// unknown COLUMN is still refused — `synth` of a `ColumnRef` answers that
/// question too.
#[test]
fn a_stage_condition_is_typed_and_not_only_resolved() {
    use fossil_base::test_support::{NativeSystem, register_inferred};
    use fossil_graph_schema::Primitive;
    use std::sync::Arc;

    fn diagnostics(condition: &str) -> Vec<String> {
        let system: Arc<dyn fossil_base::System> = Arc::new(NativeSystem::decoding());
        let mut db = FossilDb::new(system);
        register_inferred(
            &mut db,
            "r.csv",
            &[("celsius", Primitive::Float), ("station", Primitive::Text)],
        );
        let src = format!("Row := io.csv(\"r.csv\")\nValid := Row.where({condition})\n");
        let file = SourceFile::new(&db, src, "stage.fossil".to_string());
        scope_diagnostics(&db, file, "Valid")
            .iter()
            .map(Diagnostic::message)
            .collect()
    }

    let ok = diagnostics("Row.celsius > 10.0");
    assert!(ok.is_empty(), "a well-typed condition must pass: {ok:#?}");

    let mistyped = diagnostics("Row.celsius > \"abc\"");
    assert!(
        mistyped
            .iter()
            .any(|m| m.contains("Float") && m.contains("Text")),
        "comparing a Float with a Text must be refused, naming both: {mistyped:#?}"
    );

    let unknown = diagnostics("Row.nosuch > 10.0");
    assert!(
        unknown.iter().any(|m| m.contains("nosuch")),
        "an unknown column is still refused: {unknown:#?}"
    );

    // A condition that is not a condition. The catalogue is what says so:
    // `seq.where` is `(Rows, Predicate) -> Rows`.
    let not_a_condition = diagnostics("Row.station");
    assert!(
        not_a_condition
            .iter()
            .any(|m| m.contains("the condition of `where`") && m.contains("must be Bool")),
        "a `where` over a Text is not a filter: {not_a_condition:#?}"
    );
}

/// **A `Bool` over columns that exist is not yet a join**, and that is the half
/// the clause above could not reach.
///
/// `on = Left.k == "x"` types: it is a `Bool`, and `Left.k` is a column of the
/// left side. It never mentions the right side, so what it describes is every
/// row of one relation paired with every row of the other and then filtered —
/// the product of two corpora. `on = true` is the same program with less
/// writing, and `Both.join(Third, on = Left.k == Right.k)` is the same program
/// with two REAL bindings, both of them on the left.
///
/// Every case below fails at check time, which is where the span is.
///
/// Seven cases, and the accepted ones are half the point: a rule that refused
/// everything would pass every assertion that only looks for a refusal.
#[test]
fn a_join_condition_relates_the_two_sides_and_not_only_its_own() {
    use fossil_base::test_support::{NativeSystem, register_inferred};
    use fossil_graph_schema::Primitive;
    use std::sync::Arc;

    /// Every fixture below names the pipeline under test `Out`.
    fn diagnostics(program: &str) -> Vec<String> {
        let system: Arc<dyn fossil_base::System> = Arc::new(NativeSystem::decoding());
        let mut db = FossilDb::new(system);
        for (file, key) in [("l.csv", "id"), ("r.csv", "rid"), ("t.csv", "tid")] {
            register_inferred(
                &mut db,
                file,
                &[
                    (key, Primitive::Int),
                    ("k", Primitive::Text),
                    // A SECOND string column per side, so a same-side equality
                    // is well-typed and reaches this rule rather than being
                    // refused one line earlier for comparing a String with an
                    // Integer.
                    ("j", Primitive::Text),
                ],
            );
        }
        let file = SourceFile::new(&db, program.to_string(), "join.fossil".to_string());
        scope_diagnostics(&db, file, "Out")
            .iter()
            .map(Diagnostic::message)
            .collect()
    }

    const SOURCES: &str = "Left := io.csv(\"l.csv\")\n\
                           Right := io.csv(\"r.csv\")\n\
                           Third := io.csv(\"t.csv\")\n";

    let condition =
        |on: &str| diagnostics(&format!("{SOURCES}Out := Left.join(Right, on = {on})\n"));

    // Accepted: one column of each side, and a compound key is a conjunction of
    // those. The two columns need not share a name.
    for on in [
        "Left.k == Right.k",
        "Left.id == Right.rid",
        "Left.k == Right.k and Left.id == Right.rid",
    ] {
        let d = condition(on);
        assert!(d.is_empty(), "`on = {on}` is a join: {d:#?}");
    }

    // Refused, and each for its own reason.
    let filter_on_one_side = condition("Left.k == Left.j");
    assert!(
        filter_on_one_side
            .iter()
            .any(|m| m.contains("both are columns of the left side")),
        "a condition that never names the right side is a filter over the \
         product: {filter_on_one_side:#?}"
    );

    let literal = condition("Left.k == \"x\"");
    assert!(
        literal
            .iter()
            .any(|m| m.contains("is not a column reference")),
        "a constant is not a key: {literal:#?}"
    );

    let constant = condition("true");
    assert!(
        constant
            .iter()
            .any(|m| m.contains("relates its two sides by equality")),
        "`on = true` is not an equality: {constant:#?}"
    );

    let theta = condition("Left.id > Right.rid");
    assert!(
        theta
            .iter()
            .any(|m| m.contains("relates its two sides by equality")),
        "a theta join has no key to plan against: {theta:#?}"
    );

    let disjunction = condition("Left.k == Right.k or Left.id == Right.rid");
    assert!(
        disjunction
            .iter()
            .any(|m| m.contains("relates its two sides by equality")),
        "a disjunction is one leaf, and it is not an `==`: {disjunction:#?}"
    );

    let computed = condition("str.trim(Left.k) == Right.k");
    assert!(
        computed
            .iter()
            .any(|m| m.contains("is not a column reference")),
        "a computed key is not a column of either side: {computed:#?}"
    );

    // **The third binding, which is the case no layer could see.** `Left` and
    // `Right` are both real, both in scope, and both on the LEFT — so `Third`
    // joins to everything. Only the checker can say, in the author's names,
    // which binding went unmentioned.
    let third = diagnostics(&format!(
        "{SOURCES}Both := Left.join(Right, on = Left.k == Right.k)\n\
         Out := Both.join(Third, on = Left.k == Right.k)\n"
    ));
    assert!(
        third
            .iter()
            .any(|m| m.contains("both are columns of the left side")),
        "a condition that names neither `Third` nor a column of it is not a \
         join with `Third`: {third:#?}"
    );

    // And the chained join that IS one still passes, or the rule above would be
    // "a join may not follow a join".
    //
    // The engine plans this one too: a side is a SET of names
    // (`fossil_mir::JoinSide::relations`), so `Right` qualifies a column of
    // the left input, and `crates/fossil-sql/tests/programs/chained-join` is the program that
    // executes it.
    let chained = diagnostics(&format!(
        "{SOURCES}Both := Left.join(Right, on = Left.k == Right.k)\n\
         Out := Both.join(Third, on = Right.k == Third.k)\n"
    ));
    assert!(
        chained.is_empty(),
        "a binding of the left side may key a second join: {chained:#?}"
    );

    // A self-join whose alias goes unmentioned is the same mistake wearing the
    // one piece of apparatus that exists to tell two sides apart.
    let unaliased = diagnostics(
        "Node := io.csv(\"l.csv\")\n\
         Out := Node.join(Node as Other, on = Node.k == Node.j)\n",
    );
    assert!(
        unaliased
            .iter()
            .any(|m| m.contains("both are columns of the left side")),
        "`Other` is what the alias exists for: {unaliased:#?}"
    );

    // The schemaless program, which is where this bites hardest: no descriptor,
    // so `typecheck_stage` has nothing to type and never runs — and the shape of
    // the condition is still answerable, because it is a question about
    // bindings and operators.
    let schemaless = diagnostics(
        "A := io.csv(\"nowhere.csv\")\n\
         B := io.csv(\"elsewhere.csv\")\n\
         Out := A.join(B, on = A.k == A.j)\n",
    );
    assert!(
        schemaless
            .iter()
            .any(|m| m.contains("both are columns of the left side")),
        "a join with no schema on either side still has a shape: {schemaless:#?}"
    );
}

// ── `none` ─────────────────────────────────────────────────────────────────

/// Comparable with everything.
///
/// The rule lives in `synth_binop`'s `Eq`/`Ne` arm and NOT in `subtypes`, and
/// that placement is the whole of it. A bottom type that subtyped everything
/// would make `name = none` check against a slot that demands a value — an
/// optional type by another door.
#[test]
fn none_compares_with_anything() {
    use fossil_base::test_support::{NativeSystem, register_inferred};
    use fossil_graph_schema::Primitive;
    use std::sync::Arc;

    fn stage_diagnostics(condition: &str) -> Vec<String> {
        let system: Arc<dyn fossil_base::System> = Arc::new(NativeSystem::decoding());
        let mut db = FossilDb::new(system);
        register_inferred(
            &mut db,
            "r.csv",
            &[("when", Primitive::Date), ("n", Primitive::Float)],
        );
        let src = format!("Row := io.csv(\"r.csv\")\nValid := Row.where({condition})\n");
        let file = SourceFile::new(&db, src, "none.fossil".to_string());
        scope_diagnostics(&db, file, "Valid")
            .iter()
            .map(Diagnostic::message)
            .collect()
    }

    // Against a Date and against a Float — the two a `!= ""` comparison
    // cannot reach, being a test for STRINGS only.
    for condition in [
        "Row.when == none",
        "Row.when != none",
        "Row.n != none",
        "none == Row.n",
    ] {
        let d = stage_diagnostics(condition);
        assert!(d.is_empty(), "`{condition}` must type: {d:#?}");
    }

    // And it is still a comparison: two things that do not compare, do not.
    let mistyped = stage_diagnostics("Row.when == Row.n");
    assert!(
        !mistyped.is_empty(),
        "`none` must not make every comparison legal"
    );
}

/// The messages checking `name = {value}` reports, against a `name` whose
/// cardinality is `{min} 1`.
fn none_diagnostics(value: &str, min: u32) -> Vec<String> {
    let src = format!(
        "type {{ Person as T }} := io.shex(\"person.shex\")\nT(id: Text) := \"http://example.org/u/{{id}}\"\nusers := io.csv(\"x.csv\")\nUser : T(users.id) from users\n    name = {value}\n"
    );
    // A shape that NARROWS, so there is a slot with a cardinality to hold
    // `none` against: `PERSON_DOCUMENT` declares its predicate `-`.
    let (db, file) = fossil_base::test_support::db_with_document(
        &src,
        "person.shex",
        &format!("shape http://example.org/Person\nprop http://example.org/name string {min} 1\n"),
    );
    let m = *def_map(&db, file)
        .mappings(&db)
        .first()
        .expect("one mapping");
    read_by_check(&db, m)
        .iter()
        .map(Diagnostic::message)
        .collect()
}

/// The assignment side: `none` writes no value, so a slot that demands one
/// refuses it, bare or as a branch, and names it.
#[test]
fn none_into_a_required_slot_is_refused() {
    for value in [
        "none",
        "users.id == \"1\" ? \"one\" : none",
        "users.id == \"1\" ? none : \"other\"",
    ] {
        let diags = none_diagnostics(value, 1);
        assert!(
            diags.iter().any(|d| d.contains("None")),
            "`name = {value}` into a required slot must be refused, naming `None`: {diags:#?}"
        );
    }
}

/// And a slot that allows zero takes it: R2RML's `CASE` with no `ELSE`
/// (`R2RMLTC0014d`) is `cond ? value : none`.
#[test]
fn none_into_an_optional_slot_checks() {
    for value in [
        "none",
        "users.id == \"1\" ? \"one\" : none",
        "users.id == \"1\" ? none : \"other\"",
    ] {
        let diags = none_diagnostics(value, 0);
        assert!(
            diags.is_empty(),
            "`name = {value}` into an optional slot must check: {diags:#?}"
        );
    }
    // The other branch is still typed against the slot.
    let diags = none_diagnostics("users.id == \"1\" ? 1 : none", 0);
    assert!(
        !diags.is_empty(),
        "an Int branch into a string slot is still refused"
    );
}

// ── Pipeline cycles ───────────────────────────────────────────────────────

/// The codes resolving `name`'s scope reports, over `src`.
fn pipeline_codes(src: &str, name: &str) -> Vec<&'static str> {
    let (db, file) = db_with(src);
    scope_diagnostics(&db, file, name)
        .iter()
        .map(|d| d.problem.code())
        .collect()
}

/// Two pipelines that name each other are a cycle, found by the walk itself.
#[test]
fn two_pipelines_that_name_each_other_are_a_cycle() {
    let codes = pipeline_codes(
        "Active := Recent.where(Recent.active)\nRecent := Active.where(Active.year >= 2020)\n",
        "Active",
    );
    assert_eq!(codes, ["pipeline/cycle"]);
}

/// A chain of forty distinct pipelines is no cycle: a depth limit would report
/// it as one.
#[test]
fn a_long_chain_of_distinct_pipelines_is_not_a_cycle() {
    let src: String = std::iter::once("P0 := io.csv(\"x.csv\")\n".to_string())
        .chain((1..=40).map(|i| format!("P{i} := P{}.where(P{}.active)\n", i - 1, i - 1)))
        .collect();
    assert_eq!(pipeline_codes(&src, "P40"), Vec::<&str>::new());
}
