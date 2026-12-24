use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use fastex_core::provenance::{Event, MessageKind, OpenKind, ProvenanceLog, line_hash};
use fastex_core::spans::SourcePos;
use fastex_core::token::CsId;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const MAIN: &str = r"\catcode`\{=1 \catcode`\}=2 \catcode`\#=6 \catcode`\$=3 \catcode`\^=7
\def\foo#1{(#1)}
{\def\bar{inner}}
\catcode`\@=11 \def\a@b{x}
\expandafter\ifx\csname baz\endcsname\relax\fi
\input sub
\immediate\openout1=written.txt
\immediate\write1{hello}
\immediate\closeout1
\message{greeting}
\undefinedcs
\global\count9=4
\font\tenrm=cmr10 \tenrm \hsize=100pt \parindent=0pt \parfillskip=0pt plus 1fil
$\foo{x}$ and \foo{y}
\end
";

fn work_dir() -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("provenance-empty-cwd");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(main: &str, files: &[(&str, &str)]) -> (Engine, ProvenanceLog) {
    let mut fs = FileSystem::new(work_dir());
    fs.add_overlay("main.tex".to_string(), Rc::from(main.as_bytes()));
    for (name, text) in files {
        fs.add_overlay(name.to_string(), Rc::from(text.as_bytes()));
    }
    let mut e = Engine::new(fs);
    e.interaction = Interaction::Nonstop;
    e.prov.enabled = true;
    let _ = e.run("main");
    let log = e.provenance_log();
    (e, log)
}

/// A file name, line and column.
type Place = (String, u32, u32);

fn named(e: &Engine, log: &ProvenanceLog, p: SourcePos) -> Place {
    let _ = e;
    (log.file_name(p.file).unwrap_or("-").to_string(), p.line, p.column)
}

#[test]
fn the_record_says_where_meanings_catcodes_files_and_messages_came_from() {
    let (e, log) = run(MAIN, &[("sub.tex", "\\def\\fromsub{s}\n")]);
    let main = "main.tex";
    let defines: Vec<(String, Place, u16, bool)> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Define { name, site, level, implicit, .. } => {
                Some((e.cs_text(CsId(name)), named(&e, &log, site), level, implicit))
            }
            _ => None,
        })
        .collect();
    let find = |name: &str| defines.iter().find(|d| d.0 == name).unwrap_or_else(|| panic!("no assignment to \\{name}"));
    assert_eq!(find("foo").1, (main.to_string(), 2, 8), "right after the name's token");
    assert_eq!(find("bar").2, 2, "inside a group");
    assert_eq!(find("a@b").1, (main.to_string(), 4, 23), "@ is a letter after the catcode change");
    assert!(find("baz").3, "\\csname's \\relax is implicit");
    assert_eq!(find("fromsub").1.0, "sub.tex");
    assert!(
        log.record
            .entries()
            .any(|ev| matches!(ev, Event::Restore { name, retained: false } if e.cs_text(CsId(name)) == "bar"))
    );

    let catcodes: Vec<_> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Catcodes { at, table } => Some((at, e.prov.catcodes_of(table)[b'@' as usize])),
            _ => None,
        })
        .collect();
    let at = catcodes.iter().find(|(_, at)| *at == 11).expect("a table with @ as a letter").0;
    assert_eq!(named(&e, &log, at), (main.to_string(), 4, 15), "from the read position after the assignment");

    let lookup = log.record.entries().find_map(|ev| match ev {
        Event::Lookup { name, defined, .. } => Some((e.cs_text(CsId(name)), defined)),
        _ => None,
    });
    assert_eq!(lookup, Some(("baz".to_string(), false)));

    let opened = log.record.entries().find_map(|ev| match ev {
        Event::Open { path, kind: OpenKind::Input, site, .. } if e.prov.text_of(path) != "main.tex" => {
            Some((e.prov.text_of(path).to_string(), site.line))
        }
        _ => None,
    });
    assert_eq!(opened, Some(("sub.tex".to_string(), 6)));

    let write = log.record.entries().find_map(|ev| match ev {
        Event::Write { file, hash, site } => Some((e.prov.text_of(file).to_string(), hash, site.line)),
        _ => None,
    });
    assert_eq!(write, Some(("written.txt".to_string(), line_hash(b"hello"), 8)));

    let messages: Vec<(MessageKind, String, u32)> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Message { kind, text, site, .. } => Some((kind, e.prov.text_of(text).to_string(), site.line)),
            _ => None,
        })
        .collect();
    assert!(messages.contains(&(MessageKind::Terminal, "greeting".to_string(), 10)), "{messages:?}");
    let error = messages.iter().find(|m| m.0 == MessageKind::Error).expect("an error");
    assert!(error.1.starts_with("Undefined control sequence."), "{error:?}");
    assert_eq!(error.2, 11);

    assert!(log.record.entries().any(|ev| matches!(ev, Event::Count { register: 9, value: 4, .. })));
    let maths: Vec<(bool, u32)> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Math { at, entering, .. } => Some((entering, at.column)),
            _ => None,
        })
        .collect();
    assert_eq!(maths, vec![(true, 1), (false, 9)]);
    let calls: Vec<(String, bool)> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Call { name, math, site } if site.line == 14 => Some((e.cs_text(CsId(name)), math)),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec![("foo".to_string(), true), ("foo".to_string(), false)]);

    let groups: Vec<(bool, u16, u32, u32)> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Group { open, level, at, .. } if at.line == 3 => Some((open, level, at.line, at.column)),
            _ => None,
        })
        .collect();
    assert_eq!(groups, vec![(true, 2, 3, 1), (false, 2, 3, 17)], "a group read from the document");
    let steps: Vec<(u16, i32, u16)> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Count { register, value, level, .. } => Some((register, value, level)),
            _ => None,
        })
        .collect();
    assert_eq!(steps, vec![(9, 4, 1)]);

    let described = e.describe_provenance(&log);
    assert!(described.iter().any(|l| l.starts_with("define foo at main.tex:2:8 level 1 implicit false: macro 0 2:")));
}

#[test]
fn a_non_immediate_write_keeps_the_site_where_it_was_given() {
    let main = r"\catcode`\{=1 \catcode`\}=2
\font\tenrm=cmr10 \tenrm \hsize=100pt \vsize=100pt
\immediate\openout1=late.txt
Some text.
\write1{late line}
\end
";
    let (_, log) = run(main, &[]);
    let write = log.record.entries().find_map(|ev| match ev {
        Event::Write { hash, site, .. } => Some((hash, site.line)),
        _ => None,
    });
    assert_eq!(write, Some((line_hash(b"late line"), 5)), "written when \\end ships the page out");
}

/// The number of the meaning each assignment gave its control sequence, by name.
fn meanings(e: &Engine, log: &ProvenanceLog) -> Vec<(String, u32)> {
    let of = |ev| match ev {
        Event::Define { name, meaning, .. } => Some((e.cs_text(CsId(name)), meaning)),
        _ => None,
    };
    log.record.entries().filter_map(of).collect()
}

#[test]
fn meanings_are_kept_once_only_if_nothing_tells_them_apart() {
    let main = r"\catcode`\{=1 \catcode`\}=2 \catcode`\#=6 \def\first{6}\def\again{6}\let\alias\first
\long\def\long{6}\def\parameter#1{6}\def\spaced{ 6}
\edef\line{\the\inputlineno}\def\three{3}\edef\once{\the\inputlineno}
\catcode`\7=11 \def\letter{7}\catcode`\7=12 \def\digit{7}
\font\tenrm=cmr10 \font\sevenrm=cmr7 \let\body\tenrm
\end
";
    let (e, log) = run(main, &[]);
    let meanings = meanings(&e, &log);
    let of = |name: &str| meanings.iter().find(|m| m.0 == name).unwrap_or_else(|| panic!("no \\{name}")).1;
    assert_eq!(of("again"), of("first"));
    assert_eq!(of("alias"), of("first"));
    for other in ["long", "parameter", "spaced"] {
        assert_ne!(of(other), of("first"), "\\{other}");
    }
    assert_eq!(of("once"), of("line"));
    assert_ne!(of("three"), of("line"), "a body expanded from a line number");
    assert_ne!(of("letter"), of("digit"), "the same character with another catcode");
    let font = |name: &str| meanings.iter().rfind(|m| m.0 == name).unwrap().1;
    assert_ne!(font("tenrm"), font("sevenrm"));
    assert_eq!(font("body"), font("tenrm"));
}

#[test]
fn catcode_tables_and_texts_are_kept_once() {
    let main = r"\catcode`\{=1 \catcode`\}=2
\catcode`\@=11
\catcode`\@=12
\catcode`\@=11
\catcode`\@=13
\message{twice}\message{twice}\message{once}
\end
";
    let (e, log) = run(main, &[]);
    let tables: Vec<(u32, u8)> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Catcodes { table, .. } => Some((table, e.prov.catcodes_of(table)[b'@' as usize])),
            _ => None,
        })
        .collect();
    let [.., first, other, again, active] = tables[..] else { panic!("{tables:?}") };
    assert_eq!([first.1, other.1, again.1, active.1], [11, 12, 11, 13]);
    assert_eq!(first.0, again.0);
    assert!(other.0 != first.0 && active.0 != first.0 && active.0 != other.0);
    let texts: Vec<u32> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Message { kind: MessageKind::Terminal, text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 3);
    assert!(texts[0] == texts[1] && texts[1] != texts[2]);
}

