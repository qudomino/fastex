//! What formatted source looks like. The text comes as lines of tokens, cut where the
//! run showed that TeX read ordinary white space; only that white space is changed, and
//! never so that TeX would read other tokens: a space may become a line end or several
//! spaces and a line end a space, but none is made where there was none.

mod structure;
mod table;

use std::collections::HashMap;
use std::ops::Range;

use unicode_width::UnicodeWidthStr;

use structure::{FrameKind, Structure};

/// The column that lines are to end before.
pub const WIDTH: usize = 80;

/// The indentation of a level, and the width of a tab at the start of a line.
const STEP: usize = 2;

/// The comment that leaves the paragraph or environment after it as it is.
const OFF: &str = "fastex: format off";

/// What the run showed of a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Run {
    /// It was not seen to run where it is written: it is a primitive, or an argument that
    /// was carried out later.
    Unseen,
    /// It left TeX inside a paragraph.
    Within,
    /// It left TeX between paragraphs.
    Between,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// White space inside a line. In a paragraph it `fills`: a line may end there.
    Space {
        fills: bool,
    },
    Text,
    Command {
        name: u32,
        run: Run,
    },
    /// A command that made the paragraph's line end.
    LineBreak {
        name: u32,
    },
    Comment,
    /// A brace. What `names` something, such as a label or a file, is kept on a line.
    OpenBrace {
        names: bool,
    },
    CloseBrace,
    OpenBracket,
    CloseBracket,
    Cell,
    /// What begins or ends a formula in a line, or a displayed one, depending on whether
    /// one is open.
    MathShift,
    DisplayShift,
    OpenMath,
    CloseMath,
    OpenDisplay,
    CloseDisplay,
    OpenConditional,
    CloseConditional,
    /// `\begin{name}` and `\end{name}`, as one token.
    Begin {
        name: u32,
        display: bool,
    },
    End {
        name: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

/// A line of the source. White space that must stay is part of a text token.
#[derive(Clone, Debug, Default)]
pub struct Line {
    /// Its bytes, without the line ending.
    pub range: Range<usize>,
    pub tokens: Vec<Token>,
    /// The white space before the first token may change.
    pub indentable: bool,
    /// The line end lies in a paragraph and may become a space.
    pub fills: bool,
    /// Some of the line is in a paragraph.
    pub paragraph: bool,
    /// The line holds only commands with their arguments, and they typeset no text.
    pub silent: bool,
}

impl Line {
    fn is_blank(&self) -> bool {
        self.tokens.is_empty()
    }

    fn is_comment(&self) -> bool {
        matches!(self.tokens.first(), Some(t) if t.kind == Kind::Comment)
    }

    fn ends_in_comment(&self) -> bool {
        matches!(self.tokens.last(), Some(t) if t.kind == Kind::Comment)
    }

    /// Whether the line is part of the layout: neither blank nor a comment.
    fn is_code(&self) -> bool {
        !self.is_blank() && !self.is_comment()
    }
}

/// A replacement of white space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub range: Range<usize>,
    pub text: String,
}

/// A place in the source: a line and a token of it, both counted from 0.
pub type Place = (usize, usize);

/// How a source is to be formatted.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    /// Whether paragraphs are refilled.
    pub refill: bool,
}

/// The changes that format `lines`, or with `range` the paragraphs and environments that
/// touch those lines (from 0, the last included).
pub fn changes(text: &str, lines: &[Line], style: Style, range: Option<(usize, usize)>) -> Vec<Change> {
    let layout = Layout::new(text, lines, style);
    let chosen = range.map(|(from, to)| layout.touched(from, to));
    layout.changes(|line| chosen.as_ref().is_none_or(|chosen| chosen[line]))
}

/// The environments in `lines`, by where they begin and end, and whether they are displays.
pub fn environments(lines: &[Line]) -> Vec<(Place, Place, bool)> {
    let frames = Structure::new(lines).frames.into_iter();
    let environment = |f: structure::Frame| match f.kind {
        FrameKind::Environment { display, .. } => Some((f.open, f.close, display)),
        _ => None,
    };
    frames.filter_map(environment).collect()
}

struct Layout<'a> {
    text: &'a str,
    lines: &'a [Line],
    style: Style,
    structure: Structure,
    /// Lines that stay as they are.
    off: Vec<bool>,
    /// For each line, whether its words follow on those of the line before.
    joined: Vec<bool>,
    /// The indentation of each line and, for the lines of a paragraph that begins there,
    /// of those after it.
    indents: Vec<Indent>,
    /// The widths of the white space that lines up columns, by the token it precedes.
    columns: HashMap<Place, usize>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Indent {
    first: usize,
    rest: usize,
}

