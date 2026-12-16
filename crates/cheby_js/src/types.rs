//! The type declarations that a build writes for TypeScript users: what
//! `program.mjs` and a bundle export (D-2254), and `cheby:ffi` (D-2265).

/// The types of `program.mjs` and of a bundle, the function `run` and its
/// options. A directory build writes them to [`PROGRAM_FILE`], and the bundle
/// `geo.mjs` has them in `geo.d.mts` beside it.
pub const PROGRAM: &str = include_str!("../../../runtime-js/program.d.mts");

/// The place of [`PROGRAM`] in a directory build.
pub const PROGRAM_FILE: &str = "program.d.mts";

/// The types of `cheby:ffi`. A directory build writes them to [`FFI_FILE`]
/// when it has the module itself ([`crate::foreign::FFI_FILE`]).
pub const FFI: &str = include_str!("../../../runtime-js/ffi.d.mts");

/// The place of [`FFI`] in a directory build.
pub const FFI_FILE: &str = "runtime-js/ffi.d.mts";
