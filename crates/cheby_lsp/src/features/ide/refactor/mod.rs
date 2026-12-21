//! Refactors (X §6.7, plan W13): rewrites that keep meaning and comments
//! (D-1401), offered as `refactor.rewrite`, `refactor.extract` and
//! `refactor.inline` actions with no edit and computed on
//! `codeAction/resolve` (D-2156).
//!
//! [`provide`] lists the offers of every submodule at the [`Candidates`]
//! the cursor or selection touches (D-2157): [`pipe`] for call and pipe,
//! [`use_`] for `use` and callback, [`guard`] for `case` and guard,
//! [`annotate`] for a type that the code leaves out. [`expand`] shows the
//! same writers' code in hover. Those that move code, [`extract`],
//! [`inline`] and [`promote`] (D-1426, D-2417), find their construct at
//! the cursor or the selection themselves, over what [`flow`] knows of the
//! body.
//! Listing builds no text and runs no `verify` (G2 plan §1.8). On resolve
//! the frame calls [`resolve_checked`], which rebuilds the op at its node,
//! writes it and checks the draft (`rewrite::check_draft`), then
//! [`check_refactor`], which runs `verify` (D-1389), then formats (D-1735,
//! D-2159). A client that cannot resolve an edit is offered no refactor
//! (D-2156).
//!
//! A refactor's id is [`RefactorOp`] with `at`, the start of its node
//! (G2 plan §1.5); an extraction's is its selection, the start in `at` and
//! the end in the op. On resolve the node is the outermost of the op's kind
//! that starts there: for a pipe op the pipeline's outermost pipe (L-4),
//! and for a call op the outermost call, since a call that starts where an
//! enclosing call starts is in that call's callee or a receiver in it,
//! where no call refactor is offered (D-2160). Listing drops an offer whose
//! node, so found, is not its candidate, with a debug assertion, so the
//! two sides agree by construction.
//!
//! Nothing is offered in a module that is not one of the session's own, in
//! a file with a phase-A error, a grammar error among them (X §1.3), whose
//! last good text the run checked instead (D-1357), or to a client that
//! cannot resolve an edit (D-2156). A `const` initializer is a body like any other
//! (D-2158).

pub(crate) mod annotate;
pub(crate) mod expand;
pub(crate) mod extract;
pub(crate) mod flow;
pub(crate) mod guard;
pub(crate) mod inline;
pub(crate) mod new_fn;
pub(crate) mod pipe;
pub(crate) mod promote;
pub(crate) mod use_;

use std::path::PathBuf;

use cheby_driver::analysis::{
    BodyRes, DefId, DefKind, ModuleView, PlainDiagnostic, PlainEdit, Res, TextRange, TextSize,
    VerifyRequest, builtin,
};
use cheby_syntax::ast::{AstNode, PrefixExpr, StringLit};
use cheby_syntax::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken, SyntaxTree};
use serde::{Deserialize, Serialize};

use super::actions::{Action, ActionId, ActionKind, FixCx, hides_nil};
use super::print::hides_prelude;
use super::rename::{self, RenameError};
use super::rewrite::{DROPS_A_COMMENT, Shape, adds_nested_calls, check_draft, significant};
use super::{Refusal, scope};
use crate::features::Analyzed;

