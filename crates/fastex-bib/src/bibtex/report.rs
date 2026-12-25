use super::{Step, Stop};

/// How badly a run went, as BibTeX records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum History {
    Spotless,
    Warnings,
    Errors,
    Fatal,
}

impl History {
    /// The exit status of the `bibtex` command; warnings do not affect it.
    pub fn exit_status(self) -> i32 {
        match self {
            Self::Spotless | Self::Warnings => 0,
            Self::Errors => 2,
            Self::Fatal => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
    Fatal,
}

/// A warning or an error, without the lines that say where it occurred.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub severity: Severity,
    pub text: String,
    /// The file being read, named as in BibTeX's own report, and the number of
    /// the line reached. For an error in executing a style, this is the
    /// command of the style file being carried out.
    pub file: Option<String>,
    pub line: Option<usize>,
    /// The citation key of the entry concerned.
    pub entry: Option<String>,
}

#[derive(Default)]
struct Place {
    text_end: Option<usize>,
    file: Option<String>,
    line: Option<usize>,
    entry: Option<String>,
}

pub(super) struct Report {
    pub(super) terminal: Vec<u8>,
    pub(super) log: Vec<u8>,
    pub(super) messages: Vec<Message>,
    history: History,
    count: usize,
    message_start: usize,
    place: Place,
    max_memory: usize,
}

impl Report {
    pub(super) fn new(max_memory: usize) -> Self {
        Self {
            terminal: Vec::new(),
            log: Vec::new(),
            messages: Vec::new(),
            history: History::Spotless,
            count: 0,
            message_start: 0,
            place: Place::default(),
            max_memory,
        }
    }

    pub(super) fn history(&self) -> History {
        self.history
    }

    pub(super) fn print(&mut self, text: impl AsRef<[u8]>) {
        self.terminal.extend_from_slice(text.as_ref());
        self.log.extend_from_slice(text.as_ref());
    }

    pub(super) fn log(&mut self, text: impl AsRef<[u8]>) {
        self.log.extend_from_slice(text.as_ref());
    }

    pub(super) fn reallocated(&mut self, array: &str, element_size: usize, from: usize, to: usize) {
        self.log(format!("Reallocated {array} (elt_size={element_size}) to {to} items from {from}.\n"));
    }

    /// Declares that what has been printed so far is not part of the next message.
    pub(super) fn begin_message(&mut self) {
        self.message_start = self.terminal.len();
        self.place = Place::default();
    }

    /// Forgets what has been printed, which nobody is to see.
    pub(super) fn forget(&mut self) {
        self.terminal.clear();
        self.log.clear();
        self.messages.clear();
        self.begin_message();
    }

    /// Declares that the text of the message ends here and its place follows.
    pub(super) fn end_text(&mut self) {
        self.place.text_end.get_or_insert(self.terminal.len());
    }

    pub(super) fn set_file(&mut self, file: &[u8]) {
        self.end_text();
        self.place.file = Some(String::from_utf8_lossy(file).into_owned());
    }

    pub(super) fn set_place(&mut self, file: &[u8], line: usize) {
        self.set_file(file);
        self.place.line = Some(line);
    }

    pub(super) fn set_entry(&mut self, key: &[u8]) {
        self.place.entry = Some(String::from_utf8_lossy(key).into_owned());
    }

    fn end_message(&mut self, severity: Severity) {
        let place = std::mem::take(&mut self.place);
        let text = &self.terminal[self.message_start..place.text_end.unwrap_or(self.terminal.len())];
        let text = String::from_utf8_lossy(text);
        let text = text.trim();
        self.messages.push(Message {
            severity,
            text: text.strip_prefix("Warning--").unwrap_or(text).to_string(),
            file: place.file,
            line: place.line,
            entry: place.entry,
        });
        self.begin_message();
    }

    pub(super) fn mark_warning(&mut self) {
        match self.history {
            History::Warnings => self.count += 1,
            History::Spotless => {
                self.history = History::Warnings;
                self.count = 1;
            }
            _ => {}
        }
        self.end_message(Severity::Warning);
    }

    pub(super) fn mark_error(&mut self) {
        if self.history < History::Errors {
            self.history = History::Errors;
            self.count = 1;
        } else {
            self.count += 1;
        }
        self.end_message(Severity::Error);
    }

    fn mark_fatal(&mut self) -> Stop {
        self.history = History::Fatal;
        self.end_message(Severity::Fatal);
        Stop::Fatal
    }

    pub(super) fn overflow(&mut self, what: &str, limit: usize) -> Stop {
        self.print(format!("Sorry---you've exceeded BibTeX's {what}{limit}\n"));
        self.mark_fatal()
    }

    pub(super) fn confusion(&mut self, what: &str) -> Stop {
        self.print(what);
        self.end_text();
        self.print("---this can't happen\n*Please notify the BibTeX maintainer*\n");
        self.mark_fatal()
    }

    pub(super) fn check_memory(&mut self, bytes: usize) -> Step {
        if bytes > self.max_memory { Err(self.overflow("memory size ", self.max_memory)) } else { Ok(()) }
    }

    pub(super) fn print_history(&mut self) {
        let count = self.count;
        match self.history {
            History::Spotless => {}
            History::Warnings if count == 1 => self.print("(There was 1 warning)\n"),
            History::Warnings => self.print(format!("(There were {count} warnings)\n")),
            History::Errors if count == 1 => self.print("(There was 1 error message)\n"),
            History::Errors => self.print(format!("(There were {count} error messages)\n")),
            History::Fatal => self.print("(That was a fatal error)\n"),
        }
    }
}
