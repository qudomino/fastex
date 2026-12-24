//! What encloses what in a source: environments, displays, formulas, braces, brackets
//! and conditionals, from the tokens that begin and end them.

use std::collections::{HashMap, HashSet};

use super::{Kind, Line, Place, Run, Token};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    Environment { name: u32, display: bool },
    Display,
    Math,
    Brace,
    Name,
    Bracket,
    Conditional,
}

impl FrameKind {
    /// Whether what it holds is indented as a level of its own.
    pub fn is_block(self) -> bool {
        matches!(self, FrameKind::Environment { .. } | FrameKind::Display)
    }

    pub fn is_display(self) -> bool {
        matches!(self, FrameKind::Environment { display: true, .. } | FrameKind::Display)
    }
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub kind: FrameKind,
    pub open: Place,
    pub close: Place,
    /// It holds column separators of its own.
    pub has_cells: bool,
    /// The first command in it that begins an item.
    pub first_item: Option<Place>,
    /// The command that ends its rows, when it has columns.
    pub row_end: Option<u32>,
}

impl Frame {
    fn spans_lines(&self) -> bool {
        self.open.0 < self.close.0
    }
}

pub struct Structure {
    /// The frames that are both begun and ended, in the order they begin.
    pub frames: Vec<Frame>,
    opened_at: HashMap<Place, usize>,
    closed_at: HashMap<Place, usize>,
    /// The innermost frame at the beginning of each line.
    at_line: Vec<Option<usize>>,
    /// The innermost frame around each frame.
    parents: Vec<Option<usize>>,
    items: HashSet<Place>,
    /// The lines that begin a row, following one that a row ended.
    row_begins: HashSet<usize>,
}

enum Role {
    Open(FrameKind),
    Close(FrameKind),
    Shift(FrameKind),
}

fn role(token: &Token) -> Option<Role> {
    Some(match token.kind {
        Kind::OpenBrace { names } => Role::Open(if names { FrameKind::Name } else { FrameKind::Brace }),
        Kind::CloseBrace => Role::Close(FrameKind::Brace),
        Kind::OpenBracket => Role::Open(FrameKind::Bracket),
        Kind::CloseBracket => Role::Close(FrameKind::Bracket),
        Kind::OpenMath => Role::Open(FrameKind::Math),
        Kind::CloseMath => Role::Close(FrameKind::Math),
        Kind::MathShift => Role::Shift(FrameKind::Math),
        Kind::OpenDisplay => Role::Open(FrameKind::Display),
        Kind::CloseDisplay => Role::Close(FrameKind::Display),
        Kind::DisplayShift => Role::Shift(FrameKind::Display),
        Kind::OpenConditional => Role::Open(FrameKind::Conditional),
        Kind::CloseConditional => Role::Close(FrameKind::Conditional),
        Kind::Begin { name, display } => Role::Open(FrameKind::Environment { name, display }),
        Kind::End { name } => Role::Close(FrameKind::Environment { name, display: false }),
        _ => return None,
    })
}

/// Whether an end of kind `end` ends what a beginning of kind `begun` began.
fn matches(begun: FrameKind, end: FrameKind) -> bool {
    match (begun, end) {
        (FrameKind::Environment { name: a, .. }, FrameKind::Environment { name: b, .. }) => a == b,
        (FrameKind::Name, FrameKind::Brace) => true,
        _ => begun == end,
    }
}

