//! `cheby new <name>` (D-1032, spec §13.1): creates the directory `<name>`
//! in the working directory with the smallest package that runs, in the
//! form `cheby fmt` produces at 100 columns, the width CP2 chose (D-1252),
//! and at the other widths it measured (D-1150).
//!
//! D-1214: the files' texts, the silent success and the
//! error texts are the user's answer to the wave plan's §7 Q6 (1).

use std::io::Write as _;
use std::path::{Path, PathBuf};

use cheby_driver::Kind;

/// The `.gitignore` of a new package: the build's output directory.
pub(crate) const GITIGNORE: &str = "build/\n";

/// The package name the standard library reserves (spec §7.1, D-058), which
/// `cheby_package` refuses in a manifest although it is a `LOWER` name.
const RESERVED_NAME: &str = "std";

/// What `cheby new` writes besides the package itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Extras {
    /// `AGENTS.md`, the guide for coding agents (D-1952).
    pub guide: bool,
    /// `docs/`, which GitHub Pages can publish, and the `[doc]` table that
    /// makes `cheby doc` write there (D-2443).
    pub docs: bool,
}

/// The `cheby.toml` of a new package `name` (D-097); a program's names no
/// kind (D-1851), every package declares that it reaches nothing yet with
/// `capabilities = []` (D-2500, D-2638), and with `docs` the table `[doc]`
/// names the directory of the pages (D-2443).
pub(crate) fn manifest(name: &str, kind: Kind, docs: bool) -> String {
    let kind = match kind {
        Kind::Program => "",
        Kind::Library => "kind = \"library\"\n",
    };
    let docs = if docs {
        "\n[doc]\noutput = \"docs\"\n"
    } else {
        ""
    };
    format!("name = \"{name}\"\nversion = \"0.1.0\"\n{kind}capabilities = []\n{docs}")
}

/// The `src/main.cheby` of a new package `name`: a `//!` comment and a
/// `main` that prints 001's greeting.
pub(crate) fn main_source(name: &str) -> String {
    format!(
        "//! The {name} program.\n\nimport std::io\n\nfn main() {{\n  io::println(\"Hello, world!\")\n}}\n"
    )
}

/// The `src/main.cheby` of a new library `name`: a `//!` comment, one
/// `pub` function with an example in its doc comment (D-2443), and its test
/// (D-1872).
pub(crate) fn library_source(name: &str) -> String {
    format!(
        "//! The {name} library.\n\n/// The sum of `a` and `b`.\n///\n/// ```cheby\n/// assert {name}::add(1, 2) == 3\n/// ```\npub fn add(a: Int, b: Int) -> Int {{\n  a + b\n}}\n\ntest \"add sums\" {{\n  assert add(-1, 1) == 0\n}}\n"
    )
}

/// Why `cheby new` failed. Each is a tool error without a code, status 1
/// (D-464).
#[derive(Debug)]
pub(crate) enum NewError {
    /// `name` is not a valid package name; `suggestion` is a valid one
    /// close to it, when `cheby_package` has one.
    InvalidName {
        name: String,
        suggestion: Option<String>,
    },
    /// `name` is a valid name, but the one the standard library reserves.
    ReservedName { name: String },
    /// A file, a link or a directory `name` exists already; it is not
    /// touched.
    Exists { name: String },
    /// `path` (as the user sees it, with `/`) could not be created or
    /// written. Everything the command created before is removed.
    Create { path: String, error: std::io::Error },
}

impl NewError {
    /// The `error:` line's message.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::InvalidName { name, .. } => format!(
                "`{name}` is not a valid package name: package names are lower-case identifiers, \
                 such as `my_app`"
            ),
            // D-1215: the answer's form, with the
            // manifest's reason (D-058).
            Self::ReservedName { name } => format!(
                "`{name}` is not a valid package name: it is reserved for the standard library"
            ),
            Self::Exists { name } => format!("`{name}` already exists"),
            Self::Create { path, error } => format!("cannot create `{path}`: {error}"),
        }
    }

    /// The `help:` line that follows the error, if any.
    pub(crate) fn help(&self) -> Option<String> {
        match self {
            Self::InvalidName {
                suggestion: Some(suggestion),
                ..
            } => Some(format!("try `{suggestion}`")),
            Self::InvalidName { .. }
            | Self::ReservedName { .. }
            | Self::Exists { .. }
            | Self::Create { .. } => None,
        }
    }
}

