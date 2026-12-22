//! Operations on maps and sets: lookup, insertion, removal, the single
//! lookup of `upsert`, iteration and building.
//!
//! A mutation first walks down read-only and records its path (at most 14
//! nodes: 13 bitmap levels and a collision node). When something must
//! change, it makes the path writable from the top: a unique node is kept
//! (and grown in place when full), a shared one is copied with a reference
//! added to each slot, and the copy replaces it in its parent. So an
//! update allocates nothing when every node on the path is unique (§9.3,
//! D-274), and copies only the path otherwise. Path walks are bounded by
//! the hash width; whole-map walks use an explicit stack (plan §0).

use super::compare::{key_hash, keys_equal};
use super::node::{
    BITS, Bitmap, Collection, Collision, HOLE, MAX_SHIFT, Root, drop_word, dup_word,
};
use crate::abi::Word;
use crate::panic::fatal;
use crate::stats::{self, Event};
use crate::unwind::guard::DropOnUnwind;

/// The bit of `hash` at the level of `shift`.
fn bit_at(hash: u64, shift: u32) -> u32 {
    let index = hash.checked_shr(shift).unwrap_or(0) & 31;
    1_u32 << index
}

/// The position of `bit` among the set bits of `map`.
fn index(map: u32, bit: u32) -> usize {
    super::node::count((map & bit.wrapping_sub(1)).count_ones())
}

// ---------------------------------------------------------------------
// Lookup

/// Where a key was found: the node word (bitmap or collision node, whose
/// slots start at the same offset) and the slot of its key.
#[derive(Debug, Clone, Copy)]
pub(super) struct Found {
    node: Word,
    key_slot: usize,
}

impl Found {
    /// The stored key, borrowed.
    pub(super) fn key(self) -> Word {
        Bitmap(self.node).get(self.key_slot)
    }

    /// The stored value of a map entry, borrowed.
    pub(super) fn value(self) -> Word {
        Bitmap(self.node).get(self.key_slot.wrapping_add(1))
    }

    /// The address of the stored value of a map entry: [`Self::value`]
    /// reads the word there.
    pub(super) fn value_address(self) -> u64 {
        Bitmap(self.node).slot_address(self.key_slot.wrapping_add(1))
    }
}

/// Looks `key` up in a borrowed root, hashing with the root's own seed.
///
/// The key is hashed even when the collection is empty, so looking up a
/// key that holds a function value or a handle panics whatever the
/// collection holds (§3.13, D-233).
pub(super) fn find(root: Root, coll: Collection, key: Word) -> Option<Found> {
    let hash = key_hash(key, root.seed());
    find_hashed(root.node()?, coll, key, hash)
}

/// The only entry a key whose hash is `hash` can match below `top`,
/// found from the hash alone, without comparing keys.
#[derive(Debug, Clone, Copy)]
pub(super) enum Candidate {
    /// No entry has a key with this hash's path.
    Absent,
    /// This entry's key is the only one the key can equal: the key is in
    /// the collection exactly when the two are equal.
    One(Found),
    /// The path ends in a collision node with this full hash, whose entries
    /// must be compared one by one ([`find_hashed`]).
    Collision,
}

/// Finds the [`Candidate`] for `hash` below `top`. Equality of whole maps
/// and sets uses it to put each key pair on the caller's worklist instead
/// of comparing keys in a nested walk (plan §0, deep data;
/// D-586).
pub(super) fn candidate(top: Bitmap, coll: Collection, hash: u64) -> Candidate {
    let stride = coll.stride();
    let mut node = top.0;
    let mut shift = 0;
    loop {
        if shift >= MAX_SHIFT {
            return if Collision(node).hash() == hash {
                Candidate::Collision
            } else {
                Candidate::Absent
            };
        }
        let here = Bitmap(node);
        let bit = bit_at(hash, shift);
        let (data, nodes) = here.maps();
        if data & bit != 0 {
            let key_slot = index(data, bit).wrapping_mul(stride);
            return Candidate::One(Found { node, key_slot });
        }
        if nodes & bit == 0 {
            return Candidate::Absent;
        }
        node = here.child(coll, index(nodes, bit));
        shift = shift.wrapping_add(BITS);
    }
}

/// Looks `key`, whose hash is `hash`, up below `top`.
pub(super) fn find_hashed(top: Bitmap, coll: Collection, key: Word, hash: u64) -> Option<Found> {
    let stride = coll.stride();
    let mut node = top.0;
    let mut shift = 0;
    loop {
        if shift >= MAX_SHIFT {
            let leaf = Collision(node);
            if leaf.hash() != hash {
                return None;
            }
            return (0..leaf.len())
                .map(|e| e.wrapping_mul(stride))
                .find(|&s| keys_equal(leaf.get(s), key))
                .map(|key_slot| Found { node, key_slot });
        }
        let here = Bitmap(node);
        let bit = bit_at(hash, shift);
        let (data, nodes) = here.maps();
        if data & bit != 0 {
            let key_slot = index(data, bit).wrapping_mul(stride);
            return keys_equal(here.get(key_slot), key).then_some(Found { node, key_slot });
        }
        if nodes & bit == 0 {
            return None;
        }
        node = here.child(coll, index(nodes, bit));
        shift = shift.wrapping_add(BITS);
    }
}

