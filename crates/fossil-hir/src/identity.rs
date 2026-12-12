//! The identity of a TYPE — its constructor, one per type, for the whole file.
//!
//! `Character(id: Text) := "http://ex.org/{id}"` says how a `Character` is
//! named: from the values of its parameters, by the template. A mapping header
//! applies it to the columns its rows are identified by, `Characters :
//! Character(Person.id) from Person`, and an edge applies it the same way,
//! `rides = Mount(Person.mount)`. Both are the one form [`HirExpr::Edge`], and
//! both are filled here ([`Constructor::fill`](crate::identity::Constructor::fill)), so the node a mapping writes and
//! the node an edge points at are named by one function.
//!
//! # What makes a constructor one
//!
//! The paper's Definition "Constructor" (`eswc2027-fossil/drafts/core.tex`),
//! checked by [`check_constructors`](crate::identity::check_constructors):
//!
//! - its parameters are typed by a primitive, never `Float` — whose `0.0` and
//!   `-0.0` are equal and whose `NaN` is equal to nothing — and never a
//!   `LangText`, which is a value a program writes and not one it reads;
//! - its template names each parameter once, in the order they are declared,
//!   and holds nothing else in a hole;
//! - between two holes there is a character the IRI-safe encoding always
//!   escapes, so where one value ends and the next begins is never ambiguous.
//!
//! Together they make the constructor injective: two different tuples of values
//! name two different nodes. A type has one constructor, which is what turns an
//! edge from a guess into a lookup.
//!
//! # Two queries, and the split is about spans
//!
//! [`constructors`](crate::identity::constructors) holds the table and reports nothing; [`check_constructors`](crate::identity::check_constructors)
//! reports. The table carries no span, so an edit that shifts bytes leaves it
//! equal and every mapping that reads it validates instead of re-running. Only
//! the check reads spans, and nothing per-mapping reads the check.

use fossil_base::{Diagnostic, Diagnostics, SourceFile};
use fossil_graph_schema::{Primitive, Problem, Severity, Span};
use fossil_syntax::{SyntaxKind, SyntaxNode};
use smol_str::SmolStr;

use crate::def_map::def_map;
use crate::lower::{HirExpr, InterpolationPart};

/// One parameter of a constructor: its name and the primitive it takes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct Param {
    pub name: SmolStr,
    /// `None` when the written type names no primitive an identity is built
    /// from; [`check_constructors`] says so.
    pub ty: Option<Primitive>,
}

/// A type's constructor.
#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct Constructor {
    /// The type's name as the program uses it.
    pub type_name: SmolStr,
    /// The shape IRI that name binds, or empty when it binds none.
    pub shape_iri: SmolStr,
    pub params: Vec<Param>,
    /// The template, its holes `HirExpr::FieldRef` of the parameters.
    pub template: HirExpr,
}

impl Constructor {
    /// How many values it takes.
    #[must_use]
    pub const fn arity(&self) -> usize {
        self.params.len()
    }

    /// The template with each parameter replaced by its argument, by NAME.
    ///
    /// Each argument is the hole's finished value: `Mount(Person.mount)` puts
    /// `Person.mount` where `{id}` is, and nothing else of the defining side is
    /// re-applied to it. `None` when `args` is not one per parameter; the
    /// caller reports it, because only the caller has the span of the call.
    #[must_use]
    pub fn fill(&self, args: &[HirExpr]) -> Option<HirExpr> {
        if args.len() != self.arity() {
            return None;
        }
        let value = |name: &str| {
            self.params
                .iter()
                .position(|p| p.name == name)
                .map(|i| args[i].clone())
        };
        Some(match &self.template {
            HirExpr::Interpolation(parts) => HirExpr::Interpolation(
                parts
                    .iter()
                    .map(|part| match part {
                        InterpolationPart::Hole(HirExpr::FieldRef(name)) => {
                            InterpolationPart::Hole(
                                value(name).unwrap_or_else(|| HirExpr::FieldRef(name.clone())),
                            )
                        }
                        other => other.clone(),
                    })
                    .collect(),
            ),
            other => other.clone(),
        })
    }
}

/// Every constructor of the file, in written order.
#[salsa::tracked(debug)]
pub struct Constructors<'db> {
    #[returns(ref)]
    pub constructors: Vec<Constructor>,
}

