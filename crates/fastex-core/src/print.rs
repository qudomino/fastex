use crate::cmd::Cmd;
use crate::codes;
use crate::cs::CsName;
use crate::engine::{Engine, History, Interaction, R, Stop};
use crate::segments::Uses;
use crate::state::{Glue, Meaning};
use crate::token::{CsId, Token};
use std::ops::Range;

pub const MAX_ERROR_LINE: usize = 255;
const UNITY: i32 = 0x10000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Selector(pub u8);

impl Selector {
    pub const NO_PRINT: Selector = Selector(16);
    pub const TERM_ONLY: Selector = Selector(17);
    pub const LOG_ONLY: Selector = Selector(18);
    pub const TERM_AND_LOG: Selector = Selector(19);
    pub const PSEUDO: Selector = Selector(20);
    pub const NEW_STRING: Selector = Selector(21);

    pub fn decr(self) -> Selector {
        Selector(self.0 - 1)
    }

    pub fn incr(self) -> Selector {
        Selector(self.0 + 1)
    }

    fn odd(self) -> bool {
        self.0 % 2 == 1
    }
}

/// A line number that was printed on the terminal or in the log, and nowhere else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrintedLine {
    /// The file whose line it is, as numbered by [`crate::spans::Spans`], or 0 for the
    /// text of a `\scantokens`.
    pub file: u32,
    pub line: u32,
    pub term: Range<usize>,
    pub log: Range<usize>,
    /// The entry of the provenance record whose text repeats it, and where in the text.
    pub message: Option<(usize, Range<usize>)>,
}

/// How much had been printed, and how long the provenance record was, at some point.
#[derive(Clone, Copy, Default)]
pub(crate) struct PrintedUpTo {
    pub term: usize,
    pub log: usize,
    pub entries: usize,
}

impl PrintedLine {
    /// The number in an output that has `to` where this one has `from`.
    pub(crate) fn rebased(&self, from: PrintedUpTo, to: PrintedUpTo) -> PrintedLine {
        let shift = |r: &Range<usize>, from: usize, to: usize| r.start - from + to..r.end - from + to;
        PrintedLine {
            term: shift(&self.term, from.term, to.term),
            log: shift(&self.log, from.log, to.log),
            message: self.message.as_ref().map(|(entry, at)| (entry - from.entries + to.entries, at.clone())),
            ..*self
        }
    }
}

pub struct Out {
    pub selector: Selector,
    pub term: Vec<u8>,
    pub log: Vec<u8>,
    pub printed_lines: Vec<PrintedLine>,
    pub term_offset: usize,
    pub file_offset: usize,
    pub tally: usize,
    pub trick_buf: [u32; MAX_ERROR_LINE],
    pub trick_count: usize,
    pub first_count: usize,
    pub string: Vec<u32>,
    pub writes: Vec<Option<Vec<u8>>>,
    pub printable: [bool; 256],
    pub error_line: usize,
    pub half_error_line: usize,
    pub max_print_line: usize,
    pub log_openout: bool,
}

impl Default for Out {
    fn default() -> Self {
        Out {
            selector: Selector::TERM_ONLY,
            term: Vec::new(),
            log: Vec::new(),
            printed_lines: Vec::new(),
            term_offset: 0,
            file_offset: 0,
            tally: 0,
            trick_buf: [0; MAX_ERROR_LINE],
            trick_count: 0,
            first_count: 0,
            string: Vec::new(),
            writes: (0..16).map(|_| None).collect(),
            printable: std::array::from_fn(|c| (32..=126).contains(&c)),
            error_line: 79,
            half_error_line: 50,
            max_print_line: 79,
            log_openout: true,
        }
    }
}

fn push_char(buf: &mut Vec<u8>, c: u32) {
    if c < 256 {
        buf.push(c as u8);
    } else if let Some(ch) = char::from_u32(c) {
        let mut b = [0; 4];
        buf.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
    }
}

impl Out {
    pub fn is_printable(&self, c: u32) -> bool {
        self.printable.get(c as usize).copied().unwrap_or(false)
    }

