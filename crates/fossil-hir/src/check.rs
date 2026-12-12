//! Bidirectional type checker — `synth` + `compatible`.
//!
//! The architectural keystone: [`typecheck_mapping`] is the ONLY Salsa-tracked
//! entry per mapping. `synth` / `check_property` / `lookup_field` /
//! `compatible` are plain-Rust helpers called from inside it — this preserves
//! the `MAX_PER_MAPPING_FAN_OUT = 1` invariant (LOAD-BEARING).
//!
//! [`crate::provenance::expr_types`] is a thin accessor over
//! [`typecheck_mapping`]'s output, and not the other way round:
//! `typecheck_mapping` is the source of truth for per-expression types;
//! `expr_types` is the projection.
//!
//! # Forward propagation
//!
//! When the host has registered a descriptor for the mapping's source URI, or
//! the source names a shape document,
//! [`crate::infer::resolve_source_scope`] builds the scope whose
//! [`flat`](crate::ty::Rows::flat) is a `Record` type for the source
//! row; `.field` accesses resolve against it, with did-you-mean on a miss. A
//! source that has neither has no row, and `.field` synthesises nothing — see
//! [`crate::infer`]'s module docs for the priority order.
//!
//! # Backward checking
//!
//! When a target shape is resolved (see [`crate::shapes`]), `check_property`
//! matches each property's predicate against the shape's constraint table and
//! runs [`compatible`] against the type it declares; a predicate the shape
//! REQUIRES and the body never wrote is the other direction, and
//! [`Checker::check_required_properties`] is where the declared cardinality is
//! read; a value that may be `none` in a slot that demands one is the third
//! (`may_be_none`). The shape is a decoded document, not a schema language: nothing here
//! names one.
//!
//! # No silent coercion
//!
//! Every type mismatch emits a [`Diagnostic`] via [`Diagnostics::raise`] AND
//! produces an [`ErrorGuaranteed`]. `typecheck_mapping`'s output is poisoned
//! when the body has even one type error.

use fossil_base::{Diagnostic, Diagnostics, ErrorGuaranteed, SourceFile, SpanFrame};
use fossil_graph_schema::{Problem, Severity, Span, local_name};
use smol_str::SmolStr;

use crate::body::{ExprId, body};
use crate::def_map::{MappingLoc, def_map};
use crate::didyoumean::did_you_mean;
use crate::display::{op_text, un_op_text};
use crate::infer::resolve_source_scope;
use crate::lower::{
    BinOp, HirExpr, HirProperty, InterpolationPart, PropertyKey, UnOp, lower_to_hir,
};
use crate::provenance::{ExprTypeEntry, ExprTypes, Provenance, ProvenanceKind};
use crate::shapes::{NameCollision, Predicate, ResolvedShape, resolve_target_shape};
use crate::spans::{Spans, mapping_header_span, spans};
use crate::ty::display::render_ty_kind;
use fossil_graph_schema::{Occurs, Primitive, Rejection};

use crate::ty::{Rows, Ty, TyKind};

/// Per-mapping type-check output. The source of truth for per-expression types
/// — `expr_types` reads it, not the reverse.
#[salsa::tracked(debug)]
pub struct TypeckOutput<'db> {
    #[returns(copy)]
    pub expr_types: ExprTypes<'db>,
    #[returns(copy)]
    pub source_row: Option<Ty<'db>>,
    /// The target shape's predicates by the short name a body writes —
    /// `name` for `http://xmlns.com/foaf/0.1/name` — with the RDF term the
    /// document declares, in the order of the shape's properties.
    ///
    /// **This is how `fossil-mir` gets its IRI.** A bare key carries none, and
    /// the document is the only thing that knows. MIR already reads
    /// `typecheck_mapping` for the source row, so the IRI arrives through a
    /// seam that exists — no descriptor, and no schema language in
    /// `fossil-mir`. The term rides along for `describe`, which writes it into
    /// the mapping.
    #[returns(ref)]
    pub predicates: Vec<Predicate>,
    /// What the check found, the refusals among them.
    #[returns(ref)]
    pub diagnostics: Vec<Diagnostic>,
    /// The taint of the first refusal in [`Self::diagnostics`], if the check
    /// refused. The fields above are then incomplete, and [`Self::checked`] is
    /// how a reader declines them.
    #[returns(copy)]
    pub poisoned: Option<ErrorGuaranteed>,
}

impl<'db> TypeckOutput<'db> {
    /// This output when the check passed, or the taint when it refused.
    ///
    /// # Errors
    ///
    /// The [`ErrorGuaranteed`] of the first refusal; its diagnostic is already
    /// in [`Self::diagnostics`], so a caller propagates it and reports nothing.
    pub fn checked(self, db: &'db dyn fossil_base::Db) -> Result<Self, ErrorGuaranteed> {
        self.poisoned(db).map_or(Ok(self), Err)
    }
}

/// The ONE Salsa-tracked checker entry per mapping.
///
/// Reads `body` + `spans` + the source row + the target shape,
/// runs the plain-Rust bidirectional checker, and returns a [`TypeckOutput`]
/// carrying what it found. A body with any type error still returns one, with
/// [`TypeckOutput::poisoned`] set.
#[salsa::tracked(returns(copy))]
#[allow(clippy::elidable_lifetime_names)] // explicit 'db documents the locked query surface
pub fn typecheck_mapping<'db>(
    db: &'db dyn fossil_base::Db,
    mapping: MappingLoc<'db>,
) -> TypeckOutput<'db> {
    let hir_body = body(db, mapping);
    let spans_table = spans(db, mapping);
    // A source pipeline whose row algebra does not add up taints the mapping and
    // stops here. Checking the body against a row that could not be
    // built would report a second, invented error for every property that reads a
    // column the join was supposed to bring.
    let mut sink = Diagnostics::new();
    let source_scope = match resolve_source_scope(db, &mut sink, mapping) {
        Ok(scope) => scope,
        Err(eg) => {
            return TypeckOutput::new(
                db,
                ExprTypes::new(db, Vec::new()),
                None,
                Vec::new(),
                sink.into_vec(),
                Some(eg),
            );
        }
    };
    let source_row = source_scope.as_ref().and_then(|s| s.flat(db));
    // `resolve_target_shape` reads the document the PROGRAM names, as a Salsa
    // input, so editing that document re-runs this query.
    //
    // The per-mapping fan-out stays small: the two queries it reads
    // (`file_at`'s registry read and `shape_document`) are keyed by the
    // DOCUMENT, not by the mapping, so ten mappings checking against one
    // document share one decode. `tests/invalidation_regression.rs` carries the
    // full accounting.
    let resolved_shape = resolve_target_shape(db, mapping);

    // The short-name table, and the collisions that make some names unwritable.
    // Built once per mapping: the body resolves every key against it, and a
    // collision is reported here rather than once per property that trips on it.
    let (predicates, collisions) = resolved_shape
        .as_ref()
        .map_or_else(|| (Vec::new(), Vec::new()), ResolvedShape::short_names);
    let mut cx = Checker {
        expr: Expr {
            db,
            file: mapping.file(db),
            flat: source_row,
            rows: source_scope,
            // A body addresses its columns by the BINDING that introduced them,
            // and `from` names the relation; the two coincide only when the
            // relation is a binding that reads a file. This is provenance, so
            // it is the `from` name.
            relation: source_binding_name(db, mapping),
            spans: SpanSource::Table(spans_table),
            entries: Vec::new(),
            sink,
            first_error: None,
            expected: None,
        },
        mapping,
        resolved_shape,
        predicates: predicates.clone(),
    };

    // Surface what the decoder rejected before checking the body — they are
    // informational + suggestive (they do not error the mapping out).
    cx.surface_shape_lowering_errors();
    cx.surface_name_collisions(&collisions);

    // Check each property's RHS.
    let properties = hir_body.properties(db);
    for (i, prop) in properties.iter().enumerate() {
        let expr_id = ExprId(u32::try_from(i).unwrap_or(u32::MAX));
        cx.check_property(expr_id, prop);
    }
    cx.check_required_properties(properties);

    let expr_types = ExprTypes::new(db, cx.expr.entries);
    TypeckOutput::new(
        db,
        expr_types,
        source_row,
        predicates,
        cx.expr.sink.into_vec(),
        cx.expr.first_error,
    )
}

/// Render the "split into N mappings" suggestion for a value disjunction:
/// one mapping per branch, named `{base}{n}`, with one property line per
/// predicate the branch constrains.
///
/// [`Rejection::Disjunction`] carries the branch predicates — the only thing
/// the rendering reads out of a document's `OneOf` node — so the suggestion is
/// written where it is emitted, over strings.
///
/// # Why the renderer is HERE and not in the decoder
///
/// Because three of its four arguments do not exist in a shape document. The
/// bound shape NAME, the `from` binding and the header's arguments are all read
/// off the consuming mapping's CST, and a decoder has never seen the program — it has
/// seen `ShEx`. Only the branch predicates come from the document, and those
/// cross as plain strings in [`Rejection::Disjunction`], which is why the
/// checker reads no type of [`fossil_shapes::shex`] at all.
///
/// «Re-emitting syntax stays with the decoder, because it is the decoder that
/// knows the syntax» is the wrong argument here: the decoder knows the `ShEx`
/// syntax, not Fossil's, and the suggestion is Fossil.
///
/// A predicate renders as the BARE NAME a body writes — the last segment of
/// its IRI; an absolute IRI is not a property key, so `<absolute-iri>` would
/// emit Fossil that does not parse. The suggestion is generated code and it has
/// to compile, which `the_generated_split_suggestion_compiles` is there to
/// prove. The parameters are in EMISSION order — name, shape, source, arguments —
/// and that is not cosmetic: in any other order a call site can swap the shape
/// and the `from` clause and still compile, still parse, and still pass a test
/// that only counts mappings.
///
/// # Every argument is SOURCE TEXT
///
/// The header names a bound shape NAME — the word a `type { … } := io.shex(…)`
/// binding introduced — and never an IRI; the arguments are the header's own,
/// so every branch keeps the mapping's identity; a property's value is a
/// QUALIFIED reference. Any one of
/// them in another spelling makes the emitted mapping unparseable or silently
/// short a property. `render_split_suggestion`
/// cannot check any of them — it is a formatter over strings — so what enforces
/// it is that its one production call site,
/// `Checker::surface_shape_lowering_errors`, reads all four out of the mapping
/// it is splitting rather than inventing them.
#[must_use]
pub fn render_split_suggestion(
    base_mapping_name: &str,
    base_shape_name: &str,
    base_from_clause: &str,
    base_arguments: &str,
    disjuncts: &[Vec<String>],
) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    for (i, branch) in disjuncts.iter().enumerate() {
        let idx = i + 1;
        // `write!` into a `String` is infallible.
        let _ = writeln!(
            out,
            "{base_mapping_name}{idx} : {base_shape_name}({base_arguments}) from {base_from_clause}",
        );
        if branch.is_empty() {
            // A branch whose predicates the decoder could not name — a nested
            // disjunction, or a reference it did not resolve. The mapping is
            // still the right shape; the user has to fill the body in.
            out.push_str("    // TODO: this branch names no predicate — split it by hand\n");
        }
        for predicate in branch {
            // The name a body writes: the predicate's last segment.
            let short = local_name(predicate);
            // `{base_from_clause}.{short}`: a reference is qualified, and the
            // row it qualifies against is the binding the `from` clause names.
            // A leading-dot `.{short}` is refused by the parser, so the emitted
            // mapping would come back short a property — the compiler emitting
            // source it cannot read back.
            let _ = writeln!(out, "    {short} = {base_from_clause}.{short}");
        }
        out.push('\n');
    }
    out
}

/// Plain-Rust bidirectional checker state. NOT `#[salsa::tracked]` — lives only
/// for the duration of one [`typecheck_mapping`] call.
// `missing_debug_implementations`: `Checker` holds `&dyn fossil_base::Db`
// (the Salsa database trait object is not `Debug`) plus interned handles; a
// derived `Debug` is impossible and a hand-rolled one would add noise without
// value (the struct is a short-lived checker scratchpad, never logged).
#[allow(missing_debug_implementations)]
pub struct Checker<'db> {
    /// Everything an expression needs. A body is an expression checker plus a
    /// target shape — see [`Expr`].
    pub(crate) expr: Expr<'db>,
    pub(crate) mapping: MappingLoc<'db>,
    pub(crate) resolved_shape: Option<ResolvedShape<'db>>,
    /// The target shape's predicates by short name — what a bare property key
    /// resolves against.
    pub(crate) predicates: Vec<Predicate>,
}

