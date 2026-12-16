//! The names that files share in a bundle, and the text of each file.
//!
//! A top-level name of a file that something outside of it uses is a constant
//! of the bundle, its *outer* name, and so is what a file imports from a host
//! module. An outer name is the name that the file itself uses, unless that
//! would hide something: then it gets `$2`, `$3` and so on, and the file that
//! imports it starts with `const name = name$2;`. An outer name must not be
//!
//! - a name of the generated code, or another outer name;
//! - a global that some file reads, such as `process`, when the name comes
//!   from `import process from "node:process"` in another file;
//! - a top-level name of a file that imports it under another name, since
//!   `const name = outer;` would then mean the file's own `outer`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::ops::Range;

use crate::foreign::Error;

use super::internal;
use super::module::{PartKind, What};
use super::reach::{Entry, Origin, Reach};
use super::writer::Writer;

/// The widest line that the joiner writes when it can break it.
const WIDTH: usize = 100;

/// The outer names of a bundle.
#[derive(Default, Debug)]
pub(super) struct Names {
    /// Of the top-level names of hand-written files.
    files: BTreeMap<Origin, String>,
    /// Of what comes from host modules, by the name that the importer uses.
    /// An import under two names is two imports, so that each follows the
    /// host's binding.
    hosts: BTreeMap<(Origin, String), String>,
    taken: BTreeSet<String>,
}

/// A name that a file imports and the bundle needs.
struct Use<'r> {
    place: &'r str,
    /// The name in the importing file, or `None` for an export that the file
    /// needs for a namespace.
    local: Option<&'r str>,
}

impl Names {
    /// Chooses the names. `wanted` is what the generated code imports, with
    /// the names that it has there, which are kept. `outline` holds the names
    /// that it declares and those that it takes from elsewhere.
    pub(super) fn choose(
        reach: &Reach<'_>,
        order: &[String],
        wanted: &[(Origin, &str)],
        (declared, free): (BTreeSet<String>, BTreeSet<String>),
    ) -> Result<Self, Vec<Error>> {
        let mut names = Self::default();
        let mut globals = BTreeSet::new();
        for place in order {
            if let Some(entry) = reach.entry(place) {
                globals.extend(entry.module.globals.iter().cloned());
            }
        }
        for (_, local) in wanted {
            if globals.contains(*local) || declared.contains(*local) {
                return Err(internal(&format!("the name `{local}` means two things")));
            }
        }
        for name in &declared {
            if globals.contains(name) {
                return Err(internal(&format!("the name `{name}` means two things")));
            }
        }
        names.taken.extend(globals);
        names.taken.extend(declared);
        names.taken.extend(free);
        let mut given: BTreeMap<&Origin, &str> = BTreeMap::new();
        for (origin, local) in wanted {
            names.taken.insert((*local).to_owned());
            given.entry(origin).or_insert(local);
            if let Origin::Host { .. } = origin {
                let key = (origin.clone(), (*local).to_owned());
                names.hosts.insert(key, (*local).to_owned());
            }
        }

        let mut uses: BTreeMap<Origin, Vec<Use<'_>>> = BTreeMap::new();
        for place in order {
            let Some(entry) = reach.entry(place) else {
                continue;
            };
            for local in entry.module.imports.keys() {
                if !entry.names.contains(local) {
                    continue;
                }
                let Some(origin) = reach.origin(place, local) else {
                    return Err(internal(&format!("nothing exports `{local}`")));
                };
                let local = Some(local.as_str());
                if let Origin::File(file) = &origin {
                    for (_, origin) in reach.exports(file) {
                        let one = Use { place, local: None };
                        uses.entry(origin).or_default().push(one);
                    }
                }
                uses.entry(origin).or_default().push(Use { place, local });
            }
        }
        for (origin, _) in wanted {
            if let Origin::File(file) = origin {
                for (_, origin) in reach.exports(file) {
                    uses.entry(origin).or_default();
                }
            } else {
                uses.entry(origin.clone()).or_default();
            }
        }
        for (origin, uses) in &uses {
            match origin {
                Origin::File(_) => {}
                Origin::Local { name, .. } => {
                    let outer = match given.get(origin) {
                        Some(local) if !hidden(reach, local, uses) => (*local).to_owned(),
                        Some(_) | None => names.free(reach, name, uses),
                    };
                    names.files.insert(origin.clone(), outer);
                }
                Origin::Host { .. } => names.choose_host(reach, origin, uses),
            }
        }
        Ok(names)
    }

