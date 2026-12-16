//! Hand-written JS files: the runtime's, std's kernels and the files that a
//! package's `@external(js, "./…", …)` names (§12.5, D-208, D-2258).
//!
//! [`Files`] collects them. It follows their imports, gives each file its
//! place in the output, and checks that what they import exists, so that a
//! mistake is an error of `cheby` and not of the host. The directory build
//! writes [`Files::output`] of each, and `crate::bundle` joins them.
//!
//! # Places
//!
//! Every file has one place in the output, its path from the output's root
//! with `/`. It is also the file's identity here:
//!
//! - a file under a package's `src/` goes to `<package>/`, where the compiled
//!   modules are, so `src/sub/a.mjs` of `geo` is `geo/sub/a.mjs`;
//! - a file elsewhere in the package goes to `<package>/$root/`, since
//!   `../js/a.mjs` would otherwise land outside the package's directory,
//!   perhaps on another package;
//! - files that are embedded in `cheby` are named by their places already:
//!   `runtime-js/rt.mjs`, `std/list.mjs`.
//!
//! The place of a file on disk comes from its path with symbolic links
//! resolved. Two names of one file are then one module in the output, with one
//! state, as they are for a host that runs the package from its sources.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

mod scan;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use scan::{At, Lines, declared, parse, range, size, written};
use scan::{Name, Scan, scan};

/// The module that a foreign file imports for the helpers of §12.5.2.
pub const FFI: &str = "cheby:ffi";
/// The file that [`FFI`] stands for.
pub const FFI_FILE: &str = "runtime-js/ffi.mjs";
/// The directory of an output package for files outside its `src/`.
const ROOT: &str = "$root";

/// An error in a hand-written file, or in what names one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Error {
    /// Where it is, or `None` when it is in the `@external` that names the
    /// file, whose place the caller knows.
    pub place: Option<Place>,
    pub message: String,
}

/// A position in a hand-written file.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Place {
    /// The file, as messages show it.
    pub file: String,
    /// From 1.
    pub line: u32,
    /// In characters, from 1.
    pub column: u32,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(Place { file, line, column }) = &self.place {
            write!(f, "{file}:{line}:{column}: ")?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl Error {
    /// An error in the `@external` itself.
    fn external(message: String) -> Self {
        Self {
            place: None,
            message,
        }
    }
}

/// A package whose files an `@external` may name.
#[derive(Clone, Debug)]
pub struct Package {
    /// Its directory in the output, which is its name.
    pub dir: String,
    /// The directory of its `cheby.toml`.
    pub root: PathBuf,
    /// What messages and source maps write before a path from `root`: empty,
    /// or a path that ends in `/`.
    pub shown: String,
}

/// What an import or an `@external` names.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Target {
    /// A hand-written file, by its place in the output.
    File(String),
    /// A host module or a bare specifier, as it is written. The host, or the
    /// user, provides it.
    Host(String),
}

/// One hand-written file.
#[derive(Debug)]
pub struct File {
    /// How messages and source maps name the file.
    pub shown: String,
    /// The text as it is written.
    pub text: Arc<str>,
    /// Whether the file is embedded in `cheby`.
    pub own: bool,
    /// Where the file is on disk.
    disk: Option<Disk>,
    /// What the file imports, in its order.
    pub(crate) requests: Vec<Request>,
    /// Its exports, or `None` for a file that is not parsed.
    exports: Option<Exports>,
}

impl File {
    /// Whether the file is JavaScript. Every other file is copied as it is.
    pub(crate) fn is_js(&self) -> bool {
        is_js(&self.shown)
    }

    /// The files that the file imports statically, by their places, each with
    /// the start of the specifier's literal.
    pub(crate) fn imports(&self) -> impl Iterator<Item = (usize, &str)> {
        self.requests
            .iter()
            .filter_map(|request| match &request.target {
                Target::File(place) if !request.dynamic => {
                    Some((request.literal.start, place.as_str()))
                }
                Target::File(_) | Target::Host(_) => None,
            })
    }

