//! What a line of `cheby.proofs` rests on: each test proves the package of
//! `stale_proofs/`, changes one thing, and shows that the build has the check
//! back, by running the program and seeing it fail, and that `cheby verify
//! --check` fails (F21, D-2669, D-2670, D-2967).
//!
//! The solver is a script that proves everything, and the contracts of
//! `shop::prices` are false of 0. So the program prints a result as long as
//! the build leaves the check out, and a line that holds too long is seen at
//! once.
//!
//! [`ROWS`] is the table. The rows run in each of four builds, native and JS,
//! debug and release, in one package whose build cache has the results of the
//! proved package and of every row before: the files are changed, the program
//! runs, and then the change is undone and it runs again. `cheby build` runs
//! the rows of [`LINKED`].
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed step fails the test"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{CACHE_ENV, FreshDir};
use cheby_test_support::js::JsHost;
use cheby_test_support::process::{self, RunOutput};

/// The program that runs the solver's script (`process::shell_script`).
const SOLVER: &str = if cfg!(windows) { "z3.cmd" } else { "z3" };

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(600);

/// One change to the files of the packages.
#[derive(Clone, Copy)]
enum Change {
    /// The first of the text in the file is another.
    Edit(&'static str, &'static str, &'static str),
    /// The whole text of the file is another.
    Text(&'static str, fn(&str) -> String),
    Remove(&'static str),
}

use Change::{Edit, Remove, Text};

/// What a change does to the check of the function.
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    /// It is back, and `--check` fails.
    Back,
    /// It is back in a build, but the proof file is as it should be: it is a
    /// dependency's file that changed, which `cheby verify` does not read.
    BackOnly,
    /// The line holds, for nothing that its proof rests on changed.
    Holds,
    /// The line holds, but the file is not what `cheby verify` writes.
    HoldsOnly,
}

use After::{Back, BackOnly, Holds, HoldsOnly};

struct Row {
    /// What a proof rests on, and what changes.
    what: &'static str,
    /// The argument of the program, which says what it calls.
    calls: &'static str,
    changes: &'static [Change],
    after: After,
}

const fn row(
    what: &'static str,
    calls: &'static str,
    after: After,
    changes: &'static [Change],
) -> Row {
    Row {
        what,
        calls,
        changes,
        after,
    }
}

const PRICES: &str = "shop/src/prices.cheby";
const RATES: &str = "shop/src/rates.cheby";
const LIMITS: &str = "shop/src/limits.cheby";
const MAIN: &str = "shop/src/main.cheby";
const TERMS: &str = "shop/src/terms.cheby";
const GRADES: &str = "shop/src/grades.cheby";
const ONLY: &str = "shop/src/only.cheby";
const RANKS: &str = "shop/src/ranks.cheby";
const LABELS: &str = "shop/src/labels.cheby";
const CRATES: &str = "shop/src/crates.cheby";
const BUNDLES: &str = "shop/src/bundles.cheby";
const MANIFEST: &str = "shop/cheby.toml";
const PROOFS: &str = "shop/cheby.proofs";
const TOOLS: &str = "tools/src/main.cheby";
const TOOLS_PROOFS: &str = "tools/cheby.proofs";

const ROWS: &[Row] = &[
    // The function itself.
    row(
        "the body",
        "own",
        Back,
        &[Edit(PRICES, "\"own\"\n{\n  n\n", "\"own\"\n{\n  n + 0\n")],
    ),
    row(
        "the function's own clause",
        "own",
        Back,
        &[Edit(
            PRICES,
            "price > 0 as \"own\"",
            "price >= 1 as \"own\"",
        )],
    ),
    row(
        "a clause more, before the proved one",
        "own",
        Back,
        &[Edit(
            PRICES,
            "  ensures price => price > 0 as \"own\"",
            "  ensures price => price >= 0\n  ensures price => price > 0 as \"own\"",
        )],
    ),
    row(
        "a comment and the place",
        "own",
        Holds,
        &[Edit(
            PRICES,
            "/// Its own body and clause.",
            "// Moves the lines.\n\n/// Its body.",
        )],
    ),
    // Its callees.
    row(
        "a callee's `ensures`",
        "called",
        Back,
        &[Edit(
            RATES,
            "rate >= n as \"low\"",
            "rate >= n + 0 as \"low\"",
        )],
    ),
    row(
        "a callee's `requires`",
        "halved",
        Back,
        &[Edit(RATES, "n > 0 as \"half\"", "n >= 1 as \"half\"")],
    ),
    row(
        "a callee's body, which is a definition",
        "called",
        Back,
        &[Edit(RATES, "\"low\"\n{\n  n\n", "\"low\"\n{\n  n + 0\n")],
    ),
    row(
        "the body of a function that the clause calls",
        "defined",
        Back,
        &[Edit(
            RATES,
            "above(n, limits::least)",
            "above(n + 0, limits::least)",
        )],
    ),
    row(
        "the body of what that one calls",
        "defined",
        Back,
        &[Edit(RATES, "n > least", "n + 0 > least")],
    ),
    // Such a function has an `ensures` clause that nothing proves (D-3051).
    row(
        "a promise of a function that the clause calls",
        "defined",
        Back,
        &[Edit(
            RATES,
            "is_price(n: Int) -> Bool {\n",
            "is_price(n: Int) -> Bool\n  ensures ok => ok as \"kept\"\n{\n",
        )],
    ),
    row(
        "a promise of what that one calls",
        "defined",
        Back,
        &[Edit(
            RATES,
            "least: Int) -> Bool {\n",
            "least: Int) -> Bool\n  ensures ok => ok as \"kept\"\n{\n",
        )],
    ),
    row(
        "a function that only another function calls",
        "own",
        HoldsOnly,
        &[Edit(RATES, "  n / 2\n", "  n / 3\n")],
    ),
    // Constants, types and aliases.
    row(
        "a constant",
        "defined",
        Back,
        &[Edit(
            LIMITS,
            "least: Int = step + 9",
            "least: Int = step + 8",
        )],
    ),
    row(
        "a constant that the constant names",
        "defined",
        Back,
        &[Edit(LIMITS, "step: Int = 1", "step: Int = 2")],
    ),
    row(
        "an invariant",
        "limited",
        Back,
        &[Edit(LIMITS, "l.seconds > 0", "l.seconds >= 1")],
    ),
    row(
        "a field more",
        "limited",
        Back,
        &[
            Edit(
                LIMITS,
                "  seconds: Int,\n",
                "  seconds: Int,\n  tries: Int,\n",
            ),
            Edit(
                PRICES,
                "Limit { seconds: n }",
                "Limit { seconds: n, tries: 1 }",
            ),
        ],
    ),
    row(
        "two fields whose names have the same letters one after the other",
        "ranged",
        Back,
        &[
            Edit(
                LIMITS,
                "  low: Port,\n  high: Int,\n",
                "  lo: Port,\n  whigh: Int,\n",
            ),
            Edit(PRICES, "low: n, high: n", "lo: n, whigh: n"),
            Edit(PRICES, "range.high", "range.whigh"),
        ],
    ),
    row(
        "a refined alias",
        "ranged",
        Back,
        &[Edit(LIMITS, "p > 0 as \"port\"", "p >= 1 as \"port\"")],
    ),
    row(
        "an alias that the alias rests on",
        "ranged",
        Back,
        &[Edit(
            LIMITS,
            "n >= 0 as \"natural\"",
            "n > -1 as \"natural\"",
        )],
    ),
    row(
        "the alias of a field that the closure is written for",
        "served",
        Back,
        &[Edit(
            LIMITS,
            "on_port: fn(Port) -> Int",
            "on_port: fn(Int) -> Int",
        )],
    ),
    row(
        "the function of an operator",
        "ordered",
        Back,
        &[Edit(LIMITS, "    _ => Greater", "    _ => Less")],
    ),
    row(
        "the `requires` of an operator's function",
        "negated",
        Back,
        &[Edit(
            LIMITS,
            "cents(price) > 0 as \"neg\"",
            "cents(price) >= 1 as \"neg\"",
        )],
    ),
    row(
        "the `requires` of the `show` that an interpolation calls",
        "told",
        Back,
        &[Edit(
            LIMITS,
            "cents(price) > 0 as \"show\"",
            "cents(price) >= 0 as \"show\"",
        )],
    ),
    row(
        "an interface's contract",
        "measured",
        Back,
        &[Edit(LIMITS, "s >= 0 as \"size\"", "s >= -1 as \"size\"")],
    ),
    row(
        "the function that meets an interface, which no proof reads",
        "measured",
        Holds,
        &[Edit(LIMITS, "  value.cents\n", "  value.cents + 0\n")],
    ),
    // Items by name.
    row(
        "the function has another name",
        "own",
        Back,
        &[
            Edit(PRICES, "pub fn own(", "pub fn owned("),
            Edit(MAIN, "prices::own(0)", "prices::owned(0)"),
        ],
    ),
    row(
        "two functions change their names",
        "own",
        Back,
        &[
            Edit(PRICES, "pub fn own(", "pub fn other("),
            Edit(PRICES, "pub fn lent(", "pub fn own("),
            Edit(PRICES, "pub fn other(", "pub fn lent("),
            Edit(PRICES, "price > 0 as \"lent\"", "price > 0 as \"own\""),
        ],
    ),
    row(
        "the function is in another module",
        "own",
        Back,
        &[
            Edit(
                TERMS,
                "/// The least of the rates.",
                "/// Its own body and clause.\npub fn own(n: Int) -> Int\n  ensures price => price > 0 \
                 as \"own\"\n{\n  n\n}\n\n/// The least of the rates.",
            ),
            Edit(
                MAIN,
                "import shop::prices\n",
                "import shop::prices\nimport shop::terms\n",
            ),
            Edit(MAIN, "prices::own(0)", "terms::own(0)"),
        ],
    ),
    row(
        "the callee is another function of the same name",
        "called",
        Back,
        &[
            Edit(
                PRICES,
                "import shop::rates\n",
                "import shop::rates\nimport shop::terms\n",
            ),
            Edit(PRICES, "rates::low(n)", "terms::low(n)"),
        ],
    ),
    row(
        "the import names another alias of the same name",
        "ranged",
        Back,
        &[
            Edit(
                LIMITS,
                "import std::int\n",
                "import std::int\n\nimport shop::terms::{Port}\n",
            ),
            Edit(
                LIMITS,
                "/// A number that a machine can be started on.\npub type Port = Natural where p => p > 0 as \"port\"\n\n",
                "",
            ),
            Edit(
                PRICES,
                "import shop::limits::{Limit, Port,",
                "import shop::limits::{Limit,",
            ),
            Edit(
                PRICES,
                "import shop::rates\n",
                "import shop::rates\nimport shop::terms::{Port}\n",
            ),
        ],
    ),
    // A dependency.
    row(
        "a contract of a dependency",
        "lent",
        Back,
        &[Edit(
            TOOLS,
            "lent >= n as \"lend\"",
            "lent >= n + 0 as \"lend\"",
        )],
    ),
    row(
        "a body of a dependency, which is a definition",
        "lent",
        Back,
        &[Edit(TOOLS, "\"lend\"\n{\n  n\n", "\"lend\"\n{\n  n + 0\n")],
    ),
    row(
        "a dependency's proved function",
        "picked",
        BackOnly,
        &[Edit(
            TOOLS,
            "\"picked\"\n{\n  n\n",
            "\"picked\"\n{\n  n + 0\n",
        )],
    ),
    row(
        "a dependency's proof file goes",
        "picked",
        BackOnly,
        &[Remove(TOOLS_PROOFS)],
    ),
    row(
        "a dependency's proof file is this package's",
        "picked",
        BackOnly,
        &[Text(TOOLS_PROOFS, |text| text.replace("tools::", "shop::"))],
    ),
    row(
        "a dependency does not verify the module",
        "picked",
        BackOnly,
        &[Edit(
            "tools/cheby.toml",
            "modules = [\"tools\"]",
            "modules = []",
        )],
    ),
    row(
        "a dependency's proofs do not depend on this package's file",
        "picked",
        HoldsOnly,
        &[Remove(PROOFS)],
    ),
    // A pair of a type and an interface (D-2991).
    row(
        "the body of a pair's function",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "whole(value.points)",
            "whole(value.points + 0)",
        )],
    ),
    row(
        "a `requires` clause of a pair's function",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "  ensures r => r >= points_of",
            "  requires points_of(value) > -5\n  ensures r => r >= points_of",
        )],
    ),
    row(
        "the `ensures` clause of a pair's function",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "r >= points_of(value)",
            "r > points_of(value) - 1",
        )],
    ),
    row(
        "the refined result of a pair's function",
        "ranked",
        Back,
        &[Edit(GRADES, "n > -8", "n > -80")],
    ),
    row(
        "the interface's `ensures` clause",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "is_rank(r) as \"rank\"",
            "is_rank(r + 0) as \"rank\"",
        )],
    ),
    row(
        "the interface has a `requires` clause",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "    ensures r => is_rank(r)",
            "    requires least < 1\n    ensures r => is_rank(r)",
        )],
    ),
    row(
        "the refined result of the interface",
        "ranked",
        Back,
        &[Edit(GRADES, "n > -9", "n > -90")],
    ),
    row(
        "the clause of an interface that the interface embeds",
        "ranked",
        Back,
        &[Edit(GRADES, "n > 0 as \"base\"", "n >= 1 as \"base\"")],
    ),
    row(
        "the interface embeds one more",
        "ranked",
        Back,
        &[
            Edit(GRADES, "Rank: Base {", "Rank: Base + Extra {"),
            Edit(
                GRADES,
                "/// The points of",
                "/// Nothing more.\npub interface Extra {}\n\n/// The points of",
            ),
        ],
    ),
    row(
        "the interface has one more function",
        "ranked",
        Back,
        &[
            Edit(
                GRADES,
                "  fn most(value: Self)",
                "  fn least_of(value: Self) -> Int\n\n  fn most(value: Self)",
            ),
            Edit(
                GRADES,
                "/// The points of",
                "/// The least rank.\npub fn least_of(_value: Grade) -> Int {\n  1\n}\n\n/// The \
                 points of",
            ),
        ],
    ),
    row(
        "what the interface's clause calls",
        "ranked",
        Back,
        &[Edit(GRADES, "r > least", "r >= least + 1")],
    ),
    row(
        "a constant that this names",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "pub const least: Int = 0",
            "pub const least: Int = 1 - 1",
        )],
    ),
    row(
        "the function that the interface's clause calls on `Self`",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "top(value: Grade) -> Int {\n  value.points",
            "top(value: Grade) -> Int {\n  0 + value.points",
        )],
    ),
    row(
        "a promise of the function that the clause calls on `Self`",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "top(value: Grade) -> Int {",
            "top(value: Grade) -> Points {",
        )],
    ),
    row(
        "a callee's `ensures`, of a pair's function",
        "ranked",
        Back,
        &[Edit(
            GRADES,
            "r >= n as \"whole\"",
            "r > n - 1 as \"whole\"",
        )],
    ),
    row(
        "a callee's body, of a pair's function",
        "ranked",
        Back,
        &[Edit(GRADES, "{\n  n\n}", "{\n  n + 0\n}")],
    ),
    row(
        "the invariant of the type",
        "ranked",
        Back,
        &[Edit(GRADES, "g.points > -7", "g.points > -70")],
    ),
    row(
        "a field of the type",
        "ranked",
        Back,
        &[
            Edit(GRADES, "  points: Int,", "  points: Int,\n  extra: Int,"),
            Edit(GRADES, "Grade { points }", "Grade { points, extra: 0 }"),
        ],
    ),
    row(
        "another bound of a pair's function, which calls the same function",
        "alone",
        HoldsOnly,
        &[
            Edit(
                ONLY,
                "import shop::grades::{Base}",
                "import shop::grades::{Base, Rank}",
            ),
            Edit(ONLY, "<T: Base>", "<T: Rank>"),
        ],
    ),
    row(
        "a comment and the place, of a pair",
        "ranked",
        Holds,
        &[Edit(
            GRADES,
            "/// The rank of a grade.",
            "// Moves the lines.\n\n/// The rank.",
        )],
    ),
    row(
        "a function of the type that the interface does not name",
        "ranked",
        Holds,
        &[Edit(
            GRADES,
            "  Grade { points }",
            "  let made = Grade { points }\n  made",
        )],
    ),
    // The lines of pairs in the files (D-2990, D-2993).
    row(
        "the pair's line goes",
        "ranked",
        Back,
        &[Text(PROOFS, |text| {
            without(text, "Grade meets shop::grades::Rank ")
        })],
    ),
    row(
        "the pair's hash is another's",
        "ranked",
        Back,
        &[Text(PROOFS, |text| {
            let rank = hash(text, "Grade meets shop::grades::Rank ");
            text.replace(&rank, &hash(text, "Grade meets shop::grades::Base "))
        })],
    ),
    row(
        "the pair's line is of another type",
        "ranked",
        Back,
        &[Text(PROOFS, |text| {
            let grade = "shop::grades::Grade meets shop::grades::Rank";
            text.replace(grade, "shop::only::Only meets shop::grades::Rank")
        })],
    ),
    row(
        "the pair's word is another",
        "ranked",
        Back,
        &[Text(PROOFS, |text| text.replace(" meets ", " Meets "))],
    ),
    row(
        "the line of an interface is one for what it embeds",
        "based",
        HoldsOnly,
        &[Text(PROOFS, |text| {
            without(text, "Grade meets shop::grades::Base ")
        })],
    ),
    row(
        "the level, of a pair",
        "ranked",
        Back,
        &[Edit(
            MANIFEST,
            "[verify]\n",
            "[verify]\nlevel = \"strict\"\ntarget = \"native\"\n",
        )],
    ),
    row(
        "no verified module uses the pair",
        "ranked",
        HoldsOnly,
        &[Edit(MANIFEST, "\"shop::ranks\", ", "")],
    ),
    row(
        "a dependency's pair",
        "sized",
        Back,
        &[Edit(TOOLS, "  value.size", "  value.size + 0")],
    ),
    row(
        "a dependency's file has the pair for its own modules",
        "sized",
        BackOnly,
        &[Text(TOOLS_PROOFS, |text| without(text, "Unit meets "))],
    ),
    row(
        "this package's file has the pair for its own modules",
        "weighed_by_tools",
        Holds,
        &[Text(TOOLS_PROOFS, |text| without(text, "Unit meets "))],
    ),
    row(
        "the file of the package of the type and the interface has it for all",
        "weighed_by_tools",
        HoldsOnly,
        &[Text(PROOFS, |text| without(text, "Unit meets "))],
    ),
    // A clause that gives a dependency's function the package of `Self`, which
    // checks nothing (D-2999).
    row(
        "a clause hands on what a dependency's proof rests on",
        "handed",
        Back,
        &[
            Edit(
                GRADES,
                "import tools::{Sized}",
                "import tools\nimport tools::{Sized}",
            ),
            Edit(
                GRADES,
                "  fn more(value: Self) -> Int\n",
                "  fn more(value: Self) -> Int\n    ensures _ => tools::sized(value) >= 0 as \
                 \"handing\"\n",
            ),
        ],
    ),
    // What the proof of a pair knows of the types inside the type (D-3046).
    row(
        "the function of a type inside a list",
        "sorted",
        Back,
        &[Edit(LABELS, "a.number == 0 &&", "a.number + 0 == 0 &&")],
    ),
    row(
        "the function of a type inside a tuple",
        "bundled",
        Back,
        &[Edit(LABELS, "a.number == 0 &&", "a.number + 0 == 0 &&")],
    ),
    row(
        "the pair of a type inside a list",
        "sorted",
        Back,
        &[Text(PROOFS, |text| without(text, "Label meets "))],
    ),
    // The manifest.
    row(
        "the level",
        "own",
        Back,
        &[Edit(
            MANIFEST,
            "[verify]\n",
            "[verify]\nlevel = \"strict\"\ntarget = \"native\"\n",
        )],
    ),
    row(
        "the module is not verified",
        "own",
        Back,
        &[Edit(MANIFEST, "\"shop::prices\", ", "")],
    ),
    row(
        "another module is verified too",
        "own",
        HoldsOnly,
        &[Edit(
            MANIFEST,
            "\"shop::prices\", ",
            "\"shop::prices\", \"shop::rates\", ",
        )],
    ),
    row(
        "there is no `[verify]` table",
        "own",
        Back,
        &[Edit(
            MANIFEST,
            "\n[verify]\nmodules = [\"shop::prices\", \"shop::ranks\", \"shop::terms\"]\n",
            "",
        )],
    ),
    // The file.
    row("the file goes", "own", Back, &[Remove(PROOFS)]),
    row(
        "the line goes",
        "own",
        Back,
        &[Text(PROOFS, |text| without(text, "::own "))],
    ),
    row(
        "the hash is another line's",
        "own",
        Back,
        &[Text(PROOFS, |text| {
            let (own, other) = (hash(text, "::own "), hash(text, "::called "));
            text.replace(&own, &other)
        })],
    ),
    row(
        "the line is another function's with this name",
        "own",
        Back,
        &[Text(PROOFS, |text| {
            without(text, "::own ").replace("::called ", "::own ")
        })],
    ),
    row(
        "the hash is written in capitals",
        "own",
        Back,
        &[Text(PROOFS, |text| {
            let own = hash(text, "::own ");
            text.replace(&own, &own.to_uppercase())
        })],
    ),
    row(
        "the hash is cut",
        "own",
        Back,
        &[Text(PROOFS, |text| {
            let own = hash(text, "::own ");
            let (cut, _) = own.split_at(63);
            text.replace(&own, cut)
        })],
    ),
    row(
        "the file ends inside the line",
        "ranged",
        Back,
        &[Text(PROOFS, |text| {
            let at = text.find("::ranged ").unwrap();
            let (kept, _) = text.split_at(at.saturating_add(40));
            kept.to_owned()
        })],
    ),
    row(
        "the name is in other letters",
        "own",
        Back,
        &[Text(PROOFS, |text| text.replace("::own ", "::Own "))],
    ),
    row(
        "the number is another",
        "own",
        Back,
        &[Text(PROOFS, |text| {
            text.replace("::own ensures #1", "::own ensures #2")
        })],
    ),
    row(
        "the word is another",
        "own",
        Back,
        &[Text(PROOFS, |text| {
            text.replace("::own ensures", "::own requires")
        })],
    ),
    row(
        "a tab stands for a space",
        "own",
        Back,
        &[Text(PROOFS, |text| {
            text.replace("::own ensures ", "::own\tensures ")
        })],
    ),
    row(
        "a wrong line of the same place comes first",
        "own",
        Back,
        &[Text(PROOFS, |text| {
            format!("shop::prices::own ensures #1 {}\n{text}", "0".repeat(64))
        })],
    ),
    row(
        "the line is there twice",
        "own",
        HoldsOnly,
        &[Text(PROOFS, |text| format!("{text}{text}"))],
    ),
    row(
        "the lines are in another order",
        "own",
        HoldsOnly,
        &[Text(PROOFS, |text| {
            let mut lines: Vec<&str> = text.lines().rev().collect();
            lines.push("");
            lines.join("\n")
        })],
    ),
    row(
        "the lines end as on Windows",
        "own",
        Holds,
        &[Text(PROOFS, |text| text.replace('\n', "\r\n"))],
    ),
    row(
        "the file is no text",
        "own",
        Back,
        &[Text(PROOFS, |text| text.replace('\n', "\0"))],
    ),
];

