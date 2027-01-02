// The kernels of std/regex.cheby (D-3294, D-3295): running a program that was
// compiled from a pattern, and cutting a text at the places that gives.
//
// crates/cheby_runtime/src/regex/engine.rs runs the same programs by the same
// rules, takes the same two searches, and counts the same steps, so the two
// files change together. The format of a program is described at `assemble` and
// at the constants `op_…` in std/regex.cheby. Places here are indices of UTF-16
// code units.

import { $listOwning } from "../runtime-js/list.mjs";
import { $length } from "../runtime-js/string.mjs";

// The flags of sys_find.
const TEST_ONLY = 1;
const WHOLE_TEXT = 2;
const NO_EMPTY_FIRST = 4;
const INNER_ONLY = 8;

/** The words before the first instruction. */
const HEADER = 11;

/** The most marks of a search that tries one way after another in linear time. */
const MARKS = 1 << 18;

/** The steps of a search that backtracks, and more for each place it tries. */
const STEPS = 10_000_000;
const STEPS_PER_PLACE = 100;

/** A slot that holds no place. */
const UNSET = -1;

const MATCH = 0;
const CHAR = 1;
const SET = 2;
const ANY = 3;
const NOT_NEWLINE = 4;
const SPLIT = 5;
const JUMP = 6;
const SAVE = 7;
const ASSERT = 8;
const TURN = 9;
const BACK = 10;

/** The words of each program that ran, by its `Bytes`. */
const programs = new WeakMap();

const wordsOf = (program) => {
  let words = programs.get(program);
  if (words === undefined) {
    const { u, s, n } = program;
    const view = new DataView(u.buffer, u.byteOffset + s, n);
    words = new Int32Array(n >> 2);
    for (let i = 0; i < words.length; i++) words[i] = view.getInt32(i << 2, true);
    programs.set(program, words);
  }
  return words;
};

/** Whether the class at the word `at` of the classes has `code`. */
const classHas = (words, at, code) => {
  const start = words[10] + at;
  if (code < 128) return ((words[start + (code >> 5)] >> (code & 31)) & 1) === 1;
  let low = 0;
  let high = words[start + 4];
  while (low < high) {
    const middle = (low + high) >> 1;
    const range = start + 5 + 2 * middle;
    if (code < words[range]) high = middle;
    else if (code > words[range + 1]) low = middle + 1;
    else return true;
  }
  return false;
};

/** What `code` folds to (D-3297). */
const fold = (words, code) => {
  const table = words[9];
  let low = 0;
  let high = table === 0 ? 0 : words[table];
  while (low < high) {
    const middle = (low + high) >> 1;
    const pair = table + 1 + 2 * middle;
    if (code < words[pair]) high = middle;
    else if (code > words[pair]) low = middle + 1;
    else return words[pair + 1];
  }
  return code;
};

/** Whether the instruction at the word `i`, which takes a character, takes `code`. */
const takes = (words, i, code) => {
  switch (words[i]) {
    case CHAR:
      return words[i + 1] === code;
    case SET:
      return classHas(words, words[i + 1], code);
    case ANY:
      return true;
    default:
      return code !== 10;
  }
};

/** The code point that ends at `at`, which is not 0. */
const previous = (text, at) => {
  const unit = text.charCodeAt(at - 1);
  return (unit & 0xfc00) === 0xdc00 ? text.codePointAt(at - 2) : unit;
};

const isWord = (c) =>
  (c >= 97 && c <= 122) || (c >= 65 && c <= 90) || (c >= 48 && c <= 57) || c === 95;

/** Whether the condition `place`, one of `at_…` in std/regex.cheby, holds. */
const holds = (text, place, at) => {
  // NaN at an end, which is no character of a word.
  const before = text.charCodeAt(at - 1);
  const after = text.charCodeAt(at);
  switch (place) {
    case 0:
      return at === 0;
    case 1:
      return at === text.length;
    case 2:
      return at === 0 || before === 10;
    case 3:
      return at === text.length || after === 10;
    case 4:
      return isWord(before) !== isWord(after);
    default:
      return isWord(before) === isWord(after);
  }
};

