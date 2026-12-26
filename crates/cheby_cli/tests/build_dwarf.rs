//! Line tables in executables (D-938): on Linux, `cheby build` of a copy
//! of 001 gives an executable whose DWARF holds rows of `src/main.cheby`,
//! whose Cheby compile unit names no absolute path and has no
//! `DW_AT_comp_dir`, in which no path of the package, its copies, the cache
//! or a temporary directory appears anywhere (every compile unit's
//! `DW_AT_name` and `DW_AT_comp_dir` and every line-table header's
//! directories and files, Rust's and C's included, D-934), and that is
//! identical when built from two paths under one basename. On macOS the
//! executable holds no DWARF and no debug map, and the `.dSYM` beside it
//! has that of the Cheby modules alone (D-2482, D-2924), under the same
//! rules, and `lldb` steps through 001 by line with it (D-2926).
//!
//! Full debug info (D-2644): on Linux, `cheby build --debug-info` of a
//! probe package gives a debug executable whose DWARF holds its `Int` and
//! `Float` parameters and locals with their types and locations (D-2646),
//! and a release executable whose DWARF holds the call the inliner
//! replaced (D-2647). `llvm-dwarfdump --verify` passes on both, and gdb
//! and lldb print the probe's variables, when the machine has them
//! (D-2650). On macOS the same entries are in the `.dSYM`s, and `lldb`
//! prints the variables and steps from line to line (D-2926).
//!
//! Every test links against the runtime archive next to `cheby`
//! (`cargo build -p cheby_rt_exe` first, D-929); every `cheby` gets a
//! fresh `CHEBY_CACHE` (D-1128) and writes with `-o` into a temporary
//! directory. An executable for Windows has a PDB instead (D-2480), which
//! `build_pdb.rs` tests.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::unwrap_used,
    reason = "test helpers: a failed setup step fails the test"
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use cheby_test_support::cache::{FreshDir, HarnessCache};
use cheby_test_support::debugger;
use cheby_test_support::process::{self, RunOutput};

const CHEBY: &str = env!("CARGO_BIN_EXE_cheby");
const TIMEOUT: Duration = Duration::from_secs(120);

/// 001, as `docs/examples` has it.
fn example_001() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/001_hello_world")
}

/// Copies the directory `from` to `to`.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// `cheby build -o <exe>` in the package `root` with the fresh cache
/// `cache`.
fn build(root: &Path, exe: &Path, cache: &HarnessCache) -> RunOutput {
    build_with(root, exe, cache, &[], None)
}

/// `cheby build <flags> -o <exe>` in the package `root` with the fresh
/// cache `cache`, linking `archive` when there is one.
fn build_with(
    root: &Path,
    exe: &Path,
    cache: &HarnessCache,
    flags: &[&str],
    archive: Option<&Path>,
) -> RunOutput {
    let mut cmd = Command::new(CHEBY);
    cmd.arg("build")
        .args(flags)
        .args(["-o", exe.to_str().unwrap()])
        .current_dir(root)
        .env("NO_COLOR", "1");
    if let Some(archive) = archive {
        cmd.env("CHEBY_RT_ARCHIVE", archive);
    }
    cache.apply(&mut cmd);
    let out = process::run(cmd, None, TIMEOUT).unwrap();
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    out
}

/// What an executable's DWARF names, read with `gimli`.
#[derive(Debug, Default)]
struct Dwarf {
    /// Each compile unit: its `DW_AT_name`, its `DW_AT_comp_dir`, and its
    /// line table's directories and files, each a path as written.
    units: Vec<Unit>,
}

#[derive(Debug, Default)]
struct Unit {
    name: String,
    comp_dir: Option<String>,
    dirs: Vec<String>,
    files: Vec<String>,
    /// The rows of the line table: (file name, line).
    rows: Vec<(String, u64)>,
    /// The address of each of `rows`.
    addresses: Vec<u64>,
}

impl Unit {
    /// Whether this unit is a Cheby source's.
    fn is_cheby(&self) -> bool {
        Path::new(&self.name)
            .extension()
            .is_some_and(|extension| extension == "cheby")
    }
}

