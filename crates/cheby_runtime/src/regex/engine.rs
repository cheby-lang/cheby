//! Running the programs of `std::regex` over a text, as the module above
//! describes.

#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "places lie in a text, and instructions and slots in the tables sized by the program's header"
)]

use memchr::memmem::Finder;

use crate::object::to_usize;
use crate::panic::fatal;

/// The flags of `sys_find`: only whether there is a match is asked.
pub(super) const TEST_ONLY: i64 = 1;
/// The match must start where the search does and end with the text.
const WHOLE_TEXT: i64 = 2;
/// An empty match where the search starts does not count.
const NO_EMPTY_FIRST: i64 = 4;
/// An empty match at the end of the text does not count.
const INNER_ONLY: i64 = 8;

/// The words before the first instruction.
const HEADER: usize = 11;

/// The most marks of a [`Backtrack`] that takes linear time, one for each
/// instruction and place.
const MARKS: usize = 1 << 18;

/// The steps of a search that backtracks: these, and more for each place
/// where a match is tried (D-3295).
const STEPS: u64 = 10_000_000;
const STEPS_PER_PLACE: u64 = 100;

/// An operand that is an index.
#[inline]
fn index(word: i32) -> usize {
    to_usize(u64::from(word.cast_unsigned()))
}

/// A slot that holds no place.
const UNSET: usize = usize::MAX;

/// An instruction. Its targets are instructions.
#[derive(Clone, Copy)]
enum Op {
    Match,
    Char {
        code: u32,
        back: bool,
    },
    Set {
        at: usize,
        back: bool,
    },
    Any {
        back: bool,
    },
    NotNewline {
        back: bool,
    },
    Split {
        first: usize,
        second: usize,
    },
    Jump {
        to: usize,
    },
    Save {
        slot: usize,
    },
    Assert {
        place: i32,
    },
    Turn {
        slot: usize,
        to: usize,
    },
    Back {
        group: usize,
        back: bool,
        either: bool,
    },
    Look {
        negative: bool,
        to: usize,
    },
}

/// A program, read in place.
#[derive(Clone, Copy)]
pub(super) struct Program<'a> {
    words: &'a [[u8; 4]],
}

impl<'a> Program<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            words: data.as_chunks().0,
        }
    }

    /// The word at `at`.
    #[inline]
    fn word(self, at: usize) -> i32 {
        match self.words.get(at) {
            Some(word) => i32::from_le_bytes(*word),
            None => fatal(format_args!("a regex program has no word {at}")),
        }
    }

    /// The word at `at`, which is not negative.
    #[inline]
    fn count(self, at: usize) -> usize {
        index(self.word(at))
    }

    /// The number of instructions.
    fn len(self) -> usize {
        self.count(0)
    }

    /// The instruction `pc`.
    #[inline]
    fn op(self, pc: usize) -> Op {
        let at = HEADER + 3 * pc;
        let Some(&[op, a, b]) = self.words.get(at..at + 3) else {
            fatal(format_args!("a regex program has no instruction {pc}"));
        };
        let (a, b) = (i32::from_le_bytes(a), i32::from_le_bytes(b));
        let target = |by: i32| {
            let size = to_usize(u64::from(by.unsigned_abs()));
            if by < 0 { pc - size } else { pc + size }
        };
        let count = index(a);
        match i32::from_le_bytes(op) {
            0 => Op::Match,
            1 => Op::Char {
                code: a.cast_unsigned(),
                back: b == 1,
            },
            2 => Op::Set {
                at: count,
                back: b == 1,
            },
            3 => Op::Any { back: b == 1 },
            4 => Op::NotNewline { back: b == 1 },
            5 => Op::Split {
                first: target(a),
                second: target(b),
            },
            6 => Op::Jump { to: target(a) },
            7 => Op::Save { slot: count },
            8 => Op::Assert { place: a },
            9 => Op::Turn {
                slot: count,
                to: target(b),
            },
            10 => Op::Back {
                group: count,
                back: b & 1 == 1,
                either: b & 2 == 2,
            },
            11 => Op::Look {
                negative: a == 1,
                to: target(b),
            },
            other => fatal(format_args!("a regex program has the instruction {other}")),
        }
    }

    /// Whether the class at `at` has `code`.
    #[inline]
    fn class_has(self, at: usize, code: u32) -> bool {
        let class = self.count(10) + at;
        if code < 128 {
            return self.word(class + to_usize(u64::from(code >> 5))) >> (code & 31) & 1 == 1;
        }
        let (mut low, mut high) = (0, self.count(class + 4));
        while low < high {
            let middle = usize::midpoint(low, high);
            let range = class + 5 + 2 * middle;
            if code < self.word(range).cast_unsigned() {
                high = middle;
            } else if code > self.word(range + 1).cast_unsigned() {
                low = middle + 1;
            } else {
                return true;
            }
        }
        false
    }

    /// Whether a match can start with the character whose first byte is
    /// `byte`.
    #[inline]
    fn starts_with(self, byte: u8) -> bool {
        if byte < 128 {
            self.word(4 + usize::from(byte >> 5)) >> (byte & 31) & 1 == 1
        } else {
            self.word(8) == 1
        }
    }

    /// What `code` folds to (D-3297).
    fn fold(self, code: u32) -> u32 {
        let table = self.count(9);
        let (mut low, mut high) = (0, if table == 0 { 0 } else { self.count(table) });
        while low < high {
            let middle = usize::midpoint(low, high);
            let pair = table + 1 + 2 * middle;
            let from = self.word(pair).cast_unsigned();
            match code.cmp(&from) {
                std::cmp::Ordering::Less => high = middle,
                std::cmp::Ordering::Greater => low = middle + 1,
                std::cmp::Ordering::Equal => return self.word(pair + 1).cast_unsigned(),
            }
        }
        code
    }
}

