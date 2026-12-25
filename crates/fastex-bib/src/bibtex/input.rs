use super::Step;
use super::report::Report;
use super::tables::{self, Lex};
use std::borrow::Cow;

const BUFFER_INCREMENT: usize = 20_000;

#[derive(Default)]
pub(super) struct Input<'a> {
    contents: Cow<'a, [u8]>,
    position: usize,
    line_start: usize,
}

impl<'a> Input<'a> {
    pub(super) fn new(contents: Cow<'a, [u8]>) -> Self {
        Self { contents, position: 0, line_start: 0 }
    }

    pub(super) fn at_end(&self) -> bool {
        self.position >= self.contents.len()
    }

    /// Where the line read last begins.
    pub(super) fn line_start(&self) -> usize {
        self.line_start
    }

    /// The next line. A carriage return ends a line just as a line feed does,
    /// so that the pair counts as two lines.
    fn next_line(&mut self) -> Option<&[u8]> {
        if self.at_end() {
            return None;
        }
        self.line_start = self.position;
        let rest = &self.contents[self.position..];
        let line = &rest[..memchr::memchr2(b'\n', b'\r', rest).unwrap_or(rest.len())];
        self.position += line.len() + 1;
        Some(line)
    }
}

/// The size that BibTeX's buffers would have. It increases in steps that are
/// reported in the log; the buffers here grow as needed.
pub(super) struct BufferSize(usize);

impl BufferSize {
    pub(super) fn new() -> Self {
        Self(BUFFER_INCREMENT)
    }

    pub(super) fn get(&self) -> usize {
        self.0
    }

    pub(super) fn grow(&mut self, report: &mut Report) -> Step {
        const BUFFERS: [(&str, usize); 6] =
            [("buffer", 1), ("sv_buffer", 1), ("ex_buf", 1), ("out_buf", 1), ("name_tok", 4), ("name_sep_char", 1)];
        let size = self.0 + BUFFER_INCREMENT;
        report.check_memory(size)?;
        for (name, element_size) in BUFFERS {
            report.reallocated(name, element_size, self.0, size);
        }
        self.0 = size;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Identifier {
    Missing,
    Complete,
    FollowedByOther,
}

/// The line being scanned and the current token in it. Bytes of longer lines
/// read earlier remain beyond its end.
#[derive(Default)]
pub(super) struct Line {
    bytes: Vec<u8>,
    length: usize,
    token_start: usize,
    position: usize,
}

impl Line {
    /// Reads a line without its trailing white space, or empties this one and
    /// returns `false` at the end of the input.
    pub(super) fn read_from(&mut self, input: &mut Input, size: &mut BufferSize, report: &mut Report) -> Step<bool> {
        self.length = 0;
        let Some(line) = input.next_line() else { return Ok(false) };
        while line.len() > size.get() {
            size.grow(report)?;
        }
        if self.bytes.len() < line.len() {
            self.bytes.resize(line.len(), 0);
        }
        self.bytes[..line.len()].copy_from_slice(line);
        self.length = line.iter().rposition(|&c| !tables::is_white(c)).map_or(0, |i| i + 1);
        Ok(true)
    }

    pub(super) fn current(&self) -> u8 {
        self.bytes.get(self.position).copied().unwrap_or(0)
    }

    pub(super) fn position(&self) -> usize {
        self.position
    }

    pub(super) fn advance(&mut self) {
        self.position += 1;
    }

    pub(super) fn advance_by(&mut self, n: usize) {
        self.position += n;
    }

    pub(super) fn rewind(&mut self) {
        self.position = 0;
    }

    pub(super) fn move_to_end(&mut self) {
        self.position = self.length;
    }

    pub(super) fn at_end(&self) -> bool {
        self.position >= self.length
    }

    pub(super) fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub(super) fn has_text_after_current(&self) -> bool {
        self.length > self.position + 1
    }

    pub(super) fn token(&self) -> &[u8] {
        &self.bytes[self.token_start..self.position.min(self.bytes.len())]
    }

    pub(super) fn lower_token(&mut self) {
        let end = self.position.min(self.bytes.len());
        self.bytes[self.token_start..end].make_ascii_lowercase();
    }

    pub(super) fn read(&self) -> &[u8] {
        &self.bytes[..self.position.min(self.bytes.len())]
    }

    pub(super) fn unread(&self) -> &[u8] {
        self.bytes.get(self.position..self.length).unwrap_or_default()
    }

    pub(super) fn save_unread(&self) -> (usize, Vec<u8>) {
        (self.position, self.unread().to_vec())
    }

    pub(super) fn restore_unread(&mut self, (position, text): (usize, Vec<u8>)) {
        self.position = position;
        self.length = position + text.len();
        if self.bytes.len() < self.length {
            self.bytes.resize(self.length, 0);
        }
        self.bytes[position..self.length].copy_from_slice(&text);
    }

    /// Takes everything up to a byte that `stops` as the token, and returns
    /// whether there was one before the end of the line.
    fn scan_until(&mut self, stops: impl Fn(u8) -> bool) -> bool {
        self.token_start = self.position;
        self.skip_until(stops)
    }

    fn skip_until(&mut self, stops: impl Fn(u8) -> bool) -> bool {
        let rest = self.unread();
        match rest.iter().position(|&c| stops(c)) {
            Some(n) => {
                self.position += n;
                true
            }
            None => {
                self.position += rest.len();
                false
            }
        }
    }

    pub(super) fn scan_to(&mut self, stop: u8) -> bool {
        self.scan_until(|c| c == stop)
    }

    pub(super) fn scan_to_any(&mut self, stops: &[u8]) -> bool {
        self.scan_until(|c| stops.contains(&c))
    }

    pub(super) fn scan_to_white_or(&mut self, stops: &[u8]) -> bool {
        self.scan_until(|c| tables::is_white(c) || stops.contains(&c))
    }

    pub(super) fn skip_white(&mut self) -> bool {
        self.skip_until(|c| !tables::is_white(c))
    }

    pub(super) fn scan_letters(&mut self) -> bool {
        self.scan_until(|c| !tables::is_alpha(c));
        !self.token().is_empty()
    }

    pub(super) fn scan_digits(&mut self) -> Option<i32> {
        self.scan_until(|c| tables::lex(c) != Lex::Numeric);
        let token = self.token();
        (!token.is_empty()).then(|| decimal(token))
    }

    pub(super) fn scan_integer(&mut self) -> Option<i32> {
        let start = self.position;
        let negative = self.current() == b'-';
        if negative {
            self.position += 1;
        }
        let value = self.scan_digits();
        self.token_start = start;
        value.map(|v| if negative { v.wrapping_neg() } else { v })
    }

    pub(super) fn scan_identifier(&mut self, may_follow: &[u8]) -> Identifier {
        self.token_start = self.position;
        if tables::lex(self.current()) != Lex::Numeric {
            self.skip_until(|c| !tables::is_identifier(c));
        }
        if self.token().is_empty() {
            Identifier::Missing
        } else if self.at_end() || tables::is_white(self.current()) || may_follow.contains(&self.current()) {
            Identifier::Complete
        } else {
            Identifier::FollowedByOther
        }
    }
}

fn decimal(digits: &[u8]) -> i32 {
    digits.iter().fold(0i32, |n, &d| n.wrapping_mul(10).wrapping_add(i32::from(d - b'0')))
}
