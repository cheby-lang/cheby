//! Memory marks (X §7.3, D-1416 to D-1425): what the ownership child said
//! about the functions of a document, put on its live text.
//!
//! The facts come from saved text, and each belongs to one top-level
//! function whose key it holds (D-1422). [`marks`] gives those of the
//! functions that still have that text, wherever they moved to. A fact
//! may follow from other code of the package, so when that code has other
//! text than the run read, [`Marks::current`] is false, and hover, a
//! hint's tooltip and the views say that the facts are from the last save
//! (D-2378).
//!
//! The surfaces, in the order of D-1421:
//!
//! - Hover says every fact: on the name of a function's declaration what
//!   the function does with its values, and on the name that heads a call,
//!   a constructor or a record, on an operator, or on a bracket of a tuple
//!   or list, the facts of that expression ([`hover`]).
//! - Hints sit at the end of the expression ([`hints`]). `ownership.inlays`
//!   chooses the tiers (D-1420), and `ownership.tail` the marks of calls in
//!   a call cycle (D-1423), in the words of D-2382. Parameters, releases and captures have no hint
//!   (D-1425).
//! - A lens above a function counts its facts ([`lenses`]), and runs
//!   `cheby.showOwnership`, whose text is [`view`]'s.
//!
//! None is a diagnostic. A std checkout, a single file and a dependency
//! have no facts.

use std::fmt::Write as _;

use cheby_driver::analysis::{
    AllocOutcome, CopyCost, CopyReason, DefKind, Fact, FactKind, FileLocation, ItemFacts,
    ModuleView, NormMap, Snapshot, TailKind, TextRange, TextSize, Tier, item_key, item_ranges,
};
use cheby_syntax::SyntaxKind as K;
use cheby_syntax::ast::{AstNode, CallExpr};
use cheby_syntax::{SyntaxNode, SyntaxToken};

use crate::features::ide::cursor::{TokenAt, pick_ident, token_at};
use crate::features::ide::hints::{is_pipe_stage, node_significant};
use crate::features::ide::hover::HoverText;
use crate::server::{MemoryFacts, OwnershipInlays, OwnershipLens, OwnershipTail};

/// How many names a line of a function's hover lists before "and N more".
const MAX_NAMES: usize = 4;

/// What says that the facts are older than the package's text (D-2378).
const STALE: &str = "These memory facts are from the last save: the package has changed since.";

/// The memory facts of a document's functions whose text they still match.
#[derive(Debug)]
pub(crate) struct Marks<'f> {
    /// The functions, in text order.
    pub items: Vec<MarkedItem<'f>>,
    /// The package still has the text the run read (D-1510).
    pub current: bool,
}

/// One function with its facts, at its place in the live text.
#[derive(Debug)]
pub(crate) struct MarkedItem<'f> {
    /// The facts, with offsets into the function's normalized text.
    pub facts: &'f ItemFacts,
    /// The function in the live text.
    pub range: TextRange,
    /// Its name token.
    pub name: TextRange,
    /// From the function's normalized text to its live text.
    norm: NormMap,
}

impl MarkedItem<'_> {
    /// The live offset of `offset` of the facts.
    fn at(&self, offset: TextSize) -> Option<TextSize> {
        self.range.start().checked_add(self.norm.to_live(offset)?)
    }

    /// The live range of `range` of the facts.
    fn live(&self, range: TextRange) -> Option<TextRange> {
        Some(TextRange::new(
            self.at(range.start())?,
            self.at(range.end())?,
        ))
    }

    /// The facts with their live ranges.
    fn placed(&self) -> impl Iterator<Item = (TextRange, &Fact)> {
        self.facts
            .facts
            .iter()
            .filter_map(|fact| Some((self.live(fact.range)?, fact)))
    }

    /// What `fact` says, in one or two sentences, with the line in `text`
    /// of the place it names.
    fn sentence(&self, text: &str, fact: &Fact) -> String {
        let line = fact
            .place
            .and_then(|place| self.at(place))
            .map(|at| line_of(text, at));
        sentence(&fact.kind, line)
    }
}

