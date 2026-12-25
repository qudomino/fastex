use crate::cmd::Cmd;
use crate::codes::{self, DIMEN_VAL, GLUE_VAL, INT_VAL, MU_VAL};
use crate::cs::{CsName, Frozen};
use crate::engine::{Engine, History, Interaction, R, RELAX_CHR, Stop};
use crate::input::AskedOfFile;
use crate::print::{REGISTER_FLAG, Selector};
use crate::scan::{SPACE_TOKEN, other_token};
use crate::segments::Uses;
use crate::state::{Glue, Loc, Meaning, ParShape};
use crate::token::{Macro, MacroFlags, TokList, Token};

const PREFIX_LONG: u32 = 1;
const PREFIX_OUTER: u32 = 2;
const PREFIX_GLOBAL: u32 = 4;
const PREFIX_PROTECTED: u32 = 8;

const CHAR_DEF_CODE: u32 = 0;
const MATH_CHAR_DEF_CODE: u32 = 1;
const COUNT_DEF_CODE: u32 = 2;
const DIMEN_DEF_CODE: u32 = 3;
const SKIP_DEF_CODE: u32 = 4;
const MU_SKIP_DEF_CODE: u32 = 5;

const SHOW_CODE: u32 = 0;
const SHOW_BOX_CODE: u32 = 1;
const SHOW_LISTS_CODE: u32 = 3;
const SHOW_GROUPS: u32 = 4;
const SHOW_IFS: u32 = 6;

pub const WRITE_STREAM_LOG_AND_TERM: i32 = 17;

/// Whether an extension command of pdfTeX's changes nothing but the current list. The rest
/// allocate objects or set the back end's state.
fn makes_only_a_node(code: u32) -> bool {
    matches!(
        code,
        codes::PDF_LITERAL_NODE
            | codes::PDF_COLORSTACK_NODE
            | codes::PDF_SETMATRIX_NODE
            | codes::PDF_SAVE_NODE
            | codes::PDF_RESTORE_NODE
            | codes::PDF_END_LINK_NODE
            | codes::PDF_END_THREAD_NODE
            | codes::PDF_SAVE_POS_NODE
    )
}

/// Whether a segment has a record of the objects that an extension command uses and makes.
fn makes_objects_on_record(code: u32) -> bool {
    matches!(code, codes::PDF_START_LINK_NODE | codes::PDF_DEST_NODE | codes::PDF_OBJ_CODE)
}

impl Engine {
    pub fn main_control(&mut self) -> R<()> {
        let every_job = self.st.eqtb.toks_par(codes::EVERY_JOB_LOC).clone();
        if let Some(t) = every_job {
            self.begin_toks_param(&t, crate::input::TokenType(codes::EVERY_JOB_TEXT as u8))?;
        }
        self.command_loop()
    }

    pub fn command_loop(&mut self) -> R<()> {
        loop {
            self.check_interrupt()?;
            if self.asked_to_pause() {
                self.held_up = true;
                return Ok(());
            }
            if self.steps == self.pause_at_step || (self.pause_at_paragraph_ends && self.paragraph_ended()) {
                self.paused = true;
                return Ok(());
            }
            if self.segments.recording {
                self.next_segment_may_begin();
                if self.segments.may_take_over() && self.take_over_segments()? {
                    if self.paused {
                        return Ok(());
                    }
                    continue;
                }
            }
            self.steps += 1;
            if !std::mem::take(&mut self.lists.reswitch) {
                if self.a_paragraph_has_just_ended() {
                    if !self.get_x_token_unless_quiescent()? {
                        continue;
                    }
                } else {
                    self.get_x_token()?;
                }
            }
            if self.int_par(codes::TRACING_COMMANDS_CODE) > 0 {
                self.show_cur_cmd_chr();
            }
            if self.dispatch()? {
                return Ok(());
            }
        }
    }

    fn dispatch(&mut self) -> R<bool> {
        match self.cur_cmd {
            Cmd::RELAX => {}
            Cmd::SPACER if self.mode.unsigned_abs() == codes::VMODE => {}
            Cmd::IGNORE_SPACES => {
                if self.cur_chr == 0 {
                    loop {
                        self.get_x_token()?;
                        if self.cur_cmd != Cmd::SPACER {
                            break;
                        }
                    }
                    self.lists.reswitch = true;
                    return Ok(false);
                }
                let s = self.scanner_status;
                self.scanner_status = crate::engine::ScannerStatus::Normal;
                self.get_next()?;
                self.scanner_status = s;
                let prim = self.cur_cs.and_then(|cs| {
                    let n = self.cs_text(cs);
                    self.prim_lookup.get(n.as_str()).copied()
                });
                match prim {
                    Some((cmd, chr)) => {
                        self.cur_cmd = cmd;
                        self.cur_chr = chr;
                        self.cur_tok = Token::char(cmd, chr);
                        self.cur_cs = None;
                    }
                    None => {
                        self.cur_cmd = Cmd::RELAX;
                        self.cur_chr = 0;
                        self.cur_cs = Some(self.frozen(Frozen::Relax));
                    }
                }
                self.lists.reswitch = true;
                return Ok(false);
            }
            Cmd::LEFT_BRACE if self.mode.unsigned_abs() == codes::MMODE => self.math_left_brace()?,
            Cmd::LEFT_BRACE => self.new_save_level(codes::SIMPLE_GROUP)?,
            Cmd::BEGIN_GROUP => self.new_save_level(codes::SEMI_SIMPLE_GROUP)?,
            Cmd::END_GROUP => {
                if self.cur_group == codes::SEMI_SIMPLE_GROUP {
                    self.unsave()?;
                } else {
                    self.off_save()?;
                }
            }
            Cmd::RIGHT_BRACE => self.handle_right_brace()?,
            Cmd::TOKS_REGISTER
            | Cmd::ASSIGN_TOKS
            | Cmd::ASSIGN_INT
            | Cmd::ASSIGN_DIMEN
            | Cmd::ASSIGN_GLUE
            | Cmd::ASSIGN_MU_GLUE
            | Cmd::ASSIGN_FONT_DIMEN
            | Cmd::ASSIGN_FONT_INT
            | Cmd::SET_AUX
            | Cmd::SET_PREV_GRAF
            | Cmd::SET_PAGE_DIMEN
            | Cmd::SET_PAGE_INT
            | Cmd::SET_BOX_DIMEN
            | Cmd::SET_SHAPE
            | Cmd::DEF_CODE
            | Cmd::DEF_FAMILY
            | Cmd::SET_FONT
            | Cmd::DEF_FONT
            | Cmd::LETTERSPACE_FONT
            | Cmd::PDF_COPY_FONT
            | Cmd::REGISTER
            | Cmd::ADVANCE
            | Cmd::MULTIPLY
            | Cmd::DIVIDE
            | Cmd::PREFIX
            | Cmd::LET
            | Cmd::SHORTHAND_DEF
            | Cmd::READ_TO_CS
            | Cmd::DEF
            | Cmd::SET_BOX
            | Cmd::HYPH_DATA
            | Cmd::SET_INTERACTION => self.prefixed_command()?,
            Cmd::AFTER_ASSIGNMENT => {
                self.get_token()?;
                self.after_token = Some(self.cur_tok);
            }
            Cmd::AFTER_GROUP if self.cur_chr == crate::engine::PARTOKEN_NAME_CHR => {
                self.get_token()?;
                if let Some(cs) = self.cur_cs {
                    self.par_loc = cs;
                }
            }
            Cmd::AFTER_GROUP => {
                self.get_token()?;
                let t = self.cur_tok;
                self.save_for_after(t);
            }
            Cmd::IN_STREAM => self.open_or_close_in()?,
            Cmd::MESSAGE => self.issue_message()?,
            Cmd::CASE_SHIFT => self.shift_case()?,
            Cmd::XRAY => self.show_whatever()?,
            Cmd::EXTENSION => self.do_extension()?,
            _ => return self.build_lists(),
        }
        Ok(false)
    }

