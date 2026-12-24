mod bibliography;
mod carried;
mod compare;
mod fastex;
mod incremental;
mod language;
mod lsp_preview;
mod pdf;
mod reformatted;
mod server;
mod settling;
mod sourcemap;
mod synctex;
mod texlive;
mod trials;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use fastex_dvi::{Conversion, Converter};
use fastex_font::FontStore;
use fastex_lsp::Settings;
use fastex_lsp::format::Format;
use fastex_render::{GlyphPlacement, RasterOptions, Rasterizer};

use crate::bibliography::Maker;
use crate::lsp_preview::EngineChoice;
use crate::texlive::{Engine, Output};

#[derive(Parser)]
#[command(name = "fastex", about = "Live preview of TeX documents, built by fastex's own engine")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a language server on stdio that previews the editor's unsaved buffers.
    Lsp {
        /// The root document. This option, `--format` and `--output-directory` take
        /// precedence over the project's `fastex.toml`. When none of them nor the editor
        /// names a root document, it is inferred from the open buffers.
        #[arg(long)]
        main: Option<PathBuf>,
        /// `latex` or `plain`; when unset, the one a `%&pdftex` or `%&pdflatex` first line
        /// names, and otherwise LaTeX if the root document or a file it reads with
        /// `\input` has `\documentclass`.
        #[arg(long)]
        format: Option<Format>,
        /// Where the PDF is put and other runs of TeX on the document write their files,
        /// such as latexmk's `$out_dir`, relative to the root document's directory. It is
        /// searched as pdfTeX searches its `-output-directory`.
        #[arg(long)]
        output_directory: Option<String>,
        /// The engine that builds the preview: fastex, or TeX Live's pdfTeX for comparison.
        #[arg(long, value_enum, default_value_t = EngineChoice::Fastex)]
        engine: EngineChoice,
        /// Port for the preview; 0 picks a free one.
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// How long the buffers must stay unchanged before a rebuild starts.
        #[arg(long, default_value_t = 80)]
        debounce_ms: u64,
        /// Accepted for language clients that always pass it; stdio is the only transport.
        #[arg(long)]
        stdio: bool,
    },
    /// Make a PDF with TeX Live's pdfTeX, run until the auxiliary files stay the same, and
    /// print its path.
    Pdf {
        /// The root document, or a file of its project.
        file: PathBuf,
        /// The root document. This option, `--format` and `--output-directory` take
        /// precedence over the project's `fastex.toml`.
        #[arg(long)]
        main: Option<PathBuf>,
        /// `latex` or `plain`; when unset, detected as by `fastex lsp`.
        #[arg(long)]
        format: Option<Format>,
        /// Where the PDF is put, relative to the root document's directory; that directory
        /// itself when unset. Files of other runs of TeX are looked for there first.
        #[arg(long)]
        output_directory: Option<String>,
    },
    /// Render one page of a .tex or .dvi file to PNG or SVG.
    Render {
        source: PathBuf,
        #[arg(long, default_value_t = 1)]
        page: usize,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = 150.0)]
        dpi: f64,
        #[arg(long)]
        format: Option<Format>,
        #[arg(long)]
        out_dir: Option<PathBuf>,
        #[arg(long)]
        no_snap_rules: bool,
    },
    /// Compare our rendering against pdftoppm's rendering of pdfTeX's PDF.
    Compare {
        sources: Vec<PathBuf>,
        #[arg(long, default_value_t = 150.0)]
        dpi: f64,
        /// Directory for TeX output, renders and difference images.
        #[arg(long)]
        work_dir: PathBuf,
        #[arg(long)]
        no_snap_rules: bool,
        /// Place glyphs exactly instead of imitating poppler's quarter-pixel glyph cache.
        #[arg(long)]
        exact_glyphs: bool,
        /// Draw the pages fastex's own engine builds in PDF mode instead of TeX Live's DVI.
        #[arg(long)]
        fastex: bool,
    },
    /// Compare a PNG of one page, such as a viewer screenshot, against pdftoppm's rendering of a PDF.
    CompareImage {
        image: PathBuf,
        pdf: PathBuf,
        #[arg(long, default_value_t = 1)]
        page: usize,
        #[arg(long, default_value_t = 96.0)]
        dpi: f64,
        /// Where to write the difference image.
        #[arg(long)]
        diff: Option<PathBuf>,
    },
}

