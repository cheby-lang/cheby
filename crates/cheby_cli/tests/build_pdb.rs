//! The PDB of an executable for Windows (D-2480, D-3211): `cheby build` of a
//! probe package writes it beside the executable, no path of the build is in
//! either, two builds from two paths write the same bytes, and `cdb` stops at
//! a line of the source, shows the stack with its lines, and prints variables.
//!
//! What a PDB holds record by record is tested on every host, by
//! `pdb_tests.rs` of `cheby_link`. Every test links against the runtime
//! archive next to `cheby` (`cargo build -p cheby_rt_exe` first, D-929).

#![cfg(windows)]
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::{debugger, process};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(120);

/// The probe: `main` calls `scaled` at line 6. In `scaled` both parameters are
/// live at line 12 and both locals at line 14, where the parameters have had
/// their last use.
const PROBE: &str = "//! A probe for debug info.

import std::io

fn main() {
  let total = scaled(21, 1.5)
  io::println(\"{total}\")
}

/// Returns `count` times `factor`, as text.
fn scaled(count: Int, factor: Float) -> String {
  let doubled = twice(count)
  let product = factor * 4.0
  io::println(\"{doubled} {product}\")
  \"{doubled}:{product}\"
}

/// Returns `n` doubled.
fn twice(n: Int) -> Int {
  n * 2
}
";

/// The probe's package in the new directory `root`.
fn probe(root: &Path) {
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("cheby.toml"),
        "name = \"probe\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(root.join("src/main.cheby"), PROBE).unwrap();
}

/// `cheby build <flags> -o <exe>` in the package `root` with a fresh cache.
fn build(root: &Path, exe: &Path, flags: &[&str]) {
    let cache = HarnessCache::create_with("cli-build-pdb", None).unwrap();
    let mut cmd = Command::new(CHEBY);
    cmd.arg("build")
        .args(flags)
        .args(["-o", exe.to_str().unwrap()])
        .current_dir(root)
        .env("NO_COLOR", "1");
    cache.apply(&mut cmd);
    let out = process::run(cmd, None, TIMEOUT).unwrap();
    assert_eq!(out.status, Some(0), "{}", out.stderr);
}

/// Whether `bytes` hold `text`, in either case of the letters.
fn holds(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|window| window.eq_ignore_ascii_case(text.as_bytes()))
}

/// Two builds from two paths write the same executable and the same PDB, in
/// debug and in release and with full debug info. The PDB names the source
/// and the functions, and no directory of the build, of the temporary files
/// or of `lld`.
// @decisions: D-3211, D-3213
#[test]
fn build_pdb_has_no_path_of_the_build() {
    let tmp = FreshDir::create("cheby-build-pdb").unwrap();
    let roots = [tmp.path().join("a/probe"), tmp.path().join("b/c/probe")];
    for root in &roots {
        probe(root);
    }
    let profiles: [&[&str]; 4] = [
        &[],
        &["--debug-info"],
        &["--release"],
        &["--release", "--debug-info"],
    ];
    for (number, flags) in profiles.into_iter().enumerate() {
        let dirs = ["x", "y/z"].map(|dir| tmp.path().join(format!("{number}/{dir}")));
        let mut built = Vec::new();
        for (root, dir) in roots.iter().zip(dirs) {
            build(root, &dir.join("probe.exe"), flags);
            let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
            built.push((read("probe.exe"), read("probe.pdb")));
        }
        assert!(
            built.windows(2).all(|pair| pair[0] == pair[1]),
            "two builds differ with {flags:?}"
        );
        let (_, pdb) = built.first().unwrap();
        for text in ["src\\main.cheby", "cb$fn$probe$main"] {
            assert!(holds(pdb, text), "no `{text}` with {flags:?}");
        }
        let home = std::env::var("USERPROFILE").unwrap();
        for path in [
            tmp.path().to_str().unwrap(),
            std::env::temp_dir().to_str().unwrap(),
            env!("CARGO_MANIFEST_DIR"),
            home.as_str(),
            "cheby-objects-",
            ".cheby-link-",
        ] {
            assert!(!holds(pdb, path), "the PDB names `{path}` with {flags:?}");
        }
    }
}

/// Runs `commands` in `cdb` on `exe` and gives what it printed. The program
/// has one worker, so the fiber of `main` stays on one thread.
fn run_cdb(cdb: &Path, exe: &Path, commands: &[&str]) -> String {
    let mut cmd = debugger::cdb_command(cdb, exe, commands).unwrap();
    cmd.env("CHEBY_THREADS", "1");
    let out = process::run(cmd, None, debugger::TIMEOUT).unwrap();
    format!("{}\n{}", out.stdout, out.stderr)
}

/// D4's done-when: at line 14 of `scaled`, `cdb` shows `scaled` and its
/// caller `main`, each with its line, and the runtime that started the fiber
/// below them, which it finds through the unwind data of generated code
/// (D-3210).
// @decisions: D-2480, D-3210, D-3211, D-3260
#[test]
fn build_pdb_cdb_shows_the_stack() {
    let Some(cdb) = debugger::cdb() else {
        return;
    };
    let tmp = FreshDir::create("cheby-build-pdb").unwrap();
    let root = tmp.path().join("probe");
    probe(&root);
    let exe = tmp.path().join("out/probe.exe");
    build(&root, &exe, &[]);
    let text = run_cdb(&cdb, &exe, &["bp `probe!main.cheby:14`", "g", "kn", "q"]);
    let frame = |name: &str, line: u32| {
        text.lines().position(|shown| {
            shown.contains(&format!("probe!cb$fn$probe${name}"))
                && shown.contains(&format!("main.cheby @ {line}]"))
        })
    };
    let (Some(scaled), Some(main)) = (frame("scaled", 14), frame("main", 6)) else {
        panic!("a frame is missing:\n{text}");
    };
    assert_eq!(main, scaled.wrapping_add(1), "{text}");
    let below = text.lines().nth(main.wrapping_add(1)).unwrap();
    assert!(below.contains("probe!"), "{text}");
}

/// D5's done-when: with `--debug-info`, `cdb` evaluates the parameters of
/// `scaled` at line 12 and its locals at line 14. A debugger finds a value from
/// its `let` to its last use (§13.12.5), so at the other line it says that the
/// value is unavailable and prints none.
// @decisions: D-2480, D-2646, D-3215
#[test]
fn build_pdb_cdb_prints_locals() {
    let Some(cdb) = debugger::cdb() else {
        return;
    };
    let tmp = FreshDir::create("cheby-build-pdb").unwrap();
    let root = tmp.path().join("probe");
    probe(&root);
    let exe = tmp.path().join("out/probe.exe");
    build(&root, &exe, &["--debug-info"]);
    let commands = [
        "bp `probe!main.cheby:12`",
        "g",
        "dv /t /v",
        "?? count",
        "?? factor",
        "bc *",
        "bp `probe!main.cheby:14`",
        "g",
        ".echo second stop",
        "dv /t /v",
        "?? doubled",
        "?? product",
        "q",
    ];
    let text = run_cdb(&cdb, &exe, &commands);
    let (first, second) = text.rsplit_once("second stop").unwrap();
    // An integer is shown with the mark of a decimal number.
    for (stop, wants) in [
        (
            first,
            [
                "int64 count = 0n21",
                "double factor = 1.5",
                "int64 doubled = <value unavailable>",
                "double product = <value unavailable>",
                "int64 0n21",
                "double 1.5",
            ],
        ),
        (
            second,
            [
                "int64 count = <value unavailable>",
                "double factor = <value unavailable>",
                "int64 doubled = 0n42",
                "double product = 6",
                "int64 0n42",
                "double 6",
            ],
        ),
    ] {
        for want in wants {
            assert!(
                stop.lines().any(|line| line.trim_end().ends_with(want)),
                "no `{want}`:\n{text}"
            );
        }
    }
}

/// Values for the natvis file, each in a local that is live at the line of
/// [`STOP`]. Every count and number is 10 or more, so that base 16 shows.
const VALUES: &str = r#"//! Values for the formatters.

import std::bytes
import std::io
import std::list
import std::map
import std::set

type Shape {
  Circle { center: (Int, Int), radius: Float, sides: Int, shade: U8 },
}

fn main() {
  let text = "plain"
  let items = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, -120]
  let record = Circle { center: (10, -12), radius: 0.5, sides: 14, shade: 65 }
  let data = bytes::from_string("0123456789:;")
  let same = map::from_list(list::zip(items, items))
  let evens = set::from_list([10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 32])
  io::println("stop here")
  io::println("{text:?} {items:?} {record:?} {data:?} {same:?} {evens:?}")
}
"#;

