//! The language features, each answered from the engine's record of the last
//! build ([`Index`]) and the documents as they are now. How each is derived is
//! in `docs/language-server.md`.

use std::cell::{Cell, LazyCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, Diagnostic, DiagnosticRelatedInformation,
    DiagnosticSeverity, DocumentHighlight, DocumentLink, DocumentSymbol, Documentation, FoldingRange, FoldingRangeKind,
    Hover, HoverContents, InlayHint, InlayHintKind, InlayHintLabel, InsertTextFormat, Location, MarkupContent,
    MarkupKind, ParameterInformation, ParameterLabel, Position, Range, SemanticToken, SignatureHelp,
    SignatureInformation, SymbolInformation, SymbolKind, TextEdit, Url, WorkspaceEdit,
};

use crate::analysis::{
    Event, Index, MeaningInfo, MeaningKind, MessageKind, NameId, OpenKind, OpenedFile, Origin, Pos, is_tex, names_file,
};
use crate::arguments::{self, Argument, Params};
use crate::documents::Encoding;
use crate::source::{Doc, Text};
use crate::structure::{NamedAt, OutlineEntry, Step};
use crate::syntax::{self, Group, LineTok, Tok, TokKind};
use crate::trials::{IMAGE_EXTENSIONS, Learnt, NotYet};

/// Where the text of an argument is written.
#[derive(Default)]
struct Occurrences {
    written: Vec<Location>,
    /// Those in the calls that wrote the lines which defined the name.
    definitions: Vec<Location>,
    /// The first call that builds the same name from other text.
    elsewhere: Option<Pos>,
}

/// How often a pattern `prefix + argument + suffix` was built, how often the
/// name was defined then, and from which arguments.
#[derive(Default)]
struct PatternUse<'a> {
    seen: usize,
    defined: usize,
    arguments: HashSet<&'a str>,
}

/// The semantic token types this server reports, in the order of the legend.
pub const TOKEN_TYPES: &[&str] =
    &["macro", "keyword", "variable", "number", "type", "comment", "operator", "parameter", "string", "function"];

/// How many lines around the cursor are tokenised to find the group it is in.
const CONTEXT_LINES: u32 = 30;

/// The parts of the document around a command that are searched for what it ran.
const PARTS_SEARCHED: usize = 3;

/// How far the macros that a definition uses are followed, the definition itself included.
const DEFINITION_LEVELS_SEARCHED: usize = 6;
const DEFINITIONS_SEARCHED: usize = 200;

/// How many of the names built from an argument a hover shows.
const HOVERED_NAMES: usize = 2;

/// How many lines after a command its arguments may end.
const ARGUMENT_LINES: u32 = 20;

/// A `.bib` file of the workspace and its entries.
pub struct BibFile {
    pub path: PathBuf,
    pub text: Text,
    pub entries: Vec<fastex_bib::Entry>,
}

/// What the client can show.
#[derive(Clone, Copy, Debug)]
pub struct Client {
    pub encoding: Encoding,
    /// Completions may be snippets.
    pub snippets: bool,
    /// Hovers may hold images.
    pub images: bool,
    /// The label of a parameter may be its place in the label of the signature.
    pub label_offsets: bool,
}

/// The documents read for requests since the last edit or build.
#[derive(Default)]
pub struct DocCache {
    docs: RefCell<HashMap<PathBuf, Rc<Doc>>>,
    /// Those from before, of which the next ones take over the tokens.
    before: RefCell<HashMap<PathBuf, Rc<Doc>>>,
}

impl DocCache {
    pub fn clear(&self) {
        let outdated = std::mem::take(&mut *self.docs.borrow_mut());
        self.before.borrow_mut().extend(outdated.into_iter().filter(|(_, doc)| doc.has_tokens()));
    }
}

/// Everything a request can look at.
pub struct Context<'a> {
    pub index: Option<&'a Index>,
    pub open: &'a HashMap<PathBuf, Arc<str>>,
    pub client: Client,
    pub bibs: &'a [BibFile],
    pub docs: &'a DocCache,
    /// A trial that has not ended and that would tell more for the request.
    pub awaited: Cell<Option<NotYet>>,
}

pub(crate) fn url(path: &Path) -> Option<Url> {
    Url::from_file_path(path).ok()
}

fn escape_markdown(text: &str) -> String {
    text.replace('`', "\u{2019}")
}

/// The name of a token as the analysis spells it.
pub(crate) fn token_name(tok: &Tok) -> Option<String> {
    match &tok.kind {
        TokKind::Cs(name) => Some(name.clone()),
        TokKind::Active(c) => Some(format!("\0{}", *c as char)),
        _ => None,
    }
}

fn display_name(name: &str) -> String {
    match name.strip_prefix('\0') {
        Some(active) => active.to_string(),
        None => format!("\\{name}"),
    }
}

/// How deep below the document's directory files are looked for.
const DIRECTORY_DEPTH: usize = 3;

/// The files in `dir` and its directories, without hidden ones.
pub(crate) fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                files.push(path);
            } else if depth < DIRECTORY_DEPTH && !entry.file_name().to_string_lossy().starts_with('.') {
                stack.push((path, depth + 1));
            }
        }
    }
    files
}

/// How a document in `dir` names `path`, or `None` when it lies elsewhere.
fn relative_name(path: &Path, dir: &Path, with_extension: bool) -> Option<String> {
    let relative = path.strip_prefix(dir).ok()?;
    let name = if with_extension { relative.to_path_buf() } else { relative.with_extension("") };
    Some(name.to_string_lossy().into_owned())
}

/// The argument being typed: from its start, or the last comma before the
/// cursor, on.
struct TypedItem {
    line: u32,
    start: u32,
    cursor: u32,
    prefix: String,
    /// The line from the cursor to the next comma or to the end of the argument.
    rest: String,
    /// The argument ends there with a brace.
    closed: bool,
}

impl TypedItem {
    /// `None` when what was typed so far cannot be the start of a name.
    fn at(doc: &Doc, group: &Group, line: u32, column: u32) -> Option<TypedItem> {
        let text = doc.text.line(line);
        let from = if group.open.0 == line { group.open.1 } else { 0 };
        let before = text.get(from as usize..column as usize)?;
        let item = before.rfind(',').map_or(0, |comma| comma + 1);
        let start = item + before[item..].len() - before[item..].trim_start().len();
        let prefix = &before[start..];
        if prefix.contains(['\\', '{', '}', '%']) {
            return None;
        }
        let after = &text[column as usize..];
        let end = after.find([',', '\\', '{', '}', '%']).unwrap_or(after.len());
        Some(TypedItem {
            line,
            start: from + start as u32,
            cursor: column,
            prefix: prefix.to_string(),
            rest: after[..end].to_string(),
            closed: after[end..].starts_with('}'),
        })
    }

    /// Where the text that `name` replaces ends: at the end of the item when it
    /// is `name` already, and otherwise at that of the word the cursor is in.
    fn end_for(&self, name: &str) -> u32 {
        let whole = self.rest.trim_end();
        let is_name = name.strip_prefix(self.prefix.as_str()) == Some(whole);
        let word = self.rest.find(char::is_whitespace).unwrap_or(self.rest.len());
        self.cursor + if is_name { whole.len() } else { word } as u32
    }

    /// Whether a brace that ends the argument follows the text `name` replaces.
    fn closed_after(&self, name: &str) -> bool {
        self.closed && self.end_for(name) == self.cursor + self.rest.len() as u32
    }

    fn edit(&self, doc: &Doc, name: &str) -> CompletionTextEdit {
        let range = doc.range((self.line, self.start), (self.line, self.end_for(name)));
        CompletionTextEdit::Edit(TextEdit::new(range, name.to_string()))
    }
}

/// `group` without the blanks around its text.
fn trimmed(doc: &Doc, group: &Group) -> Group {
    let start = doc.text.offset(group.open.0, group.open.1);
    let end = doc.text.offset(group.close.0, group.close.1).max(start);
    trimmed_span(doc, start, end)
}

fn trimmed_span(doc: &Doc, start: usize, end: usize) -> Group {
    let text = &doc.text.text[start..end];
    let from = start + text.len() - text.trim_start().len();
    let to = (start + text.trim_end().len()).max(from);
    Group { open: doc.text.at(from), close: doc.text.at(to), text: doc.text.text[from..to].to_string() }
}

/// The items of `group` as a comma-separated list, without the blanks around each.
fn items_of(doc: &Doc, group: &Group) -> Vec<Group> {
    let start = doc.text.offset(group.open.0, group.open.1);
    let end = doc.text.offset(group.close.0, group.close.1).max(start);
    let mut from = start;
    let mut out = Vec::new();
    for (comma, _) in doc.text.text[start..end].match_indices(',').chain([(end - start, "")]) {
        out.push(trimmed_span(doc, from, start + comma));
        from = (start + comma + 1).min(end);
    }
    out
}

/// The item of `group` as a comma-separated list that the cursor is in.
fn item_at(doc: &Doc, group: &Group, line: u32, column: u32) -> Group {
    let mut items = items_of(doc, group);
    let i = items.iter().position(|item| (line, column) <= item.close).unwrap_or(items.len() - 1);
    items.swap_remove(i)
}

/// `text` as it stands in a snippet for itself.
fn snippet_text(text: &str) -> String {
    text.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}")
}

/// What the cursor is on.
enum Target {
    Token { tok: Tok, name: String },
    Argument { group: Group },
    Nothing,
}

impl<'a> Context<'a> {
    pub fn text_of(&self, path: &Path) -> Option<Arc<str>> {
        if let Some(t) = self.open.get(path) {
            return Some(t.clone());
        }
        if let Some(t) = self.index.and_then(|i| i.analysis.sources.get(path)) {
            return Some(t.clone());
        }
        std::fs::read(path).ok().map(|b| Arc::from(String::from_utf8_lossy(&b).as_ref()))
    }

    pub fn doc(&self, path: &Path) -> Option<Rc<Doc>> {
        if let Some(known) = self.docs.docs.borrow().get(path) {
            return Some(known.clone());
        }
        let current = self.text_of(path)?;
        let file = self.index.and_then(|i| i.file_id(path));
        let built = self.index.zip(file).and_then(|(i, f)| i.text(f));
        let mut doc = Doc::new(path, current, built, file, self.client.encoding);
        if let Some(before) = self.docs.before.borrow_mut().remove(path) {
            doc = doc.after(&before);
        }
        let doc = Rc::new(doc);
        self.docs.docs.borrow_mut().insert(path.to_path_buf(), doc.clone());
        Some(doc)
    }

    /// Whether `path` is written by the user: not by the build, nor by another run of TeX.
    fn is_source(&self, path: &Path) -> bool {
        is_tex(path) && !self.index.is_some_and(|i| i.written_files.contains(path))
    }

    fn location(&self, pos: Pos, to: Option<Pos>) -> Option<Location> {
        let index = self.index?;
        let path = index.analysis.file(pos.file)?;
        let doc = self.doc(path)?;
        let from = doc.current(pos)?;
        let to = to.and_then(|t| doc.current(t)).unwrap_or(from);
        Some(Location::new(url(path)?, doc.range(from, to)))
    }

    /// The tokens near `line` and the groups they form.
    fn context(&self, doc: &Doc, line: u32) -> (Vec<LineTok>, Vec<Group>) {
        let from = line.saturating_sub(CONTEXT_LINES).max(1);
        let to = line + CONTEXT_LINES;
        let toks = doc.tokens_between(self.index, from, to);
        let groups = syntax::groups(&toks, &doc.text);
        (toks, groups)
    }

    fn target(&self, doc: &Doc, line: u32, column: u32) -> Target {
        let toks = doc.tokens(self.index, line);
        let named = |t: &&Tok| token_name(t).is_some();
        let on = toks.iter().filter(named).find(|t| t.start <= column && column < t.end);
        let after = || toks.iter().filter(named).find(|t| t.end == column);
        if let Some(tok) = on.or_else(after) {
            return Target::Token { name: token_name(tok).unwrap_or_default(), tok: tok.clone() };
        }
        let (_, groups) = self.context(doc, line);
        let here = (line, column);
        let innermost = groups
            .into_iter()
            .filter(|g| g.open <= here && here <= g.close)
            .min_by_key(|g| (g.close.0 - g.open.0, g.text.len()));
        match innermost.or_else(|| unclosed_group(doc.text.line(line), &toks, line, column)) {
            Some(group) => Target::Argument { group },
            None => Target::Nothing,
        }
    }