/// A text of valid UTF-8.
#[derive(Clone, Copy)]
struct Text<'a> {
    text: &'a str,
}

impl Text<'_> {
    fn len(self) -> usize {
        self.text.len()
    }

    /// The byte at `at`.
    #[inline]
    fn byte(self, at: usize) -> Option<u8> {
        self.text.as_bytes().get(at).copied()
    }

    /// The code point at `at`, and the place behind it.
    #[inline]
    fn next(self, at: usize) -> Option<(u32, usize)> {
        let first = self.byte(at)?;
        if first < 128 {
            return Some((u32::from(first), at + 1));
        }
        let char = self.text.get(at..)?.chars().next()?;
        Some((u32::from(char), at + char.len_utf8()))
    }

    /// The code point that ends at `at`, and the place where it starts.
    #[inline]
    fn previous(self, at: usize) -> Option<(u32, usize)> {
        let char = self.text.get(..at)?.chars().next_back()?;
        Some((u32::from(char), at - char.len_utf8()))
    }

    /// [`Text::previous`] with `back`, else [`Text::next`].
    #[inline]
    fn take(self, at: usize, back: bool) -> Option<(u32, usize)> {
        if back {
            self.previous(at)
        } else {
            self.next(at)
        }
    }

    /// Whether the condition `place`, one of `at_…` in `std/regex.cheby`,
    /// holds at `at`.
    fn holds(self, place: i32, at: usize) -> bool {
        let before = at.checked_sub(1).and_then(|last| self.byte(last));
        let after = self.byte(at);
        let word = |byte: Option<u8>| byte.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_');
        match place {
            0 => before.is_none(),
            1 => after.is_none(),
            2 => before.is_none_or(|byte| byte == b'\n'),
            3 => after.is_none_or(|byte| byte == b'\n'),
            4 => word(before) != word(after),
            5 => word(before) == word(after),
            other => fatal(format_args!("a regex program has the condition {other}")),
        }
    }
}

/// What a search is asked for.
#[derive(Clone, Copy)]
struct Query<'a> {
    program: Program<'a>,
    text: Text<'a>,
    /// What every match starts with, if that is known.
    prefix: Option<&'a Finder<'a>>,
    /// Whether the match must be the whole text.
    whole: bool,
    /// Whether a match can only start where the search does.
    anchored: bool,
    /// The slots that a match keeps: none, or two for each group.
    slots: usize,
}

