//! Tests of maps and sets: unit tests of every kernel, property tests
//! against `BTreeMap`/`BTreeSet` (testing.md §3, plan §6) with `Int`,
//! `String` and tuple keys and forced collisions, the multi-version state
//! machine, seeds (plan §4.3.5), order-independent equality and hashing,
//! `upsert` through a trampoline, deep freeing, and the costs of
//! `docs/stdlib/map.md`.
//!
//! Tests run with poisoning on (every `cfg(test)` build), and each one
//! checks that its thread's accounting domain returns to where it started.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "test arithmetic on small, known values"
)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;

use super::bindings;
use super::kernels::*;
use super::node::{BITS, Bitmap, Collection, Collision, MAX_SHIFT, Root, drop_word, dup_word};
use super::ops;
use super::{collection_of, for_each_entry, rebuild_with_seed, reseed_in_place, seed_of, size};
use crate::abi::{self, Word, layout as ids};
use crate::alloc::{self, Domain, live};
use crate::ctx::ExecCtx;
use crate::entry::{
    self, Callbacks, ConstEvalLimits, EntryConfig, EntryMode, EntryOutcome, run_entry,
};
use crate::generic;
use crate::object::{self, to_u64, write_field};
use crate::string::{new_string, to_rust_string};
use crate::values;

/// `normal`, or `miri` under Miri, which interprets every step: the size of
/// a test whose checks hold at any size, cut for the nightly Miri job
/// (D-721, D-884).
const fn sized(normal: i64, miri: i64) -> i64 {
    if cfg!(miri) { miri } else { normal }
}

/// A property's cases: `normal`, or 4 under Miri, as the Miri job's
/// `PROPTEST_CASES`, which an explicit count would override.
const fn miri_cases(normal: u32) -> u32 {
    if cfg!(miri) { 4 } else { normal }
}

/// The largest generated collection: `normal`, or `miri` under Miri, where
/// a model check after each step over hundreds of colliding keys takes
/// hours (D-721, D-884).
const fn miri_len(normal: usize, miri: usize) -> usize {
    if cfg!(miri) { miri } else { normal }
}

// ---------------------------------------------------------------------
// Keys, values and models

/// A model key: the three key shapes the tests use.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Int(i64),
    Str(String),
    Pair(i64, String),
}

/// The uniform word of a model key, owned. Large integers are boxed.
fn key_word(key: &Key) -> Word {
    match key {
        Key::Int(n) => values::int_word(*n),
        Key::Str(text) => new_string(text),
        Key::Pair(n, text) => values::tuple(&[values::int_word(*n), new_string(text)]),
    }
}

/// The model key of a borrowed word.
fn key_of(word: Word) -> Key {
    // SAFETY: test words are live keys.
    unsafe {
        match values::layout_of(word) {
            None | Some(ids::BOXED_INT) => Key::Int(values::word_to_i64(word)),
            Some(ids::STRING) => Key::Str(to_rust_string(word).unwrap()),
            Some(ids::TUPLE) => {
                let parts = values::read_tuple(word);
                Key::Pair(
                    values::word_to_i64(parts[0]),
                    to_rust_string(parts[1]).unwrap(),
                )
            }
            Some(other) => panic!("unexpected key layout {other}"),
        }
    }
}

/// The value word of model value `v`: a heap `String` for multiples of 3
/// (so ownership shows in the accounting), a tagged `Int` otherwise.
fn elem(v: i64) -> Word {
    if v % 3 == 0 {
        new_string(&v.to_string())
    } else {
        abi::tag_int(v).unwrap()
    }
}

/// A tagged `Int`, for values passed borrowed that need no release.
fn int(v: i64) -> Word {
    abi::tag_int(v).unwrap()
}

/// The model value of a value word.
fn value(word: Word) -> i64 {
    if abi::is_tagged_int(word) {
        return abi::untag_int(word);
    }
    // SAFETY: values are live strings.
    unsafe { to_rust_string(word) }.unwrap().parse().unwrap()
}

/// Key strategies: small or wide integers, strings and tuples.
fn key_strategy() -> impl Strategy<Value = Key> {
    prop_oneof![
        (-300..300_i64).prop_map(Key::Int),
        any::<i64>().prop_map(Key::Int),
        "[a-c]{0,3}".prop_map(Key::Str),
        ((-5..5_i64), "[xy]{0,2}").prop_map(|(n, s)| Key::Pair(n, s)),
    ]
}

/// The `i`th key of a family, for bulk tests.
fn nth_key(family: usize, i: i64) -> Key {
    match family {
        0 => Key::Int(i.wrapping_mul(0x9E37_79B9_7F4A_7C15_u64 as i64)),
        1 => Key::Str(format!("key-{i}")),
        _ => Key::Pair(i % 97, format!("p{}", i / 97)),
    }
}

/// Runs `f` and checks that the domain's live count returns to its start.
fn balanced(f: impl FnOnce()) {
    let before = live();
    f();
    assert_eq!(live(), before, "objects leaked or freed twice");
}

/// Runs `f` with key hashes masked by `mask` (to force collisions).
fn with_mask<R>(mask: u64, f: impl FnOnce() -> R) -> R {
    let saved = crate::tls::set_hash_mask(mask);
    let result = f();
    crate::tls::set_hash_mask(saved);
    result
}

fn root(word: Word, coll: Collection) -> Root {
    // SAFETY: tests pass live maps and sets only.
    unsafe { Root::from_word(word, coll) }
}

/// What an `@external` wrapper does: owns the argument it passes, calls
/// the kernel with it borrowed, and drops it after the call.
fn as_wrapper(m: Word, call: impl FnOnce(Word) -> Word) -> Word {
    let result = call(m);
    drop_word(m);
    result
}

/// A map from model entries, built under `seed`, owned.
fn map_of(seed: u64, model: &BTreeMap<Key, i64>) -> Word {
    ops::build(
        Collection::Map,
        seed,
        model.iter().map(|(k, v)| (key_word(k), Some(elem(*v)))),
    )
    .word()
}

/// A set from model keys, built under `seed`, owned.
fn set_of(seed: u64, model: &BTreeSet<Key>) -> Word {
    ops::build(
        Collection::Set,
        seed,
        model.iter().map(|k| (key_word(k), None)),
    )
    .word()
}

// ---------------------------------------------------------------------
// Checking a trie against its model

/// The structural invariants of a root: counts, the CHAMP layout (each
/// entry in the slot its hash bits give, maps disjoint, nodes below the
/// top holding more than one entry), collision nodes only at the bottom
/// with two or more entries of one hash, and the stored seed's hashes.
fn check_trie(word: Word, coll: Collection) {
    let seed = root(word, coll).seed();
    check_trie_hashed(word, coll, &|key| super::compare::key_hash(key, seed));
}

/// [`check_trie`] for a trie whose keys hash with `hash_of`: a context's
/// bindings, whose keys carry their own hashes, with no seed.
fn check_trie_hashed(word: Word, coll: Collection, hash_of: &dyn Fn(Word) -> u64) {
    let root = root(word, coll);
    let Some(top) = root.node() else {
        assert_eq!(root.count(), 0);
        assert_eq!(
            word,
            Root::empty(coll).word(),
            "the empty collection is static"
        );
        return;
    };
    assert!(root.count() > 0, "a heap root is never empty");
    let stride = coll.stride();
    let mut total = 0;
    // (node, shift, the hash bits above this node, whether it is the top)
    let mut stack = vec![(top.0, 0_u32, 0_u64, true)];
    while let Some((node, shift, prefix, is_top)) = stack.pop() {
        if shift >= MAX_SHIFT {
            let leaf = Collision(node);
            assert!(
                leaf.len() >= 2,
                "a collision node holds two entries or more"
            );
            assert!(leaf.len() * stride <= leaf.cap());
            assert_eq!(leaf.hash(), prefix, "collision hash");
            for e in 0..leaf.len() {
                let key = leaf.get(e * stride);
                assert_eq!(hash_of(key), leaf.hash());
            }
            total += leaf.len();
            continue;
        }
        let here = Bitmap(node);
        let (data, nodes) = here.maps();
        assert_eq!(data & nodes, 0, "data and node maps overlap");
        assert!(here.used(coll) <= here.cap());
        if !is_top {
            assert!(
                here.node_len() > 0 || here.data_len() > 1,
                "a node below the top holds more than one entry"
            );
        }
        let mask = if shift == 0 { 0 } else { (1_u64 << shift) - 1 };
        let mut di = 0;
        let mut ni = 0;
        for bit_index in 0..32_u32 {
            let bit = 1_u32 << bit_index;
            let bits = prefix | (u64::from(bit_index).checked_shl(shift).unwrap_or(0));
            if data & bit != 0 {
                let key = here.get(di * stride);
                let hash = hash_of(key);
                assert_eq!(hash & mask, prefix & mask, "entry under the wrong prefix");
                assert_eq!(
                    (hash >> shift) & 31,
                    u64::from(bit_index),
                    "entry in the wrong bit"
                );
                di += 1;
                total += 1;
            }
            if nodes & bit != 0 {
                let child = here.child(coll, ni);
                stack.push((child, shift + BITS, bits, false));
                ni += 1;
            }
        }
    }
    assert_eq!(total, root.count(), "the root's count");
}

/// Checks a borrowed map against its model through the kernels.
fn check_map(m: Word, model: &BTreeMap<Key, i64>) {
    check_trie(m, Collection::Map);
    // SAFETY (every kernel call): live borrowed arguments.
    // SAFETY: as above.
    unsafe {
        assert_eq!(cheby_map_size(m), model.len() as i64);
        assert_eq!(cheby_map_is_empty(m), model.is_empty());
        for (k, v) in model {
            let key = key_word(k);
            let got = cheby_map_get(m, key);
            let inner = values::read_option(got).expect("a present key");
            assert_eq!(value(inner), *v, "get({k:?})");
            drop_word(got);
            assert!(cheby_map_has_key(m, key));
            drop_word(key);
        }
        let mut seen = Vec::new();
        for_each_entry(m, &mut |k, v| seen.push((key_of(k), value(v.unwrap()))));
        let mut sorted = seen.clone();
        sorted.sort();
        let expected: Vec<(Key, i64)> = model.iter().map(|(k, v)| (k.clone(), *v)).collect();
        assert_eq!(sorted, expected, "entries");
        // keys, values and to_list follow for_each_entry's order.
        let keys = cheby_map_keys(m);
        let vals = cheby_map_values(m);
        let pairs = cheby_map_to_list(m);
        let keys_seen: Vec<Key> = crate::list::iter(keys).map(key_of).collect();
        let vals_seen: Vec<i64> = crate::list::iter(vals).map(value).collect();
        let pairs_seen: Vec<(Key, i64)> = crate::list::iter(pairs)
            .map(|pair| {
                let parts = values::read_tuple(pair);
                (key_of(parts[0]), value(parts[1]))
            })
            .collect();
        assert_eq!(
            keys_seen,
            seen.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>()
        );
        assert_eq!(vals_seen, seen.iter().map(|(_, v)| *v).collect::<Vec<_>>());
        assert_eq!(pairs_seen, seen);
        for list in [keys, vals, pairs] {
            drop_word(list);
        }
    }
}

