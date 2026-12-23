use super::execute::{Literal, Wanted};
use super::strings::StrNumber;
use super::tables::{self, Foreign, Lex};
use super::{Run, Step};
use std::ops::Range;

const LONG: usize = 3;
const MAX_COMMAS: usize = 2;

/// The tokens of each part of a name. A bound can be negative, for a name that
/// starts with a comma.
#[derive(Default)]
struct Parts {
    first: Range<isize>,
    von: Range<isize>,
    last: Range<isize>,
    jr: Range<isize>,
}

/// What a braced group of the format string calls for.
struct Group {
    tokens: Range<isize>,
    abbreviated: bool,
}

impl Run<'_> {
    pub(super) fn num_names(&mut self) -> Step {
        let literal = self.pop()?;
        let mut count = 0;
        if let Literal::Text(s) = literal {
            self.load_scratch(&[s])?;
            let mut i = 0;
            while i < self.scratch.len() {
                i = self.scan_to_and(i, s);
                count += 1;
            }
        } else {
            self.report_wrong_type(literal, Wanted::Text);
        }
        self.push(Literal::Integer(count));
        Ok(())
    }

    /// Scans one name of a list, and returns the place after the next `and`
    /// at brace level 0, or the end of the list.
    fn scan_to_and(&mut self, start: usize, list: StrNumber) -> usize {
        self.brace_level = 0;
        let mut after_white = false;
        let mut i = start;
        while i < self.scratch.len() {
            let c = self.scratch[i];
            i += 1;
            match c {
                b'a' | b'A' if after_white => {
                    let rest = &self.scratch[i..];
                    if rest.len() >= 3 && rest[..2].eq_ignore_ascii_case(b"nd") && tables::is_white(rest[2]) {
                        i += 2;
                        break;
                    }
                }
                b'{' => {
                    self.brace_level += 1;
                    while self.brace_level > 0 && i < self.scratch.len() {
                        self.follow_brace(self.scratch[i]);
                        i += 1;
                    }
                }
                b'}' => self.close_brace(list),
                _ => {}
            }
            after_white = tables::is_white(c);
        }
        self.check_braces_closed(list);
        i
    }

    fn follow_brace(&mut self, c: u8) {
        match c {
            b'}' => self.brace_level -= 1,
            b'{' => self.brace_level += 1,
            _ => {}
        }
    }

    pub(super) fn format_name(&mut self) -> Step {
        let (format, number, names) = (self.pop()?, self.pop()?, self.pop()?);
        let Literal::Text(format) = format else {
            self.report_wrong_type(format, Wanted::Text);
            self.push_null();
            return Ok(());
        };
        let Literal::Integer(number) = number else {
            self.report_wrong_type(number, Wanted::Integer);
            self.push_null();
            return Ok(());
        };
        let Literal::Text(names) = names else {
            self.report_wrong_type(names, Wanted::Text);
            self.push_null();
            return Ok(());
        };
        self.load_scratch(&[names])?;
        let name = self.isolate_name(number, names);
        let parts = self.split_name(name, number, names);
        self.load_scratch(&[format])?;
        self.scratch.clear();
        self.apply_format(format, &parts)?;
        self.push_scratch()
    }

    fn isolate_name(&mut self, number: i32, names: StrNumber) -> Range<usize> {
        let (mut start, mut end, mut found) = (0, 0, 0);
        while found < number && end < self.scratch.len() {
            found += 1;
            start = end;
            end = self.scan_to_and(start, names);
        }
        if end < self.scratch.len() {
            end = end.saturating_sub(" and".len());
        }
        if found < number {
            if number == 1 {
                self.report.print("There is no name in \"");
            } else {
                self.report.print(format!("There aren't {number} names in \""));
            }
            self.print_string(names);
            self.execution_error("\"");
        }
        while end > start {
            let last = self.scratch[end - 1];
            if last == b',' {
                self.report_name(number, "in", names, "\" has a comma at the end");
            } else if !matches!(tables::lex(last), Lex::White | Lex::Separator) {
                break;
            }
            end -= 1;
        }
        start..end
    }

    fn report_name(&mut self, number: i32, preposition: &str, names: StrNumber, problem: &str) {
        self.report.print(format!("Name {number} {preposition} \""));
        self.print_string(names);
        self.execution_error(problem);
    }

    fn separate_token(&mut self, separator: u8) {
        let token = self.name_tokens.len();
        if self.name_separators.len() <= token {
            self.name_separators.resize(token + 1, 0);
        }
        self.name_separators[token] = separator;
    }

    /// Splits a name into tokens, and assigns these to the parts of the name.
    fn split_name(&mut self, name: Range<usize>, number: i32, names: StrNumber) -> Parts {
        self.name.clear();
        self.name_tokens.clear();
        let mut commas = Vec::with_capacity(MAX_COMMAS);
        let mut starting = true;
        let Range { start: mut i, end } = name;
        while i < end {
            let c = self.scratch[i];
            i += 1;
            match c {
                b',' => {
                    if commas.len() == MAX_COMMAS {
                        self.report.print(format!("Too many commas in name {number} of \""));
                        self.print_string(names);
                        self.execution_error("\"");
                    } else {
                        commas.push(self.name_tokens.len() as isize);
                        self.separate_token(b',');
                    }
                    starting = true;
                    continue;
                }
                b'}' => {
                    if starting {
                        self.name_tokens.push(self.name.len());
                    }
                    self.report_name(number, "of", names, "\" isn't brace balanced");
                    starting = false;
                    continue;
                }
                _ => {}
            }
            if let lex @ (Lex::White | Lex::Separator) = tables::lex(c) {
                if !starting {
                    self.separate_token(if lex == Lex::White { b' ' } else { c });
                }
                starting = true;
                continue;
            }
            if starting {
                self.name_tokens.push(self.name.len());
            }
            starting = false;
            self.name.push(c);
            if c == b'{' {
                self.brace_level += 1;
                while self.brace_level > 0 && i < end {
                    let c = self.scratch[i];
                    self.follow_brace(c);
                    self.name.push(c);
                    i += 1;
                }
            }
        }
        let tokens = self.name_tokens.len() as isize;
        self.name_tokens.push(self.name.len());
        match commas[..] {
            [] => self.split_without_commas(tokens),
            [comma] => {
                let von_end = self.end_of_von(0, comma);
                Parts { first: comma..tokens, von: 0..von_end, last: von_end..comma, jr: comma..comma }
            }
            [comma, second, ..] => {
                let von_end = self.end_of_von(0, comma);
                Parts { first: second..tokens, von: 0..von_end, last: von_end..comma, jr: comma..second }
            }
        }
    }

    fn split_without_commas(&self, tokens: isize) -> Parts {
        let mut von_start = 0;
        let mut von_end = None;
        while von_start < tokens - 1 {
            if self.is_von_token(von_start) {
                von_end = Some(self.end_of_von(von_start, tokens));
                break;
            }
            von_start += 1;
        }
        let von_end = von_end.unwrap_or_else(|| {
            while von_start > 0 && self.is_connected(von_start) {
                von_start -= 1;
            }
            von_start
        });
        Parts { first: 0..von_start, von: von_start..von_end, last: von_end..tokens, jr: tokens..tokens }
    }

    fn separator(&self, token: isize) -> u8 {
        usize::try_from(token).ok().and_then(|i| self.name_separators.get(i)).copied().unwrap_or(0)
    }

    fn is_connected(&self, token: isize) -> bool {
        let separator = self.separator(token);
        tables::lex(separator) == Lex::Separator && separator != b'~'
    }

    fn end_of_von(&self, von_start: isize, last_end: isize) -> isize {
        let mut von_end = last_end - 1;
        while von_end > von_start && !self.is_von_token(von_end - 1) {
            von_end -= 1;
        }
        von_end
    }

    fn name_token(&self, token: isize) -> &[u8] {
        let bound = |i: isize| usize::try_from(i).ok().and_then(|i| self.name_tokens.get(i)).copied().unwrap_or(0);
        self.name.get(bound(token)..bound(token + 1)).unwrap_or_default()
    }

    /// Whether the first letter of a token, at brace level 0 or in a special
    /// character there, is in lower case.
    fn is_von_token(&self, token: isize) -> bool {
        let text = self.name_token(token);
        let mut i = 0;
        while let Some(&c) = text.get(i) {
            i += 1;
            if c.is_ascii_alphabetic() {
                return c.is_ascii_lowercase();
            }
            if c != b'{' {
                continue;
            }
            let is_special = i + 2 < text.len() && text[i] == b'\\';
            if is_special {
                let name = &text[i + 1..];
                let name = &name[..name.iter().take_while(|&&c| tables::is_alpha(c)).count()];
                if let Some(foreign) = Foreign::named(name) {
                    return !foreign.is_upper();
                }
                i += 1 + name.len();
            }
            let mut depth = 1;
            while depth > 0 && i < text.len() {
                match text[i] {
                    b'}' => depth -= 1,
                    b'{' => depth += 1,
                    c if is_special && c.is_ascii_alphabetic() => return c.is_ascii_lowercase(),
                    _ => {}
                }
                i += 1;
            }
            if is_special {
                return false;
            }
        }
        false
    }

    fn append(&mut self, c: u8) -> Step {
        if self.scratch.len() == self.buffer_size.get() {
            self.buffer_size.grow(&mut self.report)?;
        }
        self.scratch.push(c);
        Ok(())
    }

    fn apply_format(&mut self, format: StrNumber, parts: &Parts) -> Step {
        let Range { start: mut i, end } = self.pool.range(format);
        while i < end {
            let c = self.pool.byte(i);
            i += 1;
            match c {
                b'{' => {
                    let start = i;
                    let (group_end, group) = self.scan_group(start, end, format, parts);
                    i = group_end.unwrap_or(end);
                    if group_end.is_none() {
                        self.warn_about_braces(format);
                    } else if let Some(group) = group {
                        self.output_group(start..end, &group, self.pool.length(format))?;
                    }
                }
                b'}' => self.warn_about_braces(format),
                _ => self.append(c)?,
            }
        }
        Ok(())
    }

    /// Scans a group of the format string. Returns the place after it, if its
    /// braces are balanced, and what it calls for, if it is to be output.
    fn scan_group(
        &mut self,
        start: usize,
        end: usize,
        format: StrNumber,
        parts: &Parts,
    ) -> (Option<usize>, Option<Group>) {
        let mut group = Some(Group { tokens: 0..0, abbreviated: true });
        let mut letter_found = false;
        let mut i = start;
        while i < end {
            let c = self.pool.byte(i);
            i += 1;
            match c {
                b'}' => return (Some(i), group),
                b'{' => i = self.skip_group(i, end),
                _ if tables::is_alpha(c) => {
                    let tokens = match c.to_ascii_lowercase() {
                        _ if letter_found => None,
                        b'f' => Some(&parts.first),
                        b'v' => Some(&parts.von),
                        b'l' => Some(&parts.last),
                        b'j' => Some(&parts.jr),
                        _ => None,
                    };
                    group = None;
                    if let Some(tokens) = tokens {
                        let doubled = self.pool.byte(i).eq_ignore_ascii_case(&c);
                        if doubled {
                            i += 1;
                        }
                        if tokens.start != tokens.end {
                            group = Some(Group { tokens: tokens.clone(), abbreviated: !doubled });
                        }
                    } else {
                        self.report.print("The format string \"");
                        self.print_string(format);
                        self.execution_error("\" has an illegal brace-level-1 letter");
                    }
                    letter_found = true;
                }
                _ => {}
            }
        }
        (None, None)
    }

    /// Returns the place after a nested group, or `end` if it is not closed.
    fn skip_group(&self, start: usize, end: usize) -> usize {
        let mut depth = 1;
        let mut i = start;
        while depth > 0 && i < end {
            match self.pool.byte(i) {
                b'}' => depth -= 1,
                b'{' => depth += 1,
                _ => {}
            }
            i += 1;
        }
        i
    }

    fn output_group(&mut self, text: Range<usize>, group: &Group, format_length: usize) -> Step {
        let output_start = self.scratch.len();
        let mut depth = 1;
        let mut i = text.start;
        while depth > 0 && i < text.end {
            let c = self.pool.byte(i);
            i += 1;
            match c {
                _ if depth == 1 && tables::is_alpha(c) => {
                    if !group.abbreviated {
                        i += 1;
                    }
                    let mut separator = None;
                    if self.pool.byte(i) == b'{' {
                        let start = i + 1;
                        i = self.skip_group(start, text.end);
                        separator = Some(start..i - 1);
                    }
                    self.output_tokens(group, separator, output_start, format_length)?;
                }
                b'}' => {
                    depth -= 1;
                    if depth > 0 {
                        self.append(c)?;
                    }
                }
                b'{' => {
                    depth += 1;
                    self.append(c)?;
                }
                _ => self.append(c)?,
            }
        }
        if self.scratch.ends_with(b"~") {
            self.scratch.pop();
            if !self.scratch.ends_with(b"~") {
                let tie_or_space = if self.has_long_output(output_start) { b' ' } else { b'~' };
                self.append(tie_or_space)?;
            }
        }
        Ok(())
    }

    fn output_tokens(
        &mut self,
        group: &Group,
        separator: Option<Range<usize>>,
        output_start: usize,
        format_length: usize,
    ) -> Step {
        for token in group.tokens.clone() {
            if group.abbreviated {
                self.output_abbreviated(token)?;
            } else {
                let length = self.name_token(token).len();
                self.make_room_in_scratch(length, format_length)?;
                let mut output = std::mem::take(&mut self.scratch);
                output.extend_from_slice(self.name_token(token));
                self.scratch = output;
            }
            let next = token + 1;
            if next == group.tokens.end {
                break;
            }
            if let Some(separator) = separator.clone() {
                self.make_room_in_scratch(separator.len(), format_length)?;
                self.scratch.extend(separator.map(|i| self.pool.byte(i)));
                continue;
            }
            if group.abbreviated {
                self.append(b'.')?;
            }
            let given = self.separator(next);
            let c = if tables::lex(given) == Lex::Separator {
                given
            } else if next == group.tokens.end - 1 || !self.has_long_output(output_start) {
                b'~'
            } else {
                b' '
            };
            self.append(c)?;
        }
        Ok(())
    }

    fn make_room_in_scratch(&mut self, additional: usize, format_length: usize) -> Step {
        if format_length + additional > self.buffer_size.get() {
            self.buffer_size.grow(&mut self.report)?;
        }
        self.report.check_memory(self.scratch.len() + additional)
    }

    /// Outputs the first letter or special character of a token.
    fn output_abbreviated(&mut self, token: isize) -> Step {
        let text = self.name_token(token);
        let is_special = |i: usize| text[i..].starts_with(b"{\\");
        let Some(start) = (0..text.len()).find(|&i| tables::is_alpha(text[i]) || is_special(i)) else {
            return Ok(());
        };
        if !is_special(start) {
            return self.append(text[start]);
        }
        let mut depth = 0;
        let mut end = start;
        while end < text.len() {
            match text[end] {
                b'}' => depth -= 1,
                b'{' => depth += 1,
                _ => {}
            }
            end += 1;
            if depth == 0 {
                break;
            }
        }
        let special = text[start..end].to_vec();
        if self.scratch.len() + 2 > self.buffer_size.get() {
            self.buffer_size.grow(&mut self.report)?;
        }
        special.into_iter().try_for_each(|c| self.append(c))
    }

    /// Whether the output from `start` on has at least three characters, where
    /// a special character counts as one.
    fn has_long_output(&mut self, start: usize) -> bool {
        let (mut count, mut i) = (0, start);
        while i < self.scratch.len() && count < LONG {
            let c = self.scratch[i];
            i += 1;
            self.follow_brace(c);
            if c == b'{' && self.brace_level == 1 && self.scratch.get(i) == Some(&b'\\') {
                i += 1;
                while i < self.scratch.len() && self.brace_level > 0 {
                    self.follow_brace(self.scratch[i]);
                    i += 1;
                }
            }
            count += 1;
        }
        count == LONG
    }
}
