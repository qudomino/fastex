use super::input::Identifier;
use super::strings::{FunctionClass, HashLocation, Ilk, Lookup};
use super::tables;
use super::{GlobalString, Run, Step, Stop};

pub(super) const CODE_INCREMENT: usize = 3000;
pub(super) const GLOBAL_STRINGS_INCREMENT: usize = 10;
const DEFINITION_INCREMENT: usize = 50;

/// The compiled body of a style's functions.
#[derive(Clone, Copy)]
pub(super) enum Code {
    Call(HashLocation),
    Quote(HashLocation),
    End,
}

/// A function whose body is being scanned.
struct Definition {
    at: HashLocation,
    body: Vec<Code>,
    length: usize,
    space: usize,
}

impl Definition {
    fn new(at: HashLocation) -> Self {
        Self { at, body: Vec::new(), length: 0, space: DEFINITION_INCREMENT }
    }
}

pub(super) fn class_name(class: FunctionClass) -> &'static str {
    match class {
        FunctionClass::BuiltIn => "built-in",
        FunctionClass::Wizard => "wizard-defined",
        FunctionClass::IntegerLiteral => "integer-literal",
        FunctionClass::StringLiteral => "string-literal",
        FunctionClass::Field => "field",
        FunctionClass::IntegerEntryVariable => "integer-entry-variable",
        FunctionClass::StringEntryVariable => "string-entry-variable",
        FunctionClass::IntegerGlobalVariable => "integer-global-variable",
        FunctionClass::StringGlobalVariable => "string-global-variable",
    }
}