/// Checks that a borrowed map built again around new values has them under
/// its own keys, and that the map stays as it was (D-2901).
fn check_new_values(m: Word, model: &BTreeMap<Key, i64>) {
    let doubled: BTreeMap<Key, i64> = model.iter().map(|(k, v)| (k.clone(), v * 2 + 1)).collect();
    let mut news = Vec::new();
    // SAFETY: a live borrowed map.
    unsafe {
        for_each_entry(m, &mut |k, _| {
            news.push(values::int_word(doubled[&key_of(k)]));
        });
    }
    let list = crate::list::from_iter(news);
    // SAFETY: live borrowed arguments; the kernel takes no context here.
    let again = unsafe { cheby_rt_map_with_values(std::ptr::null_mut(), m, list) };
    drop_word(list);
    check_map(again, &doubled);
    // SAFETY: live borrowed maps.
    assert_eq!(unsafe { seed_of(again) }, unsafe { seed_of(m) });
    drop_word(again);
    check_map(m, model);
}

/// Checks a borrowed set against its model through the kernels.
fn check_set(s: Word, model: &BTreeSet<Key>) {
    check_trie(s, Collection::Set);
    // SAFETY (every kernel call): live borrowed arguments.
    // SAFETY: as above.
    unsafe {
        assert_eq!(cheby_set_size(s), model.len() as i64);
        assert_eq!(cheby_set_is_empty(s), model.is_empty());
        for k in model {
            let key = key_word(k);
            assert!(cheby_set_contains(s, key), "contains({k:?})");
            drop_word(key);
        }
        let items = cheby_set_to_list(s);
        let mut seen: Vec<Key> = crate::list::iter(items).map(key_of).collect();
        drop_word(items);
        let mut walked = Vec::new();
        for_each_entry(s, &mut |k, v| {
            assert!(v.is_none());
            walked.push(key_of(k));
        });
        assert_eq!(seen, walked);
        seen.sort();
        assert_eq!(seen, model.iter().cloned().collect::<Vec<_>>());
    }
}

/// Checks that `key` is absent from a borrowed map.
fn check_absent(m: Word, key: &Key) {
    let word = key_word(key);
    // SAFETY: live borrowed arguments.
    unsafe {
        let got = cheby_map_get(m, word);
        assert_eq!(values::read_option(got), None, "{key:?} should be absent");
        assert!(!cheby_map_has_key(m, word));
    }
    drop_word(word);
}

// ---------------------------------------------------------------------
// Unit tests

#[test]
fn empty_collections_are_static_and_seedless() {
    balanced(|| {
        let m = cheby_map_new();
        let s = cheby_set_new();
        check_map(m, &BTreeMap::new());
        check_set(s, &BTreeSet::new());
        // SAFETY: live words.
        unsafe {
            assert_eq!(seed_of(m), None);
            assert_eq!(seed_of(s), None);
            assert_eq!(collection_of(m), Some(Collection::Map));
            assert_eq!(collection_of(s), Some(Collection::Set));
            assert_eq!(collection_of(abi::tag_int(3).unwrap()), None);
            assert_eq!(size(m), 0);
            // Lists of nothing are the static empty list.
            let empty = crate::list::from_iter([]);
            assert_eq!(cheby_map_from_list(empty), m);
            assert_eq!(cheby_set_from_list(empty), s);
            assert_eq!(cheby_map_keys(m), empty);
        }
        drop_word(m);
        drop_word(s);
    });
}

#[test]
fn every_map_kernel_on_small_maps() {
    balanced(|| {
        let ada = key_word(&Key::Str("ada".into()));
        let alan = key_word(&Key::Str("alan".into()));
        let grace = key_word(&Key::Str("grace".into()));
        // SAFETY (every kernel call): live borrowed arguments.
        // SAFETY: as above.
        unsafe {
            let pairs = crate::list::from_iter([
                values::tuple(&[new_string("pear"), elem(1)]),
                values::tuple(&[new_string("apple"), elem(2)]),
                values::tuple(&[new_string("pear"), elem(3)]),
            ]);
            let fruit = cheby_map_from_list(pairs);
            drop_word(pairs);
            let model: BTreeMap<Key, i64> =
                [(Key::Str("apple".into()), 2), (Key::Str("pear".into()), 3)].into();
            check_map(fruit, &model);
            drop_word(fruit);

            let m = cheby_map_new();
            let m = as_wrapper(m, |m| cheby_map_insert(m, ada, int(36)));
            let m = as_wrapper(m, |m| cheby_map_insert(m, alan, int(41)));
            let mut model: BTreeMap<Key, i64> =
                [(Key::Str("ada".into()), 36), (Key::Str("alan".into()), 41)].into();
            check_map(m, &model);
            check_absent(m, &Key::Str("grace".into()));
            // Replacing keeps the size.
            let m = as_wrapper(m, |m| cheby_map_insert(m, ada, int(37)));
            model.insert(Key::Str("ada".into()), 37);
            check_map(m, &model);
            // Removing an absent key returns the map itself.
            dup_word(m);
            let same = as_wrapper(m, |m| cheby_map_remove(m, grace));
            assert_eq!(same, m);
            drop_word(same);
            let m = as_wrapper(m, |m| cheby_map_remove(m, ada));
            model.remove(&Key::Str("ada".into()));
            check_map(m, &model);
            let m = as_wrapper(m, |m| cheby_map_remove(m, alan));
            assert_eq!(
                m,
                cheby_map_new(),
                "removing the last key gives the empty map"
            );
            check_map(m, &BTreeMap::new());
        }
        for word in [ada, alan, grace] {
            drop_word(word);
        }
    });
}

/// `map::pop` moves the value out of a unique map, so a value only the
/// map held arrives unique (D-525, D-2146), and a shared map keeps its
/// entry and its value.
#[test]
fn pop_moves_the_value_out_of_a_unique_map() {
    balanced(|| {
        let key = new_string("k");
        let other = new_string("other");
        // SAFETY: every kernel call gets live, borrowed arguments.
        unsafe {
            for shared in [false, true] {
                let m = cheby_map_new();
                let m = as_wrapper(m, |m| cheby_map_insert(m, other, int(1)));
                let v = new_string("value");
                let m = as_wrapper(m, |m| cheby_map_insert(m, key, v));
                drop_word(v);
                if shared {
                    dup_word(m);
                }
                let pair = as_wrapper(m, |m| cheby_map_pop(m, key));
                let parts = values::read_tuple(pair);
                let found = values::read_option(parts[0]).unwrap();
                assert_eq!(to_rust_string(found).unwrap(), "value");
                assert_eq!(crate::rc::is_unique(found), !shared);
                if shared {
                    let mut model = BTreeMap::new();
                    model.insert(Key::Str("other".into()), 1);
                    check_map(parts[1], &model);
                    check_absent(parts[1], &Key::Str("k".into()));
                    // The old version keeps both entries.
                    assert_eq!(size(m), 2);
                    drop_word(m);
                }
                drop_word(pair);
            }
        }
        drop_word(key);
        drop_word(other);
    });
}

#[test]
fn every_set_kernel_on_small_sets() {
    balanced(|| {
        // SAFETY (every kernel call): live borrowed arguments.
        // SAFETY: as above.
        unsafe {
            let items = crate::list::from_iter([3, 1, 3, 2].map(|n| abi::tag_int(n).unwrap()));
            let digits = cheby_set_from_list(items);
            drop_word(items);
            let model: BTreeSet<Key> = [1, 2, 3].map(Key::Int).into();
            check_set(digits, &model);
            let one = abi::tag_int(1).unwrap();
            let five = abi::tag_int(5).unwrap();
            assert!(!cheby_set_contains(digits, five));
            // Inserting a present element and removing an absent one return
            // the set itself.
            dup_word(digits);
            let same = as_wrapper(digits, |s| cheby_set_insert(s, one));
            assert_eq!(same, digits);
            drop_word(same);
            dup_word(digits);
            let same = as_wrapper(digits, |s| cheby_set_remove(s, five));
            assert_eq!(same, digits);
            drop_word(same);
            let grown = as_wrapper(digits, |s| cheby_set_insert(s, five));
            let mut model = model;
            model.insert(Key::Int(5));
            check_set(grown, &model);
            let mut s = grown;
            for n in [1, 2, 3, 5] {
                s = as_wrapper(s, |s| cheby_set_remove(s, abi::tag_int(n).unwrap()));
            }
            assert_eq!(s, cheby_set_new());
        }
    });
}

#[test]
fn present_keys_keep_the_stored_key() {
    balanced(|| {
        // -0.0 == 0.0 (§3.3.2): the first key stays, the last value wins.
        let zero = values::f64_word(0.0);
        let negative = values::f64_word(-0.0);
        // SAFETY: live borrowed arguments.
        unsafe {
            let m = cheby_map_insert(cheby_map_new(), zero, int(1));
            let m = as_wrapper(m, |m| cheby_map_insert(m, negative, int(2)));
            let keys = cheby_map_keys(m);
            let stored = crate::list::iter(keys).next().unwrap();
            assert_eq!(values::word_to_f64(stored).to_bits(), 0.0_f64.to_bits());
            drop_word(keys);
            assert_eq!(cheby_map_size(m), 1);
            let got = cheby_map_get(m, negative);
            assert_eq!(values::read_option(got).map(value), Some(2));
            drop_word(got);
            drop_word(m);
        }
        drop_word(zero);
        drop_word(negative);
    });
}

