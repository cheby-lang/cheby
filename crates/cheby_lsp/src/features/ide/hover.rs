//! Hover (X §2.1, rewritten against F §1.8 and F §5, R-11): what the name,
//! operator, hole, literal or `todo` under the cursor is, and its type.
//!
//! A name's meaning comes from the occurrence index (F §5). Types come
//! from the body's facts, keyed by node (D-1380): at a use, the call's
//! instantiated signature or the expression's own type; at a binding, the
//! local's type. A name the index cannot place falls back to the local in
//! scope with that text, which no shadowing makes unique (D-051, D-1383).
//!
//! Items read through [`Printer`], so imported names are written as the
//! module writes them (D-1384). Docs come from the declaring module's tree,
//! or for std in a package run from [`StdIndex`] (D-1385). In a std
//! checkout, std's modules are the session's own, so their docs and their
//! constants' initializers come from the checkout's text alone (D-1700).
//!
//! A `use`, a `guard` and a `|>` show the code they are short for, as
//! `refactor::expand` writes it, and a `case` that misses values names
//! them, from its `CaseFact` (D-1426, D-2408, D-2409).
//!
//! An item's own hover says how it takes part in satisfaction, read from
//! [`satisfaction`] with D-2154's texts as D-2171 reads them, each interface named as the
//! cursor's module writes it and left out when that module cannot name it
//! (D-2152): a type, or the head type an alias names, lists what it
//! satisfies and, in the session's own modules, what it nearly satisfies
//! (D-2150, D-2151); a function what it makes satisfy what (D-2153); an
//! interface how many types satisfy it. The hovers of `+` and `{x}`, which
//! show the function they call, say none of it.
//!
//! A constant's value follows X §2.1's constant value rule as plan §1.8
//! amends it (D-1349, D-1413, D-1490, D-1491): a package constant reads
//! what the last evaluation in the child process said, through
//! [`ConstValues`], and a std constant shows its initializer as written
//! (`StdItem::initializer`), so it never waits for an evaluation. A
//! dependency's constant shows its initializer too, from
//! `Snapshot::const_initializer`, since the child evaluates the package's
//! own constants only. The child cuts a value at 4,096 characters, and
//! hover shows what it gets. Hover cuts a written initializer at the same
//! length, with the same `…` (D-1496). A value is current only while each
//! module file it reaches has, in the snapshot, the text its run read
//! (D-1510), and while a run is due or running hover says so (D-1511). A
//! value that would take the header past [`VALUE_WIDTH`] columns gets a
//! block of its own, broken by its brackets as `cheby fmt` breaks a
//! literal (D-1512).

use std::fmt::Write as _;

use std::iter::Peekable;
use std::str::Chars;

use std::path::Path;

use cheby_driver::analysis::{
    BodyFacts, CtorFields, DefId, DefIndex, DefKind, FileId, FileLocation, Generics, ItemSig,
    LocalKind, ModuleId, ModuleView, Name, ParamIdx, Snapshot, StdIndex, Targets, TextRange,
    TextSize, Ty, builtin, cut_text, field_docs, interface_fns, item_docs,
};
use cheby_driver::examples::{brief, parse_fence};
use cheby_fmt::doc::{Doc, print};
use cheby_syntax::ast::{AstNode, CallExpr, SourceFile, module_doc_text};
use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

use crate::child::MAX_TEXT;
use crate::features::ide::actions::FixCx;
use crate::features::ide::cursor::{TokenAt, pick_ident, token_at};
use crate::features::ide::fill_arms;
use crate::features::ide::print::Printer;
use crate::features::ide::refactor::expand::expansion;
use crate::features::ide::satisfaction::{self, nameable, provided_by, reason_line, satisfiers};
use crate::features::ide::scope;
use crate::features::index::{
    Classified, ImplicitKind, Meaning, ModuleIndex, Occurrence, Role, Unnamed,
};
use crate::features::stdlib::StdService;
use crate::features::{Analyzed, CancelToken};
use crate::server::{ConstReading, ConstValues};
use crate::text::lines::Bom;

/// A document of a snapshot, as a request names it by path.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Source<'s> {
    /// The text the snapshot analyzed.
    pub text: &'s str,
    /// How the client counts a BOM in it (D-1368): the editor's text when
    /// the snapshot holds an open document, else disk text.
    pub bom: Bom,
    file: FileId,
}

/// The document at the absolute, normalized `path` in `snapshot`: a file
/// of the package, or a std file of the std base by its display path
/// (D-1370). `None` for a path the snapshot does not hold.
pub(crate) fn source<'s>(snapshot: &'s Snapshot, path: &Path) -> Option<Source<'s>> {
    let file = snapshot.file_of(path).or_else(|| {
        snapshot.sources().files().find_map(|(file, _)| {
            matches!(
                snapshot.location(file),
                Some(FileLocation::Std(display)) if path.ends_with(display)
            )
            .then_some(file)
        })
    })?;
    let bom = if snapshot.version_of(path).is_some() {
        Bom::Counted
    } else {
        Bom::Hidden
    };
    Some(Source {
        text: snapshot.source(file)?.text(),
        bom,
        file,
    })
}

/// What a hover shows, before it becomes Markdown or plain text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HoverText {
    /// The token the hover is about.
    pub range: TextRange,
    /// Code blocks, in order: a declaration, then an instantiated form.
    pub code: Vec<String>,
    /// Short lines about it: where it is from, a mismatch, a conversion.
    pub notes: Vec<String>,
    /// Its doc comment, as Markdown, with bare fences marked as Cheby.
    pub docs: Option<String>,
}

impl HoverText {
    /// A hover of `range` with one code block.
    fn code(range: TextRange, code: String) -> Self {
        Self {
            range,
            code: vec![code],
            ..Self::default()
        }
    }

    /// The hover as Markdown: fenced code blocks, then the notes, then the
    /// docs, the three parts separated by `---` (X §2.1). With `markdown`
    /// false, the same text without fences, those of the blocks a note
    /// holds (D-1512) included.
    pub(crate) fn render(&self, markdown: bool) -> String {
        let code: Vec<String> = self
            .code
            .iter()
            .map(|block| {
                if markdown {
                    fenced(block)
                } else {
                    block.clone()
                }
            })
            .collect();
        let notes: Vec<String> = self
            .notes
            .iter()
            .map(|note| {
                if markdown {
                    note.clone()
                } else {
                    unfenced(note)
                }
            })
            .collect();
        let parts: Vec<String> = [
            (!code.is_empty()).then(|| code.join("\n")),
            (!notes.is_empty()).then(|| notes.join("\n\n")),
            self.docs.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        parts.join("\n\n---\n\n")
    }
}

/// Where hover reads the docs of std items whose trees the snapshot does
/// not keep (D-1385). The std base is asked only when such docs are
/// needed, so a hover on a local never waits for it to build.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StdDocs<'a> {
    /// No std docs.
    None,
    /// This index.
    Index(&'a StdIndex),
    /// The std base's index, waited for on first need.
    Service(&'a StdService),
}

impl<'a> StdDocs<'a> {
    /// The index, if there is one.
    fn get(self) -> Option<&'a StdIndex> {
        match self {
            Self::None => None,
            Self::Index(index) => Some(index),
            Self::Service(service) => service.index(),
        }
    }
}

impl<'a> From<Option<&'a StdIndex>> for StdDocs<'a> {
    fn from(index: Option<&'a StdIndex>) -> Self {
        index.map_or(Self::None, Self::Index)
    }
}