    pub fn handle_right_brace(&mut self) -> R<()> {
        match self.cur_group {
            codes::SIMPLE_GROUP => self.unsave(),
            codes::BOTTOM_LEVEL => {
                self.print_err("Too many }'s");
                self.help(&[
                    "You've closed more groups than you opened.",
                    "Such booboos are generally harmless, so keep going.",
                ]);
                self.error()
            }
            codes::SEMI_SIMPLE_GROUP | codes::MATH_SHIFT_GROUP | codes::MATH_LEFT_GROUP => self.extra_right_brace(),
            _ => self.box_end_group(),
        }
    }

    fn extra_right_brace(&mut self) -> R<()> {
        self.print_err("Extra }, or forgotten ");
        match self.cur_group {
            codes::SEMI_SIMPLE_GROUP => self.print_esc("endgroup"),
            codes::MATH_SHIFT_GROUP => self.print_char(b'$' as u32),
            _ => self.print_esc("right"),
        }
        self.help(&[
            "I've deleted a group-closing symbol because it seems to be",
            "spurious, as in `$x}$'. But perhaps the } is legitimate and",
            "you forgot something else, as in `\\hbox{$x}'. In such cases",
            "the way to recover is to insert both the forgotten and the",
            "deleted material, e.g., by typing `I$}'.",
        ]);
        self.error()?;
        self.align_state += 1;
        Ok(())
    }

    pub fn off_save(&mut self) -> R<()> {
        if self.cur_group == codes::BOTTOM_LEVEL {
            self.print_err("Extra ");
            self.print_cmd_chr(self.cur_cmd, self.cur_chr);
            self.help(&["Things are pretty mixed up, but I think the worst is over."]);
            return self.error();
        }
        self.back_input()?;
        self.print_err("Missing ");
        let toks = match self.cur_group {
            codes::SEMI_SIMPLE_GROUP => {
                self.print_esc("endgroup");
                vec![Token::cs(self.frozen(Frozen::EndGroup))]
            }
            codes::MATH_SHIFT_GROUP => {
                self.print_char(b'$' as u32);
                vec![Token::char(Cmd::MATH_SHIFT, b'$' as u32)]
            }
            codes::MATH_LEFT_GROUP => {
                self.print_esc("right.");
                vec![Token::cs(self.frozen(Frozen::Right)), other_token(b'.')]
            }
            _ => {
                self.print_char(b'}' as u32);
                vec![Token::char(Cmd::RIGHT_BRACE, b'}' as u32)]
            }
        };
        self.print_raw(" inserted");
        self.ins_list(toks)?;
        self.help(&[
            "I've inserted something that you may have forgotten.",
            "(See the <inserted text> above.)",
            "With luck, this will get me unwedged. But if you",
            "really didn't forget anything, try typing `2' now; then",
            "my insertion and my current dilemma will both disappear.",
        ]);
        self.error()
    }

    fn get_r_token(&mut self) -> R<()> {
        loop {
            loop {
                let reads = self.st.reads_so_far();
                self.get_token()?;
                if let Some(cs) = self.cur_cs {
                    self.st.forget_last_read(Loc::Meaning(cs), reads);
                }
                if self.cur_tok != SPACE_TOKEN {
                    break;
                }
            }
            match self.cur_cs {
                Some(cs) if cs == self.frozen(Frozen::Protection) || !self.cs.is_frozen(cs) => {
                    self.note_name_site();
                    return Ok(());
                }
                _ => {
                    self.print_err("Missing control sequence inserted");
                    self.help(&[
                        "Please don't say `\\def cs{...}', say `\\def\\cs{...}'.",
                        "I've inserted an inaccessible control sequence so that your",
                        "definition will be completed without mixing me up too badly.",
                        "You can recover graciously from this error, if you're",
                        "careful; see exercise 27.2 in The TeXbook.",
                    ]);
                    if self.cur_cs.is_none() {
                        self.back_input()?;
                    }
                    self.cur_tok = Token::cs(self.frozen(Frozen::Protection));
                    self.ins_error()?;
                }
            }
        }
    }

    pub fn prefixed_command(&mut self) -> R<()> {
        let mut a: u32 = 0;
        while self.cur_cmd == Cmd::PREFIX {
            if (a / self.cur_chr).is_multiple_of(2) {
                a += self.cur_chr;
            }
            self.get_nonblank_nonrelax_noncall()?;
            if self.cur_cmd <= Cmd::MAX_NON_PREFIXED_COMMAND {
                self.print_err("You can't use a prefix with `");
                self.print_cmd_chr(self.cur_cmd, self.cur_chr);
                self.print_char(b'\'' as u32);
                self.help(&[if self.etex_ex {
                    "I'll pretend you didn't say \\long or \\outer or \\global or \\protected."
                } else {
                    "I'll pretend you didn't say \\long or \\outer or \\global."
                }]);
                return self.back_error();
            }
            if self.etex_ex && self.int_par(codes::TRACING_COMMANDS_CODE) > 2 {
                self.show_cur_cmd_chr();
            }
        }
        let protected = a >= PREFIX_PROTECTED;
        if protected {
            a -= PREFIX_PROTECTED;
        }
        if self.cur_cmd != Cmd::DEF && (!a.is_multiple_of(4) || protected) {
            self.print_err("You can't use `");
            self.print_esc("long");
            self.print_raw("' or `");
            self.print_esc("outer");
            if self.etex_ex {
                self.help(&["I'll pretend you didn't say \\long or \\outer or \\protected here."]);
                self.print_raw("' or `");
                self.print_esc("protected");
            } else {
                self.help(&["I'll pretend you didn't say \\long or \\outer here."]);
            }
            self.print_raw("' with `");
            self.print_cmd_chr(self.cur_cmd, self.cur_chr);
            self.print_char(b'\'' as u32);
            self.error()?;
        }
        let global_defs = self.int_par(codes::GLOBAL_DEFS_CODE);
        if global_defs != 0 {
            if global_defs < 0 {
                if a >= PREFIX_GLOBAL {
                    a -= PREFIX_GLOBAL;
                }
            } else if a < PREFIX_GLOBAL {
                a += PREFIX_GLOBAL;
            }
        }
        let done = self.assignment(a, protected)?;
        if done && let Some(t) = self.after_token.take() {
            self.cur_tok = t;
            self.back_input()?;
        }
        Ok(())
    }

