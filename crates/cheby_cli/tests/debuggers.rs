//! Exit criterion 9 of M6 (D-2481): on each operating system a debugger steps
//! through an example by line and prints a string, a list and a record. GDB
//! and LLDB do it on Linux, LLDB on macOS and `cdb` on Windows.
//!
//! The example is 012, unchanged, built with `--debug-info`. The debugger
//! stops in `print_scene`, prints `title`, steps to the next line, prints
//! `items` and steps again. Then it stops in `sink` and prints `item`, a
//! variant with fields, and the program runs to its end.
//!
//! `build_dwarf.rs` and `build_pdb.rs` have the tests of single parts: stacks,
//! numbers and a value of every kind. Every test links against the runtime
//! archive next to `cheby` (`cargo build -p cheby_rt_exe` first, D-929).

#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::{debugger, process, repo_root};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(120);

/// The first line of `print_scene`, where the first stop is.
const FIRST: &str = "  io::println(\"{title}:\")";
/// The line of `sink` where the second stop is.
const SECOND: &str = "  step(item)";

/// `items` at the first stop, and `item` at the second, as debug printing
/// writes them.
#[cfg(unix)]
const ITEMS: &str = "[Circle { label: \"sun\", origin: Point { x: 8.0, y: 2.0 }, radius: 1.5 }, \
                     Rect { label: \"house\", origin: Point { x: 1.0, y: 4.0 }, width: 4.0, \
                     height: 3.0 }, Dot { label: \"bird\", origin: Point { x: 6.0, y: 1.0 } }]";
#[cfg(unix)]
const ITEM: &str = "Circle { label: \"sun\", origin: Point { x: 10.0, y: 2.0 }, radius: 2.25 }";

/// Example 012 as an executable with full debug info.
struct Built {
    /// Holds the executable.
    dir: FreshDir,
    exe: PathBuf,
    /// The lines of [`FIRST`] and [`SECOND`], counted from 1.
    first: usize,
    second: usize,
}

fn build() -> Built {
    let root = repo_root().join("docs/examples/012_shapes");
    let source = std::fs::read_to_string(root.join("src/main.cheby")).unwrap();
    let line = |text: &str| {
        let mut found = (1..)
            .zip(source.lines())
            .filter(|(_, line)| *line == text)
            .map(|(number, _)| number);
        let number = found.next().unwrap();
        assert_eq!(found.next(), None, "two lines are `{text}`");
        number
    };
    let (first, second) = (line(FIRST), line(SECOND));
    let dir = FreshDir::create("cheby-debuggers").unwrap();
    let exe = dir
        .path()
        .join(format!("shapes{}", std::env::consts::EXE_SUFFIX));
    let cache = HarnessCache::create_with("cli-debuggers", None).unwrap();
    let mut cmd = Command::new(CHEBY);
    cmd.args(["build", "--debug-info", "-o"])
        .arg(&exe)
        .current_dir(&root)
        .env("NO_COLOR", "1");
    cache.apply(&mut cmd);
    let out = process::run(cmd, None, TIMEOUT).unwrap();
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    Built {
        dir,
        exe,
        first,
        second,
    }
}

/// Runs the debugger `cmd` beside the executable, with one worker, so that
/// the fiber of `main` stays on one thread, and gives what it printed.
fn run(mut cmd: Command, dir: &Path) -> String {
    cmd.current_dir(dir).env("CHEBY_THREADS", "1");
    let out = process::run(cmd, None, debugger::TIMEOUT).unwrap();
    let text = format!("{}\n{}", out.stdout, out.stderr);
    assert!(!out.timed_out, "{text}");
    text
}

/// The three lines on which the first stop and the two steps after it are,
/// and the line of the second stop.
fn stops(built: &Built) -> [usize; 4] {
    let [one, two] = [1, 2].map(|steps| built.first.checked_add(steps).unwrap());
    [built.first, one, two, built.second]
}

/// The line numbers after `mark` in the lines of `text` that have it.
fn places(text: &str, mark: &str) -> Vec<usize> {
    text.lines()
        .filter_map(|line| line.rsplit_once(mark))
        .map(|(_, rest)| {
            let digits = rest.find(|c: char| !c.is_ascii_digit());
            rest.get(..digits.unwrap_or(rest.len()))
                .and_then(|number| number.parse().ok())
                .unwrap_or(0)
        })
        .collect()
}

/// GDB takes the formatters from the executable (D-3220).
// @decisions: D-2481, D-3218, D-3220, D-3223, D-3224
#[test]
#[cfg(target_os = "linux")]
fn debuggers_gdb_steps_through_an_example() {
    let Some(gdb) = debugger::gdb() else {
        return;
    };
    let built = build();
    let place = "python print('at line', gdb.selected_frame().find_sal().line)";
    let (first, second) = (
        format!("tbreak main.cheby:{}", built.first),
        format!("tbreak main.cheby:{}", built.second),
    );
    let commands = [
        first.as_str(),
        "run",
        place,
        "print title",
        "next",
        place,
        "print items",
        "next",
        place,
        &second,
        "continue",
        place,
        "print item",
        "continue",
    ];
    let mut cmd = Command::new(gdb);
    cmd.args(["-batch", "-nx", "-iex"])
        .arg(format!(
            "add-auto-load-safe-path {}",
            built.dir.path().display()
        ))
        .args(commands.iter().flat_map(|command| ["-ex", *command]))
        .arg(&built.exe);
    let text = run(cmd, built.dir.path());
    assert_eq!(places(&text, "at line "), stops(&built), "{text}");
    for want in [
        "$1 = \"Morning\"",
        &format!("$2 = {ITEMS}"),
        &format!("$3 = {ITEM}"),
        "exited normally",
    ] {
        assert!(text.contains(want), "no `{want}`: {text}");
    }
}

