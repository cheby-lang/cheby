// Writes the objectN decoders of std/json/decode.cheby from one template
// (D-2877, D-2907). They differ only in N. After a change here, run
//
//     node xtask/gen/json_object.mjs std/json/decode.cheby
//     cargo run -p cheby_cli -- fmt std/json/decode.cheby
//
// which replaces the text between the two marker comments.

import { readFileSync, writeFileSync } from "node:fs";

const START = "// Objects of 1 to 8 fields, written by xtask/gen/json_object.mjs\n";
const END = "// The end of the generated objects\n";
const MOST = 8;

const letters = (n) => [..."abcdefgh"].slice(0, n);
const each = (n, write, between = ", ") => letters(n).map(write).join(between);

const object = (n) => {
  const types = each(n, (x) => x.toUpperCase());
  const fields = each(n, (x) => `${x}: Field<${x.toUpperCase()}>`);
  const many = n === 1 ? "1 field" : `${n} fields`;
  const what = `Object${n}<${types}, R>`;
  const slots = `Slots${n}<${types}>`;
  const base = n === 1 ? "" : "..slots, ";
  const docs = n === 1 ? "" : `///
/// \`\`\`cheby
/// import std::json
///
/// let tuple = decode::object${n}(
///   fn(${letters(n).join(", ")}) { [${letters(n).join(", ")}] },
${letters(n).map((x) => `///   decode::field("${x}", decode::int()),`).join("\n")}
/// )
/// let text = r#"{${letters(n).map((x, k) => `"${x}": ${k + 1}`).join(", ")}}"#
/// assert json::parse(text, tuple) == Ok([${letters(n).map((_, k) => k + 1).join(", ")}])
/// \`\`\`
`;
  const intro = n === 1 ? `/// Decodes a JSON object with the field given, and builds the result from its
/// value with \`build\` (D-2874). Members that no field reads are skipped, and
/// of a key that repeats the last member counts (D-223, D-2565).
///
/// \`\`\`cheby
/// import std::json
///
/// let year = decode::object1(fn(year) { year }, decode::field("year", decode::int()))
/// assert json::parse(r#"{"title": "Dune", "year": 1965}"#, year) == Ok(1965)
/// assert json::parse(r#"{"year": 1, "year": 2}"#, year) == Ok(2)
/// let missing = decode::Error { expected: "Field", found: "Nothing", path: ["year"] }
/// assert json::parse(r#"{"title": "Dune"}"#, year) == Err(json::Decode([missing]))
/// let array = decode::Error { expected: "Object", found: "Array", path: [] }
/// assert json::parse("[1965]", year) == Err(json::Decode([array]))
/// \`\`\`
` : `/// Decodes a JSON object with the ${many} given, as \`object1\` does with one,
/// and builds the result from their values with \`build\` (D-2874).
${docs}`;
  const absent = `fn() { build(${each(n, (x) => `${x}.absent()`)}) }`;
  const chain = [...letters(n)].reverse().map((x, k) => {
    const later = k === 0 ? "scan::NoErrors" : `errors_${letters(n)[n - k]}`;
    return `  let errors_${x} = slot_errors(object.${x}, slots.${x}, ${later})`;
  }).join("\n");
  return `
/// An object decoder of ${many}: the fields, and what builds its value.
priv type ${what} {
  build: fn(${types}) -> R,
${each(n, (x) => `  ${x}: Field<${x.toUpperCase()}>,`, "\n")}
}

/// What was read for each field so far, \`Fault(0)\` for one not found.
priv type ${slots} {
${each(n, (x) => `  ${x}: scan::Read<${x.toUpperCase()}>,`, "\n")}
}

${intro}pub fn object${n}<${types}, R>(build: fn(${types}) -> R, ${fields}) -> Decoder<R> {
  let object = Object${n} { build, ${letters(n).join(", ")} }
  let empty = Slots${n} { ${each(n, (x) => `${x}: scan::Fault(0)`)} }
  let absent = ${absent}
  Decoder {
    text: fn(data, i) {
      case scan::open(data, i, 0x7B) {
        0 => scan::mismatch("Object", absent, data, i)
        first => case bytes::get(data, first) {
          Some(0x7D) => close${n}(object, empty, first + 1)
          _ => members${n}(object, empty, data, first)
        }
      }
    },
    view: fn(shown) {
      case shown {
        tree::Object(size, key, member) => keep${n}(object, empty, key, member, 0, size)
        _ => mismatch("Object", absent(), shown)
      }
    },
    absent,
  }
}

/// Reads the member whose key starts at \`i\`, and the members after it.
priv fn members${n}<${types}, R>(object: ${what}, slots: ${slots}, data: bytes::Bytes, i: Int) -> scan::Read<R> {
  case scan::plain_key_end(data, i) {
    0 => case scan::read_key(data, i) {
      scan::Read(key, _, after) => {
        let keys = bytes::from_string(key)
        member${n}(object, slots, data, keys, 0, bytes::length(keys), scan::colon(data, after))
      }
      scan::Fault(fault) => scan::Fault(fault)
    }
    end => member${n}(object, slots, data, data, i + 1, end, scan::colon(data, end + 1))
  }
}

/// Reads the value at \`start_of_value\` into the slot of the field whose name is the
/// bytes of \`keys\` from \`start\` to \`end\`, or skips it when no field has it.
priv fn member${n}<${types}, R>(object: ${what}, slots: ${slots}, data: bytes::Bytes, keys: bytes::Bytes, start: Int, end: Int, start_of_value: Int) -> scan::Read<R> {
  case {
    start_of_value < 0 => scan::Fault(start_of_value)
${each(n, (x) => `    bytes::equals_range(keys, start, end, object.${x}.key) => {
      let read = object.${x}.decoder.text(data, start_of_value)
      let after = scan::end_of(read)
      next${n}(object, Slots${n} { ${base}${x}: read }, data, after)
    }`, "\n")}
    _ => next${n}(object, slots, data, scan::skip(data, start_of_value))
  }
}

/// Reads the \`,\` or \`}\` after a member's value, which ends at \`after\`.
priv fn next${n}<${types}, R>(object: ${what}, slots: ${slots}, data: bytes::Bytes, after: Int) -> scan::Read<R> {
  case after < 0 {
    True => scan::Fault(after)
    False => {
      let j = scan::space(data, after)
      case bytes::get(data, j) {
        Some(0x2C) => members${n}(object, slots, data, scan::space(data, j + 1))
        Some(0x7D) => close${n}(object, slots, j + 1)
        _ => scan::Fault(scan::fault(j))
      }
    }
  }
}

/// Reads the members that \`key\` and \`member\` show from \`index\` on.
priv fn keep${n}<${types}, R>(object: ${what}, slots: ${slots}, key: fn(Int) -> String, member: fn(Int) -> tree::View, index: Int, size: Int) -> scan::Read<R> {
  case index == size {
    True => close${n}(object, slots, 0)
    False => {
      let name = key(index)
      case {
${each(n, (x) => `        name == object.${x}.name => {
          let read = object.${x}.decoder.view(member(index))
          keep${n}(object, Slots${n} { ${base}${x}: read }, key, member, index + 1, size)
        }`, "\n")}
        _ => keep${n}(object, slots, key, member, index + 1, size)
      }
    }
  }
}

/// Builds the value of the object that ends at \`after\`.
priv fn close${n}<${types}, R>(object: ${what}, slots: ${slots}, after: Int) -> scan::Read<R> {
${chain}
  let built = object.build(${each(n, (x) => `slot_value(object.${x}, slots.${x})`)})
  scan::Read(built, errors_a, after)
}
`;
};

const path = process.argv[2];
const source = readFileSync(path, "utf8");
const start = source.indexOf(START) + START.length;
const end = source.indexOf(END);
if (start < START.length || end < start) throw new Error(`${path} has no markers`);
const written = Array.from({ length: MOST }, (_, k) => object(k + 1)).join("");
writeFileSync(path, source.slice(0, start) + written + "\n" + source.slice(end));
