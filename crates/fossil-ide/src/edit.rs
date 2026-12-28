//! **A change a person asks for, as edits fossil checks and applies** — [`edit_schema`] and
//! [`apply_edits`].
//!
//! A [`ProgramEdit`] names a TYPE's field (`Station.name`), never a mapping, and fossil applies
//! it to every mapping of that type: a host that edited mappings would have to pick them, and the
//! measured failure of picking was leaving one out (`quita lo eléctrico` edited `Stations` and
//! forgot `Rides`). Each action is named by its effect, not by the syntax that spells it, because
//! a model reads the name: `language` says the text already IS in that language, where `lang`
//! read as «translate to».
//!
//! [`edit_schema`] is the JSON Schema of a [`ProgramEdit`] for one program, each branch holding
//! only the names the program has there — the fields of a type's shape, the columns its mappings
//! read — as completion offers them. A model held to it (`Output.object` in the AI SDK, a JSON
//! Schema grammar in the engine) cannot write a name fossil does not know.
//!
//! [`apply_edits`] answers the LSP `TextEdit`s that make the change, and the program they give.
//! What it refuses ([`Refused`]) is what no text could make: a name the program does not have,
//! two edits of one field, a column no mapping of the type reads. Everything else — a column of
//! the wrong primitive, a template hole that is no parameter — is the checker's, which reads the
//! edited program as it reads any other: the host asks it for the diagnostics of the text, and
//! both answers go back to whoever proposed the edit.
//!
//! The derived schema is the vocabulary's one statement: the narrowed one is it with `enum`s put
//! in, never a second description of the actions, so a field added to [`Edit`] reaches the model
//! with no edit here.

use std::collections::{BTreeMap, BTreeSet};

use fossil_base::SourceFile;
use fossil_graph_schema::{Primitive, Problem};
use fossil_hir::def_map::{MappingLoc, def_map, mapping_nodes};
use fossil_hir::shapes::{inner_primitive, resolve_target_shape};
use fossil_hir::ty::TyKind;
use fossil_syntax::ast::{Mapping, Property};
use fossil_syntax::name::{escape, spell};
use fossil_syntax::{SyntaxKind, SyntaxNode};
use lsp_types::TextEdit;
use rowan::{TextRange, TextSize};
use schemars::JsonSchema;
use schemars::r#gen::SchemaSettings;
use schemars::schema::{RootSchema, Schema, SchemaObject, SingleOrVec};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::position::{line_index, range};

/// What the person wants, and the edits that make it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProgramEdit {
    /// One sentence: what the person wants, in their words. Written before the edits, so the
    /// reader sees the interpretation above the diff before accepting it.
    pub meaning: String,
    /// The edits, each to one type.
    #[schemars(length(min = 1, max = 4))]
    pub edits: Vec<Edit>,
}

/// One edit, to every mapping of one type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Edit {
    /// The field takes its value from this column: adds the field, or changes the column it reads.
    Read {
        /// `Type.field`.
        field: String,
        /// `Source.column`.
        column: String,
    },
    /// The field is no longer filled.
    Drop {
        /// `Type.field`.
        field: String,
    },
    /// The field points to another thing, identified by this column.
    Link {
        /// `Type.field`.
        field: String,
        /// `Source.column`.
        column: String,
    },
    /// The text in this field IS ALREADY written in this language. It tags the text; it never
    /// translates it.
    Language {
        /// `Type.field`.
        field: String,
        /// A BCP 47 language tag, such as `en` or `es`.
        language: String,
    },
    /// Keep only the rows where the column compares to the value.
    Keep {
        /// The type.
        #[serde(rename = "type")]
        type_name: String,
        /// `Source.column`.
        column: String,
        op: Op,
        /// The value, as written.
        value: String,
    },
    /// The IRI template of the type: its parameters written as `{name}`.
    Iri {
        /// The type.
        #[serde(rename = "type")]
        type_name: String,
        template: String,
    },
}

/// A comparison, as the language spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Op {
    #[serde(rename = "==")]
    Eq,
    #[serde(rename = "!=")]
    Ne,
    #[serde(rename = "<")]
    Lt,
    #[serde(rename = "<=")]
    Le,
    #[serde(rename = ">")]
    Gt,
    #[serde(rename = ">=")]
    Ge,
}

impl Op {
    const fn spelled(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
        }
    }
}

/// What [`apply_edits`] answers: the edits to the file, and the program they give.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Edited {
    #[schemars(with = "Vec<crate::wire::TextEditSchema>")]
    pub text_edits: Vec<TextEdit>,
    pub text: String,
}

