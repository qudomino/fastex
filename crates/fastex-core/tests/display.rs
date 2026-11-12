use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use fastex_dvi::Converter;
use fastex_font::FontStore;
use std::path::Path;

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
