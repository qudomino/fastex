use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, R};
use crate::token::Token;

impl Engine {
    fn absorb_hyph_group(&mut self) -> R<Vec<Token>> {
        self.scan_left_brace()?;
        let mut toks = Vec::new();
        let mut depth = 1;
        loop {
            self.get_x_token()?;
            match self.cur_cmd {
                Cmd::LEFT_BRACE => depth += 1,
                Cmd::RIGHT_BRACE => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(toks);
                    }
                }
                _ => {}
            }
            toks.push(self.cur_tok);
        }
    }

    fn cur_lang(&self) -> i32 {
        let l = self.int_par(codes::LANGUAGE_CODE);
        if (1..=255).contains(&l) { l } else { 0 }
    }

    pub fn new_patterns(&mut self) -> R<()> {
        let lang = self.cur_lang();
        let toks = self.absorb_hyph_group()?;
        self.hyphenation.patterns.push((lang, toks));
        Ok(())
    }

    pub fn new_hyph_exceptions(&mut self) -> R<()> {
        let lang = self.cur_lang();
        let toks = self.absorb_hyph_group()?;
        self.hyphenation.exceptions.push((lang, toks));
        Ok(())
    }
}
