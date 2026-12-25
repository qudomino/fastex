use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use fastex_display::graphics::DrawnKind;
use fastex_display::{GlyphSource, ItemKind};
use fastex_dvi::Converter;
use fastex_font::FontStore;
use std::path::Path;
use std::sync::Arc;

const DOCUMENT: &str = r"\input plain
\special{papersize=5in,7in}
\headline={\tenrm Head \topmark\hfil}
\newcount\n
\def\words{Pack my box with five dozen liquor jugs. The quick brown fox jumps
over the lazy dog. Sphinx of black quartz, judge my vow. }
\def\section{\advance\n by 1 \mark{\number\n}\noindent{\bf Section \number\n.}
\ifodd\n \special{color push rgb 1 0 0}\it\fi \words\words
\ifodd\n \special{color pop}\fi \words\footnote*{A footnote.}\par
\line{\leaders\hrule\hfil}}
\loop\section\ifnum\n<30 \repeat
\special{color push gray 0.5}
\vbox{\hrule height 2pt \hbox{\vrule width 3pt \kern 2pt grey box}}
\bye
";

#[test]
fn display_pages_from_the_engine_equal_the_conversion_of_its_dvi() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("display").join("generated");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("generated.tex"), DOCUMENT).unwrap();
    let mut engine = Engine::new(FileSystem::new(&dir));
    engine.interaction = Interaction::Nonstop;
    engine.enable_display(FontStore::new());
    let _ = engine.run("generated.tex");
    let dvi = engine.dvi_file.clone().expect("the document ships out pages");
    let converted = Converter::new().convert(&dvi, &mut FontStore::new()).expect("our DVI parses");
    let shipped = engine.shipped_pages();
    assert!(shipped.len() > 1, "the document should span several pages, got {}", shipped.len());
    assert_eq!(shipped.len(), converted.document.pages.len());
    for (i, (a, b)) in shipped.iter().zip(&converted.document.pages).enumerate() {
        let mut unspanned = (**a).clone();
        unspanned.items.iter_mut().for_each(|item| item.span = None);
        assert_eq!(&unspanned, b, "page {} differs between the engine and the DVI conversion", i + 1);
        let spanned = a.items.iter().filter(|item| item.span.is_some()).count();
        assert!(spanned * 10 >= a.items.len() * 9, "page {}: {spanned} of {} items have a span", i + 1, a.items.len());
    }
    let table = engine.span_table();
    let sources: Vec<_> = shipped.iter().flat_map(|p| &p.items).filter_map(|item| table.get(item.span?)).collect();
    assert!(
        sources.iter().all(|s| table.path(s.file).is_some_and(|f| f.ends_with("generated.tex"))),
        "everything comes from the document, not from plain.tex: {:?}",
        table.files()
    );
    assert!(sources.iter().any(|s| s.line == 11), "the loop on line 11 makes the sections");
    assert!(sources.iter().any(|s| s.line == 13), "line 13 makes the grey box");
    assert!(converted.stats.glyphs > 1000, "expected the pages to carry glyphs: {:?}", converted.stats);
    assert!(converted.stats.color_specials > 0);
    assert!(engine.display_warnings().iter().all(|w| !w.contains("could not be displayed")));
}

#[test]
fn pages_painted_in_pdf_mode_carry_the_spans_of_dvi_mode() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("display").join("pdf-spans");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("generated.tex"), DOCUMENT).unwrap();
    let spans_of = |first_line: &str| {
        let mut engine = Engine::new(FileSystem::new(&dir));
        engine.interaction = Interaction::Nonstop;
        engine.enable_display(FontStore::new());
        let _ = engine.run(first_line);
        let table = engine.span_table();
        let pages: Vec<Vec<(u32, Option<u32>)>> = engine
            .shipped_pages()
            .iter()
            .map(|p| p.items.iter().filter_map(|i| table.get(i.span?)).map(|s| (s.line, s.column)).collect())
            .collect();
        pages
    };
    let dvi = spans_of("generated.tex");
    let pdf = spans_of("\\pdfoutput=1 \\input generated");
    assert!(dvi.len() > 1 && dvi.iter().all(|p| !p.is_empty()), "every DVI page has spans");
    assert_eq!(pdf, dvi, "PDF mode gives the items it paints the spans DVI mode does");
}

