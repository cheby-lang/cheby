---
status: accepted
date: 2026-11-22
log: D-1828
---

# A failure file next to the manifest

`cheby test` keeps the failing cases of properties in `cheby.failures`, next to `cheby.toml`. Each entry holds a replay token and the debug text of the values that the case drew. A test's entries run before its generated cases.

Until now `cheby test` wrote nothing into a project. The file is the first exception. With the fixed default seed (D-1807) a failing property fails the same way on every run without it, so the file earns its place in two cases: a failure that a run with `--seed random` found, and a failure whose shrinking is long.

A token is a list of choices, not a value. After a generator changes, a `draw` moves or the toolchain changes, the same choices can build another value, which usually passes. So an entry also stores what its case drew, and a replay that draws other text is reported as stale (D-1829).

## Considered options

- The seed and the printed values only: nothing to store, but a replay generates and shrinks again, and a schedule has no value to print.
- A token printed in the report and nothing stored: chosen as well, with `property::with_replay` to run it.
- A file that `cheby test` maintains: chosen by the user.
- Removing an entry when it passes, as Hypothesis's database does: a passing run would rewrite a committed file, and the case would be dropped just when it became a regression test.
- A file per module in `src/`, or a directory with a file per failure: `src/` holds only modules (D-162), and many small files with hashed names are harder to review than one sorted file.

## Consequences

- `cheby test` writes into the project, only when a property fails with a case the file does not hold, and never when `--no-failure-file` is passed.
- An entry never leaves the file by itself. Stale entries are named in a note, and `cheby test --prune-failures` removes them.
- An entry that passes cannot tell a fixed bug from a changed test body. A fixed bug is pinned best by a unit test written from the printed values.
- The file's syntax is part of the compatibility promise. The token's encoding is not (D-1808).
