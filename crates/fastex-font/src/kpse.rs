//! File lookup through `fastex-kpse`, an in-process kpathsea.

use std::sync::OnceLock;

pub use fastex_kpse::{Format, Kpse, KpseBuilder};

/// The process-wide kpathsea instance for pdfTeX's program name, read on first use and
/// shared by every [`crate::FontStore::new`].
pub fn pdftex() -> Kpse {
    static SHARED: OnceLock<Kpse> = OnceLock::new();
    SHARED.get_or_init(|| Kpse::new("pdftex")).clone()
}
