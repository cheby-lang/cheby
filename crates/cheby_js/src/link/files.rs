//! Puts the rendered definitions into files: one per module with its imports
//! and exports, or one flat text for a bundle (js-backend.md §2).

use std::collections::{BTreeMap, BTreeSet};

use cheby_iface::Ice;
use oxc_sourcemap::{OwnedSourceMap, SourceMapBuilder};
use rustc_hash::{FxHashMap, FxHashSet};

use super::graph::{Program, number};
use super::render::{Code, Def, Form, Mark, Rendered, Use};
use super::tails::Tails;
use super::{Maps, OutFile, Sources, Targets};
use crate::bundle::{Import, What};
use crate::foreign::{self, Target};
use crate::names::package_dir;
use crate::print::quoted;
use crate::record::{ItemKind, Record, RecordUnit};

/// The directory of the runtime's files.
pub(super) const RUNTIME: &str = "runtime-js";

/// The longest line of a list of names.
const WIDTH: usize = 100;

/// The place in the output of the file of the module `path`.
fn module_place(path: &str, tests: bool) -> String {
    let dir = module_dir(path);
    let name = path.rsplit_once("::").map_or("main", |(_, name)| name);
    let kind = if tests { ".test" } else { "" };
    format!("{dir}/{name}{kind}.cheby.mjs")
}

/// The directory in the output of the file of the module `path`, where the
/// files that it names with `@external` are looked for.
#[must_use]
pub fn module_dir(path: &str) -> String {
    let mut parts = path.split("::");
    let mut dir = package_dir(parts.next().unwrap_or_default());
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_some() {
            dir.push('/');
            dir.push_str(part);
        }
    }
    dir
}

/// What the file with the entries adds to its definitions.
#[derive(Clone, Debug)]
pub(super) struct Tail {
    /// Statements, the last of which a directory build exports.
    pub(super) text: String,
    /// What the text uses.
    pub(super) uses: Vec<Use<'static>>,
    pub(super) defs: Vec<Def>,
}

/// The files of a program before they are written.
#[derive(Debug)]
pub(super) struct Layout<'p, 'a> {
    program: &'p Program<'a>,
    rendered: &'p Rendered<'a>,
    tails: &'p Tails,
    /// The place of the file with the entries.
    main: &'p str,
    tail: &'p Tail,
    /// The definitions of each file, in an order in which a value comes after
    /// what it is built from.
    files: BTreeMap<String, Vec<usize>>,
    /// The definition and the file of each [`Def`].
    by_def: FxHashMap<Def, (usize, String)>,
}

/// A text that grows, with the places of its marks.
#[derive(Debug, Default)]
struct Text {
    text: String,
    /// Each mark with its source file.
    marks: Vec<(Mark, usize)>,
}

impl<'p, 'a> Layout<'p, 'a> {
    pub(super) fn new(
        program: &'p Program<'a>,
        rendered: &'p Rendered<'a>,
        tails: &'p Tails,
        main: &'p str,
        tail: &'p Tail,
    ) -> Result<Self, Ice> {
        let mut by_def = FxHashMap::default();
        let mut files: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        files.insert(main.to_owned(), Vec::new());
        for (n, code) in rendered.codes.iter().enumerate() {
            let entry = program.entry(code.def.item)?;
            // The descriptor of a built-in type has no module of its own, so
            // it stays with the code that brought it.
            let home = entry.item.home.as_deref().filter(|home| !home.is_empty());
            let module = &entry.record.module;
            let place = match (home, entry.record.unit) {
                (Some(home), _) => module_place(home, false),
                (None, RecordUnit::Code) => module_place(module, false),
                (None, RecordUnit::Tests) => module_place(module, true),
                (None, RecordUnit::Entries) => main.to_owned(),
            };
            files.entry(place.clone()).or_default().push(n);
            by_def.insert(code.def, (n, place));
        }
        let mut this = Self {
            program,
            rendered,
            tails,
            main,
            tail,
            files: BTreeMap::new(),
            by_def,
        };
        for (place, mut codes) in files {
            codes.sort_by_key(|&n| rendered.codes.get(n).map(|c| c.def));
            let sorted = this.in_order(&place, &codes);
            this.files.insert(place, sorted);
        }
        Ok(this)
    }