/// An edit fossil refuses, and why. `edit` counts from zero in the order the edits were given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Refused {
    pub edit: usize,
    pub problem: Problem,
}

/// The JSON Schema of a [`ProgramEdit`] to `file`: [`Edit`]'s derived schema, each action's
/// branch repeated per type with its names narrowed to what that type has. A type offers `read`
/// for its shape's fields that are no link, `drop` for the ones a mapping writes, `link` for the
/// ones that point to one type the program declares, `language` for the language-tagged ones,
/// `keep` over the columns its mappings read and `iri` when the program writes its constructor.
/// A type with no mapping offers nothing: there is nowhere to apply an edit.
///
/// A `RootSchema` and not a `serde_json::Value`, because its properties keep the order
/// [`ProgramEdit`] declares (`schemars`' `preserve_order`) and a model decodes it in that order;
/// serialise it, and the JSON keeps it.
///
/// # Panics
///
/// If the derived schema is not the object with an `edits` array of `oneOf` arms that `schemars`
/// derives for [`ProgramEdit`].
#[must_use]
pub fn edit_schema(db: &dyn fossil_base::Db, file: SourceFile) -> RootSchema {
    let program = Program::read(db, file);
    let settings = SchemaSettings::draft2019_09().with(|s| {
        s.inline_subschemas = true;
        s.meta_schema = None;
    });
    let mut root = settings
        .into_generator()
        .into_root_schema_for::<ProgramEdit>();
    let edits = object(
        root.schema
            .object()
            .properties
            .get_mut("edits")
            .expect("`edits`"),
    );
    let items = match edits.array().items.as_mut().expect("`edits` has items") {
        SingleOrVec::Single(items) => object(items),
        SingleOrVec::Vec(_) => panic!("`edits` is an array of one item schema"),
    };
    let arms = items
        .subschemas()
        .one_of
        .take()
        .expect("`Edit` is the oneOf of its arms");
    let names = |xs: &mut dyn Iterator<Item = String>| -> Option<Vec<Value>> {
        let set: BTreeSet<String> = xs.collect();
        (!set.is_empty()).then(|| set.into_iter().map(Value::String).collect())
    };
    let mut branches = Vec::new();
    for ty in program.types.values() {
        if ty.mappings.is_empty() {
            continue;
        }
        let field = |pick: &dyn Fn(&Field) -> bool| {
            names(
                &mut ty
                    .fields
                    .iter()
                    .filter(|f| pick(f))
                    .map(|f| format!("{}.{}", ty.name, f.name)),
            )
        };
        let columns = names(&mut ty.columns().into_iter());
        let this = Some(vec![Value::String(ty.name.clone())]);
        let written: BTreeSet<&str> = ty
            .mappings
            .iter()
            .flat_map(|m| m.written.keys().map(String::as_str))
            .collect();
        for arm in &arms {
            let mut branch = arm.clone();
            let properties = &mut object(&mut branch).object().properties;
            let action = object(
                properties
                    .get_mut("action")
                    .expect("every arm names its action"),
            )
            .enum_values
            .as_ref()
            .and_then(|v| v.first())
            .and_then(Value::as_str)
            .expect("one action per arm")
            .to_string();
            let narrowed: Vec<(&str, Option<Vec<Value>>)> = match action.as_str() {
                "read" => vec![
                    ("field", field(&|f| f.target.is_none())),
                    ("column", columns.clone()),
                ],
                "drop" => vec![("field", field(&|f| written.contains(f.name.as_str())))],
                "link" => vec![
                    ("field", field(&|f| f.target.is_some())),
                    ("column", columns.clone()),
                ],
                "language" => vec![("field", field(&|f| f.tagged))],
                "keep" => vec![("type", this.clone()), ("column", columns.clone())],
                "iri" => vec![("type", ty.constructor.and_then(|_| this.clone()))],
                other => unreachable!("an action with no narrowing: {other}"),
            };
            if narrowed.iter().any(|(_, v)| v.is_none()) {
                continue;
            }
            for (key, values) in narrowed {
                object(properties.get_mut(key).expect("the arm has the property")).enum_values =
                    values;
            }
            branches.push(branch);
        }
    }
    items.subschemas().any_of = Some(branches);
    root
}

/// The object form of a derived schema, which every schema `schemars` derives here is.
fn object(schema: &mut Schema) -> &mut SchemaObject {
    match schema {
        Schema::Object(object) => object,
        Schema::Bool(_) => panic!("a derived schema is an object"),
    }
}