#[test]
fn reversed_segments_keep_their_spans() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("display").join("texxet-spans");
    std::fs::create_dir_all(&dir).unwrap();
    let text = "\\input plain\n\\TeXXeTstate=1\nLeft to right, then \\beginR right to left\\endR.\n\\bye\n";
    std::fs::write(dir.join("rtl.tex"), text).unwrap();
    let mut engine = Engine::new(FileSystem::new(&dir));
    engine.interaction = Interaction::Nonstop;
    engine.enable_display(FontStore::new());
    let _ = engine.run("rtl.tex");
    let table = engine.span_table();
    let page = &engine.shipped_pages()[0];
    let lines: Vec<Option<u32>> =
        page.items.iter().map(|i| i.span.and_then(|s| table.get(s)).map(|s| s.line)).collect();
    assert!(lines.iter().all(Option::is_some), "every item has a span: {lines:?}");
    let on_line_3 = lines.iter().filter(|l| **l == Some(3)).count();
    assert!(on_line_3 >= 25, "the line's glyphs, reversed or not, map to line 3: {lines:?}");
}

fn with_deep_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(1 << 30).spawn(f).unwrap().join().unwrap()
}

#[test]
fn glyphs_of_fonts_expanded_by_microtype_use_their_base_face_widened() {
    with_deep_stack(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("display").join("microtype");
        std::fs::create_dir_all(&dir).unwrap();
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/latex-ams.tex");
        let text = std::fs::read_to_string(corpus).unwrap().replacen(
            "\\usepackage{amsmath,amssymb,amsthm}",
            "\\usepackage{amsmath,amssymb,amsthm}\n\\usepackage{microtype}",
            1,
        );
        std::fs::write(dir.join("microtype.tex"), text).unwrap();
        let mut maker = Engine::new(FileSystem::with_progname(&dir, "pdflatex"));
        maker.interaction = Interaction::Nonstop;
        maker.st.journaling = false;
        let format = maker.dump_format("pdflatex.ini").expect("TeX Live's pdflatex.ini builds");
        let mut engine = Engine::from_format(&format, FileSystem::with_progname(&dir, "pdflatex"));
        engine.interaction = Interaction::Nonstop;
        engine.enable_display(FontStore::new());
        let _ = engine.run("microtype.tex");
        let pages = engine.shipped_pages().to_vec();
        let mut store = std::mem::take(&mut engine.display.as_mut().unwrap().store);
        let items: Vec<_> = pages.iter().flat_map(|p| p.items.iter()).collect();
        assert!(items.len() > 500, "the page carries the document: {} items", items.len());
        let placeholders = items.iter().filter(|i| matches!(i.kind, ItemKind::Placeholder { .. })).count();
        assert_eq!(placeholders, 0, "every character is drawn with a glyph");
        let mut widened = 0;
        for item in &items {
            let ItemKind::Glyph { font, .. } = item.kind else { continue };
            let instance = store.font(font).unwrap();
            let unexpanded = store.instance(instance.face, instance.size);
            let base = store.font(unexpanded).unwrap().matrix;
            if instance.matrix == base {
                continue;
            }
            widened += 1;
            let factor = instance.matrix[0] / base[0];
            let expand = (factor - 1.0) * 1000.0;
            assert!(
                (expand - expand.round()).abs() < 1e-9 && expand.round() != 0.0 && expand.abs() <= 40.0,
                "an expanded glyph is widened by 1 + e/1000 for whole thousandths e: {factor}"
            );
            assert_eq!(instance.matrix[2], base[2] * factor, "the whole first column is scaled");
            assert_eq!([instance.matrix[1], instance.matrix[3]], [base[1], base[3]], "the vertical column is kept");
            let face = store.face_info(instance.face).unwrap();
            assert!(face.ps_name.starts_with("CM"), "expanded glyphs use Computer Modern outlines: {}", face.ps_name);
        }
        assert!(widened > 50, "microtype expands many lines: {widened} widened glyphs");
    })
}