impl<'db> Constructors<'db> {
    /// THE constructor of a type, by the name the program gives it: the
    /// first, and [`check_constructors`] refuses a second.
    ///
    /// By NAME and not by shape IRI, because the name is what the
    /// constructor and every application of it write: a document that bound
    /// nothing leaves the identity still spelled, and its absence is reported
    /// once, where the type is imported.
    #[must_use]
    pub fn named(self, db: &'db dyn fossil_base::Db, type_name: &str) -> Option<Constructor> {
        self.constructors(db)
            .iter()
            .find(|c| c.type_name == type_name)
            .cloned()
    }
}

/// The [`Constructors`] of one file.
#[salsa::tracked(returns(copy))]
#[allow(clippy::elidable_lifetime_names)] // explicit 'db documents the locked query surface
pub fn constructors<'db>(db: &'db dyn fossil_base::Db, file: SourceFile) -> Constructors<'db> {
    let mut sink = Diagnostics::new();
    let table = read(db, file, &mut sink)
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    Constructors::new(db, table)
}

/// What is wrong with the file's constructors, file-absolute.
///
/// Nothing per-mapping may call this: it reads spans, which move on every edit.
#[salsa::tracked(returns(ref))]
pub fn check_constructors(db: &dyn fossil_base::Db, file: SourceFile) -> Vec<Diagnostic> {
    let dm = def_map(db, file);
    let mut sink = Diagnostics::new();
    let read = read(db, file, &mut sink);
    let mut seen: Vec<&SmolStr> = Vec::new();
    for (c, node) in &read {
        let at = crate::def_map::item_span(node);
        let name_at = first_ident_span(node).unwrap_or(at);
        let mut refuse = |problem: Problem, at: Span, help: Option<String>| {
            let d = Diagnostic::new(Severity::Error, problem, at).file_absolute();
            sink.push(match help {
                Some(h) => d.with_help(h),
                None => d,
            });
        };
        if c.shape_iri.is_empty() {
            let (problem, help) = crate::lower::unbound_shape_problem(db, dm, &c.type_name);
            refuse(problem, name_at, help);
        }
        if seen.contains(&&c.type_name) {
            refuse(
                Problem::DuplicateConstructor {
                    shape: c.type_name.to_string(),
                },
                name_at,
                Some("a type is named one way: keep one constructor".to_string()),
            );
        } else {
            seen.push(&c.type_name);
        }
        for (param, written) in c.params.iter().zip(written_types(node)) {
            if param.ty.is_none() {
                refuse(
                    Problem::InvalidParameterType {
                        parameter: param.name.to_string(),
                        written: written.0,
                        types: identity_types().map(|p| p.to_string()).collect(),
                    },
                    written.1,
                    Some(
                        "a `Float` names one value two ways (`0.0`, `-0.0`) and a `LangText` \
                         is written, never read"
                            .to_string(),
                    ),
                );
            }
        }
        if let Err(reason) = injective(c) {
            refuse(
                Problem::NotInjective {
                    constructor: c.type_name.to_string(),
                    reason,
                },
                at,
                Some(
                    "a template names each parameter once, in order, and puts a `/`, `#`, `?` \
                     or another character an IRI escapes between two of them"
                        .to_string(),
                ),
            );
        }
    }
    sink.into_vec()
}

/// The primitives a parameter may take.
fn identity_types() -> impl Iterator<Item = Primitive> {
    Primitive::ALL
        .into_iter()
        .filter(|p| !matches!(p, Primitive::Float | Primitive::LangText))
}

