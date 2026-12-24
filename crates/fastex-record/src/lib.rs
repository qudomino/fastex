//! The record of a run that fastex's engine keeps for the language server: what
//! the run did, entry by entry, packed into a few bytes each. The engine, its
//! recorded runs and the server's analyses share the packed blocks.

mod packed;

use std::ops::Range;
use std::sync::Arc;

use packed::{Block, Entries, Packer};

/// A place in a file the run read: `file` is 0 for no file and otherwise one more
/// than an index into the record's file names, `line` counts from 1 and `column`
/// is a byte offset into the line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pos {
    pub file: u32,
    pub line: u32,
    pub column: u32,
}

/// TeX's own classification of a message: its errors, its box warnings, and
/// text a document printed on the terminal with `\message` or `\write`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MessageKind {
    Error,
    Overfull,
    Underfull,
    Terminal,
    /// A construct fastex does not implement.
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpenKind {
    Input,
    Read,
    Image,
    /// `\read` took the first line of a file opened before.
    Lines,
}

/// The class TeX gives an atom of a formula, as far as it decides where a line may be
/// split. Large operators and fractions count as ordinary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MathClass {
    Ordinary,
    /// A binary operator.
    Operator,
    Relation,
    Opening,
    Closing,
    Punctuation,
}

/// One entry of the record. A site is where the command that caused it comes
/// from: the innermost file's read position when that file is the innermost
/// level, or lies directly below a token TeX backed up after looking ahead;
/// otherwise the call site of the expansion above the file. A read position
/// is the innermost file's: the next character it will tokenise. Names,
/// meanings, catcode tables and texts are numbers the record's owner gives out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// An assignment to a meaning, at `level` (1 when global). `site` is right
    /// after the name's token when the name was read from a file. `implicit`
    /// marks the `\relax` that `\csname` gives an undefined name.
    Define { name: u32, site: Pos, level: u16, meaning: u32, implicit: bool },
    /// The end of a group saved a meaning: it was restored, or retained because
    /// it had been assigned globally since.
    Restore { name: u32, retained: bool },
    /// The catcode table of characters 0–255 from the read position `at` on.
    Catcodes { at: Pos, table: u32 },
    /// A line of a file was loaded into TeX's buffer, while TeX was making a
    /// `paragraph` outside alignments, or a formula in a line of one.
    Line { file: u32, line: u32, paragraph: bool },
    /// A macro read straight from a file was expanded, in math mode or not.
    Call { name: u32, site: Pos, math: bool },
    /// `\csname` or `\ifcsname` built `name`, which was or was not defined then;
    /// `end` is the read position, after the arguments of the call at `site`.
    Lookup { name: u32, site: Pos, end: Pos, defined: bool },
    /// A file was found and opened under the name `path`.
    Open { path: u32, kind: OpenKind, site: Pos, end: Pos },
    /// `\write` wrote a line whose text hashes to `hash` to the file `file`.
    Write { file: u32, hash: u64, site: Pos },
    /// A message, with the read position of every file level when it was issued
    /// ([`Record::stacks`] at `stack`) and, for box warnings, the extent of the
    /// offending material.
    Message { kind: MessageKind, text: u32, site: Pos, end: Pos, stack: u32 },
    /// A formula began or ended. Its end says whether it was a displayed one.
    Math { at: Pos, entering: bool, display: bool },
    /// A global assignment to `\count<register>` outside the output routine,
    /// made at group level `level`; `end` is the read position then.
    Count { register: u16, value: i32, level: u16, site: Pos, end: Pos },
    /// A group began (`open`) or ended at `level`, the level inside it, while
    /// a document file was the innermost one read.
    Group { open: bool, level: u16, site: Pos, at: Pos },
    /// `\pdfoutline` with its `count` and title. `target` is that of the
    /// [`Event::Destination`] it leads to, if it leads to one of the document.
    Outline { count: i32, title: u32, target: Option<u64>, site: Pos },
    /// `\pdfdest` made a destination whose name or number hashes to `target`.
    Destination { target: u64, site: Pos },
    /// A paragraph began in a vertical list, or a box, a rule, an image or an
    /// alignment was added to one, outside the output routine.
    Material { site: Pos },
    /// A paragraph outside alignments and the output routine began (`open`) or ended,
    /// while a document file was the innermost one read. `direct` says that a token read
    /// straight from the file did it, rather than one from an expansion.
    Paragraph { open: bool, direct: bool, at: Pos },
    /// The paragraph that ends, or that a display interrupts, begins with material from `site`.
    Beginning { site: Pos },
    /// The last macro called made the line of its paragraph end there.
    LineBreak,
    /// The first atom that a macro called in a formula made itself, rather than one from
    /// its arguments. Calls from the bodies of other macros are left out.
    Atom { name: u32, class: MathClass },
    /// A macro called in a formula made white space at least an em wide there,
    /// found in the same way.
    WideSpace { name: u32 },
    /// A formula begun by a macro or in the template of an alignment got an atom from an
    /// argument. Mostly that is the argument of the last macro called from a file.
    MathArgument,
    /// The command that ended a row of an alignment: `\\cr` itself, or the macro that led to
    /// it from the text of the alignment.
    Row { name: u32 },
    /// The command that added material between rows of an alignment, found in the same way.
    NoAlign { name: u32 },
    /// The macro at `site` joined a cell of an alignment with the next one.
    Span { site: Pos },
    /// A macro read an undelimited argument straight from a document's file, and TeX had
    /// read it up to `at`, behind its left brace, when it did not follow a letter.
    Argument { at: Pos },
    /// `\endlinechar` is `value` from here on. It is 13 when the run begins.
    LineEnd { value: i32 },
}

