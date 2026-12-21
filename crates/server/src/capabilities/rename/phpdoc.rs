//! Collect PHPDoc names from parsed types, leaving prose and literal values intact.

use foldhash::HashSet;
use mago_allocator::LocalArena;
use mago_database::DatabaseReader;
use mago_database::file::FileId;
use mago_phpdoc_syntax::cst::r#type::Type;
use mago_phpdoc_syntax::cst::{AssertPattern, Document, Identifier, TagValue, TemplateTagValue};
use mago_phpdoc_syntax::parser::PHPDocParser;
use mago_span::{Position, Span};
use mago_syntax::token::TokenKind;
use mago_word::Word;

use crate::{Range, Server};

mod bindings;
mod edits;
mod types;

pub(super) use edits::{alias_locations, class_locations};

#[derive(Clone, Copy)]
pub(super) struct Name<'arena> {
    pub identifier: Identifier<'arena>,
    pub kind: NameKind,
}

#[derive(Clone, Copy)]
pub(super) enum NameKind {
    Type { generic: bool },
    Class,
    Variable,
}

impl<'arena> Name<'arena> {
    fn class(identifier: Identifier<'arena>) -> Self {
        Self { identifier, kind: NameKind::Class }
    }
}

/// The class-like named by the PHPDoc type at `offset`, and the range of that name.
pub(crate) fn class_at(server: &mut Server, file_id: FileId, offset: u32) -> Option<(Word, Range)> {
    let file = server.database().get(&file_id).ok()?;
    let analysis = server.file_analysis_for(file_id)?;
    let tokens = server.lex(&file);
    let token = &tokens[tokens.partition_point(|token| token.start.offset <= offset).checked_sub(1)?];
    if token.kind != TokenKind::DocBlockComment || offset >= token.start.offset + token.value.len() as u32 {
        return None;
    }
    let arena = LocalArena::new();
    let span = Span::new(file.id, token.start, Position::new(token.start.offset + token.value.len() as u32));
    let document = PHPDocParser::parse_without_trivia(&arena, token.value, span);
    let name = collect(&document, false)?.into_iter().find(|name| {
        !matches!(name.kind, NameKind::Variable)
            && name.identifier.span.start.offset <= offset
            && offset <= name.identifier.span.end.offset
    })?;
    let resolved =
        analysis.scope_at(token.start.offset).resolve_str(mago_names::kind::NameKind::Default, name.identifier.value).0;
    let class = server.codebase().get_class_like(&resolved)?.name;
    let mut bindings = bindings::by_file(server.codebase(), &HashSet::from_iter([file.id]));
    let bindings = bindings.entry(file.id).or_default();
    bindings.include_docblocks(&tokens);
    if bindings.is_type_bound(&name, name.identifier.value)
        || bindings::is_method_template(&name, name.identifier.value, &document)
    {
        return None;
    }

    Some((class, Range::new(name.identifier.span.start.offset, name.identifier.span.end.offset)))
}

pub(super) fn names<'arena>(document: &Document<'arena>) -> Option<Vec<Name<'arena>>> {
    collect(document, true)
}

pub(super) fn parameter_names<'arena>(document: &Document<'arena>) -> Option<Vec<Name<'arena>>> {
    collect(document, false)
}

pub(super) fn type_names<'arena>(ty: &Type<'arena>) -> Option<Vec<Name<'arena>>> {
    let mut names = Vec::new();
    types::collect(ty, &mut names)?;
    Some(names)
}

fn collect<'arena>(document: &Document<'arena>, strict: bool) -> Option<Vec<Name<'arena>>> {
    if document.has_errors() {
        return None;
    }
    let mut names = Vec::new();
    for tag in document.tags() {
        match tag.value {
            TagValue::Param(value) => types::collect(value.r#type, &mut names)?,
            TagValue::ParamOut(value) => types::collect(value.r#type, &mut names)?,
            TagValue::ParamClosureThis(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Return(value) | TagValue::RealReturn(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Var(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Throws(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Mixin(value) => types::collect(value.r#type, &mut names)?,
            TagValue::SelfOut(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Template(value) => template(&value, &mut names)?,
            TagValue::Extends(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Implements(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Use(value) => types::collect(value.r#type, &mut names)?,
            TagValue::RequireExtends(value) => types::collect(value.r#type, &mut names)?,
            TagValue::RequireImplements(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Sealed(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Inheritors(value) => types::collect(value.r#type, &mut names)?,
            TagValue::Property(value) | TagValue::PropertyRead(value) | TagValue::PropertyWrite(value) => {
                if let Some(ty) = value.r#type {
                    types::collect(ty, &mut names)?;
                }
            }
            TagValue::Assert(value) | TagValue::AssertIfTrue(value) | TagValue::AssertIfFalse(value) => {
                if let AssertPattern::Type(ty) = value.pattern {
                    types::collect(ty, &mut names)?;
                }
            }
            TagValue::Where(value) => types::collect(value.r#type, &mut names)?,
            TagValue::TypeAlias(value) => types::collect(value.r#type, &mut names)?,
            TagValue::TypeAliasImport(value) => names.push(Name::class(value.imported_from)),
            TagValue::Method(value) => {
                if let Some(ty) = value.return_type {
                    types::collect(ty, &mut names)?;
                }
                if let Some(templates) = value.templates {
                    for parameter in templates.entries.iter() {
                        template(&parameter.template, &mut names)?;
                    }
                }
                for parameter in value.parameters.entries.iter() {
                    if let Some(ty) = parameter.r#type {
                        types::collect(ty, &mut names)?;
                    }
                    if let Some(default) = parameter.default {
                        types::constant(default.value, &mut names);
                    }
                }
            }
            TagValue::Generic(_) | TagValue::Invalid(_) if strict => return None,
            _ => {}
        }
    }
    Some(names)
}

fn template<'arena>(value: &TemplateTagValue<'arena>, names: &mut Vec<Name<'arena>>) -> Option<()> {
    if let Some(bound) = value.bound {
        types::collect(bound.r#type, names)?;
    }
    if let Some(default) = value.default {
        types::collect(default.r#type, names)?;
    }
    Some(())
}
