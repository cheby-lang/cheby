//! Tests of `memory` with the facts a real ownership run gives, in
//! process.

use std::path::PathBuf;

use super::{Marks, MemoryHint, hints, hover, lenses, marks, mir, view};
use crate::features::Analyzed;
use crate::features::ide::hover::tests::{Temp, analyze};
use crate::server::{MemoryFacts, OwnershipInlays, OwnershipLens, OwnershipTail};

/// Each kind of fact, in a module that calls another.
const MAIN: &str = "//! Memory.

import std::list

import app::store

type Dot {
  Dot(Int),
}

fn swap(dot: Dot) -> Dot {
  let Dot(n) = dot
  Dot(n + 1)
}

fn both(dot: Dot) -> (Dot, Dot) {
  let Dot(n) = dot
  let twin = Dot(n + 1)
  (twin, dot)
}

fn twice(items: List<Int>) -> (List<Int>, List<Int>) {
  let more = store::add(items, 1)
  (more, items)
}

fn piped(items: List<Int>) -> List<Int> {
  items |> list::append(_, [1]) |> list::append(_, [2])
}

fn sum(items: List<Int>) -> Int {
  case items {
    [] => 0
    [first, ..rest] => first + sum(rest)
  }
}

fn count(items: List<Int>, seen: Int) -> Int {
  case items {
    [] => seen
    [_, ..rest] => count(rest, seen + 1)
  }
}

fn adders(name: String) -> fn(String) -> String {
  fn(other) { name + other }
}

fn plain(n: Int) -> Int {
  n + 1
}
";

const STORE: &str = "//! Store.

import std::list

pub fn add(items: List<Int>, item: Int) -> List<Int> {
  list::append(items, [item])
}
";

/// The package of [`MAIN`] and [`STORE`] on disk, its facts, and its
/// analysis with these texts open.
struct Package {
    _temp: Temp,
    main: PathBuf,
    facts: MemoryFacts,
    analyzed: Analyzed,
}

impl Package {
    fn new(main: &str, store: &str) -> Self {
        Self::saved((MAIN, STORE), main, store)
    }

    fn saved(saved: (&str, &str), main: &str, store: &str) -> Self {
        let temp = Temp::package(
            "memory",
            &[("main.cheby", saved.0), ("store.cheby", saved.1)],
        );
        let facts = MemoryFacts::read(&temp.0);
        let path = temp.src("main.cheby");
        let open = [(path.clone(), main), (temp.src("store.cheby"), store)];
        let analyzed = analyze(&temp.0, &open);
        Self {
            _temp: temp,
            main: path,
            facts,
            analyzed,
        }
    }

