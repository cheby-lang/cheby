//! Tests of `--bundle` and `--minify`. Most join files of a package, run the
//! bundle under the hosts and compare what it prints.
//!
//! Node must be on `PATH`. Bun runs the same tests when it is there.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use oxc_sourcemap::SourceMapBuilder;

use super::*;
use crate::foreign::tests::{Scratch, package, repository};

/// The runtime's files that every bundle has, in a form that a test can
/// read, and one that shows what is left out.
fn embedded(place: &str) -> Option<String> {
    let text = match place {
        "runtime-js/entry.mjs" | "runtime-js/host.mjs" => return repository(place),
        "runtime-js/program.mjs" => "export const finish = () => {};\n",
        "runtime-js/ffi.mjs" => "export const some = (v) => [v];\n",
        "runtime-js/rt.mjs" => {
            "// The header.\n\nimport { helper, spare } from \"./more.mjs\";\nimport { hidden } from \"./unused.mjs\";\n\nexport class $A {}\nclass B {}\nconst $tag = (c, n) => {\n  c.prototype.n = helper(n);\n};\n$tag($A, \"a\");\n$tag(B, \"b\");\nB.prototype.x = 1;\nexport { B as $B };\nconst table = [];\nfor (let i = 0; i < 3; i++) table.push(i);\nexport const $sum = () => table.reduce((a, b) => a + b);\nexport const $spare = () => spare + hidden;\nexport const $new = () => new $A().n;\nexport const $isStackOverflow = () => false;\n"
        }
        "runtime-js/more.mjs" => {
            "export const helper = (n) => `<${n}>`;\nexport const spare = 1;\nglobalThis.more = true;\n"
        }
        "runtime-js/unused.mjs" => "globalThis.unused = true;\nexport const hidden = 1;\n",
        _ => return None,
    };
    Some(text.to_owned())
}

/// An import of the file `place` of the package under `local`.
fn import(place: &str, name: &str, local: &str) -> Import {
    Import {
        from: Target::File(place.to_owned()),
        what: What::Name(name.to_owned()),
        local: local.to_owned(),
    }
}

/// Joins the package's `sources` with the program `text`.
fn join_files(
    sources: &[(&str, &str)],
    text: &str,
    imports: &[Import],
    options: Options,
) -> Result<Bundle, Vec<Error>> {
    let dir = Scratch::new();
    dir.write(sources);
    let mut files = Files::new(&embedded);
    package(&mut files, &dir.0);
    for import in imports {
        match (&import.from, &import.what) {
            (Target::File(place), What::Name(name)) => {
                if let Some(rest) = place.strip_prefix("geo/") {
                    files
                        .external("geo", &format!("./{rest}"), name)
                        .map_err(|e| vec![e])?;
                } else {
                    files.add_embedded(place).map_err(|e| vec![e])?;
                }
            }
            (Target::File(place), What::All) => files.add_embedded(place).map_err(|e| vec![e])?,
            (Target::Host(_), _) => {}
        }
    }
    let program = Program {
        text,
        map: None,
        imports: imports.to_vec(),
        run: "run",
    };
    bundle(&mut files, &program, options)
}

/// The output of `host` for the module at `path`.
fn output(host: &str, path: &Path) -> String {
    let out = Command::new(host)
        .arg(path)
        .output()
        .unwrap_or_else(|e| panic!("{host} must be on PATH: {e}"));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "{host} failed with {}\n{text}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    text
}

/// The hosts of this machine.
fn hosts() -> Vec<&'static str> {
    let bun = Command::new("bun").arg("--version").output().is_ok();
    if bun {
        vec!["node", "bun"]
    } else {
        vec!["node"]
    }
}

/// A program whose `run` prints `value`.
fn printing(value: &str) -> String {
    format!("const run = async () => {{\n  console.log(String({value}));\n  return 0;\n}};\n")
}

