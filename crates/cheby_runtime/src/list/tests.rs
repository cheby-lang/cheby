//! Tests of lists: unit tests, property tests against `Vec` (testing.md
//! §3, plan §6), the multi-version state machine, deep freeing, the C
//! entry points with their ownership, and the costs of
//! `docs/stdlib/list.md`.
//!
//! Tests run with poisoning on (every `cfg(test)` build), and each one
//! checks that its thread's accounting domain returns to where it started.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "test arithmetic on small, known values"
)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test matches only the variants it checks"
)]

use proptest::prelude::*;

use super::kernels::*;
use super::node::{M, Node, Root, View, drop_word, dup_word, empty};
use super::{buffers, from_iter, iter, ops, tree};
use crate::abi::{self, Word};
use crate::alloc::live;
use crate::string::{new_string, to_rust_string};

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

// ---------------------------------------------------------------------
// Elements and models

/// The element for model value `v`: a heap `String` for multiples of 3, so
/// element ownership is checked by the accounting, a tagged `Int`
/// otherwise. Owned.
fn elem(v: i64) -> Word {
    if v % 3 == 0 {
        new_string(&v.to_string())
    } else {
        abi::tag_int(v).unwrap()
    }
}

/// The model value of an element.
fn value(word: Word) -> i64 {
    if abi::is_tagged_int(word) {
        return abi::untag_int(word);
    }
    // SAFETY: elements are live strings.
    unsafe { to_rust_string(word) }.unwrap().parse().unwrap()
}

/// A list of the model values, owned.
fn list(values: &[i64]) -> Root {
    root(from_iter(values.iter().map(|&v| elem(v))))
}

fn root(word: Word) -> Root {
    // SAFETY: tests pass live lists only.
    unsafe { Root::from_word(word) }
}

/// The elements of a borrowed list, read with the iterator.
fn contents(list: Root) -> Vec<i64> {
    // SAFETY: a live list.
    unsafe { iter(list.word()) }.map(value).collect()
}

/// Checks a borrowed list against its model: length, iteration, every
/// `get` on short lists and a sample on long ones, and the tree's
/// invariants.
fn check(list: Root, model: &[i64]) {
    assert_eq!(ops::len(list), model.len());
    assert_eq!(contents(list), model);
    let step = (model.len() / 64).max(1);
    for i in (0..model.len()).step_by(step) {
        assert_eq!(ops::get(list, i).map(value), Some(model[i]), "get({i})");
    }
    if let Some(&last) = model.last() {
        assert_eq!(ops::get(list, model.len() - 1).map(value), Some(last));
    }
    assert_eq!(ops::get(list, model.len()), None);
    let view = list.view();
    if model.is_empty() {
        assert_eq!(list.word(), empty(), "the empty list is the static one");
        return;
    }
    let tree = view.tree.expect("a non-empty list has a tree");
    assert!(view.offset + view.len <= tree.len());
    check_tree(tree);
}

/// The slot that an owned slice clears (D-893): the tagged `Int` 0.
const CLEARED: Word = 1;

/// The reference count of a heap element.
fn count(word: Word) -> i32 {
    // SAFETY: tests pass live heap objects.
    unsafe { crate::object::load_rc(crate::object::word_to_ptr(word)) }
}

/// The structural invariants of a tree; returns its length.
fn check_tree(node: Node) -> usize {
    let mut stack = vec![node];
    let mut total = 0;
    let top = node.len();
    while let Some(node) = stack.pop() {
        if node.is_leaf() {
            assert!(node.slots() >= 1 && node.slots() <= node.cap() && node.cap() <= M);
            total += node.slots();
            continue;
        }
        let count = node.slots();
        assert!((1..=M).contains(&count), "branch with {count} children");
        let mut size = 0;
        for i in 0..count {
            assert!(!node.is_hole(i), "a hole in a tree that is read");
            let child = node.child(i);
            assert_eq!(child.height() + 1, node.height(), "uneven heights");
            size += child.len();
            assert_eq!(node.size_at(i), size, "size table");
            stack.push(child);
        }
    }
    assert_eq!(total, top);
    total
}

/// The height of a list's tree (0 for a leaf or the empty list).
fn height(list: Root) -> usize {
    list.view().tree.map_or(0, Node::height)
}

/// Runs `f` and checks that the domain's live count returns to its start.
fn balanced(f: impl FnOnce()) {
    let before = live();
    f();
    assert_eq!(live(), before, "objects leaked or freed twice");
}

fn release(list: Root) {
    drop_word(list.word());
}

// ---------------------------------------------------------------------
// Unit tests

#[test]
fn the_empty_list_is_static() {
    balanced(|| {
        let nothing = list(&[]);
        assert_eq!(nothing.word(), empty());
        assert_eq!(
            nothing.word(),
            std::ptr::from_ref(&super::cheby_rt_static_empty_list).addr() as u64
        );
        // SAFETY: a static object.
        assert_eq!(
            // SAFETY: as above.
            unsafe { crate::object::load_rc(abi_ptr(nothing.word())) },
            abi::RC_STATIC
        );
        check(nothing, &[]);
        release(nothing);
    });
}

fn abi_ptr(word: Word) -> *mut u8 {
    crate::object::word_to_ptr(word)
}

#[test]
fn every_operation_on_small_lists() {
    balanced(|| {
        let xs = list(&[1, 2, 3, 4, 5]);
        check(xs, &[1, 2, 3, 4, 5]);
        dup_word(xs.word());
        let pushed = ops::push(xs, elem(6));
        check(pushed, &[1, 2, 3, 4, 5, 6]);
        check(xs, &[1, 2, 3, 4, 5]);
        dup_word(xs.word());
        let prepended = ops::prepend(xs, elem(0));
        check(prepended, &[0, 1, 2, 3, 4, 5]);
        dup_word(xs.word());
        let set = ops::set(xs, 2, elem(30));
        check(set, &[1, 2, 30, 4, 5]);
        dup_word(xs.word());
        let unchanged = ops::set(xs, 5, elem(9));
        assert_eq!(unchanged, xs);
        release(unchanged);
        let sliced = ops::slice(xs, 1, 4);
        check(sliced, &[2, 3, 4]);
        let nested = ops::slice(sliced, 1, 10);
        check(nested, &[3, 4]);
        dup_word(sliced.word());
        let joined = ops::append(sliced, nested);
        check(joined, &[2, 3, 4, 3, 4]);
        let empty = ops::slice(xs, 3, 2);
        check(empty, &[]);
        for list in [pushed, prepended, set, sliced, nested, joined, empty, xs] {
            release(list);
        }
    });
}

#[test]
fn clamping_follows_d298() {
    assert_eq!(ops::clamp(-1, 5), 0);
    assert_eq!(ops::clamp(3, 5), 3);
    assert_eq!(ops::clamp(9, 5), 5);
    assert_eq!(ops::clamp(i64::MIN, 0), 0);
    assert_eq!(ops::clamp(i64::MAX, 7), 7);
}

#[test]
fn a_unique_slice_view_reaching_past_its_end_is_updated_in_place() {
    balanced(|| {
        let model: Vec<i64> = (0..2_000).collect();
        let xs = list(&model);
        let view = ops::slice(xs, 100, 1_100);
        release(xs);
        // The view is unique, and its tree (now unique too) holds 900
        // elements past the view's end, which a push must not expose.
        assert!(view.is_unique());
        let pushed = ops::push(view, elem(-1));
        assert_eq!(pushed, view, "pushed in place");
        let mut expected: Vec<i64> = (100..1_100).collect();
        expected.push(-1);
        check(pushed, &expected);
        let set = ops::set(pushed, 0, elem(-2));
        assert_eq!(set, pushed, "set in place");
        expected[0] = -2;
        check(set, &expected);
        release(set);
    });
}

#[test]
fn a_shared_tree_under_a_unique_view_is_copied_not_changed() {
    balanced(|| {
        let model: Vec<i64> = (0..2_000).collect();
        let xs = list(&model);
        let view = ops::slice(xs, 100, 1_100);
        // `xs` keeps the tree alive: the view's root is unique, its tree is
        // shared.
        let pushed = ops::push(view, elem(-1));
        let set = ops::set(pushed, 5, elem(-2));
        let mut expected: Vec<i64> = (100..1_100).collect();
        expected.push(-1);
        expected[5] = -2;
        check(set, &expected);
        check(xs, &model);
        release(set);
        release(xs);
    });
}

#[test]
fn push_and_set_are_in_place_at_count_one_and_copy_when_shared() {
    balanced(|| {
        let mut xs = list(&[]);
        let mut model = Vec::new();
        // The root changes once, when the list outgrows one leaf and
        // moves to a big root.
        let mut roots = Vec::new();
        for v in 0..5_000 {
            xs = ops::push(xs, elem(v));
            model.push(v);
            if roots.last() != Some(&xs) {
                roots.push(xs);
            }
            assert_eq!(xs.big().is_some(), model.len() > M, "{}", model.len());
        }
        assert_eq!(roots.len(), 2, "push at count one keeps the root");
        check(xs, &model);
        // A unique leaf is updated where it is.
        let before = Node::word(xs.view().tree.unwrap());
        xs = ops::set(xs, 4_000, elem(-4));
        model[4_000] = -4;
        assert_eq!(
            xs.view().tree.unwrap().word(),
            before,
            "set at count one keeps the tree"
        );
        // Shared: the copy changes, the original does not.
        dup_word(xs.word());
        let copy = ops::set(xs, 10, elem(-10));
        assert_ne!(copy, xs);
        let mut copied = model.clone();
        copied[10] = -10;
        check(copy, &copied);
        check(xs, &model);
        dup_word(xs.word());
        let pushed = ops::push(xs, elem(7));
        assert_ne!(pushed, xs);
        copied = model.clone();
        copied.push(7);
        check(pushed, &copied);
        check(xs, &model);
        for list in [copy, pushed, xs] {
            release(list);
        }
    });
}

#[test]
fn prepend_is_in_place_at_count_one_and_copies_when_shared() {
    balanced(|| {
        let n = sized(20_000, 2_000);
        let mut xs = ops::prepend(list(&[]), elem(n));
        // The root changes once, when the list outgrows one leaf and
        // moves to a big root.
        let mut roots = vec![xs];
        let mut model = vec![n];
        let before = live();
        for v in (0..n).rev() {
            xs = ops::prepend(xs, elem(v));
            model.insert(0, v);
            if roots.last() != Some(&xs) {
                roots.push(xs);
            }
            assert_eq!(xs.big().is_some(), model.len() > M, "{}", model.len());
        }
        assert_eq!(roots.len(), 2, "prepend at count one keeps the root");
        check(xs, &model);
        // Elements that are strings are a third of the objects; the tree
        // adds about one leaf per 32 elements and few branches.
        let strings = (0..n).filter(|v| v % 3 == 0).count() as i64;
        let nodes = live() - before - strings;
        assert!(
            nodes <= n / 32 + n / 512 + 8,
            "{nodes} nodes for {n} elements"
        );
        assert!(height(xs) <= 3, "height {}", height(xs));
        dup_word(xs.word());
        let other = ops::prepend(xs, elem(-1));
        assert_ne!(other, xs);
        check(xs, &model);
        model.insert(0, -1);
        check(other, &model);
        release(other);
        release(xs);
    });
}