impl Dwarf {
    fn read(bytes: &[u8]) -> Self {
        use object::{Object as _, ObjectSection as _};
        let file = object::File::parse(bytes).unwrap();
        let load = |id: gimli::SectionId| -> Result<std::borrow::Cow<'_, [u8]>, gimli::Error> {
            Ok(file
                .section_by_name(id.name())
                .and_then(|s| s.uncompressed_data().ok())
                .unwrap_or(std::borrow::Cow::Borrowed(&[][..])))
        };
        let owned = gimli::DwarfSections::load(load).unwrap();
        let dwarf = owned.borrow(|s| gimli::EndianSlice::new(s, gimli::LittleEndian));
        let mut out = Self::default();
        let mut headers = dwarf.units();
        while let Some(header) = headers.next().unwrap() {
            let unit = dwarf.unit(header).unwrap();
            let text = |value| {
                dwarf
                    .attr_string(&unit, value)
                    .map_or_default(|s| s.to_string_lossy().into_owned())
            };
            let mut entries = unit.entries();
            let Some(root) = entries.next_dfs().unwrap() else {
                continue;
            };
            let mut read = Unit {
                name: root.attr_value(gimli::DW_AT_name).map_or_default(text),
                comp_dir: root.attr_value(gimli::DW_AT_comp_dir).map(text),
                ..Unit::default()
            };
            if let Some(program) = unit.line_program.clone() {
                let header = program.header().clone();
                for dir in header.include_directories() {
                    read.dirs.push(text(*dir));
                }
                for file in header.file_names() {
                    read.files.push(text(file.path_name()));
                }
                let mut rows = program.rows();
                while let Some((header, row)) = rows.next_row().unwrap() {
                    if row.end_sequence() {
                        continue;
                    }
                    read.addresses.push(row.address());
                    let name = row.file(header).map_or_default(|f| text(f.path_name()));
                    read.rows
                        .push((name, row.line().map_or(0, std::num::NonZero::get)));
                }
            }
            out.units.push(read);
        }
        out
    }

    /// Every path the DWARF names: each unit's name and compilation
    /// directory, and its line table's directories and files.
    fn paths(&self) -> Vec<&str> {
        let mut out = Vec::new();
        for unit in &self.units {
            out.push(unit.name.as_str());
            out.extend(unit.comp_dir.as_deref());
            out.extend(unit.dirs.iter().map(String::as_str));
            out.extend(unit.files.iter().map(String::as_str));
        }
        out
    }
}

/// D-938's done-when on Linux: rows of `src/main.cheby`; the Cheby compile
/// units without an absolute path or `DW_AT_comp_dir`; no path of the
/// package, its copies, the cache or a temporary directory anywhere in
/// the DWARF; and two builds from two paths under one basename identical.
// @decisions: D-938
#[test]
#[cfg(target_os = "linux")]
fn build_dwarf_linux_line_tables() {
    let tmp = FreshDir::create("cheby-build-dwarf").unwrap();
    let (a, b) = (
        tmp.path().join("a/hello_world"),
        tmp.path().join("b/c/hello_world"),
    );
    copy_dir(&example_001(), &a);
    copy_dir(&example_001(), &b);
    let (cache_a, cache_b) = (
        HarnessCache::create_with("cli-build-dwarf", None).unwrap(),
        HarnessCache::create_with("cli-build-dwarf", None).unwrap(),
    );
    let (exe_a, exe_b) = (
        tmp.path().join("x/hello_world"),
        tmp.path().join("y/z/hello_world"),
    );
    build(&a, &exe_a, &cache_a);
    build(&b, &exe_b, &cache_b);
    let bytes = std::fs::read(&exe_a).unwrap();
    assert!(bytes == std::fs::read(&exe_b).unwrap(), "two builds differ");
    check_lines_and_paths(
        &Dwarf::read(&bytes),
        &[tmp.path(), cache_a.path(), cache_b.path()],
    );
}

/// D-1289: the linker drops a function that nothing calls, and its rows stay
/// in the line table at an address outside `.text`, where a debugger skips
/// them. The rows of the code that runs are in `.text`.
// @decisions: D-1289
#[test]
#[cfg(target_os = "linux")]
fn build_dwarf_linux_dropped_functions() {
    use object::{Object as _, ObjectSection as _};

    let tmp = FreshDir::create("cheby-build-dwarf").unwrap();
    let root = tmp.path().join("dropped");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("cheby.toml"),
        "name = \"dropped\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.cheby"),
        "//! One function runs, and nothing calls the other.\n\nimport std::io\n\nfn unused(n: Int) -> Int {\n  n * 3\n}\n\nfn main() {\n  io::println(\"runs\")\n}\n",
    )
    .unwrap();
    let cache = HarnessCache::create_with("cli-build-dwarf", None).unwrap();
    let exe = tmp.path().join("dropped.exe");
    build(&root, &exe, &cache);
    let bytes = std::fs::read(&exe).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let text = file.section_by_name(".text").unwrap();
    let code = text.address()..text.address() + text.size();
    let dwarf = Dwarf::read(&bytes);
    let main = dwarf
        .units
        .iter()
        .find(|u| u.name == "src/main.cheby")
        .unwrap();
    let at = |lines: std::ops::RangeInclusive<u64>| -> Vec<u64> {
        main.rows
            .iter()
            .zip(&main.addresses)
            .filter(|((name, line), _)| name.ends_with("main.cheby") && lines.contains(line))
            .map(|(_, &address)| address)
            .collect()
    };
    let (dropped, kept) = (at(5..=7), at(9..=11));
    assert!(!dropped.is_empty(), "{:?}", main.rows);
    assert!(
        dropped.iter().all(|address| !code.contains(address)),
        "{dropped:x?} in {code:x?}"
    );
    assert!(
        !kept.is_empty() && kept.iter().all(|address| code.contains(address)),
        "{kept:x?} in {code:x?}"
    );
}

