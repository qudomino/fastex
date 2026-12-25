use super::input::{Identifier, Input};
use super::strings::{FunctionClass, HashLocation, Ilk, Lookup, StrNumber};
use super::syntax::{Token, TokenKind};
use super::tables;
use super::{EntryType, Run, Step, Stop, entry};

const EXTENSION: &[u8] = b".bib";

pub(super) struct Database<'a> {
    pub(super) name: StrNumber,
    pub(super) input: Input<'a>,
}

/// Where the value of a field being scanned goes.
#[derive(Clone, Copy)]
enum Destination {
    Nowhere,
    Preamble,
    Macro(HashLocation),
    Field(HashLocation),
}

impl Destination {
    fn is_command(self) -> bool {
        matches!(self, Self::Preamble | Self::Macro(_))
    }
}

impl Run<'_> {
    pub(super) fn name_with_bib_extension(&self, name: StrNumber) -> Vec<u8> {
        let name = self.pool.get(name);
        [name, if name.ends_with(EXTENSION) { b"" } else { EXTENSION }].concat()
    }

    pub(super) fn database_name(&self) -> Vec<u8> {
        self.databases.get(self.current_database).map_or(Vec::new(), |d| self.name_with_bib_extension(d.name))
    }

    pub(super) fn read_command(&mut self) -> Step {
        if self.read_seen {
            return Err(self.style_error("Illegal, another read command"));
        }
        self.read_seen = true;
        if !self.entry_seen {
            return Err(self.style_error("Illegal, read command before entry command"));
        }
        let rest_of_line = self.line.save_unread();
        self.read_databases()?;
        self.line.restore_unread(rest_of_line);
        Ok(())
    }

    fn read_databases(&mut self) -> Step {
        self.make_room_for_fields(self.fields_per_entry * self.cite_count);
        if self.all_entries {
            for cite in &mut self.cites[self.all_marker..self.cites_from_aux] {
                cite.info = cite.key;
                cite.exists = false;
            }
            self.cite_count = self.all_marker;
        }
        self.reading_started = true;
        for number in 0..self.databases.len() {
            self.current_database = number;
            self.report.print(format!("Database file #{}: ", number + 1));
            let name = self.database_name();
            self.report.print(name);
            self.report.print("\n");
            self.report.begin_message();
            self.database_line = 0;
            self.line.move_to_end();
            while !self.databases[number].input.at_end() {
                self.entry_key.clear();
                match self.read_entry_or_command() {
                    Ok(()) | Err(Stop::Skip) => {}
                    Err(stop) => return Err(stop),
                }
            }
        }
        self.reading_completed = true;
        self.entry_key.clear();
        self.complete_entries()
    }

    fn read_database_line(&mut self) -> Step<bool> {
        self.count_step()?;
        let input = &mut self.databases[self.current_database].input;
        let read = self.line.read_from(input, &mut self.buffer_size, &mut self.report)?;
        if read {
            self.database_line += 1;
            self.line.rewind();
        }
        Ok(read)
    }

    /// Where in the database the current character is.
    pub(super) fn offset(&self) -> usize {
        self.databases[self.current_database].input.line_start() + self.line.position()
    }

    /// Takes note of the token from `start` to the current character, if tokens are wanted.
    fn note(&mut self, kind: TokenKind, start: usize) {
        let range = start..self.offset();
        if let Some(tokens) = &mut self.tokens {
            tokens.push(Token { kind, range });
        }
    }

    /// Moves past the current character, which is a token.
    fn advance_past(&mut self, kind: TokenKind) {
        let start = self.offset();
        self.line.advance();
        self.note(kind, start);
    }

    fn print_database_place(&mut self) {
        let name = self.database_name();
        self.report.set_place(&name, self.database_line);
        if !self.entry_key.is_empty() {
            self.report.set_entry(&self.entry_key);
        }
        self.report.print(format!("--line {} of file ", self.database_line));
        self.report.print(name);
        self.report.print("\n");
    }

    fn database_error(&mut self, in_command: bool, text: impl AsRef<[u8]>) -> Stop {
        self.report.print(text);
        self.report.end_text();
        self.report.print("-");
        self.print_database_place();
        self.show_line_and_mark_error();
        let skipped = if in_command { "command" } else { "entry" };
        self.report.print(format!("I'm skipping whatever remains of this {skipped}\n"));
        self.report.begin_message();
        Stop::Skip
    }

    fn database_warning(&mut self, text: &str) {
        self.report.print(text);
        self.print_database_place();
        self.report.mark_warning();
    }

    fn expect_more_database(&mut self, in_command: bool) -> Step {
        while !self.line.skip_white() {
            if !self.read_database_line()? {
                return Err(self.database_error(in_command, "Illegal end of database file"));
            }
        }
        Ok(())
    }

    fn scan_database_identifier(&mut self, kind: TokenKind, may_follow: &[u8], in_command: bool, what: &str) -> Step {
        let start = self.offset();
        match self.line.scan_identifier(may_follow) {
            Identifier::Complete => {
                self.note(kind, start);
                return Ok(());
            }
            Identifier::Missing => self.report.print("You're missing "),
            Identifier::FollowedByOther => {
                self.report.print("\"");
                self.report.print([self.line.current()]);
                self.report.print("\" immediately follows ");
            }
        }
        Err(self.database_error(in_command, what))
    }

    /// Scans the delimiter that opens an entry or a command, and returns the
    /// one that closes it.
    fn scan_opening_delimiter(&mut self, in_command: bool) -> Step<u8> {
        let close = match self.line.current() {
            b'{' => b'}',
            b'(' => b')',
            _ => return Err(self.database_error(in_command, "I was expecting a `{' or a `('")),
        };
        self.advance_past(TokenKind::Open);
        self.expect_more_database(in_command)?;
        Ok(close)
    }

    pub(super) fn read_entry_or_command(&mut self) -> Step {
        while !self.line.scan_to(b'@') {
            if !self.read_database_line()? {
                return Ok(());
            }
        }
        self.advance_past(TokenKind::At);
        self.expect_more_database(false)?;
        self.scan_database_identifier(TokenKind::Type, b"{(", false, "an entry type")?;
        self.line.lower_token();
        match self.line.token() {
            b"comment" => return Ok(()),
            b"preamble" => return self.read_preamble(),
            b"string" => return self.read_string_definition(),
            _ => {}
        }
        let function = self.table.find(&self.pool, self.line.token(), Ilk::Function);
        let entry_type = if function.found && self.table.class(function.at) == FunctionClass::Wizard {
            EntryType::Function(function.at)
        } else {
            EntryType::Undefined
        };
        self.expect_more_database(false)?;
        let close = self.scan_opening_delimiter(false)?;
        let start = self.offset();
        self.line.scan_to_white_or(if close == b')' { b"," } else { b",}" });
        self.note(TokenKind::Key, start);
        self.entry_key.extend_from_slice(self.line.token());
        let index = self.place_entry(entry_type)?;
        self.expect_more_database(false)?;
        self.read_fields(index, close)
    }

    fn read_preamble(&mut self) -> Step {
        if self.preambles.len() == self.database_space {
            self.grow_database_arrays();
        }
        self.expect_more_database(true)?;
        let close = self.scan_opening_delimiter(true)?;
        self.read_field_value(Destination::Preamble, None, close)?;
        self.expect_end_of_command(close, "preamble")
    }

    fn read_string_definition(&mut self) -> Step {
        self.expect_more_database(true)?;
        let close = self.scan_opening_delimiter(true)?;
        self.scan_database_identifier(TokenKind::Name, b"=", true, "a string name")?;
        self.line.lower_token();
        let name = self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::Macro)?.at;
        self.table.set_info(name, self.table.text(name) as i32);
        self.expect_more_database(true)?;
        self.scan_equals_sign(true)?;
        self.read_field_value(Destination::Macro(name), None, close)?;
        self.expect_end_of_command(close, "string")
    }

    fn expect_end_of_command(&mut self, close: u8, command: &str) -> Step {
        if self.line.current() != close {
            let text = format!("Missing \"{}\" in {command} command", close as char);
            return Err(self.database_error(true, text));
        }
        self.advance_past(TokenKind::Close);
        Ok(())
    }

    fn scan_equals_sign(&mut self, in_command: bool) -> Step {
        if self.line.current() != b'=' {
            return Err(self.database_error(in_command, "I was expecting an \"=\""));
        }
        self.advance_past(TokenKind::Equals);
        self.expect_more_database(in_command)
    }

    fn read_fields(&mut self, index: Option<usize>, close: u8) -> Step {
        while self.line.current() != close {
            if self.line.current() != b',' {
                let text = format!("I was expecting a `,' or a `{}'", close as char);
                return Err(self.database_error(false, text));
            }
            self.advance_past(TokenKind::Comma);
            self.expect_more_database(false)?;
            if self.line.current() == close {
                break;
            }
            self.scan_database_identifier(TokenKind::Name, b"=", false, "a field name")?;
            let mut destination = Destination::Nowhere;
            if index.is_some() {
                self.line.lower_token();
                let name = self.table.find(&self.pool, self.line.token(), Ilk::Function);
                if name.found && self.table.class(name.at) == FunctionClass::Field {
                    destination = Destination::Field(name.at);
                }
            }
            self.expect_more_database(false)?;
            self.scan_equals_sign(false)?;
            self.read_field_value(destination, index, close)?;
        }
        self.advance_past(TokenKind::Close);
        Ok(())
    }

    /// Finds or makes a place for the entry whose key was just scanned, and
    /// returns `None` if the entry is not wanted.
    fn place_entry(&mut self, entry_type: EntryType) -> Step<Option<usize>> {
        let lower = self.line.token().to_ascii_lowercase();
        let lower = if self.all_entries {
            self.table.find_or_insert(&mut self.pool, &mut self.report, &lower, Ilk::LowerCaseCite)?
        } else {
            self.table.find(&self.pool, &lower, Ilk::LowerCaseCite)
        };
        let mut index = 0;
        if lower.found {
            index = self.table.info(self.table.info(lower.at) as usize) as usize;
            if !self.is_first_occurrence(index, lower.at)? {
                return Err(self.database_error(false, "Repeated entry"));
            }
        }
        if self.all_entries {
            if !lower.found || index >= self.all_marker {
                let cite = if lower.found {
                    self.cites[index].exists = true;
                    self.table.info(lower.at) as usize
                } else {
                    let cite =
                        self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::Cite)?;
                    if cite.found {
                        return Err(self.report.confusion("Cite hash error"));
                    }
                    cite.at
                };
                index = self.add_entry(cite, lower.at);
            }
        } else if !lower.found {
            return Ok(None);
        }
        self.cites[index].entry_type = entry_type;
        if entry_type == EntryType::Undefined {
            self.report.print("Warning--entry type for \"");
            self.print_token();
            self.database_warning("\" isn't style-file defined\n");
        }
        Ok(Some(index))
    }

    fn is_first_occurrence(&mut self, index: usize, lower: HashLocation) -> Step<bool> {
        if !self.all_entries || index < self.all_marker || index >= self.cites_from_aux {
            if self.cites[index].entry_type == EntryType::Absent {
                if !self.all_entries && index >= self.cites_from_aux {
                    let cite =
                        self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::Cite)?;
                    if !cite.found {
                        self.table.set_info(lower, cite.at as i32);
                        self.table.set_info(cite.at, index as i32);
                        self.cites[index].key = self.table.text(cite.at);
                    }
                }
                return Ok(true);
            }
        } else if !self.cites[index].exists {
            let key = self.pool.get(self.cites[index].info).to_ascii_lowercase();
            let earlier = self.table.find(&self.pool, &key, Ilk::LowerCaseCite);
            if !earlier.found {
                return Err(self.report.confusion("A cite key disappeared"));
            }
            if earlier.at == lower {
                return Ok(true);
            }
        }
        if self.cites[index].entry_type == EntryType::Absent {
            return Err(self.report.confusion("The cite list is messed up"));
        }
        Ok(false)
    }

    fn add_entry(&mut self, cite: HashLocation, lower: HashLocation) -> usize {
        let index = self.cite_count;
        self.make_room_for_cite(index);
        self.make_room_for_fields(self.fields_per_entry * (index + 1));
        self.cites[index].key = self.table.text(cite);
        self.table.set_info(cite, index as i32);
        self.table.set_info(lower, cite as i32);
        self.cite_count += 1;
        index
    }

    fn read_field_value(&mut self, destination: Destination, index: Option<usize>, close: u8) -> Step {
        self.field_value.clear();
        self.read_field_token(destination, close)?;
        while self.line.current() == b'#' {
            self.advance_past(TokenKind::Hash);
            self.expect_more_database(destination.is_command())?;
            self.read_field_token(destination, close)?;
        }
        self.store_field_value(destination, index)
    }

    fn read_field_token(&mut self, destination: Destination, close: u8) -> Step {
        match self.line.current() {
            b'{' => self.read_delimited(destination, b'}')?,
            b'"' => self.read_delimited(destination, b'"')?,
            b'0'..=b'9' => {
                let start = self.offset();
                self.line.scan_digits();
                self.note(TokenKind::Part, start);
                if !matches!(destination, Destination::Nowhere) {
                    for i in 0..self.line.token().len() {
                        self.add_to_field(self.line.token()[i])?;
                    }
                }
            }
            _ => self.read_macro(destination, close)?,
        }
        self.expect_more_database(destination.is_command())
    }

    fn add_to_field(&mut self, c: u8) -> Step {
        if self.field_value.len() >= self.buffer_size.get() {
            self.report.log(format!("Field filled up at {c}, reallocating.\n"));
            self.buffer_size.grow(&mut self.report)?;
        }
        self.field_value.push(c);
        Ok(())
    }

    /// At white space or the end of a line, adds one space to the field and
    /// moves to the next character that is not white space.
    fn compress_white(&mut self, in_command: bool) -> Step {
        if !self.line.at_end() && !tables::is_white(self.line.current()) {
            return Ok(());
        }
        self.add_to_field(b' ')?;
        self.expect_more_database(in_command)
    }

    fn read_delimited(&mut self, destination: Destination, close: u8) -> Step {
        let in_command = destination.is_command();
        let start = self.offset();
        self.line.advance();
        self.compress_white(in_command)?;
        if self.field_value.ends_with(b"  ") {
            self.field_value.pop();
        }
        if matches!(destination, Destination::Nowhere) {
            self.skip_balanced(close, in_command)?;
        } else {
            self.copy_balanced(close, in_command)?;
        }
        self.line.advance();
        self.note(TokenKind::Part, start);
        Ok(())
    }

    fn skip_balanced(&mut self, close: u8, in_command: bool) -> Step {
        let mut depth = 0usize;
        loop {
            let c = self.line.current();
            match c {
                _ if depth == 0 && c == close => return Ok(()),
                b'{' => depth += 1,
                b'}' if depth == 0 => return Err(self.database_error(in_command, "Unbalanced braces")),
                b'}' => depth -= 1,
                _ => {}
            }
            self.line.advance();
            let is_brace = matches!(c, b'{' | b'}');
            if is_brace || !self.line.scan_to_any(&[if depth == 0 { close } else { b'}' }, b'{', b'}']) {
                self.expect_more_database(in_command)?;
            }
        }
    }

    fn copy_balanced(&mut self, close: u8, in_command: bool) -> Step {
        let mut depth = 0usize;
        loop {
            let c = self.line.current();
            match c {
                _ if depth == 0 && c == close => return Ok(()),
                b'{' => depth += 1,
                b'}' if depth == 0 => return Err(self.database_error(in_command, "Unbalanced braces")),
                b'}' => depth -= 1,
                _ => {
                    self.copy_plain_text(if depth == 0 { close } else { b'}' })?;
                    self.compress_white(in_command)?;
                    continue;
                }
            }
            self.add_to_field(c)?;
            self.line.advance();
            self.compress_white(in_command)?;
        }
    }

    /// Copies the current character and those after it that are neither white
    /// space nor delimiters.
    fn copy_plain_text(&mut self, close: u8) -> Step {
        let is_plain = |c: &u8| !matches!(c, b'{' | b'}') && *c != close && !tables::is_white(*c);
        let rest = self.line.unread();
        let length = rest.iter().position(|c| !is_plain(c)).unwrap_or(rest.len());
        if self.field_value.len() + length <= self.buffer_size.get() {
            self.field_value.extend_from_slice(&rest[..length]);
        } else {
            for i in 0..length {
                self.add_to_field(self.line.unread()[i])?;
            }
        }
        self.line.advance_by(length);
        Ok(())
    }

    fn warn_about_macro(&mut self, problem: &str) {
        self.report.print("Warning--string name \"");
        self.print_token();
        self.database_warning(&format!("\" is {problem}\n"));
    }

    fn read_macro(&mut self, destination: Destination, close: u8) -> Step {
        self.scan_database_identifier(TokenKind::Part, &[b',', close, b'#'], destination.is_command(), "a field part")?;
        if matches!(destination, Destination::Nowhere) {
            return Ok(());
        }
        self.line.lower_token();
        let Lookup { at, found } = self.table.find(&self.pool, self.line.token(), Ilk::Macro);
        let own_definition = matches!(destination, Destination::Macro(name) if name == at);
        if own_definition {
            self.warn_about_macro("used in its own definition");
        }
        if !found {
            self.warn_about_macro("undefined");
        }
        if own_definition || !found {
            return Ok(());
        }
        let text = self.pool.range(self.table.info(at) as StrNumber);
        if self.field_value.is_empty() && !text.is_empty() && tables::is_white(self.pool.byte(text.start)) {
            self.add_to_field(b' ')?;
        }
        for i in text {
            let c = self.pool.byte(i);
            if !tables::is_white(c) {
                self.add_to_field(c)?;
            } else if self.field_value.last() != Some(&b' ') {
                self.add_to_field(b' ')?;
            }
        }
        Ok(())
    }

    fn store_field_value(&mut self, destination: Destination, index: Option<usize>) -> Step {
        let mut value = &self.field_value[..];
        if let Destination::Nowhere = destination {
            return Ok(());
        }
        if let Destination::Field(_) = destination {
            value = value.strip_suffix(b" ").unwrap_or(value);
            value = value.strip_prefix(b" ").unwrap_or(value);
        }
        let literal = self.table.find_or_insert(&mut self.pool, &mut self.report, value, Ilk::Text)?.at;
        self.table.set_class(literal, FunctionClass::StringLiteral);
        let text = self.table.text(literal);
        match (destination, index) {
            (Destination::Preamble, _) => self.preambles.push(text),
            (Destination::Macro(name), _) => self.table.set_info(name, text as i32),
            (Destination::Field(name), Some(index)) => return self.store_field(name, index, text),
            _ => {}
        }
        Ok(())
    }

    fn store_field(&mut self, name: HashLocation, index: usize, text: StrNumber) -> Step {
        let number = self.table.info(name) as usize;
        let field = index * self.fields_per_entry + number;
        if self.fields[field] != entry::MISSING {
            self.report.print("Warning--I'm ignoring ");
            self.print_string(self.cites[index].key);
            self.report.print("'s extra \"");
            self.print_string(self.table.text(name));
            self.database_warning("\" field\n");
            return Ok(());
        }
        self.fields[field] = text;
        if number == entry::CROSSREF && !self.all_entries {
            self.note_cross_reference(text)?;
        }
        Ok(())
    }

    /// Includes the entry referred to, or counts one more reference to it.
    fn note_cross_reference(&mut self, key: StrNumber) -> Step {
        let key = self.pool.get(key).to_vec();
        let lower = self.table.find_or_insert(
            &mut self.pool,
            &mut self.report,
            &key.to_ascii_lowercase(),
            Ilk::LowerCaseCite,
        )?;
        if lower.found {
            let parent = self.table.info(self.table.info(lower.at) as usize) as usize;
            if parent >= self.cites_from_aux {
                self.cites[parent].info += 1;
            }
            return Ok(());
        }
        let cite = self.table.find_or_insert(&mut self.pool, &mut self.report, &key, Ilk::Cite)?;
        if cite.found {
            return Err(self.report.confusion("Cite hash error"));
        }
        let parent = self.add_entry(cite.at, lower.at);
        self.cites[parent].info = 1;
        Ok(())
    }
}