impl Event {
    /// The places the entry holds.
    pub fn places_mut(&mut self) -> impl Iterator<Item = &mut Pos> {
        let (first, second) = match self {
            Event::Define { site, .. }
            | Event::Call { site, .. }
            | Event::Write { site, .. }
            | Event::Outline { site, .. }
            | Event::Destination { site, .. }
            | Event::Material { site }
            | Event::Beginning { site }
            | Event::Span { site } => (Some(site), None),
            Event::Lookup { site, end, .. }
            | Event::Open { site, end, .. }
            | Event::Message { site, end, .. }
            | Event::Count { site, end, .. }
            | Event::Group { site, at: end, .. } => (Some(site), Some(end)),
            Event::Catcodes { at, .. }
            | Event::Math { at, .. }
            | Event::Paragraph { at, .. }
            | Event::Argument { at } => (Some(at), None),
            Event::Restore { .. }
            | Event::Line { .. }
            | Event::LineBreak
            | Event::Atom { .. }
            | Event::WideSpace { .. }
            | Event::MathArgument
            | Event::Row { .. }
            | Event::NoAlign { .. }
            | Event::LineEnd { .. } => (None, None),
        };
        first.into_iter().chain(second)
    }

    /// The entry with every place, a line's included, passed through `moved`.
    fn moved(mut self, moved: &mut impl FnMut(Pos) -> Pos) -> Event {
        if let Event::Line { file, line, .. } = &mut self {
            let place = moved(Pos { file: *file, line: *line, column: 0 });
            (*file, *line) = (place.file, place.line);
        }
        self.places_mut().for_each(|p| *p = moved(*p));
        self
    }
}

/// The entries of a run in order. A clone shares the blocks of its original.
#[derive(Clone, Default)]
pub struct Record {
    blocks: Vec<Block>,
    open: Packer,
    /// The last entry, which may still change.
    last: Option<Event>,
    /// For each message in order, the read position of every file level when it was
    /// issued.
    pub stacks: Vec<Arc<[Pos]>>,
}