    fn put(&mut self, c: u32) {
        match self.selector {
            Selector::TERM_AND_LOG => {
                push_char(&mut self.term, c);
                push_char(&mut self.log, c);
                self.term_offset += 1;
                self.file_offset += 1;
                if self.term_offset == self.max_print_line {
                    self.term.push(b'\n');
                    self.term_offset = 0;
                }
                if self.file_offset == self.max_print_line {
                    self.log.push(b'\n');
                    self.file_offset = 0;
                }
            }
            Selector::LOG_ONLY => {
                push_char(&mut self.log, c);
                self.file_offset += 1;
                if self.file_offset == self.max_print_line {
                    self.ln();
                }
            }
            Selector::TERM_ONLY => {
                push_char(&mut self.term, c);
                self.term_offset += 1;
                if self.term_offset == self.max_print_line {
                    self.ln();
                }
            }
            Selector::NO_PRINT => {}
            Selector::PSEUDO => {
                if self.tally < self.trick_count {
                    self.trick_buf[self.tally % self.error_line] = c;
                }
            }
            Selector::NEW_STRING => self.string.push(c),
            Selector(n) => {
                if let Some(w) = &mut self.writes[n as usize] {
                    push_char(w, c);
                }
            }
        }
        self.tally += 1;
    }

    pub fn ln(&mut self) {
        match self.selector {
            Selector::TERM_AND_LOG => {
                self.term.push(b'\n');
                self.log.push(b'\n');
                self.term_offset = 0;
                self.file_offset = 0;
            }
            Selector::LOG_ONLY => {
                self.log.push(b'\n');
                self.file_offset = 0;
            }
            Selector::TERM_ONLY => {
                self.term.push(b'\n');
                self.term_offset = 0;
            }
            Selector::NO_PRINT | Selector::PSEUDO | Selector::NEW_STRING => {}
            Selector(n) => {
                if let Some(w) = &mut self.writes[n as usize] {
                    w.push(b'\n');
                }
            }
        }
    }
}

pub fn hex_digit(d: u32) -> u32 {
    if d < 10 { b'0' as u32 + d } else { b'a' as u32 + d - 10 }
}

impl Engine {
    fn new_line_char(&self) -> i32 {
        self.st.eqtb.int(codes::NEW_LINE_CHAR_CODE)
    }

    pub fn print_ln(&mut self) {
        self.out.ln();
    }

    pub fn print_char(&mut self, c: u32) {
        if c as i32 == self.new_line_char() && self.out.selector < Selector::PSEUDO {
            self.out.ln();
            return;
        }
        self.out.put(c);
    }

    pub fn print_raw(&mut self, s: &str) {
        for c in s.chars() {
            self.print_char(c as u32);
        }
    }

    pub fn print(&mut self, c: u32) {
        if self.out.selector > Selector::PSEUDO {
            self.print_char(c);
            return;
        }
        if c as i32 == self.new_line_char() && self.out.selector < Selector::PSEUDO {
            self.out.ln();
            return;
        }
        if c < 256 && !self.out.is_printable(c) {
            self.out.put(b'^' as u32);
            self.out.put(b'^' as u32);
            if c < 64 {
                self.out.put(c + 64);
            } else if c < 128 {
                self.out.put(c - 64);
            } else {
                self.out.put(hex_digit(c / 16));
                self.out.put(hex_digit(c % 16));
            }
        } else {
            self.out.put(c);
        }
    }

    pub fn slow_print(&mut self, s: &str) {
        for c in s.chars() {
            self.print(c as u32);
        }
    }

    pub fn print_nl(&mut self, s: &str) {
        self.segments.uses(Uses::PRINTER);
        let sel = self.out.selector;
        if sel < Selector::NO_PRINT
            || (self.out.term_offset > 0 && sel.odd())
            || (self.out.file_offset > 0 && sel >= Selector::LOG_ONLY)
        {
            self.print_ln();
        }
        self.print_raw(s);
    }

    pub fn print_esc(&mut self, s: &str) {
        let c = self.st.eqtb.int(codes::ESCAPE_CHAR_CODE);
        if (0..256).contains(&c) {
            self.print(c as u32);
        }
        self.slow_print(s);
    }

    pub fn print_esc_char(&mut self, ch: u32) {
        let c = self.st.eqtb.int(codes::ESCAPE_CHAR_CODE);
        if (0..256).contains(&c) {
            self.print(c as u32);
        }
        self.print(ch);
    }

