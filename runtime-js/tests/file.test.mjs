import assert from "node:assert/strict";
import * as fs from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";

import { $bytes, $u8 } from "../bytes.mjs";
import { $listToArray } from "../list.mjs";
import { $drop } from "../rt.mjs";
import * as file from "../../std/file.mjs";
import * as io from "../../std/io.mjs";

const root = fs.mkdtempSync(join(tmpdir(), "cheby-test-"));
after(() => fs.rmSync(root, { recursive: true, force: true }));
const at = (name) => join(root, name);

const bytes = (text) => $bytes(new TextEncoder().encode(text));
/** A result as its value, or "KIND MESSAGE". */
const show = ({ t, f0 }) => (t === 1 ? `${f0.f0} ${f0.f1}`.trim() : f0);
const option = (result) => {
  const value = show(result);
  return typeof value === "string" ? value : value.t === 1 ? null : value.f0;
};
const isWindows = process.platform === "win32";
const READ = 0;
const CREATE = 1;
const APPEND = 2;
const CREATE_NEW = 3;
const open = (path, mode) => {
  const { t, f0 } = file.sys_open(path, mode);
  assert.equal(t, 0);
  return f0;
};

test("whole files are read and written", () => {
  assert.equal(show(io.sys_write_file(at("a"), "x\xe9\n")), undefined);
  assert.equal(show(io.sys_read_file(at("a"))), "x\xe9\n");
  assert.deepEqual([...$u8(show(io.sys_read_file_bytes(at("a"))))], [120, 195, 169, 10]);
  assert.equal(show(io.sys_write_file_bytes(at("a"), $bytes(Uint8Array.of(255)))), undefined);
  assert.equal(show(io.sys_read_file(at("a"))), "3");
  assert.equal(show(io.sys_read_file(at("none"))), "1");
  assert.equal(show(io.sys_read_file("a\0b")), "13");
  assert.equal(show(io.sys_read_file(root)), "0 Is a directory");
  assert.equal(show(io.sys_read_file("")), "1");
});

test("a handle reads lines and bytes from one place", () => {
  fs.writeFileSync(at("lines"), "one\r\ntwo\nrest");
  const f = open(at("lines"), READ);
  assert.equal(option(file.sys_read_line(f)), "one");
  assert.equal(Buffer.from($u8(option(file.sys_read_bytes(f, 2)))).toString(), "tw");
  assert.equal(option(file.sys_read_line(f)), "o");
  assert.equal(option(file.sys_read_line(f)), "rest");
  assert.equal(option(file.sys_read_line(f)), null);
  // A file that grew is read further.
  fs.appendFileSync(at("lines"), "more\n");
  assert.equal(option(file.sys_read_line(f)), "more");
  assert.equal(show(file.sys_write(f, "x")), "13");
  assert.equal(show(file.sys_close(f)), undefined);
  assert.equal(show(file.sys_close(f)), "12");
  assert.equal(show(file.sys_read_line(f)), "12");
  $drop(f);
});

test("a handle writes, appends and creates only what is new", () => {
  const path = at("out");
  const f = open(path, CREATE);
  file.sys_write(f, "a\xe9");
  file.sys_write_bytes(f, bytes("b"));
  assert.equal(fs.readFileSync(path, "utf8"), "a\xe9b");
  assert.equal(show(file.sys_read_line(f)), "13");
  const { fd } = f;
  $drop(f);
  assert.throws(() => fs.fstatSync(fd), { code: "EBADF" });
  const more = open(path, APPEND);
  file.sys_write(more, "c");
  $drop(more);
  assert.equal(fs.readFileSync(path, "utf8"), "a\xe9bc");
  assert.equal(show(file.sys_open(path, CREATE_NEW)), "4");
  $drop(open(path, CREATE));
  assert.equal(fs.readFileSync(path, "utf8"), "");
  assert.equal(show(file.sys_open(root, READ)), "5");
  assert.equal(show(file.sys_open(root, CREATE)), "5");
  assert.equal(show(file.sys_open(at("none/x"), CREATE)), "1");
  // Windows says that nothing is there.
  assert.equal(show(file.sys_open(at("out/x"), READ)), isWindows ? "1" : "6");
});