impl Record {
    pub fn len(&self) -> usize {
        self.packed_len() + usize::from(self.last.is_some())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn packed_len(&self) -> usize {
        self.open.first() + self.open.len()
    }

    /// Adds an entry other than a message.
    #[inline]
    pub fn push(&mut self, event: Event) {
        debug_assert!(!matches!(event, Event::Message { .. }), "a message comes with its stack");
        self.push_any(event);
    }

    pub fn push_message(&mut self, kind: MessageKind, text: u32, site: Pos, end: Pos, stack: Arc<[Pos]>) {
        self.stacks.push(stack);
        self.push_any(Event::Message { kind, text, site, end, stack: self.stacks.len() as u32 - 1 });
    }

    #[inline]
    fn push_any(&mut self, event: Event) {
        if let Some(last) = self.last.replace(event) {
            self.pack(last);
        }
    }

    #[inline]
    fn pack(&mut self, event: Event) {
        self.open.push(event);
        if self.open.is_full() {
            self.seal();
        }
    }

    fn seal(&mut self) {
        if let Some(block) = self.open.seal() {
            self.blocks.push(block);
        }
    }

    pub fn last(&self) -> Option<Event> {
        self.last.or_else(|| self.get(self.len().checked_sub(1)?))
    }

    pub fn last_mut(&mut self) -> Option<&mut Event> {
        if self.last.is_none() {
            let last = self.last()?;
            self.cut(self.len() - 1);
            self.last = Some(last);
        }
        self.last.as_mut()
    }

    fn pack_last(&mut self) {
        if let Some(last) = self.last.take() {
            self.pack(last);
        }
    }

    /// Keeps the first `len` entries, with the stacks of the messages among them.
    pub fn truncate(&mut self, len: usize) {
        if len < self.len() {
            self.cut(len);
            self.stacks.truncate(self.open.messages_so_far());
        }
    }

    fn cut(&mut self, len: usize) {
        self.pack_last();
        self.seal();
        let cut = self.blocks.partition_point(|b| b.first() + b.len() <= len);
        let partial = self.blocks.get(cut).cloned();
        self.blocks.truncate(cut);
        let (first, messages) = partial.as_ref().map_or((0, 0), |b| (b.first(), b.messages()));
        self.open = Packer::starting_at(first, messages);
        if let Some(partial) = partial {
            for event in partial.entries().take(len - first) {
                self.open.push(event);
            }
        }
    }

    /// The block that holds entry `i`, as a position among the blocks, or the number
    /// of blocks when it is not in one yet.
    fn block_of(&self, i: usize) -> usize {
        self.blocks.partition_point(|b| b.first() + b.len() <= i)
    }

    pub fn get(&self, i: usize) -> Option<Event> {
        self.entries_from(i).next()
    }

    pub fn entries(&self) -> impl Iterator<Item = Event> + '_ {
        self.entries_from(0)
    }

