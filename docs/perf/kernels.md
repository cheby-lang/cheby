# The kernel review (H5)

M6's package H5 reads each runtime kernel of `List`, `Map`, `Set`, `String` and `Bytes` against the same function in Cheby
(D-274, D-2486), and those of `std::heap`, which is a list. A kernel moves when the Cheby version takes at most 1.5 times
its time (D-855) on both targets, in debug and in release (D-3110, D-3111). The decisions are D-3110 to D-3123.

**Of the 112 kernels and intrinsics, 6 are Cheby now, one is an intrinsic, 5 are gone, and 93 stay.** The other 7 were
intrinsics already. No native kernel of std calls a Cheby closure any more. The moves need no new unsafe intrinsic besides
`map::upsert`'s, whose steps generated code ran before at each direct call.

The survey before the review expected 46 functions to move. That was too kind to the Cheby versions: the call of a small
kernel takes about 6 ns, so a function that makes two calls instead of one misses the factor on small inputs, and a loop
over bytes or code points misses it on every size.

## Verdicts

A number is the time of the Cheby version over the kernel's: the geometric mean over inputs of 8, 1,000 and 50,000 elements.
Above 1, the kernel is faster. The last column says how it was read:

- **A**: two builds of `cheby`, one with the kernel and one with the Cheby version in std, over
  `bench/runtime/kernels/calls` (D-3113). The cost of an empty call is taken off.
- **B**: a program with the Cheby version beside the call of the kernel. The call and the loop around it are in both times,
  so the number is a little too kind to the Cheby version.
- **C**: as B, with the empty call, or the empty loop for the `push` functions, taken off.

All are read against the kernels after D-3114, which made those that build a list up to 6 times faster.

