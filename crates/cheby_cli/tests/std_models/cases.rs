// What shows that each model of the prover is right (D-2940). Two targets
// include this file: `tests/std_models.rs`, which runs the cases on native and
// on JS and proves them, and the unit tests of `src/verify/std_models.rs`, which
// fail when a model has no case here.

/// The evidence for the model of one function.
#[derive(Clone, Debug)]
pub(super) enum Case {
    /// A function of integers: it is run for the edges of its parameters'
    /// types, and the model gives what it returned for each, and at the
    /// strict level a panic for the others.
    Integers(Vec<&'static str>),
    /// It is in [`CALLS`].
    Calls,
}

/// Calls of a function that is no function of integers.
#[derive(Debug)]
pub(super) struct Calls {
    pub(super) path: &'static str,
    /// Calls whose results the model gives.
    pub(super) exact: &'static [&'static str],
    /// Conditions that hold, and that the model proves.
    pub(super) known: &'static [&'static str],
    /// Calls whose results the model must allow. `SEEN(a, b)` in a closure
    /// is a line that shows what the closure got, which the model must allow
    /// too.
    pub(super) seen: &'static [&'static str],
}

/// The integer types by module.
pub(super) const TYPES: &[(&str, &str)] = &[
    ("int", "Int"),
    ("i8", "I8"),
    ("i16", "I16"),
    ("i32", "I32"),
    ("i64", "I64"),
    ("u8", "U8"),
    ("u16", "U16"),
    ("u32", "U32"),
    ("u64", "U64"),
];

/// The case of the function at `path`, such as `std::list::fold`.
pub(super) fn case(path: &str) -> Option<Case> {
    if CALLS.iter().any(|calls| calls.path == path) {
        return Some(Case::Calls);
    }
    let (module, name) = path.strip_prefix("std::")?.split_once("::")?;
    let own = TYPES.iter().find(|(m, _)| *m == module)?.1;
    let from = |prefix: &str| {
        let from = name.strip_prefix(prefix)?;
        Some(TYPES.iter().find(|(m, _)| *m == from)?.1)
    };
    if let Some(from) = from("from_").or_else(|| from("wrapping_from_")) {
        return Some(Case::Integers(vec![from]));
    }
    Some(Case::Integers(match name {
        "neg" | "abs" | "checked_neg" | "wrapping_neg" => vec![own],
        "clamp" => vec![own; 3],
        "compare" | "min" | "max" | "add" | "sub" | "mul" | "div" | "rem" | "floor_div"
        | "modulo" | "checked_add" | "checked_sub" | "checked_mul" | "checked_div"
        | "checked_rem" | "checked_floor_div" | "checked_modulo" | "wrapping_add"
        | "wrapping_sub" | "wrapping_mul" => vec![own; 2],
        _ => return None,
    }))
}

/// What the calls name besides std.
pub(super) const HELPERS: &str = "\
fn no_ints() -> List<Int> {
  []
}

fn none() -> Option<Int> {
  None
}