    pub fn print_int(&mut self, n: i32) {
        let s = n.to_string();
        self.print_raw(&s);
    }

    pub(crate) fn print_number_of_this_line(&mut self) {
        if !self.reads_a_text_begun_in_this_segment() {
            self.segments.uses(Uses::LINE_NUMBERS);
        }
        self.print_correctable_line_number(self.line, self.line_file);
    }

    pub(crate) fn print_earlier_line_number(&mut self, line: i32, file: Option<u32>) {
        self.segments.uses(Uses::LINE_NUMBERS);
        self.print_correctable_line_number(line, file);
    }

    /// Prints the number of a line of the file that `file` numbers, so that a cut-off can
    /// correct it.
    fn print_correctable_line_number(&mut self, line: i32, file: Option<u32>) {
        let (term, log) = (self.out.term.len(), self.out.log.len());
        self.print_int(line);
        let (term, log) = (term..self.out.term.len(), log..self.out.log.len());
        match (file, u32::try_from(line)) {
            (Some(file), Ok(line)) if !(term.is_empty() && log.is_empty()) => {
                self.out.printed_lines.push(PrintedLine { file, line, term, log, message: None });
            }
            _ => self.line_numbers_read += 1,
        }
    }

    pub fn print_hex(&mut self, n: i32) {
        self.print_char(b'"' as u32);
        let s = format!("{:X}", n);
        self.print_raw(&s);
    }

    pub fn print_scaled(&mut self, mut s: i32) {
        if s < 0 {
            self.print_char(b'-' as u32);
            s = -s;
        }
        self.print_int(s / UNITY);
        self.print_char(b'.' as u32);
        let mut s = 10 * (s % UNITY) + 5;
        let mut delta = 10;
        loop {
            if delta > UNITY {
                s += 0x8000 - 50000;
            }
            self.print_char(b'0' as u32 + (s / UNITY) as u32);
            s = 10 * (s % UNITY);
            delta *= 10;
            if s <= delta {
                break;
            }
        }
    }

    pub fn print_glue(&mut self, d: i32, order: u8, unit: &str) {
        self.print_scaled(d);
        if order > 3 {
            self.print_raw("foul");
        } else if order > 0 {
            self.print_raw("fil");
            for _ in 1..order {
                self.print_char(b'l' as u32);
            }
        } else if !unit.is_empty() {
            self.print_raw(unit);
        }
    }

    pub fn print_spec(&mut self, g: &Glue, unit: &str) {
        self.print_scaled(g.width);
        if !unit.is_empty() {
            self.print_raw(unit);
        }
        if g.stretch != 0 {
            self.print_raw(" plus ");
            self.print_glue(g.stretch, g.stretch_order, unit);
        }
        if g.shrink != 0 {
            self.print_raw(" minus ");
            self.print_glue(g.shrink, g.shrink_order, unit);
        }
    }

    pub fn print_roman_int(&mut self, mut n: i32) {
        let digits = b"m2d5c2l5x2v5i";
        let mut j = 0usize;
        let mut v = 1000;
        loop {
            while n >= v {
                self.print_char(digits[j] as u32);
                n -= v;
            }
            if n <= 0 {
                return;
            }
            let mut k = j + 2;
            let mut u = v / (digits[k - 1] - b'0') as i32;
            if digits[k - 1] == b'2' {
                k += 2;
                u /= (digits[k - 1] - b'0') as i32;
            }
            if n + u >= v {
                self.print_char(digits[k] as u32);
                n += u;
            } else {
                j += 2;
                v /= (digits[j - 1] - b'0') as i32;
            }
        }
    }

    fn cs_chars(&self, cs: CsId) -> Vec<u32> {
        if let Some(t) = self.font_id_text_of_cs(cs) {
            return t.chars().map(|c| c as u32).collect();
        }
        match self.cs.name(cs) {
            CsName::Multi(s) => s.chars().map(|c| c as u32).collect(),
            CsName::Frozen(_, s) => s.chars().map(|c| c as u32).collect(),
            CsName::FontId(_, s) => s.chars().map(|c| c as u32).collect(),
            CsName::Active(c) | CsName::Single(c) => vec![*c],
        }
    }