impl Query<'_> {
    /// The first place from `at` on where a match can start.
    fn candidate(&self, at: usize) -> Option<usize> {
        if self.anchored {
            return Some(at);
        }
        if let Some(prefix) = self.prefix {
            let rest = self.text.text.as_bytes().get(at..)?;
            return prefix.find(rest).map(|found| at + found);
        }
        if self.program.word(3) & 4 == 0 {
            return Some(at);
        }
        let rest = self.text.text.as_bytes().get(at..)?;
        rest.iter()
            // Not the middle of a character.
            .position(|&byte| !(128..192).contains(&byte) && self.program.starts_with(byte))
            .map(|found| at + found)
    }

    /// The character at `at` may start a match.
    #[inline]
    fn may_start(&self, at: usize) -> bool {
        self.program.word(3) & 4 == 0
            || self
                .text
                .byte(at)
                .is_some_and(|byte| self.program.starts_with(byte))
    }

    /// Whether `op` takes the code point `code`.
    #[inline]
    fn takes(&self, op: Op, code: u32) -> bool {
        match op {
            Op::Char { code: own, .. } => own == code,
            Op::Set { at, .. } => self.program.class_has(at, code),
            Op::Any { .. } => true,
            Op::NotNewline { .. } => code != u32::from(b'\n'),
            Op::Match
            | Op::Split { .. }
            | Op::Jump { .. }
            | Op::Save { .. }
            | Op::Assert { .. }
            | Op::Turn { .. }
            | Op::Back { .. }
            | Op::Look { .. } => false,
        }
    }
}

/// What a search found: the slots of a match, or why there is none.
pub(super) enum Found {
    Match(Vec<usize>),
    Nothing,
    /// A search that backtracks took too many steps.
    GaveUp,
}

/// What is left to try, newest last.
enum Job {
    /// Go on at an instruction and a place.
    Go(usize, usize),
    /// Undo a write to a slot.
    Restore(usize, usize),
}

/// A search that tries one way after another.
struct Backtrack<'a> {
    query: Query<'a>,
    slots: Vec<usize>,
    jobs: Vec<Job>,
    /// A bit for each instruction and each place from `from` on, when the
    /// search takes linear time.
    marks: Option<Vec<u64>>,
    from: usize,
    steps: u64,
    limit: u64,
}

/// How [`Backtrack::run`] ended.
enum Ran {
    Matched(usize),
    Failed,
    GaveUp,
}

impl<'a> Backtrack<'a> {
    fn new(query: Query<'a>, from: usize, marked: bool) -> Self {
        let places = query.text.len() - from + 1;
        Self {
            slots: vec![UNSET; query.program.count(1)],
            jobs: Vec::new(),
            marks: marked.then(|| vec![0; (query.program.len() * places).div_ceil(64)]),
            from,
            steps: 0,
            limit: STEPS,
            query,
        }
    }

    /// The first match that starts at `from` or later.
    fn search(mut self) -> Found {
        let mut at = self.from;
        loop {
            let Some(start) = self.query.candidate(at) else {
                return Found::Nothing;
            };
            self.limit += STEPS_PER_PLACE;
            match self.run(0, start, true) {
                Ran::Matched(end) => {
                    self.slots[0] = start;
                    self.slots[1] = end;
                    self.slots.truncate(self.query.slots.max(2));
                    return Found::Match(self.slots);
                }
                Ran::GaveUp => return Found::GaveUp,
                Ran::Failed => {}
            }
            match self.query.text.next(start) {
                Some((_, next)) if !self.query.anchored => at = next,
                _ => return Found::Nothing,
            }
        }
    }

    /// Counts a step at `pc` and `at`. `None` when the search gives up, and
    /// `Some(false)` when this way was tried before.
    #[inline]
    fn enter(&mut self, pc: usize, at: usize) -> Option<bool> {
        if let Some(marks) = &mut self.marks {
            let bit = (at - self.from) * self.query.program.len() + pc;
            let word = &mut marks[bit / 64];
            let mark = 1 << (bit % 64);
            let new = *word & mark == 0;
            *word |= mark;
            return Some(new);
        }
        self.steps += 1;
        (self.steps <= self.limit).then_some(true)
    }

