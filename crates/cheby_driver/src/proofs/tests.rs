//! What a build does with `cheby.proofs`. The proofs themselves are
//! `cheby_cli`'s tests: here the lines are those of a checked-in file, or
//! hashed by the code under test.

use std::path::{Path, PathBuf};

use cheby_iface::checked_fn;

use super::{Lines, PROOFS_FILE, Pairs, format, parse};
use crate::tests::{dumped, golden, package, test_package};
use crate::{Target, VerifyLevel, dump_mir, verify_input};

/// The package `tests/packages/proved` as it is, with every line.
fn proved() -> (String, String) {
    let dir = test_package("proved");
    let text = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
    (text("src/main.cheby"), text(PROOFS_FILE))
}

const TABLE: &str = "name = \"app\"\nversion = \"0.1.0\"\n\n[verify]\nmodules = [\"app\"]\n";

/// A copy of it with this source and these lines.
fn copy(name: &str, source: &str, proofs: &str) -> PathBuf {
    package(
        &format!("proofs_{name}"),
        &[
            ("cheby.toml", TABLE.as_bytes()),
            ("src/main.cheby", source.as_bytes()),
            (PROOFS_FILE, proofs.as_bytes()),
        ],
    )
}

/// The functions of the package at `root` whose code has a check left, with
/// how many, and the warnings of its build.
fn checks_left(root: &Path) -> (Vec<(String, usize)>, String) {
    let (out, mir) = dump_mir(root).unwrap();
    assert!(!out.has_errors(), "{}", out.render());
    (left(&mir), out.render())
}

/// The functions of `mir` with a check, with how many. A function that
/// checks the clauses of another for the packages of interfaces always
/// checks them, since any code may call through a package (D-2952), so it
/// does not count.
fn left(mir: &str) -> Vec<(String, usize)> {
    let mut found: Vec<(String, usize)> = Vec::new();
    let mut name = "";
    for line in mir.lines() {
        if let Some(rest) = line.strip_prefix("fn ") {
            name = rest.split('(').next().unwrap_or(rest);
        }
        if checked_fn(name).is_none() && CHECKS.iter().any(|check| line.contains(check)) {
            match found.last_mut() {
                Some((last, count)) if last == name => *count = count.saturating_add(1),
                _ => found.push((name.to_owned(), 1)),
            }
        }
    }
    found
}

/// What a check of a contract, a refined alias or an invariant and a wrapper
/// start with.
const CHECKS: [&str; 2] = ["call_runtime contract_enter(", "call_runtime fn_wrap("];

/// The functions of [`left`] by name.
fn names(left: &[(String, usize)]) -> Vec<&str> {
    left.iter().map(|(name, _)| name.as_str()).collect()
}

/// The lines of the package at `root` with the hashes that hold for it now
/// under `verify`.
fn rehashed(root: &Path, lines: &Lines, level: VerifyLevel, target: Option<Target>) -> String {
    let (out, input) = verify_input(root, target).unwrap();
    let input = input.unwrap_or_else(|| panic!("{}", out.render()));
    let module = input.local_module("app").unwrap();
    let mut hasher = input.hasher();
    let lines = lines
        .keys()
        .map(|place| {
            let proof = hasher.proof(module, place, level, target).unwrap().unwrap();
            (place.clone(), proof.hash)
        })
        .collect();
    format(&lines, &Pairs::new())
}