/// The hover at `offset` of `source`, a document of `analyzed`'s snapshot.
/// `std` serves docs of std items whose trees the snapshot does not keep,
/// and std constants' initializers. `constants` holds what the package's
/// last evaluation said, `None` where constants are never evaluated, and
/// a package constant then shows no value line. `None` where hover has
/// nothing to say (X §1.4).
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
pub(crate) fn hover(
    analyzed: &Analyzed,
    source: &Source<'_>,
    offset: TextSize,
    std: StdDocs<'_>,
    constants: Option<&ConstValues>,
) -> Option<HoverText> {
    let snapshot = &*analyzed.snapshot;
    let view = snapshot.module_at(source.file)?;
    let tree = view.tree()?;
    let cx = Cx {
        analyzed,
        snapshot,
        view,
        index: analyzed.index().of_file(source.file)?,
        printer: Printer::new(snapshot, view),
        std,
        constants,
    };
    let at = token_at(tree.root(), offset);
    if let Some(token) = pick_ident(at) {
        let found = match token.kind() {
            K::LOWER_IDENT | K::UPPER_IDENT => return cx.name(token),
            K::UNDERSCORE => cx.hole(token),
            K::TODO_KW | K::PANIC_KW => cx.todo(token),
            K::CASE_KW => cx.missing(token),
            K::USE_KW | K::GUARD_KW | K::PIPE_GT => cx.short_for(token),
            kind if kind.is_keyword() => None,
            _ => cx.operator(token),
        };
        if found.is_some() {
            return found;
        }
    }
    let literal = |token: &SyntaxToken<'_>| is_literal(token.kind());
    let token = match at {
        TokenAt::None => None,
        TokenAt::One(t) => Some(t).filter(literal),
        TokenAt::Between(l, r) => Some(r).filter(literal).or_else(|| Some(l).filter(literal)),
    }?;
    match token.kind() {
        K::INTERP_START | K::INTERP_END => cx.interpolation(token),
        _ => cx.literal(token),
    }
}

/// Whether a token of `kind` is part of a literal, or a brace of `{x}`.
fn is_literal(kind: K) -> bool {
    matches!(
        kind,
        K::INT_NUMBER
            | K::FLOAT_NUMBER
            | K::RAW_STRING
            | K::STRING_START
            | K::STRING_TEXT
            | K::STRING_ESCAPE
            | K::STRING_END
            | K::INTERP_START
            | K::INTERP_END
    )
}

/// A type as hover shows it at a use: a type, or a call's instantiated
/// signature (F §1.8).
#[derive(Clone, Copy, Debug)]
enum Shown<'s> {
    Ty(Ty),
    Fn { params: &'s [Ty], ret: Ty },
}

/// What one hover reads.
struct Cx<'s> {
    analyzed: &'s Analyzed,
    snapshot: &'s Snapshot,
    view: ModuleView<'s>,
    index: &'s ModuleIndex,
    printer: Printer<'s>,
    std: StdDocs<'s>,
    constants: Option<&'s ConstValues>,
}