    /// Calls `f` with the marks of `main` and its live text.
    fn with<T>(&self, f: impl FnOnce(&Marks<'_>, &str) -> T) -> T {
        let snapshot = &*self.analyzed.snapshot;
        let file = snapshot.file_of(&self.main).unwrap();
        let module = snapshot.module_at(file).unwrap();
        let marks = marks(snapshot, module, &self.facts).unwrap();
        f(&marks, snapshot.source(file).unwrap().text())
    }

    /// The hints, each as the line it is on, up to it, with its label.
    fn hints(&self, inlays: OwnershipInlays, tail: OwnershipTail) -> Vec<String> {
        self.with(|marks, text| {
            hints(marks, text, inlays, tail)
                .iter()
                .map(|hint| at(text, hint))
                .collect()
        })
    }

    /// The memory lines of the hover at the first `needle`, at the `|` in
    /// it.
    fn hover(&self, needle: &str) -> Vec<String> {
        let (before, after) = needle.split_once('|').unwrap();
        self.with(|marks, text| {
            let start = text.find(&format!("{before}{after}")).unwrap();
            let offset = u32::try_from(start.saturating_add(before.len())).unwrap();
            let snapshot = &*self.analyzed.snapshot;
            let file = snapshot.file_of(&self.main).unwrap();
            let module = snapshot.module_at(file).unwrap();
            hover(module, marks, text, offset).map_or_default(|found| found.notes)
        })
    }
}

fn at(text: &str, hint: &MemoryHint) -> String {
    let before = text.get(..usize::try_from(hint.offset).unwrap()).unwrap();
    let line = before.rsplit('\n').next().unwrap();
    format!("{}{}", line.trim_start(), hint.label)
}

/// The default rows: copies, missed reuses and every call in a cycle
/// (D-1376, D-1420, D-1423).
#[test]
fn default_hints_show_copies_misses_and_calls_in_a_cycle() {
    let package = Package::new(MAIN, STORE);
    assert_eq!(
        package.hints(OwnershipInlays::Misses, OwnershipTail::All),
        [
            "let twin = Dot(n + 1) no reuse of dot (used later)",
            "let more = store::add(items, 1) copies items (used later)",
            "[first, ..rest] => first + sum(rest) not tail",
            "[_, ..rest] => count(rest, seen + 1) tail",
        ]
    );
    assert_eq!(
        package.hints(OwnershipInlays::Off, OwnershipTail::NonTailOnly),
        ["[first, ..rest] => first + sum(rest) not tail"]
    );
    assert_eq!(
        package.hints(OwnershipInlays::Off, OwnershipTail::Off),
        Vec::<String>::new()
    );
}

/// `"all"` adds every allocation and every update in place (D-1420).
#[test]
fn all_hints_show_every_allocation() {
    let package = Package::new(MAIN, STORE);
    assert_eq!(
        package.hints(OwnershipInlays::All, OwnershipTail::Off),
        [
            "Dot(n + 1) reuses dot",
            "let twin = Dot(n + 1) no reuse of dot (used later)",
            "(twin, dot) allocates",
            "let more = store::add(items, 1) copies items (used later)",
            "(more, items) allocates",
            "items |> list::append(_, [1]) updates items in place",
            "items |> list::append(_, [1]) |> list::append(_, [2]) updates a temporary value in \
             place",
            "fn(other) { name + other updates name in place",
        ]
    );
}

/// A tooltip says the fact in full, with the line of the later use.
#[test]
fn a_tooltip_says_the_fact_in_full() {
    let package = Package::new(MAIN, STORE);
    let tooltips = package.with(|marks, text| {
        hints(marks, text, OwnershipInlays::Misses, OwnershipTail::All)
            .into_iter()
            .map(|hint| hint.tooltip)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        tooltips,
        [
            "Building `Dot` does not reuse `dot`: it is used again on line 19.",
            "`add` updates its parameter `items` in place, so this call copies `items`: it is \
             used again on line 24. Only the nodes on the way to the change are copied.",
            "The call of `sum` is not a tail call: this frame stays on the stack until it \
             returns.",
            "The call of `count` is a tail call: it takes over this frame.",
        ]
    );
}

/// Hover says the facts of the expression a token heads, and nothing on a
/// token of an argument.
#[test]
fn hover_says_the_facts_of_what_a_token_heads() {
    let package = Package::new(MAIN, STORE);
    for (needle, note) in [
        (
            "Do|t(n + 1)\n}",
            "Building `Dot` reuses `dot` when it is unique.",
        ),
        (
            "let twin = Do|t(n + 1)",
            "Building `Dot` does not reuse `dot`: it is used again on line 19.",
        ),
        (
            "|(twin, dot)",
            "Building a tuple of 2 allocates: no value of the same size dies before it.",
        ),
        (
            "store::a|dd(items, 1)",
            "`add` updates its parameter `items` in place, so this call copies `items`: it is \
             used again on line 24. Only the nodes on the way to the change are copied.",
        ),
        (
            "list::app|end(_, [1])",
            "`list::append` updates `items` in place when it is unique.",
        ),
        (
            "list::app|end(_, [2])",
            "`list::append` updates a temporary value in place when it is unique.",
        ),
        (
            "su|m(rest)",
            "The call of `sum` is not a tail call: this frame stays on the stack until it \
             returns.",
        ),
        (
            "name |+ other",
            "`string::add` updates `name` in place when it is unique.",
        ),
    ] {
        assert_eq!(package.hover(needle), [note], "{needle}");
    }
    for needle in ["tw|in, dot", "store::add(it|ems, 1)", "|[1])", "let mo|re"] {
        assert!(package.hover(needle).is_empty(), "{needle}");
    }
}

/// Hover on a declaration's name says what the function does with its
/// values (D-1425).
#[test]
fn hover_on_a_function_sums_it_up() {
    let package = Package::new(MAIN, STORE);
    for (needle, notes) in [
        (
            "fn sw|ap",
            &["Memory: 1 in place.", "Releases `dot` on line 12."][..],
        ),
        ("fn bo|th", &["Memory: 1 missed reuse, 1 allocation."]),
        ("fn twi|ce", &["Memory: 1 copy, 1 allocation."]),
        (
            "fn pi|ped",
            &[
                "Memory: 2 in place.",
                "Updates `items` in place when it is unique (`list::append`).",
            ],
        ),
        ("fn su|m", &["Releases `items` on line 32."]),
        (
            "fn add|ers",
            &[
                "Memory: 1 in place.",
                "The closure on line 46 holds `name`.",
            ],
        ),
        ("fn pla|in", &[]),
    ] {
        assert_eq!(package.hover(needle), notes, "{needle}");
    }
}

/// A function's marks follow it when text above it changes, go when its own
/// text changes (D-1422), and say that they are from the last save while
/// other code of the package has changed (D-2378).
#[test]
fn an_edit_moves_or_hides_marks() {
    let moved = MAIN.replace("type Dot", "/// A dot.\ntype Dot");
    let package = Package::new(&moved, STORE);
    let default = |package: &Package| package.hints(OwnershipInlays::Misses, OwnershipTail::All);
    let saved = Package::new(MAIN, STORE);
    assert_eq!(default(&package), default(&saved));
    assert!(!package.with(|marks, _| marks.current));
    assert!(saved.with(|marks, _| marks.current));

    let edited = MAIN.replace("let twin = Dot(n + 1)", "let twin = Dot(n + 2)");
    let package = Package::new(&edited, STORE);
    assert_eq!(default(&package).len(), default(&saved).len() - 1);
    assert_eq!(package.hover("fn bo|th"), Vec::<String>::new());

    let package = Package::new(MAIN, &STORE.replace("[item]", "[item, item]"));
    assert_eq!(default(&package), default(&saved));
    assert_eq!(
        package.hover("store::a|dd(items, 1)").last().unwrap(),
        super::STALE
    );
}

/// Offsets are over normalized text, so a file with `\r\n` and a BOM has its
/// marks at the same places (D-1412).
#[test]
fn marks_survive_crlf_and_a_bom() {
    let dos = format!("\u{feff}{}", MAIN.replace('\n', "\r\n"));
    let package = Package::saved((&dos, STORE), &dos, STORE);
    let saved = Package::new(MAIN, STORE);
    let all = |package: &Package| package.hints(OwnershipInlays::All, OwnershipTail::All);
    assert_eq!(all(&package), all(&saved));
    assert_eq!(package.hover("fn bo|th"), saved.hover("fn bo|th"));
}

/// `"hot"` picks the functions with a copy or a missed reuse, and those in
/// a call cycle, and `"all"` every one with a fact that a lens counts
/// (D-1420).
#[test]
fn lenses_count_the_facts_of_hot_functions() {
    let package = Package::new(MAIN, STORE);
    let shown = |which| {
        package.with(|marks, text| {
            lenses(marks, which)
                .into_iter()
                .map(|(range, title, item)| {
                    assert_eq!(range.slice(text), Some(item.as_str()));
                    format!("{item}: {title}")
                })
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        shown(OwnershipLens::Hot),
        [
            "both: memory: 1 missed reuse, 1 allocation",
            "twice: memory: 1 copy, 1 allocation",
        ]
    );
    assert_eq!(
        shown(OwnershipLens::All),
        [
            "swap: memory: 1 in place",
            "both: memory: 1 missed reuse, 1 allocation",
            "twice: memory: 1 copy, 1 allocation",
            "piped: memory: 2 in place",
            "adders: memory: 1 in place",
        ]
    );
    assert_eq!(shown(OwnershipLens::Off), Vec::<String>::new());
}

/// The view lists a function's facts with their places, and its MIR comes
/// from the run.
#[test]
fn the_views_show_one_function_or_all() {
    let package = Package::new(MAIN, STORE);
    let one = package
        .with(|marks, text| view(marks, "app::main", text, |item| item.facts.name == "both"));
    assert_eq!(
        one.unwrap(),
        "# Memory facts of `app::main`

## `both`, line 16

- Memory: 1 missed reuse, 1 allocation.
- 18:14: Building `Dot` does not reuse `dot`: it is used again on line 19.
- 19:3: Building a tuple of 2 allocates: no value of the same size dies before it.
"
    );
    let all = package.with(|marks, text| view(marks, "app::main", text, |_| true).unwrap());
    assert!(
        all.contains("\n## `plain`, line 49\n\n- No memory facts.\n"),
        "{all}"
    );
    assert_eq!(
        package.with(|marks, text| view(marks, "m", text, |_| false)),
        None
    );
    let text = package.with(|marks, _| mir(marks, |item| item.facts.name == "both").unwrap());
    assert!(text.contains("app::both"), "{text}");
}