/// The text edits that make `edits` to `file`, and the program they give — or every edit fossil
/// refuses, and no text edit at all: a change is applied whole or not.
///
/// # Errors
///
/// Every [`Refused`] edit, in the order given.
pub fn apply_edits(
    db: &dyn fossil_base::Db,
    file: SourceFile,
    edits: &[Edit],
) -> Result<Edited, Vec<Refused>> {
    let program = Program::read(db, file);
    let text = file.text(db);
    let mut out = Out::default();
    let mut refused = Vec::new();
    let mut touched = BTreeSet::new();
    for (i, edit) in edits.iter().enumerate() {
        // An edit given twice is one edit: the two give the same program, so neither contradicts
        // the other, and refusing the pair sends a model that pads its list (Qwen3 4B under
        // `WebLLM`'s grammar wrote every edit twice) back with nothing to fix. Two edits of one
        // thing that differ still conflict below.
        if edits[..i].contains(edit) {
            continue;
        }
        let target = match edit {
            Edit::Read { field, .. }
            | Edit::Drop { field }
            | Edit::Link { field, .. }
            | Edit::Language { field, .. } => field.clone(),
            Edit::Iri { type_name, .. } => format!("{type_name} IRI"),
            Edit::Keep { .. } => String::new(),
        };
        if !target.is_empty() && !touched.insert(target.clone()) {
            refused.push(Refused {
                edit: i,
                problem: Problem::EditConflict { target },
            });
            continue;
        }
        if let Err(problem) = program.apply(text, edit, &mut out) {
            refused.push(Refused { edit: i, problem });
            continue;
        }
        // An edit the program already says is no change: a host would announce a diff with nothing
        // in it, and a model that answered a request with it (an IRI template the type already has,
        // for "translate the names into Japanese") is told it did nothing rather than thanked.
        let mut alone = Out::default();
        if program.apply(text, edit, &mut alone).is_ok()
            && alone.into_spans().iter().all(|(r, new_text)| {
                &text[usize::from(r.start())..usize::from(r.end())] == new_text
            })
        {
            refused.push(Refused {
                edit: i,
                problem: Problem::EditUnchanged { edit: label(edit) },
            });
        }
    }
    if !refused.is_empty() {
        return Err(refused);
    }
    let index = line_index(db, file);
    let mut spans = out.into_spans();
    let text_edits = spans
        .iter()
        .map(|(r, new_text)| TextEdit {
            range: range(
                index,
                fossil_graph_schema::Span::new(u32::from(r.start()), u32::from(r.end())),
            ),
            new_text: new_text.clone(),
        })
        .collect();
    spans.sort_by_key(|(r, _)| std::cmp::Reverse(r.start()));
    let mut edited = text.clone();
    for (r, new_text) in spans {
        edited.replace_range(usize::from(r.start())..usize::from(r.end()), &new_text);
    }
    Ok(Edited {
        text_edits,
        text: edited,
    })
}

/// An edit as a problem names it: its action and what it acts on.
fn label(edit: &Edit) -> String {
    match edit {
        Edit::Read { field, column } | Edit::Link { field, column } => {
            format!(
                "{} {field} {column}",
                if matches!(edit, Edit::Read { .. }) {
                    "read"
                } else {
                    "link"
                }
            )
        }
        Edit::Drop { field } => format!("drop {field}"),
        Edit::Language { field, language } => format!("language {field} {language}"),
        Edit::Keep {
            type_name,
            column,
            op,
            value,
        } => format!("keep {type_name} {column} {} {value}", op.spelled()),
        Edit::Iri {
            type_name,
            template,
        } => format!("iri {type_name} {template:?}"),
    }
}