/// Joins, plain and minified, runs both under every host, and checks that
/// they print `expected`. Returns the plain text.
fn prints(sources: &[(&str, &str)], imports: &[Import], value: &str, expected: &str) -> String {
    let dir = Scratch::new();
    let mut plain = String::new();
    for minify in [false, true] {
        let options = Options { map: false, minify };
        let bundle = join_files(sources, &printing(value), imports, options)
            .unwrap_or_else(|e| panic!("{e:?}"));
        let path = dir.0.join(format!("{minify}.mjs"));
        std::fs::write(&path, &bundle.text).unwrap();
        for host in hosts() {
            let out = output(host, &path);
            assert_eq!(out.trim_end(), expected, "{host}\n{}", bundle.text);
        }
        if !minify {
            plain = bundle.text;
        }
    }
    plain
}

/// The errors that the package's `main.mjs` gives.
fn refused(sources: &[(&str, &str)]) -> Vec<String> {
    let imports = [import("geo/main.mjs", "f", "geo$f")];
    join_files(sources, &printing("geo$f"), &imports, Options::default())
        .unwrap_err()
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn every_allowed_form_runs() {
    let text = prints(
        &[
            (
                "src/main.mjs",
                "#!/usr/bin/env node\n/*! A licence. */\n\"use strict\";\nimport { a, b as c } from \"./a.mjs\";\nimport * as all from \"./a.mjs\";\nimport def from \"./a.mjs\";\nimport \"./effect.mjs\";\nimport { some } from \"cheby:ffi\";\nimport { basename } from \"node:path\";\nimport path, * as whole from \"node:path\";\nexport const f = () => [a, c(), def, all.a, all[\"x y\"], Object.keys(all), some(1), basename(\"/q/r\"), path.posix.sep, whole.posix.sep, globalThis.order].join();\n//# sourceMappingURL=main.mjs.map\n",
            ),
            (
                "src/a.mjs",
                "export const a = 1;\nexport function b() { return inner; }\nexport class K {}\nexport async function* g() {}\nexport const { p: [d] } = { p: [4] };\nlet inner = 2;\nconst z = 3;\nexport { z as default, z as \"x y\" };\n",
            ),
            ("src/effect.mjs", "globalThis.order = \"effect\";\n"),
        ],
        &[import("geo/main.mjs", "f", "geo$f")],
        "geo$f()",
        "1,2,3,1,3,K,a,b,d,default,g,x y,1,r,/,/,effect",
    );
    assert!(!text.contains("#!/usr"), "{text}");
    assert!(!text.contains("sourceMappingURL"), "{text}");
    assert!(text.contains("A licence"), "{text}");
}

#[test]
fn a_refused_form_is_an_error_at_its_place() {
    for (text, expected) in [
        (
            "export let f = 1;",
            "1:1: an exported `let` cannot be bundled: export a `const`, or a function that returns the value",
        ),
        (
            "export var f = 1;",
            "1:1: an exported `var` cannot be bundled: export a `const`, or a function that returns the value",
        ),
        (
            "let f = 1;\nexport { f };",
            "2:10: an exported `let` cannot be bundled: export a `const`, or a function that returns the value",
        ),
        (
            "export function f() {}\nf = 2;",
            "1:1: the export `f`, which the file assigns to, cannot be bundled: export a function that returns the value",
        ),
        (
            "export const f = 1;\nexport * from \"./a.mjs\";",
            "2:1: `export * from` cannot be bundled: import the names, then export them with `export { … }`",
        ),
        (
            "export * as f from \"./a.mjs\";",
            "1:1: `export * from` cannot be bundled: import the names, then export them with `export { … }`",
        ),
        (
            "export { a as f } from \"./a.mjs\";",
            "1:1: `export { … } from` cannot be bundled: import the names, then export them with `export { … }`",
        ),
        (
            "export const f = 1;\nexport default f;",
            "2:1: `export default` cannot be bundled: give the value a name and export that",
        ),
        (
            "export const f = () => 1;\n  await f();",
            "2:3: a top-level `await` cannot be bundled: wait inside a function, such as an `@async` one",
        ),
        (
            "export const f = 1;\nfor await (const x of []) f;",
            "2:1: a top-level `await` cannot be bundled: wait inside a function, such as an `@async` one",
        ),
        (
            "export const f = () => import.meta.url;",
            "1:24: `import.meta` cannot be bundled: the files of a bundle have no place of their own",
        ),
        (
            "export const f = () => import(\"./a.mjs\");",
            "1:24: an `import()` of `./a.mjs` cannot be bundled: use a static `import`",
        ),
        (
            "export const f = () => import(`cheby:ffi`);",
            "1:24: an `import()` of `cheby:ffi` cannot be bundled: use a static `import`",
        ),
        (
            "import x from \"left-pad/x.json\" with { type: \"json\" };\nexport const f = x;",
            "1:1: an `import` with attributes cannot be bundled: put the data in an `.mjs` file",
        ),
    ] {
        let found = refused(&[("src/main.mjs", text), ("src/a.mjs", "export const a = 1;")]);
        assert_eq!(found, [format!("src/main.mjs:{expected}")], "{text}");
    }
}

#[test]
fn every_error_is_reported_at_once() {
    let found = refused(&[
        (
            "src/main.mjs",
            "import \"./a.mjs\";\nexport let f = import.meta;",
        ),
        ("src/a.mjs", "await 1;"),
    ]);
    let places: Vec<_> = found
        .iter()
        .map(|e| e.split(": ").next().unwrap())
        .collect();
    assert_eq!(
        places,
        ["src/a.mjs:1:1", "src/main.mjs:2:1", "src/main.mjs:2:16"]
    );
}

/// D-2300: a bundle takes only JavaScript files.
// @decisions: D-2300
#[test]
fn a_file_that_is_not_javascript_is_an_error() {
    let found = refused(&[
        (
            "src/main.mjs",
            "import data from \"./data.json\";\nexport const f = data;",
        ),
        ("src/data.json", "1"),
    ]);
    assert_eq!(
        found,
        ["`src/data.json` cannot be bundled: only `.mjs` and `.js` files can"]
    );
}

#[test]
fn an_import_cycle_is_an_error() {
    let found = refused(&[
        ("src/main.mjs", "import \"./a.mjs\";\nexport const f = 1;"),
        ("src/a.mjs", "import \"./b.mjs\";"),
        ("src/b.mjs", "\nimport \"./a.mjs\";"),
    ]);
    assert_eq!(
        found,
        [
            "src/b.mjs:2:8: an import cycle cannot be bundled: `src/a.mjs` imports `src/b.mjs` imports `src/a.mjs`"
        ]
    );
}

#[test]
fn names_of_different_files_do_not_meet() {
    prints(
        &[
            // `value` is a name of its own here, and `v` the other file's.
            (
                "src/main.mjs",
                "import { value as v } from \"./a.mjs\";\nimport process from \"./b.mjs\";\nimport { sep } from \"./c.mjs\";\nconst value = \"main\";\nexport const f = () => [value, v, process, sep].join();\n",
            ),
            ("src/a.mjs", "export const value = \"a\";\n"),
            // `process` is the host's in this file.
            (
                "src/b.mjs",
                "const text = typeof process.argv;\nexport { text as default };\n",
            ),
            (
                "src/c.mjs",
                "import { posix as value } from \"node:path\";\nimport { posix as process } from \"node:path\";\nexport const sep = value.sep + process.sep;\n",
            ),
        ],
        &[import("geo/main.mjs", "f", "geo$f")],
        "geo$f()",
        "main,a,object,//",
    );
}

#[test]
fn imports_of_the_program_are_merged_with_those_of_files() {
    let host = |what: What, local: &str| Import {
        from: Target::Host("node:path".to_owned()),
        what,
        local: local.to_owned(),
    };
    let text = prints(
        &[(
            "src/main.mjs",
            "import { posix } from \"node:path\";\nimport \"node:fs\";\nexport const f = () => posix.sep;\nexport { f as g };\n",
        )],
        &[
            import("geo/main.mjs", "f", "geo$f"),
            // One function under two names.
            import("geo/main.mjs", "g", "geo$g"),
            host(What::Name("posix".to_owned()), "geo$posix"),
            host(What::Name("default".to_owned()), "geo$path"),
            host(What::All, "geo$all"),
        ],
        "[geo$f(), geo$g === geo$f, geo$posix.sep, geo$path.posix.sep, geo$all.posix.sep].join()",
        "/,true,/,/,/",
    );
    assert_eq!(text.matches("from \"node:path\"").count(), 2, "{text}");
    assert_eq!(text.matches("import \"node:fs\"").count(), 1, "{text}");
}

#[test]
fn a_statement_without_its_semicolon_still_ends() {
    prints(
        &[(
            "src/main.mjs",
            "const list = []\nconst f = (x) => (list.push(x), list)\nexport { f }\n;[1, 2].forEach(f)\nconst g = f\nexport { g }\n(3, f)(4)",
        )],
        &[import("geo/main.mjs", "f", "geo$f")],
        "geo$f(5)",
        "1,2,4,5",
    );
}

#[test]
fn what_the_runtime_has_and_nobody_uses_is_left_out() {
    let text = prints(
        &[],
        &[
            import("runtime-js/rt.mjs", "$new", "$new"),
            import("runtime-js/rt.mjs", "$sum", "$sum"),
        ],
        "[$new(), $sum(), globalThis.more, globalThis.unused].join()",
        "<a>,3,true,",
    );
    for gone in [
        "$spare",
        "class B",
        "\"b\"",
        "prototype.x",
        "hidden",
        "spare",
        "The header",
    ] {
        assert!(!text.contains(gone), "{gone}\n{text}");
    }
    // A changed class keeps what changes it, also when only its export is
    // used.
    prints(
        &[],
        &[import("runtime-js/rt.mjs", "$B", "$B")],
        "new $B().n + new $B().x",
        "<b>1",
    );
}

#[test]
fn a_package_file_is_taken_whole() {
    let text = prints(
        &[(
            "src/main.mjs",
            "import { sep } from \"node:path\";\nconst unused = (globalThis.seen = 1);\nexport const f = () => globalThis.seen;\nexport const other = 1;\n",
        )],
        &[import("geo/main.mjs", "f", "geo$f")],
        "geo$f()",
        "1",
    );
    assert!(
        text.contains("import { sep } from \"node:path\";"),
        "{text}"
    );
    assert!(text.contains("const other = 1;"), "{text}");
}

// @decisions: D-2296
#[test]
fn only_the_host_s_entry_starts_the_program() {
    let dir = Scratch::new();
    for minify in [false, true] {
        let options = Options { map: false, minify };
        let bundle = join_files(&[], &printing("\"ran\""), &[], options).unwrap();
        std::fs::write(dir.0.join("app.mjs"), &bundle.text).unwrap();
        // The launcher of a process manager, which names its program in
        // `argv` and imports it.
        dir.write(&[
            (
                "user.mjs",
                "import { run } from \"./app.mjs\";\nconsole.log(\"user\");\nconsole.log(await run());\n",
            ),
            (
                "launcher.mjs",
                "const { fileURLToPath } = process.getBuiltinModule(\"url\");\nprocess.argv[1] = fileURLToPath(new URL(\"./app.mjs\", import.meta.url));\nawait import(\"./app.mjs\");\n",
            ),
        ]);
        for host in hosts() {
            assert_eq!(output(host, &dir.0.join("app.mjs")), "ran\n", "{host}");
            assert_eq!(
                output(host, &dir.0.join("user.mjs")),
                "user\nran\n0\n",
                "{host}"
            );
            assert_eq!(output(host, &dir.0.join("launcher.mjs")), "ran\n", "{host}");
        }
    }
}

/// The places of every hand-written file of the runtime and of std.
fn all_places() -> Vec<String> {
    fn walk(root: &Path, dir: &str, places: &mut Vec<String>) {
        for entry in std::fs::read_dir(root.join(dir)).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let place = format!("{dir}/{name}");
            if entry.file_type().unwrap().is_dir() {
                // The runtime's own tests are no part of a program.
                if name != "tests" {
                    walk(root, &place, places);
                }
            } else if name == "testwatch.mjs" {
                // A thread of its own runs it, and no program imports it.
            } else if entry.path().extension().is_some_and(|e| e == "mjs") {
                places.push(place);
            }
        }
    }
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut places = Vec::new();
    for dir in ["runtime-js", "std"] {
        walk(root, dir, &mut places);
    }
    places.sort();
    places
}