    /// Runs the code from `pc` on at `at` up to a match. `top` is false for
    /// the code of a lookaround. After a match, the jobs that were not done
    /// stay, for the caller to drop.
    fn run(&mut self, pc: usize, at: usize, top: bool) -> Ran {
        let base = self.jobs.len();
        self.jobs.push(Job::Go(pc, at));
        while self.jobs.len() > base {
            match self.jobs.pop() {
                Some(Job::Go(pc, at)) => match self.follow(pc, at, top) {
                    Ran::Failed => {}
                    done @ (Ran::Matched(_) | Ran::GaveUp) => return done,
                },
                Some(Job::Restore(slot, old)) => self.slots[slot] = old,
                None => break,
            }
        }
        Ran::Failed
    }

    /// Follows one way from `pc` and `at` to its end.
    fn follow(&mut self, mut pc: usize, mut at: usize, top: bool) -> Ran {
        loop {
            match self.enter(pc, at) {
                Some(true) => {}
                Some(false) => return Ran::Failed,
                None => return Ran::GaveUp,
            }
            let op = self.query.program.op(pc);
            pc = match op {
                Op::Match if top && self.query.whole && at != self.query.text.len() => {
                    return Ran::Failed;
                }
                Op::Match => return Ran::Matched(at),
                Op::Char { back, .. }
                | Op::Set { back, .. }
                | Op::Any { back }
                | Op::NotNewline { back } => match self.query.text.take(at, back) {
                    Some((code, next)) if self.query.takes(op, code) => {
                        at = next;
                        pc + 1
                    }
                    _ => return Ran::Failed,
                },
                Op::Split { first, second } => {
                    self.jobs.push(Job::Go(second, at));
                    first
                }
                Op::Jump { to } => to,
                Op::Save { slot } => {
                    self.jobs.push(Job::Restore(slot, self.slots[slot]));
                    self.slots[slot] = at;
                    pc + 1
                }
                Op::Assert { place } if self.query.text.holds(place, at) => pc + 1,
                Op::Turn { slot, .. } if self.slots[slot] != at => pc + 1,
                Op::Turn { slot, to } if self.slots[slot + 1] == at => to,
                // A turn that takes nothing counts only as the first one.
                Op::Assert { .. } | Op::Turn { .. } => return Ran::Failed,
                Op::Back {
                    group,
                    back,
                    either,
                } => match self.again(group, at, back, either) {
                    Some(next) => {
                        at = next;
                        pc + 1
                    }
                    None => return Ran::Failed,
                },
                Op::Look { negative, to } => {
                    let base = self.jobs.len();
                    match self.run(pc + 1, at, false) {
                        Ran::GaveUp => return Ran::GaveUp,
                        Ran::Matched(_) if negative => {
                            self.undo(base);
                            return Ran::Failed;
                        }
                        Ran::Matched(_) => {
                            self.keep_writes(base);
                            to
                        }
                        Ran::Failed if negative => to,
                        Ran::Failed => return Ran::Failed,
                    }
                }
            };
        }
    }

    /// Undoes the writes since the jobs were `base` and drops the other jobs.
    fn undo(&mut self, base: usize) {
        while self.jobs.len() > base {
            if let Some(Job::Restore(slot, old)) = self.jobs.pop() {
                self.slots[slot] = old;
            }
        }
    }

    /// Drops the ways since the jobs were `base` and keeps what undoes the
    /// writes, for when a way before them is taken.
    fn keep_writes(&mut self, base: usize) {
        let writes: Vec<Job> = self
            .jobs
            .drain(base..)
            .filter(|job| matches!(job, Job::Restore(..)))
            .collect();
        self.jobs.extend(writes);
    }