// ---------------------------------------------------------------------
// Paths

/// What the walk down found at the end of its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spot {
    /// The key is at this slot of the last node (bitmap or collision).
    Found(usize),
    /// Absent; this bit of the last bitmap node is free.
    Free(u32),
    /// Absent; this bit of the last bitmap node holds another key, whose
    /// entry starts at this slot.
    Clash(u32, usize),
    /// Absent from the last node, a collision node.
    Appended,
}

/// The most nodes a path holds: the 13 bitmap levels and a collision node.
const PATH_LEN: usize = 14;

const _: () = assert!(MAX_SHIFT.div_ceil(BITS) + 1 == 14);

/// A stack of at most [`PATH_LEN`] items, in place. A path is bounded by
/// the hash width, so it needs no heap buffer, and every update walks one.
#[derive(Debug, Clone, Copy)]
struct Bounded<T> {
    items: [T; PATH_LEN],
    len: usize,
}

impl<T: Copy + Default> Bounded<T> {
    fn new() -> Self {
        Self {
            items: [T::default(); PATH_LEN],
            len: 0,
        }
    }

    fn push(&mut self, item: T) {
        let Some(slot) = self.items.get_mut(self.len) else {
            fatal(format_args!("a map path deeper than its hash"));
        };
        *slot = item;
        self.len = self.len.wrapping_add(1);
    }

    fn pop(&mut self) -> Option<T> {
        self.len = self.len.checked_sub(1)?;
        self.items.get(self.len).copied()
    }
}

impl<T> std::ops::Deref for Bounded<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        self.items.get(..self.len).unwrap_or_default()
    }
}

impl<T> std::ops::DerefMut for Bounded<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        self.items.get_mut(..self.len).unwrap_or_default()
    }
}

/// The nodes from the top down to where a key is or would go, with the
/// child index taken at each step, and what was found there.
#[derive(Debug)]
pub(super) struct Path {
    hash: u64,
    nodes: Bounded<Word>,
    steps: Bounded<usize>,
    spot: Spot,
    /// The room [`Path::make_writable`] last made at the end of the path,
    /// so a second call that asks for no more does nothing.
    room: Option<usize>,
}

impl Path {
    /// A path at `top` for a key whose hash is `hash`, not walked yet.
    /// Callers make it in their own frame and walk it in place
    /// ([`Path::walk`]): a path is a few hundred bytes, and returning a
    /// walked one from a call would copy it.
    fn at(top: Bitmap, hash: u64) -> Self {
        let mut path = Self {
            hash,
            nodes: Bounded::new(),
            steps: Bounded::new(),
            spot: Spot::Appended,
            room: None,
        };
        path.nodes.push(top.0);
        path
    }

    /// Walks down from the top (read-only) towards `key`.
    fn walk(&mut self, coll: Collection, key: Word) {
        self.walk_by(coll, key, &keys_equal);
    }

    /// [`Path::walk`] with `same` comparing a stored key (first) with
    /// `key`: a context's bindings compare identities by address first
    /// ([`insert_hashed`]).
    fn walk_by(&mut self, coll: Collection, key: Word, same: &impl Fn(Word, Word) -> bool) {
        let path = self;
        let stride = coll.stride();
        let hash = path.hash;
        let mut shift = 0;
        let mut node = path.last();
        loop {
            if shift >= MAX_SHIFT {
                let leaf = Collision(node);
                path.spot = (0..leaf.len())
                    .map(|e| e.wrapping_mul(stride))
                    .find(|&s| same(leaf.get(s), key))
                    .map_or(Spot::Appended, Spot::Found);
                break;
            }
            let here = Bitmap(node);
            let bit = bit_at(hash, shift);
            let (data, nodes) = here.maps();
            if data & bit != 0 {
                let s = index(data, bit).wrapping_mul(stride);
                path.spot = if same(here.get(s), key) {
                    Spot::Found(s)
                } else {
                    Spot::Clash(bit, s)
                };
                break;
            }
            if nodes & bit == 0 {
                path.spot = Spot::Free(bit);
                break;
            }
            let ni = index(nodes, bit);
            node = here.child(coll, ni);
            path.steps.push(ni);
            path.nodes.push(node);
            shift = shift.wrapping_add(BITS);
        }
    }

    /// The shift of the last node.
    fn last_shift(&self) -> u32 {
        let depth = u32::try_from(self.nodes.len().saturating_sub(1)).unwrap_or(u32::MAX);
        depth.saturating_mul(BITS)
    }

    /// Whether the last node is a collision node.
    fn ends_in_collision(&self) -> bool {
        self.last_shift() >= MAX_SHIFT
    }

    /// Makes every node on the path writable, from the top, under `root`
    /// (owned by this code, unique or fresh): the last node gets room for
    /// `extra` more slots. Replaced nodes are written into their parents.
    ///
    /// The path stays writable until it is written to, so `upsert`, which
    /// makes it writable before it calls `update`, does not check every
    /// node again when it then puts the new entry in.
    fn make_writable(&mut self, root: Root, coll: Collection, extra: usize) {
        if self.room.is_some_and(|room| room >= extra) {
            return;
        }
        let last = self.nodes.len().saturating_sub(1);
        let collision = self.ends_in_collision();
        for i in 0..self.nodes.len() {
            let Some(&old) = self.nodes.get(i) else {
                break;
            };
            let slack = if i == last { extra } else { 0 };
            let new = if collision && i == last {
                Collision(old).writable(coll, slack).0
            } else {
                Bitmap(old).writable(coll, slack).0
            };
            if new == old {
                continue;
            }
            if let Some(slot) = self.nodes.get_mut(i) {
                *slot = new;
            }
            self.relink(root, coll, i, new);
        }
        self.room = Some(extra);
    }

