//! The words of paragraphs and of the rows of displays and tables, and how lines are filled
//! with them.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use unicode_width::UnicodeWidthStr;

use crate::analysis::MathClass;

use super::structure::FrameKind;
use super::{Kind, Layout, Line, Meant, Place, STEP, Token};

/// How well a line can end at some white space. The least is the best.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Level {
    /// It follows a relation or an operator, or wide white space follows it.
    avoided: bool,
    /// How many brackets are around it.
    depth: usize,
    rank: Rank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// Before the commands that end a row and make nothing.
    Trailing,
    /// After wide white space, which keeps the parts of a formula apart.
    Apart,
    BeforeOperator,
    Between,
    /// Before an argument. The other arguments of the command then begin lines as well.
    BeforeArgument,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Break {
    Never,
    Allowed(Level),
    Always,
}

impl Break {
    /// The same, but if a line may end here, before any other is ended elsewhere.
    pub fn or_first(self) -> Break {
        match self {
            Break::Allowed(_) => Break::Allowed(Level { avoided: false, depth: 0, rank: Rank::Trailing }),
            other => other,
        }
    }
}

/// What stands before a word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum White {
    Nothing,
    Space(Range<usize>),
    /// A line end, and the white space around it.
    LineEnd(Range<usize>),
}

/// The indentation of a word that begins a line. Numbers are those of earlier words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    At(usize),
    /// That of the lines after the first of a cell.
    Following,
    /// That of the arguments of the command in this word.
    Argument(usize),
    /// That of the line this word is on.
    With(usize),
    /// As much more than the line this word is on, or less, as it was, but no less than
    /// [`Filler::least`].
    Beside(usize, isize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Text,
    Separator,
    RowEnd,
}

/// Lines that stay as they are, before a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub row_ended: bool,
    /// The separators in them, since the last row ended.
    pub cells: usize,
    pub text: bool,
}

#[derive(Debug)]
pub struct Word {
    pub place: Place,
    pub before: White,
    pub part: Part,
    pub comment: bool,
    pub width: usize,
    /// The width of the white space when the word stays on the line.
    pub gap: usize,
    pub at: Break,
    pub indent: Indent,
    /// The environment that it begins and that takes several lines.
    pub begins: Option<usize>,
    /// The outermost environment written on one line that the white space before it is in.
    inside: Option<usize>,
    /// The word that begins the innermost argument around it that a line may begin with.
    argument: Option<usize>,
    /// The word with the innermost command around whose arguments it is in.
    command: Option<usize>,
    /// It stands in no brackets, arguments or environments of the row.
    pub outermost: bool,
    /// It typesets something, as far as the record shows.
    pub typesets: bool,
    pub begins_with_command: bool,
    /// It begins with a command that works between rows.
    pub between_rows: bool,
    /// How many of the following columns its commands join with this one.
    pub span: usize,
    /// It is not part of the text of a cell.
    pub alone: bool,
    pub skipped: Option<Skipped>,
}

/// Where words are taken from.
#[derive(Clone, Copy)]
pub enum Source {
    /// The paragraph that begins on this line.
    Paragraph(usize),
    /// The rows of this frame.
    Rows(usize),
}

#[derive(Clone, Copy)]
struct Surroundings {
    frame: Option<usize>,
    depth: usize,
    formula: bool,
    /// The white space there stays as it is.
    fixed: bool,
    inside: Option<usize>,
    argument: Option<usize>,
    command: Option<usize>,
}

struct Argument {
    command: usize,
    formula: bool,
    /// A line may begin with it.
    breakable: bool,
}

