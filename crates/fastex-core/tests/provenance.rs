use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use fastex_core::provenance::{Event, MessageKind, OpenKind, ProvenanceLog, line_hash};
use fastex_core::spans::SourcePos;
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
    let (mut e, log) = run(MAIN, &[("sub.tex", "\\def\\fromsub{s}\n")]);
    let main = "main.tex";
    let defines: Vec<(String, Place, u16, bool)> = log
        .events
        .iter()
        .filter_map(|ev| match *ev {
            Event::Define { cs, site, level, implicit, .. } => {
                Some((e.cs_text(cs), named(&e, &log, site), level, implicit))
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
        log.events.iter().any(|ev| matches!(ev, Event::Restore { cs, retained: false } if e.cs_text(*cs) == "bar"))
    );

    let catcodes: Vec<_> = log
        .events
        .iter()
        .filter_map(|ev| match *ev {
            Event::Catcodes { at, table } => Some((at, log.catcodes[table as usize][b'@' as usize])),
            _ => None,
        })
        .collect();
    let at = catcodes.iter().find(|(_, at)| *at == 11).expect("a table with @ as a letter").0;
    assert_eq!(named(&e, &log, at), (main.to_string(), 4, 15), "from the read position after the assignment");

    let lookup = log.events.iter().find_map(|ev| match *ev {
        Event::Lookup { cs, defined, .. } => Some((e.cs_text(cs), defined)),
        _ => None,
    });
    assert_eq!(lookup, Some(("baz".to_string(), false)));

    let opened = log.events.iter().find_map(|ev| match *ev {
        Event::Open { name, kind: OpenKind::Input, site, .. } if log.text(name) != "main.tex" => {
            Some((log.text(name).to_string(), site.line))
        }
        _ => None,
    });
    assert_eq!(opened, Some(("sub.tex".to_string(), 6)));

    let write = log.events.iter().find_map(|ev| match *ev {
        Event::Write { file, hash, site } => Some((log.text(file).to_string(), hash, site.line)),
        _ => None,
    });
    assert_eq!(write, Some(("written.txt".to_string(), line_hash(b"hello"), 8)));

    let messages: Vec<(MessageKind, String, u32)> = log
        .events
        .iter()
        .filter_map(|ev| match *ev {
            Event::Message { kind, text, site, .. } => Some((kind, log.text(text).to_string(), site.line)),
            _ => None,
        })
        .collect();
    assert!(messages.contains(&(MessageKind::Terminal, "greeting".to_string(), 10)), "{messages:?}");
    let error = messages.iter().find(|m| m.0 == MessageKind::Error).expect("an error");
    assert!(error.1.starts_with("Undefined control sequence."), "{error:?}");
    assert_eq!(error.2, 11);

    assert!(log.events.iter().any(|ev| matches!(ev, Event::Count { register: 9, value: 4, .. })));
    let maths: Vec<(bool, u32)> = log
        .events
        .iter()
        .filter_map(|ev| match *ev {
            Event::Math { at, entering } => Some((entering, at.column)),
            _ => None,
        })
        .collect();
    assert_eq!(maths, vec![(true, 1), (false, 9)]);
    let calls: Vec<(String, bool)> = log
        .events
        .iter()
        .filter_map(|ev| match *ev {
            Event::Call { cs, math, site } if site.line == 14 => Some((e.cs_text(cs), math)),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec![("foo".to_string(), true), ("foo".to_string(), false)]);

    let groups: Vec<(bool, u16, u32, u32)> = log
        .events
        .iter()
        .filter_map(|ev| match *ev {
            Event::Group { open, level, at, .. } if at.line == 3 => Some((open, level, at.line, at.column)),
            _ => None,
        })
        .collect();
    assert_eq!(groups, vec![(true, 2, 3, 1), (false, 2, 3, 17)], "a group read from the document");
    let steps: Vec<(u16, i32, u16)> = log
        .events
        .iter()
        .filter_map(|ev| match *ev {
            Event::Count { register, value, level, .. } => Some((register, value, level)),
            _ => None,
        })
        .collect();
    assert_eq!(steps, vec![(9, 4, 1)]);

    let described = e.describe_provenance(&log);
    assert!(
        described.iter().any(|l| l.starts_with("define foo at main.tex:2:8 level 1 implicit false: macro:#1->(#1)"))
    );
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
    let write = log.events.iter().find_map(|ev| match *ev {
        Event::Write { hash, site, .. } => Some((hash, site.line)),
        _ => None,
    });
    assert_eq!(write, Some((line_hash(b"late line"), 5)), "written when \\end ships the page out");
}