/// The marks of `view`, a module of the package `facts` are of. `None` for
/// a module with no file or tree, and for one of std or a dependency.
pub(crate) fn marks<'f>(
    snapshot: &Snapshot,
    view: ModuleView<'_>,
    facts: &'f MemoryFacts,
) -> Option<Marks<'f>> {
    if !view.is_own() {
        return None;
    }
    let file = view.file()?;
    let FileLocation::Package(path) = snapshot.location(file)? else {
        return None;
    };
    let (tree, resolved) = (view.tree()?, view.resolved()?);
    let text = snapshot.source(file)?.text();
    let items = item_ranges(tree)
        .into_iter()
        .filter_map(|(name, range)| {
            let found = facts.item(path, &name)?;
            if item_key(text, range) != Some(found.hash) {
                return None;
            }
            let name = resolved
                .items
                .iter()
                .filter(|item| item.kind == DefKind::Fn)
                .map(|item| item.name_span.range)
                .find(|name| range.start() <= name.start() && name.end() <= range.end())?;
            Some(MarkedItem {
                facts: found,
                range,
                name,
                norm: NormMap::new(range.slice(text)?),
            })
        })
        .collect();
    Some(Marks {
        items,
        current: facts.current(snapshot),
    })
}

/// The 1-based line of `offset` in `text`.
fn line_of(text: &str, offset: TextSize) -> usize {
    let end = usize::try_from(offset).unwrap_or(usize::MAX);
    text.bytes()
        .take(end)
        .filter(|&byte| byte == b'\n')
        .count()
        .saturating_add(1)
}

/// What `kind` says, for hover, a tooltip and the views. `line` is the line
/// of the place the fact names.
fn sentence(kind: &FactKind, line: Option<usize>) -> String {
    let on = |line: Option<usize>, otherwise: &str| {
        line.map_or_else(|| otherwise.to_owned(), |line| format!("on line {line}"))
    };
    match kind {
        FactKind::Alloc {
            built,
            source,
            outcome,
        } => {
            let source = source.as_deref().unwrap_or("a value");
            let kept = |why: String| format!("Building {built} does not reuse {source}: {why}.");
            match outcome {
                AllocOutcome::Reused => {
                    format!("Building {built} reuses {source} when it is unique.")
                }
                AllocOutcome::PartOfNew => {
                    format!("Building {built} allocates: {source} becomes part of the new value.")
                }
                AllocOutcome::Moved => kept(format!("it is given away {}", on(line, "before"))),
                AllocOutcome::UsedLater => kept(format!("it is used again {}", on(line, "later"))),
                AllocOutcome::ReleasedElsewhere => {
                    kept(format!("it is released {}", on(line, "elsewhere")))
                }
                AllocOutcome::Borrowed => kept("it belongs to the caller".to_owned()),
                AllocOutcome::Constant => kept("it is a constant".to_owned()),
                AllocOutcome::NoCandidate => {
                    format!("Building {built} allocates: no value of the same size dies before it.")
                }
            }
        }
        FactKind::Update {
            kernel,
            value,
            copies: None,
            ..
        } => format!("{kernel} updates {value} in place when it is unique."),
        FactKind::Update {
            kernel,
            value,
            copies: Some(reason),
            cost,
        } => format!(
            "{kernel} copies {value}: {}. {}",
            copy_reason(reason, line),
            copy_cost(*cost)
        ),
        FactKind::Pass {
            function,
            param,
            value,
            copies,
            cost,
        } => format!(
            "{function} updates its parameter {param} in place, so this call copies {value}: {}. \
             {}",
            copy_reason(copies, line),
            copy_cost(*cost)
        ),
        FactKind::Recursion { callee, tail } => match tail {
            TailKind::Tail => {
                format!("The call of {callee} is a tail call: it takes over this frame.")
            }
            TailKind::ModuloCons => format!(
                "The call of {callee} is a tail call: the value around it is built first, and the \
                 call takes over this frame."
            ),
            TailKind::NotTail => format!(
                "The call of {callee} is not a tail call: this frame stays on the stack until it \
                 returns."
            ),
        },
    }
}

/// Why an update copies.
fn copy_reason(reason: &CopyReason, line: Option<usize>) -> String {
    match reason {
        CopyReason::UsedLater => line.map_or_else(
            || "it is used again later".to_owned(),
            |line| format!("it is used again on line {line}"),
        ),
        CopyReason::HeldBy(holder) => line.map_or_else(
            || format!("{holder} still holds it"),
            |line| format!("{holder} holds it, and is used on line {line}"),
        ),
        CopyReason::PassedTwice => "the same call takes it twice".to_owned(),
        CopyReason::Constant => "it is a constant".to_owned(),
        CopyReason::Borrowed => "it belongs to the caller".to_owned(),
    }
}