/// What a refactor does (X §6.7), with what it needs beyond the node at
/// `ActionId::Refactor`'s `at`. The id is the whole record of what was
/// offered, as `ActionId::Habit { index }` and `ActionId::Rename { at,
/// name }` are, so a client that resolves with another range gets what it
/// listed (P-2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum RefactorOp {
    /// "Rewrite as a pipe" (D-2159): `arg` is the index of the piped
    /// argument, the selected one, else 0 (D-2157, P-2).
    CallToPipe {
        /// The piped argument.
        arg: u32,
    },
    /// "Rewrite as a pipeline": call to pipe, repeated on the first
    /// argument while each step is allowed.
    CallsToPipeline,
    /// "Rewrite as a call" (D-2162): stages 0 to `stage` become nested
    /// calls. Every pipe node of `a |> g |> f |> h` starts at `a`, so
    /// `at` alone cannot say which stage was chosen (L-4).
    StageToCall {
        /// The index of the chosen stage from the left, 0 for the first.
        stage: u32,
    },
    /// "Rewrite as calls": every stage of the pipeline.
    PipelineToCalls,
    /// "Rewrite with a callback".
    UseToCallback,
    /// "Rewrite with `use`".
    CallbackToUse,
    /// "Rewrite as `guard`" or "Rewrite as `let guard`".
    CaseToGuard,
    /// "Rewrite as `case`".
    GuardToCase,
    /// "Rewrite as `case` without a subject" (D-2166).
    CaseToSubjectless,
    /// "Rewrite as `case` on `b`" (D-2166).
    SubjectlessToCase,
    /// "Add the type `T`" (D-2406).
    AnnotateBinding,
    /// "Add the result type `T`" (D-2406).
    AnnotateResult,
    /// "Extract to `let`" (D-2417), of the code from `at` to `end`.
    ExtractLet {
        /// The end of the selected code, a byte offset as `at` is.
        end: u32,
    },
    /// "Extract to a function" (D-2418), of the code from `at` to `end`.
    ExtractFunction {
        /// The end of the selected code, a byte offset as `at` is.
        end: u32,
    },
    /// "Inline `x`" (D-2419), of the `let` at `at`.
    InlineLet,
    /// "Move `step` to the module" (D-2420), of the local function at
    /// `at`.
    PromoteLocalFn,
}

impl RefactorOp {
    /// The kind of its action, which `only` filters by.
    const fn action_kind(self) -> ActionKind {
        match self {
            Self::CallToPipe { .. }
            | Self::CallsToPipeline
            | Self::StageToCall { .. }
            | Self::PipelineToCalls
            | Self::UseToCallback
            | Self::CallbackToUse
            | Self::CaseToGuard
            | Self::GuardToCase
            | Self::CaseToSubjectless
            | Self::SubjectlessToCase
            | Self::AnnotateBinding
            | Self::AnnotateResult => ActionKind::RefactorRewrite,
            Self::ExtractLet { .. } | Self::ExtractFunction { .. } | Self::PromoteLocalFn => {
                ActionKind::RefactorExtract
            }
            Self::InlineLet => ActionKind::RefactorInline,
        }
    }
}

/// The registry's provider: candidates by G2-Q9 (D-2157), offers from each
/// submodule, no reparse and no `verify` (G2 plan §1.8). Nothing for a
/// client that cannot resolve an edit (D-2156).
pub(crate) fn provide(
    cx: &FixCx<'_>,
    range: TextRange,
    _diags: &[(usize, &PlainDiagnostic)],
) -> Vec<Action> {
    if !cx.resolve_edits {
        return Vec::new();
    }
    let Some(tree) = editable(cx) else {
        return Vec::new();
    };
    let at = candidates(tree, range);
    let rcx = RefactorCx { fix: cx, tree };
    let mut offers = Vec::new();
    if !at.is_empty() {
        offers.extend(pipe::offers(&rcx, &at));
        offers.extend(use_::offers(&rcx, &at));
        offers.extend(guard::offers(&rcx, &at));
        offers.extend(annotate::offers(&rcx, &at));
        offers.retain(|offer| {
            // Resolve must find the node the offer was listed at (module
            // doc); an offer that disagrees is a submodule's bug.
            let agrees = agrees(tree, &at, offer);
            debug_assert!(agrees, "{offer:?} is not resolved at its candidate");
            agrees
        });
    }
    // These read the same construct on resolve as here, from `at` and `end`.
    offers.extend(extract::offers(&rcx, range));
    offers.extend(inline::offers(&rcx, range));
    offers.extend(promote::offers(&rcx, range));
    offers
        .into_iter()
        .map(|offer| Action {
            title: offer.title,
            kind: offer.op.action_kind(),
            diagnostic: None,
            preferred: false,
            removes: false,
            edit: None,
            data: Some(ActionId::Refactor {
                op: offer.op,
                at: offer.at,
            }),
            disabled: offer.drops_comment.then(|| DROPS_A_COMMENT.to_owned()),
            command: None,
        })
        .collect()
}

