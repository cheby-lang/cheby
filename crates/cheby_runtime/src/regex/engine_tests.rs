//! Tests of the searches on programs written by hand. What `std::regex` finds
//! is compared with Rust's `regex` in `cheby_cli`'s `regex_differential`.

use super::*;

/// `(a|ab)(c|bc)*`, whose ways overlap.
const OVERLAP: &[[i32; 3]] = &[
    [7, 2, 0],
    [5, 1, 3],
    [1, 97, 0],
    [6, 3, 0],
    [1, 97, 0],
    [1, 98, 0],
    [7, 3, 0],
    [5, 1, 9],
    [7, 4, 0],
    [5, 1, 3],
    [1, 99, 0],
    [6, 3, 0],
    [1, 98, 0],
    [1, 99, 0],
    [7, 5, 0],
    [6, -8, 0],
    [0, 0, 0],
];

/// `a*`.
const STAR: &[[i32; 3]] = &[[5, 1, 3], [1, 97, 0], [6, -2, 0], [0, 0, 0]];

/// A program of `code` for `groups` groups, with the bits `bits`.
fn program(code: &[[i32; 3]], groups: i32, bits: i32) -> Vec<u8> {
    let len = i32::try_from(code.len()).unwrap();
    let header = [
        len,
        2 * groups,
        groups,
        bits,
        0,
        0,
        0,
        0,
        0,
        0,
        11 + 3 * len,
    ];
    header
        .iter()
        .chain(code.iter().flatten())
        .flat_map(|word| word.to_le_bytes())
        .collect()
}

fn slots(found: Found) -> Option<Vec<usize>> {
    match found {
        Found::Match(slots) => Some(slots),
        Found::Nothing => None,
        Found::GaveUp => panic!("the search gave up"),
    }
}

/// Every text of up to seven of the characters `a`, `b`, `c` and `é`.
fn texts() -> Vec<String> {
    let mut all = vec![String::new()];
    let mut last = all.clone();
    for _ in 0..7 {
        last = last
            .iter()
            .flat_map(|text| ["a", "b", "c", "é"].map(|next| format!("{text}{next}")))
            .collect();
        all.extend(last.iter().cloned());
    }
    all
}

#[test]
fn both_linear_searches_find_the_same() {
    for (code, groups) in [(OVERLAP, 3), (STAR, 1)] {
        let data = program(code, groups, 0);
        for text in texts() {
            for whole in [false, true] {
                let query = Query {
                    program: Program::new(&data),
                    text: Text { text: &text },
                    prefix: None,
                    whole,
                    anchored: whole,
                    slots: 2 * to_usize(u64::from(groups.cast_unsigned())),
                };
                let marked = slots(Backtrack::new(query, 0, true).search());
                let counted = slots(Backtrack::new(query, 0, false).search());
                let threads = Threads {
                    query,
                    slots: vec![UNSET; query.slots],
                    jobs: Vec::new(),
                };
                let threads = slots(threads.search(0));
                assert_eq!(marked, threads, "{text:?}, whole: {whole}");
                assert_eq!(marked, counted, "{text:?}, whole: {whole}");
            }
        }
    }
}

#[test]
fn the_first_alternative_wins_over_the_longest() {
    let data = program(OVERLAP, 3, 0);
    let found = slots(search(Program::new(&data), "", "xabcc", 0, 0));
    assert_eq!(found, Some(vec![1, 5, 1, 2, 4, 5]));
    let found = slots(search(Program::new(&data), "", "xab", 0, 0));
    assert_eq!(found, Some(vec![1, 2, 1, 2, UNSET, UNSET]));
}

#[test]
fn the_flags_leave_out_empty_matches() {
    let data = program(STAR, 1, 0);
    let run = |text: &str, from: usize, flags: i64| {
        slots(search(Program::new(&data), "", text, from, flags))
    };
    assert_eq!(run("éa", 0, 0), Some(vec![0, 0]));
    assert_eq!(run("éa", 0, NO_EMPTY_FIRST), Some(vec![2, 3]));
    assert_eq!(run("é", 0, NO_EMPTY_FIRST), Some(vec![2, 2]));
    assert_eq!(run("é", 0, NO_EMPTY_FIRST | INNER_ONLY), None);
    assert_eq!(run("", 0, INNER_ONLY), None);
    assert_eq!(run("ab", 0, WHOLE_TEXT), None);
    assert_eq!(run("aa", 0, WHOLE_TEXT), Some(vec![0, 2]));
}

#[test]
fn a_search_that_backtracks_gives_up() {
    // `(a|a)*b` without its group.
    let code = [
        [5, 1, 6],
        [5, 1, 3],
        [1, 97, 0],
        [6, -3, 0],
        [1, 97, 0],
        [6, -5, 0],
        [1, 98, 0],
        [0, 0, 0],
    ];
    let text = "a".repeat(40);
    let linear = program(&code, 1, 0);
    assert_eq!(slots(search(Program::new(&linear), "", &text, 0, 0)), None);
    let special = program(&code, 1, 1);
    let found = search(Program::new(&special), "", &text, 0, 0);
    assert!(matches!(found, Found::GaveUp));
}

#[test]
fn a_raw_match_counts_code_points() {
    let text = "é€😀ab";
    // The search started at the `€`, and a group of a lookbehind is before it.
    assert_eq!(
        raw_match(&[9, 11, 0, 2, UNSET, UNSET], text, 2, 1),
        [9, 11, 3, 5, 0, 2, 0, 1, -1, -1, -1, -1]
    );
}
