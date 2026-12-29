//! Hand-rolled recursive-descent parser building a lossless rowan CST.
//!
//! The Salsa-tracked entry point is [`parse`]; it wraps the parser internals
//! and returns a [`Cst`] whose `root` accessor yields the [`SyntaxNode`].
//!
//! # What this parser accepts
//!
//! ```text
//! Program       := TopLevel*
//! TopLevel      := SourceDef | TypeDef | ConstructorDef | Mapping
//! SourceDef     := IDENT DEFINE Expression
//! TypeDef       := 'type' LBRACE ImportMember (COMMA ImportMember)* RBRACE
//!                  DEFINE Expression
//! ImportMember  := IDENT ('as' IDENT)?
//! ConstructorDef:= IDENT LPAREN Param (COMMA Param)* RPAREN DEFINE Expression
//! Param         := IDENT SHAPE_SEP IDENT
//! Mapping       := MappingHeader INDENT MappingBody DEDENT
//! MappingHeader := IDENT SHAPE_SEP ShapeExpr KW_FROM Expression
//! ShapeExpr     := IDENT (LPAREN ArgList? RPAREN)?   ← the grammar requires
//!                                                      the arguments
//! MappingBody   := Property*                         ← the grammar says
//!                                                      `Property+`
//! Property      := PropertyLhs ASSIGN Expression
//! PropertyLhs   := IDENT
//! ```
//!
//! The two looser productions are marked inline above: a header without its
//! constructor's arguments and an empty body are facts about a mapping that
//! `fossil_hir` reports with the mapping's name in the message. Everything else
//! in the table above is the specification verbatim.
//!
//! Expressions are the Pratt sub-parser in [`expr`]; its own header carries the
//! accounting for `|>`.

use rowan::{GreenNode, GreenNodeBuilder, Language};

use crate::indent::{LexedToken, lex_with_indents};
use crate::kind::{FossilLang, SyntaxKind, SyntaxNode};

pub(crate) mod expr;
pub(crate) mod items;
pub(crate) mod recover;

use fossil_base::Diagnostic;
use fossil_graph_schema::{Problem, Severity, Span};

/// Salsa-storable handle to a parsed CST.
///
/// Wraps a [`rowan::GreenNode`] (which is `Send + Sync` thanks to its internal
/// `Arc`) and reconstructs the red [`SyntaxNode`] view on demand via
/// [`CstRoot::syntax`]. This is the canonical rust-analyzer / ruff-db / ty
/// pattern: green trees are the storage layer; red trees are recreated
/// cheaply per access.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CstRoot {
    green: GreenNode,
}

impl CstRoot {
    #[must_use]
    pub const fn new(green: GreenNode) -> Self {
        Self { green }
    }

    /// Reconstruct the red [`SyntaxNode`] view. Cheap (`Arc::clone` internally).
    #[must_use]
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    /// Direct access to the underlying [`GreenNode`] for callers that need it.
    #[must_use]
    pub const fn green(&self) -> &GreenNode {
        &self.green
    }
}

/// Salsa-tracked CST handle. Construct via [`parse`].
///
/// Carries a `'db` lifetime tying it to the [`fossil_base::Db`] it was parsed
/// from; downstream queries (HIR lowering, etc.) consume it as `Cst<'db>`.
#[salsa::tracked(debug)]
pub struct Cst<'db> {
    #[returns(ref)]
    pub root: CstRoot,
    /// What the parser could not make sense of, file-absolute.
    #[returns(ref)]
    pub diagnostics: Vec<fossil_base::Diagnostic>,
}

/// Parse `file` into a lossless CST. Salsa-tracked: re-parsing the same file
/// is a memo hit; mutating `file.text(db)` invalidates and re-parses.
///
/// This signature is locked. New diagnostics go into [`Cst::diagnostics`],
/// never into a wider return type.
#[salsa::tracked(returns(copy))]
pub fn parse(db: &dyn fossil_base::Db, file: fossil_base::SourceFile) -> Cst<'_> {
    let text = file.text(db);
    let tokens = lex_with_indents(text);
    let mut parser = Parser::new(tokens);
    parser.parse_program();
    // `.file_absolute()` and not the default frame: `parse` is FILE-keyed, so a
    // parse error's span is a file offset by construction. Left in the default
    // `MappingRelative`, a host rebases it by some mapping's own start and the
    // caret points somewhere else in the file, or past its end.
    let diagnostics = std::mem::take(&mut parser.diagnostics);
    let green = parser.builder.finish();
    Cst::new(db, CstRoot::new(green), diagnostics)
}

// =====================================================================
// Internal recursive-descent parser
// =====================================================================

