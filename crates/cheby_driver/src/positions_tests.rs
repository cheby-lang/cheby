//! Source positions through the driver (D-938): records with positions
//! identical from two package paths.
use cheby_codegen_clif::record::CodeRecord;
use cheby_mir::MirOptions;

use super::*;
use crate::aot::{build_codegen, compile_records, fresh_records};

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/examples")
        .join(name)
}

/// The code records of the program at `root`, by module path, compiled
/// with `mir` as `cheby build` compiles them (without a cache).
fn records(root: &Path, mir: MirOptions) -> Vec<(String, CodeRecord)> {
    let mut out = CheckOutput::default();
    let (front, package) = front_end(root, frontend::Mode::Build, &mut out)
        .unwrap()
        .unwrap_or_else(|| panic!("{}", out.render()));
    assert!(!out.has_errors(), "{}", out.render());
    let module = front.local_module(&ModulePath::root(&package)).unwrap();
    let main = front.main_of(module).unwrap();
    let lowered = backend::lower(&front, &out.sources, &backend::Roots::Main(main), mir).unwrap();
    let compiled = compile_records(&front, &lowered.units, main.def, mir).unwrap();
    compiled
        .code
        .iter()
        .zip(compiled.records)
        .map(|(unit, record)| (unit.path.to_owned(), record))
        .collect()
}

/// Copies the directory `from` into `to`.
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            copy_dir(&path, &to.join(entry.file_name()));
        } else {
            std::fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

/// A unit compiled from two package paths gives one record (D-264,
/// D-915): its positions name the diagnostic path (D-421), never where
/// the package lies, and no absolute path reaches it.
#[test]
fn record_positions_two_paths_identical() {
    let base = std::env::temp_dir().join(format!("cheby-n7a-positions-{}", std::process::id()));
    let a = base.join("a").join("hello_world");
    let b = base.join("b").join("deeper").join("hello_world");
    copy_dir(&example("001_hello_world"), &a);
    copy_dir(&example("001_hello_world"), &b);
    let from_a = records(&a, MirOptions::default());
    let from_b = records(&b, MirOptions::default());
    let _ = std::fs::remove_dir_all(&base);
    assert_eq!(from_a.len(), from_b.len());
    for ((path, ra), (_, rb)) in from_a.iter().zip(&from_b) {
        let (ea, eb) = (ra.encode(), rb.encode());
        assert_eq!(ea, eb, "{path}");
        let base_text = base.to_string_lossy();
        let text = String::from_utf8_lossy(&ea);
        assert!(!text.contains(&*base_text), "{path}");
        let root = env!("CARGO_MANIFEST_DIR");
        assert!(!text.contains(root), "{path}");
        assert!(
            ra.source.as_deref().is_none_or(|s| !s.starts_with('/')),
            "{path}"
        );
    }
    let hello = &from_a.iter().find(|(p, _)| p == "hello_world").unwrap().1;
    assert_eq!(hello.source.as_deref(), Some("src/main.cheby"));
    assert!(hello.functions.iter().any(|f| !f.positions.is_empty()));
}

/// Locals of every kind. At each `stop` line, what is after the `:` are the
/// locals that the code after the line reads.
const LOCALS: &str = r#"//! Locals of every kind.

import std::io

type Shape {
  Circle { center: (Int, Int), radius: Float },
  Label(String, Bool),
  Empty,
}

fn main() {
  values(1, 2.5, "p", [1])
  arms(Some(7))
}

fn values(number: Int, float: Float, word: String, list: List<Int>) {
  let text = "plain"
  let copy = text
  let same = number
  let small = 7
  let large = 5_000_000_000
  let half = 0.5
  let yes = True
  let nil = Nil
  let empty: List<Int> = []
  let none: Option<Int> = None
  let unit = Empty
  let call = io::println
  let items = [1, 2, 3]
  let pair = (1, "two")
  let label = Label("x", False)
  let circle = Circle { center: (1, -2), radius: 0.5 }
  let some = Some(number)
  let more = number > 2
  let not = !more
  let both = more && not
  let sum = number + 1
  let product = float * 2.0
  let less = float < 1.0
  call("stop") // stop: number float word list text copy same small large half yes nil empty none unit call items pair label circle some more not both sum product less
  case more {
    True => call("more {sum}")
    False => call("less")
  }
  case both {
    True => call("both")
    False => call("one")
  }
  case less {
    True => call("under")
    False => call("over")
  }
  call("{number} {float} {word} {list:?} {text} {copy} {same} {small} {large} {half}")
  call("{yes} {nil:?} {empty:?} {none:?} {unit:?} {items:?} {pair:?} {label:?} {circle:?}")
  call("{some:?} {not} {product}")
}

fn arms(o: Option<Int>) {
  let limit = 5
  case o {
    Some(n) when n > limit => {
      let word = "in the arm"
      io::println("stop") // stop: o n limit word
      io::println("{n} {word} {limit}")
    }
    _ => io::println("nothing")
  }
  io::println("{o:?} {limit}")
}
"#;

/// Every local that is still read, or that is a constant, has a place at a
/// line where a debugger stops, in the code of every platform (D-3227,
/// D-3228): a constant itself, and what a comparison gives in a register
/// though only a branch reads it.
// @decisions: D-3227, D-3228
#[test]
fn record_locals_have_places_on_every_platform() {
    let root = std::env::temp_dir().join(format!("cheby-locals-{}", std::process::id()));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("cheby.toml"),
        "name = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(root.join("src/main.cheby"), LOCALS).unwrap();
    let mut out = CheckOutput::default();
    let (front, package) = front_end(&root, frontend::Mode::Build, &mut out)
        .unwrap()
        .unwrap_or_else(|| panic!("{}", out.render()));
    let _ = std::fs::remove_dir_all(&root);
    assert!(!out.has_errors(), "{}", out.render());
    let module = front.local_module(&ModulePath::root(&package)).unwrap();
    let main = front.main_of(module).unwrap();
    for platform in Platform::ALL {
        let mir = MirOptions {
            platform: Some(platform),
            ..MirOptions::default()
        };
        let roots = backend::Roots::Main(main);
        let lowered = backend::lower(&front, &out.sources, &roots, mir).unwrap();
        let app = lowered.units.iter().find(|u| &*u.path == "app").unwrap();
        let record = fresh_records(&[app], &build_codegen(mir))
            .unwrap()
            .remove(0);
        let debug = record.function_debug().unwrap();
        let mut stops = 0;
        for (line, text) in (1..).zip(LOCALS.lines()) {
            let Some((_, names)) = text.split_once("// stop: ") else {
                continue;
            };
            let (function, at) = record
                .functions
                .iter()
                .zip(&debug)
                .find_map(|(f, debug)| {
                    let row = f.positions.iter().find(|row| row.line == line)?;
                    Some((debug, row.offset))
                })
                .unwrap();
            for name in names.split(' ') {
                let var = function.vars.iter().find(|v| v.name == name);
                let ranges = &var.unwrap_or_else(|| panic!("no `{name}`")).ranges;
                assert!(
                    ranges.iter().any(|r| r.start <= at && at < r.end),
                    "`{name}` has no place at line {line}, {at}, for {platform:?}: {ranges:?}"
                );
            }
            stops += 1;
        }
        assert_eq!(stops, 2);
    }
}
