---
status: accepted
date: 2026-12-16
log: D-2273
---

# Synchronous files and output on JS

On Node and Bun, the functions of `std::file`, the file functions of `std::io` and the writes to standard output and standard error call the host's synchronous API. They are not suspension points. Reads of standard input, sockets, children and `time::sleep` are `@async` and suspend the fiber.

On native every one of these is a wait. On JS a suspension point makes each of its callers a generator (ADR-0005), and most code prints or logs, so asynchronous output would colour most of a program. Synchronous writes also keep the order of output right with no queue. Standard input is the one wait among them that has no bound, a person or a pipe, and a synchronous read of it would stop every fiber and every timer.

## Considered options

- Everything synchronous: simplest, but a `read_line` that waits for a person freezes the program.
- Everything through `fs/promises`: nothing ever holds the thread, but every function that prints becomes a generator, and each call costs a turn of the host's loop.

## Consequences

- A large file read holds the other fibers for its length, the usual caveat of synchronous IO on Node.
- A write to a standard stream and a file operation are no decision points of a case of a property on JS, as D-1833 already says for the stream writes.
- A program that must stay responsive while it reads a large file on JS reads it in pieces and calls `fiber::yield_now` between them.
