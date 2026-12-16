// The texts the runtime itself writes: panic reports, the deadlock report and
// fatal errors, each to the byte of native's (D-701, D-724). It also finds the
// location of a stack overflow, which no generated code can give (D-2277).

import { $Panic } from "./rt.mjs";

/** Where a panic or a wait has no location that the program's text gives. */
export const $unknown = "<unknown location>";

/**
 * The report of a panic (§11.6): two lines, and with `CHEBY_BACKTRACE=1` the
 * host's own stack (D-2280).
 */
export const $panicReport = (panic) => {
  const text = `panicked at ${$locate(panic)}:\n${panic.message}\n`;
  return panic.stack === null ? text : `${text}backtrace:\n${frames(panic.stack)}\n`;
};

/** The stack text without the line that V8 puts first. */
const frames = (stack) => stack.replace(/^Error.*\n/, "").trimEnd();

/** The report of an error in the runtime or in a foreign drop function. */
export const $fatalReport = (message) => `fatal runtime error: ${message}\n`;

/**
 * The report of a deadlock (D-724) from the blocked fibers, each `{ op, at }`.
 * The lines are in the order of the locations, and those without one last.
 */
export const $deadlockReport = (blocked) => {
  const lines = blocked.map(({ op, at }) => ({ op, at, key: place(at) }));
  lines.sort((a, b) => {
    if (a.key === null || b.key === null) {
      if (a.key !== b.key) return a.key === null ? 1 : -1;
      return order(a.op, b.op);
    }
    return (
      order(a.key[0], b.key[0]) ||
      a.key[1] - b.key[1] ||
      a.key[2] - b.key[2] ||
      order(a.op, b.op)
    );
  });
  const listed = lines.map(({ op, at }) => `  blocked in ${op} at ${at}\n`).join("");
  return `fatal error: all fibers are blocked\n${listed}`;
};

/** `path:line:column` in its parts, or null. */
const place = (at) => {
  const parts = /^(.*):(\d+):(\d+)$/s.exec(at);
  return parts === null ? null : [parts[1], Number(parts[2]), Number(parts[3])];
};

/** The order of the UTF-8 bytes of two strings, which is that of code points. */
const order = (a, b) => {
  if (a === b) return 0;
  const x = Array.from(a, (c) => c.codePointAt(0));
  const y = Array.from(b, (c) => c.codePointAt(0));
  const n = Math.min(x.length, y.length);
  for (let i = 0; i < n; i++) if (x[i] !== y[i]) return x[i] - y[i];
  return x.length - y.length;
};

// Stack overflow

/** The tables of $positions that were not read yet, and what was read. */
const unread = [];
const positions = new Map();

/**
 * Registers the functions of a module that can take part in a recursion, as
 * a function that returns pairs of a function and the location of its name.
 * It runs only when a stack overflow is reported.
 *
 * The host names the functions of a full stack in its error's text, and this
 * is the one place where the runtime reads a function's name: it compares two
 * names that the same build gave, so a minified bundle works too.
 */
export const $positions = (table) => {
  unread.push(table);
};

/**
 * The panic for the host's error `e` of a full stack. Little of the stack may
 * be free when a scope catches it, so `$locate` reads the host's text later.
 */
export const $overflow = (e) => {
  const panic = new $Panic("stack overflow", null);
  panic.error = e;
  return panic;
};

/**
 * The location of a panic. That of a full stack is the innermost generated
 * function that can recur, where native's entry check would have failed, and
 * unknown when the host does not say.
 */
export const $locate = (panic) => {
  if (panic.location === null) {
    const { stack } = panic.error;
    panic.location = innermost(stack);
    if (panic.stack !== null) panic.stack = String(stack);
  }
  return panic.location;
};

const innermost = (stack) => {
  for (const table of unread.splice(0)) {
    for (const [f, at] of table()) positions.set(f.name, at);
  }
  if (typeof stack !== "string" || positions.size === 0) return $unknown;
  for (const line of stack.split("\n")) {
    // V8 writes "    at name (file:1:2)", and the other engines "name@file:1:2".
    const found = /^\s*at (?:async )?([\w$]+)/.exec(line) ?? /^([\w$]+)@/.exec(line);
    const at = found === null ? undefined : positions.get(found[1]);
    if (at !== undefined) return at;
  }
  return $unknown;
};