struct Reader<'l, 'a> {
    layout: &'l Layout<'a>,
    source: Source,
    words: Vec<Word>,
    around: Vec<Surroundings>,
    before: White,
    fills: bool,
    /// The end of the last token, and the last class of an atom with the end of that atom.
    last_end: usize,
    last_atom: Option<(usize, MathClass)>,
    /// The end of the last command that made wide white space.
    last_apart: Option<usize>,
    /// The opening atoms without a closing one so far: their words, and how many
    /// surroundings there were.
    opened: Vec<(usize, usize)>,
    /// How many more pairs of opening and closing atoms are around the white space before
    /// each word than around that of the one before.
    pairs: Vec<isize>,
    arguments: HashMap<usize, Argument>,
    /// The end of the environment being passed over.
    passing: Option<Place>,
    /// The last token of what begins an environment.
    head: Option<Place>,
    /// For each frame begun, the word it begins in.
    begun_in: HashMap<usize, usize>,
    skipped: Option<Skipped>,
}

/// The words from the token at `from` up to the one at `to`, which is not included.
pub fn words(layout: &Layout, from: Place, to: Place, source: Source) -> Vec<Word> {
    let formula = matches!(source, Source::Rows(f) if layout.structure.is_formula(f));
    let base =
        Surroundings { frame: None, depth: 0, formula, fixed: false, inside: None, argument: None, command: None };
    let mut reader = Reader {
        layout,
        source,
        words: Vec::new(),
        around: vec![base],
        before: White::Nothing,
        fills: false,
        last_end: 0,
        last_atom: None,
        last_apart: None,
        opened: Vec::new(),
        pairs: vec![0],
        arguments: HashMap::new(),
        passing: None,
        head: None,
        begun_in: HashMap::new(),
        skipped: None,
    };
    for i in from.0..=to.0.min(layout.lines.len() - 1) {
        let line = &layout.lines[i];
        let first = if i == from.0 { from.1 } else { 0 };
        let last = if i == to.0 { to.1.min(line.tokens.len()) } else { line.tokens.len() };
        if first >= last || !line.is_code() {
            continue;
        }
        if first == 0 && !reader.words.is_empty() || i > from.0 {
            let start = reader.end_of_line_before(i);
            reader.before = White::LineEnd(start..line.tokens[0].start);
            reader.fills = true;
        }
        let stays = (layout.off[i] || !line.indentable) && matches!(source, Source::Rows(_));
        for t in first..last {
            if stays {
                reader.pass_over((i, t));
            } else {
                reader.read((i, t));
            }
        }
    }
    reader.finish()
}

