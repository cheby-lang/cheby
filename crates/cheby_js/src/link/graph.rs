//! The items of a program as one table: which record defines a name, what each
//! name of a record stands for, and which items the roots reach.

use cheby_iface::Ice;
use rustc_hash::FxHashMap;

use crate::record::{Atom, Body, Callee, Item, Op, Record, Symbol, SymbolId};

/// An item of the program: its place in [`Program::items`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(super) struct ItemId(pub(super) u32);

/// What a name of a record stands for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(super) enum Ref<'a> {
    Item(ItemId),
    /// An export of a file of `runtime-js/`.
    Runtime {
        file: &'a str,
        name: &'a str,
    },
    /// An export of a file that an `@external(js, …)` of `module` names.
    Foreign {
        module: &'a str,
        file: &'a str,
        name: &'a str,
    },
    /// An item that no record defines. It is an error once code needs it.
    Missing(&'a str),
}

/// One item, with the record that defines it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Entry<'a> {
    pub(super) item: &'a Item,
    pub(super) record: &'a Record,
    /// The record's place in [`Program::refs`].
    pub(super) number: u32,
}

/// The records of a program.
#[derive(Debug)]
pub(super) struct Program<'a> {
    pub(super) items: Vec<Entry<'a>>,
    names: FxHashMap<&'a str, ItemId>,
    /// What the symbols of each record stand for, once an item of the record
    /// is reached.
    refs: Vec<Vec<Ref<'a>>>,
    /// Whether the bodies with counts are the ones to use.
    counted: bool,
}