impl<'s> Cx<'s> {
    /// The text of `name`.
    fn text(&self, name: Name) -> &'static str {
        self.snapshot.globals().names.get(name)
    }

    /// The facts of the body that holds `offset`, with its item.
    fn body_at(&self, offset: TextSize) -> Option<(DefIndex, &'s BodyFacts)> {
        let item = scope::body_at(self.view, offset)?;
        Some((item, self.view.facts()?.body(item)?))
    }

    /// The type parameters of `def`'s signature: a constructor's are its
    /// type's.
    fn generics(&self, def: DefId) -> Option<&'s Generics> {
        let iface = self.snapshot.interfaces().get(def.module)?;
        match &iface.item(def.index)?.sig {
            ItemSig::Fn(f) => Some(&f.generics),
            ItemSig::Type(t) => Some(&t.generics),
            ItemSig::Alias(a) => Some(&a.generics),
            ItemSig::Ctor(ctor) => match &iface.item(ctor.ty)?.sig {
                ItemSig::Type(t) => Some(&t.generics),
                ItemSig::Fn(_)
                | ItemSig::Ctor(_)
                | ItemSig::Alias(_)
                | ItemSig::Const(_)
                | ItemSig::Interface(_)
                | ItemSig::InterfaceFn(_)
                | ItemSig::Test
                | ItemSig::Error => None,
            },
            ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => None,
        }
    }

    /// The type parameters in force in the body of this module's `item`.
    fn body_generics(&self, item: DefIndex) -> Option<&'s Generics> {
        self.generics(DefId::new(self.view.id(), item))
    }

    /// `shown` as text, or `None` when it is unknown at its head (F §1.8).
    fn shown(&self, shown: Shown<'_>, generics: Option<&Generics>) -> Option<String> {
        match shown {
            Shown::Ty(ty) if self.printer.is_unknown(ty) => None,
            Shown::Ty(ty) => Some(self.printer.type_display(ty, generics)),
            Shown::Fn { params, ret } => {
                let params: Vec<String> = params
                    .iter()
                    .map(|&p| self.printer.type_display(p, generics))
                    .collect();
                let ret = self.printer.type_display(ret, generics);
                Some(format!("fn({}) -> {ret}", params.join(", ")))
            }
        }
    }

    /// An identifier token (F §1.8's rows by parent, through the index).
    fn name(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        match self.index.classify(token.text_range()) {
            Classified::Occurrence(occurrence) => self.occurrence(token, occurrence),
            Classified::Unknown(_) if may_be_local(token) => self.fallback(token),
            Classified::Unnamed(Unnamed::SelfType) => Self::self_type(token),
            Classified::Unknown(_) | Classified::Unnamed(_) | Classified::Missing => None,
        }
    }

    /// A placed name. A punned field shows its value or binding, the
    /// meaning rename acts on (D-1392), with a note for the field.
    fn occurrence(&self, token: SyntaxToken<'s>, o: &Occurrence) -> Option<HoverText> {
        let punned = matches!(o.role, Role::FieldInit | Role::FieldPat)
            .then_some(o.also)
            .flatten();
        let main = self.index.entry(punned.unwrap_or(o.symbol))?;
        let mut hover = match main.meaning {
            Meaning::Module(module) => self.module(token, module),
            Meaning::Item(def) => self.item(token, def, o.role),
            Meaning::Field { ty, name } => Some(self.field(token, ty, name, o.role)),
            Meaning::TypeParam { item, param } => self.type_param(token, item, param),
            Meaning::Local { item, slot } => self.local(token, item, slot, o.role),
        }?;
        if punned.is_some()
            && let Some(Meaning::Field { ty, name }) = self.index.entry(o.symbol).map(|e| e.meaning)
        {
            hover.notes.push(format!(
                "Also the field `{}` of `{}`.",
                self.text(name),
                self.printer.def_name(ty)
            ));
        }
        Some(hover)
    }

    /// The node a path's last segment names a value or pattern at: the
    /// `PATH_EXPR` or `CTOR_PAT` that holds the `PATH`, with the facts of
    /// its body.
    fn use_site(
        &self,
        token: SyntaxToken<'s>,
    ) -> Option<(SyntaxNode<'s>, DefIndex, &'s BodyFacts)> {
        let path = token.parent().filter(|p| p.kind() == K::PATH)?;
        let last = path
            .children_with_tokens()
            .filter_map(cheby_syntax::SyntaxElement::as_token)
            .filter(|t| matches!(t.kind(), K::LOWER_IDENT | K::UPPER_IDENT))
            .last();
        if last != Some(token) {
            return None;
        }
        let grand = path
            .parent()
            .filter(|g| matches!(g.kind(), K::PATH_EXPR | K::CTOR_PAT))?;
        let (item, facts) = self.body_at(token.text_range().start())?;
        Some((grand, item, facts))
    }

    /// The type at a use of a value (F §1.8): the instantiated signature
    /// of a call, else the expression's type, else a pattern's.
    fn use_type(site: SyntaxNode<'_>, facts: &'s BodyFacts) -> Option<Shown<'s>> {
        if site.kind() == K::CTOR_PAT {
            return facts.pat(site.id()).map(Shown::Ty);
        }
        if let Some(call) = facts.call(site.id()) {
            return Some(Shown::Fn {
                params: &call.params,
                ret: call.ret,
            });
        }
        facts.expr(site.id()).map(|e| Shown::Ty(e.ty))
    }

    /// A local: `let total: Int`, `(parameter) x: T`, `use x: T`,
    /// `fn name: T` (X §2.1).
    fn local(
        &self,
        token: SyntaxToken<'s>,
        item: DefIndex,
        slot: u32,
        role: Role,
    ) -> Option<HoverText> {
        let decl = scope::local_decl(self.view, item, slot)?;
        let generics = self.body_generics(item);
        let site = (role == Role::Use).then(|| self.use_site(token)).flatten();
        let ty = site
            .and_then(|(node, _, facts)| Self::use_type(node, facts))
            .or_else(|| scope::local_fact(self.view, item, slot).map(|local| Shown::Ty(local.ty)));
        let prefix = match decl.kind {
            LocalKind::Param | LocalKind::ClosureParam => "(parameter) ",
            LocalKind::Let | LocalKind::CaseArm => "let ",
            LocalKind::UseBinder => "use ",
            LocalKind::LocalFn => "fn ",
        };
        let name = self.text(decl.name);
        let shown = ty.and_then(|ty| self.shown(ty, generics));
        let code = shown.as_ref().map_or_else(
            || format!("{prefix}{name}"),
            |ty| format!("{prefix}{name}: {ty}"),
        );
        let mut hover = HoverText::code(token.text_range(), code);
        if shown.is_none() {
            hover.notes.push("Its type is unknown.".to_owned());
        }
        if let Some((node, _, facts)) = site {
            self.use_notes(node, facts, generics, &mut hover);
        }
        Some(hover)
    }

    /// The notes of a value at `node`: a mismatch there (E0047) and a
    /// conversion to `dyn`.
    fn use_notes(
        &self,
        node: SyntaxNode<'_>,
        facts: &BodyFacts,
        generics: Option<&Generics>,
        hover: &mut HoverText,
    ) {
        if let Some(mismatch) = facts.mismatch_at(node.text_range()) {
            hover.notes.push(format!(
                "Expected `{}`, found `{}`.",
                self.printer.type_display(mismatch.expected, generics),
                self.printer.type_display(mismatch.found, generics)
            ));
        }
        if let Some(conversion) = facts.dyn_at(node.id()) {
            hover.notes.push(format!(
                "Converted to `dyn {}`.",
                self.printer.def_name(conversion.iface)
            ));
        }
    }

    /// The local in scope at `token` with its text, for a name the index
    /// cannot place that could be a local (F §1.8's last row, D-1383).
    fn fallback(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        let found = scope::locals_at(self.view, token.text_range().start())
            .into_iter()
            .find(|local| self.text(local.decl.name) == token.text())?;
        self.local(token, found.item, found.slot, Role::Decl)
    }

    /// An item: its header (F §6.1), an instantiated form at a use, where
    /// it is from, and its docs.
    fn item(&self, token: SyntaxToken<'s>, def: DefId, role: Role) -> Option<HoverText> {
        let iface = self.snapshot.interfaces().get(def.module)?;
        let item = iface.item(def.index)?;
        let mut hover = HoverText::code(token.text_range(), self.printer.item_header(def)?);
        if role == Role::Use
            && let Some((site, body_item, facts)) = self.use_site(token)
        {
            let generics = self.body_generics(body_item);
            if let Some(shown) = self.instantiated(def, item.kind, site, facts)
                && let Some(text) = self.shown(shown, generics)
            {
                hover.code.push(text);
            }
            self.use_notes(site, facts, generics, &mut hover);
        }
        if item.kind == DefKind::Const {
            self.constant_value(def, &mut hover);
        }
        hover.notes.extend(self.origin(def));
        if item.targets != Targets::ALL {
            let on: Vec<String> = item.targets.iter().map(|t| format!("`{t}`")).collect();
            hover.notes.push(if on.is_empty() {
                "On no target.".to_owned()
            } else {
                format!("Only on {}.", on.join(" and "))
            });
        }
        if let Some(message) = &item.deprecated {
            hover.notes.push(if message.is_empty() {
                "Deprecated.".to_owned()
            } else {
                format!("Deprecated: {message}")
            });
        }
        // The hovers of `+` and `{x}` are about the call, not the
        // function (D-2154).
        if !matches!(role, Role::Implicit(_)) {
            self.satisfaction(def, item.kind, &mut hover);
        }
        hover.docs = self.item_docs(def);
        Some(hover)
    }

    /// The satisfaction lines of the item `def` of `kind` (D-2154).
    fn satisfaction(&self, def: DefId, kind: DefKind, hover: &mut HoverText) {
        match kind {
            DefKind::Type => self.type_satisfaction(def, hover),
            DefKind::Alias => {
                if let Some(head) = satisfaction::alias_head(self.snapshot, def) {
                    self.type_satisfaction(head, hover);
                }
            }
            DefKind::Fn => hover.notes.extend(self.provides(def)),
            DefKind::Interface => hover.notes.extend(self.satisfied_by(def)),
            DefKind::Const
            | DefKind::InterfaceFn
            | DefKind::Ctor
            | DefKind::Test
            | DefKind::Check => {}
        }
    }

    /// What the type `ty` satisfies, then, for a type of the session's own
    /// modules read from one of them, what it nearly satisfies, one line
    /// each (D-2150, D-2151, D-2154). Both sorted by display name and cut
    /// at [`MAX_SATISFIED`] and [`MAX_NEAR`]; an interface the cursor's
    /// module cannot name is left out (D-2152).
    fn type_satisfaction(&self, ty: DefId, hover: &mut HoverText) {
        let found = satisfaction::satisfaction(self.analyzed, self.view, ty);
        let generics = self.generics(ty);
        let mut satisfied: Vec<(String, String)> = found
            .satisfied
            .iter()
            .filter(|s| nameable(self.snapshot, self.view, s.iface))
            .map(|s| {
                (
                    self.printer.def_name(s.iface),
                    self.condition(&s.when, generics),
                )
            })
            .collect();
        satisfied.sort();
        let names = satisfied
            .iter()
            .map(|(name, when)| format!("`{name}`{when}"))
            .collect();
        if let Some(list) = listed(names, MAX_SATISFIED) {
            hover.notes.push(format!("Satisfies {list}."));
        }
        // `near_misses`' rule: nothing from a view that is not own
        // (D-2151). A second line behind `compute`, which keeps near
        // misses only for own types, which such a view never sees.
        if !self.view.is_own() {
            return;
        }
        let mut near: Vec<(String, String)> = found
            .near
            .iter()
            .filter(|n| nameable(self.snapshot, self.view, n.iface))
            .filter_map(|n| {
                let reason = reason_line(self.snapshot, self.view, ty, n)?;
                Some((self.printer.def_name(n.iface), reason))
            })
            .collect();
        near.sort();
        let more = near.len().saturating_sub(MAX_NEAR);
        for (name, reason) in near.iter().take(MAX_NEAR) {
            hover.notes.push(format!("Almost `{name}`: {reason}."));
        }
        if more > 0 {
            hover.notes.push(format!("And {more} more."));
        }
    }

    /// " when `T: Show`" for the conditions `when` on the parameters of
    /// `generics`, a type's (D-064): each parameter once, in the type's
    /// parameter order, its interfaces sorted by display name and joined
    /// by ` + `, the parameters by `, ` in one code span (D-2171). Empty
    /// with no condition.
    fn condition(&self, when: &[(ParamIdx, DefId)], generics: Option<&Generics>) -> String {
        let mut params: Vec<(ParamIdx, Vec<String>)> = Vec::new();
        for &(param, iface) in when {
            let name = self.printer.def_name(iface);
            match params.iter_mut().find(|(p, _)| *p == param) {
                Some((_, ifaces)) => ifaces.push(name),
                None => params.push((param, vec![name])),
            }
        }
        if params.is_empty() {
            return String::new();
        }
        params.sort_by_key(|&(param, _)| param);
        let parts: Vec<String> = params
            .into_iter()
            .map(|(param, mut ifaces)| {
                ifaces.sort();
                let name = generics
                    .and_then(|g| g.params.get(param))
                    .map_or("?", |p| self.text(p.name));
                format!("{name}: {}", ifaces.join(" + "))
            })
            .collect();
        format!(" when `{}`", parts.join(", "))
    }

    /// "Makes `Point` satisfy `Show`." for the function `func`, one line
    /// per type it makes satisfy an interface the cursor's module can name,
    /// in `provided_by`'s order, its interfaces sorted by display name
    /// (D-2153, D-2154).
    fn provides(&self, func: DefId) -> Vec<String> {
        let mut by_type: Vec<(DefId, Vec<(String, String)>)> = Vec::new();
        for provided in provided_by(self.analyzed, self.view, func) {
            if !nameable(self.snapshot, self.view, provided.iface) {
                continue;
            }
            let generics = self.generics(provided.ty);
            let entry = (
                self.printer.def_name(provided.iface),
                self.condition(&provided.when, generics),
            );
            match by_type.iter_mut().find(|(ty, _)| *ty == provided.ty) {
                Some((_, ifaces)) => ifaces.push(entry),
                None => by_type.push((provided.ty, vec![entry])),
            }
        }
        by_type
            .into_iter()
            .filter_map(|(ty, mut ifaces)| {
                ifaces.sort();
                ifaces.dedup();
                let names = ifaces
                    .iter()
                    .map(|(name, when)| format!("`{name}`{when}"))
                    .collect();
                let list = listed(names, usize::MAX)?;
                Some(format!(
                    "Makes `{}` satisfy {list}.",
                    self.printer.def_name(ty)
                ))
            })
            .collect()
    }

    /// How many types satisfy the interface `iface` (D-2154): those of the
    /// session's own modules, then the others, of dependencies, std and
    /// the builtin module, among the types the cursor's module can name
    /// (D-2152). An empty interface is satisfied by every type (D-166).
    fn satisfied_by(&self, iface: DefId) -> Option<String> {
        let interfaces = self.snapshot.interfaces();
        let read = |def: DefId| interfaces.get(def.module).and_then(|i| i.item(def.index));
        if interface_fns(iface, &read).ok()?.is_empty() {
            return Some("Satisfied by every type.".to_owned());
        }
        // Hover has no cancel token, and a fresh one is never cancelled
        // (G2 plan §1.1, P-14).
        let found = satisfiers(self.analyzed, self.view, iface, &CancelToken::new()).ok()?;
        // The builtin module is no own module, in a std checkout too
        // (D-1703).
        let own = found
            .iter()
            .filter(|s| {
                self.snapshot
                    .module(s.ty.module)
                    .is_some_and(ModuleView::is_own)
            })
            .count();
        let others = found.len().saturating_sub(own);
        let types = |n: usize| if n == 1 { "type" } else { "types" };
        Some(match (own, others) {
            (0, 0) => "Satisfied by no loaded type.".to_owned(),
            (0, others) => format!(
                "Satisfied by {others} {} outside the package.",
                types(others)
            ),
            (own, 0) => format!("Satisfied by {own} {} of the package.", types(own)),
            (own, others) => format!(
                "Satisfied by {own} {} of the package and {others} {}.",
                types(own),
                if others == 1 { "other" } else { "others" }
            ),
        })
    }

    /// The instantiated form of a generic function or constructor at a use
    /// (F §6.1): the call's signature, or the type of the value or pattern.
    fn instantiated(
        &self,
        def: DefId,
        kind: DefKind,
        site: SyntaxNode<'_>,
        facts: &'s BodyFacts,
    ) -> Option<Shown<'s>> {
        let generic = kind == DefKind::InterfaceFn
            || self.generics(def).is_some_and(|g| !g.params.is_empty());
        if !generic {
            return None;
        }
        match (kind, Self::use_type(site, facts)?) {
            (DefKind::Ctor, Shown::Fn { ret, .. }) => Some(Shown::Ty(ret)),
            (DefKind::Fn | DefKind::InterfaceFn | DefKind::Ctor, shown) => Some(shown),
            _ => None,
        }
    }

    /// The value line of the constant `def` (X §2.1's constant value rule,
    /// plan §1.8, D-1413, D-1490, D-1491, D-1496, D-1497, D-1501, D-1503,
    /// D-1510 to D-1512). A current value joins the header, `const LIMIT:
    /// Int = 100`, or, when the two would pass [`VALUE_WIDTH`] columns,
    /// follows it in a block of its own (D-1512). A stale one leaves the
    /// header alone and adds "`100` when last saved", or, while a run is
    /// due or running, "`100` when last evaluated; the new save is being
    /// evaluated." (D-1511), with the same block for a long value. A value
    /// is stale when a module file it reaches has other text in the
    /// snapshot than its run read (D-1510), and every value is while the
    /// server starts no run for errors on disk (D-1503). A constant whose
    /// evaluation failed names the diagnostic's code. One with no value
    /// says that the constants are being evaluated while a run is due or
    /// running (D-1511); else that values come on save, or, after a run
    /// that failed or was cut short, that it is not evaluated, or, after a
    /// run skipped because the saved files have errors or one the server
    /// did not start for them, that saving gives the value (D-1497,
    /// D-1501). A std constant shows its initializer as written, cut as a
    /// value is (D-1496), and never asks the child, and so does a constant
    /// of a dependency, which the child does not evaluate. A package that
    /// never evaluates (`constants` is `None`: Windows, single-file mode,
    /// `constants.evaluate` off) shows no line.
    fn constant_value(&self, def: DefId, hover: &mut HoverText) {
        let Some(view) = self.snapshot.module(def.module) else {
            return;
        };
        // A std constant, and a dependency's, shows its initializer as
        // written (D-1496). In a std checkout, std's modules are the
        // session's own, none of their constants is evaluated, and the
        // initializer is the checkout's text, not the std index's (D-1700).
        if !view.is_own() || self.snapshot.is_std_checkout() {
            let written = || self.snapshot.const_initializer(def);
            let initializer = if view.is_own() {
                written()
            } else {
                self.snapshot
                    .key_of(def)
                    .and_then(|key| self.std.get()?.get(&key)?.initializer.clone())
                    .or_else(written)
            };
            if let Some(initializer) = initializer {
                show_initializer(hover, initializer);
            }
            return;
        }
        let Some(values) = self.constants else {
            return;
        };
        let Some(symbol) = self.snapshot.key_of(def) else {
            return;
        };
        let header = hover.code.first().cloned().unwrap_or_default();
        let line = match values.reading(&symbol, self.snapshot) {
            ConstReading::Value {
                text,
                truncated,
                stale: false,
                ..
            } => {
                let shown = shown_value(text, truncated);
                if fits_header(&header, &shown) {
                    if let Some(header) = hover.code.first_mut() {
                        header.push_str(" = ");
                        header.push_str(&shown);
                    }
                } else {
                    hover.code.push(value_block(&shown));
                }
                truncated.then(|| "The value is cut short.".to_owned())
            }
            ConstReading::Value {
                text,
                truncated,
                stale: true,
                evaluating,
            } => {
                let shown = shown_value(text, truncated);
                let value = if fits_header(&header, &shown) {
                    format!("{} ", inline_code(&shown))
                } else {
                    format!("{}\n", fenced(&value_block(&shown)))
                };
                Some(if evaluating {
                    format!("{value}when last evaluated; the new save is being evaluated.")
                } else {
                    format!("{value}when last saved.")
                })
            }
            ConstReading::Failed { code } => Some(format!("Evaluation failed, see `{code}`.")),
            ConstReading::Evaluating => {
                Some("Not evaluated yet: the constants are being evaluated.".to_owned())
            }
            ConstReading::NotYet => {
                Some("Not evaluated yet: values are computed on save.".to_owned())
            }
            ConstReading::SkippedForErrors => Some(
                "Not evaluated yet: the saved files have errors; values are computed on save."
                    .to_owned(),
            ),
            ConstReading::AfterFailure => Some(
                "Not evaluated: the last evaluation failed or was cut short (see \
                 `cheby/status`)."
                    .to_owned(),
            ),
        };
        hover.notes.extend(line);
    }

    /// Where `def` is declared: its module as the package writes it in an
    /// import, or a builtin's home module. A module of a package that the
    /// manifest does not name shows under that package's identity.
    /// `None` for an item of a single-file document (D-1477).
    fn origin(&self, def: DefId) -> Option<String> {
        if super::is_synthetic(self.snapshot, def.module) {
            return None;
        }
        let path = if def.module == ModuleId::BUILTIN {
            let &(_, segment) = builtin::HOMES.iter().find(|(home, _)| *home == def)?;
            builtin::home_path(segment)
        } else {
            match self.snapshot.written_path(def.module) {
                Some(path) => path,
                None => self.snapshot.table().get(def.module)?.path.clone(),
            }
        };
        Some(format!("Defined in `{path}`."))
    }

    /// The doc comment of `def`, from its module's tree, else from the std
    /// index (D-1385). A module of the session, a std checkout's included,
    /// reads only its own tree, never the binary's text (D-1700).
    fn item_docs(&self, def: DefId) -> Option<String> {
        let view = self.snapshot.module(def.module);
        let local = view.and_then(|view| {
            let resolved = view.resolved()?;
            item_docs(view.tree()?, resolved.item(def.index)?)
        });
        let docs = local.or_else(|| {
            if view.is_some_and(ModuleView::is_own) {
                return None;
            }
            let key = self.snapshot.key_of(def)?;
            self.std.get()?.get(&key)?.doc.clone()
        })?;
        Some(popup_docs(&docs))
    }

    /// A field: `radius: Float`, its type, and its docs.
    fn field(&self, token: SyntaxToken<'s>, ty: DefId, name: Name, role: Role) -> HoverText {
        let at_use = (!role.is_decl())
            .then(|| {
                let (item, facts) = self.body_at(token.text_range().start())?;
                let field = facts.field_at(token.text_range().start())?;
                Some((field.ty?, self.body_generics(item)))
            })
            .flatten();
        let shown = at_use
            .or_else(|| Some((self.declared_field(ty, name)?, self.generics(ty))))
            .and_then(|(field_ty, generics)| self.shown(Shown::Ty(field_ty), generics));
        let text = self.text(name);
        let mut hover = HoverText::code(
            token.text_range(),
            shown.map_or_else(|| text.to_owned(), |t| format!("{text}: {t}")),
        );
        hover
            .notes
            .push(format!("Field of `{}`.", self.printer.def_name(ty)));
        hover.docs = self.field_docs(ty, text).map(|d| popup_docs(&d));
        hover
    }

    /// The declared type of field `name` of the type `ty`: the first
    /// constructor's that has it (D-071 gives them one type).
    fn declared_field(&self, ty: DefId, name: Name) -> Option<Ty> {
        let iface = self.snapshot.interfaces().get(ty.module)?;
        iface.items.iter().find_map(|item| match &item.sig {
            ItemSig::Ctor(ctor) if item.parent == Some(ty.index) => match &ctor.fields {
                CtorFields::Named(fields) => fields.iter().find(|(n, _)| *n == name).map(|f| f.1),
                CtorFields::Unit | CtorFields::Positional(_) => None,
            },
            ItemSig::Fn(_)
            | ItemSig::Type(_)
            | ItemSig::Ctor(_)
            | ItemSig::Alias(_)
            | ItemSig::Const(_)
            | ItemSig::Interface(_)
            | ItemSig::InterfaceFn(_)
            | ItemSig::Test
            | ItemSig::Error => None,
        })
    }

    /// The doc comment of field `name` of `ty`, from its module's tree,
    /// else, outside the session's own modules, from the std index.
    fn field_docs(&self, ty: DefId, name: &str) -> Option<String> {
        let view = self.snapshot.module(ty.module);
        let local =
            view.and_then(|view| field_docs(view.tree()?, view.resolved()?.item(ty.index)?, name));
        local.or_else(|| {
            if view.is_some_and(ModuleView::is_own) {
                return None;
            }
            let key = self.snapshot.key_of(ty)?;
            let item = self.std.get()?.get(&key)?;
            item.fields.iter().find(|f| f.name == name)?.doc.clone()
        })
    }

    /// A type parameter: `T: Show + Compare`, and its owner.
    fn type_param(
        &self,
        token: SyntaxToken<'s>,
        item: DefId,
        param: ParamIdx,
    ) -> Option<HoverText> {
        let generic = self.generics(item)?.params.get(param)?;
        let name = self.text(generic.name);
        let bounds: Vec<String> = generic
            .bounds
            .iter()
            .map(|&b| self.printer.def_name(b))
            .collect();
        let code = if bounds.is_empty() {
            name.to_owned()
        } else {
            format!("{name}: {}", bounds.join(" + "))
        };
        let mut hover = HoverText::code(token.text_range(), code);
        hover.notes.push(format!(
            "Type parameter of `{}`.",
            self.printer.def_name(item)
        ));
        Some(hover)
    }

    /// A module: `import std::list`, and the first paragraph of its `//!`
    /// comment (X §2.1).
    fn module(&self, token: SyntaxToken<'s>, module: ModuleId) -> Option<HoverText> {
        let path = &self.snapshot.table().get(module)?.path;
        let mut hover = HoverText::code(token.text_range(), format!("import {path}"));
        let local = self
            .snapshot
            .module(module)
            .and_then(ModuleView::tree)
            .and_then(|tree| SourceFile::cast(tree.root()))
            .map(|file| module_doc_text(file.module_docs()));
        // The session's own module, a std checkout's included, has only
        // its own docs (D-1700).
        let own = self.snapshot.module(module).is_some_and(ModuleView::is_own);
        let docs = local.filter(|d| !d.trim().is_empty()).or_else(|| {
            if own {
                return None;
            }
            self.std.get()?.module(&path.to_string())?.doc.clone()
        });
        hover.docs = docs
            .as_deref()
            .and_then(|d| d.split("\n\n").map(str::trim).find(|p| !p.is_empty()))
            .map(cheby_fences);
        Some(hover)
    }

    /// `Self` in an interface.
    fn self_type(token: SyntaxToken<'s>) -> Option<HoverText> {
        let decl = token
            .parent()?
            .ancestors()
            .find(|n| n.kind() == K::INTERFACE_DECL)?;
        let name = decl.first_token_of_kind(K::UPPER_IDENT)?;
        let mut hover = HoverText::code(token.text_range(), "Self".to_owned());
        hover
            .notes
            .push(format!("The type that satisfies `{}`.", name.text()));
        Some(hover)
    }

    /// An operator that calls an interface function (§8.7), or `==` and
    /// `!=`, which are built in (D-047).
    fn operator(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        let range = token.text_range();
        let implicit = self
            .index
            .implicit_at(range.start())
            .into_iter()
            .find(|o| o.range == range && o.role == Role::Implicit(ImplicitKind::Operator));
        if let Some(occurrence) = implicit {
            let Meaning::Item(def) = self.index.entry(occurrence.symbol)?.meaning else {
                return None;
            };
            let mut hover = self.item(token, def, Role::Implicit(ImplicitKind::Operator))?;
            hover
                .notes
                .insert(0, format!("`{}` calls this function.", token.text()));
            return Some(hover);
        }
        let in_binary = token.parent().is_some_and(|p| p.kind() == K::BIN_EXPR);
        (in_binary && matches!(token.kind(), K::EQ2 | K::NEQ)).then(|| HoverText {
            range,
            notes: vec![format!(
                "`{}` is built in and compares structurally.",
                token.text()
            )],
            ..HoverText::default()
        })
    }

    /// A brace of `{x}`: the `show` it calls.
    fn interpolation(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        let node = token.parent().filter(|p| p.kind() == K::INTERPOLATION)?;
        let occurrence = self
            .index
            .implicit_at(token.text_range().start())
            .into_iter()
            .find(|o| {
                o.range == node.text_range() && o.role == Role::Implicit(ImplicitKind::Show)
            })?;
        let Meaning::Item(def) = self.index.entry(occurrence.symbol)?.meaning else {
            return None;
        };
        let mut hover = self.item(token, def, Role::Implicit(ImplicitKind::Show))?;
        hover
            .notes
            .insert(0, "This interpolation calls this function.".to_owned());
        Some(hover)
    }

    /// The `_` of a capture or a pipe stage: the type of the value that
    /// fills it, from the call's instantiated signature (F §1.4).
    fn hole(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        let hole = token.parent().filter(|p| p.kind() == K::HOLE)?;
        let call = hole.ancestors().find_map(CallExpr::cast).filter(|call| {
            call.arg_list()
                .is_some_and(|l| Some(l.syntax()) == hole.parent())
        })?;
        let position = call.args().position(|arg| arg.syntax() == hole)?;
        let callee = call.callee()?.syntax();
        let (item, facts) = self.body_at(token.text_range().start())?;
        let &ty = facts.call(callee.id())?.params.get(position)?;
        let shown = self.shown(Shown::Ty(ty), self.body_generics(item))?;
        let mut hover = HoverText::code(token.text_range(), shown);
        hover
            .notes
            .push("`_` is filled with a value of this type.".to_owned());
        Some(hover)
    }

    /// A literal: its type, which context decides (§8.6.1).
    fn literal(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        let node = token
            .parent()?
            .ancestors()
            .take_while(|n| matches!(n.kind(), K::LITERAL | K::STRING_LIT | K::LITERAL_PAT))
            .last()?;
        let (item, facts) = self.body_at(token.text_range().start())?;
        let ty = facts
            .expr(node.id())
            .map(|e| e.ty)
            .or_else(|| facts.pat(node.id()))?;
        let shown = self.shown(Shown::Ty(ty), self.body_generics(item))?;
        Some(HoverText::code(token.text_range(), shown))
    }

    /// The `case` of a `case` that misses values (§6.4): the patterns it has
    /// no arm for, at most [`MAX_MISSING`] of them (D-2409). Nothing for one
    /// that misses none.
    fn missing(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        let case = token.parent().filter(|p| p.kind() == K::CASE_EXPR)?;
        let (rows, more) = fill_arms::missing(self.snapshot, &self.printer, self.view, case)?;
        let rows = rows.iter().map(|row| inline_code(row)).collect();
        let note = match listed(rows, MAX_MISSING) {
            Some(list) if more => format!("No arm for {list}, among others."),
            Some(list) => format!("No arm for {list}."),
            None => "Some values have no arm.".to_owned(),
        };
        Some(HoverText {
            range: token.text_range(),
            notes: vec![note],
            ..HoverText::default()
        })
    }

    /// `use`, `guard` and `|>`: the code they are short for (D-2408).
    /// Nothing where the refactor that writes it refuses.
    fn short_for(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        let tree = self.view.tree()?;
        let std = StdService::none();
        let cancel = CancelToken::new();
        let fix = FixCx {
            analyzed: self.analyzed,
            view: self.view,
            report: None,
            substituted: false,
            context: &[],
            text: tree.text(),
            std: &std,
            resolve_edits: false,
            disabled_support: false,
            cancel: &cancel,
        };
        let code = expansion(&fix, tree, token)?;
        Some(HoverText {
            range: token.text_range(),
            notes: vec![format!("Short for:\n{}", fenced(&code))],
            ..HoverText::default()
        })
    }

    /// `todo` and `panic`: the type their context expects (D-1426,
    /// `ExprFact.expected`), else their own.
    fn todo(&self, token: SyntaxToken<'s>) -> Option<HoverText> {
        let node = token
            .parent()
            .filter(|p| matches!(p.kind(), K::TODO_EXPR | K::PANIC_EXPR))?;
        let (item, facts) = self.body_at(token.text_range().start())?;
        let fact = facts.expr(node.id())?;
        let generics = self.body_generics(item);
        let shown = fact
            .expected
            .and_then(|ty| self.shown(Shown::Ty(ty), generics))
            .or_else(|| self.shown(Shown::Ty(fact.ty), generics))?;
        Some(HoverText::code(token.text_range(), shown))
    }
}