/// What a copy costs (D-1418).
const fn copy_cost(cost: CopyCost) -> &'static str {
    match cost {
        CopyCost::Whole => "The whole value is copied.",
        CopyCost::Path => "Only the nodes on the way to the change are copied.",
    }
}

/// A fact's hint: what happens, and in parentheses why, in a few words. A
/// label starts with the space that parts it from the code, as the other
/// rows' labels do.
fn label(kind: &FactKind) -> String {
    let plain = |value: &str| value.replace('`', "");
    match kind {
        FactKind::Alloc {
            source, outcome, ..
        } => {
            let source = plain(source.as_deref().unwrap_or("a value"));
            let kept = |why: &str| format!(" no reuse of {source} ({why})");
            match outcome {
                AllocOutcome::Reused => format!(" reuses {source}"),
                AllocOutcome::Moved => kept("given away"),
                AllocOutcome::UsedLater => kept("used later"),
                AllocOutcome::ReleasedElsewhere => kept("released elsewhere"),
                AllocOutcome::Borrowed => kept("the caller's"),
                AllocOutcome::PartOfNew | AllocOutcome::Constant | AllocOutcome::NoCandidate => {
                    " allocates".to_owned()
                }
            }
        }
        FactKind::Update {
            value,
            copies: None,
            ..
        } => format!(" updates {} in place", plain(value)),
        FactKind::Update {
            value,
            copies: Some(reason),
            ..
        }
        | FactKind::Pass {
            value,
            copies: reason,
            ..
        } => {
            let why = match reason {
                CopyReason::UsedLater => "used later".to_owned(),
                CopyReason::HeldBy(holder) => format!("held by {}", plain(holder)),
                CopyReason::PassedTwice => "passed twice".to_owned(),
                CopyReason::Constant => "a constant".to_owned(),
                CopyReason::Borrowed => "the caller's".to_owned(),
            };
            format!(" copies {} ({why})", plain(value))
        }
        FactKind::Recursion { tail, .. } => match tail {
            TailKind::Tail | TailKind::ModuloCons => " tail".to_owned(),
            TailKind::NotTail => " not tail".to_owned(),
        },
    }
}

/// One memory hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryHint {
    /// The end of the expression the fact is about.
    pub offset: TextSize,
    /// The label, such as `" tail"`.
    pub label: String,
    /// The fact in full.
    pub tooltip: String,
}

/// The hints of `marks` over `text`, in text order: the tiers that `inlays`
/// shows (D-1420), and the marks of calls in a cycle that `tail` shows
/// (D-1423). Two facts with one label at one place give one hint.
pub(crate) fn hints(
    marks: &Marks<'_>,
    text: &str,
    inlays: OwnershipInlays,
    tail: OwnershipTail,
) -> Vec<MemoryHint> {
    let shown = |kind: &FactKind| match kind.tier() {
        Tier::Copy | Tier::Miss => inlays != OwnershipInlays::Off,
        Tier::InPlace | Tier::Fresh => inlays == OwnershipInlays::All,
        Tier::Tail => match tail {
            OwnershipTail::All => true,
            OwnershipTail::NonTailOnly => matches!(
                kind,
                FactKind::Recursion {
                    tail: TailKind::NotTail,
                    ..
                }
            ),
            OwnershipTail::Off => false,
        },
    };
    let mut out: Vec<MemoryHint> = Vec::new();
    for item in &marks.items {
        for (range, fact) in item.placed().filter(|(_, fact)| shown(&fact.kind)) {
            let mut tooltip = item.sentence(text, fact);
            if !marks.current {
                tooltip.push(' ');
                tooltip.push_str(STALE);
            }
            let hint = MemoryHint {
                offset: range.end(),
                label: label(&fact.kind),
                tooltip,
            };
            if !out
                .iter()
                .any(|h| h.offset == hint.offset && h.label == hint.label)
            {
                out.push(hint);
            }
        }
    }
    out.sort_by_key(|hint| hint.offset);
    out
}

