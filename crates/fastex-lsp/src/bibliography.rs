//! What BibTeX and biber said in their last runs, as diagnostics: in the databases at
//! the entries as they are now, and in the document at the commands whose `\write`s
//! asked for what is missing. `docs/language-server.md` says how places are found.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use fastex_bib::Entry;
use lsp_types::{Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, Range};

use crate::analysis::{
    Bibliography, BibliographyMessage, BibliographyProblem, BibliographyProgram, Event, Index, Pos, WrittenCommand,
};
use crate::features::{Context, is_tex, token_name, url, xxhash};
use crate::source::{Doc, LineMap, Text};
use crate::syntax::{self, LineTok, TokKind};

/// A line, counting from 1, and a byte column.
type Place = (u32, u32);

#[derive(Default)]
pub(crate) struct BibliographyDiagnostics {
    pub found: HashMap<PathBuf, Vec<Diagnostic>>,
    /// Where keys without an entry are cited.
    missing: HashMap<PathBuf, Vec<(Range, String)>>,
}

impl BibliographyDiagnostics {
    /// Whether `text`, which the document printed itself at `range`, is about a key that
    /// is marked there as having no entry.
    pub fn repeats(&self, path: &Path, range: Range, text: &str) -> bool {
        self.missing.get(path).is_some_and(|marked| {
            marked.iter().any(|(at, key)| at.start <= range.end && range.start <= at.end && mentions(text, key))
        })
    }

    fn add(&mut self, path: &Path, diagnostic: Diagnostic) {
        let there = self.found.entry(path.to_path_buf()).or_default();
        if !there.contains(&diagnostic) {
            there.push(diagnostic);
        }
    }
}

/// Whether `word` occurs in `text` other than as a part of a longer word.
fn mentions(text: &str, word: &str) -> bool {
    let joins = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | ':');
    !word.is_empty()
        && text
            .match_indices(word)
            .any(|(at, _)| !text[..at].ends_with(joins) && !text[at + word.len()..].starts_with(joins))
}

/// The strings `text` puts in quotation marks of either kind.
fn quoted(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find(['"', '\'']).map(|k| from + k) {
        from = open + 1;
        if text[..open].ends_with(char::is_alphanumeric) {
            continue;
        }
        let mark = &text[open..from];
        let closes = |at: usize| !text[at + 1..].starts_with(char::is_alphanumeric);
        if let Some((k, _)) = text[from..].match_indices(mark).find(|&(k, _)| closes(from + k)) {
            found.push(&text[from..from + k]);
            from += k + 1;
        }
    }
    found
}

/// `key` as the program compares it.
fn normal(program: BibliographyProgram, key: &str) -> Cow<'_, str> {
    match program {
        BibliographyProgram::Bibtex => Cow::Owned(key.to_ascii_lowercase()),
        BibliographyProgram::Biber => Cow::Borrowed(key),
    }
}

fn same_key(program: BibliographyProgram, a: &str, b: &str) -> bool {
    match program {
        BibliographyProgram::Bibtex => a.eq_ignore_ascii_case(b),
        BibliographyProgram::Biber => a == b,
    }
}

fn severity(message: &BibliographyMessage) -> DiagnosticSeverity {
    if message.error { DiagnosticSeverity::ERROR } else { DiagnosticSeverity::WARNING }
}

fn reported(program: BibliographyProgram, message: &BibliographyMessage, range: Range) -> Diagnostic {
    let source = match program {
        BibliographyProgram::Bibtex => "bibtex",
        BibliographyProgram::Biber => "biber",
    };
    Diagnostic {
        range,
        severity: Some(severity(message)),
        source: Some(source.to_string()),
        message: message.text.clone(),
        ..Diagnostic::default()
    }
}

/// A database as the last run read it and as it is now.
struct Database<'a> {
    path: &'a Path,
    open: bool,
    run: Text,
    then: Vec<Entry>,
    now: Doc,
    entries: Vec<Entry>,
    lines: LineMap,
}