impl Layout<'_> {
    /// The braces of the arguments of the command at `place`, in brackets or braces that
    /// follow it directly, or after white space if TeX was seen to read them as arguments.
    /// Whether a line may begin with one comes with it.
    fn arguments_of(&self, place: Place) -> Vec<(usize, bool)> {
        let token = &self.lines[place.0].tokens[place.1];
        let is_word = self.text[token.start..token.end].ends_with(char::is_alphabetic);
        let mut braces: Vec<usize> = Vec::new();
        let mut at = place;
        let mut seen = false;
        let mut is_first = is_word;
        while let Some((next, after_space)) = self.next(at) {
            let Some(f) = self.structure.opened_at(next) else { break };
            match self.lines[next.0].tokens[next.1].kind {
                Kind::OpenBracket if !after_space => {}
                Kind::OpenBrace { argument, .. } if argument || is_first => {
                    seen |= argument;
                    braces.push(f);
                }
                _ => break,
            }
            is_first = false;
            at = self.structure.frames[f].close;
        }
        braces.into_iter().map(|f| (f, seen)).collect()
    }

    /// Whether frame `f` holds an argument that is part of a formula.
    fn is_formula_argument(&self, f: usize) -> bool {
        if self.structure.frames[f].kind != FrameKind::Brace {
            return false;
        }
        let mut open = self.structure.frames[f].open;
        let command = loop {
            let Some(before) = self.previous(open) else { return false };
            match self.structure.closed_at(before) {
                Some(argument) => open = self.structure.frames[argument].open,
                None => break before,
            }
        };
        let line = &self.lines[command.0];
        let token = &line.tokens[command.1];
        matches!(token.kind, Kind::Command { .. })
            && (line.is(token, Meant::OfFormulas) || self.structure.is_formula(f))
            && self.arguments_of(command).iter().any(|&(argument, _)| argument == f)
    }

    /// Whether what begins frame `f` also ends its line.
    fn begins_with_line_end(&self, f: usize) -> bool {
        let (line, token) = self.structure.frames[f].open;
        let rest = &self.lines[line].tokens[token + 1..];
        rest.iter().all(|t| matches!(t.kind, Kind::Space { .. } | Kind::Comment))
    }

    /// The argument that line `i` begins with, or else the one around its beginning, that is
    /// part of a formula and whose lines are indented as its text.
    pub fn argument_around_line(&self, i: usize) -> Option<usize> {
        let innermost = self.structure.opened_at((i, 0)).or(self.structure.around_line(i));
        let around = std::iter::successors(innermost, |&f| self.structure.parent(f));
        let mut inside = around.take_while(|&f| !self.structure.frames[f].kind.is_block());
        inside.find(|&f| self.is_formula_argument(f)).filter(|&f| !self.begins_with_line_end(f))
    }

    /// The place of the last token before `place` that is not white space.
    fn previous(&self, (mut i, mut t): Place) -> Option<Place> {
        loop {
            while t == 0 {
                i = i.checked_sub(1)?;
                t = self.lines[i].tokens.len();
            }
            t -= 1;
            if !matches!(self.lines[i].tokens[t].kind, Kind::Space { .. }) {
                return Some((i, t));
            }
        }
    }

    /// The place after `place` that is not white space or a comment, and whether there was
    /// something of the kind in between.
    fn next(&self, (mut i, t): Place) -> Option<(Place, bool)> {
        let mut t = t + 1;
        let mut after_space = false;
        loop {
            let line = self.lines.get(i)?;
            match line.tokens.get(t) {
                Some(token) if !matches!(token.kind, Kind::Space { .. } | Kind::Comment) => {
                    return Some(((i, t), after_space));
                }
                Some(_) => t += 1,
                None => {
                    (i, t) = (i + 1, 0);
                    if self.lines.get(i)?.is_blank() {
                        return None;
                    }
                }
            }
            after_space = true;
        }
    }
}

impl Reader<'_, '_> {
    /// Where the text of the last line of code before line `i` ends.
    fn end_of_line_before(&self, i: usize) -> usize {
        let line = &self.layout.lines[i - 1];
        let last = line.tokens.iter().rev().find(|t| !matches!(t.kind, Kind::Space { .. }));
        last.map_or(line.range.end, |t| t.end)
    }

    fn here(&self) -> Surroundings {
        *self.around.last().expect("the outermost surroundings stay")
    }

    fn is_own(&self) -> bool {
        self.around.len() == 1
    }

    /// Follows a token of a line that stays as it is.
    fn pass_over(&mut self, place: Place) {
        let line = &self.layout.lines[place.0];
        let token = &line.tokens[place.1];
        self.leave(place);
        let skipped = self.skipped.get_or_insert(Skipped { row_ended: false, cells: 0, text: false });
        if self.around.len() == 1 && self.passing.is_none() {
            if line.ends_row(token) {
                *skipped = Skipped { row_ended: true, cells: 0, text: false };
            } else if token.kind == Kind::Cell {
                skipped.cells += 1;
            } else if !matches!(token.kind, Kind::Space { .. } | Kind::Comment) {
                skipped.text = true;
            }
        }
        let word = self.words.len();
        self.enter(place, word);
        self.last_end = token.end;
    }

