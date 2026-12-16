//! What a hand-written JS file imports and exports.

use std::collections::BTreeSet;
use std::ops::Range;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Expression, ImportDeclarationSpecifier, ImportExpression, Program, Statement, StringLiteral,
};
use oxc_ast_visit::{Visit, walk};
use oxc_diagnostics::OxcDiagnostic;
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder};
use oxc_span::{SourceType, Span};

/// An error at a byte of a file.
#[derive(Debug)]
pub(crate) struct At {
    pub(crate) offset: usize,
    pub(crate) message: String,
}

impl At {
    fn syntax(error: &OxcDiagnostic) -> Self {
        Self {
            offset: error.labels.first().map_or(0, |l| size(l.offset())),
            message: format!("syntax error: {}", error.message),
        }
    }
}

/// A name at a byte of a file.
pub(super) struct Name {
    pub(super) name: String,
    pub(super) offset: usize,
}

/// What [`scan`] finds.
pub(super) struct Scan {
    pub(super) requests: Vec<Wanted>,
    pub(super) exports: BTreeSet<String>,
    /// The literals of `export * from`.
    pub(super) stars: Vec<Range<usize>>,
}

/// A module that a file asks for.
pub(super) struct Wanted {
    /// The string literal, with its quotes.
    pub(super) literal: Range<usize>,
    pub(super) specifier: String,
    pub(super) names: Vec<Name>,
    pub(super) dynamic: bool,
}

/// Parses the ES module `text` and gives it to `f` with its scopes.
pub(crate) fn parse<T>(text: &str, f: impl FnOnce(&Program<'_>, &Scoping) -> T) -> Result<T, At> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::mjs()).parse();
    let program = parsed.program;
    if let Some(error) = parsed.diagnostics.errors().next() {
        return Err(At::syntax(error));
    }
    let built = SemanticBuilder::new_compiler().build(&program);
    if let Some(error) = built.diagnostics.errors().next() {
        return Err(At::syntax(error));
    }
    Ok(f(&program, built.semantic.scoping()))
}

/// Lists the imports and the exports of the module `text`.
pub(super) fn scan(text: &str) -> Result<Scan, At> {
    parse(text, |program, scoping| {
        let mut scan = Scan {
            requests: Vec::new(),
            exports: BTreeSet::new(),
            stars: Vec::new(),
        };
        for statement in &program.body {
            scan.statement(statement, scoping);
        }
        Dynamic(&mut scan.requests).visit_program(program);
        // The order of the file, which the edits of `Files::output` need.
        scan.requests.sort_by_key(|r| r.literal.start);
        scan
    })
}

impl Scan {
    fn statement(&mut self, statement: &Statement<'_>, scoping: &Scoping) {
        if let Statement::ImportDeclaration(import) = statement {
            let names = import
                .specifiers
                .iter()
                .flatten()
                .filter_map(|specifier| match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(s) => Some(Name {
                        name: s.imported.name().to_string(),
                        offset: size(s.span.start),
                    }),
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => Some(Name {
                        name: "default".to_owned(),
                        offset: size(s.span.start),
                    }),
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => None,
                })
                .collect();
            self.request(&import.source, names);
        } else if let Statement::ExportFromDeclaration(export) = statement {
            let names = export
                .specifiers
                .iter()
                .map(|s| Name {
                    name: s.local.name().to_string(),
                    offset: size(s.span.start),
                })
                .collect();
            self.request(&export.source, names);
            for s in &export.specifiers {
                self.exports.insert(s.exported.name().to_string());
            }
        } else if let Statement::ExportAllDeclaration(export) = statement {
            self.request(&export.source, Vec::new());
            match &export.exported {
                Some(name) => {
                    self.exports.insert(name.name().to_string());
                }
                None => self.stars.push(range(export.source.span)),
            }
        } else if let Statement::ExportDefaultDeclaration(_) = statement {
            self.exports.insert("default".to_owned());
        } else if let Statement::ExportDeclaration(export) = statement {
            self.exports.extend(declared(scoping, export.span));
        } else if let Statement::ExportNamedDeclaration(export) = statement {
            for s in &export.specifiers {
                self.exports.insert(s.exported.name().to_string());
            }
        }
    }

    fn request(&mut self, source: &StringLiteral<'_>, names: Vec<Name>) {
        self.requests.push(Wanted {
            literal: range(source.span),
            specifier: source.value.as_str().unwrap_or_default().to_owned(),
            names,
            dynamic: false,
        });
    }
}

/// The names that the top-level statement at `span` declares, in the order of
/// the file.
pub(crate) fn declared(scoping: &Scoping, span: Span) -> Vec<String> {
    let mut names: Vec<(u32, String)> = scoping
        .get_bindings(scoping.root_scope_id())
        .iter()
        .map(|(name, symbol)| (scoping.symbol_span(*symbol).start, name.to_string()))
        .filter(|(start, _)| span.start <= *start && *start < span.end)
        .collect();
    names.sort();
    names.into_iter().map(|(_, name)| name).collect()
}

/// Collects the `import()`s whose specifier is written out.
struct Dynamic<'s>(&'s mut Vec<Wanted>);

impl<'a> Visit<'a> for Dynamic<'_> {
    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        if let Some((span, specifier)) = written(&it.source) {
            self.0.push(Wanted {
                literal: range(span),
                specifier,
                names: Vec::new(),
                dynamic: true,
            });
        }
        walk::walk_import_expression(self, it);
    }
}

/// The text of a string that is written out, with its place.
pub(crate) fn written(source: &Expression<'_>) -> Option<(Span, String)> {
    if let Expression::StringLiteral(s) = source {
        return Some((s.span, s.value.as_str()?.to_owned()));
    }
    if let Expression::TemplateLiteral(t) = source
        && let [only] = t.quasis.as_slice()
    {
        return Some((t.span, only.value.cooked.as_ref()?.as_str()?.to_owned()));
    }
    None
}

/// A byte offset as an index.
pub(crate) fn size(offset: u32) -> usize {
    usize::try_from(offset).unwrap_or(usize::MAX)
}

pub(crate) fn range(span: Span) -> Range<usize> {
    size(span.start)..size(span.end)
}

/// Finds lines and columns of a text.
#[derive(Debug)]
pub(crate) struct Lines {
    /// The byte at which each line starts.
    starts: Vec<usize>,
}

impl Lines {
    pub(crate) fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(at, _)| at.saturating_add(1)));
        Self { starts }
    }

    /// The line of the byte `offset` and the byte at which that line starts.
    /// The first line is 0.
    pub(crate) fn line(&self, offset: usize) -> (usize, usize) {
        let line = self
            .starts
            .partition_point(|start| *start <= offset)
            .saturating_sub(1);
        (line, self.starts.get(line).copied().unwrap_or(0))
    }

    /// The line and the column of the byte `offset` of `text`, from 1, the
    /// column in characters.
    pub(crate) fn position(&self, text: &str, offset: usize) -> (u32, u32) {
        let (line, start) = self.line(offset);
        let column = super::cut(text, start..offset).chars().count();
        let from_one = |n: usize| u32::try_from(n).unwrap_or(u32::MAX).saturating_add(1);
        (from_one(line), from_one(column))
    }
}
