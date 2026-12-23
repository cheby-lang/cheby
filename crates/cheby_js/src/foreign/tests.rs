//! Tests of collecting hand-written files. They use directories on disk,
//! since the rules about links and packages are rules about paths.

use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// A directory that is removed at the end of its test.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("cheby-js-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Writes files, each given by its path and its text.
    pub(crate) fn write(&self, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The files of the repository, which `cheby` embeds.
pub(crate) fn repository(place: &str) -> Option<String> {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    std::fs::read_to_string(root.join(place)).ok()
}

fn embedded(place: &str) -> Option<String> {
    let text = match place {
        "runtime-js/ffi.mjs" => "export const some = (v) => v;\n",
        "runtime-js/rt.mjs" => "export const $dup = 1;\n",
        "std/json/decode.mjs" => {
            "import { $dup } from \"../../runtime-js/rt.mjs\";\nexport const f = $dup;\n"
        }
        "std/bad.mjs" => "import { x } from \"./gone.mjs\";\n",
        _ => return None,
    };
    Some(text.to_owned())
}

/// The package `geo` in `dir`.
pub(crate) fn package(files: &mut Files<'_>, dir: &Path) {
    files
        .add_package(Package {
            dir: "geo".to_owned(),
            root: dir.to_owned(),
            shown: String::new(),
        })
        .unwrap();
}

/// Adds `"./main.mjs"` with the export `f` to the package of `sources`, and
/// gives `f` the files and the result.
fn collect<T>(
    sources: &[(&str, &str)],
    f: impl FnOnce(&Files<'_>, Result<Target, Error>) -> T,
) -> T {
    let dir = Scratch::new();
    dir.write(sources);
    let mut files = Files::new(&embedded);
    package(&mut files, &dir.0);
    let found = files.external("geo", "./main.mjs", "f");
    f(&files, found)
}

/// The message of the error that `sources` give.
fn refused(sources: &[(&str, &str)]) -> String {
    collect(sources, |_, found| found.unwrap_err().to_string())
}

fn places(files: &Files<'_>) -> Vec<String> {
    files.iter().map(|(place, _)| place.to_owned()).collect()
}

// @decisions: D-2258
#[test]
fn static_imports_are_followed() {
    collect(
        &[
            (
                "src/main.mjs",
                "import { g } from './sub/a.mjs';\nimport fs from \"node:fs\";\nexport const f = g;\n",
            ),
            (
                "src/sub/a.mjs",
                "export * from '../b.mjs';\nimport 'left-pad';\n",
            ),
            ("src/b.mjs", "export { g } from './c.js'"),
            ("src/c.js", "export class g {}"),
            ("src/unused.mjs", "syntax error"),
        ],
        |files, found| {
            assert_eq!(found, Ok(Target::File("geo/main.mjs".to_owned())));
            assert_eq!(
                places(files),
                ["geo/b.mjs", "geo/c.js", "geo/main.mjs", "geo/sub/a.mjs"]
            );
            for (place, file) in files.iter() {
                assert_eq!(files.output(place).as_deref(), Some(&*file.text), "{place}");
                assert!(!file.own);
            }
            assert_eq!(files.get("geo/sub/a.mjs").unwrap().shown, "src/sub/a.mjs");
        },
    );
}

// @decisions: D-2258
#[test]
fn only_the_specifier_of_the_helpers_is_rewritten() {
    let text = "#!/usr/bin/env node\r\n/* é */ import {some} from 'cheby:ffi' // why\r\n\texport const f = () => import(`cheby:ffi`);";
    collect(
        &[("src/sub/x.mjs", ""), ("src/main.mjs", text)],
        |files, found| {
            found.unwrap();
            assert_eq!(
                files.output("geo/main.mjs").unwrap(),
                text.replace("'cheby:ffi'", "\"../runtime-js/ffi.mjs\"")
                    .replace("`cheby:ffi`", "\"../runtime-js/ffi.mjs\"")
            );
            assert_eq!(places(files), ["geo/main.mjs", "runtime-js/ffi.mjs"]);
        },
    );
}

// @decisions: D-2300
#[test]
fn a_file_outside_src_stays_in_the_package_directory() {
    collect(
        &[
            ("src/main.mjs", "export { f } from \"../js/a.mjs\";"),
            (
                "js/a.mjs",
                "import { b } from \"./b.mjs\";\nimport { c } from \"../src/c.mjs\";\nexport const f = b + c;",
            ),
            ("js/b.mjs", "export const b = 1;"),
            ("src/c.mjs", "export const c = 1;"),
        ],
        |files, found| {
            found.unwrap();
            assert_eq!(
                places(files),
                [
                    "geo/$root/js/a.mjs",
                    "geo/$root/js/b.mjs",
                    "geo/c.mjs",
                    "geo/main.mjs"
                ]
            );
            assert_eq!(
                files.output("geo/main.mjs").unwrap(),
                "export { f } from \"./$root/js/a.mjs\";"
            );
            assert_eq!(
                files.output("geo/$root/js/a.mjs").unwrap(),
                "import { b } from \"./b.mjs\";\nimport { c } from \"../../c.mjs\";\nexport const f = b + c;"
            );
        },
    );
}

#[cfg(unix)]
// @decisions: D-2300
#[test]
fn a_linked_file_is_one_module() {
    let dir = Scratch::new();
    dir.write(&[
        (
            "src/main.mjs",
            "import './link.mjs';\nimport './real.mjs';\nexport const f = 1;",
        ),
        ("src/real.mjs", "export {};"),
    ]);
    std::os::unix::fs::symlink("real.mjs", dir.0.join("src/link.mjs")).unwrap();
    let mut files = Files::new(&embedded);
    package(&mut files, &dir.0);
    files.external("geo", "./main.mjs", "f").unwrap();
    assert_eq!(places(&files), ["geo/main.mjs", "geo/real.mjs"]);
    assert_eq!(
        files.output("geo/main.mjs").unwrap(),
        "import \"./real.mjs\";\nimport './real.mjs';\nexport const f = 1;"
    );
}

#[cfg(unix)]
// @decisions: D-2258
#[test]
fn a_link_out_of_the_package_is_an_error() {
    let (dir, other) = (Scratch::new(), Scratch::new());
    other.write(&[("x.mjs", "")]);
    dir.write(&[("src/main.mjs", "import './x.mjs';\nexport const f = 1;")]);
    std::os::unix::fs::symlink(other.0.join("x.mjs"), dir.0.join("src/x.mjs")).unwrap();
    let mut files = Files::new(&embedded);
    package(&mut files, &dir.0);
    let error = files.external("geo", "./main.mjs", "f").unwrap_err();
    assert_eq!(
        error.to_string(),
        "src/main.mjs:1:8: `./x.mjs` leaves the package, whose build can only copy its own files"
    );
}

// @decisions: D-2258, D-2299, D-2300
#[test]
fn a_wrong_import_is_an_error_at_its_place() {
    let dir = Scratch::new();
    dir.write(&[
        ("out.mjs", ""),
        ("geo/src/main.mjs", "/* é */ import \"../../out.mjs\";"),
    ]);
    let mut files = Files::new(&embedded);
    package(&mut files, &dir.0.join("geo"));
    assert_eq!(
        files
            .external("geo", "./main.mjs", "f")
            .unwrap_err()
            .to_string(),
        "src/main.mjs:1:16: `../../out.mjs` leaves the package, whose build can only copy its own files"
    );

    assert_eq!(
        refused(&[(
            "src/main.mjs",
            "export const f = 1;\nimport './a/../gone.mjs';"
        )]),
        "src/main.mjs:2:8: there is no file `src/gone.mjs`"
    );
    assert_eq!(
        refused(&[("src/main.mjs", "import '../../nowhere/b.mjs';")]),
        "src/main.mjs:1:8: `../../nowhere/b.mjs` leaves the package, whose build can only copy its own files"
    );
    assert_eq!(
        refused(&[("src/main.mjs", "import './sub';"), ("src/sub/a.mjs", "")]),
        "src/main.mjs:1:8: `src/sub` is not a file"
    );
    assert_eq!(
        refused(&[("src/main.mjs", "import './a.mjs?x';"), ("src/a.mjs", "")]),
        "src/main.mjs:1:8: `./a.mjs?x` has a `?`, and an import of a file is its plain path"
    );
    for (specifier, mark) in [
        ("./a.mjs#x", "#"),
        ("./a%2e.mjs", "%"),
        ("./s\\\\a.mjs", "\\"),
    ] {
        let message = refused(&[
            ("src/main.mjs", &*format!("import '{specifier}';")),
            ("src/a.mjs", ""),
        ]);
        assert!(
            message.ends_with(&format!(
                "has a `{mark}`, and an import of a file is its plain path"
            )),
            "{message}"
        );
    }
    assert_eq!(
        refused(&[("src/main.mjs", "import 'cheby:io';")]),
        "src/main.mjs:1:8: there is no module `cheby:io`: the only one that `cheby` has for foreign code is `cheby:ffi`"
    );
    assert_eq!(
        refused(&[
            ("src/main.mjs", "import './a.cheby.mjs';"),
            ("src/a.cheby.mjs", "")
        ]),
        "src/main.mjs:1:8: `src/a.cheby.mjs` cannot be imported, because names that end in `.cheby.mjs` are kept for compiled modules"
    );
}

#[test]
fn a_syntax_error_has_its_place() {
    let message = refused(&[("src/main.mjs", "export const f = 1;\nlet a;\nlet a;\n")]);
    assert!(
        message.starts_with("src/main.mjs:2:5: syntax error: "),
        "{message}"
    );
    let message = refused(&[("src/main.mjs", "export const f = (;\n")]);
    assert!(
        message.starts_with("src/main.mjs:1:19: syntax error: "),
        "{message}"
    );
}

#[test]
fn a_missing_export_is_an_error() {
    assert_eq!(
        refused(&[(
            "src/main.mjs",
            "export const g = 1;\nexport { g as 'h h', g as i };"
        )]),
        "`src/main.mjs` does not export `f`. It exports `g`, `h h` and `i`"
    );
    assert_eq!(
        refused(&[("src/main.mjs", "export function g() {}")]),
        "`src/main.mjs` does not export `f`. Its only export is `g`"
    );
    assert_eq!(
        refused(&[("src/main.mjs", "const f = 1;")]),
        "`src/main.mjs` does not export `f`, and it exports nothing"
    );
    // In an import between files too, which a host would find only when it
    // loads the program.
    assert_eq!(
        refused(&[
            (
                "src/main.mjs",
                "import {\n  a,\n  b as c,\n} from './a.mjs';\nexport const f = 1;"
            ),
            ("src/a.mjs", "export const a = 1;"),
        ]),
        "src/main.mjs:3:3: `src/a.mjs` does not export `b`. Its only export is `a`"
    );
}

#[test]
fn exports_are_found_through_other_files() {
    for main in [
        "export { x as f } from './a.mjs';",
        "export * from './b.mjs';",
        "export * as f from './a.mjs';",
        "export const { y: [f = 1] } = { y: [] };",
        "export class f {}",
        "export async function* f() {}",
        "let f; export { f };",
        // What a host module exports, only the host knows.
        "export * from 'left-pad';",
    ] {
        collect(
            &[
                ("src/main.mjs", main),
                ("src/a.mjs", "export const x = 1;"),
                // A cycle, which a directory build may have.
                (
                    "src/b.mjs",
                    "export * from './main.mjs';\nexport const f = 1;",
                ),
            ],
            |_, found| {
                found.unwrap_or_else(|e| panic!("{main}: {e}"));
            },
        );
    }
    // `export *` has no default export.
    let dir = Scratch::new();
    dir.write(&[
        ("src/main.mjs", "export * from './a.mjs';"),
        ("src/a.mjs", "export default 1;"),
    ]);
    let mut files = Files::new(&embedded);
    package(&mut files, &dir.0);
    assert!(files.external("geo", "./a.mjs", "default").is_ok());
    assert!(files.external("geo", "./main.mjs", "default").is_err());
}

// @decisions: D-2300
#[test]
fn a_file_that_is_no_module_is_copied() {
    collect(
        &[
            (
                "src/main.mjs",
                "import data from './data.json' with { type: 'json' };\nexport const f = data;",
            ),
            ("src/data.json", "{ \"a\": 1 }"),
        ],
        |files, found| {
            found.unwrap();
            assert_eq!(files.output("geo/data.json").unwrap(), "{ \"a\": 1 }");
        },
    );
}

// @decisions: D-2300
#[test]
fn a_dynamic_import_is_followed_when_its_file_is_there() {
    let main =
        "export const f = async (x) => [await import('./a.mjs'), import('./gone.mjs'), import(x)];";
    collect(
        &[("src/main.mjs", main), ("src/a.mjs", "export {};")],
        |files, found| {
            found.unwrap();
            assert_eq!(places(files), ["geo/a.mjs", "geo/main.mjs"]);
            assert_eq!(files.output("geo/main.mjs").unwrap(), main);
        },
    );
}

#[test]
fn an_external_names_embedded_files_and_host_modules() {
    let mut files = Files::new(&embedded);
    assert_eq!(
        files.external("std/json", "./decode.mjs", "f"),
        Ok(Target::File("std/json/decode.mjs".to_owned()))
    );
    assert_eq!(places(&files), ["runtime-js/rt.mjs", "std/json/decode.mjs"]);
    assert!(files.get("std/json/decode.mjs").unwrap().own);
    assert_eq!(
        files.external("geo", "node:fs", "readFileSync"),
        Ok(Target::Host("node:fs".to_owned()))
    );
    assert_eq!(
        files.external("geo", "cheby:ffi", "some"),
        Ok(Target::File(FFI_FILE.to_owned()))
    );
    assert_eq!(
        files
            .external("std", "./bad.mjs", "f")
            .unwrap_err()
            .to_string(),
        "std/bad.mjs:1:19: `cheby` has no file `std/gone.mjs`"
    );
    assert_eq!(
        files.add_embedded("std/none.mjs").unwrap_err().to_string(),
        "`cheby` has no file `std/none.mjs`"
    );
}

#[test]
fn specifiers_lead_from_place_to_place() {
    assert_eq!(relative("geo/sub", "geo/sub/a.mjs"), "./a.mjs");
    assert_eq!(
        relative("geo/sub", "runtime-js/ffi.mjs"),
        "../../runtime-js/ffi.mjs"
    );
    assert_eq!(relative("", "geo/a#b%.mjs"), "./geo/a%23b%25.mjs");
    assert_eq!(resolve("geo/sub", "../a.mjs").as_deref(), Some("geo/a.mjs"));
    assert_eq!(resolve("geo", "../../a.mjs"), None);
}
