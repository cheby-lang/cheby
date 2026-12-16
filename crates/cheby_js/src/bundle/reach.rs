//! Which files and statements a bundle needs.
//!
//! A file of a package is taken whole. A file of `cheby` itself keeps to
//! three rules, so that a program pays only for the parts of the runtime that
//! it uses:
//!
//! - a file of which the program uses nothing is left out, and so is a
//!   top-level declaration. The value of a top-level `const` is thus computed
//!   for that name alone;
//! - a top-level statement that declares nothing stays when something that it
//!   changes stays (`PartKind::Effect`);
//! - a file that must run although nobody uses its names is imported as
//!   `import "./file.mjs"`.

use std::collections::{BTreeMap, BTreeSet};

use crate::foreign::{Error, File, Files, Target};

use super::module::{Module, PartKind, What, analyse};

/// What a name stands for, once imports and exports are followed.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Origin {
    /// The top-level name `name` of the file at `place`.
    Local { place: String, name: String },
    /// The file at that place as a namespace.
    File(String),
    /// Something of a host module or a bare specifier.
    Host { specifier: String, what: What },
}

/// A file of the bundle.
#[derive(Debug)]
pub(super) struct Entry {
    pub(super) module: Module,
    /// Whether the file is embedded in `cheby`.
    pub(super) own: bool,
    /// Whether the bundle has the file.
    active: bool,
    /// Whether the bundle has each of [`Module::parts`].
    pub(super) live: Vec<bool>,
    /// The top-level names that the bundle needs, imports included.
    pub(super) names: BTreeSet<String>,
}

/// The files that the generated code reaches.
#[derive(Debug)]
pub(super) struct Reach<'f> {
    files: &'f Files<'f>,
    entries: BTreeMap<String, Entry>,
}

impl<'f> Reach<'f> {
    /// Takes the files at `roots` apart, and every file that they import.
    ///
    /// # Errors
    ///
    /// With every form that a bundle cannot hold, and with a cycle of
    /// imports.
    pub(super) fn new(files: &'f Files<'f>, roots: &[String]) -> Result<Self, Vec<Error>> {
        let mut entries = BTreeMap::new();
        let mut errors = Vec::new();
        let mut queue = roots.to_vec();
        let mut seen = BTreeSet::new();
        while let Some(place) = queue.pop() {
            if !seen.insert(place.clone()) {
                continue;
            }
            let Some(file) = files.get(&place) else {
                errors.push(Error {
                    place: None,
                    message: format!("the bundle has no file `{place}`"),
                });
                continue;
            };
            if !file.is_js() {
                errors.push(Error {
                    place: None,
                    message: format!(
                        "`{}` cannot be bundled: only `.mjs` and `.js` files can",
                        file.shown
                    ),
                });
                continue;
            }
            queue.extend(file.imports().map(|(_, place)| place.to_owned()));
            match analyse(&file.text) {
                Ok(module) => {
                    let live = vec![false; module.parts.len()];
                    entries.insert(
                        place,
                        Entry {
                            module,
                            own: file.own,
                            active: false,
                            live,
                            names: BTreeSet::new(),
                        },
                    );
                }
                Err(refused) => errors.extend(
                    refused
                        .into_iter()
                        .map(|at| files.error(&place, at.offset, at.message)),
                ),
            }
        }
        let reach = Self { files, entries };
        errors.extend(reach.cycle(roots));
        if errors.is_empty() {
            Ok(reach)
        } else {
            // The order in which the files were found says nothing to a
            // reader.
            errors.sort_by(|a, b| {
                let key = |e: &Error| e.place.as_ref().map(|p| (p.file.clone(), p.line, p.column));
                key(a).cmp(&key(b)).then_with(|| a.message.cmp(&b.message))
            });
            Err(errors)
        }
    }