/// The memory lines of the hover at `offset` of the document `view`, whose
/// text is `text`, as a [`HoverText`] of only notes. `None` where there is
/// no fact.
pub(crate) fn hover(
    view: ModuleView<'_>,
    marks: &Marks<'_>,
    text: &str,
    offset: TextSize,
) -> Option<HoverText> {
    let item = marks
        .items
        .iter()
        .find(|item| item.range.start() <= offset && offset <= item.range.end())?;
    let at = token_at(view.tree()?.root(), offset);
    let token = pick_ident(at).or_else(|| bracket(at))?;
    let mut notes = if token.text_range() == item.name {
        function_notes(item, text)
    } else {
        let heads: Vec<TextRange> = headed(token).into_iter().map(node_significant).collect();
        let mut notes: Vec<String> = Vec::new();
        for (range, fact) in item.placed() {
            if heads.contains(&range) {
                let note = item.sentence(text, fact);
                if !notes.contains(&note) {
                    notes.push(note);
                }
            }
        }
        notes
    };
    if notes.is_empty() {
        return None;
    }
    if !marks.current {
        notes.push(STALE.to_owned());
    }
    Some(HoverText {
        range: token.text_range(),
        notes,
        ..HoverText::default()
    })
}

/// The bracket at the cursor, which only a tuple or a list has a fact for.
fn bracket(at: TokenAt<'_>) -> Option<SyntaxToken<'_>> {
    let is_bracket = |token: &SyntaxToken<'_>| {
        token
            .parent()
            .is_some_and(|node| matches!(node.kind(), K::TUPLE_EXPR | K::LIST_EXPR))
            && matches!(
                token.kind(),
                K::L_PAREN | K::R_PAREN | K::L_BRACK | K::R_BRACK
            )
    };
    match at {
        TokenAt::None => None,
        TokenAt::One(token) => Some(token).filter(is_bracket),
        TokenAt::Between(l, r) => Some(r)
            .filter(is_bracket)
            .or_else(|| Some(l).filter(is_bracket)),
    }
}

/// The expressions that `token` heads, innermost first: the call whose
/// callee it names, the record whose constructor it names, the binary
/// expression whose operator it is, and the pipeline up to a stage it
/// names. A `use` is headed by its call, since the call takes the rest of
/// the block.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a match on syntax kinds names only the kinds it handles"
)]
fn headed(token: SyntaxToken<'_>) -> Vec<SyntaxNode<'_>> {
    let mut out = Vec::new();
    let mut current = token.parent();
    while let Some(node) = current {
        out.push(node);
        current = node.parent().filter(|&parent| match parent.kind() {
            K::PATH_EXPR => true,
            K::CALL_EXPR => CallExpr::cast(parent)
                .and_then(CallExpr::callee)
                .is_some_and(|callee| callee.syntax() == node),
            K::RECORD_EXPR => node.kind() == K::PATH,
            K::BIN_EXPR => is_pipe_stage(node),
            K::USE_STMT => matches!(node.kind(), K::CALL_EXPR | K::PATH_EXPR | K::BIN_EXPR),
            _ => false,
        });
    }
    out
}

/// What the hover of a function's declaration says: its counts, what it
/// does with its parameters, what it releases and what its closures hold
/// (D-1425).
fn function_notes(item: &MarkedItem<'_>, text: &str) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(counts) = counts(item.facts) {
        notes.push(format!("Memory: {counts}."));
    }
    notes.extend(parameter_lines(item.facts));
    let releases: Vec<String> = item
        .facts
        .drops
        .iter()
        .filter_map(|drop| {
            Some(format!(
                "{} on line {}",
                ticked(&drop.name),
                line_of(text, item.at(drop.at)?)
            ))
        })
        .collect();
    if let Some(list) = listed(releases) {
        notes.push(format!("Releases {list}."));
    }
    for capture in &item.facts.captures {
        let Some(range) = item.live(capture.range) else {
            continue;
        };
        if let Some(list) = listed(capture.names.iter().map(|name| ticked(name)).collect()) {
            notes.push(format!(
                "The closure on line {} holds {list}.",
                line_of(text, range.start())
            ));
        }
    }
    notes
}

/// What a function does with the parameters it borrows or updates.
fn parameter_lines(facts: &ItemFacts) -> Vec<String> {
    let mut lines: Vec<String> = facts
        .params
        .iter()
        .filter_map(|param| {
            let kernel = param.updated_by.as_ref()?;
            Some(format!(
                "Updates {} in place when it is unique (`{kernel}`).",
                ticked(&param.name)
            ))
        })
        .collect();
    let borrowed: Vec<String> = facts
        .params
        .iter()
        .filter(|param| param.borrowed)
        .map(|param| ticked(&param.name))
        .collect();
    if let Some(list) = listed(borrowed) {
        lines.push(format!("Borrows {list}: the caller keeps it."));
    }
    lines
}

/// `name` in backticks, if it has none.
fn ticked(name: &str) -> String {
    if name.contains(['`', ' ']) {
        name.to_owned()
    } else {
        format!("`{name}`")
    }
}