/// The beginnings and ends that belong together. An end belongs to the last beginning
/// of its kind, and only a brace ends what is begun outside the braces around it.
fn pairs(lines: &[Line]) -> Vec<(FrameKind, Place, Place)> {
    let mut open: Vec<(FrameKind, Place)> = Vec::new();
    let mut pairs = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        for (t, token) in line.tokens.iter().enumerate() {
            let begun_by = |kind: FrameKind, open: &[(FrameKind, Place)]| {
                let braces = open.iter().rposition(|(k, _)| matches!(k, FrameKind::Brace | FrameKind::Name));
                open.iter()
                    .rposition(|&(k, _)| matches(k, kind))
                    .filter(|&at| kind == FrameKind::Brace || braces.is_none_or(|b| b < at))
            };
            let (kind, begun) = match role(token) {
                None => continue,
                Some(Role::Open(kind)) => (kind, None),
                Some(Role::Close(kind)) => match begun_by(kind, &open) {
                    Some(at) => (kind, Some(at)),
                    None => continue,
                },
                Some(Role::Shift(kind)) => (kind, begun_by(kind, &open)),
            };
            match begun {
                Some(at) => {
                    let (kind, from) = open[at];
                    pairs.push((kind, from, (i, t)));
                    open.truncate(at);
                }
                None => open.push((kind, (i, t))),
            }
        }
    }
    pairs.sort_by_key(|&(_, open, _)| open);
    pairs
}

/// A command at the top level of an environment.
struct Called {
    place: Place,
    name: u32,
    run: Run,
}

impl Structure {
    pub fn new(lines: &[Line]) -> Structure {
        let frames: Vec<Frame> = pairs(lines)
            .into_iter()
            .map(|(kind, open, close)| Frame { kind, open, close, has_cells: false, first_item: None, row_end: None })
            .collect();
        let opened_at: HashMap<Place, usize> = frames.iter().enumerate().map(|(f, frame)| (frame.open, f)).collect();
        let closed_at: HashMap<Place, usize> = frames.iter().enumerate().map(|(f, frame)| (frame.close, f)).collect();
        let mut structure = Structure {
            parents: vec![None; frames.len()],
            frames,
            opened_at,
            closed_at,
            at_line: Vec::with_capacity(lines.len()),
            items: HashSet::new(),
            row_begins: HashSet::new(),
        };
        let mut stack: Vec<usize> = Vec::new();
        let mut called: Vec<Vec<Called>> = (0..structure.frames.len()).map(|_| Vec::new()).collect();
        let mut first_text: Vec<Option<Place>> = vec![None; structure.frames.len()];
        for (i, line) in lines.iter().enumerate() {
            structure.at_line.push(stack.last().copied());
            for (t, token) in line.tokens.iter().enumerate() {
                let place = (i, t);
                if let Some(&f) = structure.opened_at.get(&place) {
                    structure.parents[f] = stack.last().copied();
                    stack.push(f);
                } else if structure.closed_at.contains_key(&place) {
                    stack.pop();
                } else if let Some(&f) = stack.last() {
                    match token.kind {
                        Kind::Cell => structure.frames[f].has_cells = true,
                        Kind::Command { name, run } => called[f].push(Called { place, name, run }),
                        Kind::LineBreak { name } => called[f].push(Called { place, name, run: Run::Within }),
                        Kind::Text => first_text[f] = first_text[f].or(Some(place)),
                        _ => {}
                    }
                }
            }
        }
        structure.find_items(lines, &called, &first_text);
        structure.find_rows(lines, &called);
        structure
    }