    /// The meaning of `name` in force at `time` and where it was assigned.
    fn meaning_at(&self, name: NameId, time: u32) -> Option<(Origin, &MeaningInfo)> {
        let index = self.index?;
        let origin = index.origin_at(name, time);
        Some((origin, index.meaning_of(name, origin)?))
    }

    /// Where an assignment was made, followed through a file the build wrote to
    /// the `\write` that wrote the line.
    fn definition_site(&self, origin: Origin, name: NameId) -> Option<Location> {
        let index = self.index?;
        match origin {
            Origin::Assigned(assignment) => {
                let site = index.site_of(origin)?;
                let call = index.call_before(assignment.time).filter(|c| c.file == site.file);
                match index.written_from(site) {
                    Some(origin) => self.name_location(origin, None, index.analysis.name(name)),
                    None => self.name_location(site, call, index.analysis.name(name)),
                }
            }
            Origin::Initial => {
                let (path, line, column) = index.analysis.initial_sites.get(&name)?;
                let doc = self.doc(path)?;
                let (from, to) = name_span(doc.text.line(*line), *column, index.analysis.name(name));
                Some(Location::new(url(path)?, doc.range((*line, from), (*line, to))))
            }
            Origin::Undefined => None,
        }
    }

    fn name_location(&self, site: Pos, call: Option<Pos>, name: &str) -> Option<Location> {
        let index = self.index?;
        let path = index.analysis.file(site.file)?;
        let doc = self.doc(path)?;
        let (line, column) = doc.current(site)?;
        let call = call.and_then(|c| doc.current(c));
        let (from, to) = self
            .defined_token(&doc, (line, column), call, name)
            .map(|t| (t.start, t.end))
            .unwrap_or_else(|| name_span(doc.text.line(line), column, name));
        Some(Location::new(url(path)?, doc.range((line, from), (line, to))))
    }

    /// The token that names what an assignment defined: the name read just
    /// before its site after a control sequence (as in `\\def\\name`), or the
    /// first token of the call it was made in, or of that call's first brace
    /// group (as in `\\newcommand{\\name}`). `call` is that call's site.
    fn defined_token(&self, doc: &Doc, site: (u32, u32), call: Option<(u32, u32)>, name: &str) -> Option<Tok> {
        let named = |t: &Tok| token_name(t).as_deref() == Some(name);
        let toks = doc.tokens(self.index, site.0);
        if let Some(i) = toks.iter().position(|t| t.end == site.1 && named(t)) {
            let before = toks[..i].iter().rev().find(|t| !t.is_char(syntax::SPACE));
            if before.is_some_and(|t| matches!(t.kind, TokKind::Cs(_))) {
                return Some(toks[i].clone());
            }
        }
        let (line, column) = call?;
        let toks = doc.tokens(self.index, line);
        let mut after = toks.iter().filter(|t| t.start >= column && !t.is_char(syntax::SPACE));
        let first = after.next()?;
        let candidate = if first.is_char(syntax::BEGIN_GROUP) { after.next()? } else { first };
        named(candidate).then(|| candidate.clone())
    }

    /// The names that calls around `group` built from its text, or wrote lines
    /// that defined them, each with the entry that says so, the ones closest to
    /// the text first. A call the build did not see is taken to build the name
    /// that calls of its command build.
    fn argument_lookups(&self, doc: &Doc, group: &Group) -> Vec<(NameId, u32)> {
        let Some(index) = self.index else { return Vec::new() };
        let Some(command) = self.command_token_before(doc, group) else { return Vec::new() };
        let text = group.text.trim();
        let call = doc.file.zip(doc.map.to_built(command.line)).map(|(file, line)| Pos {
            file,
            line,
            column: command.tok.end,
        });
        let mut found: Vec<(usize, NameId, u32)> = call
            .into_iter()
            .flat_map(|call| index.uses_at(call))
            .filter(|u| &*u.argument == text)
            .map(|u| (u.prefix.len() + u.suffix.len(), u.name, u.event))
            .collect();
        if found.is_empty() {
            found = self.names_written_with(doc, group);
        }
        if found.is_empty()
            && !text.is_empty()
            && let Some(command) = token_name(&command.tok).and_then(|c| index.name_id(&c))
            && let Some(time) = doc.time(index, group.open.0, group.open.1)
            && let Ok(learnt) = self.learnt(command, time, doc, group).inspect_err(|&not_yet| {
                let mut names = (0..).zip(&index.analysis.names);
                if names.any(|(id, name)| name.contains(text) && index.is_defined_for(id, time)) {
                    self.awaited.set(Some(not_yet));
                }
            })
            && let Some((prefix, suffix)) = self.name_pattern(command, time, learnt.as_deref())
            && let Some(name) = index.name_id(&format!("{prefix}{text}{suffix}"))
            && index.is_defined_for(name, time)
        {
            found.push((0, name, time));
        }
        found.sort_unstable();
        let mut seen = HashSet::new();
        found.retain(|&(_, name, _)| seen.insert(name));
        found.into_iter().map(|(_, name, event)| (name, event)).collect()
    }

    /// The names assigned by reading a line that was written with the text of `group`, and
    /// taken from there: the converse of finding the argument of the call that wrote it.
    fn names_written_with(&self, doc: &Doc, group: &Group) -> Vec<(usize, NameId, u32)> {
        let Some(index) = self.index else { return Vec::new() };
        let group = trimmed(doc, group);
        let written_here = |name: NameId| {
            let writers = index.written_assignments(name).iter().filter(|w| Some(w.file) == doc.file);
            writers.filter_map(|&writer| doc.current(writer)).any(|from| {
                self.argument_of_writer(doc, from, &group.text)
                    .is_some_and(|g| (g.open, g.close) == (group.open, group.close))
            })
        };
        let names = index.assigned_from_argument(&group.text).iter().filter(|&&(name, _)| written_here(name));
        names.map(|&(name, time)| (index.analysis.name(name).len() - group.text.len(), name, time)).collect()
    }

    /// The part of the brace group at the cursor that names something: all of
    /// it, or the item of a comma-separated list the cursor is on when the call
    /// built nothing from the whole.
    fn argument_at(&self, doc: &Doc, group: Group, line: u32, column: u32) -> (Group, Vec<(NameId, u32)>) {
        let whole = self.argument_lookups(doc, &group);
        if whole.is_empty() && group.text.contains(',') {
            let item = item_at(doc, &group, line, column);
            let names = self.argument_lookups(doc, &item);
            return (item, names);
        }
        (trimmed(doc, &group), whole)
    }

    fn bib_entry(&self, key: &str) -> Option<(&BibFile, &fastex_bib::Entry)> {
        self.bibs.iter().find_map(|f| f.entries.iter().find(|e| e.key == key).map(|e| (f, e)))
    }

    fn bib_location(&self, file: &BibFile, entry: &fastex_bib::Entry) -> Option<Location> {
        let from = file.text.at(entry.key_span.start);
        let to = file.text.at(entry.key_span.end);
        let doc = Doc::new(&file.path, file.text.text.clone(), None, None, self.client.encoding);
        Some(Location::new(url(&file.path)?, doc.range(from, to)))
    }

    pub fn definition(&self, path: &Path, position: Position) -> Vec<Location> {
        let Some(doc) = self.doc(path) else { return Vec::new() };
        let (line, column) = doc.at(position);
        let Some(index) = self.index else { return Vec::new() };
        match self.target(&doc, line, column) {
            Target::Token { tok, name } => {
                let Some(id) = index.name_id(&name) else { return Vec::new() };
                let Some(time) = doc.time(index, line, tok.end) else { return Vec::new() };
                let Some((origin, _)) = self.meaning_at(id, time) else { return Vec::new() };
                self.definition_site(origin, id).into_iter().collect()
            }
            Target::Argument { group } => {
                let (group, names) = self.argument_at(&doc, group, line, column);
                let origins = names.iter().map(|&(name, event)| (name, self.lookup_origin(name, event)));
                let origins: Vec<(NameId, Origin)> = origins
                    .filter(|&(name, origin)| {
                        let kind = index.meaning_of(name, origin).map(|m| m.kind);
                        kind.is_some_and(|k| !matches!(k, MeaningKind::Relax | MeaningKind::Undefined))
                    })
                    .collect();
                let elsewhere = |l: &Location| {
                    l.range.start.line + 1 != group.open.0 || l.uri.to_file_path().is_ok_and(|p| p != doc.path)
                };
                let by_writes = |&(_, origin): &(NameId, Origin)| {
                    index.site_of(origin).is_some_and(|site| index.written_from(site).is_some())
                };
                let (written, direct): (Vec<_>, Vec<_>) = origins.iter().partition(|o| by_writes(o));
                let located = |(name, origin): (NameId, Origin)| self.definition_with(origin, name, &group.text);
                let entry = self.bib_entry(group.text.trim()).and_then(|(file, entry)| self.bib_location(file, entry));
                let written: Vec<Location> = written.into_iter().filter_map(located).collect();
                let direct: Vec<Location> = direct.into_iter().filter_map(located).collect();
                let mut preferred =
                    written.iter().filter(|l| elsewhere(l)).chain(&entry).chain(direct.iter().filter(|l| elsewhere(l)));
                if let Some(found) = preferred.next() {
                    return vec![found.clone()];
                }
                let opened = self.opened_by(&doc, &group).into_iter();
                let databases = self.bibs.iter().map(|b| b.path.clone()).filter(|p| names_file(&group.text, p));
                let opened = opened.chain(databases).filter_map(|p| {
                    Some(Location::new(url(&p)?, Range::new(Position::new(0, 0), Position::new(0, 0))))
                });
                let on_disk = |l: &Location| l.uri.to_file_path().is_ok_and(|p| p.exists());
                let assigned = origins.iter().filter_map(|&(name, origin)| self.definition_site(origin, name));
                opened.chain(written).chain(direct).chain(assigned).find(on_disk).into_iter().collect()
            }
            Target::Nothing => Vec::new(),
        }
    }

    /// Where the document's own source assigned `name`, built from the argument
    /// `text`: the token that names it, or the command given `text` by the call
    /// that assigned it or wrote the line that did.
    fn definition_with(&self, origin: Origin, name: NameId, text: &str) -> Option<Location> {
        let index = self.index?;
        let Origin::Assigned(assignment) = origin else { return None };
        let site = index.site_of(origin)?;
        let call = match index.written_from(site) {
            Some(writer) => writer,
            None => {
                if let Some((line, token)) = self.document_names(assignment.time, site, name) {
                    let path = index.analysis.file(site.file)?;
                    return Some(Location::new(
                        url(path)?,
                        self.doc(path)?.range((line, token.start), (line, token.end)),
                    ));
                }
                index.call_before(assignment.time)?
            }
        };
        let path =
            index.analysis.file(call.file).filter(|p| p.starts_with(&index.analysis.dir) && self.is_source(p))?;
        let doc = self.doc(path)?;
        let group = self.argument_of_writer(&doc, doc.current(call)?, text)?;
        let command = self.command_token_before(&doc, &group)?;
        let start = (command.line, command.tok.start);
        Some(Location::new(url(path)?, doc.range(start, (command.line, command.tok.end))))
    }