impl Database<'_> {
    fn start(&self, entry: usize) -> u32 {
        self.run.at(self.then[entry].span.start).0
    }

    /// The entry in which a parser that stopped at `line` had met the problem. One never
    /// closed is noticed only where the next one begins or at the end of the file, and
    /// so comes first unless it is in `reported`.
    fn entry_at(&self, line: u32, reported: &dyn Fn(usize) -> bool) -> Option<usize> {
        let end = |i: usize| self.run.at(self.then[i].span.end).0;
        let last = |test: &dyn Fn(usize) -> bool| (0..self.then.len()).rev().find(|&i| test(i));
        let unclosed = |i: usize| !self.then[i].closed && self.start(i) <= line;
        last(&|i| unclosed(i) && !reported(i))
            .or_else(|| last(&|i| self.start(i) < line && line <= end(i)))
            .or_else(|| (0..self.then.len()).find(|&i| self.start(i) == line))
            .or_else(|| last(&unclosed))
    }

    fn range(&self, span: std::ops::Range<usize>) -> Range {
        self.now.range(self.now.text.at(span.start), self.now.text.at(span.end))
    }

    /// The entry among those there are now that `entry` of the last run has become.
    fn current(&self, entry: usize) -> Option<&Entry> {
        let key = &self.then[entry].key;
        let before = self.then[..entry].iter().filter(|e| e.key == *key).count();
        self.entries.iter().filter(|e| e.key == *key).nth(before)
    }

    fn current_line(&self, line: u32) -> Option<Range> {
        let line = self.lines.to_current(line.min(self.run.lines()))?;
        let text = self.now.text.line(line);
        let start = text.len() - text.trim_start().len();
        Some(self.now.range((line, start as u32), (line, text.trim_end().len() as u32)))
    }

    /// Where `message`, which is about `entry` of the last run, belongs now.
    fn place(&self, program: BibliographyProgram, entry: usize, message: &BibliographyMessage) -> Option<Range> {
        let then = &self.then[entry];
        if then.key.is_empty() {
            return self.current_line(self.start(entry));
        }
        let now = self.current(entry)?;
        let Some((name, nth)) = self.field(program, then, message) else {
            return Some(self.range(now.key_span.clone()));
        };
        let field = now.fields.iter().filter(|f| f.name == name).nth(nth)?;
        Some(self.range(field.name_span.clone()))
    }

    /// The field of `entry` that `message` is about, and how many of that name precede
    /// it: the only one whose name or value the message quotes or, if it quotes nothing
    /// but the key, whose name is among its words.
    fn field(
        &self,
        program: BibliographyProgram,
        entry: &Entry,
        message: &BibliographyMessage,
    ) -> Option<(String, usize)> {
        let mut quotes = quoted(&message.text);
        quotes.retain(|q| !same_key(program, q, &entry.key));
        let named = |test: &dyn Fn(&fastex_bib::Field) -> bool| {
            entry.fields.iter().filter(|f| test(f)).map(|f| f.name.as_str()).collect::<HashSet<_>>()
        };
        let quotes_name = |f: &fastex_bib::Field| quotes.iter().any(|q| q.eq_ignore_ascii_case(&f.name));
        let quotes_value = |f: &fastex_bib::Field| {
            quotes.iter().any(|q| !q.is_empty() && *q == f.value || f.words.iter().any(|w| w.eq_ignore_ascii_case(q)))
        };
        let without_key = message.text.replace(&entry.key, " ");
        let names = [named(&quotes_name), named(&quotes_value)].into_iter().find(|names| !names.is_empty());
        let names = names.unwrap_or_else(|| {
            let has_words = quotes.is_empty() && message.line.is_none();
            named(&|f| has_words && mentions(&without_key, &f.name))
        });
        let name = names.iter().next().filter(|_| names.len() == 1)?.to_string();
        let of_that_name = entry.fields.iter().filter(|f| f.name == name);
        let reached =
            |f: &&fastex_bib::Field| message.line.is_some_and(|line| self.run.at(f.name_span.start).0 <= line);
        Some((name.clone(), of_that_name.filter(reached).count().saturating_sub(1)))
    }
}

/// The databases of a bibliography and what was said about it.
struct Report<'a> {
    program: BibliographyProgram,
    messages: &'a [BibliographyMessage],
    databases: Vec<Database<'a>>,
}

