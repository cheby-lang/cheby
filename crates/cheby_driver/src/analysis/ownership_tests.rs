//! Tests of the memory facts (D-1416 to D-1424). They lower and compile
//! nothing, so they run on every platform (D-1411).

use std::path::{Path, PathBuf};

use super::*;
use crate::backend::{Reading, Roots, Scope, lower_reading};
use crate::{CheckOutput, frontend::Mode};

/// Every example whose front end reports no error, checked: one with a git
/// dependency that is not downloaded has none, and Windows reads no git
/// dependency until M6.
fn examples() -> Vec<(String, Frontend, SourceMap)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .filter(|path| cfg!(not(windows)) || !path.join("cheby.lock").exists())
        .collect();
    dirs.sort();
    dirs.iter()
        .filter_map(|dir| {
            let (front, sources) = checked(dir)?;
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            Some((name, front, sources))
        })
        .collect()
}

/// The package at `root` as the child checks it, or `None` with an error.
fn checked(root: &Path) -> Option<(Frontend, SourceMap)> {
    let mut out = CheckOutput::default();
    let front = crate::front_end_for(root, Mode::Check, None, &mut out, None).unwrap();
    let (front, _) = front.filter(|_| !out.has_errors())?;
    Some((front, out.sources))
}

/// The items of the package that `source` is the root module of.
fn items(name: &str, source: &str) -> Vec<ItemFacts> {
    let dir = std::env::temp_dir().join(format!("cheby_ownership_{}_{name}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("cheby.toml"),
        "name = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.cheby"), source).unwrap();
    let (front, sources) = checked(&dir).expect("the package checks");
    std::fs::remove_dir_all(&dir).unwrap();
    let text = MirText::UpTo(usize::MAX);
    let mut modules = package_facts(&front, &sources, cheby_mir::MirOptions::default(), text)
        .unwrap()
        .unwrap();
    assert_eq!(modules.len(), 1);
    modules.remove(0).items
}

/// The facts of `item` with the text each is about and the text at its
/// place, cut at the end of the line.
fn shown(source: &str, items: &[ItemFacts], name: &str) -> Vec<(String, FactKind, Option<String>)> {
    let item = items.iter().find(|i| i.name == name).unwrap();
    let tree = cheby_syntax::parse(FileId::new(0), source.into())
        .into_parts()
        .0;
    let (_, range) = item_ranges(&tree)
        .into_iter()
        .find(|(n, _)| n == name)
        .unwrap();
    assert_eq!(item_key(source, range), Some(item.hash));
    let text = range.slice(source).unwrap().replace("\r\n", "\n");
    item.facts
        .iter()
        .map(|fact| {
            (
                fact.range.slice(&text).unwrap().to_owned(),
                fact.kind.clone(),
                fact.place.map(|at| {
                    let rest = text.get(usize::try_from(at).unwrap()..).unwrap();
                    rest.lines().next().unwrap_or_default().to_owned()
                }),
            )
        })
        .collect()
}

/// Every line that `cheby run --reuse-report` could print of an example is
/// one of the analysis build's, and for the modules both lower there are
/// no others (D-1416, D-1417).
#[test]
fn the_analysis_build_agrees_with_the_report() {
    let mir = cheby_mir::MirOptions {
        record_sites: true,
        ..cheby_mir::MirOptions::default()
    };
    let mut lines = 0_usize;
    for (name, front, sources) in examples() {
        let local: BTreeSet<ModuleId> = front
            .modules
            .iter()
            .filter(|(_, info)| info.package == cheby_iface::PackageId::LOCAL)
            .map(|(module, _)| module)
            .collect();
        let Some(main) = local.iter().find_map(|&m| front.main_of(m)) else {
            continue;
        };
        let run = lower_reading(
            &front,
            &sources,
            &Roots::Main(main),
            mir,
            Scope::Whole,
            Reading::default(),
        )
        .unwrap();
        let report = |units: &[MirModule], modules: &BTreeSet<ModuleId>| {
            crate::reuse_report::report(
                units,
                modules,
                &sources,
                &front.globals.names,
                &Types {
                    table: &front.globals.types,
                    interfaces: &front.set,
                },
                false,
            )
            .unwrap()
        };
        let reached: BTreeSet<ModuleId> = run
            .units
            .iter()
            .filter_map(MirModule::module)
            .filter(|m| local.contains(m))
            .collect();
        let analysis = crate::backend::lower_analysis(&front, &sources, &mir).unwrap();
        let expected = report(&run.units, &reached);
        assert_eq!(report(&analysis, &reached), expected, "{name}");
        lines = lines.saturating_add(expected.lines().count());
    }
    assert!(lines > 400, "only {lines} lines compared");
}

