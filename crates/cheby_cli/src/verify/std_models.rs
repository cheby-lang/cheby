//! The models of the standard library that the prover understands (D-2352,
//! D-2544, D-2545): which functions of std have one, and what kind it is.
//! `encode/models.rs` states them.
//!
//! A wrong model is a false proof, and at the first level the checks it
//! proves leave the builds for every target. So a model says only what holds
//! of every run that returns, on native and on JavaScript, and a function
//! whose model is not certain has none: it keeps its contract, and its
//! result is unknown.
//!
//! Every path of [`models`] has a case in `tests/std_models/cases.rs`, which
//! compares the model with what the function returns on both targets, and
//! pins the function's source. A test fails when a path has none, and when
//! the source of a modelled function changes (D-2940). A change of what a kernel
//! or a model says also raises [`cheby_driver::proofs::ENCODING_VERSION`],
//! since a line's hash covers neither. It covers the Cheby body of a function
//! that a proof reads (D-2966).

use std::collections::BTreeMap;
use std::sync::OnceLock;

/// How the prover understands a function of std.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Model {
    /// Its own Cheby body, read where it is called, with the functions
    /// passed to it in place of its parameters. Its overflow and its panics
    /// are obligations of the call at the strict level (D-2935).
    Body,
    /// `Ok` of the mathematical result when it is in the range of the
    /// type, `Err(Nil)` otherwise.
    Checked(Arith),
    /// The mathematical result modulo two to the width of the type.
    Wrapping(Arith),
    /// A term over its arguments.
    Term(Term),
    /// Its result as an unknown value, with facts about it.
    Facts(Facts),
    /// A higher-order function: what it passes to the function it is given,
    /// and what its result then holds.
    Calls(Calls),
}

/// The mathematical operation of a checked or a wrapping function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arith {
    Add,
    Sub,
    Mul,
    Neg,
    /// A conversion: the number itself.
    Same,
}

/// The functions whose results are terms of the solver's own theories, or
/// one of the unknown functions that stand for a map's or a set's contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Term {
    /// The length of a list, or of the bytes of a `Bytes`.
    Length,
    Get,
    Push,
    Prepend,
    Append,
    Set,
    Slice,
    Take,
    Drop,
    SplitAt,
    /// `bytes::new`.
    NoBytes,
    /// `bytes::from_list` and `bytes::to_list`: the same sequence.
    SameItems,
    TextLength,
    StartsWith,
    EndsWith,
    TextContains,
    TextAdd,
    TextCompare,
    /// `bigint::compare`: the order of the two numbers.
    BigCompare,
    MapSize,
    MapIsEmpty,
    MapGet,
    MapHasKey,
    SetSize,
    SetIsEmpty,
    SetContains,
}

/// The functions of which the prover knows some facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Facts {
    Range,
    Repeat,
    Reverse,
    Enumerate,
    Zip,
    Unique,
    /// The elements of the argument in another order.
    Sorted,
    /// `Some` element of the argument, or `None` for an empty one.
    Extreme,
    MapNew,
    MapFromList,
    MapInsert,
    MapRemove,
    MapPop,
    MapMerge,
    MapKeys,
    MapValues,
    MapToList,
    SetNew,
    SetFromList,
    SetInsert,
    SetRemove,
    SetToList,
    SetUnion,
    SetIntersection,
    SetDifference,
}

/// A higher-order function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Calls {
    /// The collection that its first argument is.
    pub(crate) over: Over,
    pub(crate) passes: Passes,
    pub(crate) result: Outcome,
}

/// A collection whose elements a function passes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Over {
    /// A `List`, or a `Bytes`, which is a sequence of `U8`.
    List,
    Set,
    /// A `Map`, whose key and value are two arguments.
    Map,
}

/// What a function passes to the function it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Passes {
    Element,
    /// An accumulator, which starts as the second argument, then an element.
    Accumulator,
    /// Two elements.
    TwoElements,
    /// `map::upsert`: what the map holds at the key, once.
    AtKey,
}

/// What the result of a higher-order function holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Nothing is known.
    Unknown,
    /// Nothing is known but that an `Err` ends the calls.
    TriedEach,
    /// The last accumulator.
    Folded,
    /// `Ok` of the last accumulator, or an `Err` of the function.
    TryFolded,
    /// Every accumulator after the first.
    Scanned,
    Mapped,
    TryMapped,
    FilterMapped,
    Filtered,
    Partitioned,
    Found,
    FoundMapped,
    Position,
    Any,
    All,
    Counted,
    TakenWhile,
    DroppedWhile,
    SplitWhile,
    Sorted,
    Extreme,
    /// `map::map_values`.
    MappedValues,
    /// `map::upsert`.
    Upserted,
}