/** What a search is asked for, and what it needs to know of the program. */
class Query {
  constructor(words, prefix, text, flags) {
    this.words = words;
    this.prefix = prefix;
    this.text = text;
    this.size = words[0];
    this.whole = (flags & WHOLE_TEXT) !== 0;
    this.anchored = this.whole || (words[3] & 2) !== 0;
    this.backtracks = (words[3] & 1) !== 0;
    this.narrow = (words[3] & 4) !== 0;
    /** The slots that a match keeps: none, or two for each group. */
    this.kept = (flags & TEST_ONLY) === 0 ? 2 * words[2] : 0;
  }

  /** Whether the character at `at` may start a match. */
  mayStart(at) {
    if (!this.narrow) return true;
    const unit = this.text.charCodeAt(at);
    if (unit < 128) return ((this.words[4 + (unit >> 5)] >> (unit & 31)) & 1) === 1;
    return unit >= 128 && this.words[8] === 1;
  }

  /** The first place from `at` on where a match can start, or -1. */
  candidate(at) {
    if (this.anchored) return at;
    if (this.prefix !== "") return this.text.indexOf(this.prefix, at);
    if (!this.narrow) return at;
    const { length } = this.text;
    for (let i = at; i < length; i++) {
      // No match starts in the middle of a pair.
      if (this.mayStart(i) && !(i > at && this.inPair(i))) return i;
    }
    return -1;
  }

  inPair(at) {
    return (
      (this.text.charCodeAt(at) & 0xfc00) === 0xdc00 &&
      (this.text.charCodeAt(at - 1) & 0xfc00) === 0xd800
    );
  }

  /** The place behind the character at `at`. */
  after(at) {
    return at + (this.text.codePointAt(at) > 0xffff ? 2 : 1);
  }
}

// The two searches return the slots of a match, or one of these.

const NOTHING = 0;
const GAVE_UP = 1;

/**
 * Tries one way after another. In linear time, it marks each pair of an
 * instruction and a place and takes none twice. Else it counts its steps.
 */
class Backtrack {
  constructor(query, from) {
    const { words, size, text, backtracks } = query;
    this.query = query;
    this.from = from;
    this.slots = new Array(words[1]).fill(UNSET);
    /** What is left to try, as pairs: an instruction and a place, or -1 - a slot and its value. */
    this.jobs = [];
    this.marks = backtracks
      ? undefined
      : new Uint32Array(Math.ceil((size * (text.length - from + 1)) / 32));
    this.steps = 0;
    this.limit = STEPS;
  }

  search() {
    const { query, slots } = this;
    for (let at = this.from; ; ) {
      const start = query.candidate(at);
      if (start < 0) return NOTHING;
      this.limit += STEPS_PER_PLACE;
      const end = this.run(0, start, true);
      if (end === -2) return GAVE_UP;
      if (end >= 0) {
        slots[0] = start;
        slots[1] = end;
        slots.length = Math.max(2, query.kept);
        return slots;
      }
      if (query.anchored || start >= query.text.length) return NOTHING;
      at = query.after(start);
    }
  }

  /**
   * Runs the code from `pc` on at `at`: the place of its match, -1 when it
   * fails, and -2 when it gives up. `top` is false for the code of a
   * lookaround. After a match the jobs that were not done stay.
   */
  run(pc, at, top) {
    const { jobs, slots } = this;
    const base = jobs.length;
    jobs.push(pc, at);
    while (jobs.length > base) {
      const value = jobs.pop();
      const job = jobs.pop();
      if (job < 0) {
        slots[-1 - job] = value;
        continue;
      }
      const end = this.follow(job, value, top);
      if (end !== -1) return end;
    }
    return -1;
  }

