#![cfg(not(feature = "no-journal"))]

use fastex_core::codes;
use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use fastex_core::segments::{Segment, Uses};
use fastex_core::state::{FontCharCodeKind, FontExpansionField, Loc};
use std::rc::Rc;

const FIRST_PARAGRAPH: &str = "The first paragraph.\\count201=1 \\par\n";

/// Runs `setup`, a paragraph, then `body` in plain TeX, and returns the engine with the
/// segments that followed the first paragraph.
fn run(setup: &str, body: &str) -> (Engine, Vec<Segment>) {
    let text = format!("\\input plain\n{setup}\n{FIRST_PARAGRAPH}{body}\nThe last paragraph.\\par\n\\bye\n");
    let mut fs = FileSystem::new(std::env::temp_dir());
    fs.add_overlay("record.tex".into(), Rc::from(text.as_bytes()));
    fs.add_overlay("read-by-a-segment.tex".into(), Rc::from(&b"text"[..]));
    let mut e = Engine::new(fs);
    e.interaction = Interaction::Batch;
    let mut rec = e.run_recorded("record").expect("not interrupted");
    let sets_count = |s: &Segment| s.effect.writes.iter().any(|w| w.loc == Loc::Count(201));
    let first = rec.segments.iter().position(sets_count).expect("the first paragraph sets it");
    let later = rec.segments.split_off(first + 1);
    (e, later)
}

fn on_a_deep_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(1 << 28).spawn(f).unwrap().join().unwrap();
}

fn reads(segments: &[Segment], loc: Loc) -> bool {
    segments.iter().any(|s| !s.effect.output && s.effect.reads.reads(loc))
}

type Locate = fn(&mut Engine) -> Loc;

fn unused_font(e: &mut Engine) -> u16 {
    let cs = e.cs.multi("unused");
    e.meaning(cs).chr() as u16
}

/// Each kind of location, with plain TeX that reads one which nothing else in the document
/// does.
const KINDS: &[(&str, &str, Locate)] = &[
    ("meaning", "\\setbox0\\hbox{\\probe}", |e| Loc::Meaning(e.cs.multi("probe"))),
    ("undefined meaning", "\\ifx\\neverdefined\\relax\\fi", |e| Loc::Meaning(e.cs.multi("neverdefined"))),
    ("meaning by \\csname", "\\ifcsname probe\\endcsname\\fi", |e| Loc::Meaning(e.cs.multi("probe"))),
    ("integer parameter", "\\count255=\\showboxdepth", |_| Loc::IntPar(codes::SHOW_BOX_DEPTH_CODE as u16)),
    ("dimension parameter", "\\dimen255=\\hoffset", |_| Loc::DimenPar(codes::H_OFFSET_CODE as u16)),
    ("glue parameter", "\\skip255=\\tabskip", |_| Loc::GluePar(codes::TAB_SKIP_CODE as u16)),
    ("token parameter", "\\toks0=\\everydisplay", |_| Loc::ToksPar(codes::EVERY_DISPLAY_LOC as u16)),
    ("\\count", "\\dimen255=\\count200sp", |_| Loc::Count(200)),
    ("\\count by \\advance", "\\advance\\count200 by 1", |_| Loc::Count(200)),
    ("\\dimen", "\\dimen255=\\dimen200", |_| Loc::Dimen(200)),
    ("\\skip", "\\skip255=\\skip200", |_| Loc::Skip(200)),
    ("\\muskip", "\\muskip255=\\muskip200", |_| Loc::MuSkip(200)),
    ("\\toks", "\\toks0=\\toks200", |_| Loc::Toks(200)),
    ("\\box", "\\setbox0=\\copy200", |_| Loc::Box(200)),
    ("box dimension", "\\dimen255=\\wd200", |_| Loc::Box(200)),
    ("void box", "\\ifvoid200\\fi", |_| Loc::Box(200)),
    ("\\catcode", "\\count255=\\catcode200", |_| Loc::Cat(200)),
    ("\\catcode of a character read", "\\setbox0\\hbox{?}", |_| Loc::Cat(b'?' as u32)),
    ("\\lccode", "\\count255=\\lccode200", |_| Loc::Lc(200)),
    ("\\uccode", "\\uppercase{?}", |_| Loc::Uc(b'?' as u32)),
    ("\\sfcode", "\\setbox0\\hbox{\\char63}", |_| Loc::Sf(63)),
    ("\\mathcode", "$?$", |_| Loc::Math(b'?' as u32)),
    ("\\delcode", "$\\left/x\\right.$", |_| Loc::Del(b'/' as u32)),
    ("math font", "\\count255=\\fam$\\fam5 x$", |_| Loc::MathFont(5)),
    ("font dimension", "\\dimen255=\\fontdimen2\\unused", |e| Loc::FontDimen(unused_font(e), 2)),
    ("\\hyphenchar", "\\count255=\\hyphenchar\\unused", |e| Loc::HyphenChar(unused_font(e))),
    ("\\skewchar", "\\count255=\\skewchar\\unused", |e| Loc::SkewChar(unused_font(e))),
    ("font identifier", "\\setbox0\\hbox{\\unused x}\\message{\\the\\unused}", |e| Loc::FontIdText(unused_font(e))),
    ("font character code", "\\count255=\\lpcode\\unused`x", |e| {
        Loc::FontCharCode(unused_font(e), FontCharCodeKind::Lp, b'x')
    }),
    ("font expansion", "\\setbox0\\hbox{\\unused x}", |e| Loc::FontExpansion(unused_font(e), FontExpansionField::Step)),
];