| Kernel                                                                                                                  | Verdict   | Why                                                                                      | Debug        | Release      | JS            | Read           |
| ----------------------------------------------------------------------------------------------------------------------- | --------- | ---------------------------------------------------------------------------------------- | ------------ | ------------ | ------------- | -------------- |
| `list::take`, `drop`                                                                                                    | moved     | `slice` with one end fixed (D-3116)                                                      | 0.98, 1.22   | 0.97, 1.09   | 1.01, 1.00    | A              |
| `list::split_at`                                                                                                        | moved     | `take` and `drop`, the front first, so the back reuses the root (D-3116)                 | 1.12         | 1.05         | 1.00          | A              |
| `list::unique`                                                                                                          | stays     | over the factor                                                                          | 2.70         | 3.00         | 1.70          | B              |
| `list::append`                                                                                                          | stays     | the tree joins in O(log n), a loop of `push` does not                                    | 46           | 36           | 114           | B              |
| `list::length`, `get`, `set`, `slice`                                                                                   | stays     | reads or edits the tree                                                                  | –            | –            | –             | –              |
| `list::push`, `prepend`, `sort_with`                                                                                    | intrinsic | since D-1758 and D-1787; a merge sort in Cheby reads                                     | 5.68         | 7.46         | 2.71          | B, `sort_with` |
| `list`'s private `kernel_sort_with`                                                                                     | deleted   | only std's tests called it (D-3115)                                                      | –            | –            | –             | –              |
| `map::from_list`                                                                                                        | moved     | a fold of `insert` (D-3116)                                                              | 1.09         | 1.11         | 1.20          | A              |
| `map::has_key`                                                                                                          | moved     | `get` matched (D-3116)                                                                   | 1.29         | 1.07         | 1.15          | A              |
| `map::upsert`                                                                                                           | intrinsic | the steps of a direct call are its body (D-3117); the reading is the function as a value | 0.89         | 0.88         | 1.02          | A              |
| `map::pop`                                                                                                              | stays     | passes, but `get` and `remove` look the key up twice (D-3118)                            | 0.82 to 1.12 | 0.82 to 1.12 | 1.08 to 1.14  | A              |
| `map::is_empty`                                                                                                         | stays     | over the factor: a call of `size` against one load                                       | 2.11         | 1.85         | 1.04          | A              |
| `map::keys`, `values`                                                                                                   | stays     | over the factor, over `to_list`; a walk of the tree in Cheby would need its nodes        | 2.15         | 2.28         | 2.27          | B, `keys`      |
| `map::new`, `size`, `get`, `insert`, `remove`, `to_list`                                                                | stays     | reads or edits the tree                                                                  | –            | –            | –             | –              |
| `set::from_list`                                                                                                        | moved     | a fold of `insert` (D-3116)                                                              | 1.28         | 1.32         | 1.35          | A              |
| `set::contains`                                                                                                         | stays     | a tie in debug (D-3119)                                                                  | 1.45         | 1.08         | 1.08          | A              |
| `set::is_empty`                                                                                                         | stays     | over the factor, as `map::is_empty`                                                      | 1.72         | 1.75         | 1.07          | A              |
| `set::new`, `size`, `insert`, `remove`, `to_list` and the private `sys_get`                                             | stays     | reads or edits the tree                                                                  | –            | –            | –             | –              |
| `string::trim`                                                                                                          | stays     | over the factor on JS, and in debug                                                      | 1.61         | 1.43         | 2.16          | A              |
| `string::trim_start`, `trim_end`                                                                                        | stays     | over 2 at 8 characters in debug, and they need new unsafe intrinsics (D-3120)            | 1.39, 1.40   | 1.24, 1.27   | 1.37, 1.32    | A              |
| `string::remove_prefix`, `remove_suffix`                                                                                | stays     | pass, but need new unsafe intrinsics (D-3120)                                            | 1.12, 1.16   | 1.07, 1.10   | 1.25, 1.44    | A              |
| `string::starts_with`, `ends_with`                                                                                      | stays     | over the factor: `remove_prefix` copies the text it leaves                               | > 20         | > 20         | 5.31          | C              |
| `string::contains`                                                                                                      | stays     | over the factor where the text is found: `split_once` makes two strings                  | 5.83         | 6.32         | 1.13          | C              |
| `string::to_code_points`                                                                                                | stays     | `split` by `""` runs the same loop, slower, so a move saves one line (D-3120)            | 1.37         | 1.35         | the same code | B, to 1,000    |
| `string::pad_start`, `pad_end`                                                                                          | stays     | a tie: 1.34 to 1.56 in two readings; `pad_end` also grows in place                       | 1.34         | 1.38         | 1.25          | B, `pad_start` |
| `string::join`                                                                                                          | stays     | over the factor on native                                                                | 2.35         | 2.32         | 0.74          | B              |
| `string::repeat`                                                                                                        | stays     | over the factor                                                                          | 4.99         | 5.86         | 11            | B              |
| `string::split`                                                                                                         | stays     | over the factor                                                                          | 11           | 10           | 1.53          | B              |
| `string::words`                                                                                                         | stays     | over the factor                                                                          | 4.90         | 3.44         | 5.42          | B              |
| `string::reverse`                                                                                                       | stays     | over the factor                                                                          | 17           | 16           | 7.45          | B              |
| `string::to_code_point_values`                                                                                          | stays     | over the factor                                                                          | 3.98         | 3.04         | 3.51          | B              |
| `string::length`, `compare`, `split_once`, `from_bytes`, `from_byte_range`, `from_code_point_values`, `add_json_quoted` | stays     | not read: a loop over the bytes, and `bytes::index_of` below shows what one costs        | –            | –            | –             | –              |
| `string::add`, `slice`                                                                                                  | stays     | makes or cuts the text                                                                   | –            | –            | –             | –              |
| `string::grapheme_length`, `to_graphemes`, `lowercase`, `uppercase`                                                     | stays     | not read: Unicode's tables are in Rust and in the JavaScript engine                      | –            | –            | –             | –              |
| `bytes::index_of`                                                                                                       | stays     | over the factor, by the search of one byte                                               | 40           | 22           | 10            | B              |
| `bytes::to_list`                                                                                                        | stays     | over the factor                                                                          | 3.56         | 3.73         | 6.63          | B              |
| `bytes::from_list`                                                                                                      | stays     | over the factor on native                                                                | 4.36         | 4.28         | 0.86          | B              |
| `bytes::concat`                                                                                                         | stays     | over the factor                                                                          | 2.55         | 2.48         | 2.12          | B              |
| `bytes::read_i8`, `push_i8`                                                                                             | stays     | over the factor                                                                          | 4.39, 2.96   | 3.27, 1.85   | 2.32, 1.91    | C              |
| `bytes::read_u16_be`, `read_u16_le`                                                                                     | stays     | over the factor on JS, from two `get`s                                                   | 1.46         | 1.11         | 2.52          | C, `be`        |
| `bytes::read_u32_be`, `read_u32_le`                                                                                     | stays     | over the factor on JS, from four `get`s                                                  | 1.29         | 0.92         | 2.49          | B, `be`        |
| `bytes::read_u64_be`, `read_u64_le`                                                                                     | stays     | over the factor on JS, from two `read_u32`s                                              | 1.38         | 1.35         | 1.93          | C, `be`        |
| `bytes::read_i16_be`, `read_i16_le`                                                                                     | stays     | over the factor, over `read_u16`                                                         | 2.74         | 1.85         | 2.16          | C, `be`        |
| `bytes::read_i32_be`, `read_i32_le`                                                                                     | stays     | over the factor, over `read_u32`                                                         | 1.81         | 1.92         | 1.75          | C, `be`        |
| `bytes::read_i64_be`, `read_i64_le`                                                                                     | stays     | over the factor on native, over `read_u64`                                               | 2.32         | 2.43         | 1.30          | C, `be`        |
| `bytes::push_u16_be`, `push_u16_le`                                                                                     | stays     | over the factor, by two `push`es                                                         | 5.46         | 4.12         | 2.77          | C, `be`        |
| `bytes::push_u32_be`, `push_u32_le`                                                                                     | stays     | over the factor, by four `push`es                                                        | 2.56         | 2.48         | 2.01          | B, `be`        |
| `bytes::push_u64_be`, `push_u64_le`                                                                                     | stays     | over the factor, by two `push_u32`s                                                      | 4.79         | 3.35         | 4.01          | C, `be`        |
| `bytes::push_i16_be`, `push_i16_le`                                                                                     | stays     | over the factor, over `push_u16`                                                         | 2.32         | 2.11         | 1.99          | C, `be`        |
| `bytes::push_i32_be`, `push_i32_le`                                                                                     | stays     | over the factor on native, over `push_u32`                                               | 3.99         | 1.80         | 1.46          | C, `be`        |
| `bytes::push_i64_be`, `push_i64_le`                                                                                     | stays     | over the factor on native, over `push_u64`; the loop is not taken off                    | > 1.45       | > 1.35       | 1.25          | C, `be`        |
| `bytes::equals_range`, `json_plain_end`                                                                                 | stays     | not read: a loop over the bytes, as `index_of` is                                        | –            | –            | –             | –              |
| `bytes::new`, `length`, `get`, `push`, `slice`, `append`, `from_string`                                                 | stays     | reads or makes the bytes                                                                 | –            | –            | –             | –              |
| `heap`'s `sys_push`, `sys_pop`, `sys_from_list`, `sys_to_list`                                                          | intrinsic | since D-1787; D-1613's sift in Cheby reads                                               | 2.14         | 1.85         | 0.56          | B, `sys_push`  |
| `heap`'s four private `kernel_` functions                                                                               | deleted   | only std's tests called them (D-3115)                                                    | –            | –            | –             | –              |