/// The white space before a word of a paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Break {
    Never,
    Allowed,
    Always,
}

struct Word {
    /// The white space before it.
    before: Range<usize>,
    comment: bool,
    width: usize,
    /// The width of the white space when the word stays on the line.
    gap: usize,
    at: Break,
    /// The indentation when it begins a line.
    indent: usize,
}

impl<'a> Layout<'a> {
    fn new(text: &'a str, lines: &'a [Line], style: Style) -> Layout<'a> {
        let structure = Structure::new(lines);
        let off = switched_off(text, lines, &structure);
        let mut layout = Layout {
            text,
            lines,
            style,
            structure,
            off,
            joined: vec![false; lines.len()],
            indents: vec![Indent::default(); lines.len()],
            columns: HashMap::new(),
        };
        layout.joined = (0..lines.len()).map(|i| style.refill && i > 0 && layout.joins(i)).collect();
        layout.indent();
        layout.line_up_columns();
        layout
    }

    /// Whether line `i` continues the paragraph of the line before it.
    fn joins(&self, i: usize) -> bool {
        let (before, line) = (&self.lines[i - 1], &self.lines[i]);
        let last_place = (i - 1, before.tokens.len().wrapping_sub(1));
        before.fills
            && before.is_code()
            && line.is_code()
            && line.indentable
            && !self.off[i - 1]
            && !self.off[i]
            && !before.ends_in_comment()
            && !before.silent
            && !line.silent
            && !matches!(before.tokens[last_place.1].kind, Kind::LineBreak { .. })
            && !matches!(line.tokens[0].kind, Kind::Command { run: Run::Between, .. })
            && !self.may_end_paragraph(i)
            && !matches!(before.tokens[last_place.1].kind, Kind::OpenBrace { .. } | Kind::OpenBracket)
            && !self.structure.ends_group_on(i)
            && !self.structure.is_unmatched((i - 1, 0), &before.tokens[0])
            && !self.structure.is_unmatched((i, 0), &line.tokens[0])
            && !self.structure.begins_block_on(i - 1)
    }

    /// Whether line `i` begins with a command that was not seen to run, inside braces begun
    /// on an earlier line. When such text is carried out later, the command may begin
    /// something of its own.
    fn may_end_paragraph(&self, i: usize) -> bool {
        let kind = self.structure.around_line(i).map(|f| self.structure.frames[f].kind);
        kind == Some(FrameKind::Brace) && matches!(self.lines[i].tokens[0].kind, Kind::Command { run: Run::Unseen, .. })
    }

    /// The indentation of what an environment or display holds.
    fn contents(&self, frame: usize) -> usize {
        self.outer(frame) + STEP
    }

    /// The indentation of the lines that hold the beginning and the end of a frame.
    fn outer(&self, frame: usize) -> usize {
        let (line, token) = self.structure.frames[frame].open;
        let block = self.block_of(line);
        self.indent_within(block, (line, token))
    }

    /// The line that begins the paragraph line `i` is part of.
    fn block_of(&self, i: usize) -> usize {
        (0..=i).rev().find(|&k| !self.joined[k]).unwrap_or(0)
    }

    /// The indentation of a line that begins at `place`, in the paragraph that begins on
    /// line `block`.
    fn indent_within(&self, block: usize, place: Place) -> usize {
        if let Some(frame) = self.structure.block_ended_at(place) {
            return self.outer(frame);
        }
        let around = self.structure.block_around(place);
        if around == self.structure.block_around((block, 0)) && !self.structure.is_item(place) {
            return self.indents[block].rest;
        }
        around.map_or(0, |frame| self.contents(frame) + self.hang(frame, place))
    }

    /// How much further than its contents an environment's lines at `place` are indented.
    fn hang(&self, frame: usize, place: Place) -> usize {
        match self.structure.frames[frame].first_item {
            Some(item) if place > item && !self.structure.is_item(place) => STEP,
            _ => 0,
        }
    }

    fn indent(&mut self) {
        let mut anchors: HashMap<Option<usize>, (usize, usize)> = HashMap::from([(None, (0, 0))]);
        for i in 0..self.lines.len() {
            let line = &self.lines[i];
            if !line.is_code() {
                continue;
            }
            if self.joined[i] {
                self.indents[i] = Indent { first: self.indents[i - 1].rest, rest: self.indents[i - 1].rest };
                continue;
            }
            let old = self.old_indent(i);
            if self.off[i] || !line.indentable {
                self.indents[i] = Indent { first: old, rest: old };
                continue;
            }
            let frame = self.structure.around_line(i);
            let is_block = |f: usize| self.structure.frames[f].kind.is_block();
            let first = match (self.structure.closed_by_line(i), frame) {
                (Some(closed), _) if is_block(closed) => self.outer(closed),
                (Some(inline), _) => self.beside(inline, old),
                (None, Some(inline)) if !is_block(inline) => self.beside(inline, old),
                _ => {
                    let level = frame.map_or(0, |f| self.contents(f) + self.hang(f, (i, 0)));
                    let anchor = anchors.get(&frame).copied().filter(|_| !self.is_exact(i));
                    let first = anchor.map_or(level, |(was, is)| (is + old).saturating_sub(was).max(level));
                    if anchor.is_none() {
                        anchors.insert(frame, (old, first));
                    }
                    first
                }
            };
            let rest = match frame.filter(|&f| is_block(f)) {
                Some(f) if self.structure.is_item((i, 0)) => self.contents(f) + STEP,
                _ => first,
            };
            self.indents[i] = Indent { first, rest };
        }
        self.indent_comments();
    }

    /// The indentation of a line inside the braces, brackets or conditional `frame`: as
    /// far from the line that opens it as it was, but no less than what opens it.
    fn beside(&self, frame: usize, old: usize) -> usize {
        let (line, _) = self.structure.frames[frame].open;
        let block = self.block_of(line);
        let opens_at = if block == line { self.indents[line].first } else { self.indent_within(block, (line, 0)) };
        (opens_at + old).saturating_sub(self.old_indent(line)).max(self.outer(frame))
    }

    /// Whether the indentation of line `i` follows from its place, rather than from the
    /// lines before it, which it may continue.
    fn is_exact(&self, i: usize) -> bool {
        let line = &self.lines[i];
        let in_display = self.structure.around_line(i).is_some_and(|f| self.structure.frames[f].kind.is_display());
        line.paragraph
            || self.structure.is_item((i, 0))
            || self.structure.begins_row(i)
            || matches!(line.tokens[0].kind, Kind::Begin { .. } | Kind::OpenDisplay | Kind::DisplayShift)
            || !in_display && matches!(line.tokens[0].kind, Kind::Command { run: Run::Within | Run::Between, .. })
    }

    /// Comments on lines of their own are indented as the line below them.
    fn indent_comments(&mut self) {
        for i in (0..self.lines.len()).rev() {
            if !self.lines[i].is_comment() {
                continue;
            }
            let old = self.old_indent(i);
            let below = self.lines.get(i + 1).filter(|l| !l.is_blank());
            let first = if self.off[i] || !self.lines[i].indentable {
                old
            } else if below.is_some() && self.structure.closed_by_line(i + 1).is_none() {
                self.indents[i + 1].first
            } else {
                match self.structure.around_line(i) {
                    Some(f) if self.structure.frames[f].kind.is_block() => self.contents(f) + self.hang(f, (i, 0)),
                    Some(f) => self.beside(f, old),
                    None => old,
                }
            };
            self.indents[i] = Indent { first, rest: first };
        }
    }

    fn old_indent(&self, i: usize) -> usize {
        let line = &self.lines[i];
        let end = line.tokens.first().map_or(line.range.end, |t| t.start);
        self.text[line.range.start..end].bytes().map(|b| if b == b'\t' { STEP } else { 1 }).sum()
    }

    fn line_up_columns(&mut self) {
        for frame in 0..self.structure.frames.len() {
            if self.structure.frames[frame].kind.is_block()
                && let Some(widths) = table::columns(self.text, self.lines, &self.structure, &self.off, frame)
                && widths.iter().all(|row| self.contents(frame) + row.width <= WIDTH)
            {
                let first = self.contents(frame);
                for row in &widths {
                    self.indents[row.line] = Indent { first, rest: first };
                }
                self.columns.extend(widths.into_iter().flat_map(|row| row.gaps));
            }
        }
    }

    /// The changes to the lines for which `chosen` holds.
    fn changes(&self, chosen: impl Fn(usize) -> bool) -> Vec<Change> {
        let mut changes = Vec::new();
        let mut change = |range: Range<usize>, text: String| {
            if self.text[range.clone()] != text {
                changes.push(Change { range, text });
            }
        };
        let mut i = 0;
        while i < self.lines.len() {
            let end = (i + 1..self.lines.len()).find(|&k| !self.joined[k]).unwrap_or(self.lines.len());
            if self.off[i] || !chosen(i) {
                i = end;
                continue;
            }
            let line = &self.lines[i];
            let Some(first) = line.tokens.first() else {
                if line.indentable {
                    change(line.range.clone(), String::new());
                }
                i = end;
                continue;
            };
            if line.indentable {
                let leading = self.columns.get(&(i, 0)).copied().unwrap_or(0);
                change(line.range.start..first.start, " ".repeat(self.indents[i].first + leading));
            }
            if end > i + 1 || line.paragraph && !line.silent && self.style.refill {
                self.fill(i, end, &mut change);
            } else {
                for (t, token) in line.tokens.iter().enumerate() {
                    if let Some(&width) = self.columns.get(&(i, t)).filter(|_| t > 0)
                        && let Kind::Space { .. } = line.tokens[t - 1].kind
                    {
                        change(line.tokens[t - 1].start..token.start, " ".repeat(width));
                    }
                }
            }
            let last = &self.lines[end - 1];
            let trailing = last.tokens.iter().rev().find(|t| !matches!(t.kind, Kind::Space { .. }));
            change(trailing.map_or(last.range.end, |t| t.end)..last.range.end, String::new());
            i = end;
        }
        changes.sort_by_key(|c| c.range.start);
        changes
    }

    /// Fills lines with the words of lines `start` to `end`.
    fn fill(&self, start: usize, end: usize, change: &mut impl FnMut(Range<usize>, String)) {
        let words = self.words(start, end);
        let mut column = self.indents[start].first + words[0].width;
        let mut i = 1;
        while i < words.len() {
            let glued = words[i + 1..].iter().take_while(|w| w.at == Break::Never);
            let count = 1 + glued.clone().count();
            let width = words[i].width + glued.map(|w| w.gap + w.width).sum::<usize>();
            let breaks = match words[i].at {
                Break::Always => true,
                Break::Allowed => column + words[i].gap + width > WIDTH,
                Break::Never => false,
            };
            if breaks {
                change(
                    words[i].before.clone(),
                    format!("{}{}", self.line_ending(&words[i].before), " ".repeat(words[i].indent)),
                );
                column = words[i].indent + width;
            } else {
                column += words[i].gap + width;
            }
            for (k, word) in words[i..i + count].iter().enumerate() {
                if !(breaks && k == 0) && !word.comment {
                    change(word.before.clone(), " ".repeat(word.gap));
                }
            }
            i += count;
        }
    }

    /// The line ending to use for a line end in place of `white_space`: the one in it, or
    /// that of the line it is on.
    fn line_ending(&self, white_space: &Range<usize>) -> &'a str {
        let rest = &self.text[white_space.start..];
        let ending = |text: &'a str| match text.find(['\r', '\n']) {
            Some(at) if text[at..].starts_with("\r\n") => Some("\r\n"),
            Some(at) => Some(&text[at..at + 1]),
            None => None,
        };
        ending(rest).or_else(|| ending(self.text)).unwrap_or("\n")
    }

    /// The words of lines `start` to `end`. The first begins the first line.
    fn words(&self, start: usize, end: usize) -> Vec<Word> {
        let kept_together = self.kept_together(start, end);
        let mut words: Vec<Word> = Vec::new();
        let mut before: Option<(Range<usize>, bool)> = None;
        let mut previous = None;
        for i in start..end {
            for (t, token) in self.lines[i].tokens.iter().enumerate() {
                let is_comment = token.kind == Kind::Comment;
                let width = if is_comment { 0 } else { self.text[token.start..token.end].width() };
                if let Kind::Space { fills } = token.kind {
                    before = Some((token.start..token.end, fills));
                    continue;
                }
                if t == 0 && i > start {
                    let from = self.lines[i - 1].tokens.iter().rev().find(|t| !matches!(t.kind, Kind::Space { .. }));
                    before = Some((from.map_or(self.lines[i - 1].range.end, |t| t.end)..token.start, true));
                }
                match (before.take(), words.last_mut()) {
                    (Some((range, fills)), Some(_)) => {
                        let place = (i, t);
                        let at = if !fills || is_comment || kept_together.iter().any(|(a, b)| *a < place && place <= *b)
                        {
                            Break::Never
                        } else if self.structure.stands_apart(previous, place) {
                            Break::Always
                        } else {
                            Break::Allowed
                        };
                        let indent = if at == Break::Never { 0 } else { self.indent_within(start, place) };
                        words.push(Word { before: range, comment: is_comment, width, gap: 1, at, indent });
                    }
                    (_, Some(word)) => word.width += width,
                    (_, None) => words.push(Word {
                        before: token.start..token.start,
                        comment: false,
                        width,
                        gap: 0,
                        at: Break::Never,
                        indent: 0,
                    }),
                }
                previous = Some((i, t));
            }
        }
        words
    }

    /// What stays on one line in lines `start` to `end`: formulas, names and bracketed
    /// arguments that fit on one, environments written on one, and what begins others.
    fn kept_together(&self, start: usize, end: usize) -> Vec<(Place, Place)> {
        let room = WIDTH.saturating_sub(self.indents[start].rest);
        let frames = &self.structure.frames;
        let mut kept = Vec::new();
        let before = |line: usize| frames.partition_point(|f| f.open.0 < line);
        for (f, frame) in frames.iter().enumerate().take(before(end)).skip(before(start)) {
            let (open, close) = (frame.open, frame.close);
            let is_kept = match frame.kind {
                FrameKind::Environment { .. } | FrameKind::Display => {
                    let head = self.structure.head(f);
                    if open.0 == head.0 {
                        kept.push((open, head));
                    }
                    open.0 == close.0
                }
                FrameKind::Math | FrameKind::Bracket | FrameKind::Name => {
                    close.0 < end && self.width_of(open, close) <= room
                }
                FrameKind::Brace | FrameKind::Conditional => false,
            };
            if is_kept {
                kept.push((open, close));
            }
        }
        kept
    }

    /// The width on one line of the text from token `open` to token `close`.
    fn width_of(&self, open: Place, close: Place) -> usize {
        let mut width = 0;
        for i in open.0..=close.0 {
            let tokens = &self.lines[i].tokens;
            let from = if i == open.0 { open.1 } else { 0 };
            let to = if i == close.0 { close.1 + 1 } else { tokens.len() };
            width += usize::from(i > open.0);
            for token in &tokens[from..to] {
                width += match token.kind {
                    Kind::Space { .. } => 1,
                    _ => self.text[token.start..token.end].width(),
                };
            }
        }
        width
    }

    /// The lines of the paragraphs and environments that lines `from` to `to` touch.
    fn touched(&self, from: usize, to: usize) -> Vec<bool> {
        let count = self.lines.len();
        let mut touched = vec![false; count];
        let last = to.min(count.saturating_sub(1));
        touched.iter_mut().take(last + 1).skip(from).for_each(|t| *t = true);
        for frame in self.structure.frames.iter().filter(|f| f.kind.is_block()) {
            let (open, close) = (frame.open.0, frame.close.0);
            let holds_end = |line: usize| from <= line && line <= last;
            let table_touched = frame.has_cells && open <= last && from <= close;
            if holds_end(open) || holds_end(close) || table_touched {
                touched[open..=close].fill(true);
            }
        }
        let continues = |i: usize| {
            let (before, line) = (&self.lines[i - 1], &self.lines[i]);
            self.joined[i]
                || (before.paragraph || before.is_comment())
                    && (line.paragraph || line.is_comment())
                    && !matches!(line.tokens[0].kind, Kind::Command { run: Run::Between, .. })
                    && self.structure.around_line(i - 1) == self.structure.around_line(i)
        };
        for i in 1..count {
            touched[i] |= touched[i - 1] && continues(i);
        }
        for i in (1..count).rev() {
            touched[i - 1] |= touched[i] && continues(i);
        }
        touched
    }
}

/// The lines that a comment says to leave as they are.
fn switched_off(text: &str, lines: &[Line], structure: &Structure) -> Vec<bool> {
    let mut off = vec![false; lines.len()];
    for (i, line) in lines.iter().enumerate().filter(|(_, l)| l.is_comment()) {
        let comment = &text[line.tokens[0].start..line.range.end];
        if comment.trim_start_matches('%').trim() != OFF {
            continue;
        }
        let Some(first) = (i + 1..lines.len()).find(|&k| lines[k].is_code()) else { continue };
        let last = match structure.block_begun_by_line(first) {
            Some(frame) => structure.frames[frame].close.0,
            None => {
                let ends = |k: &usize| {
                    lines[*k].is_blank()
                        || structure.block_begun_by_line(*k).is_some()
                        || structure.closed_by_line(*k).is_some_and(|f| structure.frames[f].kind.is_block())
                };
                (first + 1..lines.len()).find(ends).unwrap_or(lines.len()) - 1
            }
        };
        off[first..=last].fill(true);
    }
    off
}

#[cfg(test)]
mod tests;