const PLAIN_CATCODES: &str = r"\catcode`\{=1 \catcode`\}=2 \catcode`\#=6 \catcode`\$=3 \catcode`\&=4 ";

fn paragraphs(main: &str) -> Vec<String> {
    let (_, log) = run(&format!("{PLAIN_CATCODES}\n{main}"), &[]);
    let events = log.record.entries().filter_map(|ev| match ev {
        Event::Line { line, paragraph, .. } => Some(format!("line {line} {paragraph}")),
        Event::Paragraph { open, direct, at } => Some(format!("paragraph {open} {direct} {}:{}", at.line, at.column)),
        Event::Math { at, entering: false, display } => Some(format!("display {display} {}:{}", at.line, at.column)),
        Event::LineBreak => Some("break".to_string()),
        Event::LineEnd { value } => Some(format!("line end {value}")),
        _ => None,
    });
    events.skip_while(|e| e != "line 3 false").collect()
}

#[test]
fn lines_and_paragraphs_say_where_text_can_be_filled() {
    let main = r"\font\tenrm=cmr10 \tenrm \hsize=100pt \def\break{\penalty-10000 }\def\stop{\par}

a
$x$ b\break
c

d\stop
\setbox0=\vbox{e
f}
";
    let expected = [
        "line 3 false",
        "line 4 false",
        "paragraph true true 4:1",
        "line 5 true",
        "display false 5:3",
        "break",
        "line 6 true",
        "line 7 true",
        "paragraph false true 7:1",
        "line 8 false",
        "paragraph true true 8:1",
        "paragraph false false 8:6",
        "line 9 false",
        "paragraph true true 9:16",
        "line 10 true",
        "paragraph false true 10:2",
    ];
    assert_eq!(paragraphs(main), expected);
}