/// The tree of the request's module when a refactor may edit it: one of
/// the session's own modules, a file of the session (`FixCx::path`), with
/// no phase-A error, a grammar error among them (X §1.3), whose tree is of
/// the snapshot's text. The run checks a broken file's last good text
/// (D-1357), so its resolution and facts are not of the text the client
/// shows.
pub(crate) fn editable<'a>(cx: &FixCx<'a>) -> Option<&'a SyntaxTree> {
    if !cx.view.is_own() || cx.view.is_broken() || cx.path().is_none() {
        return None;
    }
    cx.view.tree().filter(|tree| tree.text() == cx.text)
}

/// Whether resolve finds the node `offer` was listed at: [`node_at`] at
/// its `at` is the candidate of its op's kind, or for a pipe op the
/// pipeline's outermost pipe above that candidate (L-4).
fn agrees(tree: &SyntaxTree, at: &Candidates<'_>, offer: &Offer) -> bool {
    let listed = match offer.op {
        RefactorOp::CallToPipe { .. } | RefactorOp::CallsToPipeline | RefactorOp::CallbackToUse => {
            at.call
        }
        RefactorOp::StageToCall { .. } | RefactorOp::PipelineToCalls => at.pipe.map(outermost),
        RefactorOp::UseToCallback => at.use_stmt,
        RefactorOp::CaseToGuard | RefactorOp::CaseToSubjectless | RefactorOp::SubjectlessToCase => {
            at.case
        }
        RefactorOp::GuardToCase => at.guard,
        RefactorOp::AnnotateBinding => at.binding,
        RefactorOp::AnnotateResult => at.function,
        RefactorOp::ExtractLet { .. }
        | RefactorOp::ExtractFunction { .. }
        | RefactorOp::InlineLet
        | RefactorOp::PromoteLocalFn => None,
    };
    listed.is_some_and(|node| node_at(tree, offer.at, offer.op) == Some(node))
}

/// The resolution of the body that holds `offset`, `None` outside every
/// body (`scope::body_at`).
fn body(view: ModuleView<'_>, offset: TextSize) -> Option<&BodyRes> {
    let item = scope::body_at(view, offset)?;
    view.resolved()?.bodies.get(&item)
}

/// A resolved refactor: its raw edits, and the range of each
/// `Piece::Written` of their replacements in the edited text (offsets
/// after every edit applies), with its path, as `VerifyRequest.written`
/// takes them. A kept slice is never written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Resolved {
    /// The raw edits, unformatted.
    pub edits: Vec<PlainEdit>,
    /// Each written piece's range in the edited text, with its path.
    pub written: Vec<(PathBuf, TextRange)>,
}

