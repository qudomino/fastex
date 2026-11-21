//! A language server whose only job is to receive the editor's buffers, overlay the
//! unsaved ones on the project, and keep a preview built from them. It advertises
//! nothing but document synchronisation, so it runs beside a full language server
//! such as texlab.
//!
//! What turns buffers into pages is a [`Builder`], supplied by the host: in
//! `fastex lsp`, fastex's own engine or TeX Live's pdfTeX.

pub mod bib;
pub mod documents;
pub mod root;
mod server;
pub mod shadow;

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
}