impl Source {
    /// The source a `Name := reader(...)` definition reads, when its value is a call.
    fn of(def: &SyntaxNode) -> Option<Self> {
        let call = def
            .children()
            .find(|c| c.kind() == SyntaxKind::EXPR)?
            .children()
            .find(|c| c.kind() == SyntaxKind::POSTFIX_EXPR)?;
        let rparen = call
            .children_with_tokens()
            .filter_map(rowan::NodeOrToken::into_token)
            .find(|t| t.kind() == SyntaxKind::RPAREN)?;
        let record = call
            .children()
            .find(|c| c.kind() == SyntaxKind::ARG_LIST)
            .into_iter()
            .flat_map(|args| args.children().collect::<Vec<_>>())
            .filter(|a| {
                a.kind() == SyntaxKind::NAMED_ARG && first_ident(a).as_deref() == Some("types")
            })
            .find_map(|a| a.children().find(|c| c.kind() == SyntaxKind::COLUMN_TYPES));
        let Some(record) = record else {
            return Some(Self {
                at: rparen.text_range().start(),
                written: Typed::Absent,
                typed: BTreeMap::new(),
            });
        };
        let entries: Vec<SyntaxNode> = record
            .children()
            .filter(|c| c.kind() == SyntaxKind::COLUMN_TYPE)
            .collect();
        let typed = entries
            .iter()
            .filter_map(|e| {
                let mut idents = e
                    .children_with_tokens()
                    .filter_map(rowan::NodeOrToken::into_token)
                    .filter(|t| t.kind() == SyntaxKind::IDENT);
                let column = idents.next()?;
                let ty = idents.next()?;
                Some((column.text().to_string(), ty.text_range()))
            })
            .collect();
        match entries.last() {
            Some(last) => Some(Self {
                at: last.text_range().end(),
                written: Typed::Entries,
                typed,
            }),
            None => Some(Self {
                at: record
                    .children_with_tokens()
                    .filter_map(rowan::NodeOrToken::into_token)
                    .find(|t| t.kind() == SyntaxKind::LBRACE)?
                    .text_range()
                    .end(),
                written: Typed::Empty,
                typed,
            }),
        }
    }
}

/// The program as the edits see it: each type, with its fields and its mappings.
struct Program {
    types: BTreeMap<String, Type>,
    /// The `Type(...) := "template"` definitions: the template's range, by type.
    constructors: BTreeMap<String, TextRange>,
    /// The `Name := reader(...)` definitions, by name: where a column's type is written.
    sources: BTreeMap<String, Source>,
}

/// Where a source definition's `types = { … }` takes a column's type.
struct Source {
    /// Where a new column type goes: after the last one, inside the braces, or, with no
    /// `types =`, a new argument before the call's `)`.
    at: TextSize,
    /// What the source already says: `types = { … }` with entries, braces with none, or no `types =`.
    written: Typed,
    /// The type a column already has there, by column: the range of its type's name.
    typed: BTreeMap<String, TextRange>,
}

#[derive(Clone, Copy)]
enum Typed {
    Entries,
    Empty,
    Absent,
}

struct Type {
    name: String,
    fields: Vec<Field>,
    mappings: Vec<MappingFacts>,
    constructor: Option<TextRange>,
}

struct Field {
    name: String,
    /// The type a link points to, when the shape says it points to exactly one the program
    /// declares.
    target: Option<String>,
    /// The value is language-tagged text (`rdf:langString`).
    tagged: bool,
    /// The primitive the shape asks of its value, when it asks one.
    primitive: Option<Primitive>,
}

struct MappingFacts {
    /// Its index among the file's mappings.
    index: usize,
    node: Mapping,
    /// `Source.column` for every column in its scope, with the column's primitive.
    columns: BTreeMap<String, Option<Primitive>>,
    /// The properties it writes, by key.
    written: BTreeMap<String, Property>,
}

impl Type {
    fn columns(&self) -> BTreeSet<String> {
        self.mappings
            .iter()
            .flat_map(|m| m.columns.keys().cloned())
            .collect()
    }

    fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }
}

impl Program {
    fn read(db: &dyn fossil_base::Db, file: SourceFile) -> Self {
        let root = fossil_syntax::parse(db, file).root(db).syntax();
        let dm = def_map(db, file);
        let constructors: BTreeMap<String, TextRange> = root
            .children()
            .filter(|n| n.kind() == SyntaxKind::CONSTRUCTOR_DEF)
            .filter_map(|n| {
                let name = first_ident(&n)?;
                let template = n
                    .children()
                    .find(|c| c.kind() == SyntaxKind::EXPR)?
                    .children()
                    .find(|c| {
                        c.kind() == SyntaxKind::INTERP_STRING_EXPR
                            || c.kind() == SyntaxKind::LITERAL_EXPR
                    })?;
                Some((name, template.text_range()))
            })
            .collect();
        let sources = root
            .children()
            .filter(|n| n.kind() == SyntaxKind::SOURCE_DEF)
            .filter_map(|n| Some((first_ident(&n)?, Source::of(&n)?)))
            .collect();
        let mut types: BTreeMap<String, Type> = BTreeMap::new();
        for (index, (node, loc)) in mapping_nodes(&root)
            .zip(dm.mappings(db).iter().copied())
            .enumerate()
        {
            let Some(mapping) = Mapping::cast(node) else {
                continue;
            };
            let Some(name) = mapping
                .header()
                .and_then(|h| h.shape_expr())
                .and_then(|s| s.name())
            else {
                continue;
            };
            let name = name.to_string();
            let ty = types.entry(name.clone()).or_insert_with(|| Type {
                fields: fields_of(db, loc),
                constructor: constructors.get(&name).copied(),
                name,
                mappings: Vec::new(),
            });
            let written = mapping
                .body()
                .into_iter()
                .flat_map(|b| b.properties().collect::<Vec<_>>())
                .filter_map(|p| {
                    let lhs = p
                        .syntax()
                        .children()
                        .find(|c| c.kind() == SyntaxKind::PROPERTY_LHS)?;
                    Some((first_ident(&lhs)?, p))
                })
                .collect();
            ty.mappings.push(MappingFacts {
                index,
                node: mapping,
                columns: columns_of(db, loc),
                written,
            });
        }
        Self {
            types,
            constructors,
            sources,
        }
    }

