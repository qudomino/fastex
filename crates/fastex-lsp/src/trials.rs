//! What a command does with its argument, learnt by trying the command out: the
//! host's engine runs it on a dummy argument, at a place in the document where it
//! has the same meaning, and discards everything but the record. The record is read
//! by the rules that read the document's own calls.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::analysis::{
    Analysis, Arguments, Event, Index, MeaningId, MeaningInfo, MeaningKind, NameId, NamePattern, OpenKind, OpenedFile,
    Origin, Pos, WrittenCommand,
};
use crate::headings::{self, Heading};
use crate::source::Text;
use crate::structure::OutlineEntry;

/// The argument a trial gives a command: a word no document or package uses.
pub const DUMMY: &str = "qzxdummy";

/// The most brace groups a trial gives a command that reads on for more.
pub const MOST_GROUPS: usize = 3;

/// What a trial reads: `command` with the dummy in each of `groups` brace groups.
pub fn trial_text(command: &str, groups: usize) -> String {
    format!("\\{command}{}.\n", format!("{{{DUMMY}}}").repeat(groups))
}

/// The record of a trial.
#[derive(Default)]
pub struct Tried {
    pub text: String,
    /// The names of the entries.
    pub names: Vec<Arc<str>>,
    /// The entries, whose positions in file 1 are in `text`. An assignment of `\relax`
    /// is implicit, also when the command made it itself: the name stays without a
    /// meaning.
    pub events: Vec<Event>,
    /// The names of the files that were looked for.
    pub sought: Vec<String>,
    /// The lines written for BibTeX or biber.
    pub citations: Vec<WrittenCommand>,
    pub naming: Vec<WrittenCommand>,
    /// The control sequences outside braces in the texts given to `\write` for files.
    pub named_in_writes: HashSet<Arc<str>>,
    /// `\pdfoutline` was carried out.
    pub outlines: bool,
    /// The values the count registers assigned had before.
    pub counts_before: Vec<(u16, i32)>,
    /// The level of the group the text was read in.
    pub level: u16,
    /// The trial was not cut short.
    pub ended: bool,
}

/// What a trial showed of a command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Learnt {
    /// How the command built names from its argument, in order, apart from names it
    /// gave a meaning itself.
    pub patterns: Vec<NamePattern>,
    /// The kinds of file it looked for by its argument. A command that takes images is
    /// not given files of TeX's library.
    pub files: HashSet<OpenedFile>,
    /// It wrote its argument as a key for BibTeX or biber.
    pub cites: bool,
    /// It wrote its argument as the name of a database for BibTeX or biber.
    pub names_databases: bool,
    pub heading: Option<Heading>,
    /// The control sequences outside braces in what it wrote to files, where a line names
    /// what it calls when it is read back.
    pub named_in_writes: HashSet<Arc<str>>,
    /// It made an entry of the PDF outline itself.
    pub outlines: bool,
    /// The command did all it does with one argument, so that it does nothing else
    /// than what is given here.
    pub conclusive: bool,
}

impl Learnt {
    /// What the trial of `command` showed; nothing when its text did not call it, as
    /// when the name has characters that are not letters there.
    pub fn of(command: &str, tried: Tried) -> Learnt {
        let Tried {
            text,
            names,
            mut events,
            sought,
            citations,
            naming,
            named_in_writes,
            outlines,
            counts_before,
            level,
            ended,
        } = tried;
        let called = events.iter().find_map(|e| match *e {
            Event::Call { name, site, .. } if site.file == 1 => Some((name, site)),
            _ => None,
        });
        let Some((name, site)) = called.filter(|&(name, _)| *names[name as usize] == *command) else {
            return Learnt::default();
        };
        let heading = headings::heading_of(&events, &counts_before, level);
        let assigned: HashSet<NameId> = events
            .iter()
            .filter_map(|e| match *e {
                Event::Define { name, implicit: false, .. } => Some(name),
                _ => None,
            })
            .collect();
        let files = files_named(&sought);
        let mut strings: Vec<Option<Arc<str>>> = Vec::new();
        let end = Pos { file: 1, line: 1, column: text.trim_end().len() as u32 };
        for file in &files {
            let kind = kind_of(file);
            strings.push(Some(Arc::from(file.as_str())));
            events.push(Event::Open { path: strings.len() as u32 - 1, kind, site, end });
        }
        let analysis = Analysis {
            names_of: (0..names.len() as u32).collect(),
            names,
            record: events.into_iter().collect(),
            opened: (0..strings.len() as u32).map(|i| (i, i)).collect(),
            strings,
            ..Analysis::default()
        };
        let texts = HashMap::from([(1, Text::new(Arc::from(text)))]);
        let arguments = Arguments::of(&analysis, &texts, &[], &HashSet::from([1]));
        let mut patterns: Vec<NamePattern> = Vec::new();
        for u in arguments.uses.iter().filter(|u| files.is_empty() && !assigned.contains(&u.name)) {
            let pattern = (u.prefix.clone(), u.suffix.clone());
            if !(pattern.0.is_empty() && pattern.1.is_empty()) && !patterns.contains(&pattern) {
                patterns.push(pattern);
            }
        }
        let opened = arguments.opened_files.get(&name).cloned().unwrap_or_default();
        let library = opened.iter().all(|f| f.kind == OpenKind::Input);
        let given = |lines: &[WrittenCommand]| lines.iter().any(|c| c.arguments.iter().any(|a| a == DUMMY));
        Learnt {
            patterns,
            files: opened.into_iter().map(|f| OpenedFile { library, ..f }).collect(),
            cites: given(&citations),
            names_databases: given(&naming),
            heading,
            named_in_writes,
            outlines,
            conclusive: ended,
        }
    }

