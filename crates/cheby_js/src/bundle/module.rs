//! A hand-written file as the joiner sees it: its top-level statements, what
//! each declares and uses, and the module forms that D-2256 refuses.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use oxc_ast::ast::{
    ArrowFunctionExpression, AwaitExpression, Declaration, Expression, ForOfStatement, Function,
    IdentifierReference, ImportDeclaration, ImportDeclarationSpecifier, ImportExpression,
    ImportMeta, ImportPhase, Program, Statement, VariableDeclaration, VariableDeclarationKind,
};
use oxc_ast_visit::{Visit, walk};
use oxc_semantic::Scoping;
use oxc_span::{GetSpan, Span};
use oxc_syntax::scope::ScopeFlags;
use oxc_syntax::symbol::SymbolFlags;

use crate::foreign::{At, FFI, cut, declared, is_relative, parse, range, size, written};

/// What an import binds.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum What {
    /// The export of that name, `default` included.
    Name(String),
    /// The whole module, `import * as`.
    All,
}

/// A name that a file imports.
#[derive(Debug)]
pub(super) struct Import {
    /// The start of the specifier's literal, which tells the import's
    /// [`crate::foreign::Request`].
    pub(super) literal: usize,
    pub(super) what: What,
}

/// A top-level statement.
#[derive(Debug)]
pub(super) struct Part {
    /// The statement with the comments before it and the rest of its last
    /// line. The parts of a file follow each other without a gap.
    pub(super) whole: Range<usize>,
    /// The statement alone.
    pub(super) code: Range<usize>,
    pub(super) kind: PartKind,
    /// Whether the statement would go on in what follows, had it not ended at
    /// a line break: it has no `;`.
    pub(super) open: bool,
    /// The top-level names that it mentions, also inside its functions.
    pub(super) uses: BTreeSet<String>,
}

#[derive(Debug)]
pub(super) enum PartKind {
    /// An `import` or `export { … }`, which the bundle leaves out.
    Module,
    /// A declaration. The text `export` is left out, which is empty when the
    /// declaration is not exported.
    Declares {
        names: Vec<String>,
        export: Range<usize>,
    },
    /// Any other statement, with the names of what it changes, as far as
    /// that can be told; empty for one that must always run.
    Effect(Vec<String>),
}

/// A file taken apart.
#[derive(Debug)]
pub(super) struct Module {
    /// In the order of the file.
    pub(super) parts: Vec<Part>,
    /// By the local name.
    pub(super) imports: BTreeMap<String, Import>,
    /// The local name of each export.
    pub(super) exports: BTreeMap<String, String>,
    /// The top-level names, imports included.
    pub(super) names: BTreeSet<String>,
    /// The names that the file takes from its host.
    pub(super) globals: BTreeSet<String>,
    /// Comments that must not reach the bundle: names of source maps.
    pub(super) dropped: Vec<Range<usize>>,
}

/// Takes `text` apart, or returns every form that a bundle cannot hold.
pub(super) fn analyse(text: &str) -> Result<Module, Vec<At>> {
    let taken = parse(text, |program, scoping| {
        let mut reader = Reader {
            scoping,
            functions: 0,
            uses: BTreeSet::new(),
            refused: Vec::new(),
        };
        let module = Module::new(text, program, &mut reader);
        let mut refused = reader.refused;
        refused.sort_by_key(|at| at.offset);
        (module, refused)
    });
    match taken {
        Ok((module, refused)) if refused.is_empty() => Ok(module),
        Ok((_, refused)) => Err(refused),
        Err(error) => Err(vec![error]),
    }
}

/// The names that the generated code `text` declares at its top, and those
/// that it takes from elsewhere.
pub(super) fn outline(text: &str) -> Result<(BTreeSet<String>, BTreeSet<String>), At> {
    parse(text, |_, scoping| (roots(scoping), globals(scoping)))
}

fn roots(scoping: &Scoping) -> BTreeSet<String> {
    scoping
        .get_bindings(scoping.root_scope_id())
        .iter()
        .map(|(name, _)| name.to_string())
        .collect()
}

fn globals(scoping: &Scoping) -> BTreeSet<String> {
    scoping
        .root_unresolved_references()
        .iter()
        .map(|(name, _)| name.to_string())
        .collect()
}

