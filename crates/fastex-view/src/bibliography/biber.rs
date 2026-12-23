//! The installed `biber`, run on a copy of the `.bcf` file that names copies of its
//! data files, so that it reads the editor's buffers.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use fastex_bib::bibtex::History;
use fastex_lsp::analysis::{BibliographyMessage, BibliographyProblem};
use md5::{Digest, Md5};

use super::Output;
use super::inputs::{Inputs, SourceKind, datasources, escape_xml};
use crate::texlive::wait_for;

/// Waits until no other biber runs, or yields `None` once `cancelled` returns true.
fn turn(cancelled: &dyn Fn() -> bool) -> Option<MutexGuard<'static, ()>> {
    static RUNNING: Mutex<()> = Mutex::new(());
    loop {
        match RUNNING.try_lock() {
            Ok(turn) => return Some(turn),
            Err(TryLockError::Poisoned(turn)) => return Some(turn.into_inner()),
            Err(TryLockError::WouldBlock) if cancelled() => return None,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// Runs biber in `dir`, which is emptied first; `None` when `cancelled` returned true.
pub fn run(inputs: &Inputs, dir: &Path, cancelled: &dyn Fn() -> bool) -> Result<Option<Output>> {
    let Some(_turn) = turn(cancelled) else { return Ok(None) };
    let _ = std::fs::remove_dir_all(dir);
    let temporary = dir.join("tmp");
    std::fs::create_dir_all(&temporary).with_context(|| format!("cannot create {}", temporary.display()))?;
    let mut copies: Vec<(&str, PathBuf, &Path)> = Vec::new();
    for (i, source) in inputs.sources.iter().enumerate() {
        let Some(bytes) = &source.bytes else { continue };
        let copy = dir.join(format!("{i}")).join(Path::new(&source.name).file_name().unwrap_or_default());
        std::fs::create_dir_all(dir.join(format!("{i}")))?;
        std::fs::write(&copy, bytes).with_context(|| format!("cannot write {}", copy.display()))?;
        copies.push((&source.name, copy, source.path.as_deref().unwrap_or(Path::new(&source.name))));
    }
    let bcf = String::from_utf8_lossy(&inputs.commands);
    let project = inputs.main.parent().unwrap_or(Path::new("."));
    std::fs::write(dir.join(format!("{}.bcf", inputs.name)), naming_copies(&bcf, &copies, project))?;

    let mut command = Command::new("biber");
    command.current_dir(dir).env("TMPDIR", &temporary).env("PAR_GLOBAL_TMPDIR", std::env::temp_dir());
    if let Some(configuration) = inputs.sources.iter().position(|s| s.kind == SourceKind::Configuration) {
        command.arg("--configfile").arg(dir.join(format!("{configuration}")).join(&inputs.sources[configuration].name));
    }
    let child = command.arg(&inputs.name).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let child = child.map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => anyhow!(
            "{} needs biber for its bibliography, and biber is not on PATH: install it with `tlmgr install biber`",
            inputs.main.display()
        ),
        _ => anyhow!("cannot run biber: {error}"),
    })?;
    let Some(status) = wait_for(child, "biber", cancelled)? else { return Ok(None) };
    let read = |extension: &str| std::fs::read(dir.join(format!("{}.{extension}", inputs.name))).unwrap_or_default();
    let log = String::from_utf8_lossy(&read("blg")).into_owned();
    let log = copies
        .iter()
        .fold(log, |log, (_, copy, original)| log.replace(&*copy.to_string_lossy(), &original.to_string_lossy()));
    let originals: Vec<&Path> = copies.iter().map(|(_, _, original)| *original).collect();
    let messages = messages(&log, &originals);
    let history = match status.success() {
        true if messages.is_empty() => History::Spotless,
        true => History::Warnings,
        false => History::Errors,
    };
    Ok(Some(Output { bbl: read("bbl"), blg: log.into_bytes(), history, messages }))
}

fn naming_copies(bcf: &str, copies: &[(&str, PathBuf, &Path)], project: &Path) -> String {
    let mut text = String::with_capacity(bcf.len());
    let mut copied = 0;
    for source in datasources(bcf) {
        let copy = copies.iter().find(|(name, ..)| *name == source.name).map(|(_, copy, _)| copy.clone());
        let Some(path) = copy.or_else(|| source.pattern.then(|| project.join(&source.name))) else { continue };
        text.push_str(&bcf[copied..source.range.start]);
        text.push_str(&escape_xml(&path.to_string_lossy()));
        copied = source.range.end;
    }
    text.push_str(&bcf[copied..]);
    text
}

fn quoted_after<'a>(text: &'a str, before: &str) -> Option<&'a str> {
    let quoted = |at: usize| text[at + before.len()..].strip_prefix('\'')?.split('\'').next();
    text.match_indices(before).find_map(|(at, _)| quoted(at))
}

/// The database biber parses under the name `parsed`: a copy named by the MD5 sum of
/// the database's file name. Of several with that file name it is `reading`, the one
/// opened last, if that is among them.
fn database_parsed_as(parsed: &str, databases: &[&Path], reading: Option<&Path>) -> Option<PathBuf> {
    let sum = Path::new(parsed).file_name()?.to_str()?.split('_').next()?;
    let is_it = |path: &&Path| {
        let name = path.file_name().unwrap_or_default().as_encoded_bytes();
        Md5::digest(name).iter().map(|byte| format!("{byte:02x}")).collect::<String>() == sum
    };
    reading.filter(is_it).or_else(|| databases.iter().copied().find(is_it)).map(PathBuf::from)
}