#[test]
fn opacity_is_read_from_an_object_written_after_the_page() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("display").join("opacity");
    std::fs::create_dir_all(&dir).unwrap();
    let text = "\\input plain\n\\pdfoutput=1 \\pdfobj reserveobjnum \\count200=\\pdflastobj\n\
        \\edef\\next{\\pdfpageresources{/ExtGState \\the\\count200 \\space 0 R}}\\next\n\
        \\setbox0\\hbox{\\pdfliteral{0 0 9 9 re f /line gs 0 0 9 9 re B}}\\ht0=9bp \\wd0=9bp \n\
        \\pdfxform resources{/ExtGState <</line <</CA .75>>>>}0\n\
        \\noindent\\pdfliteral{q /half gs}\\pdfrefxform\\pdflastxform \\vrule width9bp height9bp \\pdfliteral{Q}\n\
        \\vfill\\eject \\immediate\\pdfobj useobjnum\\count200 {<</half <</ca .5>>>>}\n\\bye\n";
    std::fs::write(dir.join("opacity.tex"), text).unwrap();
    let mut engine = Engine::new(FileSystem::with_progname(&dir, "pdftex"));
    engine.interaction = Interaction::Nonstop;
    engine.enable_display(FontStore::new());
    let result = engine.run("opacity.tex");
    let out = engine.run_outputs(result.is_err());
    let opacities: Vec<_> = out.pages[0]
        .drawn()
        .iter()
        .map(|d| [d.fill_opacity, d.stroke_opacity].map(|o| (o.get() * 100.0).round()))
        .collect();
    assert_eq!(opacities[..3], [[50.0, 100.0], [50.0, 75.0], [50.0, 100.0]]);
    assert!(Arc::ptr_eq(&out.pages[0], &engine.run_outputs(false).pages[0]), "a page that has been read stays");
}

#[test]
fn forms_and_images_on_a_layer_that_is_off_are_not_drawn() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("display").join("layers");
    std::fs::create_dir_all(&dir).unwrap();
    let text = "\\input plain\n\\pdfoutput=1 \\nopagenumbers\n\
        \\immediate\\pdfobj{<</Type /OCG /Name (off)>>} \\edef\\off{/OC \\the\\pdflastobj\\space 0 R}\n\
        \\edef\\layers{\\the\\pdflastobj\\space 0 R}\n\
        \\pdfcatalog{/OCProperties <</OCGs [\\layers] /D <</OFF [\\layers]>>>>}\n\
        \\def\\form#1{\\setbox0\\hbox{\\vrule width9bp height9bp}\\pdfxform attr{#1}0 \\pdfrefxform\\pdflastxform}\n\
        \\def\\image#1{\\pdfximage width9bp attr{#1}{example-image-a.png}\\pdfrefximage\\pdflastximage}\n\
        \\noindent \\form{\\off}\\image{\\off}\\form{}\\image{}\n\\bye\n";
    std::fs::write(dir.join("layers.tex"), text).unwrap();
    let mut engine = Engine::new(FileSystem::with_progname(&dir, "pdftex"));
    engine.interaction = Interaction::Nonstop;
    engine.enable_display(FontStore::new());
    let result = engine.run("layers.tex");
    let out = engine.run_outputs(result.is_err());
    let drawn = out.pages[0].drawn();
    let kinds: Vec<_> = drawn.iter().map(|d| matches!(d.kind, DrawnKind::Image { .. })).collect();
    assert_eq!(kinds, [false, true], "the second form and the second image");
}

#[test]
fn glyphs_come_from_the_files_that_the_document_maps_its_fonts_to() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("display").join("maps");
    std::fs::create_dir_all(&dir).unwrap();
    let text = "\\input plain\n\\pdfoutput=1 \\pdfmapline{=cmr10 CMTT10 <cmtt10.pfb}\\pdfmapline{-cmti10}\n\
        \\nopagenumbers \\noindent a\\it b\n\\bye\n";
    std::fs::write(dir.join("maps.tex"), text).unwrap();
    let mut engine = Engine::new(FileSystem::with_progname(&dir, "pdftex"));
    engine.interaction = Interaction::Nonstop;
    engine.enable_display(FontStore::new());
    engine.run("maps.tex").unwrap();
    let page = engine.shipped_pages()[0].clone();
    let store = &engine.display.as_deref().unwrap().store;
    let faces: Vec<_> = page
        .drawn()
        .iter()
        .map(|drawn| match drawn.kind {
            DrawnKind::Glyph { font, .. } => store.face_info(store.font(font).unwrap().face).unwrap().ps_name.clone(),
            _ => "none".to_string(),
        })
        .collect();
    assert_eq!(faces, ["CMTT10", "none"]);
    assert_eq!(page.not_drawn().collect::<Vec<_>>(), ["the letters of the font cmti10, which has no outlines"]);
}
