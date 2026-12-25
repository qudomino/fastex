//! Pixel comparison of our rendering against pdfTeX's PDF rasterised by pdftoppm.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use fastex_display::Page;
use fastex_dvi::Converter;
use fastex_font::FontStore;
use fastex_lsp::{Cancel, Settings};
use fastex_render::{RasterOptions, Rasterizer, to_gray};

use crate::bibliography::{Maker, build_until_settled};
use crate::fastex::{FastexEngine, Job, Outcome};
use crate::texlive::{Engine, Output, detect_format};

const INK: u8 = 128;
const TOLERANCE: i32 = 64;

pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

fn read_pgm(path: &Path) -> Result<Gray> {
    let data = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut fields = Vec::new();
    let mut pos = 0;
    while fields.len() < 4 {
        while pos < data.len() && data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if data.get(pos) == Some(&b'#') {
            while pos < data.len() && data[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        let start = pos;
        while pos < data.len() && !data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        fields.push(String::from_utf8_lossy(&data[start..pos]).into_owned());
    }
    if fields[0] != "P5" || fields[3] != "255" {
        bail!("{} is not an 8-bit binary PGM", path.display());
    }
    let width: usize = fields[1].parse()?;
    let height: usize = fields[2].parse()?;
    let pixels = data.get(pos + 1..pos + 1 + width * height).context("PGM pixel data is truncated")?.to_vec();
    Ok(Gray { width, height, pixels })
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics {
    pub mean_abs: f64,
    pub ink: usize,
    pub strict: usize,
    pub tolerant: usize,
}

fn neighbourhood_mismatch(a: &Gray, b: &Gray, x: usize, y: usize) -> bool {
    let value = a.pixels[y * a.width + x] as i32;
    for dy in -1i32..=1 {
        for dx in -1i32..=1 {
            let (nx, ny) = (x as i32 + dx, y as i32 + dy);
            if nx < 0 || ny < 0 || nx >= b.width as i32 || ny >= b.height as i32 {
                continue;
            }
            if (b.pixels[ny as usize * b.width + nx as usize] as i32 - value).abs() <= TOLERANCE {
                return false;
            }
        }
    }
    true
}

pub fn compare(ours: &Gray, reference: &Gray, diff_path: Option<&Path>) -> Result<Metrics> {
    if ours.width != reference.width || ours.height != reference.height {
        bail!("size mismatch: ours {}x{}, reference {}x{}", ours.width, ours.height, reference.width, reference.height);
    }
    let mut metrics = Metrics::default();
    let mut total = 0u64;
    let mut diff = tiny_skia::Pixmap::new(ours.width as u32, ours.height as u32).context("empty page")?;
    let pixels = diff.pixels_mut();
    for y in 0..ours.height {
        for x in 0..ours.width {
            let i = y * ours.width + x;
            let (a, b) = (ours.pixels[i] as i32, reference.pixels[i] as i32);
            total += (a - b).unsigned_abs() as u64;
            if reference.pixels[i] < INK {
                metrics.ink += 1;
            }
            if (a - b).abs() > TOLERANCE {
                metrics.strict += 1;
            }
            let ours_extra = neighbourhood_mismatch(ours, reference, x, y);
            let reference_extra = neighbourhood_mismatch(reference, ours, x, y);
            let color = if ours_extra || reference_extra {
                metrics.tolerant += 1;
                if a < b { [220, 0, 0] } else { [0, 60, 220] }
            } else {
                let shade = (155 + reference.pixels[i] as u32 * 100 / 255) as u8;
                [shade, shade, shade]
            };
            pixels[i] = tiny_skia::PremultipliedColorU8::from_rgba(color[0], color[1], color[2], 255).unwrap();
        }
    }
    metrics.mean_abs = total as f64 / ours.pixels.len() as f64;
    if let Some(path) = diff_path {
        diff.save_png(path)?;
    }
    Ok(metrics)
}

fn gray_from_pixmap(pixmap: &tiny_skia::Pixmap) -> Gray {
    Gray { width: pixmap.width() as usize, height: pixmap.height() as usize, pixels: to_gray(pixmap) }
}

fn rasterise_reference(pdf: &Path, page: usize, dpi: f64, out: &Path) -> Result<Gray> {
    let prefix = out.with_extension("");
    let status = Command::new("pdftoppm")
        .args(["-gray", "-r", &dpi.to_string(), "-f", &page.to_string(), "-l", &page.to_string(), "-singlefile"])
        .arg(pdf)
        .arg(&prefix)
        .status()
        .context("cannot run pdftoppm; is poppler installed?")?;
    if !status.success() {
        bail!("pdftoppm failed on {} page {page}", pdf.display());
    }
    read_pgm(out)
}

fn rasterise_mupdf(pdf: &Path, page: usize, dpi: f64, out: &Path) -> Option<Gray> {
    let status = Command::new("mutool")
        .args(["draw", "-q", "-r", &dpi.to_string(), "-c", "gray", "-o"])
        .arg(out)
        .arg(pdf)
        .arg(page.to_string())
        .status()
        .ok()?;
    status.success().then(|| read_pgm(out).ok()).flatten()
}

struct TracedGlyph {
    name: Option<String>,
    x: f64,
    y: f64,
}

fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let start = line.find(&key)? + key.len();
    let end = line[start..].find('"')? + start;
    Some(&line[start..end])
}

fn trace_glyphs(pdf: &Path, page: usize) -> Option<Vec<TracedGlyph>> {
    let output = Command::new("mutool").arg("trace").arg(pdf).arg(page.to_string()).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut glyphs = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if !line.starts_with("<g ") || attribute(line, "glyph").is_none() {
            continue;
        }
        glyphs.push(TracedGlyph {
            name: attribute(line, "glyph").map(str::to_string),
            x: attribute(line, "x")?.parse().ok()?,
            y: attribute(line, "y")?.parse().ok()?,
        });
    }
    Some(glyphs)
}

struct LayoutCheck {
    ours: usize,
    reference: usize,
    name_mismatches: usize,
    max_error_bp: f64,
}

fn check_layout(page: &fastex_display::Page, store: &FontStore, traced: &[TracedGlyph]) -> LayoutCheck {
    use fastex_display::{GlyphSource, ItemKind, SP_PER_BP};
    let height_bp = page.height as f64 / SP_PER_BP;
    let ours: Vec<(String, f64, f64)> = page
        .items
        .iter()
        .filter(|item| page.shows(item))
        .filter_map(|item| match item.kind {
            ItemKind::Glyph { font, glyph, x, y } => {
                let face = store.font(font)?.face;
                let name = store.face_info(face)?.font.glyph_names.get(glyph.0 as usize)?.clone();
                Some((name, x as f64 / SP_PER_BP, height_bp - y as f64 / SP_PER_BP))
            }
            _ => None,
        })
        .collect();
    let mut check = LayoutCheck { ours: ours.len(), reference: traced.len(), name_mismatches: 0, max_error_bp: 0.0 };
    for ((name, x, y), t) in ours.iter().zip(traced) {
        if t.name.as_ref().is_some_and(|traced| traced != name) {
            check.name_mismatches += 1;
        }
        check.max_error_bp = check.max_error_bp.max((x - t.x).abs()).max((y - t.y).abs());
    }
    check
}

fn fit_to(image: &Gray, width: usize, height: usize) -> Gray {
    let mut pixels = vec![255u8; width * height];
    for y in 0..height.min(image.height) {
        let columns = width.min(image.width);
        pixels[y * width..y * width + columns]
            .copy_from_slice(&image.pixels[y * image.width..y * image.width + columns]);
    }
    Gray { width, height, pixels }
}

/// Compares a screenshot of one page, cropped or padded with white to the size of
/// the reference, against pdftoppm's rendering of that page of `pdf`, and prints
/// the metrics as one JSON line.
pub fn image(png: &Path, pdf: &Path, page: usize, dpi: f64, diff: Option<&Path>) -> Result<()> {
    let pixmap = tiny_skia::Pixmap::load_png(png).with_context(|| format!("cannot read {}", png.display()))?;
    let reference_path = png.with_extension("ref.pgm");
    let reference = rasterise_reference(pdf, page, dpi, &reference_path)?;
    let ours = fit_to(&gray_from_pixmap(&pixmap), reference.width, reference.height);
    let metrics = compare(&ours, &reference, diff)?;
    println!(
        "{}",
        serde_json::json!({
            "width": reference.width,
            "height": reference.height,
            "screenshot": [pixmap.width(), pixmap.height()],
            "mean_abs": metrics.mean_abs,
            "ink": metrics.ink,
            "strict": metrics.strict,
            "tolerant": metrics.tolerant,
            "strict_pct": percent(metrics.strict, metrics.ink),
            "tolerant_pct": percent(metrics.tolerant, metrics.ink),
        })
    );
    Ok(())
}

fn run_until_settled(engine: &Engine, output: Output, maker: &mut Maker) -> Result<PathBuf> {
    let run = engine.run_until_settled(output, maker)?;
    run.output.with_context(|| format!("{} produced no {output:?} output:\n{}", engine.source.display(), run.log_tail))
}

fn percent(part: usize, whole: usize) -> f64 {
    if whole == 0 { 0.0 } else { 100.0 * part as f64 / whole as f64 }
}

fn fastex_pages(
    engine: &FastexEngine,
    source: &Path,
    store: &mut FontStore,
    maker: &mut Maker,
) -> Result<Vec<Arc<Page>>> {
    let source = source.canonicalize().with_context(|| format!("cannot find {}", source.display()))?;
    let dir = source.parent().context("the source has no directory")?.to_path_buf();
    let main = source.file_name().context("the source has no file name")?.to_string_lossy().into_owned();
    let settings = Settings::of_project(&source)?;
    let format = settings.format.map_or_else(|| detect_format(&source), Ok)?;
    let output_directory = settings.output_directory.as_deref();
    let done = build_until_settled(maker, &source, output_directory, |bibliographies| {
        let job = Job {
            dir: dir.clone(),
            main: main.clone(),
            buffers: Vec::new(),
            format,
            output_directory: settings.output_directory.clone(),
            bibliographies,
            store: std::mem::take(store),
            on_page: None,
            language: false,
        };
        let mut done = engine.build(job, &|| Cancel::No)?;
        *store = std::mem::take(&mut done.store);
        let traces = done.traces.take();
        Ok((done, traces))
    })?;
    match done.outcome {
        Outcome::Finished { success: true } => Ok(done.pages),
        outcome => bail!("fastex did not build {}: {outcome:?} {:?}", source.display(), done.errors),
    }
}

/// Compares each page of each source, drawn either from TeX Live's DVI or, with
/// `fastex`, by fastex's own engine in PDF mode, with pdftoppm's rendering of
/// pdfTeX's PDF.
pub fn run(sources: &[PathBuf], dpi: f64, work_dir: &Path, options: RasterOptions, fastex: bool) -> Result<()> {
    std::fs::create_dir_all(work_dir)?;
    let mut store = FontStore::new();
    let mut converter = Converter::new();
    let mut rasterizer = Rasterizer::new();
    let mut maker = Maker::new(work_dir.join("bibliography"));
    let fastex = match fastex {
        false => None,
        true => {
            let scratch = work_dir.join("fastex-formats");
            std::fs::create_dir_all(&scratch)?;
            Some(FastexEngine::start(scratch)?)
        }
    };
    println!(
        "dpi {dpi}; ink = reference pixels darker than {INK}; strict = |diff| > {TOLERANCE}; tolerant = no pixel within 1px in the other image is within {TOLERANCE}"
    );
    println!(
        "layout = glyphs ours/PDF, glyph-name mismatches, max origin error in bp, against `mutool trace` of the PDF"
    );
    println!(
        "| document | page | layout | mean abs diff | strict px (% of ink) | tolerant px (% of ink) | mupdf vs poppler tolerant px |"
    );
    println!("|---|---|---|---|---|---|---|");
    for source in sources {
        let stem = source.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let pdf_engine = Engine::new(source, None, work_dir.join(format!("{stem}-pdf")))?;
        let pdf = run_until_settled(&pdf_engine, Output::Pdf, &mut maker)?;
        let pages = match &fastex {
            Some(engine) => fastex_pages(engine, source, &mut store, &mut maker)?,
            None => {
                let dvi_engine = Engine::new(source, Some(pdf_engine.format), work_dir.join(format!("{stem}-dvi")))?;
                let dvi = run_until_settled(&dvi_engine, Output::Dvi, &mut maker)?;
                let conversion = crate::convert_file(&dvi, &mut converter, &mut store)?;
                for warning in &conversion.warnings {
                    eprintln!("{stem}: warning: {warning}");
                }
                if !conversion.stats.ignored_specials.is_empty() {
                    eprintln!("{stem}: ignored specials {:?}", conversion.stats.ignored_specials);
                }
                conversion.document.pages.into_iter().map(Arc::new).collect()
            }
        };
        for (index, page) in pages.iter().enumerate() {
            let number = index + 1;
            for what in page.not_drawn() {
                eprintln!("{stem}: page {number}: not drawn: {what}");
            }
            let base = work_dir.join(format!("{stem}-p{number}"));
            let reference = rasterise_reference(&pdf, number, dpi, &base.with_extension("ref.pgm"))?;
            let pixmap = rasterizer.render_into(page, &store, options, reference.width as u32, reference.height as u32);
            pixmap.save_png(base.with_extension("ours.png"))?;
            let ours = gray_from_pixmap(&pixmap);
            let metrics = compare(&ours, &reference, Some(&base.with_extension("diff.png")))?;
            let mupdf = rasterise_mupdf(&pdf, number, dpi, &base.with_extension("mupdf.pgm"))
                .and_then(|m| compare(&m, &reference, None).ok())
                .map_or("n/a".to_string(), |m| format!("{} ({:.2}%)", m.tolerant, percent(m.tolerant, m.ink)));
            let layout = trace_glyphs(&pdf, number).map_or("n/a".to_string(), |traced| {
                let c = check_layout(page, &store, &traced);
                format!("{}/{}, {} names, {:.4}", c.ours, c.reference, c.name_mismatches, c.max_error_bp)
            });
            println!(
                "| {stem} | {number} | {layout} | {:.3} | {} ({:.2}%) | {} ({:.2}%) | {mupdf} |",
                metrics.mean_abs,
                metrics.strict,
                percent(metrics.strict, metrics.ink),
                metrics.tolerant,
                percent(metrics.tolerant, metrics.ink),
            );
        }
    }
    Ok(())
}