    /// `codes`, the definitions of the file at `place`, with each value after
    /// what it needs when the file loads. A function is there from the start.
    fn in_order(&self, place: &str, codes: &[usize]) -> Vec<usize> {
        let mut out = Vec::with_capacity(codes.len());
        let mut seen = FxHashSet::default();
        // A definition comes back, with true, once what it needs is out.
        let mut work: Vec<(usize, bool)> = codes.iter().rev().map(|&n| (n, false)).collect();
        while let Some((n, ready)) = work.pop() {
            if ready {
                out.push(n);
                continue;
            }
            if !seen.insert(n) {
                continue;
            }
            work.push((n, true));
            let Some(code) = self.rendered.codes.get(n) else {
                continue;
            };
            for def in code.eager.iter().rev() {
                if let Some((needed, file)) = self.by_def.get(def)
                    && file == place
                {
                    work.push((*needed, false));
                }
            }
        }
        out
    }

    fn codes<'s>(&'s self, list: &'s [usize]) -> impl Iterator<Item = &'s Code<'a>> {
        list.iter().filter_map(|&n| self.rendered.codes.get(n))
    }

    /// One file per module, each with its imports.
    pub(super) fn directory(
        &self,
        targets: &Targets,
        maps: Maps,
        sources: Sources<'_>,
    ) -> Result<Vec<OutFile>, Ice> {
        // What a file defines and another one uses.
        let mut exported: FxHashSet<Def> = FxHashSet::default();
        for (place, list) in &self.files {
            let tail = self.tail.defs.iter().filter(|_| place == self.main);
            let used = self.codes(list).flat_map(|code| &code.uses);
            let used = used.filter_map(|used| match used {
                Use::Def(def) => Some(def),
                Use::Runtime { .. } | Use::Foreign { .. } => None,
            });
            for def in used.chain(tail) {
                if self.by_def.get(def).is_some_and(|(_, file)| file != place) {
                    exported.insert(*def);
                }
            }
        }
        let mut out = Vec::with_capacity(self.files.len());
        for (place, list) in &self.files {
            let mut text = Text::default();
            text.text.push_str(&self.imports(place, list, targets)?);
            let mut origins = SourceSet::default();
            self.definitions(list, Some(&exported), &mut origins, &mut text)?;
            let table = self.positions(list)?;
            if !table.is_empty() {
                text.block(&table);
            }
            if place == self.main {
                text.block(&format!("export {}", self.tail.text));
            }
            let map = match maps {
                Maps::Linked | Maps::Apart if !text.marks.is_empty() => {
                    Some(text.map(&origins, sources).to_json_string())
                }
                // A file without code from a source needs no map.
                Maps::None | Maps::Linked | Maps::Apart => None,
            };
            if map.is_some() && maps == Maps::Linked {
                let name = place.rsplit_once('/').map_or(&**place, |(_, name)| name);
                text.push(&["//# sourceMappingURL=", &url(name), ".map\n"]);
            }
            out.push(OutFile {
                path: place.clone(),
                text: text.text,
                map,
            });
        }
        Ok(out)
    }

    /// All definitions as one text, and what it takes from other files.
    pub(super) fn flat(
        &self,
        targets: &Targets,
        map: bool,
        sources: Sources<'_>,
    ) -> Result<(String, Option<OwnedSourceMap>, Vec<Import>), Ice> {
        let mut text = Text::default();
        let mut origins = SourceSet::default();
        let mut imports = BTreeSet::new();
        let mut all = Vec::new();
        for place in self.file_order() {
            let Some(list) = self.files.get(place) else {
                continue;
            };
            if !list.is_empty() {
                text.block(&format!("// {place}\n"));
                self.definitions(list, None, &mut origins, &mut text)?;
            }
            for code in self.codes(list) {
                for used in &code.uses {
                    imports.extend(imported(used, targets)?);
                }
            }
            all.extend_from_slice(list);
        }
        let table = self.positions(&all)?;
        if !table.is_empty() {
            imports.extend(imported(&positions_use(), targets)?);
            text.block(&table);
        }
        for used in &self.tail.uses {
            imports.extend(imported(used, targets)?);
        }
        text.block(&self.tail.text);
        let map = map.then(|| text.map(&origins, sources));
        Ok((text.text, map, imports.into_iter().collect()))
    }

    /// The files, each after those whose values it needs when it loads.
    fn file_order(&self) -> Vec<&str> {
        let mut out = Vec::with_capacity(self.files.len());
        let mut seen = FxHashSet::default();
        let mut work: Vec<(&str, bool)> = self.files.keys().rev().map(|p| (&**p, false)).collect();
        while let Some((place, ready)) = work.pop() {
            if ready {
                out.push(place);
                continue;
            }
            if !seen.insert(place) {
                continue;
            }
            work.push((place, true));
            let Some(list) = self.files.get(place) else {
                continue;
            };
            let needed: BTreeSet<&str> = self
                .codes(list)
                .flat_map(|code| &code.eager)
                .filter_map(|def| self.by_def.get(def))
                .map(|(_, file)| file.as_str())
                .filter(|file| *file != place)
                .collect();
            work.extend(needed.into_iter().rev().map(|file| (file, false)));
        }
        out
    }

    /// Writes the definitions `list`. `exported` is `None` in a flat text.
    fn definitions(
        &self,
        list: &[usize],
        exported: Option<&FxHashSet<Def>>,
        origins: &mut SourceSet<'a>,
        out: &mut Text,
    ) -> Result<(), Ice> {
        for code in self.codes(list) {
            let Code { def, name, .. } = code;
            let entry = self.program.entry(def.item)?;
            out.start_block();
            let is_exported = exported.is_some_and(|e| e.contains(def));
            // Code that defines more than its name starts with something else.
            let starts = entry.item.kind != ItemKind::Code
                || [("class ", " "), ("const ", " ")]
                    .iter()
                    .any(|(before, after)| {
                        code.text
                            .strip_prefix(before)
                            .and_then(|rest| rest.strip_prefix(&**name))
                            .is_some_and(|rest| rest.starts_with(after))
                    });
            if is_exported && starts {
                out.text.push_str("export ");
            }
            let at = out.text.len();
            let source = origins.number(entry.record);
            for mark in &code.marks {
                if let Some(source) = source {
                    let mut mark = mark.clone();
                    mark.at = mark.at.saturating_add(at);
                    out.marks.push((mark, source));
                }
            }
            out.text.push_str(&code.text);
            out.text.push('\n');
            if is_exported && !starts {
                out.push(&["export { ", name, " };\n"]);
            }
            if self.rendered.generators.contains(def) {
                out.push(&[name, ".g = ", name, ";\n"]);
            }
        }
        Ok(())
    }

    /// The call that registers where the functions of `list` are that may
    /// fill the stack, or nothing.
    fn positions(&self, list: &[usize]) -> Result<String, Ice> {
        let mut rows = Vec::new();
        for code in self.codes(list) {
            let Code { def, name, .. } = code;
            if def.form != Form::Adapter
                && let Some(location) = &self.program.entry(def.item)?.item.entry
                && self.tails.recurs(def.item)?
            {
                rows.push(format!("  [{name}, {}],\n", quoted(location)));
            }
        }
        Ok(if rows.is_empty() {
            String::new()
        } else {
            format!("$positions(() => [\n{}]);\n", rows.concat())
        })
    }

    /// The imports of the file at `place`.
    fn imports(&self, place: &str, list: &[usize], targets: &Targets) -> Result<String, Ice> {
        let dir = place.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut from: BTreeMap<(bool, String), BTreeSet<(String, String)>> = BTreeMap::new();
        let is_main = place == self.main;
        let defs = self.tail.defs.iter().filter(|_| is_main);
        let mut defs: BTreeSet<Def> = defs.copied().collect();
        let mut others: BTreeSet<Import> = BTreeSet::new();
        for used in self.codes(list).flat_map(|code| &code.uses) {
            match used {
                Use::Def(def) => {
                    defs.insert(*def);
                }
                Use::Runtime { .. } | Use::Foreign { .. } => {
                    others.extend(imported(used, targets)?);
                }
            }
        }
        if is_main {
            for used in &self.tail.uses {
                others.extend(imported(used, targets)?);
            }
        }
        if !self.positions(list)?.is_empty() {
            others.extend(imported(&positions_use(), targets)?);
        }
        for def in defs {
            let Some((n, file)) = self.by_def.get(&def) else {
                return Err(Ice::new("a JS definition was not rendered"));
            };
            if file != place
                && let Some(code) = self.rendered.codes.get(*n)
            {
                from.entry((true, foreign::relative(dir, file)))
                    .or_default()
                    .insert((code.name.clone(), code.name.clone()));
            }
        }
        for Import {
            from: target,
            what,
            local,
        } in others
        {
            let What::Name(name) = what else {
                continue;
            };
            // Host modules come first, then files.
            let key = match target {
                Target::File(file) => (true, foreign::relative(dir, &file)),
                Target::Host(specifier) => (false, specifier),
            };
            from.entry(key).or_default().insert((name, local));
        }
        let mut out = String::new();
        for ((_, specifier), names) in from {
            let names: Vec<String> = names
                .into_iter()
                .map(|(name, local)| {
                    if name == local {
                        name
                    } else if is_identifier(&name) {
                        format!("{name} as {local}")
                    } else {
                        format!("{} as {local}", quoted(&name))
                    }
                })
                .collect();
            let specifier = quoted(&specifier);
            let line = format!("import {{ {} }} from {specifier};\n", names.join(", "));
            if line.len() <= WIDTH {
                out.push_str(&line);
            } else {
                out.push_str("import {\n");
                for name in names {
                    out.push_str(&["  ", &name, ",\n"].concat());
                }
                out.push_str(&["} from ", &specifier, ";\n"].concat());
            }
        }
        Ok(out)
    }
}