impl Checker<'_> {
    fn header_span(&self) -> Span {
        mapping_header_span(self.expr.db, self.mapping)
    }

    /// The IRI of the shape this mapping targets — what its identity is a
    /// reference to.
    fn mapping_shape_iri(&self) -> Option<SmolStr> {
        shape_iri_of(self.expr.db, self.mapping)
    }

    /// Check one property: synth its RHS and, if the shape declares the
    /// predicate its key names, check against that constraint.
    ///
    /// The key is a bare name, so there is a resolution step in front of the
    /// check: `name` means the predicate of this shape whose IRI ends in
    /// `name`, and a name no predicate ends in is an error with a did-you-mean
    /// over the ones that do. That is not a lookup failure to swallow: the shape
    /// document is mandatory, so a key it does not declare is a property that
    /// would be written into a graph nothing describes.
    pub fn check_property(&mut self, expr_id: ExprId, prop: &HirProperty) {
        // The identity is not a shape predicate: a `.shex` describes the
        // predicates of a node, and in RDF the subject IS the node. A key the
        // shape does not declare, and a mapping with no resolved shape at all,
        // both yield no expectation — each has already said so, or says so in
        // `resolve_predicate` below.
        //
        // This resolution happens BEFORE the synth, and that ordering is the
        // whole of the bidirectionality: an interpolation's type depends on
        // what is expected of it, so the expectation cannot be looked up after
        // the fact: looked up after, an interpolated IRI in value position
        // would be `String`, unsatisfiable against every predicate whose range
        // is a shape.
        // `Subject` and the unguarded `Name(_)` both answer `None` and cannot be
        // merged: the guarded `Name(name) if self.resolved_shape.is_some()` arm
        // sits between them, and match arms are tried in order. One combined arm
        // would have to go first, and it would shadow the guard.
        #[allow(clippy::match_same_arms)]
        let expectation = match &prop.key {
            PropertyKey::Subject => None,
            PropertyKey::Name(name) if self.resolved_shape.is_some() => {
                self.resolve_predicate(expr_id, name).and_then(|pred| {
                    let shape = self.resolved_shape.as_ref()?;
                    let constraint = shape.constraint_for(pred.as_str())?;
                    // `value_ty` is passed through as an `Option`: defaulted
                    // to `Iri`, a predicate the document declined to narrow
                    // would demand the narrowest type in the lattice and
                    // reject every string in the corpus.
                    // The blamed name is the one the BODY wrote, not the
                    // predicate IRI `resolve_predicate` returned: the message
                    // reads back the line the author is looking at, and the key
                    // is not the IRI.
                    Some((
                        constraint.value_ty,
                        name.clone(),
                        shape.label_at(constraint.span, self.expr.file),
                        constraint.occurs,
                    ))
                })
            }
            PropertyKey::Name(_) => None,
        };

        // Always synth the RHS so its type is recorded in `entries` (provenance
        // / hover consume this even when there is no backward constraint).
        let db = self.expr.db;
        // `@subject` mints the identity of the node THIS mapping produces, so
        // what it is expected to be is a reference to this mapping's own shape.
        // Everywhere else the expectation comes off the resolved predicate.
        self.expr.expected = if matches!(prop.key, PropertyKey::Subject) {
            // An identity is ALWAYS a reference — to the shape this mapping
            // targets, or, when the program named a document that bound
            // nothing, to the empty set. That is the same answer `synth_edge`
            // gives an unresolvable target: something already said why, and a
            // reference to no shape satisfies every slot rather than blaming
            // the identity a second time.
            Some(Ty::reference(db, self.mapping_shape_iri()))
        } else {
            expectation.as_ref().and_then(|(ty, _, _, _)| *ty)
        };
        let actual = self.expr.synth(expr_id, &prop.value);
        self.expr.expected = None;
        if let PropertyKey::Name(name) = &prop.key {
            self.check_constant_language(expr_id, name, &prop.value);
        }

        // `none` writes no value, so it goes only where zero values are
        // allowed: not into the identity, which every node has, and not into a
        // slot whose cardinality demands one or more (`Min`). A value that is
        // `none` in some row is the literal, or anything reading a column
        // with an empty cell (`may_be_none`). A key with no slot, and a slot
        // allowing zero, take it and write nothing for the rows it covers. The
        // literal is refused here, since it has no type to compare; a value
        // that is `none` only in some rows is compared first, and a wrong type
        // is the error that names the line.
        let demands = may_be_none(&self.expr, &prop.value)
            .then(|| match (&prop.key, expectation.as_ref()) {
                (PropertyKey::Subject, _) => Some("@subject".to_string()),
                (PropertyKey::Name(name), Some((_, _, _, occurs)))
                    if occurs.demands_one_or_more() =>
                {
                    Some(name.to_string())
                }
                _ => None,
            })
            .flatten();
        let literal = actual.is_some_and(|ty| matches!(ty.kind(db), TyKind::None));
        if literal {
            if let Some(property) = demands {
                self.refuse_none(expr_id, property, &prop.value);
            }
            return;
        }

        // A `Seq` is several values, and a slot the shape does not narrow takes
        // any ONE value: `nickname . ?` and `str.split(…)` would otherwise reach
        // the triples as a list in a scalar position, which says nothing about
        // the line that wrote it. A narrowed slot needs no rule of its own:
        // `subtypes` already refuses `Seq<String>` against `String`.
        if let (Some(actual), Some((None, property, _, occurs))) = (actual, expectation.as_ref())
            && occurs.is_single_valued()
            && matches!(actual.kind(db), TyKind::Seq(_))
        {
            let span = self.expr.span_of(expr_id);
            let d = Diagnostic::new(
                Severity::Error,
                Problem::PropertyMismatch {
                    property: property.to_string(),
                    expected: "one value".to_string(),
                    actual: render_ty_kind(db, actual.kind(db)),
                },
                span,
            );
            let _ = self.expr.raise(d);
            return;
        }

        if let (Some(actual), Some((expected, property, declared_at, _))) = (actual, expectation) {
            // `constraint.occurs` is not read here. A required predicate the
            // body never wrote is `check_required_properties`'s, and a value
            // that may be `none` in a required one is refused below, once its
            // type fits. The upper bound is not the checker's: what gives a
            // subject a second value is a join repeating it, and that is the
            // dependencies' (`fossil_mir::requirements`).
            let type_name = self.target_type_name();
            let fits = compatible(
                &mut self.expr,
                actual,
                expected,
                expr_id,
                &prop.value,
                &property,
                declared_at.map(|(span, document)| Declared {
                    span,
                    document,
                    shape: type_name,
                }),
            );
            if fits.is_err() {
                return;
            }
        }
        if let Some(property) = demands {
            self.refuse_none(expr_id, property, &prop.value);
        }
    }

    /// `Min`, or a total identity, refused: `value` may be `none` and the slot
    /// takes one value in every row. The help names what makes it `none`.
    fn refuse_none(&mut self, expr_id: ExprId, property: String, value: &HirExpr) {
        let help = if matches!(value, HirExpr::NoneLit) {
            "`none` writes no value, so it goes only into an `Option<T>` or `Seq<T>` slot"
                .to_string()
        } else {
            "a column read here has empty cells, or a branch is `none`, so the value is \
             `none` in some row; keep the rows where it is not with `.where(… != none)`, \
             or make the slot optional in the shape"
                .to_string()
        };
        let d = Diagnostic::new(
            Severity::Error,
            Problem::PropertyMismatch {
                property,
                expected: "a value".to_string(),
                actual: "None".to_string(),
            },
            self.expr.span_of(expr_id),
        )
        .with_help(help);
        let _ = self.expr.raise(d);
    }

    /// A constant tag — `Row.x @ "en"` — outside the languages the shape
    /// admits (`sh:languageIn`, a `ShEx` language set) is refused here; a tag
    /// read from a column is the writer's to check.
    fn check_constant_language(&mut self, expr_id: ExprId, name: &SmolStr, value: &HirExpr) {
        let HirExpr::Tagged { tag, .. } = value else {
            return;
        };
        let HirExpr::StringLit(tag) = tag.as_ref() else {
            return;
        };
        let Some(languages) = self.resolved_shape.as_ref().and_then(|shape| {
            shape
                .constraints
                .iter()
                .find(|c| c.name == *name)
                .map(|c| c.languages.clone())
        }) else {
            return;
        };
        if !fossil_graph_schema::language_matches(tag, &languages) {
            let _ = self.expr.error_at(
                expr_id,
                Problem::LanguageNotAllowed {
                    property: name.to_string(),
                    tag: tag.to_string(),
                    languages,
                },
            );
        }
    }

    /// The predicate IRI a bare key names, or a diagnostic saying it names none.
    fn resolve_predicate(&mut self, expr_id: ExprId, name: &SmolStr) -> Option<SmolStr> {
        if let Some(Predicate { iri, .. }) = self.predicates.iter().find(|p| p.name == *name) {
            return Some(iri.clone());
        }
        let candidates: Vec<&str> = self.predicates.iter().map(|p| p.name.as_str()).collect();
        let suggestion = did_you_mean(name.as_str(), candidates.iter().copied());
        let mut d = Diagnostic::new(
            Severity::Error,
            Problem::UnknownProperty {
                property: name.to_string(),
                declared: candidates.iter().map(ToString::to_string).collect(),
            },
            self.expr.span_of(expr_id),
        );
        if let Some(s) = suggestion {
            d = d.with_help(format!("did you mean `{s}`?"));
        }
        let eg = self.expr.sink.raise(d);
        self.expr.record_error(eg);
        None
    }

    /// Two predicates of the shape with the same short name make BOTH of them
    /// unwritable, and that is reported once per mapping rather than once per
    /// property that trips on it.
    fn surface_name_collisions(&mut self, collisions: &[NameCollision]) {
        let db = self.expr.db;
        let header_span = self.header_span();
        // The repair is in the document, the one place a type is written: a
        // program names a predicate by its last segment and by nothing else.
        let type_name = self.target_type_name();
        // The BINDING, not the mapping header: the collision is a fact about
        // the shape this program brought in, and the reader chose it on that
        // line. The header span is
        // the fallback for a mapping whose type name bound nothing, which has
        // already been told so.
        let bound_at = def_map(db, self.expr.file).lookup_type_span(db, type_name.as_str());
        let program = self.expr.file;
        let declared_at = |iri: &SmolStr| {
            let shape = self.resolved_shape.as_ref()?;
            shape.label_at(shape.constraint_for(iri.as_str())?.span, program)
        };
        for c in collisions {
            let NameCollision {
                name,
                first,
                second,
            } = c;
            let mut d = Diagnostic::new(
                Severity::Error,
                Problem::NameCollision {
                    shape: type_name.to_string(),
                    name: name.to_string(),
                    first: first.to_string(),
                    second: second.to_string(),
                },
                bound_at.unwrap_or(header_span),
            );
            if bound_at.is_some() {
                d = d.file_absolute();
            }
            d = d.with_label(
                bound_at.unwrap_or(header_span),
                format!("{type_name} is bound here"),
                if bound_at.is_some() {
                    SpanFrame::FileAbsolute
                } else {
                    SpanFrame::MappingRelative
                },
            );
            // **The two IRIs go on the lines that declare them, not in the
            // message.** They tell the reader which two predicates collided,
            // and a full IRI in the middle of a sentence is the thing a caret
            // exists to replace.
            for iri in [first, second] {
                if let Some((span, doc)) = declared_at(iri) {
                    d = d.with_document_label(span, iri.to_string(), doc);
                }
            }
            d = d.with_help(format!(
                "a short name is the last segment of the predicate IRI, and fossil never picks \
                 between two. The shape document is where `{type_name}` is written: give \
                 `{second}` a shape of its own there, or drop one of the two"
            ));
            let eg = self.expr.sink.raise(d);
            self.expr.record_error(eg);
        }
    }

    /// Every predicate the shape requires and the body never wrote.
    ///
    /// The other direction of the backward check: `check_property` walks what
    /// the body HAS, so a body that simply omits a required predicate would
    /// pass every check there. A shape that says
    /// `shop:email xsd:string ;` — cardinality exactly one — is a promise the
    /// graph makes to its readers, and a mapping that does not keep it writes
    /// a node that does not conform to the shape it declares.
    ///
    fn check_required_properties(&mut self, properties: &[HirProperty]) {
        use std::fmt::Write as _;

        let header_span = self.header_span();
        let Some(shape) = self.resolved_shape.as_ref() else {
            return;
        };
        let missing: Vec<(SmolStr, SmolStr)> = shape
            .constraints
            .iter()
            .filter(|c| c.occurs.demands_one_or_more())
            .map(|c| (c.name.clone(), c.predicate.clone()))
            .filter(|(short, _)| {
                !properties
                    .iter()
                    .any(|p| matches!(&p.key, PropertyKey::Name(n) if n == short))
            })
            .collect();
        // The predicates the shape declares and does NOT require — what the
        // author may legitimately leave out, which is the other half of «add
        // this one». Without it the reader has to open the document to find out
        // whether the rest of their omissions are also about to be reported.
        let optional: Vec<SmolStr> = shape
            .constraints
            .iter()
            .filter(|c| !c.occurs.demands_one_or_more())
            .map(|c| c.name.clone())
            .collect();
        let declared_at: Vec<(SmolStr, Option<(Span, SmolStr)>)> = missing
            .iter()
            .map(|(_, iri)| {
                (
                    iri.clone(),
                    shape.label_at(
                        shape.constraint_for(iri.as_str()).and_then(|c| c.span),
                        self.expr.file,
                    ),
                )
            })
            .collect();
        let mapping_name = self.mapping_name();
        let type_name = self.target_type_name();
        for ((short, iri), (_, at)) in missing.iter().zip(declared_at) {
            let mut d = Diagnostic::new(
                Severity::Error,
                Problem::MissingRequiredProperty {
                    mapping: mapping_name.to_string(),
                    property: short.to_string(),
                    shape: type_name.to_string(),
                },
                header_span,
            )
            .with_label(
                header_span,
                format!("this mapping produces {type_name}"),
                SpanFrame::MappingRelative,
            );
            // The IRI is not in the message: it belongs under the line of the
            // document that requires it.
            if let Some((span, doc)) = at {
                d = d.with_document_label(
                    span,
                    format!("required here: {}", render_occurs(shape_occurs(shape, iri))),
                    doc,
                );
            }
            let mut help = format!("add `{short} = ` to the body.");
            if !optional.is_empty() {
                let names: Vec<String> = optional.iter().map(|o| format!("`{o}`")).collect();
                let (list, verb) = (
                    names.join(", "),
                    if names.len() == 1 { "is" } else { "are" },
                );
                let _ = write!(help, " {list} {verb} optional and may stay out.");
            }
            let eg = self.expr.sink.raise(d.with_help(help));
            self.expr.record_error(eg);
        }
    }

    fn surface_shape_lowering_errors(&mut self) {
        let Some(shape) = self.resolved_shape.as_ref() else {
            return;
        };
        let header_span = self.header_span();
        // Clone the data we need so we don't hold a borrow of `self` across the
        // mutable `record_error` calls.
        let rejections = shape.rejections.clone();
        let document = shape.document.to_string();
        let base_name = self.mapping_name();
        let source_name = source_binding_name(self.expr.db, self.mapping);
        // The header names a bound shape NAME, not an IRI: the `Rejection`'s
        // `shape_iri` would emit `Contact1 : http://example.org/Contact from
        // users`, a header the parser refuses outright.
        let shape_name = self.target_type_name();
        // …and the identity is the one this mapping already builds. A split
        // is a rewrite of ONE mapping into N, so every branch keeps that
        // mapping's constructor arguments; a placeholder would be a wrong answer.
        let arguments = self.header_arguments_text();
        for rejection in &rejections {
            match rejection {
                Rejection::Disjunction {
                    shape_iri,
                    disjuncts,
                } => {
                    let suggestion = render_split_suggestion(
                        base_name.as_str(),
                        shape_name.as_str(),
                        // The `from` clause is the SOURCE BINDING, not the
                        // mapping: `base_name` here would emit a `from` that
                        // points at the mapping being split. The two are
                        // adjacent strings, which the parameter order cannot
                        // tell apart, so read it off the mapping.
                        source_name.as_str(),
                        arguments.as_str(),
                        disjuncts,
                    );
                    let n = disjuncts.len();
                    // Structured suggestion carrier — NOT a Markdown
                    // delimiter. Pushed without a taint: informational.
                    self.expr.sink.push(
                        Diagnostic::new(
                            Severity::Error,
                            Problem::UnsupportedDisjunction {
                                shape: shape_iri.clone(),
                                branches: n as u64,
                            },
                            header_span,
                        )
                        .with_suggestion_source(suggestion),
                    );
                }
                Rejection::CyclicRef { path } => {
                    let eg = self.expr.sink.report(
                        header_span,
                        Problem::CyclicReference {
                            path: path.iter().map(ToString::to_string).collect(),
                        },
                    );
                    self.expr.record_error(eg);
                }
                Rejection::UnresolvedRef { label, in_shape } => {
                    let eg = self.expr.sink.report(
                        header_span,
                        Problem::UnresolvedReference {
                            reference: label.clone(),
                            shape: in_shape.clone(),
                        },
                    );
                    self.expr.record_error(eg);
                }
                Rejection::AmbiguousOrder { first, second } => {
                    let eg = self.expr.sink.report(
                        header_span,
                        Problem::AmbiguousOrder {
                            document: document.clone(),
                            first: first.clone(),
                            second: second.clone(),
                        },
                    );
                    self.expr.record_error(eg);
                }
                Rejection::Malformed(m) => {
                    let eg = self.expr.sink.report(
                        header_span,
                        Problem::Unparseable {
                            document: document.clone(),
                            reason: Some(m.clone()),
                        },
                    );
                    self.expr.record_error(eg);
                }
            }
        }
    }

    /// The mapping's name text (for diagnostics + suggestion generation).
    fn mapping_name(&self) -> SmolStr {
        let file = self.mapping.file(self.expr.db);
        lower_to_hir(self.expr.db, file)
            .mapping(self.expr.db, self.mapping.index(self.expr.db))
            .map_or_else(|| SmolStr::from("Mapping"), |m| m.name.clone())
    }

    /// This mapping's constructor arguments, VERBATIM — `Person.id` in
    /// `People : Character(Person.id) from Person` — the source text a
    /// generated rewrite of this mapping has to carry through.
    ///
    /// Read off the CST and not off [`crate::body::HirBody`], because the HIR
    /// is not printable. It reads [`mapping_cst_node`] — the per-mapping
    /// invalidation barrier — and NEVER `parse(db, file)`.
    fn header_arguments_text(&self) -> String {
        use fossil_syntax::SyntaxKind;

        crate::body::mapping_cst_node(self.expr.db, self.mapping)
            .syntax()
            .and_then(|node| {
                node.descendants()
                    .find(|c| c.kind() == SyntaxKind::SHAPE_EXPR)?
                    .children()
                    .find(|c| c.kind() == SyntaxKind::ARG_LIST)
                    .map(|e| e.text().to_string().trim().to_string())
            })
            .unwrap_or_default()
    }

    /// The LOCAL name of the type this mapping targets — `Person`, the word a
    /// `type { Person } := …` binding introduced and the header repeats.
    ///
    /// Not the shape IRI: a message names the type as the program does.
    fn target_type_name(&self) -> SmolStr {
        let db = self.expr.db;
        let file = self.mapping.file(db);
        let Some(iri) = shape_iri_of(db, self.mapping) else {
            return SmolStr::new_static("Type");
        };
        crate::def_map::def_map(db, file)
            .types(db)
            .iter()
            .find(|t| t.shape_iri.as_deref() == Some(iri.as_str()))
            .map_or_else(|| SmolStr::new_static("Type"), |t| t.name.clone())
    }
}

