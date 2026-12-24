//! What formatted source looks like. The text comes as lines of tokens, cut where the
//! run showed that TeX read ordinary white space; only that white space is changed, and
//! never so that TeX would read other tokens: a space may become a line end or several
//! spaces and a line end a space. None is made or removed except before an argument, where
//! TeX was seen to pass over white space.

mod columns;
mod rows;
mod structure;
mod words;

use std::collections::HashMap;
use std::ops::Range;

use unicode_width::UnicodeWidthStr;

use crate::analysis::MathClass;

use rows::Placed;
use structure::{FrameKind, Structure};
use words::{Filler, Source, White, Word};

/// The indentation of a level, and the width of a tab at the start of a line.
const STEP: usize = 2;

/// The comment that leaves the paragraph or environment after it as it is.
const OFF: &str = "fastex: format off";

/// The comments around lines that stay as they are. latexindent has the same ones.
const NOINDENT: [&str; 2] = [r"\begin{noindent}", r"\end{noindent}"];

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
        run: Run,
    },
    /// A command that made the paragraph's line end.
    LineBreak,
    Comment,
    /// A brace. What `names` something, such as a label or a file, is kept on a line. TeX
    /// may pass over white space before one that was seen to begin an `argument`.
    OpenBrace {
        names: bool,
        argument: bool,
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
    /// `\begin{name}` and `\end{name}`, as one token. `math` says whether it was seen to
    /// run in a formula, if it was seen to run.
    Begin {
        name: u32,
        display: bool,
        math: Option<bool>,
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

/// What the run showed of a character or a command beyond its kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meant {
    /// It makes an atom of this class in a formula. For characters, ordinary atoms are left
    /// out. The range includes superscripts and subscripts.
    Atom(MathClass),
    /// The command joins so many of the following cells with the one it is in.
    Span(usize),
    /// The command ended a row of an alignment, if that was `seen`, or it does so elsewhere
    /// and nothing was seen of it here.
    RowEnd { seen: bool },
    /// The command adds material between rows.
    BetweenRows,
    /// The command only makes wide white space in a formula, which keeps what is around it
    /// apart.
    Apart,
    /// The arguments of the command are formulas.
    OfFormulas,
    /// The command begins an item: what it makes comes first in the next paragraph.
    Item,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub range: Range<usize>,
    pub meant: Meant,
}

/// A line of the source. White space that must stay is part of a text token.
#[derive(Clone, Debug, Default)]
pub struct Line {
    /// Its bytes, without the line ending.
    pub range: Range<usize>,
    pub tokens: Vec<Token>,
    /// In the order in which they begin.
    pub marks: Vec<Mark>,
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

    /// What is known of the characters and commands in `token`.
    fn marks_of(&self, token: &Token) -> impl Iterator<Item = &Mark> {
        let end = token.end;
        let first = self.marks.partition_point(|m| m.range.start < token.start);
        self.marks[first..].iter().take_while(move |m| m.range.start < end)
    }

    fn ends_row(&self, token: &Token) -> bool {
        self.marks_of(token).any(|m| matches!(m.meant, Meant::RowEnd { .. }))
    }

    fn is(&self, token: &Token, meant: Meant) -> bool {
        self.marks_of(token).any(|m| m.meant == meant)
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
    /// The column that lines are to end before.
    pub width: usize,
}

impl Default for Style {
    fn default() -> Style {
        Style { refill: true, width: 80 }
    }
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
    /// Those of them that keep their line ends, inside arguments in formulas.
    kept: Vec<bool>,
    /// The indentation of each line and, for the lines of a paragraph that begins there,
    /// of those after it.
    indents: Vec<Indent>,
    /// Where displays and tables have their tokens.
    placed: Placed,
}

#[derive(Clone, Copy, Debug, Default)]
struct Indent {
    first: usize,
    rest: usize,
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
            kept: vec![false; lines.len()],
            indents: vec![Indent::default(); lines.len()],
            placed: Placed::default(),
        };
        for i in 1..lines.len() {
            let joins = style.refill && layout.joins(i);
            layout.kept[i] = style.refill && !joins && layout.keeps(i);
            layout.joined[i] = joins || layout.kept[i];
        }
        layout.indent();
        layout
    }

    /// Whether line `i` continues the paragraph of the line before it.
    fn joins(&self, i: usize) -> bool {
        let (before, line) = (&self.lines[i - 1], &self.lines[i]);
        let last_place = (i - 1, before.tokens.len().wrapping_sub(1));
        let is_argument =
            matches!(line.tokens.first(), Some(t) if matches!(t.kind, Kind::OpenBrace { argument: true, .. }));
        before.fills
            && before.is_code()
            && line.is_code()
            && line.indentable
            && !self.off[i - 1]
            && !self.off[i]
            && !before.ends_in_comment()
            && (is_argument || !before.silent && !line.silent)
            && !matches!(before.tokens[last_place.1].kind, Kind::LineBreak)
            && !matches!(line.tokens[0].kind, Kind::Command { run: Run::Between, .. })
            && !self.may_end_paragraph(i)
            && !matches!(before.tokens[last_place.1].kind, Kind::OpenBrace { .. } | Kind::OpenBracket)
            && !self.structure.ends_group_on(i)
            && !self.structure.is_unmatched((i - 1, 0), &before.tokens[0])
            && !self.structure.is_unmatched((i, 0), &line.tokens[0])
            && !self.structure.begins_block_on(i - 1)
    }

    /// Whether line `i` goes on inside an argument in a formula that the paragraph of the
    /// line before it holds, or begins one.
    fn keeps(&self, i: usize) -> bool {
        let (before, line) = (&self.lines[i - 1], &self.lines[i]);
        before.is_code()
            && line.is_code()
            && line.indentable
            && !self.off[i - 1]
            && !self.off[i]
            && !before.ends_in_comment()
            && !self.structure.ends_group_on(i)
            && !self.structure.begins_block_on(i - 1)
            && self.argument_around_line(i).is_some_and(|f| {
                let in_rows = self.structure.block_around_frame(f).is_some_and(|block| self.structure.is_grid(block));
                !in_rows && self.block_of(i - 1) <= self.structure.frames[f].open.0
            })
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
        if let Some(&outer) = self.placed.outer.get(&frame) {
            return outer;
        }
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
            if let Some(&first) = self.placed.lines.get(&i) {
                let ended = self.lines[i].tokens.iter().enumerate().rev();
                let grid = ended.filter_map(|(t, _)| self.structure.block_ended_at((i, t)));
                let rest = grid.filter_map(|f| self.placed.outer.get(&f)).next().copied();
                self.indents[i] = Indent { first, rest: rest.unwrap_or(first) };
                self.lay_out_rows_begun_on(i);
                continue;
            }
            let line = &self.lines[i];
            if !line.is_code() {
                continue;
            }
            if self.joined[i] {
                self.indents[i] = Indent { first: self.indents[i - 1].rest, rest: self.indents[i - 1].rest };
                self.lay_out_rows_begun_on(i);
                continue;
            }
            let old = self.old_indent(i);
            if self.off[i] || !line.indentable {
                self.indents[i] = Indent { first: old, rest: old };
                self.lay_out_rows_begun_on(i);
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
            self.lay_out_rows_begun_on(i);
        }
        self.indent_comments();
    }

    /// Lays out the displays and tables that begin on line `i`, the outermost of which take
    /// care of those inside them. One that is written on one line stays so if it fits.
    fn lay_out_rows_begun_on(&mut self, i: usize) {
        let first = self.structure.frames.partition_point(|f| f.open.0 < i);
        for f in first..self.structure.frames.len() {
            let open = self.structure.frames[f].open;
            if open.0 != i {
                break;
            }
            let is_settled = |around: usize| {
                let frame = &self.structure.frames[around];
                self.structure.is_grid(around) || frame.open.0 == i && !frame.spread
            };
            if !self.structure.is_grid(f)
                || self.placed.outer.contains_key(&f)
                || self.structure.block_around_frame(f).is_some_and(is_settled)
            {
                continue;
            }
            let block = self.block_of(i);
            let fills = self.is_filled(block, self.end_of_block(block));
            let outer = match fills {
                true => self.indent_within(block, open).max(self.indent_around(open)),
                false => self.indents[i].first,
            };
            let from = if fills { open } else { (i, 0) };
            if !self.structure.frames[f].spread {
                let fits = outer + self.width_of(from, self.structure.frames[f].close) <= self.style.width;
                if fits || !self.style.refill || self.off[i] {
                    continue;
                }
                self.structure.frames[f].spread = true;
            }
            let column = outer + self.width_of(from, self.structure.head(f));
            self.lay_out_rows(f, outer, column);
        }
    }

    /// Whether the token at `place` is in a display or a table that has been laid out.
    fn is_laid(&self, place: Place) -> bool {
        let is_own = |f: usize| self.placed.outer.contains_key(&f) && self.structure.is_grid(f);
        self.structure.block_ended_at(place).or_else(|| self.structure.block_around(place)).is_some_and(is_own)
    }

    /// The indentation of a line inside the braces, brackets or conditional `frame`: as
    /// far from the line that opens it as it was, but no less than what opens it.
    fn beside(&self, frame: usize, old: usize) -> usize {
        let open = self.structure.frames[frame].open;
        let line = open.0;
        (self.indent_around(open) + old).saturating_sub(self.old_indent(line)).max(self.outer(frame))
    }

    /// The indentation of the line that `place` gets to stand on.
    fn indent_around(&self, place: Place) -> usize {
        let block = self.block_of(place.0);
        let end = self.end_of_block(block);
        if self.off[block] || !self.is_filled(block, end) {
            return if block == place.0 { self.indents[block].first } else { self.indent_within(block, (place.0, 0)) };
        }
        let words = self.paragraph(block, end);
        let word = words.partition_point(|w| w.place <= place).saturating_sub(1);
        self.filled(&words, block).lines[word]
    }

    /// Whether the indentation of line `i` follows from its place, rather than from the
    /// lines before it, which it may continue.
    fn is_exact(&self, i: usize) -> bool {
        let line = &self.lines[i];
        let in_display = self.structure.around_line(i).is_some_and(|f| self.structure.frames[f].kind.is_display());
        line.paragraph
            || self.structure.is_item((i, 0))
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
            let rows = self
                .structure
                .around_line(i)
                .filter(|f| self.placed.outer.contains_key(f) && self.structure.is_grid(*f));
            let first = if self.off[i] || !self.lines[i].indentable {
                old
            } else if let Some(f) = rows {
                self.contents(f)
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
            let end = self.end_of_block(i);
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
                change(line.range.start..first.start, " ".repeat(self.indents[i].first));
            }
            if self.is_filled(i, end) {
                self.fill(i, end, &mut change);
            } else {
                for (t, token) in line.tokens.iter().enumerate().skip(1) {
                    let before = match line.tokens[t - 1] {
                        Token { kind: Kind::Space { .. }, start, .. } => start..token.start,
                        _ => token.start..token.start,
                    };
                    if let Some(&indent) = self.placed.breaks.get(&(i, t)) {
                        change(before.clone(), self.line_break(&before, indent));
                    } else if let Some(&width) = self.placed.gaps.get(&(i, t)) {
                        change(before, " ".repeat(width));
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

    /// The line after the last one of the paragraph that begins on line `i`.
    fn end_of_block(&self, i: usize) -> usize {
        (i + 1..self.lines.len()).find(|&k| !self.joined[k]).unwrap_or(self.lines.len())
    }

    /// Whether lines `start` to `end` are filled with the words they hold.
    fn is_filled(&self, start: usize, end: usize) -> bool {
        let line = &self.lines[start];
        end > start + 1 || line.is_code() && line.paragraph && !line.silent && self.style.refill
    }

    fn paragraph(&self, start: usize, end: usize) -> Vec<Word> {
        words::words(self, (start, 0), (end - 1, usize::MAX), Source::Paragraph(start))
    }

    /// Lines filled with `words`, which are those of the paragraph that begins on line `start`.
    fn filled<'w>(&self, words: &'w [Word], start: usize) -> Filler<'w> {
        let mut filler = Filler::new(words, self.style.width, self.indents[start].first, self.indents[start].first);
        filler.follow(0, 0);
        filler.fill(0..words.len(), true).expect("environments written on one line are kept whole here");
        filler
    }

    /// Fills lines with the words of lines `start` to `end`.
    fn fill(&self, start: usize, end: usize, change: &mut impl FnMut(Range<usize>, String)) {
        let words = self.paragraph(start, end);
        let filler = self.filled(&words, start);
        for (k, word) in words.iter().enumerate().skip(1) {
            let before = match &word.before {
                White::Space(range) | White::LineEnd(range) => range.clone(),
                White::Nothing => {
                    self.lines[word.place.0].tokens[word.place.1].start
                        ..self.lines[word.place.0].tokens[word.place.1].start
                }
            };
            match filler.begun[k] {
                Some(indent) => change(before.clone(), self.line_break(&before, indent)),
                None if word.comment => {}
                None => change(before, " ".repeat(filler.gaps[k])),
            }
        }
    }

    /// What `white_space` becomes when a line with this indentation begins behind it.
    fn line_break(&self, white_space: &Range<usize>, indent: usize) -> String {
        format!("{}{}", self.line_ending(white_space), " ".repeat(indent))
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
        let blocks = self.structure.frames.iter().enumerate().filter(|(_, f)| f.kind.is_block());
        for (f, frame) in blocks {
            let (open, close) = (frame.open.0, frame.close.0);
            let holds_end = |line: usize| from <= line && line <= last;
            let table_touched = self.structure.is_grid(f) && open <= last && from <= close;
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

/// What the comment that line `i` consists of says.
fn comment<'t>(text: &'t str, line: &Line) -> Option<&'t str> {
    let comment = || &text[line.tokens[0].start..line.range.end];
    line.is_comment().then(|| comment().trim_start_matches(['%', ' ', '\t']).trim_end())
}

/// The stretches of lines between a pair of comments that leaves them as they are, both
/// included. One without an end goes up to the last line, and is told apart.
fn unindented(text: &str, lines: &[Line]) -> (Vec<Range<usize>>, Option<usize>) {
    let [begins, ends] = NOINDENT;
    let mut stretches = Vec::new();
    let mut at = 0;
    let find = |from: usize, wanted: &str| (from..lines.len()).find(|&i| comment(text, &lines[i]) == Some(wanted));
    while let Some(begin) = find(at, begins) {
        let end = find(begin + 1, ends);
        at = end.map_or(lines.len(), |end| end + 1);
        stretches.push(begin..at);
        if end.is_none() {
            return (stretches, Some(begin));
        }
    }
    (stretches, None)
}

/// The line with a comment that begins a stretch to be left as it is, if the end is missing.
pub fn unended(text: &str, lines: &[Line]) -> Option<usize> {
    unindented(text, lines).1
}

/// The lines that comments say to leave as they are.
fn switched_off(text: &str, lines: &[Line], structure: &Structure) -> Vec<bool> {
    let mut off = vec![false; lines.len()];
    for stretch in unindented(text, lines).0 {
        off[stretch].fill(true);
    }
    for (i, line) in lines.iter().enumerate() {
        if comment(text, line) != Some(OFF) || off[i] {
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
