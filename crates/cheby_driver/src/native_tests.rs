//! Tests `native_cc_*`, `native_shlib_*` and `native_pkg_*` of a
//! package's native code in the driver ([`crate::native`], D-940 to
//! D-944): cached C objects keyed without paths, the dependency check, the
//! shared library and the tool errors. They run the platform's C compiler.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use cheby_link::cc::compiler_name;
use cheby_package::NativeTable;

use crate::Cache;
use crate::Error;
use crate::cache::{BuildId, CacheLog, Store};
#[cfg(windows)]
use crate::native::write_atomically;
use crate::native::{LIB_DIR, PackageNative};

const BUILD: BuildId = BuildId([9; 16]);

/// A fresh directory, deleted with everything in it when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cheby-driver-native-{}-{n}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(cheby_package::canonicalize(&dir).unwrap())
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// [`crate::native::prepare`] for a program that binds no name of a library.
fn prepare(
    root: &Path,
    package: &str,
    table: &NativeTable,
    cache: Option<&Cache>,
) -> Result<PackageNative, Error> {
    crate::native::prepare(root, package, table, &BTreeSet::new(), cache)
}

/// A library that two packages name comes after both (D-1888).
// @decisions: D-1888
#[test]
fn native_libraries_in_link_order() {
    let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };
    let (app, png, zip) = (of(&["z"]), of(&["png", "z"]), of(&["zip", "z", "m"]));
    let order = |packages: &[&Vec<String>]| {
        crate::aot::link_order(packages.iter().map(|p| p.as_slice())).join(" ")
    };
    assert_eq!(order(&[&app, &png]), "png z");
    assert_eq!(order(&[&app, &png, &zip]), "png zip z m");
    assert_eq!(order(&[&png, &app]), "png z");
    assert_eq!(order(&[&of(&["z", "png", "z"])]), "png z");
}

/// A package with `src/app.c`, which includes `src/ffi.h` and `cheby.h`,
/// with `factor` as the header's constant.
fn package(name: &str, factor: u32) -> Dir {
    let root = Dir::new(name);
    root.write(
        "src/app.c",
        "#include <stdint.h>\n#include <cheby.h>\n#include \"ffi.h\"\n\
         int64_t app_twice(int64_t n) { return n * APP_FACTOR; }\n",
    );
    root.write("src/ffi.h", &format!("#define APP_FACTOR {factor}\n"));
    root
}

