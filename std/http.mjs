// The kernels of std::http: the parsers of request and response heads, and
// a browser's `fetch` (D-2275).
//
// The parsers give what native's kernels give on every input: they accept
// and refuse what the `httparse` crate does with its default options, in
// the order in which it looks at the bytes. runtime-js/tests/http.test.mjs
// compares the two.

import { $bytes, $u8 } from "../runtime-js/bytes.mjs";
import { $isBrowser } from "../runtime-js/host.mjs";
import { failure, OTHER } from "../runtime-js/ioerror.mjs";
import { $listArray, $listOf } from "../runtime-js/list.mjs";
import { decode } from "../runtime-js/reader.mjs";
import { $None, $ok, $some, $T2, $T3 } from "../runtime-js/rt.mjs";
import { $world, current, park, wake } from "../runtime-js/sched.mjs";

/** The longest head, its empty line included (D-1013). */
const LIMIT = 65_536;
/** More headers than fit in a head of `LIMIT` bytes. */
const MAX_HEADERS = LIMIT / 4;

// What a step of the parser returns in place of the next position. The head
// needs more bytes, or has a fault, whose text is in `faults`.
const PARTIAL = -1;
const NEW_LINE = -2;
const TOKEN = -3;
const VERSION = -4;
const STATUS = -5;
const NAME = -6;
const VALUE = -7;
const TOO_MANY = -8;
const faults = {
  [NEW_LINE]: "invalid new line",
  [TOKEN]: "invalid token",
  [VERSION]: "invalid HTTP version",
  [STATUS]: "invalid response status",
  [NAME]: "invalid header name",
  [VALUE]: "invalid header value",
};

const CR = 13;
const LF = 10;
const SPACE = 32;
const TAB = 9;

/** 1 for each byte of a token: a method or a header's name. */
const token = new Uint8Array(256);
for (const c of "!#$%&'*+-.^_`|~0123456789") token[c.charCodeAt(0)] = 1;
for (let c = 65; c <= 90; c++) token[c] = token[c + 32] = 1;

/** Whether `b` is visible: no control, no space, not DEL. */
const visible = (b) => b > SPACE && b !== 127;

/** The end of the line break at `at`, whose first byte is `b`. */
const lineBreak = (d, at, b, fault) => {
  if (b === LF) return at + 1;
  if (b !== CR) return fault;
  if (at + 1 >= d.length) return PARTIAL;
  return d[at + 1] === LF ? at + 2 : fault;
};

/** The start of the first line that is not empty. */
const skipEmptyLines = (d) => {
  let at = 0;
  while (at < d.length) {
    const b = d[at];
    if (b !== CR && b !== LF) return at;
    at = lineBreak(d, at, b, NEW_LINE);
    if (at < 0) return at;
  }
  return PARTIAL;
};

const HTTP_1 = [72, 84, 84, 80, 47, 49, 46];

/** The end of `HTTP/1.0` or `HTTP/1.1` at `at`. */
const version = (d, at) => {
  // With eight bytes a wrong version is found at once. With fewer, a wrong
  // byte comes before the missing ones.
  for (let i = 0; i < 7; i++) {
    if (at + i >= d.length) return PARTIAL;
    if (d[at + i] !== HTTP_1[i]) return VERSION;
  }
  if (at + 7 >= d.length) return PARTIAL;
  const minor = d[at + 7];
  return minor === 48 || minor === 49 ? at + 8 : VERSION;
};

/** The end of the method at `at`: its space. */
const method = (d, at) => {
  const start = at;
  for (; at < d.length; at++) {
    const b = d[at];
    if (token[b] === 1) continue;
    return b === SPACE && at > start ? at : TOKEN;
  }
  return PARTIAL;
};

/** The end of the target at `at`: its space. */
const target = (d, at) => {
  const start = at;
  while (at < d.length && visible(d[at])) at++;
  if (at >= d.length) return PARTIAL;
  return d[at] === SPACE && at > start ? at : TOKEN;
};

/** The end of the status line whose code is at `at`. */
const status = (d, at) => {
  for (let i = 0; i < 3; i++, at++) {
    if (at >= d.length) return PARTIAL;
    if (d[at] < 48 || d[at] > 57) return STATUS;
  }
  if (at >= d.length) return PARTIAL;
  if (d[at] !== SPACE) return lineBreak(d, at, d[at], STATUS);
  for (at++; at < d.length; at++) {
    const b = d[at];
    if (b !== TAB && b !== SPACE && !visible(b)) return lineBreak(d, at, b, STATUS);
  }
  return PARTIAL;
};

/**
 * The end of the headers at `at`, their empty line included. It adds four
 * positions to `marks` for each header: the start and the end of the name
 * and of the value, which has no spaces and tabs around it.
 */
const headers = (d, at, marks) => {
  while (at < d.length) {
    let b = d[at];
    if (b === CR || b === LF) return lineBreak(d, at, b, NEW_LINE);
    const name = at;
    while (at < d.length && token[d[at]] === 1) at++;
    if (at >= d.length) return PARTIAL;
    if (d[at] !== 58 || at === name) return NAME;
    const nameEnd = at++;
    while (at < d.length && (d[at] === SPACE || d[at] === TAB)) at++;
    const value = at;
    let end = at;
    for (; at < d.length; at++) {
      b = d[at];
      if (visible(b)) end = at + 1;
      else if (b !== SPACE && b !== TAB) break;
    }
    if (at >= d.length) return PARTIAL;
    at = lineBreak(d, at, b, VALUE);
    if (at < 0) return at;
    if (marks.length === 4 * MAX_HEADERS) return TOO_MANY;
    marks.push(name, nameEnd, value, end);
  }
  return PARTIAL;
};

