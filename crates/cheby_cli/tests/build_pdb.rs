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

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::process;

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(120);
/// The first run of `cdb` reads the system's libraries.
const CDB_TIMEOUT: Duration = Duration::from_secs(300);

/// The probe: `main` calls `scaled` at line 6, and `scaled` has its
/// parameters and locals live at line 14.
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

/// The `cdb` of the Debugging Tools for Windows, which come with the Windows
/// SDK. A machine without it skips what needs it, and says so. CI's machines
/// must have it, so its absence there is a failure.
fn cdb() -> Option<PathBuf> {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let kits = ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| {
            Path::new(&dir)
                .join("Windows Kits\\10\\Debuggers")
                .join(arch)
        });
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = kits.chain(std::env::split_paths(&path)).collect();
    let cdb = dirs
        .iter()
        .map(|dir| dir.join("cdb.exe"))
        .find(|cdb| cdb.is_file());
    if cdb.is_none() {
        let missing = format!(
            "no cdb.exe on this machine: the Debugging Tools for Windows ({arch}) are neither in \
             `Windows Kits\\10\\Debuggers\\{arch}` nor on PATH"
        );
        assert!(std::env::var_os("CI").is_none(), "{missing}");
        eprintln!("skipped: {missing}");
    }
    cdb
}

/// Runs `commands` in `cdb` on `exe` and gives what it printed. The program
/// has one worker, so the fiber of `main` stays on one thread. `cdb` looks
/// for symbols beside the executable alone, never on a server.
fn run_cdb(cdb: &Path, exe: &Path, commands: &[&str]) -> String {
    let dir = exe.parent().unwrap();
    let mut cmd = Command::new(cdb);
    cmd.args(["-lines", "-y"])
        .arg(dir)
        .args(["-c", &commands.join("; ")])
        .arg(exe)
        .current_dir(dir)
        .env("CHEBY_THREADS", "1")
        .env_remove("_NT_SYMBOL_PATH")
        .env_remove("_NT_ALT_SYMBOL_PATH");
    let out = process::run(cmd, None, CDB_TIMEOUT).unwrap();
    format!("{}\n{}", out.stdout, out.stderr)
}

/// D4's done-when: at line 14 of `scaled`, `cdb` shows `scaled` and its
/// caller `main`, each with its line, and the runtime that started the fiber
/// below them, which it finds through the unwind data of generated code
/// (D-3210).
// @decisions: D-2480, D-3210, D-3211
#[test]
fn build_pdb_cdb_shows_the_stack() {
    let Some(cdb) = cdb() else {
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

/// D5's done-when: with `--debug-info`, at line 14 of `scaled`, `cdb`
/// evaluates its parameters and its locals.
// @decisions: D-2480, D-3215
#[test]
fn build_pdb_cdb_prints_locals() {
    let Some(cdb) = cdb() else {
        return;
    };
    let tmp = FreshDir::create("cheby-build-pdb").unwrap();
    let root = tmp.path().join("probe");
    probe(&root);
    let exe = tmp.path().join("out/probe.exe");
    build(&root, &exe, &["--debug-info"]);
    let commands = [
        "bp `probe!main.cheby:14`",
        "g",
        "dv /t /v",
        "?? count",
        "?? doubled",
        "?? factor",
        "?? product",
        "q",
    ];
    let text = run_cdb(&cdb, &exe, &commands);
    // An integer is shown with the mark of a decimal number.
    for want in ["int64 0n21", "int64 0n42", "double 1.5", "double 6"] {
        assert!(
            text.lines().any(|line| line.trim_end().ends_with(want)),
            "no `{want}`:\n{text}"
        );
    }
}

/// Values for the natvis file, each in a local that is live at line 13.
const VALUES: &str = r#"//! Values for the formatters.

import std::io

type Shape {
  Circle { center: (Int, Int), radius: Float },
}

fn main() {
  let text = "plain"
  let items = [1, 2, 3]
  let record = Circle { center: (1, -2), radius: 0.5 }
  io::println("stop here")
  io::println("{text:?} {items:?} {record:?}")
}
"#;

/// D6's done-when on Windows: `cdb` takes the natvis file from the PDB and
/// shows a string, and the size or the name of a list and a record with what
/// they hold (D-3219).
// @decisions: D-2481, D-3217, D-3219, D-3220
#[test]
fn build_pdb_cdb_shows_values() {
    let Some(cdb) = cdb() else {
        return;
    };
    let tmp = FreshDir::create("cheby-build-pdb").unwrap();
    let root = tmp.path().join("probe");
    probe(&root);
    std::fs::write(root.join("src/main.cheby"), VALUES).unwrap();
    let exe = tmp.path().join("out/probe.exe");
    build(&root, &exe, &["--debug-info"]);
    let commands = [
        "bp `probe!main.cheby:13`",
        "g",
        "dx text",
        "dx -r1 items",
        "dx -r1 record",
        "q",
    ];
    let text = run_cdb(&cdb, &exe, &commands);
    for want in ["\"plain\"", "list of 3", "Circle", "radius", "(1, -2)"] {
        assert!(text.contains(want), "no `{want}`:\n{text}");
    }
}
