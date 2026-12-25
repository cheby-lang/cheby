"""Shows the values of Cheby programs in GDB and LLDB (D-2481, D-3218).

An executable built with `cheby build --debug-info` for Linux carries this
file, which GDB loads once the executable's directory is in its
`auto-load safe-path`. The `.dSYM` of one for macOS carries it, which LLDB
loads with `settings set target.load-script-from-symbol-file true`.
Anywhere else, `cheby debugger-script` prints it, for GDB's `source` and
LLDB's `command script import`.

A value is printed as `io::debug` prints it, but for two things: a type with
a debug text of its own, such as `SortedMap`, prints its fields, since a
debugger runs no code of the program, and long, deep or large values are cut
with `...`. The layouts are those of `cheby_runtime`'s `abi.rs`, `list/node.rs`,
`hamt/node.rs` and `debug_table.rs`. A test of `cheby_runtime` compares the
texts with the runtime's own.
"""

import re
import struct

# The most elements of one collection and the most levels that are printed.
MAX_ITEMS = 200
MAX_DEPTH = 24
# The most values and characters of one variable, whatever its shape (D-3225).
# A node inside a list, a map or a set counts as a value. Two fields may hold
# one object, so the levels alone allow work that doubles with each.
MAX_VALUES = 5000
MAX_TEXT = 1 << 16
# The most levels of nodes in a list, a map or a set, whose trees have at most
# 14. A stale word can make a node its own child.
MAX_NODES = 16
# The first layout of a program's own types.
FIRST_USER = 64

# Constructors whose layouts are the runtime's own, with their field counts.
UNITS = {
    16: "Nil",
    17: "False",
    18: "True",
    19: "Less",
    20: "Equal",
    21: "Greater",
    23: "None",
}
WRAPS = {22: "Some", 24: "Ok", 25: "Err"}
HANDLES = {
    40: "Sender",
    41: "Receiver",
    42: "Fiber",
    43: "Scope",
    44: "Selector",
    45: "File",
    46: "Listener",
    47: "Connection",
    48: "Context",
    49: "Child",
    50: "Reader",
    51: "Writer",
    52: "Hasher",
}
# What a field that is not a value holds, by its kind, as `struct` reads it.
RAW = [None, "q", "d", "?", "b", "h", "i", "q", "B", "H", "I", "Q", "f"]


class Unreadable(Exception):
    """The word is no value, such as that of a variable not yet set."""


def float_text(value, single=False):
    """The text of a `Float`, or of an `F32` when `single`."""
    if value != value:
        return "NaN"
    if value in (float("inf"), float("-inf")):
        return "inf" if value > 0 else "-inf"
    text = "%.16e" % value
    if single:
        for digits in range(9):
            text = "%.*e" % (digits, value)
            if struct.unpack("<f", struct.pack("<f", float(text)))[0] == value:
                break
    else:
        for digits in range(17):
            text = "%.*e" % (digits, value)
            if float(text) == value:
                break
    mantissa, exponent = text.split("e")
    exponent = int(exponent)
    sign = "-" if mantissa.startswith("-") else ""
    digits = mantissa.lstrip("-").replace(".", "").rstrip("0") or "0"
    if not -6 <= exponent <= 20:
        return "%s%s.%se%d" % (sign, digits[0], digits[1:] or "0", exponent)
    if exponent < 0:
        return sign + "0." + "0" * (-exponent - 1) + digits
    whole = digits[: exponent + 1].ljust(exponent + 1, "0")
    return "%s%s.%s" % (sign, whole, digits[exponent + 1 :] or "0")


def string_text(text):
    """`text` in quotes with the escapes of a string literal."""
    escapes = {'"': '\\"', "\\": "\\\\", "\n": "\\n", "\t": "\\t", "\r": "\\r", "{": "\\{"}
    out = ['"']
    for char in text:
        code = ord(char)
        if char in escapes:
            out.append(escapes[char])
        elif code < 0x20 or 0x7F <= code < 0xA0:
            out.append("\\u{%x}" % code)
        else:
            out.append(char)
    out.append('"')
    return "".join(out)


