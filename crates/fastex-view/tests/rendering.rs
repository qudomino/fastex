use std::path::Path;
use std::process::Command;

const LETTERSPACED: &str = r"\letterspacefont\spaced\tenrm 160
\letterspacefont\tight\tenit -60
\letterspacefont\wide\tenbf 300
\pdfcopyfont\copied\tenrm
\hsize=4in
{\spaced LETTERSPACED CAPITALS and lower case letters} spaced by 160 thousandths of an em.
{\tight Tightened italic text, set closer than usual,} and {\copied text in a copied font}.
{\wide BOLD WIDE} and {\spaced fi fl ff ligatures}.

\pdffontexpand\tenrm 30 20 5 autoexpand
\pdffontexpand\spaced 30 20 5 autoexpand
\pdfadjustspacing=2
\count1=0
\loop\ifnum\count1<6 Expanded text in a paragraph whose lines stretch and shrink
{\spaced with letterspaced words inside} so that both kinds of derived font appear.
\advance\count1 by 1 \repeat
\par
\bye
";

fn with_microtype(corpus: &str, after: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus").join(corpus);
    let text = std::fs::read_to_string(path).unwrap();
    let at = text.find(after).unwrap_or_else(|| panic!("{corpus} has no `{after}`")) + after.len();
    format!("{}\n\\usepackage{{microtype}}{}", &text[..at], &text[at..])
}

struct Row {
    document: String,
    layout: String,
    tolerant_pct: f64,
}

fn rows(output: &str) -> Vec<Row> {
    output
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| document"))
        .map(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            let tolerant = cells[5];
            let pct = tolerant[tolerant.find('(').unwrap() + 1..tolerant.find('%').unwrap()].parse().unwrap();
            Row { document: cells[0].to_string(), layout: cells[2].to_string(), tolerant_pct: pct }
        })
        .collect()
}

/// Draws the one-page documents among `files` with fastex in PDF mode and requires that they match
/// pdftoppm's rendering of pdfTeX's PDF as closely as pages of plain text do: at most
/// 0.5% of the ink outside the comparison's 1px tolerance and, with `check_layout`,
/// every glyph present, named as in the PDF and within 0.1bp of its origin there.
fn assert_renders_like_pdftex(files: &[(&str, String)], check_layout: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for (name, text) in files {
        std::fs::write(root.join(name), text).unwrap();
    }
    let documents: Vec<&str> = files.iter().map(|(name, _)| *name).filter(|name| name.ends_with(".tex")).collect();
    let output = Command::new(env!("CARGO_BIN_EXE_fastex"))
        .arg("compare")
        .arg("--fastex")
        .arg("--work-dir")
        .arg(root.join("work"))
        .args(documents.iter().map(|name| root.join(name)))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "fastex compare failed:\n{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
    eprintln!("{stdout}");
    let rows = rows(&stdout);
    assert_eq!(rows.len(), documents.len(), "one page per document:\n{stdout}");
    for row in &rows {
        assert!(row.tolerant_pct <= 0.5, "{}: {}% of the ink differs", row.document, row.tolerant_pct);
        if !check_layout {
            continue;
        }
        assert_ne!(row.layout, "n/a", "{}: the layout check needs mutool", row.document);
        let layout: Vec<&str> = row.layout.split(", ").collect();
        let (ours, theirs) = layout[0].split_once('/').unwrap();
        assert_eq!(ours, theirs, "{}: glyphs drawn by fastex and in pdfTeX's PDF", row.document);
        assert_eq!(layout[1], "0 names", "{}: glyph names agree with pdfTeX's PDF", row.document);
        let error: f64 = layout[2].parse().unwrap();
        assert!(error <= 0.1, "{}: glyph origins are {error}bp from pdfTeX's", row.document);
    }
}

#[test]
fn fonts_derived_by_expansion_and_letterspacing_render_like_pdftex() {
    let documents = [
        ("microtype-ams.tex", with_microtype("latex-ams.tex", "\\usepackage{amsmath,amssymb,amsthm}")),
        ("microtype-times.tex", with_microtype("times-vf.tex", "\\usepackage{mathptmx}")),
        ("letterspaced.tex", LETTERSPACED.to_string()),
    ];
    assert_renders_like_pdftex(&documents, true);
}

const OUTLINED: &str = r"\documentclass{article}
\usepackage[outline]{contour}
\usepackage{graphicx,xcolor}
\begin{document}
\contourlength{0.2pt}\scalebox{0.8}{\contour[32]{red}{$\uparrow$}} and \contour{blue}{thin outlines}.

\contourlength{1.2pt}{\huge\contour{red}{Outlined text} \color{white}\contour{black}{Hollow text}}