const SETUP: &str =
    "\\def\\probe{x}\\font\\unused=cmr7 scaled 1234 \\setbox200\\hbox{x}\\count200=3 \\textfont5=\\tenrm";

#[test]
fn a_segment_records_its_reads_of_every_kind_of_location() {
    on_a_deep_stack(|| {
        let (mut without, baseline) = run(SETUP, "A paragraph.\\par");
        for (kind, reader, locate) in KINDS {
            let loc = locate(&mut without);
            assert!(!reads(&baseline, loc), "{kind}: a document that does not read {loc:?} records a read of it");
            let (mut e, segments) = run(SETUP, &format!("A {reader} paragraph.\\par"));
            let loc = locate(&mut e);
            assert!(reads(&segments, loc), "{kind}: the read of {loc:?} by {reader} is not recorded");
        }
    });
}

#[test]
fn a_segment_records_what_the_engine_itself_reads_to_set_a_paragraph() {
    on_a_deep_stack(|| {
        let words = "hyphenation ".repeat(60);
        let (_, segments) = run("", &format!("{words}\\par"));
        let int = [
            codes::TOLERANCE_CODE,
            codes::PRETOLERANCE_CODE,
            codes::LINE_PENALTY_CODE,
            codes::LANGUAGE_CODE,
            codes::HBADNESS_CODE,
            codes::TRACING_PARAGRAPHS_CODE,
            codes::GLOBAL_DEFS_CODE,
            codes::END_LINE_CHAR_CODE,
        ];
        let dimen = [codes::HSIZE_CODE, codes::PAR_INDENT_CODE, codes::HANG_INDENT_CODE, codes::LINE_SKIP_LIMIT_CODE];
        let glue = [codes::PAR_SKIP_CODE, codes::BASELINE_SKIP_CODE, codes::PAR_FILL_SKIP_CODE, codes::RIGHT_SKIP_CODE];
        let read = int
            .iter()
            .map(|&c| Loc::IntPar(c as u16))
            .chain(dimen.iter().map(|&c| Loc::DimenPar(c as u16)))
            .chain(glue.iter().map(|&c| Loc::GluePar(c as u16)))
            .chain([Loc::ToksPar(codes::EVERY_PAR_LOC as u16), Loc::CurFont, Loc::ParShape, Loc::EtexPen(0)])
            .chain([Loc::Lc(b'h' as u32), Loc::Sf(b'h' as u32), Loc::Cat(b'h' as u32)]);
        for loc in read {
            assert!(reads(&segments, loc), "the engine's read of {loc:?} is not recorded");
        }
    });
}

#[test]
fn what_a_segment_wrote_itself_or_a_group_put_back_is_no_read() {
    on_a_deep_stack(|| {
        for (body, read) in [
            ("\\count200=1 \\dimen255=\\count200sp", false),
            ("\\dimen255=\\count200sp \\count200=1 ", true),
            ("{\\count200=1 \\dimen255=\\count200sp}", false),
            ("{\\count200=1 }\\dimen255=\\count200sp", true),
            ("{\\count200=1 {\\count200=2 }\\dimen255=\\count200sp}", false),
            ("{\\global\\count200=1 }\\dimen255=\\count200sp", false),
            ("\\count200=0 ", true),
            ("\\count200=1 \\count200=1 ", false),
        ] {
            let (_, segments) = run("", &format!("A {body} paragraph.\\par"));
            assert_eq!(reads(&segments, Loc::Count(200)), read, "{body}");
        }
    });
}