fn failed() -> Result<Int, String> {
  Err(\"no\")
}

fn fine(n: Int) -> Result<Int, String> {
  Ok(n)
}

fn left<A, B>(pair: (A, B)) -> A {
  let (a, _) = pair
  a
}

fn right<A, B>(pair: (A, B)) -> B {
  let (_, b) = pair
  b
}

fn double(n: Int) -> Int {
  n * 2
}

fn text(n: Int) -> Result<Int, String> {
  case n > 1 {
    True => Err(\"big\")
    False => Ok(n)
  }
}
";

/// What the calls write short. A function's result says only what its contract
/// does, so these stand in the calls themselves.
pub(super) const VALUES: &[(&str, &str)] = &[
    (
        "letters()",
        r#"map::insert(map::insert(map::new(), "a", 1), "b", 2)"#,
    ),
    ("numbers()", "set::insert(set::insert(set::new(), 1), 2)"),
    ("floats()", "set::insert(set::insert(set::new(), 0.0), 1.5)"),
    ("huge(80)", "bigint::pow(bigint::from_int(-2), 80)"),
    ("huge(81)", "bigint::pow(bigint::from_int(-2), 81)"),
];

/// Every case that is no function of integers.
pub(super) const CALLS: &[Calls] = &[
    Calls {
        path: "std::bool::compare",
        exact: &[
            "bool::compare(False, False)",
            "bool::compare(False, True)",
            "bool::compare(True, False)",
            "bool::compare(True, True)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::string::is_empty",
        exact: &[
            r#"string::is_empty("")"#,
            r#"string::is_empty(" ")"#,
            r#"string::is_empty("\u{0}")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::string::length",
        exact: &[
            r#"string::length("")"#,
            r#"string::length("abc")"#,
            r#"string::length("e\u{301}")"#,
            r#"string::length("\u{1f1f3}\u{1f1f1}")"#,
            r#"string::length("\\u\{61}")"#,
            r#"string::length("\u{0}\"\n")"#,
        ],
        known: &[],
        // The solver has no such character, so nothing may be proved of it.
        seen: &[
            r#"string::length("\u{e0001}")"#,
            r#"string::length("\u{10ffff}a")"#,
        ],
    },
    Calls {
        path: "std::string::starts_with",
        exact: &[
            r#"string::starts_with("", "")"#,
            r#"string::starts_with("abc", "")"#,
            r#"string::starts_with("", "a")"#,
            r#"string::starts_with("abc", "ab")"#,
            r#"string::starts_with("abc", "bc")"#,
            r#"string::starts_with("ab", "abc")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::string::ends_with",
        exact: &[
            r#"string::ends_with("", "")"#,
            r#"string::ends_with("abc", "")"#,
            r#"string::ends_with("", "a")"#,
            r#"string::ends_with("abc", "bc")"#,
            r#"string::ends_with("abc", "ab")"#,
            r#"string::ends_with("bc", "abc")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::string::contains",
        exact: &[
            r#"string::contains("", "")"#,
            r#"string::contains("abc", "")"#,
            r#"string::contains("", "a")"#,
            r#"string::contains("abc", "b")"#,
            r#"string::contains("abc", "ac")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::string::add",
        exact: &[
            r#"string::add("", "")"#,
            r#"string::add("a", "")"#,
            r#"string::add("a", "bc")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::string::compare",
        exact: &[
            r#"string::compare("", "")"#,
            r#"string::compare("", "a")"#,
            r#"string::compare("a", "")"#,
            r#"string::compare("app", "apple")"#,
            r#"string::compare("b", "abc")"#,
            r#"string::compare("Z", "a")"#,
            r#"string::compare("\u{e9}", "z")"#,
            // In UTF-16 the first is the greater one.
            r#"string::compare("\u{ffff}", "\u{10000}")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bigint::compare",
        exact: &[
            "bigint::compare(bigint::from_int(1), bigint::from_int(2))",
            "bigint::compare(bigint::from_int(2), bigint::from_int(-2))",
            "bigint::compare(bigint::from_int(5), bigint::from_int(5))",
        ],
        known: &[
            "(huge(80) < bigint::from_int(1)) == (bigint::from_int(1) > huge(80))",
            "(huge(80) <= huge(81)) != (huge(80) > huge(81))",
            "bigint::compare(huge(80), huge(80)) == Equal",
        ],
        seen: &[
            "bigint::compare(huge(80), bigint::from_int(1))",
            "bigint::compare(bigint::from_int(1), huge(80))",
            "bigint::compare(huge(81), bigint::from_int(-7))",
            "bigint::compare(huge(80), huge(81))",
        ],
    },
    Calls {
        path: "std::bytes::new",
        exact: &["bytes::to_list(bytes::new())"],
        known: &["bytes::new() == bytes::from_list([])"],
        seen: &[],
    },
    Calls {
        path: "std::bytes::from_list",
        exact: &["bytes::to_list(bytes::from_list([0, 255, 7]))"],
        known: &["bytes::from_list([1, 2]) != bytes::from_list([2, 1])"],
        seen: &[],
    },
    Calls {
        path: "std::bytes::to_list",
        exact: &[
            "bytes::to_list(bytes::from_list([255]))",
            "bytes::to_list(bytes::from_list([]))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::length",
        exact: &[
            "bytes::length(bytes::new())",
            "bytes::length(bytes::from_list([1, 2, 3]))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::is_empty",
        exact: &[
            "bytes::is_empty(bytes::new())",
            "bytes::is_empty(bytes::from_list([0]))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::get",
        exact: &[
            "bytes::get(bytes::from_list([5, 6]), -1)",
            "bytes::get(bytes::from_list([5, 6]), 0)",
            "bytes::get(bytes::from_list([5, 6]), 1)",
            "bytes::get(bytes::from_list([5, 6]), 2)",
            "bytes::get(bytes::new(), 0)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::get_or",
        exact: &[
            "bytes::get_or(bytes::from_list([5, 6]), -1, 9)",
            "bytes::get_or(bytes::from_list([5, 6]), 1, 9)",
            "bytes::get_or(bytes::from_list([5, 6]), 2, 9)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::push",
        exact: &[
            "bytes::to_list(bytes::push(bytes::new(), 7))",
            "bytes::to_list(bytes::push(bytes::from_list([1]), 255))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::append",
        exact: &[
            "bytes::to_list(bytes::append(bytes::new(), bytes::new()))",
            "bytes::to_list(bytes::append(bytes::from_list([1]), bytes::from_list([2, 3])))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::slice",
        exact: &[
            "bytes::to_list(bytes::slice(bytes::from_list([1, 2, 3]), 0, 3))",
            "bytes::to_list(bytes::slice(bytes::from_list([1, 2, 3]), 1, 2))",
            "bytes::to_list(bytes::slice(bytes::from_list([1, 2, 3]), -1, 2))",
            "bytes::to_list(bytes::slice(bytes::from_list([1, 2, 3]), 1, 9))",
            "bytes::to_list(bytes::slice(bytes::from_list([1, 2, 3]), 2, 1))",
            "bytes::to_list(bytes::slice(bytes::from_list([1, 2, 3]), 3, 9))",
            "bytes::to_list(bytes::slice(bytes::from_list([1, 2, 3]), -5, -1))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::take_last",
        exact: &[
            "bytes::to_list(bytes::take_last(bytes::from_list([1, 2, 3]), -1))",
            "bytes::to_list(bytes::take_last(bytes::from_list([1, 2, 3]), 0))",
            "bytes::to_list(bytes::take_last(bytes::from_list([1, 2, 3]), 2))",
            "bytes::to_list(bytes::take_last(bytes::from_list([1, 2, 3]), 9))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::drop_last",
        exact: &[
            "bytes::to_list(bytes::drop_last(bytes::from_list([1, 2, 3]), -1))",
            "bytes::to_list(bytes::drop_last(bytes::from_list([1, 2, 3]), 0))",
            "bytes::to_list(bytes::drop_last(bytes::from_list([1, 2, 3]), 2))",
            "bytes::to_list(bytes::drop_last(bytes::from_list([1, 2, 3]), 9))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::bytes::fold",
        exact: &["bytes::fold(bytes::new(), 4, fn(n: Int, _) { n + 1 })"],
        known: &[],
        seen: &[
            "bytes::fold(bytes::from_list([5, 200]), 1, fn(n: Int, byte) {
  SEEN(n, byte)
  n * 2
})",
        ],
    },
    Calls {
        path: "std::bytes::try_fold",
        exact: &["bytes::try_fold(bytes::new(), 4, fn(n: Int, _) { fine(n) })"],
        known: &[],
        seen: &[
            "bytes::try_fold(bytes::from_list([5, 200, 6]), 1, fn(n: Int, byte) {
  SEEN(n, byte)
  text(n * 2)
})",
        ],
    },
    Calls {
        path: "std::list::new",
        exact: &["list::push(list::new(), 1)"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::range",
        exact: &[
            "list::range(0, 0)",
            "list::range(-2, 2)",
            "list::range(3, 1)",
            "list::range(5, 6)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::repeat",
        exact: &[
            "list::repeat(7, -1)",
            "list::repeat(7, 0)",
            "list::repeat(7, 3)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::length",
        exact: &["list::length(no_ints())", "list::length([4, 4, 4])"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::is_empty",
        exact: &["list::is_empty(no_ints())", "list::is_empty([0])"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::get",
        exact: &[
            "list::get([4, 5], -1)",
            "list::get([4, 5], 0)",
            "list::get([4, 5], 1)",
            "list::get([4, 5], 2)",
            "list::get(no_ints(), 0)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::get_or",
        exact: &[
            "list::get_or([4, 5], -1, 9)",
            "list::get_or([4, 5], 1, 9)",
            "list::get_or([4, 5], 2, 9)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::first",
        exact: &["list::first(no_ints())", "list::first([4, 5])"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::last",
        exact: &["list::last(no_ints())", "list::last([4, 5])"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::contains",
        exact: &[
            "list::contains(no_ints(), 1)",
            "list::contains([4, 5], 5)",
            "list::contains([4, 5], 6)",
            "list::contains([0.0], -0.0)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::push",
        exact: &["list::push(no_ints(), 1)", "list::push([4, 5], 6)"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::prepend",
        exact: &["list::prepend(no_ints(), 1)", "list::prepend([4, 5], 6)"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::append",
        exact: &[
            "list::append(no_ints(), no_ints())",
            "list::append([4], [5, 6])",
            "list::append(no_ints(), [5])",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::set",
        exact: &[
            "list::set([4, 5, 6], -1, 9)",
            "list::set([4, 5, 6], 0, 9)",
            "list::set([4, 5, 6], 1, 9)",
            "list::set([4, 5, 6], 2, 9)",
            "list::set([4, 5, 6], 3, 9)",
            "list::set(no_ints(), 0, 9)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::slice",
        exact: &[
            "list::slice([1, 2, 3], 0, 3)",
            "list::slice([1, 2, 3], 1, 2)",
            "list::slice([1, 2, 3], -1, 2)",
            "list::slice([1, 2, 3], 1, 9)",
            "list::slice([1, 2, 3], 2, 1)",
            "list::slice([1, 2, 3], 3, 9)",
            "list::slice([1, 2, 3], -5, -1)",
            "list::slice([1, 2, 3], 1, 1)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::take",
        exact: &[
            "list::take([1, 2, 3], -1)",
            "list::take([1, 2, 3], 0)",
            "list::take([1, 2, 3], 2)",
            "list::take([1, 2, 3], 3)",
            "list::take([1, 2, 3], 4)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::drop",
        exact: &[
            "list::drop([1, 2, 3], -1)",
            "list::drop([1, 2, 3], 0)",
            "list::drop([1, 2, 3], 2)",
            "list::drop([1, 2, 3], 3)",
            "list::drop([1, 2, 3], 4)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::split_at",
        exact: &[
            "list::split_at([1, 2, 3], -1)",
            "list::split_at([1, 2, 3], 0)",
            "list::split_at([1, 2, 3], 2)",
            "list::split_at([1, 2, 3], 3)",
            "list::split_at([1, 2, 3], 4)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::take_last",
        exact: &[
            "list::take_last([1, 2, 3], -1)",
            "list::take_last([1, 2, 3], 0)",
            "list::take_last([1, 2, 3], 2)",
            "list::take_last([1, 2, 3], 4)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::drop_last",
        exact: &[
            "list::drop_last([1, 2, 3], -1)",
            "list::drop_last([1, 2, 3], 0)",
            "list::drop_last([1, 2, 3], 2)",
            "list::drop_last([1, 2, 3], 4)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::reverse",
        exact: &["list::reverse(no_ints())", "list::reverse([1, 2, 3])"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::enumerate",
        exact: &["list::enumerate(no_ints())", "list::enumerate([7, 8])"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::zip",
        exact: &[
            "list::zip([1, 2, 3], [True, False])",
            "list::zip([1], [True, False])",
            "list::zip(no_ints(), [True])",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::list::unique",
        exact: &["list::unique(no_ints())", "list::unique([5])"],
        known: &["list::length(list::unique([1, 1])) <= 2"],
        seen: &["list::unique([1, 2, 1, 3, 2])", "list::unique([0.0, -0.0])"],
    },
    Calls {
        path: "std::list::sort",
        exact: &["list::sort(no_ints())", "list::sort([5])"],
        known: &["list::length(list::sort([2, 1])) == 2"],
        seen: &["list::sort([3, 1, 2])"],
    },
    Calls {
        path: "std::list::max",
        exact: &["list::max(no_ints())", "list::max([5])"],
        known: &[],
        seen: &["list::max([1, 3, 2])", "list::max([-1, -3])"],
    },
    Calls {
        path: "std::list::min",
        exact: &["list::min(no_ints())", "list::min([5])"],
        known: &[],
        seen: &["list::min([3, 1, 2])", "list::min([-1, -3])"],
    },
    Calls {
        path: "std::list::fold",
        exact: &["list::fold(no_ints(), 4, fn(n, _) { n + 1 })"],
        known: &["list::fold([1, 2], 0, fn(n: Natural, x: Natural) { int::max(n, x) }) >= 0"],
        seen: &["list::fold([5, -3, 0], 1, fn(n, x) {
  SEEN(n, x)
  n * 10 + x
})"],
    },
    Calls {
        path: "std::list::fold_right",
        exact: &["list::fold_right(no_ints(), 4, fn(n, _) { n + 1 })"],
        known: &["list::fold_right([1, 2], 0, fn(n: Natural, x: Natural) { int::max(n, x) }) >= 0"],
        seen: &["list::fold_right([5, -3, 0], 1, fn(n, x) {
  SEEN(n, x)
  n * 10 + x
})"],
    },
    Calls {
        path: "std::list::try_fold",
        exact: &["list::try_fold(no_ints(), 4, fn(n, _) { fine(n) })"],
        known: &[
            "list::try_fold([1, 2], 0, fn(n: Natural, x: Natural) { fine(int::max(n, x)) }) != Ok(-1)",
        ],
        seen: &[
            "list::try_fold([5, -3, 0], 1, fn(n, x) {
  SEEN(n, x)
  fine(n * 10 + x)
})",
            "list::try_fold([5, -3, 0], 1, fn(n, x) {
  SEEN(n, x)
  text(n * x)
})",
        ],
    },
    Calls {
        path: "std::list::scan",
        exact: &["list::scan(no_ints(), 4, fn(n, _) { n + 1 })"],
        known: &["list::length(list::scan([1, 2], 0, fn(n, x) { int::max(n, x) })) == 2"],
        seen: &["list::scan([5, -3, 0], 1, fn(n, x) {
  SEEN(n, x)
  n * 10 + x
})"],
    },
    Calls {
        path: "std::list::map",
        exact: &[
            "list::map(no_ints(), double)",
            "list::map([1, 2, 3], double)",
            "list::map([1, 2], fn(n) { n > 1 })",
        ],
        known: &[],
        seen: &["list::map([5, -3, 5], fn(x) {
  SEEN(x)
  x + 1
})"],
    },
    Calls {
        path: "std::list::try_map",
        exact: &["list::try_map(no_ints(), text)", "list::try_map([1], text)"],
        known: &[],
        seen: &[
            "list::try_map([1, 5, 0], fn(x) {
  SEEN(x)
  text(x)
})",
            "list::try_map([1, 5, 0], text)",
            "list::try_map([1, 0], text)",
        ],
    },
    Calls {
        path: "std::list::filter_map",
        exact: &["list::filter_map(no_ints(), fn(n) { Some(n) })"],
        known: &["list::length(list::filter_map([1, 2], fn(n) { Some(n) })) <= 2"],
        seen: &[
            "list::filter_map([5, -3, 0], fn(x) {
  SEEN(x)
  case x > 0 {
    True => Some(x + 1)
    False => None
  }
})",
            "list::filter_map([5, -3, 6], fn(x) {
  case x > 0 {
    True => Some(x + 1)
    False => None
  }
})",
        ],
    },
    Calls {
        path: "std::list::flat_map",
        exact: &[],
        known: &["list::length(list::flat_map([1], fn(n: Natural) { [n] })) >= 0"],
        seen: &["list::flat_map([5, -3], fn(x) {
  SEEN(x)
  [x, x]
})"],
    },
    Calls {
        path: "std::list::filter",
        exact: &[
            "list::filter(no_ints(), fn(n) { n > 0 })",
            "list::filter([-1, -2], fn(n) { n > 0 })",
        ],
        known: &["list::length(list::filter([1, 2], fn(n) { n > 1 })) <= 2"],
        seen: &[
            "list::filter([5, -3, 0, 5], fn(x) {
  SEEN(x)
  x > 0
})",
            "list::filter([5, -3, 0, 5], fn(x) { x > 0 })",
        ],
    },
    Calls {
        path: "std::list::partition",
        exact: &[
            "list::partition(no_ints(), fn(n) { n > 0 })",
            "list::partition([-1], fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &[
            "list::partition([5, -3, 0, 5], fn(x) {
  SEEN(x)
  x > 0
})",
            "list::partition([5, -3, 0, 5], fn(x) { x > 0 })",
        ],
    },
    Calls {
        path: "std::list::find",
        exact: &[
            "list::find(no_ints(), fn(n) { n > 0 })",
            "list::find([-1, 4], fn(n) { n > 0 })",
            "list::find([-1], fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &[
            "list::find([-3, 5, 6], fn(x) {
  SEEN(x)
  x > 0
})",
            "list::find([-3, 5, 6], fn(x) { x > 0 })",
        ],
    },
    Calls {
        path: "std::list::find_map",
        exact: &[
            "list::find_map(no_ints(), fn(n) { Some(n) })",
            "list::find_map([1, 1], fn(n) { Some(n + 1) })",
        ],
        known: &[],
        seen: &["list::find_map([-3, 5, 6], fn(x) {
  SEEN(x)
  case x > 0 {
    True => Some(x + 1)
    False => None
  }
})"],
    },
    Calls {
        path: "std::list::position",
        exact: &[
            "list::position(no_ints(), fn(n) { n > 0 })",
            "list::position([-1, 4, 5], fn(n) { n > 0 })",
            "list::position([-1], fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &["list::position([-3, 5, 6], fn(x) {
  SEEN(x)
  x > 0
})"],
    },
    Calls {
        path: "std::list::any",
        exact: &[
            "list::any(no_ints(), fn(n) { n > 0 })",
            "list::any([-1, 4], fn(n) { n > 0 })",
            "list::any([-1], fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &["list::any([-3, 5, 6], fn(x) {
  SEEN(x)
  x > 0
})"],
    },
    Calls {
        path: "std::list::all",
        exact: &[
            "list::all(no_ints(), fn(n) { n > 0 })",
            "list::all([-1, 4], fn(n) { n > 0 })",
            "list::all([1, 2], fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &["list::all([3, -5, 6], fn(x) {
  SEEN(x)
  x > 0
})"],
    },
    Calls {
        path: "std::list::count",
        exact: &["list::count(no_ints(), fn(n) { n > 0 })"],
        known: &[
            "list::count([1, 2], fn(n) { n > 1 }) <= 2",
            "list::count([1, 2], fn(n) { n > 1 }) >= 0",
        ],
        seen: &["list::count([3, -5, 6], fn(x) {
  SEEN(x)
  x > 0
})"],
    },
    Calls {
        path: "std::list::take_while",
        exact: &[
            "list::take_while(no_ints(), fn(n) { n > 0 })",
            "list::take_while([1, 2, -1, 3], fn(n) { n > 0 })",
            "list::take_while([1, 2], fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &["list::take_while([3, -5, 6], fn(x) {
  SEEN(x)
  x > 0
})"],
    },
    Calls {
        path: "std::list::drop_while",
        exact: &[
            "list::drop_while(no_ints(), fn(n) { n > 0 })",
            "list::drop_while([1, 2, -1, 3], fn(n) { n > 0 })",
            "list::drop_while([1, 2], fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &["list::drop_while([3, -5, 6], fn(x) {
  SEEN(x)
  x > 0
})"],
    },
    Calls {
        path: "std::list::split_while",
        exact: &[
            "list::split_while(no_ints(), fn(n) { n > 0 })",
            "list::split_while([1, 2, -1, 3], fn(n) { n > 0 })",
            "list::split_while([1, 2], fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &["list::split_while([3, -5, 6], fn(x) {
  SEEN(x)
  x > 0
})"],
    },
    Calls {
        path: "std::list::split_when",
        exact: &[],
        known: &["list::length(list::split_when([1], fn(n: Natural) { n > 0 })) >= 0"],
        seen: &["list::split_when([3, -5, 6], fn(x) {
  SEEN(x)
  x < 0
})"],
    },
    Calls {
        path: "std::list::each",
        exact: &["list::each([1], fn(_: Natural) { Nil })"],
        known: &[],
        seen: &["list::each([3, -5], fn(x) {
  SEEN(x)
})"],
    },
    Calls {
        path: "std::list::try_each",
        exact: &[],
        known: &[
            "list::try_each([1], fn(n: Natural) { result::map(fine(n), fn(_) { Nil }) }) != Err(\"\") || True",
        ],
        seen: &["list::try_each([1, 5, 0], fn(x) {
  SEEN(x)
  result::map(text(x), fn(_) { Nil })
})"],
    },
    Calls {
        path: "std::list::sort_with",
        exact: &[
            "list::sort_with(no_ints(), int::compare)",
            "list::sort_with([5], int::compare)",
        ],
        known: &["list::length(list::sort_with([2, 1], int::compare)) == 2"],
        seen: &[
            "list::sort_with([3, 1, 2, 3], fn(a, b) {
  SEEN(a, b)
  int::compare(b, a)
})",
            // An order that is none still gives the same elements.
            "list::sort_with([3, 1, 2, 5, 4, 1], fn(_, _) { Greater })",
            "list::sort_with([3, 1, 2, 5, 4, 1], fn(_, _) { Less })",
        ],
    },
    Calls {
        path: "std::list::max_with",
        exact: &[
            "list::max_with(no_ints(), int::compare)",
            "list::max_with([5], int::compare)",
        ],
        known: &[],
        seen: &["list::max_with([3, 1, 4, 2], fn(a, b) {
  SEEN(a, b)
  int::compare(a, b)
})"],
    },
    Calls {
        path: "std::list::min_with",
        exact: &[
            "list::min_with(no_ints(), int::compare)",
            "list::min_with([5], int::compare)",
        ],
        known: &[],
        seen: &["list::min_with([3, 1, 4, 2], fn(a, b) {
  SEEN(a, b)
  int::compare(a, b)
})"],
    },
    Calls {
        path: "std::option::then",
        exact: &[
            "option::then(none(), fn(n) { Some(n + 1) })",
            "option::then(Some(1), fn(n) { Some(n + 1) })",
            "option::then(Some(1), fn(_) { none() })",
        ],
        known: &[],
        seen: &["option::then(Some(4), fn(x) {
  SEEN(x)
  Some(x + 1)
})"],
    },
    Calls {
        path: "std::option::map",
        exact: &[
            "option::map(none(), double)",
            "option::map(Some(4), double)",
            "option::map(Some(4), fn(n) { n > 3 })",
        ],
        known: &[],
        seen: &["option::map(Some(4), fn(x) {
  SEEN(x)
  x + 1
})"],
    },
    Calls {
        path: "std::option::flatten",
        exact: &[
            "option::flatten(Some(Some(1)))",
            "option::flatten(Some(none()))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::option::unwrap_or",
        exact: &[
            "option::unwrap_or(none(), 5)",
            "option::unwrap_or(Some(4), 5)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::option::lazy_unwrap_or",
        exact: &[
            "option::lazy_unwrap_or(none(), fn() { 5 })",
            "option::lazy_unwrap_or(Some(4), fn() { 5 })",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::option::or",
        exact: &[
            "option::or(none(), Some(1))",
            "option::or(Some(2), Some(1))",
            "option::or(Some(2), none())",
            "option::or(none(), none())",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::option::is_some",
        exact: &["option::is_some(none())", "option::is_some(Some(2))"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::option::is_none",
        exact: &["option::is_none(none())", "option::is_none(Some(2))"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::option::to_result",
        exact: &[
            r#"option::to_result(none(), "no")"#,
            r#"option::to_result(Some(2), "no")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::try",
        exact: &[
            "result::try(failed(), text)",
            "result::try(fine(1), text)",
            "result::try(fine(2), text)",
        ],
        known: &[],
        seen: &["result::try(fine(4), fn(x) {
  SEEN(x)
  fine(x + 1)
})"],
    },
    Calls {
        path: "std::result::try_with",
        exact: &[
            "result::try_with(failed(), string::length, fn(n) { Ok(n + 1) })",
            "result::try_with(fine(1), string::length, fn(n) { Ok(n + 1) })",
            "result::try_with(fine(1), string::length, fn(n) {
  case n > 0 {
    True => Err(n)
    False => Ok(n)
  }
})",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::map",
        exact: &[
            "result::map(failed(), double)",
            "result::map(fine(4), double)",
        ],
        known: &[],
        seen: &["result::map(fine(4), fn(x) {
  SEEN(x)
  x + 1
})"],
    },
    Calls {
        path: "std::result::map_error",
        exact: &[
            "result::map_error(failed(), string::length)",
            "result::map_error(fine(4), string::length)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::replace_error",
        exact: &[
            "result::replace_error(failed(), 7)",
            "result::replace_error(fine(4), 7)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::flatten",
        exact: &[
            "result::flatten(result::map(fine(1), text))",
            "result::flatten(result::map(fine(2), text))",
            "result::flatten(result::map(failed(), text))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::unwrap_or",
        exact: &[
            "result::unwrap_or(failed(), 5)",
            "result::unwrap_or(fine(4), 5)",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::lazy_unwrap_or",
        exact: &[
            "result::lazy_unwrap_or(failed(), fn() { 5 })",
            "result::lazy_unwrap_or(fine(4), fn() { 5 })",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::or",
        exact: &[
            "result::or(failed(), fine(1))",
            "result::or(fine(2), fine(1))",
            "result::or(failed(), text(2))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::is_ok",
        exact: &["result::is_ok(failed())", "result::is_ok(fine(2))"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::is_error",
        exact: &["result::is_error(failed())", "result::is_error(fine(2))"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::result::to_option",
        exact: &["result::to_option(failed())", "result::to_option(fine(2))"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::map::new",
        exact: &[r#"map::get(map::insert(map::new(), "a", 1), "b")"#],
        known: &[],
        seen: &["map::size(map::remove(letters(), \"c\"))"],
    },
    Calls {
        path: "std::map::from_list",
        exact: &[
            r#"map::has_key(map::from_list([("a", 1), ("b", 2)]), "b")"#,
            r#"map::has_key(map::from_list([("a", 1), ("b", 2)]), "c")"#,
        ],
        known: &[],
        seen: &[
            r#"map::get(map::from_list([("a", 1), ("b", 2)]), "a")"#,
            r#"map::get(map::from_list([("a", 1), ("a", 2)]), "a")"#,
            r#"map::size(map::from_list([("a", 1), ("a", 2)]))"#,
        ],
    },
    Calls {
        path: "std::map::size",
        exact: &[
            r#"map::size(map::insert(map::new(), "a", 1))"#,
            r#"map::size(map::insert(letters(), "a", 5))"#,
        ],
        known: &["map::size(letters()) >= 0"],
        seen: &["map::size(letters())"],
    },
    Calls {
        path: "std::map::is_empty",
        exact: &["map::is_empty(letters())"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::map::get",
        exact: &[
            r#"map::get(letters(), "a")"#,
            r#"map::get(letters(), "b")"#,
            r#"map::get(letters(), "c")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::map::get_or",
        exact: &[
            r#"map::get_or(letters(), "a", 9)"#,
            r#"map::get_or(letters(), "c", 9)"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::map::has_key",
        exact: &[
            r#"map::has_key(letters(), "a")"#,
            r#"map::has_key(letters(), "c")"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::map::insert",
        exact: &[
            r#"map::get(map::insert(letters(), "a", 5), "a")"#,
            r#"map::get(map::insert(letters(), "a", 5), "b")"#,
            r#"map::get(map::insert(letters(), "c", 5), "c")"#,
            r#"map::size(map::insert(letters(), "c", 5))"#,
        ],
        known: &[],
        // -0.0 and 0.0 are one key, and the map keeps one of them.
        seen: &["map::to_list(map::insert(map::insert(map::new(), 0.0, 1), -0.0, 2))"],
    },
    Calls {
        path: "std::map::remove",
        exact: &[
            r#"map::get(map::remove(letters(), "a"), "a")"#,
            r#"map::get(map::remove(letters(), "a"), "b")"#,
            r#"map::size(map::remove(letters(), "a"))"#,
            r#"map::size(map::remove(letters(), "c"))"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::map::pop",
        exact: &[
            r#"left(map::pop(letters(), "a"))"#,
            r#"left(map::pop(letters(), "c"))"#,
            r#"map::get(right(map::pop(letters(), "a")), "a")"#,
            r#"map::get(right(map::pop(letters(), "a")), "b")"#,
            r#"map::size(right(map::pop(letters(), "c")))"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::map::merge",
        exact: &[
            r#"map::get(map::merge(letters(), map::insert(map::new(), "a", 5)), "a")"#,
            r#"map::get(map::merge(map::insert(map::new(), "a", 5), letters()), "a")"#,
            r#"map::get(map::merge(letters(), map::insert(map::new(), "a", 5)), "b")"#,
            r#"map::get(map::merge(letters(), map::insert(map::new(), "a", 5)), "c")"#,
        ],
        known: &[],
        seen: &["map::size(map::merge(letters(), letters()))"],
    },
    Calls {
        path: "std::map::keys",
        exact: &[
            "list::length(map::keys(letters()))",
            r#"list::contains(map::keys(letters()), "c")"#,
        ],
        known: &[],
        seen: &["map::keys(letters())"],
    },
    Calls {
        path: "std::map::values",
        exact: &[
            "list::length(map::values(letters()))",
            "list::contains(map::values(letters()), 3)",
        ],
        known: &[],
        seen: &["map::values(letters())"],
    },
    Calls {
        path: "std::map::to_list",
        exact: &[
            "list::length(map::to_list(letters()))",
            r#"list::contains(map::to_list(letters()), ("a", 2))"#,
        ],
        known: &[],
        seen: &["map::to_list(letters())"],
    },
    Calls {
        path: "std::map::to_sorted_list",
        exact: &["list::length(map::to_sorted_list(letters()))"],
        known: &[],
        seen: &["map::to_sorted_list(letters())"],
    },
    Calls {
        path: "std::map::fold",
        exact: &[],
        known: &["map::fold(letters(), 0, fn(n: Natural, _, x: Natural) { int::max(n, x) }) >= 0"],
        seen: &["map::fold(letters(), 4, fn(n, key, x) {
  SEEN(n, key, x)
  n * 10 + x
})"],
    },
    Calls {
        path: "std::map::try_fold",
        exact: &[],
        known: &[
            "map::try_fold(letters(), 0, fn(n: Natural, _, x: Natural) { fine(int::max(n, x)) }) != Ok(-1)",
        ],
        seen: &["map::try_fold(letters(), 1, fn(n, key, x) {
  SEEN(n, key, x)
  text(n * x)
})"],
    },
    Calls {
        path: "std::map::each",
        exact: &[],
        known: &["map::each(letters(), fn(_, _: Natural) { Nil }) == Nil"],
        seen: &["map::each(letters(), fn(key, x) {
  SEEN(key, x)
})"],
    },
    Calls {
        path: "std::map::any",
        exact: &[
            "map::any(letters(), fn(_, n) { n > 1 })",
            "map::any(letters(), fn(_, n) { n > 2 })",
        ],
        known: &[],
        seen: &["map::any(letters(), fn(key, x) {
  SEEN(key, x)
  x > 2
})"],
    },
    Calls {
        path: "std::map::all",
        exact: &[
            "map::all(letters(), fn(_, n) { n > 1 })",
            "map::all(letters(), fn(_, n) { n > 0 })",
        ],
        known: &[],
        seen: &["map::all(letters(), fn(key, x) {
  SEEN(key, x)
  x > 0
})"],
    },
    Calls {
        path: "std::map::find",
        exact: &[
            "map::find(letters(), fn(_, n) { n > 1 })",
            "map::find(letters(), fn(_, n) { n > 2 })",
        ],
        known: &[],
        seen: &[
            "map::find(letters(), fn(_, n) { n > 0 })",
            "map::find(letters(), fn(key, x) {
  SEEN(key, x)
  x > 2
})",
        ],
    },
    Calls {
        path: "std::map::map_values",
        exact: &[
            r#"map::get(map::map_values(letters(), fn(_, n) { n * 3 }), "a")"#,
            r#"map::get(map::map_values(letters(), fn(_, n) { n * 3 }), "c")"#,
            "map::size(map::map_values(letters(), fn(_, n) { n * 3 }))",
        ],
        known: &[],
        seen: &["map::to_sorted_list(map::map_values(letters(), fn(key, x) {
  SEEN(key, x)
  x + 1
}))"],
    },
    Calls {
        path: "std::map::filter",
        exact: &[
            r#"map::get(map::filter(letters(), fn(_, n) { n > 1 }), "a")"#,
            r#"map::get(map::filter(letters(), fn(_, n) { n > 1 }), "b")"#,
        ],
        known: &["map::size(map::filter(letters(), fn(_, n) { n > 1 })) <= 2"],
        seen: &[
            "map::to_sorted_list(map::filter(letters(), fn(key, x) {
  SEEN(key, x)
  x > 1
}))",
            "map::size(map::filter(letters(), fn(_, n) { n > 1 }))",
        ],
    },
    Calls {
        path: "std::map::count",
        exact: &[],
        known: &["map::count(letters(), fn(_, n) { n > 1 }) <= 2"],
        seen: &["map::count(letters(), fn(key, x) {
  SEEN(key, x)
  x > 1
})"],
    },
    Calls {
        path: "std::map::upsert",
        exact: &[
            r#"map::get(map::upsert(letters(), "a", fn(n) { option::unwrap_or(n, 6) + 1 }), "a")"#,
            r#"map::get(map::upsert(letters(), "c", fn(n) { option::unwrap_or(n, 6) + 1 }), "c")"#,
            r#"map::get(map::upsert(letters(), "a", fn(n) { option::unwrap_or(n, 6) + 1 }), "b")"#,
            r#"map::size(map::upsert(letters(), "c", fn(n) { option::unwrap_or(n, 6) + 1 }))"#,
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::set::new",
        exact: &[
            "set::contains(set::insert(set::new(), 1), 2)",
            "set::size(set::insert(set::new(), 1))",
        ],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::set::from_list",
        exact: &[
            "set::contains(set::from_list([1, 2, 1]), 2)",
            "set::contains(set::from_list([1, 2, 1]), 3)",
        ],
        known: &["set::size(set::from_list([1, 2, 1])) <= 3"],
        seen: &[
            "set::size(set::from_list([1, 2, 1]))",
            "set::contains(set::from_list([0.0]), -0.0)",
        ],
    },
    Calls {
        path: "std::set::size",
        exact: &["set::size(numbers())"],
        known: &["set::size(set::filter(numbers(), fn(n) { n > 1 })) >= 0"],
        seen: &[],
    },
    Calls {
        path: "std::set::is_empty",
        exact: &["set::is_empty(numbers())"],
        known: &[],
        seen: &[],
    },
    Calls {
        path: "std::set::contains",
        exact: &["set::contains(numbers(), 1)", "set::contains(numbers(), 3)"],
        known: &[],
        seen: &[
            "set::contains(floats(), -0.0)",
            "set::contains(floats(), 0.0)",
        ],
    },
    Calls {
        path: "std::set::insert",
        exact: &[
            "set::contains(set::insert(numbers(), 3), 3)",
            "set::contains(set::insert(numbers(), 3), 1)",
            "set::contains(set::insert(numbers(), 3), 4)",
            "set::size(set::insert(numbers(), 3))",
            "set::size(set::insert(numbers(), 2))",
        ],
        known: &[],
        seen: &["set::to_list(set::insert(set::insert(set::new(), 0.0), -0.0))"],
    },
    Calls {
        path: "std::set::remove",
        exact: &[
            "set::contains(set::remove(numbers(), 1), 1)",
            "set::contains(set::remove(numbers(), 1), 2)",
            "set::size(set::remove(numbers(), 1))",
            "set::size(set::remove(numbers(), 3))",
        ],
        known: &[],
        seen: &["set::contains(set::remove(floats(), -0.0), 0.0)"],
    },
    Calls {
        path: "std::set::to_list",
        exact: &[
            "list::length(set::to_list(numbers()))",
            "list::contains(set::to_list(numbers()), 3)",
        ],
        known: &[],
        seen: &["set::to_list(numbers())"],
    },
    Calls {
        path: "std::set::to_sorted_list",
        exact: &["list::length(set::to_sorted_list(numbers()))"],
        known: &[],
        seen: &["set::to_sorted_list(numbers())"],
    },
    Calls {
        path: "std::set::union",
        exact: &[
            "set::contains(set::union(numbers(), set::from_list([2, 3])), 1)",
            "set::contains(set::union(numbers(), set::from_list([2, 3])), 3)",
            "set::contains(set::union(numbers(), set::from_list([2, 3])), 4)",
        ],
        known: &[],
        seen: &["set::size(set::union(numbers(), set::from_list([2, 3])))"],
    },
    Calls {
        path: "std::set::intersection",
        exact: &[
            "set::contains(set::intersection(numbers(), set::from_list([2, 3])), 1)",
            "set::contains(set::intersection(numbers(), set::from_list([2, 3])), 2)",
            "set::contains(set::intersection(numbers(), set::from_list([2, 3])), 3)",
        ],
        known: &[],
        seen: &["set::size(set::intersection(numbers(), set::from_list([2, 3])))"],
    },
    Calls {
        path: "std::set::difference",
        exact: &[
            "set::contains(set::difference(numbers(), set::from_list([2, 3])), 1)",
            "set::contains(set::difference(numbers(), set::from_list([2, 3])), 2)",
            "set::contains(set::difference(numbers(), set::from_list([2, 3])), 3)",
        ],
        known: &[],
        seen: &["set::size(set::difference(numbers(), set::from_list([2, 3])))"],
    },
    Calls {
        path: "std::set::fold",
        exact: &[],
        known: &["set::fold(numbers(), 0, fn(n: Natural, x: Natural) { int::max(n, x) }) >= 0"],
        seen: &["set::fold(numbers(), 4, fn(n, x) {
  SEEN(n, x)
  n * 10 + x
})"],
    },
    Calls {
        path: "std::set::try_fold",
        exact: &[],
        known: &[
            "set::try_fold(numbers(), 0, fn(n: Natural, x: Natural) { fine(int::max(n, x)) }) != Ok(-1)",
        ],
        seen: &["set::try_fold(numbers(), 1, fn(n, x) {
  SEEN(n, x)
  text(n * x)
})"],
    },
    Calls {
        path: "std::set::each",
        exact: &[],
        known: &["set::each(numbers(), fn(_: Natural) { Nil }) == Nil"],
        seen: &["set::each(numbers(), fn(x) {
  SEEN(x)
})"],
    },
    Calls {
        path: "std::set::any",
        exact: &[
            "set::any(numbers(), fn(n) { n > 1 })",
            "set::any(numbers(), fn(n) { n > 2 })",
        ],
        known: &[],
        seen: &["set::any(numbers(), fn(x) {
  SEEN(x)
  x > 2
})"],
    },
    Calls {
        path: "std::set::all",
        exact: &[
            "set::all(numbers(), fn(n) { n > 1 })",
            "set::all(numbers(), fn(n) { n > 0 })",
        ],
        known: &[],
        seen: &["set::all(numbers(), fn(x) {
  SEEN(x)
  x > 0
})"],
    },
    Calls {
        path: "std::set::find",
        exact: &[
            "set::find(numbers(), fn(n) { n > 1 })",
            "set::find(numbers(), fn(n) { n > 2 })",
        ],
        known: &[],
        seen: &[
            "set::find(numbers(), fn(n) { n > 0 })",
            "set::find(numbers(), fn(x) {
  SEEN(x)
  x > 2
})",
        ],
    },
    Calls {
        path: "std::set::filter",
        exact: &[
            "set::contains(set::filter(numbers(), fn(n) { n > 1 }), 1)",
            "set::contains(set::filter(numbers(), fn(n) { n > 1 }), 2)",
        ],
        known: &["set::size(set::filter(numbers(), fn(n) { n > 1 })) <= 2"],
        seen: &[
            "set::to_sorted_list(set::filter(numbers(), fn(x) {
  SEEN(x)
  x > 1
}))",
            "set::size(set::filter(numbers(), fn(n) { n > 1 }))",
        ],
    },
    Calls {
        path: "std::set::map",
        exact: &[
            "set::contains(set::map(numbers(), double), 4)",
            "set::contains(set::map(numbers(), double), 3)",
        ],
        known: &["set::size(set::map(numbers(), double)) <= 2"],
        seen: &[
            "set::to_sorted_list(set::map(numbers(), fn(x) {
  SEEN(x)
  x * 3
}))",
            "set::size(set::map(numbers(), fn(_) { 1 }))",
        ],
    },
    Calls {
        path: "std::set::count",
        exact: &[],
        known: &["set::count(numbers(), fn(n) { n > 1 }) <= 2"],
        seen: &["set::count(numbers(), fn(x) {
  SEEN(x)
  x > 1
})"],
    },
];
