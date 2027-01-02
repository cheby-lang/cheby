//! The kernels of `std::regex` (D-3294, D-3295): running a program that
//! `std/regex.cheby` compiled from a pattern, and cutting a text at the
//! places that gives.
//!
//! - **A program** is a `Bytes` of little-endian 32-bit words. Its header is
//!   described at `assemble` in `std/regex.cheby`, and the instructions at the
//!   constants `op_…` there. `std/regex.mjs` runs the same programs, and a
//!   change of the format or of the rules changes the three files together.
//! - **Two searches take linear time.** `Backtrack` tries the ways through
//!   a program one after another and marks each pair of an instruction and a
//!   place, so that it takes none twice. Its marks fit `MARKS` bits, so it
//!   is for short texts. `Threads` goes through the text once and keeps a
//!   thread for each instruction that is alive, in the order in which the
//!   first search would try them. Both find the same match.
//! - **A program with a backreference or a lookaround** runs in `Backtrack`
//!   without marks. It counts its steps instead and gives up at a limit, and
//!   the JS kernel counts the same ones (D-3295).
//!
//! Places are byte offsets into UTF-8. The result has them in code points
//! too, which Cheby code shows. The kernels are effect-free, so constants may
//! run them.

use crate::abi::Word;
use crate::panic::fatal;
use crate::unwind::guard::guarded;
use crate::{list, string, values};

use engine::{Found, Program, TEST_ONLY, raw_match, search};

mod engine;

/// Appends every `std::regex` kernel symbol and its address to `out`.
pub(crate) fn kernels(out: &mut Vec<(&'static str, *const u8)>) {
    out.extend(all().iter().map(|kernel| (kernel.0, kernel.1)));
}

/// The std modules whose every kernel is registered here.
pub(crate) const COMPLETE: &[&str] = &["regex"];

/// A borrowed text, not checked again: a program searches one text once for
/// each match in it, so a search must not read all of it.
///
/// # Safety
///
/// `text` is the uniform word of a live `String`, borrowed.
unsafe fn str_arg<'a>(text: Word) -> &'a str {
    // SAFETY: forwarded from the caller.
    unsafe { string::as_str_unchecked(text) }
        .unwrap_or_else(|| fatal(format_args!("{text:#x} is not a String")))
}

/// A place that Cheby code gives back, checked.
fn place(text: &str, at: i64) -> usize {
    match usize::try_from(at) {
        Ok(at) if text.is_char_boundary(at) => at,
        _ => fatal(format_args!(
            "{at} is no place in a text of {} bytes",
            text.len()
        )),
    }
}

/// `regex::sys_find`, private: a raw match of `program` in `text` from the
/// byte `unit` on, which is the code point `point` (D-3294). `[]` when there
/// is none, and `[0]`, which is no raw match, when the search gave up (D-3295).
/// With the flag for a test alone, a match is `[0, 0]`.
///
/// # Safety
///
/// `program` is a live `Bytes`, and `prefix` and `text` are live `String`s,
/// borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_regex_sys_find(
    program: Word,
    prefix: Word,
    text: Word,
    unit: i64,
    point: i64,
    flags: i64,
) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let (program, prefix, text) =
            unsafe { (values::bytes_of(program), str_arg(prefix), str_arg(text)) };
        let from = place(text, unit);
        let numbers = match search(Program::new(program), prefix, text, from, flags) {
            Found::Match(slots) if flags & TEST_ONLY != 0 => {
                drop(slots);
                vec![0, 0]
            }
            Found::Match(slots) => raw_match(&slots, text, from, point),
            Found::Nothing => Vec::new(),
            Found::GaveUp => vec![0],
        };
        list::from_iter(numbers.into_iter().map(values::int_word))
    })
}

/// `regex::sys_cut`, private: the part of `text` from the byte `start` up to
/// the byte `end`, or up to its end for -1.
///
/// # Safety
///
/// `text` is a live `String`, borrowed for the call.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn cheby_regex_sys_cut(text: Word, start: i64, end: i64) -> Word {
    guarded(None, || {
        // SAFETY: forwarded from the caller.
        let contents = unsafe { str_arg(text) };
        let from = place(contents, start);
        let to = if end == -1 {
            contents.len()
        } else {
            place(contents, end)
        };
        // SAFETY: a live `String`, and both places are between characters.
        unsafe { string::keep_range(text, from..to.max(from), false) }
    })
}

/// A kernel: its symbol, its address, and its C signature.
type Kernel = (
    &'static str,
    *const u8,
    &'static [&'static str],
    &'static str,
);

/// Every kernel of `std::regex`.
#[expect(clippy::as_conversions, reason = "the addresses of functions")]
fn all() -> [Kernel; 2] {
    const W: &str = "Word";
    const I: &str = "i64";
    [
        (
            "cheby_regex_sys_find",
            cheby_regex_sys_find as *const u8,
            &[W, W, W, I, I, I],
            W,
        ),
        (
            "cheby_regex_sys_cut",
            cheby_regex_sys_cut as *const u8,
            &[W, I, I],
            W,
        ),
    ]
}

/// The C signatures of the kernels, for the cross-check against `std/`
/// in `symbols.rs`.
#[cfg(test)]
pub(crate) fn signatures() -> Vec<(&'static str, &'static [&'static str], &'static str)> {
    all().iter().map(|k| (k.0, k.2, k.3)).collect()
}