#[test]
fn appending_many_small_lists_keeps_the_tree_shallow() {
    balanced(|| {
        let mut acc = list(&[]);
        let mut model = Vec::new();
        for n in 0..sized(3_000, 300) {
            let len = (n % 7) as usize;
            let piece: Vec<i64> = (0..len as i64).map(|k| n * 10 + k).collect();
            let other = list(&piece);
            acc = ops::append(acc, other);
            release(other);
            model.extend(piece);
        }
        check(acc, &model);
        // ~9,000 elements: three levels when full, a little slack allowed.
        assert!(height(acc) <= 4, "height {}", height(acc));
        // Prepending element by element too.
        for v in 0..sized(1_000, 100) {
            acc = ops::prepend(acc, elem(-v));
            model.insert(0, -v);
        }
        check(acc, &model);
        assert!(height(acc) <= 4, "height {}", height(acc));
        release(acc);
    });
}

#[test]
fn appending_a_list_to_itself() {
    balanced(|| {
        let model: Vec<i64> = (0..100).collect();
        let xs = list(&model);
        // The helper's `a` owned, `b` borrowed, and the same object.
        // SAFETY: a live list; the caller's reference is given up.
        let joined =
            root(unsafe { cheby_rt_list_append(std::ptr::null_mut(), xs.word(), xs.word()) });
        let doubled: Vec<i64> = model.iter().chain(&model).copied().collect();
        check(joined, &doubled);
        release(joined);
    });
}

#[test]
fn iteration_starts_inside_the_tree_and_from_iter_builds_lists() {
    balanced(|| {
        let model: Vec<i64> = (0..10_000).collect();
        let xs = list(&model);
        let view = ops::slice(xs, 1_234, 9_876);
        // SAFETY: a live list.
        let it = unsafe { iter(view.word()) };
        assert_eq!(it.len(), 9_876 - 1_234);
        assert_eq!(it.map(value).collect::<Vec<_>>(), &model[1_234..9_876]);
        // The iterator holds the list: it outlives the caller's reference.
        // SAFETY: a live list.
        let it = unsafe { iter(view.word()) };
        release(view);
        assert_eq!(it.map(value).sum::<i64>(), model[1_234..9_876].iter().sum());
        release(xs);
    });
}

#[test]
fn freeing_a_million_elements_uses_no_stack() {
    // A small stack: recursion over nodes or elements would overflow it.
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let before = live();
            let n = sized(1_000_000, 1_000);
            let xs = from_iter((0..n).map(|v| abi::tag_int(v).unwrap()));
            let ys = ops::slice(root(xs), 10, n as usize - 10);
            // SAFETY: a live list.
            assert_eq!(unsafe { super::length(xs) }, n as usize);
            release(root(xs));
            release(ys);
            assert_eq!(live(), before);
        })
        .unwrap();
    handle.join().unwrap();
}

// ---------------------------------------------------------------------
// The C entry points and their ownership

/// What an `@external` wrapper does: owns the argument it passes, calls
/// the kernel with it borrowed, and drops it after the call.
fn as_wrapper(xs: Root, call: impl FnOnce(Word) -> Word) -> Root {
    let result = call(xs.word());
    release(xs);
    root(result)
}

#[test]
fn helpers_follow_the_ownership_of_plan_4_1() {
    balanced(|| {
        let null = std::ptr::null_mut();
        // SAFETY (every block below): live lists and elements with the
        // ownership each helper documents.
        // SAFETY: as above.
        let xs = unsafe { cheby_rt_list_push(null, empty(), elem(1)) };
        // SAFETY: as above.
        let xs = unsafe { cheby_rt_list_push(null, xs, elem(2)) };
        // SAFETY: as above.
        let xs = unsafe { cheby_rt_list_push(null, xs, elem(3)) };
        check(root(xs), &[1, 2, 3]);
        // SAFETY: as above.
        assert_eq!(unsafe { cheby_rt_list_length(xs) }, 3);
        // SAFETY: as above.
        assert_eq!(unsafe { cheby_rt_list_length(empty()) }, 0);
        // SAFETY: as above.
        let second = unsafe { cheby_rt_list_get(xs, 2) };
        assert_eq!(value(second), 3);
        drop_word(second);
        // SAFETY: as above.
        let rest = unsafe { cheby_rt_list_slice(null, xs, 1, 3) };
        check(root(rest), &[2, 3]);
        // SAFETY: as above.
        let joined = unsafe { cheby_rt_list_append(null, rest, xs) };
        check(root(joined), &[2, 3, 1, 2, 3]);
        check(root(xs), &[1, 2, 3]);
        release(root(joined));
        release(root(xs));
    });
}

/// `cheby_rt_list_slice_owned` changes a unique root in place and leaves a
/// shared one alone; the stats counters see which path each update took.
#[test]
fn owned_slices_reuse_a_unique_root() {
    use crate::stats::Event;
    crate::stats::count_events();
    balanced(|| {
        let domain = crate::alloc::current_domain();
        let count = |event| domain.stats().count(event);
        let null = std::ptr::null_mut();
        let xs = list(&[1, 2, 3, 4]);
        let (in_place, copied) = (
            count(Event::ListUpdateInPlace),
            count(Event::ListUpdateCopied),
        );
        // SAFETY: a live list, given up.
        let rest = unsafe { cheby_rt_list_slice_owned(null, xs.word(), 1, 4) };
        assert_eq!(rest, xs.word(), "a unique root is reused");
        check(root(rest), &[2, 3, 4]);
        assert_eq!(count(Event::ListUpdateInPlace), in_place + 1);
        // A shared list keeps its view; the slice is a new root.
        dup_word(rest);
        // SAFETY: as above; the test keeps its other reference.
        let tail = unsafe { cheby_rt_list_slice_owned(null, rest, 2, 9) };
        assert_ne!(tail, rest);
        check(root(tail), &[4]);
        check(root(rest), &[2, 3, 4]);
        assert_eq!(count(Event::ListUpdateCopied), copied + 1);
        // The whole list is passed through; an empty slice is the static
        // empty list.
        // SAFETY: as above.
        let same = unsafe { cheby_rt_list_slice_owned(null, tail, 0, 1) };
        assert_eq!(same, tail);
        // SAFETY: as above.
        let none = unsafe { cheby_rt_list_slice_owned(null, same, 1, 1) };
        assert_eq!(none, empty());
        // SAFETY: as above.
        let none = unsafe { cheby_rt_list_slice_owned(null, rest, 2, 1) };
        assert_eq!(none, empty());
    });
}

/// An owned slice releases the elements it cuts that only its list holds
/// (D-893), which is what lets a channel close at the last use of a sender
/// walked out of a list (D-205). An element under a node that another list
/// shares lives until the last list sharing it dies. Each case keeps its
/// own reference to element 0 and watches its count.
#[test]
fn owned_slices_release_the_elements_only_they_hold() {
    balanced(|| {
        let null = std::ptr::null_mut();
        // `[x, ..rest]` on a unique list: the cut slot is released in place.
        let xs = list(&[0, 1, 2, 3]);
        let first = ops::get(xs, 0).unwrap();
        dup_word(first);
        assert_eq!(count(first), 2);
        // SAFETY: a live list, given up.
        let rest = root(unsafe { cheby_rt_list_slice_owned(null, xs.word(), 1, 4) });
        assert_eq!(rest, xs, "a unique root is reused");
        assert_eq!(count(first), 1, "the cut element is released");
        assert_eq!(tree::get(rest.view().tree.unwrap(), 0), CLEARED);
        check(rest, &[1, 2, 3]);
        release(rest);
        drop_word(first);

        // A shared list: nothing is copied, and the element stays while
        // the slice shares the tree, even after the other holder is gone.
        let xs = list(&[0, 1, 2, 3]);
        let first = ops::get(xs, 0).unwrap();
        dup_word(first);
        dup_word(xs.word());
        let before = live();
        // SAFETY: as above; the test keeps its other reference.
        let rest = root(unsafe { cheby_rt_list_slice_owned(null, xs.word(), 1, 4) });
        assert_eq!(live() - before, 1, "only a root");
        check(rest, &[1, 2, 3]);
        release(xs);
        assert_eq!(count(first), 2, "the slice still shares the leaf");
        release(rest);
        assert_eq!(count(first), 1);
        drop_word(first);

        // A unique root over a shared node: the slots under it are kept.
        let xs = list(&(0..100).collect::<Vec<_>>());
        let first = ops::get(xs, 0).unwrap();
        dup_word(first);
        let leaf = xs.view().tree.unwrap().child(0).dup();
        let rest = ops::slice_owned(xs, 1, 100);
        assert_eq!(count(first), 2, "the leaf is shared");
        leaf.release();
        release(rest);
        drop_word(first);

        // A cut larger than the in-place limit restructures a unique tree.
        let model: Vec<i64> = (0..2_000).collect();
        let xs = list(&model);
        let first = ops::get(xs, 0).unwrap();
        dup_word(first);
        let rest = ops::slice_owned(xs, 500, 1_500);
        assert_eq!(count(first), 1);
        assert_eq!(rest.view().offset, 0, "the tree holds exactly the view");
        check(rest, &model[500..1_500]);
        release(rest);
        drop_word(first);
    });
}