    /// Writes `new` where node `i` of the path hangs: in the root for the
    /// top node, else in its (writable) parent's child slot.
    fn relink(&self, root: Root, coll: Collection, i: usize, new: Word) {
        let Some(parent_index) = i.checked_sub(1) else {
            root.put_node(Bitmap(new));
            return;
        };
        if let (Some(&parent), Some(&ni)) =
            (self.nodes.get(parent_index), self.steps.get(parent_index))
        {
            let parent = Bitmap(parent);
            let at = parent
                .data_len()
                .wrapping_mul(coll.stride())
                .wrapping_add(ni);
            parent.put(at, new);
        }
    }

    /// The last node of the path.
    fn last(&self) -> Word {
        self.nodes.last().copied().unwrap_or(0)
    }
}

// ---------------------------------------------------------------------
// Insertion

/// A root this code may change: the argument itself when it is unique,
/// with a reference added for the result, else a new root sharing its
/// node. The argument must not be empty.
fn writable_root(root: Root, coll: Collection) -> Root {
    if root.is_unique() {
        stats::record(Event::MapUpdateInPlace);
        dup_word(root.word());
        return root;
    }
    let Some(node) = root.node() else {
        return root;
    };
    stats::record(Event::MapUpdateCopied);
    dup_word(node.0);
    Root::alloc(coll, root.count(), root.seed(), node)
}

/// A one-entry map or set under `seed`, taking the key, whose hash under
/// `seed` is `hash`, and the value.
fn single(coll: Collection, seed: u64, hash: u64, key: Word, value: Option<Word>) -> Root {
    let node = Bitmap::alloc(coll, coll.stride());
    node.put(0, key);
    if let Some(value) = value {
        node.put(1, value);
    }
    node.set_maps(bit_at(hash, 0), 0);
    Root::alloc(coll, 1, seed, node)
}

/// The entry `key` (and `value` for a map), taken, written at the end of
/// `path` in `root`, which this code owns and may change. The path was
/// walked in `root` and the key is absent. `rehash` gives the hash of a
/// key already stored, which a clash splits from the new one: `SipHash`
/// under the root's seed for `std::map` and `std::set`, the hash a key
/// carries for a context's bindings ([`insert_hashed`]). Returns the
/// address of the new entry's value slot, which [`upsert_open`] hands to
/// generated code; 0 without a value.
fn put_new(
    root: Root,
    coll: Collection,
    path: &mut Path,
    key: Word,
    value: Option<Word>,
    rehash: &impl Fn(Word) -> u64,
) -> u64 {
    let stride = coll.stride();
    let extra = match path.spot {
        Spot::Free(_) | Spot::Appended => stride,
        Spot::Clash(..) | Spot::Found(_) => 0,
    };
    path.make_writable(root, coll, extra);
    let last = path.last();
    let address = match path.spot {
        Spot::Found(_) => {
            // Callers handle a present key themselves; never reached.
            drop_word(key);
            if let Some(value) = value {
                drop_word(value);
            }
            return 0;
        }
        Spot::Appended => {
            let leaf = Collision(last);
            let at = leaf.len().wrapping_mul(stride);
            leaf.put(at, key);
            if let Some(value) = value {
                leaf.put(at.wrapping_add(1), value);
            }
            leaf.set_len(leaf.len().wrapping_add(1));
            // Bitmap and collision nodes keep their slots at the same
            // offsets.
            value_slot(Bitmap(last), at, value)
        }
        Spot::Free(bit) => {
            let node = Bitmap(last);
            let (data, nodes) = node.maps();
            let at = index(data, bit).wrapping_mul(stride);
            node.shift(
                at,
                at.wrapping_add(stride),
                node.used(coll).wrapping_sub(at),
            );
            node.put(at, key);
            if let Some(value) = value {
                node.put(at.wrapping_add(1), value);
            }
            node.set_maps(data | bit, nodes);
            value_slot(node, at, value)
        }
        Spot::Clash(bit, at) => {
            let node = Bitmap(last);
            let (data, nodes) = node.maps();
            let old_key = node.get(at);
            let old_value = (stride == 2).then(|| node.get(at.wrapping_add(1)));
            let shift = path.last_shift().wrapping_add(BITS);
            let old_hash = rehash(old_key);
            let (child, address) = merge(
                coll,
                shift,
                (old_hash, old_key, old_value),
                (path.hash, key, value),
            );
            // Remove the old entry: the data before the child area closes
            // up, then the child goes in at its index.
            let used = node.used(coll);
            node.shift(
                at.wrapping_add(stride),
                at,
                used.wrapping_sub(at).wrapping_sub(stride),
            );
            let data_after = data & !bit;
            let first_child = super::node::count(data_after.count_ones()).wrapping_mul(stride);
            let ci = first_child.wrapping_add(index(nodes, bit));
            let tail = used.wrapping_sub(stride).wrapping_sub(ci);
            node.shift(ci, ci.wrapping_add(1), tail);
            node.put(ci, child);
            node.set_maps(data_after, nodes | bit);
            address
        }
    };
    root.set_count(root.count().wrapping_add(1));
    address
}

