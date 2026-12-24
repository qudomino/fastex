use crate::cmd::Cmd;
use crate::codes::{self, ELSE_CODE, FI_CODE, IF_CODE, OR_CODE, UNLESS_CODE};
use crate::cs::{CsName, Frozen};
use crate::engine::{Engine, R, RELAX_CHR, ScannerStatus};
use crate::input::{FileName, InputLevel, LineState, Source, TokLevel, TokenType};
use crate::scan::SPACE_TOKEN;
use crate::segments::Uses;
use crate::state::{Loc, Meaning, TRACING_STACK_LEVELS_CODE};
use crate::token::{CsId, Token};
use std::collections::VecDeque;
use std::rc::Rc;

#[derive(Clone, Copy)]
pub struct CondEntry {
    pub if_limit: u8,
    pub cur_if: u8,
    pub if_line: i32,
}

#[inline]
fn is_char(t: Token, cmd: Cmd) -> bool {
    !t.is_cs() && t.cmd() == cmd
}

#[inline]
fn is_match_or_end(t: Token) -> bool {
    !t.is_cs() && (t.cmd() == Cmd::MATCH || t.cmd() == Cmd::END_MATCH)
}

impl Engine {
    pub fn expand(&mut self) -> R<()> {
        let cv = self.cur_val;
        let cvl = self.cur_val_level;
        let radix = self.radix;
        let co = self.cur_order;
        let glue = self.cur_glue;
        self.expand_depth += 1;
        if self.expand_depth >= crate::engine::EXPAND_DEPTH {
            return Err(self.overflow("expansion depth", crate::engine::EXPAND_DEPTH));
        }
        let r = self.with_stack_for_expansion(Self::expand_inner);
        self.expand_depth -= 1;
        self.cur_val = cv;
        self.cur_val_level = cvl;
        self.radix = radix;
        self.cur_order = co;
        self.cur_glue = glue;
        r
    }

    fn expand_inner(&mut self) -> R<()> {
        loop {
            if self.cur_cmd >= Cmd::CALL {
                if self.cur_cmd < Cmd::END_TEMPLATE {
                    return self.macro_call();
                }
                self.cur_tok = Token::cs(self.frozen(Frozen::EndV));
                return self.back_input();
            }
            crate::stats::bump(crate::stats::Counter::PrimitiveExpansion);
            if self.int_par(codes::TRACING_COMMANDS_CODE) > 1 {
                self.show_cur_cmd_chr();
            }
            match self.cur_cmd {
                Cmd::TOP_BOT_MARK => {
                    self.segments.uses(Uses::OUTSIDE);
                    let t = self.cur_chr % codes::MARKS_CODE;
                    if self.cur_chr >= codes::MARKS_CODE {
                        self.scan_register_num()?;
                    } else {
                        self.cur_val = 0;
                    }
                    let mark = if self.cur_val == 0 {
                        self.cur_mark[t as usize].clone()
                    } else {
                        self.marks_class(self.cur_val as usize, t as usize)
                    };
                    if let Some(m) = mark {
                        self.begin_toks_param(&m, TokenType::MARK)?;
                    }
                }
                Cmd::EXPAND_AFTER => {
                    if self.cur_chr == 0 {
                        self.get_token()?;
                        let t = self.cur_tok;
                        self.get_token()?;
                        if self.cur_cmd > Cmd::MAX_COMMAND {
                            self.expand()?;
                        } else {
                            self.back_input()?;
                        }
                        self.cur_tok = t;
                        self.back_input()?;
                    } else {
                        self.get_token()?;
                        if self.cur_cmd == Cmd::IF_TEST && self.cur_chr != codes::IF_CASE_CODE {
                            self.cur_chr += UNLESS_CODE;
                            continue;
                        }
                        self.print_err("You can't use `");
                        self.print_esc("unless");
                        self.print_raw("' before `");
                        self.print_cmd_chr(self.cur_cmd, self.cur_chr);
                        self.print_char(b'\'' as u32);
                        self.help(&["Continue, and I'll forget that it ever happened."]);
                        self.back_error()?;
                    }
                }
                Cmd::NO_EXPAND => {
                    if self.cur_chr == 0 {
                        let s = self.scanner_status;
                        self.scanner_status = ScannerStatus::Normal;
                        self.get_token()?;
                        self.scanner_status = s;
                        let t = self.cur_tok;
                        self.back_input()?;
                        if t.is_cs() && t != Token::cs(self.frozen(Frozen::EndWrite)) {
                            self.prepend_to_backed(Token::cs(self.frozen(Frozen::DontExpand)));
                        }
                    } else {
                        let s = self.scanner_status;
                        self.scanner_status = ScannerStatus::Normal;
                        self.get_token()?;
                        self.scanner_status = s;
                        let prim = self.cur_cs.and_then(|cs| self.primitive_meaning(cs));
                        if let Some((cmd, chr)) = prim {
                            if cmd > Cmd::MAX_COMMAND {
                                self.cur_cmd = cmd;
                                self.cur_chr = chr;
                                self.cur_tok = Token::char(cmd, chr);
                                self.cur_cs = None;
                                continue;
                            }
                            self.back_input()?;
                            self.prepend_to_backed(Token::cs(self.frozen(Frozen::Primitive)));
                        }
                    }
                }
                Cmd::CS_NAME => {
                    let chars = self.scan_cs_name_chars()?;
                    let cs = self.cs.from_chars(&chars);
                    self.name_buf = chars;
                    let undefined = self.meaning(cs).cmd() == Cmd::UNDEFINED_CS;
                    if self.prov.enabled {
                        self.note_lookup(cs, !undefined);
                    }
                    if undefined {
                        self.define(Loc::Meaning(cs), Meaning::Simple(Cmd::RELAX, RELAX_CHR), false);
                        if self.prov.enabled {
                            self.note_implicit_definition();
                        }
                    }
                    self.cur_tok = Token::cs(cs);
                    self.back_input()?;
                }
                Cmd::CONVERT => self.conv_toks()?,
                Cmd::THE => self.ins_the_toks()?,
                Cmd::IF_TEST => self.conditional()?,
                Cmd::FI_OR_ELSE => {
                    if self.int_par(codes::TRACING_IFS_CODE) > 0 && self.int_par(codes::TRACING_COMMANDS_CODE) <= 1 {
                        self.show_cur_cmd_chr();
                    }
                    if self.cur_chr > self.if_limit as u32 {
                        if self.if_limit == IF_CODE as u8 {
                            self.insert_relax()?;
                        } else {
                            self.print_err("Extra ");
                            self.print_cmd_chr(Cmd::FI_OR_ELSE, self.cur_chr);
                            self.help(&["I'm ignoring this; it doesn't match any \\if."]);
                            self.error()?;
                        }
                    } else {
                        while self.cur_chr != FI_CODE {
                            self.pass_text()?;
                        }
                        self.pop_cond();
                    }
                }
                Cmd::INPUT => {
                    if self.cur_chr == 1 {
                        self.force_eof = true;
                    } else if self.cur_chr == 2 {
                        self.pseudo_start()?;
                    } else if self.name_in_progress {
                        self.insert_relax()?;
                    } else {
                        self.start_input()?;
                    }
                }
                _ => {
                    self.print_err("Undefined control sequence");
                    self.help(&[
                        "The control sequence at the end of the top line",
                        "of your error message was never \\def'ed. If you have",
                        "misspelled it (e.g., `\\hobx'), type `I' and the correct",
                        "spelling (e.g., `I\\hbox'). Otherwise just continue,",
                        "and I'll forget about whatever was undefined.",
                    ]);
                    self.error()?;
                }
            }
            return Ok(());
        }
    }

