//! Tests of manifest reading and module discovery, on the examples and on
//! small packages written to a temporary directory.

use std::path::{Path, PathBuf};

use cheby_diag::{Diagnostic, FileId, SourceMap, render_all};

use super::*;

fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples")
}

fn examples() -> Vec<PathBuf> {
    let mut dirs: Vec<_> = std::fs::read_dir(examples_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join(MANIFEST_FILE).is_file())
        .collect();
    dirs.sort();
    assert!(dirs.len() >= 32, "examples not found");
    dirs
}

/// Parses `text` as a manifest and renders its diagnostics.
fn parse(text: &str) -> (Option<Manifest>, String) {
    let mut sources = SourceMap::new();
    let file = sources.add_file(MANIFEST_FILE, text).unwrap();
    let mut diags = Vec::new();
    let manifest = Manifest::parse(file, text, &mut diags);
    sources.sort(&mut diags);
    (manifest, render_all(&diags, &sources))
}

/// A fresh, empty temporary directory for one test.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cheby_package_{}_{name}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, files: &[&str]) {
    for file in files {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
}

fn discover_paths(root: &Path, package: &str) -> (Vec<String>, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let modules = discover(root, package, &mut diags).unwrap();
    let paths = modules
        .iter()
        .map(|m| format!("{} {}", m.display, m.path))
        .collect();
    (paths, diags)
}

#[test]
fn every_example_manifest_loads() {
    for dir in examples() {
        let mut sources = SourceMap::new();
        let mut diags = Vec::new();
        let manifest = Manifest::load(&dir, &mut sources, &mut diags)
            .unwrap()
            .unwrap_or_else(|| panic!("{}: {}", dir.display(), render_all(&diags, &sources)));
        let dir_name = dir.file_name().unwrap().to_string_lossy().into_owned();
        // `NNN_name`: the package name is the directory name after the number.
        assert_eq!(dir_name.get(4..), Some(manifest.name.as_str()));
        assert_eq!(manifest.version.to_string(), "0.1.0");
        if manifest.dependencies.is_empty() {
            assert!(
                diags.is_empty(),
                "{dir_name}: {}",
                render_all(&diags, &sources)
            );
        } else {
            // Dependencies are read, then rejected until M5.
            assert_eq!(dir_name, "030_shop_service");
            assert_eq!(manifest.dependencies.len(), 1);
            let dep = manifest.dependencies.first().unwrap();
            assert_eq!(dep.key, "sql");
            assert!(
                matches!(&dep.source, DependencySource::Git { reference: GitReference::Tag(tag), .. } if tag == "v1.4.0")
            );
            assert_eq!(
                manifest.targets.iter().collect::<Vec<_>>(),
                [Target::Native]
            );
            let rendered = render_all(&diags, &sources);
            assert_eq!(rendered, "");
        }
    }
}

#[test]
fn every_example_module_path() {
    for dir in examples() {
        let mut sources = SourceMap::new();
        let mut diags = Vec::new();
        let manifest = Manifest::load(&dir, &mut sources, &mut diags)
            .unwrap()
            .unwrap();
        let mut diags = Vec::new();
        let modules = discover(&dir, &manifest.name, &mut diags).unwrap();
        assert!(diags.is_empty(), "{}", dir.display());

        assert_eq!(
            modules.iter().filter(|m| m.path.is_root()).count(),
            1,
            "{}: one root module",
            dir.display()
        );
        for module in &modules {
            assert_eq!(module.path.package(), manifest.name);
            let stem = module.display.strip_prefix("src/").unwrap();
            let stem = stem.strip_suffix(".cheby").unwrap();
            let expected = if stem == "main" {
                manifest.name.clone()
            } else {
                format!("{}::{}", manifest.name, stem.replace('/', "::"))
            };
            assert_eq!(module.path.to_string(), expected);
            assert!(dir.join(&module.file).is_file());
        }
        // Every `.cheby` file is a module, and nothing else is.
        let cheby_files = std::fs::read_dir(dir.join("src"))
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "cheby")
            })
            .count();
        assert_eq!(modules.len(), cheby_files, "{}", dir.display());
    }
}

#[test]
fn module_paths_of_a_tictactoe_package() {
    let (paths, diags) = discover_paths(&examples_dir().join("004_tictactoe"), "tictactoe");
    assert_eq!(diags.len(), 0);
    assert_eq!(
        paths,
        [
            "src/ai.cheby tictactoe::ai",
            "src/board.cheby tictactoe::board",
            "src/main.cheby tictactoe",
            "src/player.cheby tictactoe::player",
        ]
    );
}