    fn ty(&self, name: &str) -> Result<&Type, Problem> {
        self.types
            .get(name)
            .ok_or_else(|| Problem::EditUnknownName {
                name: name.to_string(),
                kind: "type".to_string(),
                known: self.types.keys().cloned().collect(),
            })
    }

    /// `Type.field` → the type and the field.
    fn field(&self, written: &str) -> Result<(&Type, &Field), Problem> {
        let unknown = |known: Vec<String>| Problem::EditUnknownName {
            name: written.to_string(),
            kind: "field".to_string(),
            known,
        };
        let (ty, field) = written.split_once('.').ok_or_else(|| unknown(Vec::new()))?;
        let ty = self.ty(ty)?;
        let field = ty.field(field).ok_or_else(|| {
            unknown(
                ty.fields
                    .iter()
                    .map(|f| format!("{}.{}", ty.name, f.name))
                    .collect(),
            )
        })?;
        Ok((ty, field))
    }

    fn apply(&self, text: &str, edit: &Edit, out: &mut Out) -> Result<(), Problem> {
        match edit {
            Edit::Read { field, column } => {
                let (ty, f) = self.field(field)?;
                Self::fill(text, ty, &f.name, column, out, str::to_string)?;
                self.retype(ty, f, column, out);
                Ok(())
            }
            Edit::Link { field, column } => {
                let (ty, f) = self.field(field)?;
                let target = f.target.clone().ok_or_else(|| Problem::EditUnknownName {
                    name: field.clone(),
                    kind: "link".to_string(),
                    known: ty
                        .fields
                        .iter()
                        .filter(|f| f.target.is_some())
                        .map(|f| format!("{}.{}", ty.name, f.name))
                        .collect(),
                })?;
                Self::fill(text, ty, &f.name, column, out, |c| format!("{target}({c})"))
            }
            Edit::Drop { field } => {
                let (ty, f) = self.field(field)?;
                let mut any = false;
                for m in &ty.mappings {
                    if let Some(p) = m.written.get(&f.name) {
                        out.replace(line_of(text, trimmed(p.syntax())), String::new());
                        any = true;
                    }
                }
                any.then_some(()).ok_or_else(|| Problem::EditNowhere {
                    edit: format!("drop {field}"),
                    reason: format!("no mapping of `{}` writes `{}`", ty.name, f.name),
                })
            }
            Edit::Language { field, language } => {
                let (ty, f) = self.field(field)?;
                let tag = format!("\"{}\"", escape(language));
                let mut any = false;
                for m in &ty.mappings {
                    let Some(p) = m.written.get(&f.name) else {
                        continue;
                    };
                    any = true;
                    if let Some(lang) = p
                        .syntax()
                        .children()
                        .find(|c| c.kind() == SyntaxKind::LANG_TAG)
                    {
                        let value = lang
                            .children()
                            .find(|c| c.kind() == SyntaxKind::EXPR)
                            .map_or_else(|| trimmed(&lang), |e| trimmed(&e));
                        out.replace(value, tag.clone());
                    } else if let Some(value) =
                        p.syntax().children().find(|c| c.kind() == SyntaxKind::EXPR)
                    {
                        let end = trimmed(&value).end();
                        out.replace(TextRange::empty(end), format!(" @ {tag}"));
                    }
                }
                any.then_some(()).ok_or_else(|| Problem::EditNowhere {
                    edit: format!("language {field}"),
                    reason: format!("no mapping of `{}` writes `{}`", ty.name, f.name),
                })
            }
            Edit::Keep {
                type_name,
                column,
                op,
                value,
            } => {
                let ty = self.ty(type_name)?;
                let mut any = false;
                for m in &ty.mappings {
                    let Some(primitive) = m.columns.get(column) else {
                        continue;
                    };
                    let Some(from) = m.node.header().and_then(|h| h.source_expr()) else {
                        continue;
                    };
                    any = true;
                    let condition = format!(
                        "{} {} {}",
                        spelled_column(column),
                        op.spelled(),
                        literal(value, *primitive)
                    );
                    out.filter(m.index, trimmed(&from), condition);
                }
                any.then_some(())
                    .ok_or_else(|| Self::nowhere(ty, column, "keep"))
            }
            Edit::Iri {
                type_name,
                template,
            } => {
                let ty = self.ty(type_name)?;
                let at = self
                    .constructors
                    .get(&ty.name)
                    .ok_or_else(|| Problem::EditNowhere {
                        edit: format!("iri {type_name}"),
                        reason: format!("the program writes no constructor for `{}`", ty.name),
                    })?;
                out.replace(*at, interpolated(template));
                Ok(())
            }
        }
    }