class Values:
    """The values in the memory of a program that `read(address, size)` reads.

    `table` gives the address of `cheby_rt_debug_layouts`, or None.
    """

    def __init__(self, read, table):
        self.read = read
        self.table = table
        # What is left of the budget of the variable that is shown.
        self.values = 0
        self.chars = 0

    def spent(self):
        """Whether nothing is left of the budget."""
        return self.values <= 0 or self.chars <= 0

    def put(self, text):
        """`text`, which the budget pays for."""
        self.chars -= len(text)
        return text

    def words(self, address, count):
        return struct.unpack("<%dQ" % count, self.read(address, 8 * count))

    def word(self, address):
        return self.words(address, 1)[0]

    def halves(self, address):
        return struct.unpack("<II", self.read(address, 8))

    def header(self, word):
        """The scan count and the layout of the object `word`."""
        if word == 0 or word & 7:
            raise Unreadable()
        upper = self.halves(word)[1]
        return upper & 0xFF, upper >> 8

    def show(self, word):
        """The text of the value `word`, whatever `word` holds."""
        self.values, self.chars = MAX_VALUES, MAX_TEXT
        try:
            return self.text(word, 0)
        except Exception:  # Memory that cannot be read, in either debugger.
            return "<no value: 0x%x>" % word

    def text(self, word, depth):
        if self.spent():
            return "..."
        self.values -= 1
        if word & 1:
            return self.put(str((word >> 1) - ((word >> 63) << 63)))
        scan, layout = self.header(word)
        if layout in UNITS:
            return self.put(UNITS[layout])
        if layout in (6, 13):
            return self.put("<fn>")
        if layout in HANDLES:
            return self.put("<%s>" % HANDLES[layout])
        if layout == 1:
            return self.put(self.string(word))
        if layout == 2:
            data, more = self.bytes(word, MAX_ITEMS)
            items = ["0x%02x" % byte for byte in data]
            if more:
                items.append("...")
            return self.put("bytes::from_list([%s])" % ", ".join(items))
        if layout in (3, 4, 5, 8):
            kind = {3: "<q", 4: "<d", 5: "<f", 8: "<Q"}[layout]
            value = struct.unpack(kind, self.read(word + 8, struct.calcsize(kind)))[0]
            return self.put(float_text(value, layout == 5) if layout in (4, 5) else str(value))
        if depth >= MAX_DEPTH:
            return "..."
        if layout in WRAPS:
            return "%s(%s)" % (WRAPS[layout], self.text(self.word(word + 8), depth + 1))
        if layout == 7:
            first, count = word + 8, scan
            if scan == 255:
                first, count = word + 16, self.word(word + 8) >> 1
            return "(%s)" % self.items(self.span(first, count), count, depth)
        if layout == 10:
            return self.text(self.word(word + 16), depth + 1)
        if layout in (26, 29):
            count = self.word(word + 24)
            return "[%s]" % self.items(self.list(word, layout == 29), count, depth)
        if layout in (32, 33):
            return self.hashed(word, layout == 32, depth)
        if layout >= FIRST_USER:
            return self.constructor(word, layout, depth)
        raise Unreadable()

    def bytes(self, word, most):
        """The first `most` bytes of a text object, and whether it has more."""
        size, room = self.words(word + 8, 2)
        if size > room:
            raise Unreadable()
        return self.read(word + 24, min(size, most)), size > most

    def string(self, word):
        data, more = self.bytes(word, self.chars)
        text = data.decode("utf-8", "ignore" if more else "replace")
        return string_text(text) + ("..." if more else "")

    def items(self, words, count, depth):
        """The texts of the first of `count` values, separated by commas."""
        out = []
        for word in words:
            if len(out) == MAX_ITEMS or self.spent():
                break
            out.append(self.text(word, depth + 1))
        if count > len(out):
            out.append("...")
        return ", ".join(out)

    def span(self, address, count):
        """The words from `address`, read a part at a time."""
        while count > 0:
            part = min(count, 64)
            for word in self.words(address, part):
                yield word
            address += 8 * part
            count -= part

    def list(self, root, big):
        """The elements of a list, in order."""
        tree, offset, count = self.words(root + 8, 3)
        head, pos, tail = self.words(root + 32, 3) if big else (0, 0, 0)
        if head:
            size = self.halves(head + 8)[0]
            for word in self.span(head + 16 + 8 * pos, size - pos):
                yield word
            count -= size - pos
        ending = self.halves(tail + 8)[0] if tail else 0
        for word in self.tree(tree, offset, count - ending, MAX_NODES):
            yield word
        if tail:
            for word in self.span(tail + 16, ending):
                yield word

    def node(self, levels):
        """Whether the budget has one more node, with `levels` left to go down."""
        if levels == 0:
            raise Unreadable()
        self.values -= 1
        return not self.spent()

    def tree(self, node, skip, count, levels):
        """`count` elements of a list's tree after the first `skip`."""
        if count <= 0 or not self.node(levels):
            return
        layout = self.header(node)[1]
        size = self.halves(node + 8)[0]
        if layout == 27:
            for word in self.span(node + 16 + 8 * skip, min(count, size - skip)):
                yield word
            return
        if layout != 28 or size > 32:
            raise Unreadable()
        start = 0
        ends = self.words(node + 16 + 256, size)
        for child, end in zip(self.words(node + 16, size), ends):
            if end > skip and count > 0:
                inner = max(skip - start, 0)
                part = min(count, end - start - inner)
                for word in self.tree(child, inner, part, levels - 1):
                    yield word
                count -= part
            start = end

    def hashed(self, root, pairs, depth):
        """A `Map` or a `Set`, its entries sorted by their text."""
        count, _, node = self.words(root + 8, 3)
        out = []
        for entry in self.entries(node, 2 if pairs else 1, MAX_NODES) if count else ():
            # Sorting needs every entry, so a large collection shows any.
            if len(out) == MAX_ITEMS or self.spent():
                break
            texts = [self.text(word, depth + 1) for word in entry]
            out.append("(%s)" % ", ".join(texts) if pairs else texts[0])
        out.sort(key=lambda text: text.encode("utf-8"))
        if count > len(out):
            out.append("...")
        return "%s::from_list([%s])" % ("map" if pairs else "set", ", ".join(out))

    def entries(self, node, stride, levels):
        """The entries of a map's or a set's node and of the nodes below."""
        if not self.node(levels):
            return
        layout = self.header(node)[1]
        slots = node + 24
        if layout in (36, 37):
            count, children = self.halves(node + 16)[0], 0
        elif layout in (34, 35):
            count, children = (bin(bits).count("1") for bits in self.halves(node + 8))
        else:
            raise Unreadable()
        for index in range(count):
            yield self.words(slots + 8 * stride * index, stride)
        for child in self.span(slots + 8 * stride * count, children):
            for entry in self.entries(child, stride, levels - 1):
                yield entry

    def name(self, strings, offset):
        size = struct.unpack("<I", self.read(strings + offset, 4))[0]
        return self.read(strings + offset + 4, min(size, MAX_TEXT)).decode("utf-8", "replace")

    def constructor(self, word, layout, depth):
        table = self.table()
        if table is None:
            return "<layout %d>" % layout
        count, layouts = self.words(table, 2)
        if layout - FIRST_USER >= count:
            raise Unreadable()
        strings, entry, name = self.words(layouts + 24 * (layout - FIRST_USER), 3)
        name = self.put(self.name(strings, name & 0xFFFFFFFF))
        if entry == 0:
            return "<%s>" % name
        record = struct.unpack("<I", self.read(entry + 8, 4))[0]
        count, fields = self.words(entry + 16, 2)
        if count == 0:
            return name
        out = []
        for index in range(min(count, MAX_ITEMS)):
            if self.spent():
                break
            kind, label, offset = struct.unpack("<III", self.read(fields + 16 * index, 12))
            if kind == 0:
                text = self.text(self.word(word + offset), depth + 1)
            else:
                text = self.put(self.raw(kind, self.read(word + offset, 8)))
            out.append("%s: %s" % (self.put(self.name(strings, label)), text) if record else text)
        if count > len(out):
            out.append("...")
        return ("%s { %s }" if record else "%s(%s)") % (name, ", ".join(out))

    @staticmethod
    def raw(kind, data):
        code = RAW[kind]
        value = struct.unpack_from("<" + code, data)[0]
        if code in "df":
            return float_text(value, code == "f")
        return str(value)