    fn read(&mut self, place: Place) {
        let layout = self.layout;
        let line = &layout.lines[place.0];
        let token = &line.tokens[place.1];
        if let Some(close) = self.passing {
            if place < close {
                self.before = match token.kind {
                    Kind::Space { .. } => White::Space(token.start..token.end),
                    _ => White::Nothing,
                };
                return;
            }
            self.passing = None;
        }
        if let Kind::Space { fills } = token.kind {
            self.before = White::Space(token.start..token.end);
            self.fills = fills;
            return;
        }
        let rows = matches!(self.source, Source::Rows(_));
        let part = match token.kind {
            Kind::Cell if rows && self.is_own() => Part::Separator,
            Kind::Command { .. } | Kind::LineBreak if rows && self.is_own() && line.ends_row(token) => Part::RowEnd,
            _ => Part::Text,
        };
        let opened = layout.structure.opened_at(place);
        let argument = opened.and_then(|f| self.arguments.get(&f)).filter(|a| a.breakable).map(|a| a.command);
        let closes = layout
            .structure
            .closed_at(place)
            .filter(|&f| rows && layout.structure.frames[f].kind.is_block() && layout.structure.frames[f].spread);
        let follows_part = self.words.last().is_some_and(|w| w.part != Part::Text);
        let follows_space = self.before != White::Nothing;
        let begins_word = self.words.is_empty()
            || follows_space
            || part != Part::Text
            || argument.is_some()
            || closes.is_some()
            || !rows && layout.placed.breaks.contains_key(&place)
            || follows_part;
        if begins_word {
            self.begin_word(place, token, part, argument, closes);
        } else {
            let word = self.words.last_mut().expect("a word has begun");
            word.width += width(layout, token);
        }
        let word = self.words.len() - 1;
        if self.is_own() {
            let spans = line.marks_of(token).map(|m| if let Meant::Span(count) = m.meant { count } else { 0 });
            let span = spans.sum::<usize>();
            self.words[word].span += span;
            self.words[word].typesets |= span > 0;
        }
        self.note_atoms(line, token, word);
        self.note_typeset(line, token, word, follows_space);
        self.leave(place);
        self.enter(place, word);
        if let Kind::Command { .. } = token.kind {
            self.expect_arguments(place, word);
        }
        if part == Part::Separator {
            self.opened.clear();
            self.last_atom = None;
        }
        self.last_end = token.end;
        self.before = White::Nothing;
    }

    fn begin_word(&mut self, place: Place, token: &Token, part: Part, argument: Option<usize>, closes: Option<usize>) {
        let layout = self.layout;
        let line = &layout.lines[place.0];
        let here = self.here();
        let comment = token.kind == Kind::Comment;
        let mut before = std::mem::replace(&mut self.before, White::Nothing);
        if self.words.is_empty() && matches!(self.source, Source::Paragraph(_)) {
            before = White::Nothing;
        }
        let ends_in_space = layout.text[..self.last_end].ends_with([' ', '\t']);
        let in_head = self.head.is_some_and(|head| place <= head);
        let stays = comment || here.fixed || in_head || ends_in_space;
        let level = self.level(line, token, here, argument.is_some());
        let first = self.words.is_empty();
        let mut gap = usize::from(before != White::Nothing && argument.is_none());
        let mut indent = Indent::Following;
        let at = match self.source {
            _ if first => Break::Never,
            Source::Paragraph(block) => {
                let laid = layout.is_laid(place);
                let group = layout.structure.closed_at(place).map(|f| layout.structure.frames[f].kind);
                let ends_group = group.is_some_and(|kind| !kind.is_block());
                indent = Indent::At(match layout.placed.breaks.get(&place) {
                    Some(&indent) => indent,
                    None => layout.indent_within(block, place),
                });
                gap = layout.placed.gaps.get(&place).copied().unwrap_or(gap);
                match before {
                    White::LineEnd(_) if place.1 == 0 && layout.kept[place.0] => Break::Always,
                    _ if layout.placed.breaks.contains_key(&place) => Break::Always,
                    _ if laid => Break::Never,
                    White::Nothing if argument.is_none() => Break::Never,
                    _ if stays || ends_group || !(self.fills || before == White::Nothing) => Break::Never,
                    _ if layout.structure.stands_apart(layout.previous(place), place) => Break::Always,
                    _ => Break::Allowed(level),
                }
            }
            Source::Rows(_) => match before {
                White::LineEnd(_) => Break::Always,
                White::Nothing if argument.is_none() => Break::Never,
                _ if stays => Break::Never,
                _ => Break::Allowed(level),
            },
        };
        let mut at = at;
        let rows = matches!(self.source, Source::Rows(_));
        if rows {
            if let White::LineEnd(_) = before {
                indent = self.indent_beside(place).unwrap_or(indent);
            }
            if let Some(f) = closes
                && let Some(&word) = self.begun_in.get(&f)
            {
                indent = Indent::With(word);
                if layout.structure.is_grid(f) && layout.style.refill && before != White::Nothing {
                    at = Break::Always;
                } else if !matches!(before, White::LineEnd(_)) {
                    at = Break::Never;
                }
            }
        }
        if let Some(command) = argument
            && (rows || !layout.placed.breaks.contains_key(&place))
        {
            indent = Indent::Argument(command);
        }
        let is_placed = !rows && layout.is_laid(place);
        self.words.push(Word {
            place,
            before,
            part,
            comment,
            width: if comment { 0 } else { width(layout, token) },
            gap,
            at,
            indent,
            begins: None,
            inside: here.inside,
            argument: here.argument.filter(|_| !is_placed),
            command: here.command.filter(|_| !is_placed),
            outermost: self.is_own(),
            typesets: false,
            begins_with_command: matches!(token.kind, Kind::Command { .. }),
            between_rows: line.is(token, Meant::BetweenRows),
            span: 0,
            alone: false,
            skipped: self.skipped.take(),
        });
        self.pairs.push(0);
    }