  /** Follows one way from `pc` and `at` to its end, as `run` returns it. */
  follow(pc, at, top) {
    const { query, jobs, slots, marks, from } = this;
    const { words, text, size } = query;
    for (;;) {
      if (marks === undefined) {
        this.steps++;
        if (this.steps > this.limit) return -2;
      } else {
        const bit = (at - from) * size + pc;
        const mark = 1 << (bit & 31);
        if ((marks[bit >> 5] & mark) !== 0) return -1;
        marks[bit >> 5] |= mark;
      }
      const i = HEADER + 3 * pc;
      const a = words[i + 1];
      const b = words[i + 2];
      switch (words[i]) {
        case MATCH:
          return top && query.whole && at !== text.length ? -1 : at;
        case CHAR:
        case SET:
        case ANY:
        case NOT_NEWLINE: {
          if (b === 1) {
            if (at === 0) return -1;
            const code = previous(text, at);
            if (!takes(words, i, code)) return -1;
            at -= code > 0xffff ? 2 : 1;
          } else {
            if (at >= text.length) return -1;
            const code = text.codePointAt(at);
            if (!takes(words, i, code)) return -1;
            at += code > 0xffff ? 2 : 1;
          }
          pc++;
          break;
        }
        case SPLIT:
          jobs.push(pc + b, at);
          pc += a;
          break;
        case JUMP:
          pc += a;
          break;
        case SAVE:
          jobs.push(-1 - a, slots[a]);
          slots[a] = at;
          pc++;
          break;
        case ASSERT:
          if (!holds(text, a, at)) return -1;
          pc++;
          break;
        case TURN:
          if (slots[a] !== at) pc++;
          else if (slots[a + 1] === at) pc += b;
          // A turn that takes nothing counts only as the first one.
          else return -1;
          break;
        case BACK:
          at = this.again(a, at, (b & 1) === 1, (b & 2) === 2);
          if (at < 0) return -1;
          pc++;
          break;
        default: {
          // A lookaround.
          const base = jobs.length;
          const end = this.run(pc + 1, at, false);
          if (end === -2) return -2;
          if (a === 1) {
            if (end >= 0) {
              this.undo(base);
              return -1;
            }
          } else {
            if (end < 0) return -1;
            this.keepWrites(base);
          }
          pc += b;
        }
      }
    }
  }

  /** Undoes the writes since the jobs were `base` and drops the other jobs. */
  undo(base) {
    const { jobs, slots } = this;
    while (jobs.length > base) {
      const value = jobs.pop();
      const job = jobs.pop();
      if (job < 0) slots[-1 - job] = value;
    }
  }

  /** Drops the ways since the jobs were `base` and keeps what undoes the writes. */
  keepWrites(base) {
    const { jobs } = this;
    let to = base;
    for (let i = base; i < jobs.length; i += 2) {
      if (jobs[i] < 0) {
        jobs[to++] = jobs[i];
        jobs[to++] = jobs[i + 1];
      }
    }
    jobs.length = to;
  }

  /**
   * The place after the text of `group` at `at`, or before it with `back`, or
   * -1. A character of the group is a step.
   */
  again(group, at, back, either) {
    const { words, text } = this.query;
    const start = this.slots[2 * group];
    const end = this.slots[2 * group + 1];
    if (start < 0 || end < start) return -1;
    let own = back ? end : start;
    const stop = back ? start : end;
    while (own !== stop) {
      this.steps++;
      if (back ? at === 0 : at >= text.length) return -1;
      const code = back ? previous(text, own) : text.codePointAt(own);
      const other = back ? previous(text, at) : text.codePointAt(at);
      if (code !== other && !(either && fold(words, code) === fold(words, other))) return -1;
      const by = back ? -1 : 1;
      own += code > 0xffff ? 2 * by : by;
      at += other > 0xffff ? 2 * by : by;
    }
    return at;
  }
}

/**
 * The threads at one place, in the order in which the other search would come
 * to them.
 */
class Alive {
  constructor(size, kept) {
    this.order = new Int32Array(size);
    this.count = 0;
    this.place = new Int32Array(size);
    this.slots = new Int32Array(size * kept);
  }

  /** Adds the instruction `pc`. False when it was there. */
  insert(pc) {
    const at = this.place[pc];
    if (at < this.count && this.order[at] === pc) return false;
    this.place[pc] = this.count;
    this.order[this.count++] = pc;
    return true;
  }
}

/** Goes through the text once, with a thread for each instruction that is alive. */
class Threads {
  constructor(query) {
    this.query = query;
    this.slots = new Int32Array(query.kept);
    this.jobs = [];
  }