/// The address of the value slot of the entry whose key is at slot `at`
/// of `node`, or 0 for an entry without a value (a set's).
fn value_slot(node: Bitmap, at: usize, value: Option<Word>) -> u64 {
    value.map_or(0, |_| node.slot_address(at.wrapping_add(1)))
}

/// A new node (a chain of bitmap nodes ending in two entries, or in a
/// collision node) holding two entries whose hashes agree below `shift`,
/// taking their words.
///
/// Every node is allocated before a word moves into one, so running out
/// of memory part of the way (D-642) leaves both entries where they were
/// and releases the empty nodes made so far: the caller still holds every
/// word it would have given. Returns the top node and the address of the
/// second entry's value slot ([`value_slot`]).
fn merge(
    coll: Collection,
    shift: u32,
    first: (u64, Word, Option<Word>),
    second: (u64, Word, Option<Word>),
) -> (Word, u64) {
    let stride = coll.stride();
    let (h0, h1) = (first.0, second.0);
    // The shift where the two hashes part, or the collision level.
    let mut split = shift;
    while split < MAX_SHIFT && bit_at(h0, split) == bit_at(h1, split) {
        split = split.wrapping_add(BITS);
    }
    // The node that will hold the two entries, still empty.
    let bottom = if split >= MAX_SHIFT {
        Collision::alloc(coll, h0, stride.wrapping_mul(2)).0
    } else {
        Bitmap::alloc(coll, stride.wrapping_mul(2)).0
    };
    // Wrap it in one-child nodes up to `shift`. The chain made so far is
    // released if an allocation raises: each node holds only the one below.
    let mut node = bottom;
    let mut level = split;
    while level > shift {
        level = level.wrapping_sub(BITS);
        let held = DropOnUnwind::new([node]);
        let parent = Bitmap::alloc(coll, 1);
        held.disarm();
        parent.put(0, node);
        parent.set_maps(0, bit_at(h0, level));
        node = parent.0;
    }
    // Nothing allocates from here on: the entries move in.
    let put =
        |write: &dyn Fn(usize, Word), at: usize, (_, key, value): (u64, Word, Option<Word>)| {
            write(at, key);
            if let Some(value) = value {
                write(at.wrapping_add(1), value);
            }
        };
    let second_value = second.2;
    // The slot of the second entry's key in the bottom node.
    let second_at = if split >= MAX_SHIFT {
        let leaf = Collision(bottom);
        put(&|i, w| leaf.put(i, w), 0, first);
        put(&|i, w| leaf.put(i, w), stride, second);
        leaf.set_len(2);
        stride
    } else {
        let pair = Bitmap(bottom);
        let (b0, b1) = (bit_at(h0, split), bit_at(h1, split));
        let (low, high, second_at) = if b0 < b1 {
            (first, second, stride)
        } else {
            (second, first, 0)
        };
        put(&|i, w| pair.put(i, w), 0, low);
        put(&|i, w| pair.put(i, w), stride, high);
        pair.set_maps(b0 | b1, 0);
        second_at
    };
    // Bitmap and collision nodes keep their slots at the same offsets.
    (node, value_slot(Bitmap(bottom), second_at, second_value))
}

/// `insert` on a borrowed root: the key (and value) borrowed, the result
/// owned. Keeps the stored key on a replacement, so of two `==` keys that
/// print differently (`0.0` and `-0.0`) the first one stays, and
/// `from_list` keeps the first key with the last value
/// (D-588); a set returns itself when the key is
/// present.
pub(super) fn insert(root: Root, coll: Collection, key: Word, value: Option<Word>) -> Root {
    // The key is hashed before any reference is taken, so a key that holds
    // a function raises with nothing to release (D-697).
    let Some(top) = root.node() else {
        let seed = crate::entry::current_seed();
        let hash = key_hash(key, seed);
        dup_word(key);
        if let Some(value) = value {
            dup_word(value);
        }
        return single(coll, seed, hash, key, value);
    };
    let mut path = Path::at(top, key_hash(key, root.seed()));
    path.walk(coll, key);
    if let (Spot::Found(_), None) = (path.spot, value) {
        dup_word(root.word());
        return root;
    }
    dup_word(key);
    if let Some(value) = value {
        dup_word(value);
    }
    let target = writable_root(root, coll);
    put_owned(target, coll, &mut path, key, value, &|stored| {
        key_hash(stored, root.seed())
    });
    target
}

/// A new root over `root`'s top node `top`, with a reference added to it
/// and the same count and seed: the copying branch of `writable_root`
/// without its uniqueness test and without a statistics event. The root
/// is allocated before the reference is taken, so running out of memory
/// leaves nothing to release.
fn fresh_root(root: Root, coll: Collection, top: Bitmap) -> Root {
    let fresh = Root::alloc(coll, root.count(), root.seed(), top);
    dup_word(top.0);
    fresh
}