#[test]
fn sys_get_returns_the_stored_element() {
    balanced(|| {
        // -0.0 == 0.0 (§3.3.2): the lookup finds the element the set
        // stored, not the one it was given (D-588).
        let zero = values::f64_word(0.0);
        let negative = values::f64_word(-0.0);
        // SAFETY: live borrowed arguments.
        unsafe {
            let s = cheby_set_insert(cheby_set_new(), negative);
            let got = cheby_set_sys_get(s, zero);
            let stored = values::read_option(got).expect("a present element");
            assert_eq!(values::word_to_f64(stored).to_bits(), (-0.0_f64).to_bits());
            drop_word(got);
            let one = values::f64_word(1.0);
            let missing = cheby_set_sys_get(s, one);
            assert_eq!(values::read_option(missing), None);
            drop_word(missing);
            drop_word(one);
            let empty = cheby_set_sys_get(cheby_set_new(), zero);
            assert_eq!(values::read_option(empty), None);
            drop_word(empty);
            drop_word(s);
        }
        drop_word(zero);
        drop_word(negative);
    });
}

#[test]
fn kernels_update_in_place_at_count_one_and_copy_when_shared() {
    balanced(|| {
        let model: BTreeMap<Key, i64> = (0..200).map(|i| (Key::Int(i), i)).collect();
        let m = map_of(7, &model);
        let k = abi::tag_int(5).unwrap();
        let fresh = abi::tag_int(1_000).unwrap();
        // SAFETY (every kernel call): live borrowed arguments.
        // SAFETY: as above.
        unsafe {
            // Unique: the same root comes back, and nothing new is
            // allocated for a replacement.
            let before = live();
            let m2 = as_wrapper(m, |m| cheby_map_insert(m, k, int(50)));
            assert_eq!(m2, m, "in place");
            assert_eq!(live(), before, "a replacement in place allocates nothing");
            let m3 = as_wrapper(m2, |m| cheby_map_insert(m, fresh, int(1)));
            assert_eq!(m3, m);
            let m4 = as_wrapper(m3, |m| cheby_map_remove(m, fresh));
            assert_eq!(m4, m);
            let mut expected = model;
            expected.insert(Key::Int(5), 50);
            check_map(m4, &expected);
            // Shared: a new root, and the old version is untouched.
            dup_word(m4);
            let other = as_wrapper(m4, |m| cheby_map_insert(m, fresh, int(2)));
            assert_ne!(other, m4);
            check_map(m4, &expected);
            let mut other_model = expected.clone();
            other_model.insert(Key::Int(1_000), 2);
            check_map(other, &other_model);
            dup_word(m4);
            let removed = as_wrapper(m4, |m| cheby_map_remove(m, k));
            check_map(m4, &expected);
            expected.remove(&Key::Int(5));
            check_map(removed, &expected);
            for word in [m4, other, removed] {
                drop_word(word);
            }
        }
    });
}

#[test]
fn a_unique_root_over_shared_nodes_copies_only_the_path() {
    balanced(|| {
        let model: BTreeMap<Key, i64> = (0..sized(5_000, 100)).map(|i| (Key::Int(i), i)).collect();
        let a = map_of(11, &model);
        // `b` is a second root sharing `a`'s top node.
        let b = {
            let ra = root(a, Collection::Map);
            let top = ra.node().unwrap();
            dup_word(top.0);
            Root::alloc(Collection::Map, ra.count(), ra.seed(), top).word()
        };
        let before = live();
        // SAFETY: live borrowed arguments.
        let b2 = unsafe { as_wrapper(b, |m| cheby_map_insert(m, int(3), int(9))) };
        assert_eq!(b2, b, "the unique root is reused");
        let copied = live() - before;
        assert!(copied <= 14, "copied {copied} nodes for one path");
        check_map(a, &model);
        let mut changed = model;
        changed.insert(Key::Int(3), 9);
        check_map(b2, &changed);
        drop_word(a);
        drop_word(b2);
    });
}

// ---------------------------------------------------------------------
// Bulk tests: 100,000 entries per key shape

fn bulk(family: usize, n: i64, mask: u64) {
    with_mask(mask, || {
        balanced(|| {
            let mut model = BTreeMap::new();
            // Built in place, through the unique-root kernel path.
            let mut m = cheby_map_new();
            for i in 0..n {
                let k = nth_key(family, i);
                let key = key_word(&k);
                let v = elem(i);
                // SAFETY: live borrowed arguments.
                m = as_wrapper(m, |m| unsafe { cheby_map_insert(m, key, v) });
                drop_word(key);
                drop_word(v);
                model.insert(k, i);
            }
            check_map(m, &model);
            // from_list over to_list gives an equal map.
            // SAFETY: live borrowed arguments.
            unsafe {
                let pairs = cheby_map_to_list(m);
                let again = cheby_map_from_list(pairs);
                drop_word(pairs);
                assert_eq!(generic::equal(m, again), Ok(true));
                drop_word(again);
            }
            check_new_values(m, &model);
            // Remove every other key, in place.
            for i in (0..n).step_by(2) {
                let k = nth_key(family, i);
                let key = key_word(&k);
                // SAFETY: live borrowed arguments.
                m = as_wrapper(m, |m| unsafe { cheby_map_remove(m, key) });
                drop_word(key);
                model.remove(&k);
            }
            check_map(m, &model);
            check_absent(m, &nth_key(family, 0));
            // A set of the same keys, through the kernel, from `map::keys`.
            let keys: BTreeSet<Key> = model.keys().cloned().collect();
            // SAFETY: live borrowed arguments.
            let s = unsafe {
                let listed = cheby_map_keys(m);
                as_wrapper(listed, |listed| cheby_set_from_list(listed))
            };
            check_set(s, &keys);
            drop_word(s);
            drop_word(m);
        });
    });
}

#[test]
fn a_hundred_thousand_int_keys() {
    bulk(0, sized(100_000, 40), u64::MAX);
}

#[test]
fn a_hundred_thousand_string_keys() {
    bulk(1, sized(100_000, 40), u64::MAX);
}

#[test]
fn a_hundred_thousand_tuple_keys() {
    bulk(2, sized(100_000, 40), u64::MAX);
}

#[test]
fn colliding_hashes_share_collision_nodes() {
    // Sixteen distinct hashes for 3,000 keys: every key lives in a
    // collision node of ~190 entries under a chain of single-child nodes.
    // Under Miri, enough keys to fill collision nodes past the trie's
    // fan-out (D-721, D-884).
    bulk(0, sized(3_000, 100), 0xF);
    bulk(1, sized(2_000, 100), 0xF << 60);
    // Every key has the same hash.
    bulk(2, sized(300, 40), 0);
}

// ---------------------------------------------------------------------
// Property tests against BTreeMap and BTreeSet

#[derive(Debug, Clone)]
enum Op {
    Insert(Key, i64),
    Remove(Key),
    Upsert(Key, i64),
    /// Insert through a shared reference: the old version must survive.
    SharedInsert(Key, i64),
    SharedRemove(Key),
    /// `map::pop`; a set removes the key.
    Pop(Key),
    /// `map::pop` through a shared reference.
    SharedPop(Key),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (key_strategy(), -1_000..1_000_i64).prop_map(|(k, v)| Op::Insert(k, v)),
        3 => key_strategy().prop_map(Op::Remove),
        2 => (key_strategy(), -1_000..1_000_i64).prop_map(|(k, v)| Op::Upsert(k, v)),
        1 => (key_strategy(), -1_000..1_000_i64).prop_map(|(k, v)| Op::SharedInsert(k, v)),
        1 => key_strategy().prop_map(Op::SharedRemove),
        2 => key_strategy().prop_map(Op::Pop),
        1 => key_strategy().prop_map(Op::SharedPop),
    ]
}

/// The update `upsert` applies in the tests: adds `v` to the old value,
/// or stores `v`. Takes and returns owned words.
fn bump(previous: Option<Word>, v: i64) -> Word {
    match previous {
        Some(old) => {
            let total = value(old) + v;
            drop_word(old);
            elem(total)
        }
        None => elem(v),
    }
}

/// Applies one operation to an owned map and its model; returns the new
/// map, owned.
fn apply_map(m: Word, model: &mut BTreeMap<Key, i64>, op: &Op) -> Word {
    let (k, shared) = match op {
        Op::Insert(k, _) | Op::Remove(k) | Op::Upsert(k, _) | Op::Pop(k) => (k, false),
        Op::SharedInsert(k, _) | Op::SharedRemove(k) | Op::SharedPop(k) => (k, true),
    };
    let key = key_word(k);
    let before = model.clone();
    if shared {
        dup_word(m);
    }
    let result = match *op {
        Op::Insert(_, v) | Op::SharedInsert(_, v) => {
            model.insert(k.clone(), v);
            let v = elem(v);
            // SAFETY: live borrowed arguments.
            let result = as_wrapper(m, |m| unsafe { cheby_map_insert(m, key, v) });
            drop_word(v);
            result
        }
        Op::Remove(_) | Op::SharedRemove(_) => {
            model.remove(k);
            // SAFETY: live borrowed arguments.
            as_wrapper(m, |m| unsafe { cheby_map_remove(m, key) })
        }
        Op::Pop(_) | Op::SharedPop(_) => {
            let expected = model.remove(k);
            // SAFETY: live borrowed arguments.
            let pair = as_wrapper(m, |m| unsafe { cheby_map_pop(m, key) });
            // SAFETY: `map::pop` returns a live pair of an `Option` and a map.
            let (found, rest) = unsafe {
                let parts = values::read_tuple(pair);
                let [found, rest] = *parts.as_slice() else {
                    panic!("map::pop: not a pair");
                };
                (values::read_option(found), rest)
            };
            assert_eq!(
                found.map(value),
                expected,
                "map::pop returns the stored value"
            );
            dup_word(rest);
            drop_word(pair);
            rest
        }
        Op::Upsert(_, v) => {
            let next = model.get(k).map_or(v, |old| old + v);
            model.insert(k.clone(), next);
            let calls = Cell::new(0);
            let result = as_wrapper(m, |m| {
                ops::upsert(root(m, Collection::Map), key, |previous| {
                    calls.set(calls.get() + 1);
                    bump(previous, v)
                })
                .word()
            });
            assert_eq!(calls.get(), 1, "upsert calls its update once");
            result
        }
    };
    if shared {
        check_map(m, &before);
        drop_word(m);
    }
    drop_word(key);
    result
}