/// The messages in biber's log on `databases`.
fn messages(log: &str, databases: &[&Path]) -> Vec<BibliographyMessage> {
    let mut found = Vec::new();
    let mut reading = None;
    for line in log.lines() {
        let Some((_, line)) = line.split_once("> ") else { continue };
        reading = quoted_after(line, "Found BibTeX data source ").map(PathBuf::from).or(reading);
        let (error, text) = match (line.strip_prefix("ERROR - "), line.strip_prefix("WARN - ")) {
            (Some(text), _) => (true, text),
            (_, Some(text)) => (false, text),
            _ => continue,
        };
        let missing = quoted_after(text, "database entry for ");
        let repeated = quoted_after(text, "Duplicate entry key: ");
        let key = missing
            .or(repeated)
            .or_else(|| ["entry key: ", "Entry ", "entry "].iter().find_map(|before| quoted_after(text, before)));
        let mut message = BibliographyMessage {
            error,
            text: text.to_string(),
            key: key.map(str::to_string),
            problem: match (missing, repeated) {
                (Some(_), _) => BibliographyProblem::MissingEntry,
                (_, Some(_)) => BibliographyProblem::RepeatedEntry,
                _ => BibliographyProblem::Other,
            },
            file: quoted_after(text, "in file ").map(PathBuf::from),
            section: text
                .rsplit_once("(section ")
                .and_then(|(_, rest)| rest.trim_end_matches(')').parse().ok())
                .unwrap_or_default(),
            ..BibliographyMessage::default()
        };
        let syntax = text.strip_prefix("BibTeX subsystem: ").and_then(|rest| rest.split_once(", line "));
        if let Some((parsed, (number, what))) = syntax.and_then(|(file, rest)| Some((file, rest.split_once(", ")?))) {
            message.line = number.parse().ok();
            message.text = what.to_string();
            message.file = database_parsed_as(parsed, databases, reading.as_deref()).or(reading.clone());
        }
        found.push(message);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_read_from_the_log() {
        let log = "[1] Config.pm:308> INFO - This is Biber 2.20\n\
                   [2] bibtex.pm:1519> INFO - Found BibTeX data source '/p/refs.bib'\n\
                   [3] Utils.pm:410> ERROR - BibTeX subsystem: /tmp/x/8fe4_1.utf8, line 2, syntax error: found \"@book\"\n\
                   [4] Biber.pm:131> WARN - I didn't find a database entry for 'missing' (section 0)\n\
                   [5] Biber.pm:136> INFO - ERRORS: 1\n";
        let found = messages(log, &[]);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].error, found[0].line), (true, Some(2)));
        assert_eq!(found[0].file, Some(PathBuf::from("/p/refs.bib")));
        assert_eq!(found[0].text, "syntax error: found \"@book\"");
        assert_eq!((found[1].error, found[1].key.as_deref()), (false, Some("missing")));
    }

    #[test]
    fn messages_name_the_database_the_key_and_the_problem() {
        let log = "[1] bibtex.pm:1519> INFO - Found BibTeX data source '/p/more.bib'\n\
                   [2] Biber.pm:131> WARN - BibTeX subsystem: /tmp/x/8fe4c9854184545302f21ebf0d47516c_1.utf8, line 4, warning: undefined macro \"foo\"\n\
                   [3] Biber.pm:131> WARN - Duplicate entry key: 'knuth' in file '/p/more.bib', skipping ...\n\
                   [4] Biber.pm:131> WARN - I didn't find a database entry for 'lost' (section 2)\n\
                   [5] Biber.pm:131> WARN - I didn't find a database entry for crossref 'nope' in entry 'bad' - ignoring (section 0)\n";
        let found = messages(log, &[Path::new("/p/refs.bib"), Path::new("/p/more.bib")]);
        assert_eq!(found[0].file.as_deref(), Some(Path::new("/p/refs.bib")), "named by the MD5 sum of refs.bib");
        let summary: Vec<_> = found[1..].iter().map(|m| (m.key.as_deref().unwrap(), m.problem, m.section)).collect();
        let expected = [
            ("knuth", BibliographyProblem::RepeatedEntry, 0),
            ("lost", BibliographyProblem::MissingEntry, 2),
            ("bad", BibliographyProblem::Other, 0),
        ];
        assert_eq!(summary, expected);
        assert_eq!(found[1].file.as_deref(), Some(Path::new("/p/more.bib")));
    }

    #[test]
    fn the_copy_of_the_control_file_names_the_copies() {
        let source = |attributes: &str, name: &str| format!("<bcf:datasource {attributes}>{name}</bcf:datasource>");
        let bcf = [
            source("type=\"file\" glob=\"false\"", "a.bib"),
            source("type=\"file\" glob=\"false\"", "lost.bib"),
            source("type=\"file\" glob=\"true\"", "*.bib"),
        ];
        let copies = [("a.bib", PathBuf::from("/s&t/0/a.bib"), Path::new("/p/a.bib"))];
        let named = naming_copies(&bcf.concat(), &copies, Path::new("/p"));
        let expected = [
            source("type=\"file\" glob=\"false\"", "/s&amp;t/0/a.bib"),
            source("type=\"file\" glob=\"false\"", "lost.bib"),
            source("type=\"file\" glob=\"true\"", "/p/*.bib"),
        ];
        assert_eq!(named, expected.concat());
    }
}
