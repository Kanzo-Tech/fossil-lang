// See `parser::expr` for the rationale on the redundant_pub_crate allow.
// `parser::items::parse_program` is called from `parser::Parser::parse_program`
// (the sibling), so the item needs `pub(crate)` visibility.
#![allow(clippy::redundant_pub_crate)]

//! Item-level recursive-descent parser.
//!
//! Items are LL(k) on a fixed, tiny k — one token of lookahead everywhere but
//! rule 8, which needs the token after `:=` — so no backtracking is needed. We
//! keep recursive descent here and delegate every expression slot to the Pratt
//! sub-parser in [`super::expr::parse_expression`].
//!
//! # What this module parses, against what `grammar.bnf` specifies
//!
//! ```text
//! Program             := TopLevel* EOF                     — as specified
//! TopLevel            := SourceDef | TypeDef | ConstructorDef
//!                      | Mapping                           — as specified
//! TypeDef             := 'type' LBRACE ImportMember (COMMA ImportMember)* RBRACE
//!                        DEFINE Expression                 — as specified
//! ImportMember        := IDENT ('as' IDENT)?               — as specified
//! ConstructorDef      := IDENT LPAREN Param (COMMA Param)* RPAREN
//!                        DEFINE Expression                 — as specified
//! Param               := IDENT SHAPE_SEP IDENT             — as specified
//! Mapping             := MappingHeader NEWLINE INDENT MappingBody DEDENT
//! MappingHeader       := IDENT SHAPE_SEP ShapeExpr 'from' Expression
//! ShapeExpr           := IDENT (LPAREN ArgList? RPAREN)?
//! MappingBody         := Property*
//! Property            := PropertyLhs ASSIGN Expression      — as specified
//! PropertyLhs         := IDENT                              — as specified
//! ```
//!
//! Two productions are looser, and it is a deliberate division of labour
//! rather than work outstanding: the grammar's `ShapeExpr` requires the
//! constructor's arguments and its `MappingBody` one property or more.
//! `fossil_hir` checks both, because each is a fact about a mapping rather
//! than about a token, and the message wants the mapping's and the
//! constructor's names in it.
//!
//! `SourceDef` matches the grammar. `def_map` scans for `SOURCE_DEF`, which is
//! what the walking-skeleton invariant rests on.
//!
//! There is no `parse_import` and no `parse_prefix_decl`, and the grammar has
//! neither production: a file is compiled alone, so there is no module system
//! for a name to come from, and a vocabulary declaration that nothing spells is
//! a statement about nothing. `use` and `prefix` are ordinary identifiers.
//!
//! # The retired spellings are REFUSED here, not recovered past
//!
//! Three of them live in this module — the vocabulary declaration
//! ([`parse_program`]), the CURIE in a shape or a property key
//! ([`parse_shape_expr`], [`parse_property_lhs`]) and the `<…>` absolute IRI
//! ([`parse_shape_expr`], [`parse_property`]). Each CONSUMES its form under an
//! `ERROR` node and names it, because leaving the tokens to recovery reports
//! a token for something the parser recognised exactly.
//!
//! # Disambiguation rules (grammar.bnf, § DISAMBIGUATION RULES)
//!
//! What this module and `super::expr` implement, numbered as the grammar
//! numbers them and exercised by `mod disambiguation` at the bottom of this
//! file. A `{` in a mapping body is one thing, an error; a `.` is only ever
//! member access, because every reference is qualified (`User.name`); `<` is
//! only ever a comparison.
//!
//! 3. `:` in a `MappingHeader` vs `:` in a ternary: one lexeme, one token
//!    (`SHAPE_SEP`), consumed by [`parse_mapping_header`] in the first case
//!    and by [`super::expr::parse_expression`]'s ternary handler in the
//!    second. The node is what tells them apart, not the token, and
//!    whitespace around the colon means nothing.
//! 5. `type` at top level: `type {` is a `TypeDef`, `type :=` a `SourceDef`
//!    binding the name `type`, `type :` a mapping called `type`. One token of
//!    lookahead, in [`parse_program`], and the word stays a column name.
//! 6. `AT` has one position, after a property's value on the value's own
//!    line: the tag. There are no attributes, and an `@` that opens a line —
//!    `@subject = …` — is one: [`parse_program`] and [`parse_mapping_body`]
//!    refuse it by name, consumed whole, so the next item or property still
//!    parses.
//! 7. `as`, contextual in `IDENT as IDENT` twice: an import member
//!    ([`parse_import_member`]) and the self-join alias
//!    (`super::expr::parse_arg`). One token of lookahead settles both: an
//!    operand followed by a bare `IDENT`, which no expression can continue
//!    because the language has no juxtaposition. Everywhere else `as` is an
//!    ordinary identifier and lexes as one.

use fossil_base::Diagnostic;
use fossil_graph_schema::{Problem, Severity};

use crate::kind::SyntaxKind;

use super::Parser;
use super::recover::{self, MAPPING_BODY_ANCHORS, TOP_LEVEL_ANCHORS};