fn apply_set(s: Word, model: &mut BTreeSet<Key>, op: &Op) -> Word {
    let shared = matches!(
        op,
        Op::SharedInsert(..) | Op::SharedRemove(_) | Op::SharedPop(_)
    );
    let before = model.clone();
    if shared {
        dup_word(s);
    }
    let result = match op {
        Op::Insert(k, _) | Op::Upsert(k, _) | Op::SharedInsert(k, _) => {
            model.insert(k.clone());
            let key = key_word(k);
            // SAFETY: live borrowed arguments.
            let result = as_wrapper(s, |s| unsafe { cheby_set_insert(s, key) });
            drop_word(key);
            result
        }
        Op::Remove(k) | Op::SharedRemove(k) | Op::Pop(k) | Op::SharedPop(k) => {
            model.remove(k);
            let key = key_word(k);
            // SAFETY: live borrowed arguments.
            let result = as_wrapper(s, |s| unsafe { cheby_set_remove(s, key) });
            drop_word(key);
            result
        }
    };
    if shared {
        check_set(s, &before);
        drop_word(s);
    }
    result
}

proptest! {
    #![proptest_config(ProptestConfig { cases: miri_cases(64), ..ProptestConfig::default() })]

    /// Random operations on a map and a set, each checked against its model
    /// after every step, with real hashes or forced collisions.
    #[test]
    fn operations_match_btree_models(
        start in prop::collection::btree_map(key_strategy(), -50..50_i64, 0..miri_len(400, 40)),
        ops in prop::collection::vec(op(), 1..miri_len(80, 16)),
        mask in prop_oneof![Just(u64::MAX), Just(0x7_u64), Just(0x3_u64 << 61), Just(0)],
    ) {
        with_mask(mask, || balanced(|| {
            let mut model = start.clone();
            let mut set_model: BTreeSet<Key> = start.keys().cloned().collect();
            let mut m = map_of(3, &model);
            let mut s = set_of(4, &set_model);
            check_map(m, &model);
            check_set(s, &set_model);
            for op in &ops {
                m = apply_map(m, &mut model, op);
                check_map(m, &model);
                s = apply_set(s, &mut set_model, op);
                check_set(s, &set_model);
            }
            drop_word(m);
            drop_word(s);
        }));
    }
}

// ---------------------------------------------------------------------
// The multi-version state machine (plan §6)

#[derive(Debug, Clone)]
enum Step {
    Share(usize),
    Drop(usize),
    Insert(usize, Key, i64),
    Remove(usize, Key),
    Upsert(usize, Key, i64),
    Pop(usize, Key),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        2 => any::<usize>().prop_map(Step::Share),
        2 => any::<usize>().prop_map(Step::Drop),
        5 => (any::<usize>(), key_strategy(), -1_000..1_000_i64)
            .prop_map(|(i, k, v)| Step::Insert(i, k, v)),
        3 => (any::<usize>(), key_strategy()).prop_map(|(i, k)| Step::Remove(i, k)),
        3 => (any::<usize>(), key_strategy(), -1_000..1_000_i64)
            .prop_map(|(i, k, v)| Step::Upsert(i, k, v)),
        2 => (any::<usize>(), key_strategy()).prop_map(|(i, k)| Step::Pop(i, k)),
    ]
}

/// The most versions kept live at once.
const VERSIONS: usize = 6;

proptest! {
    #![proptest_config(ProptestConfig { cases: miri_cases(96), ..ProptestConfig::default() })]

    /// N live versions under random sharing, dropping, insertion, removal
    /// and upsert, each checked against its own model after every step; the
    /// test's own accounting domain is back to zero at the end.
    #[test]
    fn versions_stay_independent(
        start in prop::collection::btree_map(key_strategy(), -50..50_i64, 0..miri_len(300, 30)),
        steps in prop::collection::vec(step(), 1..miri_len(60, 12)),
        mask in prop_oneof![Just(u64::MAX), Just(0x3_u64)],
    ) {
        let domain = Domain::new();
        alloc::with_domain(std::sync::Arc::clone(&domain), || with_mask(mask, || {
            let mut versions: Vec<(Word, BTreeMap<Key, i64>)> =
                vec![(map_of(9, &start), start.clone())];
            for step in &steps {
                let n = versions.len();
                match step {
                    Step::Share(i) if n < VERSIONS => {
                        let (m, model) = versions[i % n].clone();
                        dup_word(m);
                        versions.push((m, model));
                    }
                    Step::Drop(i) if n > 1 => {
                        let (m, _) = versions.swap_remove(i % n);
                        drop_word(m);
                    }
                    Step::Insert(i, k, v) => {
                        let (m, model) = &mut versions[i % n];
                        *m = apply_map(*m, model, &Op::Insert(k.clone(), *v));
                    }
                    Step::Remove(i, k) => {
                        let (m, model) = &mut versions[i % n];
                        *m = apply_map(*m, model, &Op::Remove(k.clone()));
                    }
                    Step::Upsert(i, k, v) => {
                        let (m, model) = &mut versions[i % n];
                        *m = apply_map(*m, model, &Op::Upsert(k.clone(), *v));
                    }
                    Step::Pop(i, k) => {
                        let (m, model) = &mut versions[i % n];
                        *m = apply_map(*m, model, &Op::Pop(k.clone()));
                    }
                    _ => {}
                }
                for (m, model) in &versions {
                    check_map(*m, model);
                }
            }
            for (m, _) in versions {
                drop_word(m);
            }
        }));
        prop_assert_eq!(domain.live_objects(), 0);
    }
}

// ---------------------------------------------------------------------
// Deep data

#[test]
fn freeing_a_million_nested_maps_uses_no_stack() {
    let length = if cfg!(miri) { 1_000 } else { 1_000_000 };
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let domain = Domain::new();
            alloc::with_domain(std::sync::Arc::clone(&domain), || {
                // Each map's only value is the previous map.
                let mut inner = cheby_map_new();
                for _ in 0..length {
                    inner = ops::build(
                        Collection::Map,
                        1,
                        [(abi::tag_int(0).unwrap(), Some(inner))],
                    )
                    .word();
                }
                assert_eq!(domain.live_objects(), 2 * length);
                drop_word(inner);
            });
            assert_eq!(domain.live_objects(), 0);
        })
        .unwrap();
    handle.join().unwrap();
}

#[test]
fn walking_a_large_map_uses_no_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            balanced(|| {
                let n = sized(200_000, 300);
                let m = ops::build(
                    Collection::Map,
                    2,
                    (0..n).map(|i| (abi::tag_int(i).unwrap(), Some(abi::tag_int(i).unwrap()))),
                );
                let mut total = 0_i64;
                // SAFETY: a live map.
                unsafe { for_each_entry(m.word(), &mut |k, _| total += abi::untag_int(k)) };
                assert_eq!(total, (0..n).sum::<i64>());
                drop_word(m.word());
            });
        })
        .unwrap();
    handle.join().unwrap();
}

/// A chain of `length` maps, each the only value of the next, under
/// `seed`, with the innermost value `last`; owned.
fn nested(length: usize, seed: u64, last: i64) -> Word {
    let mut inner = int(last);
    for _ in 0..length {
        inner = ops::build(Collection::Map, seed, [(int(0), Some(inner))]).word();
    }
    inner
}

#[test]
fn hashing_deeply_nested_collections_uses_no_stack() {
    // A map's entries are hashed as an unordered group on the caller's
    // stack, and a key's equality puts the key pair on the caller's
    // worklist, so neither values nor keys that hold collections nest Rust
    // frames (D-586).
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            balanced(|| {
                let length = if cfg!(miri) { 100 } else { 100_000 };
                let first = nested(length, 1, 5);
                let same = nested(length, 2, 5);
                let other = nested(length, 3, 6);
                // SAFETY: live maps.
                unsafe {
                    let hash = generic::hash_with_seed(first, 9);
                    assert!(hash.is_ok());
                    assert_eq!(hash, generic::hash_with_seed(same, 9));
                    assert_ne!(hash, generic::hash_with_seed(other, 9));
                }
                // Sets nested through their elements: each level hashes
                // the one below when it is built, so the depth is smaller.
                let depth = if cfg!(miri) { 20 } else { 3_000 };
                let sets = |seed: u64, last: i64| {
                    let mut inner = int(last);
                    for _ in 0..depth {
                        inner = ops::build(Collection::Set, seed, [(inner, None)]).word();
                    }
                    inner
                };
                let (bag, bag_again, bag_other) = (sets(4, 1), sets(5, 1), sets(6, 2));
                // SAFETY: live sets.
                unsafe {
                    assert_eq!(generic::equal(bag, bag_again), Ok(true));
                    assert_eq!(generic::equal(bag, bag_other), Ok(false));
                    assert_eq!(
                        generic::hash_with_seed(bag, 9),
                        generic::hash_with_seed(bag_again, 9)
                    );
                }
                for word in [first, same, other, bag, bag_again, bag_other] {
                    drop_word(word);
                }
            });
        })
        .unwrap();
    handle.join().unwrap();
}

#[test]
fn equality_of_deeply_nested_maps_uses_no_stack() {
    // Values are compared on the generic worklist (`Cx::push`).
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            balanced(|| {
                let length = if cfg!(miri) { 100 } else { 100_000 };
                let a = nested(length, 1, 5);
                let b = nested(length, 2, 5);
                let c = nested(length, 3, 6);
                // SAFETY: live maps.
                unsafe {
                    assert_eq!(generic::equal(a, b), Ok(true));
                    assert_eq!(generic::equal(a, c), Ok(false));
                }
                for word in [a, b, c] {
                    drop_word(word);
                }
            });
        })
        .unwrap();
    handle.join().unwrap();
}

// ---------------------------------------------------------------------
// Seeds (plan §4.3.5, D-538)