    /// Whether the trial showed what kind of argument the command takes.
    pub fn knows_argument(&self) -> bool {
        !self.patterns.is_empty() || !self.files.is_empty() || self.cites || self.names_databases
    }
}

/// The extensions of the files pdfTeX reads as images.
pub const IMAGE_EXTENSIONS: [&str; 5] = ["pdf", "png", "jpg", "jpeg", "eps"];

fn kind_of(file: &str) -> OpenKind {
    let extension = Path::new(file).extension().and_then(|e| e.to_str()).unwrap_or_default();
    if IMAGE_EXTENSIONS.contains(&extension) { OpenKind::Image } else { OpenKind::Input }
}

/// The files with the dummy as their name among those looked for, as `\input` would
/// find them: a name without an extension stands for a `.tex` file, unless others
/// with an extension were looked for.
fn files_named(sought: &[String]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for name in sought.iter().filter(|n| n.contains(DUMMY)) {
        if Path::new(name).extension().is_some() && !files.contains(name) {
            files.push(name.clone());
        }
    }
    if files.is_empty() && sought.iter().any(|n| n.ends_with(DUMMY)) {
        files.push(format!("{DUMMY}.tex"));
    }
    files
}

/// What trials of commands showed, with the meaning that each command had.
pub type Results = HashMap<NameId, Vec<(Arc<MeaningInfo>, Arc<Learnt>)>>;

/// The answer to a request for a trial.
#[derive(Clone, Debug)]
pub enum Reply {
    Learnt(Arc<Learnt>),
    /// The command has the meaning asked about nowhere the engine can go back to.
    Nowhere,
    /// The engine was busy for as long as the caller waited, or was interrupted.
    NotNow,
}

/// Tries commands out, supplied by the host.
pub trait Trials: Send + Sync {
    /// Tries `command` where it has the meaning `meaning`, waiting until `give_up`
    /// returns true.
    fn try_out(&self, command: &str, meaning: &Arc<MeaningInfo>, give_up: &dyn Fn() -> bool) -> Reply;
}

/// No trial of `command`, with the meaning `origin` gives it, has ended yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotYet {
    pub command: NameId,
    pub origin: Origin,
}

type Known = HashMap<(NameId, MeaningId), Option<Arc<Learnt>>>;

/// What trials have shown since a build, by command and meaning.
#[derive(Default)]
pub struct Findings {
    known: Mutex<Known>,
    outline: OnceLock<Vec<OutlineEntry>>,
}

impl Findings {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The most commands of a document that are tried without being asked about.
const COMMANDS_TRIED: usize = 300;

impl Index {
    /// What a trial of `command` with the meaning `origin` gives it has shown, or `None`
    /// when it cannot be tried.
    pub fn known(&self, command: NameId, origin: Origin) -> Result<Option<Arc<Learnt>>, NotYet> {
        let Some(id) = self.meaning_id(command, origin) else { return Ok(None) };
        if let Some(known) = self.findings.known().get(&(command, id)) {
            return Ok(known.clone());
        }
        let Some(meaning) = self.macro_to_try(id) else { return Ok(None) };
        let mut tried = self.analysis.tried.get(&command).into_iter().flatten();
        let found = tried.find(|(tried, _)| tried.reads_as(meaning));
        found.map(|(_, learnt)| Some(learnt.clone())).ok_or(NotYet { command, origin })
    }

    /// What [`Index::known`] gives, after a trial if need be. [`NotYet`] when `give_up`
    /// returned true before that ended, or when the engine is gone.
    pub fn learnt(
        &self,
        command: NameId,
        origin: Origin,
        give_up: &dyn Fn() -> bool,
    ) -> Result<Option<Arc<Learnt>>, NotYet> {
        let known = self.known(command, origin);
        let (Err(not_yet), Some(id)) = (&known, self.meaning_id(command, origin)) else { return known };
        let (Some(meaning), Some(trials)) = (self.macro_to_try(id), &self.analysis.trials) else { return known };
        let found = match trials.try_out(self.analysis.name(command), meaning, give_up) {
            Reply::Learnt(learnt) => Some(learnt),
            Reply::Nowhere => None,
            Reply::NotNow => return Err(*not_yet),
        };
        self.findings.known().insert((command, id), found.clone());
        Ok(found)
    }

    fn macro_to_try(&self, id: MeaningId) -> Option<&Arc<MeaningInfo>> {
        self.analysis.trials.as_ref()?;
        self.analysis.meanings[id as usize].as_ref().filter(|m| m.kind == MeaningKind::Macro)
    }