pub(crate) struct Parser {
    tokens: Vec<LexedToken>,
    pos: usize,
    pub(crate) builder: GreenNodeBuilder<'static>,
    /// Parser-internal diagnostic queue. Drained by the wrapping `parse()`
    /// Salsa query into [`Cst::diagnostics`] after CST construction. Public to `super::recover` and
    /// `super::items` so the recovery helpers can push diagnostics without
    /// going through a `impl Parser { … }` shim per call site.
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// Panic mode: an error was reported and the parser has not yet reached a
    /// line that starts an item or a property. See [`Parser::error`].
    recovering: bool,
}

impl Parser {
    pub(crate) fn new(tokens: Vec<LexedToken>) -> Self {
        Self {
            tokens,
            pos: 0,
            builder: GreenNodeBuilder::new(),
            diagnostics: Vec::new(),
            recovering: false,
        }
    }

    /// Kind of the token at `pos`, or `None` at EOF. Does NOT skip trivia.
    pub(crate) fn current(&self) -> Option<SyntaxKind> {
        self.tokens.get(self.pos).map(|t| t.kind)
    }

    /// Emit the current token into the green-tree builder and advance.
    pub(crate) fn bump(&mut self) {
        if let Some(t) = self.tokens.get(self.pos) {
            self.builder.token(FossilLang::kind_to_raw(t.kind), &t.text);
            self.pos += 1;
        }
    }

    /// Skip over WHITESPACE/NEWLINE/COMMENT tokens (emitting them into the
    /// green tree to keep the CST lossless).
    ///
    /// `ERROR` is NOT in that set and must never join it. An `ERROR` token is
    /// either the indent pass's inconsistent dedent or a byte the lexer had no
    /// rule for; skipping it as trivia would put the byte in the tree and the
    /// diagnostic nowhere, which is the bug this parser had until the lexer
    /// stopped dropping those bytes altogether.
    pub(crate) fn skip_trivia(&mut self) {
        while matches!(
            self.current(),
            Some(SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMENT)
        ) {
            self.bump();
        }
    }

    /// Whether a `NEWLINE` lies between the last token emitted and the
    /// current one — the current token opens a line.
    pub(crate) fn at_line_start(&self) -> bool {
        self.tokens[..self.pos]
            .iter()
            .rev()
            .take_while(|t| {
                matches!(
                    t.kind,
                    SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMENT
                )
            })
            .any(|t| t.kind == SyntaxKind::NEWLINE)
    }

    /// The text of the current non-trivia token. `None` at EOF.
    ///
    /// Only contextual keywords need this: `type` is NOT reserved (it is a
    /// plausible column name in a language whose
    /// commonest predicate is `rdf:type`), so `type {` is told from any other
    /// `IDENT {` by the identifier's spelling and nothing else.
    pub(crate) fn current_text(&self) -> Option<&str> {
        let mut i = self.pos;
        while let Some(t) = self.tokens.get(i) {
            if !matches!(
                t.kind,
                SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMENT
            ) {
                return Some(t.text.as_str());
            }
            i += 1;
        }
        None
    }

    /// The byte range of the current non-trivia token. `None` at EOF.
    pub(crate) fn current_range(&self) -> Option<std::ops::Range<usize>> {
        self.peek(0).map(|t| t.range.clone())
    }

    /// Where the last token emitted into the tree ends; `0` before the first.
    pub(crate) fn prev_end(&self) -> usize {
        self.pos
            .checked_sub(1)
            .and_then(|i| self.tokens.get(i))
            .map_or(0, |t| t.range.end)
    }

    /// Lookahead at `offset` non-trivia tokens past `pos`. Returns `None` at EOF.
    pub(crate) fn peek_kind(&self, offset: usize) -> Option<SyntaxKind> {
        self.peek(offset).map(|t| t.kind)
    }

    /// The TEXT of the token `offset` non-trivia tokens ahead.
    ///
    /// [`Parser::current_text`] is `peek_text(0)` and both exist for the same
    /// reason: a contextual keyword is told from an identifier by its spelling
    /// and nothing else. `current_text` covers `type` at the start of an item;
    /// this one covers `as`, which is contextual in the MIDDLE of a form —
    /// `Node as Other` — and a declaration's name, which follows the `type`
    /// the parser has not consumed yet.
    pub(crate) fn peek_text(&self, offset: usize) -> Option<&str> {
        self.peek(offset).map(|t| t.text.as_str())
    }