/// `list::drop`, `list::take` and `list::slice` on a list at count one,
/// whose last reference is the `@external` wrapper's, cut it in place and
/// release what they cut (D-894); on a shared list they are views.
#[test]
fn slicing_kernels_release_what_they_cut_at_count_one() {
    balanced(|| {
        for (start, end) in [(1, 4), (0, 2), (1, 3)] {
            let xs = list(&[0, 1, 2, 3]);
            let first = ops::get(xs, 0).unwrap();
            let last = ops::get(xs, 3).unwrap();
            dup_word(first);
            dup_word(last);
            // SAFETY: a live list, borrowed; the test plays the wrapper.
            let cut = root(unsafe { cheby_list_slice(xs.word(), start, end) });
            assert_eq!(cut, xs, "cut in place");
            release(xs);
            let model: Vec<i64> = (start..end).collect();
            check(cut, &model);
            // The test's own reference, and the list's if it kept the element.
            let kept = |at: i64| i32::from(start <= at && at < end) + 1;
            assert_eq!(count(first), kept(0));
            assert_eq!(count(last), kept(3));
            release(cut);
            drop_word(first);
            drop_word(last);
        }
        let xs = list(&[0, 1, 2, 3]);
        let first = ops::get(xs, 0).unwrap();
        dup_word(first);
        // SAFETY: as above.
        let tail = root(unsafe { cheby_list_drop(xs.word(), 1) });
        // SAFETY: as above.
        let head = root(unsafe { cheby_list_take(tail.word(), 2) });
        release(xs);
        assert_eq!(count(first), 1, "`drop` released it");
        check(tail, &[1, 2, 3]);
        check(head, &[1, 2]);
        release(tail);
        release(head);
        drop_word(first);
        // `split_at` at count one: the back half reuses the root, and both
        // halves keep their elements.
        let xs = list(&[0, 1, 2, 3, 4, 5, 6]);
        let first = ops::get(xs, 0).unwrap();
        dup_word(first);
        // SAFETY: as above.
        let pair = unsafe { cheby_list_split_at(xs.word(), 2) };
        release(xs);
        // SAFETY: a live tuple.
        let parts = unsafe { crate::values::read_tuple(pair) };
        assert_eq!(parts[1], xs.word(), "the back half reuses the root");
        check(root(parts[0]), &[0, 1]);
        check(root(parts[1]), &[2, 3, 4, 5, 6]);
        assert_eq!(count(first), 2, "the front half keeps it");
        drop_word(pair);
        drop_word(first);
        // A shared list stays whole: the slice is a new view.
        let xs = list(&[0, 1, 2, 3]);
        let first = ops::get(xs, 0).unwrap();
        dup_word(first);
        dup_word(xs.word());
        // SAFETY: as above.
        let tail = root(unsafe { cheby_list_drop(xs.word(), 1) });
        assert_ne!(tail, xs);
        release(xs);
        check(xs, &[0, 1, 2, 3]);
        release(xs);
        assert_eq!(count(first), 2, "the view still shares the leaf");
        release(tail);
        drop_word(first);
    });
}

/// A push onto a unique list is counted as in place, onto a shared one as
/// copied, and onto the empty list as neither.
#[test]
fn pushes_are_counted_by_path() {
    use crate::stats::Event;
    crate::stats::count_events();
    balanced(|| {
        let domain = crate::alloc::current_domain();
        let count = |event| domain.stats().count(event);
        let (in_place, copied) = (count(Event::ListPushInPlace), count(Event::ListPushCopied));
        let xs = ops::push(root(empty()), elem(1));
        let xs = ops::push(xs, elem(2));
        assert_eq!(count(Event::ListPushInPlace), in_place + 1);
        dup_word(xs.word());
        let ys = ops::push(xs, elem(3));
        assert_eq!(count(Event::ListPushCopied), copied + 1);
        check(xs, &[1, 2]);
        check(ys, &[1, 2, 3]);
        release(xs);
        release(ys);
    });
}

#[test]
fn kernels_borrow_and_update_in_place_at_count_one() {
    balanced(|| {
        let xs = list(&[1, 2, 3]);
        // Unique: the wrapper's reference is the only one.
        // SAFETY (every kernel call): live borrowed arguments.
        // `list::push` and `list::prepend` are the helpers themselves,
        // which own their arguments.
        let null = std::ptr::null_mut();
        // SAFETY: a live list and element, given up.
        let pushed = root(unsafe { cheby_rt_list_push(null, xs.word(), elem(4)) });
        assert_eq!(pushed, xs, "pushed in place");
        check(pushed, &[1, 2, 3, 4]);
        // SAFETY: as above.
        let set = as_wrapper(pushed, |w| unsafe {
            cheby_list_set(w, 0, abi::tag_int(10).unwrap())
        });
        assert_eq!(set, xs);
        check(set, &[10, 2, 3, 4]);
        // SAFETY: a live list and element, given up.
        let prepended =
            root(unsafe { cheby_rt_list_prepend(null, set.word(), abi::tag_int(0).unwrap()) });
        assert_eq!(prepended, xs);
        check(prepended, &[0, 10, 2, 3, 4]);
        // Shared: the argument is left alone.
        dup_word(prepended.word());
        // SAFETY: a live list and element, given up.
        let other =
            root(unsafe { cheby_rt_list_push(null, prepended.word(), abi::tag_int(5).unwrap()) });
        assert_ne!(other, prepended);
        check(other, &[0, 10, 2, 3, 4, 5]);
        check(prepended, &[0, 10, 2, 3, 4]);
        // Appending a list to itself through the kernel.
        dup_word(prepended.word());
        // SAFETY: as above.
        let doubled = as_wrapper(prepended, |w| unsafe { cheby_list_append(w, w) });
        check(doubled, &[0, 10, 2, 3, 4, 0, 10, 2, 3, 4]);
        check(prepended, &[0, 10, 2, 3, 4]);
        for list in [other, doubled, prepended] {
            release(list);
        }
    });
}

#[test]
fn kernels_read_and_cut_with_clamping() {
    balanced(|| {
        let xs = list(&[10, 20, 30, 40]);
        let word = xs.word();
        // The test keeps using `xs` after each call, so it holds a second
        // reference, as a caller that is not the list's last user does: at
        // count one, the slicing kernels would cut it in place (D-894).
        dup_word(word);
        // SAFETY (every kernel call): live borrowed arguments.
        // SAFETY: as above.
        unsafe {
            assert_eq!(cheby_list_length(word), 4);
            assert_eq!(cheby_list_length(empty()), 0);
            assert_eq!(option_value(cheby_list_get(word, 3)), Some(40));
            for index in [4, -1, i64::MIN] {
                assert_eq!(option_value(cheby_list_get(word, index)), None);
            }
            for (start, end, expected) in [
                (1, 3, &[20, 30][..]),
                (-5, 2, &[10, 20]),
                (2, 10, &[30, 40]),
                (3, 1, &[]),
                (0, 4, &[10, 20, 30, 40]),
            ] {
                let sliced = root(cheby_list_slice(word, start, end));
                check(sliced, expected);
                release(sliced);
            }
            for (count, front, back) in [
                (-1, &[][..], &[10, 20, 30, 40][..]),
                (1, &[10], &[20, 30, 40]),
                (9, &[10, 20, 30, 40], &[]),
            ] {
                let taken = root(cheby_list_take(word, count));
                check(taken, front);
                release(taken);
                let dropped = root(cheby_list_drop(word, count));
                check(dropped, back);
                release(dropped);
                let pair = cheby_list_split_at(word, count);
                let parts = crate::values::read_tuple(pair);
                assert_eq!(parts.len(), 2);
                check(root(parts[0]), front);
                check(root(parts[1]), back);
                drop_word(pair);
            }
            // `set` outside the list returns it unchanged (D-318).
            for index in [4, -1] {
                let unchanged = cheby_list_set(word, index, abi::tag_int(0).unwrap());
                assert_eq!(unchanged, word);
                drop_word(unchanged);
            }
        }
        check(xs, &[10, 20, 30, 40]);
        release(xs);
        release(xs);
    });
}

/// The payload of an owned `Option` word, which is consumed.
fn option_value(option: Word) -> Option<i64> {
    // SAFETY: a live `Option`.
    let result = unsafe { crate::values::read_option(option) }.map(value);
    drop_word(option);
    result
}

#[test]
fn kernels_are_registered_with_their_std_symbols() {
    let mut table = Vec::new();
    super::kernels(&mut table);
    // Registering the kernels registers the layouts too, so the static
    // empty list's layout is known before any list function runs.
    for id in [26, 27, 28, 29] {
        assert!(crate::layout::get(id).is_some(), "layout {id}");
    }
    let names: Vec<_> = table.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names,
        [
            "cheby_list_length",
            "cheby_list_get",
            "cheby_list_append",
            "cheby_list_set",
            "cheby_list_slice",
            "cheby_list_take",
            "cheby_list_drop",
            "cheby_list_split_at",
            "cheby_list_unique",
            "cheby_list_sort_with",
            "cheby_heap_sys_push",
            "cheby_heap_sys_pop",
            "cheby_heap_sys_from_list",
            "cheby_heap_sys_to_list",
        ]
    );
    assert!(table.iter().all(|(_, address)| !address.is_null()));
    assert_eq!(super::COMPLETE, ["list", "heap"]);
}

// ---------------------------------------------------------------------
// Costs (docs/stdlib/list.md, D-300), documented by counting objects

/// Builds a list of `n` tagged elements by pushing at count one.
fn pushed(n: i64) -> Root {
    root(from_iter((0..n).map(|v| abi::tag_int(v).unwrap())))
}

#[test]
fn cost_slices_are_o1_views() {
    balanced(|| {
        let sizes: &[i64] = if cfg!(miri) {
            &[100, 2_000]
        } else {
            &[100, 10_000, 100_000]
        };
        for &n in sizes {
            let xs = pushed(n);
            let before = live();
            let outer = ops::slice(xs, 1, n as usize - 1);
            let inner = ops::slice(outer, 1, n as usize - 3);
            // One root each, whatever the length: the tree is shared.
            assert_eq!(live() - before, 2);
            assert_eq!(outer.view().tree, xs.view().tree);
            assert_eq!(inner.view().tree, xs.view().tree);
            for list in [inner, outer, xs] {
                release(list);
            }
        }
    });
}

/// An owned slice of a unique list writes in place: a walk with
/// `[x, ..rest]` over it allocates nothing and clears each slot it cuts
/// (D-634, D-893).
#[test]
fn cost_owned_slices_of_a_unique_list_allocate_nothing() {
    balanced(|| {
        let n = sized(10_000, 500) as usize;
        let mut xs = pushed(n as i64);
        let before = live();
        for _ in 0..n - 1 {
            xs = ops::slice_owned(xs, 1, usize::MAX);
            assert!(live() <= before, "a step allocated");
        }
        let view = xs.view();
        let tree = view.tree.unwrap();
        for i in 0..view.offset {
            assert_eq!(tree::get(tree, i), CLEARED, "slot {i} was cut");
        }
        release(xs);
    });
}

#[test]
fn cost_push_at_count_one_is_amortized_o1() {
    balanced(|| {
        let n = sized(100_000, 1_000) as usize;
        let before = live();
        let xs = pushed(n as i64);
        // Every push reused the root and wrote along the right edge; the
        // objects left are the full leaves and the branches above them:
        // n/32 leaves, n/1024 branches, ... plus the root. No push
        // allocated more than a constant amount: leaves grow by doubling
        // (at most 6 allocations per 32 elements) and branches are created
        // once per 32 children.
        let objects = live() - before;
        let expected = 1 + n / 32 + (n / 32).div_ceil(32) + 8;
        assert!(
            objects <= expected as i64,
            "{objects} objects for {n} elements"
        );
        release(xs);
    });
}