TABLE = "cheby_rt_debug_layouts"


def register_gdb(gdb):
    """Registers the printers with GDB, for the executable that holds them."""

    def read(address, size):
        return bytes(gdb.selected_inferior().read_memory(address, size))

    def table():
        try:
            found = gdb.execute("info address " + TABLE, to_string=True)
        except gdb.error:
            return None
        found = re.search(r"0x[0-9a-f]+", found)
        return int(found.group(), 16) if found else None

    values = Values(read, table)

    class Text:
        def __init__(self, text):
            self.text = text

        def to_string(self):
            return self.text

    def cheby(value):
        """The printer of `value` when its type is Cheby's (D-3217)."""
        kind = value.type
        while kind.code == gdb.TYPE_CODE_TYPEDEF:
            name, kind = kind.name, kind.target()
            if name == "cheby_value":
                return Text(values.show(int(value.cast(kind)) & (1 << 64) - 1))
            if name in ("Float", "F32") and kind.code == gdb.TYPE_CODE_FLT:
                return Text(float_text(float(value), name == "F32"))
            if name == "Bool" and kind.code == gdb.TYPE_CODE_BOOL:
                return Text(str(bool(value)))
        return None

    import gdb.printing

    gdb.printing.register_pretty_printer(gdb.current_objfile(), cheby, replace=True)


