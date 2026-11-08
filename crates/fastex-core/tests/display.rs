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
        assert_eq!(a, b, "page {} differs between the engine and the DVI conversion", i + 1);
    }
    assert!(converted.stats.glyphs > 1000, "expected the pages to carry glyphs: {:?}", converted.stats);
    assert!(converted.stats.color_specials > 0);
    assert!(engine.display_warnings().iter().all(|w| !w.contains("could not be displayed")));
}