    /// As [`Context::argument_with`] for a call that wrote a line. One without
    /// arguments read the text it wrote from the source, so the line is searched.
    /// One that began or ended a part of the document may have collected the part and
    /// run the commands inside it at once, so the parts around it are searched next,
    /// for an argument of a command that did not look the name up.
    fn argument_of_writer(&self, doc: &Doc, from: (u32, u32), text: &str) -> Option<Group> {
        let line = ((from.0, 0), (from.0, u32::MAX));
        let own = if self.arguments_end(doc, from.0, from.1) == from {
            self.argument_with(doc, line.0, Some(line.1), text)
        } else {
            self.argument_with(doc, from, None, text)
        };
        if own.is_some() {
            return own;
        }
        let index = self.index?;
        let uses = index.uses_of_argument.get(text).into_iter().flatten();
        let readers: HashSet<&str> =
            uses.map(|&i| index.analysis.name(index.argument_uses[i as usize].command)).collect();
        let mut parts: Vec<((u32, u32), (u32, u32))> = self
            .groups_of(doc)
            .iter()
            .filter_map(|&(site, a, at)| Some((doc.current(site).or(doc.current(a))?, doc.current(at)?)))
            .filter(|&(start, end)| start <= from && from <= end)
            .collect();
        let site = doc.file.zip(doc.map.to_built(from.0)).map(|(file, line)| Pos { file, line, column: from.1 });
        let reached = site.and_then(|site| doc.current(*index.structure().reach.get(&site)?));
        parts.extend(reached.map(|end| (from, end)));
        parts.sort_by_key(|&(start, end)| (end.0 - start.0, start));
        parts.dedup();
        parts.truncate(PARTS_SEARCHED);
        parts.insert(0, line);
        parts.into_iter().find_map(|(start, end)| {
            let toks = doc.tokens_between(self.index, start.0, end.0);
            let holds = |g: &Group| g.open >= start && g.close <= end && g.text.trim() == text;
            let written = |g: &Group| self.command_before(doc, g).is_some_and(|c| !readers.contains(c.as_str()));
            syntax::groups(&toks, &doc.text).iter().find(|g| holds(g) && written(g)).map(|g| trimmed(doc, g))
        })
    }

    /// The first brace group, or item of one, that is `text` among the arguments
    /// of the call at `from`, which end at `to` or after its last brace group.
    fn argument_with(&self, doc: &Doc, from: (u32, u32), to: Option<(u32, u32)>, text: &str) -> Option<Group> {
        let to = to.unwrap_or_else(|| self.arguments_end(doc, from.0, from.1));
        let toks = doc.tokens_between(self.index, from.0, to.0);
        let within = |g: &&Group| g.open >= (from.0, from.1.saturating_sub(1)) && g.close <= to;
        syntax::groups(&toks, &doc.text).iter().filter(within).find_map(|g| {
            let whole = trimmed(doc, g);
            if whole.text == text { Some(whole) } else { items_of(doc, g).into_iter().find(|i| i.text == text) }
        })
    }

    /// The assignment in force for `name` when entry `event` looked it up or
    /// assigned it, or, where that came first, at the end of the run.
    fn lookup_origin(&self, name: NameId, event: u32) -> Origin {
        let Some(index) = self.index else { return Origin::Undefined };
        match index.origin_at(name, event + 1) {
            Origin::Undefined => index.origin_at(name, index.analysis.end()),
            origin => origin,
        }
    }

    /// The files named by `group` that the call it is an argument of opened.
    fn opened_by(&self, doc: &Doc, group: &Group) -> Vec<PathBuf> {
        let (Some(index), Some(file)) = (self.index, doc.file) else { return Vec::new() };
        let Some(command) = self.command_token_before(doc, group) else { return Vec::new() };
        let Some(line) = doc.map.to_built(command.line) else { return Vec::new() };
        let opened = index.files_of_call.get(&Pos { file, line, column: command.tok.end });
        opened.into_iter().flatten().filter(|p| names_file(&group.text, p)).cloned().collect()
    }