impl Run<'_> {
    pub(super) fn read_style(&mut self) -> Step {
        if self.style.is_none() {
            return Ok(());
        }
        self.line.move_to_end();
        while self.skip_style_space()? {
            match self.process_style_command() {
                Ok(()) | Err(Stop::Skip) => {}
                Err(stop) => return Err(stop),
            }
        }
        Ok(())
    }

    fn read_style_line(&mut self) -> Step<bool> {
        self.count_step()?;
        let read = self.line.read_from(&mut self.style_input, &mut self.buffer_size, &mut self.report)?;
        if read {
            self.style_line += 1;
        }
        Ok(read)
    }

    /// Moves to the next character that is neither white space nor part of a
    /// comment, and returns `false` when there is none.
    fn skip_style_space(&mut self) -> Step<bool> {
        loop {
            if self.line.skip_white() && self.line.current() != b'%' {
                return Ok(true);
            }
            if !self.read_style_line()? {
                return Ok(false);
            }
            self.line.rewind();
        }
    }

    fn expect_more(&mut self, command: &str) -> Step {
        if self.skip_style_space()? {
            return Ok(());
        }
        self.report.print("Illegal end of style file in command: ");
        Err(self.style_error(command))
    }

    fn style_file_name(&self) -> Vec<u8> {
        [self.style.map_or(&b""[..], |s| self.pool.get(s)), b".bst"].concat()
    }

    pub(super) fn print_style_place(&mut self) {
        let name = self.style_file_name();
        self.report.set_place(&name, self.style_line);
        self.report.print(format!("--line {} of file ", self.style_line));
        self.report.print(name);
        self.report.print("\n");
    }

    pub(super) fn style_warning(&mut self, text: &str) {
        self.report.print(text);
        self.print_style_place();
        self.report.mark_warning();
    }

    /// Reports an error and skips everything up to the next blank line.
    pub(super) fn style_error(&mut self, text: impl AsRef<[u8]>) -> Stop {
        self.report.print(text);
        self.report.end_text();
        self.report.print("-");
        self.print_style_place();
        self.show_line_and_mark_error();
        while !self.line.is_empty() {
            match self.read_style_line() {
                Ok(true) => {}
                Ok(false) => return Stop::EndOfStyle,
                Err(stop) => return stop,
            }
        }
        self.line.move_to_end();
        Stop::Skip
    }

    /// Reports an error in a function's body and skips the rest of the token.
    fn token_error(&mut self, text: impl AsRef<[u8]>) {
        self.report.print(text);
        self.report.end_text();
        self.report.print("-");
        self.print_style_place();
        self.report.mark_error();
        self.line.scan_to_white_or(b"}%");
    }

    fn process_style_command(&mut self) -> Step {
        if !self.line.scan_letters() {
            let c = self.line.current();
            return Err(self.style_error([b"\"", &[c][..], b"\" can't start a style-file command"].concat()));
        }
        self.line.lower_token();
        match self.line.token() {
            b"entry" => self.entry_command(),
            b"execute" => self.execute_command(),
            b"function" => self.function_command(),
            b"integers" => self.integers_command(),
            b"iterate" => self.iterate_command(),
            b"macro" => self.macro_command(),
            b"read" => self.read_command(),
            b"reverse" => self.reverse_command(),
            b"sort" => self.sort_command(),
            b"strings" => self.strings_command(),
            _ => {
                self.print_token();
                Err(self.style_error(" is an illegal style-file command"))
            }
        }
    }

    fn scan_style_identifier(&mut self, command: &str) -> Step {
        let problem = match self.line.scan_identifier(b"}%") {
            Identifier::Complete => return Ok(()),
            Identifier::Missing => "begins",
            Identifier::FollowedByOther => "immediately follows",
        };
        self.report.print("\"");
        self.report.print([self.line.current()]);
        self.report.print(format!("\" {problem} identifier, command: "));
        Err(self.style_error(command))
    }

    fn expect_brace(&mut self, brace: u8, command: &str) -> Step {
        if self.line.current() != brace {
            self.report.print(format!("\"{}\" is missing in command: ", brace as char));
            return Err(self.style_error(command));
        }
        self.line.advance();
        Ok(())
    }

    /// Enters the current token, in lower case, as the name of a new function.
    fn define_named(&mut self, class: FunctionClass, info: i32) -> Step<HashLocation> {
        self.line.lower_token();
        let Lookup { at, found } =
            self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::Function)?;
        if found {
            self.print_string(self.table.text(at));
            self.report.print(format!(" is already a type \"{}", class_name(self.table.class(at))));
            return Err(self.style_error("\" function name\n"));
        }
        self.table.set_class(at, class);
        self.table.set_info(at, info);
        Ok(at)
    }

    /// Scans a braced list of names and calls `define` at each.
    fn scan_names(&mut self, command: &str, define: impl Fn(&mut Self) -> Step) -> Step {
        self.expect_brace(b'{', command)?;
        self.expect_more(command)?;
        while self.line.current() != b'}' {
            self.scan_style_identifier(command)?;
            define(self)?;
            self.expect_more(command)?;
        }
        self.line.advance();
        Ok(())
    }

    fn entry_command(&mut self) -> Step {
        if self.entry_seen {
            return Err(self.style_error("Illegal, another entry command"));
        }
        self.entry_seen = true;
        self.expect_more("entry")?;
        self.scan_names("entry", |run| {
            run.define_named(FunctionClass::Field, run.fields_per_entry as i32)?;
            run.fields_per_entry += 1;
            Ok(())
        })?;
        self.expect_more("entry")?;
        if self.fields_per_entry == super::entry::PREDEFINED_FIELDS {
            self.style_warning("Warning--I didn't find any fields");
        }
        self.scan_names("entry", |run| {
            run.define_named(FunctionClass::IntegerEntryVariable, run.integers_per_entry as i32)?;
            run.integers_per_entry += 1;
            Ok(())
        })?;
        self.expect_more("entry")?;
        self.scan_names("entry", |run| {
            run.define_named(FunctionClass::StringEntryVariable, run.strings_per_entry as i32)?;
            run.strings_per_entry += 1;
            Ok(())
        })
    }

    fn integers_command(&mut self) -> Step {
        self.expect_more("integers")?;
        self.scan_names("integers", |run| run.define_named(FunctionClass::IntegerGlobalVariable, 0).map(|_| ()))
    }

    fn strings_command(&mut self) -> Step {
        self.expect_more("strings")?;
        self.scan_names("strings", |run| {
            run.define_named(FunctionClass::StringGlobalVariable, run.global_strings.len() as i32)?;
            if run.global_strings.len() == run.global_string_space {
                let (from, to) = (run.global_string_space, run.global_string_space + GLOBAL_STRINGS_INCREMENT);
                run.report.reallocated("glb_str_ptr", 4, from, to);
                run.report.reallocated("global_strs", run.options.global_string_size + 1, from, to);
                run.report.reallocated("glb_str_end", 4, from, to);
                run.global_string_space = to;
            }
            run.global_strings.push(GlobalString { lasting: 0, copy: Vec::new() });
            Ok(())
        })
    }

    /// Scans the braced name of the function that a command is to call.
    fn scan_function_argument(&mut self, command: &str) -> Step<HashLocation> {
        if !self.read_seen {
            return Err(self.style_error(format!("Illegal, {command} command before read command")));
        }
        self.expect_more(command)?;
        self.expect_brace(b'{', command)?;
        self.expect_more(command)?;
        self.scan_style_identifier(command)?;
        self.line.lower_token();
        let function = self.table.find(&self.pool, self.line.token(), Ilk::Function);
        if !function.found {
            self.print_token();
            return Err(self.style_error(" is an unknown function"));
        }
        let class = self.table.class(function.at);
        if !matches!(class, FunctionClass::BuiltIn | FunctionClass::Wizard) {
            self.print_token();
            return Err(self.style_error(format!(" has bad function type {}", class_name(class))));
        }
        self.expect_more(command)?;
        self.expect_brace(b'}', command)?;
        Ok(function.at)
    }

    fn execute_command(&mut self) -> Step {
        let function = self.scan_function_argument("execute")?;
        self.execute_once(function)
    }

    fn iterate_command(&mut self) -> Step {
        let function = self.scan_function_argument("iterate")?;
        self.execute_for_each(function, 0..self.cite_count)
    }

    fn reverse_command(&mut self) -> Step {
        let function = self.scan_function_argument("reverse")?;
        self.execute_for_each(function, (0..self.cite_count).rev())
    }

    fn sort_command(&mut self) -> Step {
        if !self.read_seen {
            return Err(self.style_error("Illegal, sort command before read command"));
        }
        self.sort_entries();
        Ok(())
    }

    fn macro_command(&mut self) -> Step {
        if self.read_seen {
            return Err(self.style_error("Illegal, macro command after read command"));
        }
        self.expect_more("macro")?;
        self.expect_brace(b'{', "macro")?;
        self.expect_more("macro")?;
        self.scan_style_identifier("macro")?;
        self.line.lower_token();
        let name = self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::Macro)?;
        if name.found {
            self.print_token();
            return Err(self.style_error(" is already defined as a macro"));
        }
        self.table.set_info(name.at, self.table.text(name.at) as i32);
        self.expect_more("macro")?;
        self.expect_brace(b'}', "macro")?;
        self.expect_more("macro")?;
        self.expect_brace(b'{', "macro")?;
        self.expect_more("macro")?;
        if self.line.current() != b'"' {
            return Err(self.style_error("A macro definition must be \"-delimited"));
        }
        self.line.advance();
        if !self.line.scan_to(b'"') {
            return Err(self.style_error("There's no `\"' to end macro definition"));
        }
        let definition = self.enter_string_literal()?;
        self.table.set_info(name.at, self.table.text(definition) as i32);
        self.line.advance();
        self.expect_more("macro")?;
        self.expect_brace(b'}', "macro")
    }

    fn enter_string_literal(&mut self) -> Step<HashLocation> {
        let literal = self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::Text)?.at;
        self.table.set_class(literal, FunctionClass::StringLiteral);
        Ok(literal)
    }

    fn function_command(&mut self) -> Step {
        self.expect_more("function")?;
        self.expect_brace(b'{', "function")?;
        self.expect_more("function")?;
        self.scan_style_identifier("function")?;
        let function = self.define_named(FunctionClass::Wizard, 0)?;
        if self.table.text(function) == self.default_type_name {
            self.default_type = function;
        }
        self.expect_more("function")?;
        self.expect_brace(b'}', "function")?;
        self.expect_more("function")?;
        self.expect_brace(b'{', "function")?;
        self.scan_function_body(function)
    }

    /// Scans the body of `function` and those of the functions nested in it.
    /// An error that ends an inner body does not end the one around it.
    fn scan_function_body(&mut self, function: HashLocation) -> Step {
        let mut open = vec![Definition::new(function)];
        while let Some(definition) = open.last_mut() {
            match self.expect_more("function") {
                Ok(()) if self.line.current() == b'}' => {
                    self.finish_definition(definition);
                    self.line.advance();
                    open.pop();
                }
                Ok(()) => {
                    if let Some(nested) = self.scan_body_token(definition, function)? {
                        open.push(Definition::new(nested));
                        self.report.check_memory(open.len() * DEFINITION_INCREMENT)?;
                    }
                }
                Err(Stop::Skip) => {
                    open.pop();
                    if open.is_empty() {
                        return Err(Stop::Skip);
                    }
                }
                Err(stop) => return Err(stop),
            }
        }
        Ok(())
    }

    fn add_code(&mut self, definition: &mut Definition, code: Code) {
        definition.body.push(code);
        let locations = if matches!(code, Code::Quote(_)) { 2 } else { 1 };
        for _ in 0..locations {
            if definition.length == definition.space {
                let (from, to) = (definition.space, definition.space + DEFINITION_INCREMENT);
                self.report.reallocated("singl_function", 4, from, to);
                definition.space = to;
            }
            definition.length += 1;
        }
    }

    fn finish_definition(&mut self, definition: &mut Definition) {
        self.add_code(definition, Code::End);
        while definition.length + self.code_length > self.code_space {
            let (from, to) = (self.code_space, self.code_space + CODE_INCREMENT);
            self.report.reallocated("wiz_functions", 4, from, to);
            self.code_space = to;
        }
        self.table.set_info(definition.at, self.code.len() as i32);
        self.code.append(&mut definition.body);
        self.code_length += definition.length;
    }

    /// Adds one token to a body. For a brace, returns the function it opens.
    fn scan_body_token(&mut self, definition: &mut Definition, outermost: HashLocation) -> Step<Option<HashLocation>> {
        match self.line.current() {
            b'#' => {
                self.line.advance();
                let Some(value) = self.line.scan_integer() else {
                    self.token_error("Illegal integer in integer literal");
                    return Ok(None);
                };
                let literal =
                    self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::Integer)?;
                if !literal.found {
                    self.table.set_class(literal.at, FunctionClass::IntegerLiteral);
                    self.table.set_info(literal.at, value);
                }
                self.add_literal(definition, literal.at);
            }
            b'"' => {
                self.line.advance();
                if !self.line.scan_to(b'"') {
                    self.token_error("No `\"' to end string literal");
                    return Ok(None);
                }
                let literal = self.enter_string_literal()?;
                self.line.advance();
                self.add_literal(definition, literal);
            }
            b'\'' => {
                self.line.advance();
                if let Some(at) = self.scan_function_name(outermost) {
                    self.add_code(definition, Code::Quote(at));
                }
            }
            b'{' => {
                let name = format!("'{}", self.implicit_functions);
                let nested = self.insert_text(name.as_bytes(), Ilk::Function)?;
                self.implicit_functions += 1;
                self.table.set_class(nested, FunctionClass::Wizard);
                self.add_code(definition, Code::Quote(nested));
                self.line.advance();
                return Ok(Some(nested));
            }
            _ => {
                if let Some(at) = self.scan_function_name(outermost) {
                    self.add_code(definition, Code::Call(at));
                }
            }
        }
        Ok(None)
    }

    fn add_literal(&mut self, definition: &mut Definition, literal: HashLocation) {
        let next = self.line.current();
        if !self.line.at_end() && !tables::is_white(next) && next != b'}' && next != b'%' {
            self.report.print("\"");
            self.report.print([next]);
            self.token_error("\" can't follow a literal");
        } else {
            self.add_code(definition, Code::Call(literal));
        }
    }

    /// Scans the name of a function other than the one being defined.
    fn scan_function_name(&mut self, outermost: HashLocation) -> Option<HashLocation> {
        self.line.scan_to_white_or(b"}%");
        self.line.lower_token();
        let function = self.table.find(&self.pool, self.line.token(), Ilk::Function);
        if !function.found {
            self.print_token();
            self.token_error(" is an unknown function");
            return None;
        }
        if function.at == outermost {
            self.report.print("Curse you, wizard, before you recurse me:\nfunction ");
            self.print_token();
            self.token_error(" is illegal in its own definition\n");
            return None;
        }
        Some(function.at)
    }
}