    fn primitive_meaning(&self, cs: CsId) -> Option<(Cmd, u32)> {
        let name = match self.cs.name(cs) {
            CsName::Multi(s) => s.to_string(),
            CsName::Single(c) => char::from_u32(*c)?.to_string(),
            _ => return None,
        };
        self.prim_lookup.get(name.as_str()).copied()
    }

    fn prepend_to_backed(&mut self, t: Token) {
        let param_start = self.param_stack.len();
        let level = std::mem::replace(&mut self.cur, InputLevel::terminal());
        self.cur = match level {
            InputLevel::Backed { tok, read: false } => InputLevel::Tokens(TokLevel {
                toks: Rc::from([t, tok]),
                loc: 0,
                kind: TokenType::BACKED_UP,
                name: None,
                param_start,
            }),
            InputLevel::Tokens(mut tl) if tl.kind == TokenType::BACKED_UP => {
                let mut v = vec![t];
                v.extend_from_slice(&tl.toks[tl.loc..]);
                tl.toks = v.into();
                tl.loc = 0;
                InputLevel::Tokens(tl)
            }
            other => other,
        };
    }

    pub fn insert_relax(&mut self) -> R<()> {
        self.cur_tok = Token::cs(self.cur_cs.unwrap_or_else(|| self.frozen(Frozen::Relax)));
        self.back_input()?;
        self.cur_tok = Token::cs(self.frozen(Frozen::Relax));
        self.back_input()?;
        if let InputLevel::Backed { tok, .. } = self.cur {
            let param_start = self.param_stack.len();
            self.cur = InputLevel::Tokens(TokLevel {
                toks: Rc::from([tok]),
                loc: 0,
                kind: TokenType::INSERTED,
                name: None,
                param_start,
            });
        }
        Ok(())
    }

    fn missing_endcsname(&mut self) -> R<()> {
        self.print_err("Missing ");
        self.print_esc("endcsname");
        self.print_raw(" inserted");
        self.help(&[
            "The control sequence marked <to be read again> should",
            "not appear between \\csname and \\endcsname.",
        ]);
        self.back_error()
    }

    /// The characters of a name up to `\endcsname`, in the buffer the caller gives back
    /// to `name_buf` for the next name.
    fn scan_cs_name_chars(&mut self) -> R<Vec<u32>> {
        let b = self.is_in_csname;
        self.is_in_csname = true;
        let mut chars = std::mem::take(&mut self.name_buf);
        chars.clear();
        loop {
            self.get_x_token()?;
            if self.cur_cs.is_some() {
                break;
            }
            chars.push(self.cur_tok.chr());
        }
        if self.cur_cmd != Cmd::END_CS_NAME {
            self.missing_endcsname()?;
        }
        self.is_in_csname = b;
        Ok(chars)
    }

