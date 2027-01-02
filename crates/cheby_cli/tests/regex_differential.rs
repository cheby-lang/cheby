//! The differential of `std::regex` against Rust's `regex` crate, on native and
//! on JavaScript (D-3294).
//!
//! A case is a pattern of a fixed seed and a text. The pattern is written
//! twice, because `\w`, `\d`, `\s` and `\b` are of ASCII in Cheby (D-3297). A
//! Cheby program searches each text for its pattern, and the places of every
//! match and group must be those that the crate gives.
//!
//! Half of the patterns run with the option `backtracking` and an empty
//! lookahead at their end, which changes no match, so that the search that
//! backtracks is compared too. And some texts are long enough for the search
//! that keeps threads, which short texts do not reach.
//!
//! `CHEBY_REGEX_SEED=<n>` takes another seed:
//!
//! ```sh
//! CHEBY_REGEX_SEED=7 cargo xtask test -E 'binary_id(cheby_cli::regex_differential)'
//! ```

#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test, on texts and patterns that it makes"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use cheby_test_support::js::JsHost;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");

/// The variable that names another seed.
const SEED_ENV: &str = "CHEBY_REGEX_SEED";

/// The cases with a short text, and those with a long one.
const SHORT: usize = 3000;
const LONG: usize = 60;

/// How often a long text repeats a short one.
const COPIES: usize = 2000;

/// The program. A line of its input is a letter, a pattern and a text, with a
/// tab between two. A `¶` in the text is a line ending.
const PROGRAM: &str = r#"//! Prints every match of the patterns in the input.

import std::io
import std::list
import std::regex
import std::string

fn main() {
  case io::read_line() {
    Ok(Some(line)) => {
      io::println(answer(string::split(line, "\t")))
      main()
    }
    _ => Nil
  }
}

fn answer(parts: List<String>) -> String {
  case parts {
    [kind, pattern, raw] => {
      let short = string::replace(raw, "¶", "\n")
      let text = case kind {
        "L" => string::repeat(short, 2_000)
        _ => short
      }
      let options = regex::Options {
        ..regex::default_options,
        backtracking: kind == "B",
      }
      case regex::parse_with(pattern, options) {
        Ok(found) => matches(text, found)
        Err(error) => "{error}"
      }
    }
    _ => "a bad line"
  }
}

fn matches(text: String, pattern: regex::Regex) -> String {
  let all = regex::find_all(text, pattern)
  let first = regex::find(text, pattern)
  let agree = first == list::first(all) && regex::is_match(text, pattern) == (first != None)
  let whole = case regex::match_whole(text, pattern) {
    Some(m) => place(m.start, m.end)
    None => "-"
  }
  let count = list::length(all)
  let some = list::append(list::take(all, 20), list::drop(all, larger(count - 2, 20)))
  let shown = string::join(list::map(some, one), " ")
  "{agree} {count} {whole} {shown}"
}

fn larger(a: Int, b: Int) -> Int {
  case a > b {
    True => a
    False => b
  }
}

fn one(m: regex::Match) -> String {
  let groups = list::map(m.groups, fn(group) {
    case group {
      Some(g) => place(g.start, g.end)
      None => "-"
    }
  })
  string::join(list::prepend(groups, place(m.start, m.end)), ",")
}

fn place(start: Int, end: Int) -> String {
  "{start}:{end}"
}
"#;

/// `SplitMix64`, so that a seed gives the same cases everywhere.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

/// A pattern in Cheby's syntax, and the same one for the crate.
#[derive(Clone, Default)]
struct Pattern {
    cheby: String,
    rust: String,
}

impl Pattern {
    fn same(text: &str) -> Self {
        Self::of(text, text)
    }

    fn of(cheby: &str, rust: &str) -> Self {
        Self {
            cheby: cheby.to_owned(),
            rust: rust.to_owned(),
        }
    }

    fn push(&mut self, other: &Self) {
        self.cheby.push_str(&other.cheby);
        self.rust.push_str(&other.rust);
    }

    fn wrapped(&self, open: &str, close: &str) -> Self {
        Self::of(
            &format!("{open}{}{close}", self.cheby),
            &format!("{open}{}{close}", self.rust),
        )
    }
}

/// Characters of the texts. Word boundaries are only asked of the first ones,
/// where Cheby and the crate agree on what a word is.
const PLAIN: &[&str] = &[
    "a", "b", "c", "A", "B", "k", "s", "1", "_", " ", "-", "¶", "€", "😀",
];
const LETTERS: &[&str] = &[
    "a", "b", "A", "K", "k", "\u{212A}", "s", "ſ", "ß", "ẞ", "σ", "ς", "Σ", "é", "É", "Ж", "ж",
    "٣", "1", "😀",
];

const WORD: &str = "[0-9A-Za-z_]";

struct Generator {
    random: Random,
    letters: &'static [&'static str],
}