/// `$positions`, which every file with a table uses.
fn positions_use() -> Use<'static> {
    Use::Runtime {
        file: "report.mjs",
        name: "$positions".to_owned(),
        local: "$positions".to_owned(),
    }
}

/// What `used` is as an import, unless it is a definition of the program.
fn imported(used: &Use<'_>, targets: &Targets) -> Result<Option<Import>, Ice> {
    let (from, name, local) = match used {
        Use::Def(_) => return Ok(None),
        Use::Runtime { file, name, local } => {
            (Target::File(format!("{RUNTIME}/{file}")), name, local)
        }
        Use::Foreign {
            module,
            file,
            name,
            local,
        } => {
            let target = targets.get(module, file).ok_or_else(|| {
                Ice::new(format!("the JS file `{file}` of `{module}` was not loaded"))
            })?;
            (target.clone(), name, local)
        }
    };
    Ok(Some(Import {
        from,
        what: What::Name(name.clone()),
        local: local.clone(),
    }))
}

/// Whether `name` can stand in an import without quotes.
fn is_identifier(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// `name` in a URL.
fn url(name: &str) -> String {
    name.replace('%', "%25")
        .replace('#', "%23")
        .replace('?', "%3F")
}

/// The source files of a text, in the order in which it first uses them.
#[derive(Default, Debug)]
struct SourceSet<'a> {
    names: Vec<&'a str>,
    numbers: FxHashMap<&'a str, usize>,
}