#[test]
fn discovery_rules() {
    let root = temp_dir("rules");
    write(
        &root,
        &[
            "src/main.cheby",
            "src/web.cheby",
            "src/web/router.cheby",
            "src/web/router/deep.cheby",
            "src/tools/migrate.cheby",
            "src/main/inner.cheby",
            "src/random_ffi.mjs",
            "src/notes.txt",
            "src/.hidden.cheby",
            "src/.cache/x.cheby",
            "src/HttpClient.cheby",
            "src/web-server/x.cheby",
            "src/type.cheby",
            "src/a.b.cheby",
            "src/js-helpers/helper.mjs",
        ],
    );
    let (paths, diags) = discover_paths(&root, "my_app");
    assert_eq!(
        paths,
        [
            "src/main.cheby my_app",
            "src/main/inner.cheby my_app::main::inner",
            "src/tools/migrate.cheby my_app::tools::migrate",
            "src/web.cheby my_app::web",
            "src/web/router.cheby my_app::web::router",
            "src/web/router/deep.cheby my_app::web::router::deep",
        ]
    );
    let sources = SourceMap::new();
    let rendered = render_all(&diags, &sources);
    assert_eq!(
        rendered,
        "\
error[E0037]: `src/HttpClient.cheby` is not a valid module name
  = note: the name of a file under `src/` becomes part of a module path, so it must be a snake_case identifier that is not a keyword
  = help: rename it to `src/http_client.cheby`

error[E0037]: `src/a.b.cheby` is not a valid module name
  = note: the name of a file under `src/` becomes part of a module path, so it must be a snake_case identifier that is not a keyword
  = help: rename it to `src/a_b.cheby`

error[E0037]: `src/js-helpers` is not a valid module name
  = note: the name of a directory under `src/` becomes part of a module path, so it must be a snake_case identifier that is not a keyword
  = help: rename it to `src/js_helpers`

error[E0037]: `src/type.cheby` is not a valid module name
  = note: the name of a file under `src/` becomes part of a module path, so it must be a snake_case identifier that is not a keyword
  = help: rename it to `src/type_.cheby`

error[E0037]: `src/web-server` is not a valid module name
  = note: the name of a directory under `src/` becomes part of a module path, so it must be a snake_case identifier that is not a keyword
  = help: rename it to `src/web_server`

"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn dangling_links_to_other_files_are_ignored() {
    let root = temp_dir("dangling");
    write(&root, &["src/main.cheby", "src/js/helper.mjs"]);
    std::os::unix::fs::symlink("/nonexistent", root.join("src/js/broken.mjs")).unwrap();
    std::os::unix::fs::symlink("/nonexistent", root.join("src/gone")).unwrap();
    let (paths, diags) = discover_paths(&root, "app");
    assert_eq!(paths, ["src/main.cheby app"]);
    assert_eq!(diags.len(), 0);
    // A dangling `.cheby` link names a module that cannot be read.
    std::os::unix::fs::symlink("/nonexistent", root.join("src/lost.cheby")).unwrap();
    let mut diags = Vec::new();
    assert!(discover(&root, "app", &mut diags).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn missing_src_is_a_tool_error() {
    let root = temp_dir("no_src");
    let mut diags = Vec::new();
    let err = discover(&root, "my_app", &mut diags).unwrap_err();
    assert_eq!(err.to_string(), "the package has no `src` directory");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn missing_manifest_is_a_tool_error() {
    let root = temp_dir("no_manifest");
    let mut sources = SourceMap::new();
    let mut diags = Vec::new();
    let err = Manifest::load(&root, &mut sources, &mut diags).unwrap_err();
    assert!(err.message().starts_with("cheby.toml: "), "{err}");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn manifest_not_utf8() {
    let root = temp_dir("bad_utf8");
    std::fs::write(root.join(MANIFEST_FILE), b"name = \"a\xff\"\n").unwrap();
    let mut sources = SourceMap::new();
    let mut diags = Vec::new();
    let manifest = Manifest::load(&root, &mut sources, &mut diags).unwrap();
    assert!(manifest.is_none());
    assert_eq!(
        render_all(&diags, &sources),
        "\
error[E0036]: `cheby.toml` is not valid UTF-8
 --> cheby.toml:1:10
  |
1 | name = \"a\u{fffd}\"
  |          ^
  |
  = help: save the file as UTF-8

"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

// @decisions: D-097
#[test]
fn a_full_manifest() {
    let (manifest, rendered) = parse(
        "name = \"my_app\"\nversion = \"1.2.3-rc.1+build.7\"\ndescription = \"An app\"\n\
         licences = [\"MIT\", \"Apache-2.0\"]\ntargets = [\"js\"]\n\n[const-eval]\ntime-limit = \"10s\"\n",
    );
    assert_eq!(rendered, "");
    let manifest = manifest.unwrap();
    assert_eq!(manifest.name, "my_app");
    assert_eq!(manifest.version.to_string(), "1.2.3-rc.1+build.7");
    assert_eq!(manifest.version.major, 1);
    assert_eq!(manifest.description.as_deref(), Some("An app"));
    assert_eq!(manifest.licences, ["MIT", "Apache-2.0"]);
    assert_eq!(manifest.targets.iter().collect::<Vec<_>>(), [Target::Js]);
    assert_eq!(manifest.root_module().to_string(), "my_app");
    assert_eq!(manifest.dependencies, []);
    assert_eq!(manifest.file, FileId::new(0));
    assert_eq!(
        manifest.const_eval_time_limit,
        std::time::Duration::from_secs(10)
    );
    assert_eq!(
        manifest.const_eval_memory_limit,
        Manifest::DEFAULT_MEMORY_LIMIT
    );
}

/// D-536: `[const-eval]` sets the limits of constant evaluation; without
/// it they are 10 s and 1 GiB.
#[test]
fn const_eval_limits_parse() {
    let base = "name = \"app\"\nversion = \"0.1.0\"\n";
    let (manifest, rendered) = parse(base);
    assert_eq!(rendered, "");
    let manifest = manifest.unwrap();
    assert_eq!(manifest.const_eval_time_limit, Manifest::DEFAULT_TIME_LIMIT);
    assert_eq!(
        Manifest::DEFAULT_TIME_LIMIT,
        std::time::Duration::from_secs(10)
    );
    assert_eq!(manifest.const_eval_memory_limit, 1 << 30);
    for (time, millis) in [("250ms", 250), ("3s", 3000), ("0010s", 10_000)] {
        for (memory, bytes) in [("64KiB", 64 << 10), ("5MiB", 5 << 20), ("2GiB", 2 << 30)] {
            let (manifest, rendered) = parse(&format!(
                "{base}[const-eval]\ntime-limit = \"{time}\"\nmemory-limit = \"{memory}\"\n"
            ));
            assert_eq!(rendered, "");
            let manifest = manifest.unwrap();
            assert_eq!(
                manifest.const_eval_time_limit,
                std::time::Duration::from_millis(millis)
            );
            assert_eq!(manifest.const_eval_memory_limit, bytes);
        }
    }
    // One key alone leaves the other at its default.
    let (manifest, _) = parse(&format!("{base}[const-eval]\nmemory-limit = \"1MiB\"\n"));
    let manifest = manifest.unwrap();
    assert_eq!(manifest.const_eval_time_limit, Manifest::DEFAULT_TIME_LIMIT);
    assert_eq!(manifest.const_eval_memory_limit, 1 << 20);
}

/// D-536: any other key or value in `[const-eval]` is E0036, and the
/// manifest is still usable, with the defaults for the bad values.
#[test]
fn const_eval_errors() {
    let (manifest, rendered) = parse(
        "name = \"app\"\nversion = \"0.1.0\"\n\n[const-eval]\ntime-limit = \"10\"\n\
         memory-limit = 1024\nstack-limit = \"1MiB\"\n",
    );
    let manifest = manifest.unwrap();
    assert_eq!(manifest.const_eval_time_limit, Manifest::DEFAULT_TIME_LIMIT);
    assert_eq!(
        manifest.const_eval_memory_limit,
        Manifest::DEFAULT_MEMORY_LIMIT
    );
    assert_eq!(
        rendered,
        "\
error[E0036]: `10` is not a valid `time-limit`
 --> cheby.toml:5:14
  |
5 | time-limit = \"10\"
  |              ^^^^
  |
  = help: write an integer followed by `ms` or `s`, such as `\"10s\"`

error[E0036]: `memory-limit` must be a string
 --> cheby.toml:6:16
  |
6 | memory-limit = 1024
  |                ^^^^ this is an integer

error[E0036]: unknown key `stack-limit` in `[const-eval]`
 --> cheby.toml:7:1
  |
7 | stack-limit = \"1MiB\"
  | ^^^^^^^^^^^ unknown key
  |
  = help: the keys are `time-limit` and `memory-limit`

"
    );
    for (bad, expected) in [
        (
            "time-limit = \"10 s\"",
            "`10 s` is not a valid `time-limit`",
        ),
        ("time-limit = \"s\"", "`s` is not a valid `time-limit`"),
        ("time-limit = \"-5s\"", "`-5s` is not a valid `time-limit`"),
        (
            "time-limit = \"1.5s\"",
            "`1.5s` is not a valid `time-limit`",
        ),
        ("time-limit = \"10m\"", "`10m` is not a valid `time-limit`"),
        (
            "time-limit = \"0ms\"",
            "`time-limit` must be greater than zero",
        ),
        (
            "time-limit = \"99999999999999999999s\"",
            "`time-limit` `99999999999999999999s` is too large",
        ),
        (
            "memory-limit = \"1GB\"",
            "`1GB` is not a valid `memory-limit`",
        ),
        (
            "memory-limit = \"1gib\"",
            "`1gib` is not a valid `memory-limit`",
        ),
        (
            "memory-limit = \"0KiB\"",
            "`memory-limit` must be greater than zero",
        ),
        (
            "memory-limit = \"17179869184GiB\"",
            "`memory-limit` `17179869184GiB` is too large",
        ),
    ] {
        let (manifest, rendered) = parse(&format!(
            "name = \"app\"\nversion = \"0.1.0\"\n[const-eval]\n{bad}\n"
        ));
        assert!(manifest.is_some());
        assert!(
            rendered.contains(&format!("error[E0036]: {expected}\n")),
            "{bad}: {rendered}"
        );
        assert_eq!(rendered.matches("error[").count(), 1, "{rendered}");
    }
    let (_, rendered) = parse("name = \"app\"\nversion = \"0.1.0\"\nconst-eval = 3\n");
    assert!(
        rendered.contains("error[E0036]: `const-eval` must be a table"),
        "{rendered}"
    );
}

/// D-660: without `[runtime]` the stacks are 8 MiB for fibers and 64 MiB
/// for the root fiber.
#[test]
fn runtime_defaults() {
    let (manifest, rendered) = parse("name = \"app\"\nversion = \"0.1.0\"\n");
    assert_eq!(rendered, "");
    let manifest = manifest.unwrap();
    assert_eq!(manifest.fiber_stack, 8 << 20);
    assert_eq!(manifest.main_stack, 64 << 20);
    assert_eq!(Manifest::DEFAULT_FIBER_STACK, 8 << 20);
    assert_eq!(Manifest::DEFAULT_MAIN_STACK, 64 << 20);
    assert_eq!(Manifest::MIN_STACK, 1 << 20);
    assert_eq!(Manifest::MAX_STACK, 16 << 30);
}

/// D-660, D-536: `[runtime]`'s sizes take `memory-limit`'s form, in
/// bytes and unrounded (D-796); one key alone leaves the
/// other at its default.
#[test]
fn runtime_sizes_parse() {
    let base = "name = \"app\"\nversion = \"0.1.0\"\n";
    for (text, bytes) in [
        ("1MiB", 1 << 20),
        ("1024KiB", 1 << 20),
        ("1025KiB", 1025 << 10),
        ("0016MiB", 16 << 20),
        ("256MiB", 256 << 20),
        ("16GiB", 16 << 30),
        ("16777216KiB", 16 << 30),
    ] {
        let (manifest, rendered) = parse(&format!(
            "{base}[runtime]\nfiber-stack = \"{text}\"\nmain-stack = \"{text}\"\n"
        ));
        assert_eq!(rendered, "", "{text}");
        let manifest = manifest.unwrap();
        assert_eq!(manifest.fiber_stack, bytes, "{text}");
        assert_eq!(manifest.main_stack, bytes, "{text}");
    }
    let (manifest, rendered) = parse(&format!("{base}[runtime]\nmain-stack = \"2MiB\"\n"));
    assert_eq!(rendered, "");
    let manifest = manifest.unwrap();
    assert_eq!(manifest.fiber_stack, Manifest::DEFAULT_FIBER_STACK);
    assert_eq!(manifest.main_stack, 2 << 20);
    let (manifest, _) = parse(&format!("{base}[runtime]\nfiber-stack = \"3MiB\"\n"));
    let manifest = manifest.unwrap();
    assert_eq!(manifest.fiber_stack, 3 << 20);
    assert_eq!(manifest.main_stack, Manifest::DEFAULT_MAIN_STACK);
}

/// D-660: a size outside 1 MiB to 16 GiB is E0036, zero included, and the
/// manifest keeps the default.
#[test]
fn runtime_sizes_out_of_range() {
    for (bad, expected) in [
        (
            "fiber-stack = \"0MiB\"",
            "`fiber-stack` must be from 1MiB to 16GiB",
        ),
        (
            "fiber-stack = \"1023KiB\"",
            "`fiber-stack` must be from 1MiB to 16GiB",
        ),
        (
            "main-stack = \"512KiB\"",
            "`main-stack` must be from 1MiB to 16GiB",
        ),
        (
            "main-stack = \"16777217KiB\"",
            "`main-stack` must be from 1MiB to 16GiB",
        ),
        (
            "fiber-stack = \"17GiB\"",
            "`fiber-stack` must be from 1MiB to 16GiB",
        ),
        (
            "fiber-stack = \"17179869184GiB\"",
            "`fiber-stack` `17179869184GiB` is too large",
        ),
    ] {
        let (manifest, rendered) = parse(&format!(
            "name = \"app\"\nversion = \"0.1.0\"\n[runtime]\n{bad}\n"
        ));
        let manifest = manifest.unwrap();
        assert_eq!(manifest.fiber_stack, Manifest::DEFAULT_FIBER_STACK);
        assert_eq!(manifest.main_stack, Manifest::DEFAULT_MAIN_STACK);
        assert!(
            rendered.contains(&format!("error[E0036]: {expected}\n")),
            "{bad}: {rendered}"
        );
        assert_eq!(rendered.matches("error[").count(), 1, "{rendered}");
    }
}

/// D-660, D-536: a value of the wrong form is E0036.
#[test]
fn runtime_sizes_of_the_wrong_form() {
    for (bad, expected) in [
        (
            "fiber-stack = \"8MB\"",
            "`8MB` is not a valid `fiber-stack`",
        ),
        (
            "fiber-stack = \"8 MiB\"",
            "`8 MiB` is not a valid `fiber-stack`",
        ),
        ("main-stack = \"MiB\"", "`MiB` is not a valid `main-stack`"),
        (
            "main-stack = \"-1MiB\"",
            "`-1MiB` is not a valid `main-stack`",
        ),
        (
            "main-stack = \"1.5GiB\"",
            "`1.5GiB` is not a valid `main-stack`",
        ),
        ("main-stack = \"64\"", "`64` is not a valid `main-stack`"),
        ("fiber-stack = 8388608", "`fiber-stack` must be a string"),
    ] {
        let (manifest, rendered) = parse(&format!(
            "name = \"app\"\nversion = \"0.1.0\"\n[runtime]\n{bad}\n"
        ));
        assert!(manifest.is_some());
        assert!(
            rendered.contains(&format!("error[E0036]: {expected}\n")),
            "{bad}: {rendered}"
        );
        assert_eq!(rendered.matches("error[").count(), 1, "{rendered}");
    }
}

/// D-660, D-444: any other key in `[runtime]` is E0036 with a help line
/// naming the two keys, and `runtime` must be a table.
#[test]
fn runtime_unknown_keys_and_wrong_type() {
    let (manifest, rendered) = parse(
        "name = \"app\"\nversion = \"0.1.0\"\n\n[runtime]\nstack = \"8MiB\"\n\
         fiber-stack = \"16MiB\"\n",
    );
    let manifest = manifest.unwrap();
    assert_eq!(manifest.fiber_stack, 16 << 20);
    assert_eq!(
        rendered,
        "\
error[E0036]: unknown key `stack` in `[runtime]`
 --> cheby.toml:5:1
  |
5 | stack = \"8MiB\"
  | ^^^^^ unknown key
  |
  = help: the keys are `fiber-stack` and `main-stack`

"
    );
    let (_, rendered) = parse("name = \"app\"\nversion = \"0.1.0\"\nruntime = \"8MiB\"\n");
    assert!(
        rendered.contains("error[E0036]: `runtime` must be a table"),
        "{rendered}"
    );
}

#[test]
fn targets_default_to_both() {
    let (manifest, _) = parse("name = \"a\"\nversion = \"0.0.0\"\n");
    assert_eq!(
        manifest.unwrap().targets.iter().collect::<Vec<_>>(),
        [Target::Native, Target::Js]
    );
}

#[test]
fn versions() {
    for ok in [
        "0.0.0",
        "1.2.3",
        "10.20.30",
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-0.3.7",
        "1.0.0-x.7.z.92",
        "1.0.0+20130313144700",
        "1.0.0-beta+exp.sha.5114f85",
        "1.0.0-x-y-z.--",
    ] {
        let v = Version::parse(ok).unwrap_or_else(|| panic!("{ok}"));
        assert_eq!(v.to_string(), ok);
    }
    for bad in [
        "",
        "1",
        "1.0",
        "1.0.0.0",
        "01.0.0",
        "1.01.0",
        "1.0.0-",
        "1.0.0+",
        "1.0.0-01",
        "1.0.0-a..b",
        "v1.0.0",
        "1.0.0-a_b",
        " 1.0.0",
        "1.0.x",
        "99999999999999999999.0.0",
    ] {
        assert!(Version::parse(bad).is_none(), "{bad}");
    }
}

#[test]
fn invalid_toml() {
    let (manifest, rendered) = parse("name = \"a\nversion = \"0.1.0\"\n");
    assert!(manifest.is_none());
    assert!(
        rendered.starts_with("error[E0036]: `cheby.toml` is not valid TOML\n --> cheby.toml:1:"),
        "{rendered}"
    );
}

#[test]
fn invalid_name_and_version() {
    let (manifest, rendered) = parse("name = \"MyApp\"\nversion = \"1\"\n");
    assert!(manifest.is_none());
    assert_eq!(
        rendered,
        "\
error[E0036]: package name `MyApp` is not a valid name
 --> cheby.toml:1:8
  |
1 | name = \"MyApp\"
  |        ^^^^^^^
  |
  = note: a package name is a snake_case identifier that is not a keyword
  = help: write `\"my_app\"`

error[E0036]: `1` is not a semantic version
 --> cheby.toml:2:11
  |
2 | version = \"1\"
  |           ^^^
  |
  = help: write a version such as `0.1.0`

"
    );
}

/// The unknown key's help lists every key (D-444), `[native]` last since
/// D-940 added it.
#[test]
fn missing_keys_and_wrong_types() {
    let (manifest, rendered) = parse("targets = \"native\"\ncolour = 1\n");
    assert!(manifest.is_none());
    assert_eq!(
        rendered,
        "\
error[E0036]: `cheby.toml` has no `name`
  = help: add the package name, such as `name = \"my_app\"`

error[E0036]: `cheby.toml` has no `version`
  = help: add the package version, such as `version = \"0.1.0\"`

error[E0036]: `targets` must be a list of targets
 --> cheby.toml:1:11
  |
1 | targets = \"native\"
  |           ^^^^^^^^ this is a string

error[E0036]: unknown key `colour` in `cheby.toml`
 --> cheby.toml:2:1
  |
2 | colour = 1
  | ^^^^^^ unknown key
  |
  = help: the keys are `name`, `version`, `description`, `licences`, `kind`, `targets`, `capabilities`, `[dependencies]`, `[overrides]`, `[grants]`, `[const-eval]`, `[doc]`, `[runtime]`, `[native]` and `[verify]`

"
    );
}

#[test]
fn std_and_bad_targets() {
    let (manifest, rendered) =
        parse("name = \"std\"\nversion = \"0.1.0\"\ntargets = [\"js\", \"wasm\", \"js\"]\n");
    assert!(manifest.is_none());
    assert!(
        rendered.contains("error[E0036]: the package name `std` is reserved"),
        "{rendered}"
    );
    assert!(
        rendered.contains("error[E0036]: unknown target `wasm`"),
        "{rendered}"
    );
    assert!(
        rendered.contains("error[E0036]: target `js` is listed twice"),
        "{rendered}"
    );
    let (_, rendered) = parse("name = \"a\"\nversion = \"0.1.0\"\ntargets = []\n");
    assert!(
        rendered.contains("error[E0036]: `targets` is empty"),
        "{rendered}"
    );
}

#[test]
fn dependency_errors_point_at_the_right_key() {
    // The second of `tag` and `rev` in source order is the one reported,
    // and the key is checked against the package name even when its entry
    // has another error (D-238).
    let (_, rendered) = parse(
        "name = \"p\"\nversion = \"1.0.0\"\n[dependencies]\np = { git = \"h:x\", tag = \"v\", rev = \"aaaaaaa\" }\n",
    );
    assert!(
        rendered.contains("has both `tag` and `rev`\n --> cheby.toml:4:31"),
        "{rendered}"
    );
    assert!(
        rendered.contains("dependency key `p` is the package's own name"),
        "{rendered}"
    );
}

#[test]
fn git_dependencies_are_read() {
    let (manifest, rendered) = parse(
        "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
         json = { git = \"https://example.com/json\", rev = \"4f2a9c1\" }\n\
         std = { git = \"h:x\", tag = \"v1\" }\n\
         app = { git = \"h:x\", tag = \"v1\" }\n\
         Bad = { git = \"h:x\", tag = \"v1\", rev = \"aaaaaaa\" }\n\
         nogit = { tag = \"v1\" }\n\
         http = { git = \"http://h/x\", tag = \"v1\" }\n\
         short = { git = \"h:x\", rev = \"aaa\" }\n\
         extra = { git = \"h:x\", tag = \"v1\", branch = \"main\" }\n\
         two = { git = \"http://h/two\", tag = \"a b\", branch = \"main\" }\n\
         none = { git = \"h:x\" }\n",
    );
    let manifest = manifest.unwrap();
    let keys: Vec<_> = manifest
        .dependencies
        .iter()
        .map(|d| d.key.as_str())
        .collect();
    // Source order (toml's `preserve_order`).
    assert_eq!(keys, ["json", "app"]);
    for expected in [
        "error[E0036]: the dependency key `std` is reserved for the standard library",
        "error[E0036]: dependency key `app` is the package's own name",
        "error[E0036]: dependency key `Bad` is not a valid name",
        "error[E0036]: dependency `Bad` has both `tag` and `rev`",
        "error[E0036]: dependency `nogit` has no `git`",
        "error[E0036]: the git URL `http://h/x` has a scheme other than `https` and `ssh`\n  --> cheby.toml:10:16",
        "error[E0036]: `aaa` is not a valid `rev`\n  --> cheby.toml:11:30",
        "error[E0036]: unknown key `branch` in dependency `extra`",
        "error[E0036]: the git URL `http://h/two` has a scheme",
        "error[E0036]: `a b` is not a valid `tag`",
        "error[E0036]: unknown key `branch` in dependency `two`",
        "error[E0036]: dependency `none` has no `tag` or `rev`",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?} in\n{rendered}"
        );
    }
    // A value that is wrong is there.
    assert_eq!(rendered.matches(" has no ").count(), 2, "{rendered}");
}

/// `kind` is a program by default (D-1851).
// @decisions: D-1851
#[test]
fn the_kind_of_a_package() {
    let of = |text: &str| parse(&format!("name = \"p\"\nversion = \"0.1.0\"\n{text}"));
    assert_eq!(of("").0.unwrap().kind, Kind::Program);
    assert_eq!(of("kind = \"program\"\n").0.unwrap().kind, Kind::Program);
    let (manifest, rendered) = of("kind = \"library\"\n");
    assert_eq!(manifest.unwrap().kind, Kind::Library);
    assert_eq!(rendered, "");
    let (_, rendered) = of("kind = \"tool\"\n");
    assert!(
        rendered.contains("error[E0036]: unknown kind `tool`\n --> cheby.toml:3:8"),
        "{rendered}"
    );
}

/// An override maps a URL to a directory (D-1865).
// @decisions: D-1865
#[test]
fn overrides_are_read() {
    let of = |entry: &str| {
        parse(&format!(
            "name = \"p\"\nversion = \"0.1.0\"\n[overrides]\n{entry}\n"
        ))
    };
    let (manifest, rendered) = of("\"https://h/json\" = { path = \"../json\" }");
    assert_eq!(rendered, "");
    let overrides = manifest.unwrap().overrides;
    assert_eq!(overrides.len(), 1);
    assert_eq!(overrides[0].git.canonical(), "h/json");
    assert_eq!(overrides[0].path, "../json");
    for (entry, expected) in [
        (
            "json = { path = \"../json\" }",
            "the git URL `json` is no git URL",
        ),
        ("\"h:a\" = { git = \"h:b\" }", "an override has only `path`"),
        ("\"h:a\" = { path = \"/a\" }", "the path `/a` is absolute"),
        (
            "\"h:a\" = { path = \"a\" }\n\"https://h/a.git\" = { path = \"b\" }",
            "`h/a` is overridden twice",
        ),
    ] {
        let (_, rendered) = of(entry);
        assert!(rendered.contains(expected), "{entry}: {rendered}");
    }
}

/// `capabilities` lists the seven names of D-2497, none twice, and is
/// empty without the key (D-2508, D-2634).
#[test]
fn capabilities_are_read() {
    let of = |text: &str| parse(&format!("name = \"p\"\nversion = \"0.1.0\"\n{text}"));
    let (manifest, rendered) = of("");
    assert_eq!(rendered, "");
    let manifest = manifest.unwrap();
    assert!(manifest.capabilities.is_empty());
    assert_eq!(manifest.capability_spans, []);
    assert_eq!(manifest.grants, []);
    let (manifest, rendered) = of("capabilities = []\n");
    assert_eq!(rendered, "");
    assert!(manifest.unwrap().capabilities.is_empty());
    let all = "capabilities = [\"net-connect\", \"net-listen\", \"file-read\", \"file-write\", \
               \"process\", \"env\", \"foreign\"]\n";
    let (manifest, rendered) = of(all);
    assert_eq!(rendered, "");
    let manifest = manifest.unwrap();
    assert_eq!(manifest.capabilities, Capabilities::ALL);
    let listed: Vec<Capability> = manifest.capability_spans.iter().map(|(c, _)| *c).collect();
    assert_eq!(listed, Capability::ALL);
    for (text, expected) in [
        (
            "capabilities = \"env\"",
            "error[E0036]: `capabilities` must be a list of capabilities\n --> cheby.toml:3:16",
        ),
        (
            "capabilities = [3]",
            "error[E0036]: a capability must be a string\n --> cheby.toml:3:17",
        ),
        ("capabilities = [\"net\"]", "unknown capability `net`"),
        (
            "capabilities = [\"net\"]",
            "help: the network is split by direction: `\"net-connect\"` and `\"net-listen\"`",
        ),
        (
            "capabilities = [\"file\"]",
            "help: files are split by direction: `\"file-read\"` and `\"file-write\"`",
        ),
        (
            "capabilities = [\"File_Read\"]",
            "help: write `\"file-read\"`",
        ),
        (
            "capabilities = [\"clock\"]",
            "help: the capabilities are `\"net-connect\"`",
        ),
        (
            "capabilities = [\"env\", \"env\"]",
            "error[E0036]: capability `env` is listed twice in `capabilities`\n --> cheby.toml:3:24",
        ),
    ] {
        let (manifest, rendered) = of(text);
        assert!(rendered.contains(expected), "{text}: {rendered}");
        // The manifest is still read, without what is wrong.
        let manifest = manifest.unwrap();
        assert!(
            !manifest.capabilities.contains(Capability::NetConnect),
            "{text}"
        );
    }
    let (manifest, _) = of("capabilities = [\"env\", 3, \"env\", \"process\"]");
    let manifest = manifest.unwrap();
    assert_eq!(
        manifest.capabilities,
        Capabilities::only(Capability::Env).with(Capability::Process)
    );
    assert_eq!(manifest.capability_spans.len(), 2);
}

/// The manifest keeps the span of `capabilities`'s list and of the key
/// `native`, where the capability check's help and the language server's
/// action point (D-2687).
#[test]
fn capability_and_native_spans_are_kept() {
    let of = |text: &str| parse(&format!("name = \"p\"\nversion = \"0.1.0\"\n{text}"));
    let (manifest, _) = of("");
    let manifest = manifest.unwrap();
    assert_eq!(manifest.capabilities_span, None);
    assert_eq!(manifest.native_span, None);
    let text =
        "name = \"p\"\nversion = \"0.1.0\"\ncapabilities = [\"env\"]\n\n[native]\nsources = []\n";
    let (manifest, _) = parse(text);
    let manifest = manifest.unwrap();
    let at = |span: Option<cheby_diag::Span>| {
        let range = span.unwrap().range;
        let start = usize::try_from(range.start()).unwrap();
        text.get(start..usize::try_from(range.end()).unwrap())
            .unwrap()
    };
    assert_eq!(at(manifest.capabilities_span), "[\"env\"]");
    assert_eq!(manifest.new_capabilities, None);
    assert_eq!(at(manifest.native_span), "native");
    // A table with an error is no table, but still foreign code.
    let (manifest, _) = of("[native]\nsources = 3\n");
    let manifest = manifest.unwrap();
    assert_eq!(manifest.native, None);
    assert!(manifest.native_span.is_some());
}

/// A manifest without `capabilities` takes the key on a new line after the
/// line of `version`, whatever follows it (D-2805).
#[test]
fn the_place_of_a_new_capabilities_key() {
    let place = |text: &str| {
        let (manifest, _) = parse(text);
        let at = manifest.unwrap().new_capabilities?;
        assert!(at.range.is_empty());
        let at = usize::try_from(at.range.start()).unwrap();
        Some(format!(
            "{}\ncapabilities = [\"env\"]{}",
            text.get(..at).unwrap(),
            text.get(at..).unwrap()
        ))
    };
    assert_eq!(
        place("name = \"p\"\nversion = \"0.1.0\" # first\nkind = \"library\"\n").unwrap(),
        "name = \"p\"\nversion = \"0.1.0\" # first\ncapabilities = [\"env\"]\nkind = \"library\"\n"
    );
    assert_eq!(
        place("version = \"0.1.0\"\nname = \"p\"").unwrap(),
        "version = \"0.1.0\"\ncapabilities = [\"env\"]\nname = \"p\""
    );
    assert_eq!(
        place("name = \"p\"\nversion = \"0.1.0\"").unwrap(),
        "name = \"p\"\nversion = \"0.1.0\"\ncapabilities = [\"env\"]"
    );
    assert_eq!(
        place("name = \"p\"\nversion = \"0.1.0\"\ncapabilities = []\n"),
        None
    );
}

/// `[grants]` maps a git URL to a list of capabilities, each URL once by
/// its canonical form (D-468, D-2499, D-2508, D-2634).
#[test]
fn grants_are_read() {
    let of = |entries: &str| {
        parse(&format!(
            "name = \"p\"\nversion = \"0.1.0\"\n\n[grants]\n{entries}\n"
        ))
    };
    let (manifest, rendered) = of(
        "\"https://github.com/example/cheby-http\" = [\"net-connect\"]\n\
         \"git@github.com:example/cheby-db.git\" = [\"foreign\", \"file-read\"]\n\
         \"ssh://git@host/empty\" = []",
    );
    assert_eq!(rendered, "");
    let grants = manifest.unwrap().grants;
    let read: Vec<(&str, Capabilities)> = grants
        .iter()
        .map(|g| (g.git.canonical(), g.capabilities))
        .collect();
    assert_eq!(
        read,
        [
            (
                "github.com/example/cheby-http",
                Capabilities::only(Capability::NetConnect)
            ),
            (
                "github.com/example/cheby-db",
                Capabilities::only(Capability::Foreign).with(Capability::FileRead)
            ),
            ("host/empty", Capabilities::NONE),
        ]
    );
    for (entries, expected) in [
        ("x = 1", "the git URL `x` is no git URL"),
        (
            "\"https://h/a\" = \"net-connect\"",
            "the grant of `h/a` must be a list of capabilities",
        ),
        ("\"https://h/a\" = [\"net\"]", "unknown capability `net`"),
        (
            "\"https://h/a\" = [\"env\", \"env\"]",
            "capability `env` is listed twice in the grant of `h/a`",
        ),
        (
            "\"https://h/a\" = [\"env\"]\n\"https://H/a.git\" = [\"process\"]",
            "error[E0036]: `h/a` is granted twice\n --> cheby.toml:6:1",
        ),
        (
            "\"https://h/a\" = [\"env\"]\n\"https://H/a.git\" = [\"process\"]",
            "first granted here",
        ),
    ] {
        let (_, rendered) = of(entries);
        assert!(rendered.contains(expected), "{entries}: {rendered}");
    }
    let (_, rendered) = parse("name = \"p\"\nversion = \"0.1.0\"\ngrants = [\"env\"]\n");
    assert!(rendered.contains("`grants` must be a table"), "{rendered}");
}

/// A grant keeps the spans of its names and of its list, and the manifest
/// where a new grant goes: after the last entry's line, after the header's,
/// or at the end of a file without `[grants]`, and nowhere in an inline
/// table (D-2514, D-2736, D-2737).
#[test]
fn grant_spans_and_the_place_of_a_new_grant() {
    let added = |text: &str| {
        let (manifest, rendered) = parse(text);
        assert_eq!(rendered, "", "{text}");
        let manifest = manifest.unwrap();
        let new = manifest.new_grant?;
        let at = usize::try_from(new.at.range.start()).unwrap();
        assert!(new.at.range.is_empty());
        let url = "https://h/b";
        let caps = Capabilities::only(Capability::Env);
        Some(format!(
            "{}{}{}",
            text.get(..at).unwrap(),
            new.text(url, caps),
            text.get(at..).unwrap()
        ))
    };
    let head = "name = \"p\"\nversion = \"0.1.0\"\n";
    assert_eq!(
        added(head).unwrap(),
        format!("{head}\n[grants]\n\"https://h/b\" = [\"env\"]\n")
    );
    let no_newline = "name = \"p\"\nversion = \"0.1.0\"";
    assert_eq!(
        added(no_newline).unwrap(),
        format!("{no_newline}\n[grants]\n\"https://h/b\" = [\"env\"]\n")
    );
    assert_eq!(
        added(&format!("{head}\n[grants] # reviewed\n\n[runtime]\n")).unwrap(),
        format!("{head}\n[grants] # reviewed\n\"https://h/b\" = [\"env\"]\n\n[runtime]\n")
    );
    let two = format!(
        "{head}\n[grants]\n\"https://h/a\" = [\n  \"process\",\n]\n\"https://h/c\" = [] # none\n\n[doc]\n"
    );
    assert_eq!(
        added(&two).unwrap(),
        format!(
            "{head}\n[grants]\n\"https://h/a\" = [\n  \"process\",\n]\n\"https://h/c\" = [] # none\n\"https://h/b\" = [\"env\"]\n\n[doc]\n"
        )
    );
    assert_eq!(added(&format!("{head}grants = {{}}\n")), None);
    let text = format!("{head}\n[grants]\n\"https://h/a\" = [\"env\", \"process\"]\n");
    let (manifest, _) = parse(&text);
    let grant = manifest.unwrap().grants.remove(0);
    let at = |span: cheby_diag::Span| {
        let range = span.range;
        text.get(usize::try_from(range.start()).unwrap()..usize::try_from(range.end()).unwrap())
            .unwrap()
    };
    assert_eq!(at(grant.value_span), "[\"env\", \"process\"]");
    let names: Vec<(Capability, &str)> = grant.spans.iter().map(|&(c, s)| (c, at(s))).collect();
    assert_eq!(
        names,
        [
            (Capability::Env, "\"env\""),
            (Capability::Process, "\"process\"")
        ]
    );
}

/// Versions order by precedence, and their majors follow D-239.
#[test]
fn version_precedence() {
    let of = |text: &str| Version::parse(text).unwrap();
    let sorted = [
        "0.9.0",
        "1.0.0-1",
        "1.0.0-2",
        "1.0.0-10",
        "1.0.0-a",
        "1.0.0-a.1",
        "1.0.0-b",
        "1.0.0",
        "1.0.1",
        "1.2.0",
    ];
    for pair in sorted.windows(2) {
        assert!(of(pair[0]).cmp_precedence(&of(pair[1])).is_lt(), "{pair:?}");
    }
    assert!(of("1.0.0+a").cmp_precedence(&of("1.0.0+b")).is_eq());
    for (version, major) in [
        ("1.4.2", "1"),
        ("0.1.8", "0.1"),
        ("0.0.3", "0.0.3"),
        ("0.0.0", "0.0.0"),
    ] {
        assert_eq!(of(version).major_part(), major);
    }
}

/// A path dependency has only `path`, a relative one with `/` (D-1856,
/// D-1862).
#[test]
fn path_dependencies_are_read() {
    let of = |entry: &str| {
        parse(&format!(
            "name = \"p\"\nversion = \"0.1.0\"\n[dependencies]\n{entry}\n"
        ))
    };
    let (manifest, rendered) = of("geo = { path = \"../geometry\" }");
    assert_eq!(rendered, "");
    let dependencies = manifest.unwrap().dependencies;
    assert_eq!(dependencies.len(), 1);
    assert_eq!(dependencies[0].key, "geo");
    assert!(
        matches!(&dependencies[0].source, DependencySource::Path { path, .. } if path == "../geometry")
    );
    for (entry, expected) in [
        (
            "geo = { path = \"/geometry\" }",
            "the path `/geometry` is absolute",
        ),
        (
            "geo = { path = \"C:/geometry\" }",
            "the path `C:/geometry` is absolute",
        ),
        ("geo = { path = '..\\geometry' }", "has a `\\`"),
        ("geo = { path = \"\" }", "the path of a dependency is empty"),
        (
            "geo = { path = \"../g\", git = \"x\", tag = \"v1\" }",
            "dependency `geo` has both `path` and `git`",
        ),
        (
            "geo = { path = \"../g\", branch = \"main\" }",
            "unknown key `branch` in dependency `geo`",
        ),
    ] {
        let (manifest, rendered) = of(entry);
        assert!(rendered.contains(expected), "{entry}: {rendered}");
        assert_eq!(manifest.unwrap().dependencies, [], "{entry}");
    }
}

/// A path that names no directory with a manifest is an error at the path
/// (D-1862).
// @decisions: D-1862
#[test]
fn a_path_dependency_names_a_package() {
    let text = "name = \"p\"\nversion = \"0.1.0\"\n[dependencies]\ngeo = { path = \"../geo\" }\n";
    let base = temp_dir("path_dependency");
    let root = base.join("app");
    write(&root, &[MANIFEST_FILE]);
    std::fs::write(root.join(MANIFEST_FILE), text).unwrap();
    let load = || {
        let mut sources = SourceMap::new();
        let mut diags = Vec::new();
        let manifest = Manifest::load(&root, &mut sources, &mut diags).unwrap();
        sources.sort(&mut diags);
        (manifest.unwrap(), render_all(&diags, &sources))
    };
    let (manifest, rendered) = load();
    assert!(
        rendered.contains("error[E0036]: there is no package at `../geo`\n --> cheby.toml:4:16"),
        "{rendered}"
    );
    assert_eq!(manifest.dependencies, []);
    write(&base, &["geo/cheby.toml"]);
    let (manifest, rendered) = load();
    assert_eq!(rendered, "");
    assert_eq!(manifest.dependencies.len(), 1);
}

/// Writes `cheby.toml` with `text` and the files `files` (empty) into a
/// fresh package directory, loads the manifest and renders its
/// diagnostics.
fn load_native(name: &str, text: &str, files: &[&str]) -> (PathBuf, Option<Manifest>, String) {
    let root = temp_dir(name);
    write(&root, files);
    std::fs::write(root.join(MANIFEST_FILE), text).unwrap();
    let mut sources = SourceMap::new();
    let mut diags = Vec::new();
    let manifest = Manifest::load(&root, &mut sources, &mut diags).unwrap();
    sources.sort(&mut diags);
    let rendered = render_all(&diags, &sources);
    (root, manifest, rendered)
}

const NATIVE_HEAD: &str = "name = \"app\"\nversion = \"0.1.0\"\n";

#[test]
fn manifest_native_table_is_read_in_order() {
    let text = format!(
        "{NATIVE_HEAD}\n[native]\nsources = [\"src/b.c\", \"src/ffi/a.c\"]\n\
         libraries = [\"sqlite3\", \"m\", \"stdc++\", \"gtk-3.0\", \"a_b\"]\n"
    );
    let (root, manifest, rendered) = load_native("native_ok", &text, &["src/b.c", "src/ffi/a.c"]);
    assert_eq!(rendered, "");
    let native = manifest.unwrap().native.unwrap();
    assert_eq!(native.sources, ["src/b.c", "src/ffi/a.c"]);
    assert_eq!(
        native.libraries,
        ["sqlite3", "m", "stdc++", "gtk-3.0", "a_b"]
    );
    assert!(!native.is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn manifest_native_absent_or_empty() {
    let (manifest, rendered) = parse(NATIVE_HEAD);
    assert_eq!(rendered, "");
    assert_eq!(manifest.unwrap().native, None);
    let (manifest, rendered) = parse(&format!("{NATIVE_HEAD}[native]\n"));
    assert_eq!(rendered, "");
    assert!(manifest.unwrap().native.unwrap().is_empty());
}

#[test]
fn manifest_native_unknown_key_and_wrong_types() {
    let (manifest, rendered) = parse(&format!(
        "{NATIVE_HEAD}\n[native]\nsources = \"src/a.c\"\nlibraries = [\"m\", 3]\nheaders = []\n"
    ));
    assert_eq!(manifest.unwrap().native, None);
    assert_eq!(
        rendered,
        "\
error[E0036]: `sources` must be a list of strings
 --> cheby.toml:5:11
  |
5 | sources = \"src/a.c\"
  |           ^^^^^^^^^ this is a string

error[E0036]: a library must be a string
 --> cheby.toml:6:19
  |
6 | libraries = [\"m\", 3]
  |                   ^ this is an integer

error[E0036]: unknown key `headers` in `[native]`
 --> cheby.toml:7:1
  |
7 | headers = []
  | ^^^^^^^ unknown key
  |
  = help: the keys are `sources` and `libraries`

"
    );
    let (_, rendered) = parse(&format!("{NATIVE_HEAD}native = [\"a.c\"]\n"));
    assert!(
        rendered.contains("error[E0036]: `native` must be a table"),
        "{rendered}"
    );
}

// @decisions: D-1200
#[test]
fn manifest_native_sources_must_be_c_files_inside() {
    let text = format!(
        "{NATIVE_HEAD}\n[native]\nsources = [\"src/a.h\", \"../x.c\", \"src/../../y.c\", \
         \"/abs/z.c\", \"src/missing.c\", \"src/dir.c\", \"./src/ok.c\"]\n"
    );
    let (root, manifest, rendered) =
        load_native("native_sources", &text, &["src/ok.c", "src/dir.c/keep"]);
    assert_eq!(manifest.unwrap().native, None);
    for expected in [
        "error[E0036]: `src/a.h` is not a C source",
        "= help: list only the `.c` files to compile; the compiler finds headers through `#include`",
        "error[E0036]: the C source `../x.c` is outside the package",
        "error[E0036]: the C source `src/../../y.c` is outside the package",
        "= note: a C source must stay inside the package once `..` and symbolic links are resolved",
        "error[E0036]: the C source `/abs/z.c` must be a path relative to the package root",
        "error[E0036]: the C source `src/missing.c` does not exist",
        "error[E0036]: the C source `src/dir.c` is not a file",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?} in\n{rendered}"
        );
    }
    assert!(!rendered.contains("`./src/ok.c`"), "{rendered}");
    std::fs::remove_dir_all(&root).unwrap();
}

/// D-940: a source that a symbolic link takes outside the package is
/// E0036. The UI harness copies a link as the file it points to, so this
/// rule is pinned here.
#[cfg(unix)]
#[test]
fn manifest_native_symlink_outside_the_package() {
    let outside = temp_dir("native_link_target");
    std::fs::write(outside.join("real.c"), "int x;\n").unwrap();
    let text = format!("{NATIVE_HEAD}\n[native]\nsources = [\"src/link.c\", \"src/in.c\"]\n");
    let root = temp_dir("native_link");
    write(&root, &["src/real_in.c"]);
    std::os::unix::fs::symlink(outside.join("real.c"), root.join("src/link.c")).unwrap();
    // A link that stays inside is fine.
    std::os::unix::fs::symlink(root.join("src/real_in.c"), root.join("src/in.c")).unwrap();
    std::fs::write(root.join(MANIFEST_FILE), &text).unwrap();
    let mut sources = SourceMap::new();
    let mut diags = Vec::new();
    let manifest = Manifest::load(&root, &mut sources, &mut diags).unwrap();
    sources.sort(&mut diags);
    assert_eq!(manifest.unwrap().native, None);
    assert_eq!(
        render_all(&diags, &sources),
        "\
error[E0036]: the C source `src/link.c` is outside the package
 --> cheby.toml:5:12
  |
5 | sources = [\"src/link.c\", \"src/in.c\"]
  |            ^^^^^^^^^^^^
  |
  = note: a C source must stay inside the package once `..` and symbolic links are resolved

"
    );
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::remove_dir_all(&outside).unwrap();
}

#[test]
fn manifest_native_library_names() {
    let (manifest, rendered) = parse(&format!(
        "{NATIVE_HEAD}\n[native]\nlibraries = [\"sqlite3 m\", \"\", \"-lm\", \"a/b\", \"ok.1+x\"]\n"
    ));
    assert_eq!(manifest.unwrap().native, None);
    for expected in [
        "error[E0036]: `sqlite3 m` is not a valid library name",
        "error[E0036]: a library name must not be empty",
        "error[E0036]: `a/b` is not a valid library name",
        "= help: write the name the linker takes after `-l`, such as `\"sqlite3\"`, in letters, digits, `_`, `-`, `.` and `+`; give each library its own string",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?} in\n{rendered}"
        );
    }
    // `-lm` is made of allowed characters, so it is a name (the linker
    // then looks for `--lm`); `ok.1+x` is fine.
    assert!(!rendered.contains("`-lm`"), "{rendered}");
    assert!(!rendered.contains("`ok.1+x`"), "{rendered}");
}

#[test]
fn manifest_native_needs_the_native_target() {
    let (manifest, rendered) = parse(&format!(
        "{NATIVE_HEAD}targets = [\"js\"]\n\n[native]\nlibraries = [\"m\"]\n"
    ));
    assert_eq!(manifest.unwrap().native, None);
    assert_eq!(
        rendered,
        "\
error[E0036]: `[native]` is not allowed in a package that does not target `native`
 --> cheby.toml:5:2
  |
5 | [native]
  |  ^^^^^^
  |
  = help: add `\"native\"` to `targets`, or remove `[native]`

"
    );
    let (manifest, rendered) = parse(&format!(
        "{NATIVE_HEAD}targets = [\"native\"]\n\n[native]\nlibraries = [\"m\"]\n"
    ));
    assert_eq!(rendered, "");
    assert_eq!(manifest.unwrap().native.unwrap().libraries, ["m"]);
}

/// Every file under `dir`, recursively, without following links.
fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        if entry.file_type().unwrap().is_dir() {
            files_under(&entry.path(), out);
        } else {
            out.push(entry.path());
        }
    }
}

/// `module_file` accepts exactly the files `discover` finds under `root`,
/// and gives the same answer for each, from an absolute path and from one
/// relative to the root.
fn assert_module_file_inverts_discover(root: &Path, package: &str) {
    let mut diags = Vec::new();
    let discovered = discover(root, package, &mut diags).unwrap();
    assert!(!discovered.is_empty(), "{}", root.display());
    let mut files = Vec::new();
    files_under(root, &mut files);
    let mut mapped: Vec<ModuleFile> = files
        .iter()
        .filter_map(|file| module_file(root, package, file))
        .collect();
    mapped.sort_by(|a, b| a.display.cmp(&b.display));
    assert_eq!(mapped, discovered, "{}", root.display());
    for module in &discovered {
        assert_eq!(
            module_file(root, package, &module.file).as_ref(),
            Some(module)
        );
        let dotted = Path::new(".").join(&module.file);
        assert_eq!(module_file(root, package, &dotted).as_ref(), Some(module));
    }
}

#[test]
fn module_file_inverts_discover_on_every_example() {
    for dir in examples() {
        let mut sources = SourceMap::new();
        let mut diags = Vec::new();
        let manifest = Manifest::load(&dir, &mut sources, &mut diags)
            .unwrap()
            .unwrap();
        assert_module_file_inverts_discover(&dir, &manifest.name);
    }
}

/// Copies the names of `from`'s tree, as empty files, under `to`.
fn mirror(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            mirror(&entry.path(), &target);
        } else {
            std::fs::write(target, "").unwrap();
        }
    }
}

#[test]
fn module_file_inverts_discover_on_std() {
    // std is not laid out as a package, so its tree is mirrored under the
    // `src/` of one.
    let root = temp_dir("std_mirror");
    let std_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std");
    mirror(&std_dir, &root.join(SOURCE_DIR));
    assert_module_file_inverts_discover(&root, "std");
    let json = module_file(&root, "std", &root.join("src/json/decode.cheby"));
    assert_eq!(
        json.map(|m| m.path.to_string()),
        Some("std::json::decode".to_owned())
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn module_file_inverts_discover_on_bad_names() {
    let root = temp_dir("module_file_rules");
    write(
        &root,
        &[
            "cheby.toml",
            "main.cheby",
            "other/x.cheby",
            "src/main.cheby",
            "src/web.cheby",
            "src/web/router.cheby",
            "src/main/inner.cheby",
            "src/random_ffi.mjs",
            "src/.hidden.cheby",
            "src/.cache/x.cheby",
            "src/HttpClient.cheby",
            "src/web-server/x.cheby",
            "src/type.cheby",
            "src/a.b.cheby",
            "src/_.cheby",
            "src/.cheby",
        ],
    );
    assert_module_file_inverts_discover(&root, "my_app");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn module_file_is_lexical() {
    let root = Path::new("/work/my_app");
    let path_of = |file: &str| module_file(root, "my_app", Path::new(file)).map(|m| m.path);
    let shown = |file: &str| path_of(file).map(|p| p.to_string());
    // A buffer that is not on disk is still a module.
    assert_eq!(
        module_file(root, "my_app", &root.join("src/web/new_file.cheby")),
        Some(ModuleFile {
            path: ModulePath::root("my_app").child("web").child("new_file"),
            file: PathBuf::from("src/web/new_file.cheby"),
            display: "src/web/new_file.cheby".to_owned(),
        })
    );
    assert_eq!(
        shown("/work/my_app/src/main.cheby").as_deref(),
        Some("my_app")
    );
    assert_eq!(shown("src/main.cheby").as_deref(), Some("my_app"));
    assert_eq!(
        shown("src/main/main.cheby").as_deref(),
        Some("my_app::main::main")
    );
    for outside in [
        "/work/my_app",
        "/work/my_app/src",
        "/work/my_app/cheby.toml",
        "/work/my_app/main.cheby",
        "/work/other/src/main.cheby",
        "/work/my_app/src/../src/main.cheby",
        "/work/my_app/src/a/../b.cheby",
        "src",
        "../my_app/src/main.cheby",
        "src/notes.txt",
        "src/web.cheby.bak",
        "src/web/Router.cheby",
        "src/if.cheby",
        "src/web/_.cheby",
        "src/js-helpers/x.cheby",
        "src/.git/x.cheby",
        "src/.cheby",
    ] {
        assert_eq!(path_of(outside), None, "{outside}");
    }
}

/// Directories nest as deep under `src/` as `discover` walks, and no
/// deeper.
#[test]
fn module_file_follows_the_depth_limit() {
    let root = temp_dir("module_file_depth");
    let deep = |levels: usize| {
        let mut file = PathBuf::from(SOURCE_DIR);
        for _ in 0..levels {
            file.push("d");
        }
        file.push("m.cheby");
        file
    };
    write(&root, &[deep(64).to_str().unwrap()]);
    assert_module_file_inverts_discover(&root, "app");
    write(&root, &[deep(65).to_str().unwrap()]);
    let mut diags = Vec::new();
    assert!(discover(&root, "app", &mut diags).is_err());
    assert_eq!(module_file(&root, "app", &deep(65)), None);
    std::fs::remove_dir_all(&root).unwrap();
}

/// `parse_at` checks `[native]`'s sources on disk as `load` does, and
/// `parse` does not.
#[test]
fn parse_at_checks_native_sources_on_disk() {
    let text = format!("{NATIVE_HEAD}\n[native]\nsources = [\"src/ok.c\", \"src/missing.c\"]\n");
    let (root, loaded, from_load) = load_native("parse_at", &text, &["src/ok.c"]);
    let mut sources = SourceMap::new();
    let file = sources.add_file(MANIFEST_FILE, text.as_str()).unwrap();
    let mut diags = Vec::new();
    let manifest = Manifest::parse_at(file, &text, &root, &mut diags);
    sources.sort(&mut diags);
    assert_eq!(manifest, loaded);
    assert_eq!(render_all(&diags, &sources), from_load);
    assert!(
        from_load.contains("error[E0036]: the C source `src/missing.c` does not exist"),
        "{from_load}"
    );
    let (manifest, from_parse) = parse(&text);
    assert_eq!(from_parse, "");
    assert_eq!(
        manifest.unwrap().native.unwrap().sources,
        ["src/ok.c", "src/missing.c"]
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// D-2541, D-2571, D-2708: `[verify]` names modules of the package once
/// each, `level` defaults to `first`, and `target` comes only with the
/// strict level, by default `native` when the package targets it.
#[test]
fn verify_table() {
    let with = |head: &str, table: &str| {
        parse(&format!(
            "name = \"app\"\nversion = \"0.1.0\"\n{head}\n[verify]\n{table}"
        ))
    };
    assert_eq!(
        parse("name = \"app\"\nversion = \"0.1.0\"\n")
            .0
            .unwrap()
            .verify,
        None
    );
    let (manifest, rendered) = with("", "modules = [\"app\", \"app::billing\"]\n");
    assert_eq!(rendered, "");
    assert_eq!(
        manifest.unwrap().verify,
        Some(VerifyTable {
            modules: vec!["app".to_owned(), "app::billing".to_owned()],
            level: VerifyLevel::First,
            target: None,
        })
    );
    for (head, table, target) in [
        ("", "modules = []\nlevel = \"strict\"\n", Target::Native),
        (
            "targets = [\"js\"]",
            "modules = []\nlevel = \"strict\"\n",
            Target::Js,
        ),
        (
            "",
            "modules = []\nlevel = \"strict\"\ntarget = \"js\"\n",
            Target::Js,
        ),
    ] {
        let (manifest, rendered) = with(head, table);
        assert_eq!(rendered, "", "{table}");
        let verify = manifest.unwrap().verify.unwrap();
        assert_eq!(verify.level, VerifyLevel::Strict);
        assert_eq!(verify.target, Some(target), "{head} {table}");
    }
    // The name may come after an inline table, and is checked all the same.
    let (manifest, rendered) =
        parse("verify = { modules = [\"other::m\"] }\nname = \"app\"\nversion = \"0.1.0\"\n");
    assert_eq!(manifest.unwrap().verify, None);
    assert!(
        rendered.starts_with("error[E0036]: `other::m` is not a module of this package\n"),
        "{rendered}"
    );
}

/// D-2571, D-2708: what `[verify]` refuses, each with its message.
#[test]
fn verify_table_errors() {
    let with = |head: &str, table: &str| {
        parse(&format!(
            "name = \"app\"\nversion = \"0.1.0\"\n{head}\n[verify]\n{table}"
        ))
    };
    for (head, table, message) in [
        ("", "level = \"first\"\n", "`[verify]` has no `modules`"),
        (
            "",
            "modules = \"app\"\n",
            "`modules` must be a list of module paths",
        ),
        ("", "modules = [1]\n", "a module path must be a string"),
        (
            "",
            "modules = [\"app::\"]\n",
            "`app::` is not a module path",
        ),
        ("", "modules = [\"App\"]\n", "`App` is not a module path"),
        (
            "",
            "modules = [\"app::fn\"]\n",
            "`app::fn` is not a module path",
        ),
        (
            "",
            "modules = [\"app::a\", \"app::a\"]\n",
            "`app::a` is named twice in `modules`",
        ),
        (
            "",
            "modules = []\nlevel = \"proved\"\n",
            "unknown level `proved`",
        ),
        ("", "modules = []\nlevel = 2\n", "`level` must be a string"),
        (
            "",
            "modules = []\ntarget = \"js\"\n",
            "`target` is allowed only with `level = \"strict\"`",
        ),
        (
            "",
            "modules = []\nlevel = \"strict\"\ntarget = \"wasm\"\n",
            "unknown target `wasm`",
        ),
        (
            "targets = [\"native\"]",
            "modules = []\nlevel = \"strict\"\ntarget = \"js\"\n",
            "the package does not target `js`",
        ),
        (
            "",
            "modules = []\nprove = true\n",
            "unknown key `prove` in `[verify]`",
        ),
    ] {
        let (manifest, rendered) = with(head, table);
        assert_eq!(manifest.unwrap().verify, None, "{table}");
        assert!(
            rendered.starts_with(&format!("error[E0036]: {message}\n")),
            "{table}: {rendered}"
        );
    }
    let (_, rendered) = parse("name = \"app\"\nversion = \"0.1.0\"\nverify = [\"app\"]\n");
    assert!(rendered.contains("`verify` must be a table"), "{rendered}");
}

/// D-2441: `[doc] output` is a directory inside the package and outside
/// `src`.
#[test]
fn doc_output() {
    let with = |table: &str| parse(&format!("name = \"app\"\nversion = \"0.1.0\"\n{table}"));
    assert_eq!(with("").0.unwrap().doc_output, None);
    assert_eq!(with("\n[doc]\n").0.unwrap().doc_output, None);
    for good in ["docs", "./docs", "site/api", "source"] {
        let (manifest, rendered) = with(&format!("\n[doc]\noutput = \"{good}\"\n"));
        assert_eq!(rendered, "");
        assert_eq!(manifest.unwrap().doc_output.as_deref(), Some(good));
    }
    for bad in [
        "",
        ".",
        "src",
        "./src/docs",
        "../docs",
        "docs/../..",
        "/docs",
        "a/../src",
    ] {
        let (manifest, rendered) = with(&format!("\n[doc]\noutput = \"{bad}\"\n"));
        assert_eq!(manifest.unwrap().doc_output, None, "{bad}");
        assert!(
            rendered.starts_with(&format!(
                "error[E0036]: `{bad}` is no directory for the documentation\n"
            )),
            "{rendered}"
        );
    }
    let (_, rendered) = with("\n[doc]\nout = \"docs\"\n");
    assert!(
        rendered.contains("unknown key `out` in `[doc]`")
            && rendered.contains("= help: the only key is `output`"),
        "{rendered}"
    );
    let (_, rendered) = with("doc = \"docs\"\n");
    assert!(rendered.contains("`doc` must be a table"), "{rendered}");
}