    /// The host modules and bare specifiers that the file imports statically.
    pub(crate) fn host_imports(&self) -> impl Iterator<Item = (usize, &str)> {
        self.requests
            .iter()
            .filter_map(|request| match &request.target {
                Target::Host(specifier) if !request.dynamic => {
                    Some((request.literal.start, specifier.as_str()))
                }
                Target::File(_) | Target::Host(_) => None,
            })
    }

    /// The module that the specifier whose literal starts at `literal` names.
    pub(crate) fn request(&self, literal: usize) -> Option<&Request> {
        self.requests.iter().find(|r| r.literal.start == literal)
    }
}

#[derive(Debug)]
struct Disk {
    package: String,
    /// With symbolic links resolved.
    path: PathBuf,
}

/// A module that a file asks for.
#[derive(Debug)]
pub(crate) struct Request {
    /// The string literal, with its quotes.
    pub(crate) literal: Range<usize>,
    pub(crate) target: Target,
    /// The names that it imports or exports again, with their places.
    names: Vec<(String, usize)>,
    /// Whether it is an `import()`.
    pub(crate) dynamic: bool,
}

#[derive(Default, Debug)]
struct Exports {
    names: BTreeSet<String>,
    /// The targets of `export * from`.
    stars: Vec<Target>,
}

/// Whether a module has an export.
enum Export {
    Yes,
    No,
    /// The module is not parsed, or exports all of one that is not.
    Unknown,
}

/// The hand-written files of one program.
pub struct Files<'a> {
    /// The text of an embedded file, by its place.
    embedded: &'a dyn Fn(&str) -> Option<String>,
    packages: BTreeMap<String, Package>,
    by_place: BTreeMap<String, File>,
}

impl fmt::Debug for Files<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Files")
            .field("packages", &self.packages)
            .field("by_place", &self.by_place)
            .finish_non_exhaustive()
    }
}

impl<'a> Files<'a> {
    /// No files yet. `embedded` gives the text of a file of `runtime-js/` or
    /// `std/` by its place, such as `std/list.mjs`.
    #[must_use]
    pub fn new(embedded: &'a dyn Fn(&str) -> Option<String>) -> Self {
        Self {
            embedded,
            packages: BTreeMap::new(),
            by_place: BTreeMap::new(),
        }
    }

    /// Adds a package. Std is none: its files are embedded.
    ///
    /// # Errors
    ///
    /// When the package's directory cannot be read.
    pub fn add_package(&mut self, mut package: Package) -> Result<(), Error> {
        package.root = package.root.canonicalize().map_err(|e| {
            Error::external(format!("cannot read `{}`: {e}", package.root.display()))
        })?;
        self.packages.insert(package.dir.clone(), package);
        Ok(())
    }

    /// Adds the embedded file at `place`, with what it imports.
    ///
    /// # Errors
    ///
    /// When `cheby` has no such file, or the file or one that it imports is
    /// wrong.
    pub fn add_embedded(&mut self, place: &str) -> Result<(), Error> {
        self.load_embedded(place).map_err(Error::external)?;
        self.follow(place)
    }

    /// Adds the file that an `@external(js, specifier, name)` names, with what
    /// it imports, and checks that it exports `name`. `dir` is the output's
    /// directory of the Cheby module: `geo` for `geo::shapes`, and `std/json`
    /// for `std::json::decode`.
    ///
    /// # Errors
    ///
    /// When the file is missing or wrong, or has no such export.
    pub fn external(&mut self, dir: &str, specifier: &str, name: &str) -> Result<Target, Error> {
        if !is_relative(specifier) {
            return match embedded_module(specifier) {
                Some(Ok(place)) => {
                    self.add_embedded(place)?;
                    Ok(Target::File(place.to_owned()))
                }
                Some(Err(message)) => Err(Error::external(message)),
                None => Ok(Target::Host(specifier.to_owned())),
            };
        }
        let (package, rest) = dir.split_once('/').unwrap_or((dir, ""));
        let place = match self.packages.get(package) {
            Some(p) => {
                let from = p.root.join("src").join(rest);
                self.load_disk(package, &from, specifier)
            }
            None => resolve(dir, specifier)
                .ok_or_else(|| leaves(specifier))
                .and_then(|place| self.load_embedded(&place).map(|()| place)),
        }
        .map_err(Error::external)?;
        self.follow(&place)?;
        let target = Target::File(place);
        if matches!(self.exports(&target, name), Export::No) {
            return Err(Error::external(self.no_export(&target, name)));
        }
        Ok(target)
    }

