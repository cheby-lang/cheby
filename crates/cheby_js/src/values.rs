//! The constants of a module as a record (D-2284): the driver evaluates them
//! on the machine that builds, and writes each value as code through
//! [`Values`].
//!
//! The record is a second one of the module, whose items go into the
//! module's file after those of its own record, since a value is built from
//! the module's classes when the file loads.

use std::collections::{BTreeMap, BTreeSet};

use cheby_iface::{DefId, Ice};
use cheby_mir::Defs;

use crate::emit::{Symbols, constant_name};
use crate::print::{Text, quoted};
use crate::record::{Body, Callee, Item, ItemKind, Op, Record, RecordUnit, Ret, Symbol, SymbolId};

/// The record of a module's constants while it is written.
#[derive(Debug)]
pub struct Values {
    module: Box<str>,
    symbols: Symbols,
    items: Vec<Item>,
}

/// The code of one value.
#[derive(Debug, Default)]
pub struct Code(Text);

impl Code {
    /// Adds `text` as it is.
    pub fn push(&mut self, text: &str) {
        self.0.push(text);
    }

    /// Adds `text` as a string.
    pub fn string(&mut self, text: &str) {
        self.0.push(&quoted(text));
    }

    /// Adds the name `id`.
    pub fn name(&mut self, id: SymbolId) {
        self.0.sym(id);
    }

    /// Adds the function `id` as a function value.
    pub fn fn_value(&mut self, id: SymbolId) {
        self.0.fn_value(id);
    }
}

impl Values {
    /// No constants of `module` yet.
    #[must_use]
    pub fn new(module: &str) -> Self {
        Self {
            module: module.into(),
            symbols: Symbols::default(),
            items: Vec::new(),
        }
    }

    /// The export `name` of the runtime file `file`, such as `list.mjs`.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if the record has too many names.
    pub fn runtime(&mut self, file: &str, name: &str) -> Result<SymbolId, Ice> {
        self.symbols.id(Symbol::Runtime {
            file: file.into(),
            name: name.into(),
        })
    }

    /// The item `name` of the program.
    ///
    /// # Errors
    ///
    /// An [`Ice`] if the record has too many names.
    pub fn item(&mut self, name: &str) -> Result<SymbolId, Ice> {
        self.symbols.id(Symbol::Item(name.into()))
    }

    /// Adds the value `code` under `name`: [`constant_name`], or
    /// [`part_name`] for a part that is used more than once. A value comes
    /// after the values of the module that it mentions.
    pub fn add(&mut self, name: &str, code: Code) {
        self.items.push(Item {
            name: name.into(),
            home: None,
            kind: ItemKind::Value,
            params: Vec::new(),
            ret: Ret::Uniform,
            entry: None,
            makes_handles: false,
            body: code.0.finish(),
            counted: None,
        });
    }

    /// The record.
    #[must_use]
    pub fn finish(self) -> Record {
        Record {
            unit: RecordUnit::Code,
            module: self.module,
            source: None,
            symbols: self.symbols.list,
            items: self.items,
        }
    }
}

/// The name of part `n` of the constant `item` of `module`.
#[must_use]
pub fn part_name(module: &str, item: &str, n: usize) -> String {
    format!("{}$$k{n}", constant_name(module, item))
}

/// What builds an object of a declared type.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Constructor {
    /// The item to construct with `new`, or the shared object of a
    /// constructor without fields.
    pub name: String,
    /// The first argument, when objects of the class hold their tag.
    pub tag: Option<u32>,
}

/// How an object of the constructor `ctor` is built (js-backend.md §3).
///
/// # Errors
///
/// An [`Ice`] if `ctor` is no constructor of a declared type.
pub fn constructor(ctor: DefId, defs: &Defs<'_>) -> Result<Constructor, Ice> {
    let (name, tag) = crate::emit::object_class(ctor, defs)?;
    Ok(Constructor { name, tag })
}

/// The names that the items reached from `roots` mention and no record
/// defines: the constants to evaluate.
#[must_use]
pub fn undefined<'a>(records: &[&'a Record], roots: &[&'a str]) -> BTreeSet<&'a str> {
    let mut defined: BTreeMap<&str, (&Record, &Item)> = BTreeMap::new();
    for &record in records {
        for item in &record.items {
            defined.entry(&item.name).or_insert((record, item));
        }
    }
    let mut seen: BTreeSet<&str> = roots.iter().copied().collect();
    let mut work: Vec<&str> = roots.to_vec();
    let mut out = BTreeSet::new();
    while let Some(name) = work.pop() {
        let Some((record, item)) = defined.get(name) else {
            out.insert(name);
            continue;
        };
        for body in std::iter::once(&item.body).chain(&item.counted) {
            for id in mentioned(body) {
                let symbol = usize::try_from(id.0)
                    .ok()
                    .and_then(|n| record.symbols.get(n));
                if let Some(Symbol::Item(name)) = symbol
                    && seen.insert(name)
                {
                    work.push(name);
                }
            }
        }
    }
    out
}

/// The names that the code of `body` mentions.
fn mentioned(body: &Body) -> impl Iterator<Item = SymbolId> {
    let written = body.ops.iter().filter_map(|op| match op {
        Op::Sym(id) | Op::FnValue(id) => Some(*id),
        Op::Text { .. } | Op::Site(_) | Op::Func(_) | Op::At { .. } => None,
    });
    let called = body.sites.iter().filter_map(|site| match &site.callee {
        Callee::Direct(id) => Some(*id),
        Callee::Js { callee, .. } => Some(*callee),
        Callee::Indirect(_) => None,
    });
    written.chain(called)
}

#[cfg(test)]
mod tests {
    use super::{Code, Values, part_name, undefined};

    #[test]
    fn the_undefined_names_are_those_that_the_roots_reach() {
        let mut values = Values::new("geo");
        let limit = values.item("geo$limit").unwrap();
        let other = values.item("geo$other").unwrap();
        let mut main = Code::default();
        main.push("[");
        main.name(limit);
        main.push("]");
        values.add("main", main);
        let mut unused = Code::default();
        unused.name(other);
        values.add("unused", unused);
        let record = values.finish();
        assert_eq!(
            undefined(&[&record], &["main"])
                .into_iter()
                .collect::<Vec<_>>(),
            ["geo$limit"]
        );
        assert_eq!(part_name("geo", "limit", 1), "geo$limit$$k1");
    }
}