    pub fn print_cs(&mut self, cs: CsId) {
        if let Some(t) = self.font_id_text_of_cs(cs) {
            self.print_esc(&t);
            self.print_char(b' ' as u32);
            return;
        }
        match self.cs.name(cs).clone() {
            CsName::Active(c) => self.print(c),
            CsName::Single(c) => {
                self.print_esc_char(c);
                if self.st.eqtb.cat(c) == Cmd::LETTER.0 as i32 {
                    self.print_char(b' ' as u32);
                }
            }
            CsName::Multi(s) if s.is_empty() => {
                self.print_esc("csname");
                self.print_esc("endcsname");
                self.print_char(b' ' as u32);
            }
            CsName::Multi(s) => {
                self.print_esc(&s);
                self.print_char(b' ' as u32);
            }
            CsName::Frozen(_, s) => {
                self.print_esc(s);
                self.print_char(b' ' as u32);
            }
            CsName::FontId(_, s) => {
                self.print_esc(&s);
                self.print_char(b' ' as u32);
            }
        }
    }

    pub fn sprint_cs(&mut self, cs: CsId) {
        if let Some(t) = self.font_id_text_of_cs(cs) {
            self.print_esc(&t);
            return;
        }
        match self.cs.name(cs).clone() {
            CsName::Active(c) => self.print(c),
            CsName::Single(c) => self.print_esc_char(c),
            CsName::Multi(s) if s.is_empty() => {
                self.print_esc("csname");
                self.print_esc("endcsname");
            }
            CsName::Multi(s) => self.print_esc(&s),
            CsName::Frozen(_, s) => self.print_esc(s),
            CsName::FontId(_, s) => self.print_esc(&s),
        }
    }

    pub fn cs_text(&self, cs: CsId) -> String {
        self.cs_chars(cs).into_iter().filter_map(char::from_u32).collect()
    }

    pub fn show_token_list(&mut self, toks: &[Token], magic: Option<usize>, limit: usize) {
        let mut match_chr = b'#' as u32;
        let mut n = b'0' as u32;
        self.out.tally = 0;
        let mut i = 0;
        while i < toks.len() && self.out.tally < limit {
            if magic == Some(i) {
                self.set_trick_count();
            }
            let t = toks[i];
            if t.is_cs() {
                self.print_cs(t.cs_id());
            } else {
                let c = t.chr();
                match t.cmd() {
                    Cmd::LEFT_BRACE
                    | Cmd::RIGHT_BRACE
                    | Cmd::MATH_SHIFT
                    | Cmd::TAB_MARK
                    | Cmd::SUP_MARK
                    | Cmd::SUB_MARK
                    | Cmd::SPACER
                    | Cmd::LETTER
                    | Cmd::OTHER_CHAR => self.print(c),
                    Cmd::MAC_PARAM => {
                        self.print(c);
                        self.print(c);
                    }
                    Cmd::OUT_PARAM => {
                        self.print(match_chr);
                        if c <= 9 {
                            self.print_char(c + b'0' as u32);
                        } else {
                            self.print_char(b'!' as u32);
                            return;
                        }
                    }
                    Cmd::MATCH => {
                        match_chr = c;
                        self.print(c);
                        n += 1;
                        self.print_char(n);
                        if n > b'9' as u32 {
                            return;
                        }
                    }
                    Cmd::END_MATCH => {
                        if c == 0 {
                            self.print_raw("->");
                        }
                    }
                    _ => self.print_esc("BAD."),
                }
            }
            i += 1;
        }
        if i < toks.len() {
            self.print_esc("ETC.");
        }
    }

    pub fn token_show(&mut self, toks: &[Token]) {
        self.show_token_list(toks, None, 10_000_000);
    }

    pub fn set_trick_count(&mut self) {
        let o = &mut self.out;
        o.first_count = o.tally;
        o.trick_count = (o.tally + 1 + o.error_line - o.half_error_line).max(o.error_line);
    }

    fn chr_cmd(&mut self, s: &str, chr: u32) {
        self.print_raw(s);
        self.print(chr);
    }

    pub fn print_size(&mut self, s: u32) {
        match s {
            0 => self.print_esc("textfont"),
            codes::SCRIPT_SIZE => self.print_esc("scriptfont"),
            _ => self.print_esc("scriptscriptfont"),
        }
    }