/// Every `CONSTRUCTOR_DEF` of the file, read, beside its node. What the
/// template's lowering reports goes into `sink`, file-absolute.
fn read(
    db: &dyn fossil_base::Db,
    file: SourceFile,
    sink: &mut Diagnostics,
) -> Vec<(Constructor, SyntaxNode)> {
    let dm = def_map(db, file);
    let types: Vec<SmolStr> = dm.types(db).iter().map(|t| t.name.clone()).collect();
    let root = fossil_syntax::parse(db, file).root(db).syntax();
    root.children()
        .filter(|n| n.kind() == SyntaxKind::CONSTRUCTOR_DEF)
        .filter_map(|node| {
            let type_name = SmolStr::from(first_ident(&node)?.text());
            let params = node
                .children()
                .find(|c| c.kind() == SyntaxKind::PARAM_LIST)
                .into_iter()
                .flat_map(|list| list.children().filter(|c| c.kind() == SyntaxKind::PARAM))
                .filter_map(|param| {
                    let mut idents = idents(&param);
                    let name = SmolStr::from(idents.next()?.text());
                    let ty = idents
                        .next()
                        .and_then(|t| Primitive::from_name(t.text()))
                        .filter(|p| identity_types().any(|q| q == *p));
                    Some(Param { name, ty })
                })
                .collect();
            let mut lowering = Diagnostics::new();
            let template = node
                .children()
                .find(|c| c.kind() == SyntaxKind::EXPR)
                .and_then(|e| crate::lower::lower_expr(db, &mut lowering, &e, &types))
                .unwrap_or_else(|| HirExpr::StringLit(SmolStr::default()));
            for d in lowering.into_vec() {
                sink.push(d.file_absolute());
            }
            let shape_iri = dm.lookup_type(db, type_name.as_str()).unwrap_or_default();
            Some((
                Constructor {
                    type_name,
                    shape_iri,
                    params,
                    template,
                },
                node,
            ))
        })
        .collect()
}

