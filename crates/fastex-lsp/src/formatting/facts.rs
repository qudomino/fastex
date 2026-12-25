//! What the run made of a source file, line by line, for the layout: which white space
//! TeX read as such, what lies in paragraphs, and what the commands did. Commands and
//! environments are told apart by what the record says of them, never by their names.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::analysis::{Event, Index, MathClass, MeaningInfo, MeaningKind, NameId, OpenKind, Pos};
use crate::source::Text;
use crate::syntax::{
    self, BEGIN_GROUP, END_GROUP, END_OF_LINE, IGNORED, INVALID, LETTER, MATH_SHIFT, OTHER, SPACE, SUPERSCRIPT, Tok,
    TokKind,
};

use super::layout::{self, Kind, Line, Mark, Meant, Run, Token};

const ALIGNMENT_TAB: u8 = 4;
const SUBSCRIPT: u8 = 8;
const CARRIAGE_RETURN: i32 = 13;

/// A line and a byte column.
type Column = (u32, u32);

/// A line as the engine read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Reading {
    /// The catcode tables in force from each column on; `None` is the format's.
    tables: Vec<(u32, Option<u32>)>,
    /// `\endlinechar` when the line was loaded.
    line_end: i32,
    /// Whether TeX was making a paragraph when it loaded the line.
    paragraph: bool,
    /// Where that changed on the line, in order.
    changes: Vec<(u32, bool)>,
}

impl Reading {
    fn table(&self, column: u32) -> Option<u32> {
        let i = self.tables.partition_point(|&(c, _)| c <= column);
        self.tables[i.saturating_sub(1)].1
    }

    fn in_paragraph(&self, column: u32) -> bool {
        self.changes.iter().rev().find(|&&(c, _)| c <= column).map_or(self.paragraph, |&(_, state)| state)
    }
}

struct Formula {
    entered: Column,
    left: Column,
    display: bool,
    /// The commands that began and ended it, when each did nothing else.
    begun_by: Option<Pos>,
    ended_by: Option<Pos>,
}

/// What the record says of one file.
#[derive(Default)]
struct Readings {
    /// By line; more than one where the run read the file again.
    lines: HashMap<u32, Vec<Reading>>,
    /// The commands called straight from the file, by the column behind them.
    calls: HashMap<Column, (NameId, Run)>,
    /// The commands that were called in a formula.
    called_in_formula: HashSet<Column>,
    /// The commands after whose call an argument was put into a formula that a macro began.
    arguments_in_formulas: HashSet<Column>,
    /// Those of these calls that then began a paragraph, such as the text of a footnote
    /// after its mark.
    arguments_in_paragraphs: HashSet<Column>,
    /// How many cells the commands joined with the next one.
    spans: HashMap<Column, usize>,
    /// The commands that made wide white space in formulas.
    wide_spaces: HashSet<NameId>,
    /// The commands that ended rows of alignments.
    row_ends: HashSet<NameId>,
    /// The places behind those that did so when they were called straight from the file.
    rows_ended: HashSet<Column>,
    /// The commands that added material between rows.
    between_rows: HashSet<NameId>,
    /// The places behind the left braces of undelimited arguments.
    arguments: HashSet<Column>,
    /// How often the first atom that a command made was of each class.
    atoms: HashMap<NameId, HashMap<MathClass, usize>>,
    /// The commands that ended lines of paragraphs.
    line_breaks: HashSet<Column>,
    /// The commands between paragraphs whose material came first in the next one.
    items: HashSet<Column>,
    /// Where a token of the file itself ended a paragraph.
    ended_paragraph: HashSet<Column>,
    formulas: Vec<Formula>,
    /// The groups, by the site at which each begins, with the site at which it ends and the
    /// place up to which the file had been read by then.
    groups: Vec<(Column, Column)>,
    /// Whether `\read` took lines of the file, which may show its text as it is.
    read_as_text: bool,
    /// The lines on which TeX did something before it had read the next one.
    active: HashSet<u32>,
}

/// Follows the record through the lines of one file.
struct Scan {
    file: u32,
    found: Readings,
    table: Option<u32>,
    line_end: i32,
    /// The last line of the file that was loaded, and the last column at which something
    /// was recorded on it.
    line: Option<u32>,
    column: u32,
    in_paragraph: bool,
    /// For each paragraph begun, whether TeX was in one before, where it began, and the
    /// macro that began it.
    paragraphs: Vec<(bool, Pos, Option<Pos>)>,
    /// Where the last paragraph without contents was, and the macro that began it. LaTeX
    /// begins each paragraph twice.
    empty_paragraph: Option<(Pos, Option<Pos>)>,
    formulas: Vec<(Pos, Option<Pos>)>,
    open_groups: HashMap<u16, Pos>,
    /// The site of the last macro read from any file, and whether the paragraphs it
    /// begins and ends are still to be seen.
    last_call: Option<Pos>,
    unsettled: bool,
}

