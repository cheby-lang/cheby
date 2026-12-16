//! The bytes of a [`Record`] in the build cache: a version and then the
//! fields in order, numbers in groups of seven bits.

use std::fmt;

use super::{
    Arg, Atom, Body, Callee, Func, Item, ItemKind, Op, Param, ParamKind, Record, RecordUnit, Ret,
    Site, Span, Symbol, SymbolId,
};

/// The version of the form. A change of the form or of what the emitter
/// writes does not need a new one, since the key of a cached record covers
/// the compiler.
pub const VERSION: u32 = 1;

/// Bytes that are no [`Record`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DecodeError;

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the bytes are no JS record of this version")
    }
}

impl std::error::Error for DecodeError {}

impl Record {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer { out: Vec::new() };
        w.u32(VERSION);
        w.put(self);
        w.out
    }

    /// The record that [`Record::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes are of another version or damaged.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader { rest: bytes };
        if r.u32()? != VERSION {
            return Err(DecodeError);
        }
        let record = r.get()?;
        if r.rest.is_empty() {
            Ok(record)
        } else {
            Err(DecodeError)
        }
    }
}

struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn u32(&mut self, mut n: u32) {
        loop {
            let [low, ..] = n.to_le_bytes();
            n >>= 7_u32;
            if n == 0 {
                self.out.push(low & 0x7f);
                return;
            }
            self.out.push(low | 0x80);
        }
    }

    fn put(&mut self, part: &impl Part) {
        part.write(self);
    }
}

struct Reader<'b> {
    rest: &'b [u8],
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, DecodeError> {
        let (&b, rest) = self.rest.split_first().ok_or(DecodeError)?;
        self.rest = rest;
        Ok(b)
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        let mut n = 0_u32;
        for shift in [0_u32, 7, 14, 21, 28] {
            let b = self.byte()?;
            let group = u32::from(b & 0x7f);
            if shift == 28 && group > 15 {
                return Err(DecodeError);
            }
            n |= group << shift;
            if b & 0x80 == 0 {
                return Ok(n);
            }
        }
        Err(DecodeError)
    }

    fn get<T: Part>(&mut self) -> Result<T, DecodeError> {
        T::read(self)
    }
}

/// A part of a record.
trait Part: Sized {
    fn write(&self, w: &mut Writer);
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

impl Part for u32 {
    fn write(&self, w: &mut Writer) {
        w.u32(*self);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.u32()
    }
}

impl Part for u8 {
    fn write(&self, w: &mut Writer) {
        w.out.push(*self);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.byte()
    }
}

impl Part for bool {
    fn write(&self, w: &mut Writer) {
        w.put(&u8::from(*self));
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError),
        }
    }
}

/// The number of elements, which is below 2^32 in a text of that size.
fn write_len(n: usize, w: &mut Writer) {
    w.u32(u32::try_from(n).unwrap_or(u32::MAX));
}

fn read_len(r: &mut Reader<'_>) -> Result<usize, DecodeError> {
    let n = usize::try_from(r.u32()?).map_err(|_| DecodeError)?;
    // Every element takes a byte at least, so damaged bytes ask for no
    // more memory than they have.
    if n <= r.rest.len() {
        Ok(n)
    } else {
        Err(DecodeError)
    }
}

impl Part for Box<str> {
    fn write(&self, w: &mut Writer) {
        write_len(self.len(), w);
        w.out.extend_from_slice(self.as_bytes());
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let n = read_len(r)?;
        let (text, rest) = r.rest.split_at_checked(n).ok_or(DecodeError)?;
        r.rest = rest;
        std::str::from_utf8(text)
            .map(Into::into)
            .map_err(|_| DecodeError)
    }
}

impl<T: Part> Part for Vec<T> {
    fn write(&self, w: &mut Writer) {
        write_len(self.len(), w);
        for x in self {
            w.put(x);
        }
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let n = read_len(r)?;
        (0..n).map(|_| r.get()).collect()
    }
}

impl<T: Part> Part for Option<T> {
    fn write(&self, w: &mut Writer) {
        w.put(&self.is_some());
        if let Some(x) = self {
            w.put(x);
        }
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        if r.get()? {
            r.get().map(Some)
        } else {
            Ok(None)
        }
    }
}

impl<A: Part, B: Part> Part for (A, B) {
    fn write(&self, w: &mut Writer) {
        w.put(&self.0);
        w.put(&self.1);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok((r.get()?, r.get()?))
    }
}

impl Part for SymbolId {
    fn write(&self, w: &mut Writer) {
        w.u32(self.0);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.u32().map(Self)
    }
}