#[test]
fn cost_get_and_set_are_o_log_n() {
    balanced(|| {
        // Under Miri, sizes that still reach three levels (32^2 < 2,000).
        let sizes: &[i64] = if cfg!(miri) {
            &[1_000, 2_000]
        } else {
            &[1_000, 100_000, 1_000_000]
        };
        for &n in sizes {
            let xs = pushed(n);
            // The height is the number of nodes a lookup visits below the
            // root: ceil(log32 n) - 1 for a list built by pushing.
            let h = height(xs);
            let levels = (0..13).find(|&l| 32_i64.pow(l) >= n).unwrap() as usize;
            assert!(h < levels.max(1), "height {h} for {n} elements");
            // A set on a shared list copies the path only: one leaf, one
            // branch per level and the root.
            dup_word(xs.word());
            let before = live();
            let ys = ops::set(xs, n as usize / 2, abi::tag_int(-1).unwrap());
            assert_eq!(live() - before, h as i64 + 2);
            assert_eq!(ops::get(ys, n as usize / 2), abi::tag_int(-1));
            release(ys);
            release(xs);
        }
    });
}

#[test]
fn cost_append_and_prepend_are_o_log_n() {
    balanced(|| {
        let sizes: &[i64] = if cfg!(miri) {
            &[1_000, 2_000]
        } else {
            &[1_000, 100_000]
        };
        for &n in sizes {
            let a = pushed(n);
            let b = pushed(n);
            let h = height(a).max(height(b));
            // Both shared: concatenation copies the seam only. Each level
            // makes at most two branches, plus nodes a repack makes next to
            // the seam (at most 2M per level, rarely).
            dup_word(a.word());
            let before = live();
            let joined = ops::append(a, b);
            let made = live() - before;
            assert!(made <= ((2 * M + 2) * (h + 2)) as i64, "{made} objects");
            assert!(height(joined) <= h + 1);
            dup_word(joined.word());
            let before = live();
            let front = ops::prepend(joined, abi::tag_int(-1).unwrap());
            let made = live() - before;
            assert!(made <= ((2 * M + 2) * (h + 3)) as i64, "{made} objects");
            for list in [front, joined, a, b] {
                release(list);
            }
        }
    });
}

// ---------------------------------------------------------------------
// Property tests against `Vec`

/// One operation on a list and its model.
#[derive(Debug, Clone)]
enum Op {
    Push(i64),
    Prepend(i64),
    Set(usize, i64),
    Append(usize),
    Slice(usize, usize),
    SliceOwned(usize, usize),
    Take(i64),
    Drop(i64),
    SplitAt(i64, bool),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => any::<i64>().prop_map(|v| Op::Push(v % 1_000_000)),
        2 => any::<i64>().prop_map(|v| Op::Prepend(v % 1_000_000)),
        3 => (any::<usize>(), any::<i64>()).prop_map(|(i, v)| Op::Set(i, v % 1_000_000)),
        2 => prop_oneof![0..40_usize, 0..3_000_usize].prop_map(Op::Append),
        2 => (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Op::Slice(a, b)),
        2 => (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Op::SliceOwned(a, b)),
        1 => (-5..200_000_i64).prop_map(Op::Take),
        1 => (-5..200_000_i64).prop_map(Op::Drop),
        1 => ((-5..200_000_i64), any::<bool>()).prop_map(|(n, front)| Op::SplitAt(n, front)),
    ]
}

/// Applies `op` to an owned list (through the kernels where they borrow)
/// and to its model; with `shared`, another reference keeps the old list
/// alive, which must not change.
fn apply(xs: Root, model: &mut Vec<i64>, op: &Op, shared: bool) -> Root {
    let old = shared.then(|| {
        dup_word(xs.word());
        (xs, model.clone())
    });
    let len = model.len();
    let result = match *op {
        Op::Push(v) => {
            model.push(v);
            ops::push(xs, elem(v))
        }
        Op::Prepend(v) => {
            model.insert(0, v);
            // SAFETY: a live list and element, given up.
            root(unsafe { cheby_rt_list_prepend(std::ptr::null_mut(), xs.word(), elem(v)) })
        }
        Op::Set(i, v) => {
            let i = if len == 0 { i } else { i % (len + 1) };
            if i < len {
                model[i] = v;
            }
            ops::set(xs, i, elem(v))
        }
        Op::Append(n) => {
            let start = 1_000_000 + len as i64;
            let piece: Vec<i64> = (start..start + n as i64).collect();
            let other = list(&piece);
            model.extend(&piece);
            // SAFETY: live lists.
            let r = as_wrapper(xs, |w| unsafe { cheby_list_append(w, other.word()) });
            release(other);
            r
        }
        Op::Slice(start, end) => {
            let (start, end) = (start % (len + 2), end % (len + 2));
            let (from, to) = (start.min(len), end.min(len));
            *model = if from < to {
                model[from..to].to_vec()
            } else {
                Vec::new()
            };
            // SAFETY: a live borrowed list.
            as_wrapper(xs, |w| unsafe {
                cheby_list_slice(w, start as i64, end as i64)
            })
        }
        Op::SliceOwned(start, end) => {
            let (start, end) = (start % (len + 2), end % (len + 2));
            let (from, to) = (start.min(len), end.min(len));
            *model = if from < to {
                model[from..to].to_vec()
            } else {
                Vec::new()
            };
            let null = std::ptr::null_mut();
            // SAFETY: a live list, given up.
            root(unsafe { cheby_rt_list_slice_owned(null, xs.word(), start as i64, end as i64) })
        }
        Op::Take(n) => {
            let k = n.clamp(0, len as i64) as usize;
            model.truncate(k);
            // SAFETY: a live borrowed list.
            as_wrapper(xs, |w| unsafe { cheby_list_take(w, n) })
        }
        Op::Drop(n) => {
            let k = n.clamp(0, len as i64) as usize;
            model.drain(..k);
            // SAFETY: a live borrowed list.
            as_wrapper(xs, |w| unsafe { cheby_list_drop(w, n) })
        }
        Op::SplitAt(n, front) => {
            let k = n.clamp(0, len as i64) as usize;
            if front {
                model.truncate(k);
            } else {
                model.drain(..k);
            }
            // SAFETY: a live borrowed list; the pair is owned.
            let pair = unsafe { cheby_list_split_at(xs.word(), n) };
            // SAFETY: a live tuple of two lists.
            let parts = unsafe { crate::values::read_tuple(pair) };
            let part = parts[usize::from(!front)];
            dup_word(part);
            drop_word(pair);
            release(xs);
            root(part)
        }
    };
    if let Some((old, old_model)) = old {
        check(old, &old_model);
        release(old);
    }
    result
}

proptest! {
    #![proptest_config(ProptestConfig { cases: miri_cases(48), ..ProptestConfig::default() })]

    /// Every operation against `Vec`, on lists up to 100,000 elements,
    /// including slices of slices, at count one and shared. Under Miri the
    /// lists stay under 3,000 elements, still three levels deep: a case
    /// that drew a list near 100,000 took over two hours there, since every
    /// operation is followed by a full check (D-1664).
    #[test]
    fn operations_match_vec(
        start in prop_oneof![0..40_usize, 0..2_000_usize, 0..sized(100_000, 3_000) as usize],
        ops in prop::collection::vec((op(), any::<bool>()), 1..24),
    ) {
        balanced(|| {
            let mut model: Vec<i64> = (0..start as i64).collect();
            let mut xs = list(&model);
            for (op, shared) in &ops {
                xs = apply(xs, &mut model, op, *shared);
                check(xs, &model);
            }
            release(xs);
        });
    }
}

// ---------------------------------------------------------------------
// The multi-version state machine (plan §6)

/// One step of the state machine over live versions.
#[derive(Debug, Clone)]
enum Step {
    /// Another reference to version `i` becomes a version of its own.
    Share(usize),
    /// Version `i` is dropped.
    Drop(usize),
    Push(usize, i64),
    Set(usize, usize, i64),
    /// A slice of version `i` (borrowed) becomes a new version.
    Slice(usize, usize, usize),
    /// Version `i` (owned) is replaced by its slice (`[x, ..rest]` on a
    /// list that dies at the match).
    SliceOwned(usize, usize, usize),
    /// Version `i` (owned) followed by version `j` (borrowed).
    Append(usize, usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        2 => any::<usize>().prop_map(Step::Share),
        2 => any::<usize>().prop_map(Step::Drop),
        4 => (any::<usize>(), -1_000..1_000_i64).prop_map(|(i, v)| Step::Push(i, v)),
        3 => (any::<usize>(), any::<usize>(), -1_000..1_000_i64)
            .prop_map(|(i, k, v)| Step::Set(i, k, v)),
        3 => (any::<usize>(), any::<usize>(), any::<usize>())
            .prop_map(|(i, a, b)| Step::Slice(i, a, b)),
        2 => (any::<usize>(), any::<usize>(), any::<usize>())
            .prop_map(|(i, a, b)| Step::SliceOwned(i, a, b)),
        2 => (any::<usize>(), any::<usize>()).prop_map(|(i, j)| Step::Append(i, j)),
    ]
}

/// The most versions kept live at once.
const VERSIONS: usize = 6;

proptest! {
    #![proptest_config(ProptestConfig { cases: miri_cases(96), ..ProptestConfig::default() })]

    /// N live versions under random sharing, dropping and updating, each
    /// checked against its own model after every step; the domain returns
    /// to its start. Slices followed by drops of the original make unique
    /// views whose tree reaches past their end, then pushed and set in
    /// place.
    #[test]
    fn versions_stay_independent(
        start in prop_oneof![0..40_usize, 0..3_000_usize],
        steps in prop::collection::vec(step(), 1..60),
    ) {
        balanced(|| {
            let model: Vec<i64> = (0..start as i64).collect();
            let mut versions: Vec<(Root, Vec<i64>)> = vec![(list(&model), model)];
            for step in &steps {
                let n = versions.len();
                match *step {
                    Step::Share(i) if n < VERSIONS => {
                        let (xs, model) = versions[i % n].clone();
                        dup_word(xs.word());
                        versions.push((xs, model));
                    }
                    Step::Drop(i) if n > 1 => {
                        let (xs, _) = versions.swap_remove(i % n);
                        release(xs);
                    }
                    Step::Push(i, v) => {
                        let (xs, model) = &mut versions[i % n];
                        model.push(v);
                        *xs = ops::push(*xs, elem(v));
                    }
                    Step::Set(i, k, v) => {
                        let (xs, model) = &mut versions[i % n];
                        let k = k % (model.len() + 1);
                        if k < model.len() {
                            model[k] = v;
                        }
                        *xs = ops::set(*xs, k, elem(v));
                    }
                    Step::Slice(i, a, b) if n < VERSIONS => {
                        let (xs, model) = &versions[i % n];
                        let len = model.len();
                        let (a, b) = (a % (len + 1), b % (len + 1));
                        let (from, to) = (a.min(b), a.max(b));
                        let sliced = ops::slice(*xs, from, to);
                        let part = model[from..to].to_vec();
                        versions.push((sliced, part));
                    }
                    Step::SliceOwned(i, a, b) => {
                        let (xs, model) = &mut versions[i % n];
                        let len = model.len();
                        let (a, b) = (a % (len + 1), b % (len + 1));
                        let (from, to) = (a.min(b), a.max(b));
                        *model = model[from..to].to_vec();
                        *xs = ops::slice_owned(*xs, from, to);
                    }
                    Step::Append(i, j) => {
                        let (other, other_model) = versions[j % n].clone();
                        let (xs, model) = &mut versions[i % n];
                        model.extend(other_model);
                        *xs = ops::append(*xs, other);
                    }
                    _ => {}
                }
                for (xs, model) in &versions {
                    check(*xs, model);
                }
            }
            for (xs, _) in versions {
                release(xs);
            }
        });
    }
}

