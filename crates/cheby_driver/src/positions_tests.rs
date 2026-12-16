//! Source positions through the driver (D-938): records with positions
//! identical from two package paths.
use cheby_codegen_clif::record::CodeRecord;
use cheby_mir::MirOptions;

use super::*;
use crate::aot::compile_records;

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
#[cfg_attr(windows, ignore = "executables on Windows are M6 (D-935)")]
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