    /// `field = value(column)` in every mapping of `ty` that reads `column`: the value replaced
    /// where the field is written, a line added where it is not.
    fn fill(
        text: &str,
        ty: &Type,
        field: &str,
        column: &str,
        out: &mut Out,
        value: impl Fn(&str) -> String,
    ) -> Result<(), Problem> {
        let written = value(&spelled_column(column));
        let mut any = false;
        for m in ty
            .mappings
            .iter()
            .filter(|m| m.columns.contains_key(column))
        {
            any = true;
            if let Some(p) = m.written.get(field) {
                let Some(expr) = p.syntax().children().find(|c| c.kind() == SyntaxKind::EXPR)
                else {
                    continue;
                };
                out.replace(trimmed(&expr), written.clone());
            } else {
                out.add(m, text, field, &written);
            }
        }
        any.then_some(())
            .ok_or_else(|| Self::nowhere(ty, column, "read"))
    }

    /// A `Decimal` field read from a column inferred `Float` reads it as `Decimal`: the
    /// reader is told the column's type (`types = { total_eur: Decimal }`), the one way the
    /// language has to say it, in the same change as the line that reads it, so the diff shows
    /// both and undoing it undoes both. `parse.decimal` takes text, and no function takes a
    /// `Float` to a `Decimal`: a binary64 has no exact decimal to give, and the reader parsing
    /// the file's own digits does. An `Int` column needs nothing (`Int <: Decimal`, the checker's
    /// S-IntDec), and any other mismatch is left for the checker to say.
    fn retype(&self, ty: &Type, f: &Field, column: &str, out: &mut Out) {
        if f.primitive != Some(Primitive::Decimal) {
            return;
        }
        let inferred = ty
            .mappings
            .iter()
            .find_map(|m| m.columns.get(column).copied().flatten());
        if inferred != Some(Primitive::Float) {
            return;
        }
        let Some((binding, name)) = column.split_once('.') else {
            return;
        };
        let Some(source) = self.sources.get(binding) else {
            return;
        };
        match source.typed.get(name) {
            Some(range) => out.replace(*range, "Decimal".to_string()),
            None => out.retype(source, name, "Decimal"),
        }
    }

    fn nowhere(ty: &Type, column: &str, action: &str) -> Problem {
        Problem::EditNowhere {
            edit: format!("{action} {column}"),
            reason: format!(
                "no mapping of `{}` reads `{column}`; they read {}",
                ty.name,
                code_list(&ty.columns())
            ),
        }
    }
}

/// The text edits, gathered so that two edits at one place are one: every line added to a
/// mapping goes in one insertion, and every condition on a mapping's rows in one `from`.
#[derive(Default)]
struct Out {
    replacements: Vec<(TextRange, String)>,
    /// The lines added to each mapping, by its index.
    added: BTreeMap<usize, Added>,
    /// By mapping: its `from`, and the conditions to keep its rows by.
    filters: BTreeMap<usize, (TextRange, Vec<String>)>,
    /// By where they go: what the source already says, and the `column: Type` entries to add.
    retyped: BTreeMap<TextSize, (Typed, Vec<String>)>,
}

/// The lines added to one mapping, written as its own lines are.
struct Added {
    /// Where its last property ends — or its header, with none.
    at: TextSize,
    /// The indent of its properties.
    indent: String,
    /// The column its `=` is aligned at, from the start of a property; 0 where its `=` are not aligned, and a line is written `name = value`.
    assign: usize,
    /// `(field, value)`, in the order the edits gave them.
    lines: Vec<(String, String)>,
}