#[test]
fn trees_can_be_cut_and_joined_directly() {
    balanced(|| {
        let model: Vec<i64> = (0..5_000).collect();
        let xs = list(&model);
        let tree = xs.view().tree.unwrap().dup();
        let front = tree::take(tree.dup(), 1_000);
        let back = tree::drop_front(tree, 1_000);
        let joined = tree::collapse(tree::concat(back, front));
        let rotated: Vec<i64> = (1_000..5_000).chain(0..1_000).collect();
        let r = Root::new(View {
            tree: Some(joined),
            offset: 0,
            len: 5_000,
        });
        check(r, &rotated);
        check(xs, &model);
        release(r);
        release(xs);
    });
}

// ---------------------------------------------------------------------
// `list::unique`, and equality, hashing and debug text of lists (W3-B)

/// The model of `unique`: the first of each group of equal values, in
/// order.
fn unique_model(model: &[i64]) -> Vec<i64> {
    let mut seen = std::collections::HashSet::new();
    model.iter().copied().filter(|v| seen.insert(*v)).collect()
}

#[test]
fn unique_keeps_the_first_of_each_element() {
    balanced(|| {
        let xs = list(&[3, 1, 3, 2, 1]);
        // SAFETY: the kernel borrows its list.
        let unique = root(unsafe { cheby_list_unique(xs.word()) });
        check(unique, &[3, 1, 2]);
        release(unique);
        // Without repeats, the result is the list itself.
        let distinct = list(&[1, 2, 3]);
        // SAFETY: as above.
        let same = unsafe { cheby_list_unique(distinct.word()) };
        assert_eq!(same, distinct.word());
        drop_word(same);
        // SAFETY: as above.
        let empty_result = unsafe { cheby_list_unique(empty()) };
        assert_eq!(empty_result, empty());
        // Strings equal by contents are repeats, whatever their objects.
        let texts = root(from_iter(["a", "b", "a"].map(new_string)));
        // SAFETY: as above.
        let unique_texts = root(unsafe { cheby_list_unique(texts.word()) });
        // SAFETY: a live list of strings.
        let read: Vec<String> = unsafe { iter(unique_texts.word()) }
            // SAFETY: live strings.
            .map(|word| unsafe { to_rust_string(word) }.unwrap())
            .collect();
        assert_eq!(read, ["a", "b"]);
        for list in [xs, distinct, texts, unique_texts] {
            release(list);
        }
    });
}

#[test]
fn unique_of_a_view_reads_only_the_view() {
    balanced(|| {
        let model: Vec<i64> = (0..200).map(|v| v % 7).collect();
        let xs = list(&model);
        // SAFETY: the kernels borrow their lists.
        let view = root(unsafe { cheby_list_slice(xs.word(), 50, 120) });
        // SAFETY: as above.
        let unique = root(unsafe { cheby_list_unique(view.word()) });
        check(unique, &unique_model(&model[50..120]));
        for list in [xs, view, unique] {
            release(list);
        }
    });
}

/// `unique` of a list holding a function value panics `EqualityOnFunction`
/// (D-233) on the running entry.
unsafe extern "C" fn unique_of_functions(_: *mut crate::ctx::ExecCtx) -> u64 {
    let f = crate::generic::tests::closure(&[]);
    let xs = from_iter([f]);
    // SAFETY: the kernel borrows its list. It panics: its guard sets the
    // flag and returns the sentinel, which goes back to the entry's catch
    // point at once (D-733).
    unsafe { cheby_list_unique(xs) }
}

#[test]
fn unique_panics_on_function_values() {
    let config = crate::entry::EntryConfig::new(crate::entry::EntryMode::Test);
    // SAFETY: a test thunk with the `EntryFn` ABI.
    let outcome = unsafe { crate::entry::run_entry(unique_of_functions, &config) }.unwrap();
    let crate::entry::EntryOutcome::Panicked(report) = outcome else {
        panic!("expected a panic, got {outcome:?}");
    };
    assert_eq!(report.kind, abi::PanicKind::EqualityOnFunction);
}

#[test]
fn lists_compare_hash_and_print_through_their_root_kind() {
    balanced(|| {
        let model: Vec<i64> = (0..1_000).collect();
        let pushed = list(&model);
        let mut prepended = root(empty());
        for &v in model.iter().rev() {
            prepended = ops::prepend(prepended, elem(v));
        }
        // SAFETY: live lists of one type.
        unsafe {
            assert_eq!(
                crate::generic::equal(pushed.word(), prepended.word()),
                Ok(true)
            );
            assert_eq!(
                crate::generic::hash_with_seed(pushed.word(), 7),
                crate::generic::hash_with_seed(prepended.word(), 7)
            );
            let text = crate::generic::debug_string(pushed.word());
            assert!(text.starts_with("[\"0\", 1, 2, \"3\", "), "{text}");
            assert!(text.ends_with(", 998, \"999\"]"), "{text}");
        }
        let shorter = list(&model[..999]);
        // SAFETY: as above.
        unsafe {
            assert_eq!(
                crate::generic::equal(pushed.word(), shorter.word()),
                Ok(false)
            );
            assert_eq!(crate::generic::debug_string(empty()), "[]");
        }
        // A root and a big root are two layouts of one type of value.
        let longer: Vec<i64> = (0..1_001).collect();
        let whole = list(&longer);
        let view = ops::slice(whole, 0, 1_000);
        assert!(pushed.big().is_some() && view.big().is_none());
        // SAFETY: as above.
        unsafe {
            for (a, b) in [(pushed, view), (view, pushed)] {
                assert_eq!(crate::generic::equal(a.word(), b.word()), Ok(true));
            }
            assert_eq!(crate::generic::equal(whole.word(), view.word()), Ok(false));
            assert_eq!(
                crate::generic::hash_with_seed(pushed.word(), 7),
                crate::generic::hash_with_seed(view.word(), 7)
            );
            assert_eq!(
                crate::generic::debug_string(pushed.word()),
                crate::generic::debug_string(view.word())
            );
        }
        for list in [pushed, prepended, shorter, whole, view] {
            release(list);
        }
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(miri_cases(64)))]

    #[test]
    fn unique_matches_the_model(model in prop::collection::vec(0_i64..40, 0..300)) {
        balanced(|| {
            let xs = list(&model);
            // SAFETY: the kernel borrows its list.
            let unique = root(unsafe { cheby_list_unique(xs.word()) });
            check(unique, &unique_model(&model));
            release(unique);
            release(xs);
        });
    }
}

// ---------------------------------------------------------------------
// A system refusal in the middle of an in-place update
// (D-771)

/// `main`'s thunk: fills a unique list's first leaf in place, then pushes
/// once more with the next system allocation refused. The push has taken
/// the list over (D-738's preflight passed: there is no budget), so the
/// refusal stops the update halfway and the list in flight leaks. The
/// helper's guard sets the flag and returns its sentinel (D-733), and the
/// thunk returns at once.
unsafe extern "C" fn pushes_until_the_system_refuses(ctx: *mut crate::ctx::ExecCtx) -> u64 {
    let mut xs = empty();
    for v in 0..M {
        // SAFETY: `ctx` is the running entry's; `xs` is a live list owned
        // here and given up, the element a tagged integer.
        xs = unsafe { cheby_rt_list_push(ctx, xs, abi::tag_int(v as i64).unwrap()) };
    }
    crate::alloc::refuse_next_system_allocation();
    // SAFETY: as above. The sentinel goes back to the entry's catch point.
    unsafe { cheby_rt_list_push(ctx, xs, abi::tag_int(M as i64).unwrap()) }
}

/// D-771: an out-of-memory panic caused by a refusal of
/// the system allocator marks the build's domain, and `run_main` exits 101
/// without the leak check, which would have found the list in flight and
/// exited 102, and counts the skip.
// @decisions: D-771
#[test]
#[cfg_attr(windows, ignore = "fibers on Windows are M6 (D-545, D-714)")]
#[cfg_attr(miri, ignore = "runs an entry thread")]
fn system_refusal_skips_the_leak_check_and_exits_101() {
    let _guard = crate::alloc::tests::serial();
    let domain = crate::alloc::Domain::new();
    let config = crate::entry::RunConfig {
        domain: std::sync::Arc::clone(&domain),
        threads: Some(1),
        ..crate::entry::RunConfig::default()
    };
    // SAFETY: a test thunk with the `EntryFn` ABI whose code is static.
    let status = unsafe { crate::entry::run_main(pushes_until_the_system_refuses, config) };
    assert_eq!(status.unwrap(), abi::status::PANIC);
    assert!(domain.system_refused());
    if crate::alloc::LEAK_CHECK_ENABLED {
        assert!(domain.live_objects() > 0, "the update in flight leaked");
        assert_eq!(domain.stats().leak_checks_skipped(), 1);
    }
}

/// The refusal hook refuses on the thread that armed it, and only once:
/// the domain is marked, and the next request is served.
#[test]
#[cfg_attr(miri, ignore = "runs an entry thread")]
fn system_refusal_is_one_request_of_the_arming_thread() {
    // The hook arms one thread of the process at a time.
    let _guard = crate::alloc::tests::serial();
    let domain = crate::alloc::Domain::new();
    let config = crate::entry::EntryConfig {
        domain: std::sync::Arc::clone(&domain),
        ..crate::entry::EntryConfig::new(crate::entry::EntryMode::Test)
    };
    let task = || {
        // Armed for this thread: another thread's request is served.
        crate::alloc::refuse_next_system_allocation();
        let other = std::thread::spawn(|| from_iter([abi::tag_int(1).unwrap()]))
            .join()
            .unwrap();
        drop_word(other);
        let _ = from_iter([abi::tag_int(2).unwrap()]);
        0
    };
    // SAFETY: the task handles only words it makes.
    let outcome = unsafe { crate::entry::run_task(&config, task) }.unwrap();
    let crate::entry::EntryOutcome::Panicked(report) = outcome else {
        panic!("expected a panic, got {outcome:?}");
    };
    assert_eq!(report.message, crate::alloc::OUT_OF_MEMORY);
    assert!(domain.system_refused());
    // Disarmed: the next request on this thread is served.
    let served = from_iter([abi::tag_int(3).unwrap()]);
    drop_word(served);
}