    pub fn hover(&self, path: &Path, position: Position) -> Option<Hover> {
        let doc = self.doc(path)?;
        let (line, column) = doc.at(position);
        if doc.path.extension().is_some_and(|e| e == "bib") {
            return self.bib_hover(&doc, line, column);
        }
        let index = self.index?;
        let mut parts: Vec<String> = Vec::new();
        let mut range = None;
        match self.target(&doc, line, column) {
            Target::Token { tok, name } => {
                range = Some(doc.range((line, tok.start), (line, tok.end)));
                let id = index.name_id(&name);
                let time = doc.time(index, line, tok.end)?;
                match id.and_then(|id| self.meaning_at(id, time)) {
                    Some((origin, meaning)) => {
                        parts.push(format!("```tex\n{}={}\n```", display_name(&name), meaning.text));
                        if let Some(loc) = self.definition_site(origin, id.unwrap()) {
                            parts.push(format!("Assigned at {}", describe_location(&loc)));
                        }
                    }
                    None => parts.push(format!("```tex\n{}=undefined\n```", display_name(&name))),
                }
                let end = self.arguments_end(&doc, line, tok.end);
                if let Some(text) = self.typeset_between(&doc, (line, tok.end), end) {
                    parts.push(format!("Typeset: {}", escape_markdown(&text)));
                }
            }
            Target::Argument { group } => {
                let braces = (group.open, group.close);
                let (group, names) = self.argument_at(&doc, group, line, column);
                let named = (group.open, group.close);
                let (from, to) = if (named.0..=named.1).contains(&(line, column)) { named } else { braces };
                range = Some(doc.range(from, to));
                for &(name, event) in &names {
                    if parts.len() == HOVERED_NAMES {
                        break;
                    }
                    let meaning = index.meaning_of(name, self.lookup_origin(name, event));
                    if let Some(meaning) = meaning.filter(|m| m.kind != MeaningKind::Relax) {
                        parts.push(format!(
                            "```tex\n{}={}\n```",
                            display_name(index.analysis.name(name)),
                            meaning.text
                        ));
                    }
                }
                if let Some((_, entry)) = self.bib_entry(group.text.trim()) {
                    parts.push(bib_markdown(entry));
                }
                if let Some(command) = self.command_token_before(&doc, &group)
                    && let Some(text) =
                        self.typeset_between(&doc, (command.line, command.tok.end), (group.close.0, group.close.1 + 1))
                {
                    parts.push(format!("Typeset: {}", escape_markdown(&text)));
                }
            }
            Target::Nothing => {}
        }
        if self.client.images
            && let Some((from, to)) = self.formula_at(&doc, line, column)
            && let Some(svg) = self.svg(&doc, from, to)
        {
            parts.push(format!("![formula](data:image/svg+xml;base64,{})", base64(svg.as_bytes())));
        }
        if parts.is_empty() {
            return None;
        }
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: parts.join("\n\n") }),
            range,
        })
    }

    fn bib_hover(&self, doc: &Doc, line: u32, column: u32) -> Option<Hover> {
        let offset = doc.text.offset(line, column);
        let file = self.bibs.iter().find(|b| b.path == doc.path)?;
        let entry = file.entries.iter().find(|e| e.span.contains(&offset))?;
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: bib_markdown(entry) }),
            range: None,
        })
    }

    /// Where the brace groups and bracketed runs right after `column` of `line` end.
    fn arguments_end(&self, doc: &Doc, line: u32, column: u32) -> (u32, u32) {
        let toks = doc.tokens_between(self.index, line, line + ARGUMENT_LINES);
        let (mut depth, mut brackets) = (0, 0);
        let mut end = (line, column);
        for t in toks.iter().filter(|t| (t.line, t.tok.start) >= (line, column)) {
            match &t.tok.kind {
                TokKind::Char { cat: syntax::BEGIN_GROUP, .. } => depth += 1,
                TokKind::Char { cat: syntax::END_GROUP, .. } if depth > 0 => depth -= 1,
                _ if depth > 0 => continue,
                TokKind::Char { cat: syntax::OTHER, ch: b'[' } => brackets += 1,
                TokKind::Char { cat: syntax::OTHER, ch: b']' } if brackets > 0 => brackets -= 1,
                TokKind::Char { cat: syntax::SPACE, .. } | TokKind::Comment => continue,
                _ if brackets > 0 => continue,
                _ => break,
            }
            if depth == 0 && brackets == 0 {
                end = (t.line, t.tok.end);
            }
        }
        end
    }

    /// What material from `from` to `to` of `doc` typeset.
    fn typeset_between(&self, doc: &Doc, from: (u32, u32), to: (u32, u32)) -> Option<String> {
        let index = self.index?;
        let typeset = index.analysis.typeset.as_ref()?;
        let from = (doc.map.to_built(from.0)?, from.1);
        let to = (doc.map.to_built(to.0)?, to.1);
        let text = typeset.text_in(&doc.path, from, to)?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.chars().take(200).collect())
    }

    /// The formula around a position, as built positions.
    fn formula_at(&self, doc: &Doc, line: u32, column: u32) -> Option<(Pos, Pos)> {
        let index = self.index?;
        let file = doc.file?;
        let here = (doc.map.to_built(line)?, column);
        let mut start: Option<Pos> = None;
        for (entering, at) in index.math_shifts() {
            if entering {
                start = Some(at);
            } else if let Some(s) = start.take()
                && s.file == file
                && at.file == file
                && (s.line, s.column.saturating_sub(2)) <= here
                && here <= (at.line, at.column)
            {
                return Some((s, at));
            }
        }
        None
    }

    fn svg(&self, doc: &Doc, from: Pos, to: Pos) -> Option<String> {
        let index = self.index?;
        let typeset = index.analysis.typeset.as_ref()?;
        typeset.svg_of(&doc.path, (from.line, from.column.saturating_sub(2)), (to.line, to.column.saturating_sub(1)))
    }

    pub fn signature_help(&self, path: &Path, position: Position) -> Option<SignatureHelp> {
        let index = self.index?;
        let doc = self.doc(path)?;
        let (line, column) = doc.at(position);
        let lines: Vec<(u32, Rc<[Tok]>)> =
            (line.saturating_sub(CONTEXT_LINES).max(1)..=line).map(|n| (n, doc.tokens(self.index, n))).collect();
        let time = doc.time(index, line, column);
        let table = time.and_then(|t| index.catcodes_at(t)).map_or_else(syntax::plain_catcodes, |table| **table);
        let is_letter = |c: char| u8::try_from(c).is_ok_and(|c| table[c as usize] == syntax::LETTER);
        for items in arguments::before(&lines, column, is_letter).iter().rev() {
            let Some(argument) = arguments::argument_at_end(items, |call| self.params_of(&doc, call)) else {
                continue;
            };
            let Argument { call, params, index } = argument;
            let command = display_name(&token_name(&call.tok)?);
            let label = format!("{command}{}", params.text);
            let parameters = self.parameters_in(&label, command.len(), params.delimiters.len());
            return Some(SignatureHelp {
                signatures: vec![SignatureInformation {
                    label,
                    documentation: None,
                    parameters: Some(parameters),
                    active_parameter: Some(index as u32),
                }],
                active_signature: Some(0),
                active_parameter: Some(index as u32),
            });
        }
        None
    }

    /// The parameters `#1` to `#count` in `label`, which stand from `from` on.
    fn parameters_in(&self, label: &str, mut from: usize, count: usize) -> Vec<ParameterInformation> {
        let place = |n: usize| {
            let name = format!("#{n}");
            let found = label[from..].find(&name).filter(|_| self.client.label_offsets);
            let label = match found {
                Some(i) => {
                    let start = label[..from + i].encode_utf16().count();
                    from += i + name.len();
                    ParameterLabel::LabelOffsets([start as u32, (start + name.len()) as u32])
                }
                None => ParameterLabel::Simple(name),
            };
            ParameterInformation { label, documentation: None }
        };
        (1..=count).map(place).collect()
    }

    /// The parameter text of the macro that `call` is there, if it has parameters. A macro
    /// whose body is another one with nothing but `\relax` before it has the parameters of
    /// that. `\DeclareRobustCommand` makes such macros, from `\protect` and the command proper.
    fn params_of(&self, doc: &Doc, call: &LineTok) -> Option<&Params> {
        let index = self.index?;
        let mut name = index.name_id(&token_name(&call.tok)?)?;
        let time = doc.time(index, call.line, call.tok.start)?;
        let does_nothing = |&n: &NameId| self.meaning_at(n, time).is_some_and(|(_, m)| m.kind == MeaningKind::Relax);
        let mut passed = Vec::new();
        while !passed.contains(&name) {
            passed.push(name);
            let (_, meaning) = self.meaning_at(name, time)?;
            let params = meaning.params.as_ref()?;
            if !params.delimiters.is_empty() {
                return Some(params);
            }
            let (&last, before) = meaning.refs.split_last()?;
            if !meaning.only_refs || !before.iter().all(does_nothing) {
                return None;
            }
            name = last;
        }
        None
    }

    /// What to offer at `position`. [`NotYet`] when that depends on a trial that has not
    /// ended.
    pub fn completion(&self, path: &Path, position: Position) -> Result<Vec<CompletionItem>, NotYet> {
        let Some(doc) = self.doc(path) else { return Ok(Vec::new()) };
        let (line, column) = doc.at(position);
        let toks = doc.tokens(self.index, line);
        let at_cs = toks.iter().find(|t| t.start < column && column <= t.end && matches!(t.kind, TokKind::Cs(_)));
        if let Some(tok) = at_cs {
            let prefix = match &tok.kind {
                TokKind::Cs(name) => {
                    let typed = (column - tok.start - 1) as usize;
                    name.char_indices().nth(typed).map_or(name.as_str(), |(i, _)| &name[..i]).to_string()
                }
                _ => String::new(),
            };
            let is_word = matches!(&tok.kind, TokKind::Cs(name) if name.chars().all(char::is_alphanumeric));
            let end = if is_word { tok.end } else { column };
            let replace = doc.range((line, tok.start), (line, end));
            return Ok(self.complete_names(&doc, line, tok.start, &prefix, replace));
        }
        match self.target(&doc, line, column) {
            Target::Argument { group } => self.complete_argument(&doc, &group, line, column),
            _ => Ok(Vec::new()),
        }
    }

    fn complete_names(&self, doc: &Doc, line: u32, column: u32, prefix: &str, replace: Range) -> Vec<CompletionItem> {
        let Some(index) = self.index else { return Vec::new() };
        let Some(time) = doc.time(index, line, column) else { return Vec::new() };
        let table = index.catcodes_at(time).map_or_else(syntax::plain_catcodes, |table| **table);
        let math = index.in_math(time);
        let calls = &index.call_modes;
        let mut items = Vec::new();
        for (name, origin) in index.defined_at(time) {
            let text = index.analysis.name(name);
            if text.starts_with('\0') || !text.starts_with(prefix) || text.chars().any(char::is_control) {
                continue;
            }
            let letters = text.bytes().all(|b| table[b as usize] == syntax::LETTER);
            if text.chars().count() > 1 && !letters {
                continue;
            }
            let Some(meaning) = index.meaning_of(name, origin) else { continue };
            let only_math = meaning.math_only || calls.get(&name).is_some_and(|&(m, n)| m > 0 && n == 0);
            let label = format!("\\{text}");
            let snippet = meaning.params.as_ref().filter(|p| self.client.snippets && p.are_undelimited());
            let (insert, format) = match snippet {
                Some(p) => {
                    let args: String = (1..=p.delimiters.len()).map(|n| format!("{{${n}}}")).collect();
                    (format!("\\{text}{args}"), InsertTextFormat::SNIPPET)
                }
                None => (label.clone(), InsertTextFormat::PLAIN_TEXT),
            };
            items.push(CompletionItem {
                label: label.clone(),
                kind: Some(completion_kind(meaning)),
                detail: Some(meaning.text.chars().take(120).collect()),
                sort_text: Some(format!("{}{text}", u8::from(only_math != math && only_math))),
                filter_text: Some(label),
                insert_text_format: Some(format),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(replace, insert))),
                ..CompletionItem::default()
            });
        }
        items.sort_by(|a, b| a.sort_text.cmp(&b.sort_text));
        items
    }

    /// How the calls of `command` built names from their arguments, and every
    /// other call from the same arguments.
    fn patterns_of(&self, command: NameId) -> BTreeMap<(NameId, &str, &str), PatternUse<'_>> {
        let mut patterns: BTreeMap<(NameId, &str, &str), PatternUse> = BTreeMap::new();
        let Some(index) = self.index else { return patterns };
        for a in index.arguments_of.get(&command).into_iter().flatten() {
            for &i in index.uses_of_argument.get(a).map_or(&[][..], |v| &v[..]) {
                let u = &index.argument_uses[i as usize];
                let entry = patterns.entry((u.command, &u.prefix, &u.suffix)).or_default();
                entry.seen += 1;
                entry.defined += usize::from(u.defined);
                entry.arguments.insert(&u.argument);
            }
        }
        patterns
    }

    /// The pattern by which `command` builds the name of something defined: the one
    /// its calls built for most of their arguments, unless a trial of it built others or,
    /// when most of its calls built none, one that a trial of it built or else the nearest
    /// one in its definition.
    fn name_pattern(&self, command: NameId, time: u32, learnt: Option<&Learnt>) -> Option<(String, String)> {
        let of_calls = self.pattern_of_calls(command, time).map(|(pattern, _)| pattern);
        match learnt.filter(|l| l.conclusive || l.knows_argument()) {
            Some(learnt) => {
                let in_trial = |(prefix, suffix): &(String, String)| {
                    learnt.patterns.iter().any(|(p, s)| (&**p, &**s) == (prefix, suffix))
                };
                of_calls.filter(in_trial).or_else(|| self.pattern_of_trial(learnt, time))
            }
            None => of_calls.or_else(|| self.pattern_of_definition(command, time)),
        }
    }

    /// The pattern `command`'s calls built for most of their arguments, and whether that is
    /// certain. A single short argument can be part of a name by chance, as `s` is of
    /// `bfseries`: it takes a second argument, the argument itself as the name, or names of
    /// the pattern that the document defined.
    fn pattern_of_calls(&self, command: NameId, time: u32) -> Option<((String, String), bool)> {
        let calls = self.index?.sites_of(command).len();
        let patterns = self.patterns_of(command);
        let built = patterns
            .iter()
            .filter(|&(&(c, _, _), u)| c == command && u.defined * 2 >= u.seen && u.defined > 0)
            .max_by_key(|&(&(_, p, s), u)| (u.arguments.len(), usize::MAX - p.len() - s.len()));
        let (&(_, prefix, suffix), used) = built.filter(|(_, u)| u.seen * 2 >= calls)?;
        let pattern = (prefix.to_string(), suffix.to_string());
        let is_name = prefix.is_empty() && suffix.is_empty();
        let certain = used.arguments.len() > 1 || is_name || self.document_assigned(&pattern, time);
        Some((pattern, certain))
    }

    /// The first pattern the trial of a command built by which the document defined
    /// names or, except for citations, by which anything did.
    fn pattern_of_trial(&self, learnt: &Learnt, time: u32) -> Option<(String, String)> {
        let index = self.index?;
        let patterns: Vec<(String, String)> =
            learnt.patterns.iter().map(|(p, s)| (p.to_string(), s.to_string())).collect();
        let exists = |(prefix, suffix): &(String, String)| {
            let long_enough = |n: &str| n.len() > prefix.len() + suffix.len() && n.ends_with(suffix.as_str());
            index.names_with_prefix(prefix).any(|(n, id)| long_enough(n) && index.is_defined_for(id, time))
        };
        let by_document = patterns.iter().position(|p| self.document_assigned(p, time));
        let chosen = by_document.or_else(|| patterns.iter().position(|p| !learnt.cites && exists(p)))?;
        patterns.into_iter().nth(chosen)
    }

    fn pattern_of_definition(&self, command: NameId, time: u32) -> Option<(String, String)> {
        let index = self.index?;
        let unknown = index.sites_of(command).iter().all(|&site| index.lacks_argument(site));
        let patterns = self.patterns_of(command);
        let seen = |(p, s): &(String, String)| patterns.contains_key(&(command, p.as_str(), s.as_str()));
        let mut possible = self.patterns_in_definition(command, time);
        possible.retain(|pattern| unknown || seen(pattern));
        let used = possible.iter().position(|pattern| self.document_assigned(pattern, time)).unwrap_or(0);
        (used < possible.len()).then(|| possible.swap_remove(used))
    }

    /// Whether the document defined names of this pattern.
    fn document_assigned(&self, (prefix, suffix): &(String, String), time: u32) -> bool {
        self.index.is_some_and(|index| {
            index
                .names_with_prefix(prefix)
                .filter(|(n, id)| {
                    n.len() > prefix.len() + suffix.len()
                        && n.ends_with(suffix.as_str())
                        && !index.assigned_in_library.contains(id)
                })
                .any(|(_, id)| index.is_defined_for(id, time))
        })
    }

    fn complete_argument(
        &self,
        doc: &Doc,
        group: &Group,
        line: u32,
        column: u32,
    ) -> Result<Vec<CompletionItem>, NotYet> {
        let Some(index) = self.index else { return Ok(Vec::new()) };
        let Some(command) = self.command_before(doc, group) else { return Ok(Vec::new()) };
        let Some(command) = index.name_id(&command) else { return Ok(Vec::new()) };
        let Some(time) = doc.time(index, line, column) else { return Ok(Vec::new()) };
        let Some(typed) = TypedItem::at(doc, group, line, column) else { return Ok(Vec::new()) };
        let arguments: Vec<&str> = index.arguments_seen(command);
        let mut out: Vec<CompletionItem> = Vec::new();
        let learnt = self.learnt(command, time, doc, group).inspect_err(|&not_yet| self.awaited.set(Some(not_yet)))?;
        let opens = |l: &Arc<Learnt>| !l.files.is_empty() || l.names_databases;
        if !index.opened_files.contains_key(&command)
            && !learnt.as_ref().is_some_and(opens)
            && let Some(pattern) = self.name_pattern(command, time, learnt.as_deref())
        {
            let mut found = self.names_like(command, &pattern, &arguments, time);
            found.extend(self.names_not_built(&pattern));
            found.sort();
            found.dedup();
            let end = index
                .closing_commands
                .get(&command)
                .map(|&end| index.analysis.name(end))
                .filter(|end| self.client.snippets && !self.is_closed(doc, command, end));
            for x in found {
                let mut item = CompletionItem {
                    label: x.clone(),
                    kind: Some(CompletionItemKind::REFERENCE),
                    text_edit: Some(typed.edit(doc, &x)),
                    ..CompletionItem::default()
                };
                if let Some(end) = &end {
                    let mut range = doc.range((line, typed.start), (line, typed.end_for(&x)));
                    range.end.character += u32::from(typed.closed_after(&x));
                    let text = format!("{0}}}\n\t$0\n\\\\{end}{{{0}}}", snippet_text(&x));
                    item.filter_text = Some(x);
                    item.insert_text_format = Some(InsertTextFormat::SNIPPET);
                    item.text_edit = Some(CompletionTextEdit::Edit(TextEdit::new(range, text)));
                }
                out.push(item);
            }
        }
        let keys: HashSet<&str> = self.bibs.iter().flat_map(|b| b.entries.iter().map(|e| e.key.as_str())).collect();
        let names_entries =
            |arguments: &[&str]| arguments.iter().any(|a| a.split(',').any(|k| keys.contains(k.trim())));
        let kin = || self.called_commands_like(command, time);
        if names_entries(&arguments)
            || learnt.as_ref().is_some_and(|l| l.cites)
            || !keys.is_empty()
                && arguments.is_empty()
                && kin().iter().any(|&c| names_entries(&index.arguments_seen(c)))
        {
            out.retain(|i| !keys.contains(i.label.as_str()));
            let mut offered = HashSet::new();
            for e in self.bibs.iter().flat_map(|b| &b.entries) {
                if offered.insert(&e.key) {
                    out.push(CompletionItem {
                        label: e.key.clone(),
                        kind: Some(CompletionItemKind::REFERENCE),
                        detail: Some(bib_summary(e)),
                        documentation: Some(Documentation::MarkupContent(MarkupContent {
                            kind: MarkupKind::Markdown,
                            value: bib_markdown(e),
                        })),
                        filter_text: Some(format!("{} {}", e.key, bib_summary(e))),
                        text_edit: Some(typed.edit(doc, &e.key)),
                        ..CompletionItem::default()
                    });
                }
            }
        }
        out.extend(self.complete_files(command, doc, &typed, learnt.as_deref()));
        Ok(out)
    }

    /// What a trial shows of `command`, or `None` unless `group` is its first argument
    /// and its calls do not say for certain what kind of argument that is.
    fn learnt(&self, command: NameId, time: u32, doc: &Doc, group: &Group) -> Result<Option<Arc<Learnt>>, NotYet> {
        let Some(index) = self.index else { return Ok(None) };
        if index.opened_files.contains_key(&command)
            || self.pattern_of_calls(command, time).is_some_and(|(_, certain)| certain)
        {
            return Ok(None);
        }
        let Some(token) = self.command_token_before(doc, group) else { return Ok(None) };
        let between = doc.tokens_between(self.index, token.line, group.open.0);
        let earlier = between.iter().any(|t| {
            t.tok.is_char(syntax::BEGIN_GROUP)
                && (token.line, token.tok.end) <= (t.line, t.tok.start)
                && (t.line, t.tok.end) < group.open
        });
        if earlier {
            return Ok(None);
        }
        index.known(command, index.origin_at(command, time))
    }

    /// The names defined at `time` that `pattern` makes, without its affixes:
    /// those the document assigned if all those seen in calls of `command` were,
    /// and those that every other call given one of its arguments could build.
    fn names_like(
        &self,
        command: NameId,
        (prefix, suffix): &(String, String),
        arguments: &[&str],
        time: u32,
    ) -> Vec<String> {
        let Some(index) = self.index else { return Vec::new() };
        let name_of = |x: &str| index.name_id(&format!("{prefix}{x}{suffix}"));
        let defined = |id: &NameId| index.is_defined_for(*id, time);
        let by_document = |id: &NameId| !index.assigned_in_library.contains(id);
        let by_writes = |id: &NameId| index.assigned_by_writes.contains(id);
        let at_letter = index.catcodes_at(time).is_some_and(|t| t[b'@' as usize] == syntax::LETTER);
        let internal = |x: &str, id: &NameId| x.contains('@') && !at_letter && !by_document(id);
        let candidates: Vec<(&str, NameId)> = index
            .names_with_prefix(prefix)
            .filter_map(|(n, id)| Some((n.strip_prefix(prefix.as_str())?.strip_suffix(suffix.as_str())?, id)))
            .filter(|(x, id)| !x.trim().is_empty() && !x.contains(char::is_control) && defined(id) && !internal(x, id))
            .collect();
        let observed: Vec<NameId> = arguments.iter().filter_map(|a| name_of(a)).filter(defined).collect();
        let all = |holds: &dyn Fn(&NameId) -> bool| {
            if observed.is_empty() { candidates.iter().any(|(_, id)| holds(id)) } else { observed.iter().all(holds) }
        };
        let (writes_only, document_only) = (all(&by_writes), all(&by_document));
        let mut found: Vec<&str> = candidates
            .iter()
            .filter(|(_, id)| (!writes_only || by_writes(id)) && (!document_only || by_document(id)))
            .map(|&(x, _)| x)
            .collect();
        let built: Vec<&str> =
            arguments.iter().filter(|a| name_of(a).is_some_and(|id| defined(&id))).copied().collect();
        let closing = index.closing_commands.get(&command);
        let mut filters: Vec<(&str, &str)> = self
            .patterns_of(command)
            .iter()
            .filter(|&(&(c, _, _), u)| {
                let covered = built.iter().filter(|a| u.arguments.contains(*a)).count();
                if closing == Some(&c) {
                    2 * covered >= built.len() && 10 * u.defined >= 9 * u.seen
                } else {
                    covered.max(3) == built.len() && u.defined == u.seen
                }
            })
            .map(|(&(_, p, s), _)| (p, s))
            .filter(|&(p, s)| (p, s) != (prefix, suffix))
            .collect();
        filters.sort_by_key(|&(p, s)| (p.len() + s.len(), p, s));
        filters.dedup();
        for (p, s) in filters {
            let fitting: HashSet<&str> = index
                .names_with_prefix(p)
                .filter_map(|(n, id)| Some((n.strip_prefix(p)?.strip_suffix(s)?, id)))
                .filter(|&(_, id)| index.is_defined_for(id, time))
                .map(|(x, _)| x)
                .collect();
            let kept: Vec<&str> = found.iter().filter(|x| fitting.contains(*x) || built.contains(x)).copied().collect();
            if kept.iter().any(|x| !arguments.contains(x)) {
                found = kept;
            }
        }
        found.into_iter().map(str::to_string).collect()
    }

    /// What calls typed since the build are about to define under `pattern`:
    /// the arguments of commands whose calls wrote the lines that defined names
    /// of that pattern.
    fn names_not_built(&self, (prefix, suffix): &(String, String)) -> Vec<String> {
        let Some(index) = self.index else { return Vec::new() };
        let writers: HashSet<&str> = index
            .argument_uses
            .iter()
            .filter(|u| u.written && *u.prefix == **prefix && *u.suffix == **suffix)
            .map(|u| index.analysis.name(u.command))
            .collect();
        if writers.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for path in self.document_files() {
            let Some(doc) = self.doc(&path) else { continue };
            for line in (1..=doc.text.lines()).filter(|&n| doc.map.to_built(n).is_none()) {
                let toks = doc.tokens(self.index, line);
                for (i, _) in toks.iter().enumerate().filter(|(_, t)| t.cs().is_some_and(|c| writers.contains(c))) {
                    let Some(open) = toks.get(i + 1).filter(|t| t.is_char(syntax::BEGIN_GROUP)) else { continue };
                    let Some(close) = toks[i + 2..].iter().find(|t| t.is_char(syntax::END_GROUP)) else { continue };
                    let name = doc.text.line(line)[open.end as usize..close.start as usize].trim();
                    if !name.is_empty() {
                        out.push(name.to_string());
                    }
                }
            }
        }
        out
    }

    /// Whether everything calls of `command` in `doc` begin has an end already:
    /// it holds as many calls of `end`.
    fn is_closed(&self, doc: &Doc, command: NameId, end: &str) -> bool {
        let Some(index) = self.index else { return true };
        let begin = index.analysis.name(command);
        let mut open = 0i64;
        for line in 1..=doc.text.lines() {
            let text = doc.text.line(line);
            if !text.contains(begin) && !text.contains(end) {
                continue;
            }
            for tok in doc.tokens(self.index, line).iter() {
                match tok.cs() {
                    Some(name) if name == begin => open += 1,
                    Some(name) if name == end => open -= 1,
                    _ => {}
                }
            }
        }
        open <= 0
    }

    /// What `command`'s definition and those of the macros it uses build with `\csname`
    /// around one of their parameters, as (prefix, suffix), nearest first.
    fn patterns_in_definition(&self, command: NameId, time: u32) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut level = vec![command];
        for _ in 0..DEFINITION_LEVELS_SEARCHED {
            let mut next = Vec::new();
            for name in level {
                if !seen.insert(name) || seen.len() > DEFINITIONS_SEARCHED {
                    continue;
                }
                let Some((_, meaning)) = self.meaning_at(name, time) else { continue };
                for (prefix, suffix) in &meaning.csname_patterns {
                    let pattern = (prefix.to_string(), suffix.to_string());
                    if !(pattern.0.is_empty() && pattern.1.is_empty()) && !out.contains(&pattern) {
                        out.push(pattern);
                    }
                }
                next.extend(meaning.refs.iter().copied());
            }
            level = next;
        }
        out
    }

    /// Files like the ones `command`'s calls opened by name: those of the
    /// document's directory and, where the calls opened files of TeX's library,
    /// those there with the same extension. When only a trial shows what files the
    /// command opens, those of the library are left out for the root document's own
    /// extension.
    fn complete_files(
        &self,
        command: NameId,
        doc: &Doc,
        typed: &TypedItem,
        learnt: Option<&Learnt>,
    ) -> Vec<CompletionItem> {
        let Some(index) = self.index else { return Vec::new() };
        let mut names: BTreeSet<String> = BTreeSet::new();
        if self.names_databases(command) || learnt.is_some_and(|l| l.names_databases) {
            names.extend(self.bibs.iter().filter_map(|b| relative_name(&b.path, &index.analysis.dir, false)));
        }
        let looked_for = learnt.map(|l| &l.files).filter(|files| !files.is_empty());
        if let Some(opened) = index.opened_files.get(&command).or(looked_for) {
            for path in files_below(&index.analysis.dir) {
                let extension = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
                let alike = opened.iter().find(|f| {
                    f.extension == extension || f.kind == OpenKind::Image && IMAGE_EXTENSIONS.contains(&&*extension)
                });
                if let Some(file) = alike.filter(|_| self.is_source(&path)) {
                    names.extend(relative_name(&path, &index.analysis.dir, file.extension_given));
                }
            }
            if let Some(library) = &index.analysis.library {
                let source = index.analysis.main.extension().map(|e| e.to_string_lossy());
                let from_library = |f: &&OpenedFile| {
                    f.library && (looked_for.is_none() || Some(f.extension.as_str()) != source.as_deref())
                };
                for file in opened.iter().filter(from_library) {
                    let suffix = if file.extension_given { format!(".{}", file.extension) } else { String::new() };
                    let of_library = library.names(&file.extension);
                    let wanted = of_library.iter().filter(|n| n.starts_with(typed.prefix.as_str()));
                    names.extend(wanted.map(|n| format!("{n}{suffix}")));
                }
            }
        }
        names
            .into_iter()
            .map(|name| CompletionItem {
                kind: Some(CompletionItemKind::FILE),
                text_edit: Some(typed.edit(doc, &name)),
                label: name,
                ..CompletionItem::default()
            })
            .collect()
    }

    /// The commands the document calls whose definitions name mostly the same
    /// control sequences as that of `command`: variants defined in one way.
    fn called_commands_like(&self, command: NameId, time: u32) -> Vec<NameId> {
        let Some(index) = self.index else { return Vec::new() };
        let named = |c: NameId| -> HashSet<NameId> {
            self.meaning_at(c, time).map_or(HashSet::new(), |(_, m)| m.refs.iter().copied().collect())
        };
        let own = named(command);
        let alike = |c: NameId| {
            let other = named(c);
            let shared = own.intersection(&other).count();
            shared > 1 && 2 * shared >= own.union(&other).count()
        };
        index.arguments_of.keys().copied().filter(|&c| c != command && alike(c)).collect()
    }

    /// Whether `command` was given the name of a `.bib` file.
    fn names_databases(&self, command: NameId) -> bool {
        let Some(index) = self.index else { return false };
        index.arguments_given(command).any(|a| self.bibs.iter().any(|b| names_file(&a, &b.path)))
    }

    /// The control sequence whose argument `group` is or is an item of: the nearest
    /// one before the brace that opens the argument, with only brace groups, spaces
    /// and bracketed runs of other characters in between.
    fn command_before(&self, doc: &Doc, group: &Group) -> Option<String> {
        self.command_token_before(doc, group).and_then(|t| token_name(&t.tok))
    }

    fn command_token_before(&self, doc: &Doc, group: &Group) -> Option<LineTok> {
        let from = group.open.0.saturating_sub(5).max(1);
        let toks = doc.tokens_between(self.index, from, group.open.0);
        let mut before = toks.iter().rev().skip_while(|t| (t.line, t.tok.end) > group.open);
        let mut depth = 0;
        before.find(|t| match t.tok.kind {
            TokKind::Char { cat: syntax::BEGIN_GROUP, .. } if depth == 0 => true,
            TokKind::Char { cat: syntax::BEGIN_GROUP, .. } => {
                depth -= 1;
                false
            }
            TokKind::Char { cat: syntax::END_GROUP, .. } => {
                depth += 1;
                false
            }
            _ => false,
        })?;
        let mut opener: Option<u8> = None;
        for t in before {
            match (&t.tok.kind, opener) {
                (TokKind::Char { cat: syntax::END_GROUP, .. }, _) => depth += 1,
                (TokKind::Char { cat: syntax::BEGIN_GROUP, .. }, _) => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                }
                _ if depth > 0 => {}
                (TokKind::Char { cat: syntax::OTHER, ch }, Some(open)) if *ch == open => opener = None,
                (_, Some(_)) => {}
                (TokKind::Char { cat: syntax::SPACE, .. }, None) => {}
                (TokKind::Char { cat: syntax::OTHER, ch }, None) => {
                    opener = Some(match ch {
                        b']' => b'[',
                        b')' => b'(',
                        b'>' => b'<',
                        other => *other,
                    })
                }
                (TokKind::Cs(_) | TokKind::Active(_), None) => return Some(t.clone()),
                _ => return None,
            }
        }
        None
    }

    pub fn references(&self, path: &Path, position: Position, include_declaration: bool) -> Vec<Location> {
        let Some(doc) = self.doc(path) else { return Vec::new() };
        let (line, column) = doc.at(position);
        match self.target(&doc, line, column) {
            Target::Token { name, .. } => {
                let mut out = self.token_occurrences(&name);
                let written: HashSet<(Url, u32)> = out.iter().map(|l| (l.uri.clone(), l.range.start.line)).collect();
                out.extend(
                    self.lookup_calls(std::slice::from_ref(&name))
                        .into_iter()
                        .filter(|l| !written.contains(&(l.uri.clone(), l.range.start.line))),
                );
                if !include_declaration && let Some(def) = self.definition(path, position).first() {
                    out.retain(|l| l != def);
                }
                dedup_locations(out)
            }
            Target::Argument { group } => {
                let (group, names) = self.argument_at(&doc, group, line, column);
                let found = self.argument_occurrences(&self.closest_names(&names), &group.text);
                let mut out = found.written;
                if !include_declaration {
                    out.retain(|l| !found.definitions.contains(l));
                } else if out.is_empty() {
                    out.extend(self.definition(path, position));
                }
                dedup_locations(out)
            }
            Target::Nothing => Vec::new(),
        }
    }

    /// The document files: those the build read in its directory, and open ones.
    fn document_files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self.open.keys().filter(|p| self.is_source(p)).cloned().collect();
        if let Some(index) = self.index {
            files.extend(index.analysis.sources.keys().filter(|p| self.is_source(p)).cloned());
        }
        files.sort();
        files.dedup();
        files
    }

    fn token_occurrences(&self, name: &str) -> Vec<Location> {
        let mut out = Vec::new();
        for path in self.document_files() {
            let Some(doc) = self.doc(&path) else { continue };
            let Some(u) = url(&path) else { continue };
            for line in 1..=doc.text.lines() {
                if !doc.text.line(line).contains(name.trim_start_matches('\0')) {
                    continue;
                }
                for tok in doc.tokens(self.index, line).iter() {
                    if token_name(tok).as_deref() == Some(name) {
                        out.push(Location::new(u.clone(), doc.range((line, tok.start), (line, tok.end))));
                    }
                }
            }
        }
        out
    }

    /// The calls that built one of `names` with `\csname`, at their sites.
    fn lookup_calls(&self, names: &[String]) -> Vec<Location> {
        let Some(index) = self.index else { return Vec::new() };
        let lookups = names.iter().filter_map(|n| index.name_id(n)).flat_map(|id| index.lookups_of(id));
        lookups
            .filter(|l| index.analysis.is_document(l.site.file))
            .filter_map(|l| self.location(l.site, Some(l.end)))
            .collect()
    }

    /// Of the names built from one argument, those with the shortest affixes
    /// that stand for something: what the argument names.
    fn closest_names(&self, names: &[(NameId, u32)]) -> Vec<NameId> {
        let Some(index) = self.index else { return Vec::new() };
        let end = index.analysis.end();
        let defined = names.iter().find(|&&(name, _)| index.is_defined(name, end));
        defined.or(names.first()).map(|&(name, _)| name).into_iter().collect()
    }

    /// Where `text` is written, as a brace group or an item of one, in the calls
    /// that built one of `names` or wrote the lines that defined it.
    fn argument_occurrences(&self, names: &[NameId], text: &str) -> Occurrences {
        let mut out = Occurrences::default();
        let Some(index) = self.index else { return out };
        let mut calls: BTreeMap<Pos, Option<Pos>> = BTreeMap::new();
        let mut writers: HashSet<Pos> = HashSet::new();
        for &name in names {
            writers.extend(index.written_assignments(name));
            let built = index.lookups_of(name).iter().map(|l| (l.site, Some(l.end)));
            let written = index.written_assignments(name).iter().map(|&writer| (writer, None));
            for (site, end) in built.chain(written).filter(|(site, _)| index.analysis.is_document(site.file)) {
                let known = calls.entry(site).or_insert(end);
                *known = end.max(*known);
            }
        }
        for (site, end) in calls {
            let Some(path) = index.analysis.file(site.file) else { continue };
            if !self.is_source(path) {
                out.elsewhere = out.elsewhere.or(end.is_none().then_some(site));
                continue;
            }
            let Some(doc) = self.doc(path) else { continue };
            let Some(from) = doc.current(site) else { continue };
            let to = end.and_then(|end| doc.current(end)).filter(|&to| to > from);
            let holding = match end {
                Some(_) => self.argument_with(&doc, from, to, text),
                None => self.argument_of_writer(&doc, from, text),
            };
            match holding.zip(url(path)) {
                Some((g, u)) => {
                    let location = Location::new(u, doc.range(g.open, g.close));
                    if writers.contains(&site) {
                        out.definitions.push(location.clone());
                    }
                    out.written.push(location);
                }
                None => out.elsewhere = out.elsewhere.or(Some(site)),
            }
        }
        out
    }

    pub fn highlights(&self, path: &Path, position: Position) -> Vec<DocumentHighlight> {
        let Some(u) = url(path) else { return Vec::new() };
        self.references(path, position, true)
            .into_iter()
            .filter(|l| l.uri == u)
            .map(|l| DocumentHighlight { range: l.range, kind: None })
            .collect()
    }

    /// The range rename would change, or why it cannot.
    pub fn prepare_rename(&self, path: &Path, position: Position) -> Result<Range, String> {
        let doc = self.doc(path).ok_or("the document is not open")?;
        let (line, column) = doc.at(position);
        let index = self.index.ok_or("no build has finished yet")?;
        match self.target(&doc, line, column) {
            Target::Token { tok, name } => {
                let id = index.name_id(&name).ok_or("this control sequence was never defined")?;
                self.renamable(id)?;
                Ok(doc.range((line, tok.start + 1), (line, tok.end)))
            }
            Target::Argument { group } => {
                let (group, names) = self.argument_at(&doc, group, line, column);
                self.renamable_argument(&names, &group.text)?;
                Ok(doc.range(group.open, group.close))
            }
            Target::Nothing => Err("nothing to rename here".to_string()),
        }
    }

    /// The places a rename of the argument `text` changes, or why it cannot be renamed.
    fn renamable_argument(&self, names: &[(NameId, u32)], text: &str) -> Result<Vec<Location>, String> {
        let index = self.index.ok_or("no build has finished yet")?;
        let closest = self.closest_names(names);
        if closest.is_empty() || text.is_empty() {
            return Err("no command built a name from this argument".to_string());
        }
        if closest.iter().any(|n| index.assigned_in_library.contains(n)) {
            return Err("only names the document itself defines can be renamed".to_string());
        }
        let occurrences = self.argument_occurrences(&closest, text);
        if let Some(site) = occurrences.elsewhere {
            let path = index.analysis.file(site.file).map(|p| p.display().to_string()).unwrap_or_default();
            return Err(format!(
                "the call at {path}:{} builds this name from other text, so renaming it cannot be done safely",
                site.line
            ));
        }
        Ok(occurrences.written)
    }

    fn renamable(&self, name: NameId) -> Result<(), String> {
        let index = self.index.ok_or("no build has finished yet")?;
        let written = format!("\\{}", index.analysis.name(name));
        if index.lookups_of(name).iter().any(|l| !self.source_holds(l.site, l.end, &written)) {
            return Err("this name is built with \\csname, so renaming it cannot be done safely".to_string());
        }
        let (time, site) = index
            .first_assignment(name)
            .filter(|&(time, site)| {
                !index.assigned_in_library.contains(&name) && self.document_names(time, site, name).is_some()
            })
            .ok_or("only control sequences the document itself defines can be renamed")?;
        match self.name_built_beside(name, time, site) {
            Some(other) => {
                Err(format!("the call that defines this name builds \\{other} too, which would keep its name"))
            }
            None => Ok(()),
        }
    }

    /// Another name the document uses that the call which defined `name` at `site`, at
    /// run time `time`, built with `\csname` and defined: `\footrue`, for the `\iffoo` of `\newif`.
    fn name_built_beside(&self, name: NameId, time: u32, site: Pos) -> Option<&str> {
        let index = self.index?;
        let during_call = index.during_call(time);
        let assigned: HashSet<NameId> = index
            .analysis
            .events_in(during_call.clone())
            .filter_map(|e| match e {
                Event::Define { name, implicit: false, .. } => Some(name),
                _ => None,
            })
            .collect();
        index.analysis.events_in(during_call).find_map(|e| {
            let Event::Lookup { name: other, site: at, end, .. } = e else { return None };
            let text = index.analysis.name(other);
            (other != name
                && at == site
                && assigned.contains(&other)
                && !self.source_holds(at, end, &format!("\\{text}"))
                && !self.token_occurrences(text).is_empty())
            .then_some(text)
        })
    }

    /// The token in the document that names what the entry at run time `time`, at `site`,
    /// assigned to `name`.
    fn document_names(&self, time: u32, site: Pos, name: NameId) -> Option<(u32, Tok)> {
        let index = self.index?;
        let path = index.analysis.file(site.file).filter(|_| index.analysis.is_document(site.file))?;
        let doc = self.doc(path)?;
        let at = doc.current(site)?;
        let call = index.call_before(time).filter(|c| c.file == site.file).and_then(|c| doc.current(c));
        Some((at.0, self.defined_token(&doc, at, call, index.analysis.name(name))?))
    }

    /// Whether the source of a call, from the start of `site`'s line to `end`,
    /// contains `text`.
    fn source_holds(&self, site: Pos, end: Pos, text: &str) -> bool {
        let Some(index) = self.index else { return false };
        let Some(source) = index.text(site.file) else { return false };
        let to = if end.file == site.file && end >= site { (end.line, end.column) } else { (site.line, u32::MAX) };
        source.between((site.line, 0), to).contains(text)
    }

    pub fn rename(&self, path: &Path, position: Position, new_name: &str) -> Result<WorkspaceEdit, String> {
        self.prepare_rename(path, position)?;
        let doc = self.doc(path).ok_or("the document is not open")?;
        let (line, column) = doc.at(position);
        let new_name = new_name.trim_start_matches('\\');
        let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
        match self.target(&doc, line, column) {
            Target::Token { name, .. } => {
                self.check_new_name(&name, new_name)?;
                for loc in self.token_occurrences(&name) {
                    let mut range = loc.range;
                    range.start.character += 1;
                    changes.entry(loc.uri).or_default().push(TextEdit::new(range, new_name.to_string()));
                }
            }
            Target::Argument { group } => {
                let (group, names) = self.argument_at(&doc, group, line, column);
                let mut locations = self.renamable_argument(&names, &group.text)?;
                self.check_new_argument(&names, &group.text, new_name)?;
                locations.push(Location::new(url(path).ok_or("not a file")?, doc.range(group.open, group.close)));
                for loc in dedup_locations(locations) {
                    changes.entry(loc.uri).or_default().push(TextEdit::new(loc.range, new_name.to_string()));
                }
            }
            Target::Nothing => return Err("nothing to rename here".to_string()),
        }
        Ok(WorkspaceEdit { changes: Some(changes), ..WorkspaceEdit::default() })
    }

    /// Whether calls of `\\old` still work when they are written `\\new`, or why not.
    fn check_new_name(&self, old: &str, new: &str) -> Result<(), String> {
        let letter = |c: char| c.is_ascii_alphabetic() || c == '@' && old.contains('@');
        let letters = |name: &str| !name.is_empty() && name.chars().all(letter);
        if !letters(new) || !letters(old) {
            return Err(format!("\\{old} cannot be renamed to {new:?}: both names must consist of letters"));
        }
        self.is_unused(new).then_some(()).ok_or_else(|| format!("\\{new} is already defined"))
    }

    fn check_new_argument(&self, names: &[(NameId, u32)], old: &str, new: &str) -> Result<(), String> {
        let index = self.index.ok_or("no build has finished yet")?;
        if new.trim() != new || new.is_empty() || new.contains([',', '{', '}', '\\', '%', '#']) {
            return Err(format!("{new:?} cannot be written as an item of a list in braces"));
        }
        let taken = |n: &NameId| !self.is_unused(&index.analysis.name(*n).replacen(old, new, 1));
        if self.closest_names(names).iter().any(taken) { Err(format!("{new} is already defined")) } else { Ok(()) }
    }

    /// Whether `name` means nothing at the end of the run.
    fn is_unused(&self, name: &str) -> bool {
        let Some(index) = self.index else { return true };
        !index.name_id(name).is_some_and(|id| index.is_defined(id, index.analysis.end()))
    }

    pub fn diagnostics(&self) -> HashMap<PathBuf, Vec<Diagnostic>> {
        let mut out: HashMap<PathBuf, Vec<Diagnostic>> = HashMap::new();
        let Some(index) = self.index else { return out };
        let analysis = &index.analysis;
        let bibliographies = self.bibliography_diagnostics(index);
        for (time, e) in index.messages() {
            let Event::Message { kind, text, site, end, stack } = e else { continue };
            if kind == MessageKind::Terminal && !analysis.string(text).to_lowercase().contains("warning") {
                continue;
            }
            let severity = match kind {
                MessageKind::Error | MessageKind::Unsupported => DiagnosticSeverity::ERROR,
                MessageKind::Overfull | MessageKind::Terminal => DiagnosticSeverity::WARNING,
                MessageKind::Underfull => DiagnosticSeverity::INFORMATION,
            };
            let stack = &analysis.record.stacks[stack as usize];
            let (from, to) = if analysis.is_document(site.file) {
                (site, end)
            } else {
                match stack.iter().rev().find(|p| analysis.is_document(p.file)) {
                    Some(&p) => (p, p),
                    None if kind == MessageKind::Error => match index.document_call_before(time) {
                        Some(call) => (call, call),
                        None => continue,
                    },
                    None => continue,
                }
            };
            let from = index.written_from(from).unwrap_or(from);
            let to = if to.file == from.file && to >= from { to } else { from };
            let Some(path) = analysis.file(from.file) else { continue };
            let Some(doc) = self.doc(path) else { continue };
            let Some(start) = doc.current(from) else { continue };
            let finish = doc.current(to).filter(|&f| f >= start).unwrap_or(start);
            let start = if start == finish { (start.0, previous_token_start(&doc, self.index, start)) } else { start };
            let related: Vec<DiagnosticRelatedInformation> = stack
                .iter()
                .filter(|p| !analysis.is_document(p.file))
                .filter_map(|&p| {
                    let loc = self.location(p, None)?;
                    Some(DiagnosticRelatedInformation { location: loc, message: "read from here".to_string() })
                })
                .collect();
            let message = match kind {
                MessageKind::Unsupported => format!("fastex does not implement this yet: {}", analysis.string(text)),
                _ => analysis.string(text).trim().to_string(),
            };
            let range = doc.range(start, finish);
            if message.is_empty() || kind == MessageKind::Terminal && bibliographies.repeats(path, range, &message) {
                continue;
            }
            out.entry(path.to_path_buf()).or_default().push(Diagnostic {
                range,
                severity: Some(severity),
                source: Some("fastex".to_string()),
                message,
                related_information: (!related.is_empty()).then_some(related),
                ..Diagnostic::default()
            });
        }
        for (path, found) in bibliographies.found {
            out.entry(path).or_default().extend(found);
        }
        out
    }

    pub fn semantic_tokens(&self, path: &Path) -> Vec<SemanticToken> {
        let Some(doc) = self.doc(path) else { return Vec::new() };
        let mut out = Vec::new();
        let (mut last_line, mut last_start) = (0u32, 0u32);
        for line in 1..=doc.text.lines() {
            let toks = doc.tokens(self.index, line);
            if toks.is_empty() {
                continue;
            }
            let time = LazyCell::new(|| self.index.and_then(|i| doc.time(i, line, 0)));
            let text = doc.text.line(line);
            for tok in toks.iter() {
                let typ = match &tok.kind {
                    TokKind::Comment => Some(5),
                    TokKind::Char { cat: syntax::MATH_SHIFT, .. } => Some(6),
                    TokKind::Char { cat: syntax::PARAMETER, .. } => Some(7),
                    TokKind::Cs(_) | TokKind::Active(_) => {
                        let name = token_name(tok).unwrap_or_default();
                        let kind = match (self.index, *time) {
                            (Some(index), Some(t)) => {
                                index.name_id(&name).and_then(|id| self.meaning_at(id, t)).map(|(_, m)| m.kind)
                            }
                            _ => None,
                        };
                        Some(match kind {
                            Some(MeaningKind::Macro) => 0,
                            Some(MeaningKind::Primitive) | Some(MeaningKind::Relax) => 1,
                            Some(MeaningKind::Register) => 2,
                            Some(MeaningKind::CharCode) | Some(MeaningKind::Character) => 3,
                            Some(MeaningKind::Font) => 4,
                            _ => 9,
                        })
                    }
                    _ => None,
                };
                let Some(typ) = typ else { continue };
                let start = crate::source::unit_column(text, tok.start, self.client.encoding);
                let end = crate::source::unit_column(text, tok.end, self.client.encoding);
                let l = line - 1;
                let delta_line = l - last_line;
                let delta_start = if delta_line == 0 { start - last_start } else { start };
                out.push(SemanticToken {
                    delta_line,
                    delta_start,
                    length: end - start,
                    token_type: typ,
                    token_modifiers_bitset: 0,
                });
                last_line = l;
                last_start = start;
            }
        }
        out
    }

    /// Groups opened and closed in `doc`, matched by level, as built ranges.
    /// The groups opened and closed over several lines of `doc`: the site of the
    /// command that opened each, and the read positions then and at its end.
    fn groups_of(&self, doc: &Doc) -> &[(Pos, Pos, Pos)] {
        self.index.zip(doc.file).and_then(|(index, file)| index.structure().groups.get(&file)).map_or(&[], |g| &g[..])
    }

    pub fn folding_ranges(&self, path: &Path) -> Vec<FoldingRange> {
        let Some(doc) = self.doc(path) else { return Vec::new() };
        let mut out = Vec::new();
        if doc.path.extension().is_some_and(|e| e == "bib") {
            if let Some(file) = self.bibs.iter().find(|b| b.path == doc.path) {
                for e in &file.entries {
                    let (a, b) = (file.text.at(e.span.start).0, file.text.at(e.span.end).0);
                    if b > a {
                        out.push(fold(a, b, None));
                    }
                }
            }
            return out;
        }
        let mut seen = HashSet::new();
        for &(_, a, at) in self.groups_of(&doc) {
            let (Some(from), Some(to)) = (doc.current(a), doc.current(at)) else { continue };
            if to.0 > from.0 && seen.insert((from.0, to.0)) {
                out.push(fold(from.0, to.0, None));
            }
        }
        for symbol in self.document_symbols(path) {
            let mut stack = vec![symbol];
            while let Some(s) = stack.pop() {
                if s.kind == SymbolKind::MODULE && s.range.end.line > s.range.start.line {
                    out.push(fold(s.range.start.line + 1, s.range.end.line + 1, None));
                }
                stack.extend(s.children.unwrap_or_default());
            }
        }
        let mut comment_start = None;
        for line in 1..=doc.text.lines() + 1 {
            let is_comment = line <= doc.text.lines() && {
                let toks = doc.tokens(self.index, line);
                toks.len() == 1 && toks[0].kind == TokKind::Comment
            };
            match (is_comment, comment_start) {
                (true, None) => comment_start = Some(line),
                (false, Some(s)) => {
                    if line - 1 > s {
                        out.push(fold(s, line - 1, Some(FoldingRangeKind::Comment)));
                    }
                    comment_start = None;
                }
                _ => {}
            }
        }
        out
    }

    pub fn document_links(&self, path: &Path) -> Vec<DocumentLink> {
        let (Some(index), Some(doc)) = (self.index, self.doc(path)) else { return Vec::new() };
        let Some(file) = doc.file else { return Vec::new() };
        let start = Pos { file, line: 0, column: 0 };
        let mut out = Vec::new();
        for (&site, files) in index.files_of_call.range(start..).take_while(|(site, _)| site.file == file) {
            let Some(from) = doc.current(site) else { continue };
            let to = self.arguments_end(&doc, from.0, from.1);
            let groups = syntax::groups(&doc.tokens_between(self.index, from.0, to.0), &doc.text);
            let within = |g: &&Group| g.open >= from && g.close <= to;
            let items: Vec<Group> = groups.iter().filter(within).flat_map(|g| items_of(&doc, g)).collect();
            for target in files {
                if let Some(item) = items.iter().find(|item| names_file(&item.text, target)) {
                    let range = doc.range(item.open, item.close);
                    out.push(DocumentLink { range, target: url(target), tooltip: None, data: None });
                }
            }
        }
        out
    }

    fn entry_title(&self, entry: &OutlineEntry) -> String {
        if !entry.title.is_empty() {
            return entry.title.clone();
        }
        let Some(index) = self.index else { return String::new() };
        let Some(text) = index.text(entry.site.file) else { return String::new() };
        let call = text.between((entry.site.line, 0), (entry.end.line, entry.end.column));
        let groups = syntax::brace_texts(&call);
        let title = groups.last().cloned().unwrap_or_else(|| call.trim().to_string());
        let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if entry.number.is_empty() { title } else { format!("{} {title}", entry.number) }
    }

    pub fn document_symbols(&self, path: &Path) -> Vec<DocumentSymbol> {
        let Some(doc) = self.doc(path) else { return Vec::new() };
        if doc.path.extension().is_some_and(|e| e == "bib") {
            let Some(file) = self.bibs.iter().find(|b| b.path == doc.path) else { return Vec::new() };
            return file
                .entries
                .iter()
                .map(|e| {
                    let range = doc.range(file.text.at(e.span.start), file.text.at(e.span.end));
                    let selection = doc.range(file.text.at(e.key_span.start), file.text.at(e.key_span.end));
                    symbol(e.key.clone(), Some(e.kind.clone()), SymbolKind::FIELD, range, selection, Vec::new())
                })
                .collect();
        }
        let Some(file) = doc.file else { return Vec::new() };
        let mut symbols: Vec<DocumentSymbol> = Vec::new();
        let Some(index) = self.index else { return Vec::new() };
        let outline = index.outline();
        let entries: Vec<&OutlineEntry> = outline.iter().filter(|e| e.site.file == file).collect();
        for (i, entry) in entries.iter().enumerate() {
            let Some(from) = doc.current(entry.site) else { continue };
            let next = entries[i + 1..].iter().find(|n| n.depth <= entry.depth).and_then(|n| doc.current(n.site));
            let last = next.map_or(doc.text.lines(), |n| n.0.saturating_sub(1).max(from.0));
            let to = (last, doc.text.line(last).len() as u32);
            let range = doc.range((from.0, 0), to);
            let selection = doc.range((from.0, 0), from);
            symbols.push(symbol(self.entry_title(entry), None, SymbolKind::MODULE, range, selection, Vec::new()));
        }
        for (from, to) in self.delimited(&doc) {
            let line = doc.text.line(from.0);
            let start = previous_token_start(&doc, self.index, from);
            let name: String = line.get(start as usize..).unwrap_or(line).trim().chars().take(60).collect();
            let selection = doc.range((from.0, start), from);
            let range = Range::new(selection.start, doc.range(to, to).end);
            symbols.push(symbol(name, None, SymbolKind::NAMESPACE, range, selection, Vec::new()));
        }
        symbols.extend(self.definitions_in(&doc));
        nest(symbols)
    }

    /// The parts of `doc` over more than one line that a command begins and
    /// another ends with the same argument, by where the argument's command was
    /// read; in a document without such commands, its groups.
    fn delimited(&self, doc: &Doc) -> Vec<((u32, u32), (u32, u32))> {
        let Some(index) = self.index else { return Vec::new() };
        let mut parts: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
        for &(site, a, at) in self.groups_of(doc) {
            if !index.beginnings.is_empty() && !index.beginnings.contains(&site) {
                continue;
            }
            let (Some(from), Some(to)) = (doc.current(site).or(doc.current(a)), doc.current(at)) else { continue };
            let end = parts.entry(from).or_insert(to);
            *end = to.max(*end);
        }
        parts.into_iter().filter(|(from, to)| from < to).collect()
    }

    fn definitions_in(&self, doc: &Doc) -> Vec<DocumentSymbol> {
        let (Some(index), Some(file)) = (self.index, doc.file) else { return Vec::new() };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for &NamedAt { name, site, call, meaning } in index.structure().assignments.get(&file).into_iter().flatten() {
            if seen.contains(&name) {
                continue;
            }
            let Some(at) = doc.current(site) else { continue };
            let text = index.analysis.name(name);
            let call = call.filter(|c| c.file == file).and_then(|c| doc.current(c));
            let Some(tok) = self.defined_token(doc, at, call, text) else { continue };
            seen.insert(name);
            let (from, to) = (tok.start, tok.end);
            let info = index.analysis.meaning(meaning);
            let kind = match info.kind {
                MeaningKind::Macro => SymbolKind::FUNCTION,
                MeaningKind::Register => SymbolKind::VARIABLE,
                MeaningKind::CharCode => SymbolKind::CONSTANT,
                _ => SymbolKind::KEY,
            };
            let range = doc.range((at.0, from), (at.0, to));
            let detail: String = info.text.chars().take(80).collect();
            out.push(symbol(display_name(text), Some(detail), kind, range, range, Vec::new()));
        }
        out
    }

    pub fn workspace_symbols(&self, query: &str) -> Vec<SymbolInformation> {
        let mut out = Vec::new();
        let query = query.to_lowercase();
        let mut files = self.document_files();
        files.extend(self.bibs.iter().map(|b| b.path.clone()));
        for path in files {
            let Some(u) = url(&path) else { continue };
            let mut stack = self.document_symbols(&path);
            while let Some(s) = stack.pop() {
                if s.name.to_lowercase().contains(&query) {
                    #[allow(deprecated)]
                    out.push(SymbolInformation {
                        name: s.name.clone(),
                        kind: s.kind,
                        tags: None,
                        deprecated: None,
                        location: Location::new(u.clone(), s.selection_range),
                        container_name: None,
                    });
                }
                stack.extend(s.children.unwrap_or_default());
            }
        }
        out
    }

    pub fn inlay_hints(&self, path: &Path, range: Range) -> Vec<InlayHint> {
        let (Some(index), Some(doc)) = (self.index, self.doc(path)) else { return Vec::new() };
        let Some(file) = doc.file else { return Vec::new() };
        let analysis = &index.analysis;
        let mut out = Vec::new();
        let mut placed: HashMap<(u32, u32), Vec<String>> = HashMap::new();
        for &Step { register, value, site, end, .. } in &index.structure().steps {
            if site.file != file || value <= 0 {
                continue;
            }
            let Some(at) = doc.current(site) else { continue };
            if at.0 < range.start.line + 1 || at.0 > range.end.line + 1 {
                continue;
            }
            let name = index.structure().register_names.get(&u32::from(register));
            let name = name.map_or_else(|| format!("\\count{register}"), |&n| display_name(analysis.name(n)));
            let mut label = format!("{name}={value}");
            if let Some(typeset) = &analysis.typeset
                && let Some(page) = typeset.page_of(&doc.path, (site.line, 0), (end.line, end.column))
            {
                label.push_str(&format!(" p.{page}"));
            }
            placed.entry(at).or_default().push(label);
        }
        for ((line, column), labels) in placed {
            out.push(InlayHint {
                position: doc.position(line, column),
                label: InlayHintLabel::String(format!(" {}", labels.join(", "))),
                kind: Some(InlayHintKind::TYPE),
                text_edits: None,
                tooltip: None,
                padding_left: Some(true),
                padding_right: None,
                data: None,
            });
        }
        out.sort_by_key(|h| (h.position.line, h.position.character));
        out
    }
}