/// A build of a package whose every check is proved has none left (D-2536),
/// whatever wrote the check: a call, a result, a construction, an
/// annotation, a closure's parameter, a wrapper or a local function. An
/// `assert` stays. The hashes of the checked-in file hold on every platform
/// (D-2881).
// @decisions: D-2536, D-2537, D-2880, D-2881, D-2882, D-2883, D-2952
#[test]
fn mir_of_a_proved_build() {
    let (out, mir) = dump_mir(&test_package("proved")).unwrap();
    assert_eq!(out.render(), "");
    assert_eq!(left(&mir), []);
    // What a package would hold for `half` checks its clause all the same.
    let packaged = dumped(&mir, &["fn app::half$checked("]);
    assert!(packaged.contains(CHECKS[0]), "{packaged}");
    let picked = dumped(
        &mir,
        &[
            "fn app::half(",
            "fn app::quarter(",
            "fn app::extend(",
            "fn app::apply(",
            "fn app::keep(",
            "fn app::narrow(",
            "fn app::first(",
            "fn app::count(",
        ],
    );
    assert!(picked.contains("panic assert "), "{picked}");
    golden("proved.mir", &picked);

    // The same source without its proofs has every check.
    let (source, _) = proved();
    let bare = package(
        "proofs_bare",
        &[
            ("cheby.toml", TABLE.as_bytes()),
            ("src/main.cheby", source.as_bytes()),
        ],
    );
    let (checks, warnings) = checks_left(&bare);
    assert_eq!(warnings, "");
    assert_eq!(
        checks,
        [
            ("app::half", 1),
            ("app::quarter", 3),
            ("app::extend", 1),
            ("app::limited", 1),
            ("app::apply", 1),
            ("closure app::apply#0", 1),
            ("app::keep", 1),
            ("closure app::keep#1", 1),
            ("app::narrow", 1),
            ("closure app::narrow#0", 1),
            ("app::count", 1),
            ("closure app::count#0", 1),
            ("app::main", 7),
        ]
        .map(|(name, count)| (name.to_owned(), count))
    );
}

/// An edit to a body, to a callee's contract, to an alias or to the proof
/// file brings back the checks that rest on it, and no other (D-2558,
/// D-2881). The build warns about its own file (D-2886).
// @decisions: D-2551, D-2558, D-2881, D-2886
#[test]
fn an_edit_brings_the_checks_back() {
    let (source, proofs) = proved();
    let edited = |name: &str, from: &str, to: &str| {
        assert!(source.contains(from), "{from}");
        checks_left(&copy(name, &source.replacen(from, to, 1), &proofs))
    };

    // The body of `half`, which is a definition where it is called.
    let (checks, warnings) = edited("body", "  n / 2\n", "  n / 3\n");
    assert_eq!(names(&checks), ["app::half", "app::quarter", "app::main"]);
    assert!(warnings.starts_with("warning[W0019]: "), "{warnings}");

    // The contract of `half`.
    let (checks, _) = edited(
        "contract",
        "requires n >= 0\n  ensures",
        "requires n >= 1\n  ensures",
    );
    assert_eq!(names(&checks), ["app::half", "app::quarter", "app::main"]);

    // A body that no proof reads but its own.
    let (checks, _) = edited(
        "own",
        "seconds: limit.seconds + by",
        "seconds: by + limit.seconds",
    );
    assert!(names(&checks).contains(&"app::extend"), "{checks:?}");
    assert!(!names(&checks).contains(&"app::half"), "{checks:?}");

    // The condition of the alias that everything but `half` reads.
    let (checks, _) = edited("alias", "n < 100", "n < 101");
    assert!(!names(&checks).contains(&"app::half"), "{checks:?}");
    assert!(names(&checks).contains(&"app::apply"), "{checks:?}");

    // A comment and a blank line change no proof.
    let (checks, warnings) = edited("comment", "fn half", "// Rounds down.\n\nfn half");
    assert_eq!((checks, warnings.as_str()), (Vec::new(), ""));

    // One hash of the file.
    let lines = parse(&proofs).lines;
    let (place, hash) = lines
        .iter()
        .find(|(place, _)| place.item == "quarter" && place.word == "requires")
        .unwrap();
    let wrong = proofs.replace(hash, &"0".repeat(64));
    let (checks, warnings) = checks_left(&copy("line", &source, &wrong));
    assert_eq!(checks, [("app::quarter".to_owned(), 1)]);
    assert!(
        warnings
            .starts_with("warning[W0019]: 1 line of `cheby.proofs` does not hold for this code\n")
            && warnings.contains(&format!("{place} 0000")),
        "{warnings}"
    );
}

