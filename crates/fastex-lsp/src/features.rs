//! The language features, each answered from the engine's record of the last
//! build ([`Index`]) and the documents as they are now. How each is derived is
//! in `docs/language-server.md`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp_types::{
    CompletionItem, CompletionItemKind, Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity,
    DocumentHighlight, DocumentLink, DocumentSymbol, FoldingRange, FoldingRangeKind, Hover, HoverContents, InlayHint,
    InlayHintKind, InlayHintLabel, InsertTextFormat, Location, MarkupContent, MarkupKind, ParameterInformation,
    ParameterLabel, Position, Range, SemanticToken, SignatureHelp, SignatureInformation, SymbolInformation, SymbolKind,
    TextEdit, Url, WorkspaceEdit,
};

use crate::analysis::{Event, Index, MeaningInfo, MeaningKind, MessageKind, NameId, Origin, Pos};
use crate::documents::Encoding;
use crate::source::{Doc, Text};
use crate::syntax::{self, Group, LineTok, Tok, TokKind};

/// How often a pattern `prefix + argument + suffix` was built, how often the
/// name was defined then, and from which arguments.
type PatternUse<'a> = (usize, usize, HashSet<&'a str>);

/// The semantic token types this server reports, in the order of the legend.
pub const TOKEN_TYPES: &[&str] =
    &["macro", "keyword", "variable", "number", "type", "comment", "operator", "parameter", "string", "function"];

/// How many lines around the cursor are tokenised to find the group it is in.
const CONTEXT_LINES: u32 = 30;

/// A `.bib` file of the workspace and its entries.
pub struct BibFile {
    pub path: PathBuf,
    pub text: Text,
    pub entries: Vec<fastex_bib::Entry>,
}