/// The brace group being typed at `column`: from the last `{` before it on the
/// line that no `}` closes, to the end of the text after it that is not a
/// space or a brace.
fn unclosed_group(text: &str, toks: &[Tok], line: u32, column: u32) -> Option<Group> {
    let mut open: Vec<u32> = Vec::new();
    for t in toks.iter().filter(|t| t.end <= column) {
        if t.is_char(syntax::BEGIN_GROUP) {
            open.push(t.end);
        } else if t.is_char(syntax::END_GROUP) {
            open.pop();
        }
    }
    let start = *open.last()?;
    let rest = text.get(column as usize..).unwrap_or("");
    let end = column + rest.find(|c: char| c.is_whitespace() || c == '{' || c == '}').unwrap_or(rest.len()) as u32;
    let content = text.get(start as usize..end as usize)?.to_string();
    Some(Group { open: (line, start), close: (line, end), text: content })
}

/// Puts each symbol among the children of the smallest one whose range holds it.
fn nest(mut symbols: Vec<DocumentSymbol>) -> Vec<DocumentSymbol> {
    symbols.sort_by_key(|s| (s.range.start, std::cmp::Reverse(s.range.end)));
    let mut roots: Vec<DocumentSymbol> = Vec::new();
    let mut stack: Vec<DocumentSymbol> = Vec::new();
    for s in symbols {
        while stack.last().is_some_and(|outer| outer.range.end < s.range.end) {
            attach(&mut stack, &mut roots);
        }
        stack.push(s);
    }
    while !stack.is_empty() {
        attach(&mut stack, &mut roots);
    }
    roots
}

