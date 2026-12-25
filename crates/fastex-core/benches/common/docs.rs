use super::SplitMix;
use std::ops::Range;

pub const WORDS: &[&str] = &[
    "the",
    "of",
    "a",
    "state",
    "engine",
    "paragraph",
    "token",
    "list",
    "macro",
    "expansion",
    "is",
    "and",
    "to",
    "in",
    "that",
    "we",
    "for",
    "with",
    "page",
    "box",
    "glue",
    "which",
    "every",
    "document",
    "cache",
    "checkpoint",
    "hash",
    "journal",
    "restore",
    "segment",
    "line",
    "break",
    "font",
    "counter",
    "label",
    "reference",
    "section",
    "figure",
    "brown",
    "quick",
    "lazy",
    "dog",
    "jumps",
    "over",
    "typesetting",
    "hyphenation",
    "measure",
    "kerning",
];

pub struct Generated {
    pub text: String,
    pub paragraph_starts: Vec<usize>,
}

fn words(rng: &mut SplitMix, text: &mut String, n: usize, italic: &str, footnote: Option<&str>) {
    for w in 0..n {
        let word = WORDS[rng.below(WORDS.len() as u64) as usize];
        if rng.below(40) == 0 {
            text.push_str(&italic.replace("WORD", word));
        } else {
            text.push_str(word);
        }
        if let Some(f) = footnote
            && rng.below(300) == 0
        {
            text.push_str(f);
        }
        text.push(if w % 12 == 11 { '\n' } else { ' ' });
    }
}

/// A plain TeX document of numbered sections, with running heads from marks,
/// occasional footnotes, displayed equations and centred lines; about eight
/// paragraphs make a page.
pub fn plain_document(paragraphs: usize, seed: u64) -> Generated {
    let mut rng = SplitMix::new(seed);
    let mut text = String::from(
        "\\input plain\n\\newcount\\secno\n\\def\\section#1{\\global\\advance\\secno by 1 \\bigskip\\mark{\\the\\secno}\
         \\noindent{\\bf\\the\\secno. #1}\\par\\nobreak\\medskip}\n\
         \\headline={\\tenrm Section \\topmark\\hfil}\n\n",
    );
    let mut paragraph_starts = Vec::new();
    for p in 0..paragraphs {
        if p % 12 == 0 {
            text.push_str(&format!("\\section{{Part {}}}\n\n", p / 12 + 1));
        }
        paragraph_starts.push(text.len());
        match rng.below(20) {
            0 => text.push_str("\\centerline{A centred line of the document}\n\n"),
            1 => text.push_str("$$\\sum_{k=1}^n k^2 = {n(n+1)(2n+1)\\over 6}$$\n\n"),
            _ => {}
        }
        let n = rng.range(60, 140);
        words(&mut rng, &mut text, n, "{\\it WORD}", Some("\\footnote*{A footnote about the state hash.}"));
        text.push_str(".\n\n");
    }
    text.push_str("\\bye\n");
    Generated { text, paragraph_starts }
}

/// A LaTeX article of sections with labels and references, lists, numbered
/// equations and footnotes; about six paragraphs make a page.
pub fn latex_document(paragraphs: usize, seed: u64) -> Generated {
    latex_document_with("\\usepackage{amsmath}\n", paragraphs, seed)
}

/// As [`latex_document`], with another preamble.
pub fn latex_document_with(preamble: &str, paragraphs: usize, seed: u64) -> Generated {
    let mut rng = SplitMix::new(seed);
    let mut text = format!("\\documentclass{{article}}\n{preamble}\\begin{{document}}\n\n");
    let mut paragraph_starts = Vec::new();
    for p in 0..paragraphs {
        if p % 10 == 0 {
            let s = p / 10 + 1;
            text.push_str(&format!("\\section{{Part {s}}}\\label{{sec:{s}}}\n\n"));
        }
        paragraph_starts.push(text.len());
        let n = rng.range(60, 140);
        words(&mut rng, &mut text, n, "\\emph{WORD}", Some("\\footnote{A footnote about the state hash.}"));
        match rng.below(12) {
            0 => text.push_str(&format!("as Section~\\ref{{sec:{}}} shows", p / 10 + 1)),
            1 => text.push_str(&format!(
                "\n\\begin{{equation}}\\label{{eq:{p}}}\n  a_{{{p}}} = \\sum_{{k=1}}^{{n}} \\frac{{k}}{{k+1}}\n\\end{{equation}}\nwhich ends here"
            )),
            2 => text.push_str(
                "\n\\begin{itemize}\n\\item a first item of the list\n\\item and a second one\n\\end{itemize}\nafter the list",
            ),
            _ => text.push_str("and so on"),
        }
        text.push_str(".\n\n");
    }
    text.push_str("\\end{document}\n");
    Generated { text, paragraph_starts }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    RetypeWord,
    ChangeWord,
    InsertWords,
    DeleteWord,
    InsertLine,
    InsertParagraph,
    DeleteParagraph,
    InsertSection,
    BreakLinesElsewhere,
    AssignValue,
    SwapParagraphs,
}

const ASSIGNMENTS: [&str; 6] = [
    "\\count200=3 ",
    "\\global\\count200=4 ",
    "\\global\\advance\\count200 by 1 ",
    "\\skip200=2pt ",
    "\\toks200={other}",
    "\\def\\normal{the other size}",
];

pub const EDIT_KINDS: [EditKind; 11] = [
    EditKind::RetypeWord,
    EditKind::ChangeWord,
    EditKind::InsertWords,
    EditKind::DeleteWord,
    EditKind::InsertLine,
    EditKind::InsertParagraph,
    EditKind::DeleteParagraph,
    EditKind::InsertSection,
    EditKind::BreakLinesElsewhere,
    EditKind::AssignValue,
    EditKind::SwapParagraphs,
];