impl Report<'_> {
    fn database(&self, message: &BibliographyMessage) -> Option<usize> {
        let file = message.file.as_ref()?;
        self.databases.iter().position(|d| d.path == file)
    }

    /// The entry of the last run, with its database, that `message` is about, when those in
    /// `broken` already have a syntax error.
    fn entry(&self, message: &BibliographyMessage, broken: &HashSet<(usize, usize)>) -> Option<(usize, usize)> {
        let database = self.database(message);
        let quotes = quoted(&message.text);
        let entry_with = |key: &str| {
            let all = self.databases.iter().enumerate().filter(|(i, _)| database.is_none_or(|d| d == *i));
            let mut with_key = all.flat_map(|(d, database)| {
                let found = (0..database.then.len()).filter(|&e| same_key(self.program, &database.then[e].key, key));
                found.map(move |e| (d, e))
            });
            match message.line.filter(|_| database.is_some()) {
                Some(line) => with_key.rfind(|&(d, e)| self.databases[d].start(e) <= line),
                None => with_key.next(),
            }
        };
        match (&message.key, database.zip(message.line)) {
            (Some(key), _) => entry_with(key),
            (None, Some((d, line))) => {
                Some((d, self.databases[d].entry_at(line, &|entry| broken.contains(&(d, entry)))?))
            }
            (None, None) => quotes.into_iter().find_map(entry_with),
        }
    }

    fn is_syntax_error(&self, message: &BibliographyMessage) -> bool {
        message.error
            && message.line.is_some()
            && message.problem != BibliographyProblem::RepeatedEntry
            && self.database(message).is_some()
    }

    fn add_syntax_errors(&self, out: &mut BibliographyDiagnostics) -> HashSet<(usize, usize)> {
        let mut broken = HashSet::new();
        for message in self.messages.iter().filter(|m| self.is_syntax_error(m)) {
            let entry = self.entry(message, &broken);
            if entry.is_some_and(|entry| !broken.insert(entry)) {
                continue;
            }
            let (Some(d), Some(line)) = (self.database(message), message.line) else { continue };
            let database = &self.databases[d];
            let range = match entry {
                Some((_, entry)) if database.then[entry].key.is_empty() => database.current_line(database.start(entry)),
                Some((_, entry)) => database.current(entry).map(|now| database.range(now.key_span.clone())),
                None => database.current_line(line),
            };
            if let Some(range) = range.filter(|_| database.open) {
                out.add(database.path, reported(self.program, message, range));
            }
        }
        broken
    }

    /// Marks every entry whose key an earlier one has. BibTeX notices it only when the
    /// key is cited, and biber always does.
    fn add_repeated_entries(&self, out: &mut BibliographyDiagnostics) {
        let mut first: HashMap<Cow<str>, (&Database, &Entry)> = HashMap::new();
        for database in &self.databases {
            for entry in database.entries.iter().filter(|e| !e.key.is_empty()) {
                let key = normal(self.program, &entry.key);
                let Some((earlier, original)) = first.get(&key) else {
                    first.insert(key, (database, entry));
                    continue;
                };
                let about_it = |m: &&BibliographyMessage| {
                    m.problem == BibliographyProblem::RepeatedEntry
                        && m.key.as_ref().is_some_and(|k| same_key(self.program, k, &entry.key))
                        && m.file.as_deref() == Some(database.path)
                };
                let range = database.range(entry.key_span.clone());
                let mut diagnostic = match self.messages.iter().find(about_it) {
                    Some(message) => reported(self.program, message, range),
                    None if self.program == BibliographyProgram::Biber => continue,
                    None => Diagnostic {
                        range,
                        severity: Some(DiagnosticSeverity::WARNING),
                        source: Some("fastex".to_string()),
                        message: "Repeated entry".to_string(),
                        ..Diagnostic::default()
                    },
                };
                diagnostic.related_information = url(earlier.path).map(|uri| {
                    let location = Location::new(uri, earlier.range(original.key_span.clone()));
                    vec![DiagnosticRelatedInformation {
                        location,
                        message: "the first entry with this key".to_string(),
                    }]
                });
                if database.open {
                    out.add(database.path, diagnostic);
                }
            }
        }
    }

    /// The keys the last run did not find although their entries are there now: added
    /// since or, if any entry is `broken`, out of its reach behind a syntax error.
    fn keys_out_of_reach(&self, broken: bool) -> HashSet<Cow<'_, str>> {
        let mut found: HashSet<_> =
            self.databases.iter().flat_map(|d| &d.entries).map(|e| normal(self.program, &e.key)).collect();
        if !broken {
            for entry in self.databases.iter().flat_map(|d| &d.then) {
                found.remove(&normal(self.program, &entry.key));
            }
        }
        found
    }
}