fn attach(stack: &mut Vec<DocumentSymbol>, roots: &mut Vec<DocumentSymbol>) {
    let Some(done) = stack.pop() else { return };
    match stack.last_mut() {
        Some(parent) => parent.children.get_or_insert_with(Vec::new).push(done),
        None => roots.push(done),
    }
}

#[allow(deprecated)]
fn symbol(
    name: String,
    detail: Option<String>,
    kind: SymbolKind,
    range: Range,
    selection: Range,
    children: Vec<DocumentSymbol>,
) -> DocumentSymbol {
    let name = if name.trim().is_empty() { "(unnamed)".to_string() } else { name };
    DocumentSymbol {
        name,
        detail,
        kind,
        tags: None,
        deprecated: None,
        range,
        selection_range: selection,
        children: (!children.is_empty()).then_some(children),
    }
}

fn fold(from: u32, to: u32, kind: Option<FoldingRangeKind>) -> FoldingRange {
    FoldingRange {
        start_line: from - 1,
        start_character: None,
        end_line: to - 1,
        end_character: None,
        kind,
        collapsed_text: None,
    }
}

fn dedup_locations(mut v: Vec<Location>) -> Vec<Location> {
    let mut seen = HashSet::new();
    v.retain(|l| {
        seen.insert((
            l.uri.clone(),
            l.range.start.line,
            l.range.start.character,
            l.range.end.line,
            l.range.end.character,
        ))
    });
    v
}