#[test]
fn the_runtime_and_std_can_be_bundled() {
    let places = all_places();
    assert!(places.len() > 20, "{places:?}");
    let mut files = Files::new(&repository);
    let mut imports = Vec::new();
    let mut items = Vec::new();
    for (i, place) in places.iter().enumerate() {
        files
            .add_embedded(place)
            .unwrap_or_else(|e| panic!("{place}: {e}"));
        imports.push(Import {
            from: Target::File(place.clone()),
            what: What::All,
            local: format!("all${i}"),
        });
        items.push(format!("all${i}"));
    }
    let text = printing(&format!("[{}].length", items.join(", ")));
    let program = Program {
        text: &text,
        map: None,
        imports,
        run: "run",
    };
    let dir = Scratch::new();
    for minify in [false, true] {
        let options = Options { map: true, minify };
        let bundle = bundle(&mut files, &program, options).unwrap_or_else(|e| panic!("{e:#?}"));
        let path = dir.0.join("all.mjs");
        std::fs::write(&path, bundle.text).unwrap();
        for host in hosts() {
            assert_eq!(output(host, &path), format!("{}\n", places.len()));
        }
    }
}

/// A bundle with one export of a file has every declaration that the export
/// needs: no name is free in it that is bound in the files.
#[test]
fn nothing_that_an_export_needs_is_left_out() {
    let mut files = Files::new(&repository);
    for place in all_places() {
        files.add_embedded(&place).unwrap();
    }
    let mut globals = std::collections::BTreeSet::new();
    let mut exports = Vec::new();
    for (place, file) in files.iter() {
        let module = module::analyse(&file.text).unwrap_or_else(|_| panic!("{place}"));
        globals.extend(module.globals);
        exports.extend(module.exports.into_keys().map(|n| (place.to_owned(), n)));
    }
    globals.insert("console".to_owned());
    let text = printing("one$");
    let dir = Scratch::new();
    let mut all = String::new();
    for (i, (place, name)) in exports.iter().enumerate() {
        let program = Program {
            text: &text,
            map: None,
            imports: vec![import(place, name, "one$")],
            run: "run",
        };
        let bundle = bundle(&mut files, &program, Options::default()).unwrap();
        let (_, free) = outline(&bundle.text).unwrap_or_else(|_| panic!("{place} {name}"));
        let lost: Vec<_> = free.difference(&globals).collect();
        assert!(lost.is_empty(), "`{name}` of {place} lacks {lost:?}");
        std::fs::write(dir.0.join(format!("{i}.mjs")), bundle.text).unwrap();
        writeln!(all, "await import(\"./{i}.mjs\");").unwrap();
    }
    // Each also loads, so nothing is used before it is there.
    all.push_str("console.log(\"loaded\");\n");
    std::fs::write(dir.0.join("all.mjs"), all).unwrap();
    for host in hosts() {
        assert_eq!(output(host, &dir.0.join("all.mjs")), "loaded\n", "{host}");
    }
}