    fn meaning_id(&self, name: NameId, origin: Origin) -> Option<MeaningId> {
        match origin {
            Origin::Initial => self.initial.get(&name).copied(),
            Origin::Assigned(assignment) => Some(assignment.meaning),
            Origin::Undefined => None,
        }
    }

    /// The commands that the document's source gives an argument, with the assignment
    /// behind each, except those that begin or end parts of the document. Each
    /// meaning of a command is there once.
    pub fn commands_with_arguments(&self) -> Vec<(NameId, Origin)> {
        let delimits = |name: &NameId| {
            self.closing_commands.contains_key(name) || self.closing_commands.values().any(|end| end == name)
        };
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        for call in headings::calls_with_arguments(self) {
            let meaning = self.meaning_id(call.name, call.origin);
            if found.len() < COMMANDS_TRIED && seen.insert((call.name, meaning)) && !delimits(&call.name) {
                found.push((call.name, call.origin));
            }
        }
        found
    }

    /// The document's outline, with the calls of heading commands that made no entry
    /// themselves.
    pub fn outline(&self) -> Vec<OutlineEntry> {
        self.findings.outline.get().cloned().unwrap_or_else(|| self.outline_so_far())
    }

    fn outline_so_far(&self) -> Vec<OutlineEntry> {
        let calls = headings::calls_with_arguments(self);
        let read_into_outline = self.commands_read_into_outline();
        let mut of_commands = headings::Known::default();
        for call in &calls {
            let command = (call.name, call.origin);
            let Ok(Some(learnt)) = self.known(call.name, call.origin) else { continue };
            if let Some(heading) = &learnt.heading {
                of_commands.numbering.entry(command).or_insert_with(|| heading.clone());
            }
            if learnt.outlines
                || read_into_outline.iter().any(|&name| learnt.named_in_writes.contains(self.analysis.name(name)))
            {
                of_commands.declaring.insert(command);
            }
        }
        headings::outline(self, &calls, &of_commands)
    }

    /// Settles the outline, once every command has been tried.
    pub fn settle_outline(&self) {
        let _ = self.findings.outline.set(self.outline_so_far());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: Pos = Pos { file: 1, line: 1, column: 4 };

    fn tried(names: &[&str], events: Vec<Event>, sought: &[&str]) -> Learnt {
        let mut all = vec![Event::Call { name: 0, site: SITE, math: false }];
        all.extend(events);
        let tried = Tried {
            text: trial_text("cmd", 1),
            names: std::iter::once("cmd").chain(names.iter().copied()).map(Arc::from).collect(),
            events: all,
            sought: sought.iter().map(|s| s.to_string()).collect(),
            level: 1,
            ..Tried::default()
        };
        Learnt::of("cmd", tried)
    }

    fn lookup(name: NameId) -> Event {
        let end = Pos { column: 14, ..SITE };
        Event::Lookup { name, site: SITE, end, defined: false }
    }

    #[test]
    fn a_name_built_from_the_argument_is_a_pattern() {
        let learnt = tried(&["r@qzxdummy", "other", "qzxdummy"], vec![lookup(1), lookup(2), lookup(3)], &[]);
        assert_eq!(learnt.patterns, [(Arc::from("r@"), Arc::from(""))]);
    }

    #[test]
    fn a_name_the_command_defines_is_not_one_it_refers_to() {
        let define = Event::Define { name: 1, site: SITE, level: 1, meaning: 0, implicit: false };
        assert!(!tried(&["c@qzxdummy"], vec![lookup(1), define], &[]).knows_argument());
        let undefined = Event::Define { name: 1, site: SITE, level: 1, meaning: 0, implicit: true };
        assert!(tried(&["c@qzxdummy"], vec![lookup(1), undefined], &[]).knows_argument());
    }

    #[test]
    fn files_are_told_apart_by_the_extensions_looked_for() {
        let kinds = |sought: &[&str]| {
            let files = tried(&[], Vec::new(), sought).files;
            let mut kinds: Vec<_> = files.into_iter().map(|f| (f.extension, f.kind, f.library)).collect();
            kinds.sort_by(|a, b| a.0.cmp(&b.0));
            kinds
        };
        assert_eq!(kinds(&["qzxdummy"]), [("tex".to_string(), OpenKind::Input, true)]);
        assert_eq!(kinds(&["article.cls", "qzxdummy.sty"]), [("sty".to_string(), OpenKind::Input, true)]);
        let images = [("mps".to_string(), OpenKind::Input, false), ("png".to_string(), OpenKind::Image, false)];
        assert_eq!(kinds(&["qzxdummy", "qzxdummy.png", "qzxdummy.mps"]), images);
        assert_eq!(kinds(&["cmr10.tfm"]), []);
    }

    #[test]
    fn a_text_that_calls_another_command_shows_nothing() {
        let tried = Tried {
            text: trial_text("a@b", 1),
            names: vec!["a".into(), "r@qzxdummy".into()],
            events: vec![Event::Call { name: 0, site: SITE, math: false }, lookup(1)],
            ..Tried::default()
        };
        assert_eq!(Learnt::of("a@b", tried), Learnt::default());
    }
}