#[test]
fn a_map_built_under_one_seed_is_read_extended_and_compared_under_another() {
    balanced(|| {
        let model: BTreeMap<Key, i64> = (0..sized(2_000, 60))
            .map(|i| (nth_key(i as usize % 3, i), i))
            .collect();
        let a = map_of(0xA, &model);
        // SAFETY: live words.
        unsafe {
            assert_eq!(seed_of(a), Some(0xA));
            // Operations on a non-empty map keep its seed, whatever the
            // current one (the process seed here).
            assert_ne!(entry::current_seed(), 0xA);
            check_map(a, &model);
            let k = key_word(&Key::Str("new".into()));
            dup_word(a);
            let extended = as_wrapper(a, |m| cheby_map_insert(m, k, int(1)));
            drop_word(k);
            assert_eq!(seed_of(extended), Some(0xA));
            let mut bigger = model.clone();
            bigger.insert(Key::Str("new".into()), 1);
            check_map(extended, &bigger);
            // The same entries under seed B: a different trie, equal and
            // with equal hashes under one caller key.
            let b = map_of(0xB, &model);
            assert_eq!(seed_of(b), Some(0xB));
            assert_eq!(generic::equal(a, b), Ok(true));
            assert_eq!(generic::equal(b, a), Ok(true));
            assert_eq!(generic::equal(a, extended), Ok(false));
            for key in [0, 1, 0xDEAD_BEEF] {
                assert_eq!(
                    generic::hash_with_seed(a, key),
                    generic::hash_with_seed(b, key)
                );
            }
            assert_ne!(
                generic::hash_with_seed(a, 5),
                generic::hash_with_seed(extended, 5)
            );
            // Rebuilding: an equal map with the new seed; the same seed or
            // an empty map come back as they are.
            dup_word(a);
            let rebuilt = rebuild_with_seed(a, 0xC);
            assert_ne!(rebuilt, a);
            assert_eq!(seed_of(rebuilt), Some(0xC));
            assert_eq!(generic::equal(rebuilt, a), Ok(true));
            check_map(rebuilt, &model);
            dup_word(rebuilt);
            assert_eq!(rebuild_with_seed(rebuilt, 0xC), rebuilt);
            drop_word(rebuilt);
            let empty = cheby_set_new();
            assert_eq!(rebuild_with_seed(empty, 9), empty);
            for word in [a, b, extended, rebuilt] {
                drop_word(word);
            }
        }
    });
}

/// D-196, D-539: rebuilding in place keeps the root's address, so every
/// reference sees the new seed and the same entries, and the old trie is
/// released (nothing leaks, nothing is freed twice).
#[test]
fn reseeding_in_place_keeps_the_root_and_its_entries() {
    balanced(|| {
        let model: BTreeMap<Key, i64> = (0..200).map(|i| (nth_key(i as usize % 3, i), i)).collect();
        let m = map_of(0xA, &model);
        // A second reference to the same root, and a map sharing its trie.
        dup_word(m);
        let shared = m;
        // SAFETY: live words.
        unsafe {
            let extended = cheby_map_insert(m, key_word(&Key::Int(-1)), int(1));
            reseed_in_place(m, 0xB);
            assert_eq!(seed_of(shared), Some(0xB));
            check_trie(m, Collection::Map);
            check_map(m, &model);
            // The map that shared the old trie is unchanged.
            assert_eq!(seed_of(extended), Some(0xA));
            assert_eq!(size(extended), 201);
            check_trie(extended, Collection::Map);
            // The same seed, an empty or a static collection: nothing.
            reseed_in_place(m, 0xB);
            assert_eq!(seed_of(m), Some(0xB));
            let empty = cheby_map_new();
            reseed_in_place(empty, 0xC);
            assert_eq!(seed_of(empty), None);
            for word in [m, shared, extended] {
                drop_word(word);
            }
        }
        let set = set_of(1, &(0..50).map(Key::Int).collect());
        // SAFETY: a live set.
        unsafe {
            reseed_in_place(set, 2);
            assert_eq!(seed_of(set), Some(2));
            check_set(set, &(0..50).map(Key::Int).collect());
        }
        drop_word(set);
    });
}

#[test]
fn sets_of_sets_are_looked_up_across_seeds() {
    balanced(|| {
        // Inner sets under different seeds; the outer set finds each by
        // value whatever seed the probe was built with.
        let inner =
            |seed: u64, items: &[i64]| set_of(seed, &items.iter().map(|&n| Key::Int(n)).collect());
        let outer = ops::build(
            Collection::Set,
            0x51,
            [inner(1, &[1, 2]), inner(2, &[3]), inner(3, &[])].map(|s| (s, None)),
        )
        .word();
        // SAFETY: live words.
        unsafe {
            for (seed, items) in [(7, &[2, 1][..]), (8, &[3][..]), (9, &[][..])] {
                let probe = inner(seed, items);
                assert!(cheby_set_contains(outer, probe), "{items:?}");
                drop_word(probe);
            }
            let probe = inner(10, &[1]);
            assert!(!cheby_set_contains(outer, probe));
            drop_word(probe);
            assert_eq!(size(outer), 3);
            // The outer set rebuilt under another seed is equal and still
            // finds its elements.
            dup_word(outer);
            let moved = rebuild_with_seed(outer, 0x99);
            assert_eq!(generic::equal(moved, outer), Ok(true));
            let probe = inner(11, &[1, 2]);
            assert!(cheby_set_contains(moved, probe));
            drop_word(probe);
            drop_word(moved);
        }
        drop_word(outer);
    });
}

#[test]
fn equality_and_hashing_ignore_order_and_compare_values() {
    balanced(|| {
        let forward: BTreeMap<Key, i64> = (0..500).map(|i| (Key::Int(i), i)).collect();
        // Built in two insertion orders under one seed, with collisions.
        with_mask(0xF, || {
            let a = ops::build(
                Collection::Map,
                1,
                forward.iter().map(|(k, v)| (key_word(k), Some(elem(*v)))),
            )
            .word();
            let b = ops::build(
                Collection::Map,
                1,
                forward
                    .iter()
                    .rev()
                    .map(|(k, v)| (key_word(k), Some(elem(*v)))),
            )
            .word();
            let mut changed = forward.clone();
            changed.insert(Key::Int(7), -7);
            let c = map_of(1, &changed);
            // SAFETY: live words.
            unsafe {
                assert_eq!(generic::equal(a, b), Ok(true));
                assert_eq!(generic::hash_with_seed(a, 3), generic::hash_with_seed(b, 3));
                assert_eq!(generic::equal(a, c), Ok(false), "a value differs");
                assert_ne!(generic::hash_with_seed(a, 3), generic::hash_with_seed(c, 3));
                let empty = cheby_map_new();
                assert_eq!(generic::equal(empty, cheby_map_new()), Ok(true));
                assert_eq!(generic::equal(a, empty), Ok(false));
                // Sets: the same keys.
                let ka: BTreeSet<Key> = forward.keys().cloned().collect();
                let s1 = set_of(4, &ka);
                let s2 = set_of(5, &ka);
                assert_eq!(generic::equal(s1, s2), Ok(true));
                assert_eq!(
                    generic::hash_with_seed(s1, 8),
                    generic::hash_with_seed(s2, 8)
                );
                for word in [a, b, c, s1, s2] {
                    drop_word(word);
                }
            }
        });
    });
}

/// A closure object for the tests: header, a dummy code word, then the
/// captures (owned).
fn closure(captures: &[Word]) -> Word {
    let count = captures.len() + 1;
    let obj = alloc::alloc_object(
        to_u64((count + 1) * 8),
        abi::header(1, u8::try_from(count).unwrap(), ids::CLOSURE),
    );
    // SAFETY: initializing a fresh closure.
    unsafe {
        write_field(obj, 8, 0x1000 | 1);
        for (i, capture) in captures.iter().enumerate() {
            write_field(obj, (i + 2) * 8, *capture);
        }
    }
    object::ptr_to_word(obj)
}

#[test]
fn a_function_inside_a_map_stops_equality_and_hashing() {
    balanced(|| {
        let f = closure(&[]);
        dup_word(f);
        let a = ops::build(Collection::Map, 1, [(abi::tag_int(1).unwrap(), Some(f))]).word();
        let b = ops::build(Collection::Map, 2, [(abi::tag_int(1).unwrap(), Some(f))]).word();
        // SAFETY: live words.
        unsafe {
            assert_eq!(generic::equal(a, b), Err(generic::Reached::Function));
            assert_eq!(
                generic::hash_with_seed(a, 1),
                Err(generic::Reached::Function)
            );
        }
        drop_word(a);
        drop_word(b);
    });
}

// ---------------------------------------------------------------------
// Entries: seeds of new maps, upsert through a trampoline

/// Bits of the result of the entry tests: a set bit is a failed check.
fn fail(mask: &mut u64, bit: u32, ok: bool) {
    if !ok {
        *mask |= 1 << bit;
    }
}

/// An entry under constant seed 0xA: `from_list` and an insertion into an
/// empty map take 0xA; under `with_seed(0xB)`, the 0xA map is read,
/// extended (keeping 0xA) and compared with a 0xB map of the same
/// entries.
unsafe extern "C" fn seeds_entry(_: *mut ExecCtx) -> u64 {
    let mut failed = 0;
    let pairs = crate::list::from_iter(
        (0..300).map(|i| values::tuple(&[values::int_word(i), values::int_word(i * 2)])),
    );
    // SAFETY (every kernel call): live borrowed arguments.
    // SAFETY: as above.
    unsafe {
        let a = cheby_map_from_list(pairs);
        fail(&mut failed, 0, seed_of(a) == Some(0xA));
        let one = cheby_map_insert(cheby_map_new(), values::int_word(1), values::int_word(1));
        fail(&mut failed, 1, seed_of(one) == Some(0xA));
        let set = cheby_set_insert(cheby_set_new(), values::int_word(1));
        fail(&mut failed, 2, seed_of(set) == Some(0xA));
        entry::with_seed(0xB, || {
            let b = cheby_map_from_list(pairs);
            fail(&mut failed, 3, seed_of(b) == Some(0xB));
            let got = cheby_map_get(a, values::int_word(150));
            fail(
                &mut failed,
                4,
                values::read_option(got).map(|w| values::word_to_i64(w)) == Some(300),
            );
            drop_word(got);
            dup_word(a);
            let extended = cheby_map_insert(a, values::int_word(1_000), values::int_word(0));
            drop_word(a);
            fail(&mut failed, 5, seed_of(extended) == Some(0xA));
            fail(
                &mut failed,
                6,
                cheby_map_has_key(extended, values::int_word(1_000)),
            );
            fail(&mut failed, 7, generic::equal(a, b) == Ok(true));
            fail(&mut failed, 8, generic::hash(a) == generic::hash(b));
            fail(&mut failed, 9, generic::equal(extended, b) == Ok(false));
            drop_word(b);
            drop_word(extended);
        });
        for word in [a, one, set, pairs] {
            drop_word(word);
        }
    }
    failed
}

#[test]
fn new_maps_take_the_current_entry_seed() {
    let config = EntryConfig {
        domain: Domain::new(),
        ..EntryConfig::new(EntryMode::ConstEval(ConstEvalLimits {
            seed: 0xA,
            ..ConstEvalLimits::default()
        }))
    };
    // SAFETY: a test thunk with the `EntryFn` ABI.
    let outcome = unsafe { run_entry(seeds_entry, &config) }.unwrap();
    assert_eq!(outcome, EntryOutcome::Returned(0), "failed checks (bits)");
    assert_eq!(config.domain.live_objects(), 0);
}

