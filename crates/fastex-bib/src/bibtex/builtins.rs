use super::execute::{Frame, Literal, Next, Wanted};
use super::strings::{FunctionClass, HashLocation, StrNumber};
use super::tables::{self, Foreign, Lex};
use super::{Run, Step};

const MIN_PRINT_LINE: usize = 3;

#[derive(Clone, Copy)]
pub(super) enum BuiltIn {
    Equals,
    GreaterThan,
    LessThan,
    Plus,
    Minus,
    Concatenate,
    Gets,
    AddPeriod,
    CallType,
    ChangeCase,
    ChrToInt,
    Cite,
    Duplicate,
    Empty,
    FormatName,
    If,
    IntToChr,
    IntToStr,
    Missing,
    Newline,
    NumNames,
    Pop,
    Preamble,
    Purify,
    Quote,
    Skip,
    Stack,
    Substring,
    Swap,
    TextLength,
    TextPrefix,
    Top,
    Type,
    Warning,
    While,
    Width,
    Write,
}

pub(super) const COUNT: usize = 37;

pub(super) const ALL: [(&str, BuiltIn); COUNT] = [
    ("=", BuiltIn::Equals),
    (">", BuiltIn::GreaterThan),
    ("<", BuiltIn::LessThan),
    ("+", BuiltIn::Plus),
    ("-", BuiltIn::Minus),
    ("*", BuiltIn::Concatenate),
    (":=", BuiltIn::Gets),
    ("add.period$", BuiltIn::AddPeriod),
    ("call.type$", BuiltIn::CallType),
    ("change.case$", BuiltIn::ChangeCase),
    ("chr.to.int$", BuiltIn::ChrToInt),
    ("cite$", BuiltIn::Cite),
    ("duplicate$", BuiltIn::Duplicate),
    ("empty$", BuiltIn::Empty),
    ("format.name$", BuiltIn::FormatName),
    ("if$", BuiltIn::If),
    ("int.to.chr$", BuiltIn::IntToChr),
    ("int.to.str$", BuiltIn::IntToStr),
    ("missing$", BuiltIn::Missing),
    ("newline$", BuiltIn::Newline),
    ("num.names$", BuiltIn::NumNames),
    ("pop$", BuiltIn::Pop),
    ("preamble$", BuiltIn::Preamble),
    ("purify$", BuiltIn::Purify),
    ("quote$", BuiltIn::Quote),
    ("skip$", BuiltIn::Skip),
    ("stack$", BuiltIn::Stack),
    ("substring$", BuiltIn::Substring),
    ("swap$", BuiltIn::Swap),
    ("text.length$", BuiltIn::TextLength),
    ("text.prefix$", BuiltIn::TextPrefix),
    ("top$", BuiltIn::Top),
    ("type$", BuiltIn::Type),
    ("warning$", BuiltIn::Warning),
    ("while$", BuiltIn::While),
    ("width$", BuiltIn::Width),
    ("write$", BuiltIn::Write),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conversion {
    Title,
    Lower,
    Upper,
    Invalid,
}

impl Conversion {
    fn convert(self, text: &mut [u8]) {
        match self {
            Self::Title | Self::Lower => text.make_ascii_lowercase(),
            Self::Upper => text.make_ascii_uppercase(),
            Self::Invalid => {}
        }
    }
}

impl Run<'_> {
    pub(super) fn call_built_in(&mut self, number: usize) -> Step<Next> {
        self.call_counts[number] = self.call_counts[number].wrapping_add(1);
        match ALL[number].1 {
            BuiltIn::Equals => self.equals()?,
            BuiltIn::GreaterThan => self.combine_integers(|a, b| i32::from(a > b))?,
            BuiltIn::LessThan => self.combine_integers(|a, b| i32::from(a < b))?,
            BuiltIn::Plus => self.combine_integers(i32::wrapping_add)?,
            BuiltIn::Minus => self.combine_integers(i32::wrapping_sub)?,
            BuiltIn::Concatenate => self.concatenate()?,
            BuiltIn::Gets => self.assign()?,
            BuiltIn::AddPeriod => self.add_period()?,
            BuiltIn::CallType => return Ok(self.call_type()),
            BuiltIn::ChangeCase => self.change_case()?,
            BuiltIn::ChrToInt => self.chr_to_int()?,
            BuiltIn::Cite => {
                if let Some(entry) = self.require_entry() {
                    self.push(Literal::Text(self.cites[entry].key));
                }
            }
            BuiltIn::Duplicate => self.duplicate()?,
            BuiltIn::Empty => self.is_empty()?,
            BuiltIn::FormatName => self.format_name()?,
            BuiltIn::If => return self.choose(),
            BuiltIn::IntToChr => self.int_to_chr()?,
            BuiltIn::IntToStr => self.int_to_str()?,
            BuiltIn::Missing => self.is_missing()?,
            BuiltIn::Newline => self.end_output_line(),
            BuiltIn::NumNames => self.num_names()?,
            BuiltIn::Pop => {
                self.pop()?;
            }
            BuiltIn::Preamble => self.preamble()?,
            BuiltIn::Purify => self.purify()?,
            BuiltIn::Quote => self.push_byte(b'"')?,
            BuiltIn::Skip => {}
            BuiltIn::Stack => {
                self.print_whole_stack()?;
                self.report.begin_message();
            }
            BuiltIn::Substring => self.substring()?,
            BuiltIn::Swap => self.swap()?,
            BuiltIn::TextLength => self.text_length()?,
            BuiltIn::TextPrefix => self.text_prefix()?,
            BuiltIn::Top => {
                self.pop_and_print()?;
                self.report.begin_message();
            }
            BuiltIn::Type => self.entry_type()?,
            BuiltIn::Warning => self.warning()?,
            BuiltIn::While => self.repeat()?,
            BuiltIn::Width => self.width()?,
            BuiltIn::Write => {
                if let Some(s) = self.pop_text()? {
                    self.write(s)?;
                }
            }
        }
        Ok(Next::Continue)
    }

    fn require_text(&mut self, literal: Literal) -> Option<StrNumber> {
        if let Literal::Text(s) = literal {
            return Some(s);
        }
        self.report_wrong_type(literal, Wanted::Text);
        None
    }

    fn require_integer(&mut self, literal: Literal) -> Option<i32> {
        if let Literal::Integer(n) = literal {
            return Some(n);
        }
        self.report_wrong_type(literal, Wanted::Integer);
        None
    }

    fn require_function(&mut self, literal: Literal) -> Option<HashLocation> {
        if let Literal::Function(at) = literal {
            return Some(at);
        }
        self.report_wrong_type(literal, Wanted::Function);
        None
    }

    fn pop_text(&mut self) -> Step<Option<StrNumber>> {
        let literal = self.pop()?;
        Ok(self.require_text(literal))
    }

    /// Pops an argument that must be a string, or pushes the null string.
    fn pop_text_or_push_null(&mut self) -> Step<Option<StrNumber>> {
        let s = self.pop_text()?;
        if s.is_none() {
            self.push_null();
        }
        Ok(s)
    }

    fn push_flag(&mut self, flag: bool) {
        self.push(Literal::Integer(i32::from(flag)));
    }

    fn equals(&mut self) -> Step {
        let (first, second) = (self.pop()?, self.pop()?);
        let equal = match (first, second) {
            (Literal::Integer(a), Literal::Integer(b)) => a == b,
            (Literal::Text(a), Literal::Text(b)) => self.pool.get(a) == self.pool.get(b),
            (Literal::Nothing, _) | (_, Literal::Nothing) => false,
            (Literal::Function(_), Literal::Function(_)) | (Literal::MissingField(_), Literal::MissingField(_)) => {
                self.print_with_type(first);
                self.execution_error(", not an integer or a string,");
                false
            }
            _ => {
                self.print_with_type(first);
                self.report.print(", ");
                self.print_with_type(second);
                self.report.print("\n");
                self.execution_error("---they aren't the same literal types");
                false
            }
        };
        self.push_flag(equal);
        Ok(())
    }

    fn combine_integers(&mut self, combine: impl Fn(i32, i32) -> i32) -> Step {
        let (second, first) = (self.pop()?, self.pop()?);
        let result = match self.require_integer(second) {
            Some(second) => self.require_integer(first).map(|first| combine(first, second)),
            None => None,
        };
        self.push(Literal::Integer(result.unwrap_or(0)));
        Ok(())
    }

    fn concatenate(&mut self) -> Step {
        let (second, first) = (self.pop()?, self.pop()?);
        let Some(second) = self.require_text(second) else {
            self.push_null();
            return Ok(());
        };
        let Some(first) = self.require_text(first) else {
            self.push_null();
            return Ok(());
        };
        let (first_length, second_length) = (self.pool.length(first), self.pool.length(second));
        match (self.is_temporary(first), self.is_temporary(second)) {
            (true, true) => {
                self.pool.set_start(second, self.pool.range(second).end);
                self.pool.unflush();
                self.push(Literal::Text(first));
                Ok(())
            }
            (true, false) if first_length == 0 => {
                self.push(Literal::Text(second));
                Ok(())
            }
            (true, false) => {
                self.pool.set_end(self.pool.range(first).end);
                self.push_copy(second)
            }
            (false, true) if first_length == 0 => {
                self.push_again(second);
                Ok(())
            }
            (false, false) if second_length > 0 && first_length == 0 => {
                self.push(Literal::Text(second));
                Ok(())
            }
            (false, _) if second_length == 0 => {
                self.push(Literal::Text(first));
                Ok(())
            }
            (false, true) => {
                self.pool.make_room(first_length + second_length, &mut self.report)?;
                self.pool.append_copy_before_tail(self.pool.range(first), second_length);
                self.push_new_string()
            }
            (false, false) => {
                self.pool.make_room(first_length + second_length, &mut self.report)?;
                self.pool.append_copy(self.pool.range(first));
                self.pool.append_copy(self.pool.range(second));
                self.push_new_string()
            }
        }
    }

    /// Pushes what is at the end of the pool followed by a copy of a string.
    fn push_copy(&mut self, s: StrNumber) -> Step {
        self.pool.make_room(self.pool.length(s), &mut self.report)?;
        self.pool.append_copy(self.pool.range(s));
        self.push_new_string()
    }

    fn push_byte(&mut self, c: u8) -> Step {
        self.pool.make_room(1, &mut self.report)?;
        self.pool.append(&[c]);
        self.push_new_string()
    }

    fn assign(&mut self) -> Step {
        let (target, value) = (self.pop()?, self.pop()?);
        let Some(target) = self.require_function(target) else { return Ok(()) };
        let class = self.table.class(target);
        let number = self.table.info(target) as usize;
        match class {
            FunctionClass::IntegerEntryVariable => {
                let Some(entry) = self.require_entry() else { return Ok(()) };
                let Some(value) = self.require_integer(value) else { return Ok(()) };
                if let Some(variable) = self.entry_integers.get_mut(entry * self.integers_per_entry + number) {
                    *variable = value;
                }
            }
            FunctionClass::StringEntryVariable => {
                let Some(entry) = self.require_entry() else { return Ok(()) };
                let Some(value) = self.require_text(value) else { return Ok(()) };
                self.assign_entry_string(entry * self.strings_per_entry + number, value);
            }
            FunctionClass::IntegerGlobalVariable => {
                if let Some(value) = self.require_integer(value) {
                    self.table.set_info(target, value);
                }
            }
            FunctionClass::StringGlobalVariable => {
                if let Some(value) = self.require_text(value) {
                    self.assign_global_string(number, value);
                }
            }
            _ => {
                self.report.print(format!("You can't assign to type {}", super::style::class_name(class)));
                self.execution_error(", a nonvariable function class");
            }
        }
        Ok(())
    }

    fn assign_entry_string(&mut self, variable: usize, value: StrNumber) {
        let limit = self.options.entry_string_size;
        if self.pool.length(value) > limit {
            self.warn_about_string_size(limit, "entry");
        }
        let text = self.pool.get(value);
        let text = &text[..text.len().min(limit)];
        let end = text.iter().position(|&c| c == tables::END_OF_STRING).unwrap_or(text.len());
        if let Some(variable) = self.entry_strings.get_mut(variable) {
            variable.clear();
            variable.extend_from_slice(&text[..end]);
        }
    }

    fn assign_global_string(&mut self, variable: usize, value: StrNumber) {
        if !self.is_temporary(value) {
            self.global_strings[variable].lasting = value;
            return;
        }
        let limit = self.options.global_string_size;
        if self.pool.length(value) > limit {
            self.warn_about_string_size(limit, "global");
        }
        let text = self.pool.get(value);
        let variable = &mut self.global_strings[variable];
        variable.lasting = 0;
        variable.copy.clear();
        variable.copy.extend_from_slice(&text[..text.len().min(limit)]);
    }

    fn warn_about_string_size(&mut self, limit: usize, kind: &str) {
        self.execution_warning(&format!("Warning--you've exceeded {limit}, the {kind}-string-size,"));
        self.report.print("*Please notify the bibstyle designer*\n");
        self.report.begin_message();
    }

    fn add_period(&mut self) -> Step {
        let Some(s) = self.pop_text_or_push_null()? else { return Ok(()) };
        let text = self.pool.get(s);
        if text.is_empty() {
            self.push_null();
            return Ok(());
        }
        let last = text.iter().rfind(|&&c| c != b'}');
        if matches!(last, Some(b'.' | b'?' | b'!')) {
            self.push_again(s);
            return Ok(());
        }
        if self.is_temporary(s) {
            self.pool.set_end(self.pool.range(s).end);
            self.pool.make_room(1, &mut self.report)?;
        } else {
            self.pool.make_room(self.pool.length(s) + 1, &mut self.report)?;
            self.pool.append_copy(self.pool.range(s));
        }
        self.pool.append(b".");
        self.push_new_string()
    }

    fn change_case(&mut self) -> Step {
        let (kind, text) = (self.pop()?, self.pop()?);
        let Some(kind) = self.require_text(kind) else {
            self.push_null();
            return Ok(());
        };
        let Some(text) = self.require_text(text) else {
            self.push_null();
            return Ok(());
        };
        let conversion = match self.pool.get(kind) {
            b"t" | b"T" => Conversion::Title,
            b"l" | b"L" => Conversion::Lower,
            b"u" | b"U" => Conversion::Upper,
            _ => {
                self.print_string(kind);
                self.execution_error(" is an illegal case-conversion string");
                Conversion::Invalid
            }
        };
        self.load_scratch(&[text])?;
        self.convert_scratch(conversion, text);
        self.push_scratch()
    }

    /// Replaces the scratch buffer's contents by those of some strings.
    pub(super) fn load_scratch(&mut self, strings: &[StrNumber]) -> Step {
        self.scratch.clear();
        for &s in strings {
            if self.scratch.len() + self.pool.length(s) > self.buffer_size.get() {
                self.buffer_size.grow(&mut self.report)?;
            }
            self.report.check_memory(self.scratch.len() + self.pool.length(s))?;
            self.scratch.extend_from_slice(self.pool.get(s));
        }
        Ok(())
    }

    pub(super) fn push_scratch(&mut self) -> Step {
        self.pool.make_room(self.scratch.len(), &mut self.report)?;
        self.pool.append(&self.scratch);
        self.push_new_string()
    }

    pub(super) fn close_brace(&mut self, s: StrNumber) {
        if self.brace_level == 0 {
            self.warn_about_braces(s);
        } else {
            self.brace_level -= 1;
        }
    }

    pub(super) fn check_braces_closed(&mut self, s: StrNumber) {
        if self.brace_level > 0 {
            self.warn_about_braces(s);
        }
    }

    pub(super) fn warn_about_braces(&mut self, s: StrNumber) {
        self.report.print("Warning--\"");
        self.print_string(s);
        self.execution_warning("\" isn't a brace-balanced string");
    }

    fn convert_scratch(&mut self, conversion: Conversion, original: StrNumber) {
        self.brace_level = 0;
        let mut i = 0;
        while i < self.scratch.len() {
            let c = self.scratch[i];
            let follows_colon = self.after_colon && i > 0 && tables::is_white(self.scratch[i - 1]);
            let keeps_case = conversion == Conversion::Title && (i == 0 || follows_colon);
            match c {
                b'{' => {
                    self.brace_level += 1;
                    let is_special = self.brace_level == 1
                        && i + 4 <= self.scratch.len()
                        && self.scratch[i + 1] == b'\\'
                        && !keeps_case;
                    if is_special {
                        i = self.convert_special_character(conversion, i + 1);
                    }
                    self.after_colon = false;
                }
                b'}' => {
                    self.close_brace(original);
                    self.after_colon = false;
                }
                _ if self.brace_level == 0 => {
                    if !keeps_case {
                        conversion.convert(&mut self.scratch[i..=i]);
                    }
                    if conversion == Conversion::Title {
                        if c == b':' {
                            self.after_colon = true;
                        } else if !tables::is_white(c) {
                            self.after_colon = false;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
        self.check_braces_closed(original);
    }

    /// Converts a special character, given the place of its backslash, and
    /// returns that of its last character.
    fn convert_special_character(&mut self, conversion: Conversion, backslash: usize) -> usize {
        let mut i = backslash;
        while i < self.scratch.len() && self.brace_level > 0 {
            i += 1;
            let start = i;
            i = self.end_of_letters(start);
            if let Some(foreign) = Foreign::named(&self.scratch[start..i]) {
                i = self.convert_foreign_character(conversion, foreign, start, i);
            }
            let start = i;
            i = self.end_of_special_text(start);
            conversion.convert(&mut self.scratch[start..i]);
        }
        i - 1
    }

    pub(super) fn end_of_letters(&self, start: usize) -> usize {
        let rest = &self.scratch[start.min(self.scratch.len())..];
        start + rest.iter().take_while(|&&c| tables::is_alpha(c)).count()
    }

    /// Moves to the next control sequence or the end of the special character.
    fn end_of_special_text(&mut self, start: usize) -> usize {
        let mut i = start;
        while i < self.scratch.len() && self.brace_level > 0 && self.scratch[i] != b'\\' {
            match self.scratch[i] {
                b'}' => self.brace_level -= 1,
                b'{' => self.brace_level += 1,
                _ => {}
            }
            i += 1;
        }
        i
    }

    fn convert_foreign_character(
        &mut self,
        conversion: Conversion,
        foreign: Foreign,
        start: usize,
        end: usize,
    ) -> usize {
        match conversion {
            Conversion::Title | Conversion::Lower if foreign.is_upper() => {
                self.scratch[start..end].make_ascii_lowercase();
            }
            Conversion::Upper => match foreign {
                Foreign::L | Foreign::O | Foreign::Oe | Foreign::Ae | Foreign::Aa => {
                    self.scratch[start..end].make_ascii_uppercase();
                }
                Foreign::DotlessI | Foreign::DotlessJ | Foreign::Ss => {
                    self.scratch[start..end].make_ascii_uppercase();
                    let rest = &self.scratch[end..];
                    let white = rest.iter().take_while(|&&c| tables::is_white(c)).count();
                    self.scratch.drain(end..end + white);
                    self.scratch.remove(start - 1);
                    return end - 1;
                }
                _ => {}
            },
            _ => {}
        }
        end
    }

    fn chr_to_int(&mut self) -> Step {
        let mut value = 0;
        if let Some(s) = self.pop_text()? {
            if let &[c] = self.pool.get(s) {
                value = i32::from(c);
            } else {
                self.report.print("\"");
                self.print_string(s);
                self.execution_error("\" isn't a single character");
            }
        }
        self.push(Literal::Integer(value));
        Ok(())
    }

    fn duplicate(&mut self) -> Step {
        let literal = self.pop()?;
        match literal {
            Literal::Text(s) if self.is_temporary(s) => {
                self.push_again(s);
                self.push_copy(s)
            }
            _ => {
                self.push(literal);
                self.push(literal);
                Ok(())
            }
        }
    }

    fn is_empty(&mut self) -> Step {
        let literal = self.pop()?;
        let empty = match literal {
            Literal::Text(s) => self.pool.get(s).iter().all(|&c| tables::is_white(c)),
            Literal::MissingField(_) => true,
            Literal::Nothing => false,
            Literal::Integer(_) | Literal::Function(_) => {
                self.print_with_type(literal);
                self.execution_error(", not a string or missing field,");
                false
            }
        };
        self.push_flag(empty);
        Ok(())
    }

    fn is_missing(&mut self) -> Step {
        let literal = self.pop()?;
        if self.require_entry().is_none() {
            return Ok(());
        }
        if let Literal::Integer(_) | Literal::Function(_) = literal {
            self.print_with_type(literal);
            self.execution_error(", not a string or missing field,");
        }
        self.push_flag(matches!(literal, Literal::MissingField(_)));
        Ok(())
    }

    fn choose(&mut self) -> Step<Next> {
        let (otherwise, then, condition) = (self.pop()?, self.pop()?, self.pop()?);
        let Some(otherwise) = self.require_function(otherwise) else { return Ok(Next::Continue) };
        let Some(then) = self.require_function(then) else { return Ok(Next::Continue) };
        let Some(condition) = self.require_integer(condition) else { return Ok(Next::Continue) };
        Ok(Next::Call(if condition > 0 { then } else { otherwise }))
    }

    fn repeat(&mut self) -> Step {
        let (body, test) = (self.pop()?, self.pop()?);
        let Some(body) = self.require_function(body) else { return Ok(()) };
        let Some(test) = self.require_function(test) else { return Ok(()) };
        self.push_frame(Frame::While { test, body, testing: false })
    }

    fn int_to_chr(&mut self) -> Step {
        let literal = self.pop()?;
        let Some(n) = self.require_integer(literal) else {
            self.push_null();
            return Ok(());
        };
        match u8::try_from(n) {
            Ok(c) if c.is_ascii() => self.push_byte(c),
            _ => {
                self.execution_error(format!("{n} isn't valid ASCII"));
                self.push_null();
                Ok(())
            }
        }
    }

    fn int_to_str(&mut self) -> Step {
        let literal = self.pop()?;
        let Some(n) = self.require_integer(literal) else {
            self.push_null();
            return Ok(());
        };
        let text = n.to_string();
        self.pool.make_room(text.len(), &mut self.report)?;
        self.pool.append(text.as_bytes());
        self.push_new_string()
    }

    fn preamble(&mut self) -> Step {
        let strings = std::mem::take(&mut self.preambles);
        let loaded = self.load_scratch(&strings);
        self.preambles = strings;
        loaded?;
        self.push_scratch()
    }

    fn purify(&mut self) -> Step {
        let Some(s) = self.pop_text_or_push_null()? else { return Ok(()) };
        self.load_scratch(&[s])?;
        self.brace_level = 0;
        let (mut from, mut to) = (0, 0);
        while from < self.scratch.len() {
            let c = self.scratch[from];
            match tables::lex(c) {
                Lex::White | Lex::Separator => {
                    self.scratch[to] = b' ';
                    to += 1;
                }
                Lex::Alpha | Lex::Numeric => {
                    self.scratch[to] = c;
                    to += 1;
                }
                _ if c == b'{' => {
                    self.brace_level += 1;
                    if self.brace_level == 1 && self.scratch.get(from + 1) == Some(&b'\\') {
                        (from, to) = self.purify_special_character(from + 1, to);
                    }
                }
                _ if c == b'}' && self.brace_level > 0 => self.brace_level -= 1,
                _ => {}
            }
            from += 1;
        }
        self.scratch.truncate(to);
        self.push_scratch()
    }

    fn purify_special_character(&mut self, backslash: usize, to: usize) -> (usize, usize) {
        let (mut from, mut to) = (backslash, to);
        while from < self.scratch.len() && self.brace_level > 0 {
            from += 1;
            let start = from;
            from = self.end_of_letters(start);
            if let Some(foreign) = Foreign::named(&self.scratch[start..from]) {
                let kept = if foreign.is_two_letters_when_purified() { 2 } else { 1 };
                self.scratch.copy_within(start..start + kept, to);
                to += kept;
            }
            while from < self.scratch.len() && self.brace_level > 0 && self.scratch[from] != b'\\' {
                let c = self.scratch[from];
                match c {
                    b'}' => self.brace_level -= 1,
                    b'{' => self.brace_level += 1,
                    _ if matches!(tables::lex(c), Lex::Alpha | Lex::Numeric) => {
                        self.scratch[to] = c;
                        to += 1;
                    }
                    _ => {}
                }
                from += 1;
            }
        }
        (from - 1, to)
    }

    fn substring(&mut self) -> Step {
        let (length, start, text) = (self.pop()?, self.pop()?, self.pop()?);
        let Some(length) = self.require_integer(length) else {
            self.push_null();
            return Ok(());
        };
        let Some(start) = self.require_integer(start) else {
            self.push_null();
            return Ok(());
        };
        let Some(s) = self.require_text(text) else {
            self.push_null();
            return Ok(());
        };
        let text = self.pool.range(s);
        let available = text.len();
        if length as i64 >= available as i64 && (start == 1 || start == -1) {
            self.push_again(s);
            return Ok(());
        }
        let distance = start.unsigned_abs() as usize;
        if length <= 0 || start == 0 || distance > available {
            self.push_null();
            return Ok(());
        }
        let skipped = distance - 1;
        let length = (length as usize).min(available - skipped);
        let part = if start > 0 {
            text.start + skipped..text.start + skipped + length
        } else {
            text.end - skipped - length..text.end - skipped
        };
        if start == 1 && self.is_temporary(s) {
            self.pool.set_start(s + 1, part.end);
            self.pool.unflush();
            self.push(Literal::Text(s));
            return Ok(());
        }
        self.pool.make_room(length, &mut self.report)?;
        self.pool.append_copy(part);
        self.push_new_string()
    }

    fn swap(&mut self) -> Step {
        let (top, below) = (self.pop()?, self.pop()?);
        match (top, below) {
            (Literal::Text(a), Literal::Text(b)) if self.is_temporary(a) && self.is_temporary(b) => {
                self.load_scratch(&[b])?;
                self.pool.append_copy(self.pool.range(a));
                self.push_new_string()?;
                self.push_scratch()
            }
            (_, Literal::Text(b)) => {
                if let Literal::Text(a) = top {
                    self.push_again(a);
                } else {
                    self.push(top);
                }
                self.push_again(b);
                Ok(())
            }
            (Literal::Text(a), _) => {
                self.push_again(a);
                self.push(below);
                Ok(())
            }
            _ => {
                self.push(top);
                self.push(below);
                Ok(())
            }
        }
    }

    fn text_length(&mut self) -> Step {
        let Some(s) = self.pop_text_or_push_null()? else { return Ok(()) };
        let (characters, ..) = count_text_characters(self.pool.get(s), usize::MAX);
        self.push(Literal::Integer(characters as i32));
        Ok(())
    }

    fn text_prefix(&mut self) -> Step {
        let (wanted, text) = (self.pop()?, self.pop()?);
        let Some(wanted) = self.require_integer(wanted) else {
            self.push_null();
            return Ok(());
        };
        let Some(s) = self.require_text(text) else {
            self.push_null();
            return Ok(());
        };
        let Some(wanted) = usize::try_from(wanted).ok().filter(|&n| n > 0) else {
            self.push_null();
            return Ok(());
        };
        let (_, length, open_braces) = count_text_characters(self.pool.get(s), wanted);
        self.pool.make_room(open_braces + length, &mut self.report)?;
        let start = self.pool.range(s).start;
        if self.is_temporary(s) {
            self.pool.set_end(start + length);
        } else {
            self.pool.append_copy(start..start + length);
        }
        self.pool.append(&vec![b'}'; open_braces]);
        self.push_new_string()
    }

    fn entry_type(&mut self) -> Step {
        if let Some(entry) = self.require_entry() {
            let name = match self.cites[entry].entry_type {
                super::EntryType::Function(at) => self.table.text(at),
                _ => self.null,
            };
            self.push(Literal::Text(name));
        }
        Ok(())
    }

    fn warning(&mut self) -> Step {
        let Some(s) = self.pop_text()? else { return Ok(()) };
        if let Some(entry) = self.entry {
            let key = self.cites[entry].key;
            self.report.set_entry(self.pool.get(key));
        }
        self.report.print("Warning--");
        self.print_string(s);
        self.report.print("\n");
        self.report.mark_warning();
        Ok(())
    }

    fn width(&mut self) -> Step {
        let mut width = 0i32;
        if let Some(s) = self.pop_text()? {
            self.load_scratch(&[s])?;
            self.brace_level = 0;
            let mut i = 0;
            while i < self.scratch.len() {
                let c = self.scratch[i];
                match c {
                    b'{' => {
                        self.brace_level += 1;
                        if self.brace_level == 1 && self.scratch.get(i + 1) == Some(&b'\\') {
                            i = self.add_special_character_width(i + 1, &mut width);
                        } else {
                            width = width.wrapping_add(tables::width(c));
                        }
                    }
                    b'}' => {
                        self.close_brace(s);
                        width = width.wrapping_add(tables::width(c));
                    }
                    _ => width = width.wrapping_add(tables::width(c)),
                }
                i += 1;
            }
            self.check_braces_closed(s);
        }
        self.push(Literal::Integer(width));
        Ok(())
    }

    fn add_special_character_width(&mut self, backslash: usize, width: &mut i32) -> usize {
        let mut i = backslash;
        while i < self.scratch.len() && self.brace_level > 0 {
            i += 1;
            let start = i;
            i = self.end_of_letters(start);
            if i < self.scratch.len() && i == start {
                i += 1;
            } else if let Some(foreign) = Foreign::named(&self.scratch[start..i]) {
                *width = width.wrapping_add(foreign.width(self.scratch[start]));
            }
            while i < self.scratch.len() && tables::is_white(self.scratch[i]) {
                i += 1;
            }
            while i < self.scratch.len() && self.brace_level > 0 && self.scratch[i] != b'\\' {
                match self.scratch[i] {
                    b'}' => self.brace_level -= 1,
                    b'{' => self.brace_level += 1,
                    c => *width = width.wrapping_add(tables::width(c)),
                }
                i += 1;
            }
        }
        i - 1
    }

    /// Adds a string to the output line, breaking it where it is too long.
    fn write(&mut self, s: StrNumber) -> Step {
        while self.out.len() + self.pool.length(s) > self.buffer_size.get() {
            self.buffer_size.grow(&mut self.report)?;
        }
        self.out.extend_from_slice(self.pool.get(s));
        while self.out.len() > self.options.max_print_line {
            let Some(break_at) = line_break(&self.out, self.options.max_print_line) else { break };
            output_line(&mut self.bbl, &self.out[..break_at]);
            self.out.splice(..=break_at, *b"  ");
        }
        Ok(())
    }

    fn end_output_line(&mut self) {
        output_line(&mut self.bbl, &self.out);
        self.out.clear();
    }
}

/// Outputs a line without its trailing white space, but nothing at all for a
/// line that has only white space.
fn output_line(bbl: &mut Vec<u8>, line: &[u8]) {
    let length = line.iter().rposition(|&c| !tables::is_white(c)).map_or(0, |i| i + 1);
    if length > 0 || line.is_empty() {
        bbl.extend_from_slice(&line[..length]);
        bbl.push(b'\n');
    }
}

/// The white space at which to break a line: the last one within the limit,
/// or else the last of the first run beyond it.
fn line_break(line: &[u8], limit: usize) -> Option<usize> {
    if let Some(i) = line[MIN_PRINT_LINE..=limit].iter().rposition(|&c| tables::is_white(c)) {
        return Some(MIN_PRINT_LINE + i);
    }
    let first = limit + 1 + line[limit + 1..].iter().position(|&c| tables::is_white(c))?;
    let run = line[first..].iter().take_while(|&&c| tables::is_white(c)).count();
    Some(first + run - 1)
}

/// Scans up to `wanted` text characters, where a special character counts as
/// one and braces do not count. Returns the number found, the bytes scanned
/// and the number of braces left open.
fn count_text_characters(text: &[u8], wanted: usize) -> (usize, usize, usize) {
    let (mut found, mut i, mut depth) = (0, 0, 0usize);
    while i < text.len() && found < wanted {
        i += 1;
        match text[i - 1] {
            b'{' => {
                depth += 1;
                if depth == 1 && text.get(i) == Some(&b'\\') {
                    i += 1;
                    while i < text.len() && depth > 0 {
                        match text[i] {
                            b'}' => depth -= 1,
                            b'{' => depth += 1,
                            _ => {}
                        }
                        i += 1;
                    }
                    found += 1;
                }
            }
            b'}' => depth = depth.saturating_sub(1),
            _ => found += 1,
        }
    }
    (found, i, depth)
}
