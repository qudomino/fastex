//! Reads the uncompressed SyncTeX file that pdfTeX writes with `-synctex=-1`
//! (format described in synctex(5)) into a [`SourceMap`]. Horizontal boxes
//! become line boxes, and the kern, glue and math records inside them become
//! marks: a paragraph line's box carries the line where the paragraph ended,
//! while an interword space carries the line it was typed on, and ends at the
//! word after the one it follows. `current` records only repeat the line of the
//! record before them, and glue or kerns that reach the end of the line, such as
//! `\parfillskip`, come from wherever the paragraph ended, so these stand in
//! only for a box without other marks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use fastex_display::Sp;
use fastex_display::spans::{FileIndex, SourceSpan, SpanTable};

use crate::sourcemap::{LineBox, Mark, Rect, SourceMap, normalize};

struct Header {
    unit: f64,
    x_offset: f64,
    y_offset: f64,
}

impl Header {
    fn to_sp(&self, value: i64, offset: f64) -> Sp {
        ((value as f64 + offset) * self.unit).round() as Sp
    }
}

struct Link {
    tag: u32,
    line: u32,
    column: Option<u32>,
}

struct Record {
    link: Link,
    h: i64,
    v: Option<i64>,
    size: Option<(i64, i64, i64)>,
}

fn parse_record(text: &str) -> Option<Record> {
    let mut fields = text.split(':');
    let mut link = fields.next()?.split(',');
    let tag = link.next()?.parse().ok()?;
    let line = link.next()?.parse::<i64>().ok()?.max(0) as u32;
    let column = link.next().and_then(|c| c.parse::<i64>().ok()).filter(|&c| c >= 0).map(|c| c as u32);
    let mut point = fields.next()?.split(',');
    let h = point.next()?.parse().ok()?;
    let v = match point.next()? {
        "=" => None,
        v => Some(v.parse().ok()?),
    };
    let size = fields.next().and_then(|size| {
        let mut parts = size.split(',').map(|p| p.parse::<i64>().ok());
        Some((parts.next()??, parts.next().flatten().unwrap_or(0), parts.next().flatten().unwrap_or(0)))
    });
    Some(Record { link: Link { tag, line, column }, h, v, size })
}

enum Open {
    Hbox(LineBox, Vec<Mark>),
    Vbox,
}

/// Reads `path`. Relative input names are taken relative to `working_dir`, and
/// `rename` turns each normalised input path into the path the editor knows.
pub fn read(path: &Path, working_dir: &Path, rename: impl Fn(PathBuf) -> PathBuf) -> Result<SourceMap> {
    let text = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    parse(&String::from_utf8_lossy(&text), working_dir, rename)
        .with_context(|| format!("cannot parse the SyncTeX file {}", path.display()))
}

