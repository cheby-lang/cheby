//! Examples in doc comments (§13.10, D-197): the fenced code blocks that
//! `cheby test` compiles and runs.
//!
//! Each example is a module of its own, made here from the block's lines: an
//! import of the documented module, the block's own imports and items, and a
//! `test` block around its statements. So an example is written as the
//! code of a caller, sees what the package's other modules see, and can
//! declare types of its own. The generated text is a mapped file
//! ([`SourceMap::add_mapped_file`]), so a diagnostic and a panic name the
//! line of the doc comment.
//!
//! The Markdown reader is the one that `cheby doc` renders with, so what the
//! pages show as an example is what runs.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;

use cheby_diag::{Diagnostic, FileId, LineOrigin, SourceMap, Span, TextRange, TextSize, codes};
use cheby_package::{ModulePath, Target, Targets};
use cheby_syntax::ast::{
    AstNode as _, AstToken, AttrArg, Item, Rename, SourceFile, StringLit, TypeBody, VariantFields,
};
use cheby_syntax::{SyntaxElement, SyntaxKind, SyntaxTree};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::{Error, Module, Package, ParsedFile, SourceHashes, cache, parse_text};

/// The Markdown of doc comments: `CommonMark` with tables and strikethrough.
#[must_use]
pub fn markdown_options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH
}

/// What `cheby test` does with an example.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Run {
    /// It runs, and passes as a test does.
    #[default]
    Runs,
    /// `should_panic`: it runs, and passes when it panics.
    ShouldPanic,
    /// `no_run`: it is checked only.
    NoRun,
    /// `compile_fail`: it passes when it has a compile error.
    CompileFail,
    /// `ignore`: nothing looks at it.
    Ignored,
}

/// What the info string of a fenced code block says of an example.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fence {
    pub run: Run,
    /// `native` or `js`: the targets it exists on.
    pub targets: Targets,
}

impl Default for Fence {
    /// That of a block without a tag.
    fn default() -> Self {
        Self {
            run: Run::Runs,
            targets: Targets::ALL,
        }
    }
}

/// The words that may follow `cheby`, or stand without it.
const WORDS: [&str; 6] = [
    "no_run",
    "should_panic",
    "compile_fail",
    "ignore",
    "native",
    "js",
];

/// Reads an info string. A block without one, and one whose first word is
/// `cheby` or one of [`WORDS`], is Cheby code; any other is `None`. `js`
/// alone is a block of JavaScript.
///
/// # Errors
///
/// What is wrong with the words of a block of Cheby code.
pub fn parse_fence(info: &str) -> Result<Option<Fence>, String> {
    let words: Vec<&str> = info
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect();
    let words = match words.split_first() {
        None => &[],
        Some((&"cheby", rest)) => rest,
        Some((&("native" | "js"), _)) => return Ok(None),
        Some((first, _)) if WORDS.contains(first) => words.as_slice(),
        Some(_) => return Ok(None),
    };
    let mut run: Option<(Run, &str)> = None;
    let mut targets = Targets::NONE;
    for &word in words {
        let next = match word {
            "no_run" => Run::NoRun,
            "should_panic" => Run::ShouldPanic,
            "compile_fail" => Run::CompileFail,
            "ignore" => Run::Ignored,
            "native" => {
                targets = targets.with(Target::Native);
                continue;
            }
            "js" => {
                targets = targets.with(Target::Js);
                continue;
            }
            _ => return Err(format!("unknown word `{word}` in the tag of an example")),
        };
        if let Some((_, first)) = run {
            return Err(format!("an example cannot be both `{first}` and `{word}`"));
        }
        run = Some((next, word));
    }
    Ok(Some(Fence {
        run: run.map_or_default(|(run, _)| run),
        targets: if targets.is_empty() {
            Targets::ALL
        } else {
            targets
        },
    }))
}

/// The most lines of an example that [`brief`] keeps.
const BRIEF_LINES: usize = 8;