    /// The `offset`-th non-trivia token past `pos`, or `None` at EOF.
    fn peek(&self, offset: usize) -> Option<&LexedToken> {
        let mut depth = 0;
        let mut i = self.pos;
        while let Some(t) = self.tokens.get(i) {
            if !matches!(
                t.kind,
                SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMENT
            ) {
                if depth == offset {
                    return Some(t);
                }
                depth += 1;
            }
            i += 1;
        }
        None
    }

    pub(crate) fn start(&mut self, kind: SyntaxKind) {
        self.builder.start_node(FossilLang::kind_to_raw(kind));
    }

    pub(crate) fn finish(&mut self) {
        self.builder.finish_node();
    }

    /// Record a checkpoint into the green-tree builder. Used by the Pratt
    /// expression sub-parser (`parser::expr`) to wrap an already-emitted
    /// sub-tree (the LHS atom) inside an infix/postfix composite node.
    pub(crate) fn checkpoint(&self) -> rowan::Checkpoint {
        self.builder.checkpoint()
    }

    /// Start a node retroactively at `cp`, wrapping every token / node
    /// emitted between the checkpoint and now.
    pub(crate) fn start_at(&mut self, cp: rowan::Checkpoint, kind: SyntaxKind) {
        self.builder
            .start_node_at(cp, FossilLang::kind_to_raw(kind));
    }

    /// Eat the current token if it is `kind`; otherwise report it as
    /// [`Self::expected`] and consume it under an `ERROR` node.
    ///
    /// For the delimiter-bounded slots of [`expr`], which have no anchor set
    /// worth naming. Everywhere else [`recover::expect_or_recover`] leaves the
    /// offending token for the caller's recovery.
    pub(crate) fn expect(&mut self, kind: SyntaxKind) {
        self.skip_trivia();
        if self.current() == Some(kind) {
            self.bump();
        } else {
            self.expected(kind.describe());
            self.start(SyntaxKind::ERROR);
            self.bump();
            self.finish();
        }
    }

    /// Consume the current token under an `ERROR` node, reporting it as
    /// [`Self::expected`] — or, when it is a byte no lexer rule matched, as
    /// [`Problem::UnknownCharacter`], since there is no token to name.
    ///
    /// It ALWAYS consumes one token, which is what keeps a loop that calls it
    /// monotone in `pos` (see [`recover::skip_to`]).
    pub(crate) fn bump_as_error(&mut self, expected: &str) {
        match self.peek(0) {
            Some(t) if t.kind == SyntaxKind::ERROR && !t.text.is_empty() => {
                let problem = Problem::UnknownCharacter {
                    character: t.text.clone(),
                };
                let span = span(t.range.start, t.range.end);
                self.error(Diagnostic::new(Severity::Error, problem, span));
            }
            _ => self.expected(expected),
        }
        self.skip_trivia();
        self.start(SyntaxKind::ERROR);
        self.bump();
        self.finish();
    }

    /// Report that `expected` should stand where the current token does:
    /// «expected `:`, found `.`», rustc's wording (`rustc_parse`,
    /// `Parser::expected_one_of_not_found`). `expected` is what a reader writes
    /// — a quoted token or a production in words — never a [`SyntaxKind`] name.
    pub(crate) fn expected(&mut self, expected: &str) {
        let problem = Problem::ExpectedToken {
            expected: expected.to_string(),
            found: self.found(),
        };
        let at = self.current_token_span_start();
        self.error(Diagnostic::new(Severity::Error, problem, span(at, at)));
    }

    /// The current token as a reader sees it: its text, quoted, or what it is
    /// when it has none.
    fn found(&self) -> String {
        self.peek(0).map_or_else(
            || SyntaxKind::EOF.describe().to_string(),
            |t| match t.kind {
                SyntaxKind::INDENT | SyntaxKind::DEDENT => t.kind.describe().to_string(),
                _ => format!("`{}`", t.text),
            },
        )
    }

    /// Report a parse error — once per item or property.
    ///
    /// Panic mode (Aho, Lam, Sethi & Ullman, *Compilers*, §4.1.4; rustc's
    /// parser does the same by returning `Err` up to the item): after one error
    /// the parser keeps building the tree but reports nothing more until
    /// [`Self::resync`] at the next line that starts an item or a property.
    /// Every token recovery skips after a mistake is a consequence of it, and
    /// reporting each one is how one missing `:` became a dozen
    /// «unexpected token»s.
    pub(crate) fn error(&mut self, diagnostic: Diagnostic) {
        if !self.recovering {
            self.diagnostics.push(diagnostic.file_absolute());
            self.recovering = true;
        }
    }