/// `cheby_rt_list_uncons` gives the element, dup'd, and the view that
/// `cheby_rt_list_get` and `cheby_rt_list_slice` give, and leaves the
/// borrowed list as it was (D-909).
#[test]
fn borrowed_uncons_matches_get_and_slice() {
    balanced(|| {
        let null = std::ptr::null_mut();
        for n in [1_i64, 2, 33, 1100] {
            let model: Vec<i64> = (0..n).collect();
            let xs = list(&model);
            for (at, start, end) in [(0, 1, n), (n - 1, 0, n - 1), (0, 1, n - 1)] {
                let mut head: Word = 0;
                // SAFETY: a live list, borrowed; `head` is writable.
                let rest =
                    unsafe { cheby_rt_list_uncons(null, xs.word(), at, start, end, &raw mut head) };
                assert_eq!(value(head), at, "n {n} at {at}");
                drop_word(head);
                let rest = root(rest);
                check(
                    rest,
                    &model[clamped(start, n)..clamped(end, n).max(clamped(start, n))],
                );
                release(rest);
                check(xs, &model);
            }
            release(xs);
        }
    });
}

/// Whether `uncons_matches_get_and_owned_slice` checks the whole rest at
/// length `len`: always, but under Miri only near the ends, near the edge
/// of a level of `M` or `M * M`, and at every 64th length.
fn thorough(len: usize) -> bool {
    let near = |edge: usize| len.abs_diff(edge) <= 2;
    !cfg!(miri) || len <= 40 || near(M) || near(M * M) || len.is_multiple_of(64)
}

/// A bound of `0..=n`, as the helpers clamp them.
fn clamped(i: i64, n: i64) -> usize {
    usize::try_from(i.clamp(0, n)).unwrap()
}

/// `cheby_rt_list_uncons_owned` gives the element and the rest
/// that `cheby_rt_list_get` and `cheby_rt_list_slice_owned` give, front and
/// back, on unique and shared lists of one to three levels: it moves the
/// element out of a unique path (count unchanged, slot cleared) and dups it
/// under a shared one, and every walk balances. Under Miri the whole rest
/// is checked only near the ends, near a level's edge and at every 64th
/// step, since a check after every step is quadratic in the length and
/// took most of two hours there (D-1664); the element is checked at every
/// step.
#[test]
fn uncons_matches_get_and_owned_slice() {
    balanced(|| {
        let null = std::ptr::null_mut();
        for n in [1_i64, 2, 3, 33, 40, 1100] {
            for shared in [false, true] {
                for front in [true, false] {
                    let model: Vec<i64> = (0..n).collect();
                    let mut xs = list(&model);
                    let keep = shared.then(|| {
                        dup_word(xs.word());
                        xs
                    });
                    let mut left = model.clone();
                    while !left.is_empty() {
                        let len = left.len() as i64;
                        let (at, start, end) = if front {
                            (0, 1, len)
                        } else {
                            (len - 1, 0, len - 1)
                        };
                        let mut head: Word = 0;
                        // SAFETY: a live list, given up; `head` is writable.
                        let rest = unsafe {
                            cheby_rt_list_uncons_owned(
                                null,
                                xs.word(),
                                at,
                                start,
                                end,
                                &raw mut head,
                            )
                        };
                        let want = if front {
                            left.remove(0)
                        } else {
                            left.pop().unwrap()
                        };
                        assert_eq!(value(head), want, "n {n} shared {shared} front {front}");
                        drop_word(head);
                        xs = root(rest);
                        if thorough(left.len()) {
                            check(xs, &left);
                        }
                    }
                    release(xs);
                    if let Some(original) = keep {
                        check(original, &model);
                        release(original);
                    }
                }
            }
        }
    });
}

// ---------------------------------------------------------------------
// The ends of a list: big roots and their head and tail leaves

/// Checks a borrowed list against its model without folding a big root's
/// leaves into its tree: the length and `get`, on every index of a short
/// list and a sample of a long one.
fn peek(list: Root, model: &[i64]) {
    assert_eq!(ops::len(list), model.len());
    let step = (model.len() / 97).max(1);
    for i in (0..model.len()).step_by(step) {
        assert_eq!(ops::get(list, i).map(value), Some(model[i]), "get({i})");
    }
    if let Some(&last) = model.last() {
        assert_eq!(ops::get(list, model.len() - 1).map(value), Some(last));
    }
    assert_eq!(ops::get(list, model.len()), None);
}

/// Whether a list has a head or a tail leaf outside its tree.
fn buffered(list: Root) -> bool {
    list.big().is_some_and(super::node::Big::has_buffers)
}

/// A pattern step on an owned list: its first (`front`) or last element
/// and the rest.
fn step_owned(xs: Root, front: bool) -> (Word, Root) {
    let len = ops::len(xs) as i64;
    let (at, start, end) = if front {
        (0, 1, len)
    } else {
        (len - 1, 0, len - 1)
    };
    let mut head: Word = 0;
    // SAFETY: a live list, given up; `head` is writable.
    let rest = unsafe {
        cheby_rt_list_uncons_owned(
            std::ptr::null_mut(),
            xs.word(),
            at,
            start,
            end,
            &raw mut head,
        )
    };
    (head, root(rest))
}

#[test]
fn a_list_of_one_leaf_needs_no_big_root() {
    balanced(|| {
        // Pushes, prepends and steps from both ends, in any mix, keep the
        // first root of a list that stays at three quarters of a leaf or
        // less: its elements move within the leaf when the free slots
        // are at the wrong end.
        let mut xs = ops::push(list(&[]), elem(0));
        let first = xs;
        let mut model = vec![0];
        for round in 0..200_i64 {
            while model.len() < M * 3 / 4 {
                let v = round * 100 + model.len() as i64;
                if v % 2 == 0 {
                    xs = ops::push(xs, elem(v));
                    model.push(v);
                } else {
                    xs = ops::prepend(xs, elem(v));
                    model.insert(0, v);
                }
            }
            while model.len() > 1 {
                let front = model.len() % 3 != 0;
                let (head, rest) = step_owned(xs, front);
                let want = if front {
                    model.remove(0)
                } else {
                    model.pop().unwrap()
                };
                assert_eq!(value(head), want);
                drop_word(head);
                xs = rest;
            }
            assert_eq!(xs, first, "round {round}");
            assert!(xs.big().is_none());
            check(xs, &model);
        }
        release(xs);
    });
}

#[test]
fn a_list_that_outgrows_its_leaf_moves_to_a_big_root() {
    balanced(|| {
        for prepend in [false, true] {
            let model: Vec<i64> = (0..M as i64).collect();
            let xs = list(&model);
            assert!(xs.big().is_none() && xs.is_unique());
            let null = std::ptr::null_mut();
            // SAFETY: a live list and element, given up.
            let grown = root(unsafe {
                if prepend {
                    cheby_rt_list_prepend(null, xs.word(), elem(-3))
                } else {
                    cheby_rt_list_push(null, xs.word(), elem(-3))
                }
            });
            // The root was freed, which `balanced` checks, and the list
            // is under another one.
            assert_ne!(grown, xs);
            assert!(grown.big().is_some() && grown.is_unique());
            let mut expected = model;
            if prepend {
                expected.insert(0, -3);
            } else {
                expected.push(-3);
            }
            peek(grown, &expected);
            check(grown, &expected);
            release(grown);
        }
    });
}

#[test]
fn a_big_root_reads_its_leaves_where_they_are_and_folds_them_for_a_view() {
    balanced(|| {
        let mut model: Vec<i64> = (0..40).collect();
        let mut xs = list(&model);
        for v in 40..100 {
            xs = ops::push(xs, elem(v));
            model.push(v);
        }
        for _ in 0..5 {
            let (head, rest) = step_owned(xs, true);
            assert_eq!(value(head), model.remove(0));
            drop_word(head);
            xs = rest;
        }
        let big = xs.big().expect("a list of more than a leaf");
        assert!(big.head().is_some() && big.tail().is_some());
        // `get` leaves the leaves alone.
        peek(xs, &model);
        assert!(buffered(xs));
        // A second reference on the same fiber sees the same list, and a
        // view folds the leaves into the tree for both.
        dup_word(xs.word());
        let sliced = ops::slice(xs, 10, 20);
        assert!(!buffered(xs));
        check(sliced, &model[10..20]);
        check(xs, &model);
        release(sliced);
        release(xs);
        release(xs);
    });
}

#[test]
fn sharing_a_list_with_another_fiber_folds_its_leaves() {
    balanced(|| {
        let mut model: Vec<i64> = (0..40).collect();
        let mut xs = list(&model);
        for v in 40..70 {
            xs = ops::push(xs, elem(v));
            model.push(v);
        }
        assert!(buffered(xs));
        // Inside another value, as a spawn or a send finds it.
        let pair = crate::values::tuple(&[xs.word(), abi::tag_int(1).unwrap()]);
        // SAFETY: a live value only this thread uses.
        unsafe { crate::rc::mark_shared(pair) };
        assert!(!buffered(xs));
        assert!(count(xs.word()) < 0, "the root is shared");
        check(xs, &model);
        // A shared list is never written: a push copies.
        dup_word(xs.word());
        let pushed = ops::push(xs, elem(70));
        assert_ne!(pushed, xs);
        check(xs, &model);
        model.push(70);
        check(pushed, &model);
        release(pushed);
        drop_word(pair);
    });
}

#[test]
fn steps_from_either_end_move_the_element_out_of_a_list_only_they_hold() {
    balanced(|| {
        for n in [5_i64, 40, 100, 1_100] {
            for front in [true, false] {
                // Every element a string, so each has a count.
                let mut left: Vec<i64> = (0..n).map(|v| v * 3).collect();
                let mut xs = list(&left);
                while left.len() > 1 {
                    let (head, rest) = step_owned(xs, front);
                    let want = if front {
                        left.remove(0)
                    } else {
                        left.pop().unwrap()
                    };
                    assert_eq!(value(head), want);
                    // The list no longer holds it (D-893, D-909).
                    assert_eq!(count(head), 1, "n {n} front {front} at {}", left.len());
                    drop_word(head);
                    xs = rest;
                }
                check(xs, &left);
                release(xs);
            }
        }
    });
}