    /// Finds the commands that begin the items of lists: those that come before all text
    /// of an environment, come there again, always end the paragraph before them, and
    /// have text before and after them.
    fn find_items(&mut self, lines: &[Line], called: &[Vec<Called>], first_text: &[Option<Place>]) {
        let is_list = |f: usize| {
            let frame = &self.frames[f];
            matches!(frame.kind, FrameKind::Environment { display: false, .. }) && !frame.has_cells
        };
        let mut names: HashSet<u32> = HashSet::new();
        for (f, calls) in called.iter().enumerate().filter(|&(f, _)| is_list(f)) {
            let (open, close) = (self.frames[f].open.0, self.frames[f].close.0);
            if !lines[open..=close].iter().any(|l| l.paragraph) {
                continue;
            }
            let mut by_name: HashMap<u32, Vec<&Called>> = HashMap::new();
            for call in calls {
                by_name.entry(call.name).or_default().push(call);
            }
            let begins_items = |calls: &Vec<&Called>| {
                let with_text = calls.iter().filter(|c| self.precedes_text(lines, c.place)).count();
                let ending = calls[1..].iter().filter(|c| !self.follows_command(lines, c.place)).count();
                calls.len() >= 2
                    && calls.iter().all(|c| c.run != Run::Within)
                    && calls.iter().any(|c| c.run == Run::Between)
                    && first_text[f].is_none_or(|text| calls[0].place < text)
                    && 2 * with_text >= calls.len()
                    && 2 * ending >= calls.len() - 1
            };
            names.extend(by_name.into_iter().filter(|(_, calls)| begins_items(calls)).map(|(name, _)| name));
        }
        let mut found = Vec::new();
        for (f, calls) in called.iter().enumerate().filter(|&(f, _)| is_list(f)) {
            let items = calls.iter().filter(|c| names.contains(&c.name) && c.run != Run::Within);
            found.extend(items.map(|c| (f, c.place)));
        }
        for (f, place) in found {
            self.items.insert(place);
            self.frames[f].first_item.get_or_insert(place);
        }
    }

    /// Whether text other than arguments of commands follows the command at `place` in the
    /// same paragraph. Line ends make no difference, since formatting moves them.
    fn precedes_text(&self, lines: &[Line], (mut i, command): Place) -> bool {
        let mut t = command + 1;
        loop {
            let Some(token) = lines[i].tokens.get(t) else {
                (i, t) = (i + 1, 0);
                match lines.get(i) {
                    Some(line) if !line.is_blank() => continue,
                    _ => return false,
                }
            };
            match token.kind {
                Kind::Command { run: Run::Between, .. } => return false,
                Kind::Command { .. } | Kind::LineBreak { .. } | Kind::Space { .. } | Kind::Comment => t += 1,
                Kind::OpenBrace { .. } | Kind::OpenBracket => match self.opened_at.get(&(i, t)) {
                    Some(&f) => (i, t) = (self.frames[f].close.0, self.frames[f].close.1 + 1),
                    None => return true,
                },
                Kind::Text | Kind::MathShift | Kind::OpenMath => return true,
                _ => return false,
            }
        }
    }