pub fn default_out_dir(source: &Path) -> PathBuf {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    std::env::temp_dir().join(format!("fastex-{}-{stem}", std::process::id()))
}

pub fn convert_file(dvi: &Path, converter: &mut Converter, store: &mut FontStore) -> Result<Conversion> {
    let data = std::fs::read(dvi).with_context(|| format!("cannot read {}", dvi.display()))?;
    converter.convert(&data, store).with_context(|| format!("cannot interpret {}", dvi.display()))
}

fn render(
    source: &Path,
    page: usize,
    output: &Path,
    dpi: f64,
    format: Option<Format>,
    out_dir: Option<PathBuf>,
    snap_rules: bool,
) -> Result<()> {
    let dvi = if source.extension().is_some_and(|e| e == "dvi") {
        source.to_path_buf()
    } else {
        let engine = Engine::new(source, format, out_dir.unwrap_or_else(|| default_out_dir(source)))?;
        let scratch = tempfile::tempdir().context("cannot create a scratch directory")?;
        let run = engine.run_until_settled(Output::Dvi, &mut Maker::new(scratch.path().to_path_buf()))?;
        for error in &run.errors {
            eprintln!("{error}");
        }
        run.output.with_context(|| format!("TeX produced no DVI:\n{}", run.log_tail))?
    };
    let mut store = FontStore::new();
    let mut converter = Converter::new();
    let started = std::time::Instant::now();
    let conversion = convert_file(&dvi, &mut converter, &mut store)?;
    let cold = started.elapsed();
    let started = std::time::Instant::now();
    convert_file(&dvi, &mut converter, &mut store)?;
    let warm = started.elapsed();
    eprintln!(
        "DVI to display list: {:.1} ms cold (font loading included), {:.1} ms warm; {} glyphs, {} rules",
        cold.as_secs_f64() * 1000.0,
        warm.as_secs_f64() * 1000.0,
        conversion.stats.glyphs,
        conversion.stats.rules
    );
    for warning in store.kpse.warnings().iter().chain(&conversion.warnings) {
        eprintln!("warning: {warning}");
    }
    let pages = conversion.document.pages.len();
    let Some(page_data) = page.checked_sub(1).and_then(|i| conversion.document.pages.get(i)) else {
        bail!("page {page} does not exist; the document has {pages} pages");
    };
    match output.extension().and_then(|e| e.to_str()) {
        Some("svg") => std::fs::write(output, fastex_render::render_svg(page_data, &store))?,
        Some("png") => {
            let options = RasterOptions { dpi, snap_rules, glyph_placement: GlyphPlacement::Exact };
            let pixmap = Rasterizer::new().render(page_data, &store, options);
            pixmap.save_png(output).with_context(|| format!("cannot write {}", output.display()))?;
        }
        _ => bail!("output must end in .png or .svg, got {}", output.display()),
    }
    eprintln!("wrote page {page} of {pages} to {}", output.display());
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Lsp { main, format, output_directory, engine, port, debounce_ms, stdio: _ } => {
            let settings = Settings { main, format, output_directory, ..Settings::default() };
            lsp_preview::run(settings, engine, port, std::time::Duration::from_millis(debounce_ms))
        }
        Command::Pdf { file, main, format, output_directory } => {
            let pdf =
                pdf::make_from_command_line(&file, Settings { main, format, output_directory, ..Settings::default() })?;
            for error in &pdf.errors {
                eprintln!("{error}");
            }
            println!("{}", pdf.path.display());
            Ok(())
        }
        Command::Render { source, page, output, dpi, format, out_dir, no_snap_rules } => {
            render(&source, page, &output, dpi, format, out_dir, !no_snap_rules)
        }
        Command::Compare { sources, dpi, work_dir, no_snap_rules, exact_glyphs, fastex } => {
            let glyph_placement = if exact_glyphs { GlyphPlacement::Exact } else { GlyphPlacement::SplashCompatible };
            let options = RasterOptions { dpi, snap_rules: !no_snap_rules, glyph_placement };
            compare::run(&sources, dpi, &work_dir, options, fastex)
        }
        Command::CompareImage { image, pdf, page, dpi, diff } => {
            compare::image(&image, &pdf, page, dpi, diff.as_deref())
        }
    }
}