/// The integer modules besides `std::int`.
const SIZED: &[&str] = &["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64"];

/// The functions of `std::int` and of every sized module that are read as
/// they are written.
const INT_BODIES: &[&str] = &[
    "compare",
    "min",
    "max",
    "add",
    "sub",
    "mul",
    "div",
    "rem",
    "neg",
    "abs",
    "checked_div",
    "checked_rem",
];

/// The kernels of `std::int` and of every sized module.
const INT_KERNELS: &[(&str, Model)] = &[
    ("checked_add", Model::Checked(Arith::Add)),
    ("checked_sub", Model::Checked(Arith::Sub)),
    ("checked_mul", Model::Checked(Arith::Mul)),
    ("checked_neg", Model::Checked(Arith::Neg)),
    ("wrapping_add", Model::Wrapping(Arith::Add)),
    ("wrapping_sub", Model::Wrapping(Arith::Sub)),
    ("wrapping_mul", Model::Wrapping(Arith::Mul)),
    ("wrapping_neg", Model::Wrapping(Arith::Neg)),
];

/// The other functions that are read as they are written.
const BODIES: &[&str] = &[
    "std::int::clamp",
    "std::int::floor_div",
    "std::int::modulo",
    "std::int::checked_floor_div",
    "std::int::checked_modulo",
    "std::bool::compare",
    "std::string::is_empty",
    "std::bytes::is_empty",
    "std::bytes::get_or",
    "std::bytes::take_last",
    "std::bytes::drop_last",
    "std::list::new",
    "std::list::is_empty",
    "std::list::first",
    "std::list::last",
    "std::list::contains",
    "std::list::get_or",
    "std::list::take_last",
    "std::list::drop_last",
    "std::map::get_or",
    "std::option::then",
    "std::option::map",
    "std::option::flatten",
    "std::option::unwrap_or",
    "std::option::lazy_unwrap_or",
    "std::option::or",
    "std::option::is_some",
    "std::option::is_none",
    "std::option::to_result",
    "std::result::try",
    "std::result::try_with",
    "std::result::map",
    "std::result::map_error",
    "std::result::replace_error",
    "std::result::flatten",
    "std::result::unwrap_or",
    "std::result::lazy_unwrap_or",
    "std::result::or",
    "std::result::is_ok",
    "std::result::is_error",
    "std::result::to_option",
];

const TERMS: &[(&str, Term)] = &[
    ("std::list::length", Term::Length),
    ("std::list::get", Term::Get),
    ("std::list::push", Term::Push),
    ("std::list::prepend", Term::Prepend),
    ("std::list::append", Term::Append),
    ("std::list::set", Term::Set),
    ("std::list::slice", Term::Slice),
    ("std::list::take", Term::Take),
    ("std::list::drop", Term::Drop),
    ("std::list::split_at", Term::SplitAt),
    ("std::bytes::new", Term::NoBytes),
    ("std::bytes::from_list", Term::SameItems),
    ("std::bytes::to_list", Term::SameItems),
    ("std::bytes::length", Term::Length),
    ("std::bytes::get", Term::Get),
    ("std::bytes::push", Term::Push),
    ("std::bytes::append", Term::Append),
    ("std::bytes::slice", Term::Slice),
    ("std::string::length", Term::TextLength),
    ("std::string::starts_with", Term::StartsWith),
    ("std::string::ends_with", Term::EndsWith),
    ("std::string::contains", Term::TextContains),
    ("std::string::add", Term::TextAdd),
    ("std::string::compare", Term::TextCompare),
    ("std::bigint::compare", Term::BigCompare),
    ("std::map::size", Term::MapSize),
    ("std::map::is_empty", Term::MapIsEmpty),
    ("std::map::get", Term::MapGet),
    ("std::map::has_key", Term::MapHasKey),
    ("std::set::size", Term::SetSize),
    ("std::set::is_empty", Term::SetIsEmpty),
    ("std::set::contains", Term::SetContains),
];