/// A map from the program's text to `main.cheby`, word by word.
fn program_map(text: &str) -> OwnedSourceMap {
    let mut builder = SourceMapBuilder::default();
    let source = builder.add_source_and_content("src/main.cheby", "fn main() { fail() }\n");
    for (line, column) in text
        .lines()
        .zip(0_u32..)
        .filter_map(|(l, n)| Some((n, u32::try_from(l.find("boom(")?).unwrap())))
    {
        builder.add_token(line, column, 0, 12, Some(source), None);
    }
    builder.into_owned_sourcemap()
}

/// The source, line and column, from 0, that `map` gives for the byte `at` of
/// `text`.
fn original(text: &str, map: &SourceMap<'_>, at: usize) -> (String, u32, u32) {
    let (before, _) = text.split_at(at);
    let line = u32::try_from(before.matches('\n').count()).unwrap();
    let last = before.rsplit('\n').next().unwrap();
    let column = u32::try_from(last.encode_utf16().count()).unwrap();
    let table = map.generate_lookup_table();
    let token = map.lookup_token(&table, line, column).unwrap();
    let source = map.get_source(token.get_source_id().unwrap()).unwrap();
    (source.to_owned(), token.get_src_line(), token.get_src_col())
}

#[test]
fn source_maps_lead_to_every_source() {
    let dir = Scratch::new();
    let main = "import { $new } from \"./b.mjs\";\n\n/* a long\n   comment */ export const f = (x) => {\n  const é = \"😀\"; if (x) throw new TypeError(\"marker\" + $new + é);\n};\n";
    dir.write(&[
        ("src/main.mjs", main),
        ("src/b.mjs", "export const $new = 1;\n"),
    ]);
    let text = "const run = async () => {\n  return boom(1);\n};\nconst boom = (x) => geo$f(x);\n";
    let map = program_map(text);
    for minify in [false, true] {
        let mut files = Files::new(&embedded);
        package(&mut files, &dir.0);
        files.external("geo", "./main.mjs", "f").unwrap();
        let program = Program {
            text,
            map: Some(&map),
            imports: vec![import("geo/main.mjs", "f", "geo$f")],
            run: "run",
        };
        let options = Options { map: true, minify };
        let bundle = bundle(&mut files, &program, options).unwrap();
        // Through the text of the map, as a host reads it.
        let json = bundle.map.unwrap().to_json_string();
        let map = SourceMap::from_json_string(&json).unwrap();
        let thrown = bundle.text.find("TypeError(").unwrap();
        assert_eq!(
            original(&bundle.text, &map, thrown),
            ("src/main.mjs".to_owned(), 4, 35)
        );
        // The call `boom(1)`, whose name is one letter when it is minified.
        let name = if minify { 1 } else { "boom".len() };
        let call = bundle.text.find("(1)").unwrap().checked_sub(name).unwrap();
        assert_eq!(
            original(&bundle.text, &map, call),
            ("src/main.cheby".to_owned(), 0, 12)
        );
        let source = map
            .get_sources()
            .position(|s| s == Some("src/main.mjs"))
            .unwrap();
        assert_eq!(map.get_source_contents().nth(source).unwrap(), Some(main));
    }
}

#[test]
fn bundles_are_deterministic() {
    let build = || {
        [false, true].map(|minify| {
            let mut files = Files::new(&repository);
            for place in ["std/list.mjs", "std/http.mjs", "std/file.mjs"] {
                files.add_embedded(place).unwrap();
            }
            let program = Program {
                text: "const run = async () => [$list, $http, $file];\n",
                map: None,
                imports: [
                    ("std/list.mjs", "$list"),
                    ("std/http.mjs", "$http"),
                    ("std/file.mjs", "$file"),
                ]
                .map(|(place, local)| Import {
                    from: Target::File(place.to_owned()),
                    what: What::All,
                    local: local.to_owned(),
                })
                .to_vec(),
                run: "run",
            };
            let options = Options { map: true, minify };
            let bundle = bundle(&mut files, &program, options).unwrap();
            (bundle.text, bundle.map.unwrap().to_json_string())
        })
    };
    let first = build();
    let others: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4).map(|_| scope.spawn(build)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(others.iter().all(|other| *other == first));
}
