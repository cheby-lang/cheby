// Writes the `objectN` functions of `src/b.cheby`, which differ only in N,
// from one template: everything after the line `// Objects` is replaced.
// Run it from this directory with `node gen-object.mjs`, then `cheby fmt`.
//
// With `--keys-as-text`, each plain key is read as a `String` and compared
// with the fields' names, as prototype A compares it, instead of in place.
// That variant is for a measurement only: the README says how to build it.

import { readFileSync, writeFileSync } from "node:fs";

const largest = 8;
function genObject(n, keysAsText = false) {
  const L = 'abcdefgh'.slice(0, n).split('');
  const T = 'ABCDEFGH'.slice(0, n).split('');
  const tps = T.join(', ');
  const fieldsParams = L.map((l, k) => `f${l}: Field<${T[k]}>`).join(', ');
  const fargs = L.map(l => `f${l}`).join(', ');
  const absents = L.map(l => `f${l}.absent`).join(', ');
  const S = `Slots${n}<${tps}>`;
  const sig = (name, extra, ret) => `priv fn ${name}<${tps}, R>(\n  build: fn(${tps}) -> R,\n${L.map((l,k)=>`  f${l}: Field<${T[k]}>,\n`).join('')}${extra.map(e=>`  ${e},\n`).join('')}) -> ${ret}`;
  let out = '';
  out += `/// The slots of an object of ${n} field${n>1?'s':''} while it is read: each field's value, its\n/// errors, and one bit of \`found\` for each field read.\ntype Slots${n}<${tps}> {\n${L.map((l,k)=>`  ${l}: ${T[k]},\n`).join('')}${L.map(l=>`  e${l}: scan::Errors,\n`).join('')}  found: Int,\n}\n\n`;
  out += `/// Decodes an object with the field${n>1?'s':''} given, reading each member once, and\n/// builds its value with \`build\`.\npub fn object${n}<${tps}, R>(\n  build: fn(${tps}) -> R,\n${L.map((l,k)=>`  f${l}: Field<${T[k]}>,\n`).join('')}) -> Decoder<R> {\n`;
  out += `  let start = Slots${n} {\n${L.map(l=>`    ${l}: f${l}.absent,\n`).join('')}${L.map(l=>`    e${l}: scan::NoErrors,\n`).join('')}    found: 0,\n  }\n`;
  out += `  Decoder {\n    text: fn(data, i) { text${n}(build, ${fargs}, start, data, i) },\n    tree: fn(value) { tree${n}(build, ${fargs}, start, value) },\n    placeholder: build(${absents}),\n  }\n}\n\n`;
  // text
  out += `/// Reads the object at \`i\`, or records a mismatch.\n` + sig(`text${n}`, [`start: ${S}`, 'data: bytes::Bytes', 'i: Int'], 'scan::Got<R>') + ` {\n`;
  out += `  let j = scan::space(data, i)\n  case bytes::get(data, j) {\n    Some(0x7B) => {\n      let first = scan::space(data, j + 1)\n      case bytes::get(data, first) {\n        Some(0x7D) => close${n}(build, ${fargs}, start, first + 1)\n        _ => members${n}(build, ${fargs}, start, data, first)\n      }\n    }\n    _ => scan::mismatch("Object", build(${absents}), data, j)\n  }\n}\n\n`;
  // members
  out += `/// Reads the member whose key starts at \`i\`, and the members after it.\n` + sig(`members${n}`, [`slots: ${S}`, 'data: bytes::Bytes', 'i: Int'], 'scan::Got<R>') + ` {\n`;
  out += `  case bytes::get(data, i) {\n    Some(0x22) => {\n      let end = prim::plain_end(data, i + 1)\n      case bytes::get(data, end) {\n        Some(0x22) => {\n          let which = ${keysAsText ? `named${n}(prim::text(data, i + 1, end), ${fargs})` : `which${n}(data, i + 1, end, ${fargs})`}\n          value${n}(build, ${fargs}, slots, data, which, scan::colon(data, end + 1))\n        }\n        _ => {\n          let key = scan::read_string(data, i)\n          let which = named${n}(key.value, ${fargs})\n          let at = case key.at < 0 {\n            True => key.at\n            False => scan::colon(data, key.at)\n          }\n          value${n}(build, ${fargs}, slots, data, which, at)\n        }\n      }\n    }\n    _ => fault${n}(build, ${fargs}, scan::fault(i))\n  }\n}\n\n`;
  // which
  out += `/// The index of the field whose name is the plain key from \`start\` to \`end\`,\n/// or ${n} for a member that no field reads.\npriv fn which${n}<${tps}>(\n  data: bytes::Bytes,\n  start: Int,\n  end: Int,\n${L.map((l,k)=>`  f${l}: Field<${T[k]}>,\n`).join('')}) -> Int {\n  case {\n${L.map((l,k)=>`    prim::same(data, start, end, f${l}.key) => ${k}\n`).join('')}    _ => ${n}\n  }\n}\n\n`;
  out += `/// The index of the field named \`key\`, a key with an escape, or ${n}.\npriv fn named${n}<${tps}>(key: String, ${fieldsParams}) -> Int {\n  case {\n${L.map((l,k)=>`    key == f${l}.name => ${k}\n`).join('')}    _ => ${n}\n  }\n}\n\n`;
  // value
  out += `/// Reads the value at \`at\` into the slot of field \`which\`.\n` + sig(`value${n}`, [`slots: ${S}`, 'data: bytes::Bytes', 'which: Int', 'at: Int'], 'scan::Got<R>') + ` {\n`;
  out += `  case at < 0 {\n    True => fault${n}(build, ${fargs}, at)\n    False => case which {\n`;
  L.forEach((l, k) => {
    out += `      ${k} => {\n        let got = f${l}.decoder.text(data, at)\n        let filled = ${S.replace(/<.*/, '')} {\n          ..slots,\n          ${l}: got.value,\n          e${l}: scan::under(f${l}.name, got.errors),\n          found: slots.found | ${1<<k},\n        }\n        next${n}(build, ${fargs}, filled, data, got.at)\n      }\n`;
  });
  out += `      _ => next${n}(build, ${fargs}, slots, data, scan::skip(data, at))\n    }\n  }\n}\n\n`;
  // next
  out += `/// Reads the \`,\` or \`}\` after a member's value, which ends at \`at\`.\n` + sig(`next${n}`, [`slots: ${S}`, 'data: bytes::Bytes', 'at: Int'], 'scan::Got<R>') + ` {\n`;
  out += `  case at < 0 {\n    True => fault${n}(build, ${fargs}, at)\n    False => {\n      let k = scan::space(data, at)\n      case bytes::get(data, k) {\n        Some(0x2C) => members${n}(build, ${fargs}, slots, data, scan::space(data, k + 1))\n        Some(0x7D) => close${n}(build, ${fargs}, slots, k + 1)\n        _ => fault${n}(build, ${fargs}, scan::fault(k))\n      }\n    }\n  }\n}\n\n`;
  // close
  out += `/// Builds the value once the object's \`}\` is read, with an error for each\n/// required field that is missing, in the order of the fields.\n` + sig(`close${n}`, [`slots: ${S}`, 'at: Int'], 'scan::Got<R>') + ` {\n`;
  for (let k = n - 1; k >= 0; k--) {
    const l = L[k];
    const m = `missing(f${l}, slots.found & ${1<<k}, slots.e${l})`;
    if (k === n - 1) out += `  let t${l} = ${m}\n`;
    else out += `  let t${l} = scan::both(${m}, t${L[k+1]})\n`;
  }
  out += `  scan::Got { value: build(${L.map(l=>`slots.${l}`).join(', ')}), errors: t${L[0]}, at }\n}\n\n`;
  // fault
  out += `/// A syntax error at the \`at\` of \`fault\`.\npriv fn fault${n}<${tps}, R>(build: fn(${tps}) -> R, ${fieldsParams}, at: Int) -> scan::Got<R> {\n  scan::Got { value: build(${absents}), errors: scan::NoErrors, at }\n}\n\n`;
  // tree
  out += `/// Decodes the \`Value\` \`value\` as the object.\n` + sig(`tree${n}`, [`start: ${S}`, 'value: json::Value'], '(R, scan::Errors)') + ` {\n`;
  out += `  case value {\n    json::Object(members) => {\n      let slots = lists::fold(members, start, fn(slots, (key, member)) {\n        case {\n`;
  L.forEach((l, k) => {
    out += `          key == f${l}.name => {\n            let (decoded, errors) = f${l}.decoder.tree(member)\n            ${S.replace(/<.*/, '')} {\n              ..slots,\n              ${l}: decoded,\n              e${l}: scan::under(f${l}.name, errors),\n              found: slots.found | ${1<<k},\n            }\n          }\n`;
  });
  out += `          _ => slots\n        }\n      })\n      let closed = close${n}(build, ${fargs}, slots, 0)\n      (closed.value, closed.errors)\n    }\n    _ => (build(${absents}), scan::Mismatch("Object", kind(value)))\n  }\n}\n\n`;
  return out;
}

const path = "src/b.cheby";
const source = readFileSync(path, "utf8");
const marker = "// Objects\n\n";
const head = source.slice(0, source.indexOf(marker) + marker.length);
let objects = "";
const keysAsText = process.argv.includes("--keys-as-text");
for (let n = 1; n <= largest; n++) objects += genObject(n, keysAsText);
writeFileSync(path, head + objects.trimEnd() + "\n");