/// The Markdown of a doc comment for a small window (D-2444): its text, and
/// with `example` its first example that is short and compiles. The other
/// examples are left out, with the paragraph that ends in `:` before each
/// and the headings under which nothing is left. The second value is how
/// many were left out.
#[must_use]
pub fn brief(docs: &str, example: bool) -> (String, usize) {
    let parts = parts(docs);
    let shown = parts
        .iter()
        .position(|(_, part)| example && matches!(part, Part::Example { short: true }));
    let is_cut = |at: usize| {
        at != shown.unwrap_or(usize::MAX)
            && matches!(parts.get(at), Some((_, Part::Example { .. })))
    };
    let mut cut = vec![false; parts.len()];
    let mut left_out = 0_usize;
    // From the end, since a part before others goes with them.
    for (at, (_, part)) in parts.iter().enumerate().rev() {
        let goes = match part {
            Part::Example { .. } => is_cut(at),
            Part::LeadIn => is_cut(at.saturating_add(1)),
            Part::Heading(level) => {
                let mut under = parts
                    .iter()
                    .zip(&cut)
                    .skip(at.saturating_add(1))
                    .take_while(
                        |((_, part), _)| !matches!(part, Part::Heading(other) if other <= level),
                    )
                    .peekable();
                under.peek().is_some() && under.all(|(_, &cut)| cut)
            }
            Part::Text => false,
        };
        if let Some(cut) = cut.get_mut(at) {
            *cut = goes;
        }
        if goes && matches!(part, Part::Example { .. }) {
            left_out = left_out.saturating_add(1);
        }
    }
    let mut out = String::new();
    let mut at = 0_usize;
    let gone = parts.iter().zip(&cut).filter(|&(_, &cut)| cut);
    for ((range, _), _) in gone {
        // Whole lines go, with a list's indentation or marker before them.
        let start = docs
            .get(..range.start)
            .and_then(|before| before.rfind('\n'))
            .map_or(0, |line| line.saturating_add(1));
        if start < at {
            continue;
        }
        push_part(&mut out, docs.get(at..start).unwrap_or(""));
        at = docs
            .get(range.end..)
            .and_then(|after| after.find('\n'))
            .map_or(docs.len(), |line| {
                range.end.saturating_add(line).saturating_add(1)
            });
        // The range of a paragraph ends after its line break.
        if docs.get(..range.end).is_some_and(|all| all.ends_with('\n')) {
            at = range.end;
        }
    }
    push_part(&mut out, docs.get(at..).unwrap_or(""));
    (out, left_out)
}

/// Adds `text` to `out` after one blank line, without blank lines around it.
fn push_part(out: &mut String, text: &str) {
    let text = text.trim_end().trim_start_matches(['\n', '\r']);
    if text.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(text);
}

/// What a part of a doc comment is to [`brief`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// An example; `short` is whether a small window may show it.
    Example {
        short: bool,
    },
    /// A paragraph that ends in `:`.
    LeadIn,
    Heading(HeadingLevel),
    Text,
}