#[test]
fn the_origin_of_the_beginning_of_a_paragraph_is_noted() {
    let main = r"\catcode`\{=1 \catcode`\}=2 \catcode`\#=6 \catcode`\$=3
\font\tenrm=cmr10 \tenrm \hsize=100pt \parindent=0pt
\def\item{\setbox1\hbox{*}\everypar{\everypar{}\unhbox1 }}\def\word{word}
\item One\par
\item\word\par
Two \word\par
\word\par
\end
";
    let (_, log) = run(main, &[]);
    let made = log.record.entries().filter_map(|event| match event {
        Event::Beginning { site } => Some((site.line, site.column)),
        _ => None,
    });
    assert_eq!(made.collect::<Vec<_>>(), [(4, 5), (5, 5), (6, 1), (7, 5)]);
}

#[test]
fn an_alignment_has_no_paragraphs_and_a_line_end_character_is_recorded() {
    let main = r"
\halign{#&#\cr \vbox{\hsize=10pt \noindent
}&\cr}
{\endlinechar=-1
\global\setbox1=\hbox{}}
\end
";
    let expected =
        ["line 3 false", "line 4 false", "line 5 false", "line end -1", "line 6 false", "line end 13", "line 7 false"];
    assert_eq!(paragraphs(main), expected);
}