/// The name of the relation a mapping draws `from` — for provenance.
pub(crate) fn source_binding_name<'db>(
    db: &'db dyn fossil_base::Db,
    mapping: MappingLoc<'db>,
) -> SmolStr {
    lower_to_hir(db, mapping.file(db))
        .mapping(db, mapping.index(db))
        .map_or_else(SmolStr::default, |m| m.source_binding.clone())
}

/// The fully-resolved shape IRI a mapping targets, or `None` when its header
/// did not lower.
///
fn shape_iri_of<'db>(db: &'db dyn fossil_base::Db, mapping: MappingLoc<'db>) -> Option<SmolStr> {
    let file = mapping.file(db);
    lower_to_hir(db, file)
        .mapping(db, mapping.index(db))
        .map(|m| m.shape_iri.clone())
        .filter(|iri| !iri.is_empty())
}

/// What a refused language tag's help says.
const LANGUAGE_TAG_HELP: &str = "a language tag is BCP 47: a language, then optional \
     script, region and variants joined by `-` — `en`, `en-US`, `zh-Hant`, `de-CH-1996`";

#[cfg(test)]
#[path = "check_tests.rs"]
mod tests;
/// Compatibility check: is `actual` a subtype of `expected`, AND does
/// `actual`'s cardinality satisfy the constraint?
///
/// The subtype half is `subtypes`, below; the cardinality a shape declares is
/// not read here — see the body.
///
/// `expected` is an `Option` because a shape document may decline to narrow a
/// predicate's value type at all (`ex:name .`), and `None` is that: the
/// cardinality still binds, the type does not. A constraint that constrains
/// nothing must not reject a `String`. See
/// [`crate::shapes::ShapeConstraint::value_ty`].
///
/// Plain-Rust (NOT `#[salsa::tracked]`). It reports into the checker's sink,
/// which [`typecheck_mapping`] returns in its output.
///
/// `property` is the name the BODY wrote for the slot that refused the value,
/// and `source_value` the lowered right-hand side — the message names the slot,
/// the label under the caret reads the expression back and says what it is.
/// A location belongs in a label, not in the message as a debug-printed span;
/// a name is what a message has to carry, because a body writes several
/// properties and the caret alone does not say which constraint spoke.
///
/// `declared_at` is the OTHER file — the line of the shape document that
/// declares the constraint being violated, which makes this a two-span blame.
/// `None` when the document did not say where (`ShExJ`, SHACL, a hand-built
/// table), and then the report has the one span.
pub fn compatible<'db>(
    cx: &mut Expr<'db>,
    actual: Ty<'db>,
    expected: Option<Ty<'db>>,
    source_expr: ExprId,
    source_value: &HirExpr,
    property: &str,
    declared_at: Option<Declared>,
) -> Result<(), ErrorGuaranteed> {
    let db = cx.db();

    // Subtype check (`subtypes`, below). A constraint that narrows nothing is
    // satisfied by anything.
    //
    // No `occurs` is checked here: whether a value may be `none` is a bit on
    // the columns it reads, not on its type, and `check_property` holds it
    // against the slot's minimum after this answers.
    if expected.is_none_or(|e| subtypes(db, actual, e)) {
        return Ok(());
    }

    // Mismatch → blame the slot by name, underline the value.
    let source_span = cx.span_of(source_expr);

    let actual_display = render_ty_kind(db, actual.kind(db));
    // Only reachable with `Some(_)`: a constraint that narrows nothing cannot
    // fail the subtype check.
    let expected_display = expected.map_or_else(
        || "any value".to_string(),
        |e| render_ty_kind(db, e.kind(db)),
    );

    let frame = cx.frame();
    let mut d = Diagnostic::new(
        Severity::Error,
        Problem::PropertyMismatch {
            property: property.to_string(),
            expected: expected_display.clone(),
            actual: actual_display.clone(),
        },
        source_span,
    )
    // The expression said back rather than quoted from the file: `expr_text`
    // renders the HIR, so the label states what the compiler READ. See
    // [`crate::display`].
    .with_label(
        source_span,
        format!(
            "`{}` is {actual_display}",
            crate::display::expr_text(source_value)
        ),
        frame,
    );

    // The half a reader would otherwise have to go and find. It names the shape
    // and the property in the vocabulary the PROGRAM writes — bare names — and
    // not in the document's CURIEs (`shop:Order declares shop:total`): a
    // resolved IRI is all that reaches here, and
    // the bare name is the word the author typed on the line above anyway.
    if let Some(at) = declared_at {
        d = d.with_document_label(
            at.span,
            format!("`{}` declares `{property}` as {expected_display}", at.shape),
            at.document,
        );
    }

    if let Some(help) = expected.and_then(|e| repair_for(cx, actual, e, source_value)) {
        d = d.with_help(help);
    }

    Err(cx.raise(d))
}