thread_local! {
    /// How often the test trampoline ran on this (entry) thread.
    static CALLS: Cell<u64> = const { Cell::new(0) };
}

/// The trampoline of one-argument closures for the upsert tests: the
/// closure's first capture is the tagged step. `Some(n)` of an `Int`
/// gives `n + step`; `Some(list)` pushes `step` onto the list (in place
/// when the list is unique); `None` gives `step`.
unsafe extern "C" fn tramp1(_: *mut ExecCtx, closure: u64, arg: u64) -> u64 {
    CALLS.with(|calls| calls.set(calls.get() + 1));
    // SAFETY: closures built by `closure` with one capture; the argument
    // is an owned `Option`.
    unsafe {
        let step = object::read_field(object::word_to_ptr(closure), 16);
        match values::read_option(arg) {
            None => {
                drop_word(arg);
                step
            }
            Some(inner) => {
                dup_word(inner);
                drop_word(arg);
                if abi::is_tagged_int(inner) {
                    values::int_word(abi::untag_int(inner) + abi::untag_int(step))
                } else {
                    crate::list::cheby_rt_list_push(std::ptr::null_mut(), inner, step)
                }
            }
        }
    }
}

/// An entry exercising `cheby_map_upsert`: counting words, a call per
/// upsert, in place on a unique map, the stored value moved (so a unique
/// list inside is pushed in place), and a shared map left alone.
unsafe extern "C" fn upsert_entry(_: *mut ExecCtx) -> u64 {
    let mut failed = 0;
    let bump = closure(&[abi::tag_int(1).unwrap()]);
    // SAFETY (every kernel call): live borrowed arguments.
    // SAFETY: as above.
    unsafe {
        let mut counts = cheby_map_new();
        for word in ["b", "a", "b"] {
            let key = new_string(word);
            counts = as_wrapper(counts, |m| cheby_map_upsert(m, key, bump));
            drop_word(key);
        }
        fail(&mut failed, 0, CALLS.with(Cell::get) == 3);
        let pairs = crate::list::from_iter([
            values::tuple(&[new_string("a"), values::int_word(1)]),
            values::tuple(&[new_string("b"), values::int_word(2)]),
        ]);
        let expected = as_wrapper(pairs, |pairs| cheby_map_from_list(pairs));
        fail(&mut failed, 1, generic::equal(counts, expected) == Ok(true));
        drop_word(expected);
        // In place: the same root comes back for a unique map.
        let key = new_string("a");
        let same = as_wrapper(counts, |m| cheby_map_upsert(m, key, bump));
        fail(&mut failed, 2, same == counts);
        // Shared: a new map; the old one keeps its value.
        dup_word(same);
        let other = as_wrapper(same, |m| cheby_map_upsert(m, key, bump));
        fail(&mut failed, 3, other != same);
        let old = cheby_map_get(same, key);
        let new = cheby_map_get(other, key);
        fail(
            &mut failed,
            4,
            values::read_option(old).map(|w| values::word_to_i64(w)) == Some(2),
        );
        fail(
            &mut failed,
            5,
            values::read_option(new).map(|w| values::word_to_i64(w)) == Some(3),
        );
        for word in [old, new, other, same, key] {
            drop_word(word);
        }
        // Map<String, List<Int>>: the list under a key is moved to the
        // closure, so a unique list grows in place.
        let push = closure(&[abi::tag_int(7).unwrap()]);
        let key = new_string("xs");
        let list = crate::list::from_iter([abi::tag_int(1).unwrap()]);
        let lists = cheby_map_insert(cheby_map_new(), key, list);
        drop_word(list);
        let lists = as_wrapper(lists, |m| cheby_map_upsert(m, key, push));
        let got = cheby_map_get(lists, key);
        let stored = values::read_option(got).unwrap_or(0);
        fail(&mut failed, 6, stored == list);
        fail(&mut failed, 7, crate::list::length(stored) == 2);
        for word in [got, lists, key, push] {
            drop_word(word);
        }
    }
    drop_word(bump);
    failed
}

#[test]
fn upsert_calls_its_closure_through_the_entry_trampoline() {
    let config = EntryConfig {
        domain: Domain::new(),
        callbacks: Callbacks {
            t1: Some(tramp1),
            ..Callbacks::default()
        },
        ..EntryConfig::new(EntryMode::Test)
    };
    // SAFETY: a test thunk with the `EntryFn` ABI and a trampoline with its
    // declared ABI.
    let outcome = unsafe { run_entry(upsert_entry, &config) }.unwrap();
    assert_eq!(outcome, EntryOutcome::Returned(0), "failed checks (bits)");
    assert_eq!(config.domain.live_objects(), 0);
}

// ---------------------------------------------------------------------
// Registration and costs