/// The parts of `docs` in order, those inside lists and quotes too.
fn parts(docs: &str) -> Vec<(std::ops::Range<usize>, Part)> {
    let mut parts = Vec::new();
    let mut paragraph = false;
    let mut code: Option<(Option<Run>, usize)> = None;
    for (event, range) in Parser::new_ext(docs, markdown_options()).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                let run = match kind {
                    // A tag with a wrong word is an example's too (E0082).
                    CodeBlockKind::Fenced(info) => {
                        parse_fence(&info).map_or(Some(Run::Runs), |fence| fence.map(|f| f.run))
                    }
                    CodeBlockKind::Indented => None,
                };
                code = Some((run, 0));
            }
            Event::End(TagEnd::CodeBlock) => {
                let part = match code.take() {
                    Some((Some(run), lines)) => Part::Example {
                        short: lines <= BRIEF_LINES
                            && matches!(run, Run::Runs | Run::NoRun | Run::Ignored),
                    },
                    Some((None, _)) | None => Part::Text,
                };
                parts.push((range, part));
            }
            Event::Text(text) if let Some((_, lines)) = &mut code => {
                *lines = lines.saturating_add(text.matches('\n').count());
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. }) => paragraph = true,
            Event::End(TagEnd::Paragraph) => {
                paragraph = false;
                let text = docs.get(range.clone()).unwrap_or("");
                let part = if text.trim_end().ends_with(':') {
                    Part::LeadIn
                } else {
                    Part::Text
                };
                parts.push((range, part));
            }
            Event::End(TagEnd::Heading(level)) => {
                paragraph = false;
                parts.push((range, Part::Heading(level)));
            }
            // The text of a tight list has no paragraph around it.
            Event::Text(_) | Event::Code(_) | Event::Html(_) | Event::Rule if !paragraph => {
                parts.push((range, Part::Text));
            }
            Event::Start(_)
            | Event::End(_)
            | Event::Text(_)
            | Event::Code(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::FootnoteReference(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::Rule
            | Event::TaskListMarker(_) => {}
        }
    }
    parts
}

/// Which examples a run of the front end adds to the package.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// None: every command but `cheby test`.
    #[default]
    None,
    /// Those that must compile.
    Compiling,
    /// The `compile_fail` ones.
    Failing,
}

/// An example of the package.
#[derive(Clone, Debug)]
pub(crate) struct Example {
    /// The documented module, such as `app::prices`.
    pub module: ModulePath,
    /// The example's name as a test, such as `doc total 2`.
    pub name: String,
    pub run: Run,
    /// The targets the block and the documented item name.
    targets: Targets,
    /// Its place among the package's examples, in source order in a module.
    pub order: usize,
    /// Whether its text has a syntax error.
    broken: bool,
    /// Its generated file, when this run added it.
    file: Option<FileId>,
}

impl Example {
    /// Whether the example exists on `target`.
    pub(crate) const fn exists_on(&self, target: Target) -> bool {
        self.targets.contains(target)
    }

    /// The name of its test `test`: the example's own for the statements,
    /// and for a `test` block inside it that block's after the example's.
    pub(crate) fn test_name(&self, test: &str) -> String {
        if test == self.name {
            self.name.clone()
        } else {
            format!("{}: {test}", self.name)
        }
    }
}

/// The examples of a run of the front end, by the path of their generated
/// modules.
#[derive(Debug, Default)]
pub(crate) struct Examples {
    pub wanted: Wanted,
    pub all: BTreeMap<ModulePath, Example>,
}

impl Examples {
    pub(crate) fn wanting(wanted: Wanted) -> Self {
        Self {
            wanted,
            all: BTreeMap::new(),
        }
    }

    /// The generated files.
    pub(crate) fn file_set(&self) -> HashSet<FileId> {
        self.all.values().filter_map(|one| one.file).collect()
    }