    pub fn print_cmd_chr(&mut self, cmd: Cmd, chr: u32) {
        match cmd {
            Cmd::LEFT_BRACE => self.chr_cmd("begin-group character ", chr),
            Cmd::RIGHT_BRACE => self.chr_cmd("end-group character ", chr),
            Cmd::MATH_SHIFT => self.chr_cmd("math shift character ", chr),
            Cmd::MAC_PARAM => self.chr_cmd("macro parameter character ", chr),
            Cmd::SUP_MARK => self.chr_cmd("superscript character ", chr),
            Cmd::SUB_MARK => self.chr_cmd("subscript character ", chr),
            Cmd::ENDV => self.print_raw("end of alignment template"),
            Cmd::SPACER => self.chr_cmd("blank space ", chr),
            Cmd::LETTER => self.chr_cmd("the letter ", chr),
            Cmd::OTHER_CHAR => self.chr_cmd("the character ", chr),
            Cmd::TAB_MARK if chr != codes::SPAN_CODE => self.chr_cmd("alignment tab character ", chr),
            Cmd::ASSIGN_INT | Cmd::ASSIGN_DIMEN | Cmd::ASSIGN_GLUE | Cmd::ASSIGN_MU_GLUE | Cmd::ASSIGN_TOKS
                if chr & REGISTER_FLAG != 0 =>
            {
                let name = match cmd {
                    Cmd::ASSIGN_INT => "count",
                    Cmd::ASSIGN_DIMEN => "dimen",
                    Cmd::ASSIGN_GLUE => "skip",
                    Cmd::ASSIGN_MU_GLUE => "muskip",
                    _ => "toks",
                };
                self.print_esc(name);
                self.print_int((chr & !REGISTER_FLAG) as i32);
            }
            Cmd::CHAR_GIVEN => {
                self.print_esc("char");
                self.print_hex(chr as i32);
            }
            Cmd::MATH_GIVEN => {
                self.print_esc("mathchar");
                self.print_hex(chr as i32);
            }
            Cmd::SET_FONT => {
                self.print_raw("select font ");
                self.print_font_and_size(chr);
            }
            Cmd::UNDEFINED_CS => self.print_raw("undefined"),
            Cmd::CALL | Cmd::LONG_CALL | Cmd::OUTER_CALL | Cmd::LONG_OUTER_CALL => self.print_raw("macro"),
            Cmd::END_TEMPLATE => self.print_esc("outer endtemplate"),
            Cmd::IGNORE_SPACES if chr == 1 => self.print_esc("pdfprimitive"),
            Cmd::IF_TEST if chr >= codes::UNLESS_CODE => {
                self.print_esc("unless");
                self.print_cmd_chr(cmd, chr % codes::UNLESS_CODE);
            }
            Cmd::RELAX => self.print_esc("relax"),
            _ => match self.prim_names.get(&(cmd, chr)) {
                Some(&name) => self.print_esc(name),
                None => self.print_raw("[unknown command code!]"),
            },
        }
    }

    pub fn print_macro_prefix(&mut self, m: &crate::token::Macro) {
        if m.flags.protected() {
            self.print_esc("protected");
        }
        if m.flags.long() {
            self.print_esc("long");
        }
        if m.flags.outer() {
            self.print_esc("outer");
        }
        if m.flags.0 != 0 {
            self.print_char(b' ' as u32);
        }
    }

    pub fn print_meaning_of(&mut self, m: &Meaning) {
        match m {
            Meaning::Macro(mac) => {
                let mac = mac.clone();
                self.note_macro_body_read(&mac);
                self.print_macro_prefix(&mac);
                self.print_raw("macro");
                self.print_char(b':' as u32);
                self.print_ln();
                self.token_show(&mac.toks);
            }
            Meaning::Simple(cmd, chr) => {
                self.print_cmd_chr(*cmd, *chr);
                if *cmd >= Cmd::CALL {
                    self.print_char(b':' as u32);
                    self.print_ln();
                } else if *cmd == Cmd::TOP_BOT_MARK && *chr < codes::MARKS_CODE {
                    self.print_char(b':' as u32);
                    self.print_ln();
                    self.segments.uses(Uses::OUTSIDE);
                    let mark = self.cur_mark[*chr as usize].clone();
                    if let Some(t) = mark {
                        self.token_show(&t.toks);
                    }
                }
            }
        }
    }