A row without numbers has no Cheby version to read: the function is where Cheby reaches the representation, and a version in
Cheby would need a private unsafe intrinsic that does the same work. The rows that say "not read" have a version that D-3121
rules out without a benchmark.

The best of three rounds is read for each number of A. The same function in two builds, such as `map::pop` with the kernel in
both, reads 0.96 to 1.06, and a single size 0.85 to 1.16. The moved functions were read twice. The two readings differ by at most
0.06 in debug, 0.08 in release and 0.07 on JS, but for `split_at` on JS, which read 1.22 and 1.00.

## What stays though it passes

- `map::pop` promises one lookup (D-2146). `get` and `remove` hash the key twice and walk the tree twice, which the readings on
  integers and on keys of 220 characters do not show at the mean, but on JS the long keys read 1.68 at 50,000 entries.
- `string::remove_prefix` and `remove_suffix` need two private intrinsics that Cheby does not have: the length of a text in
  bytes, and a cut at a byte. A cut inside a code point would break a text, so the second is unsafe. Two kernels of one line each
  would go for it.
- `string::to_code_points` is `split` by `""`, whose loop in Rust stays either way. The move would save one line on each target
  and a common function would take a third more time.

## What the moves cost elsewhere

| What                                       | Before           | After            | Change               |
| ------------------------------------------ | ---------------- | ---------------- | -------------------- |
| Instructions of hello world's first use    | 8,318.6 million  | 8,349.6 million  | +31.0 million, 0.37% |
| The executable of `001_hello_world`, debug | 6,023,352 bytes  | 6,023,336 bytes  | -16                  |
| The same, stripped                         | 1,213,544 bytes  | 1,213,544 bytes  | 0                    |
| `cheby` itself, with the text of std in it | 43,974,880 bytes | 44,013,416 bytes | +38,536              |

D-3112 allows 83 million instructions. All of the 31 million came with the first group, whose change to std is the tests of
D-3115, which every first use parses. The build after it reads 8,356.0 million, and the moves took 6.4 million off.

## What is left

On JS, three kernels are slower than the same function in plain Cheby: `string::join` (0.74), `bytes::from_list` (0.86) and the
updates of `std::heap` (0.56). Their kernels in `std/*.mjs` are worth a look of their own. D-3110 keeps them kernels, since native
needs them.

## Reading it again

```sh
cargo build --release -p cheby_cli -p cheby_rt_exe
cd bench/runtime/kernels/calls
cheby run --release -- 100000 map::   # one line per function and size, in picoseconds
```

The kernels were read at the commit of D-3114 and D-3115, which still has all of them. The Cheby versions of `map::pop`, the
two `is_empty`, `set::contains` and the functions of `string` were read in a build that was never committed, since they stay.