/// LLDB takes the formatters from the `.dSYM` on macOS, and on Linux from
/// `cheby debugger-script` (D-3220, D-3221).
// @decisions: D-2481, D-3218, D-3220, D-3221, D-3223, D-3224
#[test]
#[cfg(unix)]
fn debuggers_lldb_steps_through_an_example() {
    let Some(lldb) = debugger::lldb() else {
        return;
    };
    let built = build();
    let load = if cfg!(target_os = "macos") {
        "settings set target.load-script-from-symbol-file true".to_owned()
    } else {
        let mut cmd = Command::new(CHEBY);
        cmd.args(["debugger-script", "lldb"]);
        let script = process::run(cmd, None, TIMEOUT).unwrap().stdout;
        let file = built.dir.path().join("cheby_debug.py");
        std::fs::write(&file, script).unwrap();
        format!("command script import {}", file.display())
    };
    let stop = |line| format!("breakpoint set --one-shot true --file main.cheby --line {line}");
    let (first, second) = (stop(built.first), stop(built.second));
    let commands = [
        first.as_str(),
        "run",
        "frame info",
        "frame variable title",
        "thread step-over",
        "frame info",
        "frame variable items",
        "thread step-over",
        "frame info",
        &second,
        "continue",
        "frame info",
        "frame variable item",
        "continue",
    ];
    let mut cmd = Command::new(lldb);
    cmd.args(["--no-lldbinit", "--batch", "-O", &load])
        .args(commands.iter().flat_map(|command| ["-o", *command]))
        .arg(&built.exe);
    let text = run(cmd, built.dir.path());
    // `frame info` prints `frame #0: 0x… at main.cheby:89:3` at the start of
    // a line, and a stop's own report has spaces before it.
    let frames: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("frame #0: "))
        .collect();
    assert_eq!(
        places(&frames.join("\n"), " at main.cheby:"),
        stops(&built),
        "{text}"
    );
    for want in [
        "title = \"Morning\"",
        &format!("items = {ITEMS}"),
        &format!("item = {ITEM}"),
        "exited with status = 0",
    ] {
        assert!(text.contains(want), "no `{want}`: {text}");
    }
}

/// `cdb` takes the natvis file from the PDB, which shows a list and a record
/// with what they hold (D-3219). `dx` has the value of a variable one level
/// down, and what the value holds two.
// @decisions: D-2481, D-3219, D-3220, D-3223, D-3224
#[test]
#[cfg(windows)]
fn debuggers_cdb_steps_through_an_example() {
    let Some(cdb) = debugger::cdb() else {
        return;
    };
    let built = build();
    // `l+t` makes `p` step by lines of the source, and `kn 1` shows the
    // innermost frame with its line. The marks part the commands' output.
    let commands = [
        "l+t".to_owned(),
        format!("bp `shapes!main.cheby:{}`", built.first),
        "g".to_owned(),
        "kn 1".to_owned(),
        "dx title".to_owned(),
        "p".to_owned(),
        "kn 1".to_owned(),
        "dx -r2 items".to_owned(),
        "p".to_owned(),
        "kn 1".to_owned(),
        "bc *".to_owned(),
        format!("bp `shapes!main.cheby:{}`", built.second),
        "g".to_owned(),
        "kn 1".to_owned(),
        ".echo record".to_owned(),
        "dx -r2 item".to_owned(),
        "g".to_owned(),
        "q".to_owned(),
    ];
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let cmd = debugger::cdb_command(&cdb, &built.exe, &commands).unwrap();
    let text = run(cmd, built.dir.path());
    let frames: Vec<&str> = text
        .lines()
        .filter(|line| line.trim_start().starts_with("00 "))
        .collect();
    assert_eq!(
        places(&frames.join("\n"), "main.cheby @ "),
        stops(&built),
        "{text}"
    );
    let (before, record) = text.rsplit_once("record").unwrap();
    for (part, name, value) in [
        (before, "cheby_value", "\"Morning\" ["),
        (before, "cheby_value", "list of 3 ["),
        (before, "[0]", "Circle ["),
        (before, "[1]", "Rect ["),
        (before, "[2]", "Dot ["),
        (record, "cheby_value", "Circle ["),
        (record, "label", "\"sun\" ["),
        (record, "origin", "Point ["),
        (record, "radius", "2.25"),
    ] {
        assert!(
            debugger::dx_shows(part, name, value),
            "no `{name} : {value}`:\n{text}"
        );
    }
}