/// The calls in the document that wrote certain lines.
struct Calls<'a> {
    cx: &'a Context<'a>,
    index: &'a Index,
    sites: HashMap<u64, Vec<(PathBuf, Site)>>,
    /// The calls that built a name ending in the name of a database with `\csname`.
    built: HashMap<&'a str, Vec<Site>>,
    /// How far the engine had read when it had obeyed what it read up to a position.
    ends: HashMap<Pos, Pos>,
    docs: RefCell<HashMap<u32, Option<Rc<Doc>>>>,
}

/// Where a call in the document did something.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Site {
    /// Behind the command.
    call: Pos,
    /// How far the engine had read then, when that is known: commands that look for more
    /// arguments act only when they have read past the last one.
    reached: Pos,
}

impl Site {
    fn of(site: Pos, last_call: Option<Pos>) -> Site {
        let call = last_call.filter(|call| call.file == site.file && *call <= site).unwrap_or(site);
        Site { call, reached: site }
    }
}

/// Whether `place` is in the user's own text rather than in a file TeX or BibTeX wrote.
fn own(index: &Index, place: Pos) -> bool {
    index.analysis.is_document(place.file) && index.analysis.file(place.file).is_some_and(is_tex)
}

/// The source of a call: the command and what follows it.
struct Call {
    doc: Rc<Doc>,
    command: (Place, Place),
    end: Place,
    /// The parts between commas of its brace groups, in order.
    items: Vec<(String, Place, Place)>,
}