    /// The `compile_fail` examples that compile after all, of a run that
    /// wanted [`Wanted::Failing`] and gave `diagnostics`.
    pub(crate) fn compiling(&self, diagnostics: &[Diagnostic]) -> BTreeSet<ModulePath> {
        let failed: HashSet<FileId> = diagnostics
            .iter()
            .filter(|d| d.is_error())
            .filter_map(|d| d.primary_span().map(|span| span.file))
            .collect();
        self.all
            .iter()
            .filter(|(_, one)| one.run == Run::CompileFail && !one.broken)
            .filter(|(_, one)| one.file.is_none_or(|file| !failed.contains(&file)))
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Finds the examples of `package`'s modules and adds the wanted ones to
    /// it as modules of their own. A module that `skip` vouches for is left
    /// unparsed, as the package's own are.
    pub(crate) fn add_to(
        &mut self,
        package: &mut Package,
        sources: &mut SourceMap,
        diagnostics: &mut Vec<Diagnostic>,
        skip: &(dyn Fn(&ModulePath, cache::Hash128) -> bool + Sync),
    ) -> Result<(), Error> {
        if self.wanted == Wanted::None {
            return Ok(());
        }
        let mut added = Vec::new();
        let mut taken: BTreeSet<ModulePath> =
            package.modules.iter().map(|m| m.path.clone()).collect();
        for module in &package.modules {
            if module.source.has_syntax_errors {
                continue;
            }
            added.extend(self.of_module(
                (&module.path, &module.path),
                module.source.file,
                module.source.syntax.as_ref(),
                &mut taken,
                sources,
                diagnostics,
                skip,
            )?);
        }
        package.modules.extend(added);
        Ok(())
    }

    /// The modules of the wanted examples of the module at `path`, whose file
    /// is `file`, made inside `parent`. `taken` holds the module paths in use.
    #[expect(
        clippy::too_many_arguments,
        reason = "the state of one pass over the modules"
    )]
    pub(crate) fn of_module(
        &mut self,
        (path, parent): (&ModulePath, &ModulePath),
        file: FileId,
        tree: Option<&SyntaxTree>,
        taken: &mut BTreeSet<ModulePath>,
        sources: &mut SourceMap,
        diagnostics: &mut Vec<Diagnostic>,
        skip: &(dyn Fn(&ModulePath, cache::Hash128) -> bool + Sync),
    ) -> Result<Vec<Module>, Error> {
        let Some(source) = sources.file(file) else {
            return Ok(Vec::new());
        };
        let display = source.path().to_owned();
        let text = source.text_arc();
        if !may_have_examples(&text) {
            return Ok(Vec::new());
        }
        let parsed;
        let tree = if let Some(tree) = tree {
            tree
        } else {
            parsed = cheby_syntax::parse(file, text);
            parsed.tree()
        };
        let blocks = blocks(tree, diagnostics);
        let mut names: BTreeSet<String> = own_tests(tree);
        let mut added = Vec::new();
        for block in blocks {
            let name = free_name(&block.documented, &mut names);
            if block.fence.run == Run::Ignored {
                continue;
            }
            let generated = free_path(parent, &name, taken);
            let wanted = match self.wanted {
                Wanted::None => false,
                Wanted::Compiling => block.fence.run != Run::CompileFail,
                Wanted::Failing => block.fence.run == Run::CompileFail,
            };
            let mut example = Example {
                module: path.clone(),
                name,
                run: block.fence.run,
                targets: block.fence.targets.intersection(block.targets),
                order: self.all.len(),
                broken: false,
                file: None,
            };
            if wanted && let Some(source) = sources.file(file) {
                let made = generate(path, &example, &block, source);
                let module = made.parse(&generated, &display, sources, skip)?;
                example.broken = module.syntax_diagnostics.iter().any(Diagnostic::is_error);
                example.file = Some(module.source.file);
                // A `compile_fail` example with a syntax error has failed
                // already, and would stop the others' check.
                if !(example.broken && self.wanted == Wanted::Failing) {
                    diagnostics.extend(module.syntax_diagnostics.iter().cloned());
                    added.push(module);
                }
            }
            self.all.insert(generated, example);
        }
        Ok(added)
    }
}

/// Whether a doc comment of `text` may hold a fenced code block, so that a
/// module without one is not parsed for it.
fn may_have_examples(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        (line.starts_with("///") || line.starts_with("//!"))
            && (line.contains("```") || line.contains("~~~"))
    })
}

/// The names of the module's own tests, which no example takes.
fn own_tests(tree: &SyntaxTree) -> BTreeSet<String> {
    SourceFile::cast(tree.root())
        .into_iter()
        .flat_map(|file| file.items().collect::<Vec<_>>())
        .filter_map(|item| match item {
            Item::Test(test) => test.name().and_then(StringLit::plain_value),
            Item::Fn(_) | Item::Type(_) | Item::Alias(_) | Item::Const(_) | Item::Interface(_) => {
                None
            }
        })
        .collect()
}