/// The examples' facts by tier: the tiers that show by default stay few
/// (D-1420), example 027 copies at its five sites (D-1418), and every fact
/// lies inside its item.
#[test]
fn the_examples_have_few_marks() {
    let mut tiers: BTreeMap<Tier, usize> = BTreeMap::new();
    let mut lru = 0_usize;
    for (name, front, sources) in examples() {
        let text = MirText::UpTo(0);
        let modules = package_facts(&front, &sources, cheby_mir::MirOptions::default(), text)
            .unwrap()
            .unwrap();
        for module in modules {
            let text = sources.file(module.file).unwrap().text();
            let tree = cheby_syntax::parse(module.file, text.into()).into_parts().0;
            let ranges = item_ranges(&tree);
            assert_eq!(ranges.len(), module.items.len(), "{name}");
            for (item, (_, range)) in module.items.iter().zip(&ranges) {
                assert_eq!(item.mir, None);
                for fact in &item.facts {
                    assert!(fact.range.end() <= range.len(), "{name}: {fact:?}");
                    let tier = tiers.entry(fact.kind.tier()).or_default();
                    *tier = tier.saturating_add(1);
                    if name == "027_lru_cache" && fact.kind.tier() == Tier::Copy {
                        lru = lru.saturating_add(1);
                    }
                }
            }
        }
    }
    let count = |tier| tiers.get(&tier).copied().unwrap_or(0);
    assert_eq!(lru, 5);
    assert!(
        count(Tier::Copy) + count(Tier::Miss) < 60,
        "too many marks: {tiers:?}"
    );
    assert!(
        (90..=160).contains(&count(Tier::Tail)),
        "tail marks: {tiers:?}"
    );
    assert!(count(Tier::Fresh) > count(Tier::InPlace), "{tiers:?}");
}

const ALLOCS: &str = "//! Allocations.\n\n\
    type Dot {\n  Dot(Int),\n}\n\n\
    fn swap(dot: Dot) -> Dot {\n  let Dot(n) = dot\n  Dot(n + 1)\n}\n\n\
    fn wrap(dot: Dot) -> Option<Dot> {\n  let Dot(n) = dot\n  \
    case n > 0 {\n    True => Some(dot)\n    False => None\n  }\n}\n\n\
    fn both(dot: Dot) -> (Dot, Dot) {\n  let Dot(n) = dot\n  \
    let twin = Dot(n + 1)\n  (twin, dot)\n}\n\n\
    fn gave(dot: Dot) -> (List<Dot>, Dot) {\n  let Dot(n) = dot\n  \
    let kept = [dot]\n  (kept, Dot(n))\n}\n";

/// An allocation says what it reuses, and the report's "used again later or
/// released elsewhere" is told apart, with the place (D-1419).
#[test]
fn an_allocation_says_why_it_does_not_reuse() {
    let items = items("allocs", ALLOCS);
    let outcome = |item: &str, text: &str| {
        shown(ALLOCS, &items, item)
            .into_iter()
            .find_map(|(range, kind, place)| match kind {
                FactKind::Alloc {
                    source, outcome, ..
                } if range == text => Some((source, outcome, place)),
                FactKind::Alloc { .. }
                | FactKind::Update { .. }
                | FactKind::Pass { .. }
                | FactKind::Recursion { .. } => None,
            })
            .unwrap_or_else(|| panic!("{item}: no fact at {text}"))
    };
    let dot = || Some("`dot`".to_owned());
    assert_eq!(
        outcome("swap", "Dot(n + 1)"),
        (dot(), AllocOutcome::Reused, None)
    );
    assert_eq!(
        outcome("wrap", "Some(dot)"),
        (dot(), AllocOutcome::PartOfNew, None)
    );
    assert_eq!(
        outcome("both", "Dot(n + 1)"),
        (
            dot(),
            AllocOutcome::UsedLater,
            Some("(twin, dot)".to_owned())
        )
    );
    let (source, moved, place) = outcome("gave", "Dot(n)");
    assert_eq!(
        (source, moved, place.as_deref()),
        (dot(), AllocOutcome::Moved, Some("[dot]"))
    );
    assert_eq!(outcome("both", "(twin, dot)").1, AllocOutcome::NoCandidate);
}