impl<'a> SourceSet<'a> {
    fn number(&mut self, record: &'a Record) -> Option<usize> {
        let name = record.source.as_deref()?;
        let next = self.names.len();
        let n = *self.numbers.entry(name).or_insert(next);
        if n == next {
            self.names.push(name);
        }
        Some(n)
    }
}

impl Text {
    fn push(&mut self, parts: &[&str]) {
        for part in parts {
            self.text.push_str(part);
        }
    }

    /// Leaves one line empty, unless the text is empty.
    fn start_block(&mut self) {
        if !self.text.is_empty() {
            self.text.push('\n');
        }
    }

    fn block(&mut self, text: &str) {
        if !text.is_empty() {
            self.start_block();
            self.text.push_str(text);
        }
    }

    /// The source map of the text, with the texts of the sources (D-2259).
    fn map(&self, origins: &SourceSet<'_>, sources: Sources<'_>) -> OwnedSourceMap {
        let mut builder = SourceMapBuilder::default();
        let mut files = Vec::with_capacity(origins.names.len());
        for name in &origins.names {
            let text = sources(name).unwrap_or_default();
            files.push((
                builder.add_source_and_content(name, text),
                text.split('\n').collect::<Vec<_>>(),
            ));
        }
        let (mut line, mut column, mut done) = (0_u32, 0_u32, 0_usize);
        for (mark, source) in &self.marks {
            for c in self.text.get(done..mark.at).unwrap_or_default().chars() {
                if c == '\n' {
                    line = line.saturating_add(1);
                    column = 0;
                } else {
                    column = column.saturating_add(number(c.len_utf16()));
                }
            }
            done = mark.at;
            let Some((id, lines)) = files.get(*source) else {
                continue;
            };
            let name = mark.name.as_deref().map(|name| builder.add_name(name));
            let there = mark.line.saturating_sub(1);
            // The record counts characters, and a map UTF-16 units.
            let before = mark.column.saturating_sub(1);
            let units = usize::try_from(there)
                .ok()
                .and_then(|n| lines.get(n))
                .filter(|text| !text.is_ascii())
                .map_or(before, |text| {
                    let before = usize::try_from(before).unwrap_or(usize::MAX);
                    number(text.chars().take(before).map(char::len_utf16).sum())
                });
            builder.add_token(line, column, there, units, Some(*id), name);
        }
        builder.into_owned_sourcemap()
    }
}
