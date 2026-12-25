#![cfg(not(feature = "no-journal"))]

#[path = "../benches/common/mod.rs"]
mod common;

use common::SplitMix;
use common::docs::{self, EDIT_KINDS, EditKind, Generated};
use fastex_core::checkpoint::EngineCheckpoint;
use fastex_core::cmd::Cmd;
use fastex_core::engine::{Engine, Interaction, Stop};
use fastex_core::files::DateTime;
use fastex_core::format::Format;
use fastex_core::incremental::{CatchUp, Recorded, Recording, RerunReport, RunOutputs, first_differing_page};
use fastex_core::input::{FileRead, FileSystem};
use fastex_core::interrupt::StopRequest;
use fastex_core::maincontrol::RunState;
use fastex_core::node::{BoxKind, BoxNode};
use fastex_core::provenance::Event;
use fastex_core::reads;
use fastex_core::segments::Segment;
use fastex_core::state::{Glue, Loc, Meaning, ParShape, Value};
use fastex_core::token::{CsId, TokList, Token};
use fastex_core::trial::TrialLimits;
use fastex_display::spans::SpanTable;
use fastex_font::FontStore;
use fastex_kpse::Kpse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn work_dir() -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("incremental-empty-cwd");
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[derive(Clone)]
struct Case {
    name: &'static str,
    files: BTreeMap<String, String>,
    edited: String,
    paragraphs: Vec<usize>,
    section: &'static str,
    format: Option<Rc<Format>>,
    records_provenance: bool,
    /// Another file, which is made, changed and removed between edits.
    comes_and_goes: Option<String>,
    output_directory: &'static str,
}

impl Case {
    fn file_system(&self) -> FileSystem {
        let mut fs = FileSystem::new(work_dir());
        fs.set_output_directory(self.output_directory);
        for (name, text) in &self.files {
            fs.add_overlay(name.clone(), Rc::from(text.as_bytes()));
        }
        fs
    }

    fn engine(&self) -> Engine {
        let fs = self.file_system();
        let mut e = match &self.format {
            Some(format) => Engine::from_format(format, fs),
            None => Engine::new(fs),
        };
        e.interaction = Interaction::Nonstop;
        e.prov.enabled = self.records_provenance;
        e.date = DateTime::from_unix(1_700_000_000);
        e.start_date = e.date;
        e.fix_date_and_time();
        e.set_random_seed(4_242);
        e.checks_differences = true;
        e
    }

    fn first_line(&self) -> String {
        self.name.to_string()
    }
}

fn paragraph_starts_after(text: &str, body: usize) -> Vec<usize> {
    (body..text.len()).filter(|&i| text[..i].ends_with("\n\n") && !text[i..].starts_with('\\')).collect()
}

