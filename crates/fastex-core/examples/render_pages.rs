//! Runs a document through the engine with the display list on and writes each
//! shipped page as PNG and SVG, for comparing with pdfTeX's PDF.
//!
//! `cargo run --release -p fastex-core --example render_pages -- FILE.tex OUT_DIR [DPI]`

use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use fastex_display::SP_PER_BP;
use fastex_font::FontStore;
use fastex_render::{GlyphPlacement, RasterOptions, Rasterizer, render_svg};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(source), Some(out)) = (args.first(), args.get(1)) else {
        eprintln!("usage: render_pages FILE.tex OUT_DIR [DPI]");
        return ExitCode::from(2);
    };
    let dpi: f64 = args.get(2).and_then(|d| d.parse().ok()).unwrap_or(96.0);
    let source = PathBuf::from(source).canonicalize().expect("the source file exists");
    let out = PathBuf::from(out);
    std::fs::create_dir_all(&out).expect("the output directory can be created");
    let dir = source.parent().expect("the source has a directory").to_path_buf();
    let name = source.file_name().unwrap().to_string_lossy().into_owned();
    let mut engine = match std::env::var("FASTEX_INI").ok() {
        None => Engine::new(FileSystem::new(&dir)),
        Some(ini) => {
            let mut maker = Engine::new(FileSystem::new(std::env::temp_dir()));
            maker.interaction = Interaction::Batch;
            maker.st.journaling = false;
            let format = maker.dump_format(&ini).expect("the format source dumps");
            Engine::from_format(&format, FileSystem::new(&dir))
        }
    };
    engine.interaction = Interaction::Nonstop;
    engine.enable_display(FontStore::new());
    let started = std::time::Instant::now();
    let _ = engine.run(&name);
    eprintln!("engine: {:.0} ms, {} pages", started.elapsed().as_secs_f64() * 1000.0, engine.shipped_pages().len());
    for w in engine.display_warnings() {
        eprintln!("warning: {w}");
    }
    let mut store = FontStore::new();
    let mut rasterizer = Rasterizer::new();
    let options = RasterOptions { dpi, snap_rules: true, glyph_placement: GlyphPlacement::SplashCompatible };
    for (i, page) in engine.shipped_pages().iter().enumerate() {
        let n = i + 1;
        let glyphs = engine.display.as_deref().map(|d| &d.store).unwrap_or(&store);
        let pixmap = rasterizer.render(page, glyphs, options);
        pixmap.save_png(out.join(format!("page-{n}.png"))).expect("the PNG can be written");
        std::fs::write(out.join(format!("page-{n}.svg")), render_svg(page, glyphs)).expect("the SVG can be written");
        eprintln!(
            "page {n}: {} items, {} shapes, {} clips, {} images, {} groups",
            page.items.len(),
            page.shapes.len(),
            page.clips.len(),
            page.images.len(),
            page.groups.len()
        );
    }
    let bp = |sp: i32| sp as f64 / SP_PER_BP;
    for (i, marks) in engine.pdf_page_marks().iter().enumerate() {
        for mark in &marks.annotations {
            eprintln!(
                "page {} object {}: left {:.3} bottom {:.3} right {:.3} top {:.3} bp from the top left; {:?}",
                i + 1,
                mark.objnum,
                bp(mark.left),
                bp(mark.bottom),
                bp(mark.right),
                bp(mark.top),
                mark.kind
            );
        }
    }
    store.warnings.clear();
    std::fs::write(out.join("log.txt"), &engine.out.log).ok();
    ExitCode::SUCCESS
}