    fn level(&self, line: &Line, token: &Token, here: Surroundings, argument: bool) -> Level {
        let class = |of: &super::Mark| match of.meant {
            Meant::Atom(class) => Some(class),
            _ => None,
        };
        let next = line.marks_of(token).filter(|m| m.range.start == token.start).find_map(class);
        let last = self.last_atom.filter(|&(end, _)| end == self.last_end).map(|(_, class)| class);
        let after_operator = matches!(last, Some(MathClass::Relation | MathClass::Operator));
        let is_sign = after_operator || matches!(last, Some(MathClass::Opening | MathClass::Punctuation));
        let before_operator = match next {
            Some(MathClass::Relation) => true,
            Some(MathClass::Operator) => !is_sign,
            _ => false,
        };
        let after_space = self.last_apart == Some(self.last_end);
        let before_space = line.marks_of(token).any(|m| m.range.start == token.start && m.meant == Meant::Apart);
        let rank = match argument {
            true => Rank::BeforeArgument,
            false if here.formula && after_space => Rank::Apart,
            false if here.formula && before_operator => Rank::BeforeOperator,
            false => Rank::Between,
        };
        Level { avoided: here.formula && (after_operator || before_space), depth: here.depth, rank }
    }

    /// The indentation of the line that begins at `place`, if it begins inside braces,
    /// brackets or a conditional whose lines are laid out by hand: they hold cells, or their
    /// beginning ends a line.
    fn indent_beside(&self, place: Place) -> Option<Indent> {
        let layout = self.layout;
        let f = self.here().frame?;
        let frame = &layout.structure.frames[f];
        if frame.kind.is_block() || frame.open.0 == place.0 || frame.kind == FrameKind::Math {
            return None;
        }
        let is_table = !self.arguments.contains_key(&f) && (frame.has_cells || frame.has_row_ends);
        if !(is_table || layout.begins_with_line_end(f)) {
            return None;
        }
        let more = layout.old_indent(place.0) as isize - layout.old_indent(frame.open.0) as isize;
        Some(Indent::Beside(*self.begun_in.get(&f)?, more))
    }

