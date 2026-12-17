//! What the tests of the refactors that move code share: a text with its
//! selection marked, the refactor listed there through the registry's
//! provider, and the text it leaves after the frame's checks (D-1426).

use cheby_driver::analysis::{TextRange, TextSize};

use super::{check_refactor, provide, resolve_checked};
use crate::features::ide::habits::tests::case;
use crate::features::ide::rename::RenameError;
use crate::features::ide::rewrite::applied;

/// What a refactor came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Came {
    /// The text it leaves, in `cheby fmt`'s form.
    To(String),
    /// It was not listed.
    NotOffered,
    /// It was listed as disabled, for this reason.
    Disabled(String),
}

/// `marked` without its marks, and the range between them: `«` and `»`
/// around a selection, or one `‸` at a cursor.
pub(super) fn unmarked(marked: &str) -> (String, TextRange) {
    let size = |n: usize| TextSize::try_from(n).unwrap();
    if let Some((before, after)) = marked.split_once('‸') {
        return (
            format!("{before}{after}"),
            TextRange::empty(size(before.len())),
        );
    }
    let (before, rest) = marked.split_once('«').expect("a mark");
    let (inside, after) = rest.split_once('»').expect("a closing mark");
    (
        format!("{before}{inside}{after}"),
        TextRange::at(size(before.len()), size(inside.len())),
    )
}

/// The titles offered at the mark of `marked`, the text of a module.
pub(super) fn titles(name: &str, marked: &str) -> Vec<String> {
    let (text, range) = unmarked(marked);
    let case = case(name, &[("main.cheby", &text)]);
    case.with(&[], |cx| {
        provide(cx, range, &[])
            .into_iter()
            .map(|action| action.title)
            .collect()
    })
}

/// The refactor `title` at the mark of `marked`, resolved with every check
/// the frame makes, none of which may refuse what the listing offered
/// (D-2168), and then formatted. `marked` must hold no error.
pub(super) fn run(name: &str, marked: &str, title: &str) -> Came {
    let (text, range) = unmarked(marked);
    let case = case(name, &[("main.cheby", &text)]);
    case.with(&[], |cx| {
        let report = cx.report.expect("a report");
        let errors: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.severity == cheby_driver::analysis::Severity::Error)
            .map(|d| (d.code, d.message.clone()))
            .collect();
        assert!(errors.is_empty(), "the input has errors: {errors:?}");
        let Some(action) = provide(cx, range, &[])
            .into_iter()
            .find(|action| action.title == title)
        else {
            return Came::NotOffered;
        };
        if let Some(reason) = action.disabled {
            return Came::Disabled(reason);
        }
        let id = action.data.expect("an id");
        let resolved = resolve_checked(cx, range, &id)
            .unwrap_or_else(|refusal| panic!("listed, then refused: {refusal:?}"));
        match check_refactor(cx.analyzed, &resolved) {
            Ok(()) => {}
            Err(RenameError::Refused(refusal)) => panic!("listed, then refused: {refusal:?}"),
            Err(RenameError::Cancelled | RenameError::Stale { .. }) => panic!("not checked"),
        }
        let edits: Vec<_> = resolved
            .edits
            .into_iter()
            .map(|edit| (edit.range, edit.replacement))
            .collect();
        let new = applied(&text, &edits).expect("edits inside the text");
        Came::To(cheby_fmt::format_source(&new, cheby_fmt::WIDTH).expect("the text formats"))
    })
}

/// Asserts that `title` at the mark of `marked` leaves `after`.
#[track_caller]
pub(super) fn leaves(name: &str, marked: &str, title: &str, after: &str) {
    match run(name, marked, title) {
        Came::To(text) => assert_eq!(text, after, "{title} on\n{marked}\ngave\n{text}"),
        came @ (Came::NotOffered | Came::Disabled(_)) => {
            panic!("{title} on\n{marked}\ngave {came:?}")
        }
    }
}

/// Asserts that `title` is not offered at the mark of `marked`.
#[track_caller]
pub(super) fn not_offered(name: &str, marked: &str, title: &str) {
    assert_eq!(
        run(name, marked, title),
        Came::NotOffered,
        "{title} on\n{marked}"
    );
}