test("directories are made, listed and removed", () => {
  const dir = at("d");
  assert.equal(show(file.sys_create_dir(dir)), undefined);
  assert.equal(show(file.sys_create_dir(dir)), "4");
  assert.equal(show(file.sys_create_dir(at("x/y"))), "1");
  assert.equal(show(file.sys_create_dir_all(at("d/e/f"))), undefined);
  assert.equal(show(file.sys_create_dir_all(at("d/e/f"))), undefined);
  // By bytes: UTF-16 would put the last two the other way round.
  const names = ["Z", "a", "b", "\u{ffee}", "\u{1f600}"];
  for (const name of names) fs.writeFileSync(join(dir, name), "");
  const listed = $listToArray(show(file.sys_list_dir(dir)));
  assert.deepEqual(listed, ["Z", "a", "b", "e", "\u{ffee}", "\u{1f600}"]);
  assert.equal(show(file.sys_create_dir_all(join(dir, "a"))), "4");
  assert.equal(show(file.sys_create_dir_all(join(dir, "a/b"))), "4");
  assert.equal(show(file.sys_list_dir(join(dir, "a"))), "6");
  assert.equal(show(file.sys_remove_dir(dir)), "7");
  assert.equal(show(file.sys_remove_dir(join(dir, "a"))), "6");
  assert.equal(show(file.sys_remove_file(join(dir, "e"))), "5");
  assert.equal(show(file.sys_remove_file(join(dir, "none"))), "1");
  fs.mkdirSync(at("kept"));
  fs.writeFileSync(at("kept/file"), "");
  fs.symlinkSync(at("kept"), join(dir, "link"));
  assert.equal(show(file.sys_remove_dir_all(dir)), undefined);
  assert.equal(fs.existsSync(dir), false);
  assert.equal(fs.existsSync(at("kept/file")), true);
  assert.equal(show(file.sys_remove_dir_all(at("kept/file"))), "6");
  assert.equal(show(file.sys_remove_dir_all(dir)), "1");
});

test("a name that is not UTF-8 is invalid data", { skip: process.platform !== "linux" }, () => {
  fs.mkdirSync(at("odd"));
  fs.writeFileSync(Buffer.concat([Buffer.from(at("odd/")), Buffer.of(0xff)]), "");
  assert.equal(show(file.sys_list_dir(at("odd"))), "3");
  assert.equal(show(file.sys_remove_dir_all(at("odd"))), undefined);
});

test("renaming moves files and reports why it cannot", () => {
  fs.writeFileSync(at("from"), "1");
  assert.equal(show(file.sys_rename(at("from"), at("to"))), undefined);
  assert.equal(fs.readFileSync(at("to"), "utf8"), "1");
  assert.equal(show(file.sys_rename(at("from"), at("to"))), "1");
  assert.equal(show(file.sys_rename(at("to"), "a\0")), "13");
});

test("info gives the size, the kind and the time", () => {
  const info = (path) => $listToArray(show(file.sys_info(path)));
  fs.writeFileSync(at("sized"), "12345");
  fs.utimesSync(at("sized"), 1_000_000_000.25, 1_000_000_000.25);
  assert.deepEqual(info(at("sized")), [5, 1, 1_000_000_000, 250_000_000]);
  assert.equal(info(root)[1], 2);
  assert.equal(info(isWindows ? "\\\\.\\NUL" : "/dev/null")[1], 0);
  assert.equal(show(file.sys_info(at("none"))), "1");
});

test("a temporary directory is new and the user's own", () => {
  const path = show(file.sys_create_temp_dir());
  try {
    assert.match(path, /[\\/]cheby-[0-9a-f]{16}$/);
    // Windows's temporary directory is the user's own already.
    if (!isWindows) assert.equal(fs.statSync(path).mode & 0o777, 0o700);
  } finally {
    fs.rmdirSync(path);
  }
});