/// The hash of the first line of `text` whose place has `name`.
fn hash(text: &str, name: &str) -> String {
    let line = text.lines().find(|line| line.contains(name)).unwrap();
    line.rsplit(' ').next().unwrap().to_owned()
}

/// `text` without the lines whose place has `name`.
fn without(text: &str, name: &str) -> String {
    text.split_inclusive('\n')
        .filter(|line| !line.contains(name))
        .collect()
}

/// A kind of build whose checks a line may leave out.
#[derive(Clone, Copy, Debug)]
struct Build {
    js: bool,
    release: bool,
    /// `cheby build` and the file it writes, not `cheby run`.
    executable: bool,
}

const NATIVE: Build = Build {
    js: false,
    release: false,
    executable: false,
};

const JS: Build = Build { js: true, ..NATIVE };

/// The packages `shop` and `tools`, proved, with a build cache.
struct Shop {
    dir: FreshDir,
    cache: FreshDir,
    /// The files as they were proved.
    files: BTreeMap<PathBuf, String>,
    host: Option<JsHost>,
    build: Build,
}

impl Shop {
    /// The packages, proved by a solver that proves everything, with
    /// `changes` made before that. `None` on a machine that cannot run
    /// `build`.
    fn new(build: Build, changes: &[Change]) -> Option<Self> {
        let host = match JsHost::from_env().unwrap() {
            Ok(host) => Some(host),
            Err(why) => {
                assert!(std::env::var_os("CI").is_none(), "{why}");
                if build.js {
                    eprintln!("skipped: {why}");
                    return None;
                }
                None
            }
        };
        let mut shop = Self {
            dir: FreshDir::create("stale-proofs").unwrap(),
            cache: FreshDir::create("stale-proofs-cache").unwrap(),
            files: BTreeMap::new(),
            host,
            build,
        };
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/stale_proofs");
        for package in ["shop", "tools"] {
            shop.copy(&from, &format!("{package}/cheby.toml"));
            for entry in std::fs::read_dir(from.join(package).join("src")).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                shop.copy(&from, &format!("{package}/src/{name}"));
            }
        }
        shop.make(changes);
        let z3 = shop.dir.path().join("z3");
        let version = include_str!("../src/verify/solver.rs")
            .lines()
            .find_map(|line| line.strip_prefix("pub(crate) const Z3_VERSION: &str = \""))
            .and_then(|rest| rest.strip_suffix("\";"))
            .unwrap();
        let script = format!(
            "#!/bin/sh\ninput=$(cat)\ncase \"$input\" in\n  *:version*) printf '(:version \
             \"%s\")\\nunsat\\n' '{version}' ;;\n  *'can hold'*) echo sat ;;\n  *) echo unsat ;;\nesac\n"
        );
        process::shell_script(&z3, &script).unwrap();
        for package in ["tools", "shop"] {
            let out = shop.cheby(package, &["verify"]);
            assert_eq!(out.status, Some(0), "{package}: {}", out.stderr);
        }
        for path in [
            MANIFEST,
            PRICES,
            RATES,
            LIMITS,
            MAIN,
            TERMS,
            GRADES,
            ONLY,
            RANKS,
            LABELS,
            CRATES,
            BUNDLES,
            PROOFS,
            TOOLS,
            TOOLS_PROOFS,
            "tools/cheby.toml",
        ] {
            let path = shop.dir.path().join(path);
            let text = std::fs::read_to_string(&path).unwrap();
            shop.files.insert(path, text);
        }
        Some(shop)
    }

    fn copy(&self, from: &Path, path: &str) {
        let to = self.dir.path().join(path);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, std::fs::read_to_string(from.join(path)).unwrap()).unwrap();
    }

    fn cheby(&self, package: &str, args: &[&str]) -> RunOutput {
        let mut cmd = Command::new(CHEBY);
        process::clear_inherited(&mut cmd);
        cmd.arg("--color=never")
            .args(args)
            .current_dir(self.dir.path().join(package))
            .env(CACHE_ENV, self.cache.path())
            .env("CHEBY_Z3", self.dir.path().join(SOLVER));
        process::run(cmd, None, TIMEOUT).unwrap()
    }

    fn make(&self, changes: &[Change]) {
        for change in changes {
            let (Edit(name, ..) | Text(name, _) | Remove(name)) = *change;
            let path = self.dir.path().join(name);
            let before = std::fs::read_to_string(&path).unwrap();
            let after = match *change {
                Edit(_, from, to) => {
                    assert!(before.contains(from), "{name} has no {from:?}\n{before}");
                    before.replacen(from, to, 1)
                }
                Text(_, edit) => edit(&before),
                Remove(_) => {
                    std::fs::remove_file(path).unwrap();
                    continue;
                }
            };
            assert_ne!(before, after, "{name} does not change");
            std::fs::write(path, after).unwrap();
        }
    }

    /// Puts every file back as it was proved.
    fn undo(&self) {
        for (path, text) in &self.files {
            std::fs::write(path, text).unwrap();
        }
    }

    /// Runs the program with the argument `calls`.
    fn run(&self, calls: &str) -> RunOutput {
        let Build {
            js,
            release,
            executable,
        } = self.build;
        let mut args = vec![if executable { "build" } else { "run" }];
        if js {
            args.extend(["--target", "js"]);
        }
        if release {
            args.push("--release");
        }
        let host = self.host.map(JsHost::name);
        if !executable {
            if let (true, Some(host)) = (js, host) {
                args.extend(["--host", host]);
            }
            args.extend(["--", calls]);
            return self.cheby("shop", &args);
        }
        let to = self.dir.path().join(if js { "out" } else { "out.exe" });
        let to = to.display().to_string();
        args.extend(["-o", &to]);
        let out = self.cheby("shop", &args);
        if out.status != Some(0) {
            return out;
        }
        let mut cmd = match host {
            Some(host) if js => {
                let mut cmd = Command::new(host);
                cmd.arg(Path::new(&to).join("main.mjs"));
                cmd
            }
            _ => Command::new(&to),
        };
        cmd.arg(calls);
        process::run(cmd, None, TIMEOUT).unwrap()
    }

    /// Whether the program runs the check that is false of 0.
    fn checks(&self, what: &str, calls: &str) -> bool {
        let out = self.run(calls);
        let shown = format!("{what}: {}\n{}", out.stdout, out.stderr);
        if out.status == Some(0) {
            assert_eq!(out.stdout, "0\n", "{shown}");
            return false;
        }
        assert!(out.stderr.contains("panicked at "), "{shown}");
        assert!(out.stderr.contains(" failed: "), "{shown}");
        true
    }
}