def lldb_value(value, _):
    """The summary of a `cheby_value` in LLDB."""
    import lldb

    process, target = value.GetProcess(), value.GetTarget()

    def read(address, size):
        error = lldb.SBError()
        data = process.ReadMemory(address, size, error) if size else b""
        if error.Fail() or len(data) != size:
            raise Unreadable()
        return data

    def table():
        for found in target.FindSymbols(TABLE):
            address = found.GetSymbol().GetStartAddress().GetLoadAddress(target)
            if address != lldb.LLDB_INVALID_ADDRESS:
                return address
        return None

    error = lldb.SBError()
    word = value.GetValueAsUnsigned(error)
    return Values(read, table).show(word) if error.Success() else "<no value>"


def lldb_float(value, internal):
    """The summary of a `Float` or an `F32`, held as a number or a word."""
    import lldb

    kind = value.GetType().GetCanonicalType().GetBasicType()
    if kind not in (lldb.eBasicTypeDouble, lldb.eBasicTypeFloat):
        return lldb_value(value, internal)
    data, error = value.GetData(), lldb.SBError()
    single = value.GetByteSize() == 4
    number = data.GetFloat(error, 0) if single else data.GetDouble(error, 0)
    return float_text(number, single) if error.Success() else "<no value>"


def lldb_bool(value, internal):
    """The summary of a `Bool`, held as a truth value or a word."""
    import lldb

    if value.GetType().GetCanonicalType().GetBasicType() != lldb.eBasicTypeBool:
        return lldb_value(value, internal)
    return str(value.GetValueAsUnsigned() != 0)


def __lldb_init_module(debugger, _):
    for kind, function in [
        ("cheby_value", lldb_value),
        ("Float", lldb_float),
        ("F32", lldb_float),
        ("Bool", lldb_bool),
    ]:
        debugger.HandleCommand(
            "type summary add --no-value --category cheby --python-function %s.%s %s"
            % (__name__, function.__name__, kind)
        )
    debugger.HandleCommand("type category enable cheby")


try:
    import gdb as _gdb
except ImportError:
    _gdb = None
if _gdb is not None:
    register_gdb(_gdb)