impl Generator {
    fn text(&mut self) -> String {
        let length = self.random.below(11);
        (0..length)
            .map(|_| self.random.pick(self.letters))
            .collect()
    }

    fn literal(&mut self) -> &'static str {
        match self.random.pick(self.letters) {
            "¶" => r"\n",
            "-" => r"\-",
            other => other,
        }
    }

    fn class(&mut self) -> Pattern {
        let mut class = String::from(self.random.pick(&["[", "[^"]));
        for _ in 0..=self.random.below(3) {
            let item = match self.random.below(12) {
                0 => "a-c",
                1 => "A-Z",
                2 => r"\d",
                3 => r"\S",
                4 => r"\p{Lu}",
                5 => r"\P{L}",
                6 => "[:alpha:]",
                7 => "[:^lower:]",
                _ => self.literal(),
            };
            class.push_str(item);
        }
        class.push(']');
        // The crate's digits and white space are those of Unicode.
        let rust = class.replace(r"\d", "0-9").replace(r"\S", r"[^\t-\r ]");
        Pattern::of(&class, &rust)
    }

    fn atom(&mut self, depth: usize) -> Pattern {
        let inner = depth > 0;
        match self.random.below(24) {
            0 | 1 => self.class(),
            2 => Pattern::same("."),
            3 => Pattern::of(r"\w", &format!("(?-i:{WORD})")),
            4 => Pattern::of(r"\W", "(?-i:[^0-9A-Za-z_])"),
            5 => Pattern::of(r"\d", "[0-9]"),
            6 => Pattern::same(self.random.pick(&["^", "$", r"\A", r"\z"])),
            7 if self.letters == PLAIN => Pattern::same(self.random.pick(&[r"\b", r"\B"])),
            8 => Pattern::same(self.random.pick(&[
                r"\p{Lu}",
                r"\p{Ll}",
                r"\P{Lu}",
                r"\pL",
                r"\p{Greek}",
                r"\p{Script=Cyrillic}",
                r"\p{Alphabetic}",
                r"\p{gc=Nd}",
                r"\p{Any}",
            ])),
            9..=12 if inner => self.branches(depth - 1).wrapped("(", ")"),
            13 if inner => self.branches(depth - 1).wrapped("(?:", ")"),
            14 if inner => {
                let open = self
                    .random
                    .pick(&["(?i:", "(?s:", "(?m:", "(?-i:", "(?i)(?:", "(?im-s:"]);
                self.branches(depth - 1).wrapped(open, ")")
            }
            _ => Pattern::same(self.literal()),
        }
    }

    fn sequence(&mut self, depth: usize) -> Pattern {
        let mut out = Pattern::default();
        for _ in 0..self.random.below(4) {
            let atom = self.atom(depth);
            let quantifier = match self.random.below(16) {
                0 | 1 => "*",
                2 | 3 => "+",
                4 | 5 => "?",
                6 => "{2}",
                7 => "{1,3}",
                8 => "{0,2}",
                9 => "{2,}",
                _ => "",
            };
            let lazy = !quantifier.is_empty() && self.random.below(3) == 0;
            out.push(&atom);
            out.push(&Pattern::same(quantifier));
            out.push(&Pattern::same(if lazy { "?" } else { "" }));
        }
        out
    }

    fn branches(&mut self, depth: usize) -> Pattern {
        let mut out = self.sequence(depth);
        for _ in 0..self.random.pick(&[0, 0, 0, 1, 1, 2]) {
            out.push(&Pattern::same("|"));
            out.push(&self.sequence(depth));
        }
        out
    }
}

/// A case: a line of the program's input, and what it must print.
struct Case {
    input: String,
    expected: String,
}

/// The line that `matches` of the program prints, from the crate's matches.
fn expected(pattern: &str, text: &str) -> String {
    let regex = regex::Regex::new(pattern).unwrap_or_else(|e| panic!("{pattern}: {e}"));
    // The code points before each byte.
    let mut points = vec![0usize; text.len() + 1];
    for (count, (at, char)) in text.char_indices().enumerate() {
        for point in &mut points[at + 1..=at + char.len_utf8()] {
            *point = count + 1;
        }
    }
    let place =
        |range: std::ops::Range<usize>| format!("{}:{}", points[range.start], points[range.end]);
    let all: Vec<String> = regex
        .captures_iter(text)
        .map(|found| {
            let groups: Vec<String> = found
                .iter()
                .map(|group| group.map_or_else(|| "-".to_owned(), |g| place(g.range())))
                .collect();
            groups.join(",")
        })
        .collect();
    let whole = regex::Regex::new(&format!(r"\A(?:{pattern})\z"))
        .unwrap()
        .find(text)
        .map_or_else(|| "-".to_owned(), |found| place(found.range()));
    let count = all.len();
    let some: Vec<&str> = all
        .iter()
        .enumerate()
        .filter(|(i, _)| *i < 20 || i + 2 >= count)
        .map(|(_, one)| one.as_str())
        .collect();
    format!("True {count} {whole} {}", some.join(" "))
}

