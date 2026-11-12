mod compare;
mod engine;
mod engine_builder;
mod incremental;
mod lsp_preview;
mod server;
mod sourcemap;
mod synctex;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use fastex_dvi::{Conversion, Converter};
use fastex_font::FontStore;
use fastex_render::{GlyphPlacement, RasterOptions, Rasterizer};

use crate::engine::{Engine, Format, Output};
use crate::lsp_preview::EngineChoice;

#[derive(Parser)]
#[command(
    name = "fastex",
    about = "Live TeX preview (milestone 1: fed by DVI from stock pdfTeX)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve a live view of a document, rebuilding whenever its sources change.
    View {
        source: PathBuf,
        #[arg(long, value_enum)]
        format: Option<Format>,
        #[arg(long, default_value_t = 4711)]
        port: u16,
        /// Where TeX writes its output; defaults to a private temporary directory.
        #[arg(long)]
        out_dir: Option<PathBuf>,
    },
    /// Run a language server on stdio that previews the editor's unsaved buffers.
    Lsp {
        /// The root document; inferred from the open buffers when omitted.
        #[arg(long)]
        main: Option<PathBuf>,
        #[arg(long, value_enum)]
        format: Option<Format>,
        /// The engine that builds the preview; `auto` uses fastex for plain TeX and TeX Live for LaTeX.
        #[arg(long, value_enum, default_value_t = EngineChoice::Auto)]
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
    /// Render one page of a .tex or .dvi file to PNG or SVG.
    Render {
        source: PathBuf,
        #[arg(long, default_value_t = 1)]
        page: usize,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = 150.0)]
        dpi: f64,
        #[arg(long, value_enum)]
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

pub fn convert_file(
    dvi: &Path,
    converter: &mut Converter,
    store: &mut FontStore,
) -> Result<Conversion> {
    let data = std::fs::read(dvi).with_context(|| format!("cannot read {}", dvi.display()))?;
    converter
        .convert(&data, store)
        .with_context(|| format!("cannot interpret {}", dvi.display()))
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
        let engine = Engine::new(
            source,
            format,
            out_dir.unwrap_or_else(|| default_out_dir(source)),
        )?;
        let run = engine.run(Output::Dvi)?;
        for error in &run.errors {
            eprintln!("{error}");
        }
        run.output
            .with_context(|| format!("TeX produced no DVI:\n{}", run.log_tail))?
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
    let Some(page_data) = page
        .checked_sub(1)
        .and_then(|i| conversion.document.pages.get(i))
    else {
        bail!("page {page} does not exist; the document has {pages} pages");
    };
    match output.extension().and_then(|e| e.to_str()) {
        Some("svg") => std::fs::write(output, fastex_render::render_svg(page_data, &store))?,
        Some("png") => {
            let options = RasterOptions {
                dpi,
                snap_rules,
                glyph_placement: GlyphPlacement::Exact,
            };
            let pixmap = Rasterizer::new().render(page_data, &store, options);
            pixmap
                .save_png(output)
                .with_context(|| format!("cannot write {}", output.display()))?;
        }
        _ => bail!("output must end in .png or .svg, got {}", output.display()),
    }
    eprintln!("wrote page {page} of {pages} to {}", output.display());
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::View {
            source,
            format,
            port,
            out_dir,
        } => {
            let out_dir = out_dir.unwrap_or_else(|| default_out_dir(&source));
            server::run(&source, format, port, out_dir)
        }
        Command::Lsp {
            main,
            format,
            engine,
            port,
            debounce_ms,
            stdio: _,
        } => lsp_preview::run(
            main,
            format,
            engine,
            port,
            std::time::Duration::from_millis(debounce_ms),
        ),
        Command::Render {
            source,
            page,
            output,
            dpi,
            format,
            out_dir,
            no_snap_rules,
        } => render(&source, page, &output, dpi, format, out_dir, !no_snap_rules),
        Command::Compare {
            sources,
            dpi,
            work_dir,
            no_snap_rules,
            exact_glyphs,
        } => {
            let glyph_placement = if exact_glyphs {
                GlyphPlacement::Exact
            } else {
                GlyphPlacement::SplashCompatible
            };
            compare::run(
                &sources,
                dpi,
                &work_dir,
                RasterOptions {
                    dpi,
                    snap_rules: !no_snap_rules,
                    glyph_placement,
                },
            )
        }
        Command::CompareImage {
            image,
            pdf,
            page,
            dpi,
            diff,
        } => compare::image(&image, &pdf, page, dpi, diff.as_deref()),
    }
}
