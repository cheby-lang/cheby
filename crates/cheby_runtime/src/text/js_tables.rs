//! Writes the Unicode tables of the JS runtime, `runtime-js/unicode.mjs`,
//! from the tables this crate uses, so both targets follow one Unicode
//! version (D-310).
//!
//! ```text
//! cargo nextest run -p cheby_runtime --run-ignored only text::js_tables
//! ```
//!
//! regenerates the file after an update of Rust or of
//! `unicode-segmentation`. The test `js_tables_are_up_to_date` fails
//! until then.
//!
//! Neither source publishes the properties the algorithms need, so they
//! are read off the functions: where `graphemes` breaks short texts around a
//! code point says what its `Grapheme_Cluster_Break` and
//! `Indic_Conjunct_Break` are, and [`ops::sigma_class`] gives `Cased` and
//! `Case_Ignorable`.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "arithmetic on code points and on counts of them, which are small"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;

use unicode_segmentation::UnicodeSegmentation;

use super::ops::{self, SigmaClass};

/// The classes of `unicode.mjs`, whose comment lists them.
mod class {
    pub(super) const OTHER: u8 = 0;
    pub(super) const CR: u8 = 1;
    pub(super) const LF: u8 = 2;
    pub(super) const CONTROL: u8 = 3;
    pub(super) const EXTEND: u8 = 4;
    pub(super) const EXTEND_CONJUNCT: u8 = 5;
    pub(super) const LINKER: u8 = 6;
    pub(super) const ZWJ: u8 = 7;
    pub(super) const REGIONAL: u8 = 8;
    pub(super) const PREPEND: u8 = 9;
    pub(super) const SPACING: u8 = 10;
    pub(super) const HANGUL_L: u8 = 11;
    pub(super) const HANGUL_V: u8 = 12;
    pub(super) const HANGUL_T: u8 = 13;
    pub(super) const HANGUL_LV: u8 = 14;
    pub(super) const HANGUL_LVT: u8 = 15;
    pub(super) const PICTOGRAPH: u8 = 16;
    pub(super) const CONSONANT: u8 = 17;
    pub(super) const PLAIN_LINKER: u8 = 18;
}

/// Whether `graphemes` keeps `before` and `after` together when they
/// follow each other in a text of their own.
fn joins(before: &str, after: &str) -> bool {
    let text = format!("{before}{after}");
    text.grapheme_indices(true)
        .all(|(start, _)| start != before.len())
}

/// The class of `c`.
fn grapheme_class(c: char) -> u8 {
    const KA: &str = "\u{915}";
    const VIRAMA: &str = "\u{94d}";
    const JOINER: &str = "\u{200d}";
    let text = c.to_string();
    match c {
        '\r' => return class::CR,
        '\n' => return class::LF,
        '\u{200d}' => return class::ZWJ,
        _ => {}
    }
    if !joins(&text, "\u{300}") {
        return class::CONTROL;
    }
    // Whether `c` joins a consonant, and still does after an `Extend`.
    let linker = joins(&text, KA) && joins(&format!("{text}\u{300}"), KA);
    if joins("a", &text) {
        // `Extend` may stand between a pictograph and its joiner.
        if !joins(&format!("\u{2764}{text}{JOINER}"), "\u{2764}") {
            assert!(!linker, "{c:?}: a linker that is SpacingMark has no class");
            return class::SPACING;
        }
        if linker {
            return class::LINKER;
        }
        return if joins(&format!("{KA}{VIRAMA}{text}"), KA) {
            class::EXTEND_CONJUNCT
        } else {
            class::EXTEND
        };
    }
    if joins(&text, "a") {
        assert!(!linker, "{c:?}: a linker that is Prepend has no class");
        return class::PREPEND;
    }
    if linker {
        return class::PLAIN_LINKER;
    }
    if joins(&text, "\u{1f1f3}") {
        return class::REGIONAL;
    }
    let (with_v, with_t) = (joins(&text, "\u{1160}"), joins(&text, "\u{11a8}"));
    if joins(&text, "\u{1100}") {
        return class::HANGUL_L;
    }
    if with_v {
        return if joins("\u{1160}", &text) {
            class::HANGUL_V
        } else {
            class::HANGUL_LV
        };
    }
    if with_t {
        return if joins("\u{11a8}", &text) {
            class::HANGUL_T
        } else {
            class::HANGUL_LVT
        };
    }
    if joins(&format!("{text}{JOINER}"), "\u{2764}") {
        return class::PICTOGRAPH;
    }
    if joins(&format!("{KA}{VIRAMA}"), &text) {
        return class::CONSONANT;
    }
    class::OTHER
}