/// `insert` for a collection whose keys carry their own hashes, a fiber's
/// context bindings (`super::bindings`, D-1572): `key`, whose hash is
/// `hash`, and `value` borrowed, the result owned, and `rehash` gives the
/// hash of a stored key. Never in place, whatever `root`'s count: the
/// result is a new root and `root` keeps exactly what it held, so the
/// outer map of a `provide` never changes (D-1571). A new root has seed 0,
/// which nothing reads. `same` compares a stored key (first) with `key`
/// in place of [`keys_equal`].
///
/// Running out of memory (D-642) leaves no reference behind: the nodes
/// are allocated before the key and the value gain theirs, and the new
/// root, whose tree is whole after every step, is released by a guard
/// until the entry is in.
pub(super) fn insert_hashed(
    root: Root,
    coll: Collection,
    key: Word,
    hash: u64,
    value: Option<Word>,
    rehash: &impl Fn(Word) -> u64,
    same: &impl Fn(Word, Word) -> bool,
) -> Root {
    let Some(top) = root.node() else {
        let node = Bitmap::alloc(coll, coll.stride());
        // An empty node, released if the root's allocation raises.
        let held = DropOnUnwind::new([node.0]);
        let fresh = Root::alloc(coll, 1, 0, node);
        held.disarm();
        dup_word(key);
        node.put(0, key);
        if let Some(value) = value {
            dup_word(value);
            node.put(1, value);
        }
        node.set_maps(bit_at(hash, 0), 0);
        return fresh;
    };
    let mut path = Path::at(top, hash);
    path.walk_by(coll, key, same);
    let target = fresh_root(root, coll, top);
    // Every node on the path is shared with `root` here, so each is copied
    // and none is written in place.
    let held = DropOnUnwind::new([target.word()]);
    let extra = match path.spot {
        Spot::Free(_) | Spot::Appended => coll.stride(),
        Spot::Clash(..) | Spot::Found(_) => 0,
    };
    path.make_writable(target, coll, extra);
    held.disarm();
    dup_word(key);
    if let Some(value) = value {
        dup_word(value);
    }
    // Only a clash allocates still, in `merge`, before it moves a word.
    let held = DropOnUnwind::new([target.word(), key, value.unwrap_or(0)]);
    put_owned(target, coll, &mut path, key, value, rehash);
    held.disarm();
    target
}

/// Writes the entry `key` (and `value`), taken, at the end of `path` in
/// `root`, which this code owns and may change: replaces the value of a
/// present key (keeping the stored key) or adds the entry. `rehash` is
/// [`put_new`]'s.
fn put_owned(
    root: Root,
    coll: Collection,
    path: &mut Path,
    key: Word,
    value: Option<Word>,
    rehash: &impl Fn(Word) -> u64,
) {
    let Spot::Found(at) = path.spot else {
        put_new(root, coll, path, key, value, rehash);
        return;
    };
    drop_word(key);
    if let Some(value) = value {
        path.make_writable(root, coll, 0);
        // Bitmap and collision nodes keep their slots at the same offsets.
        let node = Bitmap(path.last());
        let slot = at.wrapping_add(1);
        let old = node.get(slot);
        node.put(slot, value);
        drop_word(old);
    }
}

/// Inserts into a root this code owns uniquely, taking the key, whose
/// hash under the root's seed is `hash`, and the value: the building block
/// of `from_list` and rebuilding.
fn insert_owned(root: Root, coll: Collection, hash: u64, key: Word, value: Option<Word>) {
    let Some(top) = root.node() else {
        return;
    };
    let mut path = Path::at(top, hash);
    path.walk(coll, key);
    put_owned(root, coll, &mut path, key, value, &|stored| {
        key_hash(stored, root.seed())
    });
}

/// Builds a map or set under `seed` from owned entries, in place.
///
/// Each key is hashed before it goes in, while the entry and the root
/// built so far are held by a drop guard: a key that holds a function, or
/// a `@std_hooks` hash that panics, releases them all (D-697).
pub(super) fn build(
    coll: Collection,
    seed: u64,
    entries: impl IntoIterator<Item = (Word, Option<Word>)>,
) -> Root {
    let mut root: Option<Root> = None;
    for (key, value) in entries {
        let held = DropOnUnwind::new([key, value.unwrap_or(0), root.map_or(0, Root::word)]);
        let hash = key_hash(key, seed);
        held.disarm();
        match root {
            None => root = Some(single(coll, seed, hash, key, value)),
            Some(root) => insert_owned(root, coll, hash, key, value),
        }
    }
    root.unwrap_or_else(|| Root::empty(coll))
}

// ---------------------------------------------------------------------
// Upsert