    pub fn macro_call(&mut self) -> R<()> {
        self.check_interrupt()?;
        crate::stats::bump(crate::stats::Counter::MacroCall);
        self.note_call_site();
        let save_scanner_status = self.scanner_status;
        let save_warning_index = self.warning_index;
        let cs = self.cur_cs.expect("macros are reached through a control sequence");
        let from_file = |l: &InputLevel| matches!(l, InputLevel::File(f) if f.span_file != 0);
        let read_from_file = from_file(&self.cur)
            || matches!(self.cur, InputLevel::Backed { .. }) && self.input_stack.last().is_some_and(from_file);
        if self.prov.enabled {
            self.note_call(cs, read_from_file);
        }
        let follows_atoms = self.prov.enabled && self.mode.unsigned_abs() == codes::MMODE;
        let from_macro = follows_atoms && self.keep_math_calls_being_read();
        self.warning_index = Some(cs);
        let Meaning::Macro(mac) = self.meaning(cs).clone() else {
            unreachable!("call command without a macro meaning")
        };
        self.note_macro_body_read(&mac);
        if self.int_par(codes::TRACING_MACROS_CODE) > 0 {
            self.begin_diagnostic();
            let stack_levels = self.int_par(TRACING_STACK_LEVELS_CODE);
            let depth = self.input_stack.len() as i32;
            if stack_levels > 0 && depth >= stack_levels {
                self.print_char(b'~' as u32);
                self.print_char(b'~' as u32);
                self.print_cs(cs);
            } else {
                self.print_ln();
                if stack_levels > 0 {
                    self.print_char(b'~' as u32);
                    for _ in 0..depth {
                        self.print_char(b'.' as u32);
                    }
                }
                self.print_cs(cs);
                self.token_show(&mac.toks);
            }
            self.end_diagnostic(false);
        }
        let toks = &mac.toks;
        let mut args: [Option<Rc<[Token]>>; 9] = Default::default();
        let mut arg_count = 0;
        let mut r = 0usize;
        if !is_char(toks[r], Cmd::END_MATCH) {
            self.scanner_status = ScannerStatus::Matching;
            let mut unbalance: i32 = 0;
            self.long_state = mac.cmd();
            if self.long_state >= Cmd::OUTER_CALL {
                self.long_state = Cmd(self.long_state.0 - 2);
            }
            loop {
                self.arg_buf.clear();

                let mut match_chr = b'#' as u32;
                let mut m: i32 = 0;
                let mut rbrace_ptr: usize = 0;
                let s: Option<usize> = if !is_char(toks[r], Cmd::MATCH) {
                    None
                } else {
                    match_chr = toks[r].chr();
                    r += 1;
                    Some(r)
                };
                'found: loop {
                    self.get_token()?;
                    if self.cur_tok == toks[r] {
                        r += 1;
                        if is_match_or_end(toks[r]) {
                            if is_char(self.cur_tok, Cmd::LEFT_BRACE) {
                                self.align_state -= 1;
                            }
                            break 'found;
                        }
                        continue 'found;
                    }
                    if s != Some(r) {
                        match s {
                            None => {
                                self.print_err("Use of ");
                                self.sprint_cs(cs);
                                self.print_raw(" doesn't match its definition");
                                self.help(&[
                                    "If you say, e.g., `\\def\\a1{...}', then you must always",
                                    "put `1' after `\\a', since control sequence names are",
                                    "made up of letters only. The macro here has not been",
                                    "followed by the required stuff, so I'm ignoring it.",
                                ]);
                                self.error()?;
                                self.scanner_status = save_scanner_status;
                                self.warning_index = save_warning_index;
                                return Ok(());
                            }
                            Some(s0) => {
                                let mut t = s0;
                                let mut rematched = None;
                                loop {
                                    self.arg_buf.push(toks[t]);
                                    m += 1;
                                    let mut u = t + 1;
                                    let mut v = s0;
                                    loop {
                                        if u == r {
                                            if self.cur_tok != toks[v] {
                                                break;
                                            }
                                            rematched = Some(v + 1);
                                            break;
                                        }
                                        if toks[u] != toks[v] {
                                            break;
                                        }
                                        u += 1;
                                        v += 1;
                                    }
                                    if let Some(nr) = rematched {
                                        r = nr;
                                        break;
                                    }
                                    t += 1;
                                    if t == r {
                                        break;
                                    }
                                }
                                if rematched.is_some() {
                                    continue 'found;
                                }
                                r = s0;
                            }
                        }
                    }
                    if self.cur_tok == Token::cs(self.par_loc) && self.long_state != Cmd::LONG_CALL {
                        self.report_runaway_argument(cs, unbalance)?;
                        self.scanner_status = save_scanner_status;
                        self.warning_index = save_warning_index;
                        return Ok(());
                    }
                    if is_char(self.cur_tok, Cmd::LEFT_BRACE) || is_char(self.cur_tok, Cmd::RIGHT_BRACE) {
                        if is_char(self.cur_tok, Cmd::LEFT_BRACE) {
                            if self.prov.enabled && m == 0 && is_match_or_end(toks[r]) {
                                self.note_argument();
                            }
                            unbalance = 1;
                            loop {
                                self.arg_buf.push(self.cur_tok);
                                self.get_token()?;
                                if self.cur_tok == Token::cs(self.par_loc) && self.long_state != Cmd::LONG_CALL {
                                    self.report_runaway_argument(cs, unbalance)?;
                                    self.scanner_status = save_scanner_status;
                                    self.warning_index = save_warning_index;
                                    return Ok(());
                                }
                                if is_char(self.cur_tok, Cmd::LEFT_BRACE) {
                                    unbalance += 1;
                                } else if is_char(self.cur_tok, Cmd::RIGHT_BRACE) {
                                    unbalance -= 1;
                                    if unbalance == 0 {
                                        break;
                                    }
                                }
                            }
                            rbrace_ptr = self.arg_buf.len();
                            self.arg_buf.push(self.cur_tok);
                        } else {
                            self.back_input()?;
                            self.print_err("Argument of ");
                            self.sprint_cs(cs);
                            self.print_raw(" has an extra }");
                            self.help(&[
                                "I've run across a `}' that doesn't seem to match anything.",
                                "For example, `\\def\\a#1{...}' and `\\a}' would produce",
                                "this error. If you simply proceed now, the `\\par' that",
                                "I've just inserted will cause me to report a runaway",
                                "argument that might be the root of the problem. But if",
                                "your `}' was spurious, just type `2' and it will go away.",
                            ]);
                            self.align_state += 1;
                            self.long_state = Cmd::CALL;
                            self.cur_tok = Token::cs(self.par_loc);
                            self.ins_error()?;
                            continue 'found;
                        }
                    } else {
                        if self.cur_tok == SPACE_TOKEN && is_match_or_end(toks[r]) {
                            continue 'found;
                        }
                        self.arg_buf.push(self.cur_tok);
                    }
                    m += 1;
                    if is_match_or_end(toks[r]) {
                        break 'found;
                    }
                }
                if s.is_some() {
                    let arg: Rc<[Token]> =
                        if m == 1 && is_char(*self.arg_buf.last().unwrap(), Cmd::RIGHT_BRACE) && rbrace_ptr > 0 {
                            self.arg_buf[1..rbrace_ptr].into()
                        } else {
                            self.arg_buf[..].into()
                        };
                    arg_count += 1;
                    if self.int_par(codes::TRACING_MACROS_CODE) > 0 {
                        let stack_levels = self.int_par(TRACING_STACK_LEVELS_CODE);
                        if stack_levels == 0 || (self.input_stack.len() as i32) < stack_levels {
                            self.begin_diagnostic();
                            self.print_nl("");
                            self.print(match_chr);
                            self.print_int(arg_count as i32);
                            self.print_raw("<-");
                            self.show_token_list(&arg, None, 1000);
                            self.end_diagnostic(false);
                        }
                    }
                    args[arg_count - 1] = Some(arg);
                }
                if is_char(toks[r], Cmd::END_MATCH) {
                    break;
                }
            }
        }
        while self.cur.is_token_list() && self.cur_exhausted_non_v() {
            self.end_token_list()?;
        }
        let param_start = self.param_stack.len();
        self.begin_macro_list(mac.toks.clone(), r + 1, cs, param_start)?;
        if follows_atoms {
            self.note_math_call(cs, from_macro);
        }
        if arg_count > 0 {
            if self.param_stack.len() + arg_count > crate::engine::PARAM_SIZE {
                return Err(self.overflow("parameter stack size", crate::engine::PARAM_SIZE));
            }
            self.param_stack.extend(args.into_iter().flatten());
        }
        self.scanner_status = save_scanner_status;
        self.warning_index = save_warning_index;
        Ok(())
    }

    fn cur_exhausted_non_v(&self) -> bool {
        match &self.cur {
            InputLevel::Tokens(t) => {
                t.loc >= t.toks.len() && t.kind != TokenType::V_TEMPLATE && t.kind != TokenType::OUTPUT
            }
            InputLevel::Backed { read, .. } => *read,
            InputLevel::File(_) => false,
        }
    }

    fn report_runaway_argument(&mut self, cs: CsId, unbalance: i32) -> R<()> {
        if self.long_state == Cmd::CALL {
            self.runaway();
            self.print_err("Paragraph ended before ");
            self.sprint_cs(cs);
            self.print_raw(" was complete");
            self.help(&[
                "I suspect you've forgotten a `}', causing me to apply this",
                "control sequence to too much text. How can we recover?",
                "My plan is to forget the whole thing and hope for the best.",
            ]);
            self.back_error()?;
        }
        self.align_state -= unbalance;
        Ok(())
    }

    pub fn push_cond(&mut self) {
        self.cond_stack.push(CondEntry { if_limit: self.if_limit, cur_if: self.cur_if, if_line: self.if_line });
        self.cur_if = self.cur_chr as u8;
        self.if_limit = IF_CODE as u8;
        self.if_line = self.line;
    }

    pub fn pop_cond(&mut self) {
        if self.if_stack[self.in_open] == self.cond_stack.len() {
            self.if_warning();
        }
        if let Some(e) = self.cond_stack.pop() {
            self.segments.conditional_ended(self.cond_stack.len());
            self.if_line = e.if_line;
            self.cur_if = e.cur_if;
            self.if_limit = e.if_limit;
        }
    }

    fn change_if_limit(&mut self, l: u32, p: usize) -> R<()> {
        if p == self.cond_stack.len() {
            self.if_limit = l as u8;
        } else if p < self.cond_stack.len() {
            self.cond_stack[p].if_limit = l as u8;
        } else {
            return Err(self.confusion("if"));
        }
        Ok(())
    }

    pub fn pass_text(&mut self) -> R<()> {
        let s = self.scanner_status;
        self.scanner_status = ScannerStatus::Skipping;
        let mut l = 0;
        self.skip_line = self.line;
        loop {
            self.get_next()?;
            if self.cur_cmd == Cmd::FI_OR_ELSE {
                if l == 0 {
                    break;
                }
                if self.cur_chr == FI_CODE {
                    l -= 1;
                }
            } else if self.cur_cmd == Cmd::IF_TEST {
                l += 1;
            }
        }
        self.scanner_status = s;
        if self.int_par(codes::TRACING_IFS_CODE) > 0 {
            self.show_cur_cmd_chr();
        }
        Ok(())
    }

    fn get_x_token_or_active_char(&mut self) -> R<()> {
        self.get_x_token()?;
        if self.cur_cmd == Cmd::RELAX && self.cur_chr == codes::NO_EXPAND_FLAG {
            if let Some(CsName::Active(c)) = self.cur_tok.as_cs().map(|cs| self.cs.name(cs).clone()) {
                self.cur_cmd = Cmd::ACTIVE_CHAR;
                self.cur_chr = c;
            } else {
                self.cur_cmd = Cmd::ACTIVE_CHAR;
                self.cur_chr = 256;
            }
        }
        Ok(())
    }

    fn scan_relation(&mut self, this_if: u32) -> R<u8> {
        self.get_nonblank_noncall()?;
        let t = self.cur_tok;
        if is_char(t, Cmd::OTHER_CHAR) && (b'<' as u32..=b'>' as u32).contains(&t.chr()) {
            return Ok(t.chr() as u8);
        }
        self.print_err("Missing = inserted for ");
        self.print_cmd_chr(Cmd::IF_TEST, this_if);
        self.help(&["I was expecting to see `<', `=', or `>'. Didn't."]);
        self.back_error()?;
        Ok(b'=')
    }

    pub fn conditional(&mut self) -> R<()> {
        if self.int_par(codes::TRACING_IFS_CODE) > 0 && self.int_par(codes::TRACING_COMMANDS_CODE) <= 1 {
            self.show_cur_cmd_chr();
        }
        self.push_cond();
        let save_cond_ptr = self.cond_stack.len();
        let is_unless = self.cur_chr >= UNLESS_CODE;
        let this_if = self.cur_chr % UNLESS_CODE;
        let mut b;
        'common_ending: {
            match this_if {
                codes::IF_CHAR_CODE | codes::IF_CAT_CODE => {
                    self.get_x_token_or_active_char()?;
                    let (m, n) = if self.cur_cmd > Cmd::ACTIVE_CHAR || self.cur_chr > 255 {
                        (Cmd::RELAX, 256)
                    } else {
                        (self.cur_cmd, self.cur_chr)
                    };
                    self.get_x_token_or_active_char()?;
                    if self.cur_cmd > Cmd::ACTIVE_CHAR || self.cur_chr > 255 {
                        self.cur_cmd = Cmd::RELAX;
                        self.cur_chr = 256;
                    }
                    b = if this_if == codes::IF_CHAR_CODE { n == self.cur_chr } else { m == self.cur_cmd };
                }
                codes::IF_INT_CODE | codes::IF_DIM_CODE | codes::IF_PDFABS_NUM_CODE | codes::IF_PDFABS_DIM_CODE => {
                    let int = this_if == codes::IF_INT_CODE || this_if == codes::IF_PDFABS_NUM_CODE;
                    let abs = this_if == codes::IF_PDFABS_NUM_CODE || this_if == codes::IF_PDFABS_DIM_CODE;
                    if int {
                        self.scan_int()?
                    } else {
                        self.scan_normal_dimen()?
                    }
                    let mut n = self.cur_val;
                    if abs && n < 0 {
                        n = -n;
                    }
                    let rel = self.scan_relation(this_if)?;
                    if int {
                        self.scan_int()?
                    } else {
                        self.scan_normal_dimen()?
                    }
                    if abs && self.cur_val < 0 {
                        self.cur_val = -self.cur_val;
                    }
                    b = match rel {
                        b'<' => n < self.cur_val,
                        b'=' => n == self.cur_val,
                        _ => n > self.cur_val,
                    };
                }
                codes::IF_ODD_CODE => {
                    self.scan_int()?;
                    b = self.cur_val % 2 != 0;
                }
                codes::IF_VMODE_CODE => b = self.mode.unsigned_abs() == codes::VMODE,
                codes::IF_HMODE_CODE => b = self.mode.unsigned_abs() == codes::HMODE,
                codes::IF_MMODE_CODE => b = self.mode.unsigned_abs() == codes::MMODE,
                codes::IF_INNER_CODE => b = self.mode < 0,
                codes::IF_VOID_CODE | codes::IF_HBOX_CODE | codes::IF_VBOX_CODE => {
                    self.scan_register_num()?;
                    let bx = self.st.eqtb.box_register(self.cur_val).clone();
                    b = match bx {
                        None => this_if == codes::IF_VOID_CODE,
                        Some(bx) => match this_if {
                            codes::IF_VOID_CODE => false,
                            codes::IF_HBOX_CODE => bx.kind == crate::node::BoxKind::H,
                            _ => bx.kind == crate::node::BoxKind::V,
                        },
                    };
                }
                codes::IFX_CODE => {
                    let s = self.scanner_status;
                    self.scanner_status = ScannerStatus::Normal;
                    self.get_next()?;
                    let n = self.cur_cs;
                    let p = self.cur_cmd;
                    let q = self.cur_chr;
                    let first = n.map(|cs| self.meaning(cs).clone());
                    self.get_next()?;
                    b = if self.cur_cmd != p {
                        false
                    } else if self.cur_cmd < Cmd::CALL {
                        self.cur_chr == q
                    } else {
                        let second = self.cur_cs.map(|cs| self.meaning(cs).clone());
                        match (first, second) {
                            (Some(Meaning::Macro(a)), Some(Meaning::Macro(c))) => {
                                self.note_macro_body_read(&a);
                                self.note_macro_body_read(&c);
                                Rc::ptr_eq(a.rc(), c.rc())
                                    || (a.toks == c.toks && a.flags.protected() == c.flags.protected())
                            }
                            _ => false,
                        }
                    };
                    self.scanner_status = s;
                }
                codes::IF_EOF_CODE => {
                    self.uses_files();
                    self.scan_int()?;
                    if self.cur_val < 0 || (self.cur_val > 15 && self.cur_val != 18) {
                        self.print_err("Bad number");
                        self.help(&[
                            "Since I expected to read a number between 0 and 15,",
                            "I changed this one to zero.",
                        ]);
                        let v = self.cur_val;
                        self.int_error(v)?;
                        self.cur_val = 0;
                    }
                    b = self.cur_val != 18 && self.read_files[self.cur_val as usize].is_none();
                }
                codes::IF_TRUE_CODE => b = true,
                codes::IF_FALSE_CODE => b = false,
                codes::IF_DEF_CODE => {
                    let s = self.scanner_status;
                    self.scanner_status = ScannerStatus::Normal;
                    self.get_next()?;
                    b = self.cur_cmd != Cmd::UNDEFINED_CS;
                    self.scanner_status = s;
                }
                codes::IF_CS_CODE => {
                    let chars = self.scan_cs_name_chars()?;
                    let found = if self.prov.enabled {
                        let cs = self.cs.from_chars(&chars);
                        let defined = self.meaning(cs).cmd() != Cmd::UNDEFINED_CS;
                        self.note_lookup(cs, defined);
                        Some(cs)
                    } else {
                        self.cs.lookup_chars(&chars)
                    };
                    b = match found {
                        Some(cs) => self.meaning(cs).cmd() != Cmd::UNDEFINED_CS,
                        None => false,
                    };
                    self.name_buf = chars;
                }
                codes::IF_IN_CSNAME_CODE => b = self.is_in_csname,
                codes::IF_FONT_CHAR_CODE => {
                    self.scan_font_ident()?;
                    let f = self.cur_val as usize;
                    self.scan_char_num()?;
                    b = self.fonts[f].char_exists(self.cur_val as u32);
                }
                codes::IF_PDFPRIMITIVE_CODE => {
                    let s = self.scanner_status;
                    self.scanner_status = ScannerStatus::Normal;
                    self.get_next()?;
                    self.scanner_status = s;
                    let prim = self.cur_cs.and_then(|cs| self.primitive_meaning(cs));
                    b = self.cur_cmd != Cmd::UNDEFINED_CS && prim == Some((self.cur_cmd, self.cur_chr));
                }
                _ => {
                    self.scan_int()?;
                    let mut n = self.cur_val;
                    if self.int_par(codes::TRACING_COMMANDS_CODE) > 1 {
                        self.begin_diagnostic();
                        self.print_raw("{case ");
                        self.print_int(n);
                        self.print_char(b'}' as u32);
                        self.end_diagnostic(false);
                    }
                    while n != 0 {
                        self.pass_text()?;
                        if self.cond_stack.len() == save_cond_ptr {
                            if self.cur_chr == OR_CODE {
                                n -= 1;
                            } else {
                                break 'common_ending;
                            }
                        } else if self.cur_chr == FI_CODE {
                            self.pop_cond();
                        }
                    }
                    self.change_if_limit(OR_CODE, save_cond_ptr)?;
                    return Ok(());
                }
            }
            if is_unless {
                b = !b;
            }
            if self.int_par(codes::TRACING_COMMANDS_CODE) > 1 {
                self.begin_diagnostic();
                self.print_raw(if b { "{true}" } else { "{false}" });
                self.end_diagnostic(false);
            }
            if b {
                self.change_if_limit(ELSE_CODE, save_cond_ptr)?;
                return Ok(());
            }
            loop {
                self.pass_text()?;
                if self.cond_stack.len() == save_cond_ptr {
                    if self.cur_chr != OR_CODE {
                        break 'common_ending;
                    }
                    self.print_err("Extra ");
                    self.print_esc("or");
                    self.help(&["I'm ignoring this; it doesn't match any \\if."]);
                    self.error()?;
                } else if self.cur_chr == FI_CODE {
                    self.pop_cond();
                }
            }
        }
        if self.cur_chr == FI_CODE {
            self.pop_cond();
        } else {
            self.if_limit = FI_CODE as u8;
        }
        Ok(())
    }

    pub fn show_cur_cmd_chr(&mut self) {
        self.begin_diagnostic();
        self.print_nl("{");
        if self.mode != self.shown_mode {
            self.print_mode(self.mode);
            self.print_raw(": ");
            self.shown_mode = self.mode;
        }
        let m = self.meaning_of_cur();
        match &m {
            Meaning::Macro(mac) => {
                let mac = mac.clone();
                self.print_macro_prefix(&mac);
                self.print_raw("macro");
            }
            Meaning::Simple(c, v) => self.print_cmd_chr(*c, *v),
        }
        if self.int_par(codes::TRACING_IFS_CODE) > 0 && self.cur_cmd >= Cmd::IF_TEST && self.cur_cmd <= Cmd::FI_OR_ELSE
        {
            self.print_raw(": ");
            let (mut n, l) = if self.cur_cmd == Cmd::FI_OR_ELSE {
                self.print_cmd_chr(Cmd::IF_TEST, self.cur_if as u32);
                self.print_char(b' ' as u32);
                (0, self.if_line)
            } else {
                (1, self.line)
            };
            n += self.cond_stack.len() as i32;
            self.print_raw("(level ");
            self.print_int(n);
            self.print_char(b')' as u32);
            self.print_if_line(l);
        }
        self.print_char(b'}' as u32);
        self.end_diagnostic(false);
    }

    pub fn print_if_line(&mut self, l: i32) {
        self.line_number_read();
        if l != 0 {
            self.print_raw(" entered on line ");
            self.print_int(l);
        }
    }

    pub fn print_mode(&mut self, m: i32) {
        let am = m.unsigned_abs();
        let s = if m > 0 {
            match am {
                codes::VMODE => "vertical mode",
                codes::HMODE => "horizontal mode",
                _ => "display math mode",
            }
        } else if m == 0 {
            "no mode"
        } else {
            match am {
                codes::VMODE => "internal vertical mode",
                codes::HMODE => "restricted horizontal mode",
                _ => "math mode",
            }
        };
        self.print_raw(s);
    }

    fn more_name(&mut self, c: u32, name: &mut Vec<u32>, quoted: &mut bool, stop_at_space: bool) -> bool {
        if c == b' ' as u32 && stop_at_space && !*quoted {
            return false;
        }
        if c == b'"' as u32 {
            *quoted = !*quoted;
            return true;
        }
        name.push(c);
        true
    }

    pub fn scan_file_name(&mut self) -> R<String> {
        let save_warning_index = self.warning_index;
        self.warning_index = self.cur_cs;
        self.get_nonblank_nonrelax_noncall()?;
        self.back_input()?;
        let mut name: Vec<u32> = Vec::new();
        let mut quoted = false;
        if self.cur_cmd == Cmd::LEFT_BRACE {
            let save_scanner_status = self.scanner_status;
            let save_def_buf = std::mem::take(&mut self.def_buf);
            let save_cur_cs = self.cur_cs;
            self.cur_cs = self.warning_index;
            let (toks, _) = self.scan_toks(false, true)?;
            self.def_buf = save_def_buf;
            self.cur_cs = save_cur_cs;
            self.scanner_status = save_scanner_status;
            let ns = self.begin_new_string();
            self.token_show(&toks);
            let s = self.end_new_string(ns);
            for c in s {
                self.more_name(c, &mut name, &mut quoted, false);
            }
        } else {
            self.name_in_progress = true;
            self.get_nonblank_noncall()?;
            loop {
                if self.cur_cmd > Cmd::OTHER_CHAR || self.cur_chr > 255 {
                    self.back_input()?;
                    break;
                }
                let at_eol = matches!(&self.cur, InputLevel::File(f) if (f.loc as isize) > f.limit);
                if self.cur_chr == b' ' as u32 && at_eol {
                    break;
                }
                if !self.more_name(self.cur_chr, &mut name, &mut quoted, true) {
                    break;
                }
                self.get_x_token()?;
            }
        }
        self.name_in_progress = false;
        self.warning_index = save_warning_index;
        Ok(name.into_iter().filter_map(char::from_u32).collect())
    }

    pub fn start_input(&mut self) -> R<()> {
        self.uses_files();
        let name = self.scan_file_name()?;
        let found = self.fs.find(&name).and_then(|f| self.fs.read(&f).map(|data| (f, data)));
        let Some((full, data)) = found else {
            return Err(self.prompt_file_name("input file name", &name, ""));
        };
        if self.prov.enabled {
            let (site, end) = (self.prov_site(), self.read_position());
            self.note_open(&full, crate::provenance::OpenKind::Input, site, end);
        }
        self.begin_file_reading(FileName::File(full.as_str().into()), Source::Text { data, pos: 0 })?;
        if self.job_name.is_none() {
            let base = full.rsplit('/').next().unwrap_or(&full);
            let job = match base.rfind('.') {
                Some(i) if i > 0 => &base[..i],
                _ => base,
            };
            self.job_name = Some(if job.contains(' ') { format!("\"{job}\"") } else { job.to_string() });
            self.open_log_file();
        }
        let len = full.chars().count();
        if self.out.term_offset + len > self.out.max_print_line - 2 {
            self.print_ln();
        } else if self.out.term_offset > 0 || self.out.file_offset > 0 {
            self.print_char(b' ' as u32);
        }
        self.print_char(b'(' as u32);
        self.open_parens += 1;
        self.slow_print(&full);
        let stack_levels = self.int_par(TRACING_STACK_LEVELS_CODE);
        if stack_levels > 0 {
            self.begin_diagnostic();
            self.print_ln();
            self.print_char(b'~' as u32);
            let v = self.input_stack.len() as i32 - 1;
            if v < stack_levels {
                for _ in 0..v {
                    self.print_char(b'.' as u32);
                }
            } else {
                self.print_char(b'~' as u32);
            }
            self.slow_print("INPUT ");
            let base = full.rsplit('/').next().unwrap_or(&full).to_string();
            self.slow_print(&base);
            self.print_ln();
            self.end_diagnostic(false);
        }
        let elc = self.int_par(codes::END_LINE_CHAR_CODE);
        let inactive = !(0..=255).contains(&elc);
        if let InputLevel::File(f) = &mut self.cur {
            f.state = LineState::NewLine;
            f.line = 1;
            self.line = 1;
            if let Source::Text { data, pos } = &mut f.source {
                let data = data.clone();
                crate::input::next_text_line(&data, pos, &mut f.buf);
            }
            Self::firm_up_line(f, elc, inactive);
            if self.prov.enabled && f.span_file != 0 {
                let file = f.span_file;
                self.note_line(file, 1);
            }
        }
        Ok(())
    }

    pub fn prompt_file_name(&mut self, what: &str, name: &str, ext: &str) -> crate::engine::Stop {
        if what == "input file name" {
            self.print_err("I can't find file `");
        } else {
            self.print_err("I can't write on file `");
        }
        self.print_file_name(name, "");
        self.print_raw("'.");
        if ext.is_empty() || ext == ".tex" {
            self.show_context();
        }
        self.print_ln();
        self.print_raw("(Press Enter to retry, or Control-D to exit");
        if !ext.is_empty() {
            self.print_raw("; default file extension is `");
            self.print_raw(ext);
            self.print_raw("'");
        }
        self.print_raw(")");
        self.print_ln();
        self.print_nl("Please type another ");
        self.print_raw(what);
        if self.interaction < crate::engine::Interaction::Scroll {
            return self.fatal_error("*** (job aborted, file error in nonstop mode)");
        }
        self.prompt_input(": ")
    }

    pub fn pseudo_start(&mut self) -> R<()> {
        let toks = self.scan_general_text()?;
        let ns = self.begin_new_string();
        self.token_show(&toks);
        let s = self.end_new_string(ns);
        let nl = self.int_par(codes::NEW_LINE_CHAR_CODE);
        let mut lines: VecDeque<Vec<u32>> = VecDeque::new();
        let mut cur: Vec<u32> = Vec::new();
        let mut i = 0;
        while i < s.len() {
            if s[i] as i32 == nl {
                lines.push_back(std::mem::take(&mut cur));
            } else {
                cur.push(s[i]);
            }
            i += 1;
        }
        if !cur.is_empty() || s.last().is_some_and(|&c| c as i32 != nl) {
            lines.push_back(cur);
        }
        for l in lines.iter_mut() {
            while l.last() == Some(&(b' ' as u32)) {
                l.pop();
            }
        }
        let traced = self.int_par(codes::TRACING_SCAN_TOKENS_CODE) > 0;
        self.begin_file_reading(FileName::Pseudo { traced }, Source::Pseudo(lines))?;
        self.line = 0;
        if let InputLevel::File(f) = &mut self.cur {
            f.line = 0;
            f.limit = 0;
            f.loc = 1;
            f.buf = vec![0];
        }
        if traced {
            if self.out.term_offset > self.out.max_print_line - 3 {
                self.print_ln();
            } else if self.out.term_offset > 0 || self.out.file_offset > 0 {
                self.print_char(b' ' as u32);
            }
            self.print_raw("( ");
            self.open_parens += 1;
        }
        Ok(())
    }
}