/// Another encoding version, another level and a module that `[verify]` does
/// not name leave no check out (D-2558).
// @decisions: D-2558, D-2886
#[test]
fn a_line_holds_for_its_level_and_its_module() {
    let (source, proofs) = proved();
    let with = |name: &str, table: &str, proofs: &str| {
        package(
            &format!("proofs_{name}"),
            &[
                ("cheby.toml", table.as_bytes()),
                ("src/main.cheby", source.as_bytes()),
                (PROOFS_FILE, proofs.as_bytes()),
            ],
        )
    };
    let lines = parse(&proofs).lines;
    let every = |warnings: &str| {
        warnings.starts_with(&format!(
            "warning[W0019]: {} lines of `cheby.proofs` do not hold for this code\n",
            lines.len()
        ))
    };
    let named = TABLE.replace("[\"app\"]", "[]");
    let (checks, warnings) = checks_left(&with("unnamed", &named, &proofs));
    assert_eq!(checks.len(), 13);
    assert!(every(&warnings), "{warnings}");

    let strict = |target: &str| format!("{TABLE}level = \"strict\"\ntarget = \"{target}\"\n");
    let native = strict("native");
    let root = with("strict", &native, &proofs);
    let (checks, warnings) = checks_left(&root);
    assert_eq!(checks.len(), 13);
    assert!(every(&warnings), "{warnings}");

    // Lines of the strict level hold in a build for their target, and are
    // not stale in one for the other.
    let own = rehashed(&root, &lines, VerifyLevel::Strict, Some(Target::Native));
    let (checks, warnings) = checks_left(&with("strict_native", &native, &own));
    assert_eq!((checks, warnings.as_str()), (Vec::new(), ""));
    let js = strict("js");
    let root = with("strict_js", &js, "");
    let other = rehashed(&root, &lines, VerifyLevel::Strict, Some(Target::Js));
    assert_ne!(own, other);
    let (checks, warnings) = checks_left(&with("strict_other", &js, &other));
    assert_eq!((checks.len(), warnings.as_str()), (13, ""));
}

/// The lines of another version of the encoding hold nowhere, and each part
/// of a line's place is in its hash (D-2558, D-2670).
// @decisions: D-2558, D-2670, D-2967
#[test]
fn every_part_of_a_line_is_in_its_hash() {
    let (source, proofs) = proved();
    let root = copy("version", &source, &proofs);
    let (_, input) = verify_input(&root, None).unwrap();
    let input = input.unwrap();
    let module = input.local_module("app").unwrap();
    let hasher = &mut input.hasher();
    let first = VerifyLevel::First;
    let earlier: Lines = parse(&proofs)
        .lines
        .keys()
        .map(|place| {
            let closure = hasher.closure(module, &place.item).unwrap().unwrap();
            let at = (place.word.as_str(), place.number);
            let hash = |version| super::line_hash(version, first, None, at, &closure.digest);
            let now = hasher.proof(module, place, first, None).unwrap().unwrap();
            assert_eq!(hash(super::ENCODING_VERSION), now.hash);
            (place.clone(), hash(super::ENCODING_VERSION - 1))
        })
        .collect();
    let (checks, warnings) =
        checks_left(&copy("earlier", &source, &format(&earlier, &Pairs::new())));
    assert_eq!(checks.len(), 13);
    assert!(warnings.contains("W0019"), "{warnings}");

    let place = earlier.keys().next().unwrap();
    let hash = |level, target, place: &super::Place, digest: u8| {
        let at = (place.word.as_str(), place.number);
        super::line_hash(super::ENCODING_VERSION, level, target, at, &[digest; 32])
    };
    let strict = VerifyLevel::Strict;
    let mut all = vec![
        hash(first, None, place, 0),
        hash(first, None, place, 1),
        hash(strict, Some(Target::Native), place, 0),
        hash(strict, Some(Target::Js), place, 0),
        hash(
            first,
            None,
            &super::Place {
                word: "division".to_owned(),
                ..place.clone()
            },
            0,
        ),
        hash(
            first,
            None,
            &super::Place {
                number: place.number.saturating_add(1),
                ..place.clone()
            },
            0,
        ),
    ];
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 6);
}