const FACTS: &[(&str, Facts)] = &[
    ("std::list::range", Facts::Range),
    ("std::list::repeat", Facts::Repeat),
    ("std::list::reverse", Facts::Reverse),
    ("std::list::enumerate", Facts::Enumerate),
    ("std::list::zip", Facts::Zip),
    ("std::list::unique", Facts::Unique),
    ("std::list::sort", Facts::Sorted),
    ("std::list::max", Facts::Extreme),
    ("std::list::min", Facts::Extreme),
    ("std::map::new", Facts::MapNew),
    ("std::map::from_list", Facts::MapFromList),
    ("std::map::insert", Facts::MapInsert),
    ("std::map::remove", Facts::MapRemove),
    ("std::map::pop", Facts::MapPop),
    ("std::map::merge", Facts::MapMerge),
    ("std::map::keys", Facts::MapKeys),
    ("std::map::values", Facts::MapValues),
    ("std::map::to_list", Facts::MapToList),
    ("std::map::to_sorted_list", Facts::MapToList),
    ("std::set::new", Facts::SetNew),
    ("std::set::from_list", Facts::SetFromList),
    ("std::set::insert", Facts::SetInsert),
    ("std::set::remove", Facts::SetRemove),
    ("std::set::to_list", Facts::SetToList),
    ("std::set::to_sorted_list", Facts::SetToList),
    ("std::set::union", Facts::SetUnion),
    ("std::set::intersection", Facts::SetIntersection),
    ("std::set::difference", Facts::SetDifference),
];

const CALLS: &[(&str, Over, Passes, Outcome)] = &[
    (
        "std::list::fold",
        Over::List,
        Passes::Accumulator,
        Outcome::Folded,
    ),
    (
        "std::list::fold_right",
        Over::List,
        Passes::Accumulator,
        Outcome::Folded,
    ),
    (
        "std::list::try_fold",
        Over::List,
        Passes::Accumulator,
        Outcome::TryFolded,
    ),
    (
        "std::list::scan",
        Over::List,
        Passes::Accumulator,
        Outcome::Scanned,
    ),
    (
        "std::list::map",
        Over::List,
        Passes::Element,
        Outcome::Mapped,
    ),
    (
        "std::list::try_map",
        Over::List,
        Passes::Element,
        Outcome::TryMapped,
    ),
    (
        "std::list::filter_map",
        Over::List,
        Passes::Element,
        Outcome::FilterMapped,
    ),
    (
        "std::list::flat_map",
        Over::List,
        Passes::Element,
        Outcome::Unknown,
    ),
    (
        "std::list::filter",
        Over::List,
        Passes::Element,
        Outcome::Filtered,
    ),
    (
        "std::list::partition",
        Over::List,
        Passes::Element,
        Outcome::Partitioned,
    ),
    (
        "std::list::find",
        Over::List,
        Passes::Element,
        Outcome::Found,
    ),
    (
        "std::list::find_map",
        Over::List,
        Passes::Element,
        Outcome::FoundMapped,
    ),
    (
        "std::list::position",
        Over::List,
        Passes::Element,
        Outcome::Position,
    ),
    ("std::list::any", Over::List, Passes::Element, Outcome::Any),
    ("std::list::all", Over::List, Passes::Element, Outcome::All),
    (
        "std::list::count",
        Over::List,
        Passes::Element,
        Outcome::Counted,
    ),
    (
        "std::list::take_while",
        Over::List,
        Passes::Element,
        Outcome::TakenWhile,
    ),
    (
        "std::list::drop_while",
        Over::List,
        Passes::Element,
        Outcome::DroppedWhile,
    ),
    (
        "std::list::split_while",
        Over::List,
        Passes::Element,
        Outcome::SplitWhile,
    ),
    (
        "std::list::split_when",
        Over::List,
        Passes::Element,
        Outcome::Unknown,
    ),
    (
        "std::list::each",
        Over::List,
        Passes::Element,
        Outcome::Unknown,
    ),
    (
        "std::list::try_each",
        Over::List,
        Passes::Element,
        Outcome::TriedEach,
    ),
    (
        "std::list::sort_with",
        Over::List,
        Passes::TwoElements,
        Outcome::Sorted,
    ),
    (
        "std::list::max_with",
        Over::List,
        Passes::TwoElements,
        Outcome::Extreme,
    ),
    (
        "std::list::min_with",
        Over::List,
        Passes::TwoElements,
        Outcome::Extreme,
    ),
    (
        "std::bytes::fold",
        Over::List,
        Passes::Accumulator,
        Outcome::Folded,
    ),
    (
        "std::bytes::try_fold",
        Over::List,
        Passes::Accumulator,
        Outcome::TryFolded,
    ),
    (
        "std::set::fold",
        Over::Set,
        Passes::Accumulator,
        Outcome::Folded,
    ),
    (
        "std::set::try_fold",
        Over::Set,
        Passes::Accumulator,
        Outcome::TryFolded,
    ),
    (
        "std::set::each",
        Over::Set,
        Passes::Element,
        Outcome::Unknown,
    ),
    ("std::set::any", Over::Set, Passes::Element, Outcome::Any),
    ("std::set::all", Over::Set, Passes::Element, Outcome::All),
    ("std::set::find", Over::Set, Passes::Element, Outcome::Found),
    (
        "std::set::filter",
        Over::Set,
        Passes::Element,
        Outcome::Filtered,
    ),
    ("std::set::map", Over::Set, Passes::Element, Outcome::Mapped),
    (
        "std::set::count",
        Over::Set,
        Passes::Element,
        Outcome::Counted,
    ),
    (
        "std::map::fold",
        Over::Map,
        Passes::Accumulator,
        Outcome::Folded,
    ),
    (
        "std::map::try_fold",
        Over::Map,
        Passes::Accumulator,
        Outcome::TryFolded,
    ),
    (
        "std::map::each",
        Over::Map,
        Passes::Element,
        Outcome::Unknown,
    ),
    ("std::map::any", Over::Map, Passes::Element, Outcome::Any),
    ("std::map::all", Over::Map, Passes::Element, Outcome::All),
    ("std::map::find", Over::Map, Passes::Element, Outcome::Found),
    (
        "std::map::filter",
        Over::Map,
        Passes::Element,
        Outcome::Filtered,
    ),
    (
        "std::map::map_values",
        Over::Map,
        Passes::Element,
        Outcome::MappedValues,
    ),
    (
        "std::map::count",
        Over::Map,
        Passes::Element,
        Outcome::Counted,
    ),
    (
        "std::map::upsert",
        Over::Map,
        Passes::AtKey,
        Outcome::Upserted,
    ),
];

