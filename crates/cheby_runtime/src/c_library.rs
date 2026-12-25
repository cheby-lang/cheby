//! The C functions that the runtime supplies where the system's C library
//! lacks them (D-3158): on Windows `arc4random_uniform`, which macOS, the
//! BSDs and glibc have. A package's own function of the name, or one of the
//! system's, comes first: the JIT asks [`supplied`] last, and a link takes
//! it for a name that nothing else defines.

/// The names supplied on Windows, each with the symbol of the runtime's own
/// function.
pub const SUPPLIED: &[(&str, &str)] = &[("arc4random_uniform", "cheby_rt_arc4random_uniform")];

/// The address of the function that the runtime supplies for `symbol` on
/// this system, if it does.
#[must_use]
pub fn supplied(symbol: &str) -> Option<*const u8> {
    #[cfg(windows)]
    if symbol == "arc4random_uniform" {
        #[expect(clippy::as_conversions, reason = "a function's address")]
        return Some(cheby_rt_arc4random_uniform as *const u8);
    }
    let _ = symbol;
    None
}

/// `uint32_t arc4random_uniform(uint32_t bound)`: a number from 0 up to but
/// not including `bound`, each as likely as the others, from the system's
/// random source; 0 for a bound below 2.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn cheby_rt_arc4random_uniform(bound: u32) -> u32 {
    // The first `2^32 mod bound` numbers would make some results likelier.
    let Some(skipped) = bound.wrapping_neg().checked_rem(bound) else {
        return 0;
    };
    loop {
        let drawn = getrandom::u32().unwrap_or_else(|error| {
            crate::panic::fatal(format_args!(
                "the operating system's random source failed: {error}"
            ))
        });
        if drawn >= skipped {
            return drawn.checked_rem(bound).unwrap_or(0);
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// D-3158: every number below the bound comes, and no other.
    // @decisions: D-3158
    #[test]
    fn arc4random_uniform_stays_below_its_bound() {
        assert_eq!(cheby_rt_arc4random_uniform(0), 0);
        assert_eq!(cheby_rt_arc4random_uniform(1), 0);
        let mut seen = [false; 6];
        for _ in 0..1000 {
            seen[usize::try_from(cheby_rt_arc4random_uniform(6)).unwrap()] = true;
        }
        assert_eq!(seen, [true; 6]);
        assert!(supplied("arc4random_uniform").is_some());
        assert!(supplied("arc4random").is_none());
    }
}