pub struct TextEditSpec {
    pub kind: EditKind,
    pub range: Range<usize>,
    pub insert: String,
}

fn word_at(text: &str, from: usize) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() && !bytes[i].is_ascii_lowercase() {
        if bytes[i] == b'\\' || bytes[i] == b'$' || bytes[i] == b'{' {
            return None;
        }
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_lowercase() {
        i += 1;
    }
    let preceded_by_letter_or_escape =
        start > 0 && (bytes[start - 1].is_ascii_alphabetic() || bytes[start - 1] == b'\\');
    let followed_by_command_char = i < bytes.len() && matches!(bytes[i], b'{' | b'}' | b'[' | b':');
    (i > start && !preceded_by_letter_or_escape && !followed_by_command_char).then_some(start..i)
}

/// An edit of `kind` at a random paragraph of a generated document; `section`
/// formats an inserted section heading.
pub fn random_edit(
    rng: &mut SplitMix,
    text: &str,
    paragraphs: &[usize],
    kind: EditKind,
    section: &str,
) -> TextEditSpec {
    let p = paragraphs[rng.below(paragraphs.len() as u64) as usize];
    edit_in_paragraph(rng, text, p, kind, section)
}

/// An edit of `kind` in the paragraph that starts at byte `p`.
pub fn edit_in_paragraph(rng: &mut SplitMix, text: &str, p: usize, kind: EditKind, section: &str) -> TextEditSpec {
    let paragraph_end = p + text[p..].find("\n\n").unwrap_or(text.len() - p);
    let word = |rng: &mut SplitMix| {
        for _ in 0..50 {
            let at = p + rng.below((paragraph_end - p).max(1) as u64) as usize;
            let at = (at..paragraph_end).find(|&i| text.is_char_boundary(i)).unwrap_or(p);
            if let Some(w) = word_at(text, at).filter(|w| w.end <= paragraph_end) {
                return w;
            }
        }
        word_at(text, p).unwrap_or(p..p)
    };
    let new_word = |rng: &mut SplitMix| WORDS[rng.below(WORDS.len() as u64) as usize].to_string();
    let (range, insert) = match kind {
        EditKind::RetypeWord => {
            let w = word(rng);
            let retyped: String = text[w.clone()].chars().rev().collect();
            (w, retyped)
        }
        EditKind::ChangeWord => (word(rng), new_word(rng)),
        EditKind::InsertWords => {
            let w = word(rng);
            (w.end..w.end, format!(" {} {} {}", new_word(rng), new_word(rng), new_word(rng)))
        }
        EditKind::DeleteWord => {
            let w = word(rng);
            let end = if text.as_bytes().get(w.end) == Some(&b' ') { w.end + 1 } else { w.end };
            (w.start..end, String::new())
        }
        EditKind::InsertLine => {
            let w = word(rng);
            let line_end = w.end + text[w.end..].find('\n').unwrap_or(0);
            (line_end..line_end, format!("\nan inserted source line with {} words", new_word(rng)))
        }
        EditKind::InsertParagraph => (p..p, format!("A short new paragraph about {}.\n\n", new_word(rng))),
        EditKind::DeleteParagraph => (p..(paragraph_end + 2).min(text.len()), String::new()),
        EditKind::BreakLinesElsewhere => {
            let end = text[paragraph_end..].find(|c| c != '\n').map_or(text.len(), |i| paragraph_end + i);
            let end = end + text[end..].find("\n\n").unwrap_or(0);
            (p..end, lines_broken_elsewhere(rng, &text[p..end]))
        }
        EditKind::AssignValue => {
            let start = word(rng).start;
            (start..start, ASSIGNMENTS[rng.below(ASSIGNMENTS.len() as u64) as usize].to_string())
        }
        EditKind::SwapParagraphs => {
            let next = (paragraph_end + 2).min(text.len());
            let end = next + text[next..].find("\n\n").map_or(0, |i| i + 2);
            let next = if text[next..].starts_with('\\') { end } else { next };
            (p..end, [&text[next..end], &text[p..next]].concat())
        }
        EditKind::InsertSection => (p..p, section.replace("TITLE", &format!("Inserted {}", new_word(rng)))),
    };
    TextEditSpec { kind, range, insert }
}

/// `text` with some spaces and line ends between words exchanged for each other, as when
/// paragraphs are filled again.
fn lines_broken_elsewhere(rng: &mut SplitMix, text: &str) -> String {
    let bytes = text.as_bytes();
    let between_words = |i: usize| {
        i > 0 && bytes[i - 1].is_ascii_lowercase() && bytes.get(i + 1).is_some_and(|b| b.is_ascii_lowercase())
    };
    let exchanged = text.char_indices().map(|(i, c)| match c {
        '\n' if between_words(i) => ' ',
        ' ' if between_words(i) && rng.below(8) == 0 => '\n',
        c => c,
    });
    exchanged.collect()
}

/// Paragraph starts after an edit, keeping those that still begin a paragraph.
pub fn shift_paragraphs(starts: &[usize], edit: &TextEditSpec, text: &str) -> Vec<usize> {
    let removed = edit.range.len();
    let added = edit.insert.len();
    let mut out: Vec<usize> = starts
        .iter()
        .filter_map(|&s| {
            if s < edit.range.start {
                Some(s)
            } else if s >= edit.range.end {
                Some(s - removed + added)
            } else {
                None
            }
        })
        .filter(|&s| s < text.len() && (s == 0 || text[..s].ends_with('\n')))
        .collect();
    out.dedup();
    out
}