    pub fn print_font_and_size(&mut self, f: u32) {
        let name = self.fonts[f as usize].name.clone();
        self.slow_print(&name);
        let (size, dsize) = (self.fonts[f as usize].size, self.fonts[f as usize].dsize);
        if size != dsize {
            self.print_raw(" at ");
            self.print_scaled(size);
            self.print_raw("pt");
        }
    }

    pub fn print_err(&mut self, s: &str) {
        self.print_nl("! ");
        self.begin_message_capture();
        self.print_raw(s);
    }

    pub fn help(&mut self, lines: &[&'static str]) {
        self.help_lines.clear();
        self.help_lines.extend_from_slice(lines);
    }

    pub(crate) fn warning_issued(&mut self) {
        self.segments.uses(Uses::WARNS);
        if self.history == History::Spotless {
            self.history = History::WarningIssued;
        }
    }

    pub fn begin_diagnostic(&mut self) {
        self.diag_old_selector = self.out.selector;
        if self.st.eqtb.int(codes::TRACING_ONLINE_CODE) <= 0 && self.out.selector == Selector::TERM_AND_LOG {
            self.out.selector = self.out.selector.decr();
            self.warning_issued();
        }
    }

    pub fn end_diagnostic(&mut self, blank_line: bool) {
        self.print_nl("");
        if blank_line {
            self.print_ln();
        }
        self.out.selector = self.diag_old_selector;
    }

    pub fn normalize_selector(&mut self) {
        self.out.selector = if self.log_opened { Selector::TERM_AND_LOG } else { Selector::TERM_ONLY };
        if self.job_name.is_none() {
            self.open_log_file();
        }
        if self.interaction == Interaction::Batch {
            self.out.selector = self.out.selector.decr();
        }
    }

    pub fn error(&mut self) -> R<()> {
        self.segments.uses(Uses::OUTSIDE);
        if self.history < History::ErrorMessageIssued {
            self.history = History::ErrorMessageIssued;
        }
        if self.prov.enabled
            && let Some(message) = self.captured_message()
        {
            let mut text = format!("{message}.");
            for line in &self.help_lines {
                text.push('\n');
                text.push_str(line);
            }
            let (site, end) = (self.prov_site(), self.read_position());
            self.note_message(crate::provenance::MessageKind::Error, text, site, end);
        }
        self.print_char(b'.' as u32);
        self.show_context();
        if self.interaction == Interaction::ErrorStop {
            self.print_ln();
            return Err(self.prompt_input("? "));
        }
        self.error_count += 1;
        if self.error_count == 100 {
            self.print_nl("(That makes 100 errors; please try again.)");
            self.history = History::FatalErrorStop;
            return Err(Stop::Fatal);
        }
        if self.interaction > Interaction::Batch {
            self.out.selector = self.out.selector.decr();
        }
        if self.use_err_help {
            self.print_ln();
            self.give_err_help();
        } else {
            let lines = std::mem::take(&mut self.help_lines);
            for l in &lines {
                self.print_nl(l);
            }
        }
        self.print_ln();
        if self.interaction > Interaction::Batch {
            self.out.selector = self.out.selector.incr();
        }
        self.print_ln();
        Ok(())
    }

    pub fn prompt_input(&mut self, prompt: &str) -> Stop {
        self.print_raw(prompt);
        if let crate::input::InputLevel::File(f) = &mut self.cur {
            f.limit = -1;
        }
        self.fatal_error("End of file on the terminal!")
    }

    pub fn give_err_help(&mut self) {
        let t = self.st.eqtb.toks_par(codes::ERR_HELP_LOC).clone();
        if let Some(t) = t {
            self.token_show(&t.toks);
        }
    }

    pub fn succumb(&mut self) -> Stop {
        if self.interaction == Interaction::ErrorStop {
            self.interaction = Interaction::Scroll;
        }
        if self.log_opened {
            let _ = self.error();
        }
        self.history = History::FatalErrorStop;
        Stop::Fatal
    }

    pub fn fatal_error(&mut self, s: &'static str) -> Stop {
        self.normalize_selector();
        self.print_err("Emergency stop");
        self.help(&[s]);
        self.succumb()
    }

    pub fn overflow(&mut self, s: &str, n: usize) -> Stop {
        self.normalize_selector();
        self.print_err("TeX capacity exceeded, sorry [");
        self.print_raw(s);
        self.print_char(b'=' as u32);
        self.print_int(n as i32);
        self.print_char(b']' as u32);
        self.help(&["If you really absolutely need more capacity,", "you can ask a wizard to enlarge me."]);
        self.succumb()
    }

    pub fn record_unsupported(&mut self, what: String) {
        if self.prov.enabled {
            let (site, end) = (self.prov_site(), self.read_position());
            self.note_message(crate::provenance::MessageKind::Unsupported, what.clone(), site, end);
        }
        self.segments.uses(Uses::OUTSIDE);
        self.unsupported.push(crate::engine::Unsupported { what, line: self.line });
    }

    pub fn confusion(&mut self, s: &str) -> Stop {
        self.record_unsupported(format!("This can't happen ({s})"));
        self.normalize_selector();
        if self.history < History::ErrorMessageIssued {
            self.print_err("This can't happen (");
            self.print_raw(s);
            self.print_char(b')' as u32);
            self.help(&["I'm broken. Please show this to someone who can fix can fix"]);
        } else {
            self.print_err("I can't go on meeting you like this");
            self.help(&[
                "One of your faux pas seems to have wounded me deeply...",
                "in fact, I'm barely conscious. Please fix it and try again.",
            ]);
        }
        self.succumb()
    }
}

pub const REGISTER_FLAG: u32 = 1 << 20;

fn strtol(s: &[u8]) -> Option<(i64, &[u8])> {
    let mut i = s.iter().take_while(|b| b.is_ascii_whitespace()).count();
    let negative = match s.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let hex_follows = s.get(i + 2).is_some_and(|b| b.is_ascii_hexdigit());
    let (radix, start) = match (s.get(i), s.get(i + 1)) {
        (Some(b'0'), Some(b'x' | b'X')) if hex_follows => (16, i + 2),
        (Some(b'0'), _) => (8, i),
        _ => (10, i),
    };
    let len = s[start..].iter().take_while(|b| (**b as char).is_digit(radix)).count();
    if len == 0 {
        return None;
    }
    let text = std::str::from_utf8(&s[start..start + len]).ok()?;
    let value = i64::from_str_radix(text, radix).unwrap_or(i64::MAX);
    Some((if negative { -value } else { value }, &s[start + len..]))
}

fn tcx_number(s: &[u8], upper_bound: i64) -> Option<(i64, &[u8])> {
    strtol(s).filter(|&(n, _)| (0..=upper_bound).contains(&n))
}

impl Engine {
    /// What `-translate-file=name` does: web2c's `readtcxfile`, which sets the
    /// characters printed as themselves rather than in `^^` notation. Only identity
    /// translations are supported, since fastex reads and writes bytes unchanged.
    pub fn read_tcx_file(&mut self, name: &str) -> Result<(), String> {
        let has_suffix = name.rsplit('/').next().is_some_and(|n| n.contains('.'));
        let name = if has_suffix { name.to_string() } else { format!("{name}.tcx") };
        let path = self.fs.find_web2c(&name).ok_or_else(|| format!("Could not open char translation file `{name}'"))?;
        let data = self.fs.read(&path).ok_or_else(|| format!("cannot read {path}"))?;
        for line in data.split(|&b| b == b'\n') {
            let line = line.split(|&b| b == b'%').next().unwrap_or_default();
            let Some((first, rest)) = tcx_number(line, 255) else { continue };
            let (second, printable) = match tcx_number(rest, 255) {
                Some((second, rest)) => {
                    let printable = tcx_number(rest, 1).is_none_or(|(p, _)| p == 1);
                    (second, printable || (32..=126).contains(&second))
                }
                None => (first, true),
            };
            if first != second {
                return Err(format!(
                    "{path}: fastex supports only identity translations, but character {first} is mapped to {second}"
                ));
            }
            self.out.printable[second as usize] = printable;
        }
        Ok(())
    }
}