/// What to do about a value of the wrong type, when the compiler can see a way.
///
/// Two suggestions, the ones `errors/type/property-mismatch` reads as *«`Purchase.amount`
/// fits a Float. If `reference` really holds the number,
/// `parse.float(Purchase.reference)` converts it.»*
///
/// 1. **A column of the EXPECTED type on the same row.** The commonest cause of
///    this error is reaching for the wrong column of the right row, and the
///    right one is already in the schema the checker is holding.
/// 2. **A stdlib function from the actual type to the expected one.** The
///    catalogue is DATA, so this is a search rather than a table of special
///    cases: a row taking exactly one `actual` and returning `expected`.
///
/// `None` when neither fires, which is when the compiler has nothing to add to
/// what the labels already showed.
///
/// # The candidates are SORTED, and that is not tidiness
///
/// `FunctionRegistry::iter` walks a `HashMap`, so its order is the process's
/// hash seed. An unsorted `first` would put a different function in the message
/// on different runs of the same compiler — and this text is committed as a
/// conformance artefact, so it would be a golden that fails at random.
/// A `HashMap` of shapes once handed back six orders in six parses of one
/// document: the same class of bug.
fn repair_for<'db>(
    cx: &Expr<'db>,
    actual: Ty<'db>,
    expected: Ty<'db>,
    source_value: &HirExpr,
) -> Option<String> {
    let db = cx.db();
    let mut parts: Vec<String> = Vec::new();
    let expected_display = render_ty_kind(db, expected.kind(db));

    // (1) The row the value was read from, and the columns of it that WOULD
    //     satisfy the constraint. Only for a reference: a literal or a call has
    //     no row to look across.
    let (row, binding, written) = match source_value {
        HirExpr::ColumnRef { binding, column } => (
            cx.rows.as_ref().and_then(|r| r.row_of(binding)),
            Some(binding.as_str()),
            Some(column.as_str()),
        ),
        HirExpr::FieldRef(name) => (cx.flat, None, Some(name.as_str())),
        _ => (None, None, None),
    };
    if let (Some(row), Some(written)) = (row, written)
        && let TyKind::Record(rec) = row.kind(db)
    {
        let fits: Vec<String> = rec
            .fields(db)
            .iter()
            .filter(|f| subtypes(db, f.ty, expected) && f.name != written)
            .map(|f| {
                binding.map_or_else(
                    || format!("`{}`", fossil_syntax::name::spell(&f.name)),
                    |b| format!("`{}`", crate::display::column_ref(b, &f.name)),
                )
            })
            .collect();
        // Two named and the rest counted. Naming ten columns is not a
        // suggestion, and naming two of ten silently is a lie about the row.
        if let Some((first, rest)) = fits.split_first() {
            let named = match rest.split_first() {
                None => first.clone(),
                Some((second, [])) => format!("{first} and {second}"),
                Some((second, more)) => format!("{first}, {second} and {} others", more.len()),
            };
            let verb = if fits.len() == 1 { "fits" } else { "fit" };
            parts.push(format!("{named} {verb} a {expected_display}."));
        }
    }

    // (2) A conversion, spelled as the call the author would write.
    let is_ty =
        |tag: Option<crate::stdlib::ScalarTy>, t: Ty<'db>| tag.is_some_and(|s| s.to_ty(db) == t);
    let mut conversions: Vec<&crate::stdlib::RegistryEntry> = crate::stdlib::stdlib()
        .iter()
        .filter(|e| {
            is_ty(e.sig.ret.scalar(), expected)
                && matches!(e.sig.params.as_slice(), [only] if is_ty(only.ty.scalar(), actual))
        })
        .collect();
    // **The one NAMED after the type wins**, then alphabetical: two rows may
    // answer the same conversion, and the tiebreak is what a reader would reach
    // for; the alphabetical order under it keeps the answer the same on every
    // run.
    let wanted = expected_display.to_ascii_lowercase();
    conversions.sort_by(|a, b| (a.member != wanted, &a.name).cmp(&(b.member != wanted, &b.name)));
    if let Some(convert) = conversions.first() {
        let text = crate::display::expr_text(source_value);
        let subject = written.map_or_else(|| format!("`{text}`"), |w| format!("`{w}`"));
        parts.push(format!(
            "If {subject} really holds the value, `{}({text})` converts it.",
            convert.name
        ));
    }

    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The cardinality a shape declares, in the words the `help:` uses.
///
/// `Occurs` is a `(min, max)` pair and every diagnostic that reads it wants a
/// phrase; rendering it at each site is how two of them come to disagree about
/// what `(1, None)` is called.
fn render_occurs(o: Occurs) -> String {
    match (o.min, o.max) {
        (1, Some(1)) => "exactly one".to_string(),
        (0, Some(1)) => "at most one".to_string(),
        (n, None) => format!("{n} or more"),
        (lo, Some(hi)) if lo == hi => format!("exactly {lo}"),
        (lo, Some(hi)) => format!("between {lo} and {hi}"),
    }
}

/// The cardinality `shape` declares for `iri` — [`Occurs::ONE`] when the shape
/// does not declare it, which is the default a document that says nothing means
/// and the only value a MISSING required predicate can have reached this by.
fn shape_occurs(shape: &ResolvedShape<'_>, iri: &SmolStr) -> Occurs {
    shape
        .constraint_for(iri.as_str())
        .map_or(Occurs::ONE, |c| c.occurs)
}

/// Where a shape document declares the constraint a value failed.
///
/// The three fields are the three things a label needs and they come from three
/// places — the range from the decoder ([`crate::shapes::ShapeConstraint::span`]),
/// the document from the binding that brought the shape in
/// ([`crate::shapes::ResolvedShape::document`]), and the shape's name from the
/// mapping header. Bundled because a function taking them loose can be handed
/// them in the wrong order and still compile.
#[derive(Debug, Clone)]
pub struct Declared {
    /// The range in the DOCUMENT, file-absolute in that document's text.
    pub span: Span,
    /// The document, as the program named it.
    pub document: SmolStr,
    /// The shape's name as the PROGRAM bound it — `Order`, not `shop:Order`.
    pub shape: SmolStr,
}

// There is no implicit-closure machinery here: every reference is qualified
// (`User.name`), so a closure has nothing to capture. `grammar.bnf`'s `FieldRef`
// tombstone is where that is normative.
//
// Spelling an operator for a diagnostic is `crate::display`'s, beside the enums,
// because the census needs the same table and two tables agree until one moves.

/// Whether a value of `actual` stands where `expected` is asked: subtyping and
/// numeric promotion — the rules are the arms below, each named where it sits,
/// plus an error-taint escape so one mismatch does not cascade.
/// Direct enum dispatch — NO `Box<dyn>`, NO trait objects.
pub(crate) fn subtypes<'db>(
    db: &'db dyn fossil_base::Db,
    actual: Ty<'db>,
    expected: Ty<'db>,
) -> bool {
    // S-Refl: every type subtypes itself (pointer equality after interning).
    if actual == expected {
        return true;
    }
    // An Error type is compatible with anything (taint already emitted a
    // diagnostic; do not cascade).
    if matches!(actual.kind(db), TyKind::Error(_)) || matches!(expected.kind(db), TyKind::Error(_))
    {
        return true;
    }
    match (actual.kind(db), expected.kind(db)) {
        // S-IntDec: Int <: Decimal. XML Schema 1.1 Part 2 §3.4.13 derives
        // `integer` from `decimal` with `fractionDigits = 0`.
        // S-InstDT: Instant <: DateTime. §3.4.28 derives `dateTimeStamp` from
        // `dateTime` by requiring the zone; a date-time with no zone names no
        // instant, so the converse is refused.
        // P-Float: Int and Decimal promote to Float, XPath 3.1 §B.1's numeric
        // promotion. It is no derivation — a binary64 does not hold every
        // decimal — so it is written apart, and it is the one conversion the
        // checker makes without being asked.
        // S-LangText: Lang <: Text. A tag is a text, and `xsd:language` is
        // derived from `xsd:string` (XML Schema 1.1 Part 2 §3.4.3).
        (TyKind::Primitive(Primitive::Int), TyKind::Primitive(Primitive::Decimal))
        | (TyKind::Primitive(Primitive::Lang), TyKind::Primitive(Primitive::Text))
        | (TyKind::Primitive(Primitive::Instant), TyKind::Primitive(Primitive::DateTime))
        | (
            TyKind::Primitive(Primitive::Int | Primitive::Decimal),
            TyKind::Primitive(Primitive::Float),
        ) => true,
        // S-RefSub: a reference to a narrower SET of shapes satisfies a slot
        // that accepts a wider one. `@<A>` where the shape declares
        // `@<A> OR @<B>` — a member type is assignable to the union, as in
        // `GraphQL`, and `sh:or` reads the same way.
        (TyKind::Ref(a), TyKind::Ref(e)) => a.iter().all(|s| e.contains(s)),
        // S-SeqCov: Seq<τ> <: Seq<τ'> when τ <: τ'.
        (TyKind::Seq(a_inner), TyKind::Seq(e_inner)) => subtypes(db, *a_inner, *e_inner),
        _ => false,
    }
}

/// Where a diagnostic about an expression points, and in which frame.
///
/// A mapping body has one span per expression, mapping-relative, and a host
/// rebases them. A pipeline has ONE span for the whole `name := …` item —
/// [`crate::lower::HirSourcePipe::span`] says why — and it is file-absolute
/// already, because it is read off the `SOURCE_DEF` node.
///
/// The distinction is not cosmetic. A pipeline diagnostic emitted from inside
/// `typecheck_mapping` in the mapping-relative frame would be shifted by
/// [`crate::spans::rebase_to_file`] by the mapping's start offset — so a
/// message about a `where` on line 5 would underline the mapping body on line
/// 9. `SpanFrame` exists for exactly this.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SpanSource<'db> {
    /// Per-expression spans, mapping-relative.
    Table(Spans<'db>),
    /// One span for every expression, already file-absolute.
    At(Span),
}

/// Everything typing an EXPRESSION needs, and nothing a mapping body needs.
///
/// The split closes a class of defect rather than one instance. A
/// mapping-shaped checker — one holding a `MappingLoc` and the per-mapping span
/// table — can type an expression only inside a mapping. A source pipeline's
/// predicate is not inside one, and walked only for the column NAMES it
/// mentions it would pass `Row.celsius > "abc"` clean two lines above a
/// `parse.float(Row.celsius)` refused for the same mismatch.
///
/// What an expression actually needs is the file whose declarations it names,
/// the rows in scope, somewhere to point, and somewhere to put errors. What a
/// BODY adds is the target shape and its predicate table. Those are two
/// different things and they are two structs.
// `missing_debug_implementations`: holds `&dyn fossil_base::Db`, which is not
// `Debug`.
#[allow(missing_debug_implementations)]
pub struct Expr<'db> {
    pub(crate) db: &'db dyn fossil_base::Db,
    /// The file whose bindings and type declarations this expression names —
    /// what `synth_edge` resolves a target against. It is a FILE-level
    /// question: `lookup_type` and `constructors` are both keyed by
    /// file.
    pub(crate) file: SourceFile,
    /// The rows in scope, each under the binding that introduced it.
    pub(crate) rows: Option<Rows<'db>>,
    /// [`Self::rows`] flattened — what a BARE name resolves against. A
    /// qualified reference must not use it: flattening is what loses the
    /// binding.
    pub(crate) flat: Option<Ty<'db>>,
    /// The name of the relation these rows came from, for provenance: a
    /// mapping's `from` binding, or the binding at the head of a pipe.
    pub(crate) relation: SmolStr,
    pub(crate) spans: SpanSource<'db>,
    pub(crate) entries: Vec<ExprTypeEntry<'db>>,
    /// What this checker found. Its owner moves it into the output of the
    /// query it runs inside.
    pub(crate) sink: Diagnostics,
    /// First type error encountered (if any). Every error also pushes a
    /// diagnostic, so any `Some(eg)` here implies >= 1 emitted `Diagnostic`.
    pub(crate) first_error: Option<ErrorGuaranteed>,
    /// The type the slot above this expression expects, if it declares one.
    ///
    /// It exists because a string's type is not a property of the expression:
    /// `"…{u.id}"` is the identity of a node where a node is wanted, an IRI
    /// where an IRI is wanted, and a string anywhere else. That is the rule
    /// read literally, with no IRI-template type and no subtyping rule standing
    /// in for it.
    pub(crate) expected: Option<Ty<'db>>,
}