/// The line of [`VALUES`] at which every value is live.
const STOP: &str = "  io::println(\"stop here\")";

/// D6's done-when on Windows: `cdb` takes the natvis file from the PDB and
/// shows a string, and the size or the name of a list and a record with what
/// they hold, one level below the value (D-3219). Its integers are decimal
/// (D-3262).
// @decisions: D-2481, D-3217, D-3219, D-3220, D-3262
#[test]
fn build_pdb_cdb_shows_values() {
    let Some(cdb) = debugger::cdb() else {
        return;
    };
    let tmp = FreshDir::create("cheby-build-pdb").unwrap();
    let root = tmp.path().join("probe");
    probe(&root);
    std::fs::write(root.join("src/main.cheby"), VALUES).unwrap();
    let exe = tmp.path().join("out/probe.exe");
    build(&root, &exe, &["--debug-info"]);
    let (line, _) = (1..)
        .zip(VALUES.lines())
        .find(|(_, line)| *line == STOP)
        .unwrap();
    let stop = format!("bp `probe!main.cheby:{line}`");
    let commands = [
        stop.as_str(),
        "g",
        "dx text",
        "dx -r2 items",
        "dx -r2 record",
        "dx -r2 data",
        "dx same",
        "dx evens",
        "q",
    ];
    let text = run_cdb(&cdb, &exe, &commands);
    // `dx` prints a child as `name : value [Type: type]`, and the value of a
    // variable as that of its base.
    for (name, value) in [
        ("cheby_value", "\"plain\" ["),
        ("cheby_value", "list of 12 ["),
        ("[0]", "10 ["),
        ("[11]", "-120 ["),
        ("cheby_value", "Circle ["),
        ("center", "(10, -12) ["),
        ("radius", "0.5"),
        ("sides", "14 ["),
        ("shade", "65 ["),
        ("cheby_value", "12 bytes ["),
        ("[11]", "59 ["),
        ("cheby_value", "map of 12 ["),
        ("cheby_value", "set of 12 ["),
    ] {
        assert!(
            debugger::dx_shows(&text, name, value),
            "no `{name} : {value}`:\n{text}"
        );
    }
}