  search(from) {
    const { query, slots } = this;
    const { words, text, size, kept, anchored } = query;
    let now = new Alive(size, kept);
    let then = new Alive(size, kept);
    let best = NOTHING;
    for (let at = from; ; ) {
      if (now.count === 0) {
        if (best !== NOTHING || (anchored && at !== from)) break;
        at = query.candidate(at);
        if (at < 0) break;
      }
      if (best === NOTHING && (at === from || !anchored) && query.mayStart(at)) {
        slots.fill(UNSET);
        if (kept > 0) slots[0] = at;
        this.add(now, 0, at);
      }
      const code = at < text.length ? text.codePointAt(at) : -1;
      const next = at + (code > 0xffff ? 2 : 1);
      for (let k = 0; k < now.count; k++) {
        const pc = now.order[k];
        const i = HEADER + 3 * pc;
        const op = words[i];
        if (op === MATCH) {
          if (query.whole && code >= 0) continue;
          if (kept === 0) return [];
          best = Array.from(now.slots.subarray(pc * kept, (pc + 1) * kept));
          best[1] = at;
          // The threads behind this one are ways that come later.
          break;
        }
        if (code >= 0 && op >= CHAR && op <= NOT_NEWLINE && takes(words, i, code)) {
          for (let j = 0; j < kept; j++) slots[j] = now.slots[pc * kept + j];
          this.add(then, pc + 1, next);
        }
      }
      if (code < 0) break;
      at = next;
      const old = now;
      now = then;
      then = old;
      then.count = 0;
    }
    return best;
  }

  /** Adds the threads that `first` leads to at `at` without taking a character. */
  add(alive, first, at) {
    const { query, jobs, slots } = this;
    const { words, text, kept } = query;
    jobs.push(first, 0);
    while (jobs.length > 0) {
      const value = jobs.pop();
      let pc = jobs.pop();
      if (pc < 0) {
        slots[-1 - pc] = value;
        continue;
      }
      while (alive.insert(pc)) {
        const i = HEADER + 3 * pc;
        const op = words[i];
        const a = words[i + 1];
        if (op === SPLIT) {
          jobs.push(pc + words[i + 2], 0);
          pc += a;
        } else if (op === JUMP) {
          pc += a;
        } else if (op === SAVE) {
          if (a < kept) {
            jobs.push(-1 - a, slots[a]);
            slots[a] = at;
          }
          pc++;
        } else if (op === ASSERT) {
          if (!holds(text, a, at)) break;
          pc++;
        } else {
          for (let j = 0; j < kept; j++) alive.slots[pc * kept + j] = slots[j];
          break;
        }
      }
    }
  }
}

/** Searches from `from` on with the flags of sys_find. */
const search = (query, from, flags) => {
  const run = (start) => {
    const marked = query.size * (query.text.length - start + 1) <= MARKS;
    return marked || query.backtracks
      ? new Backtrack(query, start).search()
      : new Threads(query).search(start);
  };
  const emptyAt = (found, at) => typeof found === "object" && found[0] === at && found[1] === at;
  let found = run(from);
  if ((flags & NO_EMPTY_FIRST) !== 0 && emptyAt(found, from)) {
    // The next match starts at least one character later.
    found =
      query.anchored || from >= query.text.length ? NOTHING : run(query.after(from));
  }
  return (flags & INNER_ONLY) !== 0 && emptyAt(found, query.text.length) ? NOTHING : found;
};

/**
 * A raw match: for each pair of slots its places in units, and then in code
 * points, where the unit `unit` is the code point `point`.
 */
const rawMatch = (slots, text, unit, point) => {
  const places = slots.filter((at) => at !== UNSET).sort((a, b) => a - b);
  const points = new Map();
  let from = unit;
  let count = point;
  for (const at of places) {
    // A group in a lookbehind may start before the match.
    if (at < from) {
      from = 0;
      count = 0;
    }
    if (at > from) count += $length(text.slice(from, at));
    from = at;
    points.set(at, count);
  }
  const out = [];
  for (let i = 0; i < slots.length; i += 2) {
    const start = slots[i];
    const end = slots[i + 1];
    if (start === UNSET || end === UNSET) out.push(-1, -1, -1, -1);
    else out.push(start, end, points.get(start), points.get(end));
  }
  return out;
};

export const sys_find = (program, prefix, text, unit, point, flags) => {
  const query = new Query(wordsOf(program), prefix, text, flags);
  const found = search(query, unit, flags);
  if (found === NOTHING) return $listOwning([]);
  if (found === GAVE_UP) return $listOwning([0]);
  return $listOwning((flags & TEST_ONLY) !== 0 ? [0, 0] : rawMatch(found, text, unit, point));
};

export const sys_cut = (text, start, end) => (end < 0 ? text.slice(start) : text.slice(start, end));