    /// The place after the text of `group` at `at`, or before it with `back`.
    /// A character of the group is a step.
    fn again(&mut self, group: usize, at: usize, back: bool, either: bool) -> Option<usize> {
        let (start, end) = (self.slots[2 * group], self.slots[2 * group + 1]);
        if start == UNSET || end == UNSET || end < start {
            return None;
        }
        let text = self.query.text;
        let (mut own, stop) = if back { (end, start) } else { (start, end) };
        let mut at = at;
        while own != stop {
            self.steps += 1;
            let (code, next_own) = text.take(own, back)?;
            let (other, next) = text.take(at, back)?;
            let program = self.query.program;
            if code != other && !(either && program.fold(code) == program.fold(other)) {
                return None;
            }
            (own, at) = (next_own, next);
        }
        Some(at)
    }
}

/// The threads at one place, in the order in which a search that tries one way
/// after another would come to them.
struct Alive {
    /// The instructions of the threads.
    order: Vec<usize>,
    /// Where an instruction is in `order`, if it is there.
    place: Vec<usize>,
    /// The slots of the thread of each instruction.
    slots: Vec<usize>,
}

impl Alive {
    fn new(len: usize, slots: usize) -> Self {
        Self {
            order: Vec::with_capacity(len),
            place: vec![0; len],
            slots: vec![UNSET; len * slots],
        }
    }

    /// Adds the instruction `pc`. False when it was there.
    #[inline]
    fn insert(&mut self, pc: usize) -> bool {
        if self.order.get(self.place[pc]) == Some(&pc) {
            return false;
        }
        self.place[pc] = self.order.len();
        self.order.push(pc);
        true
    }
}

/// A search that goes through the text once.
struct Threads<'a> {
    query: Query<'a>,
    /// The slots of the thread that is followed.
    slots: Vec<usize>,
    jobs: Vec<Job>,
}

impl Threads<'_> {
    /// The first match that starts at `from` or later.
    fn search(mut self, from: usize) -> Found {
        let (len, kept) = (self.query.program.len(), self.query.slots);
        let mut now = Alive::new(len, kept);
        let mut then = Alive::new(len, kept);
        let mut best: Option<Vec<usize>> = None;
        let mut at = from;
        loop {
            if now.order.is_empty() {
                if best.is_some() || (self.query.anchored && at != from) {
                    break;
                }
                match self.query.candidate(at) {
                    Some(start) => at = start,
                    None => break,
                }
            }
            if best.is_none() && (at == from || !self.query.anchored) && self.query.may_start(at) {
                self.slots.fill(UNSET);
                if let Some(start) = self.slots.first_mut() {
                    *start = at;
                }
                self.add(&mut now, 0, at);
            }
            let char = self.query.text.next(at);
            for &pc in &now.order {
                let op = self.query.program.op(pc);
                if matches!(op, Op::Match) {
                    if self.query.whole && char.is_some() {
                        continue;
                    }
                    if kept == 0 {
                        return Found::Match(Vec::new());
                    }
                    let mut slots = now.slots[pc * kept..][..kept].to_vec();
                    slots[1] = at;
                    best = Some(slots);
                    // The threads behind this one are ways that come later.
                    break;
                }
                if let Some((code, next)) = char
                    && self.query.takes(op, code)
                {
                    self.slots.copy_from_slice(&now.slots[pc * kept..][..kept]);
                    self.add(&mut then, pc + 1, next);
                }
            }
            let Some((_, next)) = char else { break };
            at = next;
            std::mem::swap(&mut now, &mut then);
            then.order.clear();
        }
        best.map_or(Found::Nothing, Found::Match)
    }

    /// Adds the threads that `pc` leads to at `at` without taking a character.
    fn add(&mut self, alive: &mut Alive, pc: usize, at: usize) {
        self.jobs.push(Job::Go(pc, at));
        while let Some(job) = self.jobs.pop() {
            let mut pc = match job {
                Job::Go(pc, _) => pc,
                Job::Restore(slot, old) => {
                    self.slots[slot] = old;
                    continue;
                }
            };
            while alive.insert(pc) {
                pc = match self.query.program.op(pc) {
                    Op::Split { first, second } => {
                        self.jobs.push(Job::Go(second, at));
                        first
                    }
                    Op::Jump { to } => to,
                    Op::Save { slot } => {
                        if let Some(own) = self.slots.get_mut(slot) {
                            self.jobs.push(Job::Restore(slot, *own));
                            *own = at;
                        }
                        pc + 1
                    }
                    Op::Assert { place } if self.query.text.holds(place, at) => pc + 1,
                    Op::Assert { .. } => break,
                    Op::Match
                    | Op::Char { .. }
                    | Op::Set { .. }
                    | Op::Any { .. }
                    | Op::NotNewline { .. } => {
                        let kept = self.slots.len();
                        alive.slots[pc * kept..][..kept].copy_from_slice(&self.slots);
                        break;
                    }
                    Op::Turn { .. } | Op::Back { .. } | Op::Look { .. } => {
                        fatal(format_args!("a linear regex program backtracks"))
                    }
                };
            }
        }
    }
}