fn formula_entries(main: &str) -> Vec<String> {
    let (e, log) = run(&format!("{PLAIN_CATCODES}\n{main}"), &[]);
    let events = log.record.entries().filter_map(|ev| match ev {
        Event::Line { line, .. } => Some(format!("line {line}")),
        Event::Atom { name, class } => Some(format!("{} {class:?}", e.cs_text(CsId(name)))),
        Event::WideSpace { name } => Some(format!("wide space {}", e.cs_text(CsId(name)))),
        Event::MathArgument => Some("math argument".to_string()),
        Event::Span { site } => Some(format!("span {}:{}", site.line, site.column)),
        Event::Argument { at } => Some(format!("argument {}:{}", at.line, at.column)),
        Event::Row { name } => Some(format!("row {}", e.cs_text(CsId(name)))),
        Event::NoAlign { name } => Some(format!("between {}", e.cs_text(CsId(name)))),
        _ => None,
    });
    events.skip_while(|e| e != "line 3").collect()
}

const FORMULAS: &str = r"\catcode`\_=8 \def\,{\mskip3mu }\def\to{\mathrel{\mathchar`b}}\def\gets{\,\to}\def\id#1{#1}\def\type#1{\hbox{#1}}\def\both#1{\setbox0\hbox{#1}\to}\mathchardef\plus=`+ \mathcode`<=`<";

#[test]
fn macros_get_the_class_of_the_first_atom_they_make() {
    let main = format!(
        r"{FORMULAS}
$a\to b \gets c \id\to \type x$
$\id<\left<x\right.\,\mathopen{{\to}}$
$\both{{$\gets$}}\id{{\gets}}$
\end
"
    );
    let entries = formula_entries(&main);
    let atoms: Vec<&str> = entries.iter().filter(|e| !e.starts_with("line")).map(String::as_str).collect();
    assert_eq!(
        atoms,
        [
            "to Relation",
            "gets Relation",
            "to Relation",
            "type Ordinary",
            "to Relation",
            "gets Relation",
            "both Relation",
            "gets Relation"
        ]
    );
}

#[test]
fn macros_that_make_wide_spaces_in_formulas_are_noted() {
    let main = format!(
        r"{FORMULAS}\fontdimen6\font=10pt \def\quad{{\hskip1em\relax}}\let\apart\quad\def\mod{{\mskip18mu\to}}\def\near{{\hskip9pt}}
$\apart\near\,\mod$\apart
\end
"
    );
    assert_eq!(formula_entries(&main), ["line 3", "wide space apart", "wide space mod", "mod Relation", "line 4"]);
}

#[test]
fn a_formula_that_a_macro_begins_and_puts_its_argument_into_is_noted() {
    let main = format!(
        r"{FORMULAS}\def\math#1{{$\plus#1$}}\def\text#1{{#1 $a$}}
\def\rows#1{{\halign{{$##$&$##$\cr#1\crcr}}}}\def\begins{{$}}
\math{{x}}\text{{$x$}}
\begins\id{{x}}$
\rows{{x&y\cr x&y}}
\end
"
    );
    let entries = formula_entries(&main);
    let entries: Vec<&str> = entries.iter().filter(|e| !e.starts_with("row")).map(String::as_str).collect();
    assert_eq!(entries, ["line 3", "line 4", "math argument", "line 5", "line 6", "math argument", "line 7"]);
}

#[test]
fn arguments_are_noted_where_white_space_before_them_would_be_skipped() {
    let main = r"\def\two#1#2{}\def\more#1{\peeked}\def\peeked#1{}\def\peeking#1{\futurelet\next\peeked}
\two{a}{b}\two a {b}\two
{a}
  {b}\more{a}{b}\peeking{a}{b}\two{{a}}b
\end
";
    let expected = [
        "line 3",
        "argument 3:8",
        "argument 3:18",
        "line 4",
        "argument 4:1",
        "line 5",
        "argument 5:3",
        "argument 5:14",
        "line 6",
    ];
    assert_eq!(formula_entries(main), expected);
}

