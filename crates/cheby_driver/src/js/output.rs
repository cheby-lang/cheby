//! Writing a JS build's directory (D-2255): as a whole, beside its place,
//! and then moved there, so a host never loads half of a build.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use cheby_js::link::{MAIN, Maps, PROGRAM};
use cheby_js::types;

use crate::cache::Hash128;
use crate::cache::wire::Writer;
use crate::{Cache, Error};

/// The directory of the cache that holds the programs that `cheby run` and
/// `cheby test` ran for `js`, each a directory named by the hash of its
/// files.
pub(crate) const CACHE_DIR: &str = "js";

/// The files of a JS build: each text by its path from the output's
/// directory, with `/`.
pub(crate) type Tree = BTreeMap<String, String>;

/// What a directory of a build holds, which tells one that a later build may
/// replace.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Holds {
    /// A program.
    Build,
    /// Source maps alone.
    Maps,
}

/// Writes `tree` to the directory `dir`, replacing an earlier build there.
/// A directory that holds something else than `holds` is left alone, since
/// `-o` may name any directory.
///
/// # Errors
///
/// When `dir` is a file or holds something else, or cannot be written.
pub(crate) fn replace(dir: &Path, tree: &Tree, holds: Holds) -> Result<(), Error> {
    let dir = std::path::absolute(dir).map_err(|e| failed("write", dir, &e))?;
    let exists = dir.symlink_metadata().is_ok();
    if exists && !is_replaceable(&dir, holds) {
        let what = match holds {
            Holds::Build => "a JS build",
            Holds::Maps => "source maps",
        };
        return Err(Error::new(format!(
            "`{}` holds something else than {what}, so `cheby build` does not replace it",
            dir.display()
        )));
    }
    let parent = dir
        .parent()
        .ok_or_else(|| Error::new(format!("`{}` is no directory to write", dir.display())))?;
    fs::create_dir_all(parent).map_err(|e| failed("create", parent, &e))?;
    let new = beside(&dir, "new");
    write_tree(&new, tree).inspect_err(|_| {
        let _ = fs::remove_dir_all(&new);
    })?;
    let old = beside(&dir, "old");
    if exists {
        fs::rename(&dir, &old).map_err(|e| {
            let _ = fs::remove_dir_all(&new);
            failed("replace", &dir, &e)
        })?;
    }
    if let Err(e) = fs::rename(&new, &dir) {
        // The earlier build comes back.
        let _ = fs::rename(&old, &dir);
        let _ = fs::remove_dir_all(&new);
        return Err(failed("write", &dir, &e));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// The directory of the cache that holds `tree`, written the first time. A
/// later use marks it as used, so that the cache's trim keeps it.
///
/// # Errors
///
/// When the cache cannot be written.
pub(crate) fn in_cache(cache: &Cache, tree: &Tree) -> Result<PathBuf, Error> {
    let mut w = Writer::new();
    for (place, text) in tree {
        w.str(place);
        w.str(text);
    }
    let all = cache.store.layout_dir().join(CACHE_DIR);
    let dir = all.join(Hash128::of(&w.finish()).to_hex());
    if dir.is_dir() {
        if let Ok(f) = fs::File::open(&dir) {
            let _ = f.set_modified(SystemTime::now());
        }
        return Ok(dir);
    }
    let new = beside(&dir, "new");
    let written = write_tree(&new, tree).and_then(|()| {
        fs::rename(&new, &dir).or_else(|e| {
            // Another command wrote the same files first.
            if dir.is_dir() {
                return Ok(());
            }
            Err(failed("write", &dir, &e))
        })
    });
    let _ = fs::remove_dir_all(&new);
    written.map(|()| dir)
}

/// Writes `tree` to the new directory `dir`.
///
/// # Errors
///
/// When a file cannot be written.
pub(crate) fn write_tree(dir: &Path, tree: &Tree) -> Result<(), Error> {
    let mut made: Option<PathBuf> = None;
    for (place, text) in tree {
        let path = dir.join(place);
        let parent = path.parent().unwrap_or(dir);
        if made.as_deref() != Some(parent) {
            fs::create_dir_all(parent).map_err(|e| failed("create", parent, &e))?;
            made = Some(parent.to_path_buf());
        }
        fs::write(&path, text).map_err(|e| failed("write", &path, &e))?;
    }
    Ok(())
}

/// Whether `dir` is a directory that is empty or holds what `holds` says.
fn is_replaceable(dir: &Path, holds: Holds) -> bool {
    let Ok(mut entries) = fs::read_dir(dir) else {
        return false;
    };
    match holds {
        Holds::Build => {
            entries.next().is_none() || (dir.join(MAIN).is_file() && dir.join(PROGRAM).is_file())
        }
        Holds::Maps => entries.all(|entry| {
            entry.is_ok_and(|entry| {
                let path = entry.path();
                path.extension().is_some_and(|e| e == "map") || is_replaceable(&path, holds)
            })
        }),
    }
}

/// Writes a bundle to `file`, as a whole. Its source map goes beside it, or
/// with [`Maps::Apart`] into the directory `apart`, and its types beside it
/// when it has the name of a module (D-2254).
///
/// # Errors
///
/// When a file cannot be written.
pub(crate) fn bundle(
    file: &Path,
    mut text: String,
    map: Option<String>,
    maps: Maps,
    apart: &Path,
) -> Result<(), Error> {
    let name = file
        .file_name()
        .ok_or_else(|| Error::new(format!("`{}` is no file to write", file.display())))?
        .to_string_lossy();
    if let Some(map) = map {
        let name = format!("{name}.map");
        if maps == Maps::Apart {
            replace(apart, &Tree::from([(name, map)]), Holds::Maps)?;
        } else {
            text.push_str("//# sourceMappingURL=");
            // What a URL gives a meaning of its own.
            for c in name.chars() {
                match c {
                    '%' => text.push_str("%25"),
                    '#' => text.push_str("%23"),
                    '?' => text.push_str("%3F"),
                    ' ' => text.push_str("%20"),
                    c => text.push(c),
                }
            }
            text.push('\n');
            replace_file(&file.with_file_name(&name), &map)?;
        }
    }
    if file.extension().is_some_and(|e| e == "mjs") {
        replace_file(&file.with_extension("d.mts"), types::PROGRAM)?;
    }
    replace_file(file, &text)
}

/// Writes `text` to `path` as a whole.
fn replace_file(path: &Path, text: &str) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| failed("create", parent, &e))?;
    }
    let new = beside(path, "new");
    fs::write(&new, text)
        .and_then(|()| fs::rename(&new, path))
        .map_err(|e| {
            let _ = fs::remove_file(&new);
            failed("write", path, &e)
        })
}