/// `dwarf` has rows of `src/main.cheby`, its Cheby compile units have no
/// absolute path and no `DW_AT_comp_dir`, and no unit names a path in one
/// of `dirs`, a temporary directory or a directory of the link.
fn check_lines_and_paths(dwarf: &Dwarf, dirs: &[&Path]) {
    let cheby: Vec<&Unit> = dwarf.units.iter().filter(|u| u.is_cheby()).collect();
    let main = cheby.iter().find(|u| u.name == "src/main.cheby").unwrap();
    assert!(
        main.rows
            .iter()
            .any(|(f, line)| f.ends_with("main.cheby") && *line > 0),
        "{:?}",
        main.rows
    );
    for unit in &cheby {
        assert!(unit.comp_dir.is_none(), "{unit:?}");
        for path in [&unit.name]
            .into_iter()
            .chain(&unit.dirs)
            .chain(&unit.files)
        {
            assert!(!path.starts_with('/'), "{unit:?}");
        }
    }
    let mut forbidden: Vec<String> = dirs
        .iter()
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect();
    forbidden.extend([
        std::env::temp_dir().to_string_lossy().into_owned(),
        "cheby-objects-".to_owned(),
        ".cheby-link-".to_owned(),
    ]);
    for path in dwarf.paths() {
        for bad in &forbidden {
            assert!(!path.contains(bad.as_str()), "`{path}` names `{bad}`");
        }
    }
}

/// The probe of full debug info: `scaled`'s parameters and locals are an
/// `Int` and a `Float` each, live at line 12 and line 14, and the release
/// inliner replaces the call of `twice` at line 12, column 17.
const PROBE: &str = "//! A probe for full debug info.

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

/// A value of every kind that the formatters print, each in a local that is
/// live at the marked line, after which the program prints their debug texts.
/// `text` and the last six are constants, and only a branch reads `large`
/// before the text does (D-3227, D-3228).
const VALUES: &str = r#"//! Values for the formatters.

import std::io
import std::list
import std::map
import std::set

type Shape {
  Circle { center: (Int, Int), radius: Float },
  Label(String, Bool),
  Empty,
}

fn main() {
  show(42, 1.0, True)
}

fn show(number: Int, float: Float, flag: Bool) {
  let text = "a \"quoted\" \{line}\n"
  let items = [1, 2, 3]
  let long = list::map(list::range(0, 100), fn(n) { n * n })
  let pairs = map::from_list([("two", 2), ("one", 1)])
  let unique = set::from_list([3, 1, 2])
  let record = Circle { center: (1, -2), radius: 0.5 }
  let variants = [Label("x", False), Empty]
  let some = Some([Some("deep"), None])
  let failed: Result<Int, String> = Err("no")
  let large = number > 5
  let small = 7
  let half = 0.5
  let nil = Nil
  let none: Option<Int> = None
  let nothing: List<Int> = []
  let empty = Empty
  io::println("stop here")
  io::println("number = {number:?}\nfloat = {float:?}\nflag = {flag:?}")
  io::println("text = {text:?}\nitems = {items:?}\nlong = {long:?}")
  io::println("pairs = {pairs:?}\nunique = {unique:?}\nrecord = {record:?}")
  io::println("variants = {variants:?}\nsome = {some:?}\nfailed = {failed:?}")
  case large {
    True => io::println("large = True")
    False => io::println("large = False")
  }
  io::println("small = {small:?}\nhalf = {half:?}\nnil = {nil:?}")
  io::println("none = {none:?}\nnothing = {nothing:?}\nempty = {empty:?}")
}
"#;

/// A debugging entry of a Cheby compile unit, read with `gimli`.
#[derive(Debug, PartialEq, Eq)]
struct DebugEntry {
    /// The compile unit's name.
    unit: String,
    /// The tag, as `DW_TAG_variable`.
    tag: String,
    /// The entry's name, or its abstract origin's.
    name: String,
    /// The name of its type, if it has one.
    ty: Option<String>,
    /// Whether it has a location.
    located: bool,
    /// Its call line, if it has one.
    call_line: Option<u64>,
}