/// Searches `text` from `from` on with the flags of `sys_find`.
pub(super) fn search(
    program: Program<'_>,
    prefix: &str,
    text: &str,
    from: usize,
    flags: i64,
) -> Found {
    let text = Text { text };
    let finder = Finder::new(prefix);
    let whole = flags & WHOLE_TEXT != 0;
    let bits = program.word(3);
    let query = Query {
        program,
        text,
        prefix: (!prefix.is_empty()).then_some(&finder),
        whole,
        anchored: whole || bits & 2 != 0,
        slots: if flags & TEST_ONLY == 0 {
            2 * program.count(2)
        } else {
            0
        },
    };
    let run = |from: usize| {
        let places = text.len() - from + 1;
        let marked = program.len().saturating_mul(places) <= MARKS;
        if marked || bits & 1 != 0 {
            Backtrack::new(query, from, bits & 1 == 0).search()
        } else {
            let threads = Threads {
                query,
                slots: vec![UNSET; query.slots],
                jobs: Vec::new(),
            };
            threads.search(from)
        }
    };
    // A match that is empty at `at`, and nothing else.
    let empty_at = |found: &Found, at: usize| match found {
        Found::Match(slots) => slots.starts_with(&[at, at]),
        Found::Nothing | Found::GaveUp => false,
    };
    let mut found = run(from);
    if flags & NO_EMPTY_FIRST != 0 && empty_at(&found, from) {
        // The next match starts at least one character later.
        found = match text.next(from) {
            Some((_, next)) if !query.anchored => run(next),
            _ => Found::Nothing,
        };
    }
    if flags & INNER_ONLY != 0 && empty_at(&found, text.len()) {
        return Found::Nothing;
    }
    found
}

/// The number of code points of `part`, which starts and ends between two.
fn code_points(part: &[u8]) -> usize {
    part.iter()
        .filter(|&&byte| !(128..192).contains(&byte))
        .count()
}

/// The `Int`s of a raw match: for each pair of slots its places in bytes, and
/// then in code points, where the byte `unit` is the code point `point`.
pub(super) fn raw_match(slots: &[usize], text: &str, unit: usize, point: i64) -> Vec<i64> {
    // The places in order, so that no part of the text is counted twice.
    let mut places: Vec<usize> = slots.iter().copied().filter(|&at| at != UNSET).collect();
    places.sort_unstable();
    places.dedup();
    let (mut unit, mut point) = (unit, point);
    let mut points = Vec::with_capacity(places.len());
    for &at in &places {
        // A group in a lookbehind may start before the match.
        if at < unit {
            (unit, point) = (0, 0);
        }
        let part = text.as_bytes().get(unit..at).unwrap_or_default();
        point += i64::try_from(code_points(part)).unwrap_or(i64::MAX);
        unit = at;
        points.push(point);
    }
    let number = |at: usize| i64::try_from(at).unwrap_or(i64::MAX);
    let in_points = |at: usize| match places.binary_search(&at) {
        Ok(index) => points[index],
        Err(_) => -1,
    };
    slots
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|&[start, end]| {
            if start == UNSET || end == UNSET {
                [-1; 4]
            } else {
                [number(start), number(end), in_points(start), in_points(end)]
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