pub fn parse(text: &str, working_dir: &Path, rename: impl Fn(PathBuf) -> PathBuf) -> Result<SourceMap> {
    let mut spans = SpanTable::default();
    let mut pages: Vec<Vec<LineBox>> = Vec::new();
    let mut inputs: HashMap<u32, FileIndex> = HashMap::new();
    let add_input = |spans: &mut SpanTable, inputs: &mut HashMap<u32, FileIndex>, rest: &str| {
        if let Some((tag, name)) = rest.split_once(':')
            && let Ok(tag) = tag.parse()
        {
            let file = spans.file(&rename(normalize(&working_dir.join(name))));
            inputs.insert(tag, file);
        }
    };
    let mut lines = text.lines();
    let mut unit = 1.0;
    let mut magnification = 1000.0;
    let mut x_offset = 0.0;
    let mut y_offset = 0.0;
    let mut has_content = false;
    for line in lines.by_ref() {
        if line == "Content:" {
            has_content = true;
            break;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        match key {
            "Input" => add_input(&mut spans, &mut inputs, value),
            "Unit" => unit = value.trim().parse().unwrap_or(1.0),
            "Magnification" => magnification = value.trim().parse().unwrap_or(1000.0),
            "X Offset" => x_offset = value.trim().parse().unwrap_or(0.0),
            "Y Offset" => y_offset = value.trim().parse().unwrap_or(0.0),
            _ => {}
        }
    }
    if !has_content {
        bail!("no Content: section");
    }
    let header = Header { unit: unit * magnification / 1000.0, x_offset, y_offset };
    let mut page: Option<usize> = None;
    let mut form_depth = 0usize;
    let mut stack: Vec<Open> = Vec::new();
    let mut last_v = 0i64;
    for line in lines {
        let Some(kind) = line.chars().next() else { continue };
        let rest = &line[kind.len_utf8()..];
        match kind {
            'I' if line.starts_with("Input:") => add_input(&mut spans, &mut inputs, &line["Input:".len()..]),
            'P' if line.starts_with("Postamble:") => break,
            '{' => {
                page = rest.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
                stack.clear();
                if let Some(index) = page
                    && pages.len() <= index
                {
                    pages.resize_with(index + 1, Vec::new);
                }
            }
            '}' => page = None,
            '<' => form_depth += 1,
            '>' => form_depth = form_depth.saturating_sub(1),
            ']' => {
                stack.pop();
            }
            ')' => {
                if let Some(Open::Hbox(mut line_box, fallback)) = stack.pop()
                    && let Some(index) = page.filter(|_| form_depth == 0)
                {
                    if line_box.marks.is_empty() {
                        line_box.marks.extend(fallback);
                    }
                    if !line_box.marks.is_empty() {
                        line_box.marks.sort_by_key(|m| m.x);
                        pages[index].push(line_box);
                    }
                }
            }
            '[' | '(' | 'x' | 'k' | 'g' | '$' | 'h' | 'v' => {
                let Some(record) = parse_record(rest) else { continue };
                let v = record.v.unwrap_or(last_v);
                last_v = v;
                let x = header.to_sp(record.h, header.x_offset);
                let y = header.to_sp(v, header.y_offset);
                let mark = inputs.get(&record.link.tag).map(|&file| Mark {
                    x,
                    y,
                    source: spans.push(SourceSpan { file, line: record.link.line, column: record.link.column }),
                });
                match kind {
                    '[' => stack.push(Open::Vbox),
                    '(' => {
                        let (width, height, depth) = record.size.unwrap_or((0, 0, 0));
                        let scale = |d: i64| header.to_sp(d, 0.0);
                        let rect = Rect::from_edges(x, y - scale(height), x + scale(width), y + scale(depth));
                        stack.push(Open::Hbox(LineBox { rect, marks: Vec::new() }, mark.into_iter().collect()));
                    }
                    _ => {
                        if let (Some(Open::Hbox(line_box, fallback)), Some(mark)) = (stack.last_mut(), mark)
                            && record.link.line > 0
                        {
                            let fills_the_line =
                                matches!(kind, 'k' | 'g') && mark.x >= line_box.rect.x + line_box.rect.w;
                            if kind == 'x' || fills_the_line {
                                fallback.push(mark);
                            } else {
                                line_box.marks.push(mark);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(SourceMap::new(Arc::new(spans), None, pages.into_iter().map(Into::into).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "SyncTeX Version:1
Input:1:/doc/./main.tex
Output:dvi
Magnification:1000
Unit:1
X Offset:100
Y Offset:200
Content:
!231
{1
[1,30:0,1000:5000,1000,0
(1,7:0,300:5000,80,20
x1,5:10,300
g1,5:400,=
g1,6:900,=
)
]
}1
Input:2:sub/part.tex
{2
[2,3:0,1000:5000,1000,0
(2,3:0,300:5000,80,20
k2,2:50,300:60
)
]
}2
Postamble:
";

    #[test]
    fn reads_boxes_and_marks_with_offsets() {
        let map = parse(SAMPLE, Path::new("/doc"), |p| p).unwrap();
        assert_eq!(map.files(), [PathBuf::from("/doc/main.tex"), PathBuf::from("/doc/sub/part.tex")]);
        assert_eq!(map.pages().len(), 2);
        let source = map.inverse(0, 100 + 300, 200 + 300).unwrap();
        assert_eq!((source.file, source.line), (PathBuf::from("/doc/main.tex"), 5));
        let source = map.inverse(0, 100 + 950, 200 + 300).unwrap();
        assert_eq!(source.line, 6);
        let source = map.inverse(1, 100 + 60, 200 + 300).unwrap();
        assert_eq!((source.file, source.line), (PathBuf::from("/doc/sub/part.tex"), 2));
        let targets = map.forward(Path::new("/doc/main.tex"), 6, None);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].rect, Rect::from_edges(100 + 400, 200 + 220, 100 + 5000, 200 + 320));
    }

    #[test]
    fn rejects_a_file_without_content() {
        assert!(parse("SyncTeX Version:1\n", Path::new("/"), |p| p).is_err());
    }
}