/// The name of the next example of `documented`: `doc total`, then
/// `doc total 2`, and `doc` for the module itself.
fn free_name(documented: &str, taken: &mut BTreeSet<String>) -> String {
    let base = if documented.is_empty() {
        "doc".to_owned()
    } else {
        format!("doc {documented}")
    };
    let mut name = base.clone();
    let mut count = 1_u32;
    while !taken.insert(name.clone()) {
        count = count.saturating_add(1);
        name = format!("{base} {count}");
    }
    name
}

/// The path inside `parent` of the module generated for the example `name`.
fn free_path(parent: &ModulePath, name: &str, taken: &mut BTreeSet<ModulePath>) -> ModulePath {
    let mut segment: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    loop {
        let path = parent.child(&segment);
        if taken.insert(path.clone()) {
            return path;
        }
        segment.push('_');
    }
}

/// One fenced block of Cheby code in a doc comment.
struct Block {
    /// What the comment documents: empty for the module, `total`,
    /// `Shape::Circle`.
    documented: String,
    fence: Fence,
    /// The targets of the documented item.
    targets: Targets,
    /// The place of the opening fence.
    start: TextSize,
    /// The code's lines, without line breaks, each with its place.
    lines: Vec<(String, TextSize)>,
}

/// A doc comment: the text of each line and where it starts in the file.
struct Doc<'t> {
    documented: String,
    targets: Targets,
    lines: Vec<(&'t str, TextSize)>,
}

