use super::strings::{FunctionClass, HashLocation, StrNumber};
use super::style::Code;
use super::{EntryType, Run, Step, entry};

pub(super) const STACK_INCREMENT: usize = 50;

#[derive(Clone, Copy, Debug)]
pub(super) enum Literal {
    Integer(i32),
    Text(StrNumber),
    Function(HashLocation),
    /// A field that the entry does not have, with its name.
    MissingField(StrNumber),
    /// What popping an empty stack gives.
    Nothing,
}

/// The types a function can require of its arguments.
#[derive(Clone, Copy)]
pub(super) enum Wanted {
    Integer,
    Text,
    Function,
}

pub(super) enum Frame {
    /// The next location of a wizard-defined function.
    Function(usize),
    While {
        test: HashLocation,
        body: HashLocation,
        testing: bool,
    },
}

/// What a built-in function leaves to be done.
pub(super) enum Next {
    Continue,
    Call(HashLocation),
}

impl Run<'_> {
    pub(super) fn execute_once(&mut self, function: HashLocation) -> Step {
        self.begin_command();
        self.entry = None;
        self.execute(function)?;
        self.end_command()
    }

    pub(super) fn execute_for_each(&mut self, function: HashLocation, ranks: impl Iterator<Item = usize>) -> Step {
        self.begin_command();
        for rank in ranks {
            self.entry = Some(self.order.get(rank).copied().unwrap_or(0));
            self.execute(function)?;
            self.end_command()?;
        }
        Ok(())
    }

    fn begin_command(&mut self) {
        self.stack.clear();
        self.first_temporary = self.pool.next();
    }

    fn end_command(&mut self) -> Step {
        if !self.stack.is_empty() {
            self.report.print(format!("ptr={}, stack=\n", self.stack.len()));
            self.print_whole_stack()?;
            self.execution_error("---the literal stack isn't empty");
        }
        if self.first_temporary != self.pool.next() {
            return Err(self.report.confusion("Nonempty empty string stack"));
        }
        Ok(())
    }

    /// Carries out a function and all it calls, without recursion.
    fn execute(&mut self, function: HashLocation) -> Step {
        self.frames.clear();
        self.call(function)?;
        while let Some(frame) = self.frames.last_mut() {
            match *frame {
                Frame::Function(ref mut next) => {
                    let code = self.code.get(*next).copied().unwrap_or(Code::End);
                    *next += 1;
                    match code {
                        Code::Call(function) => self.call(function)?,
                        Code::Quote(function) => self.push(Literal::Function(function)),
                        Code::End => {
                            self.frames.pop();
                        }
                    }
                }
                Frame::While { test, body, ref mut testing } => {
                    *testing = !*testing;
                    if *testing {
                        self.call(test)?;
                    } else if self.pop_condition()? {
                        self.call(body)?;
                    } else {
                        self.frames.pop();
                    }
                }
            }
        }
        Ok(())
    }

    fn pop_condition(&mut self) -> Step<bool> {
        match self.pop()? {
            Literal::Integer(n) => Ok(n > 0),
            other => {
                self.report_wrong_type(other, Wanted::Integer);
                Ok(false)
            }
        }
    }

    fn call(&mut self, function: HashLocation) -> Step {
        let mut function = function;
        loop {
            self.count_step()?;
            if self.steps > self.options.max_steps {
                return Err(self.report.overflow("number of steps ", self.options.max_steps as usize));
            }
            let info = self.table.info(function);
            match self.table.class(function) {
                FunctionClass::BuiltIn => match self.call_built_in(info as usize)? {
                    Next::Continue => {}
                    Next::Call(next) => {
                        function = next;
                        continue;
                    }
                },
                FunctionClass::Wizard => return self.push_frame(Frame::Function(info as usize)),
                FunctionClass::IntegerLiteral | FunctionClass::IntegerGlobalVariable => {
                    self.push(Literal::Integer(info));
                }
                FunctionClass::StringLiteral => self.push(Literal::Text(self.table.text(function))),
                FunctionClass::Field => self.push_field(function, info as usize),
                FunctionClass::IntegerEntryVariable => {
                    if let Some(entry) = self.require_entry() {
                        let value = self.entry_integers.get(entry * self.integers_per_entry + info as usize);
                        self.push(Literal::Integer(value.copied().unwrap_or(0)));
                    }
                }
                FunctionClass::StringEntryVariable => self.push_entry_string(info as usize)?,
                FunctionClass::StringGlobalVariable => self.push_global_string(info as usize)?,
            }
            return Ok(());
        }
    }

    pub(super) fn push_frame(&mut self, frame: Frame) -> Step {
        if self.frames.len() >= self.options.max_call_depth {
            return Err(self.report.overflow("function-call depth ", self.options.max_call_depth));
        }
        self.frames.push(frame);
        Ok(())
    }

    /// The entry being processed; reports an error if there is none.
    pub(super) fn require_entry(&mut self) -> Option<usize> {
        if self.entry.is_none() {
            self.execution_error("You can't mess with entries here");
        }
        self.entry
    }

    fn push_field(&mut self, function: HashLocation, number: usize) {
        let Some(index) = self.require_entry() else { return };
        let value = self.fields.get(index * self.fields_per_entry + number).copied().unwrap_or(entry::MISSING);
        self.push(if value == entry::MISSING {
            Literal::MissingField(self.table.text(function))
        } else {
            Literal::Text(value)
        });
    }

    fn push_entry_string(&mut self, number: usize) -> Step {
        let Some(index) = self.require_entry() else { return Ok(()) };
        let value = self.entry_strings.get(index * self.strings_per_entry + number).map_or(&[][..], Vec::as_slice);
        self.pool.make_room(value.len(), &mut self.report)?;
        self.pool.append(value);
        self.push_new_string()
    }

    fn push_global_string(&mut self, number: usize) -> Step {
        let string = &self.global_strings[number];
        if string.lasting > 0 {
            self.push(Literal::Text(string.lasting));
            return Ok(());
        }
        self.pool.make_room(string.copy.len(), &mut self.report)?;
        self.pool.append(&string.copy);
        self.push_new_string()
    }

    pub(super) fn push(&mut self, literal: Literal) {
        if self.stack.len() == self.stack_space {
            let (from, to) = (self.stack_space, self.stack_space + STACK_INCREMENT);
            self.report.reallocated("lit_stack", 4, from, to);
            self.report.reallocated("lit_stk_type", 1, from, to);
            self.stack_space = to;
        }
        self.stack.push(literal);
    }

    pub(super) fn is_temporary(&self, s: StrNumber) -> bool {
        s >= self.first_temporary
    }

    /// Makes the bytes at the end of the pool a string and pushes it.
    pub(super) fn push_new_string(&mut self) -> Step {
        let s = self.pool.make_string(&mut self.report)?;
        self.push(Literal::Text(s));
        Ok(())
    }

    /// Pushes a string that was just popped, unchanged.
    pub(super) fn push_again(&mut self, s: StrNumber) {
        if self.is_temporary(s) {
            self.pool.unflush();
        }
        self.push(Literal::Text(s));
    }

    pub(super) fn push_null(&mut self) {
        self.push(Literal::Text(self.null));
    }

    pub(super) fn pop(&mut self) -> Step<Literal> {
        let Some(literal) = self.stack.pop() else {
            self.execution_error("You can't pop an empty literal stack");
            return Ok(Literal::Nothing);
        };
        if let Literal::Text(s) = literal
            && self.is_temporary(s)
        {
            if s + 1 != self.pool.next() {
                return Err(self.report.confusion("Nontop top of string stack"));
            }
            self.pool.flush();
        }
        Ok(literal)
    }

    fn print_execution_place(&mut self) {
        self.report.end_text();
        if let Some(entry) = self.entry {
            let key = self.cites.get(entry).map_or(0, |c| c.key);
            self.report.set_entry(self.pool.get(key));
            self.report.print(" for entry ");
            self.print_string(key);
        }
        self.report.print("\nwhile executing");
    }

    pub(super) fn execution_error(&mut self, text: impl AsRef<[u8]>) {
        self.report.print(text);
        self.print_execution_place();
        self.report.print("-");
        self.print_style_place();
        self.report.mark_error();
    }

    pub(super) fn execution_warning(&mut self, text: &str) {
        self.report.print(text);
        self.print_execution_place();
        self.print_style_place();
        self.report.mark_warning();
    }

    pub(super) fn print_with_type(&mut self, literal: Literal) {
        match literal {
            Literal::Integer(n) => self.report.print(format!("{n} is an integer literal")),
            Literal::Text(s) => {
                self.report.print("\"");
                self.print_string(s);
                self.report.print("\" is a string literal");
            }
            Literal::Function(at) => {
                self.report.print("`");
                self.print_string(self.table.text(at));
                self.report.print("' is a function literal");
            }
            Literal::MissingField(name) => {
                self.report.print("`");
                self.print_string(name);
                self.report.print("' is a missing field");
            }
            Literal::Nothing => {}
        }
    }

    /// Reports an argument of the wrong type, unless it is missing altogether,
    /// which has been reported already.
    pub(super) fn report_wrong_type(&mut self, literal: Literal, wanted: Wanted) {
        if let Literal::Nothing = literal {
            return;
        }
        self.print_with_type(literal);
        self.execution_error(match wanted {
            Wanted::Integer => ", not an integer,",
            Wanted::Text => ", not a string,",
            Wanted::Function => ", not a function,",
        });
    }

    pub(super) fn pop_and_print(&mut self) -> Step {
        match self.pop()? {
            Literal::Nothing => self.report.print("Empty literal"),
            Literal::Integer(n) => self.report.print(n.to_string()),
            Literal::Text(s) | Literal::MissingField(s) => self.print_string(s),
            Literal::Function(at) => self.print_string(self.table.text(at)),
        }
        self.report.print("\n");
        Ok(())
    }

    pub(super) fn print_whole_stack(&mut self) -> Step {
        while !self.stack.is_empty() {
            self.pop_and_print()?;
        }
        Ok(())
    }

    pub(super) fn call_type(&mut self) -> Next {
        let Some(index) = self.require_entry() else { return Next::Continue };
        match self.cites.get(index).map_or(EntryType::Absent, |c| c.entry_type) {
            EntryType::Undefined => Next::Call(self.default_type),
            EntryType::Absent => Next::Continue,
            EntryType::Function(at) => Next::Call(at),
        }
    }
}
