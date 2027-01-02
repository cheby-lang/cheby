//! The files whose change runs a command of `--watch` again (D-3290).
//!
//! They are what the command reads of the user's: of the package and of
//! each dependency that is read in place, `cheby.toml`, `cheby.lock`, the
//! `.cheby`, `.c` and `.h` files under `src/`, and the C sources that
//! `[native]` names elsewhere, with the headers beside them. A single file
//! (D-1949) stands alone. A package from the store never changes (D-1878).
//!
//! [`Inputs::stamps`] says what the files are like now, and
//! [`first_change`] which one differs. Whoever watches the directories of
//! [`Inputs::dirs`] only needs to hear that something happened in them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cheby_diag::SourceMap;
use cheby_package::{MANIFEST_FILE, Manifest};
use cheby_pkg::LOCK_FILE;

/// The directory of a package's modules.
const SRC: &str = "src";

/// The deepest `src/` nesting that is looked at, which also ends a loop of
/// symbolic links.
const MAX_DEPTH: usize = 64;

/// The modified time and the length of each file.
pub type Stamps = BTreeMap<PathBuf, (Option<SystemTime>, u64)>;

/// What a command of `--watch` reads.
#[derive(Debug)]
pub struct Inputs(Kind);

#[derive(Debug)]
enum Kind {
    Package {
        root: PathBuf,
        packages: Vec<Watched>,
    },
    File(PathBuf),
}

/// A package whose files may change.
#[derive(Debug)]
struct Watched {
    root: PathBuf,
    /// The C sources outside `src/`.
    native: Vec<PathBuf>,
}

/// A directory to watch.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Dir {
    pub path: PathBuf,
    /// Whether the directories below it are watched too.
    pub recursive: bool,
}

impl Inputs {
    /// The files of the package at `root`.
    #[must_use]
    pub fn package(root: &Path) -> Self {
        let mut inputs = Self(Kind::Package {
            root: root.to_path_buf(),
            packages: vec![Watched {
                root: root.to_path_buf(),
                native: Vec::new(),
            }],
        });
        inputs.refresh();
        inputs
    }

    /// The single file at `path`.
    #[must_use]
    pub fn file(path: &Path) -> Self {
        Self(Kind::File(path.to_path_buf()))
    }

    /// Reads the manifests again, which say what the dependencies and the C
    /// sources are. While the package's own manifest cannot be used, what it
    /// said before holds. Its errors are the command's to report.
    pub fn refresh(&mut self) {
        let Kind::Package { root, packages } = &mut self.0 else {
            return;
        };
        let (mut sources, mut ignored) = (SourceMap::new(), Vec::new());
        let Ok(Some(manifest)) = Manifest::load(root, &mut sources, &mut ignored) else {
            return;
        };
        let roots = crate::dependencies::local_roots(root, &manifest, &mut sources, &mut ignored);
        *packages = vec![Watched {
            native: native(root, &manifest),
            root: root.clone(),
        }];
        packages.extend(roots.into_iter().filter(|dir| dir != root).map(|dir| {
            let manifest = Manifest::load(&dir, &mut sources, &mut ignored);
            Watched {
                native: manifest
                    .ok()
                    .flatten()
                    .map_or_default(|manifest| native(&dir, &manifest)),
                root: dir,
            }
        }));
    }

    /// The directories that hold the files, as far as they exist: for a
    /// package that is missing, the nearest one above it, so that its coming
    /// is seen.
    #[must_use]
    pub fn dirs(&self) -> BTreeSet<Dir> {
        let flat = |path: &Path| {
            path.ancestors().find(|dir| dir.is_dir()).map(|dir| Dir {
                path: dir.to_path_buf(),
                recursive: false,
            })
        };
        match &self.0 {
            Kind::File(path) => {
                // An edit through a symbolic link changes the file it names.
                let real = cheby_package::canonicalize(path).ok();
                [Some(path.as_path()), real.as_deref()]
                    .into_iter()
                    .flatten()
                    .filter_map(|path| flat(path.parent()?))
                    .collect()
            }
            Kind::Package { packages, .. } => {
                let mut dirs = BTreeSet::new();
                for package in packages {
                    dirs.extend(flat(&package.root));
                    dirs.extend(
                        package
                            .native
                            .iter()
                            .filter_map(|source| flat(source.parent()?)),
                    );
                    let src = package.root.join(SRC);
                    if src.is_dir() {
                        dirs.insert(Dir {
                            path: src,
                            recursive: true,
                        });
                    }
                }
                dirs
            }
        }
    }

