use crate::checkpoint::Sink;
use crate::hash::H128;
use std::cell::{OnceCell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use xxhash_rust::xxh3::xxh3_128;

/// A text that can be read, and the edits made to it. A clone is the same text and sees
/// the same edits. Only the latest version is kept.
#[derive(Clone)]
pub struct Text(Rc<RefCell<Versions>>);

struct Versions {
    latest: Rc<[u8]>,
    edits: Vec<Edit>,
    first_len: usize,
    first_identity: OnceCell<H128>,
}

struct Edit {
    range: Range<usize>,
    new_len: usize,
    /// The edit begins at the start of a line, neither the first one nor after the end.
    at_later_line: bool,
    /// The length of the text after the edit.
    len: usize,
    /// Identifies the text after the edit.
    identity: H128,
}

impl Edit {
    fn shift(&self, pos: usize) -> Option<usize> {
        (pos >= self.range.end).then(|| pos - self.range.len() + self.new_len)
    }
}

impl Versions {
    fn len(&self, version: u32) -> usize {
        version.checked_sub(1).map_or(self.first_len, |i| self.edits[i as usize].len)
    }

    fn identity(&self, version: u32) -> H128 {
        match version.checked_sub(1) {
            Some(i) => self.edits[i as usize].identity,
            None => *self.first_identity.get_or_init(|| content_hash(&self.latest)),
        }
    }
}

fn content_hash(bytes: &[u8]) -> H128 {
    let h = xxh3_128(bytes);
    H128(h as u64, (h >> 64) as u64)
}

impl Text {
    pub fn new(bytes: Rc<[u8]>) -> Text {
        let first_len = bytes.len();
        let versions = Versions { latest: bytes, edits: Vec::new(), first_len, first_identity: OnceCell::new() };
        Text(Rc::new(RefCell::new(versions)))
    }

    /// The latest version.
    pub fn bytes(&self) -> Rc<[u8]> {
        self.0.borrow().latest.clone()
    }

    pub fn is(&self, o: &Text) -> bool {
        Rc::ptr_eq(&self.0, &o.0)
    }

    /// Identifies the latest version, by its contents if the text was never edited.
    pub fn identity(&self) -> H128 {
        self.0.borrow().identity(self.version())
    }

    fn version(&self) -> u32 {
        self.0.borrow().edits.len() as u32
    }

    /// A position in the latest version.
    pub fn at(&self, pos: usize) -> Place {
        Place { text: self.clone(), version: self.version(), pos }
    }

    /// Replaces `range`, which must lie in the text.
    pub(crate) fn edit(&self, range: Range<usize>, new: &[u8]) {
        let before = self.identity();
        let mut versions = self.0.borrow_mut();
        let from = versions.latest.clone();
        let latest: Rc<[u8]> = [&from[..range.start], new, &from[range.end..]].concat().into();
        let mut identity = Sink::new("edited text");
        identity.h(before);
        identity.usize(range.start);
        identity.usize(range.end);
        identity.bytes(new);
        versions.edits.push(Edit {
            at_later_line: range.start < from.len() && range.start > 0 && from[range.start - 1] == b'\n',
            range,
            new_len: new.len(),
            len: latest.len(),
            identity: identity.finish(),
        });
        versions.latest = latest;
    }
}

/// A position in a version of a text.
#[derive(Clone)]
pub struct Place {
    text: Text,
    version: u32,
    pos: usize,
}

/// An edit that was made before a place, where one was expected only after it.
pub struct EditedBefore {
    pub edit_start: usize,
}

impl Place {
    pub fn text(&self) -> &Text {
        &self.text
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn is_same(&self, o: &Place) -> bool {
        self.pos == o.pos && self.version == o.version && self.text.is(&o.text)
    }

    /// Whether the other one is the same position in an equal text.
    pub(crate) fn is_in_equal_text(&self, o: &Place) -> bool {
        let identity = |place: &Place| place.text.0.borrow().identity(place.version);
        self.is_same(o) || self.pos == o.pos && identity(self) == identity(o)
    }

    /// Whether the text has not been edited since this place was made or last followed.
    pub fn is_latest(&self) -> bool {
        self.version == self.text.version()
    }

    /// How much there is to read from here on.
    pub fn text_left(&self) -> usize {
        self.text.0.borrow().len(self.version).saturating_sub(self.pos)
    }

    /// Reads the next line of the latest version into `out`, unless there is none.
    pub(crate) fn next_line(&mut self, out: &mut Vec<u32>) -> bool {
        assert!(self.is_latest(), "a text is read on only after its place has been moved through the edits");
        crate::input::next_text_line(&self.text.0.borrow().latest, &mut self.pos, out)
    }

    /// The place before the last `count` characters of the line that ends here, not counting
    /// the spaces at its end.
    pub(crate) fn before_last_of_line(&self, count: usize) -> Place {
        if count == 0 {
            return self.clone();
        }
        assert!(self.is_latest(), "only the latest version is kept");
        let bytes = self.text.bytes();
        let read = &bytes[..self.pos];
        let read = read.strip_suffix(b"\n").unwrap_or(read);
        let read = read.strip_suffix(b"\r").unwrap_or(read);
        let spaces = read.iter().rev().take_while(|&&b| b == b' ').count();
        Place { pos: (read.len() - spaces).saturating_sub(count), ..self.clone() }
    }

    /// Moves the place through the edits made since, to the same place in the latest
    /// version. Returns `None` when an edit replaced text around the position, and
    /// otherwise whether some edit came after the position, which changes the text left to
    /// read.
    pub fn follow_edits(&mut self) -> Option<bool> {
        let versions = self.text.0.borrow();
        let mut text_left_changed = false;
        for edit in &versions.edits[self.version as usize..] {
            if self.pos <= edit.range.start {
                text_left_changed = true;
            } else {
                self.pos = edit.shift(self.pos)?;
            }
            self.version += 1;
        }
        Some(text_left_changed)
    }

    /// The same position in the latest version, unless some edit since was made before it.
    pub(crate) fn before_edits(&self) -> Result<Place, EditedBefore> {
        let versions = self.text.0.borrow();
        let since = &versions.edits[self.version as usize..];
        match since.iter().find(|e| e.range.start < self.pos) {
            Some(edit) => Err(EditedBefore { edit_start: edit.range.start }),
            None => Ok(Place { text: self.text.clone(), version: versions.edits.len() as u32, pos: self.pos }),
        }
    }

    /// Where text read from here up to `end`, in the same version, lies in the latest
    /// version, or `None` if an edit since touched it.
    pub(crate) fn moved_with(&self, end: &Place) -> Option<(Place, Place)> {
        let versions = self.text.0.borrow();
        let (mut from, mut to) = (self.pos, end.pos);
        for edit in &versions.edits[self.version as usize..] {
            let start = edit.range.start;
            if !(to < start || to == start && edit.at_later_line) {
                from = edit.shift(from)?;
                to = edit.shift(to).expect("a segment ends after it starts");
            }
        }
        let latest = |pos| Place { text: self.text.clone(), version: versions.edits.len() as u32, pos };
        Some((latest(from), latest(to)))
    }

    /// The start of the same version of the text.
    pub(crate) fn start_of_text(&self) -> Place {
        Place { pos: 0, ..self.clone() }
    }

    /// The end of the same version of the text.
    pub(crate) fn end_of_text(&self) -> Place {
        Place { pos: self.pos + self.text_left(), ..self.clone() }
    }

    /// Identifies the text left to read, so that a position after an edit has the identity
    /// that it had before the edit.
    pub(crate) fn identity_of_text_left(&self) -> (H128, usize) {
        let versions = self.text.0.borrow();
        let (mut version, mut pos) = (self.version, self.pos);
        while let Some(edit) = version.checked_sub(1).map(|i| &versions.edits[i as usize])
            && pos >= edit.range.start + edit.new_len
        {
            pos = pos - edit.new_len + edit.range.len();
            version -= 1;
        }
        (versions.identity(version), versions.len(version).saturating_sub(pos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_after_two_with_the_same_text_left_have_the_same_text_left_too() {
        const LEN: usize = 12;
        let edited = |earlier: &Range<usize>, inserted: usize| {
            let text = Text::new((*b"abcdefghijkl").into());
            text.edit(earlier.clone(), &b"xyz"[..inserted]);
            text
        };
        let ranges = |len: usize| (0..=len).flat_map(move |from| (from..=len).map(move |to| from..to));
        for (earlier, inserted) in ranges(LEN).flat_map(|range| (0..3).map(move |inserted| (range.clone(), inserted))) {
            let len = LEN - earlier.len() + inserted;
            for replaced in ranges(len) {
                let text = edited(&earlier, inserted);
                let before = text.at(0);
                let same_bytes = text.bytes()[replaced.clone()].to_vec();
                text.edit(replaced.clone(), &same_bytes);
                let same = |pos: usize| {
                    let recorded = Place { pos, ..before.clone() };
                    recorded.identity_of_text_left() == text.at(pos).identity_of_text_left()
                };
                let first = (0..=len).find(|&pos| same(pos)).expect("nothing is left to read at the end");
                assert!((first..=len).all(same), "after {earlier:?} became {inserted} bytes and {replaced:?} itself");
            }
        }
    }
}