/// `n` as an index. A program has far fewer than 2^32 of anything.
pub(super) fn number(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The element `n` of `list`.
pub(super) fn at<T>(list: &[T], n: u32) -> Result<&T, Ice> {
    usize::try_from(n)
        .ok()
        .and_then(|n| list.get(n))
        .ok_or_else(|| Ice::new(format!("a JS record names {n} of {}", list.len())))
}

/// [`at`], to change the element.
pub(super) fn at_mut<T>(list: &mut [T], n: u32) -> Result<&mut T, Ice> {
    let len = list.len();
    usize::try_from(n)
        .ok()
        .and_then(|n| list.get_mut(n))
        .ok_or_else(|| Ice::new(format!("a JS record names {n} of {len}")))
}

impl<'a> Program<'a> {
    /// The items of `records`. Of two definitions of a name the first counts.
    pub(super) fn new(records: &[&'a Record]) -> Self {
        let len = records.iter().map(|r| r.items.len()).sum();
        let mut items = Vec::with_capacity(len);
        let mut names = FxHashMap::default();
        names.reserve(len);
        for (n, &record) in records.iter().enumerate() {
            for item in &record.items {
                names
                    .entry(&*item.name)
                    .or_insert_with(|| ItemId(number(items.len())));
                items.push(Entry {
                    item,
                    record,
                    number: number(n),
                });
            }
        }
        Self {
            items,
            names,
            refs: vec![Vec::new(); records.len()],
            counted: false,
        }
    }

    /// Uses the bodies with counts from now on.
    pub(super) const fn count(&mut self) {
        self.counted = true;
    }

    pub(super) const fn is_counted(&self) -> bool {
        self.counted
    }

    /// The item `name`.
    pub(super) fn find(&self, name: &str) -> Result<ItemId, Ice> {
        self.names
            .get(name)
            .copied()
            .ok_or_else(|| Ice::new(format!("no JS record defines `{name}`")))
    }

    pub(super) fn entry(&self, id: ItemId) -> Result<&Entry<'a>, Ice> {
        at(&self.items, id.0)
    }

    /// The code of the item that this program uses.
    pub(super) fn body(&self, id: ItemId) -> Result<&'a Body, Ice> {
        let item = self.entry(id)?.item;
        Ok(match &item.counted {
            Some(counted) if self.counted => counted,
            Some(_) | None => &item.body,
        })
    }

    /// What `symbol` stands for in the code of the item `id`, which is
    /// reached.
    pub(super) fn target(&self, id: ItemId, symbol: SymbolId) -> Result<Ref<'a>, Ice> {
        let refs = at(&self.refs, self.entry(id)?.number)?;
        at(refs, symbol.0).copied()
    }

    /// The item that `symbol` stands for, or `None` for a function of a JS
    /// file, and for a name that nothing defines. A summary may mention such a
    /// name, a constant that no code reads. Code that does is an error when it
    /// is rendered.
    pub(super) fn item(&self, id: ItemId, symbol: SymbolId) -> Result<Option<ItemId>, Ice> {
        Ok(match self.target(id, symbol)? {
            Ref::Item(item) => Some(item),
            Ref::Runtime { .. } | Ref::Foreign { .. } | Ref::Missing(_) => None,
        })
    }

    /// Reads the symbols of the record of `entry`, unless that is done.
    fn resolve(&mut self, entry: Entry<'a>) -> Result<(), Ice> {
        let names = &self.names;
        let refs = at_mut(&mut self.refs, entry.number)?;
        if refs.is_empty() {
            refs.extend(entry.record.symbols.iter().map(|symbol| {
                match symbol {
                    Symbol::Item(name) => names
                        .get(&**name)
                        .map_or(Ref::Missing(name), |&id| Ref::Item(id)),
                    Symbol::Runtime { file, name } => Ref::Runtime { file, name },
                    Symbol::Foreign { module, file, name } => Ref::Foreign { module, file, name },
                }
            }));
        }
        Ok(())
    }

    /// The items that `roots` reach, in the order of the records. It takes
    /// in every item that the code mentions, whatever the calls turn out to
    /// be, so the code that is written is a part of it.
    pub(super) fn reach(&mut self, roots: &[ItemId]) -> Result<Vec<ItemId>, Ice> {
        let mut seen = vec![false; self.items.len()];
        let mut work = Vec::new();
        let mut note = |id: ItemId, work: &mut Vec<ItemId>| -> Result<(), Ice> {
            let seen = at_mut(&mut seen, id.0)?;
            if !*seen {
                *seen = true;
                work.push(id);
            }
            Ok(())
        };
        for &root in roots {
            note(root, &mut work)?;
        }
        while let Some(id) = work.pop() {
            let entry = *self.entry(id)?;
            self.resolve(entry)?;
            let mut mentioned = Vec::new();
            mentions(self.body(id)?, &mut mentioned);
            for symbol in mentioned {
                if let Some(item) = self.item(id, symbol)? {
                    note(item, &mut work)?;
                }
            }
        }
        Ok((0..number(self.items.len()))
            .zip(&seen)
            .filter(|(_, seen)| **seen)
            .map(|(n, _)| ItemId(n))
            .collect())
    }
}

/// The names that the code of `body` mentions, or that its summary does.
fn mentions(body: &Body, out: &mut Vec<SymbolId>) {
    for op in &body.ops {
        match op {
            Op::Sym(id) | Op::FnValue(id) => out.push(*id),
            Op::Text { .. } | Op::Site(_) | Op::Func(_) | Op::At { .. } => {}
        }
    }
    for site in &body.sites {
        match &site.callee {
            Callee::Direct(id) | Callee::Js { callee: id, .. } => out.push(*id),
            Callee::Indirect(known) => atom_names(known, out),
        }
        for arg in &site.args {
            atom_names(&arg.known, out);
        }
    }
    atom_names(&body.escapes, out);
    atom_names(&body.holds, out);
}

fn atom_names(atoms: &[Atom], out: &mut Vec<SymbolId>) {
    for atom in atoms {
        match atom {
            Atom::Item(id) => out.push(*id),
            Atom::Partial(id, given) => {
                out.push(*id);
                for known in given {
                    atom_names(known, out);
                }
            }
            Atom::Param(_) | Atom::Func(_) | Atom::Data => {}
        }
    }
}