/// Every code point in order, with its number.
fn code_points() -> impl Iterator<Item = (u32, char)> {
    ('\0'..=char::MAX).map(|c| (u32::from(c), c))
}

/// The runs of neighbours with the same class other than `skip`, each as
/// the distance from the end of the run before it, its length and its
/// class.
fn class_runs(classes: impl Iterator<Item = (u32, u8)>, skip: u8) -> Vec<String> {
    let mut runs: Vec<(u32, u32, u8)> = Vec::new();
    for (point, class) in classes.filter(|&(_, class)| class != skip) {
        match runs.last_mut() {
            Some((_, end, last)) if *end == point && *last == class => *end = point + 1,
            _ => runs.push((point, point + 1, class)),
        }
    }
    let mut from = 0;
    runs.into_iter()
        .map(|(start, end, class)| {
            let run = format!("{} {} {class}", start - from, end - start);
            from = end;
            run
        })
        .collect()
}

/// The case mappings to one code point as runs, each as the distance from
/// the start of the run before it, its length, the step between its code
/// points and what the mapping adds; and those to several code points, as
/// the code point, their number and they themselves.
fn mappings<I: Iterator<Item = char>>(map: impl Fn(char) -> I) -> (Vec<String>, Vec<String>) {
    // The start, the length, the step (0 for a run of one) and the offset.
    let mut runs: Vec<(u32, u32, u32, i64)> = Vec::new();
    let mut long = Vec::new();
    for (point, c) in code_points() {
        let to: Vec<u32> = map(c).map(u32::from).collect();
        if to == [point] {
            continue;
        }
        let &[one] = to.as_slice() else {
            let to: Vec<String> = to.iter().map(u32::to_string).collect();
            long.push(format!("{point} {} {}", to.len(), to.join(" ")));
            continue;
        };
        let offset = i64::from(one) - i64::from(point);
        if let Some((start, length, step, last)) = runs.last_mut()
            && *last == offset
        {
            let gap = point - (*start + (*length - 1) * *step);
            if (*length == 1 && gap <= 2) || gap == *step {
                *step = gap;
                *length += 1;
                continue;
            }
        }
        runs.push((point, 1, 0, offset));
    }
    let mut from = 0;
    let runs = runs
        .into_iter()
        .map(|(start, length, step, offset)| {
            let run = format!("{} {length} {step} {offset}", start - from);
            from = start;
            run
        })
        .collect();
    (runs, long)
}

/// One exported string of entries, in lines of at most 100 columns.
fn table(out: &mut String, doc: &str, name: &str, entries: &[String]) {
    let _ = write!(out, "/** {doc} */\nexport const {name} =");
    let mut line = String::new();
    let mut lines = Vec::new();
    for word in entries.iter().flat_map(|entry| entry.split(' ')) {
        if line.len() + word.len() > 92 {
            lines.push(std::mem::take(&mut line));
        }
        line.push_str(word);
        line.push(' ');
    }
    lines.push(line.trim_end().to_owned());
    for (index, line) in lines.iter().enumerate() {
        let plus = if index == 0 { "" } else { " +" };
        let _ = write!(out, "{plus}\n  \"{line}\"");
    }
    out.push_str(";\n\n");
}

/// The Unicode version of both sources, which must agree.
fn version() -> String {
    let (major, minor, update) = char::UNICODE_VERSION;
    assert_eq!(
        (u64::from(major), u64::from(minor), u64::from(update)),
        unicode_segmentation::UNICODE_VERSION,
        "Rust and unicode-segmentation follow different Unicode versions"
    );
    format!("{major}.{minor}.{update}")
}