impl<'a> Calls<'a> {
    fn new(cx: &'a Context<'a>, index: &'a Index, lines: &HashSet<&str>, databases: &HashSet<&'a str>) -> Calls<'a> {
        let hashes: HashSet<u64> = lines.iter().map(|line| xxhash(line.as_bytes())).collect();
        let analysis = &index.analysis;
        let mut calls = Calls {
            cx,
            index,
            sites: HashMap::new(),
            built: HashMap::new(),
            ends: HashMap::new(),
            docs: RefCell::default(),
        };
        let mut last_call = None;
        for event in &analysis.events {
            match *event {
                Event::Call { site, .. } => last_call = Some(site),
                Event::Write { file, hash, site } if hashes.contains(&hash) => {
                    let Some(site) = calls.in_source(site, last_call) else { continue };
                    calls.sites.entry(hash).or_default().push((PathBuf::from(analysis.string(file)), site));
                    calls.ends.insert(site.reached, site.reached);
                }
                Event::Lookup { name, site, .. } => {
                    let name = analysis.name(name);
                    for &database in databases.iter().filter(|d| name.ends_with(**d)) {
                        let there = calls.built.entry(database).or_default();
                        if own(index, site) && there.last().is_none_or(|last| last.reached != site) {
                            there.push(Site::of(site, last_call));
                            calls.ends.insert(site, site);
                        }
                    }
                }
                _ => {}
            }
        }
        calls.find_ends();
        calls
    }

    /// The call that acted at `site`, or the one that wrote the line `site` is in, if it is
    /// in the user's own text. `last_call` is the last macro read from a file before.
    fn in_source(&self, site: Pos, last_call: Option<Pos>) -> Option<Site> {
        if own(self.index, site) {
            return Some(Site::of(site, last_call));
        }
        self.cx.through_writes(site).filter(|&p| own(self.index, p)).map(|p| Site { call: p, reached: p })
    }

    fn find_ends(&mut self) {
        for event in &self.index.analysis.events {
            if let Event::Lookup { site, end, .. }
            | Event::Open { site, end, .. }
            | Event::Message { site, end, .. }
            | Event::Count { site, end, .. } = *event
                && end.file == site.file
                && let Some(last) = self.ends.get_mut(&site)
            {
                *last = end.max(*last);
            }
        }
    }

    fn sites_of(&self, command: &str, file: Option<&str>) -> Vec<Site> {
        let all = self.sites.get(&xxhash(command.as_bytes())).map_or(&[][..], Vec::as_slice);
        all.iter().filter(|(path, _)| file.is_none_or(|f| path.ends_with(f))).map(|&(_, site)| site).collect()
    }

    fn call(&self, site: Site) -> Option<Call> {
        let read_doc = || self.cx.doc(self.index.analysis.file(site.call.file)?).map(Rc::new);
        let doc = self.docs.borrow_mut().entry(site.call.file).or_insert_with(read_doc).clone()?;
        let index = Some(self.index);
        let at = doc.current(site.call)?;
        let tokens = doc.tokens(index, at.0);
        let command = tokens.iter().rev().find(|t| t.end <= at.1 && token_name(t).is_some());
        let command = command.map_or((at, at), |t| ((at.0, t.start), (at.0, t.end)));
        let reached = self.ends.get(&site.reached).copied().unwrap_or(site.reached);
        let read = doc.current(reached).filter(|&end| end > at);
        let mut tokens = doc.tokens_between(index, at.0, read.map_or(at.0 + 1, |end| end.0));
        tokens.retain(|t| (t.line, t.tok.start) >= command.1 && read.is_none_or(|end| (t.line, t.tok.end) <= end));
        if read.is_none() {
            tokens.truncate(following_groups(&tokens));
        }
        let end = tokens.last().map_or(command.1, |t| (t.line, t.tok.end));
        Some(Call { items: items_between_commas(&tokens), doc, command, end })
    }

    /// Where the calls at `sites` have `argument`, or the command when it comes from a
    /// macro. A site is listed once for each time its call wrote the argument.
    fn places(&self, sites: &[Site], argument: &str) -> Vec<(PathBuf, Range)> {
        let mut met: HashMap<Site, usize> = HashMap::new();
        let mut places = Vec::new();
        for &site in sites {
            let Some(call) = self.call(site) else { continue };
            let nth = met.entry(site).or_default();
            let mut found = call.items.iter().filter(|(text, ..)| text == argument).map(|&(_, from, to)| (from, to));
            let (from, to) = found.clone().nth(*nth).or_else(|| found.next_back()).unwrap_or(call.command);
            *nth += 1;
            places.push((call.doc.path.clone(), call.doc.range(from, to)));
        }
        places
    }

    /// The command that names the databases, or the database among them that `text` is about.
    fn naming(&self, naming: &[WrittenCommand], text: &str) -> Option<(PathBuf, Range)> {
        let about = |argument: &String| mentions(text, argument);
        let command = naming.iter().find(|c| c.arguments.iter().any(about)).or(naming.first())?;
        let argument = command.arguments.iter().find(|a| about(a));
        let wanted = argument.or(command.arguments.first())?;
        let stem = wanted.strip_suffix(".bib").unwrap_or(wanted);
        let names_it = |call: &Call| call.items.iter().find(|(t, ..)| t == wanted || t == stem).map(|i| (i.1, i.2));
        let written = self.sites_of(&command.text, Some(&command.file)).into_iter();
        let (call, item) =
            written.chain(self.built.get(wanted.as_str()).into_iter().flatten().copied()).find_map(|site| {
                let call = self.call(site)?;
                let item = names_it(&call)?;
                Some((call, item))
            })?;
        let (from, to) = if argument.is_some() { item } else { (call.command.0, call.end) };
        Some((call.doc.path.clone(), call.doc.range(from, to)))
    }
}