/// What the frame calls on resolve (G2 plan §1.5): rebuilds the op at
/// `at`, the submodule's `write`, `rewrite::check_draft`, and the edits
/// with their written ranges. A node that is gone or of another kind is a
/// `Refusal`. It never reads `range` for the choice (P-2). The frame then
/// runs [`check_refactor`], then formats (D-1735).
///
/// # Errors
///
/// A [`Refusal`] when the op cannot be written at `at`, or its draft
/// fails a check.
pub(crate) fn resolve_checked(
    cx: &FixCx<'_>,
    _range: TextRange,
    id: &ActionId,
) -> Result<Resolved, Refusal> {
    let ActionId::Refactor { op, at } = id else {
        return Err(gone());
    };
    let (op, at) = (*op, *at);
    let tree = editable(cx).ok_or_else(gone)?;
    let path = cx.path().ok_or_else(gone)?.to_path_buf();
    let node = || node_at(tree, at, op).ok_or_else(gone);
    let rcx = RefactorCx { fix: cx, tree };
    let replacements = match op {
        RefactorOp::CallToPipe { .. }
        | RefactorOp::CallsToPipeline
        | RefactorOp::StageToCall { .. }
        | RefactorOp::PipelineToCalls => pipe::write(&rcx, op, node()?)?,
        RefactorOp::UseToCallback | RefactorOp::CallbackToUse => use_::write(&rcx, op, node()?)?,
        RefactorOp::CaseToGuard
        | RefactorOp::GuardToCase
        | RefactorOp::CaseToSubjectless
        | RefactorOp::SubjectlessToCase => guard::write(&rcx, op, node()?)?,
        RefactorOp::AnnotateBinding | RefactorOp::AnnotateResult => {
            annotate::write(&rcx, op, node()?)?
        }
        RefactorOp::ExtractLet { end } => {
            extract::write_let(&rcx, picked(at, end).ok_or_else(gone)?)?
        }
        RefactorOp::ExtractFunction { end } => {
            extract::write_function(&rcx, picked(at, end).ok_or_else(gone)?)?
        }
        RefactorOp::InlineLet => inline::write(&rcx, at)?,
        RefactorOp::PromoteLocalFn => promote::write(&rcx, at)?,
    };
    if replacements.is_empty() {
        // A writer that answers nothing would resolve to an action with no
        // edit and no word on why.
        return Err(Refusal("the rewrite has nothing to change".to_owned()));
    }
    let drafted = check_draft(tree, cx.text, &replacements, Shape::Any)?;
    // D-2161 and D-2162: pipe to calls never writes a new W0015, checked
    // here on the whole rewritten file, as listing checks the statement.
    // Neither does a call or a value that moves (D-2417).
    let to_calls = match op {
        RefactorOp::StageToCall { .. }
        | RefactorOp::PipelineToCalls
        | RefactorOp::ExtractFunction { .. }
        | RefactorOp::InlineLet => true,
        RefactorOp::CallToPipe { .. }
        | RefactorOp::CallsToPipeline
        | RefactorOp::UseToCallback
        | RefactorOp::CallbackToUse
        | RefactorOp::CaseToGuard
        | RefactorOp::GuardToCase
        | RefactorOp::CaseToSubjectless
        | RefactorOp::SubjectlessToCase
        | RefactorOp::AnnotateBinding
        | RefactorOp::AnnotateResult
        | RefactorOp::ExtractLet { .. }
        | RefactorOp::PromoteLocalFn => false,
    };
    if to_calls && adds_nested_calls(tree, cx.text, &drafted.edits) {
        return Err(Refusal(
            "the rewrite would nest function calls more than three deep".to_owned(),
        ));
    }
    Ok(Resolved {
        edits: drafted
            .edits
            .into_iter()
            .map(|(range, replacement)| PlainEdit {
                path: path.clone(),
                range,
                replacement,
            })
            .collect(),
        written: drafted
            .written
            .into_iter()
            .map(|range| (path.clone(), range))
            .collect(),
    })
}

/// The node of `op`'s kind that starts at `at` in `tree`, the outermost
/// of them (module doc): a `CALL_EXPR`, a pipe, a `USE_STMT`, a
/// `CASE_EXPR`, a `GUARD_STMT`, or what [`annotate`] writes a type in.
fn node_at(tree: &SyntaxTree, at: TextSize, op: RefactorOp) -> Option<SyntaxNode<'_>> {
    let token = tree
        .root()
        .token_at_offset(at)
        .filter(|t| t.text_range().start() == at)?;
    let wanted = |node: SyntaxNode<'_>| match op {
        RefactorOp::CallToPipe { .. } | RefactorOp::CallsToPipeline | RefactorOp::CallbackToUse => {
            node.kind() == K::CALL_EXPR
        }
        RefactorOp::StageToCall { .. } | RefactorOp::PipelineToCalls => is_pipe(node),
        RefactorOp::UseToCallback => node.kind() == K::USE_STMT,
        RefactorOp::CaseToGuard | RefactorOp::CaseToSubjectless | RefactorOp::SubjectlessToCase => {
            node.kind() == K::CASE_EXPR
        }
        RefactorOp::GuardToCase => node.kind() == K::GUARD_STMT,
        RefactorOp::AnnotateBinding => matches!(
            node.kind(),
            K::LET_STMT | K::GUARD_STMT | K::USE_BINDER | K::PARAM
        ),
        RefactorOp::AnnotateResult => matches!(node.kind(), K::CLOSURE | K::LOCAL_FN),
        RefactorOp::InlineLet => node.kind() == K::LET_STMT,
        RefactorOp::PromoteLocalFn => node.kind() == K::LOCAL_FN,
        // Its construct is a range.
        RefactorOp::ExtractLet { .. } | RefactorOp::ExtractFunction { .. } => false,
    };
    token
        .parent()?
        .ancestors()
        .take_while(|node| node.text_range().start() == at)
        .filter(|&node| wanted(node))
        .last()
}