#[test]
fn a_group_that_puts_a_value_back_leaves_no_write() {
    on_a_deep_stack(|| {
        for (body, value) in [
            ("{\\count200=1 }", None),
            ("{{\\count200=1 }\\count200=2 }", None),
            ("{\\count200=1 }\\count200=2 ", Some(2)),
            ("{\\count200=1 \\global\\count200=4 }", Some(4)),
            ("\\count200=5 {\\count200=6 }", Some(5)),
        ] {
            let (_, segments) = run("", &format!("A {body} paragraph.\\par"));
            let written = segments.iter().flat_map(|s| s.effect.writes.iter()).find(|w| w.loc == Loc::Count(200));
            let left = written.map(|w| match w.value {
                fastex_core::state::Value::Int(v) => v,
                _ => panic!("a \\count holds an integer"),
            });
            assert_eq!(left, value, "{body}");
        }
    });
}

#[test]
fn an_assignment_in_a_group_open_since_before_the_segment_counts_as_a_read() {
    on_a_deep_stack(|| {
        let (_, segments) = run("", "\\begingroup A paragraph.\\par\nA \\count200=1 paragraph.\\par\\endgroup");
        assert!(reads(&segments, Loc::Count(200)), "whether the group saves the value depends on the level before");
    });
}

#[test]
fn a_segment_that_depends_on_state_outside_the_locations_is_marked() {
    on_a_deep_stack(|| {
        let always_run = [
            "\\dimen255=\\pagetotal",
            "\\count255=\\insertpenalties",
            "\\deadcycles=0 ",
            "\\setbox0\\hbox{\\botmark}",
            "\\setbox0\\hbox{\\splitbotmark}",
            "\\setbox0\\vbox{\\mark{x}\\hbox{y}}\\setbox1\\vsplit0 to 9pt ",
            "\\savingvdiscards1 \\setbox0\\vbox{\\hbox{x}\\vskip3pt\\hbox{y}}\\setbox1\\vsplit0 to 9pt ",
            "\\immediate\\openout3=x \\immediate\\closeout3 \\input x ",
            "\\message{\\pdffilemoddate{read-by-a-segment.tex}}",
            "\\hyphenation{ab-cd}",
            "\\count255=\\pdfuniformdeviate 5 ",
            "\\count255=\\pdfelapsedtime",
            "\\batchmode ",
            "\\undefinedcommand",
            "\\showthe\\count1 ",
        ];
        let on_record = [
            "\\font\\another=cmr5 ",
            "\\immediate\\openout3=x.tmp \\immediate\\write3{x}\\immediate\\closeout3 ",
            "\\openin3=x.tmp \\closein3 ",
            "\\openin3=read-by-a-segment \\read3 to\\line \\ifeof3 \\fi",
            "\\setbox0\\hbox{\\pdffilesize{read-by-a-segment.tex}\\pdfmdfivesum file{read-by-a-segment.tex}}",
            "\\input read-by-a-segment ",
        ];
        let (_, plain) = run("", "A paragraph.\\par");
        let count = |segments: &[Segment], u: Uses| {
            segments.iter().filter(|s| !s.effect.output && s.effect.uses.has(u)).count()
        };
        let baseline = count(&plain, Uses::OUTSIDE);
        for body in always_run {
            let (_, segments) = run("", &format!("A {body} paragraph.\\par"));
            assert!(count(&segments, Uses::OUTSIDE) > baseline, "{body}");
        }
        for body in on_record {
            let (_, segments) = run("", &format!("A {body} paragraph.\\par"));
            assert_eq!(count(&segments, Uses::OUTSIDE), baseline, "{body}");
        }
        for (body, uses) in [
            ("\\message{x}", Uses::PRINTER),
            ("\\immediate\\write-1{x}", Uses::PRINTER),
            ("\\count255=\\badness", Uses::BADNESS),
            ("\\par\\skip255=\\lastskip", Uses::LAST_ITEM),
            ("\\begingroup", Uses::LEAVES_OPEN),
        ] {
            let (_, segments) = run("", &format!("A {body} paragraph.\\par"));
            assert!(count(&segments, uses) > count(&plain, uses), "{body}");
        }
        let write_when = |setup: &str| run(setup, "A \\immediate\\write3{x} paragraph.\\par").1;
        assert_eq!(count(&write_when(""), Uses::OUTSIDE), baseline, "a \\write to a stream not open only prints");
        let to_a_file = write_when("\\immediate\\openout3=x.tmp ");
        assert_eq!(count(&to_a_file, Uses::OUTSIDE), baseline, "what a \\write adds to an open file is on record");
        assert_eq!(count(&to_a_file, Uses::PRINTER), count(&plain, Uses::PRINTER), "it prints nothing");
    });
}