/// Runs the rows of `rows` in `build`.
fn table(build: Build, before: &[Change], rows: &[Row]) {
    let Some(shop) = Shop::new(build, before) else {
        return;
    };
    let mut wrong = Vec::new();
    let mut proved: BTreeMap<&str, bool> = BTreeMap::new();
    for row in rows {
        if build.executable && !LINKED.contains(&row.what) {
            continue;
        }
        // The closure of `served` is called through the wrapper of its field,
        // which checks the argument as long as it is there.
        let left_out = !*proved
            .entry(row.calls)
            .or_insert_with(|| shop.checks("proved", row.calls));
        if !left_out && row.calls != "served" {
            wrong.push(format!("the proof of `{}` leaves nothing out", row.calls));
        }
        shop.make(row.changes);
        let back = matches!(row.after, Back | BackOnly);
        if shop.checks(row.what, row.calls) != back {
            wrong.push(if back {
                format!("{}: the check of `{}` is not back", row.what, row.calls)
            } else {
                format!("{}: the line of `{}` does not hold", row.what, row.calls)
            });
        }
        // The answer is the same in every build.
        if !build.js && !build.release {
            let out = shop.cheby("shop", &["verify", "--check"]);
            let changed = !matches!(row.after, Holds | BackOnly);
            let said = ["does not hold what `cheby verify` proves", "`[verify]`"]
                .iter()
                .any(|text| out.stderr.contains(text));
            if (out.status == Some(1)) != changed || said != changed {
                wrong.push(format!(
                    "{}: `cheby verify --check` gives {:?}\n{}",
                    row.what, out.status, out.stderr
                ));
            }
        }
        shop.undo();
        if left_out && shop.checks(row.what, row.calls) {
            wrong.push(format!("{}: undone, the check is still there", row.what));
        }
    }
    assert!(wrong.is_empty(), "{build:?}:\n{}", wrong.join("\n"));
}