/// `map::upsert` on a borrowed root with one lookup (D-484, §9.3): calls
/// `update` once with the stored value (moved out when this code owns the
/// path) or `None`, and stores its result. `update` takes ownership of
/// its argument and returns an owned value.
pub(super) fn upsert(root: Root, key: Word, update: impl FnOnce(Option<Word>) -> Word) -> Root {
    let coll = Collection::Map;
    let Some(top) = root.node() else {
        let value = update(None);
        // `update` runs first, as it always did; its result is released if
        // the key then raises while it is hashed (D-697).
        let held = DropOnUnwind::new([value]);
        let seed = crate::entry::current_seed();
        let hash = key_hash(key, seed);
        held.disarm();
        dup_word(key);
        return single(coll, seed, hash, key, Some(value));
    };
    let mut path = Path::at(top, key_hash(key, root.seed()));
    path.walk(coll, key);
    let target = writable_root(root, coll);
    let Spot::Found(at) = path.spot else {
        path.make_writable(target, coll, coll.stride());
        let guard = UpsertGuard {
            target,
            entry: None,
        };
        let value = update(None);
        guard.disarm();
        dup_word(key);
        put_new(target, coll, &mut path, key, Some(value), &|stored| {
            key_hash(stored, root.seed())
        });
        return target;
    };
    path.make_writable(target, coll, 0);
    // Bitmap and collision nodes keep their slots at the same offsets.
    let node = Bitmap(path.last());
    let slot = at.wrapping_add(1);
    let old = node.get(slot);
    // The path is this code's alone now, so nothing else can see the hole
    // while `update` runs.
    node.put(slot, HOLE);
    let guard = UpsertGuard {
        target,
        entry: Some((&path, at)),
    };
    let value = update(Some(old));
    guard.disarm();
    node.put(slot, value);
    target
}

/// `upsert`'s drop guard (D-697): when `update` unwinds, the stored value
/// it was given is gone and the slot holds [`HOLE`], so the key's entry is
/// removed (without compaction, which may allocate) and the reference the
/// result would have been is released. The map the caller borrowed is
/// then whole again: unchanged when it was shared, since the path was
/// copied, or, when it was unique, without the entry, released by the
/// caller's cleanup.
struct UpsertGuard<'a> {
    target: Root,
    /// The path, writable in `target`, and the slot of the key whose value
    /// was moved out. Borrowed, so arming the guard copies no path.
    entry: Option<(&'a Path, usize)>,
}

impl UpsertGuard<'_> {
    /// `update` returned: nothing to undo.
    fn disarm(self) {
        let _disarmed = std::mem::ManuallyDrop::new(self);
    }
}

impl Drop for UpsertGuard<'_> {
    fn drop(&mut self) {
        if let Some((path, at)) = &self.entry {
            remove_entry(self.target, Collection::Map, path, *at);
        }
        drop_word(self.target.word());
    }
}

/// What [`upsert_open`] says of the key besides its map: the map is
/// empty and the key was not hashed.
pub(super) const UPSERT_EMPTY: u64 = 1;

/// `map::upsert` taken apart for generated code (`cheby_rt_map_upsert`):
/// takes `root` (owned) and the borrowed `key`, and returns a root of this
/// code's own, unique or empty, with the path to the key's entry writable,
/// and a word that says where the entry is:
///
/// - the address of its value slot, which still holds the stored value,
///   when the key is present;
/// - that address plus 1 when the key was absent: the key, with a reference
///   added, is in now, with [`HOLE`] as its value and the count raised;
/// - [`UPSERT_EMPTY`] when the map is empty: nothing was done and the key
///   was not hashed, since the kernel calls `update` before it hashes the
///   key of an empty map ([`upsert`]).
///
/// The rest of the upsert is generated code's: it moves the value out (and
/// leaves [`HOLE`]), calls the callback, and stores its result in the
/// slot, or for an empty map inserts it. The root is unique, so nothing
/// else sees the slot meanwhile, and [`HOLE`] is a tagged word, which a
/// release of the root skips: when the callback raises, the root is an
/// ordinary map, released by the caller's cleanup. The key is hashed and
/// compared before any change, as [`upsert`] does it, and the root's
/// update is counted in place or copied once, as there (D-768).
///
/// When the hash raises, or memory runs out, `root` is released.
pub(super) fn upsert_open(root: Root, key: Word) -> (Root, u64) {
    let coll = Collection::Map;
    let Some(top) = root.node() else {
        return (root, UPSERT_EMPTY);
    };
    let held = DropOnUnwind::new([root.word()]);
    let mut path = Path::at(top, key_hash(key, root.seed()));
    path.walk(coll, key);
    let unique = root.is_unique();
    let target = if unique {
        stats::record(Event::MapUpdateInPlace);
        root
    } else {
        stats::record(Event::MapUpdateCopied);
        fresh_root(root, coll, top)
    };
    held.disarm();
    if !unique {
        // A reference of a shared root: this releases nothing else.
        drop_word(root.word());
    }
    let held = DropOnUnwind::new([target.word()]);
    let Spot::Found(at) = path.spot else {
        dup_word(key);
        // Only a clash allocates still, in `merge`, before it moves a word.
        let key_held = DropOnUnwind::new([key]);
        let address = put_new(target, coll, &mut path, key, Some(HOLE), &|stored| {
            key_hash(stored, target.seed())
        });
        key_held.disarm();
        held.disarm();
        return (target, address.wrapping_add(1));
    };
    path.make_writable(target, coll, 0);
    held.disarm();
    // Bitmap and collision nodes keep their slots at the same offsets.
    (target, Bitmap(path.last()).slot_address(at.wrapping_add(1)))
}

// ---------------------------------------------------------------------
// Removal