/// The paper's three conditions on a template, or why it breaks one.
fn injective(c: &Constructor) -> Result<(), String> {
    let mut names: Vec<&SmolStr> = Vec::new();
    for p in &c.params {
        if names.contains(&&p.name) {
            return Err(format!("`{}` is a parameter twice", p.name));
        }
        names.push(&p.name);
    }
    let parts: &[InterpolationPart] = match &c.template {
        HirExpr::Interpolation(parts) => parts,
        HirExpr::StringLit(_) if c.params.is_empty() => return Ok(()),
        HirExpr::StringLit(_) => {
            return Err("its template names none of its parameters".to_string());
        }
        _ => return Err("its template is not a string".to_string()),
    };
    let mut holes: Vec<&SmolStr> = Vec::new();
    let mut separated = true;
    for part in parts {
        match part {
            InterpolationPart::Text(t) => {
                // RFC 3987's `iunreserved`, which the encoding leaves as it is:
                // a separator made only of it could be part of a value.
                if t.chars()
                    .any(|ch| !(ch.is_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~')))
                {
                    separated = true;
                }
            }
            InterpolationPart::Hole(HirExpr::FieldRef(name)) => {
                if !separated {
                    return Err(format!(
                        "nothing an IRI escapes stands between `{}` and `{name}`",
                        holes.last().map_or("", |h| h.as_str())
                    ));
                }
                holes.push(name);
                separated = false;
            }
            InterpolationPart::Hole(_) => {
                return Err(
                    "a hole holds an expression, and a hole holds one parameter".to_string()
                );
            }
        }
    }
    if holes != names {
        return Err(format!(
            "its holes are {}, and they are its parameters, each once, in order",
            if holes.is_empty() {
                "none".to_string()
            } else {
                holes
                    .iter()
                    .map(|h| format!("`{h}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
    }
    Ok(())
}

fn idents(node: &SyntaxNode) -> impl Iterator<Item = fossil_syntax::SyntaxToken> {
    node.children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .filter(|t| t.kind() == SyntaxKind::IDENT)
}

fn first_ident(node: &SyntaxNode) -> Option<fossil_syntax::SyntaxToken> {
    idents(node).next()
}

fn token_span(t: &fossil_syntax::SyntaxToken) -> Span {
    let r = t.text_range();
    Span::new(u32::from(r.start()), u32::from(r.end()))
}

fn first_ident_span(node: &SyntaxNode) -> Option<Span> {
    first_ident(node).map(|t| token_span(&t))
}

/// Each parameter's written type and its span, in order.
fn written_types(node: &SyntaxNode) -> Vec<(String, Span)> {
    node.children()
        .find(|c| c.kind() == SyntaxKind::PARAM_LIST)
        .into_iter()
        .flat_map(|list| list.children().filter(|c| c.kind() == SyntaxKind::PARAM))
        .map(|param| {
            idents(&param).nth(1).map_or_else(
                || (String::new(), crate::def_map::item_span(&param)),
                |t| (t.text().to_string(), token_span(&t)),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fossil_base::test_support::db_with_document;

    const DOC: &str = "shape http://ex.org/Character\nshape http://ex.org/Mount\n";

    fn problems(src: &str) -> Vec<Problem> {
        let (db, file) = db_with_document(
            &format!("type {{ Character, Mount }} := io.shex(\"q.shex\")\n{src}"),
            "q.shex",
            DOC,
        );
        check_constructors(&db, file)
            .iter()
            .map(|d| d.problem.clone())
            .collect()
    }

    fn reason(src: &str) -> String {
        match problems(src).as_slice() {
            [Problem::NotInjective { reason, .. }] => reason.clone(),
            other => panic!("expected one NotInjective, got {other:?}"),
        }
    }

    #[test]
    fn a_constructor_is_read_and_fills_by_parameter() {
        let (db, file) = db_with_document(
            "type { Character } := io.shex(\"q.shex\")\n\
             Character(a: Text, b: Int) := \"http://ex.org/{a}/{b}\"\n",
            "q.shex",
            DOC,
        );
        assert!(check_constructors(&db, file).is_empty());
        let c = constructors(&db, file)
            .named(&db, "Character")
            .expect("the constructor");
        assert_eq!(c.arity(), 2);
        let col = |c: &str| HirExpr::ColumnRef {
            binding: "Row".into(),
            column: c.into(),
        };
        assert_eq!(
            c.fill(&[col("x"), col("y")]),
            Some(HirExpr::Interpolation(vec![
                InterpolationPart::Text("http://ex.org/".into()),
                InterpolationPart::Hole(col("x")),
                InterpolationPart::Text("/".into()),
                InterpolationPart::Hole(col("y")),
            ]))
        );
        assert_eq!(c.fill(&[col("x")]), None);
    }

    #[test]
    fn a_float_or_a_lang_text_parameter_is_refused() {
        for ty in ["Float", "LangText", "Number"] {
            let all = problems(&format!("Character(a: {ty}) := \"http://ex.org/{{a}}\"\n"));
            assert!(
                matches!(all.as_slice(), [Problem::InvalidParameterType { written, .. }] if written == ty),
                "{ty}: {all:?}"
            );
        }
    }

    #[test]
    fn a_template_names_each_parameter_once_in_order() {
        assert!(
            reason("Character(a: Text, b: Text) := \"http://ex.org/{b}/{a}\"\n")
                .contains("in order")
        );
        assert!(
            reason("Character(a: Text, b: Text) := \"http://ex.org/{a}\"\n").contains("each once")
        );
        assert!(reason("Character(a: Text) := \"http://ex.org/{a}/{a}\"\n").contains("each once"));
        assert!(
            reason("Character(a: Text) := \"http://ex.org/{str.lower(a)}\"\n")
                .contains("one parameter")
        );
        assert!(
            reason("Character(a: Text, a: Text) := \"http://ex.org/{a}/{a}\"\n").contains("twice")
        );
    }

    #[test]
    fn two_holes_are_separated_by_a_character_an_iri_escapes() {
        assert!(
            reason("Character(a: Text, b: Text) := \"http://ex.org/{a}-{b}\"\n")
                .contains("escapes")
        );
        assert!(problems("Character(a: Text, b: Text) := \"http://ex.org/{a}/{b}\"\n").is_empty());
        assert!(problems("Character(a: Text, b: Text) := \"http://ex.org/{a};{b}\"\n").is_empty());
    }

    #[test]
    fn a_type_has_one_constructor() {
        let all = problems(
            "Character(a: Text) := \"http://ex.org/{a}\"\n\
             Character(a: Text) := \"http://ex.org/c/{a}\"\n",
        );
        assert_eq!(
            all,
            [Problem::DuplicateConstructor {
                shape: "Character".into()
            }]
        );
    }

    #[test]
    fn a_constructor_of_no_type_is_refused() {
        let all = problems("Horse(a: Text) := \"http://ex.org/{a}\"\n");
        assert!(
            matches!(all.as_slice(), [Problem::UnknownShape { .. }]),
            "{all:?}"
        );
    }
}