    fn assignment(&mut self, mut a: u32, protected: bool) -> R<bool> {
        let global = |a: u32| a >= PREFIX_GLOBAL;
        match self.cur_cmd {
            Cmd::SET_FONT => {
                let f = self.cur_chr as i32;
                self.define(Loc::CurFont, f, global(a));
            }
            Cmd::DEF => {
                if self.cur_chr % 2 == 1 && !global(a) && self.int_par(codes::GLOBAL_DEFS_CODE) >= 0 {
                    a += PREFIX_GLOBAL;
                }
                let e = self.cur_chr >= 2;
                self.get_r_token()?;
                let p = self.cur_cs.unwrap();
                let before = (self.input_line_numbers_scanned, self.out.log.len(), self.out.term.len());
                let (toks, body_start) = self.scan_toks(true, e)?;
                let scanned = self.input_line_numbers_scanned - before.0;
                let printed = (self.out.log.len(), self.out.term.len()) != (before.1, before.2);
                let holds_line_number = e && scanned > 0 && !printed;
                if holds_line_number {
                    self.line_numbers_read -= scanned;
                }
                let mut flags = 0u8;
                if a & PREFIX_LONG != 0 {
                    flags |= MacroFlags::LONG;
                }
                if a & PREFIX_OUTER != 0 {
                    flags |= MacroFlags::OUTER;
                }
                if protected {
                    flags |= MacroFlags::PROTECTED;
                }
                let m =
                    Meaning::new_macro(Macro { holds_line_number, ..Macro::new(toks, body_start, MacroFlags(flags)) });
                self.define(Loc::Meaning(p), m, global(a));
            }
            Cmd::LET => {
                let n = self.cur_chr;
                self.get_r_token()?;
                let p = self.cur_cs.unwrap();
                if n == 0 {
                    loop {
                        self.get_token()?;
                        if self.cur_cmd != Cmd::SPACER {
                            break;
                        }
                    }
                    if self.cur_tok == other_token(b'=') {
                        self.get_token()?;
                        if self.cur_cmd == Cmd::SPACER {
                            self.get_token()?;
                        }
                    }
                } else {
                    self.get_token()?;
                    let q = self.cur_tok;
                    self.get_token()?;
                    self.back_input()?;
                    self.cur_tok = q;
                    self.back_input()?;
                }
                let m = self.meaning_of_cur();
                self.define(Loc::Meaning(p), m, global(a));
            }
            Cmd::SHORTHAND_DEF => {
                let n = self.cur_chr;
                self.get_r_token()?;
                let p = self.cur_cs.unwrap();
                self.define(Loc::Meaning(p), Meaning::Simple(Cmd::RELAX, RELAX_CHR), global(a));
                self.scan_optional_equals()?;
                let m = match n {
                    CHAR_DEF_CODE => {
                        self.scan_char_num()?;
                        Meaning::Simple(Cmd::CHAR_GIVEN, self.cur_val as u32)
                    }
                    MATH_CHAR_DEF_CODE => {
                        self.scan_fifteen_bit_int()?;
                        Meaning::Simple(Cmd::MATH_GIVEN, self.cur_val as u32)
                    }
                    _ => {
                        self.scan_register_num()?;
                        let r = REGISTER_FLAG | self.cur_val as u32;
                        let cmd = match n {
                            COUNT_DEF_CODE => Cmd::ASSIGN_INT,
                            DIMEN_DEF_CODE => Cmd::ASSIGN_DIMEN,
                            SKIP_DEF_CODE => Cmd::ASSIGN_GLUE,
                            MU_SKIP_DEF_CODE => Cmd::ASSIGN_MU_GLUE,
                            _ => Cmd::ASSIGN_TOKS,
                        };
                        Meaning::Simple(cmd, r)
                    }
                };
                self.define(Loc::Meaning(p), m, global(a));
            }
            Cmd::READ_TO_CS => {
                let j = self.cur_chr;
                self.scan_int()?;
                let n = self.cur_val;
                if !self.scan_keyword("to")? {
                    self.print_err("Missing `to' inserted");
                    self.help(&[
                        "You should have said `\\read<number> to \\cs'.",
                        "I'm going to look for the \\cs now.",
                    ]);
                    self.error()?;
                }
                self.get_r_token()?;
                let p = self.cur_cs.unwrap();
                let t = self.read_toks(n, p, j)?;
                let m = Meaning::new_macro(Macro::new(t.toks.to_vec(), 1, MacroFlags(0)));
                self.define(Loc::Meaning(p), m, global(a));
            }
            Cmd::TOKS_REGISTER | Cmd::ASSIGN_TOKS => {
                let q = self.cur_cs;
                let p = if self.cur_cmd == Cmd::TOKS_REGISTER {
                    self.scan_register_num()?;
                    Loc::Toks(self.cur_val as u16)
                } else if self.cur_chr & REGISTER_FLAG != 0 {
                    Loc::Toks((self.cur_chr & !REGISTER_FLAG) as u16)
                } else {
                    Loc::ToksPar(self.cur_chr as u16)
                };
                self.scan_optional_equals()?;
                self.get_nonblank_nonrelax_noncall()?;
                if self.cur_cmd != Cmd::LEFT_BRACE
                    && (self.cur_cmd == Cmd::TOKS_REGISTER || self.cur_cmd == Cmd::ASSIGN_TOKS)
                {
                    let v = if self.cur_cmd == Cmd::TOKS_REGISTER {
                        self.scan_register_num()?;
                        self.st.eqtb.toks(self.cur_val).clone()
                    } else if self.cur_chr & REGISTER_FLAG != 0 {
                        self.st.eqtb.toks(self.cur_chr & !REGISTER_FLAG).clone()
                    } else {
                        self.st.eqtb.toks_par(self.cur_chr).clone()
                    };
                    self.define(p, v, global(a));
                    return Ok(true);
                }
                self.back_input()?;
                self.cur_cs = q;
                let (mut toks, _) = self.scan_toks(false, false)?;
                if toks.is_empty() {
                    self.define(p, None::<TokList>, global(a));
                } else {
                    if p == Loc::ToksPar(codes::OUTPUT_ROUTINE_LOC as u16) {
                        toks.insert(0, Token::char(Cmd::LEFT_BRACE, b'{' as u32));
                        toks.push(Token::char(Cmd::RIGHT_BRACE, b'}' as u32));
                    }
                    self.define(p, Some(TokList::new(toks)), global(a));
                }
            }
            Cmd::ASSIGN_INT => {
                let p = self.cur_chr;
                self.scan_optional_equals()?;
                self.scan_int()?;
                let loc = if p & REGISTER_FLAG != 0 {
                    Loc::Count((p & !REGISTER_FLAG) as u16)
                } else {
                    Loc::IntPar(p as u16)
                };
                self.define(loc, self.cur_val, global(a));
            }
            Cmd::ASSIGN_DIMEN => {
                let p = self.cur_chr;
                self.scan_optional_equals()?;
                self.scan_normal_dimen()?;
                let loc = if p & REGISTER_FLAG != 0 {
                    Loc::Dimen((p & !REGISTER_FLAG) as u16)
                } else {
                    Loc::DimenPar(p as u16)
                };
                self.define(loc, self.cur_val, global(a));
            }
            Cmd::ASSIGN_GLUE | Cmd::ASSIGN_MU_GLUE => {
                let p = self.cur_chr;
                let mu = self.cur_cmd == Cmd::ASSIGN_MU_GLUE;
                self.scan_optional_equals()?;
                self.scan_glue(if mu { MU_VAL } else { GLUE_VAL })?;
                let loc = if p & REGISTER_FLAG != 0 {
                    let i = (p & !REGISTER_FLAG) as u16;
                    if mu { Loc::MuSkip(i) } else { Loc::Skip(i) }
                } else {
                    Loc::GluePar(p as u16)
                };
                self.define_glue(loc, self.cur_glue, global(a));
            }
            Cmd::DEF_CODE => {
                let which = self.cur_chr;
                let n: i32 = match which {
                    codes::CAT_CODE_BASE_REAL => Cmd::MAX_CHAR_CODE.0 as i32,
                    codes::MATH_CODE_BASE_REAL => 0o100000,
                    codes::SF_CODE_BASE_REAL => 0o77777,
                    codes::DEL_CODE_BASE_REAL => 0o77777777,
                    _ => 255,
                };
                self.scan_char_num()?;
                let c = self.cur_val as u32;
                self.scan_optional_equals()?;
                self.scan_int()?;
                let is_del = which == codes::DEL_CODE_BASE_REAL;
                if (self.cur_val < 0 && !is_del) || self.cur_val > n {
                    self.print_err("Invalid code (");
                    self.print_int(self.cur_val);
                    self.print_raw(if !is_del { "), should be in the range 0.." } else { "), should be at most " });
                    self.print_int(n);
                    self.help(&["I'm going to use 0 instead of that illegal code value."]);
                    self.error()?;
                    self.cur_val = 0;
                }
                let loc = match which {
                    codes::CAT_CODE_BASE_REAL => Loc::Cat(c),
                    codes::LC_CODE_BASE_REAL => Loc::Lc(c),
                    codes::UC_CODE_BASE_REAL => Loc::Uc(c),
                    codes::SF_CODE_BASE_REAL => Loc::Sf(c),
                    codes::MATH_CODE_BASE_REAL => Loc::Math(c),
                    _ => Loc::Del(c),
                };
                self.define(loc, self.cur_val, global(a));
            }
            Cmd::DEF_FAMILY => {
                let size = self.cur_chr - codes::MATH_FONT_BASE_REAL;
                self.scan_four_bit_int()?;
                let p = size + self.cur_val as u32;
                self.scan_optional_equals()?;
                self.scan_font_ident()?;
                self.define(Loc::MathFont(p as u16), self.cur_val, global(a));
            }
            Cmd::REGISTER | Cmd::ADVANCE | Cmd::MULTIPLY | Cmd::DIVIDE => self.do_register_command(a)?,
            Cmd::SET_BOX => self.set_box(global(a))?,
            Cmd::SET_AUX => self.alter_aux()?,
            Cmd::SET_PREV_GRAF => {
                self.scan_optional_equals()?;
                self.scan_int()?;
                if self.cur_val < 0 {
                    self.print_err("Bad ");
                    self.print_esc("prevgraf");
                    self.help(&["I allow only nonnegative values here."]);
                    let v = self.cur_val;
                    self.int_error(v)?;
                } else {
                    self.set_enclosing_prev_graf(self.cur_val);
                }
            }
            Cmd::SET_PAGE_DIMEN => {
                let c = self.cur_chr as usize;
                self.scan_optional_equals()?;
                self.scan_normal_dimen()?;
                self.segments.uses(Uses::OUTSIDE);
                self.page_so_far[c] = self.cur_val;
            }
            Cmd::SET_PAGE_INT => {
                let c = self.cur_chr;
                if c == 2 {
                    self.scan_optional_equals()?;
                    self.scan_int()?;
                    if !(0..=3).contains(&self.cur_val) {
                        self.print_err("Bad interaction mode");
                        self.help(&[
                            "Modes are 0=batch, 1=nonstop, 2=scroll, and",
                            "3=errorstop. Proceed, and I'll ignore this case.",
                        ]);
                        let v = self.cur_val;
                        self.int_error(v)?;
                    } else {
                        self.cur_chr = self.cur_val as u32;
                        self.new_interaction();
                    }
                } else {
                    self.scan_optional_equals()?;
                    self.scan_int()?;
                    self.segments.uses(Uses::OUTSIDE);
                    if c == 0 {
                        self.dead_cycles = self.cur_val;
                    } else {
                        self.insert_penalties = self.cur_val;
                    }
                }
            }
            Cmd::SET_BOX_DIMEN => {
                let c = self.cur_chr;
                self.scan_register_num()?;
                let b = self.cur_val as usize;
                self.scan_optional_equals()?;
                self.scan_normal_dimen()?;
                self.alter_box_dimen(b, c, self.cur_val);
            }
            Cmd::SET_SHAPE => {
                let q = self.cur_chr;
                self.scan_optional_equals()?;
                self.scan_int()?;
                let n = self.cur_val;
                let shape = if n <= 0 {
                    None
                } else if q > codes::PAR_SHAPE_LOC {
                    let mut v = vec![n];
                    for _ in 0..n {
                        self.scan_int()?;
                        v.push(self.cur_val);
                    }
                    Some(ParShape(v.into()))
                } else {
                    let mut v = Vec::with_capacity(2 * n as usize);
                    for _ in 0..n {
                        self.scan_normal_dimen()?;
                        v.push(self.cur_val);
                        self.scan_normal_dimen()?;
                        v.push(self.cur_val);
                    }
                    Some(ParShape(v.into()))
                };
                let loc = if q == codes::PAR_SHAPE_LOC {
                    Loc::ParShape
                } else {
                    Loc::EtexPen((q - codes::INTER_LINE_PENALTIES_LOC) as u16)
                };
                self.define(loc, shape, global(a));
            }
            Cmd::HYPH_DATA => {
                if self.cur_chr == 1 {
                    self.new_patterns()?;
                } else {
                    self.new_hyph_exceptions()?;
                }
            }
            Cmd::ASSIGN_FONT_DIMEN => {
                let slot = self.find_font_dimen()?;
                self.scan_optional_equals()?;
                self.scan_normal_dimen()?;
                if let Some((f, n)) = slot {
                    self.set_font_dimen(f, n, self.cur_val);
                }
            }
            Cmd::ASSIGN_FONT_INT => {
                let n = self.cur_chr;
                self.scan_font_ident()?;
                let f = self.cur_val as usize;
                if n != codes::NO_LIG_CODE && n < codes::LP_CODE_BASE {
                    self.scan_optional_equals()?;
                    self.scan_int()?;
                    if n == 0 {
                        self.set_hyphen_char(f, self.cur_val);
                    } else {
                        self.set_skew_char(f, self.cur_val);
                    }
                } else {
                    self.assign_font_int(n, f)?;
                }
            }
            Cmd::DEF_FONT => self.new_font(global(a))?,
            Cmd::LETTERSPACE_FONT => self.new_letterspaced_font(global(a))?,
            Cmd::PDF_COPY_FONT => self.make_font_copy(global(a))?,
            Cmd::SET_INTERACTION => self.new_interaction(),
            _ => return Err(self.confusion("prefix")),
        }
        Ok(true)
    }