/// How many of `tokens` are brace groups, bracketed text and spaces before anything else.
fn following_groups(tokens: &[LineTok]) -> usize {
    let mut depth = 0usize;
    let mut bracket = false;
    let mut taken = 0;
    for (i, t) in tokens.iter().enumerate() {
        match t.tok.kind {
            TokKind::Char { cat: syntax::BEGIN_GROUP, .. } => depth += 1,
            TokKind::Char { cat: syntax::END_GROUP, .. } if depth == 0 => break,
            TokKind::Char { cat: syntax::END_GROUP, .. } => {
                depth -= 1;
                if depth == 0 && !bracket {
                    taken = i + 1;
                }
            }
            _ if depth > 0 => {}
            TokKind::Char { cat: syntax::OTHER, ch: b'[' } => bracket = true,
            TokKind::Char { cat: syntax::OTHER, ch: b']' } => bracket = false,
            TokKind::Char { cat: syntax::SPACE, .. } | TokKind::Comment => {}
            _ if bracket => {}
            _ => break,
        }
    }
    taken
}

/// The parts between commas of every brace group, without the spaces around them, and
/// where they are. Those that hold commands or groups are left out.
fn items_between_commas(tokens: &[LineTok]) -> Vec<(String, Place, Place)> {
    #[derive(Default)]
    struct Item {
        text: Vec<u8>,
        from: Option<Place>,
        to: Place,
        spaces: usize,
        plain: bool,
    }
    let fresh = || Item { plain: true, ..Item::default() };
    let mut open: Vec<Item> = Vec::new();
    let mut found = Vec::new();
    let mut finish = |item: Item| {
        if let (Some(from), true, Ok(text)) = (item.from, item.plain, String::from_utf8(item.text)) {
            found.push((text, from, item.to));
        }
    };
    for t in tokens {
        let innermost = open.last_mut();
        match (&t.tok.kind, innermost) {
            (TokKind::Char { cat: syntax::BEGIN_GROUP, .. }, around) => {
                if let Some(around) = around {
                    around.plain = false;
                }
                open.push(fresh());
            }
            (_, None) | (TokKind::Comment, _) => {}
            (TokKind::Char { cat: syntax::END_GROUP, .. }, _) => finish(open.pop().unwrap_or_default()),
            (TokKind::Char { ch: b',', .. }, Some(item)) => finish(std::mem::replace(item, fresh())),
            (TokKind::Char { cat: syntax::SPACE, .. }, Some(item)) => {
                item.spaces += usize::from(item.from.is_some());
            }
            (TokKind::Char { ch, .. } | TokKind::Active(ch), Some(item)) => {
                item.from.get_or_insert((t.line, t.tok.start));
                item.text.extend(std::iter::repeat_n(b' ', std::mem::take(&mut item.spaces)));
                item.text.push(*ch);
                item.to = (t.line, t.tok.end);
            }
            (TokKind::Cs(_) | TokKind::Invalid, Some(item)) => item.plain = false,
        }
    }
    found.sort_by_key(|&(_, from, _)| from);
    found
}