/// The variables, parameters and inlined subroutines of every Cheby
/// compile unit of the executable `bytes`.
fn debug_entries(bytes: &[u8]) -> Vec<DebugEntry> {
    use object::{Object as _, ObjectSection as _};
    let file = object::File::parse(bytes).unwrap();
    let load = |id: gimli::SectionId| -> Result<std::borrow::Cow<'_, [u8]>, gimli::Error> {
        Ok(file
            .section_by_name(id.name())
            .and_then(|s| s.uncompressed_data().ok())
            .unwrap_or(std::borrow::Cow::Borrowed(&[][..])))
    };
    let owned = gimli::DwarfSections::load(load).unwrap();
    let dwarf = owned.borrow(|s| gimli::EndianSlice::new(s, gimli::LittleEndian));
    let mut out = Vec::new();
    let mut headers = dwarf.units();
    while let Some(header) = headers.next().unwrap() {
        let unit = dwarf.unit(header).unwrap();
        let name_of = |entry: &gimli::DebuggingInformationEntry<_>| {
            entry
                .attr_value(gimli::DW_AT_name)
                .and_then(|value| dwarf.attr_string(&unit, value).ok())
                .map(|s| s.to_string_lossy().into_owned())
        };
        let refer = |value: Option<gimli::AttributeValue<_>>| match value {
            Some(gimli::AttributeValue::UnitRef(offset)) => name_of(&unit.entry(offset).unwrap()),
            _ => None,
        };
        let mut entries = unit.entries();
        let Some(root) = entries.next_dfs().unwrap() else {
            continue;
        };
        let unit_name = name_of(root).unwrap_or_default();
        if Path::new(&unit_name)
            .extension()
            .is_none_or(|extension| extension != "cheby")
        {
            continue;
        }
        while let Some(entry) = entries.next_dfs().unwrap() {
            let tag = entry.tag();
            if ![
                gimli::DW_TAG_variable,
                gimli::DW_TAG_formal_parameter,
                gimli::DW_TAG_inlined_subroutine,
            ]
            .contains(&tag)
            {
                continue;
            }
            out.push(DebugEntry {
                unit: unit_name.clone(),
                tag: tag.to_string(),
                name: name_of(entry)
                    .or_else(|| refer(entry.attr_value(gimli::DW_AT_abstract_origin)))
                    .unwrap_or_default(),
                ty: refer(entry.attr_value(gimli::DW_AT_type)),
                located: entry.attr_value(gimli::DW_AT_location).is_some(),
                call_line: entry
                    .attr_value(gimli::DW_AT_call_line)
                    .and_then(|value| value.udata_value()),
            });
        }
    }
    out
}

/// The variables and parameters that have a place at the first code of line
/// `line` of `src/main.cheby`, from the DWARF in `bytes`.
fn located_at(bytes: &[u8], line: u64) -> Vec<String> {
    use object::{Object as _, ObjectSection as _};
    let file = object::File::parse(bytes).unwrap();
    let load = |id: gimli::SectionId| -> Result<std::borrow::Cow<'_, [u8]>, gimli::Error> {
        Ok(file
            .section_by_name(id.name())
            .and_then(|s| s.uncompressed_data().ok())
            .unwrap_or(std::borrow::Cow::Borrowed(&[][..])))
    };
    let owned = gimli::DwarfSections::load(load).unwrap();
    let dwarf = owned.borrow(|s| gimli::EndianSlice::new(s, gimli::LittleEndian));
    let mut out = Vec::new();
    let mut headers = dwarf.units();
    while let Some(header) = headers.next().unwrap() {
        let unit = dwarf.unit(header).unwrap();
        if unit
            .name
            .is_none_or(|name| name.slice() != b"src/main.cheby")
        {
            continue;
        }
        let mut at = None;
        let mut rows = unit.line_program.clone().unwrap().rows();
        while let Some((_, row)) = rows.next_row().unwrap() {
            if row.line().is_some_and(|l| l.get() == line) && !row.end_sequence() {
                at = Some(at.unwrap_or(u64::MAX).min(row.address()));
            }
        }
        let at = at.unwrap();
        let mut entries = unit.entries();
        while let Some(entry) = entries.next_dfs().unwrap() {
            let Some(value) = entry.attr_value(gimli::DW_AT_location) else {
                continue;
            };
            let mut places = dwarf.attr_locations(&unit, value).unwrap().unwrap();
            while let Some(place) = places.next().unwrap() {
                if place.range.begin <= at && at < place.range.end {
                    let name = entry.attr_value(gimli::DW_AT_name).unwrap();
                    let name = dwarf.attr_string(&unit, name).unwrap();
                    out.push(name.to_string_lossy().into_owned());
                }
            }
        }
    }
    out
}