    /// Leave panic mode if the current token opens a line: a new item or a new
    /// property is a new chance to be wrong, and its error is not a cascade.
    pub(crate) fn resync(&mut self) {
        let mut before = self.tokens[..self.pos].iter().rev().map(|t| t.kind);
        let opens_line = loop {
            match before.next() {
                None => break true,
                Some(SyntaxKind::WHITESPACE | SyntaxKind::COMMENT) => {}
                Some(k) => {
                    break matches!(
                        k,
                        SyntaxKind::NEWLINE | SyntaxKind::INDENT | SyntaxKind::DEDENT
                    );
                }
            }
        };
        if opens_line {
            self.recovering = false;
        }
    }

    /// Byte-offset start of the current non-trivia token, or end-of-input
    /// span at EOF.
    pub(crate) fn current_token_span_start(&self) -> usize {
        // Walk forward over trivia to find the current real token, mirroring
        // `current()` / `peek_kind(0)` semantics. If nothing remains, fall
        // back to the end of the input (well-defined for EOF diagnostics).
        let mut i = self.pos;
        while let Some(t) = self.tokens.get(i) {
            if !matches!(
                t.kind,
                SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMENT
            ) {
                return t.range.start;
            }
            i += 1;
        }
        self.tokens.last().map_or(0, |t| t.range.end)
    }

    // --- top-level -------------------------------------------------------
    //
    // Every per-item recursive-descent rule lives in `super::items`, not here.
    // `Parser::parse_program` stays as a thin shim so the unit tests inside
    // this module (and the `parse_text` helper) keep one entry point.

    fn parse_program(&mut self) {
        items::parse_program(self);
    }

    // --- expressions -----------------------------------------------------
    //
    // Expression parsing is delegated to the Pratt sub-parser in
    // `parser::expr` (Crafting Interpreters Ch. 17).
    // The item parser keeps a thin `parse_expr` wrapper that wraps the
    // expression in an `EXPR` node, because callers like `parse_property`
    // locate the right-hand side by that outer node kind.

    pub(crate) fn parse_expr(&mut self) {
        self.start(SyntaxKind::EXPR);
        self.skip_trivia();
        expr::parse_expression(self, 0);
        self.finish();
    }
}

/// A byte range as the [`Span`] a [`Diagnostic`] carries.
pub(crate) fn span(start: usize, end: usize) -> Span {
    Span::new(
        u32::try_from(start).unwrap_or(u32::MAX),
        u32::try_from(end).unwrap_or(u32::MAX),
    )
}

// =====================================================================
// Parser tests (unit-level — full integration test in lib.rs)
// =====================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_text(input: &str) -> SyntaxNode {
        let tokens = lex_with_indents(input);
        let mut p = Parser::new(tokens);
        p.parse_program();
        SyntaxNode::new_root(p.builder.finish())
    }

    fn diagnose_text(input: &str) -> Vec<fossil_graph_schema::Problem> {
        let tokens = lex_with_indents(input);
        let mut p = Parser::new(tokens);
        p.parse_program();
        p.diagnostics.into_iter().map(|d| d.problem).collect()
    }

    /// And `prefix` is an ordinary identifier again
    /// (grammar.bnf, § RESERVED KEYWORDS): the
    /// refusal above is triggered by the SHAPE of the line, not by the word. A
    /// word reserved for a form the language does not have costs every program
    /// that wanted it as a column name.
    #[test]
    fn prefix_is_still_a_usable_binding_name() {
        let root = parse_text("prefix := io.csv(\"p.csv\")\n");
        let kinds: Vec<_> = root.children().map(|c| c.kind()).collect();
        assert_eq!(kinds, vec![SyntaxKind::SOURCE_DEF]);
        assert!(diagnose_text("prefix := io.csv(\"p.csv\")\n").is_empty());
    }

    #[test]
    fn parses_source_def_with_dotted_callee() {
        let root = parse_text("users := io.csv(\"users.csv\")\n");
        let kinds: Vec<_> = root.children().map(|c| c.kind()).collect();
        assert_eq!(kinds, vec![SyntaxKind::SOURCE_DEF]);
    }

    #[test]
    fn parses_mapping_with_two_properties() {
        let input = "Users : Person(User.id) from User\n    name = User.name\n    age = User.age\n";
        let root = parse_text(input);
        let mapping = root
            .children()
            .find(|n| n.kind() == SyntaxKind::MAPPING)
            .expect("expected a MAPPING child");
        let body = mapping
            .children()
            .find(|n| n.kind() == SyntaxKind::MAPPING_BODY)
            .expect("expected a MAPPING_BODY child");
        let props: Vec<_> = body
            .children()
            .filter(|n| n.kind() == SyntaxKind::PROPERTY)
            .collect();
        assert_eq!(props.len(), 2);
    }
}
