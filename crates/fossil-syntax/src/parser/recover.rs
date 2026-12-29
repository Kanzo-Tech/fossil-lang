// See `parser::expr` for the rationale on the redundant_pub_crate allow.
// `parser::recover::skip_to` / `expect_or_recover` / the ANCHOR consts
// are called from sibling submodules (`parser::items`, `parser::expr`), so
// they need `pub(crate)` visibility.
#![allow(clippy::redundant_pub_crate)]

//! Error recovery: anchor-based "bump until we see a known
//! start-of-the-next-thing" recovery. Anchors are kept tiny — Fossil's INDENT/
//! DEDENT layer + the small set of item-leading keywords makes this trivial.
//!
//! Skipping reports nothing. The mistake was reported where it was found
//! ([`Parser::expected`]), and the tokens skipped after it are its consequence,
//! which panic mode ([`Parser::error`]) keeps out of the diagnostics.

use crate::kind::SyntaxKind;

use super::Parser;

/// Token kinds that start a top-level item. After a parse error inside or
/// between items, the parser bumps until it sees one of these (or EOF).
///
/// It is a one-element set: every top-level item starts with an `IDENT`, and
/// `parse_program` re-disambiguates it on the next iteration. A `{` opens the
/// refused destructuring source, which the outer loop consumes whole without
/// needing an anchor.
pub(crate) const TOP_LEVEL_ANCHORS: &[SyntaxKind] = &[SyntaxKind::IDENT];

/// Token kinds that end a property inside a `MAPPING_BODY`: the `DEDENT`
/// closing the body block, or whatever starts the next property (an `IDENT`,
/// or an `@` the parser refuses by name). `peek_kind` skips `NEWLINE` as
/// trivia, so it is no anchor.
pub(crate) const MAPPING_BODY_ANCHORS: &[SyntaxKind] =
    &[SyntaxKind::DEDENT, SyntaxKind::IDENT, SyntaxKind::AT];

/// Consume tokens into an `ERROR` node until the current token is in
/// `anchors` (or EOF), reporting nothing. The anchor itself is NOT consumed.
///
/// # No-progress invariant — CALLER RESPONSIBILITY
///
/// This is a no-op when the current token is already in `anchors`. A caller
/// inside a `loop` that dispatches on the same anchor set must therefore never
/// fall through to it for a kind that is in that set — the loop would re-enter
/// the same arm with the same token forever. Such a caller uses
/// [`Parser::bump_as_error`], which always consumes one token
/// (`items::parse_program` is the canonical example: `IDENT` is in
/// [`TOP_LEVEL_ANCHORS`]).
pub(crate) fn skip_to(p: &mut Parser, anchors: &[SyntaxKind]) {
    p.skip_trivia();
    if at_anchor(p, anchors) {
        return;
    }
    p.start(SyntaxKind::ERROR);
    while !at_anchor(p, anchors) {
        p.bump();
        p.skip_trivia();
    }
    p.finish();
}

/// Like [`Parser::expect`], but on a mismatch it reports
/// [`Parser::expected`], leaves a zero-width `ERROR` marker, and [`skip_to`]s
/// `anchors` WITHOUT consuming an anchor — so the caller's recovery still sees
/// the token it is looking for.
pub(crate) fn expect_or_recover(p: &mut Parser, want: SyntaxKind, anchors: &[SyntaxKind]) {
    p.skip_trivia();
    if p.current() == Some(want) {
        p.bump();
        return;
    }
    p.expected(want.describe());
    p.start(SyntaxKind::ERROR);
    p.finish();
    skip_to(p, anchors);
}

/// `true` iff the current non-trivia token is in `anchors`, OR the stream is
/// at EOF (`None`). EOF is an implicit anchor of every recovery context.
fn at_anchor(p: &Parser, anchors: &[SyntaxKind]) -> bool {
    p.current().is_none_or(|k| anchors.contains(&k))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indent::lex_with_indents;
    use fossil_graph_schema::Problem;

    fn parser(src: &str) -> Parser {
        Parser::new(lex_with_indents(src))
    }

    #[test]
    fn skip_to_stops_at_anchor_and_says_nothing() {
        let mut p = parser("* * users := io.csv(\"u.csv\")");
        p.start(SyntaxKind::PROGRAM);
        skip_to(&mut p, TOP_LEVEL_ANCHORS);
        assert_eq!(p.current(), Some(SyntaxKind::IDENT));
        assert!(p.diagnostics.is_empty());
        p.finish();
    }

    /// The offending token stays for the caller, and the message names both
    /// tokens the way they are written.
    #[test]
    fn expect_or_recover_names_the_tokens_and_keeps_the_offender() {
        let mut p = parser("Foo");
        p.start(SyntaxKind::PROGRAM);
        expect_or_recover(&mut p, SyntaxKind::KW_FROM, &[SyntaxKind::IDENT]);
        assert_eq!(p.current(), Some(SyntaxKind::IDENT));
        assert_eq!(
            p.diagnostics[0].problem,
            Problem::ExpectedToken {
                expected: "`from`".to_string(),
                found: "`Foo`".to_string(),
            }
        );
        p.finish();
    }

    /// Panic mode: the second mismatch in one item is a consequence of the
    /// first, and is not reported.
    #[test]
    fn a_second_mismatch_before_the_next_line_is_not_reported() {
        let mut p = parser("Foo Bar");
        p.start(SyntaxKind::PROGRAM);
        expect_or_recover(&mut p, SyntaxKind::KW_FROM, &[SyntaxKind::IDENT]);
        p.bump();
        expect_or_recover(&mut p, SyntaxKind::KW_FROM, &[SyntaxKind::IDENT]);
        assert_eq!(p.diagnostics.len(), 1);
        p.finish();
    }

    #[test]
    fn expect_or_recover_consumes_on_match() {
        let mut p = parser("Foo");
        p.start(SyntaxKind::PROGRAM);
        expect_or_recover(&mut p, SyntaxKind::IDENT, &[]);
        assert_eq!(p.current(), None, "matching token consumed; stream at EOF");
        assert_eq!(p.diagnostics.len(), 0, "no diagnostic on match");
        p.finish();
    }
}