impl Module {
    fn new(text: &str, program: &Program<'_>, reader: &mut Reader<'_>) -> Self {
        let map = |text: &str| {
            text.starts_with("# sourceMappingURL=") || text.starts_with("@ sourceMappingURL=")
        };
        let mut module = Self {
            parts: Vec::with_capacity(program.body.len()),
            imports: BTreeMap::new(),
            exports: BTreeMap::new(),
            names: roots(reader.scoping),
            globals: globals(reader.scoping),
            dropped: program
                .comments
                .iter()
                .filter(|c| map(cut(text, range(c.content_span()))))
                .map(|c| range(c.span))
                .collect(),
        };
        // The first part starts with the file's first comments, and with its
        // directives, which mean nothing in a module. A `#!` line is no
        // JavaScript.
        let mut start = program
            .hashbang
            .as_ref()
            .map_or(0, |line| size(line.span.end));
        for (i, statement) in program.body.iter().enumerate() {
            let code = range(statement.span());
            reader.visit_statement(statement);
            let uses = std::mem::take(&mut reader.uses);
            let kind = module.read(statement, &uses, reader);
            let next = program
                .body
                .get(i.saturating_add(1))
                .map_or(text.len(), |s| size(s.span().start));
            let end = line_end(text, program, code.end..next);
            module.parts.push(Part {
                whole: start..end,
                open: !cut(text, code.clone()).ends_with(';') && !is_block(statement),
                code,
                kind,
                uses,
            });
            start = end;
        }
        if let Some(last) = module.parts.last_mut() {
            last.whole.end = text.len();
        }
        module
    }

    /// Reads the statement's module form, if it has one.
    fn read(
        &mut self,
        statement: &Statement<'_>,
        uses: &BTreeSet<String>,
        reader: &mut Reader<'_>,
    ) -> PartKind {
        let span = statement.span();
        if let Statement::ImportDeclaration(import) = statement {
            self.import(import, reader);
            return PartKind::Module;
        }
        if let Statement::ExportNamedDeclaration(export) = statement {
            for s in &export.specifiers {
                let local = s.local.name().to_string();
                reader.check_export(&local, s.span);
                self.exports.insert(s.exported.name().to_string(), local);
            }
            return PartKind::Module;
        }
        if let Statement::ExportDeclaration(export) = statement {
            let names = declared(reader.scoping, span);
            if let Declaration::VariableDeclaration(d) = &export.declaration
                && d.kind != VariableDeclarationKind::Const
            {
                reader.refuse_variable(span, d.kind.as_str());
            } else {
                for name in &names {
                    reader.check_export(name, span);
                }
            }
            for name in &names {
                self.exports.insert(name.clone(), name.clone());
            }
            return PartKind::Declares {
                names,
                export: size(span.start)..size(export.declaration.span().start),
            };
        }
        if let Statement::ExportFromDeclaration(_) = statement {
            reader.refuse(
                span,
                "`export { … } from`",
                "import the names, then export them with `export { … }`",
            );
            return PartKind::Module;
        }
        if let Statement::ExportAllDeclaration(_) = statement {
            reader.refuse(
                span,
                "`export * from`",
                "import the names, then export them with `export { … }`",
            );
            return PartKind::Module;
        }
        if let Statement::ExportDefaultDeclaration(_) = statement {
            reader.refuse(
                span,
                "`export default`",
                "give the value a name and export that",
            );
            return PartKind::Module;
        }
        let names = declared(reader.scoping, span);
        let start = size(span.start);
        let is_declaration = matches!(
            statement,
            Statement::VariableDeclaration(_)
                | Statement::FunctionDeclaration(_)
                | Statement::ClassDeclaration(_)
        );
        // A `var` inside a block is a top-level name too, so a block that
        // declares one is no plain effect.
        if is_declaration || !names.is_empty() {
            return PartKind::Declares {
                names,
                export: start..start,
            };
        }
        PartKind::Effect(changed(statement, uses))
    }

    fn import(&mut self, import: &ImportDeclaration<'_>, reader: &mut Reader<'_>) {
        if let Some(phase) = import.phase {
            let form = match phase {
                ImportPhase::Source => "`import source`",
                ImportPhase::Defer => "`import defer`",
            };
            reader.refuse(import.span, form, "use a plain `import`");
        }
        if import.with_clause.is_some() {
            reader.refuse(
                import.span,
                "an `import` with attributes",
                "put the data in an `.mjs` file",
            );
        }
        for specifier in import.specifiers.iter().flatten() {
            let (local, what) = match specifier {
                ImportDeclarationSpecifier::ImportSpecifier(s) => {
                    (&s.local, What::Name(s.imported.name().to_string()))
                }
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                    (&s.local, What::Name("default".to_owned()))
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (&s.local, What::All),
            };
            self.imports.insert(
                local.name.to_string(),
                Import {
                    literal: size(import.source.span.start),
                    what,
                },
            );
        }
    }
}

/// Whether the statement is a declaration that ends with its `}`.
fn is_block(statement: &Statement<'_>) -> bool {
    if let Statement::ExportDeclaration(export) = statement {
        return matches!(
            export.declaration,
            Declaration::FunctionDeclaration(_) | Declaration::ClassDeclaration(_)
        );
    }
    matches!(
        statement,
        Statement::FunctionDeclaration(_) | Statement::ClassDeclaration(_)
    )
}

/// The end of the line on which `gap` starts, within it. `gap` holds only
/// spaces and comments, and a comment that starts on the line belongs to it
/// whole.
fn line_end(text: &str, program: &Program<'_>, gap: Range<usize>) -> usize {
    let mut from = gap.start;
    while let Some(at) = cut(text, from..gap.end).find('\n') {
        let at = from.saturating_add(at);
        let around = program
            .comments
            .iter()
            .map(|c| range(c.span))
            .find(|c| c.contains(&at));
        match around {
            Some(comment) => from = comment.end,
            None => return at.saturating_add(1),
        }
    }
    gap.end
}