\bigskip
{\Huge \pdfliteral{q 0 0 1 RG 0.6 w 1 Tr}\rlap{Stroked}\pdfliteral{Q}\phantom{Stroked}
\pdfliteral{q 1 0 0 RG 0.5 g 0.8 w 2 Tr}\rlap{Both}\pdfliteral{Q}\phantom{Both}
\pdfliteral{q 3 Tr}\rlap{Invisible}\pdfliteral{Q}\phantom{Invisible}} filled
\end{document}
";

/// The layout is not compared because `mutool trace` lists a glyph that is both filled
/// and stroked twice.
#[test]
fn text_rendering_modes_draw_outlines_like_pdftex() {
    assert_renders_like_pdftex(&[("outlined.tex", OUTLINED.to_string())], false);
}

const LINKS: &str = r"\documentclass{article}
\usepackage[colorlinks=false]{hyperref}
\begin{document}
\section{Links}\label{one}
Section~\ref{one}, page~\pageref{one}, \url{https://example.org/a/path}, and a
reference to \cite{key} in the text.
\href{https://example.org}{A link whose text is so long that it cannot fit on what is left of
its line, and which therefore continues over the next line and then ends on the one after that}.

{\hypersetup{pdfborder={0 0 0}}\url{https://example.org/borderless}}
{\hypersetup{pdfborderstyle={/S/U/W 2}}\url{https://example.org/underlined}}
{\hypersetup{pdfborder={0 0 1.5 [4 2]}}\url{https://example.org/dashed}}
\begin{thebibliography}{9}
\bibitem{key} An entry with \url{https://example.org/entry}.
\end{thebibliography}
\end{document}
";

const HIDDEN_LINKS: &str = r"\documentclass{article}
\usepackage[hidelinks]{hyperref}
\begin{document}
\section{No boxes}\label{one}
Section~\ref{one} and \url{https://example.org}.
\end{document}
";

#[test]
fn link_borders_are_drawn_like_pdftoppm_draws_them() {
    assert_renders_like_pdftex(&[("links.tex", LINKS.to_string()), ("hidden.tex", HIDDEN_LINKS.to_string())], true);
}

const OPACITY: &str = r"\documentclass{article}
\usepackage{tikz,transparent}
\begin{document}
\begin{tikzpicture}[line width=8pt]
  \fill[black!40] (0,0) rectangle (2,1);
  \fill[red,opacity=.3] (1,.5) rectangle (3,1.5);
  \draw[blue,fill=green,draw opacity=.4,fill opacity=.7] (4,0) rectangle (6,1);
  \begin{scope}[opacity=.5,transparency group]
    \draw (7,0) -- (9,1) (7,1) -- (9,0);
    \fill[opacity=.5] (9,0) rectangle (10,1);
  \end{scope}
  \node[fill=black,text=white,opacity=.4,scale=3] at (2,-2) {\bfseries Text $\frac{a}{b}$};
  \shade[left color=black,right color=red,opacity=.3] (6,-3) rectangle (9,-1);
\end{tikzpicture}

Text {\transparent{.3}that is \texttransparent{.8}{hard} to read} and black again, on a line that is
long enough for some ink.
\end{document}
";

#[test]
fn opacity_is_drawn_like_pdftoppm_draws_it() {
    assert_renders_like_pdftex(&[("opacity.tex", OPACITY.to_string())], false);
}

/// A PDF file with one page of 200 by 100 big points that draws nothing on most of it.
fn picture(attributes: &str) -> String {
    let content =
        "1 0 0 RG 4 w 20 10 160 80 re S 0 0 1 rg 50 20 50 30 re f 1 g 100 50 50 30 re f 0 1 0 rg 20 50 30 40 re f";
    format!(
        "%PDF-1.4
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /CropBox [20 10 180 90] /TrimBox [50 20 150 80]
  /Resources << >> /Contents 4 0 R {attributes} >> endobj
4 0 obj << /Length {} >> stream
{content}
endstream endobj
trailer << /Root 1 0 R >>
%%EOF
",
        content.len()
    )
}

const PICTURES: &str = r"\documentclass{article}
\usepackage{graphicx,xcolor}
\setlength\parindent{0pt}
\newcommand\onground[1]{\begingroup\setlength\fboxsep{0pt}\colorbox{black!40}{#1}\endgroup\ }
\begin{document}
\onground{\includegraphics{upright}}
\onground{\includegraphics[pagebox=trimbox]{upright}}

\bigskip
\onground{\includegraphics[scale=.7]{turned}}
\onground{\includegraphics[pagebox=trimbox]{turned}}
\onground{\includegraphics[pagebox=mediabox,scale=.7]{turned}}

\bigskip
\onground{\includegraphics[angle=30,scale=.6]{upright}}
\onground{\includegraphics[viewport=0 0 60 40,clip]{upright}}
\end{document}
";

#[test]
fn included_pdfs_are_drawn_like_pdftoppm_draws_them() {
    let files =
        [("pictures.tex", PICTURES.to_string()), ("upright.pdf", picture("")), ("turned.pdf", picture("/Rotate 90"))];
    assert_renders_like_pdftex(&files, false);
}

/// hyperref sets a link once in colour for the screen and once more in black for paper, on
/// layers of their own.
const LAYERS: &str = r"\documentclass{article}
\usepackage[ocgcolorlinks]{hyperref}
\begin{document}
\section{Layers}\label{one}
Section~\ref{one} and \url{https://example.org/a/path}, which take their colour from a layer.

{\bfseries Some more words for some more ink on this page, which should not depend on how large letters are
placed. Some more words for some more ink on this page, in a second line and in a third one, so that a few
dark pixels at the edges of the picture do not count for much. And that is all.}
\end{document}
";

#[test]
fn layers_that_are_off_are_not_drawn() {
    assert_renders_like_pdftex(&[("layers.tex", LAYERS.to_string())], true);
}

const PATTERNS: &str = r"\documentclass{article}
\usepackage{tikz}
\usetikzlibrary{patterns,patterns.meta}
\begin{document}
\begin{tikzpicture}[line width=2pt]
  \draw[pattern={Lines[angle=45,distance=12pt,line width=4pt]}] (0,0) rectangle (3,2);
  \draw[pattern={Dots[distance=12pt,radius=3pt]},pattern color=blue] (4.5,1) circle[radius=1];
  \fill[pattern={Hatch[angle=30,distance=14pt,line width=3pt,xshift=3pt]},pattern color=black!80,opacity=.8] (6,0) rectangle (9,2);
  \begin{scope}[shift={(1,-3)},rotate=20,scale=1.5]
    \draw[pattern={Stars[points=5,distance=16pt,radius=6pt]},pattern color=red!50!black] (0,0) rectangle (3,1);
  \end{scope}
\end{tikzpicture}

\sbox0{\tikz\fill[pattern={Lines[angle=60,distance=9pt,line width=4pt]}] (0,0) rectangle (4,1);}%
\immediate\pdfxform resources{\the\pdfpageresources}0 \pdfrefxform\pdflastxform\ \pdfrefxform\pdflastxform

{\bfseries Some more words for some more ink on this page, which should not depend on how large letters are
placed. Some more words for some more ink on this page, in a second line and in a third one, so that a few
dark pixels at the edges of the picture do not count for much. And that is all.}
\end{document}
";

#[test]
fn tiling_patterns_are_drawn_like_pdftoppm_draws_them() {
    assert_renders_like_pdftex(&[("patterns.tex", PATTERNS.to_string())], false);
}

const FADINGS: &str = r"\documentclass{article}
\usepackage{tikz}
\usetikzlibrary{fadings}
\begin{tikzfadingfrompicture}[name=letters]
  \node[transparent!20,scale=2] {\bfseries FADING};
\end{tikzfadingfrompicture}
\begin{document}
\begin{tikzpicture}
  \fill[blue!60] (-.5,.4) rectangle (11.5,.6);
  \fill[red,path fading=east] (0,0) rectangle (3,1);
  \fill[red,path fading=circle with fuzzy edge 20 percent] (5,.5) circle[radius=1];
  \fill[path fading=west,fading angle=30] (7,0) rectangle (10,1);
  \begin{scope}[shift={(1,-3)},rotate=15,scale=1.5]
    \fill[path fading=north,fading transform={rotate=45}] (0,0) rectangle (2,1);
    \shade[path fading=letters,left color=blue,right color=black] (3,-.5) rectangle (6,1.5);
  \end{scope}
  \begin{scope}[opacity=.7]
    \path[scope fading=east] (-2,-7) rectangle (8,-4);
    \fill[black!60] (0,-6) rectangle (6,-5) (2,-6.5) rectangle (3,-4.5);
    \node at (3,-5.5) {Words in a scope that fades};
  \end{scope}
\end{tikzpicture}

{\bfseries Some more words for some more ink on this page, which should not depend on how large letters are
placed. Some more words for some more ink on this page, in a second line and in a third one, so that a few
dark pixels at the edges of the picture do not count for much. And that is all.}
\end{document}
";

#[test]
fn fadings_are_drawn_like_pdftoppm_draws_them() {
    assert_renders_like_pdftex(&[("fadings.tex", FADINGS.to_string())], false);
}