impl Scan {
    fn of(index: &Index, file: u32) -> Readings {
        let mut scan = Scan {
            file,
            found: Readings::default(),
            table: None,
            line_end: CARRIAGE_RETURN,
            line: None,
            column: 0,
            in_paragraph: false,
            paragraphs: Vec::new(),
            empty_paragraph: None,
            formulas: Vec::new(),
            open_groups: HashMap::new(),
            last_call: None,
            unsettled: false,
        };
        for event in index.analysis.events() {
            scan.event(event, index);
        }
        scan.settle();
        scan.found
    }

    fn reading(&mut self) -> Option<&mut Reading> {
        self.found.lines.get_mut(&self.line?)?.last_mut()
    }

    /// Whether `at` is on the line being read.
    fn is_here(&self, at: Pos) -> bool {
        at.file == self.file && Some(at.line) == self.line
    }

    fn reach(&mut self, at: Pos) {
        if self.is_here(at) {
            self.column = self.column.max(at.column);
            self.found.active.insert(at.line);
        }
    }

    fn change_state(&mut self, at: Pos, in_paragraph: bool) {
        self.in_paragraph = in_paragraph;
        if self.is_here(at)
            && let Some(reading) = self.reading()
        {
            reading.changes.push((at.column, in_paragraph));
        }
    }

    /// Notes how the last call left TeX.
    fn settle(&mut self) {
        if std::mem::take(&mut self.unsettled)
            && let Some(site) = self.last_call.filter(|s| s.file == self.file)
            && let Some((_, run)) = self.found.calls.get_mut(&(site.line, site.column))
        {
            let left = if self.in_paragraph { Run::Within } else { Run::Between };
            if *run == Run::Unseen || left == Run::Within {
                *run = left;
            }
        }
    }

    fn event(&mut self, event: Event, index: &Index) {
        match event {
            Event::Line { file, line, paragraph } if file == self.file => {
                self.line = Some(line);
                self.column = 0;
                self.in_paragraph = paragraph;
                let reading =
                    Reading { tables: vec![(0, self.table)], line_end: self.line_end, paragraph, changes: Vec::new() };
                self.found.lines.entry(line).or_default().push(reading);
            }
            Event::Catcodes { at, table } => {
                self.reach(at);
                self.table = Some(table);
                let column = self.column;
                if let Some(reading) = self.reading() {
                    reading.tables.push((column, Some(table)));
                }
            }
            Event::LineEnd { value } => self.line_end = value,
            Event::Open { path, kind: OpenKind::Lines, .. } => {
                let file = index.analysis.file(self.file);
                self.found.read_as_text |= file == Some(Path::new(index.analysis.string(path)));
            }
            Event::Call { name, site, math } => {
                self.settle();
                self.reach(site);
                self.last_call = Some(site);
                if site.file == self.file {
                    self.unsettled = true;
                    self.found.calls.entry((site.line, site.column)).or_insert((name, Run::Unseen));
                    if math {
                        self.found.called_in_formula.insert((site.line, site.column));
                    }
                }
            }
            Event::MathArgument => {
                if let Some(site) = self.last_call.filter(|s| s.file == self.file) {
                    self.found.arguments_in_formulas.insert((site.line, site.column));
                }
            }
            Event::Atom { name, class } => {
                *self.found.atoms.entry(name).or_default().entry(class).or_default() += 1;
            }
            Event::WideSpace { name } => {
                self.found.wide_spaces.insert(name);
            }
            Event::Row { name } => {
                self.found.row_ends.insert(name);
                if let Some(site) = self.last_call.filter(|s| s.file == self.file) {
                    self.found.rows_ended.insert((site.line, site.column));
                }
            }
            Event::NoAlign { name } => {
                self.found.between_rows.insert(name);
            }
            Event::Span { site } if site.file == self.file => {
                *self.found.spans.entry((site.line, site.column)).or_default() += 1;
            }
            Event::Argument { at } if at.file == self.file => {
                self.found.arguments.insert((at.line, at.column));
            }
            Event::LineBreak => {
                if let Some(site) = self.last_call.filter(|s| s.file == self.file) {
                    self.found.line_breaks.insert((site.line, site.column));
                }
            }
            Event::Paragraph { open: true, direct, at } => {
                if direct {
                    self.settle();
                } else if let Some(site) = self.last_call.filter(|s| s.file == self.file) {
                    let site = (site.line, site.column);
                    if self.found.arguments_in_formulas.contains(&site) {
                        self.found.arguments_in_paragraphs.insert(site);
                    }
                }
                self.reach(at);
                let again = self.empty_paragraph.take().filter(|&(place, _)| place == at);
                let begun_by = again.map_or(self.last_call.filter(|_| !direct), |(_, macro_site)| macro_site);
                self.paragraphs.push((self.in_paragraph, at, begun_by));
                self.change_state(at, true);
            }
            Event::Paragraph { open: false, direct, at } => {
                self.reach(at);
                if direct && at.file == self.file {
                    self.found.ended_paragraph.insert((at.line, at.column));
                }
                let empty = self.paragraphs.pop().filter(|&(_, began, _)| began == at);
                self.empty_paragraph = empty.map(|(_, _, begun_by)| (at, begun_by));
                self.change_state(at, empty.is_some_and(|(before, ..)| before));
            }
            Event::Beginning { site } if site.file == self.file => {
                let made_before = self.paragraphs.last().is_some_and(|&(_, _, begun_by)| begun_by != Some(site));
                let column = (site.line, site.column);
                if made_before && self.found.calls.get(&column).is_some_and(|&(_, run)| run == Run::Between) {
                    self.found.items.insert(column);
                }
            }
            Event::Math { at, entering: true, .. } => {
                self.reach(at);
                self.formulas.push((at, self.last_call.filter(|&s| s == at)));
            }
            Event::Math { at, entering: false, display } => {
                self.reach(at);
                let Some((entered, begun_by)) = self.formulas.pop() else { return };
                if entered.file == self.file && at.file == self.file {
                    let ended_by = self.last_call.filter(|&s| s == at);
                    let formula = Formula {
                        entered: (entered.line, entered.column),
                        left: (at.line, at.column),
                        display,
                        begun_by,
                        ended_by,
                    };
                    self.found.formulas.push(formula);
                }
                if display {
                    self.change_state(at, true);
                }
            }
            Event::Group { open: true, level, site, .. } => {
                self.reach(site);
                self.open_groups.insert(level, site);
            }
            Event::Group { open: false, level, site, at } => {
                self.reach(site);
                if let Some(begun) = self.open_groups.remove(&level).filter(|b| b.file == self.file) {
                    for end in [site, at].into_iter().filter(|end| end.file == self.file) {
                        self.found.groups.push(((begun.line, begun.column), (end.line, end.column)));
                    }
                }
            }
            _ => {}
        }
    }
}