/// Every modelled function by its path, such as `std::list::fold`.
pub(crate) fn models() -> &'static BTreeMap<String, Model> {
    static MODELS: OnceLock<BTreeMap<String, Model>> = OnceLock::new();
    MODELS.get_or_init(|| {
        let mut out = BTreeMap::new();
        for module in SIZED.iter().chain(&["int"]) {
            for name in INT_BODIES {
                out.insert(format!("std::{module}::{name}"), Model::Body);
            }
            for (name, model) in INT_KERNELS {
                out.insert(format!("std::{module}::{name}"), *model);
            }
            for from in SIZED.iter().chain(&["int"]).filter(|from| *from != module) {
                // A conversion that always fits returns the number itself,
                // which its type says.
                out.insert(
                    format!("std::{module}::from_{from}"),
                    Model::Checked(Arith::Same),
                );
                if wraps(module, from) {
                    out.insert(
                        format!("std::{module}::wrapping_from_{from}"),
                        Model::Wrapping(Arith::Same),
                    );
                }
            }
        }
        out.extend(BODIES.iter().map(|&path| (path.to_owned(), Model::Body)));
        out.extend(
            TERMS
                .iter()
                .map(|&(path, term)| (path.to_owned(), Model::Term(term))),
        );
        out.extend(
            FACTS
                .iter()
                .map(|&(path, facts)| (path.to_owned(), Model::Facts(facts))),
        );
        out.extend(CALLS.iter().map(|&(path, over, passes, result)| {
            let calls = Calls {
                over,
                passes,
                result,
            };
            (path.to_owned(), Model::Calls(calls))
        }));
        out
    })
}

/// The model of the std function at `path`, `None` when it has none.
#[must_use]
pub(crate) fn model(path: &str) -> Option<Model> {
    models().get(path).copied()
}

/// Whether a proof reads a term written here in place of the body of the std
/// function at `path`.
#[must_use]
pub(crate) fn replaces_body(path: &str) -> bool {
    model(path).is_some_and(|model| match model {
        Model::Checked(_) | Model::Wrapping(_) | Model::Term(_) | Model::Calls(_) => true,
        Model::Body | Model::Facts(_) => false,
    })
}

/// Whether `module` has a wrapping conversion from `from`: where some
/// number of the one is outside the other.
fn wraps(module: &str, from: &str) -> bool {
    let bits = |name: &str| -> (bool, u32) {
        if name == "int" {
            return (true, 64);
        }
        (
            name.starts_with('i'),
            name.get(1..).and_then(|n| n.parse().ok()).unwrap_or(64),
        )
    };
    let ((signed, width), (from_signed, from_width)) = (bits(module), bits(from));
    let holds = match (signed, from_signed) {
        (true, true) | (false, false) => from_width <= width,
        (true, false) => from_width < width,
        (false, true) => false,
    };
    // An `Int` holds fewer numbers than an `I64` on JS.
    !holds || module == "int" && from == "i64"
}

#[cfg(test)]
mod tests;
