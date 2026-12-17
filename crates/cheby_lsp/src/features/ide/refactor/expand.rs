//! What a `use`, a guard and a pipe are short for, for hover (D-1426,
//! D-2408): the code that the refactors write in their place, §5.10's
//! callback, §5.18.1's `case` and the nested calls, so hover and refactor
//! never disagree. Where a refactor refuses, as for a pipe whose call would
//! evaluate its operands in another order (D-498), there is nothing to
//! show.
//!
//! The rest of the block goes into the written one. When it is longer than
//! [`MAX_REST`] lines a `// …` stands for it. The code is in `cheby fmt`'s
//! form, and an expansion over [`MAX_LINES`] lines, or one whose strings
//! break over lines, whose inner lines no indentation may move, is not
//! shown.

use std::sync::Arc;

use cheby_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken, SyntaxTree};

use super::{RefactorCx, RefactorOp, guard, is_pipe, outermost, pipe, use_};
use crate::features::ide::actions::FixCx;
use crate::features::ide::edits::formatted;
use crate::features::ide::rewrite::{Piece, Replacement, render};

/// The most lines of kept statements an expansion repeats.
const MAX_REST: usize = 6;

/// The most lines of an expansion.
const MAX_LINES: usize = 20;

/// The code that `token`'s construct is short for: `token` is the `use` of a
/// statement, the `guard` of a guard, or a `|>`, whose own stage and those
/// before it are expanded. `tree` is the tree of `fix`'s module and text.
pub(crate) fn expansion(
    fix: &FixCx<'_>,
    tree: &SyntaxTree,
    token: SyntaxToken<'_>,
) -> Option<String> {
    let cx = RefactorCx { fix, tree };
    let parent = token.parent()?;
    let replacements = if token.kind() == K::USE_KW && parent.kind() == K::USE_STMT {
        use_::write(&cx, RefactorOp::UseToCallback, parent)
    } else if token.kind() == K::GUARD_KW && parent.kind() == K::GUARD_STMT {
        guard::write(&cx, RefactorOp::GuardToCase, parent)
    } else if token.kind() == K::PIPE_GT && is_pipe(parent) {
        pipe::write(&cx, stage_op(parent)?, outermost(parent))
    } else {
        return None;
    }
    .ok()?;
    let [replacement] = replacements.as_slice() else {
        return None;
    };
    let shown = cut_rest(fix.text, replacement);
    snippet(tree, &render(fix.text, tree, &shown).text)
}

/// The refactor that turns the stage of `pipe` and those before it into
/// calls: the last stage's is the whole pipeline's (D-2162).
fn stage_op(pipe: SyntaxNode<'_>) -> Option<RefactorOp> {
    if outermost(pipe) == pipe {
        return Some(RefactorOp::PipelineToCalls);
    }
    let before = std::iter::successors(pipe.first_child(), |node| node.first_child())
        .take_while(|&node| is_pipe(node))
        .count();
    Some(RefactorOp::StageToCall {
        stage: u32::try_from(before).ok()?,
    })
}

/// `r` with a `// …` for each kept slice that fills a block `r` writes and
/// is longer than [`MAX_REST`] lines.
fn cut_rest(text: &str, r: &Replacement) -> Replacement {
    let mut opened = false;
    let pieces = r
        .pieces
        .iter()
        .map(|piece| {
            let fills = std::mem::replace(
                &mut opened,
                matches!(piece, Piece::Written(written) if written.trim_end().ends_with('{')),
            );
            match piece {
                Piece::Kept(range)
                    if fills
                        && range
                            .slice(text)
                            .is_some_and(|kept| kept.trim().lines().count() > MAX_REST) =>
                {
                    Piece::Written("\n// …\n".to_owned())
                }
                Piece::Kept(_) | Piece::Written(_) => piece.clone(),
            }
        })
        .collect();
    Replacement {
        range: r.range,
        pieces,
    }
}

/// `statement` as `cheby fmt` writes it in a function's block, without the
/// block (module doc).
fn snippet(tree: &SyntaxTree, statement: &str) -> Option<String> {
    let text = formatted(&format!("fn f() {{\n{statement}\n}}\n"), None)?;
    let parsed = cheby_syntax::parse(tree.file(), Arc::from(text.as_str()));
    let breaks = parsed.tree().root().tokens().any(|token| {
        matches!(token.kind(), K::STRING_TEXT | K::RAW_STRING) && token.text().contains('\n')
    });
    if breaks {
        return None;
    }
    let inner = text.strip_prefix("fn f() {\n")?.strip_suffix("\n}\n")?;
    let lines: Vec<&str> = inner
        .lines()
        .map(|line| line.strip_prefix("  ").unwrap_or(line))
        .collect();
    (lines.len() <= MAX_LINES).then(|| lines.join("\n"))
}