/// The commands of a document by what the record showed them to do.
struct Commands {
    /// What begins an environment, and what ends one.
    begins: HashSet<NameId>,
    ends: HashSet<NameId>,
    /// The environments that do not keep a group open.
    ungrouped: HashSet<String>,
    displays: HashSet<String>,
    formulas: HashMap<NameId, Kind>,
    line_breaks: HashSet<NameId>,
    /// Those that begin the items of lists.
    items: HashSet<NameId>,
    /// Those that begin or end a conditional at some time.
    conditionals: HashSet<NameId>,
    /// Those that end the reading of a file.
    stops: HashSet<NameId>,
    /// The classes of the atoms that they make in formulas.
    atoms: HashMap<NameId, MathClass>,
    /// Those that take a delimiter.
    delimiting: HashSet<NameId>,
    /// Those that put their arguments into formulas that they begin.
    of_formulas: HashSet<NameId>,
}

fn begins_conditional(meaning: &MeaningInfo) -> bool {
    meaning.kind == MeaningKind::Primitive && meaning.text.get(1..).is_some_and(|t| t.starts_with("if"))
}

fn is_primitive(meaning: &MeaningInfo, name: &str) -> bool {
    meaning.kind == MeaningKind::Primitive && meaning.text.get(1..) == Some(name)
}

struct Facts<'a> {
    index: &'a Index,
    file: u32,
    path: &'a Path,
    text: &'a Text,
    found: Readings,
    names: HashMap<String, u32>,
}

/// The lines of `text`, which is what the build behind `index` read as `file`.
pub fn lines(index: &Index, file: u32, path: &Path, text: &Text) -> Vec<Line> {
    let found = Scan::of(index, file);
    let mut facts = Facts { index, file, path, text, found, names: HashMap::new() };
    facts.leave_displays();
    let tokens: Vec<Option<Vec<Tok>>> = (1..=text.lines()).map(|n| facts.tokens(n)).collect();
    let commands = facts.commands(&tokens);
    let mut lines: Vec<Line> = (1..=text.lines()).map(|n| facts.line(n, &tokens, &commands)).collect();
    facts.leave_unseen_contents(&mut lines);
    lines
}