fn table(sources: &[&str], libraries: &[&str]) -> NativeTable {
    NativeTable {
        sources: sources.iter().map(|s| (*s).to_owned()).collect(),
        libraries: libraries.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// A cache at `dir` whose log records lookups.
fn cache(dir: &Dir) -> Cache {
    Cache::with_store(
        Store::open(&dir.path().join("cache"), BUILD).unwrap(),
        CacheLog::new(Some(dir.path().join("log"))),
    )
}

/// What `app_twice(21)` returns through the package's loaded library.
fn twice(native: &PackageNative) -> i64 {
    let library = native.library.as_ref().unwrap();
    let address = library.lookup("app_twice").unwrap();
    // SAFETY: `app_twice` is the test's `int64_t app_twice(int64_t)`, in a
    // library that is never unloaded.
    let f = unsafe { std::mem::transmute::<*const u8, extern "C" fn(i64) -> i64>(address) };
    f(21)
}

/// Every file under `dir`, by its path relative to `dir`, with its bytes.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(relative, std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// D-942, D-972: one package at two paths, through two caches, gives the
/// same C-object records and blobs, and the same library file: no package
/// or cache path is in a key or a record.
// @decisions: D-942
#[test]
fn native_cc_two_paths() {
    let a = package("two-a", 2);
    let b = package("two-paths-b", 2);
    let (ca, cb) = (Dir::new("cache-a"), Dir::new("cache-other-b"));
    let (cache_a, cache_b) = (cache(&ca), cache(&cb));
    let table = table(&["src/app.c"], &[]);
    let first = prepare(a.path(), "app", &table, Some(&cache_a)).unwrap();
    let second = prepare(b.path(), "app", &table, Some(&cache_b)).unwrap();
    assert_eq!(twice(&first), 42);
    assert_eq!(first.objects, second.objects);
    cache_a.store.flush();
    cache_b.store.flush();
    for dir in ["v1/rec", "v1/blob", &format!("v1/{LIB_DIR}"), "v1/include"] {
        let (left, right) = (
            files(&ca.path().join("cache").join(dir)),
            files(&cb.path().join("cache").join(dir)),
        );
        assert!(!left.is_empty(), "nothing in {dir}");
        assert_eq!(left, right, "{dir} differs");
        for bytes in left.values() {
            for root in [a.path(), b.path(), ca.path(), cb.path()] {
                let needle = root.to_string_lossy().into_owned();
                assert!(
                    !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
                    "{needle} in {dir}"
                );
            }
        }
    }
    assert_eq!(
        cache_a.log.lines(),
        ["cobj src/app.c miss", "nlib app miss"]
    );
}

/// D-942's dependency check: a second run hits; an edit of a header the
/// source includes recompiles, and the library gets a new path (D-712).
// @decisions: D-942
#[test]
fn native_cc_header_edit_recompiles() {
    let root = package("header", 2);
    let dir = Dir::new("header-cache");
    let table = table(&["src/app.c"], &[]);
    let first = prepare(root.path(), "app", &table, Some(&cache(&dir))).unwrap();
    assert_eq!(twice(&first), 42);
    let warm = cache(&dir);
    let again = prepare(root.path(), "app", &table, Some(&warm)).unwrap();
    assert_eq!(warm.log.lines(), ["cobj src/app.c hit", "nlib app hit"]);
    assert_eq!(again.objects, first.objects);
    let old_path = again.library.as_ref().unwrap().path().to_path_buf();
    root.write("src/ffi.h", "#define APP_FACTOR 3\n");
    let edited = cache(&dir);
    let after = prepare(root.path(), "app", &table, Some(&edited)).unwrap();
    assert_eq!(edited.log.lines(), ["cobj src/app.c miss", "nlib app miss"]);
    assert_eq!(twice(&after), 63);
    assert_ne!(after.library.as_ref().unwrap().path(), old_path);
    // The old library stays loaded and keeps its code.
    assert_eq!(twice(&first), 42);
}

/// D-944: a C object that defines a name the runtime exports is a tool
/// error before anything links or loads (plan §7 Q6 (4)'s text).
#[test]
fn native_cc_runtime_export_is_a_tool_error() {
    let export = cheby_runtime::symbols()
        .iter()
        .map(|(name, _)| *name)
        .find(|name| name.starts_with("cheby_io_"))
        .unwrap();
    let root = Dir::new("export");
    root.write(
        "src/clash.c",
        &format!("void {export}(void) {{}}\nint app_fine(void) {{ return 1; }}\n"),
    );
    let err = prepare(root.path(), "app", &table(&["src/clash.c"], &[]), None).unwrap_err();
    assert_eq!(
        err.message(),
        format!(
            "`src/clash.c` defines `{export}`, a name the Cheby runtime exports; give the C \
             function another name"
        )
    );
    // The wave-6 review's R-3: the names only the runtime archive exports
    // to executables are refused too, or `cheby build` would link the C
    // function in place of the runtime's.
    for export in [
        cheby_link::program::RT_MAIN,
        cheby_runtime::abi::sym::RUNTIME_ID_SYMBOL,
    ] {
        let root = Dir::new("export_archive");
        let definition = if export == cheby_link::program::RT_MAIN {
            "void cheby_rt_main(void) {}".to_owned()
        } else {
            data_named(export)
        };
        root.write(
            "src/clash.c",
            &format!(
                "#include <stdint.h>\n{definition}\nint64_t app_value(void) {{ return 21; }}\n"
            ),
        );
        let err = prepare(root.path(), "app", &table(&["src/clash.c"], &[]), None).unwrap_err();
        assert_eq!(
            err.message(),
            format!(
                "`src/clash.c` defines `{export}`, a name the Cheby runtime exports; give the C \
                 function another name"
            )
        );
    }
}

/// A package's DLL exports what its C code defines, but not `printf`, whose
/// copy `<stdio.h>` puts into the object, and of `winmm` the bound name
/// alone. The key of the library knows the names.
// @decisions: D-3167
#[cfg(windows)]
#[test]
fn native_shlib_exports_bound_names() {
    let root = Dir::new("exports");
    root.write(
        "src/app.c",
        "#include <stdio.h>\nint app_counter = 7;\n\
         int app_print(char *to) { return sprintf(to, \"%d\", app_counter); }\n",
    );
    let table = table(&["src/app.c"], &["winmm"]);
    let cache = cache(&root);
    let bound = |names: &[&str]| {
        let names = names.iter().map(|n| (*n).to_owned()).collect();
        let native =
            crate::native::prepare(root.path(), "app", &table, &names, Some(&cache)).unwrap();
        native.library.unwrap()
    };
    let one = bound(&["timeGetTime", "app_print", "no_such_name"]);
    for name in ["app_print", "app_counter", "timeGetTime"] {
        assert!(one.lookup(name).is_some(), "{name}");
    }
    for name in ["timeBeginPeriod", "sprintf", "printf", "no_such_name"] {
        assert!(one.lookup(name).is_none(), "{name}");
    }
    let two = bound(&["timeGetTime", "timeBeginPeriod"]);
    assert!(two.lookup("timeBeginPeriod").is_some());
    assert_ne!(one.path(), two.path());
}

/// The file of a loaded DLL cannot be replaced: writing the same bytes again
/// counts as done, and others are an error.
// @decisions: D-3168
#[cfg(windows)]
#[test]
fn native_shlib_of_a_loaded_dll_is_written_once() {
    let root = package("loaded", 2);
    let cache = cache(&root);
    let native = prepare(
        root.path(),
        "app",
        &table(&["src/app.c"], &[]),
        Some(&cache),
    )
    .unwrap();
    let path = native.library.as_ref().unwrap().path().to_path_buf();
    let bytes = std::fs::read(&path).unwrap();
    let dir = path.parent().unwrap();
    write_atomically(dir, &path, &bytes).unwrap();
    assert!(write_atomically(dir, &path, b"other").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(twice(&native), 42);
}

/// The C definition of data with the symbol `name`. `$` is no identifier
/// character in standard C, so the name is given as an assembler label, but
/// for `cl`, which has none and allows `$`.
fn data_named(name: &str) -> String {
    if cfg!(windows) {
        format!("const char {name}[1] = {{0}};")
    } else {
        format!(
            "const char cheby_data[1] __asm__(\"{}{name}\") = {{0}};",
            label_prefix()
        )
    }
}

/// The tool error of a C source `src/clash.c` that holds `definition`.
fn clash_error(definition: &str) -> String {
    let root = Dir::new("reserved");
    root.write(
        "src/clash.c",
        &format!("#include <stdint.h>\n{definition}\nint64_t app_value(void) {{ return 21; }}\n"),
    );
    prepare(root.path(), "app", &table(&["src/clash.c"], &[]), None)
        .unwrap_err()
        .message()
        .to_owned()
}

/// D-1201's text for `src/clash.c` defining `symbol`.
fn clash_text(symbol: &str) -> String {
    format!(
        "`src/clash.c` defines `{symbol}`, a name the Cheby runtime exports; give the C \
         function another name"
    )
}

/// D-1232, D-944, D-1201: a C object that defines
/// a name with the prefix `cheby_rt_` or `cb$` is the same tool error as
/// one that defines a runtime export, whether or not the runtime exports
/// that name today (`cb$` through [`data_named`]).
#[test]
fn native_cc_reserved_prefix_is_a_tool_error() {
    assert_eq!(
        clash_error("void cheby_rt_mine(void) {}"),
        clash_text("cheby_rt_mine")
    );
    assert_eq!(clash_error(&data_named("cb$mine")), clash_text("cb$mine"));
}

/// D-944, D-1204: `cheby.h`'s functions are runtime exports, so a C object
/// that defines one is the tool error too.
#[test]
fn native_cc_reserved_ffi_name_is_a_tool_error() {
    assert_eq!(
        clash_error("void *cheby_ffi_dup(void *v) { return v; }"),
        clash_text("cheby_ffi_dup")
    );
}

/// The prefix the platform's C compiler puts before a global symbol's
/// name: Mach-O's `_`.
fn label_prefix() -> &'static str {
    if cfg!(target_vendor = "apple") {
        "_"
    } else {
        ""
    }
}

/// D-942: a failed compile is a tool error that names the source and shows
/// the compiler's output; a failed link names the package (plan §7 Q6
/// (4)).
// @decisions: D-942
#[test]
fn native_cc_failures_are_tool_errors() {
    let root = Dir::new("failures");
    root.write("src/bad.c", "int broken( {\n");
    root.write(
        "src/undef.c",
        "int app_nowhere(int);\nint app_call(int n) { return app_nowhere(n); }\n",
    );
    let err = prepare(root.path(), "app", &table(&["src/bad.c"], &[]), None).unwrap_err();
    assert!(
        err.message().starts_with(&format!(
            "compiling `src/bad.c` with `{}` failed (",
            compiler_name()
        )) && err.message().contains("bad.c"),
        "{}",
        err.message()
    );
    let err = prepare(root.path(), "app", &table(&["src/undef.c"], &[]), None).unwrap_err();
    assert!(
        err.message().starts_with(&format!(
            "linking the native code of package `app` with `{}` failed (",
            compiler_name()
        )) && err.message().contains("app_nowhere"),
        "{}",
        err.message()
    );
}

/// The rendered diagnostics of `cheby check` of `root`, through `cache`.
fn check_text(root: &Path, cache: &Cache) -> String {
    let out = crate::check_cached(root, &crate::CheckOptions::default(), cache).unwrap();
    crate::render_diagnostics(
        &out.diagnostics,
        &out.sources,
        cheby_diag::Colors::default(),
        false,
    )
}

/// D-944: a package that binds a name the runtime exports gets E0055 from
/// the driver's check after resolution, once per binding, also when the
/// module's front record is a cache hit; a reserved prefix is reported
/// once, by resolution, and a free `cheby_` name is fine.
#[test]
fn e0055_runtime_exports_outside_std() {
    let root = Dir::new("e0055");
    root.write(
        "cheby.toml",
        "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\ncapabilities = [\"foreign\"]\n",
    );
    root.write(
        "src/main.cheby",
        "//! Reserved names.\n\n@external(native, \"cheby_io_println\")\npub fn say(text: String)\n\n\
         @external(native, \"cheby_app_free\")\npub fn free_name() -> Int\n\nfn main() {\n  Nil\n}\n",
    );
    let dir = Dir::new("e0055-cache");
    for round in ["cold", "warm"] {
        let cache = cache(&dir);
        let text = check_text(root.path(), &cache);
        if round == "warm" {
            // The module has no error of its own, so its record is a hit,
            // and E0055 comes from the driver's check over its externals.
            let lines = cache.log.lines();
            assert!(
                lines
                    .iter()
                    .any(|l| l.starts_with("front app") && l.ends_with(" hit")),
                "{lines:?}"
            );
        }
        assert_eq!(text.matches("error[E0055]").count(), 1, "{round}: {text}");
        assert!(
            text.contains(
                "error[E0055]: the native symbol `cheby_io_println` is reserved for the toolchain"
            ),
            "{round}: {text}"
        );
        assert!(
            text.contains(
                "= note: the Cheby runtime exports this symbol, so only the standard library may \
                 bind it"
            ),
            "{round}: {text}"
        );
        // Never E0054 against std's binding of the same symbol.
        assert!(!text.contains("E0054"), "{round}: {text}");
        assert!(!text.contains("cheby_app_free"), "{round}: {text}");
    }
    // A reserved prefix is resolution's E0055, reported once.
    root.write(
        "src/main.cheby",
        "//! A prefix.\n\n@external(native, \"cheby_rt_alloc\")\npub fn alloc(size: Int) -> Int\n\n\
         fn main() {\n  Nil\n}\n",
    );
    let text = check_text(root.path(), &cache(&dir));
    assert_eq!(text.matches("error[E0055]").count(), 1, "{text}");
    assert!(text.contains("symbols starting with `cheby_rt_`"), "{text}");
}

/// What a session prints, both streams in order.
#[derive(Default)]
struct Printed(String);

impl crate::session::Output for Printed {
    fn stdout(&mut self, text: &str) {
        self.0.push_str(text);
    }

    fn stderr(&mut self, text: &str) {
        self.0.push_str(text);
    }
}

/// D-712, D-941: in the REPL the package's C function runs; after a header
/// its C source includes changes, `:reload` loads a new library from a new
/// path and gives the module that binds it a new version, which calls the
/// new code; a function compiled before reaches the new version through
/// its slot, as after any `:reload` (D-626), while the old version's code
/// keeps the old library, which is never unloaded. A second `:reload` with
/// nothing changed loads nothing.
#[test]
fn native_pkg_repl_reload_loads_the_new_library() {
    use crate::session::{Session, SessionOptions, Start};
    let root = package("repl-reload", 2);
    root.write(
        "cheby.toml",
        "name = \"app\"\nversion = \"0.1.0\"\ntargets = [\"native\"]\n\n\
         [native]\nsources = [\"src/app.c\"]\n",
    );
    root.write(
        "src/doubling.cheby",
        "//! Doubling in C.\n\n/// Twice `n`, in C.\n@external(native, \"app_twice\")\n\
         pub fn twice(n: Int) -> Int\n",
    );
    root.write(
        "src/main.cheby",
        "//! The app.\n\nimport app::doubling\n\nfn main() {\n  let _ = doubling::twice(1)\n}\n",
    );
    let path = root.path().to_path_buf();
    let printed = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let options = SessionOptions {
                threads: Some(2),
                ..SessionOptions::default()
            };
            let Start::Ready(mut session, _) = Session::start(&path, options).unwrap() else {
                panic!("the session did not start");
            };
            let mut out = Printed::default();
            for entry in [
                "import app::doubling",
                "fn before() -> Int {\n  doubling::twice(21)\n}",
                "before()",
            ] {
                session.eval(entry, &mut out).unwrap();
            }
            std::fs::write(path.join("src/ffi.h"), "#define APP_FACTOR 3\n").unwrap();
            session.reload(&mut out).unwrap();
            for entry in ["doubling::twice(21)", "before()"] {
                session.eval(entry, &mut out).unwrap();
            }
            session.reload(&mut out).unwrap();
            out.0
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(
        printed,
        "42 : Int\nreloaded `app::doubling`\nreloaded `app`\n63 : Int\n63 : Int\n\
         no module changed\n"
    );
}

/// D-941: without a cache the library is still built and loaded, from a
/// temporary directory that is gone once it is open; a table that names
/// nothing loads nothing; a package that names only `libraries` gets the
/// forwarder alone.
#[test]
fn native_shlib_without_a_cache() {
    let root = package("no-cache", 2);
    let native = prepare(root.path(), "app", &table(&["src/app.c"], &[]), None).unwrap();
    assert_eq!(twice(&native), 42);
    // Windows keeps the file of a loaded DLL.
    assert_eq!(
        native.library.as_ref().unwrap().path().exists(),
        cfg!(windows)
    );
    let empty = prepare(root.path(), "app", &table(&[], &[]), None).unwrap();
    assert!(empty.library.is_none() && empty.objects.is_empty());
    let libs = prepare(root.path(), "app", &table(&[], &["m"]), None).unwrap();
    let library = libs.library.as_ref().unwrap();
    assert!(library.lookup(cheby_link::shlib::FFI_TABLE).is_some());
    // A DLL answers for its own exports alone, and `m` is the C runtime there,
    // which the resolver finds in the process (D-3166).
    assert_eq!(library.lookup("cbrt").is_some(), !cfg!(windows));
    assert_eq!(libs.libraries, ["m"]);
}
