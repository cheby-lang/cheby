---
status: accepted
date: 2027-01-02
log: D-3294, D-3295
---

# One regex compiler in Cheby, and a matching kernel per target

`std::regex` parses a pattern and compiles it into a program in Cheby, and a small kernel runs the program: in Rust on native and in JavaScript on JS. We do not use Rust's `regex` crate, although it is more than ten times faster than what we build and the lockfile has it already.

Every std function gives the same result on every target (D-232). JavaScript has no engine that agrees with the crate: its `RegExp` can take exponential time, has other rules for groups in repetitions, and follows the host's version of Unicode. So JS needs an engine of ours in any case, and with the crate on native two engines with nothing in common would have to agree on every pattern, for ever. With one compiler, the syntax, the errors, the classes and the order of alternatives exist once. What exists twice is a loop over about a dozen instructions, which a test compares on both targets and with the crate.

The second reason is that a `Regex` of ours is plain data. A constant can hold it, so a pattern in a constant is checked when the package compiles and costs nothing at run time.

## Considered options

- **Rust's `regex` on native, an engine of ours on JS**: the fastest on native. Two engines, a handle that no constant can hold, and 1.45 MB more in an executable that uses it.
- **JavaScript's `RegExp` on JS**: no code of ours there. Other results than native, and exponential time on some patterns.
- **Cheby without kernels**: one source for everything. A search with lists of threads took about three times as long as the same design in Rust.

## Consequences

- Searching a long text costs tens of nanoseconds per byte where a thread is alive, and much less where the first character or a literal prefix can be searched for. A table of states built while searching can be added inside the kernels later without a visible change.
- The format of a program is private to `std/regex.cheby` and the two kernels, and they change together.
- A change of the matching rules is a change in two kernels.