impl Facts<'_> {
    fn catcode(&self, table: Option<u32>, c: u8) -> u8 {
        let analysis = &self.index.analysis;
        match (table, &analysis.initial_catcodes) {
            (Some(table), _) => analysis.catcodes(table)[c as usize],
            (None, Some(initial)) => initial[c as usize],
            (None, None) => syntax::plain_catcodes()[c as usize],
        }
    }

    /// Whether spaces and line ends are ordinary ones under `table`.
    fn is_ordinary(&self, table: Option<u32>) -> bool {
        self.catcode(table, b' ') == SPACE && self.catcode(table, b'\r') == END_OF_LINE
    }

    /// How the run read line `n`, if it always read it in the same way and executed it
    /// where it stands.
    fn reading(&self, n: u32) -> Option<&Reading> {
        let readings = self.found.lines.get(&n)?;
        let first = readings.first()?;
        let same = |r: &Reading| (&r.tables, r.line_end) == (&first.tables, first.line_end);
        (!self.found.read_as_text
            && readings.iter().all(same)
            && first.line_end == CARRIAGE_RETURN
            && !self.index.was_copied(self.file, n))
        .then_some(first)
    }

    /// Displayed formulas are not part of the paragraph around them.
    fn leave_displays(&mut self) {
        let Readings { formulas, lines, .. } = &mut self.found;
        for formula in formulas.iter().filter(|f| f.display) {
            let (line, column) = formula.entered;
            for reading in lines.get_mut(&line).into_iter().flatten() {
                let at = reading.changes.partition_point(|&(c, _)| c < column);
                reading.changes.insert(at, (column, false));
            }
        }
    }

    /// The tokens of line `n` without the white space at its end, or `None` when it is to
    /// stay as it is. A line of ignored characters is an empty one, and `^^` can stand for
    /// any character, a line end included.
    fn tokens(&self, n: u32) -> Option<Vec<Tok>> {
        let reading = self.reading(n)?;
        let line = self.text.line(n).trim_end_matches(' ');
        let is_ignored = |(column, c)| matches!(self.catcode(reading.table(column), c), IGNORED | INVALID);
        if (0..).zip(line.bytes()).any(is_ignored) || line.contains("^^") {
            return None;
        }
        let tables: Vec<(u32, [u8; 256])> = reading
            .tables
            .iter()
            .map(|&(column, table)| (column, std::array::from_fn(|c| self.catcode(table, c as u8))))
            .collect();
        let refs: Vec<(u32, &[u8; 256])> = tables.iter().map(|(c, t)| (*c, t)).collect();
        Some(syntax::tokenize(line.as_bytes(), &refs))
    }

    fn name(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.names.get(name) {
            return id;
        }
        let id = self.names.len() as u32;
        self.names.insert(name.to_string(), id);
        id
    }

    fn commands(&self, tokens: &[Option<Vec<Tok>>]) -> Commands {
        let index = self.index;
        let mut commands = Commands {
            begins: index.closing_commands.keys().copied().collect(),
            ends: index.closing_commands.values().copied().collect(),
            ungrouped: HashSet::new(),
            displays: HashSet::new(),
            formulas: HashMap::new(),
            line_breaks: HashSet::new(),
            items: self.found.items.iter().filter_map(|site| Some(self.found.calls.get(site)?.0)).collect(),
            conditionals: HashSet::new(),
            stops: HashSet::new(),
            atoms: HashMap::new(),
            delimiting: HashSet::new(),
            of_formulas: self.commands_of_formulas(),
        };
        let entered: HashSet<Column> = self.found.formulas.iter().filter(|f| f.display).map(|f| f.entered).collect();
        let mut begun: HashMap<Column, String> = HashMap::new();
        let mut ended: HashMap<Column, String> = HashMap::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for (n, toks) in (1..).zip(tokens) {
            for (t, tok) in toks.iter().flatten().enumerate() {
                let Some(name) = tok.cs() else { continue };
                let toks = toks.as_deref().unwrap_or_default();
                let Some(id) = index.name_id(name) else { continue };
                if seen.insert(name) {
                    if index.meanings_of(id).any(|m| begins_conditional(m) || is_primitive(m, "fi")) {
                        commands.conditionals.insert(id);
                    }
                    if index.meanings_of(id).any(|m| is_primitive(m, "endinput")) {
                        commands.stops.insert(id);
                    }
                    let is_delimiting =
                        |m: &MeaningInfo| ["left", "middle", "right"].iter().any(|n| is_primitive(m, n));
                    if index.meanings_of(id).any(is_delimiting) {
                        commands.delimiting.insert(id);
                    }
                    if let Some(class) = self.class_of(id) {
                        commands.atoms.insert(id, class);
                    }
                }
                if self.found.line_breaks.contains(&(n, tok.end))
                    && !toks.get(t + 1).is_some_and(|next| next.is_char(BEGIN_GROUP))
                {
                    commands.line_breaks.insert(id);
                }
                let (begins, ends) = (commands.begins.contains(&id), commands.ends.contains(&id));
                let Some((argument, last)) = argument(self.text.line(n), toks, t).filter(|_| begins || ends) else {
                    continue;
                };
                let site = (n, tok.end);
                let behind = toks[last].end;
                if begins {
                    if self.found.calls.contains_key(&site) {
                        begun.insert(site, argument.to_string());
                    }
                    if behind_groups(toks, last).any(|column| entered.contains(&(n, column))) {
                        commands.displays.insert(argument.to_string());
                    }
                } else {
                    ended.insert(site, argument.to_string());
                    ended.insert((n, behind), argument.to_string());
                    if entered.contains(&(n, behind)) {
                        commands.displays.insert(argument.to_string());
                    }
                }
            }
        }
        let around = |&(from, to): &(Column, Column)| begun.get(&from).filter(|name| ended.get(&to) == Some(name));
        let grouped: HashSet<&String> = self.found.groups.iter().filter_map(around).collect();
        commands.ungrouped = begun.values().filter(|name| !grouped.contains(name)).cloned().collect();
        commands.formulas = self.delimiters();
        commands.formulas.retain(|name, _| !commands.begins.contains(name) && !commands.ends.contains(name));
        commands
    }

    /// The commands most of whose calls put their arguments into formulas that they began.
    fn commands_of_formulas(&self) -> HashSet<NameId> {
        let mut calls: HashMap<NameId, (usize, usize)> = HashMap::new();
        for (site, (name, _)) in &self.found.calls {
            let (all, of_formulas) = calls.entry(*name).or_default();
            *all += 1;
            let in_formula = self.found.arguments_in_formulas.contains(site);
            *of_formulas += usize::from(in_formula && !self.found.arguments_in_paragraphs.contains(site));
        }
        calls.into_iter().filter(|&(_, (all, of_formulas))| 2 * of_formulas > all).map(|(name, _)| name).collect()
    }

    /// The class of the atoms that the command `id` mostly makes.
    fn class_of(&self, id: NameId) -> Option<MathClass> {
        let counted = self.found.atoms.get(&id);
        let most = counted.and_then(|c| c.iter().max_by_key(|&(&class, &count)| (count, class as u8)));
        most.map(|(&class, _)| class).or_else(|| self.index.meanings_of(id).find_map(|m| m.atom))
    }

    /// The commands that begin and end formulas: those that do so in pairs, and each time
    /// they are called.
    fn delimiters(&self) -> HashMap<NameId, Kind> {
        let name = |site: Pos| self.found.calls.get(&(site.line, site.column)).map(|c| c.0);
        let mut calls: HashMap<NameId, usize> = HashMap::new();
        for (name, _) in self.found.calls.values() {
            *calls.entry(*name).or_default() += 1;
        }
        let mut sites: HashMap<(NameId, Kind), HashSet<Column>> = HashMap::new();
        let mut pairs = HashSet::new();
        for formula in self.found.formulas.iter().filter(|f| f.begun_by != f.ended_by) {
            let (Some(begun), Some(ended)) = (formula.begun_by, formula.ended_by) else { continue };
            let (Some(begins), Some(ends)) = (name(begun), name(ended)) else { continue };
            let (open, close) = match formula.display {
                true => (Kind::OpenDisplay, Kind::CloseDisplay),
                false => (Kind::OpenMath, Kind::CloseMath),
            };
            sites.entry((begins, open)).or_default().insert((begun.line, begun.column));
            sites.entry((ends, close)).or_default().insert((ended.line, ended.column));
            pairs.insert(((begins, open), (ends, close)));
        }
        let always = |command: &(NameId, Kind)| sites[command].len() == calls[&command.0];
        pairs.into_iter().filter(|(open, close)| always(open) && always(close)).flat_map(|(a, b)| [a, b]).collect()
    }

    /// Line `n` as the layout takes it.
    fn line(&mut self, n: u32, tokens: &[Option<Vec<Tok>>], commands: &Commands) -> Line {
        let source = self.text.line(n);
        let start = self.text.offset(n, 0);
        let range = start..start + source.len();
        let fixed = |range: std::ops::Range<usize>| Line {
            tokens: vec![Token { start: range.start, end: range.end, kind: Kind::Text }],
            range,
            ..Line::default()
        };
        let blank = |n: u32| self.text.line(n).trim_matches([' ', '\t']).is_empty();
        let reading = self.reading(n).filter(|r| self.is_ordinary(r.table(0))).cloned();
        let (Some(reading), Some(toks)) = (reading, &tokens[n as usize - 1]) else {
            return if source.is_empty() { Line { range, ..Line::default() } } else { fixed(range) };
        };
        if blank(n) {
            return Line { range, indentable: true, ..Line::default() };
        }
        let stops =
            |t: &Tok| t.cs().and_then(|name| self.index.name_id(name)).is_some_and(|id| commands.stops.contains(&id));
        let next = (n + 1..=self.text.lines()).find(|&k| !blank(k));
        if next.is_some_and(|k| !self.found.lines.contains_key(&k)) || toks.iter().any(stops) {
            return fixed(range);
        }
        let mut out: Vec<Token> = Vec::with_capacity(toks.len());
        let mut at = 0;
        let mut t = 0;
        while t < toks.len() {
            let tok = &toks[t];
            if tok.start > at {
                push_text(&mut out, start, at, tok.start);
            }
            let (kind, last) = self.kind(n, source, toks, t, &reading, commands, &out);
            let end = toks[last].end;
            match kind {
                Kind::Text => push_text(&mut out, start, tok.start, end),
                _ => out.push(Token { start: start + tok.start as usize, end: start + end as usize, kind }),
            }
            at = end;
            t = last + 1;
        }
        let trimmed = source.trim_end_matches(' ').len() as u32;
        if at < trimmed {
            push_text(&mut out, start, at, trimmed);
        }
        let mut ordinary_end = self.is_ordinary(reading.table(trimmed));
        if toks.last().is_some_and(|t| t.cs() == Some("")) || !ordinary_end {
            ordinary_end = false;
            push_text(&mut out, start, trimmed, source.len() as u32);
        }
        let indentable = match out.first().copied() {
            Some(first) if first.start == start && matches!(first.kind, Kind::Space { .. }) => {
                out.remove(0);
                true
            }
            _ => !source.starts_with([' ', '\t']),
        };
        let following = self.reading(n + 1).filter(|_| n < self.text.lines() && !blank(n + 1));
        let paragraph_after = self.found.lines.get(&(n + 1)).is_some_and(|all| all.iter().any(|r| r.paragraph));
        let fills = ordinary_end && paragraph_after && following.is_some_and(|r| self.is_ordinary(r.table(0)));
        let columns = out.iter().flat_map(|t| [t.start - start, t.end - start]);
        let paragraph = columns.into_iter().any(|c| reading.in_paragraph(c as u32));
        let marks = self.marks(n, toks, commands);
        let mut line = Line { range, tokens: out, marks, indentable, fills, paragraph, silent: false };
        line.silent = paragraph && self.is_silent(n, &line);
        line
    }

    /// What the tokens of line `n` are in formulas, and what the commands did with cells and
    /// arguments.
    fn marks(&self, n: u32, toks: &[Tok], commands: &Commands) -> Vec<Mark> {
        let start = self.text.offset(n, 0);
        let classes = self.index.analysis.math_classes.as_deref();
        let mut marks = Vec::new();
        let is_script = |t: usize| t > 0 && (toks[t - 1].is_char(SUPERSCRIPT) || toks[t - 1].is_char(SUBSCRIPT));
        for (t, tok) in toks.iter().enumerate() {
            let id = tok.cs().and_then(|name| self.index.name_id(name));
            let mut mark =
                |end: u32, meant| marks.push(Mark { range: start + tok.start as usize..start + end as usize, meant });
            let class = match tok.kind {
                TokKind::Char { ch, cat: LETTER | OTHER } => {
                    let before = t.checked_sub(1).and_then(|b| toks[b].cs()).and_then(|name| self.index.name_id(name));
                    let is_delimiter = before.is_some_and(|id| commands.delimiting.contains(&id));
                    let class = classes.and_then(|classes| classes.get(ch as usize).copied());
                    class.filter(|&class| class != MathClass::Ordinary && !is_delimiter)
                }
                _ => id.and_then(|id| commands.atoms.get(&id).copied()),
            };
            if let Some(class) = class.filter(|_| !is_script(t)) {
                mark(toks[with_scripts(toks, t)].end, Meant::Atom(class));
            }
            if let Some(&count) = self.found.spans.get(&(n, tok.end)).filter(|_| id.is_some()) {
                mark(tok.end, Meant::Span(count));
            }
            if id.is_some_and(|id| self.found.row_ends.contains(&id)) {
                let site = (n, tok.end);
                let seen = self.found.rows_ended.contains(&site);
                if seen || !self.found.calls.contains_key(&site) {
                    mark(tok.end, Meant::RowEnd { seen });
                }
            }
            if id.is_some_and(|id| self.found.wide_spaces.contains(&id) && !self.found.atoms.contains_key(&id)) {
                mark(tok.end, Meant::Apart);
            }
            if id.is_some_and(|id| self.found.between_rows.contains(&id)) {
                mark(tok.end, Meant::BetweenRows);
            }
            if id.is_some_and(|id| commands.items.contains(&id)) {
                mark(tok.end, Meant::Item);
            }
            if id.is_some_and(|id| commands.of_formulas.contains(&id)) {
                mark(tok.end, Meant::OfFormulas);
            }
        }
        marks
    }

    /// The kind of the token at `t`, and the last of the tokens it is made of.
    #[allow(clippy::too_many_arguments)]
    fn kind(
        &mut self,
        n: u32,
        source: &str,
        toks: &[Tok],
        t: usize,
        reading: &Reading,
        commands: &Commands,
        before: &[Token],
    ) -> (Kind, usize) {
        let tok = &toks[t];
        let is_space = |tok: &Tok| {
            tok.is_char(SPACE) && matches!(source.as_bytes()[tok.start as usize..tok.end as usize], [b' '] | [b'\t'])
        };
        match &tok.kind {
            TokKind::Char { .. } if is_space(tok) => {
                let mut last = t;
                while toks.get(last + 1).is_some_and(|next| is_space(next) && next.start == toks[last].end) {
                    last += 1;
                }
                let (from, to) = (tok.start, toks[last].end);
                let ordinary = self.is_ordinary(reading.table(from)) && self.is_ordinary(reading.table(to));
                if !ordinary {
                    return (Kind::Text, last);
                }
                let after_space_command = t > 0 && matches!(toks[t - 1].cs(), Some(" " | "\t"));
                let after_boundary =
                    matches!(before.last(), Some(Token { kind: Kind::Command { run: Run::Between, .. }, .. }));
                let fills = reading.in_paragraph(from) && !after_space_command && !after_boundary;
                (Kind::Space { fills }, last)
            }
            TokKind::Char { cat: BEGIN_GROUP, .. } => {
                let argument = self.found.arguments.contains(&(n, tok.end));
                (Kind::OpenBrace { names: self.names_something(source, toks, t), argument }, t)
            }
            TokKind::Char { cat: END_GROUP, .. } => (Kind::CloseBrace, t),
            TokKind::Char { cat: ALIGNMENT_TAB, .. } => (Kind::Cell, t),
            TokKind::Char { cat: MATH_SHIFT, .. } => {
                let doubled = toks.get(t + 1).is_some_and(|next| next.is_char(MATH_SHIFT) && next.start == tok.end);
                let first = (n, tok.end);
                let inline = |f: &Formula| !f.display && (f.entered == first || f.left == first);
                if doubled && !self.found.formulas.iter().any(inline) {
                    (Kind::DisplayShift, t + 1)
                } else {
                    (Kind::MathShift, t)
                }
            }
            TokKind::Char { ch: b'[', .. } => {
                let argument = t > 0
                    && toks[t - 1].end == tok.start
                    && (toks[t - 1].cs().is_some() || toks[t - 1].is_char(END_GROUP) || is_bracket(&toks[t - 1], b']'));
                (if argument { Kind::OpenBracket } else { Kind::Text }, t)
            }
            TokKind::Char { ch: b']', .. } => (Kind::CloseBracket, t),
            TokKind::Comment => (Kind::Comment, t),
            TokKind::Cs(name) => self.command(n, source, toks, t, name, commands),
            _ => (Kind::Text, t),
        }
    }

    fn command(
        &mut self,
        n: u32,
        source: &str,
        toks: &[Tok],
        t: usize,
        name: &str,
        commands: &Commands,
    ) -> (Kind, usize) {
        let site = (n, toks[t].end);
        let mut run = self.found.calls.get(&site).map_or(Run::Unseen, |c| c.1);
        if self.found.ended_paragraph.contains(&site) {
            run = Run::Between;
        }
        let id = self.index.name_id(name);
        let is = |set: &HashSet<NameId>| id.is_some_and(|id| set.contains(&id));
        if (is(&commands.begins) || is(&commands.ends))
            && let Some((argument, last)) = argument(source, toks, t)
        {
            let named = self.name(&format!("{{{argument}}}"));
            let kind = if commands.ungrouped.contains(argument) {
                Kind::Command { run: Run::Between }
            } else if is(&commands.begins) {
                let head = (n, toks[last].end);
                let takes_formulas = [site, head].iter().any(|at| self.found.arguments_in_formulas.contains(at));
                let is_called = self.found.calls.contains_key(&site);
                let math = is_called.then(|| takes_formulas || self.found.called_in_formula.contains(&site));
                Kind::Begin { name: named, display: commands.displays.contains(argument), math }
            } else {
                Kind::End { name: named }
            };
            return (kind, last);
        }
        if let Some(&kind) = id.and_then(|id| commands.formulas.get(&id)) {
            return (kind, t);
        }
        if is(&commands.conditionals)
            && let Some(id) = id
            && let Some(time) = self.index.time_at(self.file, n, toks[t].start)
            && let Some(meaning) = self.index.meaning_of(id, self.index.origin_at(id, time))
        {
            if begins_conditional(meaning) {
                return (Kind::OpenConditional, t);
            }
            if is_primitive(meaning, "fi") {
                return (Kind::CloseConditional, t);
            }
        }
        (if is(&commands.line_breaks) { Kind::LineBreak } else { Kind::Command { run } }, t)
    }

    /// Whether the brace at `t` holds an argument from which a call made a name, such as a
    /// label, or a list of such.
    fn names_something(&self, source: &str, toks: &[Tok], t: usize) -> bool {
        let follows_command = t > 0 && toks[t - 1].end == toks[t].start;
        let Some(last) = closing(toks, t).filter(|_| follows_command) else { return false };
        let argument = &source[toks[t].end as usize..toks[last].start as usize];
        let used = |argument: &str| self.index.uses_of_argument.contains_key(argument.trim());
        used(argument) || argument.contains(',') && syntax::list_items(argument).into_iter().all(used)
    }

    /// Whether line `n` holds only commands and their arguments, from which no text was
    /// typeset.
    fn is_silent(&self, n: u32, line: &Line) -> bool {
        let mut depth = 0;
        for token in &line.tokens {
            match token.kind {
                Kind::OpenBrace { .. } | Kind::OpenBracket => depth += 1,
                Kind::CloseBrace | Kind::CloseBracket => depth -= 1,
                Kind::Command { .. } | Kind::LineBreak | Kind::Space { .. } | Kind::Comment => {}
                _ if depth > 0 => {}
                _ => return false,
            }
        }
        let begins_with_command =
            matches!(line.tokens.first(), Some(Token { kind: Kind::Command { .. } | Kind::LineBreak, .. }));
        let typeset = || {
            let typeset = self.index.analysis.typeset.as_ref()?;
            typeset.text_in(self.path, (n, 0), (n, line.range.len() as u32))
        };
        begins_with_command
            && depth == 0
            && self.found.active.contains(&n)
            && typeset().is_none_or(|text| text.trim().is_empty())
    }

    /// Takes the contents of displays, and of environments that were carried out only
    /// after all of them had been read, out of the paragraphs around them.
    fn leave_unseen_contents(&self, lines: &mut [Line]) {
        for (open, close, display) in layout::environments(lines) {
            let inner_lines = open.0 + 1..close.0;
            let seen = inner_lines.clone().any(|i| self.found.active.contains(&(i as u32 + 1)));
            if !display && (seen || inner_lines.is_empty()) {
                continue;
            }
            for (i, line) in lines.iter_mut().enumerate().take(close.0 + 1).skip(open.0) {
                line.paragraph &= !inner_lines.contains(&i);
                line.fills &= i == close.0;
                for (t, token) in line.tokens.iter_mut().enumerate() {
                    if let Kind::Space { fills } = &mut token.kind {
                        *fills &= (i, t) < open || close < (i, t);
                    }
                }
            }
        }
    }
}