const UPDATES: &str = "//! Updates.\n\nimport std::list\nimport std::map\n\n\
    const defaults: map::Map<String, Int> = map::from_list([(\"a\", 1)])\n\n\
    type Book {\n  entries: map::Map<String, Int>,\n  size: Int,\n}\n\n\
    fn note(book: Book, key: String) -> Book {\n  \
    Book { ..book, entries: map::insert(book.entries, key, book.size) }\n}\n\n\
    fn both(book: Book, key: String) -> (map::Map<String, Int>, Book) {\n  \
    (map::insert(book.entries, key, 1), book)\n}\n\n\
    fn add(entries: map::Map<String, Int>, key: String) -> map::Map<String, Int> {\n  \
    map::insert(entries, key, 1)\n}\n\n\
    fn twice(entries: map::Map<String, Int>) -> (map::Map<String, Int>, map::Map<String, Int>) {\n  \
    let more = add(entries, \"x\")\n  (more, entries)\n}\n\n\
    fn through(entries: map::Map<String, Int>) -> map::Map<String, Int> {\n  \
    add(entries, \"y\")\n}\n\n\
    fn start() -> map::Map<String, Int> {\n  map::insert(defaults, \"b\", 2)\n}\n\n\
    fn double(items: List<Int>) -> List<Int> {\n  list::append(items, items)\n}\n";

/// A kernel call that copies says why, also in tail position (D-1418), and
/// so does a call that passes a shared value to a parameter that its
/// function updates in place, through any number of functions (D-1424).
#[test]
fn an_update_says_why_it_copies() {
    let items = items("updates", UPDATES);
    let update = |item: &str| {
        shown(UPDATES, &items, item)
            .into_iter()
            .find_map(|(_, kind, place)| match kind {
                FactKind::Update {
                    kernel,
                    value,
                    copies,
                    ..
                } => Some((kernel, value, copies, place)),
                FactKind::Alloc { .. } | FactKind::Pass { .. } | FactKind::Recursion { .. } => None,
            })
            .unwrap_or_else(|| panic!("{item}: no update"))
    };
    let insert = || "`map::insert`".to_owned();
    // The new `Book` takes over the old one, which gives up its entries.
    assert_eq!(update("note").2, None);
    let (kernel, value, copies, place) = update("both");
    assert_eq!((kernel, value), (insert(), "`book.entries`".to_owned()));
    assert_eq!(copies, Some(CopyReason::HeldBy("`book`".to_owned())));
    assert!(place.is_some());
    assert_eq!(
        update("add"),
        (insert(), "`entries`".to_owned(), None, None)
    );
    assert_eq!(update("start").2, Some(CopyReason::Constant));
    assert_eq!(update("double").2, Some(CopyReason::PassedTwice));

    let updated = |item: &str| -> Vec<Option<String>> {
        let item = items.iter().find(|i| i.name == item).unwrap();
        item.params.iter().map(|p| p.updated_by.clone()).collect()
    };
    let by = || Some("map::insert".to_owned());
    assert_eq!(updated("add"), [by(), None]);
    assert_eq!(updated("through"), [by()]);
    assert_eq!(updated("twice"), [None]);
    let facts = shown(UPDATES, &items, "twice");
    let pass = facts
        .iter()
        .find(|(_, kind, _)| matches!(kind, FactKind::Pass { .. }))
        .unwrap();
    assert_eq!(
        *pass,
        (
            "add(entries, \"x\")".to_owned(),
            FactKind::Pass {
                function: "`add`".to_owned(),
                param: "`entries`".to_owned(),
                value: "`entries`".to_owned(),
                copies: CopyReason::UsedLater,
                cost: CopyCost::Path,
            },
            Some("(more, entries)".to_owned())
        )
    );
    assert!(
        shown(UPDATES, &items, "through")
            .iter()
            .all(|(_, kind, _)| kind.tier() != Tier::Copy)
    );
}

const CALLS: &str = "//! Calls.\n\n\
    fn sum(items: List<Int>) -> Int {\n  case items {\n    [] => 0\n    \
    [first, ..rest] => first + sum(rest)\n  }\n}\n\n\
    fn count(items: List<Int>, seen: Int) -> Int {\n  case items {\n    [] => seen\n    \
    [_, ..rest] => count(rest, seen + 1)\n  }\n}\n\n\
    fn even(n: Int) -> Bool {\n  case n {\n    0 => True\n    _ => odd(n - 1)\n  }\n}\n\n\
    fn odd(n: Int) -> Bool {\n  case n {\n    0 => False\n    _ => !even(n - 1)\n  }\n}\n\n\
    fn looped(n: Int) -> Int {\n  fn step(left, total) {\n    case left {\n      0 => total\n      \
    _ => step(left - 1, total + left)\n    }\n  }\n  step(n, 0)\n}\n\n\
    fn once(n: Int) -> Int {\n  sum([n]) + count([n], 0)\n}\n";