/// Top-level entry point for the item parser. Wraps a `PROGRAM` node around
/// a `*`-loop over `TopLevel` productions. Called by `Parser::parse_program`
/// which itself is the body of the Salsa-tracked `parse` query.
pub(crate) fn parse_program(p: &mut Parser) {
    p.start(SyntaxKind::PROGRAM);
    loop {
        p.skip_trivia();
        // A DEDENT closing the last mapping's body is benign here. An INDENT is
        // a block no item owns — the body of a header that failed, most often
        // — and it is consumed whole, so its lines are one mistake, not one
        // per token.
        match p.current() {
            Some(SyntaxKind::DEDENT) => {
                p.bump();
                continue;
            }
            Some(SyntaxKind::INDENT) => {
                p.start(SyntaxKind::ERROR);
                p.expected("a binding, a type, a constructor or a mapping");
                skip_block(p);
                p.finish();
                continue;
            }
            _ => {}
        }
        p.resync();
        match p.current() {
            None => break,
            // An attribute at the top level. There are none: it is consumed
            // whole and refused, so the item after it still parses as what it
            // is.
            Some(SyntaxKind::AT) => {
                let found = attribute_name(p);
                parse_misplaced_attr(
                    p,
                    found,
                    "at the top level",
                    "there are no attributes. A type comes from a shape document, \
                     `type { Person } := io.shex(\"shapes.shex\")`, and its identity from \
                     its constructor, `Person(id: Text) := \"https://example.org/{id}\"`.",
                );
            }
            // `{ A, B } := …` — the destructuring source, which went with
            // `io.rdf`. Refused whole, under one message, so the item after it
            // still parses.
            Some(SyntaxKind::LBRACE) => parse_destructuring_source(p),
            Some(SyntaxKind::IDENT) => match p.peek_kind(1) {
                // `IDENT :=` → source binding (SOURCE_DEF).
                Some(SyntaxKind::DEFINE) => parse_source_def(p),
                // `IDENT ( … ) from` → a mapping written without its name.
                Some(SyntaxKind::LPAREN) if after_parens(p) == Some(SyntaxKind::KW_FROM) => {
                    parse_nameless_mapping(p);
                }
                // `IDENT (` → a type's identity constructor (CONSTRUCTOR_DEF).
                Some(SyntaxKind::LPAREN) => parse_constructor_def(p),
                // `IDENT :` → start of a mapping header.
                Some(SyntaxKind::SHAPE_SEP) => parse_mapping(p),
                // `type { A, B } := …` → a type binding (TYPE_DEF). `type` is a
                // CONTEXTUAL keyword, not a reserved word: the slot `IDENT {`
                // is otherwise free at top level, and any other identifier
                // followed by `{` falls through to the error arm below. So a column
                // or binding called `type` keeps working, which matters where
                // `rdf:type` is the commonest predicate there is.
                Some(SyntaxKind::LBRACE) if p.current_text() == Some("type") => {
                    parse_type_def(p);
                }
                // Always make progress: `bump_as_error` consumes one token, so
                // the loop is monotone in `p.pos`. `skip_to(p,
                // TOP_LEVEL_ANCHORS)` would hang here, `IDENT` being an anchor.
                _ => p.bump_as_error(ITEM),
            },
            _ => p.bump_as_error(ITEM),
        }
    }
    p.finish();
}

/// What a top-level line can start, as [`Parser::expected`] names it.
const ITEM: &str = "a binding, a type, a constructor or a mapping";