fn describe_location(loc: &Location) -> String {
    let path = loc.uri.to_file_path().map(|p| p.display().to_string()).unwrap_or_else(|_| loc.uri.to_string());
    format!("{}:{}", path, loc.range.start.line + 1)
}

fn completion_kind(m: &MeaningInfo) -> CompletionItemKind {
    match m.kind {
        MeaningKind::Macro => CompletionItemKind::FUNCTION,
        MeaningKind::Register => CompletionItemKind::VARIABLE,
        MeaningKind::CharCode | MeaningKind::Character => CompletionItemKind::CONSTANT,
        MeaningKind::Font => CompletionItemKind::CLASS,
        _ => CompletionItemKind::KEYWORD,
    }
}

/// The byte range of the token `\name` that ends at `column` of `line`, or the
/// first such token after `column`, or the token ending at `column`.
fn name_span(line: &str, column: u32, name: &str) -> (u32, u32) {
    let token = match name.strip_prefix('\0') {
        Some(active) => active.to_string(),
        None => format!("\\{name}"),
    };
    let mut c = (column as usize).min(line.len());
    while !line.is_char_boundary(c) {
        c -= 1;
    }
    if line[..c].ends_with(&token) {
        return ((c - token.len()) as u32, c as u32);
    }
    let bytes = line.as_bytes();
    let mut search = 0;
    while let Some(k) = line.get(search..).and_then(|rest| rest.find(&token)) {
        let at = search + k;
        let after = at + token.len();
        let letter_after = bytes.get(after).is_some_and(|b| b.is_ascii_alphabetic());
        if !letter_after || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
            return (at as u32, after as u32);
        }
        search = after;
    }
    let start = line[..c].rfind('\\').unwrap_or(c);
    (start as u32, c as u32)
}