    /// The files, by their places.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &File)> {
        self.by_place
            .iter()
            .map(|(place, file)| (place.as_str(), file))
    }

    /// The file at `place`.
    #[must_use]
    pub fn get(&self, place: &str) -> Option<&File> {
        self.by_place.get(place)
    }

    /// The text that the directory build writes at `place`. Only specifiers
    /// differ from the file as it is written: `cheby:ffi`, and one that does
    /// not lead to its file from the place of this one.
    #[must_use]
    pub fn output(&self, place: &str) -> Option<String> {
        let file = self.by_place.get(place)?;
        let mut out = String::with_capacity(file.text.len());
        let mut at = 0;
        for request in &file.requests {
            let Target::File(target) = &request.target else {
                continue;
            };
            let written = cut(&file.text, request.literal.clone());
            let inner = cut(written, 1..written.len().saturating_sub(1));
            if resolve(parent(place), inner).as_ref() == Some(target) {
                continue;
            }
            out.push_str(cut(&file.text, at..request.literal.start));
            out.push('"');
            out.push_str(&relative(parent(place), target));
            out.push('"');
            at = request.literal.end;
        }
        out.push_str(cut(&file.text, at..file.text.len()));
        Some(out)
    }

    /// The error `message` at the byte `offset` of the file at `place`.
    pub(crate) fn error(&self, place: &str, offset: usize, message: String) -> Error {
        let place = self.by_place.get(place).map(|file| {
            let (line, column) = Lines::new(&file.text).position(&file.text, offset);
            Place {
                file: file.shown.clone(),
                line,
                column,
            }
        });
        Error { place, message }
    }

    /// Follows the imports of the file at `place`, and checks the names that
    /// the files found on the way import.
    fn follow(&mut self, place: &str) -> Result<(), Error> {
        let mut queue = vec![place.to_owned()];
        let mut found: Vec<String> = Vec::new();
        while let Some(place) = queue.pop() {
            if self
                .by_place
                .get(&place)
                .is_none_or(|file| file.exports.is_some() || !is_js(&place))
            {
                continue;
            }
            for target in self.read(&place)? {
                queue.push(target);
            }
            found.push(place);
        }
        for place in &found {
            let Some(file) = self.by_place.get(place) else {
                continue;
            };
            for request in &file.requests {
                for (name, offset) in &request.names {
                    if matches!(self.exports(&request.target, name), Export::No) {
                        let message = self.no_export(&request.target, name);
                        return Err(self.error(place, *offset, message));
                    }
                }
            }
        }
        Ok(())
    }

    /// Parses the file at `place` and loads the files that it names, whose
    /// places it returns.
    fn read(&mut self, place: &str) -> Result<Vec<String>, Error> {
        let Some(file) = self.by_place.get(place) else {
            return Ok(Vec::new());
        };
        let text = Arc::clone(&file.text);
        let disk = file
            .disk
            .as_ref()
            .map(|d| (d.package.clone(), d.path.clone()));
        let Scan {
            requests: scanned,
            exports: names,
            stars,
        } = scan(&text).map_err(|e| self.error(place, e.offset, e.message))?;
        let mut requests = Vec::with_capacity(scanned.len());
        let mut targets = Vec::new();
        for request in scanned {
            let target = if is_relative(&request.specifier) {
                let found = match &disk {
                    Some((package, path)) => {
                        let from = path.parent().unwrap_or(path);
                        self.load_disk(package, from, &request.specifier)
                    }
                    None => resolve(parent(place), &request.specifier)
                        .ok_or_else(|| leaves(&request.specifier))
                        .and_then(|target| self.load_embedded(&target).map(|()| target)),
                };
                match found {
                    Ok(target) => Target::File(target),
                    // An `import()` may be of a file that is not there, for
                    // which the code is prepared.
                    Err(_) if request.dynamic => continue,
                    Err(message) => {
                        return Err(self.error(place, request.literal.start, message));
                    }
                }
            } else {
                match embedded_module(&request.specifier) {
                    Some(Ok(target)) => {
                        self.load_embedded(target)
                            .map_err(|message| self.error(place, request.literal.start, message))?;
                        Target::File(target.to_owned())
                    }
                    Some(Err(message)) => {
                        return Err(self.error(place, request.literal.start, message));
                    }
                    None => Target::Host(request.specifier),
                }
            };
            if let Target::File(target) = &target {
                targets.push(target.clone());
            }
            requests.push((request.literal, target, request.names, request.dynamic));
        }
        let mut exports = Exports {
            names,
            stars: Vec::new(),
        };
        for star in stars {
            if let Some((_, target, ..)) = requests.iter().find(|(literal, ..)| *literal == star) {
                exports.stars.push(target.clone());
            }
        }
        if let Some(file) = self.by_place.get_mut(place) {
            file.requests = requests
                .into_iter()
                .map(|(literal, target, names, dynamic)| Request {
                    literal,
                    target,
                    names: names
                        .into_iter()
                        .map(|Name { name, offset }| (name, offset))
                        .collect(),
                    dynamic,
                })
                .collect();
            file.exports = Some(exports);
        }
        Ok(targets)
    }

    /// Loads the embedded file at `place`.
    fn load_embedded(&mut self, place: &str) -> Result<(), String> {
        if self.by_place.contains_key(place) {
            return Ok(());
        }
        let text =
            (self.embedded)(place).ok_or_else(|| format!("`cheby` has no file `{place}`"))?;
        self.by_place.insert(
            place.to_owned(),
            File {
                shown: place.to_owned(),
                text: text.into(),
                own: true,
                disk: None,
                requests: Vec::new(),
                exports: None,
            },
        );
        Ok(())
    }

    /// Loads the file of `package` that `specifier` names from the directory
    /// `from`, and returns its place.
    fn load_disk(&mut self, package: &str, from: &Path, specifier: &str) -> Result<String, String> {
        // A specifier is a URL: these would not name the file that has them
        // in its name.
        if let Some(c) = specifier
            .chars()
            .find(|c| matches!(c, '?' | '#' | '%' | '\\'))
        {
            return Err(format!(
                "`{specifier}` has a `{c}`, and an import of a file is its plain path"
            ));
        }
        let Some(Package { root, shown, .. }) = self.packages.get(package) else {
            return Err(format!("`{package}` is no package of this build"));
        };
        let wanted = from.join(specifier);
        let path = wanted
            .canonicalize()
            .map_err(|_| match plain(&wanted).strip_prefix(root) {
                Ok(inside) => format!("there is no file `{shown}{}`", slashes(inside)),
                Err(_) => leaves(specifier),
            })?;
        let Ok(inside) = path.strip_prefix(root) else {
            return Err(leaves(specifier));
        };
        let shown = format!("{shown}{}", slashes(inside));
        let place = match inside.strip_prefix("src") {
            Ok(rest) => format!("{package}/{}", slashes(rest)),
            Err(_) => format!("{package}/{ROOT}/{}", slashes(inside)),
        };
        if place.ends_with(".cheby.mjs") {
            return Err(format!(
                "`{shown}` cannot be imported, because names that end in `.cheby.mjs` are kept for compiled modules"
            ));
        }
        if self.by_place.contains_key(&place) {
            return Ok(place);
        }
        if !path.is_file() {
            return Err(format!("`{shown}` is not a file"));
        }
        let text = std::fs::read(&path).map_err(|e| format!("cannot read `{shown}`: {e}"))?;
        let text = String::from_utf8(text).map_err(|_| format!("`{shown}` is not valid UTF-8"))?;
        self.by_place.insert(
            place.clone(),
            File {
                shown,
                text: text.into(),
                own: false,
                disk: Some(Disk {
                    package: package.to_owned(),
                    path,
                }),
                requests: Vec::new(),
                exports: None,
            },
        );
        Ok(place)
    }

    /// Whether `target` exports `name`.
    fn exports(&self, target: &Target, name: &str) -> Export {
        let mut queue = vec![target];
        let mut seen = BTreeSet::new();
        let mut unknown = false;
        while let Some(target) = queue.pop() {
            let file = match target {
                Target::File(place) => {
                    if !seen.insert(place) {
                        continue;
                    }
                    self.by_place.get(place).and_then(|f| f.exports.as_ref())
                }
                Target::Host(_) => None,
            };
            let Some(exports) = file else {
                unknown = true;
                continue;
            };
            if exports.names.contains(name) {
                return Export::Yes;
            }
            // `export *` leaves the default export out.
            if name != "default" {
                queue.extend(&exports.stars);
            }
        }
        if unknown { Export::Unknown } else { Export::No }
    }

    /// The message for a name that `target` does not export.
    fn no_export(&self, target: &Target, name: &str) -> String {
        let Target::File(place) = target else {
            return String::new();
        };
        let Some(file) = self.by_place.get(place) else {
            return String::new();
        };
        let mut message = format!("`{}` does not export `{name}`", file.shown);
        let names: Vec<String> = file
            .exports
            .iter()
            .flat_map(|e| &e.names)
            .map(|name| format!("`{name}`"))
            .collect();
        match names.as_slice() {
            [] => message.push_str(", and it exports nothing"),
            [only] => {
                message.push_str(". Its only export is ");
                message.push_str(only);
            }
            [first @ .., last] if names.len() <= 8 => {
                message.push_str(". It exports ");
                message.push_str(&first.join(", "));
                message.push_str(" and ");
                message.push_str(last);
            }
            [..] => {}
        }
        message
    }
}