/// The names of what a statement that declares nothing changes:
///
/// - a call `f(x, …)` of a function of the file with a name first changes
///   `x`, as in `$type($Option, …)`;
/// - an assignment changes what its left side starts with;
/// - any other statement may change everything that it mentions.
fn changed(statement: &Statement<'_>, uses: &BTreeSet<String>) -> Vec<String> {
    let only = |name: &str| {
        if uses.contains(name) {
            vec![name.to_owned()]
        } else {
            Vec::new()
        }
    };
    if let Statement::ExpressionStatement(s) = statement {
        if let Expression::CallExpression(call) = &s.expression
            && let Expression::Identifier(callee) = &call.callee
            && uses.contains(callee.name.as_str())
            && let Some(Expression::Identifier(first)) =
                call.arguments.first().and_then(|a| a.as_expression())
        {
            return only(first.name.as_str());
        }
        if let Expression::AssignmentExpression(assignment) = &s.expression
            && let Some(member) = assignment.left.as_member_expression()
        {
            let mut object = member.object();
            while let Some(member) = object.as_member_expression() {
                object = member.object();
            }
            if let Expression::Identifier(root) = object {
                return only(root.name.as_str());
            }
        }
    }
    uses.iter().cloned().collect()
}

/// Walks a file's statements: collects the top-level names that they mention
/// and the forms that a bundle cannot hold.
struct Reader<'s> {
    scoping: &'s Scoping,
    /// The number of functions around the node.
    functions: u32,
    uses: BTreeSet<String>,
    refused: Vec<At>,
}

impl Reader<'_> {
    /// Adds the error for a form, with what to write instead.
    fn refuse(&mut self, span: Span, form: &str, instead: &str) {
        self.refused.push(At {
            offset: size(span.start),
            message: format!("{form} cannot be bundled: {instead}"),
        });
    }

    fn refuse_variable(&mut self, span: Span, kind: &str) {
        self.refuse(
            span,
            &format!("an exported `{kind}`"),
            "export a `const`, or a function that returns the value",
        );
    }

    /// Refuses the export of the top-level name `local` when its value may
    /// change, since the bundle reads it once.
    fn check_export(&mut self, local: &str, span: Span) {
        let root = self.scoping.root_scope_id();
        let Some(symbol) = self.scoping.get_binding(root, local.into()) else {
            return;
        };
        let flags = self.scoping.symbol_flags(symbol);
        if flags.contains(SymbolFlags::FunctionScopedVariable) {
            self.refuse_variable(span, "var");
        } else if flags.contains(SymbolFlags::BlockScopedVariable)
            && !flags.contains(SymbolFlags::ConstVariable)
        {
            self.refuse_variable(span, "let");
        } else if self.scoping.symbol_is_mutated(symbol) {
            self.refuse(
                span,
                &format!("the export `{local}`, which the file assigns to,"),
                "export a function that returns the value",
            );
        }
    }

    fn top_level_await(&mut self, span: Span) {
        if self.functions == 0 {
            self.refuse(
                span,
                "a top-level `await`",
                "wait inside a function, such as an `@async` one",
            );
        }
    }
}

impl<'a> Visit<'a> for Reader<'_> {
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        let symbol = it
            .reference_id
            .get()
            .and_then(|id| self.scoping.get_reference(id).symbol_id());
        if symbol.is_some_and(|s| self.scoping.symbol_scope_id(s) == self.scoping.root_scope_id()) {
            self.uses.insert(it.name.to_string());
        }
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.functions = self.functions.saturating_add(1);
        walk::walk_function(self, it, flags);
        self.functions = self.functions.saturating_sub(1);
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.functions = self.functions.saturating_add(1);
        walk::walk_arrow_function_expression(self, it);
        self.functions = self.functions.saturating_sub(1);
    }

    fn visit_await_expression(&mut self, it: &AwaitExpression<'a>) {
        self.top_level_await(it.span);
        walk::walk_await_expression(self, it);
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        if it.r#await {
            self.top_level_await(it.span);
        }
        walk::walk_for_of_statement(self, it);
    }

    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        if it.kind == VariableDeclarationKind::AwaitUsing {
            self.top_level_await(it.span);
        }
        walk::walk_variable_declaration(self, it);
    }

    fn visit_import_meta(&mut self, it: &ImportMeta) {
        self.refuse(
            it.span,
            "`import.meta`",
            "the files of a bundle have no place of their own",
        );
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        if let Some((_, specifier)) = written(&it.source)
            && (is_relative(&specifier) || specifier == FFI)
        {
            self.refuse(
                it.span,
                &format!("an `import()` of `{specifier}`"),
                "use a static `import`",
            );
        }
        walk::walk_import_expression(self, it);
    }
}