/// The doc comments of `tree`'s module, items, variants, fields and interface
/// functions, in source order.
fn docs(tree: &SyntaxTree) -> Vec<Doc<'_>> {
    fn line(text: &str, start: TextSize) -> (&str, TextSize) {
        let rest = text.get(3..).unwrap_or_default();
        match rest.strip_prefix(' ') {
            Some(rest) => (rest, start.saturating_add(4)),
            None => (rest, start.saturating_add(3)),
        }
    }
    let Some(file) = SourceFile::cast(tree.root()) else {
        return Vec::new();
    };
    let of_module = targets_of(
        file.inner_attrs()
            .map(|attr| (attr.name().map(AstToken::text), attr.args().collect())),
    );
    let mut all = vec![Doc {
        documented: String::new(),
        targets: of_module,
        lines: file
            .module_docs()
            .map(|doc| line(doc.text(), doc.span().range.start()))
            .collect(),
    }];
    macro_rules! push {
        ($node:expr, $name:expr, $targets:expr) => {
            all.push(Doc {
                documented: $name,
                targets: $targets,
                lines: $node
                    .doc_comments()
                    .map(|doc| line(doc.text(), doc.span().range.start()))
                    .collect(),
            })
        };
    }
    for item in file.items() {
        let Some(name) = item.name().map(|name| name.text().to_owned()) else {
            continue;
        };
        let targets = of_module.intersection(targets_of(
            item.attrs()
                .map(|attr| (attr.name().map(AstToken::text), attr.args().collect())),
        ));
        match item {
            Item::Test(_) => {}
            Item::Fn(_) | Item::Alias(_) | Item::Const(_) => push!(item, name, targets),
            Item::Interface(interface) => {
                push!(item, name.clone(), targets);
                for function in interface.fns() {
                    if let Some(own) = function.name() {
                        push!(function, format!("{name}::{}", own.text()), targets);
                    }
                }
            }
            Item::Type(ty) => {
                push!(item, name.clone(), targets);
                match ty.body() {
                    None => {}
                    Some(TypeBody::Record(fields)) => {
                        for field in fields.fields() {
                            if let Some(own) = field.name() {
                                push!(field, format!("{name}::{}", own.text()), targets);
                            }
                        }
                    }
                    Some(TypeBody::Variants(variants)) => {
                        for variant in variants.variants() {
                            let Some(own) = variant.name() else { continue };
                            push!(variant, format!("{name}::{}", own.text()), targets);
                            let Some(VariantFields::Record(fields)) = variant.fields() else {
                                continue;
                            };
                            for field in fields.fields() {
                                if let Some(of) = field.name() {
                                    let path = format!("{name}::{}::{}", own.text(), of.text());
                                    push!(field, path, targets);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    all.retain(|doc| !doc.lines.is_empty());
    all
}

/// The targets that the `@target`s among `attrs` name, or all without one.
fn targets_of<'t>(attrs: impl Iterator<Item = (Option<&'t str>, Vec<AttrArg<'t>>)>) -> Targets {
    let mut targets = Targets::NONE;
    for (name, args) in attrs {
        if name != Some("target") {
            continue;
        }
        for arg in args {
            match arg {
                AttrArg::Name(name) if name.text() == "native" => {
                    targets = targets.with(Target::Native);
                }
                AttrArg::Name(name) if name.text() == "js" => targets = targets.with(Target::Js),
                AttrArg::Name(_) | AttrArg::String(_) => {}
            }
        }
    }
    if targets.is_empty() {
        Targets::ALL
    } else {
        targets
    }
}

/// The examples in the doc comments of `tree`: what each documents, and its
/// lines.
#[cfg(test)]
pub(crate) fn code_of(
    tree: &SyntaxTree,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<(String, Vec<String>)> {
    blocks(tree, diagnostics)
        .into_iter()
        .map(|block| {
            let lines = block.lines.into_iter().map(|(line, _)| line).collect();
            (block.documented, lines)
        })
        .collect()
}

/// The blocks of Cheby code in the doc comments of `tree`. One whose tag has
/// an unknown word is reported (E0082) and left out.
fn blocks(tree: &SyntaxTree, diagnostics: &mut Vec<Diagnostic>) -> Vec<Block> {
    let mut found = Vec::new();
    for doc in docs(tree) {
        blocks_of(tree.file(), &doc, &mut found, diagnostics);
    }
    found
}

fn blocks_of(
    file: FileId,
    doc: &Doc<'_>,
    found: &mut Vec<Block>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut text = String::new();
    // Where each line starts in `text`.
    let mut starts = Vec::with_capacity(doc.lines.len());
    for (line, _) in &doc.lines {
        starts.push(text.len());
        text.push_str(line);
        text.push('\n');
    }
    // The place in the file of the byte `at` of `text`.
    let place = |at: usize| -> TextSize {
        let index = starts
            .partition_point(|&start| start <= at)
            .saturating_sub(1);
        let start = starts.get(index).copied().unwrap_or(0);
        let (_, origin) = doc.lines.get(index).copied().unwrap_or(("", 0));
        let into = TextSize::try_from(at.saturating_sub(start)).unwrap_or(0);
        origin.saturating_add(into)
    };
    let mut open: Option<Block> = None;
    for (event, range) in Parser::new_ext(&text, markdown_options()).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                let start = place(range.start);
                match parse_fence(&info) {
                    Ok(Some(fence)) => {
                        open = Some(Block {
                            documented: doc.documented.clone(),
                            fence,
                            targets: doc.targets,
                            start,
                            lines: Vec::new(),
                        });
                    }
                    Ok(None) => {}
                    Err(message) => {
                        let first = text.get(range).and_then(|t| t.lines().next());
                        let len = TextSize::try_from(first.map_or(0, str::len)).unwrap_or(0);
                        diagnostics.push(
                            Diagnostic::new(codes::INVALID_EXAMPLE_TAG, message)
                                .with_primary(Span::new(file, TextRange::at(start, len)), "")
                                .with_help(format!(
                                    "after `cheby` come `{}`; tag a block that is no example with \
                                     its language, such as `text`",
                                    WORDS.join("`, `")
                                )),
                        );
                    }
                }
            }
            Event::Text(_) => {
                let (Some(block), Some(code)) = (&mut open, text.get(range.clone())) else {
                    continue;
                };
                let mut at = range.start;
                for line in code.split_inclusive('\n') {
                    let content = line.strip_suffix('\n').unwrap_or(line);
                    // An event that starts inside a line goes on with it.
                    let goes_on =
                        at > 0 && text.as_bytes().get(at.saturating_sub(1)) != Some(&b'\n');
                    match block.lines.last_mut() {
                        Some((last, from)) if goes_on && same_line(&starts, *from, at, &place) => {
                            last.push_str(content);
                        }
                        _ => block.lines.push((content.to_owned(), place(at))),
                    }
                    at = at.saturating_add(line.len());
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                // A block without code, such as one of blank lines, is none.
                if let Some(block) = open
                    .take()
                    .filter(|block| block.lines.iter().any(|(line, _)| !line.trim().is_empty()))
                {
                    found.push(block);
                }
            }
            Event::Start(_)
            | Event::End(_)
            | Event::Code(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::FootnoteReference(_)
            | Event::SoftBreak
            | Event::HardBreak
            | Event::Rule
            | Event::TaskListMarker(_) => {}
        }
    }
}

/// Whether the byte `at` is on the line whose code starts at the place `from`.
fn same_line(
    starts: &[usize],
    from: TextSize,
    at: usize,
    place: &impl Fn(usize) -> TextSize,
) -> bool {
    let index = starts
        .partition_point(|&start| start <= at)
        .saturating_sub(1);
    let start = starts.get(index).copied().unwrap_or(0);
    place(start) <= from && from <= place(at)
}

/// The text of a generated module, with the place of each of its lines.
struct Generated {
    text: String,
    lines: Vec<LineOrigin>,
}

impl Generated {
    fn push(&mut self, line: &str, origin: LineOrigin) {
        self.text.push_str(line);
        self.text.push('\n');
        self.lines.push(origin);
    }

    /// The module of this text at `path`, shown as the file `display`, parsed
    /// unless `skip` vouches for it.
    fn parse(
        self,
        path: &ModulePath,
        display: &str,
        sources: &mut SourceMap,
        skip: &(dyn Fn(&ModulePath, cache::Hash128) -> bool + Sync),
    ) -> Result<Module, Error> {
        // The places are part of what the module's code holds, so the same
        // text on other lines is another source.
        let mut source = self.text.clone();
        for origin in &self.lines {
            let _ = write!(source, "{}:{},", origin.line, origin.indent);
        }
        let hashes = SourceHashes::of(source.as_bytes());
        let parsed = !skip(path, hashes.sip128);
        let text: std::sync::Arc<str> = std::sync::Arc::from(self.text);
        let file = sources
            .add_mapped_file(display, std::sync::Arc::clone(&text), self.lines)
            .map_err(|_| Error::from(cheby_package::PackageError::too_large(display)))?;
        let mut syntax_diagnostics = Vec::new();
        let source = if parsed {
            parse_text(file, text, &mut syntax_diagnostics)
        } else {
            ParsedFile {
                file,
                syntax: None,
                has_syntax_errors: false,
            }
        };
        Ok(Module {
            path: path.clone(),
            source,
            hashes,
            parsed,
            syntax_diagnostics,
            example: true,
        })
    }
}

/// The module of the example `example` of `module`, whose file is `source`.
fn generate(
    module: &ModulePath,
    example: &Example,
    block: &Block,
    source: &cheby_diag::SourceFile,
) -> Generated {
    let origin = |place: TextSize| {
        let at = source.line_col(place);
        LineOrigin {
            line: at.line,
            indent: at.col.saturating_sub(1),
        }
    };
    let fence = origin(block.start);
    let code = block
        .lines
        .iter()
        .flat_map(|(line, _)| [line.as_str(), "\n"])
        .collect::<String>();
    let shape = Shape::of(&code, module);
    let mut made = Generated {
        text: String::new(),
        lines: Vec::new(),
    };
    let mut only = example.targets.iter();
    if let (Some(target), None) = (only.next(), only.next()) {
        made.push(&format!("@!target({target})"), fence);
    }
    if !shape.imports_module {
        made.push(&format!("import {module}"), fence);
    }
    let (items, statements) = block
        .lines
        .split_at(shape.statements.min(block.lines.len()));
    for (line, place) in items {
        made.push(line, origin(*place));
    }
    if !statements.is_empty() {
        made.push(&format!("test \"{}\" {{", example.name), fence);
        for (line, place) in statements {
            made.push(line, origin(*place));
        }
        made.push("}", fence);
    }
    made
}

/// Where the first function of `file` is that leaves out a parameter's type
/// or its result's. A module's function must write them (§4.2), and a local
/// one need not, so this is a local one.
fn local_function(file: SourceFile<'_>) -> Option<TextSize> {
    file.items().find_map(|item| {
        let Item::Fn(function) = item else {
            return None;
        };
        let local = item.visibility().is_none()
            && function.attrs().next().is_none()
            && function.name().is_some()
            && (function.ret_type().is_none() || function.params().any(|p| p.ty().is_none()));
        local.then(|| item.significant_span().range.start())
    })
}

/// How an example's code is divided.
struct Shape {
    /// The line of its first statement: before it are imports and items.
    statements: usize,
    /// Whether the code imports the documented module itself, or gives its
    /// name to another.
    imports_module: bool,
}

impl Shape {
    /// Reads `code` as a module: what is no import and no item starts the
    /// statements, and so does a function that only a block may declare.
    fn of(code: &str, module: &ModulePath) -> Self {
        let parse = cheby_syntax::parse(FileId::new(0), std::sync::Arc::from(code));
        let root = parse.tree().root();
        let first = root.children_with_tokens().find_map(|child| match child {
            SyntaxElement::Node(node) if node.kind() == SyntaxKind::ERROR => {
                node.first_significant_token()
            }
            SyntaxElement::Token(token)
                if !token.kind().is_trivia() && token.kind() != SyntaxKind::NEWLINE =>
            {
                Some(token)
            }
            SyntaxElement::Node(_) | SyntaxElement::Token(_) => None,
        });
        let first = first.filter(|token| token.kind() != SyntaxKind::EOF);
        let end = [
            first.map(|token| token.text_range().start()),
            SourceFile::cast(root).and_then(local_function),
        ]
        .into_iter()
        .flatten()
        .min();
        let before = end.map_or(code, |end| {
            TextRange::new(0, end).slice(code).unwrap_or(code)
        });
        let statements = match end {
            Some(_) => before.matches('\n').count(),
            None => usize::MAX,
        };
        let own = module.segments().last().map(String::as_str);
        let imports_module = SourceFile::cast(root).is_some_and(|file| {
            file.imports()
                .filter(|import| {
                    end.is_none_or(|end| import.significant_span().range.start() < end)
                })
                .filter(|import| import.list().is_none())
                .any(|import| {
                    let path: Vec<&str> = import
                        .module_path()
                        .into_iter()
                        .flat_map(|path| path.segments().map(AstToken::text).collect::<Vec<_>>())
                        .collect();
                    let bound = import
                        .rename()
                        .and_then(Rename::name)
                        .map(AstToken::text)
                        .or_else(|| path.last().copied());
                    bound == own
                        || path
                            .iter()
                            .copied()
                            .eq(module.segments().iter().map(String::as_str))
                })
        });
        Self {
            statements,
            imports_module,
        }
    }
}

#[cfg(test)]
#[path = "examples_tests.rs"]
mod tests;