/// `remove` on a borrowed root: the key borrowed, the result owned.
pub(super) fn remove(root: Root, coll: Collection, key: Word) -> Root {
    // Hashed first, as in `find`, so a key holding a function panics even
    // when the collection is empty (§3.13, D-233).
    let hash = key_hash(key, root.seed());
    let Some(top) = root.node() else {
        return root;
    };
    let mut path = Path::at(top, hash);
    path.walk(coll, key);
    let Spot::Found(at) = path.spot else {
        dup_word(root.word());
        return root;
    };
    if root.count() <= 1 {
        return Root::empty(coll);
    }
    let target = writable_root(root, coll);
    path.make_writable(target, coll, 0);
    remove_entry(target, coll, &path, at);
    compact(target, coll, &mut path);
    target
}

/// `map::pop` on a borrowed root: the key borrowed, the root without
/// `key` and the value that was stored under it, both owned (D-2146). The
/// value is moved out of the entry once the path is this map's alone, so a
/// value only the map held arrives unique (D-525). An absent key gives the
/// root itself, with a reference of its own, and `None`.
pub(super) fn pop(root: Root, key: Word) -> (Root, Option<Word>) {
    let coll = Collection::Map;
    // Hashed first, as in `remove`.
    let hash = key_hash(key, root.seed());
    let Some(top) = root.node() else {
        return (root, None);
    };
    let mut path = Path::at(top, hash);
    path.walk(coll, key);
    let Spot::Found(at) = path.spot else {
        dup_word(root.word());
        return (root, None);
    };
    // Bitmap and collision nodes keep their slots at the same offsets.
    let slot = at.wrapping_add(1);
    if root.count() <= 1 {
        // The borrowed root keeps its entry; the value gets a reference of
        // its own.
        let value = Bitmap(path.last()).get(slot);
        dup_word(value);
        return (Root::empty(coll), Some(value));
    }
    let target = writable_root(root, coll);
    path.make_writable(target, coll, 0);
    let node = Bitmap(path.last());
    let value = node.get(slot);
    // The path is this code's alone now: the value moves out, and the
    // release of the entry skips the `HOLE` left in its place.
    node.put(slot, HOLE);
    remove_entry(target, coll, &path, at);
    compact(target, coll, &mut path);
    (target, Some(value))
}

/// Removes the entry at slot `at` of the last node of `path`, writable in
/// `target`, and releases its words; the trie is left uncompacted. It
/// allocates nothing, so `upsert`'s drop guard may call it while an
/// unwinding runs.
///
/// Inlined into its three callers: called from `remove` and `pop` both,
/// it stayed a call in `remove`, which cost `lru_cache` 0.4% of its
/// instructions.
#[expect(
    clippy::inline_always,
    reason = "measured: without it `remove` calls it once `pop` calls it too"
)]
#[inline(always)]
fn remove_entry(target: Root, coll: Collection, path: &Path, at: usize) {
    let stride = coll.stride();
    let last = path.last();
    if path.ends_in_collision() {
        let leaf = Collision(last);
        for i in 0..stride {
            drop_word(leaf.get(at.wrapping_add(i)));
        }
        let used = leaf.len().wrapping_mul(stride);
        leaf.shift(
            at.wrapping_add(stride),
            at,
            used.wrapping_sub(at).wrapping_sub(stride),
        );
        leaf.set_len(leaf.len().wrapping_sub(1));
    } else {
        let node = Bitmap(last);
        let (data, nodes) = node.maps();
        for i in 0..stride {
            drop_word(node.get(at.wrapping_add(i)));
        }
        let used = node.used(coll);
        node.shift(
            at.wrapping_add(stride),
            at,
            used.wrapping_sub(at).wrapping_sub(stride),
        );
        let bit = bit_at(path.hash, path.last_shift());
        node.set_maps(data & !bit, nodes);
    }
    target.set_count(target.count().wrapping_sub(1));
}

/// The bit index of the `n`th set bit of `map`.
fn index_of_slot(map: u32, n: usize) -> u32 {
    let mut rest = map;
    for _ in 0..n {
        rest &= rest.wrapping_sub(1);
    }
    rest.trailing_zeros()
}

/// After a removal at the end of `path` (all writable): while the last
/// node below the top holds exactly one entry and no children, moves that
/// entry up into its parent in place of the node (CHAMP's canonical form),
/// so the trie stays as small as if the entry had never been there.
fn compact(root: Root, coll: Collection, path: &mut Path) {
    let stride = coll.stride();
    while path.nodes.len() > 1 {
        let depth = path.nodes.len().wrapping_sub(1);
        let last = path.last();
        let collision = path.ends_in_collision();
        let lone = if collision {
            Collision(last).len() == 1
        } else {
            let node = Bitmap(last);
            node.data_len() == 1 && node.node_len() == 0
        };
        if !lone {
            return;
        }
        // Take the entry's words out of the node and free it.
        let get = |i: usize| {
            if collision {
                Collision(last).get(i)
            } else {
                Bitmap(last).get(i)
            }
        };
        let words = [get(0), if stride == 2 { get(1) } else { 0 }];
        if collision {
            Collision(last).free_shell();
        } else {
            Bitmap(last).free_shell();
        }
        path.nodes.pop();
        let Some(ni) = path.steps.pop() else {
            return;
        };
        // In the parent: the child slot becomes a data entry.
        let parent = Bitmap(path.last()).writable(coll, stride.saturating_sub(1));
        if parent.0 != path.last() {
            if let Some(slot) = path.nodes.last_mut() {
                *slot = parent.0;
            }
            path.relink(root, coll, depth.wrapping_sub(1), parent.0);
        }
        let (data, nodes) = parent.maps();
        let bit = 1_u32 << index_of_slot(nodes, ni);
        let used = parent.used(coll);
        let first_child = parent.data_len().wrapping_mul(stride);
        let ci = first_child.wrapping_add(ni);
        // Close up the child slot.
        parent.shift(
            ci.wrapping_add(1),
            ci,
            used.wrapping_sub(ci).wrapping_sub(1),
        );
        // Open room for the entry among the data.
        let at = index(data, bit).wrapping_mul(stride);
        let moved = used.wrapping_sub(1).wrapping_sub(at);
        parent.shift(at, at.wrapping_add(stride), moved);
        for (i, word) in words.into_iter().take(stride).enumerate() {
            parent.put(at.wrapping_add(i), word);
        }
        parent.set_maps(data | bit, nodes & !bit);
    }
}