    /// Chooses the outer names of one thing of a host module.
    fn choose_host(&mut self, reach: &Reach<'_>, origin: &Origin, uses: &[Use<'_>]) {
        let mut locals: BTreeMap<String, Vec<Use<'_>>> = BTreeMap::new();
        for one in uses {
            let local = one.local.map_or_else(|| host_name(origin), str::to_owned);
            locals.entry(local).or_default().push(Use { ..*one });
        }
        // The generated code has its own names already, and a namespace of it
        // needs one.
        if uses.is_empty() && !self.hosts.keys().any(|(o, _)| o == origin) {
            locals.insert(host_name(origin), Vec::new());
        }
        for (local, uses) in locals {
            let key = (origin.clone(), local);
            if !self.hosts.contains_key(&key) {
                let outer = self.free(reach, &key.1, &uses);
                self.hosts.insert(key, outer);
            }
        }
    }

    /// A free outer name for something called `name` that `uses` import, which
    /// is then taken.
    fn free(&mut self, reach: &Reach<'_>, name: &str, uses: &[Use<'_>]) -> String {
        let mut outer = name.to_owned();
        let mut number: u32 = 2;
        while self.taken.contains(&outer) || hidden(reach, &outer, uses) {
            outer = format!("{name}${number}");
            number = number.saturating_add(1);
        }
        self.taken.insert(outer.clone());
        outer
    }

    /// The outer name of what `origin` is, for an importer that calls it
    /// `local`.
    fn outer(&self, origin: &Origin, local: &str) -> Option<&str> {
        match origin {
            Origin::Local { .. } => self.files.get(origin),
            Origin::Host { .. } => self
                .hosts
                .get(&(origin.clone(), local.to_owned()))
                .or_else(|| self.hosts.get(&(origin.clone(), host_name(origin)))),
            Origin::File(_) => None,
        }
        .map(String::as_str)
    }

    /// Writes the imports of host modules and bare specifiers, in the order in
    /// which the files ask for them.
    pub(super) fn write_host_imports(&self, reach: &Reach<'_>, order: &[String], out: &mut Writer) {
        let mut modules: Vec<&str> = Vec::new();
        for place in order {
            for specifier in reach.host_modules(place) {
                if !modules.contains(&specifier) {
                    modules.push(specifier);
                }
            }
        }
        for (origin, _) in self.hosts.keys() {
            if let Origin::Host { specifier, .. } = origin
                && !modules.contains(&specifier.as_str())
            {
                modules.push(specifier);
            }
        }
        for module in modules {
            let from = quoted(module);
            let mut named = Vec::new();
            let mut written = false;
            for ((origin, _), outer) in &self.hosts {
                let Origin::Host { specifier, what } = origin else {
                    continue;
                };
                if specifier != module {
                    continue;
                }
                match what {
                    What::All => {
                        out.push(&format!("import * as {outer} from {from};\n"));
                        written = true;
                    }
                    What::Name(name) if name == outer => named.push(name.clone()),
                    What::Name(name) => named.push(format!("{} as {outer}", key(name))),
                }
            }
            if !named.is_empty() {
                out.push(&braces("import ", &named, &format!(" from {from};\n")));
            } else if !written {
                out.push(&format!("import {from};\n"));
            }
        }
    }

    /// Writes the file at `place`, whose number and text are `source`, as one
    /// function scope.
    pub(super) fn write_file(
        &self,
        reach: &Reach<'_>,
        place: &str,
        source: (usize, &str),
        out: &mut Writer,
    ) {
        let Some(entry) = reach.entry(place) else {
            return;
        };
        let mut given = Vec::new();
        let mut taken = Vec::new();
        for (origin, outer) in &self.files {
            if let Origin::Local { place: file, name } = origin
                && file == place
            {
                given.push(name.clone());
                taken.push(if name == outer {
                    name.clone()
                } else {
                    format!("{name}: {outer}")
                });
            }
        }
        if taken.is_empty() {
            out.push("(() => {\n");
        } else {
            out.push(&braces("const ", &taken, " = (() => {\n"));
        }
        for local in entry.module.imports.keys() {
            if !entry.names.contains(local) {
                continue;
            }
            match reach.origin(place, local) {
                Some(Origin::File(file)) => {
                    out.push(&self.namespace(reach, local, &file));
                }
                Some(origin) => {
                    if let Some(outer) = self.outer(&origin, local)
                        && outer != local
                    {
                        out.push(&format!("const {local} = {outer};\n"));
                    }
                }
                None => {}
            }
        }
        write_parts(entry, source, out);
        out.end_line();
        if !given.is_empty() {
            out.push(&braces("return ", &given, ";\n"));
        }
        out.push("})();\n");
    }

    /// Writes the names of the generated code that are not outer names
    /// themselves: namespaces, and second names of one thing.
    pub(super) fn write_rest(
        &self,
        reach: &Reach<'_>,
        wanted: &[(Origin, &str)],
        out: &mut Writer,
    ) {
        for (origin, local) in wanted {
            if let Origin::File(file) = origin {
                out.push(&self.namespace(reach, local, file));
            } else if let Some(outer) = self.outer(origin, local)
                && outer != *local
            {
                out.push(&format!("const {local} = {outer};\n"));
            }
        }
    }

    /// The constant `local` with the exports of the file at `place`, for
    /// `import * as local`. No value of it can change (D-2256), so a plain
    /// object does.
    fn namespace(&self, reach: &Reach<'_>, local: &str, place: &str) -> String {
        let fields: Vec<String> = std::iter::once("__proto__: null".to_owned())
            .chain(
                reach
                    .exports(place)
                    .into_iter()
                    .filter_map(|(name, origin)| {
                        let outer = self.outer(&origin, &host_name(&origin))?;
                        Some(if name == outer {
                            name
                        } else {
                            format!("{}: {outer}", key(&name))
                        })
                    }),
            )
            .collect();
        braces(&format!("const {local} = "), &fields, ";\n")
    }
}