fn previous_token_start(doc: &Doc, index: Option<&Index>, at: (u32, u32)) -> u32 {
    let toks = doc.tokens(index, at.0);
    toks.iter().rev().find(|t| t.end <= at.1 && token_name(t).is_some()).map_or(0, |t| t.start)
}

/// An entry in a line: its authors or editors, its title and its year.
fn bib_summary(e: &fastex_bib::Entry) -> String {
    let field = |names: &[&str]| names.iter().find_map(|n| e.field(n)).map(plain_text).filter(|t| !t.is_empty());
    let people = field(&["author", "editor"]).map(|p| p.replace(" and ", ", "));
    let year = field(&["year", "date"]).map(|y| format!("({y})"));
    [people, field(&["title"]), year].into_iter().flatten().collect::<Vec<_>>().join(". ")
}

/// A field's value without its braces and with its blanks made single spaces.
fn plain_text(value: &str) -> String {
    value.replace(['{', '}'], "").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bib_markdown(e: &fastex_bib::Entry) -> String {
    let mut s = format!("**@{}** `{}`", e.kind, e.key);
    for f in &e.fields {
        s.push_str(&format!("\n\n*{}*: {}", f.name, escape_markdown(&f.value)));
    }
    s
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n =
            (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{Analysis, Event};
    use crate::trials::{Reply, Trials};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    #[test]
    fn names_are_found_after_the_site() {
        assert_eq!(name_span("\\def\\foo#1{}", 8, "foo"), (4, 8));
        assert_eq!(name_span("\\newcommand{\\foo}{x}", 11, "foo"), (12, 16));
        assert_eq!(name_span("\\newcommand{\\foobar}{\\foo}", 11, "foo"), (21, 25));
    }

    struct Replies(Mutex<VecDeque<Reply>>);

    impl Trials for Replies {
        fn try_out(&self, _: &str, _: &Arc<MeaningInfo>, _: &dyn Fn() -> bool) -> Reply {
            self.0.lock().unwrap().pop_front().expect("no more trials than these")
        }
    }

    /// What is offered after `\cmd{`, whose definition builds names `r@...`, at first and after
    /// each of the trials, which end with `replies`. `None` while it depends on another trial.
    fn offered(replies: &[Reply]) -> Vec<Option<Vec<String>>> {
        let info = |kind, csname_patterns| {
            let text = "".into();
            Some(Arc::new(MeaningInfo {
                text,
                kind,
                math_only: false,
                atom: None,
                params: None,
                register: None,
                refs: Vec::new(),
                only_refs: false,
                csname_patterns,
            }))
        };
        let at = |line| Pos { file: 1, line, column: 4 };
        let text: Arc<str> = "\\def\\r@one{}\n\\cmd{".into();
        let main = PathBuf::from("/d/main.tex");
        let analysis = Analysis {
            main: main.clone(),
            dir: "/d".into(),
            files: vec![main.clone()],
            sources: [(main.clone(), text.clone())].into(),
            record: [
                Event::Line { file: 1, line: 1, paragraph: false },
                Event::Define { name: 1, site: at(1), level: 1, meaning: 1, implicit: false },
                Event::Line { file: 1, line: 2, paragraph: false },
            ]
            .into_iter()
            .collect(),
            names: ["cmd", "r@one"].map(Arc::from).to_vec(),
            names_of: vec![0, 1],
            meanings: vec![
                info(MeaningKind::Macro, vec![("r@".into(), "".into())]),
                info(MeaningKind::Macro, Vec::new()),
            ],
            initial: vec![(0, 0)],
            trials: Some(Arc::new(Replies(Mutex::new(replies.iter().cloned().collect())))),
            ..Analysis::default()
        };
        let index = Index::new(analysis);
        let context = Context {
            index: Some(&index),
            open: &HashMap::from([(main.clone(), text)]),
            client: Client { encoding: Encoding::Utf16, snippets: false, images: false, label_offsets: false },
            bibs: &[],
            docs: &DocCache::default(),
            awaited: Cell::default(),
        };
        let labels = |items: Vec<CompletionItem>| items.into_iter().map(|i| i.label).collect();
        let mut offered = Vec::new();
        for _ in replies {
            let now = context.completion(&main, Position::new(1, 5));
            if let Err(NotYet { command, origin }) = now {
                let _ = index.learnt(command, origin, &|| false);
            }
            offered.push(now.ok().map(labels));
        }
        offered.push(context.completion(&main, Position::new(1, 5)).ok().map(labels));
        offered
    }

    #[test]
    fn an_argument_waits_for_the_trial_and_the_definition_is_used_only_after_it() {
        let nothing_learnt = Reply::Learnt(Arc::default());
        let conclusive = Reply::Learnt(Arc::new(Learnt { conclusive: true, ..Learnt::default() }));
        let from_definition = Some(vec!["one".to_string()]);
        assert_eq!(offered(&[Reply::NotNow, nothing_learnt]), [None, None, from_definition.clone()]);
        assert_eq!(offered(&[Reply::NotNow, conclusive]), [None, None, Some(Vec::new())]);
        assert_eq!(offered(&[Reply::Nowhere]), [None, from_definition]);
    }
}