/// Whether an unplaced name `token` could be a local, so that the name
/// fallback may answer (F §1.8's last row): a name inside an `ERROR`
/// node, a one-segment path or an interpolation's root. A field, a later
/// path segment or an interpolation's field never names a local.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn may_be_local(token: SyntaxToken<'_>) -> bool {
    let Some(parent) = token.parent() else {
        return false;
    };
    let idents = || {
        parent
            .children_with_tokens()
            .filter_map(cheby_syntax::SyntaxElement::as_token)
            .filter(|t| matches!(t.kind(), K::LOWER_IDENT | K::UPPER_IDENT))
    };
    match parent.kind() {
        K::ERROR => true,
        K::PATH => idents().count() == 1,
        K::INTERPOLATION => idents().next() == Some(token),
        _ => false,
    }
}

/// At most this many satisfied interfaces in a type's hover, then "and N
/// more" (D-2154).
const MAX_SATISFIED: usize = 8;

/// At most this many near-miss lines in a type's hover, then "And N
/// more." (D-2154).
const MAX_NEAR: usize = 5;

/// At most this many missing patterns in a `case`'s hover, then "and N
/// more" (D-2409).
const MAX_MISSING: usize = 8;

/// `items` as one list, `a`, `a and b`, `a, b and c`, the first `max`
/// of them, then "N more" for the rest (D-2154). `None` for no item.
fn listed(items: Vec<String>, max: usize) -> Option<String> {
    let more = items.len().saturating_sub(max);
    let mut shown: Vec<String> = items.into_iter().take(max).collect();
    if more > 0 {
        shown.push(format!("{more} more"));
    }
    let last = shown.pop()?;
    Some(if shown.is_empty() {
        last
    } else {
        format!("{} and {last}", shown.join(", "))
    })
}