/// The code from `at` to `end` that an extraction names, `None` for an
/// empty or a reversed range.
fn picked(at: TextSize, end: TextSize) -> Option<TextRange> {
    (at < end).then(|| TextRange::new(at, end))
}

/// The tokens that `range` points at, for an op on one name or keyword: at
/// a cursor the one that holds it, then the one that ends there; for a
/// selection the one token it covers, and nothing for a wider one.
fn pointed(tree: &SyntaxTree, range: TextRange) -> Vec<SyntaxToken<'_>> {
    let root = tree.root();
    if range.end() > root.text_range().end() {
        return Vec::new();
    }
    let right = root.token_at_offset(range.start());
    if !range.is_empty() {
        return right
            .filter(|token| token.text_range() == range)
            .into_iter()
            .collect();
    }
    let left = match right {
        Some(token) if token.text_range().start() == range.start() => token.prev_token(),
        Some(_) => None,
        None => root.last_token(),
    };
    right
        .into_iter()
        .chain(left)
        .filter(|token| significant(token.kind()))
        .collect()
}

/// Whether `node` is a pipe: a `BIN_EXPR` whose operator is `|>`.
pub(crate) fn is_pipe(node: SyntaxNode<'_>) -> bool {
    node.kind() == K::BIN_EXPR && pipe_token(node).is_some()
}

/// The `|>` of `node`, a pipe.
fn pipe_token(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    node.first_token_of_kind(K::PIPE_GT)
}

/// The registry's resolver: [`resolve_checked`]'s edits alone. The frame
/// resolves a refactor through [`resolve_checked`] and [`check_refactor`]
/// instead; this keeps `registry::resolver` exhaustive and serves tests
/// that set `TEST_RESOLVERS`.
///
/// # Errors
///
/// As [`resolve_checked`].
pub(crate) fn resolve(
    cx: &FixCx<'_>,
    range: TextRange,
    id: &ActionId,
) -> Result<Vec<PlainEdit>, Refusal> {
    resolve_checked(cx, range, id).map(|resolved| resolved.edits)
}

/// D-1389's full rule over `verify`, with `resolved.written` as
/// `VerifyRequest.written` (D-1753's mechanism): any new error or new
/// W0007 anywhere refuses, through `rename::check` with
/// `Action::Refactor`. An old error in a kept slice keeps its entry, since
/// kept text is not written; an error in a written piece is new even when
/// an identical one stands elsewhere; one whose span covers kept and
/// written text is matched by code, file and message, so it is new unless
/// an identical error went away in the same edit.
///
/// # Errors
///
/// As `rename::check`.
pub(crate) fn check_refactor(analyzed: &Analyzed, resolved: &Resolved) -> Result<(), RenameError> {
    if resolved.edits.is_empty() {
        return Ok(());
    }
    let request = VerifyRequest {
        edits: &resolved.edits,
        moves: &[],
        renamed: &[],
        hides: false,
        written: &resolved.written,
    };
    rename::check(analyzed, &request, rename::Action::Refactor)
}

/// What the cursor or selection points at (G2-Q9, D-2157), at most one
/// node per kind.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Candidates<'t> {
    /// A call whose callee, parentheses or commas the cursor touches.
    pub call: Option<SyntaxNode<'t>>,
    /// A pipeline whose `|>` or a stage's callee the cursor touches.
    pub pipe: Option<SyntaxNode<'t>>,
    /// A `use` whose keyword line, up to its `<-`, the cursor touches.
    pub use_stmt: Option<SyntaxNode<'t>>,
    /// A `case` whose keyword line, up to its `{`, the cursor touches.
    pub case: Option<SyntaxNode<'t>>,
    /// A `guard` whose keyword line the cursor touches.
    pub guard: Option<SyntaxNode<'t>>,
    /// A selection that covers exactly one argument of `call`.
    pub argument: Option<SyntaxNode<'t>>,
    /// A `let`, a `use` binder or a local parameter whose pattern, or
    /// `let`, the cursor touches ([`annotate`]).
    pub binding: Option<SyntaxNode<'t>>,
    /// A closure or a local function whose `fn`, name or parentheses the
    /// cursor touches ([`annotate`]).
    pub function: Option<SyntaxNode<'t>>,
}