    /// The entries from entry `start` on.
    pub fn entries_from(&self, start: usize) -> impl Iterator<Item = Event> + '_ {
        let at = self.block_of(start);
        let within = self.blocks.get(at).map_or(self.open.first(), Block::first);
        let blocks = self.blocks[at..].iter().map(Block::entries);
        let open = std::iter::once_with(|| self.open.entries());
        let packed = Flattened { blocks: blocks.chain(open), current: None };
        packed.chain(self.last).skip(start - within)
    }

    /// The entries from the last to the first.
    pub fn entries_reversed(&self) -> impl Iterator<Item = Event> + '_ {
        let reversed = |entries: Entries<'_>| {
            let mut entries: Vec<Event> = entries.collect();
            entries.reverse();
            entries
        };
        let blocks = self.blocks.iter().rev().flat_map(move |b| reversed(b.entries()));
        let open = std::iter::once_with(move || reversed(self.open.entries())).flatten();
        self.last.into_iter().chain(open).chain(blocks)
    }

    /// Adds the entries of `other` in `range`, their places passed through `moved`.
    /// Blocks in which no place moves stay shared with `other`.
    pub fn append(&mut self, other: &Record, range: Range<usize>, moved: &mut impl FnMut(Pos) -> Pos) {
        self.pack_last();
        let mut i = range.start;
        while i < range.end {
            let at = other.block_of(i);
            match other.blocks.get(at) {
                Some(block) if block.first() == i && i + block.len() <= range.end => {
                    self.seal();
                    let stacks = block.messages()..block.messages() + block.message_count();
                    let block = block.moved(self.open.first(), self.stacks.len(), moved);
                    self.append_stacks(&other.stacks[stacks], moved);
                    i += block.len();
                    self.open = Packer::starting_at(block.first() + block.len(), self.stacks.len());
                    self.blocks.push(block);
                }
                _ => {
                    let end = other.blocks.get(at).map_or(other.len(), |b| b.first() + b.len()).min(range.end);
                    for event in other.entries_from(i).take(end - i) {
                        self.append_one(other, event, moved);
                    }
                    i = end;
                }
            }
        }
    }

    fn append_one(&mut self, other: &Record, event: Event, moved: &mut impl FnMut(Pos) -> Pos) {
        let mut event = event.moved(moved);
        if let Event::Message { stack, .. } = &mut event {
            self.append_stacks(&other.stacks[*stack as usize..][..1], moved);
            *stack = self.stacks.len() as u32 - 1;
        }
        self.pack(event);
    }

    fn append_stacks(&mut self, stacks: &[Arc<[Pos]>], moved: &mut impl FnMut(Pos) -> Pos) {
        self.stacks.extend(stacks.iter().map(|stack| packed::moved(stack, moved)));
    }

    /// Passes every entry through `change`, in order, with the read positions of the file
    /// levels if it is a message. Blocks in which nothing changes stay shared.
    pub fn rewrite(&mut self, mut change: impl FnMut(&mut Event, Option<&mut Arc<[Pos]>>)) {
        self.pack_last();
        self.seal();
        let mut entries: Vec<Event> = Vec::new();
        for block in &mut self.blocks {
            entries.clear();
            let mut changed = false;
            for mut event in block.entries() {
                let before = event;
                let stack = match event {
                    Event::Message { stack, .. } => self.stacks.get_mut(stack as usize),
                    _ => None,
                };
                change(&mut event, stack);
                changed |= event != before;
                entries.push(event);
            }
            if changed {
                let mut packer = Packer::starting_at(block.first(), block.messages());
                entries.iter().for_each(|&event| packer.push(event));
                *block = packer.seal().expect("a block has entries");
            }
        }
    }

    /// Gives the message that is entry `i` the text numbered `new`.
    pub fn set_text(&mut self, i: usize, new: u32) {
        self.pack_last();
        self.seal();
        let at = self.block_of(i);
        let block = &mut self.blocks[at];
        let mut packer = Packer::starting_at(block.first(), block.messages());
        for (j, mut event) in (block.first()..).zip(block.entries()) {
            if j == i {
                let Event::Message { text, .. } = &mut event else { panic!("entry {i} is not a message") };
                *text = new;
            }
            packer.push(event);
        }
        *block = packer.seal().expect("a block has entries");
    }

    /// How many entries at the beginning `self` and `other` share, and so have in common.
    pub fn shared_with(&self, other: &Record) -> usize {
        let pairs = self.blocks.iter().zip(&other.blocks);
        pairs.take_while(|(a, b)| a.is_shared_with(b)).last().map_or(0, |(a, _)| a.first() + a.len())
    }

    #[cfg(test)]
    fn packed_bytes(&self) -> usize {
        self.blocks.iter().map(Block::bytes).sum::<usize>() + self.open.bytes()
    }

    /// Whether `self` and `other` hold the block of entry `i` together.
    #[cfg(test)]
    fn shares_entry(&self, other: &Record, i: usize) -> bool {
        let of = |record: &Record| record.blocks.get(record.block_of(i)).cloned();
        of(self).zip(of(other)).is_some_and(|(a, b)| a.is_shared_with(&b))
    }
}

/// The entries of several blocks one after another.
struct Flattened<'a, I> {
    blocks: I,
    current: Option<Entries<'a>>,
}

impl<'a, I: Iterator<Item = Entries<'a>>> Iterator for Flattened<'a, I> {
    type Item = Event;

    #[inline]
    fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(event) = self.current.as_mut().and_then(Iterator::next) {
                return Some(event);
            }
            self.current = Some(self.blocks.next()?);
        }
    }
}

impl FromIterator<Event> for Record {
    /// The messages among `events` have empty stacks.
    fn from_iter<I: IntoIterator<Item = Event>>(events: I) -> Record {
        let mut record = Record::default();
        for event in events {
            match event {
                Event::Message { kind, text, site, end, .. } => {
                    record.push_message(kind, text, site, end, Arc::default())
                }
                _ => record.push(event),
            }
        }
        record
    }
}

#[cfg(test)]
mod tests;