    /// The first cycle of imports, as an error at the import that closes it.
    fn cycle(&self, roots: &[String]) -> Option<Error> {
        let mut done = BTreeSet::new();
        for root in roots {
            // The path to the file at its end, each with the number of its
            // imports that were followed.
            let mut path: Vec<(&str, usize)> = vec![(root, 0)];
            while let Some((place, next)) = path.last_mut() {
                let here = *place;
                let import = self
                    .files
                    .get(here)
                    .and_then(|file| file.imports().nth(*next));
                *next = next.saturating_add(1);
                let Some((offset, target)) = import else {
                    done.insert(here);
                    path.pop();
                    continue;
                };
                if let Some(start) = path.iter().position(|(p, _)| *p == target) {
                    let shown = |place: &str| {
                        let shown = self.files.get(place).map_or(place, |f| f.shown.as_str());
                        format!("`{shown}`")
                    };
                    let names: Vec<String> = path
                        .iter()
                        .skip(start)
                        .map(|(place, _)| shown(place))
                        .chain([shown(target)])
                        .collect();
                    return Some(self.files.error(
                        here,
                        offset,
                        format!(
                            "an import cycle cannot be bundled: {}",
                            names.join(" imports ")
                        ),
                    ));
                }
                if !done.contains(target) {
                    path.push((target, 0));
                }
            }
        }
        None
    }

    pub(super) fn entry(&self, place: &str) -> Option<&Entry> {
        self.entries.get(place)
    }

    /// The export `name` of the file at `place`.
    pub(super) fn export(&self, place: &str, name: &str) -> Option<Origin> {
        let local = self.entries.get(place)?.module.exports.get(name)?;
        self.origin(place, local)
    }

    /// The exports of the file at `place`, sorted by their names.
    pub(super) fn exports(&self, place: &str) -> Vec<(String, Origin)> {
        self.entries
            .get(place)
            .into_iter()
            .flat_map(|e| e.module.exports.keys())
            .filter_map(|name| Some((name.clone(), self.export(place, name)?)))
            .collect()
    }

    /// The host modules and bare specifiers that the bundle needs for the file
    /// at `place`.
    pub(super) fn host_modules(&self, place: &str) -> Vec<&str> {
        let (Some(file), Some(entry)) = (self.files.get(place), self.entries.get(place)) else {
            return Vec::new();
        };
        let needed = |literal: usize| {
            let mut names = entry
                .module
                .imports
                .iter()
                .filter(|(_, i)| i.literal == literal)
                .peekable();
            !entry.own || names.peek().is_none() || names.any(|(n, _)| entry.names.contains(n))
        };
        file.host_imports()
            .filter(|(literal, _)| needed(*literal))
            .map(|(_, specifier)| specifier)
            .collect()
    }

    /// What the top-level name `name` of the file at `place` stands for.
    pub(super) fn origin(&self, place: &str, name: &str) -> Option<Origin> {
        let module = &self.entries.get(place)?.module;
        let Some(import) = module.imports.get(name) else {
            return Some(Origin::Local {
                place: place.to_owned(),
                name: name.to_owned(),
            });
        };
        let request = self.files.get(place)?.request(import.literal)?;
        match (&request.target, &import.what) {
            (Target::File(target), What::All) => Some(Origin::File(target.clone())),
            (Target::File(target), What::Name(name)) => self.export(target, name),
            (Target::Host(specifier), what) => Some(Origin::Host {
                specifier: specifier.clone(),
                what: what.clone(),
            }),
        }
    }

    /// Adds what `origins` need, and what that needs in turn.
    pub(super) fn add(&mut self, origins: Vec<Origin>) {
        let mut queue = origins;
        loop {
            while let Some(origin) = queue.pop() {
                self.step(origin, &mut queue);
            }
            self.effects(&mut queue);
            if queue.is_empty() {
                return;
            }
        }
    }

    /// Adds one thing, and puts what it needs on `queue`.
    fn step(&mut self, origin: Origin, queue: &mut Vec<Origin>) {
        match origin {
            Origin::Host { .. } => {}
            Origin::File(place) => {
                self.activate(&place, queue);
                queue.extend(self.exports(&place).into_iter().map(|(_, origin)| origin));
            }
            Origin::Local { place, name } => {
                self.activate(&place, queue);
                let Some(entry) = self.entries.get_mut(&place) else {
                    return;
                };
                if !entry.names.insert(name.clone()) {
                    return;
                }
                let part = entry.module.parts.iter().position(|part| match &part.kind {
                    PartKind::Declares { names, .. } => names.contains(&name),
                    PartKind::Module | PartKind::Effect(_) => false,
                });
                if let Some(part) = part {
                    self.keep(&place, part, queue);
                }
            }
        }
    }