impl<'db> Expr<'db> {
    /// An expression checker over `rows`, pointing everything at one span.
    ///
    /// The pipeline constructor. `at` is file-absolute, and
    /// [`Self::error`] marks every diagnostic accordingly — see [`SpanSource`].
    pub(crate) fn over_relation(
        db: &'db dyn fossil_base::Db,
        file: SourceFile,
        relation: SmolStr,
        rows: Rows<'db>,
        at: Span,
    ) -> Self {
        Self {
            db,
            file,
            flat: rows.flat(db),
            rows: Some(rows),
            relation,
            spans: SpanSource::At(at),
            entries: Vec::new(),
            sink: Diagnostics::new(),
            first_error: None,
            expected: None,
        }
    }

    /// What a string written where an IRI is expected denotes: the node a
    /// reference names, or an opaque IRI. `None` when the slot wants a value,
    /// and the string is then a string.
    fn denoted(&self) -> Option<Ty<'db>> {
        self.expected.filter(|t| {
            matches!(
                t.kind(self.db),
                TyKind::Ref(_) | TyKind::Primitive(Primitive::Iri)
            )
        })
    }

    const fn db(&self) -> &'db dyn fossil_base::Db {
        self.db
    }

    fn span_of(&self, expr_id: ExprId) -> Span {
        match self.spans {
            SpanSource::Table(t) => t.get(self.db, expr_id).unwrap_or(Span { start: 0, end: 0 }),
            SpanSource::At(span) => span,
        }
    }

    /// What this checker's spans are measured against — see [`SpanSource`].
    ///
    /// A pipeline's span is file-absolute and a body's is mapping-relative, and
    /// a [`SpanLabel`] carries its own frame, so an emitter that attaches one
    /// has to spell out the same answer [`Self::raise`] applies to the
    /// diagnostic. Both read it here rather than each deciding again.
    const fn frame(&self) -> SpanFrame {
        match self.spans {
            SpanSource::At(_) => SpanFrame::FileAbsolute,
            SpanSource::Table(_) => SpanFrame::MappingRelative,
        }
    }

    /// Raise a built [`Diagnostic`], in the frame this checker's spans are in.
    ///
    /// THE emission point, and it is one so that the frame is decided once.
    /// `Diagnostics::report` at each call site defaults to
    /// `SpanFrame::MappingRelative` — correct for a body and silently wrong for
    /// a pipeline, whose span is already file-absolute.
    ///
    /// [`Self::error`] is this over a bare problem. The split is for the
    /// emitters that attach a label or a `help:` — they need the builder, and
    /// routing them around this would put the frame decision back at the call
    /// site, which is the bug the paragraph above records.
    fn raise(&mut self, d: Diagnostic) -> ErrorGuaranteed {
        let d = if matches!(self.frame(), SpanFrame::FileAbsolute) {
            d.file_absolute()
        } else {
            d
        };
        let eg = self.sink.raise(d);
        self.record_error(eg);
        eg
    }

    /// [`Self::raise`] over a problem and a span, with no label.
    fn error(&mut self, span: Span, problem: Problem) -> ErrorGuaranteed {
        self.raise(Diagnostic::new(Severity::Error, problem, span))
    }

    /// [`Self::error`] at the span of an expression.
    fn error_at(&mut self, expr_id: ExprId, problem: Problem) -> ErrorGuaranteed {
        self.error(self.span_of(expr_id), problem)
    }

    const fn record_error(&mut self, eg: ErrorGuaranteed) {
        if self.first_error.is_none() {
            self.first_error = Some(eg);
        }
    }
}

/// Whether `e` may be `none` in some row: the core's `t ▷ p` read as one bit.
/// What [`Checker::check_property`] holds against the slot's cardinality
/// (`Min`) and against the identity, which every node has.
///
/// A column may be `none` when its source has an empty cell in it
/// ([`crate::ty::RecordField::optional`], what the profiler counted), and
/// everything that reads one is lifted over `Option` as the core's semantics
/// is, and `/` and `%` are `none` on a zero divisor: a call, an operator, an interpolation or an edge is `none` when an
/// argument is. Two forms are not lifted. A comparison with the literal `none`
/// is `IS [NOT] NULL` and is a `Bool` in every row, and a conditional is
/// `none` only through a branch, because a `none` condition takes the `else`
/// (SQL's `CASE`). `and`/`or`/`not` are Kleene's and may be `none`; nothing
/// writes a `Bool` read that way into a slot, so the approximation costs
/// nothing a program wrote.
fn may_be_none(cx: &Expr<'_>, e: &HirExpr) -> bool {
    let db = cx.db();
    let optional = |row: Option<Ty<'_>>, name: &str| {
        row.is_some_and(|row| match row.kind(db) {
            TyKind::Record(rec) => rec.fields(db).iter().any(|f| f.name == name && f.optional),
            _ => false,
        })
    };
    match e {
        // A zero divisor is the engine's `NULL`, in a row the types cannot
        // see, so a quotient or a remainder may always be `none`.
        HirExpr::NoneLit
        | HirExpr::BinOp {
            op: BinOp::Div | BinOp::Rem,
            ..
        } => true,
        HirExpr::ColumnRef { binding, column } => {
            optional(cx.rows.as_ref().and_then(|r| r.row_of(binding)), column)
        }
        HirExpr::FieldRef(name) => optional(cx.flat, name),
        HirExpr::Interpolation(parts) => parts.iter().any(|part| match part {
            InterpolationPart::Hole(e) => may_be_none(cx, e),
            InterpolationPart::Text(_) => false,
        }),
        HirExpr::Tagged { value, tag } => may_be_none(cx, value) || may_be_none(cx, tag),
        HirExpr::Call { args, .. } | HirExpr::Edge { args, .. } => {
            args.iter().any(|a| may_be_none(cx, a))
        }
        HirExpr::UnaryOp { operand, .. } => may_be_none(cx, operand),
        HirExpr::BinOp {
            op: BinOp::Eq | BinOp::Ne,
            lhs,
            rhs,
        } if matches!(**lhs, HirExpr::NoneLit) || matches!(**rhs, HirExpr::NoneLit) => false,
        HirExpr::BinOp { lhs, rhs, .. } => may_be_none(cx, lhs) || may_be_none(cx, rhs),
        HirExpr::Ternary {
            then, otherwise, ..
        } => may_be_none(cx, then) || may_be_none(cx, otherwise),
        HirExpr::StringLit(_) | HirExpr::IntLit(_) | HirExpr::FloatLit(_) | HirExpr::BoolLit(_) => {
            false
        }
    }
}

// `Option` is a bit on a column (`RecordField::optional`) and not a `TyKind`:
// a program never writes the type, nothing has a value of `Option<Option<t>>`,
// and every rule that reads it asks only whether a value may be `none`, which
// `may_be_none` answers. Rejected: `TyKind::Option`, which every `match` over a
// kind would have to look through; it comes back when a value of the type is
// something a program can name.