/// `names` joined by ", ", at most [`MAX_NAMES`], then "and N more". `None`
/// for none.
fn listed(names: Vec<String>) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let more = names.len().saturating_sub(MAX_NAMES);
    let joined = names
        .into_iter()
        .take(MAX_NAMES)
        .collect::<Vec<_>>()
        .join(", ");
    Some(if more == 0 {
        joined
    } else {
        format!("{joined} and {more} more")
    })
}

/// How many facts of each tier `facts` holds, as a lens and a hover write
/// them, the copies first: `2 copies, 1 missed reuse, 3 in place, 1
/// allocation`. Calls in a cycle are left out. `None` for no other fact.
fn counts(facts: &ItemFacts) -> Option<String> {
    let of = |tier: Tier| {
        facts
            .facts
            .iter()
            .filter(|fact| fact.kind.tier() == tier)
            .count()
    };
    let parts: Vec<String> = [
        (of(Tier::Copy), "copy", "copies"),
        (of(Tier::Miss), "missed reuse", "missed reuses"),
        (of(Tier::InPlace), "in place", "in place"),
        (of(Tier::Fresh), "allocation", "allocations"),
    ]
    .into_iter()
    .filter(|&(count, ..)| count > 0)
    .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// The memory lenses of `marks`: the function's name token, the title and
/// the function's name. `hot` shows a function with a copy or a missed
/// reuse, or one in a call cycle that allocates or updates (D-1420), and
/// `all` every function that does either.
pub(crate) fn lenses(marks: &Marks<'_>, which: OwnershipLens) -> Vec<(TextRange, String, String)> {
    marks
        .items
        .iter()
        .filter_map(|item| {
            let marked = item.facts.recursive
                || item
                    .facts
                    .facts
                    .iter()
                    .any(|fact| matches!(fact.kind.tier(), Tier::Copy | Tier::Miss));
            let shown = match which {
                OwnershipLens::Hot => marked,
                OwnershipLens::All => true,
                OwnershipLens::Off => false,
            };
            if !shown {
                return None;
            }
            let title = format!("memory: {}", counts(item.facts)?);
            Some((item.name, title, item.facts.name.clone()))
        })
        .collect()
}

/// The text of `cheby/viewOwnership` for the module `module`, as Markdown:
/// every fact of the functions `only` keeps, one line each, with its line
/// and column in `text`. `None` when there is no such function.
pub(crate) fn view(
    marks: &Marks<'_>,
    module: &str,
    text: &str,
    only: impl Fn(&MarkedItem<'_>) -> bool,
) -> Option<String> {
    let mut out = format!("# Memory facts of `{module}`\n");
    if !marks.current {
        let _ = write!(out, "\n{STALE}\n");
    }
    let mut any = false;
    for item in marks.items.iter().filter(|item| only(item)) {
        any = true;
        let _ = write!(
            out,
            "\n## `{}`, line {}\n\n",
            item.facts.name,
            line_of(text, item.name.start())
        );
        let notes = function_notes(item, text);
        for note in &notes {
            let _ = writeln!(out, "- {note}");
        }
        for (range, fact) in item.placed() {
            let _ = writeln!(
                out,
                "- {}: {}",
                place_of(text, range.start()),
                item.sentence(text, fact)
            );
        }
        if notes.is_empty() && item.facts.facts.is_empty() {
            let _ = writeln!(out, "- No memory facts.");
        }
    }
    any.then_some(out)
}

/// `offset` as `line:column`, both from 1, the column in characters, as
/// `cheby check` and `--reuse-report` write a place.
fn place_of(text: &str, offset: TextSize) -> String {
    let end = usize::try_from(offset).unwrap_or(usize::MAX);
    let before = text.get(..end).unwrap_or(text);
    let line = before.rsplit('\n').next().unwrap_or_default();
    format!(
        "{}:{}",
        line_of(text, offset),
        line.chars().count().saturating_add(1)
    )
}

/// The text of `cheby/viewMir`: the MIR of the functions `only` keeps, as
/// the ownership run lowered it. `None` when none of them has any, as when
/// the package's MIR passed the child's limit (D-2377).
pub(crate) fn mir(marks: &Marks<'_>, only: impl Fn(&MarkedItem<'_>) -> bool) -> Option<String> {
    let texts: Vec<&str> = marks
        .items
        .iter()
        .filter(|item| only(item))
        .filter_map(|item| item.facts.mir.as_deref())
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