#[test]
fn steps_from_either_end_of_a_tree_another_list_holds_leave_it_whole() {
    balanced(|| {
        for n in [5_i64, 40, 100, 1_100] {
            for front in [true, false] {
                let model: Vec<i64> = (0..n).map(|v| v * 3).collect();
                let original = list(&model);
                // A unique root over the tree that `original` holds too.
                let mut xs = ops::slice(original, 1, n as usize - 1);
                let mut left = model[1..n as usize - 1].to_vec();
                while left.len() > 1 {
                    let (head, rest) = step_owned(xs, front);
                    let want = if front {
                        left.remove(0)
                    } else {
                        left.pop().unwrap()
                    };
                    assert_eq!(value(head), want);
                    assert!(count(head) >= 2, "the other list still holds it");
                    drop_word(head);
                    xs = rest;
                    if thorough(left.len()) {
                        peek(xs, &left);
                    }
                }
                check(xs, &left);
                release(xs);
                check(original, &model);
                release(original);
            }
        }
    });
}

#[test]
fn cost_steps_and_pushes_at_the_ends_of_a_long_list_allocate_per_leaf() {
    balanced(|| {
        let n = sized(100_000, 2_000) as usize;
        let mut xs = pushed(n as i64);
        // A walk from the front: one big root at most, and nothing else.
        let before = live();
        let mut most = before;
        for _ in 0..n - 1 {
            let (head, rest) = step_owned(xs, true);
            drop_word(head);
            xs = rest;
            most = most.max(live());
        }
        assert!(most <= before + 1, "a step allocated: {}", most - before);
        release(xs);
        // A queue: pushes at the back, steps from the front. The list
        // stays near 100 elements, and so do its objects.
        let mut xs = pushed(100);
        let before = live();
        for v in 0..n as i64 {
            xs = ops::push(xs, abi::tag_int(v).unwrap());
            let (head, rest) = step_owned(xs, true);
            drop_word(head);
            xs = rest;
            assert!(live() <= before + 8, "{} objects at {v}", live() - before);
        }
        assert_eq!(ops::len(xs), 100);
        release(xs);
    });
}

#[test]
fn a_step_from_the_back_of_a_view_that_ends_early_clears_its_slot() {
    balanced(|| {
        // A unique root over a unique leaf that holds elements past the
        // view's end.
        let original = list(&[0, 3, 6, 9, 12]);
        let xs = ops::slice(original, 0, 4);
        release(original);
        let leaf = xs.view().tree.unwrap();
        assert!(leaf.is_unique() && leaf.slots() == 5);
        let (head, rest) = step_owned(xs, false);
        assert_eq!((value(head), count(head)), (9, 1));
        drop_word(head);
        assert_eq!(rest, xs);
        assert_eq!(leaf.elem(3), CLEARED);
        assert_eq!(leaf.slots(), 5, "the element past the view stays");
        check(rest, &[0, 3, 6]);
        release(rest);
    });
}

#[test]
fn a_step_that_is_not_at_an_end_takes_the_checked_path() {
    balanced(|| {
        for n in [5_i64, 70] {
            let model: Vec<i64> = (0..n).collect();
            let xs = list(&model);
            let mut head: Word = 0;
            // `[_, x, ..rest]`: element 1 and the elements from 2.
            // SAFETY: a live list, given up; `head` is writable.
            let rest = root(unsafe {
                cheby_rt_list_uncons_owned(std::ptr::null_mut(), xs.word(), 1, 2, n, &raw mut head)
            });
            assert_eq!(value(head), 1);
            drop_word(head);
            check(rest, &model[2..]);
            release(rest);
        }
    });
}

/// A walk from the front over a list that another list holds, the shape
/// of a function that walks a list its caller still uses. The first step
/// copies the shared root and the second gives the copy its first leaf,
/// shared. From then on the fast path serves every step until one element
/// is left, the step that uses up a head leaf included: it shares the
/// tree's next leaf in place. Each element is dup'd, and the kept list is
/// unchanged.
#[test]
fn a_walk_over_a_shared_list_stays_on_the_fast_path() {
    balanced(|| {
        for n in [2_i64, 3, 32, 33, 34, 64, 65, 100, sized(1_100, 200)] {
            let model: Vec<i64> = (0..n).collect();
            let original = list(&model);
            dup_word(original.word());
            let mut left = model.clone();
            let mut xs = original;
            for _ in 0..2.min(n - 1) {
                let (head, rest) = step_owned(xs, true);
                assert_eq!(value(head), left.remove(0), "n {n}");
                drop_word(head);
                xs = rest;
            }
            while left.len() > 1 {
                // SAFETY: a live list that only this walk holds.
                let Some(head) = (unsafe { buffers::uncons_front_fast(xs.word()) }) else {
                    panic!("n {n}: the fast path declined {}", left[0]);
                };
                let want = left.remove(0);
                assert_eq!(value(head), want, "n {n}");
                if !abi::is_tagged_int(head) {
                    assert_eq!(count(head), 2, "n {n}: {want} is dup'd, not moved");
                }
                drop_word(head);
                if thorough(left.len()) {
                    peek(xs, &left);
                }
            }
            // The last element is the helper's: the step empties the list.
            // SAFETY: as above.
            assert!(unsafe { buffers::uncons_front_fast(xs.word()) }.is_none());
            let (head, rest) = step_owned(xs, true);
            assert_eq!(value(head), left.remove(0));
            drop_word(head);
            check(rest, &[]);
            release(rest);
            check(original, &model);
            release(original);
        }
    });
}

/// The same walk at the back: a root whose one leaf another list holds
/// gives up its last element with a dup, leaving the leaf as it is.
#[test]
fn a_walk_from_the_back_of_a_shared_leaf_stays_on_the_fast_path() {
    balanced(|| {
        for n in [2_i64, 3, 31, 32] {
            let model: Vec<i64> = (0..n).collect();
            let original = list(&model);
            dup_word(original.word());
            let mut left = model.clone();
            let (head, xs) = step_owned(original, false);
            assert_eq!(Some(value(head)), left.pop());
            drop_word(head);
            while left.len() > 1 {
                // SAFETY: a live list that only this walk holds.
                let Some(head) = (unsafe { buffers::uncons_back_fast(xs.word()) }) else {
                    panic!("n {n}: the fast path declined {left:?}");
                };
                assert_eq!(Some(value(head)), left.pop(), "n {n}");
                drop_word(head);
                peek(xs, &left);
            }
            let (head, rest) = step_owned(xs, false);
            assert_eq!(Some(value(head)), left.pop());
            drop_word(head);
            release(rest);
            check(original, &model);
            release(original);
        }
    });
}

/// A walk over a list whose front only it holds and whose back another
/// list shares: the front leaves holes as the walk takes its leaves out,
/// and the back's leaves are shared, each in turn, with the holes still
/// before them. The shared part is unchanged.
#[test]
fn a_walk_from_unique_leaves_into_shared_ones_keeps_both_right() {
    balanced(|| {
        for (unique, shared) in [(64_i64, 70_i64), (100, 33), (sized(2_000, 300), 200)] {
            let back: Vec<i64> = (unique..unique + shared).collect();
            let kept = list(&back);
            // `append` borrows its second list.
            let front: Vec<i64> = (0..unique).collect();
            let mut xs = ops::append(list(&front), kept);
            let mut left: Vec<i64> = (0..unique + shared).collect();
            let mut saw_holes = false;
            while !left.is_empty() {
                let (head, rest) = step_owned(xs, true);
                assert_eq!(value(head), left.remove(0));
                drop_word(head);
                xs = rest;
                saw_holes |= holey(xs);
                if thorough(left.len()) {
                    peek(xs, &left);
                }
            }
            assert!(saw_holes || unique < 64, "{unique}: no holes");
            release(xs);
            check(kept, &back);
            release(kept);
        }
    });
}

#[test]
fn a_walk_past_the_last_leaf_of_a_shared_tree_lets_the_tree_go() {
    balanced(|| {
        // A unique root over a tree that `original` holds too, with a
        // tail leaf: pushes after the tree's full last leaf.
        let model: Vec<i64> = (0..96).collect();
        let original = list(&model);
        let mut xs = ops::slice(original, 1, 96);
        let mut left = model[1..].to_vec();
        for v in 96..110 {
            xs = ops::push(xs, elem(v));
            left.push(v);
        }
        assert!(xs.big().is_some_and(|big| big.tail().is_some()));
        // Steps from the front share each leaf of the tree in turn; past
        // the last one the list holds the tree no more.
        while left.len() > 10 {
            let (head, rest) = step_owned(xs, true);
            assert_eq!(value(head), left.remove(0));
            drop_word(head);
            xs = rest;
            peek(xs, &left);
        }
        assert!(xs.big().is_some_and(|big| big.pieces().tree.is_none()));
        // The tail leaf fills up and goes into a tree of its own.
        for v in 110..160 {
            xs = ops::push(xs, elem(v));
            left.push(v);
        }
        check(xs, &left);
        release(xs);
        check(original, &model);
        release(original);
    });
}

/// Whether a big root's tree holds holes, read without folding.
fn holey(list: Root) -> bool {
    list.big().is_some_and(|big| {
        let pieces = big.pieces();
        pieces.offset > 0 && pieces.tree.is_some_and(tree::has_holes)
    })
}

#[test]
fn a_walk_from_the_front_leaves_holes_and_frees_each_branch_it_empties() {
    balanced(|| {
        // Three levels of branches, so the walk empties a level-2 branch
        // too; two levels under Miri.
        let n = sized(40_000, 2_200) as usize;
        let mut xs = pushed(n as i64);
        assert_eq!(height(xs), if cfg!(miri) { 2 } else { 3 });
        let mut left: std::collections::VecDeque<i64> = (0..n as i64).collect();
        let before = live();
        let mut taken = 0_usize;
        while left.len() > 1 {
            let (head, rest) = step_owned(xs, true);
            assert_eq!(Some(value(head)), left.pop_front());
            drop_word(head);
            xs = rest;
            taken += 1;
            if taken.is_multiple_of(M) && left.len() > M * M {
                // The used-up leaves are freed, and so is every branch
                // whose leaves are all gone, but the walk allocates
                // nothing. (Near its end the tree's last branches are
                // not full.)
                let leaves = taken / M;
                let level_1 = (leaves + 1) / M;
                let level_2 = (leaves + 1) / (M * M);
                assert_eq!(
                    before - live(),
                    (leaves + level_1 + level_2) as i64,
                    "objects after {taken} steps"
                );
                assert!(xs.big().is_some_and(|big| big.head().is_some()));
            }
            if taken > M && left.len() > 2 * M {
                assert!(holey(xs), "a walk leaves holes, at {taken}");
            }
            if taken.is_multiple_of(997) || left.len() < 3 * M {
                let model: Vec<i64> = left.iter().copied().collect();
                peek(xs, &model);
            }
        }
        check(xs, &[n as i64 - 1]);
        release(xs);
    });
}