/// Everything a request can look at.
pub struct Context<'a> {
    pub index: Option<&'a Index>,
    pub open: &'a HashMap<PathBuf, Arc<str>>,
    pub encoding: Encoding,
    pub bibs: &'a [BibFile],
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

    pub fn doc(&self, path: &Path) -> Option<Doc> {
        let current = self.text_of(path)?;
        let built = self.index.and_then(|i| i.analysis.sources.get(path).cloned());
        let file = self.index.and_then(|i| i.file_id(path));
        Some(Doc::new(path, current, built, file, self.encoding))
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
        let lines = doc.text.all_lines();
        let groups = syntax::groups(&toks, &lines);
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
            Origin::Assigned(i) => {
                let site = index.site_of(origin)?;
                let call = self.call_before(i as usize).filter(|c| c.file == site.file);
                match self.through_writes(site) {
                    Some(origin) => self.name_location(origin, None, index.analysis.name(name)),
                    None => self.name_location(site, call, index.analysis.name(name)),
                }
            }
            Origin::Initial => {
                let (path, line, column) = index.analysis.initial_sites.get(&name)?;
                let text = Text::new(self.text_of(path)?);
                let doc = Doc::new(path, text.text.clone(), None, None, self.encoding);
                let (from, to) = name_span(text.line(*line), *column, index.analysis.name(name));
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

    /// The site of the last macro read from a file before entry `i`.
    fn call_before(&self, i: usize) -> Option<Pos> {
        let index = self.index?;
        index.analysis.events[..i].iter().rev().find_map(|e| match *e {
            Event::Call { site, .. } => Some(site),
            _ => None,
        })
    }

    /// When `site` lies in a file this build wrote, the site of the `\write`
    /// that wrote that line.
    pub(crate) fn through_writes(&self, site: Pos) -> Option<Pos> {
        let index = self.index?;
        let analysis = &index.analysis;
        let path = analysis.file(site.file)?;
        let line = Text::new(analysis.sources.get(path)?.clone()).line(site.line).to_string();
        let hash = xxhash(line.as_bytes());
        analysis.events.iter().find_map(|e| match *e {
            Event::Write { file, hash: h, site: s } if h == hash && Path::new(analysis.string(file)) == path => Some(s),
            _ => None,
        })
    }

    /// The names that the call whose argument `group` is built from its text,
    /// with the lookup that built each.
    fn argument_lookups(&self, doc: &Doc, group: &Group) -> Vec<(NameId, u32)> {
        let (Some(index), Some(file)) = (self.index, doc.file) else { return Vec::new() };
        let Some(command) = self.command_token_before(doc, group) else { return Vec::new() };
        let Some(line) = doc.map.to_built(command.line) else { return Vec::new() };
        let call = (line, command.tok.end);
        let text = group.text.trim();
        let mut out: Vec<(NameId, u32)> = index
            .argument_uses
            .iter()
            .filter(|u| u.site.file == file && (u.site.line, u.site.column) == call && &*u.argument == text)
            .map(|u| (u.name, u.event))
            .collect();
        out.dedup_by_key(|(n, _)| *n);
        out
    }

    /// Names built from `group`'s text by the call it is an argument of.
    fn argument_names(&self, doc: &Doc, group: &Group) -> Vec<NameId> {
        let mut names: Vec<NameId> = self.argument_lookups(doc, group).into_iter().map(|(n, _)| n).collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    fn bib_entry(&self, key: &str) -> Option<(&BibFile, &fastex_bib::Entry)> {
        self.bibs.iter().find_map(|f| f.entries.iter().find(|e| e.key == key).map(|e| (f, e)))
    }

    fn bib_location(&self, file: &BibFile, entry: &fastex_bib::Entry) -> Option<Location> {
        let from = file.text.at(entry.key_span.start);
        let to = file.text.at(entry.key_span.end);
        let doc = Doc::new(&file.path, file.text.text.clone(), None, None, self.encoding);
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
                let mut out = Vec::new();
                for name in self.argument_names(&doc, &group) {
                    let time = index.analysis.events.len() as u32;
                    let origin = self.lookup_origin(&doc, &group, name).unwrap_or(index.origin_at(name, time));
                    if let Some(meaning) = index.meaning_of(name, origin)
                        && meaning.kind != MeaningKind::Relax
                        && meaning.kind != MeaningKind::Undefined
                        && let Some(loc) = self.definition_site(origin, name)
                    {
                        out.push(loc);
                    }
                }
                if out.is_empty()
                    && let Some((file, entry)) = self.bib_entry(group.text.trim())
                    && let Some(loc) = self.bib_location(file, entry)
                {
                    out.push(loc);
                }
                if out.is_empty() {
                    out.extend(self.opened_by(&doc, &group).into_iter().filter_map(|p| {
                        Some(Location::new(url(&p)?, Range::new(Position::new(0, 0), Position::new(0, 0))))
                    }));
                }
                out
            }
            Target::Nothing => Vec::new(),
        }
    }

    /// The assignment in force for `name` when the call around `group` looked it up.
    fn lookup_origin(&self, doc: &Doc, group: &Group, name: NameId) -> Option<Origin> {
        let index = self.index?;
        let (_, event) = self.argument_lookups(doc, group).into_iter().find(|&(n, _)| n == name)?;
        Some(index.origin_at(name, event))
    }

    /// The files the calls around `group` opened.
    fn opened_by(&self, doc: &Doc, group: &Group) -> Vec<PathBuf> {
        let (Some(index), Some(file)) = (self.index, doc.file) else { return Vec::new() };
        let Some(open) = doc.map.to_built(group.open.0) else { return Vec::new() };
        let Some(close) = doc.map.to_built(group.close.0) else { return Vec::new() };
        index
            .analysis
            .events
            .iter()
            .filter_map(|e| match *e {
                Event::Open { path, site, end, .. }
                    if site.file == file
                        && (site.line, site.column) <= (open, group.open.1)
                        && (close, group.close.1) <= (end.line, end.column + 1) =>
                {
                    Some(PathBuf::from(index.analysis.string(path)))
                }
                _ => None,
            })
            .collect()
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
                range = Some(doc.range(group.open, group.close));
                for name in self.argument_names(&doc, &group) {
                    let Some(origin) = self.lookup_origin(&doc, &group, name) else { continue };
                    if let Some(meaning) = index.meaning_of(name, origin) {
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
        if let Some((from, to)) = self.formula_at(&doc, line, column)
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
        let toks = doc.tokens_between(self.index, line, line + 3);
        let mut depth = 0;
        let mut end = (line, column);
        for t in toks.iter().filter(|t| (t.line, t.tok.start) >= (line, column)) {
            match &t.tok.kind {
                TokKind::Char { cat: syntax::BEGIN_GROUP, .. } => depth += 1,
                TokKind::Char { cat: syntax::END_GROUP, .. } if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        end = (t.line, t.tok.end);
                    }
                }
                TokKind::Char { cat: syntax::SPACE, .. } => {}
                _ if depth > 0 => {}
                _ => break,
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
        for e in &index.analysis.events {
            if let Event::Math { at, entering } = *e {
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
        let (toks, _) = self.context(&doc, line);
        let here = (line, column);
        let before: Vec<&LineTok> = toks.iter().filter(|t| (t.line, t.tok.start) < here).collect();
        let mut depth = 0i32;
        let mut argument = 0usize;
        let mut command = None;
        for t in before.iter().rev() {
            if t.tok.is_char(syntax::END_GROUP) {
                depth += 1;
            } else if t.tok.is_char(syntax::BEGIN_GROUP) {
                if depth == 0 {
                    argument += 1;
                } else {
                    depth -= 1;
                    if depth == 0 {
                        argument += 1;
                    }
                }
            } else if depth == 0
                && let Some(name) = token_name(&t.tok)
            {
                command = Some((t.line, t.tok.start, name));
                break;
            }
        }
        let (cline, ccol, name) = command?;
        if argument == 0 {
            return None;
        }
        let id = index.name_id(&name)?;
        let time = doc.time(index, cline, ccol)?;
        let (_, meaning) = self.meaning_at(id, time)?;
        let params = meaning.params.as_ref()?;
        if params.undelimited.is_empty() {
            return None;
        }
        let label = format!("{}{}", display_name(&name), params.text);
        let parameters = (1..=params.undelimited.len())
            .map(|n| ParameterInformation { label: ParameterLabel::Simple(format!("#{n}")), documentation: None })
            .collect();
        Some(SignatureHelp {
            signatures: vec![SignatureInformation {
                label,
                documentation: None,
                parameters: Some(parameters),
                active_parameter: Some((argument - 1) as u32),
            }],
            active_signature: Some(0),
            active_parameter: Some((argument - 1) as u32),
        })
    }

    pub fn completion(&self, path: &Path, position: Position) -> Vec<CompletionItem> {
        let Some(doc) = self.doc(path) else { return Vec::new() };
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
            let replace = doc.range((line, tok.start), (line, tok.end.max(column)));
            return self.complete_names(&doc, line, tok.start, &prefix, replace);
        }
        match self.target(&doc, line, column) {
            Target::Argument { group } => self.complete_argument(&doc, &group, line, column),
            _ => Vec::new(),
        }
    }

    fn complete_names(&self, doc: &Doc, line: u32, column: u32, prefix: &str, replace: Range) -> Vec<CompletionItem> {
        let Some(index) = self.index else { return Vec::new() };
        let Some(time) = doc.time(index, line, column) else { return Vec::new() };
        let table = index.catcodes_at(time).copied().unwrap_or_else(syntax::plain_catcodes);
        let math = in_math(index, time);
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
            if only_math && !math {
                continue;
            }
            let label = format!("\\{text}");
            let snippet =
                meaning.params.as_ref().filter(|p| !p.undelimited.is_empty() && p.undelimited.iter().all(|&u| u));
            let (insert, format) = match snippet {
                Some(p) => {
                    let args: String = (1..=p.undelimited.len()).map(|n| format!("{{${n}}}")).collect();
                    (format!("\\{text}{args}"), InsertTextFormat::SNIPPET)
                }
                None => (label.clone(), InsertTextFormat::PLAIN_TEXT),
            };
            items.push(CompletionItem {
                label: label.clone(),
                kind: Some(completion_kind(meaning)),
                detail: Some(meaning.text.chars().take(120).collect()),
                filter_text: Some(label),
                insert_text_format: Some(format),
                text_edit: Some(lsp_types::CompletionTextEdit::Edit(TextEdit::new(replace, insert))),
                ..CompletionItem::default()
            });
        }
        items.sort_by(|a, b| a.label.cmp(&b.label));
        items
    }

    fn complete_argument(&self, doc: &Doc, group: &Group, line: u32, column: u32) -> Vec<CompletionItem> {
        let Some(index) = self.index else { return Vec::new() };
        let Some(command) = self.command_before(doc, group) else { return Vec::new() };
        let Some(command) = index.name_id(&command) else { return Vec::new() };
        let Some(time) = doc.time(index, line, column) else { return Vec::new() };
        let uses = &index.argument_uses;
        let arguments: Vec<&str> =
            index.arguments_of.get(&command).map_or(Vec::new(), |a| a.iter().map(|s| &**s).collect());
        let mut patterns: BTreeMap<(NameId, &str, &str), PatternUse> = BTreeMap::new();
        for a in &arguments {
            for &i in index.uses_of_argument.get(*a).map_or(&[][..], |v| &v[..]) {
                let u = &uses[i as usize];
                let entry = patterns.entry((u.command, &u.prefix, &u.suffix)).or_default();
                entry.0 += 1;
                entry.1 += usize::from(u.defined);
                entry.2.insert(&u.argument);
            }
        }
        let generator = patterns
            .iter()
            .filter(|&(&(c, _, _), &(seen, defined, _))| c == command && defined * 2 >= seen && defined > 0)
            .max_by_key(|&(&(_, p, s), (_, _, args))| (args.len(), usize::MAX - p.len() - s.len()))
            .map(|(&(_, p, s), _)| (p.to_string(), s.to_string()));
        let mut filters: Vec<(String, String)> = patterns
            .iter()
            .filter(|(_, (seen, defined, _))| defined == seen)
            .map(|(&(_, p, s), _)| (p.to_string(), s.to_string()))
            .collect();
        filters.sort_by(|a, b| (a.0.len() + a.1.len(), a).cmp(&(b.0.len() + b.1.len(), b)));
        filters.dedup();
        let generator = generator.or_else(|| self.patterns_in_definition(command, time).into_iter().next());
        let qualifying: Vec<(String, String)> = generator.into_iter().chain(filters).collect();
        let replace = doc.range(group.open, group.close);
        let mut out: Vec<CompletionItem> = Vec::new();
        if !qualifying.is_empty() {
            let defined = |name: &str| index.name_id(name).is_some_and(|id| index.is_defined(id, time));
            let document_site =
                |name: &str| index.name_id(name).is_some_and(|id| !index.assigned_in_library.contains(&id));
            let observed: Vec<String> = arguments
                .iter()
                .flat_map(|a| qualifying.iter().take(1).map(move |(p, s)| format!("{p}{a}{s}")))
                .filter(|n| defined(n))
                .collect();
            let (generator_prefix, generator_suffix) = (&qualifying[0].0, &qualifying[0].1);
            let document_only = if observed.is_empty() {
                index.names_with_prefix(generator_prefix).any(|(n, id)| {
                    n.ends_with(generator_suffix.as_str()) && index.is_defined(id, time) && document_site(n)
                })
            } else {
                observed.iter().all(|n| document_site(n))
            };
            let (first_prefix, first_suffix) = (&qualifying[0].0, &qualifying[0].1);
            let mut found: Vec<String> = index
                .names_with_prefix(first_prefix)
                .filter(|&(_, id)| index.is_defined(id, time))
                .filter_map(|(n, _)| n.strip_prefix(first_prefix.as_str())?.strip_suffix(first_suffix.as_str()))
                .filter(|x| !x.is_empty())
                .filter(|x| !document_only || document_site(&format!("{first_prefix}{x}{first_suffix}")))
                .map(str::to_string)
                .collect();
            for (p, s) in &qualifying[1..] {
                let kept: Vec<String> = found.iter().filter(|x| defined(&format!("{p}{x}{s}"))).cloned().collect();
                if kept.iter().any(|x| !arguments.contains(&x.as_str())) {
                    found = kept;
                }
            }
            found.sort();
            found.dedup();
            for x in found {
                out.push(CompletionItem {
                    label: x.clone(),
                    kind: Some(CompletionItemKind::REFERENCE),
                    text_edit: Some(lsp_types::CompletionTextEdit::Edit(TextEdit::new(replace, x))),
                    ..CompletionItem::default()
                });
            }
        }
        let keys: HashSet<&str> = self.bibs.iter().flat_map(|b| b.entries.iter().map(|e| e.key.as_str())).collect();
        if arguments.iter().any(|a| a.split(',').any(|k| keys.contains(k.trim()))) {
            for file in self.bibs {
                for e in &file.entries {
                    if out.iter().any(|i| i.label == e.key) {
                        continue;
                    }
                    out.push(CompletionItem {
                        label: e.key.clone(),
                        kind: Some(CompletionItemKind::REFERENCE),
                        detail: e.field("title").map(str::to_string),
                        text_edit: Some(lsp_types::CompletionTextEdit::Edit(TextEdit::new(replace, e.key.clone()))),
                        ..CompletionItem::default()
                    });
                }
            }
        }
        out.extend(self.complete_files(command, replace));
        out
    }

    /// The names `command`'s definition, or the definitions of the macros it
    /// names, up to three levels down, build with `\csname` around one of
    /// their parameters, as (prefix, suffix), nearest first.
    fn patterns_in_definition(&self, command: NameId, time: u32) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut level = vec![command];
        for _ in 0..3 {
            let mut next = Vec::new();
            for name in level {
                if !seen.insert(name) || seen.len() > 60 {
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

    /// Files like the ones `command`'s calls opened: in the document's
    /// directory with the same extension, named as the calls named theirs.
    fn complete_files(&self, command: NameId, replace: Range) -> Vec<CompletionItem> {
        let Some(index) = self.index else { return Vec::new() };
        let analysis = &index.analysis;
        let Some(extensions) = index.opened_extensions.get(&command) else { return Vec::new() };
        let mut out = Vec::new();
        if extensions.is_empty() {
            return out;
        }
        let mut stack = vec![(analysis.dir.clone(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && depth < 3 && !path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))
                {
                    stack.push((path, depth + 1));
                } else if path.extension().is_some_and(|e| extensions.contains(&*e.to_string_lossy()))
                    && let Ok(relative) = path.strip_prefix(&analysis.dir)
                {
                    let name = relative.with_extension("").to_string_lossy().into_owned();
                    out.push(CompletionItem {
                        label: name.clone(),
                        kind: Some(CompletionItemKind::FILE),
                        text_edit: Some(lsp_types::CompletionTextEdit::Edit(TextEdit::new(replace, name))),
                        ..CompletionItem::default()
                    });
                }
            }
        }
        out.sort_by(|a, b| a.label.cmp(&b.label));
        out
    }

    /// The control sequence whose argument `group` is: the nearest one before
    /// it with only brace groups, spaces and bracketed runs of other characters
    /// in between.
    fn command_before(&self, doc: &Doc, group: &Group) -> Option<String> {
        self.command_token_before(doc, group).and_then(|t| token_name(&t.tok))
    }

    fn command_token_before(&self, doc: &Doc, group: &Group) -> Option<LineTok> {
        let from = group.open.0.saturating_sub(5).max(1);
        let toks = doc.tokens_between(self.index, from, group.open.0);
        let before: Vec<&LineTok> = toks.iter().filter(|t| (t.line, t.tok.end) < group.open).collect();
        let mut depth = 0;
        let mut opener: Option<u8> = None;
        for t in before.iter().rev() {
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
                (TokKind::Cs(_) | TokKind::Active(_), None) => return Some((*t).clone()),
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
                let Some(index) = self.index else { return Vec::new() };
                let names: Vec<String> =
                    self.argument_names(&doc, &group).iter().map(|&n| index.analysis.name(n).to_string()).collect();
                let mut out = self.argument_occurrences(&names, group.text.trim());
                if include_declaration {
                    out.extend(self.definition(path, position));
                }
                dedup_locations(out)
            }
            Target::Nothing => Vec::new(),
        }
    }

    /// The document files: those the build read in its directory, and open ones.
    fn document_files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self.open.keys().filter(|p| is_tex(p)).cloned().collect();
        if let Some(index) = self.index {
            files.extend(index.analysis.sources.keys().filter(|p| is_tex(p)).cloned());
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
                for tok in doc.tokens(self.index, line) {
                    if token_name(&tok).as_deref() == Some(name) {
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
        let ids: HashSet<NameId> = names.iter().filter_map(|n| index.name_id(n)).collect();
        index
            .analysis
            .events
            .iter()
            .filter_map(|e| match *e {
                Event::Lookup { name, site, end, .. }
                    if ids.contains(&name) && index.analysis.is_document(site.file) =>
                {
                    self.location(site, Some(end))
                }
                _ => None,
            })
            .collect()
    }

    /// The brace groups holding `text` in the calls that built one of `names`,
    /// and in the calls whose `\write` defined them.
    fn argument_occurrences(&self, names: &[String], text: &str) -> Vec<Location> {
        let Some(index) = self.index else { return Vec::new() };
        let ids: HashSet<NameId> = names.iter().filter_map(|n| index.name_id(n)).collect();
        let mut calls: Vec<(Pos, Pos)> = Vec::new();
        for (i, e) in index.analysis.events.iter().enumerate() {
            match *e {
                Event::Lookup { name, site, end, .. } if ids.contains(&name) => calls.push((site, end)),
                Event::Define { name, site, implicit: false, .. } if ids.contains(&name) => {
                    let _ = i;
                    if let Some(origin) = self.through_writes(site) {
                        calls.push((origin, origin));
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for (site, end) in calls {
            if !index.analysis.is_document(site.file) {
                continue;
            }
            let Some(path) = index.analysis.file(site.file) else { continue };
            let Some(doc) = self.doc(path) else { continue };
            let Some(from) = doc.current(site) else { continue };
            let to = doc.current(end).filter(|&t| t > from).unwrap_or((from.0 + 3, u32::MAX));
            let toks = doc.tokens_between(self.index, from.0, to.0.min(from.0 + 5));
            let lines = doc.text.all_lines();
            for g in syntax::groups(&toks, &lines) {
                if g.open >= (from.0, from.1.saturating_sub(1))
                    && g.text.trim() == text
                    && let Some(u) = url(path)
                {
                    out.push(Location::new(u, doc.range(g.open, g.close)));
                    break;
                }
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
                if self.argument_names(&doc, &group).is_empty() {
                    return Err("no command built a name from this argument".to_string());
                }
                let lead = group.text.len() - group.text.trim_start().len();
                let start = (group.open.0, group.open.1 + lead as u32);
                Ok(doc.range(start, (start.0, start.1 + group.text.trim().len() as u32)))
            }
            Target::Nothing => Err("nothing to rename here".to_string()),
        }
    }

    fn renamable(&self, name: NameId) -> Result<(), String> {
        let index = self.index.ok_or("no build has finished yet")?;
        let mut assigned_in_document = false;
        let written = format!("\\{}", index.analysis.name(name));
        for e in &index.analysis.events {
            match *e {
                Event::Lookup { name: n, site, end, .. } if n == name && !self.source_holds(site, end, &written) => {
                    return Err("this name is built with \\csname, so renaming it cannot be done safely".to_string());
                }
                Event::Define { name: n, site, implicit: false, .. } if n == name => {
                    assigned_in_document |= index.analysis.is_document(site.file);
                }
                _ => {}
            }
        }
        if assigned_in_document {
            Ok(())
        } else {
            Err("only control sequences the document itself defines can be renamed".to_string())
        }
    }

    /// Whether the source of a call, from the start of `site`'s line to `end`,
    /// contains `text`.
    fn source_holds(&self, site: Pos, end: Pos, text: &str) -> bool {
        let Some(index) = self.index else { return false };
        let analysis = &index.analysis;
        let Some(source) = analysis.file(site.file).and_then(|p| analysis.sources.get(p)) else { return false };
        let source = Text::new(source.clone());
        let lines = source.all_lines();
        let to = if end.file == site.file && end >= site { (end.line, end.column) } else { (site.line, u32::MAX) };
        syntax::text_between(&lines, (site.line, 0), to).contains(text)
    }

    pub fn rename(&self, path: &Path, position: Position, new_name: &str) -> Result<WorkspaceEdit, String> {
        self.prepare_rename(path, position)?;
        let doc = self.doc(path).ok_or("the document is not open")?;
        let (line, column) = doc.at(position);
        let index = self.index.ok_or("no build has finished yet")?;
        let new_name = new_name.trim_start_matches('\\');
        let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
        match self.target(&doc, line, column) {
            Target::Token { name, .. } => {
                for loc in self.token_occurrences(&name) {
                    let mut range = loc.range;
                    range.start.character += 1;
                    changes.entry(loc.uri).or_default().push(TextEdit::new(range, new_name.to_string()));
                }
            }
            Target::Argument { group } => {
                let old = group.text.trim().to_string();
                let names: Vec<String> =
                    self.argument_names(&doc, &group).iter().map(|&n| index.analysis.name(n).to_string()).collect();
                let mut locations = self.argument_occurrences(&names, &old);
                locations.push(Location::new(url(path).ok_or("not a file")?, doc.range(group.open, group.close)));
                for loc in dedup_locations(locations) {
                    changes.entry(loc.uri).or_default().push(TextEdit::new(loc.range, new_name.to_string()));
                }
            }
            Target::Nothing => return Err("nothing to rename here".to_string()),
        }
        Ok(WorkspaceEdit { changes: Some(changes), ..WorkspaceEdit::default() })
    }

    pub fn diagnostics(&self) -> HashMap<PathBuf, Vec<Diagnostic>> {
        let mut out: HashMap<PathBuf, Vec<Diagnostic>> = HashMap::new();
        let Some(index) = self.index else { return out };
        let analysis = &index.analysis;
        let bibliographies = self.bibliography_diagnostics(index);
        for e in &analysis.events {
            let Event::Message { kind, text, site, end, stack } = *e else { continue };
            let severity = match kind {
                MessageKind::Error | MessageKind::Unsupported => DiagnosticSeverity::ERROR,
                MessageKind::Overfull | MessageKind::Terminal => DiagnosticSeverity::WARNING,
                MessageKind::Underfull => DiagnosticSeverity::INFORMATION,
            };
            let stack = &analysis.stacks[stack as usize];
            let (from, to) = if analysis.is_document(site.file) {
                (site, end)
            } else {
                match stack.iter().rev().find(|p| analysis.is_document(p.file)) {
                    Some(&p) => (p, p),
                    None => continue,
                }
            };
            let from = self.through_writes(from).unwrap_or(from);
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
            let time = self.index.and_then(|i| doc.time(i, line, 0));
            let text = doc.text.line(line);
            for tok in toks {
                let typ = match &tok.kind {
                    TokKind::Comment => Some(5),
                    TokKind::Char { cat: syntax::MATH_SHIFT, .. } => Some(6),
                    TokKind::Char { cat: syntax::PARAMETER, .. } => Some(7),
                    TokKind::Cs(_) | TokKind::Active(_) => {
                        let name = token_name(&tok).unwrap_or_default();
                        let kind = match (self.index, time) {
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
                let start = crate::source::unit_column(text, tok.start, self.encoding);
                let end = crate::source::unit_column(text, tok.end, self.encoding);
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
    fn groups_of(&self, doc: &Doc) -> Vec<(Pos, Pos, Pos)> {
        let (Some(index), Some(file)) = (self.index, doc.file) else { return Vec::new() };
        let mut open: HashMap<u16, (Pos, Pos)> = HashMap::new();
        let mut out = Vec::new();
        for e in &index.analysis.events {
            if let Event::Group { open: opening, level, site, at } = *e {
                if opening {
                    open.insert(level, (site, at));
                } else if let Some((s, a)) = open.remove(&level)
                    && s.file == file
                    && at.file == file
                    && a.line < at.line
                {
                    out.push((s, a, at));
                }
            }
        }
        out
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
        for (_, a, at) in self.groups_of(&doc) {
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
        let mut out = Vec::new();
        for e in &index.analysis.events {
            let Event::Open { path: opened, site, end, .. } = *e else { continue };
            if site.file != file {
                continue;
            }
            let target = PathBuf::from(index.analysis.string(opened));
            let (Some(from), Some(to)) = (doc.current(site), doc.current(end)) else { continue };
            let stem = target.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let lines = doc.text.all_lines();
            let first = from.0.saturating_sub(3).max(1);
            let call = syntax::text_between(&lines, (first, 0), to);
            let Some(at) = call.rfind(&stem) else { continue };
            let base = doc.text.offset(first, 0);
            let name_end = call[at..].find(['}', ' ', ',', '\n']).map_or(call.len(), |k| at + k);
            let range = doc.range(doc.text.at(base + at), doc.text.at(base + name_end));
            out.push(DocumentLink { range, target: url(&target), tooltip: None, data: None });
        }
        out
    }

    /// The numbered structure: count steps at document sites at the shallowest
    /// group level among registers that reset one another, numbered by the
    /// values of the registers above them.
    fn outline(&self) -> Vec<OutlineEntry> {
        let Some(index) = self.index else { return Vec::new() };
        let analysis = &index.analysis;
        let mut outlines = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        for e in &analysis.events {
            let Event::Outline { count, title, site } = *e else { continue };
            if !analysis.is_document(site.file) {
                continue;
            }
            while open.last() == Some(&0) {
                open.pop();
            }
            if let Some(left) = open.last_mut() {
                *left -= 1;
            }
            outlines.push(OutlineEntry {
                site,
                end: site,
                depth: open.len(),
                number: String::new(),
                title: analysis.string(title).to_string(),
            });
            open.push(count.unsigned_abs() as usize);
        }
        if !outlines.is_empty() {
            return outlines;
        }
        let steps: Vec<(u16, i32, u16, Pos, Pos)> = analysis
            .events
            .iter()
            .filter_map(|e| match *e {
                Event::Count { register, value, level, site, end } if analysis.is_document(site.file) => {
                    Some((register, value, level, site, end))
                }
                _ => None,
            })
            .collect();
        let numbering = numbering_registers(&steps);
        let steps: Vec<(u16, i32, u16, Pos, Pos)> = steps.into_iter().filter(|s| numbering.contains(&s.0)).collect();
        let mut parents: HashMap<u16, HashSet<u16>> = HashMap::new();
        let mut by_site: BTreeMap<Pos, Vec<(u16, i32)>> = BTreeMap::new();
        for &(r, v, _, site, _) in &steps {
            by_site.entry(site).or_default().push((r, v));
        }
        for regs in by_site.values() {
            for &(a, va) in regs {
                if va <= 0 {
                    continue;
                }
                for &(b, vb) in regs {
                    if b != a && vb == 0 {
                        parents.entry(b).or_default().insert(a);
                    }
                }
            }
        }
        let structural: HashSet<u16> =
            parents.keys().copied().chain(parents.values().flat_map(|p| p.iter().copied())).collect();
        let Some(shallowest) = steps.iter().filter(|s| structural.contains(&s.0) && s.1 > 0).map(|s| s.2).min() else {
            return Vec::new();
        };
        fn depth(r: u16, parents: &HashMap<u16, HashSet<u16>>, seen: &mut Vec<u16>) -> usize {
            if seen.contains(&r) {
                return 0;
            }
            seen.push(r);
            let d = parents.get(&r).map_or(0, |ps| ps.iter().map(|&p| 1 + depth(p, parents, seen)).max().unwrap_or(0));
            seen.pop();
            d
        }
        let mut values: HashMap<u16, i32> = HashMap::new();
        let mut entries = Vec::new();
        for &(r, v, level, site, end) in &steps {
            values.insert(r, v);
            if !structural.contains(&r) || v <= 0 || level != shallowest {
                continue;
            }
            let mut chain = vec![r];
            let mut current = r;
            while let Some(p) =
                parents.get(&current).and_then(|ps| ps.iter().max_by_key(|&&p| depth(p, &parents, &mut Vec::new())))
            {
                if chain.contains(p) {
                    break;
                }
                chain.push(*p);
                current = *p;
            }
            chain.reverse();
            let number: Vec<String> = chain.iter().map(|c| values.get(c).copied().unwrap_or(0).to_string()).collect();
            entries.push(OutlineEntry {
                site,
                end,
                depth: depth(r, &parents, &mut Vec::new()),
                number: number.join("."),
                title: String::new(),
            });
        }
        entries.dedup_by(|b, a| a.site == b.site && a.depth == b.depth);
        entries
    }

    fn entry_title(&self, entry: &OutlineEntry) -> String {
        if !entry.title.is_empty() {
            return entry.title.clone();
        }
        let Some(index) = self.index else { return String::new() };
        let Some(path) = index.analysis.file(entry.site.file) else { return String::new() };
        let Some(text) = index.analysis.sources.get(path) else { return String::new() };
        let text = Text::new(text.clone());
        let lines = text.all_lines();
        let call = syntax::text_between(&lines, (entry.site.line, 0), (entry.end.line, entry.end.column));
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
        let mut flat: Vec<(usize, DocumentSymbol)> = Vec::new();
        let entries: Vec<OutlineEntry> = self.outline().into_iter().filter(|e| e.site.file == file).collect();
        for (i, entry) in entries.iter().enumerate() {
            let Some(from) = doc.current(entry.site) else { continue };
            let next = entries[i + 1..].iter().find(|n| n.depth <= entry.depth).and_then(|n| doc.current(n.site));
            let to = next.map_or((doc.text.lines(), 0), |n| (n.0.saturating_sub(1).max(from.0), 0));
            let range = doc.range((from.0, 0), to);
            let selection = doc.range((from.0, 0), from);
            flat.push((
                entry.depth,
                symbol(self.entry_title(entry), None, SymbolKind::MODULE, range, selection, Vec::new()),
            ));
        }
        let mut symbols = nest(flat);
        for (site, a, at) in self.groups_of(&doc) {
            let (Some(from), Some(to)) = (doc.current(site).or(doc.current(a)), doc.current(at)) else { continue };
            let line = doc.text.line(from.0);
            let start = previous_token_start(&doc, self.index, from);
            let name: String = line.get(start as usize..).unwrap_or(line).trim().chars().take(60).collect();
            let range = doc.range((from.0, start), to);
            symbols.push(symbol(
                name,
                None,
                SymbolKind::NAMESPACE,
                range,
                doc.range((from.0, start), from),
                Vec::new(),
            ));
        }
        symbols.extend(self.definitions_in(&doc));
        symbols
    }

    fn definitions_in(&self, doc: &Doc) -> Vec<DocumentSymbol> {
        let (Some(index), Some(file)) = (self.index, doc.file) else { return Vec::new() };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let called: HashSet<(NameId, Pos)> = index
            .analysis
            .events
            .iter()
            .filter_map(|e| match *e {
                Event::Call { name, site, .. } => Some((name, site)),
                _ => None,
            })
            .collect();
        for (i, e) in index.analysis.events.iter().enumerate() {
            let Event::Define { name, site, meaning, implicit: false, .. } = *e else { continue };
            if site.file != file || called.contains(&(name, site)) {
                continue;
            }
            let Some(at) = doc.current(site) else { continue };
            let text = index.analysis.name(name);
            let call = self.call_before(i).filter(|c| c.file == file).and_then(|c| doc.current(c));
            let Some(tok) = self.defined_token(doc, at, call, text) else { continue };
            if !seen.insert(name) {
                continue;
            }
            let (from, to) = (tok.start, tok.end);
            let info = &index.analysis.meanings[meaning as usize];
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
        let mut register_names: HashMap<u32, String> = HashMap::new();
        for &(name, meaning) in &analysis.initial {
            if let Some(("count", n)) = analysis.meanings[meaning as usize].register.as_ref().map(|(k, n)| (&**k, *n)) {
                register_names.entry(n).or_insert_with(|| display_name(analysis.name(name)));
            }
        }
        for e in &analysis.events {
            if let Event::Define { name, meaning, .. } = *e
                && let Some((kind, n)) = &analysis.meanings[meaning as usize].register
                && &**kind == "count"
            {
                register_names.insert(*n, display_name(analysis.name(name)));
            }
        }
        let mut out = Vec::new();
        let mut placed: HashMap<(u32, u32), Vec<String>> = HashMap::new();
        let steps: Vec<(u16, i32, u16, Pos, Pos)> = analysis
            .events
            .iter()
            .filter_map(|e| match *e {
                Event::Count { register, value, level, site, end } if analysis.is_document(site.file) => {
                    Some((register, value, level, site, end))
                }
                _ => None,
            })
            .collect();
        let numbering = numbering_registers(&steps);
        for &(register, value, _, site, end) in &steps {
            if site.file != file || value <= 0 || !numbering.contains(&register) {
                continue;
            }
            let Some(at) = doc.current(site) else { continue };
            if at.0 < range.start.line + 1 || at.0 > range.end.line + 1 {
                continue;
            }
            let name = register_names.get(&(register as u32)).cloned().unwrap_or_else(|| format!("\\count{register}"));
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

/// The registers a document uses to number things: at each site they step by
/// one at most once, and otherwise are only reset to zero or below.
fn numbering_registers(steps: &[(u16, i32, u16, Pos, Pos)]) -> HashSet<u16> {
    let mut previous: HashMap<u16, i32> = HashMap::new();
    let mut increments: HashMap<(u16, Pos), usize> = HashMap::new();
    let mut disqualified = HashSet::new();
    let mut seen = HashSet::new();
    for &(r, v, _, site, _) in steps {
        seen.insert(r);
        let before = previous.insert(r, v);
        if v <= 0 {
            continue;
        }
        let stepped = match before {
            None => v == 1,
            Some(b) => v == b + 1 || b <= 0 && v == 1,
        };
        let count = increments.entry((r, site)).or_default();
        *count += 1;
        if !stepped || *count > 1 {
            disqualified.insert(r);
        }
    }
    seen.retain(|r| !disqualified.contains(r));
    seen
}

struct OutlineEntry {
    site: Pos,
    end: Pos,
    depth: usize,
    number: String,
    title: String,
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

fn nest(flat: Vec<(usize, DocumentSymbol)>) -> Vec<DocumentSymbol> {
    let mut roots: Vec<DocumentSymbol> = Vec::new();
    let mut stack: Vec<(usize, DocumentSymbol)> = Vec::new();
    for (depth, s) in flat {
        while let Some((d, _)) = stack.last() {
            if *d >= depth {
                let (_, done) = stack.pop().unwrap();
                attach(&mut stack, &mut roots, done);
            } else {
                break;
            }
        }
        stack.push((depth, s));
    }
    while let Some((_, done)) = stack.pop() {
        attach(&mut stack, &mut roots, done);
    }
    roots
}

fn attach(stack: &mut [(usize, DocumentSymbol)], roots: &mut Vec<DocumentSymbol>, done: DocumentSymbol) {
    match stack.last_mut() {
        Some((_, parent)) => parent.children.get_or_insert_with(Vec::new).push(done),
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
    let name = if name.is_empty() { "(unnamed)".to_string() } else { name };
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

pub(crate) fn is_tex(path: &Path) -> bool {
    !path
        .extension()
        .is_some_and(|e| matches!(&*e.to_string_lossy(), "aux" | "bbl" | "toc" | "lof" | "lot" | "out" | "bib"))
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

/// Whether the run was in math mode at `time`.
fn in_math(index: &Index, time: u32) -> bool {
    index.analysis.events[..(time as usize).min(index.analysis.events.len())]
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::Math { entering, .. } => Some(*entering),
            _ => None,
        })
        .unwrap_or(false)
}

fn bib_markdown(e: &fastex_bib::Entry) -> String {
    let mut s = format!("**@{}** `{}`", e.kind, e.key);
    for f in &e.fields {
        s.push_str(&format!("\n\n*{}*: {}", f.name, escape_markdown(&f.value)));
    }
    s
}

pub(crate) fn xxhash(bytes: &[u8]) -> u64 {
    xxhash_rust::xxh3::xxh3_64(bytes)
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
}