/// The place of a module of `cheby` itself, or the error for a `cheby:`
/// specifier that names none. `None` for every other specifier.
fn embedded_module(specifier: &str) -> Option<Result<&'static str, String>> {
    if specifier == FFI {
        return Some(Ok(FFI_FILE));
    }
    specifier.starts_with("cheby:").then(|| {
        Err(format!(
            "there is no module `{specifier}`: the only one that `cheby` has for foreign code is `{FFI}`"
        ))
    })
}

fn leaves(specifier: &str) -> String {
    format!("`{specifier}` leaves the package, whose build can only copy its own files")
}

/// Whether a specifier is a path from the file that has it.
pub(crate) fn is_relative(specifier: &str) -> bool {
    specifier == "."
        || specifier == ".."
        || specifier.starts_with("./")
        || specifier.starts_with("../")
}

/// Whether the file at `place` is JavaScript, whose imports are followed.
/// Every other file is copied as it is.
fn is_js(place: &str) -> bool {
    Path::new(place)
        .extension()
        .is_some_and(|e| e == "mjs" || e == "js")
}

/// The bytes `range` of `text`.
pub(crate) fn cut(text: &str, range: Range<usize>) -> &str {
    text.get(range).unwrap_or_default()
}

/// The directory of a place.
fn parent(place: &str) -> &str {
    place.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The place that `specifier` leads to from the directory `dir`, or `None`
/// when it leaves the output.
fn resolve(dir: &str, specifier: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in specifier.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The specifier of the file at `place` in a file of the directory `dir`, as
/// a URL, in which a `%`, `?` or `#` of a name is escaped.
pub(crate) fn relative(dir: &str, place: &str) -> String {
    let from: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    let to: Vec<&str> = place.split('/').collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = from.len().saturating_sub(common);
    let mut out = if up == 0 {
        "./".to_owned()
    } else {
        "../".repeat(up)
    };
    let rest: Vec<&str> = to.into_iter().skip(common).collect();
    for c in rest.join("/").chars() {
        match c {
            '%' => out.push_str("%25"),
            '?' => out.push_str("%3F"),
            '#' => out.push_str("%23"),
            '"' => out.push_str("%22"),
            '\\' => out.push_str("%5C"),
            c => out.push(c),
        }
    }
    out
}

/// `path` without `.` and `..`, for a message about a file that is not there.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => out.push(part),
        }
    }
    out
}

/// `path` with `/` between its parts.
fn slashes(path: &Path) -> String {
    let parts: Vec<_> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    parts.join("/")
}