/// A line hashes the body of a function of std that the prover reads at the
/// call, one that takes a function among them, so that another body brings
/// the check back without a new version of the encoding (D-2966).
// @decisions: D-2670, D-2935, D-2966
#[test]
fn a_line_hashes_the_bodies_of_std_that_a_proof_reads() {
    let whole = crate::std_cache::checked_std().unwrap();
    let defines = |module: &str, name: &str| {
        let path = crate::parse_module_path(module).unwrap();
        let module = whole.front.modules.find(&path).unwrap();
        let facts = super::facts_of(&whole.front, module).unwrap();
        let item = &facts.items[&format!("v:{name}")];
        item.defines && item.body.is_some()
    };
    assert!(defines("std::int", "clamp"));
    assert!(defines("std::option", "map"));
    assert!(defines("std::list", "map"));
    assert!(!defines("std::io", "println"));
}

/// A proof that assumes the `ensures` clause of a function whose tail call
/// returns unchecked leaves nothing out until that clause is proved
/// (D-2533, D-2884).
// @decisions: D-2533, D-2884
#[test]
fn a_proof_waits_for_a_clause_that_no_build_checks() {
    let source = "//! A tail call that skips a clause.

fn start(n: Int) -> Int {
  n - 1
}

fn positive(n: Int) -> Int
  ensures result => result > 0
{
  start(n)
}

fn half(n: Int) -> Int
  requires n > 0
{
  n / 2
}

fn main() {
  let _ = half(positive(0))
}
";
    let mut lines: Lines = parse(&format!(
        "app::main requires #1 {0}\napp::positive ensures #1 {0}\n",
        "0".repeat(64)
    ))
    .lines;
    let root = copy("waits", source, "");
    let both = rehashed(&root, &lines, VerifyLevel::First, None);
    let (checks, warnings) = checks_left(&copy("waits_both", source, &both));
    assert_eq!((checks, warnings.as_str()), (Vec::new(), ""));

    lines.retain(|place, _| place.item == "main");
    let one = rehashed(&root, &lines, VerifyLevel::First, None);
    let (checks, warnings) = checks_left(&copy("waits_one", source, &one));
    assert_eq!(names(&checks), ["app::main"]);
    assert_eq!(warnings, "");

    // A call that is not in tail position returns checked, so the proof may
    // rest on it.
    let checked = source.replace("  start(n)\n", "  let next = start(n)\n  next\n");
    let root = copy("waits_checked", &checked, "");
    let one = rehashed(&root, &lines, VerifyLevel::First, None);
    let (checks, warnings) = checks_left(&copy("waits_checked_one", &checked, &one));
    assert_eq!(names(&checks), ["app::positive"]);
    assert_eq!(warnings, "");
}

/// A pair of an interface with every kind of clause and a type whose functions
/// have clauses of their own.
const MET: &str = "//! A pair.

interface Ranked {
  fn rank(value: Self) -> Int
    ensures r => r >= 0

  fn above(value: Self, by: Int) -> Int
    requires by > 0
    ensures r => r > 0
}

type Player {
  Player(Int)
}

fn rank(value: Player) -> Int {
  let Player(n) = value
  int::max(n, 0)
}

fn above(value: Player, by: Int) -> Int
  requires by != 0
{
  let Player(n) = value
  int::max(n, by)
}

fn best<T: Ranked>(a: T) -> Int {
  let r = Ranked::rank(a)
  r + Ranked::above(a, 1)
}

fn main() {
  let _ = best(Player(3))
}
";

