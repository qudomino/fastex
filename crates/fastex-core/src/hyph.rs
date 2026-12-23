use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, R};
use crate::segments::Uses;
use crate::trie::{MAX_WORD, Overflow};

impl Engine {
    fn cur_lang(&self) -> u8 {
        let l = self.int_par(codes::LANGUAGE_CODE);
        if (1..=255).contains(&l) { l as u8 } else { 0 }
    }

    fn lc_code(&self, c: u32) -> u8 {
        self.st.eqtb.lc(c) as u8
    }

    fn hyph_overflow(&mut self, o: Overflow) -> crate::engine::Stop {
        self.overflow(o.what, o.size)
    }

    /// Packs the hyphenation trie if it is still linked; the line breaker calls this before its hyphenation pass.
    pub fn init_trie(&mut self) -> R<()> {
        if self.hyphenation.trie_not_ready() {
            self.segments.uses(Uses::OUTSIDE);
        }
        self.hyphenation.init_trie().map_err(|o| self.hyph_overflow(o))
    }

    /// e-TeX's `set_lc_code` for the current `\lccode` table; `hyph_index` comes from `Hyphenation::hyph_index`.
    pub fn set_lc_code(&self, hyph_index: u32, c: u32) -> u8 {
        let eqtb = &self.st.eqtb;
        self.hyphenation.hyph_code(hyph_index, c as u8, |c| eqtb.lc(c as u32) as u8)
    }

    fn appendix_h_error(&mut self, what: &str) -> R<()> {
        self.print_err(what);
        self.help(&["(See Appendix H.)"]);
        self.error()
    }

    pub fn new_patterns(&mut self) -> R<()> {
        self.segments.uses(Uses::OUTSIDE);
        if !self.hyphenation.trie_not_ready() {
            self.print_err("Too late for ");
            self.print_esc("patterns");
            self.help(&["All patterns must be given before typesetting begins."]);
            self.error()?;
            self.scan_toks(false, false)?;
            return Ok(());
        }
        let lang = self.cur_lang();
        self.scan_left_brace()?;
        let mut hc = [0u8; MAX_WORD + 1];
        let mut hyf = [0u8; MAX_WORD + 1];
        let mut k = 0usize;
        let mut digit_sensed = false;
        loop {
            self.get_x_token()?;
            match self.cur_cmd {
                Cmd::LETTER | Cmd::OTHER_CHAR => {
                    let ch = self.cur_chr;
                    if digit_sensed || !(b'0' as u32..=b'9' as u32).contains(&ch) {
                        let c = if ch == b'.' as u32 {
                            0
                        } else {
                            let c = self.lc_code(ch);
                            if c == 0 {
                                self.appendix_h_error("Nonletter")?;
                            }
                            c
                        };
                        if k < MAX_WORD {
                            k += 1;
                            hc[k] = c;
                            hyf[k] = 0;
                            digit_sensed = false;
                        }
                    } else if k < MAX_WORD {
                        hyf[k] = (ch - b'0' as u32) as u8;
                        digit_sensed = true;
                    }
                }
                Cmd::SPACER | Cmd::RIGHT_BRACE => {
                    if k > 0 {
                        let duplicate = self
                            .hyphenation
                            .insert_pattern(lang, &hc[1..=k], &hyf[..=k])
                            .map_err(|o| self.hyph_overflow(o))?;
                        if duplicate {
                            self.appendix_h_error("Duplicate pattern")?;
                        }
                    }
                    if self.cur_cmd == Cmd::RIGHT_BRACE {
                        break;
                    }
                    k = 0;
                    hyf[0] = 0;
                    digit_sensed = false;
                }
                _ => {
                    self.print_err("Bad ");
                    self.print_esc("patterns");
                    self.help(&["(See Appendix H.)"]);
                    self.error()?;
                }
            }
        }
        if self.int_par(codes::SAVING_HYPH_CODES_CODE) > 0 {
            let eqtb = &self.st.eqtb;
            self.hyphenation.store_hyph_codes(lang, |c| eqtb.lc(c as u32) as u8).map_err(|o| self.hyph_overflow(o))?;
        }
        Ok(())
    }