const invalid = (reason) => failure(400, "invalid HTTP head: " + reason);
const incomplete = $ok($None);

/**
 * What a parser gives: `at` is the end of the head or a code of above, and
 * `first(all)` the status or the request line, or null when it is not
 * UTF-8. `all` is the head's text when it is ASCII.
 */
const outcome = (data, d, at, marks, first) => {
  if (at === PARTIAL) return data.length > LIMIT ? tooLong() : incomplete;
  if (at > LIMIT || at === TOO_MANY) return tooLong();
  if (at < 0) return invalid(faults[at]);
  const whole = decode(d.subarray(0, at));
  const ascii = whole !== null && whole.length === at ? whole : null;
  const pairs = [];
  for (let i = 0; i < marks.length; i += 4) {
    let name;
    let value;
    if (ascii !== null) {
      name = ascii.slice(marks[i], marks[i + 1]);
      value = ascii.slice(marks[i + 2], marks[i + 3]);
    } else {
      name = decode(d.subarray(marks[i], marks[i + 1]));
      value = decode(d.subarray(marks[i + 2], marks[i + 3]));
      if (value === null) return invalid("a header value is not UTF-8");
    }
    pairs.push(new $T2(name.toLowerCase(), value));
  }
  return $ok($some(new $T3(first, $listOf(pairs), at)));
};
const tooLong = () => failure(431, "the head is over 64 KiB");

/** The bytes that a parser looks at: the longest head and one more. */
const windowOf = (data) => (data.length > LIMIT + 1 ? data.subarray(0, LIMIT + 1) : data);

/** The status, the headers and the length of the response head in `buffer`. */
export const sys_parse_response_head = (buffer) => {
  const data = $u8(buffer);
  const d = windowOf(data);
  const marks = [];
  let code = 0;
  let at = skipEmptyLines(d);
  if (at >= 0) at = version(d, at);
  if (at >= 0) at = at >= d.length ? PARTIAL : d[at] === SPACE ? at + 1 : VERSION;
  if (at >= 0) {
    const digits = at;
    at = status(d, at);
    if (at >= 0) {
      code = (d[digits] - 48) * 100 + (d[digits + 1] - 48) * 10 + (d[digits + 2] - 48);
      at = headers(d, at, marks);
    }
  }
  return outcome(data, d, at, marks, code);
};

/** The request line, the headers and the length of the request head in `buffer`. */
export const sys_parse_request_head = (buffer) => {
  const data = $u8(buffer);
  const d = windowOf(data);
  const marks = [];
  let line = "";
  let at = skipEmptyLines(d);
  if (at >= 0) {
    const start = at;
    at = method(d, at);
    if (at >= 0) at = target(d, at + 1);
    if (at >= 0) {
      const written = decode(d.subarray(start, at));
      if (written === null) at = TOKEN;
      else {
        at = version(d, at + 1);
        if (at >= 0) {
          line = written + " HTTP/1." + (d[at - 1] - 48);
          at = at >= d.length ? PARTIAL : lineBreak(d, at, d[at], NEW_LINE);
          if (at >= 0) at = headers(d, at, marks);
        }
      }
    }
  }
  return outcome(data, d, at, marks, line);
};

// A browser's client

/** The bytes of `text` in a string of one character each, which `fetch` sends. */
const byteString = (text) => {
  let out = "";
  for (const b of new TextEncoder().encode(text)) out += String.fromCharCode(b);
  return out;
};

/** The text of a header's value that `fetch` gives byte by byte, or null. */
const headerText = (value) => decode(Uint8Array.from(value, (c) => c.charCodeAt(0)));

/**
 * Sends a request with the browser's `fetch` (D-2275). `None` where std::http
 * sends it itself: with sockets, and in a case of a property (D-2263).
 */
export const sys_fetch = (method, address, fields, body) => {
  if (!$isBrowser || $world.current !== null) return $None;
  const w = current();
  const abort = new AbortController();
  const send = async () => {
    const response = await globalThis.fetch(address, {
      method,
      headers: $listArray(fields).map(({ f0: name, f1: value }) => [name, byteString(value)]),
      body: body === "" ? undefined : body,
      signal: abort.signal,
    });
    const data = $bytes(new Uint8Array(await response.arrayBuffer()));
    const pairs = [];
    for (const [name, value] of response.headers) {
      const text = headerText(value);
      if (text === null) return invalid("a header value is not UTF-8");
      pairs.push(new $T2(name, text));
    }
    return $ok(new $T3(response.status, $listOf(pairs), data));
  };
  send().then(
    (result) => wake(w, $some(result)),
    // The browser does not say why: another site may forbid the request.
    (e) => wake(w, $some(failure(OTHER, String(e.message ?? e)))),
  );
  return park(() => abort.abort(), "http::send");
};