/// Joins a written initializer, std's or a dependency's, to the header of
/// `hover` after ` = `, cut as [`written_initializer`] cuts it (D-1413,
/// D-1491, D-1496).
fn show_initializer(hover: &mut HoverText, initializer: String) {
    if let Some(header) = hover.code.first_mut() {
        header.push_str(" = ");
        header.push_str(&written_initializer(initializer));
    }
}

/// A written initializer, std's or a dependency's, as hover shows it: cut
/// at [`MAX_TEXT`] characters with `…`, the cut and the mark of a value
/// the child computed (D-1413, D-1496).
fn written_initializer(text: String) -> String {
    match cut_text(text, MAX_TEXT) {
        (text, false) => text,
        (text, true) => format!("{text}…"),
    }
}

/// A constant's value as hover shows it: its text, with `…` when the
/// child cut it (D-1413).
fn shown_value(text: String, truncated: bool) -> String {
    if truncated {
        format!("{text}…")
    } else {
        text
    }
}

/// The columns past which a constant's header and value no longer share
/// a line, and the width its block is broken to (D-1512).
const VALUE_WIDTH: usize = 80;

/// Whether `header`, a constant's declaration, and `shown`, its value,
/// fit on one line as `header = shown` in [`VALUE_WIDTH`] columns
/// (D-1512).
fn fits_header(header: &str, shown: &str) -> bool {
    let last = header.rsplit('\n').next().unwrap_or(header);
    last.chars()
        .count()
        .saturating_add(3)
        .saturating_add(shown.chars().count())
        <= VALUE_WIDTH
}