impl Candidates<'_> {
    /// Whether no construct is under the cursor or the selection.
    pub(crate) const fn is_empty(&self) -> bool {
        self.call.is_none()
            && self.pipe.is_none()
            && self.use_stmt.is_none()
            && self.case.is_none()
            && self.guard.is_none()
            && self.binding.is_none()
            && self.function.is_none()
    }
}

/// The constructs at `range` of `tree` (G2-Q9, D-2157): those whose own
/// tokens a token at `range` is, never across a block, a closure, a local
/// function or a `case`'s arms. The own tokens are a call's callee, its
/// parentheses and commas; a pipe's `|>` and its stage's callee (the
/// right side's callee when it is a call, else the whole right side), for
/// the pipe whose right side is that stage, so the stage is its right
/// side; the tokens of a `use` up to its `<-`; those of a `case` up to
/// its `{`; those of a `guard` up to its `else` block's `{`.
///
/// The tokens at a cursor are the one that holds it and the one that ends
/// there; at a selection, every token it touches, ends included, where the
/// first in source order decides each kind. A selection of exactly one
/// argument of a call, white space aside, makes that call the call and the
/// argument the piped one, whatever else it touches (D-2177).
pub(crate) fn candidates(tree: &SyntaxTree, range: TextRange) -> Candidates<'_> {
    let mut found = Candidates::default();
    let root = tree.root();
    if range.end() > root.text_range().end() {
        return found;
    }
    if let Some((call, argument)) = selected_argument(tree, range) {
        found.call = Some(call);
        found.argument = Some(argument);
    }
    let first = root.token_at_offset(range.start());
    let mut at = first
        .and_then(|t| {
            (t.text_range().start() == range.start())
                .then(|| t.prev_token())
                .flatten()
                .filter(|before| before.text_range().end() == range.start())
        })
        .or(first);
    while let Some(token) = at {
        if token.text_range().start() > range.end() {
            break;
        }
        if significant(token.kind()) {
            own(token, &mut found);
            annotate::own(token, &mut found);
        }
        at = token.next_token();
    }
    found
}

/// The call and the argument when `range` covers exactly one argument of
/// a call, white space at its ends aside, a `_` excepted.
fn selected_argument(
    tree: &SyntaxTree,
    range: TextRange,
) -> Option<(SyntaxNode<'_>, SyntaxNode<'_>)> {
    if range.is_empty() {
        return None;
    }
    let text = range.slice(tree.text())?;
    let lead = text.len().checked_sub(text.trim_start().len())?;
    let trimmed = text.trim();
    let start = range.start().checked_add(TextSize::try_from(lead).ok()?)?;
    let end = start.checked_add(TextSize::try_from(trimmed.len()).ok()?)?;
    let exact = TextRange::new(start, end);
    if exact.is_empty() {
        return None;
    }
    let mut node = match tree.root().covering_element(exact)? {
        SyntaxElement::Node(node) => node,
        SyntaxElement::Token(token) => token.parent()?,
    };
    loop {
        if node.text_range() != exact {
            return None;
        }
        let parent = node.parent()?;
        if parent.kind() == K::ARG_LIST {
            let call = parent.parent().filter(|p| p.kind() == K::CALL_EXPR)?;
            return (node.kind() != K::HOLE).then_some((call, node));
        }
        node = parent;
    }
}

/// Records in `found` each construct of a kind not found yet whose own
/// token `token` is (see [`candidates`]).
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn own<'t>(token: SyntaxToken<'t>, found: &mut Candidates<'t>) {
    let Some(parent) = token.parent() else {
        return;
    };
    // The `{` that ends a `case` or a `guard` line belongs to the block
    // or the arms that start there.
    if token.kind() == K::L_BRACE {
        match parent.kind() {
            K::CASE_BODY => {
                if found.case.is_none() {
                    found.case = parent.parent().filter(|p| p.kind() == K::CASE_EXPR);
                }
                return;
            }
            K::BLOCK => {
                if found.guard.is_none() {
                    found.guard = parent
                        .parent()
                        .filter(|p| p.kind() == K::ELSE_CLAUSE)
                        .and_then(SyntaxNode::parent)
                        .filter(|p| p.kind() == K::GUARD_STMT);
                }
                return;
            }
            _ => {}
        }
    }
    let mut at = Some(parent);
    while let Some(node) = at {
        match node.kind() {
            K::BLOCK | K::CLOSURE | K::LOCAL_FN | K::CASE_BODY => return,
            K::CALL_EXPR if found.call.is_none() && call_owns(node, token) => {
                found.call = Some(node);
            }
            K::BIN_EXPR if found.pipe.is_none() && pipe_owns(node, token) => {
                found.pipe = Some(node);
            }
            K::USE_STMT if found.use_stmt.is_none() => {
                let arrow = node.first_token_of_kind(K::LEFT_ARROW);
                if arrow.is_some_and(|a| token.text_range().end() <= a.text_range().end()) {
                    found.use_stmt = Some(node);
                }
            }
            // Reached from its subject or its keyword: the arms stop the
            // walk above.
            K::CASE_EXPR if found.case.is_none() => found.case = Some(node),
            // Reached from its pattern, value or `else`: the block stops it.
            K::GUARD_STMT if found.guard.is_none() => found.guard = Some(node),
            _ => {}
        }
        at = node.parent();
    }
}