#[test]
fn kernels_are_registered_with_their_std_symbols() {
    let mut out = Vec::new();
    super::kernels(&mut out);
    let names: BTreeSet<&str> = out.iter().map(|(name, _)| *name).collect();
    assert_eq!(names.len(), 22);
    for module in ["map", "set"] {
        let source = std::fs::read_to_string(format!(
            "{}/../../std/{module}.cheby",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        for line in source.lines() {
            if let Some(rest) = line.strip_prefix("@external(native, \"") {
                let symbol = rest.split('"').next().unwrap();
                assert!(names.contains(symbol), "{symbol} is not registered");
            }
        }
    }
    assert_eq!(super::COMPLETE, &["map", "set"]);
}

#[test]
fn cost_lookups_allocate_nothing_and_updates_copy_one_path() {
    balanced(|| {
        let n = sized(100_000, 300);
        let model: BTreeMap<Key, i64> = (0..n).map(|i| (Key::Int(i), i)).collect();
        let m = map_of(21, &model);
        // Unique building allocates O(n) objects: at most one node per
        // entry plus the root.
        assert!(live() <= n * 2 + 1);
        let before = live();
        // SAFETY: live borrowed arguments.
        unsafe {
            for i in (0..n).step_by(97) {
                assert!(cheby_map_has_key(m, abi::tag_int(i).unwrap()));
            }
            assert_eq!(live(), before, "lookups allocate nothing");
            // A shared insertion copies the root and one path (at most 14
            // nodes deep: 13 bitmap levels and a collision node).
            dup_word(m);
            let other = as_wrapper(m, |m| cheby_map_insert(m, int(n), int(0)));
            let copied = live() - before;
            assert!(copied <= 16, "a shared insert allocated {copied} objects");
            drop_word(other);
            // The trie stays shallow: an entry sits at depth log32(n), about
            // 3.3 for 100,000 on average; the deepest pair of keys shares
            // about log2(n^2) bits, so 7 or 8 levels.
            let (mut depth, mut weighted) = (0, 0);
            let mut stack = vec![(root(m, Collection::Map).node().unwrap().0, 1)];
            while let Some((node, d)) = stack.pop() {
                depth = depth.max(d);
                let here = Bitmap(node);
                weighted += here.data_len() * d;
                for ni in 0..here.node_len() {
                    stack.push((here.child(Collection::Map, ni), d + 1));
                }
            }
            let average = weighted as f64 / n as f64;
            assert!(average < 4.5, "average depth {average}");
            assert!(depth <= 10, "depth {depth}");
        }
        drop_word(m);
    });
}

// ---------------------------------------------------------------------
// A context's bindings (D-1571, D-1572)

/// A key identity `(hash, path, type)`, owned: the hash as a `U64`, boxed
/// above 2^62 - 1, and the two texts as new strings.
fn identity(hash: u64, path: &str, ty: &str) -> Word {
    values::tuple(&[values::u64_word(hash), new_string(path), new_string(ty)])
}

/// `map` with `identity` bound to `v`, owned, the value `elem(v)`: what
/// the bind kernel's wrapper does, which drops its argument afterwards.
fn bind(map: Word, identity: Word, v: i64) -> Word {
    let value = elem(v);
    // SAFETY: live words, borrowed.
    let bound = unsafe { bindings::bind(map, identity, value) };
    drop_word(value);
    bound
}

/// The model value bound to `identity` in `map`, if any.
fn bound(map: Word, identity: Word) -> Option<i64> {
    // SAFETY: live words, borrowed.
    unsafe { bindings::lookup(map, identity) }.map(value)
}

/// [`check_trie`] for a bindings map, whose keys carry their hashes.
fn check_bindings(map: Word) {
    check_trie_hashed(map, Collection::Map, &|key| {
        // SAFETY: a stored key of a bindings map is a live identity.
        unsafe { bindings::identity_hash(key) }
    });
}

/// Follows `hash` down from `map`'s top through nodes that hold one child
/// and no entry, and returns how many it passed and the node it stopped
/// at, with its shift.
fn single_child_chain(map: Word, hash: u64) -> (u32, Word, u32) {
    let mut node = root(map, Collection::Map).node().unwrap().0;
    let (mut passed, mut shift) = (0, 0);
    while shift < MAX_SHIFT {
        let here = Bitmap(node);
        let (data, nodes) = here.maps();
        let bit = 1_u32 << ((hash >> shift) & 31);
        if data != 0 || nodes != bit {
            break;
        }
        node = here.child(Collection::Map, 0);
        passed += 1;
        shift += BITS;
    }
    (passed, node, shift)
}

/// D-1571, D-1572: a bind into the empty context (0 or the static empty
/// map) makes a one-entry map that a lookup finds by the identity, and
/// only by an equal one; a second bind adds an entry.
#[test]
fn bindings_bind_into_the_empty_map_and_look_up() {
    balanced(|| {
        let port = identity(7, "app::port", "Int");
        let host = identity(1 << 63, "app::host", "String");
        let other_type = identity(7, "app::port", "String");
        assert_eq!(bound(0, port), None);
        for empty in [0, bindings::empty()] {
            let m = bind(empty, port, 8080);
            check_bindings(m);
            // SAFETY: a live map.
            assert_eq!(unsafe { size(m) }, 1);
            assert_eq!(bound(m, port), Some(8080));
            assert_eq!(bound(m, host), None);
            assert_eq!(bound(m, other_type), None);
            let both = bind(m, host, 6);
            check_bindings(both);
            assert_eq!(bound(both, port), Some(8080));
            assert_eq!(bound(both, host), Some(6));
            assert_eq!(bound(m, host), None, "the outer map is unchanged");
            drop_word(both);
            drop_word(m);
        }
        assert_eq!(bindings::empty(), Root::empty(Collection::Map).word());
        for word in [port, host, other_type] {
            drop_word(word);
        }
    });
}

/// I-D: two binds on top of one outer map give two maps, each with the
/// outer bindings and its own, and leave the outer map as it was, also
/// when its root and nodes have a count of one (where `std::map` would
/// update in place).
#[test]
fn bindings_never_change_the_outer_map() {
    balanced(|| {
        let n = sized(200, 40);
        let keys: Vec<Word> = (0..n)
            .map(|i| {
                identity(
                    (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                    &format!("k{i}"),
                    "Int",
                )
            })
            .collect();
        for size_of_outer in [1, n] {
            let mut outer = 0;
            for (i, &key) in keys.iter().take(size_of_outer as usize).enumerate() {
                let next = bind(outer, key, i as i64);
                drop_word(outer);
                outer = next;
            }
            // SAFETY: a live map.
            let unique = unsafe { crate::rc::is_unique(outer) };
            assert!(unique, "the outer root is unique");
            let first = identity(3, "app::first", "Int");
            let second = identity(3, "app::second", "Int");
            let a = bind(outer, first, 30);
            let b = bind(outer, second, 60);
            for (map, own, v, absent) in [(a, first, 30, second), (b, second, 60, first)] {
                check_bindings(map);
                assert_ne!(map, outer);
                assert_eq!(bound(map, own), Some(v));
                assert_eq!(bound(map, absent), None);
                // SAFETY: live maps.
                assert_eq!(unsafe { size(map) }, unsafe { size(outer) } + 1);
            }
            check_bindings(outer);
            // SAFETY: a live map.
            assert_eq!(unsafe { size(outer) }, size_of_outer as usize);
            assert_eq!(bound(outer, first), None);
            assert_eq!(bound(outer, second), None);
            for (i, &key) in keys.iter().take(size_of_outer as usize).enumerate() {
                assert_eq!(bound(outer, key), Some(i as i64));
                assert_eq!(bound(a, key), Some(i as i64));
                assert_eq!(bound(b, key), Some(i as i64));
            }
            for word in [a, b, outer, first, second] {
                drop_word(word);
            }
        }
        for key in keys {
            drop_word(key);
        }
    });
}

/// D-1571: rebinding a key replaces its value in the new map, which keeps
/// one entry and the stored key; the old value lives as long as the old
/// map, and goes with it.
#[test]
fn bindings_rebinding_keeps_one_entry_and_the_old_value_goes_with_the_old_map() {
    balanced(|| {
        let key = identity(5, "app::name", "String");
        let equal = identity(5, "app::name", "String");
        let old = new_string("old");
        // SAFETY: live words, borrowed.
        let outer = unsafe { bindings::bind(0, key, old) };
        drop_word(old);
        let new = new_string("new");
        // SAFETY: as above.
        let inner = unsafe { bindings::bind(outer, equal, new) };
        drop_word(new);
        check_bindings(inner);
        // SAFETY: a live map.
        assert_eq!(unsafe { size(inner) }, 1);
        let text = |map: Word| {
            // SAFETY: live words; the value is a live string.
            unsafe { to_rust_string(bindings::lookup(map, key).unwrap()) }.unwrap()
        };
        assert_eq!(text(inner), "new");
        assert_eq!(text(outer), "old");
        let mut stored = Vec::new();
        // SAFETY: a live map.
        unsafe { for_each_entry(inner, &mut |k, _| stored.push(k)) };
        assert_eq!(stored, [key], "the stored key stays");
        // The outer root, its node and the old value.
        let before = live();
        drop_word(outer);
        assert_eq!(live(), before - 3);
        assert_eq!(text(inner), "new");
        for word in [inner, key, equal] {
            drop_word(word);
        }
    });
}

/// D-1572: identities with one hash and other texts all go into one
/// collision node at the bottom, and each is found by its texts; a
/// rebinding there replaces one value only.
#[test]
fn bindings_with_one_hash_share_a_collision_node() {
    balanced(|| {
        let hash = 0x0123_4567_89AB_CDEF;
        let a = identity(hash, "app::a", "Int");
        let b = identity(hash, "app::b", "Int");
        let c = identity(hash, "app::a", "String");
        let one = bind(0, a, 1);
        let two = bind(one, b, 2);
        let three = bind(two, c, 3);
        check_bindings(three);
        let (passed, bottom, shift) = single_child_chain(three, hash);
        assert!(
            shift >= MAX_SHIFT,
            "the entries are not at the collision level"
        );
        assert_eq!(passed, 13);
        assert_eq!(Collision(bottom).len(), 3);
        assert_eq!(Collision(bottom).hash(), hash);
        assert_eq!(
            [bound(three, a), bound(three, b), bound(three, c)],
            [Some(1), Some(2), Some(3)]
        );
        let b_again = identity(hash, "app::b", "Int");
        let rebound = bind(three, b_again, 20);
        check_bindings(rebound);
        // SAFETY: live maps.
        assert_eq!(unsafe { size(rebound) }, 3);
        assert_eq!(
            [bound(rebound, a), bound(rebound, b), bound(rebound, c)],
            [Some(1), Some(20), Some(3)]
        );
        assert_eq!(bound(three, b), Some(2));
        assert_eq!(bound(two, c), None);
        for word in [one, two, three, rebound, a, b, c, b_again] {
            drop_word(word);
        }
    });
}

/// A lookup and a rebind compare identities by address first: the stored
/// word itself is a hit with no comparison, an equal identity at another
/// address is a hit by `generic::equal`, and one with the same hash and
/// another path is a miss.
#[test]
fn bindings_compare_identities_by_address_first() {
    balanced(|| {
        let key = identity(9, "app::port", "Int");
        let equal = identity(9, "app::port", "Int");
        let other_path = identity(9, "app::host", "Int");
        let map = bind(0, key, 1);
        assert_ne!(key, equal);
        assert_eq!(bound(map, key), Some(1), "the same word");
        assert_eq!(bound(map, equal), Some(1), "an equal identity");
        assert_eq!(bound(map, other_path), None, "the same hash, another path");
        let rebound = bind(map, equal, 2);
        // SAFETY: live maps.
        assert_eq!(unsafe { size(rebound) }, 1);
        assert_eq!(bound(rebound, key), Some(2));
        assert_eq!(bound(map, key), Some(1), "the outer map is unchanged");
        for word in [map, rebound, key, equal, other_path] {
            drop_word(word);
        }
    });
}

/// The address test is observable: an identity whose third element is a
/// function would panic in `generic::equal` (D-233), yet looking it up and
/// rebinding it by its own word compare nothing, as a key constant's one
/// static identity is looked up.
#[test]
fn bindings_find_the_same_word_without_comparing() {
    balanced(|| {
        let function = generic::tests::closure(&[]);
        let key = values::tuple(&[values::u64_word(11), new_string("app::f"), function]);
        let map = bind(0, key, 1);
        assert_eq!(bound(map, key), Some(1));
        let rebound = bind(map, key, 2);
        // SAFETY: a live map.
        assert_eq!(unsafe { size(rebound) }, 1);
        assert_eq!(bound(rebound, key), Some(2));
        for word in [map, rebound, key] {
            drop_word(word);
        }
    });
}

/// The hash a stored identity carries places it again when a new one
/// clashes with it (`rehash`): hashes that share their first 5 or 10 bits
/// split into a child node one or two levels down.
#[test]
fn bindings_whose_hashes_share_a_prefix_split_into_a_child() {
    balanced(|| {
        for (shared_levels, first, second) in [
            (1, 0b00011, 0b00011 | (1 << 5)),
            (2, 0b00011 | (4 << 5), 0b00011 | (4 << 5) | (1 << 10)),
        ] {
            let a = identity(first, "app::a", "Int");
            let b = identity(second, "app::b", "Int");
            let one = bind(0, a, 1);
            let two = bind(one, b, 2);
            check_bindings(two);
            let (passed, node, _) = single_child_chain(two, first);
            assert_eq!(passed, shared_levels);
            assert_eq!(Bitmap(node).data_len(), 2);
            assert_eq!(Bitmap(node).node_len(), 0);
            assert_eq!((bound(two, a), bound(two, b)), (Some(1), Some(2)));
            assert_eq!((bound(one, a), bound(one, b)), (Some(1), None));
            for word in [one, two, a, b] {
                drop_word(word);
            }
        }
    });
}

/// Measured costs for the report: `cargo nextest run -p cheby_runtime
/// --release --run-ignored only --no-capture hamt::tests::measure`.
#[test]
#[ignore = "a measurement, not a check"]
fn measure() {
    use std::time::Instant;
    for n in [1_000_i64, 100_000, 1_000_000] {
        let per = |start: Instant, count: i64| start.elapsed().as_nanos() as f64 / count as f64;
        let t = Instant::now();
        let mut m = cheby_map_new();
        for i in 0..n {
            // SAFETY: live borrowed arguments.
            m = as_wrapper(m, |m| unsafe {
                cheby_map_insert(m, abi::tag_int(i).unwrap(), abi::tag_int(i).unwrap())
            });
        }
        let insert_unique = per(t, n);
        let t = Instant::now();
        for i in 0..n {
            // SAFETY: as above.
            assert!(unsafe { cheby_map_has_key(m, abi::tag_int(i).unwrap()) });
        }
        let lookup = per(t, n);
        let rounds = n.min(100_000);
        let t = Instant::now();
        for i in 0..rounds {
            dup_word(m);
            // SAFETY: as above.
            let other = as_wrapper(m, |m| unsafe {
                cheby_map_insert(m, abi::tag_int(i).unwrap(), abi::tag_int(0).unwrap())
            });
            drop_word(other);
        }
        let insert_shared = per(t, rounds);
        let t = Instant::now();
        let keys: Vec<Word> = (0..n).map(|i| new_string(&format!("k{i}"))).collect();
        let s = ops::build(Collection::Set, 3, keys.iter().map(|&k| (k, None)));
        let strings = per(t, n);
        let t = Instant::now();
        // SAFETY: a live map.
        unsafe { for_each_entry(m, &mut |_, _| {}) };
        let iterate = per(t, n);
        println!(
            "n={n}: insert unique {insert_unique:.0} ns, lookup {lookup:.0} ns, insert shared {insert_shared:.0} ns, build string set {strings:.0} ns, iterate {iterate:.1} ns"
        );
        drop_word(s.word());
        drop_word(m);
    }
}

/// `cheby_rt_map_find` gives the address of the value stored under a key,
/// or 0 for an absent key, in bitmap and collision nodes alike, and
/// `cheby_rt_map_value_at` reads it there with one reference more, as
/// `cheby_map_get` reads it into its `Some`.
#[test]
fn map_find_gives_the_address_of_the_stored_value() {
    for mask in [u64::MAX, 0] {
        balanced(|| {
            with_mask(mask, || {
                let model: BTreeMap<Key, i64> = (0..sized(300, 30))
                    .map(|i| (Key::Str(format!("key-{i}")), i))
                    .collect();
                let m = map_of(5, &model);
                let null = std::ptr::null_mut();
                for (key, &v) in &model {
                    let k = key_word(key);
                    // SAFETY: a live map and key, borrowed; the address is
                    // read while the map is held.
                    let value = unsafe {
                        let at = cheby_rt_map_find(null, m, k);
                        assert_ne!(at, 0, "{key:?}");
                        cheby_rt_map_value_at(at)
                    };
                    // SAFETY: as above.
                    let some = unsafe { cheby_map_get(m, k) };
                    // SAFETY: the kernel's live `Option`.
                    let kernel = unsafe { values::read_option(some) }.map(self::value);
                    drop_word(some);
                    assert_eq!(kernel, Some(v));
                    assert_eq!(value_and_drop(value), v);
                    drop_word(k);
                }
                let absent = key_word(&Key::Str("absent".to_owned()));
                // SAFETY: as above.
                assert_eq!(unsafe { cheby_rt_map_find(null, m, absent) }, 0);
                drop_word(absent);
                drop_word(m);
            });
        });
    }
}

/// The model value of an owned value word, which is released.
fn value_and_drop(word: Word) -> i64 {
    let v = value(word);
    drop_word(word);
    v
}

// ---------------------------------------------------------------------
// `map::upsert` in steps, as generated code does it

/// What generated code does for a direct call of `map::upsert`
/// (`cheby_mir`'s `lower/upsert.rs`): `cheby_rt_map_upsert`, the
/// callback's `Option` from `cheby_rt_map_upsert_found`, or, where the
/// release clean-up takes that `Option` apart (`folded`), the stored value
/// moved out with `cheby_rt_map_slot_take`, then the callback's result
/// stored with `cheby_rt_map_upsert_store`. `m` is owned and `key`
/// borrowed; `update` takes and returns owned words; the result is owned.
fn upsert_in_steps(
    m: Word,
    key: Word,
    folded: bool,
    update: impl FnOnce(Option<Word>) -> Word,
) -> Word {
    let null = std::ptr::null_mut();
    let mut at = 0;
    // SAFETY: an owned map, given up, and a live key; `at` is writable.
    let opened = unsafe { cheby_rt_map_upsert(null, m, key, &raw mut at) };
    let previous = if folded {
        // SAFETY: a present key's slot in `opened`, which only this code
        // holds.
        (at & 1 == 0).then(|| unsafe { cheby_rt_map_slot_take(at) })
    } else {
        // SAFETY: as above.
        let found = unsafe { cheby_rt_map_upsert_found(null, at) };
        // SAFETY: an owned `Option`; its payload gets its own reference.
        let previous = unsafe { values::read_option(found) };
        if let Some(value) = previous {
            dup_word(value);
        }
        drop_word(found);
        previous
    };
    let new = update(previous);
    // SAFETY: the opened map and its address, the key and an owned value.
    unsafe { cheby_rt_map_upsert_store(null, opened, at, key, new) }
}

/// Upserts in steps agree with the kernel and the model for present and
/// absent keys, on unique maps (changed in place: the same root comes
/// back) and shared ones (left as they were), in bitmap and collision
/// nodes, as the root's nodes grow from one entry, with `Int`, `String`
/// and tuple keys, and the update sees each stored value moved out, with
/// the count it had.
#[test]
fn upserts_in_steps_agree_with_the_model() {
    // Under Miri, one mask that makes bitmap and collision nodes alike, and
    // fewer keys (D-721, D-884).
    let masks: &[u64] = if cfg!(miri) {
        &[0xF]
    } else {
        &[u64::MAX, 0xF, 0]
    };
    for &mask in masks {
        for family in 0..3 {
            balanced(|| {
                with_mask(mask, || {
                    let n = sized(200, 6);
                    let mut model: BTreeMap<Key, i64> = BTreeMap::new();
                    let mut m = map_of(3, &model);
                    for i in 0..n * 2 {
                        // Every key twice: absent, then present.
                        let k = nth_key(family, i % n);
                        let key = key_word(&k);
                        let shared = i % 5 == 0;
                        let before = model.clone();
                        if shared {
                            dup_word(m);
                        }
                        let calls = Cell::new(0);
                        let next = upsert_in_steps(m, key, i % 2 == 0, |previous| {
                            calls.set(calls.get() + 1);
                            bump(previous, i)
                        });
                        assert_eq!(calls.get(), 1, "the update is called once");
                        let v = model.get(&k).map_or(i, |old| old + i);
                        model.insert(k, v);
                        if shared {
                            assert_ne!(next, m, "a shared map is copied");
                            check_map(m, &before);
                            drop_word(m);
                        } else if !before.is_empty() {
                            assert_eq!(next, m, "a unique map is changed in place");
                        }
                        check_map(next, &model);
                        drop_word(key);
                        m = next;
                    }
                    drop_word(m);
                });
            });
        }
    }
}

/// `cheby_rt_map_upsert` says where the key's entry is: its value slot, or
/// that slot plus 1 with the key put in and a placeholder there, or 1 for
/// an empty map, which it neither hashes nor changes; an update of a
/// unique root is counted in place and one of a shared root copied, once
/// each (D-768).
#[test]
fn map_upsert_says_where_the_entry_is() {
    use crate::stats::Event;
    crate::stats::count_events();
    balanced(|| {
        let domain = alloc::current_domain();
        let count = |event| domain.stats().count(event);
        let null = std::ptr::null_mut();
        let mut at = 0;
        // The empty map: nothing is hashed, so even a key that holds a
        // function does not raise here.
        let function = closure(&[]);
        let (in_place, copied) = (
            count(Event::MapUpdateInPlace),
            count(Event::MapUpdateCopied),
        );
        // SAFETY: the static empty map and a live key.
        let empty = unsafe { cheby_rt_map_upsert(null, cheby_map_new(), function, &raw mut at) };
        assert_eq!((empty, at), (cheby_map_new(), ops::UPSERT_EMPTY));
        drop_word(function);
        // A map of one entry: the key present, then absent.
        let key = new_string("k");
        let one = map_of(1, &BTreeMap::from([(Key::Str("k".to_owned()), 1)]));
        // SAFETY: an owned map and a live key.
        let same = unsafe { cheby_rt_map_upsert(null, one, key, &raw mut at) };
        assert_eq!(same, one);
        assert_ne!(at, 0);
        assert_eq!(at & 1, 0, "present");
        // SAFETY: the stored value's slot.
        let stored = unsafe { object::read_field(object::word_to_ptr(at), 0) };
        assert_eq!(value(stored), 1);
        let other = new_string("other");
        // SAFETY: as above.
        let grown = unsafe { cheby_rt_map_upsert(null, same, other, &raw mut at) };
        assert_eq!(at & 1, 1, "absent, put in");
        // SAFETY: a live map.
        assert_eq!(unsafe { size(grown) }, 2);
        // SAFETY: the placeholder's slot.
        let slot = unsafe { object::read_field(object::word_to_ptr(at & !1), 0) };
        assert_eq!(slot, abi::map::HOLE.cast_unsigned());
        // SAFETY: the opened map, its slot and an owned value.
        let grown = unsafe { cheby_rt_map_upsert_store(null, grown, at, other, int(7)) };
        check_map(
            grown,
            &BTreeMap::from([
                (Key::Str("k".to_owned()), 1),
                (Key::Str("other".to_owned()), 7),
            ]),
        );
        assert_eq!(count(Event::MapUpdateInPlace), in_place + 2);
        // Shared: a new root, counted as copied; the old map keeps its
        // entries.
        dup_word(grown);
        // SAFETY: as above; the test keeps its other reference.
        let copy = unsafe { cheby_rt_map_upsert(null, grown, key, &raw mut at) };
        assert_ne!(copy, grown);
        assert_eq!(count(Event::MapUpdateCopied), copied + 1);
        // SAFETY: the copy's slot, which only the copy holds.
        let found = unsafe { cheby_rt_map_upsert_found(null, at) };
        // SAFETY: an owned `Some`.
        let old = unsafe { values::read_option(found) }.unwrap();
        // SAFETY: as above.
        let copy = unsafe { cheby_rt_map_upsert_store(null, copy, at, key, int(value(old) + 10)) };
        drop_word(found);
        check_map(
            grown,
            &BTreeMap::from([
                (Key::Str("k".to_owned()), 1),
                (Key::Str("other".to_owned()), 7),
            ]),
        );
        check_map(
            copy,
            &BTreeMap::from([
                (Key::Str("k".to_owned()), 11),
                (Key::Str("other".to_owned()), 7),
            ]),
        );
        for word in [copy, grown, key, other] {
            drop_word(word);
        }
    });
}

/// A map whose value slot holds the placeholder, as when an upsert's
/// callback panics, is released whole: the placeholder is skipped and
/// every key, value and node goes.
#[test]
fn a_map_with_a_moved_out_value_is_released_whole() {
    balanced(|| {
        with_mask(0xF, || {
            let model: BTreeMap<Key, i64> = (0..sized(100, 20))
                .map(|i| (Key::Str(format!("key-{i}")), i * 3))
                .collect();
            let m = map_of(2, &model);
            for absent in [false, true] {
                let m = if absent { map_of(2, &model) } else { m };
                let key = key_word(&Key::Str(if absent { "new" } else { "key-3" }.to_owned()));
                let mut at = 0;
                // SAFETY: an owned map and a live key.
                let opened =
                    unsafe { cheby_rt_map_upsert(std::ptr::null_mut(), m, key, &raw mut at) };
                if !absent {
                    // SAFETY: a present key's slot.
                    drop_word(unsafe { cheby_rt_map_slot_take(at) });
                }
                drop_word(opened);
                drop_word(key);
            }
        });
    });
}