/// `shown`, a value's debug text (§3.13), broken by its brackets as
/// `cheby fmt` breaks a literal, in [`VALUE_WIDTH`] columns (D-1512): a
/// group that fits stays on its line; one that does not puts each element
/// or field on a line of its own, two spaces deeper, with a trailing
/// comma, and a call's last argument that can break by itself, a list, a
/// record or such a call, hugs its parentheses, as in
/// `map::from_list([`. A string is never split, and its escapes do not
/// count as brackets. A value cut at 4,096 characters leaves its open
/// groups open, and its `…` stays at its end.
fn value_block(shown: &str) -> String {
    let (mut elems, _) = elements(&mut shown.chars().peekable(), None);
    let pieces = elems.pop().unwrap_or_default();
    print(&pieces_doc(&pieces), VALUE_WIDTH)
}

/// A piece of a value's debug text: text with no bracket, or a group in
/// brackets.
#[derive(Debug)]
enum Piece {
    Text(String),
    Group(Group),
}

/// A bracketed group of a value's debug text: a list, a record's fields,
/// a call's arguments or a tuple.
#[derive(Debug)]
struct Group {
    /// `(`, `[` or `{`.
    open: char,
    /// The closing bracket, `None` when the value was cut inside the group.
    close: Option<char>,
    /// The elements between its commas, trimmed.
    elems: Vec<Vec<Piece>>,
    /// The text has a comma after the last element, as a one-element tuple
    /// has.
    kept_comma: bool,
    /// The group follows a name: a call's arguments, or a record's fields.
    named: bool,
}