/// The text of `unicode.mjs`.
fn render() -> String {
    let mut out = format!(
        "// The Unicode tables of unicode_text.mjs: those of the native runtime, so\n\
         // that a text has the same graphemes and the same case mappings on every\n\
         // host (D-310). The host's own tables follow its engine's Unicode version.\n\
         //\n\
         // Each table is a list of numbers with a space between two, which is read\n\
         // when a text first needs it.\n\
         //\n\
         // Generated by crates/cheby_runtime/src/text/js_tables.rs; do not edit.\n\
         // Regenerate with\n\
         // `cargo nextest run -p cheby_runtime --run-ignored only text::js_tables`.\n\n\
         /** The Unicode version of the tables. */\nexport const VERSION = \"{}\";\n\n",
        version()
    );
    let classes = code_points()
        .filter(|(point, _)| !(0xAC00..=0xD7A3).contains(point))
        .map(|(point, c)| (point, grapheme_class(c)));
    table(
        &mut out,
        "What grapheme clusters need of a code point: runs as the distance from the\n \
         * end of the run before, the length and the class. 1 is CR, 2 LF, 3 Control,\n \
         * 4 Extend, 5 Extend that may stand in a conjunct, 6 a linker of conjuncts,\n \
         * 7 ZWJ, 8 Regional_Indicator, 9 Prepend, 10 SpacingMark, 11 to 15 the Hangul\n \
         * classes L, V, T, LV and LVT, 16 Extended_Pictographic, 17 a consonant of\n \
         * conjuncts, 18 a linker that is none of the others, and 0, which is in\n \
         * no run, everything else. The Hangul syllables U+AC00 to U+D7A3 are left out: every\n \
         * 28th is LV and the others are LVT.\n",
        "GRAPHEME_CLASSES",
        &class_runs(classes, class::OTHER),
    );
    let sigma = code_points().map(|(point, c)| {
        let class = match ops::sigma_class(c) {
            SigmaClass::Other => 0,
            SigmaClass::Cased => 1,
            SigmaClass::Ignorable => 2,
        };
        (point, class)
    });
    table(
        &mut out,
        "What the lowercase of a capital sigma needs of the code points around it:\n \
         * runs as above, 1 for Cased and 2 for Case_Ignorable.\n",
        "SIGMA_CLASSES",
        &class_runs(sigma, 0),
    );
    for (name, (runs, long)) in [
        ("UPPERCASE", mappings(char::to_uppercase)),
        ("LOWERCASE", mappings(char::to_lowercase)),
    ] {
        let case = name.to_lowercase();
        table(
            &mut out,
            &format!(
                "The {case} mappings to one code point: runs as the distance from the\n \
                 * start of the run before, the length, the step and what a mapping adds.\n"
            ),
            name,
            &runs,
        );
        table(
            &mut out,
            &format!(
                "The {case} mappings to several code points: the code point, their number\n \
                 * and they themselves.\n"
            ),
            &format!("{name}_LONG"),
            &long,
        );
    }
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

/// The path of `unicode.mjs`.
fn path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime-js/unicode.mjs")
}

// @decisions: D-2301
#[test]
#[cfg_attr(miri, ignore = "reads every code point")]
fn js_tables_are_up_to_date() {
    let text = std::fs::read_to_string(path()).unwrap();
    assert!(
        text == render(),
        "runtime-js/unicode.mjs is stale: regenerate it with \
         `cargo nextest run -p cheby_runtime --run-ignored only text::js_tables`"
    );
}

/// Each class is read off at least one code point that is known to have it,
/// so a change in what `graphemes` does shows here.
#[test]
fn grapheme_classes_of_known_code_points() {
    let known = [
        ('a', class::OTHER),
        ('\r', class::CR),
        ('\n', class::LF),
        ('\u{ad}', class::CONTROL),
        ('\u{200c}', class::EXTEND),
        ('\u{300}', class::EXTEND_CONJUNCT),
        ('\u{94d}', class::LINKER),
        ('\u{200d}', class::ZWJ),
        ('\u{1f1f1}', class::REGIONAL),
        ('\u{600}', class::PREPEND),
        ('\u{1cf5}', class::PLAIN_LINKER),
        ('\u{903}', class::SPACING),
        ('\u{1100}', class::HANGUL_L),
        ('\u{1161}', class::HANGUL_V),
        ('\u{11a9}', class::HANGUL_T),
        ('\u{ac00}', class::HANGUL_LV),
        ('\u{ac01}', class::HANGUL_LVT),
        ('\u{1f600}', class::PICTOGRAPH),
        ('\u{916}', class::CONSONANT),
    ];
    for (c, class) in known {
        assert_eq!(grapheme_class(c), class, "{c:?}");
    }
    let classes: BTreeSet<u8> = known.iter().map(|&(_, class)| class).collect();
    assert_eq!(classes.len(), known.len());
}

#[test]
#[ignore = "writes runtime-js/unicode.mjs"]
fn write_js_tables() {
    std::fs::write(path(), render()).unwrap();
}
