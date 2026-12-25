//! A language server that receives the editor's buffers, overlays the unsaved ones
//! on the project, keeps a preview built from them, and answers language requests
//! from the engine's record of the build ([`analysis::Analysis`]).
//!
//! What turns buffers into pages is a [`Builder`], supplied by the host: in
//! `fastex lsp`, fastex's own engine or TeX Live's pdfTeX.

pub mod analysis;
pub mod arguments;
mod bibliography;
pub mod documents;
pub mod features;
pub mod format;
pub mod formatting;
mod headings;
mod pdf;
mod pending;
mod requests;
pub mod root;
mod server;
pub mod settings;
pub mod shadow;
pub mod source;
pub mod structure;
pub mod syntax;
pub mod trials;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;

pub use pdf::{PDF_REQUEST, Pdf, PdfMaker};
pub use server::{Options, Revealed, serve, serve_stdio};
pub use settings::Settings;

/// A place in a source file: `line` counts from 1, `column` is a byte offset into
/// the line counted from 0 when it is known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceLocation {
    pub file: PathBuf,
    pub line: u32,
    pub column: Option<u32>,
}

/// What a preview tells the editor.
#[derive(Clone, Debug)]
pub enum FromPreview {
    /// The source of a place that was clicked, which the editor is to show.
    Clicked(SourceLocation),
    /// Why a picture is missing.
    MissingPicture(String),
}

/// The sources one build sees.
#[derive(Clone, Debug)]
pub struct Project {
    /// The root document.
    pub main: PathBuf,
    /// Every open buffer by its path on disk; these take precedence over the files.
    pub buffers: BTreeMap<PathBuf, Arc<str>>,
    /// What the project fixes about the build, or why its `fastex.toml` cannot be used.
    pub settings: Result<Settings, String>,
    /// Increases with every change to `main` or `buffers`.
    pub generation: u64,
    /// The generation whose text formatting turned into this one, without another change.
    pub reformats: Option<u64>,
}

impl Project {
    /// The directory relative names in the document resolve against.
    pub fn dir(&self) -> PathBuf {
        self.main.parent().map(PathBuf::from).unwrap_or_default()
    }

    /// The text of `path` as the build sees it.
    pub fn read(&self, path: &Path) -> Option<Arc<str>> {
        self.buffers.get(path).cloned().or_else(|| root::read_from_disk(path))
    }
}

/// Whether a running build is to stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cancel {
    No,
    /// Something newer waits to be built. The build may still finish if that is sure not to
    /// take long.
    ForNewer,
    AtOnce,
}

#[derive(Debug)]
pub enum BuildOutcome {
    /// Pages were produced and published; the string summarises the build.
    Built(String),
    /// A newer project superseded this one before it finished.
    Cancelled,
    Failed(String),
}

/// Lets a [`Builder`] reach the server from threads of its own.
#[derive(Clone)]
pub struct Host {
    wake: Arc<dyn Fn() + Send + Sync>,
    log: Arc<dyn Fn(bool, String) + Send + Sync>,
}

impl Host {
    /// Makes the server ask [`Builder::wants_another_build`].
    pub fn wake(&self) {
        (self.wake)();
    }

    /// Writes to the editor's log.
    pub fn log(&self, message: String) {
        (self.log)(false, message);
    }

    /// Writes a warning to the editor's log.
    pub fn warn(&self, message: String) {
        (self.log)(true, message);
    }
}

pub trait Builder: Send + 'static {
    /// Called once, before the first build.
    fn connect(&mut self, host: Host) {
        let _ = host;
    }

    /// Builds `project` and publishes its pages. Long builds poll `cancelled` and stop
    /// early as it says.
    fn build(&mut self, project: &Project, cancelled: &dyn Fn() -> Cancel) -> BuildOutcome;

    /// Whether the project built last should be built again although its sources are
    /// the same, because it left files for the next build that differ from those it read,
    /// or something else the build reads has changed. It is asked after each build and
    /// whenever the builder calls [`Host::wake`], which to a build made because this
    /// returned true is the same as a newer project.
    fn wants_another_build(&mut self) -> bool {
        false
    }

    /// Called when the project built last is not to be built again for now. Returns a
    /// warning when formatting changed what the project's pages look like, or when the
    /// preview cannot draw something on them.
    fn settled(&mut self, project: &Project) -> Option<String> {
        let _ = project;
        None
    }

    /// Asks the builder to record its builds for the language features.
    fn record_for_language_features(&mut self) {}

    /// The analysis of the build that just finished, when the builder recorded
    /// one. It is asked for after the build's pages are published, and gives
    /// up, returning `None`, once `cancelled` returns true; it may then be asked for again.
    fn analysis(&mut self, cancelled: &dyn Fn() -> bool) -> Option<analysis::Analysis> {
        let _ = cancelled;
        None
    }
}