/// A call in a call cycle is marked by its terminator, across functions and
/// in a local function, and a call outside one is not marked (D-1423).
#[test]
fn a_call_in_a_cycle_is_tail_or_not() {
    let items = items("calls", CALLS);
    let marks = |item: &str| -> Vec<(String, String, TailKind)> {
        shown(CALLS, &items, item)
            .into_iter()
            .filter_map(|(text, kind, _)| match kind {
                FactKind::Recursion { callee, tail } => Some((text, callee, tail)),
                FactKind::Alloc { .. } | FactKind::Update { .. } | FactKind::Pass { .. } => None,
            })
            .collect()
    };
    let mark = |text: &str, callee: &str, tail| (text.to_owned(), format!("`{callee}`"), tail);
    assert_eq!(marks("sum"), [mark("sum(rest)", "sum", TailKind::NotTail)]);
    assert_eq!(
        marks("count"),
        [mark("count(rest, seen + 1)", "count", TailKind::Tail)]
    );
    assert_eq!(marks("even"), [mark("odd(n - 1)", "odd", TailKind::Tail)]);
    assert_eq!(
        marks("odd"),
        [mark("even(n - 1)", "even", TailKind::NotTail)]
    );
    assert_eq!(
        marks("looped"),
        [mark("step(left - 1, total + left)", "step", TailKind::Tail)]
    );
    assert_eq!(marks("once"), []);
    let recursive: Vec<&str> = items
        .iter()
        .filter(|i| i.recursive)
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(recursive, ["sum", "count", "even", "odd", "looped"]);
}

const CONS: &str = "//! Modulo cons.\n\n\
    type Chain {\n  End,\n  Link(Int, Chain),\n}\n\n\
    fn grow(chain: Chain) -> Chain {\n  case chain {\n    End => End\n    \
    Link(n, rest) => Link(n + 1, grow(rest))\n  }\n}\n";

/// A call modulo cons is a tail call after the value around it, and its two
/// copies give one fact (§5.15.4, D-2248).
#[test]
fn a_call_modulo_cons_is_one_tail_call() {
    let items = items("cons", CONS);
    let facts = shown(CONS, &items, "grow");
    let calls: Vec<&FactKind> = facts
        .iter()
        .filter(|(text, ..)| text == "grow(rest)")
        .map(|(_, kind, _)| kind)
        .collect();
    assert_eq!(
        calls,
        [&FactKind::Recursion {
            callee: "`grow`".to_owned(),
            tail: TailKind::ModuloCons,
        }]
    );
    assert_eq!(
        facts
            .iter()
            .filter(|(text, ..)| text.starts_with("Link("))
            .count(),
        1
    );
}

/// The key and the offsets are over normalized text, so a file with
/// `\r\n` and a BOM gives the same facts (D-1412, D-1422), and text above
/// an item moves nothing.
#[test]
fn facts_are_relative_to_the_item_in_normalized_text() {
    let plain = items("plain", UPDATES);
    let dos = items("dos", &format!("\u{feff}{}", UPDATES.replace('\n', "\r\n")));
    assert_eq!(dos, plain);
    let mut moved = items(
        "moved",
        &UPDATES.replace("type Book", "/// A book.\ntype Book"),
    );
    // Only the MIR names lines of the file.
    for (moved, plain) in moved.iter_mut().zip(&plain) {
        moved.mir.clone_from(&plain.mir);
    }
    assert_eq!(moved, plain);
}

/// An operator of text is a call of `string::add`, in tail position and in
/// a closure too.
#[test]
fn a_tail_operator_is_a_kernel_call() {
    let source = "fn join(a: String, b: String) -> String {
  a + b
}

fn adders(name: String) -> fn(String) -> String {
  fn(other) { name + other }
}
";
    let items = items("operator", source);
    let update = |value: &str| FactKind::Update {
        kernel: "`string::add`".to_owned(),
        value: value.to_owned(),
        copies: None,
        cost: CopyCost::Whole,
    };
    assert_eq!(
        shown(source, &items, "join"),
        [("a + b".to_owned(), update("`a`"), None)]
    );
    assert_eq!(
        shown(source, &items, "adders"),
        [("name + other".to_owned(), update("`name`"), None)]
    );
}

/// A value released at the end of a function that returns `Nil` is at its
/// closing brace, though the MIR there has the position of the entry.
#[test]
fn a_release_at_the_end_is_at_the_closing_brace() {
    let source = "fn pair(a: String) -> (String, String) {
  (a, a)
}

fn main() {
  let (a, b) = pair(\"a\")
  assert a == b
}
";
    let items = items("release", source);
    let main = items.iter().find(|item| item.name == "main").unwrap();
    let start = source.find("fn main").unwrap();
    let end = TextSize::try_from(source.trim_end().len() - start - 1).unwrap();
    let release = |name: &str| DropFact {
        at: end,
        name: name.to_owned(),
    };
    assert_eq!(main.drops, [release("a"), release("b")]);
}