/// Whether `token` is in the callee of `call`, or is one of its
/// parentheses or commas.
fn call_owns(call: SyntaxNode<'_>, token: SyntaxToken<'_>) -> bool {
    let in_callee = call
        .first_child()
        .filter(|callee| callee.kind() != K::ARG_LIST)
        .is_some_and(|callee| callee.text_range().contains_range(token.text_range()));
    let punctuation = matches!(token.kind(), K::L_PAREN | K::R_PAREN | K::COMMA)
        && token
            .parent()
            .is_some_and(|p| p.kind() == K::ARG_LIST && p.parent() == Some(call));
    in_callee || punctuation
}

/// Whether `token` is the `|>` of `node`, a pipe, or in the callee of its
/// stage, its right side.
fn pipe_owns(node: SyntaxNode<'_>, token: SyntaxToken<'_>) -> bool {
    let Some(op) = pipe_token(node) else {
        return false;
    };
    if token == op {
        return true;
    }
    let Some(stage) = node
        .children()
        .filter(|child| child.text_range().start() >= op.text_range().end())
        .last()
    else {
        return false;
    };
    let callee = if stage.kind() == K::CALL_EXPR {
        stage.first_child().unwrap_or(stage)
    } else {
        stage
    };
    callee.text_range().contains_range(token.text_range())
}

/// What a submodule offers at listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Offer {
    /// What it does.
    pub op: RefactorOp,
    /// The start of the construct's node; for a pipe op, the outermost
    /// pipe's (L-4).
    pub at: TextSize,
    /// Its title (D-2159).
    pub title: String,
    /// A comment in the replaced nodes that no kept slice holds (G2 plan
    /// §1.8): the action goes out `disabled` (D-1401, D-1690).
    pub drops_comment: bool,
}

/// What a submodule reads.
#[derive(Clone, Copy)]
pub(crate) struct RefactorCx<'a> {
    /// The request's context.
    pub fix: &'a FixCx<'a>,
    /// The module's tree.
    pub tree: &'a SyntaxTree,
}