    /// Adds the file at `place`, with the statements that always run.
    fn activate(&mut self, place: &str, queue: &mut Vec<Origin>) {
        let Some(entry) = self.entries.get_mut(place) else {
            return;
        };
        if std::mem::replace(&mut entry.active, true) {
            return;
        }
        let own = entry.own;
        let parts: Vec<usize> = entry
            .module
            .parts
            .iter()
            .enumerate()
            .filter(|(_, part)| match &part.kind {
                PartKind::Module => false,
                PartKind::Declares { .. } => !own,
                PartKind::Effect(changed) => !own || changed.is_empty(),
            })
            .map(|(i, _)| i)
            .collect();
        if !own {
            // An import that the file does not use must still be there: the
            // module that it names has effects.
            entry.names.extend(entry.module.imports.keys().cloned());
        }
        let bare: Vec<String> = self
            .files
            .get(place)
            .into_iter()
            .flat_map(File::imports)
            .filter(|(literal, _)| !own || !self.binds(place, *literal))
            .map(|(_, target)| target.to_owned())
            .collect();
        for part in parts {
            self.keep(place, part, queue);
        }
        for target in bare {
            self.activate(&target, queue);
        }
    }

    /// Whether the import at `literal` binds a name.
    pub(super) fn binds(&self, place: &str, literal: usize) -> bool {
        self.entries
            .get(place)
            .is_some_and(|e| e.module.imports.values().any(|i| i.literal == literal))
    }

    /// Adds a statement.
    fn keep(&mut self, place: &str, part: usize, queue: &mut Vec<Origin>) {
        let Some(entry) = self.entries.get_mut(place) else {
            return;
        };
        match entry.live.get_mut(part) {
            Some(live) if !*live => *live = true,
            Some(_) | None => return,
        }
        let Some(part) = entry.module.parts.get(part) else {
            return;
        };
        let uses = part.uses.clone();
        for name in &uses {
            if entry.module.imports.contains_key(name) {
                entry.names.insert(name.clone());
            }
        }
        queue.extend(uses.iter().filter_map(|name| self.origin(place, name)));
    }

    /// Adds the statements that change something that the bundle has.
    fn effects(&mut self, queue: &mut Vec<Origin>) {
        let mut found = Vec::new();
        for (place, entry) in &self.entries {
            if !entry.active {
                continue;
            }
            for (i, part) in entry.module.parts.iter().enumerate() {
                if entry.live.get(i) == Some(&false)
                    && let PartKind::Effect(changed) = &part.kind
                    && changed.iter().any(|name| self.is_live(place, name))
                {
                    found.push((place.clone(), i));
                }
            }
        }
        for (place, part) in found {
            self.keep(&place, part, queue);
        }
    }

    /// Whether the bundle has what the name of the file at `place` stands
    /// for.
    fn is_live(&self, place: &str, name: &str) -> bool {
        match self.origin(place, name) {
            Some(Origin::Local { place, name }) => self
                .entries
                .get(&place)
                .is_some_and(|e| e.names.contains(&name)),
            Some(Origin::File(place)) => self.entries.get(&place).is_some_and(|e| e.active),
            // A host module is there for everyone.
            Some(Origin::Host { .. }) => true,
            None => false,
        }
    }

    /// The places of the bundle's files, each after those that it imports.
    pub(super) fn order(&self, roots: &[String]) -> Vec<String> {
        let mut order = Vec::new();
        let mut seen = BTreeSet::new();
        for root in roots {
            let mut path: Vec<(&str, usize)> = Vec::new();
            if seen.insert(root.as_str()) {
                path.push((root, 0));
            }
            while let Some((place, next)) = path.last_mut() {
                let here = *place;
                let import = self
                    .files
                    .get(here)
                    .and_then(|file| file.imports().nth(*next));
                *next = next.saturating_add(1);
                if let Some((_, target)) = import {
                    if seen.insert(target) {
                        path.push((target, 0));
                    }
                } else {
                    if self.entries.get(here).is_some_and(|e| e.active) {
                        order.push(here.to_owned());
                    }
                    path.pop();
                }
            }
        }
        order
    }
}