#[test]
fn a_walk_takes_a_tree_of_one_leaf_whole() {
    balanced(|| {
        // A full leaf and a tail leaf after it, from pushes at count one.
        let mut xs = ops::push(list(&[]), elem(0));
        for v in 1..40 {
            xs = ops::push(xs, elem(v));
        }
        assert!(
            xs.big()
                .is_some_and(|big| big.pieces().tree.is_some_and(Node::is_leaf))
        );
        let (head, rest) = step_owned(xs, true);
        assert_eq!((value(head), count(head)), (0, 1));
        drop_word(head);
        xs = rest;
        // The leaf is the head leaf now, and the list holds no tree.
        assert!(xs.big().is_some_and(|big| big.pieces().tree.is_none()));
        check(xs, &(1..40).collect::<Vec<_>>());
        release(xs);
    });
}

#[test]
fn a_walk_interleaved_with_pushes_and_folds_keeps_its_elements() {
    balanced(|| {
        let n = sized(3_000, 1_200);
        let mut xs = pushed(n);
        let mut model: std::collections::VecDeque<i64> = (0..n).collect();
        let mut next = n;
        for round in 0_usize..40 {
            // A run of steps from the front, across leaves and branches.
            for _ in 0..=(round * 37) % 1_100 {
                if model.len() < 2 {
                    break;
                }
                let (head, rest) = step_owned(xs, true);
                assert_eq!(Some(value(head)), model.pop_front());
                drop_word(head);
                xs = rest;
            }
            // Pushes through the tail leaf, past the holes.
            for _ in 0..round % 3 * 20 {
                next += 1;
                model.push_back(next);
                // SAFETY: a live list and element, given up.
                xs = root(unsafe {
                    cheby_rt_list_push(std::ptr::null_mut(), xs.word(), elem(next))
                });
            }
            let flat: Vec<i64> = model.iter().copied().collect();
            peek(xs, &flat);
            match round % 4 {
                // A fold closes the holes, and the next walk leaves new
                // ones.
                0 => {
                    check(xs, &flat);
                    assert!(!holey(xs) && !buffered(xs));
                }
                // A prepend and a step from the back fold the head leaf
                // or cut the tree, holes and all.
                1 => {
                    next += 1;
                    model.push_front(next);
                    xs = ops::prepend(xs, elem(next));
                }
                2 => {
                    if model.len() > 1 {
                        let (last, rest) = step_owned(xs, false);
                        assert_eq!(Some(value(last)), model.pop_back());
                        drop_word(last);
                        xs = rest;
                    }
                }
                // Another reference: the next step copies, after a fold.
                _ => {
                    dup_word(xs.word());
                    let kept = xs;
                    if model.len() > 1 {
                        let (head, rest) = step_owned(xs, true);
                        assert_eq!(Some(value(head)), model.pop_front());
                        drop_word(head);
                        xs = rest;
                    }
                    check(kept, &flat);
                    release(kept);
                }
            }
        }
        let flat: Vec<i64> = model.iter().copied().collect();
        check(xs, &flat);
        release(xs);
    });
}

#[test]
fn a_walk_over_a_tree_that_was_shared_cuts_it_before_it_leaves_holes() {
    balanced(|| {
        let n = 400_i64;
        let model: Vec<i64> = (0..n).map(|v| v * 3).collect();
        let original = list(&model);
        // A unique root over the tree `original` holds: steps share its
        // leaves and move the offset past them, three leaves' worth.
        let mut xs = ops::slice(original, 1, n as usize);
        let mut left = model[1..].to_vec();
        for _ in 0..3 * M - 1 {
            let (head, rest) = step_owned(xs, true);
            assert_eq!(value(head), left.remove(0));
            assert!(count(head) >= 2, "the other list still holds it");
            drop_word(head);
            xs = rest;
        }
        assert!(!holey(xs));
        // Now only this list holds the tree, with elements before its
        // offset that are not holes: the next leaf's step cuts them off,
        // and each element then leaves the list with its last reference.
        release(original);
        while left.len() > 1 {
            let (head, rest) = step_owned(xs, true);
            assert_eq!(value(head), left.remove(0));
            assert_eq!(count(head), 1, "at {}", left.len());
            drop_word(head);
            xs = rest;
            if left.len().is_multiple_of(50) {
                peek(xs, &left);
            }
            if left.len() == 200 {
                assert!(holey(xs), "the cut tree is walked with holes");
            }
        }
        check(xs, &left);
        release(xs);
    });
}

/// One step of the state machine over the ends of a list.
#[derive(Debug, Clone)]
enum End {
    /// Pushes through the helper (`true`) or the operation under it.
    Push(bool),
    /// Prepends through the helper (`true`) or the operation under it.
    Prepend(bool),
    /// A pattern step that takes the first (`true`) or last element.
    Take(bool),
    /// Another reference to the list is kept, and must not change.
    Keep,
    /// A kept reference is checked and released.
    Unkeep(usize),
    /// The list becomes a slice of itself; with `true` the list it was
    /// cut from is kept, so the slice's tree is shared.
    Slice(usize, usize, bool),
    /// A view of the list: folds its leaves.
    Fold,
    /// The list is marked shared, as when it is sent to another fiber.
    Share,
}

fn end() -> impl Strategy<Value = (End, usize)> {
    // The long runs walk past whole branches of leaves. Under Miri, where
    // they cost minutes, the walks of the unit tests above stand in.
    let run = prop_oneof![
        3 => 1..4_usize,
        3 => 1..40_usize,
        3 => 1..120_usize,
        1 => 1..sized(1_500, 120) as usize,
    ];
    let step = prop_oneof![
        5 => any::<bool>().prop_map(End::Push),
        3 => any::<bool>().prop_map(End::Prepend),
        6 => any::<bool>().prop_map(End::Take),
        1 => Just(End::Keep),
        1 => any::<usize>().prop_map(End::Unkeep),
        1 => (any::<usize>(), any::<usize>(), any::<bool>())
            .prop_map(|(a, b, keep)| End::Slice(a, b, keep)),
        1 => Just(End::Fold),
        1 => Just(End::Share),
    ];
    (step, run)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: miri_cases(160), ..ProptestConfig::default() })]

    /// Runs of pushes, prepends and pattern steps at both ends against a
    /// model, on unique lists, on lists whose root or tree another
    /// reference holds, and after marking shared. The list is read
    /// without folding its leaves after every operation, and every kept
    /// reference still reads as it did.
    #[test]
    fn ends_match_a_deque(
        start in prop_oneof![0..4_usize, 0..70_usize, 0..sized(3_000, 1_200) as usize],
        steps in prop::collection::vec(end(), 1..30),
    ) {
        balanced(|| {
            let null = std::ptr::null_mut();
            let mut model: Vec<i64> = (0..start as i64).collect();
            let mut xs = list(&model);
            let mut kept: Vec<(Root, Vec<i64>)> = Vec::new();
            let mut next = 1_000_000_i64;
            for (step, run) in &steps {
                for i in 0..*run {
                    match *step {
                        End::Push(helper) => {
                            next += 1;
                            model.push(next);
                            let item = elem(next);
                            xs = if helper {
                                // SAFETY: a live list and element, given up.
                                root(unsafe { cheby_rt_list_push(null, xs.word(), item) })
                            } else {
                                ops::push(xs, item)
                            };
                        }
                        End::Prepend(helper) => {
                            next += 1;
                            model.insert(0, next);
                            let item = elem(next);
                            xs = if helper {
                                // SAFETY: a live list and element, given up.
                                root(unsafe { cheby_rt_list_prepend(null, xs.word(), item) })
                            } else {
                                ops::prepend(xs, item)
                            };
                        }
                        End::Take(front) => {
                            if model.is_empty() {
                                break;
                            }
                            let (head, rest) = step_owned(xs, front);
                            let want = if front { model.remove(0) } else { model.pop().unwrap() };
                            assert_eq!(value(head), want);
                            drop_word(head);
                            xs = rest;
                        }
                        End::Keep => {
                            if kept.len() < 3 {
                                dup_word(xs.word());
                                kept.push((xs, model.clone()));
                            }
                            break;
                        }
                        End::Unkeep(i) => {
                            if !kept.is_empty() {
                                let (old, old_model) = kept.swap_remove(i % kept.len());
                                check(old, &old_model);
                                release(old);
                            }
                            break;
                        }
                        End::Slice(a, b, keep) => {
                            let len = model.len();
                            let (a, b) = (a % (len + 1), b % (len + 1));
                            let (from, to) = (a.min(b), a.max(b));
                            let sliced = ops::slice(xs, from, to);
                            if keep && kept.len() < 3 {
                                kept.push((xs, model.clone()));
                            } else {
                                release(xs);
                            }
                            model = model[from..to].to_vec();
                            xs = sliced;
                            break;
                        }
                        End::Fold => {
                            check(xs, &model);
                            assert!(!buffered(xs) && !holey(xs));
                            break;
                        }
                        End::Share => {
                            // SAFETY: a live value only this thread uses.
                            unsafe { crate::rc::mark_shared(xs.word()) };
                            assert!(!buffered(xs) && !holey(xs));
                            break;
                        }
                    }
                    // Every step of a short run, and a sample of a long one.
                    if i < 120 || i % 61 == 0 {
                        peek(xs, &model);
                    }
                }
                peek(xs, &model);
                for (old, old_model) in &kept {
                    peek(*old, old_model);
                }
            }
            check(xs, &model);
            release(xs);
            for (old, old_model) in kept {
                check(old, &old_model);
                release(old);
            }
        });
    }
}

/// `cheby_rt_list_set` owns its list and its item: in place at count one,
/// a copy when the list is shared, and outside the list, negative indexes
/// included, the list unchanged and the item released (D-318).
#[test]
fn list_set_helper_owns_the_list_and_the_item() {
    balanced(|| {
        let null = std::ptr::null_mut();
        let xs = list(&[0, 1, 2, 3]);
        let set = |xs: Root, index: i64, v: i64| {
            // SAFETY: live owned arguments, given up.
            root(unsafe { cheby_rt_list_set(null, xs.word(), index, elem(v)) })
        };
        let changed = set(xs, 1, 30);
        assert_eq!(changed, xs, "in place");
        check(changed, &[0, 30, 2, 3]);
        let mut xs = changed;
        for index in [-1, 4, i64::MAX, i64::MIN] {
            // A string item, released by the helper.
            let same = set(xs, index, 9);
            assert_eq!(same, xs, "{index}");
            check(same, &[0, 30, 2, 3]);
            xs = same;
        }
        dup_word(xs.word());
        let copy = set(xs, 0, -3);
        assert_ne!(copy, xs);
        check(copy, &[-3, 30, 2, 3]);
        check(xs, &[0, 30, 2, 3]);
        release(copy);
        release(xs);
    });
}