    pub fn new_hyph_exceptions(&mut self) -> R<()> {
        self.segments.uses(Uses::OUTSIDE);
        self.scan_left_brace()?;
        let lang = self.cur_lang();
        let hyph_index = self.hyphenation.hyph_index(lang);
        let mut hc = [0u8; MAX_WORD + 1];
        let mut positions: Vec<u8> = Vec::new();
        let mut n = 0usize;
        loop {
            self.get_x_token()?;
            loop {
                match self.cur_cmd {
                    Cmd::LETTER | Cmd::OTHER_CHAR | Cmd::CHAR_GIVEN => {
                        if self.cur_chr == b'-' as u32 {
                            if n < MAX_WORD {
                                positions.push(n as u8);
                            }
                        } else {
                            let c = self.set_lc_code(hyph_index, self.cur_chr);
                            if c == 0 {
                                self.print_err("Not a letter");
                                self.help(&[
                                    "Letters in \\hyphenation words must have \\lccode>0.",
                                    "Proceed; I'll ignore the character I just read.",
                                ]);
                                self.error()?;
                            } else if n < MAX_WORD {
                                n += 1;
                                hc[n] = c;
                            }
                        }
                    }
                    Cmd::CHAR_NUM => {
                        self.scan_char_num()?;
                        self.cur_chr = self.cur_val as u32;
                        self.cur_cmd = Cmd::CHAR_GIVEN;
                        continue;
                    }
                    Cmd::SPACER | Cmd::RIGHT_BRACE => {
                        if n > 1 {
                            self.hyphenation
                                .insert_exception(lang, &hc[1..=n], &positions)
                                .map_err(|o| self.hyph_overflow(o))?;
                        }
                        if self.cur_cmd == Cmd::RIGHT_BRACE {
                            return Ok(());
                        }
                        n = 0;
                        positions.clear();
                    }
                    _ => {
                        self.print_err("Improper ");
                        self.print_esc("hyphenation");
                        self.print_raw(" will be flushed");
                        self.help(&[
                            "Hyphenation exceptions must contain only letters",
                            "and hyphens. But continue; I'll forgive and forget.",
                        ]);
                        self.error()?;
                    }
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::{Engine, Interaction};
    use crate::input::FileSystem;

    fn run(source: &str) -> Engine {
        run_after(source, |_| {})
    }

    fn run_after(source: &str, prepare: impl FnOnce(&mut Engine)) -> Engine {
        let mut fs = FileSystem::without_search_paths(std::env::temp_dir());
        let preamble = "\\catcode`\\{=1 \\catcode`\\}=2 \\catcode`\\#=6 ";
        fs.overlay.insert("hyphtest.tex".into(), format!("{preamble}{source}\n\\end\n").into_bytes().into());
        let mut e = Engine::new(fs);
        e.interaction = Interaction::Batch;
        prepare(&mut e);
        e.run("hyphtest").ok();
        e
    }

    fn show(e: &Engine, word: &str, lang: u8) -> String {
        let hc: Vec<u8> = word.bytes().map(|b| e.set_lc_code(e.hyphenation.hyph_index(lang), b as u32)).collect();
        let at = e.hyphenation.hyphenate(&hc, lang, 2, 3);
        let mut s = String::new();
        for (i, ch) in word.chars().enumerate() {
            s.push(ch);
            if at.contains(&(i + 1)) {
                s.push('-');
            }
        }
        s
    }

    #[test]
    fn patterns_and_exceptions_from_source() {
        let mut e = run("\\patterns{hy3ph he2n hen5at hena4 1na n2at 1tio 2io o2n}\
             \\hyphenation{ta-ble}\\language=1 \\patterns{1b}");
        e.init_trie().unwrap();
        assert_eq!(show(&e, "hyphenation", 0), "hy-phen-ation");
        assert_eq!(show(&e, "HYPHENATION", 0), "HY-PHEN-ATION");
        assert_eq!(show(&e, "table", 0), "ta-ble");
        assert_eq!(show(&e, "abbbbb", 1), "ab-b-bbb");
    }

    #[test]
    fn saved_hyph_codes_override_lccode() {
        let mut e = run("\\savinghyphcodes=1 \\lccode`\\Q=`\\a \\patterns{a1b}\\lccode`\\Q=0 ");
        e.init_trie().unwrap();
        let idx = e.hyphenation.hyph_index(0);
        assert_eq!(e.set_lc_code(idx, b'Q' as u32), b'a');
        assert_eq!(show(&e, "xxQbxx", 0), "xxQ-bxx");
    }

    #[test]
    fn errors_are_reported_like_tex() {
        let e = run("\\patterns{a1b a1b 1\\relax x}\\hyphenation{a\\relax b 1}");
        let log = String::from_utf8_lossy(&e.out.log).into_owned();
        assert!(log.contains("! Duplicate pattern."), "{log}");
        assert!(log.contains("! Bad \\patterns."), "{log}");
        assert!(log.contains("! Improper \\hyphenation will be flushed."), "{log}");
        assert!(log.contains("! Not a letter."), "{log}");
    }

    #[test]
    fn patterns_after_packing_are_too_late() {
        let e = run_after("\\patterns{x1y \\relax{z}}\\hyphenation{a-b}", |e| e.init_trie().unwrap());
        let log = String::from_utf8_lossy(&e.out.log).into_owned();
        assert!(log.contains("! Too late for \\patterns.\nl.1 "), "{log}");
        assert!(log.contains("\\catcode`\\#=6 \\patterns\n"), "{log}");
        assert!(log.contains("All patterns must be given before typesetting begins."), "{log}");
        assert_eq!(log.matches("! ").count(), 1, "{log}");
        assert_eq!(e.hyphenation.exception_count(), 1);
        assert_eq!(e.hyphenation.hyphenate(b"ab", 0, 1, 1), vec![1]);
    }
}
