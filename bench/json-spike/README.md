# The JSON decoder spike

The spike of package F3.1 (D-2566): two prototypes of `std::json`'s
decoders, measured on cheby-compare's `json_roundtrip` against Rust's
`serde_json`. F3.2 chose from these numbers (D-2871 to D-2878).

It is a package outside std, and nothing in the workspace builds or tests
it. It reads std only through its public API, the one from before F4, so it
builds with a toolchain from before that package (D-2911).

## The prototypes

- `src/a.cheby`, prototype A: today's decoders, written with `use`
  through `field`, `optional_field` and `then`, reading the text in one
  pass. It streams instead of probing the chain first (D-2872): a member
  the chain asks for next is decoded where it stands, and one it has not
  asked for yet is kept as its key and the offset of its value. A key that
  repeats a member the chain already took reads the object again with
  every member kept, which `parse_spans` does for every object.
- `src/b.cheby`, prototype B: `object1` to `object8`, which list an
  object's fields before it is read and build the value with a function.
  Keys are compared in place, values go into slots, and every decoder also
  reads a `json::Value`. `gen-object.mjs` writes the `objectN`
  functions from one template.
- `src/scan.cheby`: the reader both share: skipping and checking values,
  strings with their escapes, numbers, and errors as std reports them.
- `src/prim.cheby`: the two primitives that read text, over the public
  API. `kernel/prim.cheby` replaces it for the kernel build below.
- `src/checks.cheby`: test blocks that compare both prototypes with
  `json::parse` and `json::decode_value`: members out of order, extra and
  repeated, missing fields, wrong kinds, syntax errors and escaped keys.
- `src/main.cheby`: the benchmark. Its doc comment lists the variants.

## Building and running

From this directory, with a release toolchain built from this checkout:

```sh
cheby test
cheby build --release -o json_spike
./json_spike b ../../../cheby-compare/inputs/data/json-bench.json 9
```

The last argument may be followed by `decode`, which leaves out the
encoding and prints only the decoded records' count and checksum.

The kernel build reads text as code in std would. Apply `kernel/std.patch`
to the checkout, which makes `bytes::json_plain_end` and
`string::from_byte_range` public and adds `string::equals_byte_range`,
build the toolchain, copy this package, replace its `src/prim.cheby` with
`kernel/prim.cheby`, and build it with that toolchain. Revert the patch
afterwards: it changes std's public API.

The `keys-b` build is prototype B reading every plain key as a `String`,
as A does. Run `node gen-object.mjs --keys-as-text` in a copy, then
`cheby fmt` and `cheby build`.

`measure.py` runs the variants in interleaved rounds. Each round runs
every variant once, in an order that rotates, under `/usr/bin/time`, and
checks the output against cheby-compare's expected output. A last run of
each variant with `CHEBY_RT_STATS=1` gives the allocations and the peak
of live bytes. `--also NAME=EXE:VARIANT` adds a variant of another
executable, such as the kernel build.

```sh
python3 measure.py --exe json_spike --rust RUST --input json-bench.json \
  --reps 9 --rounds 12 --expected bench.out --also kernel-b=json_spike_kernel:b
```

The Rust baseline is cheby-compare's program, built in release with the
allocator of `counting.rs`, which counts allocations and the peak of live
bytes and prints both to stderr.

## The numbers

Read on 2026-12-22 on an Intel i5-8259U (4 cores, 8 threads, Linux) that
two other agents' builds shared, so the load average went from 2 to
over 100. The input is cheby-compare's `json-bench.json`, 15.4 MB, and each run
makes 9 passes over it. The variants are listed in `src/main.cheby`;
`kernel-` is the kernel build and `keys-b` the build of B with keys read
as `String`s. Allocations and peak live bytes come from one run and are
the same in every run.

### The roundtrip, quiet rounds

Of the 12 rounds of the main run, the first five ran with Rust at its floor
(0.92 to 1.06 s). Their medians:

| Variant             | Wall, median | Wall, min-max | Times Rust | Allocations | Peak live bytes | Peak RSS |
| ------------------- | ------------ | ------------- | ---------- | ----------- | --------------- | -------- |
| rust                | 1.03 s       | 0.92-1.06 s   | 1.0        | 3.2 M       | 57.9 MB         | 53 MB    |
| std                 | 7.48 s       | 7.13-9.19 s   | 7.3        | 123.0 M     | 140.3 MB        | 179 MB   |
| kernel-std          | 7.43 s       | 7.22-8.09 s   | 7.2        | 123.0 M     | 140.3 MB        | 179 MB   |
| a                   | 7.42 s       | 6.80-9.21 s   | 7.2        | 116.7 M     | 75.8 MB         | 116 MB   |
| kernel-a            | 5.93 s       | 5.67-6.83 s   | 5.8        | 98.2 M      | 75.8 MB         | 114 MB   |
| a-spans             | 13.29 s      | 10.18-15.31 s | 12.9       | 162.1 M     | 75.8 MB         | 116 MB   |
| kernel-a-spans      | 8.11 s       | 8.00-12.86 s  | 7.9        | 118.5 M     | 75.8 MB         | 116 MB   |
| b                   | 5.12 s       | 4.99-8.65 s   | 5.0        | 54.1 M      | 75.8 MB         | 116 MB   |
| kernel-b            | 4.79 s       | 4.71-5.90 s   | 4.7        | 51.8 M      | 75.8 MB         | 114 MB   |
| keys-b              | 5.45 s       | 5.34-6.53 s   | 5.3        | 70.3 M      | 75.8 MB         | 117 MB   |
| value-std           | 16.02 s      | 15.43-19.44 s | 15.6       | 226.5 M     | 335.7 MB        | 372 MB   |
| value-b-tree        | 4.42 s       | 4.29-4.95 s   | 4.3        | 64.1 M      | 178.3 MB        | 211 MB   |
| kernel-value-b-tree | 4.34 s       | 4.26-6.23 s   | 4.2        | 64.1 M      | 178.3 MB        | 210 MB   |
| value-b-text        | 7.22 s       | 7.00-8.52 s   | 7.0        | 70.9 M      | 185.3 MB        | 230 MB   |
| kernel-value-b-text | 6.93 s       | 6.76-7.43 s   | 6.7        | 68.6 M      | 185.3 MB        | 228 MB   |
| value-a-text        | 9.12 s       | 8.68-9.68 s   | 8.9        | 133.5 M     | 185.3 MB        | 230 MB   |
| kernel-value-a-text | 7.95 s       | 7.78-9.37 s   | 7.7        | 115.0 M     | 185.3 MB        | 218 MB   |

The `value-` variants decode a `json::Value` that `json::parse_value`
read once before the passes, so they are `json::decode_value` today, B
over the tree, and B or A through the text that `json::to_string` writes.

### A quiet rerun

The main session ran the core variants again on the same machine after
the agents' builds had ended, with a load average near 1: 7 interleaved
rounds of 9 passes each. The ranges are tight, and B's lead holds:

| Variant      | Wall, median | Wall, min-max | Allocations | Peak RSS |
| ------------ | ------------ | ------------- | ----------- | -------- |
| std          | 7.11 s       | 7.05-7.16 s   | 123.0 M     | 181 MB   |
| a            | 6.88 s       | 6.78-6.93 s   | 124.8 M     | 114 MB   |
| kernel-a     | 6.24 s       | 6.22-6.30 s   | 114.4 M     | 116 MB   |
| b            | 4.92 s       | 4.87-4.99 s   | 54.1 M      | 118 MB   |
| kernel-b     | 4.61 s       | 4.56-4.64 s   | 51.8 M      | 114 MB   |
| value-std    | 15.25 s      | 15.19-15.49 s | 226.5 M     | 372 MB   |
| value-b-tree | 4.22 s       | 4.17-4.27 s   | 64.1 M      | 216 MB   |

B takes 28% less time than A and 26% less with kernels, and makes less
than half its allocations, so the choice of D-2874 and D-2876 stands.

### The roundtrip, all 12 rounds

The load of the later rounds made every time 1.5 to 3 times longer, and
some runs ten times:

| Variant             | Wall, median | Wall, min-max  | CPU, median |
| ------------------- | ------------ | -------------- | ----------- |
| rust                | 2.62 s       | 0.92-17.13 s   | 1.74 s      |
| std                 | 22.98 s      | 7.13-69.52 s   | 14.79 s     |
| kernel-std          | 12.84 s      | 7.22-58.46 s   | 11.73 s     |
| a                   | 16.52 s      | 6.80-59.30 s   | 11.72 s     |
| kernel-a            | 13.18 s      | 5.67-52.16 s   | 11.28 s     |
| a-spans             | 19.76 s      | 10.18-132.94 s | 17.79 s     |
| kernel-a-spans      | 20.88 s      | 8.00-57.86 s   | 14.59 s     |
| b                   | 9.29 s       | 4.99-70.17 s   | 8.80 s      |
| kernel-b            | 10.84 s      | 4.71-54.98 s   | 9.30 s      |
| keys-b              | 19.11 s      | 5.34-41.48 s   | 11.52 s     |
| value-std           | 24.77 s      | 15.43-270.34 s | 23.50 s     |
| value-b-tree        | 9.11 s       | 4.29-46.94 s   | 8.47 s      |
| kernel-value-b-tree | 12.33 s      | 4.26-25.71 s   | 8.05 s      |
| value-b-text        | 11.87 s      | 7.00-98.70 s   | 10.95 s     |
| kernel-value-b-text | 19.23 s      | 6.76-147.70 s  | 13.63 s     |
| value-a-text        | 19.30 s      | 8.68-116.68 s  | 15.04 s     |
| kernel-value-a-text | 28.34 s      | 7.78-160.56 s  | 16.34 s     |

### Decoding only

A second run of 12 rounds with `decode`, under a load of about 40, so its
times are not comparable with those above. The Rust program has no such
mode.

| Variant        | Wall, median | Wall, min-max | Allocations | Peak live bytes | Peak RSS |
| -------------- | ------------ | ------------- | ----------- | --------------- | -------- |
| std            | 14.56 s      | 9.26-61.21 s  | 116.4 M     | 140.3 MB        | 151 MB   |
| kernel-std     | 14.67 s      | 9.11-45.44 s  | 116.4 M     | 140.3 MB        | 151 MB   |
| a              | 14.84 s      | 9.60-41.21 s  | 110.0 M     | 75.8 MB         | 104 MB   |
| kernel-a       | 10.96 s      | 6.58-68.46 s  | 91.6 M      | 75.8 MB         | 99 MB    |
| a-spans        | 21.04 s      | 14.94-54.64 s | 155.5 M     | 75.8 MB         | 104 MB   |
| kernel-a-spans | 16.78 s      | 11.85-72.15 s | 111.8 M     | 75.8 MB         | 104 MB   |
| b              | 10.75 s      | 5.07-28.28 s  | 47.4 M      | 75.8 MB         | 100 MB   |
| kernel-b       | 9.55 s       | 5.56-49.05 s  | 45.2 M      | 75.8 MB         | 97 MB    |

### Ratios within a round

The ratio of two variants' CPU times in the same round, as a median with
its range, holds across both runs:

| Ratio of CPU times             | Quiet rounds     | All 12 rounds    | Decode only      |
| ------------------------------ | ---------------- | ---------------- | ---------------- |
| A / B                          | 1.42 (1.05-1.83) | 1.36 (1.05-1.83) | 1.42 (1.14-1.86) |
| std / B                        | 1.44 (1.11-1.58) | 1.43 (1.11-2.05) | 1.53 (1.21-1.99) |
| kernel A / kernel B            | 1.23 (1.16-1.25) | 1.21 (1.15-1.26) | 1.27 (1.04-1.34) |
| B through text / over the tree | 1.65 (1.63-1.72) | 1.66 (1.13-1.72) | -                |

### How far to trust them

- The allocation counts and peaks of live bytes are exact.
- The ratios between variants hold to about 10 %: A takes 1.36 to 1.42
  times B's time in every run, with or without the encoding.
- The absolute times and the factors against Rust come from five quiet
  rounds on a shared laptop, not on the reference runner (D-1035), so read
  them to about 20 %. D-2567's goal is read by F4 on the reference runner.
- An earlier run of 10 rounds, with an older build of A that read keys as
  `String`s, gave the same order and ratios (A / B 1.40, std / B 1.37).