    fn note_atoms(&mut self, line: &Line, token: &Token, word: usize) {
        if !self.here().formula {
            return;
        }
        for mark in line.marks_of(token) {
            if mark.meant == Meant::Apart {
                self.last_apart = Some(mark.range.end);
                let is_own = self.is_own();
                self.words[word].typesets |= is_own;
            }
            let Meant::Atom(class) = mark.meant else { continue };
            self.last_atom = Some((mark.range.end, class));
            match class {
                MathClass::Opening => self.opened.push((word, self.around.len())),
                MathClass::Closing => {
                    if let Some(&(opened, _)) = self.opened.last().filter(|(_, around)| *around == self.around.len()) {
                        self.opened.pop();
                        if opened < word {
                            self.pairs[opened + 1] += 1;
                            self.pairs[word + 1] -= 1;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn note_typeset(&mut self, line: &Line, token: &Token, word: usize, follows_space: bool) {
        let makes_atom = line.marks_of(token).any(|m| matches!(m.meant, Meant::Atom(_) | Meant::OfFormulas));
        let typesets = match token.kind {
            Kind::Command { .. } => makes_atom,
            Kind::OpenBrace { argument: false, .. } | Kind::OpenBracket => follows_space,
            Kind::Comment | Kind::OpenBrace { .. } | Kind::CloseBrace | Kind::CloseBracket => false,
            _ => true,
        };
        self.words[word].typesets |= typesets && self.is_own();
    }

    /// Leaves the frame that ends at `place`.
    fn leave(&mut self, place: Place) {
        let Some(f) = self.layout.structure.closed_at(place) else { return };
        if self.around.len() > 1 && self.here().frame == Some(f) {
            self.around.pop();
            let around = self.around.len();
            self.opened.retain(|&(_, at)| at <= around);
        }
    }

    /// Enters the frame that begins at `place`, in the word numbered `word`.
    fn enter(&mut self, place: Place, word: usize) {
        let structure = &self.layout.structure;
        let Some(f) = structure.opened_at(place) else { return };
        self.begun_in.insert(f, word);
        let mut here = self.here();
        here.frame = Some(f);
        match structure.frames[f].kind {
            FrameKind::Math => {
                here.depth += 1;
                here.formula = true;
            }
            FrameKind::Brace => {
                here.depth += usize::from(here.formula);
                if let Some(argument) = self.arguments.get(&f) {
                    here.depth += usize::from(argument.formula && !here.formula);
                    here.formula |= argument.formula;
                    here.command = Some(argument.command);
                    if argument.breakable {
                        here.argument = Some(word);
                    }
                }
            }
            FrameKind::Name => {
                here.depth += 1;
                here.command = self.arguments.get(&f).map(|argument| argument.command).or(here.command);
            }
            FrameKind::Bracket => here.depth += 1,
            FrameKind::Conditional => {}
            FrameKind::Environment { .. } | FrameKind::Display => {
                let head = structure.head(f);
                self.head = Some(head);
                let rows = matches!(self.source, Source::Rows(_));
                if rows && structure.frames[f].spread {
                    if let Some(word) = self.words.get_mut(word) {
                        word.begins = Some(f);
                        let until = if head.0 == place.0 { head.1 } else { place.1 };
                        let line = &self.layout.lines[place.0];
                        word.width += line.tokens[place.1 + 1..=until]
                            .iter()
                            .map(|t| if matches!(t.kind, Kind::Space { .. }) { 1 } else { width(self.layout, t) })
                            .sum::<usize>();
                    }
                    self.passing = Some(structure.frames[f].close);
                } else if rows && structure.is_grid(f) {
                    here.depth += 1;
                    here.formula = structure.is_formula(f);
                    here.inside = here.inside.or(Some(f));
                } else {
                    here.fixed |= rows || !structure.frames[f].spread;
                }
            }
        }
        self.around.push(here);
    }

    /// Lets the arguments of a command begin lines if one of them has a line end inside.
    fn begin_arguments(&mut self) {
        let ends_line = |word: &Word| match word.indent {
            Indent::With(_) => true,
            Indent::Beside(..) => false,
            _ => word.at == Break::Always,
        };
        let broken = self.words.iter().enumerate().filter(|(_, word)| ends_line(word));
        let mut arguments: Vec<usize> = broken.flat_map(|(k, word)| [Some(k), word.argument]).flatten().collect();
        let mut commands = HashSet::new();
        while let Some(argument) = arguments.pop() {
            let Indent::Argument(command) = self.words[argument].indent else { continue };
            if commands.insert(command) {
                arguments.extend(self.words[argument].argument);
            }
        }
        for k in 0..self.words.len() {
            let is_command = matches!(self.source, Source::Paragraph(_)) && commands.contains(&k);
            let is_argument = matches!(self.words[k].indent, Indent::Argument(command) if commands.contains(&command));
            if (is_command || is_argument) && matches!(self.words[k].at, Break::Allowed(_)) {
                self.words[k].at = Break::Always;
            }
        }
    }

    /// Notes the arguments of the command at `place`.
    fn expect_arguments(&mut self, place: Place, command: usize) {
        let line = &self.layout.lines[place.0];
        let of_formulas = line.is(&line.tokens[place.1], Meant::OfFormulas);
        if of_formulas || self.here().formula {
            let arguments = self.layout.arguments_of(place);
            let by_hand = arguments.iter().any(|&(f, _)| self.layout.begins_with_line_end(f));
            for (f, seen) in arguments {
                self.arguments.insert(f, Argument { command, formula: of_formulas, breakable: seen && !by_hand });
            }
        }
    }

    fn finish(mut self) -> Vec<Word> {
        let mut around = 0;
        for (word, pairs) in self.words.iter_mut().zip(&self.pairs) {
            around += pairs;
            if let Break::Allowed(level) = &mut word.at {
                level.depth += around.unsigned_abs();
            }
        }
        self.begin_arguments();
        self.words
    }
}

fn width(layout: &Layout, token: &Token) -> usize {
    layout.text[token.start..token.end].width()
}

/// Lines being filled with words.
pub struct Filler<'w> {
    words: &'w [Word],
    /// The column that lines are to end before.
    limit: usize,
    /// The indentation of the lines after the first of the cell being filled.
    pub following: usize,
    /// The least indentation of lines that keep their distance from others.
    pub least: usize,
    /// The column behind the last word.
    pub column: usize,
    line: usize,
    /// For each word, the indentation of the line it is on.
    pub lines: Vec<usize>,
    /// For each word, the column behind it.
    pub columns: Vec<usize>,
    /// The words that begin lines, with their indentation.
    pub begun: Vec<Option<usize>>,
    /// The white space before the others.
    pub gaps: Vec<usize>,
}

impl<'w> Filler<'w> {
    /// Goes on at `column` of a line indented by `line`.
    pub fn new(words: &'w [Word], limit: usize, line: usize, column: usize) -> Filler<'w> {
        Filler {
            words,
            limit,
            following: 0,
            least: 0,
            column,
            line,
            lines: vec![0; words.len()],
            columns: vec![0; words.len()],
            begun: vec![None; words.len()],
            gaps: words.iter().map(|w| w.gap).collect(),
        }
    }

    /// Begins a line with word `k`.
    pub fn begin_line(&mut self, k: usize) {
        self.begin_line_at(k, self.indent_of(k));
    }

    pub fn begin_line_at(&mut self, k: usize, indent: usize) {
        self.begun[k] = Some(indent);
        self.line = indent;
        self.column = indent;
        self.put(k);
    }

    /// Adds word `k` to the line after white space of the width `gap`.
    pub fn follow(&mut self, k: usize, gap: usize) {
        if !self.words[k].comment {
            self.column += gap;
            self.gaps[k] = gap;
        }
        self.put(k);
    }

    fn put(&mut self, k: usize) {
        self.column += self.words[k].width;
        self.lines[k] = self.line;
        self.columns[k] = self.column;
    }

    fn indent_of(&self, k: usize) -> usize {
        let word = &self.words[k];
        let own = match word.indent {
            Indent::Argument(command) if self.lines[command] < self.following => return self.following,
            Indent::Argument(command) => return self.lines[command] + STEP,
            Indent::With(word) => return self.lines[word],
            Indent::Beside(word, more) => {
                return self.lines[word].saturating_add_signed(more).max(self.least);
            }
            Indent::At(indent) => indent,
            Indent::Following => self.following,
        };
        let arguments = std::iter::successors(word.argument, |&a| self.words[a].argument);
        let begun = arguments.filter_map(|a| Some((self.words[a].indent, self.begun[a]?))).next();
        let own = begun.map_or(own, |(_, column)| column + 1);
        match word.command {
            Some(command) if begun.is_none_or(|(of, _)| of != Indent::Argument(command)) => {
                own.max(self.lines[command] + STEP)
            }
            _ => own,
        }
    }

    /// The width of words `range` on one line.
    fn width(&self, range: &Range<usize>) -> usize {
        let words = self.words[range.clone()].iter().enumerate();
        words.filter(|(_, w)| !w.comment).map(|(k, w)| w.width + if k > 0 { w.gap } else { 0 }).sum()
    }

    /// Fills lines with words `range`, the first of which has its place already if it is
    /// `placed`. An environment written on one line that has to take several is an error.
    pub fn fill(&mut self, range: Range<usize>, placed: bool) -> Result<(), usize> {
        let mut start = range.start;
        let mut placed = placed;
        for k in range.start + 1..=range.end {
            let follows_block = self.words[k - 1].begins.is_some();
            if k < range.end && self.words[k].at != Break::Always && !follows_block {
                continue;
            }
            self.stretch(start..k, placed)?;
            if k == range.end {
                break;
            }
            if self.words[k].at == Break::Always {
                self.begin_line(k);
            } else {
                self.follow(k, self.words[k].gap);
                self.column = self.limit;
            }
            (start, placed) = (k, true);
        }
        Ok(())
    }

    /// Fills lines with words that no line has to begin with, except the first.
    fn stretch(&mut self, range: Range<usize>, placed: bool) -> Result<(), usize> {
        let first = range.start;
        let width = self.width(&range);
        let (from, may_begin) = match placed {
            true => (self.column - self.words[first].width, false),
            false => (self.column + self.words[first].gap, self.words[first].at != Break::Never),
        };
        let level = |k: usize| match self.words[k].at {
            Break::Allowed(level) => Some(level),
            _ => None,
        };
        let best = (first + 1..range.end).filter_map(level).min();
        let fits = from + width <= self.limit;
        let begins = !fits && may_begin && (best.is_none() || self.indent_of(first) + width <= self.limit);
        let Some(best) = best.filter(|_| !fits && !begins) else {
            if begins {
                self.begin_line(first);
            } else if !placed {
                self.follow(first, self.words[first].gap);
            }
            (first + 1..range.end).for_each(|k| self.follow(k, self.words[k].gap));
            return Ok(());
        };
        let cuts: Vec<usize> = (first + 1..range.end).filter(|&k| level(k) == Some(best)).collect();
        if let Some(block) = cuts.iter().find_map(|&k| self.words[k].inside) {
            return Err(block);
        }
        let before_arguments = best.rank == Rank::BeforeArgument;
        let begins = before_arguments && may_begin && matches!(self.words[first].indent, Indent::At(_));
        if begins {
            self.begin_line(first);
        }
        self.stretch(first..cuts[0], placed || begins)?;
        for (n, &cut) in cuts.iter().enumerate() {
            if before_arguments {
                self.begin_line(cut);
            }
            self.stretch(cut..cuts.get(n + 1).copied().unwrap_or(range.end), before_arguments)?;
        }
        Ok(())
    }
}