/// A struct is its fields in order.
macro_rules! parts {
    ($($name:ident { $($field:ident),* })*) => {$(
        impl Part for $name {
            fn write(&self, w: &mut Writer) {
                let Self { $($field),* } = self;
                $(w.put($field);)*
            }
            fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                Ok(Self { $($field: r.get()?),* })
            }
        }
    )*};
}

parts! {
    Record { unit, module, source, symbols, items }
    Item { name, home, kind, params, ret, entry, makes_handles, body, counted }
    Param { kind, release }
    Span { start, end }
    Body { text, ops, funcs, sites, escapes, holds }
    Func { arity, params, body, concise, temp, indent, end }
    Site { func, callee, callee_ops, args, tail, unused, prec, depth, end }
    Arg { ops, atom, known }
}

/// An enum without fields is the number of its variant.
macro_rules! numbered {
    ($($name:ident { $($variant:ident = $n:literal),* })*) => {$(
        impl Part for $name {
            fn write(&self, w: &mut Writer) {
                w.out.push(match self { $(Self::$variant => $n),* });
            }
            fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                match r.byte()? {
                    $($n => Ok(Self::$variant),)*
                    _ => Err(DecodeError),
                }
            }
        }
    )*};
}

numbered! {
    RecordUnit { Code = 0, Tests = 1, Entries = 2 }
    ItemKind { Function = 0, Value = 1, Code = 2 }
    ParamKind { Plain = 0, Unboxed = 1 }
    Ret { Uniform = 0, Float = 1, F32 = 2 }
}

impl Part for Symbol {
    fn write(&self, w: &mut Writer) {
        match self {
            Self::Item(name) => {
                w.put(&0_u8);
                w.put(name);
            }
            Self::Runtime { file, name } => {
                w.put(&1_u8);
                w.put(file);
                w.put(name);
            }
            Self::Foreign { module, file, name } => {
                w.put(&2_u8);
                w.put(module);
                w.put(file);
                w.put(name);
            }
        }
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match r.byte()? {
            0 => Self::Item(r.get()?),
            1 => Self::Runtime {
                file: r.get()?,
                name: r.get()?,
            },
            2 => Self::Foreign {
                module: r.get()?,
                file: r.get()?,
                name: r.get()?,
            },
            _ => return Err(DecodeError),
        })
    }
}

impl Part for Op {
    fn write(&self, w: &mut Writer) {
        let (kind, a, b) = match *self {
            Self::Text { start, end } => (0_u8, start, Some(end)),
            Self::Sym(id) => (1, id.0, None),
            Self::FnValue(id) => (2, id.0, None),
            Self::Site(n) => (3, n, None),
            Self::Func(n) => (4, n, None),
            Self::At { line, column } => (5, line, Some(column)),
        };
        w.put(&kind);
        w.put(&a);
        if let Some(b) = b {
            w.put(&b);
        }
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match r.byte()? {
            0 => Self::Text {
                start: r.get()?,
                end: r.get()?,
            },
            1 => Self::Sym(r.get()?),
            2 => Self::FnValue(r.get()?),
            3 => Self::Site(r.get()?),
            4 => Self::Func(r.get()?),
            5 => Self::At {
                line: r.get()?,
                column: r.get()?,
            },
            _ => return Err(DecodeError),
        })
    }
}

impl Part for Callee {
    fn write(&self, w: &mut Writer) {
        match self {
            Self::Direct(id) => {
                w.put(&0_u8);
                w.put(id);
            }
            Self::Indirect(known) => {
                w.put(&1_u8);
                w.put(known);
            }
            Self::Js {
                callee,
                waits,
                calls,
            } => {
                w.put(&2_u8);
                w.put(callee);
                w.put(waits);
                w.put(calls);
            }
        }
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match r.byte()? {
            0 => Self::Direct(r.get()?),
            1 => Self::Indirect(r.get()?),
            2 => Self::Js {
                callee: r.get()?,
                waits: r.get()?,
                calls: r.get()?,
            },
            _ => return Err(DecodeError),
        })
    }
}

impl Part for Atom {
    fn write(&self, w: &mut Writer) {
        match self {
            Self::Param(n) => {
                w.put(&0_u8);
                w.put(n);
            }
            Self::Func(n) => {
                w.put(&1_u8);
                w.put(n);
            }
            Self::Item(id) => {
                w.put(&2_u8);
                w.put(id);
            }
            Self::Partial(id, given) => {
                w.put(&3_u8);
                w.put(id);
                w.put(given);
            }
            Self::Data => w.put(&4_u8),
        }
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match r.byte()? {
            0 => Self::Param(r.get()?),
            1 => Self::Func(r.get()?),
            2 => Self::Item(r.get()?),
            3 => Self::Partial(r.get()?, r.get()?),
            4 => Self::Data,
            _ => return Err(DecodeError),
        })
    }
}