/// The tool `name` on `PATH`, or, when `versioned`, in the newest
/// `/usr/lib/llvm-<n>/bin`, as Debian and Ubuntu install LLVM.
#[cfg(target_os = "linux")]
fn find_tool(name: &str, versioned: bool) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        std::env::var_os("PATH").map_or_default(|path| std::env::split_paths(&path).collect());
    if versioned {
        let mut llvm: Vec<(u32, PathBuf)> = std::fs::read_dir("/usr/lib")
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().into_string().ok()?;
                let version = name.strip_prefix("llvm-")?.parse().ok()?;
                Some((version, entry.path().join("bin")))
            })
            .collect();
        llvm.sort();
        dirs.extend(llvm.into_iter().rev().map(|(_, dir)| dir));
    }
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// `tool args…`, which must succeed; its output.
#[cfg(target_os = "linux")]
fn run_tool(tool: &Path, args: &[&str]) -> RunOutput {
    let mut cmd = Command::new(tool);
    cmd.args(args);
    let out = process::run(cmd, None, TIMEOUT).unwrap();
    assert_eq!(
        out.status,
        Some(0),
        "{} {args:?}: {}\n{}",
        tool.display(),
        out.stdout,
        out.stderr
    );
    out
}

/// D2's done-when on Linux (D-2644, D-2646, D-2647, D-2650): with
/// `--debug-info`, the debug executable's DWARF has the probe's parameters
/// and locals, typed `Int` and `Float`, with locations, and the release
/// executable's has the inlined call of `twice` and no variable;
/// `llvm-dwarfdump --verify` passes on both, and gdb and lldb print the
/// variables, each when the machine has it. The executables link a copy
/// of the runtime archive without its own debug info when `llvm-dwarfdump`
/// and an `objcopy` are there, since verifying Rust's would take minutes,
/// and are not verified otherwise.
#[test]
#[cfg(target_os = "linux")]
fn build_dwarf_linux_full_debug_info() {
    let tmp = FreshDir::create("cheby-build-dwarf").unwrap();
    let root = probe_package(tmp.path());
    let dwarfdump = find_tool("llvm-dwarfdump", true);
    let archive = Path::new(CHEBY).with_file_name("libcheby_rt_exe.a");
    // GNU's `objcopy` first: it comes with GNU `ld`, and an
    // older `llvm-objcopy`, as on CI's Ubuntu, writes an archive that `ld`
    // does not recognise.
    let objcopy = find_tool("objcopy", false)
        .or_else(|| {
            dwarfdump
                .as_ref()
                .map(|dwarfdump| dwarfdump.with_file_name("llvm-objcopy"))
                .filter(|objcopy| objcopy.is_file())
        })
        .or_else(|| find_tool("llvm-objcopy", true));
    let stripped = objcopy
        .filter(|_| dwarfdump.is_some() && archive.is_file())
        .map(|objcopy| {
            let stripped = tmp.path().join("libcheby_rt_exe.a");
            run_tool(
                &objcopy,
                &[
                    "--strip-debug",
                    archive.to_str().unwrap(),
                    stripped.to_str().unwrap(),
                ],
            );
            stripped
        });
    let cache = HarnessCache::create_with("cli-build-dwarf", None).unwrap();
    let (debug, release) = (tmp.path().join("x/debug"), tmp.path().join("x/release"));
    build_with(
        &root,
        &debug,
        &cache,
        &["--debug-info"],
        stripped.as_deref(),
    );
    build_with(
        &root,
        &release,
        &cache,
        &["--release", "--debug-info"],
        stripped.as_deref(),
    );

    check_probe_entries(
        &std::fs::read(&debug).unwrap(),
        &std::fs::read(&release).unwrap(),
    );

    if let (Some(dwarfdump), Some(_)) = (&dwarfdump, &stripped) {
        for exe in [&debug, &release] {
            let out = run_tool(dwarfdump, &["--verify", exe.to_str().unwrap()]);
            assert!(out.stdout.contains("No errors."), "{}", out.stdout);
        }
    } else {
        eprintln!("no llvm-dwarfdump, objcopy or archive: the DWARF is not verified");
    }
    debuggers_print_variables(debug.to_str().unwrap());
}

/// The package of [`PROBE`] in the new directory `<dir>/probe`.
fn probe_package(dir: &Path) -> PathBuf {
    let root = dir.join("probe");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("cheby.toml"),
        "name = \"probe\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(root.join("src/main.cheby"), PROBE).unwrap();
    root
}