/// The closing bracket of `open`.
const fn closing(open: char) -> char {
    match open {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

/// Reads `chars` up to `close`, or to the end: the elements between its
/// top-level commas, each as its pieces, and whether `close` came. With
/// `close` `None`, the whole text is one element and a comma is text.
fn elements(chars: &mut Peekable<Chars<'_>>, close: Option<char>) -> (Vec<Vec<Piece>>, bool) {
    let mut elems = Vec::new();
    let mut elem: Vec<Piece> = Vec::new();
    let mut text = String::new();
    let flush = |text: &mut String, elem: &mut Vec<Piece>| {
        if !text.is_empty() {
            elem.push(Piece::Text(std::mem::take(text)));
        }
    };
    let closed = loop {
        let Some(c) = chars.next() else {
            break false;
        };
        match c {
            '"' => {
                text.push(c);
                string_rest(chars, &mut text);
            }
            '(' | '[' | '{' => {
                // After a name, `Some(` or `Point {`, not after `, ` or
                // `x: `.
                let named = text
                    .trim_end()
                    .chars()
                    .last()
                    .is_some_and(|last| last.is_alphanumeric() || last == '_');
                flush(&mut text, &mut elem);
                let shut = closing(c);
                let (inner, closed) = elements(chars, Some(shut));
                elem.push(Piece::Group(Group::new(
                    c,
                    closed.then_some(shut),
                    inner,
                    named,
                )));
            }
            ',' if close.is_some() => {
                flush(&mut text, &mut elem);
                elems.push(std::mem::take(&mut elem));
            }
            c if Some(c) == close => break true,
            c => text.push(c),
        }
    };
    flush(&mut text, &mut elem);
    elems.push(elem);
    (elems, closed)
}

/// Reads the rest of a string literal into `text`, its closing quote
/// included: a backslash takes the character after it, so `\"` does not
/// end it (§3.13). A value cut inside the string ends it.
fn string_rest(chars: &mut Peekable<Chars<'_>>, text: &mut String) {
    while let Some(c) = chars.next() {
        text.push(c);
        match c {
            '\\' => text.extend(chars.next()),
            '"' => return,
            _ => {}
        }
    }
}

impl Group {
    /// The group of `open`, closed by `close`, with its raw elements
    /// trimmed: the space at each element's ends goes, and an empty last
    /// element after a comma is a kept comma.
    fn new(open: char, close: Option<char>, mut elems: Vec<Vec<Piece>>, named: bool) -> Self {
        for elem in &mut elems {
            if let Some(Piece::Text(text)) = elem.first_mut() {
                *text = text.trim_start().to_owned();
            }
            if let Some(Piece::Text(text)) = elem.last_mut() {
                *text = text.trim_end().to_owned();
            }
            elem.retain(|piece| !matches!(piece, Piece::Text(text) if text.is_empty()));
        }
        let kept_comma = elems.len() > 1 && elems.last().is_some_and(Vec::is_empty);
        if kept_comma || (elems.len() == 1 && elems.first().is_some_and(Vec::is_empty)) {
            elems.pop();
        }
        Self {
            open,
            close,
            elems,
            kept_comma,
            named,
        }
    }

    /// Whether the group, coming last in a call's arguments, can break by
    /// itself and hug the call's parentheses, as `cheby fmt`'s `hugs`
    /// says: a list, a record, or a call whose own last argument does.
    fn hugs(&self) -> bool {
        match self.open {
            '[' => true,
            '{' => self.named,
            _ => self.named && self.elems.last().is_some_and(|last| element_hugs(last)),
        }
    }

    /// The group as a document (`cheby fmt`'s list layout).
    fn doc(&self) -> Doc {
        let open = Doc::text(&self.open.to_string());
        let close = self.close.map(|c| Doc::text(&c.to_string()));
        if self.elems.is_empty() && !self.kept_comma {
            return Doc::concat(vec![open, close.unwrap_or(Doc::Nil)]);
        }
        // A record's fields have a space inside their braces.
        let edge = || {
            if self.open == '{' {
                Doc::line()
            } else {
                Doc::softline()
            }
        };
        let elems: Vec<Doc> = self.elems.iter().map(|elem| pieces_doc(elem)).collect();
        let mut body = vec![edge()];
        for (i, elem) in elems.iter().enumerate() {
            if i > 0 {
                body.push(Doc::text(","));
                body.push(Doc::line());
            }
            body.push(elem.clone());
        }
        if self.kept_comma {
            body.push(Doc::text(","));
        } else if close.is_some() {
            body.push(Doc::if_break(Doc::text(","), Doc::Nil));
        }
        let mut parts = vec![open.clone(), Doc::nest(2, Doc::concat(body))];
        if let Some(close) = &close {
            parts.push(edge());
            parts.push(close.clone());
        }
        let normal = Doc::group(Doc::concat(parts));
        let hug_last = self.open == '(' && self.named && !self.kept_comma;
        match self.elems.last().zip(elems.split_last()) {
            Some((last, (last_doc, firsts))) if hug_last && element_hugs(last) => {
                let mut flat = Vec::new();
                for elem in firsts {
                    flat.push(elem.clone());
                    flat.push(Doc::text(", "));
                }
                let mut hug = vec![open, Doc::flat(Doc::concat(flat)), last_doc.expand_last()];
                hug.extend(close);
                Doc::choice(
                    Doc::flat(normal.clone()),
                    Doc::choice(Doc::concat(hug), normal),
                )
            }
            _ => normal,
        }
    }
}

/// Whether an element can hug its call's parentheses when it comes last:
/// a group, after a name or nothing, that [`Group::hugs`].
fn element_hugs(pieces: &[Piece]) -> bool {
    match pieces {
        [Piece::Group(group)] | [Piece::Text(_), Piece::Group(group)] => group.hugs(),
        _ => false,
    }
}

/// An element's pieces as one document.
fn pieces_doc(pieces: &[Piece]) -> Doc {
    Doc::concat(
        pieces
            .iter()
            .map(|piece| match piece {
                Piece::Text(text) => Doc::text(text),
                Piece::Group(group) => group.doc(),
            })
            .collect(),
    )
}

/// `block` as a Markdown code block of Cheby: fenced by a run of at least
/// three backticks, longer than any in it, so a value that holds three
/// backticks does not close the block early.
fn fenced(block: &str) -> String {
    let fence = "`".repeat(longest_backticks(block).saturating_add(1).max(3));
    format!("{fence}cheby\n{block}\n{fence}")
}

/// `note` without the lines of the fences [`fenced`] put in it, for a
/// client that takes no Markdown. A note's own lines never consist of
/// backticks alone: a value's strings are quoted.
fn unfenced(note: &str) -> String {
    note.split('\n')
        .filter(|line| {
            let text = line.strip_suffix("cheby").unwrap_or(line);
            !(text.len() >= 3 && text.chars().all(|c| c == '`'))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The length of the longest run of backticks in `text`.
fn longest_backticks(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// `text` as Markdown inline code: fenced by a run of backticks longer
/// than any in it, with a space inside when it starts or ends with one, so
/// a value that holds backticks shows as it is.
fn inline_code(text: &str) -> String {
    let fence = "`".repeat(longest_backticks(text).saturating_add(1));
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// The doc comment `docs` for a popup (D-2444): its text, its first short
/// example, and a line that counts the others.
pub(crate) fn popup_docs(docs: &str) -> String {
    let (text, left_out) = brief(docs, true);
    let mut out = cheby_fences(&text);
    if left_out == 0 {
        return out;
    }
    let more = if out.contains("```cheby") {
        " more"
    } else {
        ""
    };
    let noun = if left_out == 1 { "example" } else { "examples" };
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    let _ = write!(out, "_{left_out}{more} {noun} in the source._");
    out
}

/// `docs` with the opening fence of each example tagged `cheby` alone, since
/// a block without a tag is Cheby too (§13.10), and an editor colours a
/// block by a tag it knows: `no_run` and `cheby should_panic` are none.
fn cheby_fences(docs: &str) -> String {
    let mut open = false;
    let lines: Vec<String> = docs
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let Some(info) = trimmed.strip_prefix("```") else {
                return line.to_owned();
            };
            let was_open = open;
            open = !open;
            // A tag with a wrong word (E0082) is an example's as well.
            if !was_open && !matches!(parse_fence(info), Ok(None)) {
                let indent = line.len().saturating_sub(trimmed.len());
                format!("{}```cheby", line.get(..indent).unwrap_or(""))
            } else {
                line.to_owned()
            }
        })
        .collect();
    lines.join("\n")
}

#[cfg(test)]
#[path = "hover_tests.rs"]
pub(crate) mod tests;