    /// The stamp of every file that is there.
    #[must_use]
    pub fn stamps(&self) -> Stamps {
        let mut found = Stamps::new();
        match &self.0 {
            Kind::File(path) => stamp(path.clone(), &mut found),
            Kind::Package { packages, .. } => {
                for package in packages {
                    stamp(package.root.join(MANIFEST_FILE), &mut found);
                    stamp(package.root.join(LOCK_FILE), &mut found);
                    walk(&package.root.join(SRC), 0, &mut found);
                    let mut beside = BTreeSet::new();
                    for source in &package.native {
                        stamp(source.clone(), &mut found);
                        beside.extend(source.parent());
                    }
                    for dir in beside {
                        headers(dir, &mut found);
                    }
                }
            }
        }
        found
    }

    /// `path` as a message names it: from the package's directory, or whole
    /// for a file of a dependency.
    #[must_use]
    pub fn shown(&self, path: &Path) -> String {
        match &self.0 {
            Kind::Package { root, .. } => path.strip_prefix(root).map_or_else(
                |_| path.display().to_string(),
                |path| path.display().to_string().replace('\\', "/"),
            ),
            Kind::File(_) => path
                .file_name()
                .map_or_default(|name| name.to_string_lossy().into_owned()),
        }
    }
}

/// The first file, by its path, whose stamp differs between `old` and
/// `new`, or that only one of them has.
#[must_use]
pub fn first_change<'a>(old: &'a Stamps, new: &'a Stamps) -> Option<&'a Path> {
    let changed = new
        .iter()
        .find(|(path, stamp)| old.get(*path) != Some(*stamp));
    let gone = old.keys().find(|path| !new.contains_key(*path));
    [changed.map(|(path, _)| path), gone]
        .into_iter()
        .flatten()
        .min()
        .map(PathBuf::as_path)
}

/// The C sources of `manifest` outside `src/`.
fn native(root: &Path, manifest: &Manifest) -> Vec<PathBuf> {
    let src = root.join(SRC);
    manifest
        .native
        .iter()
        .flat_map(|table| &table.sources)
        .map(|source| root.join(source))
        .filter(|source| !source.starts_with(&src))
        .collect()
}

/// Adds the stamp of the file at `path`, if there is one.
fn stamp(path: PathBuf, found: &mut Stamps) {
    if let Ok(meta) = std::fs::metadata(&path)
        && !meta.is_dir()
    {
        found.insert(path, (meta.modified().ok(), meta.len()));
    }
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .is_some_and(|found| extensions.iter().any(|extension| found == *extension))
}

/// Adds the sources under `dir`, following symbolic links as the discovery
/// of modules does.
fn walk(dir: &Path, depth: usize, found: &mut Stamps) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if has_extension(&path, &[crate::EXTENSION, "c", "h"]) {
            stamp(path, found);
        } else if path.is_dir() {
            walk(&path, depth.saturating_add(1), found);
        }
    }
}