// ---------------------------------------------------------------------
// New values

/// A map of the keys of the borrowed `root`, each with the next of
/// `values`, borrowed, in the order of [`Entries`]. Every node is copied and
/// keeps its shape, so no key is hashed.
pub(super) fn with_values(root: Root, mut values: impl Iterator<Item = Word>) -> Root {
    let Some(top) = root.node() else {
        return root;
    };
    let node = revalued(top.0, 0, &mut values);
    Root::alloc(Collection::Map, root.count(), root.seed(), Bitmap(node))
}

/// A copy of the borrowed node `node` at `shift`, and of those below it,
/// whose entries have the next of `values`. It calls itself at most
/// [`PATH_LEN`] levels deep, as the hash bounds a path.
fn revalued(node: Word, shift: u32, values: &mut impl Iterator<Item = Word>) -> Word {
    let stride = Collection::Map.stride();
    // The copy gives up a reference, which the borrowed node still needs.
    dup_word(node);
    if shift >= MAX_SHIFT {
        let copy = Collision(node).writable(Collection::Map, 0);
        let end = copy.len().wrapping_mul(stride);
        give_values(Bitmap(copy.0), end, values);
        return copy.0;
    }
    let copy = Bitmap(node).copy(Collection::Map, 0);
    // It owns all that it holds at each step: an unwinding out of memory
    // releases it whole.
    let held = DropOnUnwind::new([copy.0]);
    let end = copy.data_len().wrapping_mul(stride);
    give_values(copy, end, values);
    for at in end..copy.used(Collection::Map) {
        let child = copy.get(at);
        copy.put(at, revalued(child, shift.wrapping_add(BITS), values));
        drop_word(child);
    }
    held.disarm();
    copy.0
}

/// Puts the next of `values`, borrowed, in the value slot of each entry
/// below slot `end` of `node`, a unique node of a map, whose slots start
/// where a collision node's do. The old values stay alive: the map that
/// `node` was copied from holds them.
fn give_values(node: Bitmap, end: usize, values: &mut impl Iterator<Item = Word>) {
    for at in (1..end).step_by(Collection::Map.stride()) {
        let Some(value) = values.next() else {
            fatal(format_args!("a map has more entries than new values"));
        };
        dup_word(value);
        let old = node.get(at);
        node.put(at, value);
        drop_word(old);
    }
}

// ---------------------------------------------------------------------
// Iteration

/// The entries of a borrowed root in node order (a node's own entries,
/// then its children's, depth first), each borrowed, with an explicit
/// stack. Valid while the root is.
#[derive(Debug)]
pub(super) struct Entries {
    coll: Collection,
    stack: Vec<(Word, u32)>,
    node: Word,
    collision: bool,
    next: usize,
    end: usize,
}

impl Entries {
    pub(super) fn new(root: Root, coll: Collection) -> Self {
        Self {
            coll,
            stack: root.node().map(|top| (top.0, 0)).into_iter().collect(),
            node: 0,
            collision: false,
            next: 0,
            end: 0,
        }
    }
}

impl Iterator for Entries {
    type Item = (Word, Option<Word>);

    fn next(&mut self) -> Option<Self::Item> {
        let stride = self.coll.stride();
        while self.next >= self.end {
            let (node, shift) = self.stack.pop()?;
            self.node = node;
            self.next = 0;
            if shift >= MAX_SHIFT {
                self.collision = true;
                self.end = Collision(node).len().wrapping_mul(stride);
                continue;
            }
            self.collision = false;
            let here = Bitmap(node);
            self.end = here.data_len().wrapping_mul(stride);
            let children = here.node_len();
            let below = shift.wrapping_add(BITS);
            for ni in (0..children).rev() {
                self.stack.push((here.child(self.coll, ni), below));
            }
        }
        let get = |i: usize| {
            if self.collision {
                Collision(self.node).get(i)
            } else {
                Bitmap(self.node).get(i)
            }
        };
        let key = get(self.next);
        let value = (stride == 2).then(|| get(self.next.wrapping_add(1)));
        self.next = self.next.wrapping_add(stride);
        Some((key, value))
    }
}