/// At the strict level a line is of one target, too.
const STRICT: &[Row] = &[
    row(
        "the target",
        "own",
        Back,
        &[Edit(MANIFEST, "target = \"native\"", "target = \"js\"")],
    ),
    row(
        "the level",
        "own",
        Back,
        &[Edit(
            MANIFEST,
            "level = \"strict\"\ntarget = \"native\"\n",
            "",
        )],
    ),
];

/// Linking takes longer than `cheby run`, so executables run these rows only.
const LINKED: &[&str] = &[
    "the body",
    "a callee's `ensures`",
    "a constant that the constant names",
    "the body of a pair's function",
    "the pair's line goes",
    "a dependency's proof file goes",
    "the hash is another line's",
];

macro_rules! builds {
    ($($(#[$attr:meta])* $name:ident: $build:expr;)*) => {
        $(
            // @decisions: D-2538, D-2558, D-2669, D-2670, D-2881, D-2883, D-2966, D-2967
            // @decisions: D-2990, D-2991, D-2993, D-2999, D-3076
            #[test]
            $(#[$attr])*
            fn $name() {
                table($build, &[], ROWS);
            }
        )*
    };
}

builds! {
    a_change_brings_the_check_back_native: NATIVE;
    a_change_brings_the_check_back_native_release: Build { release: true, ..NATIVE };
    a_change_brings_the_check_back_js: JS;
    a_change_brings_the_check_back_js_release: Build { release: true, ..JS };
    #[cfg_attr(windows, ignore = "executables on Windows are M6 (D-935)")]
    a_change_brings_the_check_back_executable:
        Build { release: true, executable: true, ..NATIVE };
    a_change_brings_the_check_back_js_program:
        Build { release: true, executable: true, ..JS };
}

/// The checks of a function's `requires` clauses where no call names it, which
/// have no line although the solver proves everything: the argument of the
/// program, and the clause that fails (D-2950 to D-2958).
const STAY: &[(&str, &str)] = &[
    // The function is a value.
    ("valued", "half"),
    // A function of std gets it.
    ("passed", "half"),
    // A string interpolates a value of its type.
    ("shown", "show"),
    // An interface calls it.
    ("weighed", "weight"),
];

// @decisions: D-2950, D-2952, D-2953, D-2956, D-2958, D-2967
#[test]
fn no_line_leaves_out_a_check_that_no_call_by_name_makes() {
    for (js, release) in [(false, false), (false, true), (true, false), (true, true)] {
        let build = Build {
            js,
            release,
            executable: false,
        };
        let Some(shop) = Shop::new(build, &[]) else {
            continue;
        };
        let proofs = std::fs::read_to_string(shop.dir.path().join(PROOFS)).unwrap();
        for (calls, clause) in STAY {
            assert!(!proofs.contains(&format!("::{calls} ")), "{proofs}");
            let out = shop.run(calls);
            let failed = format!("precondition failed: {clause}");
            assert!(
                out.status != Some(0) && out.stderr.contains(&failed),
                "{build:?}, {calls}: {}\n{}",
                out.stdout,
                out.stderr
            );
        }
    }
}

/// The line of a pair rests on the functions that the type's own function calls
/// through packages: those of the types inside a list and a tuple.
// @decisions: D-3046
#[test]
fn a_pair_rests_on_the_types_inside() {
    let line = |changes: &[Change], pair: &str| {
        let shop = Shop::new(NATIVE, changes).unwrap();
        hash(
            &std::fs::read_to_string(shop.dir.path().join(PROOFS)).unwrap(),
            pair,
        )
    };
    let other = [Edit(LABELS, "a.number == 0 &&", "a.number + 0 == 0 &&")];
    for pair in ["Label meets ", "Crate meets ", "Bundle meets "] {
        assert_eq!(line(&[], pair), line(&[], pair));
        assert_ne!(line(&[], pair), line(&other, pair), "{pair}");
    }
    assert_eq!(line(&[], "Grade meets "), line(&other, "Grade meets "));
}

/// An answer that one solver gave is not another's: a line rests on what the
/// solver of the run says, or on an earlier answer of the same one, and
/// `--check` reads none (D-2669, D-2967).
// @decisions: D-2558, D-2669, D-2967
#[test]
fn an_answer_is_of_one_solver() {
    let shop = Shop::new(NATIVE, &[]).unwrap();
    let z3 = shop.dir.path().join("z3");
    let believes = std::fs::read_to_string(&z3).unwrap();
    let doubts = believes.replace("echo unsat", "echo unknown");
    assert_ne!(believes, doubts);
    let proofs = std::fs::read_to_string(shop.dir.path().join(PROOFS)).unwrap();
    process::shell_script(&z3, &doubts).unwrap();
    for args in [&["verify", "--check"][..], &["verify"]] {
        let out = shop.cheby("shop", args);
        assert_eq!(out.status, Some(1), "{}", out.stderr);
        assert!(out.stderr.contains("not proved"), "{}", out.stderr);
    }
    assert!(!shop.dir.path().join(PROOFS).exists());
    assert!(shop.checks("another solver", "own"));

    // The first solver writes the file again: a line's hash does not say which
    // solver answered (D-2558).
    process::shell_script(&z3, &believes).unwrap();
    let out = shop.cheby("shop", &["verify"]);
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let again = std::fs::read_to_string(shop.dir.path().join(PROOFS)).unwrap();
    assert_eq!(again, proofs);
}

/// The strict level's lines are of one level and target.
// @decisions: D-2558, D-2883, D-2967
#[test]
fn a_strict_line_is_of_its_level_and_target() {
    let strict = [Edit(
        MANIFEST,
        "[verify]\n",
        "[verify]\nlevel = \"strict\"\ntarget = \"native\"\n",
    )];
    table(NATIVE, &strict, STRICT);
    // They leave nothing out of a build for the other target.
    if let Some(shop) = Shop::new(JS, &strict) {
        assert!(shop.checks("another target", "own"));
    }
}