impl<'db> Expr<'db> {
    /// Inference-mode descent over a leaf [`HirExpr`].
    ///
    /// `HirExpr` is recursive (`Call` / `Ternary` / `BinOp` /
    /// `Interpolation` all carry sub-expressions), so `synth` dispatches into
    /// the arms below. There is no checking-mode entry in this impl, because
    /// the only caller with an expectation to give is
    /// [`Checker::check_property`], which applies it itself.
    pub fn synth(&mut self, expr_id: ExprId, e: &HirExpr) -> Option<Ty<'db>> {
        let (ty, kind) = self.synth_ty(expr_id, e)?;
        let span = self.span_of(expr_id);
        self.entries.push(ExprTypeEntry {
            expr_id,
            ty,
            provenance: Provenance { span, kind },
        });
        Some(ty)
    }

    /// The type and its provenance, with nothing recorded.
    ///
    /// [`Self::synth`] is this plus the arena entry. The split exists because a
    /// call's arguments share the call's `expr_id` — recording them would put
    /// several entries under one id and hover would read whichever came first.
    fn synth_ty(&mut self, expr_id: ExprId, e: &HirExpr) -> Option<(Ty<'db>, ProvenanceKind)> {
        let db = self.db;
        let out = match e {
            // T-Str: a constant IRI is a string, and an IRI's slot decides that
            // it denotes rather than reads (`grammar.bnf`, «There is no
            // ABS_IRI»). Not an edge's slot: an edge is drawn to a subject some
            // mapping writes, and a constant names none.
            HirExpr::StringLit(_) => {
                let iri = self
                    .denoted()
                    .filter(|t| !matches!(t.kind(db), TyKind::Ref(_)));
                (
                    iri.unwrap_or_else(|| Ty::new(db, TyKind::Primitive(Primitive::Text))),
                    ProvenanceKind::Literal,
                )
            }
            // T-Tag: `e @ t` is a `LangText` when both sides are `Text`. A
            // constant tag is held to BCP 47 here rather than left to the run.
            HirExpr::Tagged { value, tag } => (
                self.synth_tagged(expr_id, value, tag),
                ProvenanceKind::BinaryOp {
                    op: SmolStr::new_static("@"),
                },
            ),
            // T-Interp: the holes are typed like the expressions they are, and
            // the interpolation's own type comes from where it sits — the
            // identity of a node in a constructor or in an edge's slot, an IRI
            // in an IRI's slot, a string anywhere else.
            HirExpr::Interpolation(parts) => {
                // A hole is not in the slot: `"…/{Row.code}"` is an IRI, and
                // `Row.code` is still the text it reads.
                let expected = self.expected.take();
                for part in parts {
                    if let InterpolationPart::Hole(e) = part {
                        self.synth_ty(expr_id, e);
                    }
                }
                self.expected = expected;
                // The holes are filled per row and the result is the term the
                // slot wants. That is bidirectional checking, with no
                // IRI-template type and no subtyping rule standing in for it.
                let ty = self
                    .denoted()
                    .unwrap_or_else(|| Ty::new(db, TyKind::Primitive(Primitive::Text)));
                (ty, ProvenanceKind::Literal)
            }
            // T-Column: the qualified spelling. Same resolution as T-Field,
            // plus the check the anonymous form could never make — that the
            // name on the left is a row this mapping actually reads. That check
            // is the point of qualifying.
            //
            // **It is not an equality against the `from` name, which would
            // contradict the grammar.** `SourceDef` states the consequence of the split
            // between the two names — *«a mapping body writes `User.name` and never
            // `Adults.name`, even when it draws `from Adults`»* — so the name on
            // the left is a BINDING and the name after `from` is a RELATION, and
            // the two coincide only when the relation is a binding that reads a
            // file, and the conformance programs are written as the grammar
            // says.
            //
            // It is a lookup over the scope, and the scope is what a `join` puts
            // two rows in: `Purchase.amount` and `User.email` land on different
            // entries, so two columns called `id` are two columns and not one.
            HirExpr::ColumnRef { binding, column } => {
                let Some(row_scope) = self.rows.as_ref() else {
                    // No `from` clause resolved at all — the header did not
                    // lower. Whatever refused it has already spoken; a second
                    // message per column would bury it.
                    return None;
                };
                if !row_scope.has(binding) {
                    let d = Diagnostic::new(
                        Severity::Error,
                        Problem::RowNotInScope {
                            binding: binding.to_string(),
                            column: fossil_syntax::name::spell(column).into_owned(),
                            scope: self.relation.to_string(),
                            rows: row_scope.bindings().map(ToString::to_string).collect(),
                        },
                        self.span_of(expr_id),
                    )
                    .with_help(format!("name that row, or bring `{binding}` in"));
                    self.raise(d);
                    return None;
                }
                let ty = self.lookup_column(expr_id, binding, column)?;
                (
                    ty,
                    ProvenanceKind::InputDescriptor {
                        // The BINDING, not the `from` name: the column comes off
                        // `Contact`, and `Reachable` is the relation that carries
                        // it. Hover shows where a value came from, and after a
                        // join the `from` name is not where any of them came from.
                        source_name: binding.clone(),
                        column: column.clone(),
                    },
                )
            }
            // T-Field: resolve against the source row.
            HirExpr::FieldRef(name) => {
                let ty = self.lookup_field(expr_id, name)?;
                let source_name = self.relation.clone();
                (
                    ty,
                    ProvenanceKind::InputDescriptor {
                        source_name,
                        column: name.clone(),
                    },
                )
            }
            // T-App: resolve the name in the stdlib catalog, check the
            // arguments against the declared parameter types, and take the
            // declared return type. Every failure here is a diagnostic and an
            // `Error` type — never a silently dropped property.
            HirExpr::Call { func, args } => (
                self.synth_call(expr_id, func, args),
                ProvenanceKind::FnResult { name: func.clone() },
            ),
            // T-Edge: `Person(User.email)` is the identity of a `Person`, built
            // from this row. It is the only per-row producer of a reference the
            // language has, which is what makes `expected_value_ty`'s rule for a
            // shape-ranged predicate satisfiable at all.
            HirExpr::Edge { target, args } => (
                self.synth_edge(expr_id, target, args),
                ProvenanceKind::FnResult {
                    name: target.clone(),
                },
            ),
            HirExpr::IntLit(_) => (
                Ty::new(db, TyKind::Primitive(Primitive::Int)),
                ProvenanceKind::Literal,
            ),
            HirExpr::FloatLit(_) => (
                Ty::new(db, TyKind::Primitive(Primitive::Float)),
                ProvenanceKind::Literal,
            ),
            // `none` is a value of no type but its own — see
            // [`crate::ty::TyKind::None`].
            HirExpr::NoneLit => (Ty::new(db, TyKind::None), ProvenanceKind::Literal),
            HirExpr::BoolLit(_) => (
                Ty::new(db, TyKind::Primitive(Primitive::Bool)),
                ProvenanceKind::Literal,
            ),
            // T-Unary: `-` keeps the operand's numeric type, `not` is Bool to
            // Bool. Neither widens — see [`Self::synth_unary`].
            HirExpr::UnaryOp { op, operand } => (
                self.synth_unary(expr_id, *op, operand)?,
                ProvenanceKind::BinaryOp {
                    op: SmolStr::new_static(un_op_text(*op)),
                },
            ),
            // T-Comp / T-And: both sides must agree, and the result is Bool
            // whether or not the operands could be typed.
            HirExpr::BinOp { op, lhs, rhs } => (
                self.synth_binop(expr_id, *op, lhs, rhs)?,
                ProvenanceKind::BinaryOp {
                    op: SmolStr::new_static(op_text(*op)),
                },
            ),
            HirExpr::Ternary {
                cond,
                then,
                otherwise,
            } => (
                self.synth_ternary(expr_id, cond, then, otherwise)?,
                ProvenanceKind::BinaryOp {
                    op: SmolStr::new_static("?:"),
                },
            ),
        };
        Some(out)
    }

    /// Resolve a `.field` access against the source row.
    ///
    /// Returns `None` (synthesising no type) when there is no source row — this
    /// keeps `hello.fossil` (no descriptor behind its source) free of spurious
    /// errors (walking-skeleton invariant). When the row IS known but the
    /// column is missing, emits a did-you-mean diagnostic and returns an
    /// `Error` type.
    pub fn lookup_field(&mut self, expr_id: ExprId, name: &str) -> Option<Ty<'db>> {
        let db = self.db;
        let row = self.flat?; // no source row → no forward propagation

        let TyKind::Record(rec) = row.kind(db) else {
            let eg = self.error_at(
                expr_id,
                Problem::Bug {
                    what: format!("the source row is not a Record for field `{name}`"),
                },
            );
            return Some(Ty::new(db, TyKind::Error(eg)));
        };

        if let Some(field) = rec.fields(db).iter().find(|f| f.name == name) {
            return Some(field.ty);
        }

        // Miss → did-you-mean over the declared columns. `None` for the
        // binding is the spelling and not the absence of one: a bare name
        // resolved against the flat row, and `refuse_column` names the
        // relation anyway.
        let candidates: Vec<&str> = rec.fields(db).iter().map(|f| f.name.as_str()).collect();
        let eg = self.refuse_column(expr_id, None, name, &candidates);
        Some(Ty::new(db, TyKind::Error(eg)))
    }

    /// «`nmae` is not a field of `User`», with the fields it DOES have in a
    /// label at the binding that answers for them, and the near miss as `help:`.
    ///
    /// One emitter for the bare spelling and the qualified one: a sentence
    /// each would be two statements of one fact, free to drift apart.
    ///
    /// # The repair is a field, not a clause
    ///
    /// Not a clause appended to the message (`— did you mean `name`?`), which
    /// every consumer would pull back OUT with a `find("did you mean")` over
    /// the text: [`fossil_base::Diagnostic::help`] carries it.
    ///
    /// # The caret is on the NAME, and so is the quick-fix
    ///
    /// `name = User.nmae` underlines `nmae`, not `User.nmae`, and the same
    /// range goes into [`fossil_base::Diagnostic::did_you_mean`] — the
    /// structured `(wrong_span, replacement)` pair `fossil_ide::code_action`
    /// turns into a one-edit `WorkspaceEdit`.
    ///
    /// Both need a span finer than a whole right-hand side. See
    /// [`crate::body::HirBody::ref_spans`], and note the fallback — a reference
    /// the walk did not record leaves the caret on the right-hand side.
    fn refuse_column(
        &mut self,
        expr_id: ExprId,
        binding: Option<&str>,
        column: &str,
        candidates: &[&str],
    ) -> ErrorGuaranteed {
        let db = self.db;
        let rhs = self.span_of(expr_id);
        let span = self.ref_span(expr_id, binding, column).unwrap_or(rhs);
        let frame = self.frame();
        // The relation is named whether or not the SPELLING named it: a bare
        // `nmae` resolves against the flat row, and the flat row came from
        // somewhere.
        let relation = binding.unwrap_or(self.relation.as_str()).to_string();
        let mut d = Diagnostic::new(
            Severity::Error,
            Problem::UnknownField {
                field: fossil_syntax::name::spell(column).into_owned(),
                relation: relation.clone(),
                fields: candidates
                    .iter()
                    .map(|c| fossil_syntax::name::spell(c).into_owned())
                    .collect(),
            },
            span,
        )
        .with_label(span, "here", frame);
        // The binding that introduced the row is where the list of fields is
        // answerable, and it is usually not the line being blamed — `from
        // Adults` puts `User` in scope through a pipeline written elsewhere.
        // Its span is FILE-absolute while this diagnostic is mapping-relative,
        // which is the case `SpanLabel`'s own frame exists for.
        if let Some(at) = def_map(db, self.file).lookup_source_span(db, &relation) {
            d = d.with_label(
                at,
                format!(
                    "`{relation}` has the fields {}",
                    candidates
                        .iter()
                        .map(|c| fossil_syntax::name::spell(c))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                SpanFrame::FileAbsolute,
            );
        }
        if let Some(s) = did_you_mean(column, candidates.iter().copied()) {
            // Said and offered in the spelling the parser accepts: a column
            // called `Person.id` is `"Person.id"` after the dot.
            let s = fossil_syntax::name::spell(s).into_owned();
            d = d.with_help(format!("did you mean `{s}`?"));
            // The quick-fix replaces `span` with `s`, so it is only offered
            // when `span` IS the name. Falling back to the right-hand side
            // would generate an edit that deletes `User.` along with the typo.
            if span != rhs {
                d = d.with_did_you_mean(span, s);
            }
        }
        self.raise(d)
    }

    /// [`crate::spans::Spans::ref_span`], for the checker's own frame.
    ///
    /// `None` for a pipeline: [`SpanSource::At`] is one span for the whole
    /// expression by construction — `crate::infer` checks a `where(…)` against
    /// a span it was handed, not against a per-mapping table — so there is no
    /// finer range to find and the caller keeps the one it has.
    fn ref_span(&self, expr_id: ExprId, binding: Option<&str>, name: &str) -> Option<Span> {
        match self.spans {
            SpanSource::Table(t) => t.ref_span(self.db, expr_id, binding, name),
            SpanSource::At(_) => None,
        }
    }

    /// Resolve `Contact.email` against the ROW `Contact` contributes, and never
    /// against the flattening of the whole scope.
    ///
    /// That distinction is the entire point of the qualified spelling, and it is
    /// the trap this function exists to avoid: after `Purchase.join(User, …)`
    /// the flat row holds two columns called `id`, and a lookup by bare name
    /// finds the first — so `User.id` resolving through [`Self::lookup_field`]
    /// would type against `Purchase.id` and compile a program that writes the
    /// other row's column. Silent, and worse than a refusal.
    ///
    /// Returns `None` — synthesising no type, exactly as [`Self::lookup_field`]
    /// does — when the binding is in scope but its source declares no schema.
    /// The caller has already established the binding IS in scope
    /// ([`crate::ty::Rows::has`]); an absent row here means "no
    /// descriptor", which is not an error.
    fn lookup_column(&mut self, expr_id: ExprId, binding: &str, column: &str) -> Option<Ty<'db>> {
        let db = self.db;
        let row = self.rows.as_ref()?.row_of(binding)?;

        let TyKind::Record(rec) = row.kind(db) else {
            let eg = self.error_at(
                expr_id,
                Problem::Bug {
                    what: format!("the row `{binding}` contributes is not a Record"),
                },
            );
            return Some(Ty::new(db, TyKind::Error(eg)));
        };

        if let Some(field) = rec.fields(db).iter().find(|f| f.name == column) {
            return Some(field.ty);
        }

        // Miss → did-you-mean over THAT binding's columns. Over the whole scope
        // it would suggest a column of the other side of a join, which is a
        // suggestion that does not compile.
        let candidates: Vec<&str> = rec.fields(db).iter().map(|f| f.name.as_str()).collect();
        let eg = self.refuse_column(expr_id, Some(binding), column, &candidates);
        Some(Ty::new(db, TyKind::Error(eg)))
    }

    /// T-Edge: type a `Person(User.email)` against the target type's identity.
    ///
    /// The type is a reference to the SHAPE the target names — the other side
    /// of the rule [`crate::shapes::expected_value_ty`] applies. It is returned
    /// even when the constructor is wrong, because poisoning is done through
    /// `record_error` and returning `Error` here as well would report the same
    /// property twice.
    ///
    /// Three things can go wrong and each is a diagnostic with a real span:
    ///
    /// 1. **The name binds no shape.** `type { Person } := io.shex(…)` where the
    ///    document declares fewer shapes than the binding names — `def_map`
    ///    already knows why and carries it as a `ShapeBindError`.
    /// 2. **The type has no constructor**, so there is nothing to apply.
    /// 3. **The arguments are not its parameters**: a number other than its
    ///    arity, an argument that is not a column, or a column whose type is not
    ///    the parameter's. An identity is built from what the row holds, never
    ///    from a value computed from it, so it is injective by construction.
    fn synth_edge(&mut self, expr_id: ExprId, target: &SmolStr, args: &[HirExpr]) -> Ty<'db> {
        let db = self.db;
        // The type of an edge is the SHAPE it reaches, not «an IRI»: typed
        // `Iri`, `buyer = Order(…)` against `shop:buyer @shop:Person` would
        // compile clean.
        //
        // The fallbacks below are the paths where the target resolved to
        // nothing, and each has already emitted its own diagnostic. The EMPTY
        // set is deliberate and it is not «no shapes»: `all()` over nothing is
        // vacuously true, so a reference to no shape satisfies every slot, and
        // the property is not blamed a second time for a target the author was
        // already told about. It is the role `TyKind::Error` plays for the rest
        // of the checker, minus the taint — an unresolvable target is the
        // program's mistake and it has been reported.
        let unresolved = || Ty::reference(db, std::iter::empty());
        // The arguments are ordinary expressions in THIS mapping's scope and are
        // typed as such — that is the whole content of «the argument is the
        // hole's finished value». They share the call's `expr_id` for the same
        // reason `synth_call`'s do.
        let tys: Vec<Option<Ty<'db>>> = args
            .iter()
            .map(|a| self.synth_ty(expr_id, a).map(|(t, _)| t))
            .collect();

        let file = self.file;
        let dm = crate::def_map::def_map(db, file);
        let Some(shape_iri) = dm.lookup_type(db, target.as_str()) else {
            // A type the program imports whose document bound nothing has
            // already been reported where it is imported; blaming every use
            // again would bury that one diagnostic.
            if dm.lookup_type_span(db, target.as_str()).is_some() {
                return unresolved();
            }
            let d = Diagnostic::new(
                Severity::Error,
                Problem::UnknownShape {
                    shape: target.to_string(),
                    declared: dm.types(db).iter().map(|t| t.name.to_string()).collect(),
                },
                self.span_of(expr_id),
            )
            .with_help(
                "so there is no identity to build. A type is declared in the program, or \
                 imported by its local name with `type { … } := io.shex(…)`",
            );
            self.raise(d);
            return unresolved();
        };

        let Some(constructor) = crate::identity::constructors(db, file).named(db, target.as_str())
        else {
            let d = Diagnostic::new(
                Severity::Error,
                Problem::NoConstructor {
                    shape: target.to_string(),
                },
                self.span_of(expr_id),
            )
            .with_help(format!(
                "a type's identity is its constructor: `{target}(id: Text) := \
                 \"https://example.org/{{id}}\"`"
            ));
            self.raise(d);
            return unresolved();
        };

        if args.len() != constructor.arity() {
            let d = Diagnostic::new(
                Severity::Error,
                Problem::ConstructorArity {
                    target: target.to_string(),
                    takes: constructor.arity() as u64,
                    given: args.len() as u64,
                },
                self.span_of(expr_id),
            )
            .with_help(format!(
                "`{target}` takes {}",
                constructor
                    .params
                    .iter()
                    .map(|p| format!(
                        "`{}: {}`",
                        p.name,
                        p.ty.map_or_else(|| "?".to_string(), |t| t.to_string())
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            self.raise(d);
            return Ty::reference(db, std::iter::once(SmolStr::from(shape_iri.as_str())));
        }
        for (i, ((arg, ty), param)) in args.iter().zip(tys).zip(&constructor.params).enumerate() {
            if !matches!(arg, HirExpr::ColumnRef { .. } | HirExpr::FieldRef(_)) {
                let d = Diagnostic::new(
                    Severity::Error,
                    Problem::NotAColumn {
                        target: target.to_string(),
                        written: crate::display::expr_text(arg),
                    },
                    self.span_of(expr_id),
                )
                .with_help(
                    "a value computed from a column could name two rows one way; bind the \
                     computed column in the source and pass it",
                );
                self.raise(d);
                continue;
            }
            let (Some(actual), Some(want)) = (ty, param.ty) else {
                continue;
            };
            let expected = Ty::new(db, TyKind::Primitive(want));
            if !subtypes(db, actual, expected) {
                let d = Diagnostic::new(
                    Severity::Error,
                    Problem::ArgumentMismatch {
                        function: target.to_string(),
                        position: Some(i as u64 + 1),
                        expected: render_ty_kind(db, expected.kind(db)),
                        actual: render_ty_kind(db, actual.kind(db)),
                    },
                    self.span_of(expr_id),
                )
                .with_help(format!(
                    "`{}` is `{target}`'s parameter `{}: {want}`",
                    crate::display::expr_text(arg),
                    param.name
                ));
                self.raise(d);
            }
        }
        Ty::reference(db, std::iter::once(SmolStr::from(shape_iri.as_str())))
    }

    /// T-App: type a `clean.slug(.name)` against the stdlib catalog.
    ///
    /// Four things can go wrong and all four are diagnostics with an `Error`
    /// type, so the mapping is poisoned and the property is never written from
    /// a value nobody checked: the name is not catalogued (with a did-you-mean
    /// over the catalog), the arity is wrong, an argument does not type, or an
    /// argument's type is not a subtype of the declared parameter's.
    ///
    /// Arguments carry the CALL's `expr_id`: the body arena holds one entry per
    /// property value, so a sub-expression has no id of its own. That makes
    /// every diagnostic inside a call point at the whole call — imprecise, and
    /// honestly so; per-argument spans need the arena to hold sub-expressions.
    fn synth_call(&mut self, expr_id: ExprId, func: &SmolStr, args: &[HirExpr]) -> Ty<'db> {
        let db = self.db;
        let reg = crate::stdlib::stdlib();
        let Some(entry) = reg.lookup(func.as_str()) else {
            // **Dispatch by RECEIVER, not by string.** The name
            // is dotted, so the miss has a shape, and saying WHICH HALF is
            // wrong is the whole difference between this and a string compare:
            // an unknown receiver and an unknown member are different mistakes,
            // and each gets its own sentence.
            let (unknown_namespace, suggestion) = match func.split_once('.') {
                Some((head, member)) if !reg.is_catalogued_head(head) => {
                    let heads = crate::didyoumean::did_you_mean(
                        head,
                        reg.iter().filter_map(|e| e.name.split('.').next()),
                    );
                    (
                        Some(head.to_string()),
                        heads.map(|s| format!("{s}.{member}")),
                    )
                }
                Some((head, member)) => {
                    // The receiver EXISTS and the member does not. Suggest from
                    // that receiver's members only — the whole point of
                    // `members_of` is that the candidate set is the receiver's,
                    // not the catalogue's.
                    let (recv, _) = crate::stdlib::split_receiver(func.as_str());
                    let siblings = reg.members_of(recv).map(|e| e.member.as_str());
                    let near = crate::didyoumean::did_you_mean(member, siblings);
                    (None, near.map(|s| format!("{head}.{s}")))
                }
                None => (None, None),
            };
            let mut d = Diagnostic::new(
                Severity::Error,
                Problem::UnknownFunction {
                    function: func.to_string(),
                    unknown_namespace,
                },
                self.span_of(expr_id),
            );
            if let Some(s) = suggestion {
                d = d.with_help(format!("did you mean `{s}`?"));
            }
            let eg = self.raise(d);
            return Ty::new(db, TyKind::Error(eg));
        };

        let params = &entry.sig.params;
        // **A signature's REQUIRED positions are the ones a call has to fill**,
        // and they are not all of them: an [`Arity::Optional`] parameter may be
        // left off entirely, so `args.len() != params.len()` would refuse
        // `io.csv("u.csv")`.
        //
        // `args` is a PREFIX of `params` by construction, so comparing lengths
        // is enough to say which positions are missing: `crate::lower::place_args`
        // writes a named argument into its declared slot and reports a HOLE
        // between two filled positions rather than closing it, so the only
        // positions a short vector can be missing are the trailing ones.
        // `assert_optional_positions_are_last` is what holds that true of the
        // catalogue rather than of this call.
        let required = params
            .iter()
            .filter(|p| p.arity != crate::stdlib::Arity::Optional)
            .count();
        if args.len() < required || args.len() > params.len() {
            let eg = self.error_at(
                expr_id,
                Problem::Arity {
                    function: func.to_string(),
                    min: required as u64,
                    max: params.len() as u64,
                    given: args.len() as u64,
                },
            );
            return Ty::new(db, TyKind::Error(eg));
        }

        for (i, (arg, param)) in args.iter().zip(params.iter()).enumerate() {
            // A relation and a condition are not scalars, and neither is
            // written as a value in the surface: a `seq/` row is reached by
            // `Row.where(…)`, whose receiver and predicate `crate::lower`
            // lifts into a `HirSourcePipe` rather than into `Call` arguments.
            // They are checked where the pipeline is — `crate::infer` — with
            // the rows of THAT stage in scope, which is a thing this frame does
            // not have.
            let Some(scalar) = param.ty.scalar() else {
                continue;
            };
            let expected = scalar.to_ty(db);
            // An argument with no type is not an error: without a source
            // descriptor a `.field` synthesises nothing, and the rest of the
            // checker lets that through rather than inventing one. An argument
            // it cannot see is an argument it cannot check — which is what
            // forward propagation is FOR, and a host that describes its
            // sources is what makes it present. What it must not do is claim a problem the program does
            // not have.
            let Some((actual, _)) = self.synth_ty(expr_id, arg) else {
                continue;
            };
            if matches!(actual.kind(db), TyKind::Error(_)) {
                return actual;
            }
            if !subtypes(db, actual, expected) {
                // Argument 0 of a `Receiver::Scalar` row IS the receiver — the
                // two spellings both put it there, `str.trim(x)` writing
                // it and `x.trim()` moving it. So a type error on it is a
                // statement about what the value IS, and saying "argument 1"
                // for `x.trim()` would name a position the author never wrote.
                let is_receiver =
                    i == 0 && matches!(entry.recv, crate::stdlib::Receiver::Scalar(_));
                let problem = Problem::ArgumentMismatch {
                    function: func.to_string(),
                    position: (!is_receiver).then_some(i as u64 + 1),
                    expected: render_ty_kind(db, expected.kind(db)),
                    actual: render_ty_kind(db, actual.kind(db)),
                };
                let eg = self.error_at(expr_id, problem);
                return Ty::new(db, TyKind::Error(eg));
            }
        }

        entry.sig.ret.scalar().map_or_else(
            // A row with a `Rows` return gives back a RELATION: a verb of the
            // algebra hands on the one it was given, an `io/` constructor makes
            // the first one. Neither is a value.
            //
            // A pipeline is lifted out of `Call` by `crate::lower`, and so is a
            // source binding (on the `io.` prefix), so what reaches here is the
            // relation written where a value belongs — `M.x = io.csv("u.csv")`.
            // The message does not name verbs, because the rows with a `Rows`
            // return are not only verbs.
            || {
                Ty::new(
                    db,
                    TyKind::Error(self.error_at(
                        expr_id,
                        Problem::RelationAsValue {
                            function: func.to_string(),
                        },
                    )),
                )
            },
            |s| s.to_ty(db),
        )
    }

    /// A constant language tag that is not BCP 47 (RFC 5646 §2.2.9), refused
    /// where it is written: RDF 1.1 Concepts §3.3 gives every
    /// language-tagged string a well-formed tag.
    fn refuse_ill_formed_tag(&mut self, expr_id: ExprId, tag: &str) {
        if !crate::terms::valid_language_tag(tag) {
            let span = self.span_of(expr_id);
            let d = Diagnostic::new(
                Severity::Error,
                Problem::InvalidLanguageTag {
                    tag: tag.to_string(),
                },
                span,
            )
            .with_help(LANGUAGE_TAG_HELP);
            self.raise(d);
        }
    }

    /// T-Comp: `Γ ⊢ a : τ`, `Γ ⊢ b : τ`, τ comparable
    /// ⟹ `Bool`. T-And/T-Or: both sides `Bool` ⟹ `Bool`.
    ///
    /// An operand the checker cannot type — a `.field` with no source
    /// descriptor — is not an error, for the same reason it is not one in a
    /// call: forward propagation is what would give it a type, and a host that
    /// describes its sources is what makes it present. For a comparison or a connective the result is
    /// `Bool` regardless, because the operator says so and the operands cannot
    /// change that. For ARITHMETIC it is not: the result type IS the operands',
    /// so an operand with no type leaves the result unknown rather than guessed,
    /// and `Float` is the answer only where the operator forces it.
    ///
    /// # T-Arith, and the two rules it is
    ///
    /// `+`, `-`, `*` and `%` take two numbers and give the WIDER of them, on
    /// `Int` < `Decimal` < `Float` — `Int` when both are `Int`, `Float` as soon as
    /// either is. That is `subtypes`' S-IntDec and P-Float applied to a result
    /// rather than to a check, so the language has one widening rule and not two.
    ///
    /// **`/` is always `Float`**, and this is a decision rather than a
    /// consequence. Engines disagree about integer division — `DuckDB`'s `/`
    /// on two `BIGINT`s gives a `DOUBLE`, and many SQL engines give an integer
    /// and TRUNCATE — so a result type read off the operands would mean `7 / 2`
    /// is `3` on one and `3.5` on another. Typing it `Float` picks the answer
    /// that loses nothing.
    fn synth_binop(
        &mut self,
        expr_id: ExprId,
        op: BinOp,
        lhs: &HirExpr,
        rhs: &HirExpr,
    ) -> Option<Ty<'db>> {
        let db = self.db;
        let bool_ty = Ty::new(db, TyKind::Primitive(Primitive::Bool));
        let l = self.synth_ty(expr_id, lhs).map(|(t, _)| t);
        let r = self.synth_ty(expr_id, rhs).map(|(t, _)| t);

        for t in [l, r].into_iter().flatten() {
            if let TyKind::Error(_) = t.kind(db) {
                return Some(t);
            }
        }

        match op {
            // T-And / T-Or: each side must BE Bool.
            BinOp::And | BinOp::Or => {
                for (side, ty) in [("left", l), ("right", r)] {
                    let Some(ty) = ty else { continue };
                    if !subtypes(db, ty, bool_ty) {
                        let eg = self.error_at(
                            expr_id,
                            Problem::ExpectedBool {
                                operand: format!("the {side} side of `{}`", op_text(op)),
                                actual: render_ty_kind(db, ty.kind(db)),
                            },
                        );
                        return Some(Ty::new(db, TyKind::Error(eg)));
                    }
                }
            }
            // T-Comp: the two sides must be comparable to each other. Int,
            // Decimal and Float compare (the promotion `subtypes` already encodes);
            // a string against a number does not, and that is the mistake
            // worth catching — it is the one a mapping actually makes.
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                // `none` compares with anything. The rule is HERE and not in
                // `subtypes`, and that placement is the whole of it: a bottom
                // type that subtyped everything would make `name = none` check
                // against a slot that demands a value, which is
                // `TyKind::Optional` returning by the door it left by.
                let against_null = [l, r]
                    .into_iter()
                    .flatten()
                    .any(|t| matches!(t.kind(db), TyKind::None));
                if let (Some(l), Some(r)) = (l, r)
                    && !against_null
                    && !subtypes(db, l, r)
                    && !subtypes(db, r, l)
                {
                    let eg = self.error_at(
                        expr_id,
                        Problem::Incomparable {
                            left: render_ty_kind(db, l.kind(db)),
                            right: render_ty_kind(db, r.kind(db)),
                            operator: op_text(op).to_string(),
                        },
                    );
                    return Some(Ty::new(db, TyKind::Error(eg)));
                }
            }
            // T-Arith. Unlike the two above, the RESULT is the operands' and not
            // the operator's, so this arm returns rather than falling through to
            // `bool_ty`.
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                return self.synth_arith(expr_id, op, l, r);
            }
        }
        Some(bool_ty)
    }

    /// The numeric half of [`Self::synth_binop`]. See its docs for the two
    /// rules; this is where they are applied.
    fn synth_arith(
        &mut self,
        expr_id: ExprId,
        op: BinOp,
        l: Option<Ty<'db>>,
        r: Option<Ty<'db>>,
    ) -> Option<Ty<'db>> {
        let db = self.db;
        let float_ty = Ty::new(db, TyKind::Primitive(Primitive::Float));

        // Three answers and not two. An operand with NO type (no source
        // descriptor yet — not an error, per this function's caller) and an
        // operand of the WRONG type must not collapse into one `None`, because
        // the first leaves the result unknown and the second poisons it.
        // The rank of the wider operand: 0 `Int`, 1 `Decimal`, 2 `Float`.
        let mut widest: Option<u8> = Some(0);
        let mut poisoned: Option<ErrorGuaranteed> = None;
        for (side, ty) in [("left", l), ("right", r)] {
            let Some(ty) = ty else {
                widest = None;
                continue;
            };
            match ty.kind(db) {
                TyKind::Primitive(p @ (Primitive::Int | Primitive::Decimal | Primitive::Float)) => {
                    let rank = match p {
                        Primitive::Int => 0,
                        Primitive::Decimal => 1,
                        _ => 2,
                    };
                    if let Some(w) = widest.as_mut() {
                        *w = (*w).max(rank);
                    }
                }
                // The mistake this arm exists to catch, and `+` is where it is
                // made: `User.first + " " + User.last` is what someone writes on
                // the first day. It is not string concatenation — interpolation
                // is, and one idea does not get two spellings — so the message
                // says how rather than only refusing.
                kind => {
                    let mut d = Diagnostic::new(
                        Severity::Error,
                        Problem::ExpectedNumber {
                            operand: format!("the {side} side of `{}`", op_text(op)),
                            actual: render_ty_kind(db, kind),
                        },
                        self.span_of(expr_id),
                    );
                    if matches!(kind, TyKind::Primitive(Primitive::Text))
                        && matches!(op, BinOp::Add)
                    {
                        d = d.with_help(
                            "strings are joined by interpolation, `\"{a} {b}\"`, not `+`",
                        );
                    }
                    let eg = self.raise(d);
                    poisoned = Some(eg);
                }
            }
        }
        if let Some(eg) = poisoned {
            return Some(Ty::new(db, TyKind::Error(eg)));
        }

        // `/` is Float whatever it is given — the one rule that is the
        // operator's rather than the operands'. See `synth_binop`.
        if matches!(op, BinOp::Div) {
            return Some(float_ty);
        }
        match widest {
            // Both operands typed: the wider of the two.
            Some(2) => Some(float_ty),
            Some(1) => Some(Ty::new(db, TyKind::Primitive(Primitive::Decimal))),
            Some(_) => Some(Ty::new(db, TyKind::Primitive(Primitive::Int))),
            // One side has no type at all, so neither has the result — and
            // «no type» is `None`, which is what every caller of `synth_ty`
            // already reads, and which stands aside for the shape to answer. A
            // placeholder type would fall to `subtypes`' `_ => false` and refuse
            // every check it reached.
            None => None,
        }
    }

    /// T-Unary: `not` is `Bool → Bool`; `-` keeps its operand's numeric type.
    ///
    /// Neither widens. `-` on an `Int` is an `Int` — the negation of a
    /// whole number is a whole number — and promoting it to `Float` would make
    /// `-Row.n` a different type from `Row.n` for no reason the author could see.
    fn synth_unary(&mut self, expr_id: ExprId, op: UnOp, operand: &HirExpr) -> Option<Ty<'db>> {
        let db = self.db;
        let Some(ty) = self.synth_ty(expr_id, operand).map(|(t, _)| t) else {
            // Untypeable operand: the operator still fixes what it CAN. `not`
            // says Bool whatever it is given; `-` cannot, because its result is
            // its operand's type.
            return match op {
                UnOp::Not => Some(Ty::new(db, TyKind::Primitive(Primitive::Bool))),
                UnOp::Neg => None,
            };
        };
        if let TyKind::Error(_) = ty.kind(db) {
            return Some(ty);
        }
        let ok = match op {
            UnOp::Not => matches!(ty.kind(db), TyKind::Primitive(Primitive::Bool)),
            UnOp::Neg => matches!(
                ty.kind(db),
                TyKind::Primitive(Primitive::Int | Primitive::Decimal | Primitive::Float)
            ),
        };
        if !ok {
            let operand = format!("the operand of `{}`", un_op_text(op));
            let actual = render_ty_kind(db, ty.kind(db));
            let problem = match op {
                UnOp::Not => Problem::ExpectedBool { operand, actual },
                UnOp::Neg => Problem::ExpectedNumber { operand, actual },
            };
            let eg = self.error_at(expr_id, problem);
            return Some(Ty::new(db, TyKind::Error(eg)));
        }
        Some(ty)
    }

    /// T-Tern: the condition is `Bool`, both branches
    /// have the same type, and that type is the conditional's. **No implicit
    /// coercion** — two branches of different types is the error, not a widening
    /// nobody asked for, because a column whose type depends on the row is a
    /// column no shape can check.
    ///
    /// A branch the checker cannot type yields to the other branch, and if
    /// neither can be typed the conditional cannot either: `None`, not an
    /// invented `String`.
    /// T-Tag: `Γ ⊢ e : Text`, `Γ ⊢ t : Text` ⟹ `e @ t : LangText`. The
    /// expected type is the property's and not the sides', so both are
    /// synthesised with none.
    fn synth_tagged(&mut self, expr_id: ExprId, value: &HirExpr, tag: &HirExpr) -> Ty<'db> {
        let db = self.db;
        let text = Ty::new(db, TyKind::Primitive(Primitive::Text));
        let lang = Ty::new(db, TyKind::Primitive(Primitive::Lang));
        let expected = self.expected.take();
        let value_ty = self.synth_ty(expr_id, value);
        let tag_ty = self.synth_ty(expr_id, tag);
        self.expected = expected;
        for ty in [&value_ty, &tag_ty].into_iter().flatten() {
            if let TyKind::Error(_) = ty.0.kind(db) {
                return ty.0;
            }
        }
        if let Some((ty, _)) = value_ty
            && !subtypes(db, ty, text)
        {
            let eg = self.error_at(
                expr_id,
                Problem::ExpectedText {
                    operand: "the value before `@`".to_string(),
                    actual: render_ty_kind(db, ty.kind(db)),
                },
            );
            return Ty::new(db, TyKind::Error(eg));
        }
        // T-Tag: the tag is a `Lang`. A constant is held to BCP 47 here, which
        // makes it one; anything else is one only by its type, which a column
        // has when its source declares it and reading checks it.
        if let HirExpr::StringLit(t) = tag {
            self.refuse_ill_formed_tag(expr_id, t);
        } else if let Some((ty, _)) = tag_ty
            && !subtypes(db, ty, lang)
        {
            let eg = self.error_at(
                expr_id,
                Problem::ExpectedLang {
                    actual: render_ty_kind(db, ty.kind(db)),
                },
            );
            return Ty::new(db, TyKind::Error(eg));
        }
        Ty::new(db, TyKind::Primitive(Primitive::LangText))
    }

    fn synth_ternary(
        &mut self,
        expr_id: ExprId,
        cond: &HirExpr,
        then: &HirExpr,
        otherwise: &HirExpr,
    ) -> Option<Ty<'db>> {
        let db = self.db;
        let bool_ty = Ty::new(db, TyKind::Primitive(Primitive::Bool));

        // The condition is a `Bool` wherever the ternary sits: the slot's
        // expectation is the branches', and a string compared in the
        // condition is a string even in an IRI slot.
        let expected = self.expected.take();
        let cond_ty = self.synth_ty(expr_id, cond);
        self.expected = expected;
        if let Some((c, _)) = cond_ty {
            if let TyKind::Error(_) = c.kind(db) {
                return Some(c);
            }
            if !subtypes(db, c, bool_ty) {
                let eg = self.error_at(
                    expr_id,
                    Problem::ExpectedBool {
                        operand: "the condition of `? :`".to_string(),
                        actual: render_ty_kind(db, c.kind(db)),
                    },
                );
                return Some(Ty::new(db, TyKind::Error(eg)));
            }
        }

        let t = self.synth_ty(expr_id, then).map(|(t, _)| t);
        let o = self.synth_ty(expr_id, otherwise).map(|(t, _)| t);
        for ty in [t, o].into_iter().flatten() {
            if let TyKind::Error(_) = ty.kind(db) {
                return Some(ty);
            }
        }

        // `none` in a branch is the other branch's absence, so the
        // conditional is of the other branch's type: `cond ? iri : none` is an
        // IRI for the rows where `cond` holds and no value for the rest.
        // Whether the slot may go without a value is `check_property`'s, which
        // knows the slot's cardinality.
        let is_none =
            |ty: Option<Ty<'db>>| ty.is_some_and(|ty| matches!(ty.kind(db), TyKind::None));
        if is_none(t) {
            return o;
        }
        if is_none(o) {
            return t;
        }

        match (t, o) {
            (Some(t), Some(o)) => {
                // Same type, or one is a subtype of the other — Integer widens
                // into Float, a reference into a wider set of shapes.
                if subtypes(db, t, o) {
                    Some(o)
                } else if subtypes(db, o, t) {
                    Some(t)
                } else {
                    let d = Diagnostic::new(
                        Severity::Error,
                        Problem::BranchMismatch {
                            then: render_ty_kind(db, t.kind(db)),
                            otherwise: render_ty_kind(db, o.kind(db)),
                        },
                        self.span_of(expr_id),
                    )
                    .with_help("both branches must have the same type — fossil does not coerce");
                    let eg = self.raise(d);
                    Some(Ty::new(db, TyKind::Error(eg)))
                }
            }
            // One branch typed and the other not: the typed one is the best
            // evidence available, and it is evidence, not a guess.
            (Some(t), None) | (None, Some(t)) => Some(t),
            (None, None) => None,
        }
    }
}
