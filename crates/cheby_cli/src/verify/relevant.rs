//! A second question for an obligation whose query ends on the solver's limit
//! (§13.14.6, D-3034).
//!
//! A query holds every fact of its path. In a function with a dozen calls most
//! of them are about other values than the goal's, and the solver spends its
//! steps on those. The second query is the first one with only the assertions
//! that the goal reaches:
//!
//! - An equation that says what a value is, and a fact with a quantifier, tell
//!   something of the newest value that they name, by the values before it. So
//!   the goal reaches them through that one alone. Else a list that a dozen
//!   calls take would bring in all that is known of their results.
//! - Any other assertion, such as the condition of a branch, is reached through
//!   each value that it names.
//!
//! What it proves is proved: its assertions are some of those of the first
//! query, word for word, so when they contradict each other, so do all. No
//! other answer of it says anything, since values that break the goal here
//! may break a fact that was left out.

use rustc_hash::{FxHashMap, FxHashSet};

/// `query` without the assertions that its goal, the last one, does not reach:
/// `None` when it reaches them all.
#[must_use]
pub(crate) fn reduced(query: &str) -> Option<String> {
    let lines: Vec<&str> = query.lines().collect();
    // The constants, which stand for values, by their place in the query.
    let mut constants: FxHashMap<&str, usize> = FxHashMap::default();
    for (at, line) in lines.iter().enumerate() {
        if let Some(rest) = line.strip_prefix("(declare-const ")
            && let Some(name) = symbols(rest).into_iter().next()
        {
            constants.insert(name, at);
        }
    }
    // What each assertion names. One that names no constant is a law of the
    // functions in it, and stays.
    let mut asserted: Vec<(usize, Vec<&str>)> = Vec::new();
    let mut through: FxHashMap<&str, Vec<usize>> = FxHashMap::default();
    for (at, line) in lines.iter().enumerate() {
        if !line.starts_with("(assert ") {
            continue;
        }
        let mut names = symbols(line);
        names.retain(|name| constants.contains_key(name));
        let tells = line.starts_with("(assert (= |") || line.contains("(forall ");
        let newest = names.iter().copied().max_by_key(|name| constants.get(name));
        for &name in names.iter().filter(|&&name| !tells || Some(name) == newest) {
            through.entry(name).or_default().push(asserted.len());
        }
        asserted.push((at, names));
    }
    // The goal comes last. That a `panic` is not reached names no value, and
    // then the innermost condition of its path is what must be false.
    let goal = asserted.iter().rposition(|(_, names)| !names.is_empty())?;
    let mut kept: Vec<bool> = asserted.iter().map(|(_, names)| names.is_empty()).collect();
    let mut work = vec![goal];
    while let Some(i) = work.pop() {
        let Some(slot) = kept.get_mut(i).filter(|kept| !**kept) else {
            continue;
        };
        *slot = true;
        for name in asserted.get(i).into_iter().flat_map(|(_, names)| names) {
            // Each name leads to its assertions once.
            work.extend(through.remove(name).unwrap_or_default());
        }
    }
    let dropped: FxHashSet<usize> = asserted
        .iter()
        .zip(&kept)
        .filter(|(_, kept)| !**kept)
        .map(|((at, _), _)| *at)
        .collect();
    if dropped.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(query.len());
    for (at, line) in lines.iter().enumerate() {
        // The values of the inputs are of no use: only a proof counts.
        if !dropped.contains(&at) && !line.starts_with("(get-value ") {
            out.push_str(line);
            out.push('\n');
        }
    }
    Some(out)
}

/// The quoted symbols of `text`, with their bars, outside its string literals.
fn symbols(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['|', '"']) {
        let (_, from) = rest.split_at(at);
        let mark = if from.starts_with('|') { '|' } else { '"' };
        // A doubled `"` ends one literal here and starts the next.
        let Some(end) = from.get(1..).and_then(|inner| inner.find(mark)) else {
            break;
        };
        let (quoted, after) = from.split_at(end.saturating_add(2));
        if mark == '|' {
            out.push(quoted);
        }
        rest = after;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::reduced;

    const QUERY: &str = "\
(declare-const |xs!1| (Seq Int))
(declare-const |a!2| (Seq Int))
(declare-const |b!3| (Seq Int))
(declare-const |n!4| Int)
(declare-const |odd \"!5| Bool)
(assert (forall ((i Int)) (>= (seq.nth |xs!1| i) 0)))
(assert (= |a!2| (seq.++ |xs!1| |xs!1|)))
(assert (forall ((i Int)) (= (seq.nth |b!3| i) (seq.nth |xs!1| i))))
(assert (= |n!4| (seq.len |a!2|)))
(assert (forall ((s String)) (= (f s) \"|b!3|\")))
(assert |odd \"!5|)
(assert (< |n!4| 9))
(assert (not (>= |n!4| 0)))
(check-sat)
(get-value (|xs!1|))
";

    /// Only lines of the query are left, in its order (D-3034).
    #[test]
    fn the_goal_keeps_what_it_reaches() {
        let less = reduced(QUERY).unwrap_or_default();
        let gone: Vec<&str> = QUERY.lines().filter(|l| !less.contains(l)).collect();
        assert_eq!(
            gone,
            [
                "(assert (forall ((i Int)) (= (seq.nth |b!3| i) (seq.nth |xs!1| i))))",
                "(assert |odd \"!5|)",
                "(get-value (|xs!1|))",
            ]
        );
        let mut rest = QUERY.lines();
        assert!(less.lines().all(|line| rest.any(|l| l == line)));
    }

    /// A query whose goal reaches everything is not asked twice.
    #[test]
    fn nothing_left_out_is_no_second_query() {
        let query = "(declare-const |n!1| Int)\n(assert (> |n!1| 0))\n\
                     (assert (not (> |n!1| 1)))\n(check-sat)\n";
        assert_eq!(reduced(query), None);
    }

    /// A goal that names no value starts from the innermost condition.
    #[test]
    fn a_goal_without_a_value_starts_from_its_path() {
        let query = "(declare-const |n!1| Int)\n(declare-const |m!2| Int)\n\
                     (assert (= |m!2| 4))\n(assert (> |n!1| 0))\n(assert (< |n!1| 0))\n\
                     (assert true)\n(check-sat)\n";
        let less = reduced(query).unwrap_or_default();
        assert!(!less.contains("(= |m!2| 4)"), "{less}");
        assert!(
            less.contains("(> |n!1| 0)") && less.contains("(< |n!1| 0)"),
            "{less}"
        );
    }
}