    fn do_register_command(&mut self, a: u32) -> R<()> {
        let q = self.cur_cmd;
        let (loc, p) = 'found: {
            if q != Cmd::REGISTER {
                self.get_x_token()?;
                if self.cur_cmd >= Cmd::ASSIGN_INT && self.cur_cmd <= Cmd::ASSIGN_MU_GLUE {
                    let chr = self.cur_chr;
                    let p = (self.cur_cmd.0 - Cmd::ASSIGN_INT.0) as u32;
                    let reg = chr & REGISTER_FLAG != 0;
                    let i = (chr & !REGISTER_FLAG) as u16;
                    let loc = match (p, reg) {
                        (INT_VAL, true) => Loc::Count(i),
                        (INT_VAL, false) => Loc::IntPar(i),
                        (DIMEN_VAL, true) => Loc::Dimen(i),
                        (DIMEN_VAL, false) => Loc::DimenPar(i),
                        (GLUE_VAL, true) => Loc::Skip(i),
                        (MU_VAL, true) => Loc::MuSkip(i),
                        _ => Loc::GluePar(i),
                    };
                    break 'found (loc, p);
                }
                if self.cur_cmd != Cmd::REGISTER {
                    self.print_err("You can't use `");
                    self.print_cmd_chr(self.cur_cmd, self.cur_chr);
                    self.print_raw("' after ");
                    self.print_cmd_chr(q, 0);
                    self.help(&["I'm forgetting what you said and not changing anything."]);
                    return self.error();
                }
            }
            let p = self.cur_chr;
            self.scan_register_num()?;
            let i = self.cur_val as u16;
            let loc = match p {
                INT_VAL => Loc::Count(i),
                DIMEN_VAL => Loc::Dimen(i),
                GLUE_VAL => Loc::Skip(i),
                _ => Loc::MuSkip(i),
            };
            (loc, p)
        };
        let old = if q == Cmd::REGISTER { self.st.value_to_save(loc) } else { self.st.read_value(loc) };
        let (w, s) = match old.0 {
            crate::state::Value::Int(w) => (w, Glue::ZERO),
            crate::state::Value::Glue(g) => (0, g),
            _ => unreachable!("registers hold numbers or glue"),
        };
        if q == Cmd::REGISTER {
            self.scan_optional_equals()?;
        } else {
            let _ = self.scan_keyword("by")?;
        }
        self.ar.error = false;
        let global = a >= PREFIX_GLOBAL;
        if q < Cmd::MULTIPLY {
            if p < GLUE_VAL {
                if p == INT_VAL {
                    self.scan_int()?;
                } else {
                    self.scan_normal_dimen()?;
                }
                if q == Cmd::ADVANCE {
                    self.cur_val = self.cur_val.wrapping_add(w);
                }
            } else {
                self.scan_glue(p)?;
                if q == Cmd::ADVANCE {
                    let mut g = self.cur_glue;
                    let r = s;
                    g.width += r.width;
                    if g.stretch == 0 {
                        g.stretch_order = 0;
                    }
                    if g.stretch_order == r.stretch_order {
                        g.stretch += r.stretch;
                    } else if g.stretch_order < r.stretch_order && r.stretch != 0 {
                        g.stretch = r.stretch;
                        g.stretch_order = r.stretch_order;
                    }
                    if g.shrink == 0 {
                        g.shrink_order = 0;
                    }
                    if g.shrink_order == r.shrink_order {
                        g.shrink += r.shrink;
                    } else if g.shrink_order < r.shrink_order && r.shrink != 0 {
                        g.shrink = r.shrink;
                        g.shrink_order = r.shrink_order;
                    }
                    self.cur_glue = g.anonymous();
                }
            }
        } else {
            self.scan_int()?;
            let k = self.cur_val;
            if p < GLUE_VAL {
                self.cur_val = if q == Cmd::MULTIPLY {
                    if p == INT_VAL { self.ar.mult_integers(w, k) } else { self.ar.nx_plus_y(w, k, 0) }
                } else {
                    self.ar.x_over_n(w, k)
                };
            } else {
                let mut g = s;
                if q == Cmd::MULTIPLY {
                    g.width = self.ar.nx_plus_y(s.width, k, 0);
                    g.stretch = self.ar.nx_plus_y(s.stretch, k, 0);
                    g.shrink = self.ar.nx_plus_y(s.shrink, k, 0);
                } else {
                    g.width = self.ar.x_over_n(s.width, k);
                    g.stretch = self.ar.x_over_n(s.stretch, k);
                    g.shrink = self.ar.x_over_n(s.shrink, k);
                }
                self.cur_glue = g.anonymous();
            }
        }
        if self.ar.error {
            self.print_err("Arithmetic overflow");
            self.help(&["I can't carry out that multiplication or division,", "since the result is out of range."]);
            return self.error();
        }
        if p < GLUE_VAL {
            self.define(loc, self.cur_val, global);
        } else {
            self.define_glue(loc, self.cur_glue, global);
        }
        Ok(())
    }

    fn alter_aux(&mut self) -> R<()> {
        if self.cur_chr != self.mode.unsigned_abs() {
            return self.report_illegal_case();
        }
        let c = self.cur_chr;
        self.scan_optional_equals()?;
        if c == codes::VMODE {
            self.scan_normal_dimen()?;
            self.prev_depth = self.cur_val;
        } else {
            self.scan_int()?;
            if self.cur_val <= 0 || self.cur_val > 32767 {
                self.print_err("Bad space factor");
                self.help(&["I allow only values in the range 1..32767 here."]);
                let v = self.cur_val;
                self.int_error(v)?;
            } else {
                self.space_factor = self.cur_val;
            }
        }
        Ok(())
    }

    pub fn report_illegal_case(&mut self) -> R<()> {
        self.you_cant();
        self.help(&[
            "Sorry, but I'm not programmed to handle this case;",
            "I'll just pretend that you didn't ask for it.",
            "If you're in the wrong mode, you might be able to",
            "return to the right one by typing `I}' or `I$' or `I\\par'.",
        ]);
        self.error()
    }

    pub fn you_cant(&mut self) {
        self.print_err("You can't use `");
        self.print_cmd_chr(self.cur_cmd, self.cur_chr);
        self.print_raw("' in ");
        self.print_mode(self.mode);
    }

    pub fn new_interaction(&mut self) {
        self.segments.uses(Uses::OUTSIDE);
        self.print_ln();
        self.interaction = match self.cur_chr {
            0 => Interaction::Batch,
            1 => Interaction::Nonstop,
            2 => Interaction::Scroll,
            _ => Interaction::ErrorStop,
        };
        self.out.selector =
            if self.interaction == Interaction::Batch { Selector::NO_PRINT } else { Selector::TERM_ONLY };
        if self.log_opened {
            self.out.selector = Selector(self.out.selector.0 + 2);
        }
    }

    fn open_or_close_in(&mut self) -> R<()> {
        let c = self.cur_chr;
        self.scan_four_bit_int()?;
        let n = self.cur_val as usize;
        self.uses_read_stream(n, false);
        self.read_files[n] = None;
        if c != 0 {
            self.scan_optional_equals()?;
            let name = self.scan_file_name()?;
            if let Some(found) = self.fs.find(&name)
                && let Some(data) = self.fs.read_to_ask(AskedOfFile::Existence, &found)
            {
                if self.prov.enabled {
                    let (site, end) = (self.prov_site(), self.read_position());
                    self.note_open(&found, crate::provenance::OpenKind::Read, site, end);
                }
                self.read_files[n] = Some(crate::engine::ReadFile { path: found.into(), data, pos: 0 });
                self.has_opened_read_stream(n);
            }
        }
        Ok(())
    }

    fn issue_message(&mut self) -> R<()> {
        let c = self.cur_chr;
        let (toks, _) = self.scan_toks(false, true)?;
        let ns = self.begin_new_string();
        self.token_show(&toks);
        let s: String = self.end_new_string(ns).into_iter().filter_map(char::from_u32).collect();
        if c == 0 {
            if self.out.term_offset + s.chars().count() > self.out.max_print_line - 2 {
                self.print_ln();
            } else if self.out.term_offset > 0 || self.out.file_offset > 0 {
                self.print_char(b' ' as u32);
            }
            self.slow_print(&s);
            if self.prov.enabled {
                let (site, end) = (self.prov_site(), self.read_position());
                self.note_message(crate::provenance::MessageKind::Terminal, s, site, end);
            }
        } else {
            self.print_err("");
            self.slow_print(&s);
            if self.st.eqtb.toks_par(codes::ERR_HELP_LOC).is_some() {
                self.use_err_help = true;
            } else if self.long_help_seen {
                self.help(&["(That was another \\errmessage.)"]);
            } else {
                if self.interaction < Interaction::ErrorStop {
                    self.long_help_seen = true;
                }
                self.help(&[
                    "This error message was generated by an \\errmessage",
                    "command, so I can't give any explicit help.",
                    "Pretend that you're Hercule Poirot: Examine all clues,",
                    "and deduce the truth by order and method.",
                ]);
            }
            self.error()?;
            self.use_err_help = false;
        }
        Ok(())
    }

    fn shift_case(&mut self) -> R<()> {
        let upper = self.cur_chr == codes::UC_CODE_BASE_REAL;
        let (toks, _) = self.scan_toks(false, false)?;
        let mut out = Vec::with_capacity(toks.len());
        for t in toks {
            let mapped = if !t.is_cs() {
                let c = t.chr();
                let to = if upper { self.st.eqtb.uc(c) } else { self.st.eqtb.lc(c) };
                if to != 0 { Token::char(t.cmd(), to as u32) } else { t }
            } else if let CsName::Active(c) = self.cs.name(t.cs_id()).clone() {
                let to = if upper { self.st.eqtb.uc(c) } else { self.st.eqtb.lc(c) };
                if to != 0 { Token::cs(self.cs.active(to as u32)) } else { t }
            } else {
                t
            };
            out.push(mapped);
        }
        self.back_list(out)
    }

    fn adjust_selector_for_show_stream(&mut self) {
        let stream = self.int_par(crate::state::SHOW_STREAM_CODE);
        if (0..Selector::NO_PRINT.0 as i32).contains(&stream) && self.out.writes[stream as usize].is_some() {
            self.out.selector = Selector(stream as u8);
        }
    }

    fn show_whatever(&mut self) -> R<()> {
        self.segments.uses(Uses::OUTSIDE);
        let mut long = false;
        match self.cur_chr {
            SHOW_LISTS_CODE => {
                self.adjust_selector_for_show_stream();
                self.begin_diagnostic();
                self.show_activities();
                long = true;
            }
            SHOW_BOX_CODE => {
                self.scan_register_num()?;
                let b = self.st.eqtb.box_register(self.cur_val).clone();
                self.adjust_selector_for_show_stream();
                self.begin_diagnostic();
                self.print_nl("> \\box");
                self.print_int(self.cur_val);
                self.print_char(b'=' as u32);
                match b {
                    None => self.print_raw("void"),
                    Some(b) => self.show_list(&[crate::node::Node::Box(b)]),
                }
                long = true;
            }
            SHOW_CODE => {
                self.get_token()?;
                self.adjust_selector_for_show_stream();
                self.print_nl("> ");
                if let Some(cs) = self.cur_cs {
                    self.sprint_cs(cs);
                    self.print_char(b'=' as u32);
                }
                let m = self.meaning_of_cur();
                self.print_meaning_of(&m);
            }
            SHOW_GROUPS => {
                self.adjust_selector_for_show_stream();
                self.begin_diagnostic();
                self.show_save_groups();
                long = true;
            }
            SHOW_IFS => {
                self.adjust_selector_for_show_stream();
                self.begin_diagnostic();
                self.print_nl("");
                self.print_ln();
                if self.cond_stack.is_empty() {
                    self.print_nl("### ");
                    self.print_raw("no active conditionals");
                } else {
                    let mut n = self.cond_stack.len() as i32;
                    let (mut t, mut l, mut m) = (self.cur_if, self.if_line, self.if_limit);
                    let mut k = self.cond_stack.len();
                    loop {
                        self.print_nl("### level ");
                        self.print_int(n);
                        self.print_raw(": ");
                        self.print_cmd_chr(Cmd::IF_TEST, t as u32);
                        if m == codes::FI_CODE as u8 {
                            self.print_esc("else");
                        }
                        self.print_if_line(l);
                        n -= 1;
                        k -= 1;
                        let e = self.cond_stack[k];
                        t = e.cur_if;
                        l = e.if_line;
                        m = e.if_limit;
                        if k == 0 {
                            break;
                        }
                    }
                }
                long = true;
            }
            _ => {
                let toks = self.the_toks()?;
                self.adjust_selector_for_show_stream();
                self.print_nl("> ");
                self.token_show(&toks);
            }
        }
        if long {
            self.end_diagnostic(true);
            self.print_err("OK");
            if self.out.selector == Selector::TERM_AND_LOG && self.int_par(codes::TRACING_ONLINE_CODE) <= 0 {
                self.out.selector = Selector::TERM_ONLY;
                self.print_raw(" (see the transcript file)");
                self.out.selector = Selector::TERM_AND_LOG;
            }
        }
        if self.out.selector < Selector::NO_PRINT {
            self.print_ln();
            self.out.selector =
                if self.interaction == Interaction::Batch { Selector::NO_PRINT } else { Selector::TERM_ONLY };
            if self.log_opened {
                self.out.selector = Selector(self.out.selector.0 + 2);
            }
            return Ok(());
        }
        if self.interaction < Interaction::ErrorStop {
            self.help_lines.clear();
            self.error_count -= 1;
        } else if self.int_par(codes::TRACING_ONLINE_CODE) > 0 {
            self.help(&[
                "This isn't an error message; I'm just \\showing something.",
                "Type `I\\show...' to show more (e.g., \\show\\cs,",
                "\\showthe\\count10, \\showbox255, \\showlists).",
            ]);
        } else {
            self.help(&[
                "This isn't an error message; I'm just \\showing something.",
                "Type `I\\show...' to show more (e.g., \\show\\cs,",
                "\\showthe\\count10, \\showbox255, \\showlists).",
                "And type `I\\tracingonline=1\\show...' to show boxes and",
                "lists on your terminal as well as in the transcript file.",
            ]);
        }
        self.error()
    }

    fn do_extension(&mut self) -> R<()> {
        match self.cur_chr {
            codes::IMMEDIATE_CODE => {
                self.get_x_token()?;
                if self.cur_cmd == Cmd::EXTENSION && self.cur_chr <= codes::CLOSE_NODE {
                    self.immediate_extension()
                } else if self.cur_cmd == Cmd::EXTENSION && self.immediate_pdftex()? {
                    Ok(())
                } else {
                    self.back_input()
                }
            }
            codes::OPEN_NODE | codes::WRITE_NODE | codes::CLOSE_NODE | codes::SPECIAL_NODE => self.deferred_extension(),
            codes::SET_LANGUAGE_CODE => self.set_language(),
            _ => self.pdf_extension(),
        }
    }

    fn scan_write_stream(&mut self) -> R<i32> {
        self.scan_int()?;
        Ok(if self.cur_val < 0 {
            WRITE_STREAM_LOG_AND_TERM
        } else if self.cur_val > 15 && self.cur_val != 18 {
            16
        } else {
            self.cur_val
        })
    }

    fn immediate_extension(&mut self) -> R<()> {
        match self.cur_chr {
            codes::OPEN_NODE => {
                self.uses_files();
                self.scan_four_bit_int()?;
                let j = self.cur_val as usize;
                self.scan_optional_equals()?;
                let name = self.scan_file_name()?;
                self.open_write(j, &name);
            }
            codes::WRITE_NODE => {
                let k = self.cur_cs;
                let j = self.scan_write_stream()?;
                self.cur_cs = k;
                let site = self.prov_site();
                let (toks, _) = self.scan_toks(false, false)?;
                self.note_write_in_trial(j, &toks);
                self.write_out(j, &TokList::new(toks), site)?;
            }
            _ => {
                self.uses_files();
                self.scan_four_bit_int()?;
                let j = self.cur_val as usize;
                self.close_write(j);
            }
        }
        Ok(())
    }

    pub fn expand_write_tokens(&mut self, toks: &TokList) -> R<Vec<Token>> {
        let end_write = self.frozen(Frozen::EndWrite);
        self.ins_list(vec![Token::char(Cmd::RIGHT_BRACE, b'}' as u32), Token::cs(end_write)])?;
        self.begin_toks_param(toks, crate::input::TokenType::WRITE)?;
        self.ins_list(vec![Token::char(Cmd::LEFT_BRACE, b'{' as u32)])?;
        let old_mode = self.mode;
        self.mode = 0;
        self.cur_cs = Some(self.write_loc);
        let (expanded, _) = self.scan_toks(false, true)?;
        self.mode = old_mode;
        self.get_token()?;
        if self.cur_tok != Token::cs(end_write) {
            self.print_err("Unbalanced write command");
            self.help(&[
                "On this page there's a \\write with fewer real {'s than }'s.",
                "I can't handle that very well; good luck.",
            ]);
            self.error()?;
            loop {
                self.get_token()?;
                if self.cur_tok == Token::cs(end_write) {
                    break;
                }
            }
        }
        self.end_token_list()?;
        Ok(expanded)
    }

    /// Writes `toks` to stream `j`, for a `\write` given at `site`.
    pub fn write_out(&mut self, j: i32, toks: &TokList, site: crate::spans::SourcePos) -> R<()> {
        let expanded = self.expand_write_tokens(toks)?;
        let open = (0..16).contains(&j) && self.out.writes[j as usize].is_some();
        if j == 18 {
            self.segments.uses(Uses::OUTSIDE);
        }
        let old = self.out.selector;
        let mut to_file = None;
        let mut terminal = false;
        if j == 18 {
            self.out.selector = Selector::NEW_STRING;
        } else if open {
            self.out.selector = Selector(j as u8);
            to_file = Some(self.out.writes[j as usize].as_ref().map_or(0, |w| w.len()));
        } else {
            if j == WRITE_STREAM_LOG_AND_TERM && self.out.selector == Selector::TERM_AND_LOG {
                self.out.selector = Selector::LOG_ONLY;
            }
            terminal = self.out.selector == Selector::TERM_AND_LOG || self.out.selector == Selector::TERM_ONLY;
            self.print_nl("");
        }
        let string_base = self.out.string.len();
        self.token_show(&expanded);
        self.print_ln();
        if self.prov.enabled {
            if let Some(start) = to_file {
                let written = self.out.writes[j as usize].as_deref().unwrap_or_default();
                let line = written.get(start..).unwrap_or_default();
                let hash = crate::provenance::line_hash(line.strip_suffix(b"\n").unwrap_or(line));
                let name = self.write_names[j as usize].clone().unwrap_or_default();
                let file = self.prov.text(&name);
                self.note(crate::provenance::Event::Write { file, hash, site });
            } else if terminal {
                let ns = self.begin_new_string();
                self.token_show(&expanded);
                let text: String = self.end_new_string(ns).into_iter().filter_map(char::from_u32).collect();
                let end = self.read_position();
                self.note_message(crate::provenance::MessageKind::Terminal, text, site, end);
            }
        }
        if j == 18 {
            let command = self.out.string.split_off(string_base);
            self.out.selector =
                if self.int_par(codes::TRACING_ONLINE_CODE) <= 0 { Selector::LOG_ONLY } else { Selector::TERM_AND_LOG };
            if !self.log_opened {
                self.out.selector = Selector::TERM_ONLY;
            }
            self.print_nl("runsystem(");
            for &c in &command {
                self.print(c);
            }
            self.print_raw(")...");
            if command[..command.len().saturating_sub(1)].contains(&0) {
                self.print_raw("clobbered");
            } else {
                self.print_raw("disabled (restricted)");
            }
            self.print_char(b'.' as u32);
            self.print_nl("");
            self.print_ln();
        }
        self.out.selector = old;
        Ok(())
    }

    fn pdf_extension(&mut self) -> R<()> {
        let is_on_record = self.trial.is_none() && makes_objects_on_record(self.cur_chr);
        if !makes_only_a_node(self.cur_chr) && !is_on_record {
            self.segments.uses(Uses::OUTSIDE);
        }
        match self.cur_chr {
            codes::PDF_GLYPH_TO_UNICODE_CODE => return self.glyph_to_unicode(),
            codes::SET_RANDOM_SEED_CODE => {
                self.scan_int()?;
                let seed = self.cur_val.wrapping_abs();
                self.set_random_seed(seed);
                return Ok(());
            }
            codes::RESET_TIMER_CODE => {
                self.start_time = std::time::Instant::now();
                return Ok(());
            }
            codes::PDF_FONT_EXPAND_CODE => return self.read_expand_font(),
            _ => {}
        }
        self.pdftex_extension()
    }

    fn disable_new_line_char(&mut self) {
        let level = self.st.eqtb.int_level(codes::NEW_LINE_CHAR_CODE);
        self.st.write(Loc::IntPar(codes::NEW_LINE_CHAR_CODE as u16), -1, level);
    }

    pub fn final_cleanup(&mut self) -> R<()> {
        let c = self.cur_chr;
        if c != 1 {
            self.disable_new_line_char();
        }
        if self.job_name.is_none() {
            self.open_log_file();
        }
        while !self.input_stack.is_empty() {
            if self.cur.is_token_list() {
                self.end_token_list()?;
            } else {
                self.end_file_reading();
            }
        }
        while self.open_parens > 0 {
            self.print_raw(" )");
            self.open_parens -= 1;
        }
        if self.cur_level > crate::state::LEVEL_ONE {
            self.print_nl("(");
            self.print_esc("end occurred ");
            self.print_raw("inside a group at level ");
            self.print_int(self.cur_level as i32 - 1);
            self.print_char(b')' as u32);
            if self.etex_ex {
                self.show_save_groups();
            }
        }
        while !self.cond_stack.is_empty() {
            self.print_nl("(");
            self.print_esc("end occurred ");
            self.print_raw("when ");
            self.print_cmd_chr(Cmd::IF_TEST, self.cur_if as u32);
            self.line_number_read();
            if self.if_line != 0 {
                self.print_raw(" on line ");
                self.print_int(self.if_line);
            }
            self.print_raw(" was incomplete)");
            let e = self.cond_stack.pop().unwrap();
            self.if_line = e.if_line;
            self.cur_if = e.cur_if;
            self.if_limit = e.if_limit;
        }
        if self.history != History::Spotless
            && (self.history == History::WarningIssued || self.interaction < Interaction::ErrorStop)
            && self.out.selector == Selector::TERM_AND_LOG
        {
            self.out.selector = Selector::TERM_ONLY;
            self.print_nl("(see the transcript file for additional information)");
            self.out.selector = Selector::TERM_AND_LOG;
        }
        if c == 1 {
            self.store_fmt_file()?;
        }
        Ok(())
    }

    pub fn close_files_and_terminate(&mut self) {
        if self.pdf.aborted {
            return;
        }
        for j in 0..16 {
            self.close_write(j);
        }
        self.disable_new_line_char();
        self.finish_output();
        if self.log_opened {
            if !self.log_ends_with_pdf_report() {
                self.out.log.push(b'\n');
            }
            self.log_opened = false;
            self.out.selector = Selector(self.out.selector.0 - 2);
            if self.out.selector == Selector::TERM_ONLY {
                self.print_nl("Transcript written on ");
                let n = self.log_name.clone().unwrap_or_default();
                self.slow_print(&n);
                self.print_char(b'.' as u32);
            }
        }
        self.print_ln();
    }

    pub fn run(&mut self, first_line: &str) -> R<()> {
        let r = self.begin_run(first_line).and_then(|()| self.main_control()).and_then(|()| self.final_cleanup());
        self.close_files_and_terminate();
        r.or_else(|s| if s == Stop::End { Ok(()) } else { Err(s) })
    }

    pub fn start_run(&mut self, first_line: &str) -> R<RunState> {
        let r = self.begin_run(first_line).and_then(|()| self.main_control());
        self.after_command_loop(r)
    }

    pub fn resume(&mut self) -> R<RunState> {
        let r = self.command_loop();
        self.after_command_loop(r)
    }

    fn after_command_loop(&mut self, r: R<()>) -> R<RunState> {
        if r.is_ok() && std::mem::take(&mut self.paused) {
            return Ok(RunState::Paused);
        }
        if r.is_ok() && std::mem::take(&mut self.held_up) {
            return Ok(RunState::HeldUp);
        }
        let r = r.and_then(|()| self.final_cleanup());
        self.close_files_and_terminate();
        r.map(|()| RunState::Finished).or_else(|s| if s == Stop::End { Ok(RunState::Finished) } else { Err(s) })
    }

    pub(crate) fn begin_run(&mut self, first_line: &str) -> R<()> {
        use crate::input::InputLevel;
        let first_line = first_line.trim_end_matches([' ', '\t']);
        let chars: Vec<u32> = first_line.chars().map(|c| c as u32).collect();
        let mut loc = chars.iter().take_while(|&&c| c == b' ' as u32).count();
        if chars.get(loc) == Some(&(b'&' as u32)) {
            loc += chars[loc..].iter().take_while(|&&c| c != b' ' as u32).count();
            loc += chars[loc..].iter().take_while(|&&c| c == b' ' as u32).count();
        }
        if self.ini && chars.get(loc) == Some(&(b'*' as u32)) {
            loc += 1;
            if !self.etex_ex {
                self.enter_extended_mode();
            }
        }
        if self.etex_ex {
            self.out.term.extend_from_slice(b"entering extended mode\n");
        }
        let starts_with_escape = chars.get(loc).is_some_and(|&c| self.st.eqtb.cat(c) == Cmd::ESCAPE.0 as i32);
        let has_more = loc < chars.len();
        if let InputLevel::File(f) = &mut self.cur {
            f.buf = chars;
            f.state = crate::input::LineState::NewLine;
            let elc = self.st.eqtb.int(codes::END_LINE_CHAR_CODE);
            Self::firm_up_line(f, elc, !(0..=255).contains(&elc));
            f.loc = loc;
        }
        self.first_line = first_line.to_string();
        self.out.selector =
            if self.interaction == Interaction::Batch { Selector::NO_PRINT } else { Selector::TERM_ONLY };
        if has_more && !starts_with_escape {
            self.start_input()?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunState {
    /// At a place the engine chose, such as a paragraph end.
    Paused,
    /// Between any two commands, because the host asked for it.
    HeldUp,
    Finished,
}

fn trap_zero_glue(g: Glue) -> Option<Glue> {
    if g.width == 0 && g.stretch == 0 && g.shrink == 0 { None } else { Some(g) }
}

impl Engine {
    fn define_glue(&mut self, loc: Loc, g: Glue, global: bool) {
        match trap_zero_glue(g) {
            None => self.define(loc, Glue::ZERO_GLUE, global),
            Some(g) => {
                let g = self.st.identify_glue(g);
                self.define(loc, g, global)
            }
        }
    }
}