impl Context<'_> {
    pub(crate) fn bibliography_diagnostics(&self, index: &Index) -> BibliographyDiagnostics {
        let mut out = BibliographyDiagnostics::default();
        let bibliographies = &index.analysis.bibliographies;
        if bibliographies.is_empty() {
            return out;
        }
        let lines: HashSet<&str> = bibliographies
            .iter()
            .flat_map(|b| {
                let commands = b.citations.iter().chain(&b.naming).map(|c| c.text.as_str());
                commands.chain(b.messages.iter().filter_map(|m| m.written.as_deref()))
            })
            .collect();
        let databases = bibliographies.iter().flat_map(|b| &b.naming).flat_map(|c| &c.arguments);
        let databases = databases.map(String::as_str).filter(|name| !name.is_empty()).collect();
        let calls = Calls::new(self, index, &lines, &databases);
        for bibliography in bibliographies {
            self.report(bibliography, &calls, &mut out);
        }
        out
    }

    fn database<'a>(&self, path: &'a Path, text: &Arc<str>) -> Database<'a> {
        let known = self.bibs.iter().find(|b| b.path == path).map(|b| b.text.text.clone());
        let now = known.unwrap_or_else(|| text.clone());
        let then = fastex_bib::items(text);
        let entries = if now == *text { then.clone() } else { fastex_bib::items(&now) };
        let run = Text::new(text.clone());
        let now = Doc::new(path, now, None, None, self.encoding);
        let lines = LineMap::new(&run, &now.text);
        Database { path, open: self.open.contains_key(path), run, then, now, entries, lines }
    }

    fn report(&self, bibliography: &Bibliography, calls: &Calls, out: &mut BibliographyDiagnostics) {
        let Bibliography { program, messages, databases, citations, naming } = bibliography;
        let databases = databases.iter().map(|(path, text)| self.database(path, text)).collect();
        let report = Report { program: *program, messages, databases };
        let broken = report.add_syntax_errors(out);
        report.add_repeated_entries(out);
        let out_of_reach = report.keys_out_of_reach(!broken.is_empty());
        for message in messages {
            match (message.problem, &message.key) {
                (BibliographyProblem::RepeatedEntry, _) => continue,
                (BibliographyProblem::MissingEntry, Some(key)) => {
                    if out_of_reach.contains(&normal(*program, key)) {
                        continue;
                    }
                    let cites = |c: &&WrittenCommand| c.section == message.section && c.arguments.contains(key);
                    let mut seen = HashSet::new();
                    let commands = citations.iter().filter(cites).filter(|c| seen.insert((&c.file, &c.text)));
                    let sites: Vec<Site> = commands.flat_map(|c| calls.sites_of(&c.text, Some(&c.file))).collect();
                    for (path, range) in calls.places(&sites, key) {
                        out.add(&path, reported(*program, message, range));
                        out.missing.entry(path).or_default().push((range, key.clone()));
                    }
                    continue;
                }
                _ if report.is_syntax_error(message) => continue,
                _ => {}
            }
            if let Some((d, entry)) = report.entry(message, &broken) {
                let database = &report.databases[d];
                if database.open
                    && !broken.contains(&(d, entry))
                    && let Some(range) = database.place(*program, entry, message)
                {
                    out.add(database.path, reported(*program, message, range));
                }
            } else if let Some(d) = report.database(message) {
                let database = &report.databases[d];
                if let Some(range) = message.line.and_then(|line| database.current_line(line)).filter(|_| database.open)
                {
                    out.add(database.path, reported(*program, message, range));
                }
            } else if message.key.is_none() {
                let written = message.written.as_deref().map_or(Vec::new(), |line| calls.sites_of(line, None));
                let argument = message.written.as_deref().and_then(|line| {
                    let inside = line.split_once('{')?.1;
                    inside.split([',', '}']).find(|argument| mentions(&message.text, argument))
                });
                let mut places = calls.places(&written, argument.unwrap_or_default());
                if places.is_empty() {
                    places.extend(calls.naming(naming, &message.text));
                }
                for (path, range) in places {
                    out.add(&path, reported(*program, message, range));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotation_marks_are_told_from_apostrophes() {
        assert_eq!(quoted("I'm ignoring knuth's extra \"title\" field"), ["title"]);
        assert_eq!(quoted("can't use both volume and number fields in knuth"), [""; 0]);
        assert_eq!(quoted("Invalid format 'a's b' of date field 'date' - ignoring"), ["a's b", "date"]);
    }

    #[test]
    fn a_word_is_not_found_inside_a_longer_one() {
        assert!(mentions("Citation `knuth' undefined", "knuth"));
        assert!(!mentions("Citation `knuth:84' undefined", "knuth"));
        assert!(!mentions("empty booktitle in x", "title"));
    }

    fn items(text: &str) -> Vec<String> {
        let table = syntax::plain_catcodes();
        let line_tokens = |(i, line): (usize, &str)| {
            let tokens = syntax::tokenize(line.as_bytes(), &[(0, &table)]);
            tokens.into_iter().map(move |tok| LineTok { line: i as u32 + 1, tok })
        };
        let mut tokens: Vec<LineTok> = text.lines().enumerate().flat_map(line_tokens).collect();
        tokens.truncate(following_groups(&tokens));
        items_between_commas(&tokens).into_iter().map(|(text, ..)| text).collect()
    }

    #[test]
    fn arguments_are_split_at_commas() {
        assert_eq!(items("[p.~3]{a, b:c ,% note\n  d_e} and {f}"), ["a", "b:c", "d_e"]);
        assert_eq!(items("{see \\cite{x}, y}{z}"), ["x", "y", "z"]);
        assert_eq!(items(" and {x}"), [""; 0]);
    }
}
