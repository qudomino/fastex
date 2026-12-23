//! BibTeX, run in process on the files found for it.

use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

use anyhow::{Result, bail};
use fastex_bib::bibtex::{self, Failure, FileKind, Message, Options, Severity};
use fastex_lsp::analysis::{BibliographyMessage, BibliographyProblem};

use super::Output;
use super::inputs::{Inputs, SourceKind};
use crate::fastex::panic_message;

/// Runs BibTeX; `None` when `cancelled` returned true.
pub fn run(inputs: &Inputs, options: &Options, cancelled: &dyn Fn() -> bool) -> Result<Option<Output>> {
    let files = |name: &[u8], kind| {
        let name = String::from_utf8_lossy(name);
        let bytes = match kind {
            FileKind::Auxiliary => inputs.auxiliary.iter().find(|(n, _)| *n == name).map(|(_, bytes)| bytes),
            FileKind::Style => inputs.source(&name, SourceKind::Style),
            FileKind::Database => inputs.source(&name, SourceKind::Database),
        };
        bytes.map(|bytes| Cow::Borrowed(&bytes[..]))
    };
    match catch_unwind(AssertUnwindSafe(|| bibtex::run(&inputs.name, &files, options, cancelled))) {
        Ok(Ok(output)) => Ok(Some(Output {
            messages: output.messages.into_iter().map(|message| located(message, inputs)).collect(),
            bbl: output.bbl,
            blg: output.blg,
            history: output.history,
        })),
        Ok(Err(Failure::Cancelled)) => Ok(None),
        Ok(Err(failure)) => Err(failure.into()),
        Err(payload) => bail!("BibTeX panicked: {}", panic_message(payload.as_ref())),
    }
}

fn located(message: Message, inputs: &Inputs) -> BibliographyMessage {
    let problem = match message.text.as_str() {
        "Repeated entry" => BibliographyProblem::RepeatedEntry,
        text if text.starts_with("I didn't find a database entry for ") => BibliographyProblem::MissingEntry,
        _ => BibliographyProblem::Other,
    };
    let place = message.file.as_deref().zip(message.line);
    BibliographyMessage {
        error: message.severity != Severity::Warning,
        text: message.text,
        problem,
        written: place.and_then(|(name, line)| inputs.auxiliary_line(name, line)),
        file: message.file.map(|name| inputs.path_of(&name).unwrap_or(PathBuf::from(name))),
        line: message.line.and_then(|line| line.try_into().ok()),
        key: message.entry,
        ..BibliographyMessage::default()
    }
}
