//! The terminal a job reads its first line from when none is given on the command
//! line, as TeX's `init_terminal` does.

use std::collections::VecDeque;

/// Lines typed on the terminal, as `input_ln` reads them: without the line end and
/// without trailing blanks.
pub struct Terminal {
    lines: VecDeque<String>,
}

impl Terminal {
    pub fn new(input: &[u8]) -> Terminal {
        let mut lines: VecDeque<String> = input
            .split(|&b| b == b'\n')
            .map(|l| {
                let l = l.strip_suffix(b"\r").unwrap_or(l);
                let end = l.iter().rposition(|&b| b != b' ' && b != b'\t').map_or(0, |i| i + 1);
                l[..end].iter().map(|&b| b as char).collect()
            })
            .collect();
        if input.last().is_none_or(|&b| b == b'\n') {
            lines.pop_back();
        }
        Terminal { lines }
    }
}

/// The format a first line asks for with `&name`, as `open_fmt_file` reads it.
pub fn requested_format(first_line: &str) -> Option<&str> {
    let rest = first_line.trim_start_matches(' ').strip_prefix('&')?;
    Some(rest.split(' ').next().unwrap_or(""))
}

impl Terminal {
    /// TeX's `init_terminal`: prompts on `term` with `**` until a line with a
    /// nonblank character arrives, and returns it; `None` when the terminal ends first.
    pub fn first_line(&mut self, term: &mut Vec<u8>) -> Option<String> {
        loop {
            term.extend_from_slice(b"**");
            let Some(line) = self.lines.pop_front() else {
                term.extend_from_slice(b"\n! End of file on the terminal... why?");
                return None;
            };
            if line.chars().any(|c| c != ' ') {
                return Some(line);
            }
            term.extend_from_slice(b"Please type the name of your input file.\n");
        }
    }
}