fn cases(seed: u64) -> Vec<Case> {
    let mut generator = Generator {
        random: Random(seed),
        letters: PLAIN,
    };
    let mut out = Vec::new();
    for index in 0..SHORT + LONG {
        generator.letters = if index % 2 == 0 { PLAIN } else { LETTERS };
        let pattern = generator.branches(3);
        let raw = generator.text();
        let text = raw.replace('¶', "\n");
        let (kind, text) = if index < SHORT {
            ("S", text)
        } else {
            ("L", text.repeat(COPIES))
        };
        out.push(Case {
            input: format!("{kind}\t{}\t{raw}", pattern.cheby),
            expected: expected(&pattern.rust, &text),
        });
        // A search that backtracks may take exponential time, so these are
        // small.
        let pattern = generator.branches(1);
        let raw: String = generator.text().chars().take(7).collect();
        out.push(Case {
            input: format!("B\t(?:{})(?=)\t{raw}", pattern.cheby),
            expected: expected(&pattern.rust, &raw.replace('¶', "\n")),
        });
    }
    out
}

/// Runs the program on the cases with the arguments `target`.
fn compare(name: &str, target: &[&str]) {
    let seed = std::env::var(SEED_ENV).map_or(1, |text| text.parse().unwrap());
    let cases = cases(seed);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("regex_differential")
        .join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let (program, input): (PathBuf, PathBuf) = (dir.join("main.cheby"), dir.join("input"));
    std::fs::write(&program, PROGRAM).unwrap();
    let mut lines = String::new();
    for case in &cases {
        writeln!(lines, "{}", case.input).unwrap();
    }
    std::fs::write(&input, lines).unwrap();
    let output = Command::new(CHEBY)
        .arg("run")
        .args(target)
        .arg(&program)
        .stdin(Stdio::from(std::fs::File::open(&input).unwrap()))
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {errors}", input.display());
    let printed = String::from_utf8(output.stdout).unwrap();
    let mut failures = Vec::new();
    for (case, line) in cases.iter().zip(printed.lines()) {
        if case.expected != line {
            failures.push(format!(
                "{}\n  expected {}\n  actual   {line}",
                case.input, case.expected
            ));
        }
    }
    assert_eq!(printed.lines().count(), cases.len());
    assert!(
        failures.is_empty(),
        "{} of {} cases of seed {seed} differ:\n{}",
        failures.len(),
        cases.len(),
        failures
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn native_finds_what_the_crate_finds() {
    compare("native", &[]);
}

#[test]
fn js_finds_what_the_crate_finds() {
    match JsHost::from_env().unwrap() {
        Ok(_) => compare("js", &["--target", "js"]),
        Err(why) => println!("skipped: {why}"),
    }
}

/// Whether a character has a property.
type Has = fn(char) -> bool;

/// Prints, for some properties of Unicode, the ranges of characters that have
/// them, by their places in a text of every character.
const TABLES: &str = r#"//! Prints the characters of some properties.

import std::io
import std::list
import std::regex
import std::string

fn main() {
  let codes = list::append(list::range(0, 0xD800), list::range(0xE000, 0x110000))
  let assert Ok(text) = string::from_code_point_values(codes)
  list::each(["Alphabetic", "Lowercase", "Uppercase", "White_Space", "N", "Cc"], fn(name) {
    let having = regex::literal(r"\p{" + name + "}+")
    let places = list::map(regex::find_all(text, having), fn(m) { "{m.start}:{m.end}" })
    io::println(name + " " + string::join(places, " "))
  })
}
"#;

/// The tables of `std/regex.cheby` are those of the Unicode version that Rust's
/// `char` has, which is the runtime's (D-310, D-3304).
#[test]
fn the_tables_are_those_of_char() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("regex_differential");
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("tables.cheby");
    std::fs::write(&program, TABLES).unwrap();
    let output = Command::new(CHEBY)
        .arg("run")
        .arg(&program)
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    let printed = String::from_utf8(output.stdout).unwrap();
    let properties: [(&str, Has); 6] = [
        ("Alphabetic", char::is_alphabetic),
        ("Lowercase", char::is_lowercase),
        ("Uppercase", char::is_uppercase),
        ("White_Space", char::is_whitespace),
        ("N", char::is_numeric),
        ("Cc", char::is_control),
    ];
    assert_eq!(printed.lines().count(), properties.len());
    for ((name, has), line) in properties.into_iter().zip(printed.lines()) {
        let mut expected = String::from(name);
        let mut from = None;
        let ends = ('\0'..=char::MAX).map(has).chain([false]);
        for (at, inside) in ends.enumerate() {
            match (from, inside) {
                (None, true) => from = Some(at),
                (Some(start), false) => {
                    write!(expected, " {start}:{at}").unwrap();
                    from = None;
                }
                (None, false) | (Some(_), true) => {}
            }
        }
        assert!(
            line == expected,
            "{name} has other characters than `char` says"
        );
    }
}