/// Adds the bytes `from` to `to` of a line that starts at `start` to the text at its end.
fn push_text(out: &mut Vec<Token>, start: usize, from: u32, to: u32) {
    let (from, to) = (start + from as usize, start + to as usize);
    match out.last_mut() {
        Some(last) if last.kind == Kind::Text && last.end == from => last.end = to,
        _ if from == to => {}
        _ => out.push(Token { start: from, end: to, kind: Kind::Text }),
    }
}

/// The last token of the superscripts and subscripts that follow the token at `t` directly, or
/// that token itself.
fn with_scripts(toks: &[Tok], t: usize) -> usize {
    let scripted = |&last: &usize| {
        toks.get(last + 1).filter(|next| next.is_char(SUPERSCRIPT) || next.is_char(SUBSCRIPT))?;
        toks.get(last + 2).filter(|script| !script.is_char(SPACE))?;
        if toks[last + 2].is_char(BEGIN_GROUP) { closing(toks, last + 2) } else { Some(last + 2) }
    };
    std::iter::successors(Some(t), scripted).last().unwrap_or(t)
}

fn is_bracket(tok: &Tok, bracket: u8) -> bool {
    matches!(tok.kind, TokKind::Char { ch, .. } if ch == bracket)
}

/// The brace that closes the one at `t` on the same line.
fn closing(toks: &[Tok], t: usize) -> Option<usize> {
    let mut depth = 0;
    (t..toks.len()).find(|&k| {
        depth += i32::from(toks[k].is_char(BEGIN_GROUP)) - i32::from(toks[k].is_char(END_GROUP));
        depth == 0
    })
}

/// The brace group right after the command at `t`, and the token that closes it.
fn argument<'a>(source: &'a str, toks: &[Tok], t: usize) -> Option<(&'a str, usize)> {
    let open = toks.get(t + 1).filter(|next| next.is_char(BEGIN_GROUP) && next.start == toks[t].end)?;
    let last = closing(toks, t + 1)?;
    Some((source.get(open.end as usize..toks[last].start as usize)?.trim(), last))
}

/// The columns behind the token at `t` and behind each group that follows it directly.
fn behind_groups(toks: &[Tok], t: usize) -> impl Iterator<Item = u32> + '_ {
    let next = move |&last: &usize| {
        let next = toks.get(last + 1).filter(|next| next.start == toks[last].end)?;
        if next.is_char(BEGIN_GROUP) {
            closing(toks, last + 1)
        } else if is_bracket(next, b'[') {
            (last + 1..toks.len()).find(|&k| is_bracket(&toks[k], b']'))
        } else {
            None
        }
    };
    std::iter::successors(Some(t), next).map(|last| toks[last].end)
}