#[test]
fn joined_cells_name_the_macro_that_joined_them() {
    let main = r"\def\both#1{\omit\span\omit#1}
\halign{#&#&#\cr \both a&b\cr a&\both b\cr a&b&c\cr}
\end
";
    let entries = formula_entries(main);
    assert_eq!(entries, ["line 3", "span 3:22", "row cr", "span 3:37", "row cr", "row cr", "line 4"]);
}

#[test]
fn the_commands_that_end_rows_are_those_in_the_text_of_the_alignment() {
    let main = r"\def\nl{\relax\nlb}\def\nlb{\ifnum1=1 \cr\fi}\def\id#1{#1}\def\rule{\noalign{\id{}}}\def\begintable#1{\halign{\relax##&\relax##\cr#1\crcr}}
\halign{#&#\cr\rule\id a&b\nl \nl a&\id{b}\cr a&\id{\vbox{\halign{#\cr a\cr\id b\nl}}}\nl}
\begintable{a&\id b\nl a&\id b\nl\noalign{}\id a&\id b}
\end
";
    let expected = [
        "line 3",
        "between rule",
        "row nl",
        "row nl",
        "row cr",
        "row cr",
        "row nl",
        "row nl",
        "line 4",
        "row nl",
        "row nl",
        "between noalign",
    ];
    let entries = formula_entries(main).into_iter().filter(|e| !e.starts_with("argument"));
    assert_eq!(entries.collect::<Vec<_>>(), [&expected[..], &["line 5"]].concat());
}

#[test]
fn a_file_is_said_to_be_read_as_text_once_a_line_of_it_is_taken() {
    let main = r"\openin1=sub \closein1 \openin2=sub \read2 to\x \read2 to\x \end
";
    let (e, log) = run(&format!("{PLAIN_CATCODES}\n{main}"), &[("sub.tex", "a\nb\n")]);
    let opened: Vec<(OpenKind, &str, u32)> = log
        .record
        .entries()
        .filter_map(|ev| match ev {
            Event::Open { path, kind, site, .. } if site.line == 2 => Some((kind, e.prov.text_of(path), site.column)),
            _ => None,
        })
        .collect();
    let expected = [(OpenKind::Read, 13), (OpenKind::Read, 36), (OpenKind::Lines, 47)];
    assert_eq!(opened, expected.map(|(kind, column)| (kind, "sub.tex", column)));
}

#[test]
fn an_outline_entry_and_the_destination_it_leads_to_have_the_same_target() {
    let main = r"\catcode`\{=1 \catcode`\}=2 \pdfoutput=1
\pdfoutline goto name{here}{A}
\pdfoutline goto num 7{B}
\pdfoutline user{<<>>}{C}
\pdfdest num 7 fit
\pdfdest name{here} fit
\pdfdest name{7} fit
\end
";
    let (_, log) = run(main, &[]);
    let targets = |of: fn(Event) -> Option<(u32, Option<u64>)>| log.record.entries().filter_map(of).collect::<Vec<_>>();
    let entries = targets(|ev| match ev {
        Event::Outline { target, site, .. } => Some((site.line, target)),
        _ => None,
    });
    let made = targets(|ev| match ev {
        Event::Destination { target, site } => Some((site.line, Some(target))),
        _ => None,
    });
    let [(5, seven), (6, here), (7, named_seven)] = made[..] else { panic!("{made:?}") };
    assert_eq!(entries, [(2, here), (3, seven), (4, None)]);
    assert_ne!(seven, named_seven, "a number and a name with the same digits");
}

#[test]
fn material_is_what_a_vertical_list_gets() {
    let main = r"\catcode`\{=1 \catcode`\}=2 \catcode`\#=6 \catcode`\&=4
\font\tenrm=cmr10 \tenrm \hsize=100pt \vsize=100pt \output={\shipout\vbox{\box255}}
\vskip 5pt \penalty 0 \setbox1\hbox{x}
\hrule\relax
A line \hbox{and} \vrule\par
\box1
\halign{#\cr x\cr}
\leaders\hrule\vskip 5pt\relax
\setbox2\vbox{\hbox{x}}
\eject
\unvbox2
\end
";
    let (_, log) = run(main, &[]);
    let of = |ev| match ev {
        Event::Material { site } => Some(site.line),
        _ => None,
    };
    let mut lines: Vec<u32> = log.record.entries().filter_map(of).collect();
    lines.dedup();
    assert_eq!(lines, [4, 5, 6, 7, 8, 9, 11]);
}