/// Whether the outer name `outer` of something that `uses` import would mean
/// something else in one of those files.
fn hidden(reach: &Reach<'_>, outer: &str, uses: &[Use<'_>]) -> bool {
    uses.iter().any(|one| {
        one.local != Some(outer)
            && reach
                .entry(one.place)
                .is_some_and(|e| e.module.names.contains(outer))
    })
}

/// Copies the statements of the file that the bundle needs.
fn write_parts(entry: &Entry, source: (usize, &str), out: &mut Writer) {
    let parts = &entry.module.parts;
    for (i, (part, live)) in parts.iter().zip(&entry.live).enumerate() {
        let (whole, code) = (&part.whole, &part.code);
        match &part.kind {
            // The comments around an import of a package's file stay: one may
            // be its licence.
            PartKind::Module if !entry.own => {
                copy(entry, source, whole.start..code.start, out);
                copy(entry, source, code.end..whole.end, out);
                continue;
            }
            PartKind::Module => continue,
            PartKind::Declares { .. } | PartKind::Effect(_) if !live => continue,
            PartKind::Declares { export, .. } => {
                copy(entry, source, whole.start..export.start, out);
                copy(entry, source, export.end..code.end, out);
            }
            PartKind::Effect(_) => copy(entry, source, whole.start..code.end, out),
        }
        // A statement without its `;` ended because of the one after it, which
        // may be gone.
        let next = i.saturating_add(1);
        let gone = parts
            .get(next)
            .is_some_and(|p| matches!(p.kind, PartKind::Module))
            || entry.live.get(next) == Some(&false);
        if part.open && gone {
            out.push(";");
        }
        copy(entry, source, code.end..whole.end, out);
    }
}

/// Copies `range` of a file but for what must not reach the bundle.
fn copy(entry: &Entry, (file, text): (usize, &str), range: Range<usize>, out: &mut Writer) {
    let mut at = range.start;
    for dropped in &entry.module.dropped {
        if dropped.start >= at && dropped.end <= range.end {
            out.copy(file, text, at..dropped.start);
            at = dropped.end;
        }
    }
    out.copy(file, text, at..range.end);
}

/// The name of a thing of a host module whose importer gives it none.
fn host_name(origin: &Origin) -> String {
    match origin {
        Origin::Host {
            what: What::Name(name),
            ..
        } if is_name(name) => format!("host${name}"),
        Origin::Host { .. } | Origin::Local { .. } | Origin::File(_) => "host$module".to_owned(),
    }
}

/// Whether `name` is written without quotes as a key. It need not know every
/// letter that JS allows.
fn is_name(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
}

/// `name` as a key of an object, or as the name of an export.
fn key(name: &str) -> String {
    if is_name(name) {
        name.to_owned()
    } else {
        quoted(name)
    }
}

/// `text` as a string literal.
pub(super) fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `before{ a, b }after` on one line, or with its items on lines of their
/// own when it is too long.
fn braces(before: &str, items: &[String], after: &str) -> String {
    let line = format!("{before}{{ {} }}{after}", items.join(", "));
    if line.trim_end().chars().count() <= WIDTH {
        return line;
    }
    let mut out = format!("{before}{{\n");
    let mut width = 0_usize;
    for item in items {
        let size = item.chars().count().saturating_add(2);
        if width > 0 && width.saturating_add(size) > WIDTH {
            out.push('\n');
            width = 0;
        }
        out.push_str(if width == 0 { "  " } else { " " });
        out.push_str(item);
        out.push(',');
        width = width.saturating_add(size);
    }
    out.push_str("\n}");
    out.push_str(after);
    out
}