/// The probe's full debug info (D-2646, D-2647) in `debug`, the file with
/// the debug build's DWARF, and in `release`, the release build's: the
/// parameters and locals with their types and locations in the first, and
/// in the second the inlined call of `twice` and no variable.
fn check_probe_entries(debug: &[u8], release: &[u8]) {
    let entries = debug_entries(debug);
    for (tag, name, ty) in [
        ("DW_TAG_formal_parameter", "count", "Int"),
        ("DW_TAG_formal_parameter", "factor", "Float"),
        ("DW_TAG_variable", "doubled", "Int"),
        ("DW_TAG_variable", "product", "Float"),
    ] {
        let want = DebugEntry {
            unit: "src/main.cheby".to_owned(),
            tag: tag.to_owned(),
            name: name.to_owned(),
            ty: Some(ty.to_owned()),
            located: true,
            call_line: None,
        };
        assert!(entries.contains(&want), "no {want:?} in {entries:#?}");
    }
    let entries = debug_entries(release);
    let inlined = DebugEntry {
        unit: "src/main.cheby".to_owned(),
        tag: "DW_TAG_inlined_subroutine".to_owned(),
        name: "probe::twice".to_owned(),
        ty: None,
        located: false,
        call_line: Some(12),
    };
    assert!(entries.contains(&inlined), "no {inlined:?} in {entries:#?}");
    assert!(
        entries.iter().all(|e| e.tag == "DW_TAG_inlined_subroutine"),
        "variables in a release build: {entries:#?}"
    );
}

/// gdb and lldb, each when the machine has it, stop the probe's debug
/// executable `exe` at lines 12 and 14 and print its parameters and its
/// locals (D-2650).
#[cfg(target_os = "linux")]
fn debuggers_print_variables(exe: &str) {
    if let Some(gdb) = debugger::gdb() {
        let out = run_tool(
            &gdb,
            &[
                "-batch",
                "-nx",
                "-ex",
                "break main.cheby:12",
                "-ex",
                "break main.cheby:14",
                "-ex",
                "run",
                "-ex",
                "info args",
                "-ex",
                "continue",
                "-ex",
                "info locals",
                exe,
            ],
        );
        for want in ["count = 21", "factor = 1.5", "doubled = 42", "product = 6"] {
            assert!(out.stdout.contains(want), "no {want}: {}", out.stdout);
        }
    }
    if let Some(lldb) = debugger::lldb() {
        lldb_prints_variables(&lldb, exe);
    }
}

/// `lldb` stops the probe's debug executable `exe` at lines 12 and 14 and
/// prints its parameters and its locals (D-2650, D-2926).
fn lldb_prints_variables(lldb: &Path, exe: &str) {
    let mut cmd = Command::new(lldb);
    cmd.args([
        "--batch",
        "-o",
        "breakpoint set --file main.cheby --line 12",
        "-o",
        "breakpoint set --file main.cheby --line 14",
        "-o",
        "run",
        "-o",
        "frame variable count factor",
        "-o",
        "continue",
        "-o",
        "frame variable doubled product",
        exe,
    ]);
    let out = process::run(cmd, None, debugger::TIMEOUT).unwrap();
    assert_eq!(out.status, Some(0), "{}\n{}", out.stdout, out.stderr);
    for want in [
        "(Int) count = 21",
        "(Float) factor = 1.5",
        "(Int) doubled = 42",
        "(Float) product = 6",
    ] {
        assert!(out.stdout.contains(want), "no {want}: {}", out.stdout);
    }
}