    /// Whether the token at `place` comes straight after the beginning of an environment, or
    /// after a command that left TeX between paragraphs and its arguments.
    fn follows_command(&self, lines: &[Line], (mut i, mut t): Place) -> bool {
        loop {
            while t == 0 {
                let Some(before) = i.checked_sub(1) else { return true };
                (i, t) = (before, lines[before].tokens.len());
            }
            t -= 1;
            let tokens = &lines[i].tokens;
            match tokens[t].kind {
                Kind::Space { .. } | Kind::Comment => {}
                Kind::Command { run: Run::Between, .. } | Kind::Begin { .. } => return true,
                Kind::CloseBrace | Kind::CloseBracket => {
                    let Some(&f) = self.closed_at.get(&(i, t)) else { return false };
                    (i, t) = self.frames[f].open;
                    if t == 0 || matches!(lines[i].tokens[t - 1].kind, Kind::Space { .. }) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }

    /// Finds the command that ends the rows of each environment with columns: the one that
    /// comes at the end of the line of every row but the last, and mostly at the ends of
    /// lines wherever there are columns.
    fn find_rows(&mut self, lines: &[Line], called: &[Vec<Called>]) {
        let mut uses: HashMap<u32, (usize, usize)> = HashMap::new();
        for call in called.iter().zip(&self.frames).filter(|(_, frame)| frame.has_cells).flat_map(|(calls, _)| calls) {
            let (all, last) = uses.entry(call.name).or_default();
            *all += 1;
            *last += usize::from(self.ends_text(lines, call.place));
        }
        for (f, called) in called.iter().enumerate() {
            if !self.frames[f].has_cells {
                continue;
            }
            let rows = self.rows(lines, f);
            let behind = |&(i, last): &Place| -> Vec<u32> {
                let ends = |c: &&Called| {
                    let (all, last_ones) = uses[&c.name];
                    c.place.0 == i && c.place.1 > last && 2 * last_ones > all && self.ends_text(lines, c.place)
                };
                called.iter().filter(ends).map(|c| c.name).collect()
            };
            let Some((_, others)) = rows.split_last() else { continue };
            let Some((first, more)) = others.split_first() else { continue };
            let ends = |name: &u32| more.iter().all(|row| behind(row).contains(name));
            let row_end = behind(first).into_iter().find(ends);
            self.frames[f].row_end = row_end;
            let Some(row_end) = row_end else { continue };
            let ending: HashSet<usize> = called.iter().filter(|c| c.name == row_end).map(|c| c.place.0).collect();
            let mut ended = false;
            let inside = self.frames[f].open.0 + 1..=self.frames[f].close.0;
            for (i, line) in inside.clone().zip(&lines[inside]) {
                if !line.is_code() {
                    continue;
                }
                if ended && self.at_line[i] == Some(f) {
                    self.row_begins.insert(i);
                }
                ended = ending.contains(&i);
            }
        }
    }

    /// Whether no text follows the command at `place` on its line outside its arguments.
    fn ends_text(&self, lines: &[Line], (i, command): Place) -> bool {
        let mut depth = 0;
        lines[i].tokens[command + 1..].iter().all(|token| {
            match token.kind {
                Kind::OpenBrace { .. } | Kind::OpenBracket => depth += 1,
                Kind::CloseBrace | Kind::CloseBracket => depth -= 1,
                Kind::Text | Kind::Cell | Kind::MathShift | Kind::OpenMath => return depth > 0,
                _ => {}
            }
            true
        })
    }

    /// Whether the command that ends the rows of frame `f` is on line `i`.
    pub fn ends_row(&self, lines: &[Line], f: usize, i: usize) -> bool {
        let row_end = self.frames[f].row_end;
        lines[i].tokens.iter().any(|t| match t.kind {
            Kind::Command { name, .. } | Kind::LineBreak { name } => Some(name) == row_end,
            _ => false,
        })
    }

    /// The lines with column separators of frame `f`, each with its last separator.
    pub fn rows(&self, lines: &[Line], f: usize) -> Vec<Place> {
        let frame = &self.frames[f];
        (frame.open.0..=frame.close.0).filter_map(|i| Some((i, *self.cells(lines, f, i).last()?))).collect()
    }

    /// The separators on line `i` that are frame `f`'s own.
    pub fn cells(&self, lines: &[Line], f: usize, i: usize) -> Vec<usize> {
        let mut inner = self.at_line[i];
        let mut cells = Vec::new();
        for (t, token) in lines[i].tokens.iter().enumerate() {
            if let Some(&opened) = self.opened_at.get(&(i, t)) {
                inner = Some(opened);
            } else if let Some(&closed) = self.closed_at.get(&(i, t)) {
                inner = self.parents[closed];
            } else if token.kind == Kind::Cell && inner == Some(f) {
                cells.push(t);
            }
        }
        cells
    }

    pub fn is_item(&self, place: Place) -> bool {
        self.items.contains(&place)
    }

    pub fn begins_row(&self, line: usize) -> bool {
        self.row_begins.contains(&line)
    }

    /// The innermost frame around the beginning of line `i`.
    pub fn around_line(&self, i: usize) -> Option<usize> {
        self.at_line[i]
    }

    /// The frame begun on an earlier line whose end line `i` is indented as: the environment
    /// or display that it begins by ending, or else the outermost of the frames.
    pub fn closed_by_line(&self, i: usize) -> Option<usize> {
        let closed = |t: usize| self.closed_at.get(&(i, t)).copied().filter(|&f| self.frames[f].open.0 < i);
        closed(0).filter(|&f| self.frames[f].kind.is_block()).or_else(|| (0..).map_while(closed).last())
    }

    /// Whether `token`, at `place`, begins or ends an environment or display of which the
    /// other end is missing.
    pub fn is_unmatched(&self, place: Place, token: &Token) -> bool {
        let of_block = matches!(role(token), Some(Role::Open(kind) | Role::Close(kind)) if kind.is_block());
        of_block && !self.opened_at.contains_key(&place) && !self.closed_at.contains_key(&place)
    }

    /// Whether line `i` begins by ending braces, brackets or a conditional begun on an
    /// earlier line.
    pub fn ends_group_on(&self, i: usize) -> bool {
        let is_group = |f: usize| {
            matches!(
                self.frames[f].kind,
                FrameKind::Brace | FrameKind::Name | FrameKind::Bracket | FrameKind::Conditional
            )
        };
        self.closed_by_line(i).is_some_and(is_group)
    }

    /// The environment or display that line `i` begins with.
    pub fn block_begun_by_line(&self, i: usize) -> Option<usize> {
        self.opened_at.get(&(i, 0)).copied().filter(|&f| self.frames[f].kind.is_block())
    }

    /// The innermost environment or display around the token at `place`, which does not
    /// itself begin or end it.
    pub fn block_around(&self, place: Place) -> Option<usize> {
        let mut inner = self.at_line[place.0];
        for t in 0..=place.1 {
            if let Some(&closed) = self.closed_at.get(&(place.0, t)) {
                inner = self.parents[closed];
            } else if let Some(&opened) = self.opened_at.get(&(place.0, t)).filter(|_| t < place.1) {
                inner = Some(opened);
            }
        }
        while let Some(f) = inner.filter(|&f| !self.frames[f].kind.is_block()) {
            inner = self.parents[f];
        }
        inner
    }

    /// The environment or display that the token at `place` ends.
    pub fn block_ended_at(&self, place: Place) -> Option<usize> {
        self.closed_at.get(&place).copied().filter(|&f| self.frames[f].kind.is_block())
    }

    /// The last token of what begins frame `f`: the end of the arguments that follow it
    /// directly, or that token itself.
    pub fn head(&self, f: usize) -> Place {
        let argument = |&(i, t): &Place| {
            let frame = &self.frames[*self.opened_at.get(&(i, t + 1))?];
            matches!(frame.kind, FrameKind::Brace | FrameKind::Name | FrameKind::Bracket).then_some(frame.close)
        };
        std::iter::successors(Some(self.frames[f].open), argument).last().unwrap_or(self.frames[f].open)
    }

    /// Whether line `i` begins an environment or display that goes on after it, so that
    /// its line end is the first white space inside.
    pub fn begins_block_on(&self, i: usize) -> bool {
        let mut inner = self.at_line.get(i + 1).copied().flatten();
        while let Some(f) = inner.filter(|&f| !self.frames[f].kind.is_block()) {
            inner = self.parents[f];
        }
        inner.is_some_and(|f| self.head(f).0 == i)
    }

    /// Whether the token at `place` is to begin a line of its own after the one at
    /// `previous`: displays, and environments and items that take several lines, stand on
    /// their own lines.
    pub fn stands_apart(&self, previous: Option<Place>, place: Place) -> bool {
        let block = |at: &HashMap<Place, usize>, place| at.get(&place).map(|&f| &self.frames[f]);
        let apart = |f: &Frame| f.kind.is_block() && (f.kind.is_display() || f.spans_lines());
        let begins = block(&self.opened_at, place).is_some_and(apart);
        let ends = block(&self.closed_at, place).is_some_and(|f| f.kind.is_block() && f.spans_lines());
        let follows = previous.and_then(|p| block(&self.closed_at, p)).is_some_and(apart);
        begins || ends || follows || self.is_item(place)
    }
}
