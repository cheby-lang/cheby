# libmimalloc-sys 0.1.49, patched

A copy of [`libmimalloc-sys`](https://crates.io/crates/libmimalloc-sys) 0.1.49, as published,
which the workspace uses through `[patch.crates-io]` (D-2143, D-2144). It differs from the published crate
in two lines.

`build.rs` builds mimalloc with `MI_MAX_ALIGN_SIZE=8`. With mimalloc's default of 16, every request
of three, five or seven words takes the next even size class. A Cheby object needs only word
alignment (`abi::OBJECT_ALIGN`), and a request with a larger alignment reaches
`mi_malloc_aligned` (D-1790). With 8, a 24-byte object takes a 24-byte block instead of a 32-byte
one.

`c_src/mimalloc/v3/src/bitmap.c`, in `mi_bbitmap_try_find_and_clear_generic`: the first block
taken from a chunk without a size bin gives the chunk its bin wherever the block starts, not only
at the chunk's first slice. An arena is split into chunks of 32 MiB, and a search for a small page
looks at the chunks of the small bin before the chunks without a bin. The first chunk of an arena
starts with the arena's own data, so no block ever starts at its first slice and it never got a
bin. Once a second chunk held a small page, new small pages went to the fresh memory of that
chunk, and the pages a large free emptied in the first chunk stayed unused but resident.

To upgrade: copy the new published crate over this directory, without `.cargo-ok`,
`.cargo_vcs_info.json` and `Cargo.lock`, then make both changes again, unless mimalloc has fixed
the second. `cheby_rt_exe`'s `tests/mimalloc.rs` fails if either is missing.
