//! What a function can reach of foreign code (§11.9, D-2534, D-2780).
//!
//! A contract, an invariant and the condition of a refined alias must not
//! reach a foreign function other than those a constant may use, directly
//! or through the functions they call (D-2534). Calls through function
//! values and `dyn` values count as reaching one (D-2557). The checker
//! finds this from the call graph of each module's bodies, and each
//! function's signature records what it found ([`crate::FnSig::reach`]),
//! so the check in a dependent reads only interfaces (D-246). It is the
//! one part of a signature that a body decides.
//!
//! The fact is parametric (D-2780): a generic function's calls through the
//! dictionaries of its bounds, and its calls of the function values that
//! its parameters hold, are recorded by position, and each call that
//! supplies the dictionaries and the values decides what they reach.

/// The modules of the standard library whose foreign functions a constant
/// may use, and so a contract (D-360, D-537, D-1660, D-2534):
/// effect-free, with the same result on every target. `option`'s one
/// kernel, `panic_at`, only panics. `bigint`'s results have one form on
/// every target (D-2104, D-2110), and `digest`'s hashes are the same
/// bytes on every target (D-2136). `regex` finds the same places on
/// every target (D-3294, D-3304).
pub const CONST_SAFE_MODULES: [&str; 20] = [
    "list", "map", "set", "string", "bytes", "int", "float", "f32", "i8", "i16", "i32", "i64",
    "u8", "u16", "u32", "u64", "option", "bigint", "digest", "regex",
];

/// Whether the foreign functions of the std module at `segments`, its
/// module path, are among those a constant may use (D-537). The caller
/// knows that the module is std's.
#[must_use]
pub fn const_safe_module(segments: &[String]) -> bool {
    matches!(segments, [std, module] if std == "std" && CONST_SAFE_MODULES.contains(&module.as_str()))
}

/// What a function can reach of foreign code, in its signature (D-2780).
/// A function that reaches nothing and calls through nothing it is given
/// has none ([`crate::FnSig::reach`] is `None`).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Reach {
    /// What its body can reach whatever it is given: the first such
    /// thing in the order of the body. Its contract is not counted, since
    /// a contract that reaches one is an error of its own.
    pub foreign: Option<Foreign>,
    /// The bounds whose dictionaries its body calls through, directly or
    /// by passing them on, by their place in the flat list of a call's
    /// dictionaries (each type parameter's bounds in written order), sorted.
    pub bounds: Box<[u32]>,
    /// The parameters whose function values its body calls, directly or
    /// by passing them on, by index, sorted.
    pub calls: Box<[u32]>,
    /// The bounds whose dictionaries a contract that a call of it checks
    /// calls through: its own clauses' and those of the calls it makes,
    /// in the order of [`Self::bounds`], sorted (D-2781).
    pub checks: Box<[u32]>,
}

impl Reach {
    /// Whether it records nothing, so a signature holds `None` instead.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.foreign.is_none()
            && self.bounds.is_empty()
            && self.calls.is_empty()
            && self.checks.is_empty()
    }

    /// Whether `other` gives every caller the same answers: the same
    /// positions, and a foreign function or none. The functions on the way
    /// show only in messages.
    #[must_use]
    pub fn same_for_callers(&self, other: &Self) -> bool {
        self.foreign.is_some() == other.foreign.is_some()
            && self.bounds == other.bounds
            && self.calls == other.calls
            && self.checks == other.checks
    }
}

/// A foreign function, or a call that can reach any function, that a
/// function can reach.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Foreign {
    pub target: ForeignTarget,
    /// The function it calls on the way, by its module path and name,
    /// such as `app::audit::log`. `None` when its own body holds the call
    /// or it is foreign itself.
    pub via: Option<Box<str>>,
}

/// What a [`Foreign`] reaches.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ForeignTarget {
    /// The `@external` function with this module path and name, such as
    /// `std::io::println`.
    Function(Box<str>),
    /// A call through a function value, which can reach any function
    /// (D-2557).
    Value,
    /// A call through a `dyn` value, which can reach any function
    /// (D-2557).
    Dyn,
}
