//! A language server that receives the editor's buffers, overlays the unsaved ones
//! on the project, keeps a preview built from them, and answers language requests
//! from the engine's record of the build ([`analysis::Analysis`]).
//!
//! What turns buffers into pages is a [`Builder`], supplied by the host: in
//! `fastex lsp`, fastex's own engine or TeX Live's pdfTeX.

pub mod analysis;
pub mod bib;
pub mod documents;
pub mod features;
pub mod root;
mod server;
pub mod shadow;
pub mod source;
pub mod syntax;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

pub use server::{Options, serve, serve_stdio};

/// The sources one build sees.
#[derive(Clone, Debug)]
pub struct Project {
    /// The root document.
    pub main: PathBuf,
    /// Every open buffer by its path on disk; these take precedence over the files.
    pub buffers: BTreeMap<PathBuf, Arc<str>>,
    /// Increases with every change to `main` or `buffers`.
    pub generation: u64,
}

impl Project {
    /// The directory relative names in the document resolve against.
    pub fn dir(&self) -> PathBuf {
        self.main.parent().map(PathBuf::from).unwrap_or_default()
    }
}

#[derive(Debug)]
pub enum BuildOutcome {
    /// Pages were produced and published; the string summarises the build.
    Built(String),
    /// A newer project superseded this one before it finished.
    Cancelled,
    Failed(String),
}

pub trait Builder: Send + 'static {
    /// Builds `project` and publishes its pages. Long builds poll `cancelled` and stop
    /// early once it returns true.
    fn build(&mut self, project: &Project, cancelled: &dyn Fn() -> bool) -> BuildOutcome;

    /// Asks the builder to record its builds for the language features.
    fn record_for_language_features(&mut self) {}

    /// The analysis of the build that just finished, when the builder recorded
    /// one. It is asked for after the build's pages are published, and gives
    /// up, returning `None`, once `cancelled` returns true.
    fn analysis(&mut self, cancelled: &dyn Fn() -> bool) -> Option<analysis::Analysis> {
        let _ = cancelled;
        None
    }
}