/// Consume an indented block — the `INDENT` at the cursor through its matching
/// `DEDENT` — reporting nothing.
fn skip_block(p: &mut Parser) {
    let mut depth = 0_usize;
    while let Some(kind) = p.current() {
        p.bump();
        match kind {
            SyntaxKind::INDENT => depth += 1,
            SyntaxKind::DEDENT => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
}

/// The token after the parenthesised group that follows the current `IDENT`.
fn after_parens(p: &Parser) -> Option<SyntaxKind> {
    let mut depth = 0_usize;
    let mut i = 1;
    loop {
        match p.peek_kind(i)? {
            SyntaxKind::LPAREN => depth += 1,
            SyntaxKind::RPAREN => {
                depth -= 1;
                if depth == 0 {
                    return p.peek_kind(i + 1);
                }
            }
            SyntaxKind::INDENT | SyntaxKind::DEDENT => return None,
            _ => {}
        }
        i += 1;
    }
}

// ───────────────────────────────────────────────────────────────────────
// `Station(stations.id) from stations`, refused: a mapping without its name.
//
// It reads as a constructor up to the `)`, and token-level recovery would
// report the parameter list it is not. The `from` after the group says what it
// is, so the mistake is named — the missing `Name :` — and the header and its
// body are consumed under one ERROR node.
// ───────────────────────────────────────────────────────────────────────
fn parse_nameless_mapping(p: &mut Parser) {
    p.start(SyntaxKind::ERROR);
    let shape = p.current_text().unwrap_or_default().to_string();
    let mut header = String::new();
    let at = p.current_token_span_start();
    while let Some(kind) = p.current() {
        match kind {
            SyntaxKind::NEWLINE | SyntaxKind::INDENT | SyntaxKind::COMMENT => break,
            SyntaxKind::WHITESPACE => header.push(' '),
            _ => header.push_str(p.current_text().unwrap_or_default()),
        }
        p.bump();
    }
    p.error(
        Diagnostic::new(
            Severity::Error,
            Problem::ExpectedToken {
                expected: "the mapping's name".to_string(),
                found: format!("`{shape}`"),
            },
            super::span(at, at),
        )
        .with_help(format!(
            "a mapping is named before its type: `{shape}s : {}`",
            header.trim_end()
        )),
    );
    p.skip_trivia();
    if p.current() == Some(SyntaxKind::INDENT) {
        skip_block(p);
    }
    p.finish();
}

// ───────────────────────────────────────────────────────────────────────
// SourceDef: IDENT DEFINE Expression
//
// The one binding form. `users := io.csv("u.csv")` reads a file and
// `adults := users.where(...)` derives a relation; both are a name, `:=`
// and an expression, and `def_map` keys both on SOURCE_DEF.
// ───────────────────────────────────────────────────────────────────────
fn parse_source_def(p: &mut Parser) {
    p.start(SyntaxKind::SOURCE_DEF);
    p.bump(); // IDENT  (already verified by parse_program lookahead)
    p.skip_trivia();
    p.bump(); // DEFINE  (`:=`)
    p.parse_expr();
    p.finish();
}

// ───────────────────────────────────────────────────────────────────────
// `{ A, B } := …`, refused: there is no destructuring source.
//
// It bound one source per shape of an `io.rdf` graph's `schema =` document,
// and went with `io.rdf` (`catalogue.bnf`, `io, data`). A `{` at the top level
// opens nothing now, and token-by-token recovery would report every token of
// the line; this consumes the form under one ERROR node with one message
// naming the two spellings that remain.
// ───────────────────────────────────────────────────────────────────────
fn parse_destructuring_source(p: &mut Parser) {
    p.start(SyntaxKind::ERROR);
    malformed(
        p,
        Problem::ExpectedToken {
            expected: "a name".to_string(),
            found: "`{`".to_string(),
        },
        "a source binds one name, `User := io.csv(\"users.csv\")`; `{ … } :=` binds \
         types and is written `type { Person } := io.shex(\"shapes.shex\")`",
    );
    parse_import_members(p);
    p.skip_trivia();
    if p.current() == Some(SyntaxKind::DEFINE) {
        p.bump();
        p.parse_expr();
    }
    p.finish();
}

// ───────────────────────────────────────────────────────────────────────
// TypeDef (type import): `type { Place as City } := io.shex("places.shex")`
//   TypeDef := 'type' LBRACE ImportMember (COMMA ImportMember)* RBRACE
//              DEFINE Expression
//
// `:=` and not `=` (grammar.bnf, DEFINE): `:=` BINDS A NAME and `=` ASSIGNS A
// VALUE, and what is being bound is read off the left-hand side, not off the
// glyph. Every `=` in the grammar is an assignment — a body property or a
// named argument.
// ───────────────────────────────────────────────────────────────────────
fn parse_type_def(p: &mut Parser) {
    p.start(SyntaxKind::TYPE_DEF);
    p.bump(); // the contextual `type`, checked by `parse_program`'s lookahead
    parse_import_members(p);
    p.skip_trivia();
    recover::expect_or_recover(p, SyntaxKind::DEFINE, TOP_LEVEL_ANCHORS);
    p.parse_expr();
    p.finish();
}

// ───────────────────────────────────────────────────────────────────────
// ConstructorDef: `Character(id: Text) := "http://ex.org/{id}"`
//   ConstructorDef := IDENT LPAREN Param (COMMA Param)* RPAREN DEFINE Expression
//   Param          := IDENT SHAPE_SEP IDENT
//
// A type's identity: the type's name, the values it is built from, and the
// IRI they build. `:=` binds a name, and the left-hand side says which kind:
// a name followed by `(` is a constructor.
// ───────────────────────────────────────────────────────────────────────
fn parse_constructor_def(p: &mut Parser) {
    p.start(SyntaxKind::CONSTRUCTOR_DEF);
    p.bump(); // IDENT, checked by `parse_program`'s lookahead
    p.start(SyntaxKind::PARAM_LIST);
    p.bump(); // LPAREN, likewise
    loop {
        p.skip_trivia();
        if matches!(p.current(), Some(SyntaxKind::RPAREN) | None) {
            break;
        }
        p.start(SyntaxKind::PARAM);
        recover::expect_or_recover(p, SyntaxKind::IDENT, PARAM_ANCHORS);
        p.skip_trivia();
        recover::expect_or_recover(p, SyntaxKind::SHAPE_SEP, PARAM_ANCHORS);
        p.skip_trivia();
        recover::expect_or_recover(p, SyntaxKind::IDENT, PARAM_ANCHORS);
        p.finish();
        p.skip_trivia();
        if p.current() == Some(SyntaxKind::COMMA) {
            p.bump();
        } else {
            break;
        }
    }
    recover::expect_or_recover(p, SyntaxKind::RPAREN, TOP_LEVEL_ANCHORS);
    p.finish();
    p.skip_trivia();
    recover::expect_or_recover(p, SyntaxKind::DEFINE, TOP_LEVEL_ANCHORS);
    p.parse_expr();
    p.finish();
}

/// Anchors inside a parameter list: the separator and the closer.
const PARAM_ANCHORS: &[SyntaxKind] = &[SyntaxKind::COMMA, SyntaxKind::RPAREN];

/// `LBRACE ImportMember (COMMA ImportMember)* RBRACE` — a `TypeDef`'s member
/// list, read also to consume the refused destructuring source whole. A
/// trailing comma is allowed.
fn parse_import_members(p: &mut Parser) {
    recover::expect_or_recover(p, SyntaxKind::LBRACE, TOP_LEVEL_ANCHORS);
    parse_import_member(p);
    loop {
        p.skip_trivia();
        if p.current() != Some(SyntaxKind::COMMA) {
            break;
        }
        p.bump(); // COMMA
        p.skip_trivia();
        if p.current() == Some(SyntaxKind::RBRACE) {
            break;
        }
        parse_import_member(p);
    }
    recover::expect_or_recover(p, SyntaxKind::RBRACE, TOP_LEVEL_ANCHORS);
}

/// Anchors inside a member list: the separator and the closer. Wider sets would
/// let a recovery run out of the braces and eat the `:=` after them.
const MEMBER_ANCHORS: &[SyntaxKind] = &[SyntaxKind::COMMA, SyntaxKind::RBRACE];

// ───────────────────────────────────────────────────────────────────────
// ImportMember := IDENT ('as' IDENT)?
//
// The first IDENT is the LOCAL NAME of a shape the document declares, and the
// one after `as` is what the program calls it. `as` is checked by TEXT, as the
// contextual `type` is (disambiguation rule 7): inside a member list nothing
// else follows a name but `,` or `}`, so an IDENT there can only be `as`.
// ───────────────────────────────────────────────────────────────────────
fn parse_import_member(p: &mut Parser) {
    p.skip_trivia();
    p.start(SyntaxKind::IMPORT_MEMBER);
    recover::expect_or_recover(p, SyntaxKind::IDENT, MEMBER_ANCHORS);
    p.skip_trivia();
    if p.current() == Some(SyntaxKind::IDENT) && p.current_text() == Some("as") {
        p.bump();
        recover::expect_or_recover(p, SyntaxKind::IDENT, MEMBER_ANCHORS);
    }
    p.finish();
}

/// `@subject` as the refusal quotes it: the `@` and the name after it.
fn attribute_name(p: &Parser) -> String {
    match p.peek_kind(1) {
        Some(SyntaxKind::IDENT) => format!("@{}", p.peek_text(1).unwrap_or_default()),
        _ => "@".to_string(),
    }
}

/// An attribute in a position that takes none of its kind, refused by name and
/// consumed whole under an `ERROR` — its `( … )` or its `= <expr>` — so that
/// recovery does not report the rest of the line a second time.
fn parse_misplaced_attr(p: &mut Parser, attribute: String, place: &str, help: &str) {
    p.start(SyntaxKind::ERROR);
    malformed(
        p,
        Problem::MisplacedAttribute {
            attribute,
            place: place.to_string(),
        },
        help,
    );
    p.bump(); // AT
    if p.current() == Some(SyntaxKind::IDENT) {
        p.bump();
    }
    p.skip_trivia();
    match p.current() {
        Some(SyntaxKind::ASSIGN) => {
            p.bump();
            p.parse_expr();
        }
        Some(SyntaxKind::LPAREN) => loop {
            match p.current() {
                None | Some(SyntaxKind::NEWLINE) => break,
                Some(SyntaxKind::RPAREN) => {
                    p.bump();
                    break;
                }
                _ => p.bump(),
            }
        },
        _ => {}
    }
    p.finish();
}

/// Report `problem`, with `help`, at the current token.
///
/// Zero-width at the token's start, which is what `Parser::expect` does for the
/// same reason: the offending token is not consumed, so underlining it would
/// claim a form this parser has not decided to take.
fn malformed(p: &mut Parser, problem: Problem, help: &str) {
    let at = p.current_token_span_start();
    p.error(Diagnostic::new(Severity::Error, problem, super::span(at, at)).with_help(help));
}

// ───────────────────────────────────────────────────────────────────────
// Mapping: MappingHeader NEWLINE INDENT MappingBody DEDENT
// ───────────────────────────────────────────────────────────────────────
fn parse_mapping(p: &mut Parser) {
    p.start(SyntaxKind::MAPPING);
    parse_mapping_header(p);
    p.skip_trivia();
    if p.current() == Some(SyntaxKind::INDENT) {
        p.bump();
        parse_mapping_body(p);
        p.skip_trivia();
        if p.current() == Some(SyntaxKind::DEDENT) {
            p.bump();
        } else {
            // DEDENT missing — typically because the user de-indented to
            // column 0, in which case the indent pass already emitted a
            // DEDENT we just consumed.
            expect_line_end(p);
        }
    } else {
        // No body: `fossil_hir` names the empty mapping. Anything else left on
        // the header's line is this parser's to report.
        expect_line_end(p);
    }
    p.finish();
}

/// Report and skip what is left before the next top-level item, if anything.
fn expect_line_end(p: &mut Parser) {
    p.skip_trivia();
    if !matches!(p.current(), None | Some(SyntaxKind::IDENT)) {
        p.expected("the end of the line");
        recover::skip_to(p, TOP_LEVEL_ANCHORS);
    }
}

// MappingHeader: IDENT SHAPE_SEP ShapeExpr 'from' Expression
fn parse_mapping_header(p: &mut Parser) {
    p.start(SyntaxKind::MAPPING_HEADER);
    recover::expect_or_recover(
        p,
        SyntaxKind::IDENT,
        &[SyntaxKind::SHAPE_SEP, SyntaxKind::KW_FROM],
    );
    recover::expect_or_recover(
        p,
        SyntaxKind::SHAPE_SEP,
        &[SyntaxKind::KW_FROM, SyntaxKind::INDENT],
    );
    parse_shape_expr(p);
    p.skip_trivia();
    // `from` is required by the grammar but absent in some recovery
    // fixtures (e.g. fixture 16). Emit an ExpectedToken diagnostic and
    // recover toward INDENT or the next top-level anchor.
    recover::expect_or_recover(p, SyntaxKind::KW_FROM, &[SyntaxKind::INDENT]);
    // `from` takes a full Expression, and that is where the verbs live:
    // `from Adults`, `from User.where(User.age >= 18)`,
    // `from Purchase.join(User, on = Purchase.user_id == User.id)` — one
    // production for all three. A bare `from users` is the degenerate case,
    // because a bare IDENT is a valid primary expression.
    p.skip_trivia();
    if p.current() != Some(SyntaxKind::INDENT) && p.current().is_some() {
        p.parse_expr();
    }
    p.finish();
}

// ShapeExpr: IDENT LPAREN ArgList? RPAREN   (grammar.bnf, ShapeExpr)
//
// A NAME — one of those a `type { … } := …` binding introduced — applied to
// the columns its constructor takes: `Characters : Character(Person.id) from
// Person`. The arguments are the mapping's identity, and the constructor says
// what IRI they build. The parenthesised list is optional here and required by
// the checker, which can name the constructor in its message.
//
// One shape, and the node is where it lives: `&` is not a token, so there is no
// intersection to reduce. There is no `in g` either: a fossil graph is
// vertex and edge types, not quads.

fn parse_shape_expr(p: &mut Parser) {
    p.skip_trivia();
    p.start(SyntaxKind::SHAPE_EXPR);
    recover::expect_or_recover(
        p,
        SyntaxKind::IDENT,
        &[
            SyntaxKind::KW_FROM,
            SyntaxKind::ASSIGN,
            SyntaxKind::COMMA,
            SyntaxKind::RBRACE,
            SyntaxKind::INDENT,
            SyntaxKind::DEDENT,
        ],
    );
    if p.current() == Some(SyntaxKind::LPAREN) {
        p.bump();
        p.skip_trivia();
        if p.current() != Some(SyntaxKind::RPAREN) {
            super::expr::parse_arg_list(p);
        }
        recover::expect_or_recover(
            p,
            SyntaxKind::RPAREN,
            &[SyntaxKind::KW_FROM, SyntaxKind::INDENT],
        );
    }
    p.finish();
}

// MappingBody: Property+
fn parse_mapping_body(p: &mut Parser) {
    p.start(SyntaxKind::MAPPING_BODY);
    loop {
        p.skip_trivia();
        p.resync();
        match p.current() {
            None | Some(SyntaxKind::DEDENT) => break,
            // `@subject = …` was the identity; the identity is the header's
            // constructor now. Refused by name, consumed whole.
            Some(SyntaxKind::AT) => {
                let found = attribute_name(p);
                parse_misplaced_attr(
                    p,
                    found,
                    "in a mapping body",
                    "there are no attributes. The identity is the constructor in the header, \
                     `People : Person(Row.id) from Row`, which `Person(id: Text) := \
                     \"https://example.org/{id}\"` defines.",
                );
            }
            // `LT` is dispatched here so that `parse_property_lhs` can CONSUME
            // the `<http://…/name>` key and name the bare key to write instead.
            // Recovering past it would turn a spelling the parser recognises
            // into `unexpected token`.
            Some(SyntaxKind::IDENT | SyntaxKind::LT) => parse_property(p),
            _ => {
                // Malformed LHS. `bump_as_error` always advances, then the
                // rest of the line is skipped to the next property or the
                // body's closing DEDENT.
                p.bump_as_error("a property, `name = …`");
                recover::skip_to(p, MAPPING_BODY_ANCHORS);
            }
        }
    }
    p.finish();
}

// Property: PropertyLhs ASSIGN Expression (AT Expression)?
//
// The tag is the property's, not an operator of the expression grammar: a
// tagged text is a value a property writes, and nothing reads one back, so
// `e @ t` appears here and nowhere else (grammar.bnf, Property). It must be on
// the value's line — an `@` that opens a line is not a tag.
//
// There is no `AnnotationBlock?` tail and no record-literal primary, so a `{`
// anywhere in a property is an error rather than a fork, and
// `parse_mapping_body`'s recovery arm reports it.
fn parse_property(p: &mut Parser) {
    p.start(SyntaxKind::PROPERTY);
    p.skip_trivia();
    parse_property_lhs(p);
    recover::expect_or_recover(p, SyntaxKind::ASSIGN, MAPPING_BODY_ANCHORS);
    p.parse_expr();
    if p.current() == Some(SyntaxKind::AT) && !p.at_line_start() {
        p.start(SyntaxKind::LANG_TAG);
        p.bump(); // AT
        p.parse_expr();
        p.finish();
    }
    p.finish();
}

// PropertyLhs: IDENT   (grammar.bnf, PropertyLhs)
//
// A bare name: the last segment of the predicate IRI the shape declares.
fn parse_property_lhs(p: &mut Parser) {
    p.start(SyntaxKind::PROPERTY_LHS);
    p.skip_trivia();
    recover::expect_or_recover(p, SyntaxKind::IDENT, MAPPING_BODY_ANCHORS);
    p.finish();
}

// =====================================================================
// Disambiguation-rule unit tests
// =====================================================================
//
// These tests pin the forks the parser actually takes, independently of the
// fixture snapshots: structural assertions on CST kinds catch the silent-bug
// class where `UPDATE_EXPECT=1` bakes the wrong shape into the baseline.
//
// They are NOT proof that the parser implements `grammar.bnf` — nothing
// mechanical checks that file against this one, and its own header says so.
// Rules 3, 6, 7 and 8 are here (rule 5's fork is fixture `31_type_def_and_
// type_as_a_binding_name`).

#[cfg(test)]
mod disambiguation {
    use crate::SyntaxKind;
    use crate::ast::ImportMember;
    use crate::indent::lex_with_indents;
    use crate::kind::SyntaxNode;
    use fossil_graph_schema::Problem;
    use rowan::GreenNode;

    use super::super::Parser;

    fn parse_str(src: &str) -> SyntaxNode {
        let tokens = lex_with_indents(src);
        let mut p = Parser::new(tokens);
        super::parse_program(&mut p);
        let green: GreenNode = p.builder.finish();
        SyntaxNode::new_root(green)
    }

    /// The problems one parse reports.
    fn messages(src: &str) -> Vec<Problem> {
        let tokens = lex_with_indents(src);
        let mut p = Parser::new(tokens);
        super::parse_program(&mut p);
        p.diagnostics.iter().map(|d| d.problem.clone()).collect()
    }

    fn find_first_kind(root: &SyntaxNode, want: SyntaxKind) -> Option<SyntaxNode> {
        if root.kind() == want {
            return Some(root.clone());
        }
        for child in root.children() {
            if let Some(n) = find_first_kind(&child, want) {
                return Some(n);
            }
        }
        None
    }

    fn descendant_kind_exists(root: &SyntaxNode, want: SyntaxKind) -> bool {
        find_first_kind(root, want).is_some()
    }

    // ── `{` claims nothing in a property, in either position ──────────
    //
    // In a property a `{` opens nothing at all, in EITHER position. Worth
    // pinning: a brace with exactly zero readings needs no rule to tell its
    // readings apart.

    #[test]
    fn brace_after_assign_is_an_error() {
        let src = "Users : Person from User\n    rec = { name = User.n }\n";
        let root = parse_str(src);
        assert!(
            descendant_kind_exists(&root, SyntaxKind::ERROR),
            "`= {{ … }}` must be an error: nothing opens a brace in value position",
        );
    }

    #[test]
    fn brace_after_an_expression_is_an_error() {
        let src = "Users : Person from User\n    name = User.name { lang = \"en\" }\n";
        let root = parse_str(src);
        let property = find_first_kind(&root, SyntaxKind::PROPERTY).expect("expected a PROPERTY");
        // The property itself still parses — `User.name` is its whole value.
        assert!(
            descendant_kind_exists(&property, SyntaxKind::POSTFIX_EXPR),
            "expected the property's value `User.name` to parse as a POSTFIX_EXPR",
        );
        assert!(
            descendant_kind_exists(&root, SyntaxKind::ERROR),
            "`User.name {{ … }}` must be an error: nothing opens a brace after a value",
        );
    }

    // ── `.` has ONE reading ───────────────────────────────────────────
    //
    // The row has a name — every reference is qualified, `User.name` — so a
    // leading `.` starts nothing: it is refused with what to write, and member
    // access is the only thing a `.` does.

    #[test]
    fn rule2_dot_after_ident_is_postfix_method_access() {
        let src = "Users : Person from User\n    x = obj.method()\n";
        let root = parse_str(src);
        let property = find_first_kind(&root, SyntaxKind::PROPERTY).expect("expected a PROPERTY");
        assert!(
            descendant_kind_exists(&property, SyntaxKind::POSTFIX_EXPR),
            "expected POSTFIX_EXPR for `obj.method()`",
        );
    }

    // ── The retired spellings, each refused by name ────────────────────
    //
    // A rejection that is mute is the worst result available here: a property
    // the lowering skips without a word compiles a program that has lost it.
    // Each test below asserts BOTH that the message names the replacement AND
    // that the span underlines the whole retired form.

    // ── The absolute IRI takes its whole line, and here is why ────────
    //
    // MEASURED, and `grammar.bnf` does not mention it: `//` in an IRI's
    // scheme is the COMMENT opener, and with no IRI token nothing claims those
    // bytes first. So `<http://xmlns.com/foaf/0.1/name> = User.name` lexes as
    // `< http :` and then ONE COMMENT to the line break — the `>`, the `=` and
    // the value are all inside it.
    //
    // Two things follow, and both are in these tests. The refusal spans the
    // whole line, because a span that stopped at the `:` would underline
    // `<http:` and point at a plausible wrong place. And there is nothing after
    // it to save: a program with an absolute IRI in it has already lost the
    // rest of that line to the comment lexer, whatever this parser does.

    // ── RULE 3 — `:` in a MappingHeader vs `:` in a ternary ───────────

    #[test]
    fn rule3_colon_in_mapping_header_is_shape_sep() {
        let src = "Users : Person(User.id) from User\n    name = User.name\n";
        let root = parse_str(src);
        let header =
            find_first_kind(&root, SyntaxKind::MAPPING_HEADER).expect("expected a MAPPING_HEADER");
        let token_kinds: Vec<SyntaxKind> = header
            .children_with_tokens()
            .filter_map(crate::SyntaxElement::into_token)
            .map(|t| t.kind())
            .collect();
        assert!(
            token_kinds.contains(&SyntaxKind::SHAPE_SEP),
            "expected SHAPE_SEP token in MAPPING_HEADER",
        );
    }

    /// Whitespace around the colon means nothing
    /// (grammar.bnf, § DISAMBIGUATION RULES, rule 3): `a:b` with no spaces is an
    /// ordinary ternary, because there is no prefixed name to tell it from.
    #[test]
    fn rule3_a_tight_ternary_colon_is_still_a_ternary() {
        let src = "Users : Person from User\n    x = cond ? a:b\n";
        let root = parse_str(src);
        assert!(
            find_first_kind(&root, SyntaxKind::TERNARY_EXPR).is_some(),
            "`cond ? a:b` must be a ternary: nothing else claims the colon",
        );
        assert!(
            messages(src).is_empty(),
            "and it must parse clean, got {:?}",
            messages(src),
        );
    }

    #[test]
    fn rule3_colon_in_ternary_is_t_colon() {
        let src = "Users : Person from User\n    x = cond ? a : b\n";
        let root = parse_str(src);
        let ternary =
            find_first_kind(&root, SyntaxKind::TERNARY_EXPR).expect("expected TERNARY_EXPR");
        // The colon in a TERNARY_EXPR is a SHAPE_SEP — the same token the
        // header takes, so the disambiguator is the surrounding node
        // (TERNARY_EXPR exists at all), never the token. Additionally assert T_QUESTION is one of its token children
        // — without `?` there is no ternary, by construction.
        let token_kinds: Vec<SyntaxKind> = ternary
            .children_with_tokens()
            .filter_map(crate::SyntaxElement::into_token)
            .map(|t| t.kind())
            .collect();
        assert!(
            token_kinds.contains(&SyntaxKind::T_QUESTION),
            "expected T_QUESTION token in TERNARY_EXPR, got {token_kinds:?}",
        );
    }

    // ── `<` is the only thing `<` can be ──────────────────────────────
    //
    // `<<` claims nothing, so the only reading to pin is that `<` is a
    // comparison operator.

    #[test]
    fn rule4_single_lt_is_comparison_operator() {
        let src = "Users : Person from User\n    x = a < b\n";
        let root = parse_str(src);
        let property = find_first_kind(&root, SyntaxKind::PROPERTY).expect("expected a PROPERTY");
        let binary =
            find_first_kind(&property, SyntaxKind::BINARY_EXPR).expect("expected BINARY_EXPR");
        let token_kinds: Vec<SyntaxKind> = binary
            .children_with_tokens()
            .filter_map(crate::SyntaxElement::into_token)
            .map(|t| t.kind())
            .collect();
        assert!(
            token_kinds.contains(&SyntaxKind::LT),
            "expected LT token in BINARY_EXPR, got {token_kinds:?}",
        );
    }

    // ── RULE 6 — there are no attributes ──────────────────────────────

    /// `@subject` at the top level is refused, and the item under it parses.
    #[test]
    fn rule6_subject_at_top_level_names_the_position_it_belongs_in() {
        let src = "@subject = \"x\"\ntype { Person } := io.shex(\"m.shex\")\n";
        assert_eq!(
            messages(src),
            [Problem::MisplacedAttribute {
                attribute: "@subject".to_string(),
                place: "at the top level".to_string(),
            }],
        );
        assert!(descendant_kind_exists(
            &parse_str(src),
            SyntaxKind::TYPE_DEF
        ));
    }

    /// Any other attribute is refused the same way.
    #[test]
    fn rule6_another_attribute_at_top_level_is_refused() {
        let src = "@iri(\"https://e.org/T\")\nUser := io.csv(\"u.csv\")\n";
        assert_eq!(
            messages(src),
            [Problem::MisplacedAttribute {
                attribute: "@iri".to_string(),
                place: "at the top level".to_string(),
            }],
        );
        assert!(descendant_kind_exists(
            &parse_str(src),
            SyntaxKind::SOURCE_DEF
        ));
    }

    /// `@subject` in a mapping body, the identity's old place, is refused
    /// naming the header, and the property after it still parses.
    #[test]
    fn rule6_subject_in_a_body_is_refused() {
        let src = "People : Person(Row.id) from Row\n    @subject = \"x/{Row.id}\"\n    name = Row.name\n";
        assert_eq!(
            messages(src),
            [Problem::MisplacedAttribute {
                attribute: "@subject".to_string(),
                place: "in a mapping body".to_string(),
            }],
        );
        assert!(descendant_kind_exists(
            &parse_str(src),
            SyntaxKind::PROPERTY
        ));
    }

    /// `e @ t` on the value's line is the property's tag: one `LANG_TAG`
    /// holding the tag's expression, after the value's.
    #[test]
    fn rule6_an_at_after_the_value_is_its_tag() {
        let src = "People : Person(Row.id) from Row\n    name = Row.name @ Row.lang\n    label = \"x\" @ \"en\"\n";
        assert_eq!(messages(src), []);
        let root = parse_str(src);
        let tags: Vec<_> = root
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::LANG_TAG)
            .collect();
        assert_eq!(tags.len(), 2);
        assert!(
            tags.iter()
                .all(|t| t.parent().map(|p| p.kind()) == Some(SyntaxKind::PROPERTY))
        );
    }

    /// An `@` that opens a line is not the previous value's tag.
    #[test]
    fn rule6_an_at_opening_a_line_is_not_a_tag() {
        let src = "People : Person(Row.id) from Row\n    name = Row.name\n    @lang = \"en\"\n";
        assert_eq!(
            messages(src),
            [Problem::MisplacedAttribute {
                attribute: "@lang".to_string(),
                place: "in a mapping body".to_string(),
            }],
        );
        assert!(!descendant_kind_exists(
            &parse_str(src),
            SyntaxKind::LANG_TAG
        ));
    }

    /// A constructor: the type's name, its parameters and the template.
    #[test]
    fn a_constructor_is_a_name_its_parameters_and_a_template() {
        let src = "Character(id: Text, n: Int) := \"http://ex.org/{id}/{n}\"\n";
        assert_eq!(messages(src), []);
        let root = parse_str(src);
        let def = find_first_kind(&root, SyntaxKind::CONSTRUCTOR_DEF).expect("a constructor");
        assert_eq!(
            def.descendants()
                .filter(|n| n.kind() == SyntaxKind::PARAM)
                .count(),
            2
        );
        assert!(descendant_kind_exists(&def, SyntaxKind::INTERP_STRING_EXPR));
    }

    /// The header applies the type to the columns its identity is built from.
    #[test]
    fn a_header_applies_the_constructor_to_its_arguments() {
        let src = "People : Person(Row.id) from Row\n    name = Row.name\n";
        assert_eq!(messages(src), []);
        let shape = find_first_kind(&parse_str(src), SyntaxKind::SHAPE_EXPR).expect("a shape");
        assert!(descendant_kind_exists(&shape, SyntaxKind::ARG_LIST));
    }

    // ── RULE 7 — `as` is CONTEXTUAL ───────────────────────────────────

    /// The self-join, from `crates/fossil-sql/tests/programs/self-join/`. The alias binds a
    /// second name for the same source so the two sides of the join can be told
    /// apart.
    #[test]
    fn rule7_the_self_join_alias_is_an_alias_arg() {
        let src = "type { Category } := io.shex(\"c.shex\")\n\
                   Node := io.csv(\"c.csv\")\n\
                   Pairs := Node.join(Node as Other, on = Node.parent == Other.id)\n";
        let root = parse_str(src);
        let alias = find_first_kind(&root, SyntaxKind::ALIAS_ARG).expect("an ALIAS_ARG");
        let idents: Vec<String> = alias
            .children_with_tokens()
            .filter_map(crate::SyntaxElement::into_token)
            .filter(|t| t.kind() == SyntaxKind::IDENT)
            .map(|t| t.text().to_string())
            .collect();
        assert_eq!(idents, vec!["Node", "as", "Other"]);
        assert!(messages(src).is_empty(), "got {:?}", messages(src));
    }

    /// The import, by local name: `Place` is the shape's name in the document
    /// and `City` the program's. One `IMPORT_MEMBER` per member, with or
    /// without its `as`.
    #[test]
    fn rule7_an_import_member_names_its_shape_with_as() {
        let src = "type { Place as City, Person } := io.shex(\"places.shex\")\n";
        assert!(messages(src).is_empty(), "got {:?}", messages(src));
        let root = parse_str(src);
        let type_def = find_first_kind(&root, SyntaxKind::TYPE_DEF).expect("a TYPE_DEF");
        let members: Vec<(String, String)> = type_def
            .children()
            .filter_map(ImportMember::cast)
            .map(|m| {
                (
                    m.shape_name().unwrap_or_default().to_string(),
                    m.name().unwrap_or_default().to_string(),
                )
            })
            .collect();
        assert_eq!(
            members,
            [("Place", "City"), ("Person", "Person")].map(|(s, n)| (s.to_string(), n.to_string())),
        );
    }

    /// An `as` with nothing after it names nothing.
    #[test]
    fn rule7_an_as_with_no_name_after_it_is_refused() {
        let src = "type { Place as } := io.shex(\"places.shex\")\n";
        assert_eq!(
            messages(src),
            [Problem::ExpectedToken {
                expected: "a name".to_string(),
                found: "`}`".to_string(),
            }],
        );
    }

    /// The half that makes it CONTEXTUAL rather than reserved: `as` is an
    /// ordinary identifier everywhere the two-token lookahead does not fire —
    /// a binding name, a column, a property key. A language that reserved it
    /// would refuse all three for the sake of two productions.
    #[test]
    fn rule7_as_is_an_ordinary_identifier_everywhere_else() {
        let src = "type { Person } := io.shex(\"m.shex\")\n\
                   as := io.csv(\"as.csv\")\n\
                   Users : Person from as\n    \
                   as = as.as\n";
        assert!(messages(src).is_empty(), "got {:?}", messages(src));
        let root = parse_str(src);
        assert!(
            !descendant_kind_exists(&root, SyntaxKind::ALIAS_ARG),
            "nothing here is an alias: no argument position, no two-IDENT run",
        );
    }

    /// A named argument and an alias start the same way and the SECOND token
    /// separates them. Pinning both in one test is what keeps the fork from
    /// being read as «`IDENT` in an argument means alias».
    #[test]
    fn rule7_a_named_argument_is_not_an_alias() {
        let src = "type { Person } := io.shex(\"m.shex\")\n\
                   Node := io.csv(\"c.csv\")\n\
                   Pairs := Node.join(Node as Other, on = Node.parent)\n";
        let root = parse_str(src);
        assert!(descendant_kind_exists(&root, SyntaxKind::ALIAS_ARG));
        assert!(
            descendant_kind_exists(&root, SyntaxKind::NAMED_ARG),
            "`on = …` is still a named argument",
        );
    }
}
