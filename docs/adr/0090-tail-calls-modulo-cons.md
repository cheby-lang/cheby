---
status: accepted
date: 2026-12-14
log: D-2244
---

# Tail calls modulo cons

A function's call of itself as the last part of a constructor, a tuple, a record update or a list literal's last spread, in tail position, is guaranteed not to grow the stack, as a tail call is (ADR-0006). The compiler finds these calls itself. Each function with such a call gets a clone that continues it by destination passing: the call builds the value around it with a placeholder in its hole, and the clone runs as a loop that fills the hole.

Without this, the common way of building a value in a language without loops, `Cons(h, map(t))` or `[f(h), ..map(t)]`, uses a frame per element and overflows the stack on a long input. Code then has to build in reverse and reverse again, or fold.

## Considered options

- An optimization of release builds only: smaller, but a debug build would panic where a release build returns a value.
- An attribute that asks for the transformation, as OCaml's `[@tail_mod_cons]`: visible, but syntax to learn for a property the compiler can see.
- Mutual recursion within a call cycle: covers more, but every function of a cycle needs a clone, and such builders are rare.
- Building in reverse and reversing, or continuation passing: no address of a hole is needed, but each element is allocated twice, or a closure is allocated per step.

## Consequences

- A guarantee is hard to take back: every backend, the JS one included, must implement it.
- In the clone, a tail call to another function becomes a call that fills the hole, one frame while it runs (D-2247). Loops of tail calls alone still run in constant stack.
- In the REPL a redefinition does not reach a running loop modulo cons (D-2249).
- A backtrace shows the function once for a whole chain of calls modulo cons.