/// `path` with `suffix` at the end of its name.
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// A name next to `dir` that no other command uses.
fn beside(dir: &Path, what: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let name = dir
        .file_name()
        .map_or_default(|name| name.to_string_lossy().into_owned());
    dir.with_file_name(format!(".{name}.{what}-{}-{n}", crate::process_id()))
}

fn failed(what: &str, path: &Path, e: &std::io::Error) -> Error {
    Error::new(format!("cannot {what} `{}`: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Holds, MAIN, PROGRAM, Tree, replace};

    fn tree(files: &[(&str, &str)]) -> Tree {
        let own = |(place, text): &(&str, &str)| ((*place).to_owned(), (*text).to_owned());
        files.iter().map(own).collect()
    }

    #[test]
    fn a_build_replaces_an_earlier_one_and_nothing_else() {
        let base = std::env::temp_dir().join(format!("cheby-js-output-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("build").join("js").join("app");
        let first = [(MAIN, "1"), (PROGRAM, "1"), ("app/old.cheby.mjs", "1")];
        replace(&dir, &tree(&first), Holds::Build).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("app/old.cheby.mjs")).unwrap(),
            "1"
        );
        let second = [(MAIN, "2"), (PROGRAM, "2"), ("std/list.mjs", "2")];
        replace(&dir, &tree(&second), Holds::Build).unwrap();
        assert_eq!(fs::read_to_string(dir.join(MAIN)).unwrap(), "2");
        assert!(!dir.join("app").exists());
        // Nothing is left beside it.
        assert_eq!(fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);

        let mine = base.join("mine");
        fs::create_dir_all(&mine).unwrap();
        replace(&mine, &tree(&first), Holds::Build).unwrap();
        fs::remove_file(mine.join(MAIN)).unwrap();
        let error = replace(&mine, &tree(&first), Holds::Build).unwrap_err();
        assert!(
            error.message().contains("does not replace it"),
            "{}",
            error.message()
        );
        assert!(mine.join(PROGRAM).exists());
        fs::remove_dir_all(&base).unwrap();
    }
}