impl Added {
    fn of(m: &MappingFacts, text: &str) -> Self {
        let spans: Vec<TextRange> = m.written.values().map(|p| trimmed(p.syntax())).collect();
        let (Some(first), Some(last)) = (
            spans.iter().min_by_key(|r| r.start()),
            spans.iter().max_by_key(|r| r.end()),
        ) else {
            let header = m
                .node
                .header()
                .map_or_else(|| m.node.syntax().text_range(), |h| trimmed(h.syntax()));
            return Self {
                at: header.end(),
                indent: "    ".to_string(),
                assign: 0,
                lines: Vec::new(),
            };
        };
        let line_start = text[..usize::from(first.start())]
            .rfind('\n')
            .map_or(0, |i| i + 1);
        // The mapping's own style: its `=` aligned at one column, and the new line aligned with
        // them; or each written `name = value`, and the new line written so. fossil has no
        // formatter to ask, so the lines around are the only convention there is.
        let offsets: BTreeSet<usize> = m
            .written
            .values()
            .filter_map(|p| {
                let eq = p
                    .syntax()
                    .children_with_tokens()
                    .find(|t| t.kind() == SyntaxKind::ASSIGN)?;
                Some(usize::from(
                    eq.text_range().start() - trimmed(p.syntax()).start(),
                ))
            })
            .collect();
        let assign = match offsets.len() {
            1 => offsets.first().copied().unwrap_or(0),
            _ => 0,
        };
        Self {
            at: last.end(),
            indent: text[line_start..usize::from(first.start())].to_string(),
            assign,
            lines: Vec::new(),
        }
    }

    fn lines(&self) -> Vec<String> {
        self.lines
            .iter()
            .map(|(field, value)| {
                let pad = " ".repeat(self.assign.saturating_sub(field.len()).max(1));
                format!("{}{field}{pad}= {value}", self.indent)
            })
            .collect()
    }
}

impl Out {
    fn replace(&mut self, at: TextRange, text: String) {
        self.replacements.push((at, text));
    }

    fn filter(&mut self, mapping: usize, from: TextRange, condition: String) {
        self.filters
            .entry(mapping)
            .or_insert_with(|| (from, Vec::new()))
            .1
            .push(condition);
    }

    fn retype(&mut self, source: &Source, column: &str, ty: &str) {
        let entry = [column, ": ", ty].concat();
        let (_, entries) = self
            .retyped
            .entry(source.at)
            .or_insert_with(|| (source.written, Vec::new()));
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }

    fn add(&mut self, m: &MappingFacts, text: &str, field: &str, value: &str) {
        self.added
            .entry(m.index)
            .or_insert_with(|| Added::of(m, text))
            .lines
            .push((field.to_string(), value.to_string()));
    }

    fn into_spans(self) -> Vec<(TextRange, String)> {
        let mut spans = self.replacements;
        for added in self.added.into_values() {
            let lines = added.lines();
            // The last property is dropped: the lines take its place, rather than go after a
            // line that is no longer there.
            let dropped = spans
                .iter()
                .find(|(r, t)| t.is_empty() && r.start() < added.at && added.at < r.end())
                .map(|(r, _)| r.start());
            spans.push(match dropped {
                Some(start) => (
                    TextRange::empty(start),
                    lines.iter().map(|l| [l.as_str(), "\n"].concat()).collect(),
                ),
                None => (
                    TextRange::empty(added.at),
                    lines.iter().map(|l| ["\n", l.as_str()].concat()).collect(),
                ),
            });
        }
        for (from, conditions) in self.filters.into_values() {
            let filtered: Vec<String> = conditions
                .iter()
                .map(|c| [".where(", c, ")"].concat())
                .collect();
            spans.push((TextRange::empty(from.end()), filtered.concat()));
        }
        for (at, (written, entries)) in self.retyped {
            let entries = entries.join(", ");
            let inserted = match written {
                Typed::Entries => [", ", &entries].concat(),
                Typed::Empty => [" ", &entries, " "].concat(),
                Typed::Absent => [", types = { ", &entries, " }"].concat(),
            };
            spans.push((TextRange::empty(at), inserted));
        }
        spans.sort_by_key(|(r, _)| (r.start(), r.end()));
        spans
    }
}