/// Creates the package `name` under `base` (the working directory when
/// `base` is empty) with exactly `cheby.toml`, `src/main.cheby` and
/// `.gitignore`, and what `extras` asks for: the guide for coding agents as
/// `AGENTS.md` (D-1952), and `docs/` with a first page and the `.nojekyll`
/// that makes GitHub Pages publish the files as they are (D-2443). It runs no `git init` and prints nothing. An invalid name
/// or an existing path writes nothing.
pub(crate) fn new_package(
    base: &Path,
    name: &str,
    kind: Kind,
    extras: Extras,
) -> Result<(), NewError> {
    new_package_with(base, name, kind, extras, &mut write_new_file)
}

/// [`new_package`], with the function that writes each file, so that a
/// test can fail a write part-way.
fn new_package_with(
    base: &Path,
    name: &str,
    kind: Kind,
    extras: Extras,
    write: &mut dyn FnMut(&Path, &str) -> std::io::Result<()>,
) -> Result<(), NewError> {
    if !cheby_driver::is_valid_name(name) {
        return Err(NewError::InvalidName {
            name: name.to_owned(),
            suggestion: cheby_driver::suggest_name(name),
        });
    }
    if name == RESERVED_NAME {
        return Err(NewError::ReservedName {
            name: name.to_owned(),
        });
    }
    let dir = base.join(name);
    let create_error = |path: String, error: std::io::Error| NewError::Create { path, error };
    // A dangling link exists too: `symlink_metadata` does not follow it.
    match std::fs::symlink_metadata(&dir) {
        Ok(_) => {
            return Err(NewError::Exists {
                name: name.to_owned(),
            });
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(create_error(name.to_owned(), e)),
    }
    // `create_dir`, not `create_dir_all`: a path made in the meantime is
    // never written into.
    if let Err(e) = std::fs::create_dir(&dir) {
        return Err(if e.kind() == std::io::ErrorKind::AlreadyExists {
            NewError::Exists {
                name: name.to_owned(),
            }
        } else {
            create_error(name.to_owned(), e)
        });
    }
    let mut created = vec![Created::Dir(dir.clone())];
    let filled = fill(&dir, name, kind, extras, write, &mut created);
    if filled.is_err() {
        // Remove what this command created, the newest first. Anything
        // else found in the directory stays, and so does the directory
        // that holds it. A removal that fails cannot be reported better
        // than the error that caused it.
        for entry in created.iter().rev() {
            let _ = match entry {
                Created::Dir(path) => std::fs::remove_dir(path),
                Created::File(path) => std::fs::remove_file(path),
            };
        }
    }
    filled
}

/// A path `cheby new` created, removed again when a later step fails.
enum Created {
    Dir(PathBuf),
    File(PathBuf),
}

/// Writes the package's files into the new directory `dir`, recording each
/// path it creates in `created`.
fn fill(
    dir: &Path,
    name: &str,
    kind: Kind,
    extras: Extras,
    write: &mut dyn FnMut(&Path, &str) -> std::io::Result<()>,
    created: &mut Vec<Created>,
) -> Result<(), NewError> {
    let shown = |rel: &str| format!("{name}/{rel}");
    for (rel, wanted) in [("src", true), ("docs", extras.docs)] {
        if !wanted {
            continue;
        }
        let path = dir.join(rel);
        std::fs::create_dir(&path).map_err(|error| NewError::Create {
            path: shown(rel),
            error,
        })?;
        created.push(Created::Dir(path));
    }
    let mut files = vec![
        ("cheby.toml", manifest(name, kind, extras.docs)),
        (
            "src/main.cheby",
            match kind {
                Kind::Program => main_source(name),
                Kind::Library => library_source(name),
            },
        ),
        (".gitignore", GITIGNORE.to_owned()),
    ];
    if extras.guide {
        // The guide for coding agents, as `cheby guide` prints it (D-1952).
        files.push((crate::guide::FILE, crate::guide::GUIDE.to_owned()));
    }
    if extras.docs {
        files.push(("docs/index.html", cheby_doc::html::placeholder(name)));
        files.push(("docs/.nojekyll", String::new()));
    }
    for (rel, text) in files {
        let path = rel
            .split('/')
            .fold(dir.to_path_buf(), |p, part| p.join(part));
        let written = write(&path, &text);
        // A file that was opened is removed even when its write failed;
        // one that another process made first (`create_new` refused it)
        // is not this command's.
        let theirs = matches!(&written, Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists);
        if !theirs && std::fs::symlink_metadata(&path).is_ok() {
            created.push(Created::File(path));
        }
        written.map_err(|error| NewError::Create {
            path: shown(rel),
            error,
        })?;
    }
    Ok(())
}

/// Writes `text` to the new file `path`, which must not exist.
fn write_new_file(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(text.as_bytes())?;
    file.flush()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use cheby_test_support::cache::FreshDir;

    use super::{
        Extras, GITIGNORE, Kind, NewError, library_source, main_source, manifest, new_package,
        new_package_with,
    };

    /// The widths CP2 chose from (D-1150); it chose 100, `cheby_fmt::WIDTH`
    /// (D-1252). The skeleton stays a fixed point at all three.
    const WIDTHS: [usize; 3] = [80, 100, 120];

    /// Neither the guide nor `docs/`.
    const BARE: Extras = Extras {
        guide: false,
        docs: false,
    };

    /// The skeleton is a fixed point of the formatter at every measured
    /// width, the chosen one included, for short and long names (D-1032,
    /// D-1150, D-1252).
    // @decisions: D-1032
    #[test]
    fn cheby_new_skeleton_is_a_fmt_fixed_point() {
        assert!(WIDTHS.contains(&cheby_fmt::WIDTH));
        let long = "a".repeat(130);
        for name in ["app", "my_app", "x1", long.as_str()] {
            for source in [main_source(name), library_source(name)] {
                for width in WIDTHS {
                    let formatted = cheby_fmt::format_source(&source, width).unwrap();
                    assert_eq!(formatted, source, "{name} at {width}");
                }
            }
        }
    }

    /// The texts of the user's answer (§7 Q6 (1)).
    #[test]
    fn cheby_new_skeleton_texts() {
        assert_eq!(
            manifest("my_app", Kind::Program, false),
            "name = \"my_app\"\nversion = \"0.1.0\"\ncapabilities = []\n"
        );
        assert_eq!(
            main_source("my_app"),
            "//! The my_app program.\n\nimport std::io\n\nfn main() {\n  io::println(\"Hello, world!\")\n}\n"
        );
        assert_eq!(GITIGNORE, "build/\n");
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn cheby_new_writes_exactly_three_files() {
        let base = FreshDir::create("cheby-new").unwrap();
        new_package(base.path(), "my_app", Kind::Program, BARE).unwrap();
        let dir = base.path().join("my_app");
        assert_eq!(names_in(&dir), [".gitignore", "cheby.toml", "src"]);
        assert_eq!(names_in(&dir.join("src")), ["main.cheby"]);
        let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).unwrap();
        assert_eq!(read("cheby.toml"), manifest("my_app", Kind::Program, false));
        assert_eq!(read("src/main.cheby"), main_source("my_app"));
        assert_eq!(read(".gitignore"), GITIGNORE);
    }

    /// A library names its kind and has a library's root module (D-1872).
    /// D-1952: with the guide, the package has a fourth file, `AGENTS.md`,
    /// with the text `cheby guide` prints.
    // @decisions: D-1952
    #[test]
    fn cheby_new_writes_the_guide() {
        let base = FreshDir::create("cheby-new-guide").unwrap();
        let extras = Extras {
            guide: true,
            docs: false,
        };
        new_package(base.path(), "my_app", Kind::Program, extras).unwrap();
        let dir = base.path().join("my_app");
        assert_eq!(
            names_in(&dir),
            [".gitignore", "AGENTS.md", "cheby.toml", "src"]
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
            crate::guide::GUIDE
        );
    }

    /// D-2443: with `docs/`, the manifest names it, and `cheby doc` may
    /// replace the page in it.
    // @decisions: D-2443
    #[test]
    fn cheby_new_sets_up_the_docs() {
        let base = FreshDir::create("cheby-new-docs").unwrap();
        let extras = Extras {
            guide: false,
            docs: true,
        };
        new_package(base.path(), "geometry", Kind::Library, extras).unwrap();
        let dir = base.path().join("geometry");
        assert_eq!(names_in(&dir), [".gitignore", "cheby.toml", "docs", "src"]);
        assert_eq!(names_in(&dir.join("docs")), [".nojekyll", "index.html"]);
        let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).unwrap();
        assert_eq!(
            read("cheby.toml"),
            "name = \"geometry\"\nversion = \"0.1.0\"\nkind = \"library\"\ncapabilities = []\n\n\
             [doc]\noutput = \"docs\"\n"
        );
        let page = read("docs/index.html");
        let first = page.lines().next().unwrap();
        assert!(first.contains(cheby_doc::html::MARKER), "{page}");
        assert!(page.contains("<h1>geometry</h1>"), "{page}");
    }

    /// A failed write also removes `docs/`.
    #[test]
    fn cheby_new_failed_docs_are_removed() {
        let base = FreshDir::create("cheby-new-docs").unwrap();
        let mut write = |path: &Path, text: &str| {
            if path.ends_with("docs/.nojekyll") {
                return Err(std::io::Error::other("disk full"));
            }
            std::fs::write(path, text)
        };
        let extras = Extras {
            guide: true,
            docs: true,
        };
        let err =
            new_package_with(base.path(), "my_app", Kind::Program, extras, &mut write).unwrap_err();
        assert_eq!(
            err.message(),
            "cannot create `my_app/docs/.nojekyll`: disk full"
        );
        assert_eq!(names_in(base.path()), Vec::<String>::new());
    }

    #[test]
    fn cheby_new_library_writes_its_kind() {
        let base = FreshDir::create("cheby-new").unwrap();
        new_package(base.path(), "geometry", Kind::Library, BARE).unwrap();
        let dir = base.path().join("geometry");
        assert_eq!(names_in(&dir), [".gitignore", "cheby.toml", "src"]);
        let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).unwrap();
        assert_eq!(
            read("cheby.toml"),
            "name = \"geometry\"\nversion = \"0.1.0\"\nkind = \"library\"\ncapabilities = []\n"
        );
        assert_eq!(read("src/main.cheby"), library_source("geometry"));
    }

    /// The error texts and help lines of the answer; nothing is written.
    #[test]
    fn cheby_new_name_errors() {
        let base = FreshDir::create("cheby-new").unwrap();
        let err = new_package(base.path(), "MyApp", Kind::Program, BARE).unwrap_err();
        assert_eq!(
            err.message(),
            "`MyApp` is not a valid package name: package names are lower-case identifiers, \
             such as `my_app`"
        );
        assert_eq!(err.help().as_deref(), Some("try `my_app`"));
        let err = new_package(base.path(), "---", Kind::Program, BARE).unwrap_err();
        assert!(matches!(err, NewError::InvalidName { .. }));
        assert_eq!(err.help(), None);
        let err = new_package(base.path(), "type", Kind::Program, BARE).unwrap_err();
        assert_eq!(err.help().as_deref(), Some("try `type_`"));
        let err = new_package(base.path(), "std", Kind::Program, BARE).unwrap_err();
        assert_eq!(
            err.message(),
            "`std` is not a valid package name: it is reserved for the standard library"
        );
        assert_eq!(err.help(), None);
        assert_eq!(names_in(base.path()), Vec::<String>::new());
    }

    /// A write that fails after the directory exists removes what the
    /// command created and reports the write's error.
    #[test]
    fn cheby_new_failed_write_removes_what_it_created() {
        let base = FreshDir::create("cheby-new").unwrap();
        let mut calls = 0;
        let mut write = |path: &Path, text: &str| {
            calls += 1;
            if calls == 2 {
                // The file is created, then the write fails.
                std::fs::write(path, "")?;
                return Err(std::io::Error::other("disk full"));
            }
            std::fs::write(path, text)
        };
        let err =
            new_package_with(base.path(), "my_app", Kind::Program, BARE, &mut write).unwrap_err();
        assert_eq!(
            err.message(),
            "cannot create `my_app/src/main.cheby`: disk full"
        );
        assert_eq!(err.help(), None);
        assert_eq!(names_in(base.path()), Vec::<String>::new());
    }

    /// The removal leaves what the command did not create.
    #[test]
    fn cheby_new_failed_write_keeps_other_files() {
        let base = FreshDir::create("cheby-new").unwrap();
        let dir = base.path().join("my_app");
        let mut write = |path: &Path, _: &str| {
            std::fs::write(dir.join("other"), "")?;
            Err(std::io::Error::other(format!("no {}", path.display())))
        };
        let err =
            new_package_with(base.path(), "my_app", Kind::Program, BARE, &mut write).unwrap_err();
        assert!(
            err.message()
                .starts_with("cannot create `my_app/cheby.toml`: ")
        );
        assert_eq!(names_in(base.path()), ["my_app"]);
        assert_eq!(names_in(&dir), ["other"]);
    }
}
