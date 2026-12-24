# M6's readings: the collections, the generic routine and the budgets

This document records three readings of M6 on one quiet machine, taken on 2026-12-24 at `eb5f22be`:
the collections' second reading (H4, D-3100), the gate of D-252 (R3, D-3101) and the budgets of
D-2483 with the first use of `cheby` (D-3102).

## How the numbers were taken

- Machine: an Intel Core i5-8259U, 4 cores and 8 threads, Linux, 30 GB. No build ran during a timed reading, and the
  machine was 95% idle. Its small services stayed on. The governor is `powersave` with turbo on.
- Three release builds of `cheby`: `eb5f22be` (now), `431e17d3` (the merge base with `main`, 2026-12-20) and
  `efb067e` (M2's checkpoint 4b, the tree of the first reading).
- Instructions come from `valgrind --tool=callgrind` 3.26 with `CHEBY_THREADS=1`, since the kernel denies `perf` here. A
  second build with line tables gives each instruction its inlined source line.

## The collections' second reading (H4)

**No collection moves to a runtime kernel.** Each takes 0.25 to 1.27 times the time of the persistent Rust tree `rc`,
under D-855's factor of 1.5.

`cargo xtask bench-run --group collections --runs 9` with the Rust baselines, Perceus, the default sizes, medians. The
`efb067e` column ran interleaved with a second run of the new binary, which read the same factors within 0.02.

| Collection         | Now     | Fastest to slowest | `rc`    | Factor now | Factor of `efb067e` | Factor, `--release` |
| ------------------ | ------- | ------------------ | ------- | ---------- | ------------------- | ------------------- |
| `multimap`         | 1.201 s | 1.157 to 1.683 s   | 3.576 s | 0.34       | 0.96                | 0.29                |
| `ordered_map`      | 0.648 s | 0.629 to 0.688 s   | 2.546 s | 0.25       | 0.79                | 0.21                |
| `ordered_multimap` | 1.033 s | 1.022 to 1.093 s   | 2.829 s | 0.37       | 0.96                | 0.35                |
| `ordered_set`      | 0.686 s | 0.674 to 0.726 s   | 2.635 s | 0.26       | 0.70                | 0.22                |
| `sorted_map`       | 1.847 s | 1.798 to 1.894 s   | 1.773 s | 1.04       | 1.31                | 0.87                |
| `sorted_multimap`  | 1.549 s | 1.521 to 1.582 s   | 1.380 s | 1.12       | 1.56                | 0.92                |
| `sorted_set`       | 1.843 s | 1.812 to 1.915 s   | 1.451 s | 1.27       | 1.62                | 1.03                |
| Geometric mean     |         |                    |         | 0.53       | 1.08                | 0.45                |

- The slowest `sorted_set` run over the fastest `rc` run is 1.33, so the noise does not reach 1.5. The slowest
  `multimap` run is the first of its nine, on an empty cache.
- For the ordered family and `multimap` the Rust variant is a tree where the runtime has its hashed index, so those
  factors compare different structures (D-855).
- Against the mutable Rust variants the factors are 2.5 to 8.5, which measures persistence (D-855).
- The factors depend on the machine. The first reading's binary read 0.48 to 0.96 on the Apple M3 and reads 0.70 to 1.62
  here. On this machine `sorted_set` and `sorted_multimap` would have missed the factor then.

### What moved

- **Since `efb067e`**, every program is faster, by 21% to 29% for the sorted family and by 61% to 68% for the other four.
  All seven checksums match the baseline's.
- The four that gained most also do less work: `ordered_map`, on which the other two ordered collections stand, keeps its
  order as links through the index and updates in place (D-1762), and `multimap` makes 5.3 M allocations where it made
  10.8 M.
- The sorted family allocates what it did, so its gain is in the generated code and the runtime.
- **Under `CHEBY_RC=naive`** the seven take 1.00 to 1.15 times their Perceus time, where the first reading had 1.03 to
  1.63. The sorted family still makes the baseline's allocations (17.8 M, 18.0 M and 21.0 M), and the others make 32% to
  70% fewer. The baseline's times are another machine's, so its Δ% says nothing here.
- **M6 itself cost nothing.** Against `431e17d3`, interleaved, the times are −1.7% to +1.8% (geometric mean +0.3%) in debug
  and −2.4% to −1.3% in release. In instructions, at a tenth of the size, the seven retire between 0.7% fewer and as
  many. The laws of `Compare` (D-3040 to D-3048) do not show, since the pair of `Int` is proved and its checks are left out.

## The gate of D-252 (R3)

D-2484 builds equality, hashing and debug printing per type only if the one runtime routine costs 5% or more of the
instructions of the language comparison's map-heavy programs. Two programs of the comparison use maps: `word_freq`
(`Map<String, Int>`) and `lru_cache` (an `OrderedMap<Int, Int>`). Both were built with `cheby build --release` and run at the
comparison's own sizes, 12.0 M words and 20 M operations. Their outputs match the expected ones.

| Part                                                       | `word_freq` | `lru_cache` |
| ---------------------------------------------------------- | ----------- | ----------- |
| `generic::hash_with_seed` without SipHash                  | 2.75%       | 3.37%       |
| `generic::equal`                                           | 3.12%       | none        |
| `keys_equal`, inlined into the map's search                | 0.43%       | 0.53%       |
| `key_hash`, inlined into the map's operations              | 0.19%       | 0.34%       |
| **Narrow: the routine without the hash function**          | **6.49%**   | **4.24%**   |
| SipHash-1-3, inlined into `hash_with_seed`                 | 6.24%       | 9.88%       |
| SipHash-1-3's `write`, over a `String`'s bytes             | 3.46%       | none        |
| **The routine as D-2484 names it, with its hash function** | **16.19%**  | **14.12%**  |
| `bcmp`, comparing two `String`s' bytes                     | 1.21%       | none        |
| **Wide: with the bytes compared**                          | **17.40%**  | **14.12%**  |
| All instructions                                           | 19.31 G     | 124.10 G    |

- **Counted:** the entry points, their leaf paths for integers and text, and the wrappers the map calls them through. The
  walk over layout tables (`walk_hash`, `walk_equal`) is never reached, since every key is an `Int` or a `String`. Debug
  printing is never called: neither program prints with `:?`.
- **Not counted in any reading:** the map's own search and copying (`Path::walk`, `Path::make_writable`, `find_hashed`), which
  take 36% and 49%, allocation and release, and `string::compare`, which sorts the words and is no part of the routine.
- **SipHash is the question.** D-281 makes it part of the routine. Code per type would hash the same bytes with the same
  function, so it would not remove it.
- The routine is called often and does little: 12.05 M hashes and 11.83 M comparisons in `word_freq`, 144.2 M hashes in
  `lru_cache`. A hash of an `Int` takes 114 instructions, 85 of them SipHash's.
- The counts repeat: a run of the same program differs by less than 0.1%.

### What code per type would give

- **As D-2484 is written, the gate is open**: 16% and 14%. Under the narrow reading it is open for `word_freq` and closed
  for `lru_cache`.
- **The gain is smaller than the share.** Of the narrow part, the tests of a word's tag, null and layout are about 2.3% of
  `word_freq` and at most 1% of `lru_cache`. The rest is the call itself, which a map kernel makes per key either way.
- **Half of it needs no code per type.** `walk_hash` and `walk_equal` are inlined into the entry points, so each leaf saves
  and restores six registers for a walk it does not take. With `#[inline(never)]` on the two, tried and not kept,
  `word_freq` retires 2.05% and `lru_cache` 2.08% fewer instructions, with the same output. The narrow reading would then
  be about 4.5% and 2.2%.

If it is built all the same, it takes:

1. Functions for equality, hashing and debug printing of each concrete type in release builds, made by `cheby_mir`. They
   write the same bytes into the same SipHash state, compare left to right, stop at a function value with the same panic,
   call the hooks of `@std_hooks`, and stay in constant stack on recursive types.
2. A way to give them to the kernels. The map, set and list kernels take uniform words and call the routine themselves,
   so each would get the two functions of the key's type as arguments, and so would generic code through its packages.
3. The differential test of D-1771 over every example and program of `bench/runtime`, and a property test of the new functions
   against the walk.

## The budgets (D-2483)

`cargo xtask bench-budgets`, five rounds. The limits belong to the reference runner (D-1035), so a verdict here is not
the nightly's. The `431e17d3` column shows what M6 moved. Its latency and ratio come from the same command, run after the
new one and not interleaved. Its throughput comes from five interleaved rounds of `xtask bench-build --jobs 1`, in which
the new tree read 23.1k, 22.0k and 23.4k.

| Budget                               | Limit           | Now     | Here   | `431e17d3` |
| ------------------------------------ | --------------- | ------- | ------ | ---------- |
| Edit to run, `wide`, one body        | at most 0.650 s | 0.505 s | met    | 0.498 s    |
| Edit to run, `wide`, `main`          | at most 0.650 s | 0.508 s | met    | 0.491 s    |
| Edit to run, `deep`, one body        | at most 6.500 s | 7.936 s | missed | 6.928 s    |
| Edit to run, `deep`, `main`          | at most 6.500 s | 7.981 s | missed | 6.974 s    |
| Lines/s/core, 108,559 lines, `small` | at least 20.0k  | 23.3k   | met    | 24.3k      |
| Lines/s/core, 100,091 lines, `large` | at least 20.0k  | 22.1k   | met    | 25.1k      |
| Lines/s/core, 108,978 lines, `wide`  | at least 20.0k  | 23.3k   | met    | 24.2k      |
| Lines/s/core, 1 M lines, `large`     | at least 20.0k  | 22.7k   | met    | not read   |
| Lines/s/core, 1.09 M lines, `wide`   | at least 20.0k  | 22.9k   | met    | not read   |
| Release to debug, `deep`, 108k lines | at most 3.00    | 1.39    | met    | 1.22       |

The new binary's rounds of one row are within 5% of each other. On empty caches the ratio is 1.72, and was 1.54.

- **`deep`'s edit is 14.5% slower than before M6's work**, 1.0 s, and 0.84 s of that is the phase `define`. The
  likely cause: since version 5 (D-2645, D-2646) a code record holds each function's debug info. A warm `cheby run` decodes and checks it for
  every function and then drops it: only a build that asks for full debug info reads it. At 100k lines, interleaved, the
  warm start is 6% slower (308 ms to 328 ms), and most of the added instructions are in the record's reader and the
  allocations behind it. D-1315's number left 14.2% above `deep`'s reading on the slowest runner, so the nightly may miss it.
- **Checking a large module is quadratic in its functions.** The cold `cheby check` of `large` at 100k lines, with 6 modules,
  took 133 ms and takes 332 ms. `has_requires_item` and `requires_checks` (`crates/cheby_types/src/check/contract.rs`) scan
  all items of the module for each function, and `SigCx::item_sig` and `check_fn_body` grew as much. The front end is about
  two thirds of `large`'s lost throughput.
- **The release build is 20% slower** on `deep` (2.38 s to 2.87 s) and the debug build 6%, which moves the ratio. The cause was
  not looked for.

### The first use of `cheby`: hello world

`hyperfine`, medians of 10 runs on an empty cache and 30 on a warm one, two rounds of each binary in turn. Where the two
rounds differ, both stand here.

| Command                 | Cache | `431e17d3`       | Now              |
| ----------------------- | ----- | ---------------- | ---------------- |
| `cheby check`           | empty | 348 and 372 ms   | 459 and 436 ms   |
| `cheby run`             | empty | 362 and 372 ms   | 459 and 465 ms   |
| `cheby build`           | empty | 535 and 534 ms   | 613 and 612 ms   |
| `cheby build --release` | empty | 1.34 and 1.31 s  | 1.58 and 1.57 s  |
| `cheby check`           | warm  | 10 and 9 ms      | 9 and 9 ms       |
| `cheby run`             | warm  | 11.6 and 12.0 ms | 12.5 and 12.6 ms |
| `cheby build`           | warm  | 193 and 194 ms   | 194 and 194 ms   |
| `cheby build --release` | warm  | 192 and 196 ms   | 197 and 195 ms   |
| The executable          |       | 2.1 ms           | 2.1 ms           |

The first use is 15% to 26% slower. The phase `std`, which checks and compiles the standard library once per machine and
version (D-980), went from 320 ms to 375 ms in `run` and from 1.14 s to 1.33 s in `build --release`: M6 added some 2,800
lines to `std`, most of them in `std::json`. The check went from 29 ms to 48 ms.

## Not measured

- The reference runner and the Apple M3. The numbers of the first reading and of D-1315 were taken there.
- Hardware counters such as cache misses, since `perf` is denied.
- The collections on JavaScript, which D-855 does not ask for.