fn generated(name: &'static str, g: Generated, section: &'static str, format: Option<Rc<Format>>) -> Case {
    let main = format!("{name}.tex");
    Case {
        name,
        files: BTreeMap::from([(main.clone(), g.text)]),
        edited: main,
        paragraphs: g.paragraph_starts,
        section,
        format,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

fn story() -> Case {
    let path = Kpse::new("pdftex").find("story.tex", fastex_kpse::Format::Tex).expect("TeX Live has story.tex");
    let story = std::fs::read_to_string(path).unwrap();
    let mut text = String::from("\\input plain\n");
    let body = text.len();
    for k in 0..8 {
        text.push_str(&story.replace("A SHORT STORY", &format!("A SHORT STORY, PART {}", k + 1)));
        text.push('\n');
    }
    text.push_str("\\bye\n");
    let paragraphs = paragraph_starts_after(&text, body);
    Case {
        name: "story-doc",
        files: BTreeMap::from([("story-doc.tex".into(), text)]),
        edited: "story-doc.tex".into(),
        paragraphs,
        section: "\\centerline{\\bf TITLE}\n\n",
        format: None,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

const PLAIN_SECTION: &str = "\\section{TITLE}\n\n";
const LATEX_SECTION: &str = "\\section{TITLE}\n\n";

fn observing_line_numbers() -> Case {
    let g = docs::plain_document(60, 31);
    let at = g.paragraph_starts[45];
    let mut text = g.text.clone();
    text.insert_str(
        at,
        "\\immediate\\openout3=lines.out \\immediate\\write3{\\the\\inputlineno}\\immediate\\closeout3\n\
         \\message{[line \\the\\inputlineno]}\\setbox0=\\hbox to 1pt{an overfull box}\n\n",
    );
    let end = text.rfind("\\bye").unwrap();
    text.insert_str(end, "\\input lines.out\n\\message{[\\the\\inputlineno]}\n");
    let body = text.find("\\headline").unwrap();
    let paragraphs = paragraph_starts_after(&text, body);
    Case {
        name: "observing",
        files: BTreeMap::from([("observing.tex".into(), text)]),
        edited: "observing.tex".into(),
        paragraphs,
        section: PLAIN_SECTION,
        format: None,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

/// Material that is reported with the line, or the two lines, where TeX found it.
const REPORTED: [&str; 4] = [
    "\\setbox1\\hbox to 1pt{wide}\n",
    "\\setbox1\\vbox to 1pt{\\vskip 1in}\n",
    "{\\hsize=30pt A paragraph\nwith narrow lines.\\par}\n\n",
    "\\halign to 1pt{#\\cr\nwide\\cr}\n\n",
];

/// Two chapters and a last part in the main file, all with box warnings.
fn reported_chapters(edited: &str) -> Case {
    let mut case = chapters(1);
    let last = docs::plain_document(20, 43);
    let last = &last.text[last.paragraph_starts[0]..last.text.rfind("\\bye").unwrap()];
    let main = case.files["chapters.tex"].replace("\\bye\n", &format!("{last}\\bye\n"));
    case.files.insert("chapters.tex".into(), main);
    for text in case.files.values_mut() {
        let paragraphs = paragraph_starts_after(text, text.find("\\input chap2").unwrap_or(0));
        for (i, &at) in paragraphs.iter().enumerate().rev().filter(|(i, _)| i % 4 == 3) {
            text.insert_str(at, REPORTED[i / 4 % REPORTED.len()]);
        }
    }
    let text = &case.files[edited];
    let paragraphs = paragraph_starts_after(text, text.find("\\input chap2").unwrap_or(0));
    Case { edited: edited.into(), paragraphs, ..case }
}

/// A plain TeX document whose paragraphs begin with `commands` in turn, as often as all of
/// them fit in.
fn with_commands_in_paragraphs(name: &'static str, seed: u64, commands: &[&str]) -> Case {
    const PARAGRAPHS: usize = 60;
    let g = docs::plain_document(PARAGRAPHS, seed);
    let mut text = g.text.clone();
    let whole_rounds = PARAGRAPHS - PARAGRAPHS % commands.len();
    for (i, &at) in g.paragraph_starts[..whole_rounds].iter().enumerate().rev() {
        text.insert_str(at, commands[i % commands.len()]);
    }
    let body = text.find("\\headline").unwrap();
    let paragraphs = paragraph_starts_after(&text, body);
    let main = format!("{name}.tex");
    Case {
        name,
        files: BTreeMap::from([(main.clone(), text)]),
        edited: main,
        paragraphs,
        section: PLAIN_SECTION,
        format: None,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

/// A document whose names often have the very same macro, not just equal ones, so that
/// assigning one to another changes nothing. The provenance record tells the two apart.
fn sharing_macros() -> Case {
    let commands = [
        "\\def\\normal{the size}",
        "\\let\\current\\normal ",
        "{\\let\\current\\normal \\def\\normal{the size}\\let\\current\\normal}",
        "\\global\\let\\kept\\current ",
        "\\let\\current\\kept \\let\\normal\\current ",
        "\\begingroup\\let\\current\\normal ",
        "\\let\\normal\\current \\endgroup ",
    ];
    with_commands_in_paragraphs("sharing", 33, &commands)
}

/// A document that assigns values which its locations hold already in some of its sections,
/// and asks for names that not all of them have made.
fn repeating_assignments() -> Case {
    let commands = [
        "\\count200=\\secno \\skip201=3pt \\skip200=\\skip201 \\csname seen\\the\\secno\\endcsname ",
        "\\count200=3 \\skip200=\\skip201 \\catcode`\\|=12 \\toks200={}",
        "\\message{\\the\\count200, \\the\\skip200, \\the\\catcode`\\|, \\the\\toks200}",
        "\\ifodd\\secno \\skip200=1pt \\catcode`\\|=13 \\toks200={odd}\\fi ",
        "\\begingroup\\count200=3 \\skip200=\\skip201 ",
        "\\ifcsname seen3\\endcsname\\message{seen}\\fi\\endgroup ",
    ];
    with_commands_in_paragraphs("repeating", 34, &commands)
}

/// Plain TeX's text font with its lines stretched by many amounts. Some paragraphs show how
/// many fonts there are or change what a stretched font copies.
fn stretching_lines(name: &'static str, output: &str, format: Option<Rc<Format>>) -> Case {
    let commands = [
        "\\message{[\\pdffontname\\tenbf]}",
        "{\\font\\sized=cmr9 scaled \\number\\numexpr1000+\\count200\\relax \\sized A font. }",
        "\\global\\advance\\count200 by 1 ",
        "{\\font\\again=cmr10 \\ifnum\\count200=4 \\pdffontexpand\\again 30 30 1 autoexpand\\fi\\again Again. }",
        "\\setbox200=\\hbox{\\unhcopy200 Held.}",
        "\\ifnum\\count200=7 \\hyphenchar\\tenrm=`= \\fi ",
        "\\ifodd\\count200 \\unhbox200 \\else \\unhcopy200 \\fi ",
        "\\message{[\\the\\hyphenchar\\tenrm]}",
    ];
    let mut case = with_commands_in_paragraphs(name, 35, &commands);
    let text = case.files.get_mut(&case.edited).unwrap();
    let setup = format!(
        "{output}\\hsize=300pt \\pdfadjustspacing=2 \\pdfprotrudechars=2 \\rpcode\\tenrm`.=500 \\tolerance=2000 \
         \\pdffontexpand\\tenrm 30 30 1 autoexpand \\pdffontexpand\\tenit 30 30 1 autoexpand\n"
    );
    let start = if format.is_some() { "\\input plain\n" } else { "" };
    let before = text.len();
    *text = text.replacen(start, "", 1);
    let at = text.find("\n\n").unwrap() + 1;
    text.insert_str(at, &setup);
    let added = text.len() as isize - before as isize;
    case.paragraphs.iter_mut().for_each(|p| *p = p.strict_add_signed(added));
    Case { format, ..case }
}

/// Paragraphs that ask about files, one of which others write. Another comes and goes.
fn asking_about_files(name: &'static str, output_directory: &'static str) -> Case {
    let commands = [
        "\\input lines ",
        "\\openin5=lines ",
        "\\openin6=lines \\read6 to\\line \\input lines \\input lines ",
        "\\message{[\\pdffilesize{lines.tex}\\pdfmdfivesum file{lines.tex}\\pdffilesize{lines.tex}]}\\input lines ",
        "\\read5 to\\line \\line ",
        "\\ifeof5 \\message{closed}\\else \\message{open}\\fi",
        "\\openin6=fragment.tex \\ifeof6 None. \\else \\read6 to\\line \\line\\fi ",
        "\\setbox0\\hbox{\\global\\advance\\count200 by 0\\pdffilesize{lines.tex} }",
        "\\ifodd\\count200 \\closein5 \\else \\global\\advance\\count200 by 1 \\fi ",
        "\\message{[\\pdfmdfivesum file{made.tmp}\\pdffiledump length 4 {fragment.tex}]}",
        "\\openin6=made.tmp \\ifeof6 \\message{absent}\\else \\message{there}\\fi \\closein6 ",
        "\\immediate\\openout3=made.tmp \\immediate\\write3{Made \\the\\count200.}",
        "\\immediate\\closeout3 ",
        "\\message{[\\pdffilesize{made.tmp}]}\\openin6=made.tmp \\ifeof6 \\else \\input made.tmp \\fi ",
    ];
    let mut case = with_commands_in_paragraphs(name, 36, &commands);
    let inside =
        |file: &str| if output_directory.is_empty() { file.into() } else { format!("{output_directory}/{file}") };
    case.files.insert("lines.tex".into(), (0..40).map(|i| format!("Line {i}\n")).collect());
    Case { comes_and_goes: Some(inside("fragment.tex")), output_directory, ..case }
}

fn chapters(edited: usize) -> Case {
    let g1 = docs::plain_document(40, 41);
    let g2 = docs::plain_document(40, 42);
    let strip = |t: &str| {
        let body = t.find("\n\n").unwrap() + 2;
        t[body..t.rfind("\\bye").unwrap()].to_string()
    };
    let preamble = &g1.text[..g1.text.find("\n\n").unwrap() + 2];
    let main = format!("{preamble}\\input chap1\n\\input chap2\nThe end.\n\n\\bye\n");
    let (c1, c2) = (strip(&g1.text), strip(&g2.text));
    let chapter = if edited == 1 { &c1 } else { &c2 };
    let paragraphs = paragraph_starts_after(chapter, 0);
    let edited = format!("chap{edited}.tex");
    Case {
        name: "chapters",
        files: BTreeMap::from([("chapters.tex".into(), main), ("chap1.tex".into(), c1), ("chap2.tex".into(), c2)]),
        edited,
        paragraphs,
        section: PLAIN_SECTION,
        format: None,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

/// Paragraphs that split boxes, of which some have marks or leave discarded items, and that
/// show what the last split has left.
fn splitting_boxes() -> Case {
    let commands = [
        "\\setbox200\\vbox{\\hbox{a}\\vskip3pt\\hbox{b}}\\setbox201\\vsplit200 to 5pt \\copy201 ",
        "\\setbox200\\vbox{\\mark{one}\\hbox{a}\\mark{two}\\marks4{three}\\vskip3pt\\hbox{b}}\\setbox201\\vsplit200 to 9pt ",
        "[\\splitfirstmark,\\splitbotmark,\\splitbotmarks4,\\botmark] ",
        "\\setbox201\\vsplit202 to 5pt ",
        "{\\savingvdiscards=1 \\setbox200\\vbox{\\hbox{a}\\vskip7pt\\penalty9\\hbox{b}}\\global\\setbox201\\vsplit200 to 9pt}",
        "\\setbox201\\vbox{\\splitdiscards\\hbox{c}}\\message{\\the\\ht201}",
        "\\mark{mark \\the\\ht201}\\marks4{a mark of the page}",
    ];
    with_commands_in_paragraphs("splitting", 37, &commands)
}

/// Paragraphs that typeset others when they have read the first word of a line, before
/// they read on in it.
fn looking_ahead() -> Case {
    let commands = [
        "\\def\\following{One.\\par Two.\\par Three.\\par}\\futurelet\\next\\following ",
        "\\def\\following{One.\\par Two \\the\\inputlineno.\\par\\ifx\\next T\\else Three.\\fi\\par}\\futurelet\\next\\following ",
        "\\def\\following#1#2 {#1.\\par #2.\\par Three.\\par}\\following ",
        "\\def\\following{One.\\par\\input part Three.\\par}\\futurelet\\next\\following ",
    ];
    let mut case = with_commands_in_paragraphs("looking", 41, &commands);
    case.files.insert("part.tex".into(), "Two.\n\nMore of two.\n\n".into());
    case
}

/// Paragraphs before which files begin and end, some of which begin others, leave groups and
/// conditionals open or end those of others.
fn beginning_files() -> Case {
    let commands = [
        "\\input part ",
        "\\input parts \\message{\\the\\inputlineno}",
        "\\input opens \\message{\\lineofgroup}",
        "\\input closes ",
        "\\begingroup\\input ends ",
        "\\input asks \\advance\\count205 by 1 \\fi ",
        "\\def\\following{\\input part \\input part }\\futurelet\\next\\following ",
        "\\everypar{\\message{\\lineofpart}}\\input part \\everypar{}",
    ];
    let mut case = with_commands_in_paragraphs("nesting", 43, &commands);
    let files = [
        ("part", "\\global\\advance\\count204 by 1 \n\\edef\\lineofpart{\\the\\inputlineno}%\n"),
        ("parts", "\\input part\n\\def\\between{\\number\\count204}\n\\input part \\message{\\between}\n"),
        ("opens", "%\n\\begingroup\n\\edef\\lineofgroup{\\the\\inputlineno}\n"),
        ("closes", "\\input part\n\\endgroup \\setbox1\\hbox to 1pt{wide}\n"),
        ("ends", "\\def\\between{}\n\\endgroup\\endinput never\nread\n"),
        ("asks", "\\input part\n\\ifodd\\count204 \n"),
    ];
    case.files.extend(files.map(|(name, text)| (format!("{name}.tex"), text.to_string())));
    case
}

/// Paragraphs that open and close files to write to, some of which they read or look for.
fn opening_streams() -> Case {
    let commands = [
        "\\advance\\count205 by 1 \\immediate\\openout4=own \\immediate\\write4{Note \\the\\count205.}",
        "\\immediate\\write4{Another note.}\\immediate\\closeout4 ",
        "\\immediate\\openout4=own \\immediate\\write4{New.}\\immediate\\closeout4 \\input own ",
        "\\openin3=own \\ifeof3 \\message{none}\\else \\read3 to\\line \\message{\\line}\\fi\\closein3 ",
        "\\immediate\\openout5=other \\immediate\\write5{\\the\\count205}\\immediate\\openout5=own \\immediate\\write5{x}",
        "\\immediate\\closeout5 \\input own \\input other ",
        "\\openout4=\\ifodd\\count205 own\\else other\\fi \\write4{Later.}",
    ];
    with_commands_in_paragraphs("streams", 45, &commands)
}

/// Paragraphs that load fonts, some of which have been loaded before, and change them.
fn loading_fonts() -> Case {
    let commands = [
        "\\advance\\dimen205 by 1pt \\font\\new=cmr7 at \\dimen205 \\new ",
        "\\font\\new=cmr7 \\message{\\fontname\\new}",
        "\\font\\new=cmr7 at \\dimen205 \\hyphenchar\\new=-1 \\fontdimen2\\new=4pt ",
        "\\ifdim\\dimen205<8pt \\dimen205=8pt \\else \\ifdim\\dimen205>14pt \\dimen205=9pt \\fi\\fi ",
        "\\font\\other=cmti8 at \\dimen205 \\fontdimen20\\other=1pt {\\other Words.} ",
        "\\message{\\the\\hyphenchar\\new, \\the\\fontdimen2\\new}",
        "\\setbox1\\vbox{Words. \\font\\new=cmbx9 scaled \\count205 \\new Bold.}\\advance\\count205 by 100 ",
        "\\ifnum\\count205<500 \\count205=900 \\fi ",
    ];
    with_commands_in_paragraphs("loading", 44, &commands)
}

/// `beginning_files` in a file that another one begins.
fn beginning_files_within_another() -> Case {
    let mut case = beginning_files();
    case.files.insert("within.tex".into(), "\\input nesting\n\\end\n".into());
    Case { name: "within", ..case }
}

/// Paragraphs that write to a file, which one of them ends and begins again.
fn writing_notes() -> Case {
    let mut text = String::from("\\input plain\n\\newcount\\notes \\immediate\\openout3=notes\n\n");
    let body = text.len();
    for i in 0..90 {
        let command = match i % 6 {
            _ if i == 45 => "\\immediate\\closeout3 \\immediate\\openout3=further ",
            0 => "\\global\\advance\\notes by 1 \\immediate\\write3{Note \\the\\notes}",
            1 => "\\immediate\\write3{A line^^Jand another}\\immediate\\write3{}",
            2 => "\\immediate\\write4{To the log and the terminal}",
            3 => "\\immediate\\write-1{To the log}",
            4 => "\\write3{On page \\the\\pageno}",
            _ => "\\newlinechar=`\\/ \\immediate\\write3{One/two}",
        };
        text.push_str(&format!(
            "Paragraph {i} {command}goes on for so long that its lines fill a part of the page, which others then \
             share with it, as they do in books.\n\n"
        ));
    }
    text.push_str("\\bye\n");
    let paragraphs = paragraph_starts_after(&text, body);
    Case {
        name: "writing",
        files: BTreeMap::from([("writing.tex".into(), text)]),
        edited: "writing.tex".into(),
        paragraphs,
        section: PLAIN_SECTION,
        format: None,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

fn format(ini: &str, progname: &str) -> Rc<Format> {
    let mut maker = Engine::new(FileSystem::with_progname(work_dir(), progname));
    maker.interaction = Interaction::Nonstop;
    maker.st.journaling = false;
    Rc::new(maker.dump_format(ini).unwrap_or_else(|e| panic!("TeX Live's {ini} format does not build: {e}")))
}

fn pdf_plain(format: Rc<Format>) -> Case {
    let g = docs::plain_document(70, 13);
    let text = g.text.replacen("\\input plain\n", "", 1);
    let removed = g.text.len() - text.len();
    let paragraphs = g.paragraph_starts.iter().map(|p| p - removed).collect();
    Case {
        name: "pdfplain",
        files: BTreeMap::from([("pdfplain.tex".into(), text)]),
        edited: "pdfplain.tex".into(),
        paragraphs,
        section: PLAIN_SECTION,
        format: Some(format),
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

fn latex_corpus(format: Rc<Format>) -> Case {
    let source =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/latex-ams.tex"))
            .expect("the LaTeX corpus document");
    let begin = source.find("\\begin{document}").unwrap() + "\\begin{document}\n".len();
    let end = source.rfind("\\end{document}").unwrap();
    let mut text = source[..begin].to_string();
    for _ in 0..5 {
        text.push_str(&source[begin..end]);
        text.push('\n');
    }
    text.push_str(&source[end..]);
    let paragraphs = (begin..text.len())
        .filter(|&i| text[..i].ends_with('\n') && text[i..].starts_with(|c: char| c.is_ascii_alphabetic()))
        .collect();
    Case {
        name: "latex-ams",
        files: BTreeMap::from([("latex-ams.tex".into(), text)]),
        edited: "latex-ams.tex".into(),
        paragraphs,
        section: LATEX_SECTION,
        format: Some(format),
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

const FEATURES_PREAMBLE: &str = r"\documentclass[twoside]{article}
\usepackage{amsmath,amsthm,xcolor,multicol,longtable,enumitem}
\usepackage[colorlinks]{hyperref}
\newtheorem{claim}{Claim}[section]
\newcommand\shade[1]{\textcolor{blue!40!black}{#1}}
\newcounter{seen}
\pagestyle{headings}
\begin{document}
\tableofcontents
";

const FEATURES: &str = r"\section{Part NUMBER}\label{part:NUMBER}
Opening words\footnote{A note of part NUMBER.} with \shade{coloured text} and a link to \hyperref[part:NUMBER]{itself}.

\begin{figure}[tbp]\centering\fbox{\rule{0pt}{2cm}A picture}\caption{Figure of part NUMBER}\label{figure:NUMBER}\end{figure}
Text beside Figure~\ref{figure:NUMBER} that goes on for a while, so that lines are broken and hyphenation is tried.

\begin{enumerate}[label=(\roman*)]
\item First of all, a longer item whose text needs more than one line of the page to be set in full.
\begin{itemize}\item Nested once.
\begin{itemize}\item Nested twice.\end{itemize}\end{itemize}
\item\stepcounter{seen}Second, after \arabic{seen} steps.
\end{enumerate}

\begin{claim}\label{claim:NUMBER}Every claim, as this one, has \emph{a proof}.\end{claim}
\begin{proof}By Claim~\ref{claim:NUMBER} and
\begin{align}a_{NUMBER} &= b + \int_0^1 f(x)\,dx \\ &\le \sum_{i=1}^n c_i\end{align}
nothing is left.\end{proof}

\subsection{Columns and tables}
\begin{multicols}{2}
Balanced columns hold this text, which is somewhat longer, so that there is something to balance.
\end{multicols}

\begin{center}A centred line\\ and another, of part NUMBER, \\[2pt] and a third\end{center}
Before a formula \[ E_{NUMBER} = m \text{ for $m$ of part NUMBER} \] and after it.

{\endlinechar=32
Words whose line ends are spaces,
\endlinechar=32 in part NUMBER,
and an \parbox{3cm}{argument that
is a paragraph} of its own.\par}

{\small\renewcommand\shade[1]{\textit{#1}}A smaller paragraph with \shade{its own meaning} of a command, \verb|\verbatim| words.\par}

\begin{longtable}{l|r}\hline Name & Value\\\hline\endhead one & NUMBER\\ two & 2\\ three & 3\\\hline\end{longtable}

\begin{verbatim}
  \raw{text} % kept
\end{verbatim}
After it, a last paragraph with a very overfulllinewithoutanyplacetobreakitatallwhichgoesonandonandonbeyondthemarginofthepage end.

";

fn latex_features(format: Rc<Format>) -> Case {
    let mut text = FEATURES_PREAMBLE.to_string();
    let body = text.len();
    for i in 1..=8 {
        text.push_str(&FEATURES.replace("NUMBER", &i.to_string()));
    }
    text.push_str("\\end{document}\n");
    let paragraphs = (body..text.len())
        .filter(|&i| text[..i].ends_with('\n') && text[i..].starts_with(|c: char| c.is_ascii_alphabetic()))
        .collect();
    Case {
        name: "features",
        files: BTreeMap::from([("features.tex".into(), text)]),
        edited: "features.tex".into(),
        paragraphs,
        section: LATEX_SECTION,
        format: Some(format),
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

/// How many paragraphs a chapter of `linked_chapters` has.
const LINKED_PARAGRAPHS: usize = 41;

/// Chapters of two pages with links to one another. A line more moves links to the second
/// page and so changes the order in which objects are numbered, although the next chapter is
/// set as before.
fn linked_chapters(format: Rc<Format>) -> Case {
    let mut text = String::from(
        "\\pdfoutput=1 \\def\\link#1{\\pdfstartlink goto name{#1}linked words\\pdfendlink}\n\
         \\def\\target#1{\\pdfdest name{#1} xyz }\n\n",
    );
    let body = text.len();
    for c in 0..10 {
        text.push_str(&format!("\\vfill\\eject\\noindent\\target{{c{c}}}Chapter {c} begins.\n\n"));
        for p in 1..LINKED_PARAGRAPHS {
            let (near, far) = (format!("p{c}.{p}"), format!("c{}", (c + p) % 10));
            text.push_str(&format!(
                "Paragraph {p}, \\target{{{near}}}with \\link{{{near}}} and \\link{{{far}}}, goes on for so long that its \
                 lines fill a part of the page, which others then share with it, as they do in books.\n\n"
            ));
        }
    }
    text.push_str("\\bye\n");
    let paragraphs = paragraph_starts_after(&text, body);
    Case {
        name: "links",
        files: BTreeMap::from([("links.tex".into(), text)]),
        edited: "links.tex".into(),
        paragraphs,
        section: "TITLE\n\n",
        format: Some(format),
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

impl Case {
    /// The same document under another name, with `start` before its text.
    fn renamed(&self, name: &'static str, start: &str) -> Case {
        let (file, text) = (format!("{name}.tex"), format!("{start}{}", self.files[&self.edited]));
        Case {
            name,
            files: BTreeMap::from([(file.clone(), text)]),
            edited: file,
            paragraphs: self.paragraphs.iter().map(|p| p + start.len()).collect(),
            ..self.clone()
        }
    }
}

/// `linked_chapters` with paragraphs that show the number of the last link, that make a
/// destination again, that leave a link open for the next paragraph to end, and that make a
/// link and a destination in a box for a later page.
fn linked_chapters_with_irregular_links(format: Rc<Format>) -> Case {
    let case = linked_chapters(format);
    let mut text = case.files["links.tex"].clone();
    for c in 1..10 {
        let again = format!("\\target{{p{}.{c}}}Chapter {c} begins\\message{{\\the\\pdflastlink}}", c - 1);
        text = text.replacen(&format!("Chapter {c} begins"), &again, 1);
        let boxed = format!(
            "\\pdfstartlink goto name{{c0}}open \\setbox1\\hbox{{\\target{{b{c}}}boxed \\link{{c{c}}}}}until here.\n\n\
             \\noindent The end\\pdfendlink\\ of it.\n\nParagraph 3, \\target{{p{c}.3}}"
        );
        text = text.replacen(&format!("Paragraph 3, \\target{{p{c}.3}}"), &boxed, 1);
        let shipped = format!("\\noindent\\box1 \\target{{c{c}}}");
        text = text.replacen(&format!("\\noindent\\target{{c{c}}}"), &shipped, 1);
    }
    Case {
        name: "irregular",
        paragraphs: paragraph_starts_after(&text, text.find("\n\n").unwrap() + 2),
        files: BTreeMap::from([("irregular.tex".into(), text)]),
        edited: "irregular.tex".into(),
        ..case
    }
}

/// `linked_chapters` with paragraphs that make raw objects, some of which others have
/// reserved, that refer to them, and that show their numbers.
fn chapters_with_raw_objects(format: Rc<Format>) -> Case {
    let case = linked_chapters(format);
    let mut text = case.files["links.tex"].clone();
    let commands = [
        "\\pdfobj{[1 2]}\\message{\\the\\pdflastobj}",
        "\\pdfobj reserveobjnum \\count210=\\pdflastobj ",
        "\\pdfobj stream attr{/Kind /Note}{text}\\pdfrefobj\\pdflastobj ",
        "\\pdfobj reserveobjnum \\count211=\\pdflastobj \\pdfobj{[3]}\\pdfobj useobjnum\\count211{[4]}",
        "\\message{\\the\\pdflastobj}\\pdfrefobj\\pdflastobj ",
        "\\pdfobj useobjnum\\count210{[\\the\\count210]}",
        "\\immediate\\pdfobj{[5]}",
    ];
    for c in 0..10 {
        for (p, command) in commands.iter().enumerate() {
            let start = format!("Paragraph {}, \\target{{p{c}.{}}}", p + 1, p + 1);
            assert!(text.contains(&start));
            text = text.replacen(&start, &format!("{command}{start}"), 1);
        }
    }
    Case {
        name: "raw",
        paragraphs: paragraph_starts_after(&text, text.find("\n\n").unwrap() + 2),
        files: BTreeMap::from([("raw.tex".into(), text)]),
        edited: "raw.tex".into(),
        ..case
    }
}

struct Fresh {
    out: RunOutputs,
    spans: SpanTable,
    provenance: Vec<String>,
    files_read: Vec<ReadText>,
}

/// The name of a file read, its text and whether the job had written it.
type ReadText = (String, Option<Rc<[u8]>>, bool);

fn texts_of(reads: &[FileRead]) -> Vec<ReadText> {
    reads.iter().map(|read| (read.name.clone(), read.bytes(), read.written)).collect()
}

fn fresh_outputs(case: &Case, store: FontStore) -> (Fresh, FontStore) {
    let mut e = case.engine();
    e.enable_display(store);
    e.dvi.relocatable = true;
    let r = e.run(&case.first_line());
    let out = e.run_outputs(r.is_err());
    let provenance = e.describe_provenance(&out.provenance);
    let fresh = Fresh { out, spans: e.span_table(), provenance, files_read: texts_of(&e.fs.reads_since(0)) };
    (fresh, e.display.take().unwrap().store)
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn first_difference(what: &str, a: &str, b: &str) -> String {
    let i = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    let at = |s: &str| s.get(i.saturating_sub(120)..(i + 120).min(s.len())).unwrap_or("").to_string();
    format!("{what} differs at byte {i}:\n  from scratch …{:?}…\n  incremental  …{:?}…", at(a), at(b))
}

fn differences(fresh: &Fresh, got: &RunOutputs, got_spans: &SpanTable, got_provenance: &[String]) -> Vec<String> {
    let expected = &fresh.out;
    let mut out = Vec::new();
    if fresh.provenance != got_provenance {
        let i = fresh.provenance.iter().zip(got_provenance).take_while(|(a, b)| a == b).count();
        out.push(format!(
            "the provenance record, at entry {i} of {} from scratch and {} incrementally: {:?} from scratch, {:?} incrementally",
            fresh.provenance.len(),
            got_provenance.len(),
            fresh.provenance.get(i),
            got_provenance.get(i)
        ));
    }
    if expected.log != got.log {
        out.push(first_difference("the log", &text(&expected.log), &text(&got.log)));
    }
    if expected.term != got.term {
        out.push(first_difference("the terminal", &text(&expected.term), &text(&got.term)));
    }
    let names = |o: &RunOutputs| o.written.iter().map(|w| w.name.clone()).collect::<Vec<_>>();
    if names(expected) != names(got) {
        out.push(format!("written files: {:?} from scratch, {:?} incrementally", names(expected), names(got)));
    }
    for (a, b) in expected.written.iter().zip(&got.written) {
        if a.data != b.data {
            out.push(format!("written file {} differs ({} vs {} bytes)", a.name, a.data.len(), b.data.len()));
        }
    }
    if expected.pages.len() != got.pages.len() {
        out.push(format!("{} pages from scratch, {} incrementally", expected.pages.len(), got.pages.len()));
    }
    if let Some(i) = first_differing_page(&expected.pages, &fresh.spans, &got.pages, got_spans) {
        out.push(format!("page {} differs", i + 1));
    }
    if format!("{:?}", expected.page_marks) != format!("{:?}", got.page_marks) {
        out.push(format!("page marks differ: {} vs {} pages of them", expected.page_marks.len(), got.page_marks.len()));
    }
    if expected.unsupported != got.unsupported {
        out.push(format!("unsupported features {:?} vs {:?}", expected.unsupported, got.unsupported));
    }
    if expected.page_errors != got.page_errors {
        out.push(format!("page errors {:?} vs {:?}", expected.page_errors, got.page_errors));
    }
    if (expected.history, expected.fatal) != (got.history, got.fatal) {
        out.push(format!("history {:?} vs {:?}", (expected.history, expected.fatal), (got.history, got.fatal)));
    }
    out
}

/// How the edits of a sequence are built.
#[derive(Clone, Copy, PartialEq)]
enum Builds {
    TakingOver,
    TakingNothingOver,
    /// Most edits are typed near the last one, and most re-runs stop for the next edit. Nearly
    /// every line of a paragraph gives a warning.
    Interrupted,
}

#[derive(Default)]
struct Tally {
    asked_to_stop: usize,
    interrupted: usize,
    builds: usize,
    restored: usize,
    cut_off: usize,
    from_scratch: usize,
    taken_over: usize,
    by_kind: BTreeMap<String, (usize, usize)>,
    blocked: BTreeMap<String, [usize; 8]>,
}

fn record(tally: &mut Tally, kind: EditKind, report: &RerunReport) {
    tally.builds += 1;
    tally.taken_over += report.segments_taken_over;
    let entry = tally.by_kind.entry(format!("{kind:?}")).or_default();
    entry.0 += 1;
    match report.restored {
        Some(_) => tally.restored += 1,
        None => tally.from_scratch += 1,
    }
    if report.cut_off.is_some() {
        tally.cut_off += 1;
        entry.1 += 1;
    }
    let b = &report.blocked;
    let counts = tally.blocked.entry(format!("{kind:?}")).or_default();
    for (c, n) in counts.iter_mut().zip([
        b.state,
        b.line_numbers_read_later,
        b.line_numbers_printed_later,
        b.changed_file_read_later,
        b.written_file_read_back,
        b.dvi_size_digits,
        b.places_of_material,
        b.values_read_later,
    ]) {
        *c += n;
    }
}

fn store_of(e: &mut Engine) -> FontStore {
    std::mem::take(&mut e.display.as_mut().unwrap().store)
}

fn put_store(e: &mut Engine, store: FontStore) {
    e.display.as_mut().unwrap().store = store;
}

/// The order of the positions edited in a sequence. A re-run after an edit placed before
/// an earlier one compares its states with marks recorded before the earlier edit.
#[derive(Clone, Copy, Debug)]
enum Order {
    Ascending,
    Descending,
    Random,
}

impl Order {
    fn paragraph(self, rng: &mut SplitMix, paragraphs: &[usize], edit: usize, edits: usize) -> usize {
        let at = |i: usize| paragraphs[(i * paragraphs.len() / (edits + 1)).min(paragraphs.len() - 1)];
        match self {
            Order::Ascending => at(edit + 1),
            Order::Descending => at(edits - edit),
            Order::Random => paragraphs[rng.below(paragraphs.len() as u64) as usize],
        }
    }
}

/// The recorded marks in the order the run met them: strictly increasing paragraph
/// ends, and outputs that only grow.
fn marks_out_of_order(rec: &Recorded) -> Option<String> {
    let pair = rec.marks.windows(2).enumerate().find(|(_, w)| {
        w[1].paragraph_end <= w[0].paragraph_end
            || w[1].segments <= w[0].segments
            || w[1].work <= w[0].work
            || w[1].out.log < w[0].out.log
            || w[1].out.dvi < w[0].out.dvi
    })?;
    let (i, w) = pair;
    Some(format!(
        "marks {i} and {} are out of order: segments {} and {}, paragraph ends {} and {}, log lengths {} and {}",
        i + 1,
        w[0].segments,
        w[1].segments,
        w[0].paragraph_end,
        w[1].paragraph_end,
        w[0].out.log,
        w[1].out.log
    ))
}

/// What is tried out between edits.
const TRIED: [&str; 6] = [
    "\\global\\advance\\count1 by 1 \\global\\parindent=1pt Text.\\par\\vfill\\eject\n",
    "\\immediate\\openout3=tried \\immediate\\write3{x}\\write3{y}{\\bf x\n",
    "\\gdef\\par{\\undefined}\\hyphenation{ex-am-ple}\\csname a name\\endcsname\\input nofile\n",
    "\\def\\a{\\a\\a}\\a\n",
    "\\setbox0\\hbox{$x^2$}\\copy0\\insert200{\\box0}\\mark{x}\\end\n",
    "\\global\\font\\x=cmr17 \\x A\\special{x}\\errmessage{x}\\font\\tenrm=cmr7\\relax\n",
];

/// Runs trials at one in `spacing` of the marks of the last run.
fn try_out_between_edits(e: &mut Engine, rec: &Recorded, rng: &mut SplitMix, spacing: usize) -> Result<(), String> {
    let places = rec.marks.iter().filter_map(|m| m.checkpoint.as_ref());
    for place in places.skip(rng.below(3) as usize).step_by(spacing) {
        let text = TRIED[rng.below(TRIED.len() as u64) as usize];
        let before = e.state_hash();
        let limits = TrialLimits { calls: 2_000, ..TrialLimits::default() };
        e.visit(place, |e| e.run_trial(text, limits)).map_err(|err| err.to_string())?;
        if e.state_hash() != before {
            return Err(format!("{text:?} changes the state"));
        }
    }
    Ok(())
}

fn warn_about_most_lines(case: &mut Case) {
    const ALL_BOXES: &str = "\\hbadness=-1 \\vbadness=-1 ";
    let at = case.paragraphs[0];
    case.files.get_mut(&case.edited).expect("the edited file").insert_str(at, ALL_BOXES);
    case.paragraphs[1..].iter_mut().for_each(|p| *p += ALL_BOXES.len());
}

/// Interrupts the next run once it has done this much work from where it begins.
fn stop_after(e: &mut Engine, work: u64) {
    e.set_interrupt(Arc::new(AtomicBool::new(true)));
    e.set_reprieve(work, Arc::default());
}

fn check_edit_sequence(
    case: &mut Case,
    seed: u64,
    order: Order,
    edits: usize,
    builds: Builds,
    tally: &mut Tally,
) -> Result<(), String> {
    let mut rng = SplitMix::new(seed);
    let mut typing = SplitMix::new(!seed);
    let mut last_edited = None;
    if builds == Builds::Interrupted {
        warn_about_most_lines(case);
    }
    let mut e = case.engine();
    e.enable_display(FontStore::new());
    let spacing_varies = seed % 4 == 3;
    e.fix_mark_spacing(1 << if spacing_varies { typing.below(4) } else { seed % 4 });
    e.takes_over_segments = builds != Builds::TakingNothingOver;
    let start = e.checkpoint();
    let mut rec: Recorded = e.run_recorded(&case.first_line()).expect("not interrupted");
    let commands = e.steps;
    let (expected, store) = fresh_outputs(case, store_of(&mut e));
    put_store(&mut e, store);
    let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
    if !problems.is_empty() {
        return Err(format!("{}: recording a run changes it:\n{}", case.name, problems.join("\n")));
    }
    if rec.out.pages.len() < 2 {
        return Err(format!("{}: the document should ship several pages, not {}", case.name, rec.out.pages.len()));
    }
    let first_mark = rec.marks[0].checkpoint.as_ref().expect("a run from the start gives every mark a checkpoint");
    let mut commands_of_last_run = commands - first_mark.steps();
    let mut changed = BTreeSet::from([case.edited.clone()]);
    for i in 0..edits {
        let kind = EDIT_KINDS[rng.below(EDIT_KINDS.len() as u64) as usize];
        let current = case.files[&case.edited].clone();
        let mut p = order.paragraph(&mut rng, &case.paragraphs, i, edits);
        if builds == Builds::Interrupted && typing.below(3) > 0 {
            p = last_edited.and_then(|last| case.paragraphs.iter().copied().rfind(|&p| p <= last)).unwrap_or(p);
        }
        last_edited = Some(p);
        let edit = docs::edit_in_paragraph(&mut rng, &current, p, kind, case.section);
        let mut next = current.clone();
        next.replace_range(edit.range.clone(), &edit.insert);
        case.paragraphs = docs::shift_paragraphs(&case.paragraphs, &edit, &next);
        if case.paragraphs.is_empty() {
            return Ok(());
        }
        case.files.insert(case.edited.clone(), next);
        let another = case.comes_and_goes.clone().map(|name| {
            let text = (rng.below(4) > 0).then(|| format!("Another text of {} words.\n", rng.below(3)));
            let before = match &text {
                Some(text) => case.files.insert(name.clone(), text.clone()),
                None => case.files.remove(&name),
            };
            (name, before, text)
        });
        let trouble = |e: String| format!("{} (seed {seed:#x}), before edit {}: {e}", case.name, i + 1);
        let idle = rec.interrupted.is_none();
        if idle {
            try_out_between_edits(&mut e, &rec, &mut rng, 7).map_err(trouble)?;
        }
        let idle_steps = [0, 3, usize::MAX][rng.below(3) as usize] * usize::from(idle);
        for _ in 0..idle_steps {
            match e.catch_up(&mut rec) {
                CatchUp::Advanced => {}
                CatchUp::Idle => break,
                CatchUp::Finished { agrees: true } => break,
                other => {
                    return Err(format!(
                        "{} (seed {seed:#x}), before edit {}: catching up {other:?}",
                        case.name,
                        i + 1
                    ));
                }
            }
            if let Some(problem) = marks_out_of_order(&rec) {
                return Err(format!("{} (seed {seed:#x}), catching up before edit {}: {problem}", case.name, i + 1));
            }
            if rng.below(8) == 0 {
                try_out_between_edits(&mut e, &rec, &mut rng, 40).map_err(trouble)?;
            }
        }
        if i % 2 == 1 && idle {
            e.prov.forget_unused(&rec.out.provenance, std::iter::empty());
        }
        e.fs.apply_edit(&case.edited, edit.range.clone(), edit.insert.as_bytes()).map_err(|err| err.to_string())?;
        let mut comes_or_goes = false;
        if let Some((name, before, text)) = another {
            comes_or_goes = before.is_some() != text.is_some();
            if let Some(text) = text.filter(|text| before.is_some_and(|before| before != *text)) {
                e.fs.replace_base(&name, text.as_bytes().into());
                changed.insert(name);
            }
        }
        if spacing_varies {
            e.fix_mark_spacing(1 << typing.below(4));
        }
        if builds == Builds::Interrupted && !comes_or_goes && i + 1 < edits && typing.below(3) > 0 {
            stop_after(&mut e, typing.below(commands_of_last_run));
            tally.asked_to_stop += 1;
        }
        let names: Vec<String> = changed.iter().cloned().collect();
        let report = if comes_or_goes { RerunReport::default() } else { e.rerun_recorded(&mut rec, &names) };
        e.interrupt = None;
        if report.interrupted {
            tally.interrupted += 1;
            continue;
        }
        if report.restored.is_some() {
            commands_of_last_run = (report.steps_run + report.steps_taken_over).max(1);
        }
        changed = BTreeSet::from([case.edited.clone()]);
        record(tally, kind, &report);
        if let Some(problem) = marks_out_of_order(&rec) {
            return Err(format!("{} (seed {seed:#x}), re-running edit {} {report:?}: {problem}", case.name, i + 1));
        }
        if report.restored.is_none() || rng.below(8) == 0 {
            e.restart_with(&start, case.file_system()).expect("no file is open before the job");
            rec = e.run_recorded(&case.first_line()).expect("not interrupted");
        }
        let (expected, store) = fresh_outputs(case, store_of(&mut e));
        put_store(&mut e, store);
        let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        if !problems.is_empty() {
            return Err(format!(
                "{} (seed {seed:#x}, {order:?}, provenance {}), edit {} of {edits}, {kind:?} at {:?} inserting {:?} ({report:?}):\n{}",
                case.name,
                case.records_provenance,
                i + 1,
                edit.range,
                edit.insert,
                problems.join("\n")
            ));
        }
        let files_read = texts_of(&rec.reads);
        if files_read != expected.files_read {
            let described = |reads: &[ReadText]| {
                let sizes =
                    reads.iter().map(|(name, text, written)| (name.clone(), text.as_ref().map(|t| t.len()), *written));
                sizes.collect::<Vec<_>>()
            };
            return Err(format!(
                "{} (seed {seed:#x}), edit {} of {edits} ({report:?}): a run reads {:?}, but {:?} are recorded",
                case.name,
                i + 1,
                described(&expected.files_read),
                described(&files_read)
            ));
        }
    }
    let mut fresh = case.engine();
    fresh.enable_display(FontStore::new());
    let work = fresh.run_recorded(&case.first_line()).expect("not interrupted").work;
    if rec.work != work {
        return Err(format!("{} (seed {seed:#x}): a run takes {work}, but {} is recorded", case.name, rec.work));
    }
    Ok(())
}

fn with_deep_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(1 << 30).spawn(f).unwrap().join().unwrap()
}

/// `seeds`, and as many further ones as `FASTEX_EXTRA_SEEDS` says.
fn with_extra_seeds(seeds: &[(u64, Order)]) -> Vec<(u64, Order)> {
    let extra = std::env::var("FASTEX_EXTRA_SEEDS").map_or(0, |n| n.parse().expect("a number of seeds"));
    let orders = [Order::Random, Order::Ascending, Order::Descending];
    let further = (0..extra).map(|i| (0x100 + i, orders[i as usize % 3]));
    seeds.iter().copied().chain(further).collect()
}

fn run_cases(
    make: impl FnOnce() -> Vec<Case> + Send + 'static,
    seeds: &'static [(u64, Order)],
    edits: usize,
    builds: Builds,
) {
    let (failures, tally) = with_deep_stack(move || {
        let mut tally = Tally::default();
        let mut failures = Vec::new();
        for mut case in make() {
            let before = (tally.asked_to_stop, tally.interrupted);
            for (seed, order) in with_extra_seeds(seeds) {
                for records_provenance in [true, false] {
                    let mut case = Case { records_provenance, ..case.clone() };
                    if let Err(e) = check_edit_sequence(&mut case, seed, order, edits, builds, &mut tally) {
                        failures.push(e);
                    }
                }
            }
            let (asked, interrupted) = (tally.asked_to_stop - before.0, tally.interrupted - before.1);
            assert!(2 * interrupted >= asked, "{}: only {interrupted} of {asked} re-runs interrupted", case.name);
            case.files.clear();
        }
        let takes_over = builds != Builds::TakingNothingOver;
        assert_eq!(tally.taken_over > 0, takes_over, "segments are taken over exactly when that is turned on");
        assert_eq!(tally.interrupted > 0, builds == Builds::Interrupted);
        let summary = format!(
            "{} segments taken over; {} of {} re-runs interrupted; {} incremental builds: {} restored a checkpoint, {} from scratch, {} cut off early; by edit (builds, cut off): {:?}; \
             paragraph ends at a recorded position kept from cutting off by (state, line numbers read later, line numbers \
             printed later, changed file read later, written file read back, DVI size digits, places of material, values read later): {:?}",
            tally.taken_over,
            tally.interrupted,
            tally.asked_to_stop,
            tally.builds,
            tally.restored,
            tally.from_scratch,
            tally.cut_off,
            tally.by_kind,
            tally.blocked
        );
        (failures, summary)
    });
    eprintln!("{tally}");
    assert!(failures.is_empty(), "{} edit sequences differ from scratch:\n\n{}", failures.len(), failures.join("\n\n"));
}

fn plain_cases() -> Vec<Case> {
    vec![
        generated("generated", docs::plain_document(90, 7), PLAIN_SECTION, None),
        story(),
        observing_line_numbers(),
        sharing_macros(),
        repeating_assignments(),
        writing_notes(),
        stretching_lines("stretching", "", None),
        splitting_boxes(),
        looking_ahead(),
        loading_fonts(),
        opening_streams(),
        beginning_files(),
        beginning_files_within_another(),
        asking_about_files("asking", ""),
        asking_about_files("askingout", "out"),
        chapters(1),
        chapters(2),
        reported_chapters("chap1.tex"),
        reported_chapters("chapters.tex"),
    ]
}

fn pdf_mode_cases() -> Vec<Case> {
    let latex = format("pdflatex.ini", "pdflatex");
    let plain = format("pdfetex.ini", "pdftex");
    vec![
        generated("article", docs::latex_document(40, 9), LATEX_SECTION, Some(latex.clone())),
        latex_corpus(latex.clone()),
        latex_features(latex),
        pdf_plain(plain.clone()),
        linked_chapters(plain.clone()),
        linked_chapters_with_irregular_links(plain.clone()),
        chapters_with_raw_objects(plain.clone()),
        stretching_lines("pdfstretching", "\\pdfoutput=1 ", Some(plain)),
    ]
}

#[test]
fn incremental_plain_builds_equal_builds_from_scratch_under_random_edits() {
    const SEEDS: &[(u64, Order)] = &[
        (0x1, Order::Random),
        (0x2, Order::Random),
        (0x3, Order::Random),
        (0x4, Order::Ascending),
        (0x5, Order::Descending),
    ];
    run_cases(plain_cases, SEEDS, 10, Builds::TakingOver);
}

#[test]
fn incremental_pdf_mode_builds_from_tex_live_formats_equal_builds_from_scratch_under_random_edits() {
    const SEEDS: &[(u64, Order)] =
        &[(0x11, Order::Random), (0x12, Order::Random), (0x13, Order::Ascending), (0x14, Order::Descending)];
    run_cases(pdf_mode_cases, SEEDS, 8, Builds::TakingOver);
}

#[test]
fn builds_after_interrupted_ones_equal_builds_from_scratch_under_random_edits() {
    run_cases(plain_cases, &[(0x31, Order::Random), (0x32, Order::Ascending)], 14, Builds::Interrupted);
    run_cases(pdf_mode_cases, &[(0x33, Order::Random)], 14, Builds::Interrupted);
}

/// What a re-run took over and why it stopped where it did, without its times.
fn course(rec: &Recorded, report: &RerunReport) -> String {
    let segments = rec.segments.iter().map(|s| (s.effect.uses, s.effect.steps, s.effect.writes.len()));
    format!(
        "restored {:?}, cut off {:?}, {} marks taken, {} compared, {:?}, {} segments and {} steps taken over, {} run; {:?}",
        report.restored,
        report.cut_off,
        report.marks_taken,
        report.marks_compared,
        report.blocked,
        report.segments_taken_over,
        report.steps_taken_over,
        report.steps_run,
        segments.collect::<Vec<_>>()
    )
}

#[test]
fn trials_between_edits_leave_what_reruns_take_over_as_it_is() {
    let tried = with_deep_stack(|| {
        let mut tried = 0;
        let mut taken_over = 0;
        for case in plain_cases().into_iter().chain(pdf_mode_cases()) {
            let mut rng = SplitMix::new(0x7a1);
            let [mut with, mut without] = [(); 2].map(|()| {
                let mut e = case.engine();
                e.enable_display(FontStore::new());
                e.fix_mark_spacing(1);
                let rec = e.run_recorded(&case.first_line()).expect("not interrupted");
                (e, rec)
            });
            let (mut text, mut paragraphs) = (case.files[&case.edited].clone(), case.paragraphs.clone());
            for i in 0..12 {
                let kind = EDIT_KINDS[rng.below(EDIT_KINDS.len() as u64) as usize];
                let p = Order::Random.paragraph(&mut rng, &paragraphs, i, 12);
                let edit = docs::edit_in_paragraph(&mut rng, &text, p, kind, case.section);
                let mut next = text.clone();
                next.replace_range(edit.range.clone(), &edit.insert);
                paragraphs = docs::shift_paragraphs(&paragraphs, &edit, &next);
                text = next;
                if paragraphs.is_empty() {
                    break;
                }
                try_out_between_edits(&mut with.0, &with.1, &mut rng, 5).unwrap();
                for _ in 0..rng.below(4) {
                    assert_eq!(with.0.catch_up(&mut with.1), without.0.catch_up(&mut without.1), "{}", case.name);
                    try_out_between_edits(&mut with.0, &with.1, &mut rng, 50).unwrap();
                    tried += 1;
                }
                let [now, untouched] = [&mut with, &mut without].map(|(e, rec)| {
                    e.fs.apply_edit(&case.edited, edit.range.clone(), edit.insert.as_bytes()).unwrap();
                    let report = e.rerun_recorded(rec, std::slice::from_ref(&case.edited));
                    taken_over += report.segments_taken_over;
                    (report.restored, course(rec, &report))
                });
                assert_eq!(now.1, untouched.1, "{}, edit {}", case.name, i + 1);
                if now.0.is_none() {
                    break;
                }
            }
        }
        assert!(taken_over > 0, "segments are taken over");
        tried
    });
    assert!(tried > 0);
}

#[test]
fn incremental_builds_that_take_no_segments_over_equal_builds_from_scratch() {
    run_cases(plain_cases, &[(0x21, Order::Random), (0x22, Order::Ascending)], 6, Builds::TakingNothingOver);
    run_cases(pdf_mode_cases, &[(0x23, Order::Random)], 6, Builds::TakingNothingOver);
}

const SHOWN_STATE_SETUP: &str = "\\def\\probe{x}\\font\\unused=cmr7 scaled 1234 \\global\\setbox200\\hbox{x}";

/// Kinds of state, each with an edit that changes it and text that shows it.
const SHOWN_STATE: &[(&str, &str, &str)] = &[
    ("meaning", "\\gdef\\probe{changed}", "\\message{\\probe}"),
    ("undefined meaning", "\\gdef\\fresh{}", "\\ifx\\fresh\\undefined\\message{undefined}\\fi"),
    ("meaning by \\csname", "\\gdef\\fresh{}", "\\ifcsname fresh\\endcsname\\message{defined}\\fi"),
    ("integer parameter", "\\global\\showboxdepth=77", "\\message{\\the\\showboxdepth}"),
    ("dimension parameter", "\\global\\overfullrule=7pt", "\\message{\\the\\overfullrule}"),
    ("glue parameter", "\\global\\tabskip=7pt", "\\message{\\the\\tabskip}"),
    ("token parameter", "\\global\\everydisplay{\\relax}", "\\message{\\the\\everydisplay}"),
    ("paragraph parameter", "\\global\\parindent=7pt", ""),
    ("\\count", "\\global\\count200=7", "\\message{\\the\\count200}"),
    ("\\count by \\advance", "\\global\\count200=7", "\\global\\advance\\count200 by 1 "),
    ("\\dimen", "\\global\\dimen200=7pt", "\\message{\\the\\dimen200}"),
    ("\\skip", "\\global\\skip200=7pt plus 1fil", "\\message{\\the\\skip200}"),
    ("\\muskip", "\\global\\muskip200=7mu", "\\message{\\the\\muskip200}"),
    ("\\toks", "\\global\\toks200={changed}", "\\message{\\the\\toks200}"),
    ("\\box", "\\global\\setbox200\\hbox{changed}", "\\copy200 "),
    ("box dimension", "\\global\\setbox200\\hbox{changed}", "\\message{\\the\\wd200}"),
    ("void box", "\\global\\setbox200\\box201", "\\ifvoid200 \\message{void}\\fi"),
    ("\\catcode", "\\global\\catcode`\\?=13 \\gdef?{!}", "\\message{?}"),
    ("\\lccode", "\\global\\lccode`\\?=`x", "\\lowercase{\\message{?}}"),
    ("\\uccode", "\\global\\uccode`\\?=`x", "\\uppercase{\\message{?}}"),
    ("\\sfcode", "\\global\\sfcode`\\?=2000", "really? yes "),
    ("\\mathcode", "\\global\\mathcode`\\?=`x", "$?$"),
    ("\\delcode", "\\global\\delcode`\\/=0", "$\\left/x\\right.$"),
    ("math font", "\\global\\textfont5=\\tenbf", "$\\fam5 x$"),
    ("font dimension", "\\fontdimen2\\unused=20pt", "{\\unused a b}"),
    ("\\hyphenchar", "\\hyphenchar\\unused=-1", "\\message{\\the\\hyphenchar\\unused}"),
    (
        "space of a font used before",
        "\\fontdimen2\\unused=20pt",
        "\\setbox201\\hbox{\\unused\\ }\\par Words in between.\\par Words in between.\\par Words\\setbox201\\hbox{\\unused\\ }\\message{\\the\\wd201}",
    ),
    ("\\tagcode", "\\tagcode\\unused`f=-1", "\\message{\\the\\tagcode\\unused`f}"),
    ("ligature", "\\tagcode\\unused`f=-1", "\\setbox201\\hbox{\\unused ff}\\message{\\the\\wd201}"),
    (
        "ligature in a formula",
        "\\tagcode\\unused`f=-1",
        "\\setbox201\\hbox{\\textfont13=\\unused$\\fam13 ff$}\\message{\\the\\wd201}",
    ),
    ("\\pdfnoligatures", "\\pdfnoligatures\\unused", "\\setbox201\\hbox{\\unused ff}\\message{\\the\\wd201}"),
    (
        "font dimension that a copied font begins with",
        "\\fontdimen2\\unused=20pt",
        "\\pdfcopyfont\\copied=\\unused\\par Words in between.\\par Words in between.\\par Words\\message{\\the\\fontdimen2\\copied}",
    ),
    (
        "tag that a copied font begins with",
        "\\tagcode\\unused`f=-1",
        "\\pdfcopyfont\\copied=\\unused\\par Words in between.\\par Words in between.\\par Words\\message{\\the\\tagcode\\copied`f}",
    ),
    (
        "\\hyphenchar that a font begins with",
        "\\global\\defaulthyphenchar=77",
        "\\font\\loaded=cmr7 scaled 1235 \\par Words in between.\\par Words in between.\\par Words\\message{\\the\\hyphenchar\\loaded}",
    ),
    (
        "widths of a letterspaced font",
        "\\global\\count200=100",
        "\\letterspacefont\\spaced\\unused\\count200 \\par Words in between.\\par Words in between.\\par Words\\message{\\the\\fontcharwd\\spaced`a}",
    ),
    (
        "\\skewchar that a font begins with",
        "\\global\\defaultskewchar=77",
        "\\font\\loaded=cmr7 scaled 1235 \\par Words in between.\\par Words in between.\\par Words\\message{\\the\\skewchar\\loaded}",
    ),
    ("\\skewchar", "\\skewchar\\unused=7", "\\message{\\the\\skewchar\\unused}"),
    ("interaction mode", "\\scrollmode", "\\message{\\the\\interactionmode}"),
    ("hyphenation exceptions", "\\hyphenation{hy-phen-a-tion}", "\\showhyphens{hyphenation}"),
    ("\\tracingassigns", "\\global\\tracingassigns=1", "\\def\\probe{same}\\def\\probe{same}"),
    ("\\globaldefs", "\\global\\globaldefs=1", "{\\def\\probe{local}}\\message{\\probe}"),
    ("\\pagetotal", "\\vskip1sp", "\\message{\\the\\pagetotal}"),
    ("\\parshape", "\\global\\parshape 1 10pt 200pt", ""),
    ("a line number", "%\n", "\\message{\\the\\inputlineno}"),
    ("a line number stored in a macro", "%\n", "\\xdef\\probe{\\the\\inputlineno}\\message{\\probe}"),
    ("a file opened", "\\immediate\\openout6=opened.tmp ", "\\immediate\\write6{shown}"),
    ("a file being written", "\\immediate\\openout5=shown.tmp ", "\\immediate\\write5{shown}"),
    (
        "a file being written, looked for",
        "\\immediate\\openout6=sought.tmp ",
        "\\openin3=sought.tmp \\message{\\ifeof3 missing\\else there\\fi}\\closein3 ",
    ),
    ("\\endlinechar", "\\global\\endlinechar=32", "\\endlinechar=32 \\endlinechar=13 "),
    ("column of the terminal", "\\message{a rather long message, which moves the column}", "\\message{x}"),
];

/// Kinds of state, each with an edit that changes it, an assignment of the value that it has
/// without the edit, and text that shows it.
const ASSIGNED_STATE: &[(&str, &str, &str, &str)] = &[
    ("meaning", "\\def\\probe{changed}", "\\let\\probe\\same ", "\\message{\\probe}"),
    ("integer parameter", "\\showboxdepth=77", "\\showboxdepth=5 ", "\\message{\\the\\showboxdepth}"),
    ("dimension parameter", "\\overfullrule=7pt", "\\overfullrule=5pt ", "\\message{\\the\\overfullrule}"),
    ("glue parameter", "\\tabskip=7pt", "\\tabskip=0pt ", "\\message{\\the\\tabskip}"),
    ("token parameter", "\\everydisplay{\\relax}", "\\everydisplay{}", "\\message{\\the\\everydisplay}"),
    ("\\count", "\\count200=7", "\\count200=0 ", "\\message{\\the\\count200}"),
    ("\\count by \\advance", "\\count200=7", "\\count200=1 \\advance\\count200 by -1 ", "\\message{\\the\\count200}"),
    ("\\dimen", "\\dimen200=7pt", "\\dimen200=0pt ", "\\message{\\the\\dimen200}"),
    ("\\skip", "\\skip200=7pt plus 1fil", "\\skip200=\\skip201 ", "\\message{\\the\\skip200}"),
    ("\\muskip", "\\muskip200=7mu", "\\muskip200=0mu ", "\\message{\\the\\muskip200}"),
    ("\\toks", "\\toks200={changed}", "\\toks200=\\toks201 ", "\\message{\\the\\toks200}"),
    ("void \\box", "\\setbox200\\hbox{changed}", "\\setbox200\\box201 ", "\\ifvoid200 \\message{void}\\fi"),
    ("box dimension", "\\wd202=7pt", "\\wd202=1pt ", "\\message{\\the\\wd202}"),
    ("\\catcode", "\\catcode`\\?=13 \\gdef?{!}", "\\catcode`\\?=12 ", "\\message{?}"),
    ("\\lccode", "\\lccode`\\?=`x", "\\lccode`\\?=0 ", "\\lowercase{\\message{?}}"),
    ("\\uccode", "\\uccode`\\?=`x", "\\uccode`\\?=0 ", "\\uppercase{\\message{?}}"),
    ("\\sfcode", "\\sfcode`\\!=2000", "\\sfcode`\\!=3000 ", "\\message{\\the\\sfcode`\\!}"),
    ("\\mathcode", "\\mathcode`\\!=`x", "\\mathcode`\\!=\"5021 ", "\\message{\\the\\mathcode`\\!}"),
    ("\\delcode", "\\delcode`\\!=0", "\\delcode`\\!=-1 ", "\\message{\\the\\delcode`\\!}"),
    ("math font", "\\textfont13=\\tenbf", "\\textfont13=\\nullfont ", "\\message{\\fontname\\textfont13}"),
    (
        "font dimension",
        "\\fontdimen2\\unused=20pt",
        "\\fontdimen2\\unused=1pt ",
        "\\message{\\the\\fontdimen2\\unused}",
    ),
    ("\\hyphenchar", "\\hyphenchar\\unused=-1", "\\hyphenchar\\unused=45 ", "\\message{\\the\\hyphenchar\\unused}"),
    ("\\skewchar", "\\skewchar\\unused=7", "\\skewchar\\unused=-1 ", "\\message{\\the\\skewchar\\unused}"),
    ("global assignment", "\\count200=7", "\\global\\count200=0 ", "\\message{\\the\\count200}"),
    (
        "assignment in a group left open",
        "\\count200=7",
        "\\begingroup\\count200=0 ",
        "\\message{\\the\\count200}\\endgroup\\message{\\the\\count200}",
    ),
];

/// Inserts `edit` between `setup` and a paragraph that `reader` is in, and returns how the
/// re-run differs from a build from scratch.
fn edit_before_reader(setup: &str, edit: &str, reader: &str, records_provenance: bool) -> (RerunReport, Vec<String>) {
    let words = "Some words that fill a paragraph of this document. ".repeat(6);
    let filler = format!("{words}\\par\n").repeat(12);
    let before = format!("\\input plain\n{setup}\n{words}\\par\n");
    let after = format!("{filler}{words} {reader} {words}\\par\n{filler}\\bye\n");
    let mut case = Case {
        name: "shown",
        files: BTreeMap::from([
            ("shown.tex".into(), format!("{before}{after}")),
            ("one.tmp".into(), "the same line\n".into()),
            ("other.tmp".into(), "the same line\n".into()),
        ]),
        edited: "shown.tex".into(),
        paragraphs: Vec::new(),
        section: PLAIN_SECTION,
        format: None,
        records_provenance,
        comes_and_goes: None,
        output_directory: "",
    };
    let mut e = case.engine();
    e.enable_display(FontStore::new());
    let mut rec = e.run_recorded("shown").unwrap();
    let edit = format!("{edit}{}", if edit.ends_with(['\n', ' ']) { "" } else { "\\relax " });
    e.fs.apply_edit("shown.tex", before.len()..before.len(), edit.as_bytes()).unwrap();
    let report = e.rerun_recorded(&mut rec, &["shown.tex".to_string()]);
    case.files.insert("shown.tex".into(), format!("{before}{edit}{after}"));
    let (expected, _) = fresh_outputs(&case, store_of(&mut e));
    let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
    (report, problems)
}

/// How re-runs differ from builds from scratch after each edit, given with its kind and
/// what reads the state that it changes.
fn differences_after_changes_of_state(
    setup: &'static str,
    changes: impl Iterator<Item = (&'static str, &'static str, String)> + Send + 'static,
) -> Vec<String> {
    with_deep_stack(move || {
        let mut failures = Vec::new();
        for (kind, edit, reader) in changes {
            for records_provenance in [true, false] {
                let (report, problems) = edit_before_reader(setup, edit, &reader, records_provenance);
                if !problems.is_empty() {
                    failures.push(format!("{kind}, provenance {records_provenance} ({report:?}): {problems:?}"));
                } else if report.segments_taken_over == 0 && report.cut_off.is_none() {
                    eprintln!("{kind}, provenance {records_provenance}: nothing is taken over");
                }
            }
        }
        failures
    })
}

#[test]
fn a_segment_that_shows_state_an_edit_changed_runs_again() {
    let changes = SHOWN_STATE.iter().map(|&(kind, edit, reader)| (kind, edit, reader.to_string()));
    let failures = differences_after_changes_of_state(SHOWN_STATE_SETUP, changes);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_segment_that_assigned_the_value_already_there_runs_again_once_an_edit_changed_it() {
    const SETUP: &str = "\\def\\same{x}\\let\\probe\\same \\font\\unused=cmr7 scaled 1234 \\fontdimen2\\unused=1pt \
         \\showboxdepth=5 \\delcode`\\!=-1 \\setbox202\\hbox{}\\wd202=1pt ";
    let changes = ASSIGNED_STATE.iter().map(|&(kind, edit, assignment, shown)| {
        let words = "Words between the assignment and what shows it. ".repeat(6);
        (kind, edit, format!("{assignment}{words}\\par\n{words}\\par\n{words}{shown}"))
    });
    let failures = differences_after_changes_of_state(SETUP, changes);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_group_whose_assignment_changed_nothing_is_not_taken_over_once_its_end_would_print_a_trace() {
    const REPEATED: &str = "\\tracingrestores=1 {\\count200=0 }\\tracingrestores=0 ";
    with_deep_stack(|| {
        for records_provenance in [true, false] {
            let (report, problems) = edit_before_reader("", "\\count200=7", REPEATED, records_provenance);
            assert!(
                report.restored.is_none() || problems.is_empty(),
                "{records_provenance} ({report:?}): {problems:?}"
            );
        }
    });
}

#[test]
fn a_file_opened_for_read_is_known_by_its_name_and_not_only_its_text() {
    let change = ("a file opened", "\\openin4=other.tmp ", "\\read4 to\\probe ".to_string());
    let failures = differences_after_changes_of_state("\\openin4=one.tmp ", std::iter::once(change));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const SIMILAR_PARAGRAPHS: usize = 60;
const SHOWN_LAST: &str = "\\message{\\the\\count201}";

/// The part of `before` in which it differs from `after`, and what is there instead. Both
/// are ASCII.
fn change_between<'a>(before: &str, after: &'a str) -> (Range<usize>, &'a str) {
    let same =
        |a: &mut dyn Iterator<Item = u8>, b: &mut dyn Iterator<Item = u8>| a.zip(b).take_while(|(a, b)| a == b).count();
    let start = same(&mut before.bytes(), &mut after.bytes());
    let (before, after) = (&before[start..], &after[start..]);
    let end = same(&mut before.bytes().rev(), &mut after.bytes().rev());
    (start..start + before.len() - end, &after[..after.len() - end])
}

/// Edits a document that begins with `setup`, goes on with paragraphs that `command` is
/// in and closes with `end`, checks the re-run against a run from scratch and returns its
/// report. `edit` gives what to replace in `setup`, and by what.
fn edit_before_similar_paragraphs(
    setup: &str,
    edit: (&str, &str),
    command: &str,
    end: &str,
    format: Option<Rc<Format>>,
) -> RerunReport {
    edit_beside_similar_paragraphs(setup, edit, command, end, format, &[])
}

/// Like `edit_before_similar_paragraphs`, for a document with other files, which are given
/// with their names and their texts before and after the edit. One without a text before
/// is made by the edit.
fn edit_beside_similar_paragraphs(
    setup: &str,
    edit: (&str, &str),
    command: &str,
    end: &str,
    format: Option<Rc<Format>>,
    others: &[(&str, Option<&str>, &str)],
) -> RerunReport {
    let words = "Some words that fill a paragraph of this document. ".repeat(6);
    let paragraph = format!("Before it {command}and after it. {words}\n\n");
    let text = format!("{setup}\n\n{words}\n\n{}{end}\\bye\n", paragraph.repeat(SIMILAR_PARAGRAPHS));
    let mut case = Case {
        name: "similar",
        files: BTreeMap::from([("similar.tex".into(), text.clone())]),
        edited: "similar.tex".into(),
        paragraphs: Vec::new(),
        section: PLAIN_SECTION,
        format,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    };
    for (name, before, _) in others {
        case.files.extend(before.map(|text| (name.to_string(), text.to_string())));
    }
    let mut e = case.engine();
    e.enable_display(FontStore::new());
    e.fix_mark_spacing(1);
    let mut rec = e.run_recorded("similar").unwrap();
    let at = text.find(edit.0).unwrap();
    e.fs.apply_edit("similar.tex", at..at + edit.0.len(), edit.1.as_bytes()).unwrap();
    case.files.insert("similar.tex".into(), text.replacen(edit.0, edit.1, 1));
    let mut changed = vec!["similar.tex".to_string()];
    for (name, before, after) in others.iter().filter(|(_, before, after)| *before != Some(after)) {
        match before {
            Some(before) => {
                let (at, new) = change_between(before, after);
                e.fs.apply_edit(name, at, new.as_bytes()).unwrap();
            }
            None => e.fs.add_overlay(name.to_string(), after.as_bytes().into()),
        }
        case.files.insert(name.to_string(), after.to_string());
        changed.push(name.to_string());
    }
    let report = e.rerun_recorded(&mut rec, &changed);
    let (expected, _) = fresh_outputs(&case, store_of(&mut e));
    let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
    assert!(problems.is_empty(), "{command} after {edit:?} ({report:?}): {problems:?}");
    report
}

#[test]
fn a_rerun_stops_once_nothing_later_reads_what_it_changed() {
    let paragraphs_run = |setup: &'static str, command: &'static str| {
        let setup = format!("\\input plain\n\nFirst words.\n\n\\count201=1 {setup}");
        let edit = ("\\count201=1", "\\count201=2");
        let report = with_deep_stack(move || edit_before_similar_paragraphs(&setup, edit, command, "", None));
        assert!(report.cut_off.is_some(), "{command}: {report:?}");
        report.marks_taken
    };
    const FEW: usize = 6;
    let grouped = "\\begingroup\\count201=5 Words.\n\nMore words.\n\nThe last words.\\par\\endgroup ";
    for (setup, command) in [
        ("", ""),
        ("", "\\count201=5 \\message{\\the\\count201}"),
        ("", "{\\count201=5 \\message{\\the\\count201}}"),
        (grouped, ""),
    ] {
        let run = paragraphs_run(setup, command);
        assert!(run <= FEW, "{setup:?}, {command:?}: nothing reads the old value, but {run} paragraphs ran");
    }
    for (setup, command) in [
        ("", "\\message{\\the\\count201}\\count202=\\count201 "),
        (grouped, "\\message{\\the\\count201}"),
        ("", "\\global\\advance\\count201 by 1 "),
    ] {
        let run = paragraphs_run(setup, command);
        assert!(run >= SIMILAR_PARAGRAPHS, "{setup:?}, {command:?}: each reads it, but only {run} paragraphs ran");
    }
}

#[test]
fn a_value_read_long_after_an_edit_that_changed_it_is_the_new_one() {
    with_deep_stack(|| {
        for (group, end) in [("", ""), ("\\begingroup\\count201=5 ", "\\endgroup ")] {
            for records_provenance in [true, false] {
                let words = "Some words that fill a paragraph of this document. ".repeat(6);
                let several = format!("{words}\n\n").repeat(12);
                let reader = format!("{group}{several}{end}{several}{words}\\message{{\\the\\count201}}");
                let (report, problems) = edit_before_reader("", "\\count201=7 ", &reader, records_provenance);
                assert!(problems.is_empty(), "{group:?} ({report:?}): {problems:?}");
                assert!(report.blocked.values_read_later > 0, "{group:?}: {report:?}");
            }
        }
    });
}

#[test]
fn a_value_that_an_earlier_edit_began_to_read_keeps_a_rerun_from_stopping() {
    with_deep_stack(|| {
        let mut case = generated("readers", docs::plain_document(60, 5), PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded(&case.first_line()).unwrap();
        let (early, late) = (case.paragraphs[10], case.paragraphs[40]);
        for (at, inserted) in [(late, "\\ifnum\\count200=7 seven \\fi "), (early, "\\count200=7 ")] {
            case.files.get_mut(&case.edited).unwrap().insert_str(at, inserted);
            e.fs.apply_edit(&case.edited, at..at, inserted.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, std::slice::from_ref(&case.edited));
            assert!(report.cut_off.is_some(), "{inserted}: {report:?}");
            assert_eq!(report.blocked.values_read_later > 0, at == early, "{inserted}: {report:?}");
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let record = e.describe_provenance(&rec.out.provenance);
            let problems = differences(&expected, &rec.out, &e.span_table(), &record);
            assert!(problems.is_empty(), "{inserted}: {}", problems.join("\n"));
        }
    });
}

#[test]
fn paragraphs_that_write_to_a_file_are_taken_over() {
    const SETUP: &str = "\\input plain\n\nFirst words.\n\n\\immediate\\openout3=notes \\count200=1 \\count201=1 ";
    let after =
        |edit, command| with_deep_stack(move || edit_before_similar_paragraphs(SETUP, edit, command, SHOWN_LAST, None));
    let unrelated = ("\\count201=1", "\\count201=2");
    let report = after(unrelated, "\\immediate\\write3{A note, \\the\\count200.}");
    assert!(report.segments_taken_over > SIMILAR_PARAGRAPHS / 2, "{report:?}");
    let report = after(unrelated, "\\immediate\\write3{A note, \\the\\count201.}");
    assert!(report.segments_taken_over < SIMILAR_PARAGRAPHS / 2, "what they write has changed: {report:?}");
    let report = after(("notes", "other"), "\\immediate\\write3{A note.}");
    assert!(report.segments_taken_over < SIMILAR_PARAGRAPHS / 2, "they write to another file: {report:?}");
    let report = after(unrelated, "\\immediate\\openout4=own \\immediate\\write4{A note.}\\immediate\\closeout4 ");
    assert!(report.segments_taken_over > SIMILAR_PARAGRAPHS / 2, "each has a file of its own: {report:?}");
    after(("\\immediate\\openout3=notes", ""), "\\immediate\\write3{A note.}");
    after(("First words.", "\\immediate\\openout4=other "), "\\immediate\\write4{A note.}");
}

#[test]
fn an_edit_is_followed_after_catching_up_past_paragraphs_that_were_taken_over() {
    let paragraph = format!("\\input fragment \\input fragment {}\n\n", "Some words of a paragraph. ".repeat(9));
    let text = format!(
        "\\input plain\n\nFirst words.\n\n\\count201=1 {}{SHOWN_LAST}Last words.\n\n\\bye\n",
        paragraph.repeat(SIMILAR_PARAGRAPHS)
    );
    with_deep_stack(move || {
        let mut case = Case {
            files: BTreeMap::from([("twice.tex".into(), text), ("fragment.tex".into(), "Words.\n".into())]),
            edited: "twice.tex".into(),
            ..with_commands_in_paragraphs("twice", 1, &[""])
        };
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded("twice").unwrap();
        for (old, new) in [("\\count201=1", "\\count201=2"), ("First", "Other"), ("Last", "Final")] {
            let text = case.files.get_mut("twice.tex").unwrap();
            let at = text.find(old).unwrap();
            text.replace_range(at..at + old.len(), new);
            e.fs.apply_edit("twice.tex", at..at + old.len(), new.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, &["twice.tex".into()]);
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let problems =
                differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
            assert!(problems.is_empty(), "{new} ({report:?}): {}", problems.join("\n"));
            while matches!(e.catch_up(&mut rec), CatchUp::Advanced) {}
        }
    });
}

#[test]
fn paragraphs_begun_within_a_line_that_an_edit_replaces_by_the_same_have_their_new_places() {
    const LAST_LINE: &str =
        "\\def\\following{One.\\par Two.\\par}\\futurelet\\next\\following $$x+y$$ Three.\\par Four.";
    const FIRST_LINES: [&str; 3] =
        ["Some words\nand others.\n", "Some words and others.\n", "Some\nwords\nand others.\n"];
    const BEFORE: &str = "\\input plain\n\nFirst words.\n\n";
    let text = |first_lines| format!("{BEFORE}{first_lines}{LAST_LINE}\n\n{SHOWN_LAST}Last words.\n\n\\bye\n");
    with_deep_stack(move || {
        for edits in (0..9).map(|i| [FIRST_LINES[i / 3], FIRST_LINES[i % 3]]) {
            let mut case = Case {
                files: BTreeMap::from([("replaced.tex".into(), text(FIRST_LINES[0]))]),
                edited: "replaced.tex".into(),
                ..with_commands_in_paragraphs("replaced", 1, &[""])
            };
            let mut e = case.engine();
            e.enable_display(FontStore::new());
            e.fix_mark_spacing(1);
            let mut rec = e.run_recorded("replaced").unwrap();
            for first_lines in edits {
                let now = &case.files["replaced.tex"];
                let replaced = BEFORE.len()..now.find(LAST_LINE).unwrap() + LAST_LINE.len();
                e.fs.apply_edit("replaced.tex", replaced, format!("{first_lines}{LAST_LINE}").as_bytes()).unwrap();
                case.files.insert("replaced.tex".into(), text(first_lines));
                let report = e.rerun_recorded(&mut rec, &["replaced.tex".into()]);
                let (expected, store) = fresh_outputs(&case, store_of(&mut e));
                put_store(&mut e, store);
                let problems =
                    differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
                assert!(problems.is_empty(), "{edits:?} ({report:?}): {}", problems.join("\n"));
            }
        }
    });
}

#[test]
fn paragraphs_that_split_boxes_are_taken_over() {
    const SETUP: &str = "\\input plain\n\nFirst words.\n\n\\dimen200=5pt \\count201=1 ";
    const SPLIT: &str = "\\setbox0\\vbox{\\hbox{a}\\vskip3pt\\hbox{b}}\\setbox1\\vsplit0 to\\dimen200 \\copy1 ";
    let after = |edit| with_deep_stack(move || edit_before_similar_paragraphs(SETUP, edit, SPLIT, SHOWN_LAST, None));
    let report = after(("\\count201=1", "\\count201=2"));
    assert!(report.segments_taken_over > SIMILAR_PARAGRAPHS / 2, "{report:?}");
    let report = after(("\\dimen200=5pt", "\\dimen200=99pt"));
    assert!(report.segments_taken_over < SIMILAR_PARAGRAPHS / 2, "they split elsewhere: {report:?}");
}

#[test]
fn paragraphs_that_ask_about_files_are_taken_over_if_the_answers_are_the_same() {
    const SETUP: &str = "\\input plain\n\nFirst words.\n\n\\count201=1 \\openin7=lines ";
    const INPUT: &str = "\\input fragment ";
    const EXISTENCE: &str = "\\openin5=fragment \\ifeof5 Nothing. \\else Something. \\fi\\closein5 ";
    const SIZE: &str = "\\setbox0\\hbox{\\pdffilesize{fragment.tex}}\\hbox to\\wd0{}";
    const FIRST_LINE: &str = "\\openin5=fragment \\read5 to\\line \\line ";
    const NEXT_LINE: &str = "\\read7 to\\line \\line ";
    let lines: String = (0..100).map(|i| format!("Line {i}\n")).collect();
    with_deep_stack(move || {
        let taken_over = |edit, command: &str, before, after| {
            let others = [("fragment.tex", before, after), ("lines.tex", Some(&*lines), &*lines)];
            let report = edit_beside_similar_paragraphs(SETUP, edit, command, SHOWN_LAST, None, &others);
            println!("{command} after {edit:?}: {report:?}");
            report.segments_taken_over > SIMILAR_PARAGRAPHS / 2
        };
        let unrelated = ("\\count201=1", "\\count201=2");
        let (text, as_long, longer) = ("Some words.\n", "More words.\n", "Some more words.\n");
        for command in [INPUT, EXISTENCE, SIZE, FIRST_LINE, NEXT_LINE] {
            assert!(taken_over(unrelated, command, Some(text), text), "{command}");
        }
        for command in [INPUT, FIRST_LINE] {
            assert!(!taken_over(unrelated, command, Some(text), as_long), "{command}: another text");
        }
        for command in [EXISTENCE, SIZE] {
            assert!(taken_over(unrelated, command, Some(text), as_long), "{command}: another text of the same size");
        }
        assert!(taken_over(unrelated, EXISTENCE, Some(text), longer), "it is there in either case");
        assert!(!taken_over(unrelated, SIZE, Some(text), longer), "another size");
        for command in [EXISTENCE, SIZE] {
            assert!(!taken_over(unrelated, command, None, text), "{command}: a file that was not there");
        }
        for edit in
            [("\\openin7=lines ", "\\openin7=lines \\read7 to\\line "), ("\\openin7=lines", "\\openin7=fragment")]
        {
            assert!(!taken_over(edit, NEXT_LINE, Some(&lines), &lines), "{edit:?}: another place or file");
        }
    });
}

#[test]
fn paragraphs_made_before_the_rest_of_an_edited_line_is_read_are_taken_over() {
    const MADE: usize = 40;
    let setup = format!(
        "\\input plain\n\nFirst words.\n\n\\def\\following{{{}}}\\def\\look{{\\futurelet\\next\\following}}\n\
         \\look and one more.",
        "Some words.\\par ".repeat(MADE)
    );
    with_deep_stack(move || {
        let after = |edit| edit_before_similar_paragraphs(&setup, edit, "", "", None);
        let unread = after(("one more", "another"));
        assert!(unread.segments_taken_over >= MADE - 1, "all but the first: {unread:?}");
        let added_line = after(("one more.", "one more.\n"));
        assert!(added_line.segments_taken_over >= MADE - 1, "the next line has moved: {added_line:?}");
        let read = after(("\\look and", "\\look or"));
        assert!(read.steps_run >= unread.steps_run + 2 * MADE as u64, "what they start with has changed: {read:?}");
    });
}

#[test]
fn a_warning_that_shows_the_line_being_read_shows_an_edit_of_the_rest_of_it() {
    const SETUP: &str = "First words.\n\n\\count201=1 \\tracingnesting=2 \\def\\following{Some words.\\par \
         Some words.\\endgroup\\par Some words.\\par}\\def\\look{\\futurelet\\next\\following}%\n\
         \\begingroup\\input ends ";
    const ENDS: &str = "Some words.\n\n\\look and one more.\n";
    with_deep_stack(|| {
        let edited = ENDS.replace("one more", "another");
        let plain = Some(format("pdfetex.ini", "pdftex"));
        edit_beside_similar_paragraphs(
            SETUP,
            ("\\count201=1", "\\count201=1"),
            "",
            SHOWN_LAST,
            plain,
            &[("ends.tex", Some(ENDS), &edited)],
        );
    });
}

/// Edits the preamble of a document again and again, and compares each re-run with a run
/// from the start. The commands of the packages after the edit are nearly all there are.
#[test]
fn packages_after_an_edit_in_the_preamble_are_taken_over() {
    let document = format!("\\documentclass{{article}}\n{PREAMBLE}{BODY}");
    edits_of_a_preamble_take_packages_over(BTreeMap::from([("main.tex".into(), document)]), "main.tex");
}

#[test]
fn packages_after_an_edit_in_a_preamble_with_a_file_of_its_own_are_taken_over() {
    let document = format!("\\documentclass{{article}}\n\\input{{settings}}\n{BODY}");
    let files = BTreeMap::from([("main.tex".into(), document), ("settings.tex".into(), PREAMBLE.into())]);
    edits_of_a_preamble_take_packages_over(files, "settings.tex");
}

const PREAMBLE: &str = "\\newlength\\wide\\settowidth\\wide{wide}\n\\newcommand\\first{one}\n\\usepackage{amsmath}\n\
     % A comment.\n\\newcommand\\second{two}\n\\usepackage{xcolor}\n\\usepackage{graphicx}\n\
     \\newcommand\\third{three}\n";
const BODY: &str = "\\begin{document}\nThe \\first, the \\second and the \\third.\n\n\
     \\begin{equation}\\text{\\color{red}Red}\\end{equation}\n\\end{document}\n";

fn edits_of_a_preamble_take_packages_over(files: BTreeMap<String, String>, edited: &'static str) {
    const EDITS: [(&str, &str); 9] = [
        ("{one}", "{another}"),
        ("{two}\n", "{two}\n\\newcommand\\further{an added line}\n"),
        ("% A comment.\n", ""),
        ("{two}", "{\\further}"),
        ("\\newcommand\\first", "\n\\newcommand\\unused{}\\newcommand\\first"),
        ("{three}", "{\\textbf{three}}"),
        ("{another}\n", "{another}%\n"),
        ("\\newcommand\\unused{}", ""),
        ("{\\further}\n", "{\\further}\n\n"),
    ];
    with_deep_stack(move || {
        let mut case = Case {
            name: "main",
            files,
            edited: edited.into(),
            paragraphs: Vec::new(),
            section: LATEX_SECTION,
            format: Some(format("pdflatex.ini", "pdflatex")),
            records_provenance: true,
            comes_and_goes: None,
            output_directory: "",
        };
        let places_in_preamble = |e: &Engine| -> Vec<u64> {
            e.places_to_visit.iter().filter(|p| !p.typeset_anything()).map(EngineCheckpoint::steps).collect()
        };
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded(&case.first_line()).unwrap();
        let steps_of_whole_run = e.steps;
        for (old, new) in EDITS {
            let text = case.files.get_mut(edited).unwrap();
            let at = text.find(old).unwrap();
            e.fs.apply_edit(edited, at..at + old.len(), new.as_bytes()).unwrap();
            text.replace_range(at..at + old.len(), new);
            let report = e.rerun_recorded(&mut rec, &[edited.to_string()]);
            assert!(4 * report.steps_run < steps_of_whole_run, "{old:?} to {new:?}: {report:?}");
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let provenance = e.describe_provenance(&rec.out.provenance);
            let problems = differences(&expected, &rec.out, &e.span_table(), &provenance);
            assert!(problems.is_empty(), "{old:?} to {new:?} ({report:?}): {problems:?}");
            let mut fresh = case.engine();
            fresh.run_recorded(&case.first_line()).unwrap();
            let (places, expected) = (places_in_preamble(&e), places_in_preamble(&fresh));
            let reached = if report.cut_off.is_some() { places.len() } else { expected.len() };
            assert_eq!(places, expected[..reached], "{old:?} to {new:?}: {report:?}");
        }
    });
}

#[test]
fn paragraphs_that_load_fonts_are_taken_over_after_the_same_fonts() {
    const SETUP: &str = "\\input plain\n\nFirst words.\n\n\\dimen202=5pt \\count201=1 More words.";
    const LOADED_BEFORE: &str = "\\font\\new=cmr7 ";
    const NEW: &str = "\\advance\\dimen202 by 1sp \\font\\new=cmr7 at \\dimen202 \\hyphenchar\\new=-1 \\new ";
    let after = |edit, command: &'static str| {
        with_deep_stack(move || edit_before_similar_paragraphs(SETUP, edit, command, SHOWN_LAST, None))
    };
    for command in [LOADED_BEFORE, NEW] {
        let report = after(("\\count201=1", "\\count201=2"), command);
        assert!(report.segments_taken_over > SIMILAR_PARAGRAPHS / 2, "{command}: {report:?}");
        let report = after(("\\count201=1", "\\font\\another=cmr5 at 6pt"), command);
        assert!(report.segments_taken_over < SIMILAR_PARAGRAPHS / 2, "{command} after another font: {report:?}");
    }
}

/// The edit adds a line to the paragraph before the one that starts with these commands.
#[test]
fn a_paragraph_depends_on_the_length_of_the_one_before_it_only_if_it_asks() {
    let taken_over_before = |commands: &str| {
        let setup = format!("\\input plain\n\nFirst words.\n\n\\count201=1 More words.\n\n{commands}");
        with_deep_stack(move || {
            let edit = ("\\count201=1 More", "\\count201=2 More\\hfil\\penalty-10000 ");
            let inner = "\\advance\\count202 by 1 ";
            edit_beside_similar_paragraphs(&setup, edit, "", SHOWN_LAST, None, &[("inner.tex", Some(inner), inner)])
        })
        .segments_taken_over
    };
    assert_eq!(taken_over_before("\\message{\\the\\prevgraf}") + 1, taken_over_before("\\message{Any number}"));
    let after_files = "\\input inner \\input inner ";
    let asking_after_files = format!("{after_files}\\message{{\\the\\prevgraf}}");
    assert_eq!(taken_over_before(&asking_after_files) + 1, taken_over_before(after_files));
}

/// `\\count201` keeps the runs apart, so that every paragraph is taken over or run again.
#[test]
fn line_numbers_of_a_text_that_a_paragraph_begins_do_not_depend_on_lines_before_it() {
    const SETUP: &str = "\\input plain\n\nFirst words.\n\n\\count201=1 More words.";
    const ADDED_LINE: (&str, &str) = ("\\count201=1", "\\count201=2\n");
    let after = |command: &'static str, inner: &'static str| {
        with_deep_stack(move || {
            edit_beside_similar_paragraphs(
                SETUP,
                ADDED_LINE,
                command,
                SHOWN_LAST,
                None,
                &[("inner.tex", Some(inner), inner)],
            )
        })
    };
    let taken_over = [
        ("\\input inner ", "\\message{\\the\\inputlineno}\n\\edef\\stored{\\the\\inputlineno}\\message{\\stored}\n"),
        ("\\input inner ", "%\n\\setbox1=\\hbox to 1pt{wide}\n"),
    ];
    for (command, inner) in taken_over {
        let report = after(command, inner);
        assert!(report.segments_taken_over > SIMILAR_PARAGRAPHS / 2, "{command}, {inner}: {report:?}");
    }
    let run_again = [
        ("\\input inner \\message{\\the\\inputlineno}", "Words.\n"),
        ("\\edef\\stored{\\the\\inputlineno}\\input inner ", "\\message{\\stored}\n"),
        ("\\setbox1=\\hbox to 1pt\\bgroup\\input inner ", "\\showgroups wide\\egroup\n"),
    ];
    for (command, inner) in run_again {
        let report = after(command, inner);
        assert!(report.segments_taken_over < SIMILAR_PARAGRAPHS / 2, "{command}, {inner}: {report:?}");
    }
}

/// The groups and conditionals that are open keep the lines on which they began, some in
/// a file that begins after them or has ended since.
#[test]
fn lines_of_groups_that_a_text_leaves_open_are_kept() {
    const SETUP: &str = "First words.\n\n\\count201=1 More words.";
    const BEGINS_WITHIN: &str = "\\par\\begingroup\\iftrue \\input inner \\par\\showgroups\\showifs ";
    const BEGINS_BEFORE: &str = "\\input inner \\par\\showgroups\\showifs ";
    with_deep_stack(|| {
        for (command, inner) in [
            (BEGINS_BEFORE, "%\n%\n\\begingroup\n"),
            (BEGINS_BEFORE, "%\n%\n\\iftrue\n"),
            (BEGINS_WITHIN, "%\n%\n\\begingroup\n\\iftrue\n"),
            (BEGINS_WITHIN, "%\n\\fi\n\\endgroup\n\\begingroup\n\\iftrue\n\\begingroup\n"),
        ] {
            let others = [("inner.tex", Some(inner), inner)];
            let plain = Some(format("pdfetex.ini", "pdftex"));
            edit_beside_similar_paragraphs(
                SETUP,
                ("\\count201=1", "\\count201=2\n"),
                command,
                SHOWN_LAST,
                plain,
                &others,
            );
        }
    });
}

#[test]
fn another_text_in_a_written_file_counts_only_if_it_is_read_later() {
    const SETUP: &str = "\\input plain\n\nFirst words.\n\n\\immediate\\openout3=notes \
         \\immediate\\write3{A note.}\\immediate\\closeout3 ";
    let after = |command| {
        with_deep_stack(move || edit_before_similar_paragraphs(SETUP, ("A note.", "Two notes."), command, "", None))
    };
    let report = after("");
    assert!(report.cut_off.is_some_and(|mark| mark < 5), "{report:?}");
    let report = after("\\advance\\count202 by 1 \\ifnum\\count202=50 \\input notes \\fi ");
    assert!(report.cut_off.is_none_or(|mark| mark >= 50), "the text is read: {report:?}");
}

#[test]
fn a_file_written_to_an_output_directory_and_read_later_keeps_a_rerun_from_stopping() {
    let words = "Some words that fill a paragraph of this document. ".repeat(6);
    let filler = format!("{words}\n\n").repeat(30);
    let text = format!(
        "\\input plain\n\n\\immediate\\openout3=notes \\immediate\\write3{{A note.}}{filler}\
         \\immediate\\closeout3 {filler}\\input notes.tex \\bye\n"
    );
    let edited = text.replace("A note.", "Two notes.");
    let engine = |text: &str| {
        let mut fs = FileSystem::new(work_dir());
        fs.set_output_directory("out");
        fs.add_overlay("notebook.tex".into(), text.as_bytes().into());
        let mut e = Engine::new(fs);
        e.interaction = Interaction::Nonstop;
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        e
    };
    let (mut fresh, mut e) = (engine(&edited), engine(&text));
    let expected = fresh.run_recorded("notebook").unwrap().out;
    let mut rec = e.run_recorded("notebook").unwrap();
    let at = text.find("A note.").unwrap();
    e.fs.apply_edit("notebook.tex", at..at + "A note.".len(), b"Two notes.").unwrap();
    let report = e.rerun_recorded(&mut rec, &["notebook.tex".to_string()]);
    assert!(report.restored.is_some(), "{report:?}");
    let differing = first_differing_page(&expected.pages, &fresh.span_table(), &rec.out.pages, &e.span_table());
    assert_eq!(differing, None, "{report:?}");
}

#[test]
fn pages_keep_the_opacities_that_the_end_of_the_document_defines() {
    const SETUP: &str = "\\pdfoutput=1 Opening words.\n\n\\def\\half{.5}\\pdfobj reserveobjnum \\count200=\\pdflastobj \
        \\edef\\next{\\pdfpageresources{/ExtGState \\the\\count200 \\space 0 R}}\\next \
        \\def\\bye{\\par\\vfill\\eject \\immediate\\pdfobj useobjnum\\count200 {<</half<</ca \\half>>>>}\\end}\n\n\
        First words.\n\n Second words.";
    const TRANSPARENT: &str = "\\pdfliteral{q /half gs 0 0 m 9 9 l S Q}";
    with_deep_stack(|| {
        let plain = format("pdfetex.ini", "pdftex");
        let after = |edit| edit_before_similar_paragraphs(SETUP, edit, TRANSPARENT, "", Some(plain.clone()));
        let report = after(("First", "The first"));
        assert!(report.cut_off.is_some(), "{report:?}");
        after(("half{.5}", "half{.25}"));
        after(("First words.", "\\pdfobj{<<>>}"));
    });
}

/// Text that needs more than one amount of stretch, none of them that of other `n`.
fn narrow_lines(n: usize) -> String {
    let words = ["an", "example", "of", "text", "which", "fills", "several", "narrow", "lines", "unevenly"];
    let text: Vec<&str> = (0..60).map(|i| words[(i * (n + 1) + i * i / (n + 2)) % words.len()]).collect();
    format!("{}.\n\n", text.join(" "))
}

fn boxed_narrow_lines(command: &str, n: usize) -> String {
    format!("{command}\\leavevmode\\vbox to99pt{{{}\\vss}}\n\n", narrow_lines(n))
}

/// Edits a document whose paragraphs are `boxed_narrow_lines` and checks the re-run
/// against a run from scratch. `edit` gives what to replace, and by what.
fn edit_stretched_lines(output: &str, command: &str, edit: (&str, &str)) -> RerunReport {
    let paragraphs: String = (0..80).map(|n| boxed_narrow_lines(command, n)).collect();
    let text = format!(
        "{output}\\input plain\n\\parindent=0pt \\hsize=200pt \\tolerance=9999 \\emergencystretch=9pt \
         \\pdfadjustspacing=2 \\pdffontexpand\\tenrm 100 100 1 autoexpand\n\nFirst words.\n\n{paragraphs}\\bye\n"
    );
    let mut case = Case {
        name: "stretched",
        files: BTreeMap::from([("stretched.tex".into(), text.clone())]),
        edited: "stretched.tex".into(),
        paragraphs: Vec::new(),
        section: PLAIN_SECTION,
        format: None,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    };
    let mut e = case.engine();
    e.enable_display(FontStore::new());
    e.fix_mark_spacing(1);
    let mut rec = e.run_recorded("stretched").unwrap();
    let at = text.find(edit.0).unwrap();
    e.fs.apply_edit("stretched.tex", at..at + edit.0.len(), edit.1.as_bytes()).unwrap();
    case.files.insert("stretched.tex".into(), text.replacen(edit.0, edit.1, 1));
    let report = e.rerun_recorded(&mut rec, &["stretched.tex".to_string()]);
    let (expected, _) = fresh_outputs(&case, store_of(&mut e));
    let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
    assert!(problems.is_empty(), "{command} after {edit:?} ({report:?}): {problems:?}");
    report
}

/// Edits of paragraphs with `command` after which some stretched fonts are made earlier,
/// later or not at all, each with what it does.
fn edits_of_stretched_lines(command: &str) -> [(&'static str, String, String); 3] {
    let [first, second] = [1, 2].map(|n| boxed_narrow_lines(command, n));
    [
        ("text deleted", narrow_lines(1), String::new()),
        ("text replaced", narrow_lines(1), narrow_lines(1000)),
        ("paragraphs exchanged", [&*first, &second].concat(), [second, first].concat()),
    ]
}

#[test]
fn stretched_fonts_made_earlier_or_later_do_not_keep_a_rerun_from_stopping() {
    with_deep_stack(|| {
        for (kind, old, new) in edits_of_stretched_lines("") {
            let report = edit_stretched_lines("\\pdfoutput=1 ", "", (&old, &new));
            assert!(report.cut_off.is_some_and(|mark| mark < 20), "{kind}: {report:?}");
        }
    });
}

#[test]
fn paragraphs_are_taken_over_whichever_stretched_fonts_there_are() {
    with_deep_stack(|| {
        let edit = ("First words.", &*["\\count201=7 ", &narrow_lines(1000)].concat());
        let report = edit_stretched_lines("\\pdfoutput=1 ", "", edit);
        assert!(report.cut_off.is_none() && report.segments_taken_over > 40, "{report:?}");
    });
}

#[test]
fn an_edit_that_changes_the_order_of_fonts_changes_what_shows_it() {
    const COMMANDS: [&str; 7] = [
        "",
        "\\message{[\\pdffontname\\tenbf]}",
        "\\font\\more=cmr9 at 9.5pt \\message{[\\pdffontname\\more]}",
        "\\ifnum\\count203=40 \\hyphenchar\\tenrm=-1 \\fi\\advance\\count203 by 1 ",
        "\\ifnum\\count203=40 \\font\\again=cmr10 \\pdffontexpand\\again 90 90 1 autoexpand \\again\\fi \
         \\advance\\count203 by 1 ",
        "\\ifnum\\count203=40 \\fontdimen30\\tenrm=1pt \\fi\\advance\\count203 by 1 ",
        "\\pdfmovechars=1 ",
    ];
    with_deep_stack(|| {
        for output in ["", "\\pdfoutput=1 "] {
            for command in COMMANDS {
                for (_, old, new) in edits_of_stretched_lines(command) {
                    edit_stretched_lines(output, command, (&old, &new));
                }
            }
        }
    });
}

#[test]
fn paragraphs_with_links_and_destinations_are_taken_over() {
    const SETUP: &str = "\\pdfoutput=1 Opening words.\n\n\\count201=1 First words.";
    const LINK: &str = "\\pdfstartlink goto name{here}a link\\pdfendlink ";
    const DESTINATION: &str = "\\global\\advance\\count202 by 1 \\pdfdest name{p\\the\\count202} xyz ";
    const LAST_LINK: &str = "\\ifnum\\count202=50 \\immediate\\write16{\\the\\pdflastlink}\\fi ";
    with_deep_stack(|| {
        let plain = format("pdfetex.ini", "pdftex");
        let after =
            |edit, command: &str| edit_before_similar_paragraphs(SETUP, edit, command, SHOWN_LAST, Some(plain.clone()));
        let unrelated = ("\\count201=1", "\\count201=2");
        for command in [LINK.to_string(), DESTINATION.to_string(), [DESTINATION, LINK, LAST_LINK].concat()] {
            let report = after(unrelated, &command);
            assert!(report.segments_taken_over > SIMILAR_PARAGRAPHS / 2, "{command}: {report:?}");
        }
        let another_link = ("First words.", LINK);
        let report = after(another_link, &[LINK, "\\count203=\\count201 "].concat());
        assert!(report.segments_taken_over < SIMILAR_PARAGRAPHS / 2, "the links have other numbers: {report:?}");
        after(another_link, &[DESTINATION, LINK, LAST_LINK].concat());
        let made_before = ("First words.", "\\pdfdest name{p40} xyz \\count201=3 ");
        let report = after(made_before, DESTINATION);
        assert!(report.segments_taken_over > SIMILAR_PARAGRAPHS / 2, "one destination is a duplicate: {report:?}");
    });
}

#[test]
fn paragraphs_that_make_raw_objects_are_taken_over_if_their_numbers_are_the_same() {
    const SETUP: &str = "\\pdfoutput=1 Opening words.\n\n\\count201=1 \\pdfobj reserveobjnum First words.";
    const OBJECT: &str = "\\pdfobj{[1]}\\count202=\\pdflastobj ";
    const RESERVED: &str =
        "\\pdfobj reserveobjnum \\count202=\\pdflastobj \\pdfobj{[2]}\\pdfobj useobjnum\\count202{[3]}";
    const SHOWN: &str = "\\ifnum\\count203=30 \\message{\\the\\pdflastobj}\\fi \\global\\advance\\count203 by 1 ";
    with_deep_stack(|| {
        let plain = format("pdfetex.ini", "pdftex");
        let after =
            |edit, command: &str| edit_before_similar_paragraphs(SETUP, edit, command, SHOWN_LAST, Some(plain.clone()));
        let unrelated = ("\\count201=1", "\\count201=2");
        for command in [OBJECT.to_string(), RESERVED.to_string(), [SHOWN, RESERVED].concat()] {
            let report = after(unrelated, &command);
            assert!(report.segments_taken_over > SIMILAR_PARAGRAPHS / 2, "{command}: {report:?}");
        }
        let report = after(("First words.", OBJECT), &[OBJECT, SHOWN].concat());
        assert!(report.segments_taken_over < SIMILAR_PARAGRAPHS / 2, "the objects have other numbers: {report:?}");
    });
}

fn last_page_lines(pages: &[Arc<fastex_display::Page>], spans: &SpanTable) -> Vec<u32> {
    let last = pages.last().expect("pages");
    last.items.iter().filter_map(|i| spans.get(i.span?)).map(|s| s.line).collect()
}

fn insert_a_line(text_before_bye: &str) -> (RerunReport, Vec<String>) {
    let text_before_bye = text_before_bye.to_string();
    with_deep_stack(move || {
        let g = docs::plain_document(60, 5);
        let end = g.text.rfind("\\bye").unwrap();
        let mut text = g.text.clone();
        text.insert_str(end, &text_before_bye);
        let at = g.paragraph_starts[20] + g.text[g.paragraph_starts[20]..].find('\n').unwrap();
        let mut case = Case {
            name: "lines",
            files: BTreeMap::from([("lines.tex".into(), text.clone())]),
            edited: "lines.tex".into(),
            paragraphs: Vec::new(),
            section: PLAIN_SECTION,
            format: None,
            records_provenance: true,
            comes_and_goes: None,
            output_directory: "",
        };
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded("lines").unwrap();
        let lines_before = last_page_lines(&rec.out.pages, &e.span_table());
        let inserted = "\nan inserted source line";
        e.fs.apply_edit("lines.tex", at..at, inserted.as_bytes()).unwrap();
        text.insert_str(at, inserted);
        case.files.insert("lines.tex".into(), text);
        let report = e.rerun_recorded(&mut rec, &["lines.tex".to_string()]);
        let (expected, _) = fresh_outputs(&case, store_of(&mut e));
        let lines_after = last_page_lines(&rec.out.pages, &e.span_table());
        if report.cut_off.is_some() {
            assert!(!lines_before.is_empty(), "the last page's items know their source lines");
            let shifted: Vec<u32> = lines_before.iter().map(|l| l + 1).collect();
            assert_eq!(lines_after, shifted, "the reused last page's items point one line further down");
        }
        (report, differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance)))
    })
}

#[test]
fn a_shifted_line_number_cuts_off_only_when_nothing_later_reads_one() {
    let (report, problems) = insert_a_line("");
    assert!(problems.is_empty(), "{problems:?}");
    assert!(report.cut_off.is_some(), "with no line number read later the re-run converges: {report:?}");
    for reader in ["\\message{[\\the\\inputlineno]}\n", "\\undefined\n"] {
        let (report, problems) = insert_a_line(reader);
        assert!(problems.is_empty(), "{reader}: {problems:?}");
        assert!(report.cut_off.is_none() && report.blocked.line_numbers_read_later > 0, "{reader}: {report:?}");
    }
}

#[test]
fn a_stored_line_number_is_not_taken_over_after_a_cut_off_that_moved_its_line() {
    with_deep_stack(|| {
        let mut document = docs::plain_document(60, 5);
        let starts = document.paragraph_starts.clone();
        document.text.insert_str(document.text.rfind("\\bye").unwrap(), "\\message{\\the\\count77}");
        document.text.insert_str(starts[20], "\\edef\\where{\\the\\inputlineno}");
        let mut case = generated("stored", document, PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded(&case.first_line()).unwrap();
        let mut edit = |at: usize, inserted: &str| {
            case.files.get_mut(&case.edited).unwrap().insert_str(at, inserted);
            e.fs.apply_edit(&case.edited, at..at, inserted.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, std::slice::from_ref(&case.edited));
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let problems =
                differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
            assert!(problems.is_empty(), "inserted {inserted:?}: {}", problems.join("\n"));
            report
        };
        let shown = starts[30] + "\\edef\\where{\\the\\inputlineno}".len();
        let (line, change) = ("%\n", "\\count77=1 ");
        assert!(edit(starts[5], line).cut_off.is_some());
        let report = edit(starts[10] + line.len(), change);
        assert!(report.cut_off.is_none() && report.segments_taken_over > 0, "{report:?}");
        edit(shown + line.len() + change.len(), "\\message{\\where}\\where\\par ");
    });
}

fn box_warnings(log: &[u8]) -> usize {
    text(log).lines().filter(|l| ["Overfull", "Underfull", "Tight", "Loose"].iter().any(|w| l.starts_with(w))).count()
}

#[test]
fn line_numbers_in_box_warnings_are_corrected_where_a_rerun_stops() {
    with_deep_stack(|| {
        let mut case = reported_chapters("chap1.tex");
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded(&case.first_line()).unwrap();
        assert!(box_warnings(&rec.out.log) > 20, "{}", text(&rec.out.log));
        let line = "%\n";
        let main_text = case.files["chapters.tex"].find("\\input chap1").unwrap();
        let (early, late) = (case.paragraphs[4], case.paragraphs[12]);
        let edits = [
            ("chap1.tex", late..late, line),
            ("chap1.tex", early..early, line),
            ("chapters.tex", main_text..main_text, line),
            ("chap1.tex", early..early + line.len(), ""),
            ("chap1.tex", early..early, "%\n%\n"),
        ];
        for (i, (file, range, new)) in edits.into_iter().enumerate() {
            case.files.get_mut(file).unwrap().replace_range(range.clone(), new);
            e.fs.apply_edit(file, range, new.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, &[file.to_string()]);
            assert!(report.cut_off.is_some() && report.marks_taken <= 10, "edit {}: {report:?}", i + 1);
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let problems =
                differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
            assert!(problems.is_empty(), "edit {}: {}", i + 1, problems.join("\n"));
            if i % 2 == 1 {
                let end = std::iter::repeat_with(|| e.catch_up(&mut rec)).find(|step| *step != CatchUp::Advanced);
                assert_eq!(end, Some(CatchUp::Finished { agrees: true }), "edit {}", i + 1);
            }
        }
    });
}

#[test]
fn a_line_number_in_a_box_warning_that_gets_another_digit_keeps_a_rerun_from_stopping() {
    with_deep_stack(|| {
        let mut document = docs::plain_document(60, 5);
        let warning = document.paragraph_starts[40];
        let lines_before = document.text[..warning].matches('\n').count();
        let missing = [98, 998].into_iter().find(|&n| n >= lines_before).unwrap() - lines_before;
        document.text.insert_str(warning, &format!("{}{}", "%\n".repeat(missing), REPORTED[0]));
        let mut case = generated("digits", document, PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded(&case.first_line()).unwrap();
        let at = case.paragraphs[10];
        for (range, new, stops_before) in
            [(at..at, "An added line\n", false), (at..at + 14, "", false), (at..at, "x", true)]
        {
            case.files.get_mut(&case.edited).unwrap().replace_range(range.clone(), new);
            e.fs.apply_edit(&case.edited, range, new.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, std::slice::from_ref(&case.edited));
            assert_eq!(report.blocked.line_numbers_printed_later == 0, stops_before, "{report:?}");
            assert!(report.cut_off.is_some(), "{report:?}");
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let problems =
                differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
            assert!(problems.is_empty(), "{}", problems.join("\n"));
        }
    });
}

#[test]
fn an_edit_before_an_earlier_one_cuts_off_within_a_few_marks() {
    let reports = with_deep_stack(|| {
        let mut case = generated("earlier", docs::plain_document(90, 7), PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded("earlier").unwrap();
        let mut reports = Vec::new();
        for paragraph in [70, 50, 30, 10] {
            let mut text = case.files["earlier.tex"].clone();
            let at = case.paragraphs[paragraph];
            let word = at + text[at..].find(' ').unwrap();
            e.fs.apply_edit("earlier.tex", word..word, b" inserted").unwrap();
            text.insert_str(word, " inserted");
            case.files.insert("earlier.tex".into(), text);
            let report = e.rerun_recorded(&mut rec, &["earlier.tex".to_string()]);
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let problems =
                differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
            assert!(problems.is_empty(), "after the edit in paragraph {paragraph}: {problems:?}");
            reports.push((paragraph, report));
        }
        reports
    });
    for (paragraph, report) in reports {
        assert!(
            report.cut_off.is_some() && report.marks_taken <= 10,
            "a word inserted in paragraph {paragraph} stops within ten paragraph ends, not at the previous edit twenty \
             paragraphs later: {report:?}"
        );
    }
}

#[test]
fn the_record_after_a_cut_off_can_be_spelt_out_where_it_names_a_font_loaded_later() {
    with_deep_stack(|| {
        let g = docs::plain_document(60, 5);
        let mut case = generated("fonts", g, PLAIN_SECTION, None);
        let (edited, loads) = (case.paragraphs[10], case.paragraphs[40]);
        let text = case.files.get_mut("fonts.tex").unwrap();
        text.insert_str(loads, "\\font\\late=cmr7 scaled 1234 \\edef\\naming{\\the\\late}\n");
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        let mut rec = e.run_recorded("fonts").unwrap();
        let fonts = e.st.font_count();
        let inserted = "Words ";
        e.fs.apply_edit("fonts.tex", edited..edited, inserted.as_bytes()).unwrap();
        case.files.get_mut("fonts.tex").unwrap().insert_str(edited, inserted);
        let report = e.rerun_recorded(&mut rec, &["fonts.tex".to_string()]);
        assert!(report.cut_off.is_some() && e.st.font_count() < fonts, "the font is loaded later: {report:?}");

        let defined = rec.out.provenance.record.entries().find_map(|entry| match entry {
            Event::Define { name, meaning, .. } if e.cs_text(CsId(name)) == "naming" => Some(meaning),
            _ => None,
        });
        let meaning = e.prov.meaning_of(defined.expect("the definition is recorded")).clone();
        assert_eq!(e.recorded_meaning_text(&meaning, 1000), "macro:->\\late ");

        let (expected, _) = fresh_outputs(&case, store_of(&mut e));
        let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{problems:?}");
    });
}

#[test]
fn typing_right_behind_a_command_that_fills_a_box_cuts_off() {
    with_deep_stack(|| {
        let mut document = docs::plain_document(60, 5);
        let (first, last) = (document.paragraph_starts[10], document.paragraph_starts[50]);
        document.text.insert_str(last, "\\box200\n");
        document.text.insert_str(first, "\\*Behind the command. ");
        document.text.insert_str(document.paragraph_starts[0], "\\def\\*{\\setbox200\\hbox{kept}}\n");
        let mut case = generated("behind", document, PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded(&case.first_line()).unwrap();
        let text = case.files.get_mut(&case.edited).unwrap();
        let at = text.find("Behind").unwrap();
        text.insert(at, 'x');
        e.fs.apply_edit(&case.edited, at..at, b"x").unwrap();
        let report = e.rerun_recorded(&mut rec, std::slice::from_ref(&case.edited));
        assert!(report.cut_off.is_some() && report.marks_taken < 15, "{report:?}");
        let (expected, _) = fresh_outputs(&case, store_of(&mut e));
        let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{problems:?}");
    });
}

#[test]
fn source_positions_follow_an_edit_after_a_restart_that_came_after_other_edits() {
    with_deep_stack(|| {
        let mut case = generated("restarted", docs::plain_document(60, 5), PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        let start = e.checkpoint();
        let mut rec = e.run_recorded("restarted").unwrap();
        let at = case.paragraphs[10];
        for edit in 0..4 {
            if edit == 2 {
                e.restart_with(&start, case.file_system()).unwrap();
                rec = e.run_recorded("restarted").unwrap();
            }
            let inserted = "An inserted line\n";
            e.fs.apply_edit("restarted.tex", at..at, inserted.as_bytes()).unwrap();
            case.files.get_mut("restarted.tex").unwrap().insert_str(at, inserted);
            let report = e.rerun_recorded(&mut rec, &["restarted.tex".to_string()]);
            assert!(report.restored.is_some(), "{report:?}");
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let problems =
                differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
            assert!(problems.is_empty(), "after edit {edit}: {problems:?}");
        }
    });
}

/// The paragraph ends at which a run of `text` that marks one in `spacing` has its marks,
/// and how many it saw.
fn marked_paragraph_ends(text: String, format: Option<Rc<Format>>, spacing: u32) -> (Vec<u64>, u64) {
    let mut e = generated("marked", Generated { text, paragraph_starts: Vec::new() }, "", format).engine();
    e.fix_mark_spacing(spacing);
    let rec = e.run_recorded("marked").unwrap();
    assert_eq!(e.paragraph_pause_spacing, spacing, "the spacing is fixed");
    (rec.marks.iter().map(|m| m.paragraph_end).collect(), e.paragraph_ends_seen)
}

#[test]
fn a_run_can_pause_after_each_paragraph_of_latex() {
    with_deep_stack(|| {
        let article = |before: &str| {
            let body = "A paragraph of plain text.\n\n".repeat(50);
            format!("\\documentclass{{article}}\n{before}\\begin{{document}}\n{body}\\end{{document}}\n")
        };
        let latex = format("pdflatex.ini", "pdflatex");
        for before in ["", "\\AddToHook{para/after}{\\relax\\empty}\n"] {
            let (marks, seen) = marked_paragraph_ends(article(before), Some(latex.clone()), 1);
            assert!(seen >= 50, "{seen} paragraph ends seen with {before:?}");
            assert_eq!(marks.len() as u64, seen, "every one of them has a mark");
        }
    });
}

#[test]
fn marks_are_spread_over_paragraphs_of_equal_length() {
    with_deep_stack(|| {
        for length in 1..40 {
            let paragraph = format!("{}\n\n", "a".repeat(length));
            let text = format!("\\input plain\n{}\\bye\n", paragraph.repeat(1000));
            let (marks, _) = marked_paragraph_ends(text, None, 8);
            let gap = marks.windows(2).map(|m| m[1] - m[0]).max().unwrap();
            assert!(gap < 100, "{gap} paragraphs of {length} letters without a mark");
        }
    });
}

#[test]
fn reading_a_document_again_after_each_edit_adds_no_source_positions_it_had() {
    with_deep_stack(|| {
        let mut case = generated("reread", docs::plain_document(100, 5), PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded(&case.first_line()).unwrap();
        let positions = e.spans.len();
        let at = case.paragraphs[10];
        let edits = 40;
        for i in 0..edits {
            let (range, letter) = if i % 2 == 0 { (at..at, "x") } else { (at..at + 1, "") };
            case.files.get_mut(&case.edited).unwrap().replace_range(range.clone(), letter);
            e.fs.apply_edit(&case.edited, range, letter.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, std::slice::from_ref(&case.edited));
            assert!(report.cut_off.is_some(), "edit {i} ran the whole document: {report:?}");
            while e.catch_up(&mut rec) == CatchUp::Advanced {}
        }
        let added = e.spans.len() - positions;
        assert!(added <= edits, "{added} positions added to {positions} by {edits} edits of one letter");
        let (expected, _) = fresh_outputs(&case, store_of(&mut e));
        let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    });
}

#[test]
fn a_macro_that_ends_a_formula_does_not_count_as_called_in_the_next() {
    with_deep_stack(|| {
        let text =
            "\\input plain\n\\def\\switch{$\\hskip20pt\\relax}\n$\\switch\\par\n\\switch\n99$\n\n\\end\n".to_string();
        let at = text.find("99").unwrap();
        let mut case = generated("switch", Generated { text, paragraph_starts: vec![at] }, PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded("switch").unwrap();
        case.files.get_mut(&case.edited).unwrap().replace_range(at..at + 2, "7");
        e.fs.apply_edit(&case.edited, at..at + 2, b"7").unwrap();
        let report = e.rerun_recorded(&mut rec, std::slice::from_ref(&case.edited));
        assert!(report.restored.is_some(), "{report:?}");
        let (expected, _) = fresh_outputs(&case, store_of(&mut e));
        let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    });
}

/// Puts `inserted`, which logs `message`, before a paragraph that a re-run takes over, and
/// checks that catching up after a later edit agrees with what that re-run recorded.
fn catch_up_after_taking_over(inserted: &'static str, message: &'static str) {
    with_deep_stack(move || {
        let mut document = docs::plain_document(60, 5);
        let (first, later) = (document.paragraph_starts[10], document.paragraph_starts[40]);
        document.text.insert_str(document.text.rfind("\\bye").unwrap(), "\\message{\\the\\count77}");
        document.text.insert_str(later, inserted);
        let mut case = generated("warned", document, PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded(&case.first_line()).unwrap();
        assert_eq!(text(&rec.out.log).matches(message).count(), 1);
        let mut edit = |e: &mut Engine, rec: &mut Recorded, inserted: &str| {
            case.files.get_mut(&case.edited).unwrap().insert_str(first, inserted);
            e.fs.apply_edit(&case.edited, first..first, inserted.as_bytes()).unwrap();
            e.rerun_recorded(rec, std::slice::from_ref(&case.edited))
        };
        let report = edit(&mut e, &mut rec, "\\count77=1 ");
        assert!(report.cut_off.is_none() && report.segments_taken_over > 0, "{report:?}");
        let report = edit(&mut e, &mut rec, "x");
        assert!(report.cut_off.is_some(), "{report:?}");
        let end = std::iter::repeat_with(|| e.catch_up(&mut rec)).find(|step| *step != CatchUp::Advanced);
        assert_eq!(end, Some(CatchUp::Finished { agrees: true }));
    });
}

#[test]
fn catching_up_agrees_with_a_rerun_that_took_the_first_warning_over() {
    catch_up_after_taking_over("\\setbox1\\hbox to 1pt{wide}", "Overfull");
}

#[test]
fn catching_up_agrees_with_a_rerun_that_took_over_the_paragraph_after_an_error() {
    catch_up_after_taking_over("\\undefined\\vfill\\eject\n", "Undefined control sequence");
}

#[test]
fn an_interrupted_catch_up_leaves_the_record_for_the_next_edit() {
    with_deep_stack(|| {
        let mut case = generated("idle", docs::plain_document(60, 5), PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        let flag = Arc::new(AtomicBool::new(false));
        e.set_interrupt(flag.clone());
        let mut rec = e.run_recorded("idle").unwrap();
        let at = case.paragraphs[10];
        let mut insert = |e: &mut Engine, rec: &mut Recorded, inserted: &str| {
            e.fs.apply_edit("idle.tex", at..at, inserted.as_bytes()).unwrap();
            case.files.get_mut("idle.tex").unwrap().insert_str(at, inserted);
            e.rerun_recorded(rec, &["idle.tex".to_string()])
        };
        let first = insert(&mut e, &mut rec, "% a comment\n");
        assert!(first.cut_off.is_some(), "{first:?}");
        flag.store(true, Ordering::Relaxed);
        while rec.has_idle_work() {
            let step = e.catch_up(&mut rec);
            assert!(matches!(step, CatchUp::Advanced | CatchUp::Idle), "{step:?}");
        }
        flag.store(false, Ordering::Relaxed);
        let second = insert(&mut e, &mut rec, "An inserted line\n");
        assert!(second.restored.is_some(), "{second:?}");
        let (expected, store) = fresh_outputs(&case, store_of(&mut e));
        put_store(&mut e, store);
        let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{problems:?}");
    });
}

#[test]
fn a_recording_held_up_between_commands_is_that_of_a_run_in_one_go() {
    check_held_up_recording(|| generated("held", docs::plain_document(60, 5), PLAIN_SECTION, None));
    check_held_up_recording(|| linked_chapters(format("pdfetex.ini", "pdftex")).renamed("held", ""));
}

/// Holds a recording up at every seventh command, and then edits the document.
fn check_held_up_recording(make: fn() -> Case) {
    with_deep_stack(move || {
        let mut case = make();
        let engine = || {
            let mut e = case.engine();
            e.enable_display(FontStore::new());
            e.fix_mark_spacing(1);
            e
        };
        let mut in_one_go = engine();
        let expected = in_one_go.run_recorded("held").unwrap();

        let mut e = engine();
        e.set_pause_request(Some(StopRequest::AfterCommands(0)));
        let mut commands_run = Vec::new();
        let mut recording = e.start_recording("held");
        let mut rec = loop {
            recording = match recording {
                Recording::HeldUp(held_up) => {
                    commands_run.push(e.steps);
                    e.set_pause_request(Some(StopRequest::AfterCommands(e.steps + 7)));
                    e.go_on_recording(held_up)
                }
                Recording::Finished(rec) => break rec,
                Recording::Interrupted => panic!("nobody interrupted the run"),
            };
        };
        assert_eq!(commands_run[0], 0, "it stops before the first command");
        assert!(commands_run.windows(2).all(|w| w[1] == w[0] + 7), "{commands_run:?}");
        assert_eq!(e.steps, in_one_go.steps);
        assert_eq!(commands_run.len() as u64, e.steps.div_ceil(7));
        assert_eq!(rec.marks.len(), expected.marks.len());
        assert!(rec.marks.iter().zip(&expected.marks).all(|(a, b)| a.state == b.state && a.position == b.position));
        let (fresh, store) = fresh_outputs(&case, store_of(&mut e));
        put_store(&mut e, store);
        let problems = differences(&fresh, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{problems:?}");

        e.set_pause_request(None);
        let (at, words) = (case.paragraphs[case.paragraphs.len() / 2], "A few more words. ");
        e.fs.apply_edit("held.tex", at..at, words.as_bytes()).unwrap();
        case.files.get_mut("held.tex").unwrap().insert_str(at, words);
        let report = e.rerun_recorded(&mut rec, &["held.tex".to_string()]);
        assert!(report.segments_taken_over > 0, "{report:?}");
        let (fresh, _) = fresh_outputs(&case, store_of(&mut e));
        let problems = differences(&fresh, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{report:?}: {problems:?}");
    });
}

/// The first re-run reads a new version of a file the run has read to its end. When an
/// edit interrupts it, the marks it took before the edit still hold.
#[test]
fn a_rerun_goes_on_from_one_interrupted_after_it_read_a_replaced_file() {
    with_deep_stack(|| {
        let mut case = generated("reads", docs::plain_document(120, 21), PLAIN_SECTION, None);
        let text = case.files.get_mut("reads.tex").unwrap();
        text.insert_str(case.paragraphs[1], "\\input last \n\n");
        let edit_at = text[case.paragraphs[100]..].find("\n\n").unwrap() + case.paragraphs[100] + 2;
        text.insert_str(text.rfind("\\bye").unwrap(), "\\message{\\pages}");
        case.files.insert("last.tex".into(), "\\def\\pages{2}".into());
        let changed = ["last.tex".to_string(), "reads.tex".to_string()];
        let interrupted_after = |commands: Option<u64>| {
            let mut e = case.engine();
            e.enable_display(FontStore::new());
            e.fix_mark_spacing(1);
            let mut rec = e.run_recorded("reads").unwrap();
            e.fs.replace_base("last.tex", b"\\def\\pages{3}".as_slice().into());
            if let Some(commands) = commands {
                e.set_interrupt(StopRequest::AfterCommands(commands));
            }
            let report = e.rerun_recorded(&mut rec, &changed[..1]);
            e.interrupt = None;
            (e, rec, report)
        };
        let (e, _, whole) = interrupted_after(None);
        let commands = whole.steps_run + whole.steps_taken_over;
        for tenths in 1..10 {
            let (mut e, mut rec, first) = interrupted_after(Some(e.steps - commands * tenths / 10));
            assert!(first.restored.is_some() && first.interrupted, "{first:?}");
            e.fs.apply_edit("reads.tex", edit_at..edit_at, b"An edit. ").unwrap();
            let marks = rec.interrupted.as_ref().map_or(0, |earlier| earlier.marks.len());
            let second = e.rerun_recorded(&mut rec, &changed);
            assert!(marks > 2, "{first:?}");
            assert!(second.restored > first.restored, "{marks} marks were taken, but {second:?} uses none");
            let mut files = case.files.clone();
            files.insert("last.tex".into(), "\\def\\pages{3}".into());
            files.get_mut("reads.tex").unwrap().insert_str(edit_at, "An edit. ");
            let edited = case.edited.clone();
            let now = Case {
                name: "reads",
                files,
                edited,
                paragraphs: Vec::new(),
                section: case.section,
                format: None,
                records_provenance: true,
                comes_and_goes: None,
                output_directory: "",
            };
            let (expected, _) = fresh_outputs(&now, store_of(&mut e));
            let record = e.describe_provenance(&rec.out.provenance);
            let problems = differences(&expected, &rec.out, &e.span_table(), &record);
            assert!(problems.is_empty(), "{problems:?}");
        }
    });
}

#[test]
fn an_interrupted_run_says_so_after_the_flag_is_cleared() {
    let stopped = with_deep_stack(|| {
        let mut e = generated("stopped", docs::plain_document(5, 5), PLAIN_SECTION, None).engine();
        let flag = Arc::new(AtomicBool::new(true));
        e.set_interrupt(flag.clone());
        let stopped = e.start_run("stopped");
        flag.store(false, Ordering::Relaxed);
        stopped
    });
    assert_eq!(stopped, Err(Stop::Interrupted));
}

#[test]
fn a_run_whose_interrupt_is_due_goes_on_for_the_work_it_is_allowed() {
    with_deep_stack(|| {
        let case = generated("allowed", docs::plain_document(60, 5), PLAIN_SECTION, None);
        let run = |interrupt: u64, allowed: Option<(u64, bool)>| {
            let mut e = case.engine();
            e.set_interrupt(StopRequest::AfterCommands(interrupt));
            if let Some((work, revoked)) = allowed {
                e.set_reprieve(work, Arc::new(AtomicBool::new(revoked)));
            }
            let ended = e.run_recorded("allowed").is_some();
            (ended, e.work())
        };
        let (ended, whole) = run(u64::MAX, None);
        assert!(ended);
        let (ended, due) = run(100, None);
        assert!(!ended && due < whole / 10, "{due} of {whole}");
        assert_eq!(run(100, Some((whole / 2, false))), (false, due + whole / 2));
        assert_eq!(run(100, Some((whole / 2, true))), (false, due));
        assert_eq!(run(100, Some((whole - due / 2, false))), (true, whole), "a run longer than the work allowed");
    });
}

fn insert_a_comment_line_before_an_environment(closing: &str) -> RerunReport {
    let closing = closing.to_string();
    with_deep_stack(move || {
        let latex = format("pdflatex.ini", "pdflatex");
        let g = docs::latex_document(40, 3);
        let end = g.text.rfind("\\end{document}").unwrap();
        let mut text = g.text.clone();
        text.insert_str(end, &closing);
        let at = g.paragraph_starts[5];
        let mut case = Case {
            name: "envlines",
            files: BTreeMap::from([("envlines.tex".into(), text.clone())]),
            edited: "envlines.tex".into(),
            paragraphs: Vec::new(),
            section: LATEX_SECTION,
            format: Some(latex),
            records_provenance: true,
            comes_and_goes: None,
            output_directory: "",
        };
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        let mut rec = e.run_recorded("envlines").unwrap();
        let inserted = "% An inserted comment line.\n";
        e.fs.apply_edit("envlines.tex", at..at, inserted.as_bytes()).unwrap();
        text.insert_str(at, inserted);
        case.files.insert("envlines.tex".into(), text);
        let report = e.rerun_recorded(&mut rec, &["envlines.tex".to_string()]);
        let (expected, _) = fresh_outputs(&case, store_of(&mut e));
        let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{closing}: {problems:?}");
        report
    })
}

#[test]
fn a_line_number_a_latex_environment_stores_is_read_only_when_used() {
    let unused = insert_a_comment_line_before_an_environment("\\begin{center}A centred closing line.\\end{center}\n\n");
    assert!(
        unused.cut_off.is_some(),
        "\\begin stores \\inputlineno in \\@currenvline, which nothing later uses: {unused:?}"
    );
    let used = insert_a_comment_line_before_an_environment(
        "\\begin{center}A centred closing line.\\makeatletter\\typeout{\\@currenvline}\\makeatother\\end{center}\n\n",
    );
    assert!(
        used.blocked.line_numbers_read_later > 0 && used.cut_off.is_none_or(|o| o > unused.cut_off.unwrap()),
        "\\typeout prints \\@currenvline, whose line number has moved, so the re-run goes past it: {used:?}"
    );
}

/// Lengthens a paragraph in the third chapter of `linked_chapters`, whose last words are
/// `ending`, so that a later one with two links goes to the next page.
fn report_after_links_move_to_another_page(ending: &'static str) -> RerunReport {
    let line = "Paragraph 4 goes on for so long that its lines fill a part of the page, which others share. ".repeat(4);
    report_after_words_more(line, ending)
}

/// Adds `line` to a paragraph in the third chapter of `linked_chapters`, whose last words
/// are `ending`, and checks the re-run against a run from scratch.
fn report_after_words_more(line: String, ending: &'static str) -> RerunReport {
    with_deep_stack(move || {
        let mut case = linked_chapters(format("pdfetex.ini", "pdftex"));
        let text = case.files.get_mut("links.tex").unwrap();
        text.insert_str(text.rfind("\\bye").unwrap(), ending);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded("links").unwrap();
        let at = case.paragraphs[2 * LINKED_PARAGRAPHS + 5];
        e.fs.apply_edit("links.tex", at..at, line.as_bytes()).unwrap();
        case.files.get_mut("links.tex").unwrap().insert_str(at, &line);
        let report = e.rerun_recorded(&mut rec, &["links.tex".to_string()]);
        let (expected, store) = fresh_outputs(&case, store_of(&mut e));
        put_store(&mut e, store);
        let problems = differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
        assert!(problems.is_empty(), "{report:?}: {problems:?}");
        let end = std::iter::repeat_with(|| e.catch_up(&mut rec)).find(|step| *step != CatchUp::Advanced);
        assert!(matches!(end, Some(CatchUp::Finished { agrees: true } | CatchUp::Idle)), "{end:?}");
        report
    })
}

#[test]
fn links_that_move_to_another_page_do_not_keep_a_rerun_from_stopping_at_the_next_chapter() {
    let report = report_after_links_move_to_another_page("");
    assert!(report.cut_off.is_some(), "{report:?}");
    assert!(report.marks_taken < 2 * LINKED_PARAGRAPHS, "it went through more than two chapters: {report:?}");
}

#[test]
fn a_character_that_is_new_to_its_font_does_not_keep_a_rerun_from_stopping() {
    let report = report_after_words_more("What? ".to_string(), "");
    assert!(report.cut_off.is_some(), "{report:?}");
    assert!(report.marks_taken < 2 * LINKED_PARAGRAPHS, "it went through more than two chapters: {report:?}");
}

#[test]
fn an_object_number_that_is_shown_later_is_that_of_a_run_from_scratch() {
    let unseen = report_after_links_move_to_another_page("\\immediate\\write16{Page 3 is object \\pdfpageref3.}");
    assert!(unseen.cut_off.is_some(), "the number of page 3 is the same: {unseen:?}");
    let ending = "\\count1=1 \\loop\\immediate\\write16{Page \\the\\count1\\space is object \\pdfpageref\\count1.}\
                  \\ifnum\\count1<20 \\advance\\count1 by 1 \\repeat";
    let seen = report_after_links_move_to_another_page(ending);
    assert!(seen.cut_off.is_none() && seen.blocked.pdf_objects_used_later > 0, "{seen:?}");
}

fn check_interrupted_reruns(make: fn() -> Case) {
    const FIRST: &str = "\\section{Typed while the build ran}\n\n";
    let failures = with_deep_stack(move || {
        let mut failures = Vec::new();
        let mut taken_over = 0;
        let (start, commands) = {
            let case = make();
            let mut e = case.engine();
            e.enable_display(FontStore::new());
            e.fix_mark_spacing(1);
            let mut rec = e.run_recorded("interrupted").unwrap();
            let at = case.paragraphs[60];
            e.fs.apply_edit("interrupted.tex", at..at, FIRST.as_bytes()).unwrap();
            let whole = e.rerun_recorded(&mut rec, &["interrupted.tex".to_string()]);
            let commands = whole.steps_run + whole.steps_taken_over;
            (e.steps - commands, commands)
        };
        for tenths in [1, 3, 5, 7, 9] {
            let mut case = make();
            let mut e = case.engine();
            e.enable_display(FontStore::new());
            e.fix_mark_spacing(1);
            let mut rec = e.run_recorded("interrupted").unwrap();
            let mut text = case.files["interrupted.tex"].clone();
            let edit = |e: &mut Engine, text: &mut String, paragraph: usize, words: &str| {
                let at = case.paragraphs[paragraph];
                e.fs.apply_edit("interrupted.tex", at..at, words.as_bytes()).unwrap();
                text.insert_str(at, words);
            };
            edit(&mut e, &mut text, 60, FIRST);
            e.set_interrupt(StopRequest::AfterCommands(start + commands * tenths / 10));
            let first = e.rerun_recorded(&mut rec, &["interrupted.tex".to_string()]);
            e.interrupt = None;
            assert!(first.interrupted, "{first:?}");
            try_out_between_edits(&mut e, &rec, &mut SplitMix::new(7), 20).unwrap();
            edit(&mut e, &mut text, 90, "And then some more. ");
            let second = e.rerun_recorded(&mut rec, &["interrupted.tex".to_string()]);
            case.files.insert("interrupted.tex".into(), text);
            case.paragraphs.clear();
            let (expected, _) = fresh_outputs(&case, store_of(&mut e));
            let problems =
                differences(&expected, &rec.out, &e.span_table(), &e.describe_provenance(&rec.out.provenance));
            taken_over += second.segments_taken_over;
            if !problems.is_empty() || second.restored <= first.restored {
                failures
                    .push(format!("interrupted after {tenths} tenths ({first:?}), then ({second:?}): {problems:?}"));
            }
        }
        assert!(taken_over > 0, "re-runs after an interruption take segments over");
        failures
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_state_after_material_taken_over_is_the_one_after_running_it() {
    const MATERIAL: &[(&str, &str)] = &[
        ("an alignment", "\\halign{#&#\\cr one&two\\cr \\omit three&four\\cr}"),
        ("a paragraph after an error", "\\undefined\\setbox0\\hbox{x}A paragraph.\\par"),
        ("an object written at once", "\\immediate\\pdfobj{[0]}A paragraph.\\par"),
        ("a form written at once", "\\setbox1\\hbox{x}\\immediate\\pdfxform1 A paragraph.\\par"),
        ("an annotation", "\\pdfannot width 1cm{/Subtype/Text}A paragraph.\\par"),
        ("an overfull box", "\\setbox0\\hbox to 1pt{an overfull box}A paragraph.\\par"),
        ("a trace", "\\tracingparagraphs=1 A paragraph.\\par\\tracingparagraphs=0 "),
        (
            "a split box",
            "\\savingvdiscards=1 \\setbox1\\vbox{\\hbox{a}\\vskip3pt\\hbox{b}}\\setbox2\\vsplit1 to 5pt A paragraph.\\par",
        ),
        ("a match", "\\setbox0\\hbox{\\number\\pdfmatch{a}{ab}}A paragraph.\\par"),
        ("a display", "A paragraph $$x+y$$ and more.\\par"),
        ("a literal", "\\pdfliteral{1 0 0 rg}A paragraph.\\par"),
        ("a colour stack", "\\pdfcolorstack0 push{1 0 0 rg}A paragraph.\\pdfcolorstack0 pop\\par"),
        ("a link", "A \\pdfstartlink goto name{x} link\\pdfendlink{} in a paragraph.\\par"),
        ("a destination", "\\pdfdest name{x} xyz A paragraph.\\par"),
        ("a saved position", "A paragraph\\pdfsavepos.\\par"),
        ("a language", "\\language=1 A paragraph.\\language=0 \\par"),
        ("scanned tokens", "\\scantokens{A paragraph.}\\par"),
        ("a shape", "\\parshape 1 1cm 5cm A paragraph.\\par"),
        ("an adjustment", "A \\vadjust{\\kern1pt}paragraph.\\par"),
        ("a mark", "\\mark{x}A paragraph.\\par"),
        ("an insertion", "A paragraph\\footnote*{A note.}.\\par"),
        ("text from right to left", "\\TeXXeTstate=1 A \\beginL paragraph\\endL.\\par"),
        ("a reserved object", "\\pdfobj reserveobjnum A paragraph.\\par"),
        ("a form", "\\setbox1\\hbox{x}\\pdfxform1 A paragraph.\\par"),
        ("a font", "\\font\\another=cmr5 \\another A paragraph.\\par\\tenrm "),
        ("a random number", "\\setbox0\\hbox{\\pdfuniformdeviate 5 }A paragraph.\\par"),
        (
            "a box put back by a group",
            "\\setbox1\\hbox{x}\\begingroup\\setbox1\\hbox{y}A paragraph.\\par A paragraph.\\par\\endgroup\\copy1 A paragraph.\\par",
        ),
        ("a token after a group", "\\begingroup\\aftergroup\\relax A paragraph.\\par\\endgroup"),
        ("a character's Unicode value", "\\pdfglyphtounicode{A}{0041}A paragraph.\\par"),
        ("a character's margin", "\\rpcode\\tenrm`x=5 A paragraph.\\par"),
        ("spaces between words", "\\pdfinterwordspaceon A paragraph.\\par"),
        ("an outline entry", "\\pdfoutline goto name{x}{y}A paragraph.\\par"),
        ("a document's information", "\\pdfinfo{/Title(x)}A paragraph.\\par"),
    ];
    let failures = with_deep_stack(|| {
        let format = format("pdfetex.ini", "pdftex");
        let mut failures = Vec::new();
        for (kind, material) in MATERIAL {
            let paragraph = "Some words that fill a paragraph of this document. ".repeat(6) + "\\par\n";
            let before = paragraph.clone();
            let mut text = format!(
                "{before}{paragraph}{paragraph}{material}\n{}\\message{{\\the\\count200}}\\bye\n",
                paragraph.repeat(4)
            );
            let mut case = Case {
                name: "material",
                files: BTreeMap::from([("material.tex".into(), text.clone())]),
                edited: "material.tex".into(),
                paragraphs: Vec::new(),
                section: PLAIN_SECTION,
                format: Some(format.clone()),
                records_provenance: true,
                comes_and_goes: None,
                output_directory: "",
            };
            let mut e = case.engine();
            e.enable_display(FontStore::new());
            e.fix_mark_spacing(1);
            let mut rec = e.run_recorded("material").unwrap();
            let mut edit = |rec: &mut Recorded, insert: &str| {
                e.fs.apply_edit("material.tex", before.len()..before.len(), insert.as_bytes()).unwrap();
                let report = e.rerun_recorded(rec, &["material.tex".to_string()]);
                text.insert_str(before.len(), insert);
                case.files.insert("material.tex".into(), text.clone());
                let (expected, store) = fresh_outputs(&case, store_of(&mut e));
                put_store(&mut e, store);
                let record = e.describe_provenance(&rec.out.provenance);
                (report, differences(&expected, &rec.out, &e.span_table(), &record))
            };
            let (changing_all_states, problems) = edit(&mut rec, "\\global\\count200=7 ");
            assert!(changing_all_states.cut_off.is_none() && changing_all_states.segments_taken_over > 0, "{kind}");
            failures.extend(problems.into_iter().map(|p| format!("{kind}, taken over: {p}")));
            let (changing_none, problems) = edit(&mut rec, "\\relax ");
            assert!(changing_none.cut_off.is_some(), "{kind}: {changing_none:?}");
            failures.extend(problems.into_iter().map(|p| format!("{kind}, cut off: {p}")));
            loop {
                match e.catch_up(&mut rec) {
                    CatchUp::Advanced => {}
                    CatchUp::Idle | CatchUp::Finished { agrees: true } => break,
                    other => {
                        failures.push(format!("{kind}: catching up {other:?}"));
                        break;
                    }
                }
            }
        }
        failures
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_re_run_is_not_cut_off_while_it_holds_equal_material_from_another_place() {
    let words = "Some words that fill a paragraph of this document. ".repeat(6);
    let paragraph = format!("{words}\\par\n");
    let either = |text: &str| format!(" {text}%\n\\else\n{text}%\n\\fi\n");
    let (few, many) = (paragraph.repeat(4), paragraph.repeat(24));
    let edits = [
        ("a paragraph", "\\ifnum1=".to_string(), "1", "2", either("The same words.\\par") + &many, true),
        ("a paragraph of a file", "\\input ".to_string(), "one", "two", format!(".tmp \n{many}"), true),
        ("a word", format!("{words}A "), "word", "wo%\nrd", format!(" here.\\par\n{many}"), true),
        ("a footnote", format!("{words}\\footnote*{{A "), "note", "no%\nte", format!(".}}\\par\n{many}"), true),
        (
            "a box in a register",
            "\\ifnum1=".to_string(),
            "1",
            "2",
            either("\\setbox1\\hbox{boxed}") + &few + "\\box1 " + &many,
            true,
        ),
        (
            "a box saved by a group",
            "\\ifnum1=".to_string(),
            "1",
            "2",
            either("\\setbox1\\hbox{boxed}") + "\\begingroup\\setbox1\\hbox{x}" + &few + "\\endgroup\\box1 " + &many,
            true,
        ),
        (
            "a form",
            "\\ifnum1=".to_string(),
            "1",
            "2",
            either("\\setbox1\\hbox{boxed}\\pdfxform1 ") + &few + "\\pdfrefxform\\pdflastxform " + &many,
            true,
        ),
        (
            "the call that reads a file",
            "\\def\\reads#1{\\input #1 Words after the file.\\par}\\ifnum1=".to_string(),
            "1",
            "2",
            either("\\reads{long.tmp}") + &many,
            true,
        ),
    ];
    let failures = with_deep_stack(move || {
        let format = format("pdfetex.ini", "pdftex");
        let mut failures = Vec::new();
        for (kind, before, old, new, after, is_shipped) in edits {
            let before = format!("{paragraph}{before}");
            let mut case = Case {
                name: "places",
                files: BTreeMap::from([
                    ("places.tex".into(), format!("{before}{old}{after}\\bye\n")),
                    ("one.tmp".into(), "The words of a file.\\par\n".into()),
                    ("two.tmp".into(), "The words of a file.\\par\n".into()),
                    ("long.tmp".into(), few.clone()),
                ]),
                edited: "places.tex".into(),
                paragraphs: Vec::new(),
                section: PLAIN_SECTION,
                format: Some(format.clone()),
                records_provenance: true,
                comes_and_goes: None,
                output_directory: "",
            };
            let mut e = case.engine();
            e.enable_display(FontStore::new());
            e.fix_mark_spacing(1);
            let mut rec = e.run_recorded("places").unwrap();
            e.fs.apply_edit("places.tex", before.len()..before.len() + old.len(), new.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, &["places.tex".to_string()]);
            case.files.insert("places.tex".into(), format!("{before}{new}{after}\\bye\n"));
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let record = e.describe_provenance(&rec.out.provenance);
            let problems = differences(&expected, &rec.out, &e.span_table(), &record);
            if !problems.is_empty() || report.cut_off.is_some() != is_shipped {
                failures.push(format!("{kind}: {problems:?}, {report:?}"));
            }
        }
        failures
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn an_engine_started_again_follows_the_edits_of_its_new_texts() {
    let problems = with_deep_stack(|| {
        let mut case = generated("again", docs::plain_document(60, 5), PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let start = e.checkpoint();
        let mut problems = Vec::new();
        for run in 1..=2 {
            let mut rec = e.run_recorded(&case.first_line()).unwrap();
            let text = case.files.get_mut(&case.edited).unwrap();
            let at = case.paragraphs[20] + text[case.paragraphs[20]..].find('\n').unwrap();
            let inserted = "\nan inserted source line";
            text.insert_str(at, inserted);
            e.fs.apply_edit(&case.edited, at..at, inserted.as_bytes()).unwrap();
            let report = e.rerun_recorded(&mut rec, std::slice::from_ref(&case.edited));
            assert!(report.cut_off.is_some(), "run {run}: {report:?}");
            let (expected, store) = fresh_outputs(&case, store_of(&mut e));
            put_store(&mut e, store);
            let record = e.describe_provenance(&rec.out.provenance);
            problems.push(differences(&expected, &rec.out, &e.span_table(), &record));
            e.restart_with(&start, case.file_system()).unwrap();
        }
        problems
    });
    assert_eq!(problems, [Vec::<String>::new(), Vec::new()]);
}

#[test]
fn a_rerun_after_an_interrupted_one_equals_a_build_from_scratch() {
    check_interrupted_reruns(|| generated("interrupted", docs::plain_document(120, 21), PLAIN_SECTION, None));
    check_interrupted_reruns(|| {
        let latex = format("pdflatex.ini", "pdflatex");
        generated("interrupted", docs::latex_document(120, 21), LATEX_SECTION, Some(latex))
    });
    check_interrupted_reruns(|| {
        linked_chapters(format("pdfetex.ini", "pdftex")).renamed("interrupted", "\\def\\section#1{#1}")
    });
}

/// Those of `locations` that `segments` say are written or left alone before they are read.
fn not_read_before_written(segments: &[Segment], locations: impl Iterator<Item = Loc>) -> Vec<Loc> {
    let mut waiting: BTreeMap<u32, Vec<Loc>> = BTreeMap::new();
    for loc in locations {
        if !matches!(loc, Loc::IntPar(code) if reads::always_read(code as u32)) {
            waiting.entry(reads::index(loc) as u32).or_default().push(loc);
        }
    }
    let mut written = Vec::new();
    for s in segments {
        s.reads().for_each(|i| drop(waiting.remove(&i)));
        for w in &s.effect.writes {
            if let Some(alike) = waiting.get_mut(&(reads::index(w.loc) as u32))
                && let Some(i) = alike.iter().position(|&loc| loc == w.loc)
            {
                written.push(alike.swap_remove(i));
            }
        }
    }
    written.extend(waiting.into_values().flatten());
    written
}

/// Another value for `loc` than `now`, chosen so that an error or other output follows from
/// using it, or `None` where the engine finds further locations by the value.
fn conspicuous_value(e: &mut Engine, loc: Loc, now: &Value) -> Option<Value> {
    const AMOUNT: i32 = 1_234_567;
    let char_code = |code: i32| Some(Value::Int(code));
    match (loc, now) {
        (Loc::FontParams(_) | Loc::FontExpansion(..), _) => None,
        (Loc::Cat(_), _) => char_code(Cmd::INVALID_CHAR.0 as i32),
        (Loc::Lc(_) | Loc::Uc(_), _) => char_code('x' as i32),
        (Loc::Sf(_), _) => char_code(1_234),
        (Loc::Math(_), _) => char_code(0x0171),
        (Loc::Del(_), _) => char_code(0x12_3456),
        (Loc::CurFont | Loc::MathFont(_), Value::Int(font)) => Some(Value::Int(i32::from(*font == 0))),
        (_, Value::Int(v)) => Some(Value::Int(v.wrapping_add(AMOUNT))),
        (_, Value::Glue(g)) => Some(Value::Glue(Glue { width: g.width + AMOUNT, stretch: AMOUNT, ..*g }.anonymous())),
        (_, Value::Meaning(_)) => Some(Value::Meaning(Meaning::Simple(Cmd::END_CS_NAME, 0))),
        (_, Value::Toks(_)) => Some(Value::Toks(Some(TokList::new(vec![Token::cs(e.cs.multi("endcsname"))])))),
        (_, Value::Box(None)) => {
            Some(Value::Box(Some(Rc::new(BoxNode::new(BoxKind::H, AMOUNT, AMOUNT, AMOUNT, Vec::new())))))
        }
        (_, Value::Box(Some(_))) => Some(Value::Box(None)),
        (_, Value::Shape(_)) => Some(Value::Shape(Some(ParShape(Rc::from([1, AMOUNT]))))),
        (_, Value::Str(_)) => Some(Value::Str(Rc::from("unread"))),
    }
}

/// Runs on from the mark that has `checkpoint`, with conspicuous values in `locations`, to
/// the end, or for no more commands than the `steps` of the run that gave `expected`, and
/// returns how its output differs.
fn differences_with_other_values(
    e: &mut Engine,
    checkpoint: &EngineCheckpoint,
    locations: &[Loc],
    expected: &Fresh,
    steps: u64,
) -> Vec<String> {
    e.segments.done.clear();
    e.restore(checkpoint).unwrap();
    e.pause_at_paragraph_ends = false;
    e.set_interrupt(StopRequest::AfterCommands(steps + 1));
    for &loc in locations {
        let (now, level) = e.st.held(loc).expect("the location exists");
        if let Some(other) = conspicuous_value(e, loc, &now) {
            e.st.write_value(loc, other, level);
        }
    }
    let run_on = AssertUnwindSafe(|| {
        loop {
            match e.resume() {
                Ok(RunState::Paused) => e.pause_at_step = u64::MAX,
                r => return r,
            }
        }
    });
    match catch_unwind(run_on) {
        Ok(r) => {
            let got = e.run_outputs(r.is_err());
            differences(expected, &got, &e.span_table(), &e.describe_provenance(&got.provenance))
        }
        Err(_) => vec!["the engine panics".to_string()],
    }
}

/// The locations among `locations` whose values show in the output although they were not
/// to be read, each with how it shows.
fn locations_that_show(
    e: &mut Engine,
    checkpoint: &EngineCheckpoint,
    mut locations: Vec<Loc>,
    expected: &Fresh,
    steps: u64,
) -> Vec<(Loc, String)> {
    let mut found = Vec::new();
    loop {
        let mut shows = |count: usize| {
            let problems = differences_with_other_values(e, checkpoint, &locations[..count], expected, steps);
            problems.into_iter().next()
        };
        let Some(mut how) = shows(locations.len()) else { return found };
        assert_eq!(shows(0), None, "running on from a mark gives other output");
        let (mut without, mut with) = (0, locations.len());
        while with - without > 1 {
            let middle = usize::midpoint(without, with);
            match shows(middle) {
                Some(problem) => (with, how) = (middle, problem),
                None => without = middle,
            }
        }
        let culprit = locations[without];
        found.push((culprit, how));
        locations.retain(|&loc| reads::index(loc) != reads::index(culprit));
    }
}

/// Material that reads state, beside the readers of `SHOWN_STATE`.
const FURTHER_READERS: &[&str] = &[
    "\\setbox201\\hbox{\\unused\\ }\\message{\\the\\wd201}",
    "\\accent23 e and\\/ \\discretionary{a}{b}{c}\\char65 \\vrule width 1pt",
    "\\par\\halign{\\hfil#\\tabskip1pt&#\\hfil\\cr one&two\\cr\\noalign{\\vskip1pt}three&four\\cr}",
    "$$\\sum_{i=1}^n{x_i\\over\\sqrt{y}}\\eqno(1)$$",
    "$\\displaystyle\\left({a\\over b}\\right)^2\\mathchoice{a}{b}{c}{d}\\hat x\\mathrel=\\mathinner{\\ldots}$",
    "\\leaders\\hrule\\hskip10pt\\leaders\\hbox{.}\\hskip10pt\\vadjust{\\kern1pt}",
    "\\uppercase{\\message{abc}}\\message{\\string\\relax\\meaning\\bf}\\newlinechar=`\\| \\message{a|b}",
    "\\setbox201\\hbox to 1pt{wide}\\setbox202\\vbox to 1pt{\\hbox{high}\\vskip9pt}\\setbox203\\hbox to 99pt{a b}",
    "\\setbox202\\vbox{\\hbox{a}\\vskip3pt\\hbox{b}}\\setbox203\\vsplit202 to 5pt",
    "\\footnote*{A note.}\\insert253{\\hbox{An insertion.}}",
    "\\message{\\fontname\\unused,\\the\\fontcharwd\\unused`a,\\the\\lastlinefit,\\the\\currentgrouplevel}",
    "\\hsize=90pt \\pretolerance=-1 \\emergencystretch=9pt Hyphenation and justification of narrower paragraphs",
    "\\hangindent10pt \\hangafter1 \\looseness1 \\leftskip1pt \\rightskip1pt \\parfillskip2pt",
    "\\expandafter\\ifx\\csname a name\\endcsname\\relax\\message{\\number\\year}\\fi\\ifhmode\\unskip\\unpenalty\\fi",
    "\\edef\\probe{\\the\\toks200\\noexpand\\bf}\\scantokens{A few more words.}",
    "\\tracingmacros=1 \\tracingcommands=1 \\bf\\tracingcommands=0 \\tracingmacros=0 ",
    "\\message{\\the\\parskip\\the\\baselineskip}\\vskip0pt\\hbox{a box}\\nointerlineskip\\hbox{another}",
    "\\write-1{\\the\\pageno}\\special{x}\\mark{x}\\penalty10 \\parindent1pt",
];

/// Paragraphs that read state of every kind, twice, so that each kind is also read when what
/// follows from it is known already.
fn reading_state() -> Case {
    let words = "Some words that fill a paragraph of this document. ".repeat(4);
    let mut text = format!("\\input plain\n{SHOWN_STATE_SETUP}\n\\openin4=one.tmp\n\n");
    let body = text.len();
    for reader in SHOWN_STATE
        .iter()
        .map(|(_, _, reader)| reader)
        .chain(FURTHER_READERS)
        .cycle()
        .take(2 * (SHOWN_STATE.len() + FURTHER_READERS.len()))
    {
        text.push_str(&format!("{words}{reader} {words}\n\n{words}\n\n"));
    }
    text.push_str("\\bye\n");
    let paragraphs = paragraph_starts_after(&text, body);
    Case {
        name: "reading",
        files: BTreeMap::from([("reading.tex".into(), text)]),
        edited: "reading.tex".into(),
        paragraphs,
        section: PLAIN_SECTION,
        format: None,
        records_provenance: true,
        comes_and_goes: None,
        output_directory: "",
    }
}

/// Nothing but the page builder reads the `\skip` of the insertion class, and only at the
/// first insertion on a page.
#[test]
fn a_rerun_that_breaks_pages_elsewhere_records_what_the_page_builder_reads_now() {
    const INSERTIONS: usize = 20;
    const SETUP: &str = "\\count200=1000 \\dimen200=300pt \\output={\\shipout\\box255 \\setbox200\\box201 }";
    const EDITS: usize = 12;
    let text_after = |edits: usize| {
        let added = "An added paragraph.\n\n".repeat(edits);
        let without = "A paragraph without one.\n\n".repeat(3);
        let body = format!("A paragraph\\insert200{{\\hbox{{x}}}} with an insertion.\n\n{without}").repeat(INSERTIONS);
        (format!("\\input plain\n{SETUP}\n\nOpening words.\n\n{added}"), format!("{body}\\bye\n"))
    };
    let run = |text: String| {
        let mut fs = FileSystem::new(work_dir());
        fs.add_overlay("breaks.tex".into(), Rc::from(text.as_bytes()));
        let mut e = Engine::new(fs);
        e.interaction = Interaction::Batch;
        e.fix_mark_spacing(1);
        let rec = e.run_recorded("breaks").expect("not interrupted");
        (e, rec)
    };
    let marks_before_a_read = |rec: &Recorded| {
        let read_after =
            |first: usize| not_read_before_written(&rec.segments[first..], [Loc::Skip(200)].into_iter()).is_empty();
        rec.marks.iter().map(|m| read_after(m.segments)).collect::<Vec<bool>>()
    };
    with_deep_stack(move || {
        let (before, after) = text_after(0);
        let (mut e, mut rec) = run(format!("{before}{after}"));
        let mut last_reads = Vec::new();
        for edit in 1..=EDITS {
            let (longer, after) = text_after(edit);
            let at = text_after(edit - 1).0.len();
            e.fs.apply_edit("breaks.tex", at..at, &longer.as_bytes()[at..]).unwrap();
            let report = e.rerun_recorded(&mut rec, &["breaks.tex".to_string()]);
            assert!(report.segments_taken_over > INSERTIONS, "{report:?}");
            let (_, fresh) = run(format!("{longer}{after}"));
            let now = marks_before_a_read(&rec);
            assert_eq!(now, marks_before_a_read(&fresh), "after {edit} edits: {report:?}");
            last_reads.push(now.iter().rposition(|&read| read).expect("the last page has an insertion") - edit);
        }
        last_reads.dedup();
        assert!(last_reads.len() > 1, "no edit moved the first insertion of the last page to another paragraph");
    });
}

/// How the output of the documents changes with the values that their records say are not
/// read before they are written.
fn values_that_show_unread(make: impl FnOnce() -> Vec<Case> + Send + 'static) -> Vec<String> {
    const MARKS: usize = 5;
    with_deep_stack(move || {
        let mut failures = Vec::new();
        let mut rng = SplitMix::new(0x9e);
        for case in make() {
            for records_provenance in [true, false] {
                let case = Case { records_provenance, ..case.clone() };
                let mut e = case.engine();
                e.enable_display(FontStore::new());
                e.fix_mark_spacing(1);
                let rec = e.run_recorded(&case.first_line()).expect("not interrupted");
                let steps = e.steps;
                let provenance = e.describe_provenance(&rec.out.provenance);
                let Recorded { marks, segments, out, .. } = rec;
                let expected =
                    Fresh { out, spans: e.span_table(), provenance, files_read: texts_of(&e.fs.reads_since(0)) };
                let mut chosen: Vec<usize> = (0..MARKS).map(|_| rng.below(marks.len() as u64) as usize).collect();
                chosen.sort_unstable();
                for &m in chosen.iter().rev() {
                    let checkpoint = marks[m].checkpoint.as_ref().expect("a run from the start gives each mark one");
                    e.restore(checkpoint).unwrap();
                    let locations = not_read_before_written(&segments[marks[m].segments..], e.st.eqtb.locations());
                    for (loc, how) in locations_that_show(&mut e, checkpoint, locations, &expected, steps) {
                        let name = match loc {
                            Loc::Meaning(cs) => format!("the meaning of {:?}", e.cs.name(cs)),
                            loc => format!("{loc:?}"),
                        };
                        failures.push(format!(
                            "{}, provenance {records_provenance}, mark {m} of {}: {name} shows: {how}",
                            case.name,
                            marks.len()
                        ));
                    }
                }
            }
        }
        failures
    })
}

#[test]
fn no_value_that_a_plain_document_leaves_unread_shows_in_its_output() {
    let failures = values_that_show_unread(|| plain_cases().into_iter().chain([reading_state()]).collect());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn no_value_that_a_document_with_a_tex_live_format_leaves_unread_shows_in_its_output() {
    let failures = values_that_show_unread(pdf_mode_cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn no_version_of_a_text_is_kept_after_the_next_edit() {
    with_deep_stack(|| {
        let mut case = generated("versions", docs::plain_document(60, 5), PLAIN_SECTION, None);
        let mut e = case.engine();
        e.enable_display(FontStore::new());
        e.fix_mark_spacing(1);
        let mut rec = e.run_recorded("versions").unwrap();
        let latest = |e: &Engine| Rc::downgrade(&e.fs.contents("versions.tex").unwrap());
        let mut versions = vec![latest(&e)];
        for (i, paragraph) in [40, 41, 10, 55, 3, 30].into_iter().enumerate() {
            let at = case.paragraphs[paragraph] + i;
            case.files.get_mut("versions.tex").unwrap().insert(at, 'x');
            e.fs.apply_edit("versions.tex", at..at, b"x").unwrap();
            let report = e.rerun_recorded(&mut rec, &["versions.tex".to_string()]);
            assert!(report.cut_off.is_some(), "{report:?}");
            versions.push(latest(&e));
        }
        let kept: Vec<bool> = versions.iter().map(|version| version.upgrade().is_some()).collect();
        assert_eq!(kept, [false, false, false, false, false, false, true]);
    });
}