/// D6's done-when on Linux and macOS (D-2481, D-3218, D-3220): an executable
/// with full debug info brings the formatters, and one without does not; gdb
/// and lldb, each when the machine has it with Python, print the locals of
/// [`VALUES`] as the program itself prints them.
// @decisions: D-2481, D-3217, D-3218, D-3220, D-3221, D-3227, D-3228, D-3261
#[test]
fn build_dwarf_debuggers_print_values() {
    let tmp = FreshDir::create("cheby-build-dwarf").unwrap();
    let root = probe_package(tmp.path());
    std::fs::write(root.join("src/main.cheby"), VALUES).unwrap();
    let cache = HarnessCache::create_with("cli-build-dwarf", None).unwrap();
    let (exe, plain) = (tmp.path().join("x/values"), tmp.path().join("x/plain"));
    build_with(&root, &exe, &cache, &["--debug-info"], None);
    build_with(&root, &plain, &cache, &[], None);
    let script = {
        let mut cmd = Command::new(CHEBY);
        cmd.args(["debugger-script", "lldb"]);
        process::run(cmd, None, TIMEOUT).unwrap().stdout
    };
    let brings = |exe: &Path| {
        if cfg!(target_os = "macos") {
            let name = exe.file_name().unwrap().to_str().unwrap();
            let file = format!("{name}.dSYM/Contents/Resources/Python/{name}.py");
            std::fs::read_to_string(exe.with_file_name(file)).is_ok_and(|text| text == script)
        } else {
            let bytes = std::fs::read(exe).unwrap();
            let script = script.as_bytes();
            bytes.windows(script.len()).any(|part| part == script)
        }
    };
    assert!(brings(&exe), "no formatters");
    assert!(!brings(&plain), "formatters without full debug info");

    let out = process::run(Command::new(&exe), None, TIMEOUT).unwrap();
    assert_eq!(out.status, Some(0), "{}", out.stderr);
    let wanted: Vec<&str> = out.stdout.lines().skip(1).collect();
    assert_eq!(wanted.len(), 19, "{}", out.stdout);
    let line = VALUES
        .lines()
        .position(|line| line.contains("stop here"))
        .unwrap()
        + 1;
    // Without a debugger too: every value has a place at that line.
    #[cfg(target_os = "macos")]
    let located = located_at(&dsym_file(&exe), u64::try_from(line).unwrap());
    #[cfg(target_os = "linux")]
    let located = located_at(&std::fs::read(&exe).unwrap(), u64::try_from(line).unwrap());
    for want in &wanted {
        let name = want.split(' ').next().unwrap();
        assert!(located.iter().any(|n| n == name), "`{name}`: {located:?}");
    }
    let check = |mut cmd: Command| {
        cmd.env("CHEBY_THREADS", "1");
        let out = process::run(cmd, None, debugger::TIMEOUT).unwrap();
        let text = format!("{}\n{}", out.stdout, out.stderr);
        assert_eq!(out.status, Some(0), "{text}");
        for want in &wanted {
            assert!(text.contains(want), "no {want}: {text}");
        }
    };
    if let Some(gdb) = cfg!(target_os = "linux").then(debugger::gdb).flatten() {
        let mut cmd = Command::new(gdb);
        cmd.args(["-batch", "-nx", "-iex"])
            .arg(format!(
                "add-auto-load-safe-path {}",
                exe.parent().unwrap().display()
            ))
            .args(["-ex", &format!("break main.cheby:{line}"), "-ex", "run"])
            .args(["-ex", "info args", "-ex", "info locals"])
            .arg(&exe);
        check(cmd);
    }
    if let Some(lldb) = debugger::lldb() {
        let load = if cfg!(target_os = "macos") {
            "settings set target.load-script-from-symbol-file true".to_owned()
        } else {
            let file = tmp.path().join("cheby_debug.py");
            std::fs::write(&file, &script).unwrap();
            format!("command script import {}", file.display())
        };
        let mut cmd = Command::new(lldb);
        cmd.args(["--no-lldbinit", "--batch", "-O", &load])
            .args([
                "-o",
                &format!("breakpoint set --file main.cheby --line {line}"),
            ])
            .args(["-o", "run", "-o", "frame variable"])
            .arg(&exe);
        check(cmd);
    }
}

/// Every file under `dir` with its relative path, sorted.
#[cfg(target_os = "macos")]
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(next) = dirs.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_owned();
                out.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// The file with the DWARF in the `.dSYM` beside the executable `exe`.
#[cfg(target_os = "macos")]
fn dsym_file(exe: &Path) -> Vec<u8> {
    let name = exe.file_name().unwrap();
    let bundle = exe.with_file_name(format!("{}.dSYM", name.to_str().unwrap()));
    std::fs::read(bundle.join("Contents/Resources/DWARF").join(name)).unwrap()
}

/// Runs `commands` in `lldb` on `exe`, in the directory `dir` and with one
/// worker, so that the fiber of `main` stays on one thread, and gives what
/// it printed and the place, `file:line`, of the frame that each
/// `frame info` among them showed.
#[cfg(target_os = "macos")]
fn lldb_places(lldb: &Path, dir: &Path, exe: &Path, commands: &[&str]) -> (String, Vec<String>) {
    let mut cmd = Command::new(lldb);
    cmd.args(["--no-lldbinit", "--batch"])
        .args(commands.iter().flat_map(|command| ["-o", *command]))
        .arg(exe)
        .current_dir(dir)
        .env("CHEBY_THREADS", "1");
    let out = process::run(cmd, None, debugger::TIMEOUT).unwrap();
    assert_eq!(out.status, Some(0), "{}\n{}", out.stdout, out.stderr);
    let mut places = Vec::new();
    let mut lines = out.stdout.lines();
    while let Some(line) = lines.next() {
        if line.trim_end() == "(lldb) frame info" {
            // `frame #0: 0x… hello_world`… at main.cheby:5:4`.
            let place = lines
                .next()
                .and_then(|frame| frame.rsplit_once(" at "))
                .map_or("", |(_, place)| place);
            places.push(place.split(':').take(2).collect::<Vec<_>>().join(":"));
        }
    }
    (format!("{}\n{}", out.stdout, out.stderr), places)
}