/// The line of the pair of `ty` and `iface` in the package at `root`.
fn met(root: &Path, ty: &str, iface: &str) -> String {
    let (out, input) = verify_input(root, None).unwrap();
    let input = input.unwrap_or_else(|| panic!("{}", out.render()));
    let hasher = input.hasher();
    let module = input.local_module("app").unwrap();
    let front = hasher.front;
    let own = front.set.get(module).unwrap();
    let find = |name: &str| {
        let (index, _) = own
            .items
            .iter_enumerated()
            .find(|(_, item)| front.globals.names.get(item.name) == name)
            .unwrap();
        cheby_iface::DefId::new(module, index)
    };
    let (pair, proof) = hasher
        .pair(find(iface), find(ty), VerifyLevel::First, None)
        .unwrap()
        .unwrap();
    format(&Lines::new(), &Pairs::from([(pair, proof.hash)]))
}

/// The package of a proved pair holds the type's functions: no code checks
/// what the interface ensures and what they require themselves. What the
/// interface requires is checked before a tail call (D-2992).
// @decisions: D-2577, D-2990, D-2992, D-2998
#[test]
fn mir_of_a_proved_pair() {
    let source = MET.replace("//! A pair.\n", "//! A pair.\n\nimport std::int\n");
    let bare = copy("pair_bare", &source, "");
    let line = met(&bare, "Player", "Ranked");
    assert!(line.starts_with("app::Player meets app::Ranked "), "{line}");
    let dicts = |mir: &str| {
        let ends = ["fn shim app::", "fn iface_entry "];
        let heads: Vec<&str> = mir
            .lines()
            .filter(|l| ends.iter().any(|head| l.starts_with(head)))
            .collect();
        let lines = mir.lines().filter(|l| l.starts_with("static#"));
        lines.fold(dumped(mir, &heads), |text, line| text + line + "\n")
    };
    let (_, before) = dump_mir(&bare).unwrap();
    let before = dicts(&before);
    let (out, after) = dump_mir(&copy("pair", &source, &line)).unwrap();
    assert_eq!(out.render(), "");
    let after = dicts(&after);
    golden("proved_pair.mir", &after);
    for check in [
        "Ranked$rank$ensures",
        "Ranked$above$ensures",
        "above$checked",
    ] {
        assert!(before.contains(check), "{before}");
        assert!(!after.contains(check), "{after}");
    }
    assert!(after.contains("Ranked$above$requires"), "{after}");

    // A line of another pair, or of other code, changes nothing but the
    // warning.
    let wrong = line.replace(" meets app::Ranked ", " meets app::Other ");
    let (out, mir) = dump_mir(&copy("pair_wrong", &source, &wrong)).unwrap();
    assert!(out.render().contains("W0019"), "{}", out.render());
    assert_eq!(dicts(&mir), before);
    let edited = source.replace("int::max(n, 0)", "int::max(n, 1)");
    let (out, mir) = dump_mir(&copy("pair_edited", &edited, &line)).unwrap();
    assert!(out.render().contains("W0019"), "{}", out.render());
    assert_eq!(dicts(&mir), before);
}

/// Each line of std's own proof file holds for the sources that are embedded
/// beside it. A build takes the lines without hashing them (D-3042), so this
/// test is what a change of std's code fails on: `cargo xtask verify-std`
/// renews the file.
// @decisions: D-2579, D-3042
#[test]
fn every_line_of_std_holds() {
    let std = crate::verify_std_input().unwrap();
    let file = super::std_file();
    assert!(file.lines.is_empty() && file.malformed.is_empty());
    assert!(!file.pairs.is_empty());
    let hasher = std.hasher();
    let mut stale = Vec::new();
    for (pair, hash) in &file.pairs {
        let ids = super::shipped::in_front(&std.front, pair);
        let holds = ids.is_some_and(|(iface, ty)| {
            let found = hasher.pair(iface, ty, VerifyLevel::First, None).unwrap();
            found.is_some_and(|(_, proof)| proof.hash == *hash)
        });
        if !holds {
            stale.push(pair.to_string());
        }
    }
    assert_eq!(stale, Vec::<String>::new(), "run `cargo xtask verify-std`");
}