/// The fields of the shape the mapping at `loc` targets.
fn fields_of(db: &dyn fossil_base::Db, loc: MappingLoc<'_>) -> Vec<Field> {
    let Some(shape) = resolve_target_shape(db, loc) else {
        return Vec::new();
    };
    let dm = def_map(db, loc.file(db));
    let (table, _collisions) = shape.short_names();
    table
        .into_iter()
        .map(|p| {
            let value_ty = shape.constraint_for(&p.iri).and_then(|c| c.value_ty);
            let target = value_ty.and_then(|ty| match ty.kind(db) {
                TyKind::Ref(shapes) if shapes.len() == 1 => {
                    dm.type_of_shape(db, &shapes[0]).map(|t| t.name.to_string())
                }
                _ => None,
            });
            let primitive = value_ty.and_then(|ty| inner_primitive(db, ty));
            Field {
                name: p.name.to_string(),
                target,
                tagged: primitive == Some(Primitive::LangText),
                primitive,
            }
        })
        .collect()
}

/// `Source.column` → its primitive, for every row in the mapping's scope: the checker's walk,
/// so a join's two sides both answer. A scope the checker refuses answers no column.
fn columns_of(
    db: &dyn fossil_base::Db,
    loc: MappingLoc<'_>,
) -> BTreeMap<String, Option<Primitive>> {
    let mut sink = fossil_base::Diagnostics::new();
    let Ok(Some(rows)) = fossil_hir::infer::resolve_source_scope(db, &mut sink, loc) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for row in rows.iter() {
        let Some(TyKind::Record(record)) = row.row.map(|r| r.kind(db)) else {
            continue;
        };
        for field in record.fields(db) {
            out.insert(
                format!("{}.{}", row.binding, field.name),
                inner_primitive(db, field.ty),
            );
        }
    }
    out
}

fn first_ident(node: &SyntaxNode) -> Option<String> {
    node.children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .find(|t| t.kind() == SyntaxKind::IDENT)
        .map(|t| t.text().to_string())
}

/// A node's range without the trivia at either end — the text a person sees as the node.
fn trimmed(node: &SyntaxNode) -> TextRange {
    let mut tokens = node
        .descendants_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .filter(|t| {
            !matches!(
                t.kind(),
                SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMENT
            )
        })
        .map(|t| t.text_range());
    let Some(first) = tokens.next() else {
        return node.text_range();
    };
    let last = tokens.last().unwrap_or(first);
    TextRange::new(first.start(), last.end())
}

/// The whole line(s) `at` is on, with the line break that ends them.
fn line_of(text: &str, at: TextRange) -> TextRange {
    let start = text[..usize::from(at.start())]
        .rfind('\n')
        .map_or(0, |i| i + 1);
    let end = text[usize::from(at.end())..]
        .find('\n')
        .map_or(text.len(), |i| usize::from(at.end()) + i + 1);
    TextRange::new(
        TextSize::from(u32::try_from(start).unwrap_or(u32::MAX)),
        TextSize::from(u32::try_from(end).unwrap_or(u32::MAX)),
    )
}

/// `Source.column`, the column spelled as a member is (`Row."first name"`).
fn spelled_column(column: &str) -> String {
    column.split_once('.').map_or_else(
        || column.to_string(),
        |(source, col)| format!("{source}.{}", spell(col)),
    )
}

/// `value` as a literal of the column's primitive: a number or a boolean as written when it is
/// one, and a string otherwise — the checker says if the comparison does not type.
fn literal(value: &str, primitive: Option<Primitive>) -> String {
    let v = value.trim();
    let number = matches!(
        primitive,
        Some(Primitive::Int | Primitive::Decimal | Primitive::Float)
    ) && v.parse::<f64>().is_ok_and(f64::is_finite);
    let boolean = primitive == Some(Primitive::Bool) && matches!(v, "true" | "false");
    if number || boolean {
        v.to_string()
    } else {
        format!("\"{}\"", escape(v))
    }
}

/// A template as an interpolated string: every `{name}` a hole, and the rest escaped as a string
/// literal escapes it.
fn interpolated(template: &str) -> String {
    let mut out = String::from("\"");
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|c| open + c) else {
            break;
        };
        let hole = &rest[open + 1..close];
        if !fossil_syntax::name::is_bare(hole) {
            out.push_str(&escape(&rest[..=close]));
            rest = &rest[close + 1..];
            continue;
        }
        out.push_str(&escape(&rest[..open]));
        out.push('{');
        out.push_str(hole);
        out.push('}');
        rest = &rest[close + 1..];
    }
    out.push_str(&escape(rest));
    out.push('"');
    out
}

fn code_list(items: &BTreeSet<String>) -> String {
    if items.is_empty() {
        return "none".to_string();
    }
    items
        .iter()
        .map(|i| format!("`{i}`"))
        .collect::<Vec<_>>()
        .join(", ")
}