/// D3's done-when on macOS (D-2482): the executable of 001 holds no DWARF
/// and no debug map; its `.dSYM` holds the line tables of Cheby's modules
/// and nothing of the runtime's (D-2924), with no path of the machine; two
/// builds from two directories write the same bytes (D-934); and `lldb`,
/// which then has the `.dSYM` alone to read, stops at `main` in line 5,
/// steps to line 6 and runs the program to its end.
// @decisions: D-2924, D-2926
#[test]
#[cfg(target_os = "macos")]
fn build_dwarf_macos_dsym() {
    use object::{Object as _, ObjectSection as _, ObjectSegment as _};
    let tmp = FreshDir::create("cheby-build-dwarf").unwrap();
    let mut outs = Vec::new();
    let mut caches = Vec::new();
    for dir in ["a", "b/deeper"] {
        let root = tmp.path().join(dir).join("hello_world");
        copy_dir(&example_001(), &root);
        let cache = HarnessCache::create_with("cli-build-dwarf", None).unwrap();
        let out = tmp.path().join(dir).join("out");
        build(&root, &out.join("hello_world"), &cache);
        outs.push(out);
        caches.push(cache);
    }
    let files = tree(&outs[0]);
    let names: Vec<&Path> = files.iter().map(|(name, _)| name.as_path()).collect();
    assert_eq!(
        names,
        [
            Path::new("hello_world"),
            Path::new("hello_world.dSYM/Contents/Info.plist"),
            Path::new("hello_world.dSYM/Contents/Resources/DWARF/hello_world"),
        ]
    );
    assert!(files == tree(&outs[1]), "two builds differ");

    let exe = outs[0].join("hello_world");
    let bytes = std::fs::read(&exe).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    assert!(
        file.segments()
            .all(|s| s.name().ok().flatten() != Some("__DWARF")),
        "a __DWARF segment"
    );
    assert!(
        file.sections()
            .all(|s| !s.name().unwrap_or("").starts_with("__debug_")),
        "a __debug_ section"
    );
    assert!(file.object_map().objects().is_empty(), "a debug map");

    let dsym = dsym_file(&exe);
    assert_eq!(
        object::File::parse(&*dsym).unwrap().mach_uuid().unwrap(),
        file.mach_uuid().unwrap()
    );
    let dwarf = Dwarf::read(&dsym);
    check_lines_and_paths(&dwarf, &[tmp.path(), caches[0].path(), caches[1].path()]);
    assert!(dwarf.units.iter().all(Unit::is_cheby), "{dwarf:#?}");

    let Some(lldb) = debugger::lldb() else {
        return;
    };
    let (text, places) = lldb_places(
        &lldb,
        &tmp.path().join("a/hello_world"),
        &exe,
        &[
            "settings set target.skip-prologue false",
            "breakpoint set --one-shot true --file main.cheby --line 5",
            "run",
            "frame info",
            "thread step-over",
            "frame info",
            "continue",
        ],
    );
    assert_eq!(places, ["main.cheby:5", "main.cheby:6"], "{text}");
    assert!(text.contains("Hello, world!"), "{text}");
    assert!(text.contains("exited with status = 0"), "{text}");
}

/// `--debug-info` on macOS (D-2644): the `.dSYM`s of the probe's debug and
/// release builds hold what the executables on Linux hold, and `lldb`
/// prints the debug one's variables and steps through its lines.
#[test]
#[cfg(target_os = "macos")]
fn build_dwarf_macos_full_debug_info() {
    let tmp = FreshDir::create("cheby-build-dwarf").unwrap();
    let root = probe_package(tmp.path());
    let cache = HarnessCache::create_with("cli-build-dwarf", None).unwrap();
    let (debug, release) = (tmp.path().join("x/debug"), tmp.path().join("x/release"));
    build_with(&root, &debug, &cache, &["--debug-info"], None);
    build_with(
        &root,
        &release,
        &cache,
        &["--release", "--debug-info"],
        None,
    );
    check_probe_entries(&dsym_file(&debug), &dsym_file(&release));

    let Some(lldb) = debugger::lldb() else {
        return;
    };
    lldb_prints_variables(&lldb, debug.to_str().unwrap());
    let (text, places) = lldb_places(
        &lldb,
        &root,
        &debug,
        &[
            "breakpoint set --one-shot true --file main.cheby --line 12",
            "run",
            "frame info",
            "thread step-over",
            "frame info",
            "thread step-over",
            "frame info",
            "continue",
        ],
    );
    assert_eq!(
        places,
        ["main.cheby:12", "main.cheby:13", "main.cheby:14"],
        "{text}"
    );
    assert!(text.contains("exited with status = 0"), "{text}");
}