/// Adds the headers in `dir`.
fn headers(dir: &Path, found: &mut Stamps) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if has_extension(&path, &["h"]) {
            stamp(path, found);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory that is removed when the test ends.
    struct TempDir(PathBuf);

    impl TempDir {
        fn create(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("cheby-watched-{}-{name}", std::process::id()));
            // An earlier process of this id may have left it.
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write(dir: &TempDir, path: &str, text: &str) {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// The files of `inputs`, from `dir`, in order. The paths themselves may
    /// sort otherwise: a dependency's has no symbolic links, and macOS's
    /// temporary directory is behind one.
    fn names(dir: &TempDir, inputs: &Inputs) -> Vec<String> {
        let real = cheby_package::canonicalize(dir.path()).unwrap();
        let mut names: Vec<String> = inputs
            .stamps()
            .keys()
            .map(|path| {
                let path = path
                    .strip_prefix(dir.path())
                    .or_else(|_| path.strip_prefix(&real))
                    .unwrap();
                path.display().to_string().replace('\\', "/")
            })
            .collect();
        names.sort_unstable();
        names
    }

    // @decisions: D-3290
    #[test]
    fn what_a_command_reads_is_watched() {
        let dir = TempDir::create("files");
        write(
            &dir,
            "app/cheby.toml",
            "name = \"app\"\nversion = \"0.1.0\"\ncapabilities = [\"foreign\"]\n\n\
             [dependencies]\nunits = { path = \"../units\" }\n\n\
             [native]\nsources = [\"c/a.c\", \"src/b.c\"]\n",
        );
        for path in [
            "app/cheby.lock",
            "app/cheby.failures",
            "app/README.md",
            "app/build/native/app.c",
            "app/c/a.c",
            "app/c/a.h",
            "app/c/unused.c",
            "app/src/b.c",
            "app/src/b.h",
            "app/src/deep/down.cheby",
            "app/src/main.cheby",
            "app/src/notes.txt",
        ] {
            write(&dir, path, "");
        }
        let root = dir.path().join("app");
        let mut inputs = Inputs::package(&root);
        let own = [
            "app/c/a.c",
            "app/c/a.h",
            "app/cheby.lock",
            "app/cheby.toml",
            "app/src/b.c",
            "app/src/b.h",
            "app/src/deep/down.cheby",
            "app/src/main.cheby",
        ];
        assert_eq!(names(&dir, &inputs), own);

        // The dependency is missing, so the directory it will be in is
        // watched, and its coming is a change.
        let before = inputs.stamps();
        let real = cheby_package::canonicalize(dir.path()).unwrap();
        let above = Dir {
            path: real.clone(),
            recursive: false,
        };
        assert!(inputs.dirs().contains(&above), "{:?}", inputs.dirs());
        write(
            &dir,
            "units/cheby.toml",
            "name = \"units\"\nversion = \"1.0.0\"\nkind = \"library\"\n",
        );
        write(&dir, "units/src/main.cheby", "");
        let after = inputs.stamps();
        let manifest = real.join("units/cheby.toml");
        assert_eq!(first_change(&before, &after), Some(manifest.as_path()));

        // A manifest that cannot be used leaves the dependency watched.
        write(&dir, "app/cheby.toml", "name = ");
        inputs.refresh();
        let all: Vec<&str> = own
            .into_iter()
            .chain(["units/cheby.toml", "units/src/main.cheby"])
            .collect();
        assert_eq!(names(&dir, &inputs), all);
        assert_eq!(inputs.shown(&root.join("src/main.cheby")), "src/main.cheby");
    }

    // @decisions: D-3290
    #[test]
    fn a_change_is_a_stamp_that_differs() {
        let of = |files: &[(&str, u64)]| -> Stamps {
            files
                .iter()
                .map(|(path, len)| (PathBuf::from(path), (None, *len)))
                .collect()
        };
        let old = of(&[("a", 1), ("b", 2)]);
        assert_eq!(first_change(&old, &old), None);
        for (new, path) in [
            (of(&[("a", 1), ("b", 3)]), "b"),
            (of(&[("b", 2)]), "a"),
            (of(&[("a", 1), ("b", 2), ("c", 0)]), "c"),
            (of(&[("b", 3)]), "a"),
        ] {
            assert_eq!(first_change(&old, &new), Some(Path::new(path)));
        }
    }
}