impl<'a> RefactorCx<'a> {
    /// The `BodyRes` of the body that holds `node`, the construct, read at
    /// its start as resolve reads it, `None` outside a body, where every
    /// path counts as impure: `scope::body_at` gives the item, and the
    /// module's `resolved().bodies` its resolution. Each candidate has its
    /// own, since a selection can touch constructs of two bodies; a
    /// submodule reads it once per construct, since each read looks the
    /// item up among the module's bodies.
    pub(crate) fn body(&self, node: SyntaxNode<'_>) -> Option<&'a BodyRes> {
        body(self.fix.view, node.text_range().start())
    }
}

/// X §6.7's list with R-25: a literal (a `-` right before a number is one,
/// D-470), a string with no interpolation, a path whose resolution is
/// `Res::Local` or a `Res::Def` of a function, constant or constructor, a
/// closure literal, a paren of these. A path with no resolver entry, and a
/// `Res::Def` of any other kind, is not pure.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
pub(crate) fn is_pure(view: ModuleView<'_>, body: &BodyRes, expr: SyntaxNode<'_>) -> bool {
    match expr.kind() {
        K::LITERAL | K::CLOSURE => true,
        K::STRING_LIT => StringLit::cast(expr).is_some_and(|s| !s.has_interpolation()),
        K::PREFIX_EXPR => PrefixExpr::cast(expr).is_some_and(|p| p.negative_literal().is_some()),
        K::PAREN_EXPR => expr
            .first_child()
            .is_some_and(|inner| is_pure(view, body, inner)),
        K::PATH_EXPR => expr
            .first_child_of_kind(K::PATH)
            .and_then(|path| body.paths.get(&path.id()))
            .is_some_and(|res| match *res {
                Res::Local(_) => true,
                Res::Def(def) => def_kind(view, def).is_some_and(|kind| match kind {
                    DefKind::Fn | DefKind::Const | DefKind::Ctor => true,
                    DefKind::Type
                    | DefKind::Alias
                    | DefKind::Interface
                    | DefKind::InterfaceFn
                    | DefKind::Test
                    | DefKind::Check => false,
                }),
                Res::Module(_) | Res::TyParam(_) | Res::SelfTy | Res::Err => false,
            }),
        _ => false,
    }
}

/// The kind of `def`, read from the module's own resolution or from the
/// interfaces its check read (D-246).
fn def_kind(view: ModuleView<'_>, def: DefId) -> Option<DefKind> {
    if def.module == view.id() {
        return view.resolved()?.item(def.index).map(|item| item.kind);
    }
    view.dep_view().item(def).map(|item| item.kind)
}

/// `node` if it is the last statement of its block.
pub(crate) fn last_in_block(node: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    let block = node.parent()?;
    (block.kind() == K::BLOCK && node.next_sibling().is_none()).then_some(node)
}

/// No `True`, `False` or `Nil` written where the module hides it (D-1678),
/// nor the prelude's other constructors, `Some`, `None`, `Ok` and `Err`.
/// The module's scope decides at any `at`: no local or type parameter can
/// bind a value spelled with an upper-case letter. Any other word is
/// refused, so that a writer cannot pass a hidden name this check does not
/// know.
pub(crate) fn writes_prelude_ok(cx: &FixCx<'_>, _at: TextSize, words: &[&str]) -> bool {
    let snapshot = &*cx.analyzed.snapshot;
    let hides = |def| hides_prelude(snapshot, cx.view, def, None);
    words.iter().all(|&word| match word {
        "True" => !hides(builtin::TRUE),
        "False" => !hides(builtin::FALSE),
        "Some" => !hides(builtin::SOME),
        "None" => !hides(builtin::NONE),
        "Ok" => !hides(builtin::OK),
        "Err" => !hides(builtin::ERR),
        "Nil" => !hides_nil(snapshot, cx.view),
        _ => false,
    })
}

/// G2-Q15's (D-2163) check over `range`: the report is current, does
/// not count as substituted, and no diagnostic overlaps it. The frame
/// keeps the report only while its hash is that of the snapshot's text
/// (D-1393), so a lagging report is none (D-1685). A report that counts
/// as substituted, while a file of the package is broken, cut or lost
/// (D-1739), was read against code the newer run did not see, so it
/// clears nothing (D-2178). An empty diagnostic range overlaps where it
/// lies inside `range`, ends included.
pub(crate) fn case_clear(cx: &FixCx<'_>, range: TextRange) -> bool {
    if cx.substituted {
        return false;
    }
    let Some(report) = cx.report else {
        return false;
    };
    !report.diagnostics.iter().any(|diagnostic| {
        diagnostic.range.is_some_and(|at| {
            if at.is_empty() {
                range.start() <= at.start() && at.start() <= range.end()
            } else {
                at.start() < range.end() && range.start() < at.end()
            }
        })
    })
}

/// The refusal of an op whose node is gone or of another kind, or that
/// its submodule would no longer offer there. One text for every kind, so
/// a changed id answers the same whatever its op.
pub(super) fn gone() -> Refusal {
    Refusal("the rewrite is no longer offered here".to_owned())
}

/// The pipeline's outermost pipe above `pipe` (L-4).
pub(super) fn outermost(mut pipe: SyntaxNode<'_>) -> SyntaxNode<'_> {
    while let Some(parent) = pipe.parent().filter(|&p| is_pipe(p)) {
        pipe = parent;
    }
    pipe
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;

#[cfg(test)]
mod testing;
