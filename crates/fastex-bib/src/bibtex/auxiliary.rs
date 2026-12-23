use super::database::Database;
use super::input::Input;
use super::strings::Ilk;
use super::tables;
use super::{AuxFile, Cite, DATABASES_INCREMENT, FileKind, INITIAL_CITES, Run, Step, Stop};
use std::borrow::Cow;

const MAX_DEPTH: usize = 20;
const EXTENSION: &[u8] = b".aux";

impl<'a> Run<'a> {
    pub(super) fn read_auxiliary_files(&mut self) -> Step {
        self.report.print("The top-level auxiliary file: ");
        self.print_aux_name();
        self.report.print("\n");
        self.report.begin_message();
        loop {
            self.count_step()?;
            let Some(file) = self.aux.last_mut() else { break };
            file.line += 1;
            if self.line.read_from(&mut file.input, &mut self.buffer_size, &mut self.report)? {
                match self.process_aux_line() {
                    Ok(()) | Err(Stop::Skip) => {}
                    Err(stop) => return Err(stop),
                }
            } else if self.aux.len() == 1 {
                break;
            } else {
                self.aux.pop();
            }
        }
        self.check_aux_commands();
        Ok(())
    }

    fn print_aux_name(&mut self) {
        if let Some(file) = self.aux.last() {
            self.report.print(self.pool.get(file.name));
        }
    }

    fn aux_error(&mut self, text: impl AsRef<[u8]>) -> Stop {
        self.report.print(text);
        let (name, line) = self.aux.last().map_or((0, 0), |f| (f.name, f.line));
        self.report.set_place(self.pool.get(name), line);
        self.report.print(format!("---line {line} of file "));
        self.print_aux_name();
        self.report.print("\n");
        self.show_line_and_mark_error();
        self.report.print("I'm skipping whatever remains of this command\n");
        self.report.begin_message();
        Stop::Skip
    }

    fn process_aux_line(&mut self) -> Step {
        self.line.rewind();
        if !self.line.scan_to(b'{') {
            return Ok(());
        }
        match self.line.token() {
            b"\\bibdata" => self.aux_bibdata(),
            b"\\bibstyle" => self.aux_bibstyle(),
            b"\\citation" => self.aux_citation(),
            b"\\@input" => self.aux_input(),
            _ => Ok(()),
        }
    }

    /// Scans one argument of a comma-separated list.
    fn scan_list_argument(&mut self) -> Step {
        self.line.advance();
        self.scan_aux_argument(b"},")
    }

    fn scan_only_argument(&mut self) -> Step {
        self.line.advance();
        self.scan_aux_argument(b"}")
    }

    fn scan_aux_argument(&mut self, stops: &[u8]) -> Step {
        if !self.line.scan_to_white_or(stops) {
            return Err(self.aux_error("No \"}\""));
        }
        if tables::is_white(self.line.current()) {
            return Err(self.aux_error("White space in argument"));
        }
        if self.line.current() == b'}' && self.line.has_text_after_current() {
            return Err(self.aux_error("Stuff after \"}\""));
        }
        Ok(())
    }

    fn aux_bibdata(&mut self) -> Step {
        if self.bibdata_seen {
            return Err(self.aux_error("Illegal, another \\bibdata command"));
        }
        self.bibdata_seen = true;
        while self.line.current() != b'}' {
            self.scan_list_argument()?;
            self.open_database()?;
        }
        Ok(())
    }

    fn open_database(&mut self) -> Step {
        if self.databases.len() == self.database_space {
            self.grow_database_arrays();
        }
        let name = self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::BibFile)?;
        let text = self.table.text(name.at);
        let problem = if name.found {
            "This database file appears more than once: "
        } else if let Some(contents) = (self.files)(self.line.token(), FileKind::Database) {
            self.databases.push(Database { name: text, input: Input::new(contents) });
            return Ok(());
        } else {
            "I couldn't open database file "
        };
        self.report.print(problem);
        let name = self.name_with_bib_extension(text);
        self.report.print(name);
        Err(self.aux_error("\n"))
    }

    pub(super) fn grow_database_arrays(&mut self) {
        let (from, to) = (self.database_space, self.database_space + DATABASES_INCREMENT);
        self.report.reallocated("bib_list", 4, from, to);
        self.report.reallocated("bib_file", 8, from, to);
        self.report.reallocated("s_preamble", 4, from, to);
        self.database_space = to;
    }

    fn aux_bibstyle(&mut self) -> Step {
        if self.bibstyle_seen {
            return Err(self.aux_error("Illegal, another \\bibstyle command"));
        }
        self.bibstyle_seen = true;
        self.scan_only_argument()?;
        let name = self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::BstFile)?;
        let name = self.table.text(name.at);
        let Some(contents) = (self.files)(self.line.token(), FileKind::Style) else {
            self.report.print("I couldn't open style file ");
            self.print_string(name);
            return Err(self.aux_error(".bst\n"));
        };
        self.style_input = Input::new(contents);
        self.style = Some(name);
        self.report.print("The style file: ");
        self.print_string(name);
        self.report.print(".bst\n");
        self.report.begin_message();
        Ok(())
    }

    fn aux_citation(&mut self) -> Step {
        self.citation_seen = true;
        while self.line.current() != b'}' {
            self.scan_list_argument()?;
            self.add_citation()?;
        }
        Ok(())
    }

    fn add_citation(&mut self) -> Step {
        if self.line.token() == b"*" {
            if self.all_entries {
                return Err(self.aux_error("Multiple inclusions of entire database\n"));
            }
            self.all_entries = true;
            self.all_marker = self.cite_count;
            return Ok(());
        }
        let lower = self.line.token().to_ascii_lowercase();
        let lower = self.table.find_or_insert(&mut self.pool, &mut self.report, &lower, Ilk::LowerCaseCite)?;
        if lower.found {
            if !self.table.find(&self.pool, self.line.token(), Ilk::Cite).found {
                self.report.print("Case mismatch error between cite keys ");
                self.print_token();
                self.report.print(" and ");
                let earlier = self.table.info(self.table.info(lower.at) as usize) as usize;
                self.print_string(self.cites[earlier].key);
                return Err(self.aux_error("\n"));
            }
            return Ok(());
        }
        let cite = self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::Cite)?;
        if cite.found {
            return Err(self.report.confusion("Cite hash error"));
        }
        self.make_room_for_cite(self.cite_count);
        self.cites[self.cite_count].key = self.table.text(cite.at);
        self.table.set_info(cite.at, self.cite_count as i32);
        self.table.set_info(lower.at, cite.at as i32);
        self.cite_count += 1;
        Ok(())
    }

    pub(super) fn make_room_for_cite(&mut self, index: usize) {
        let (from, to) = (self.cites.len(), self.cites.len() + INITIAL_CITES);
        if index == from {
            for array in ["cite_list", "type_list", "entry_exists", "cite_info"] {
                self.report.reallocated(array, 4, from, to);
            }
            self.cites.resize(to, Cite::UNUSED);
        }
    }

    fn aux_input(&mut self) -> Step {
        self.scan_only_argument()?;
        if self.aux.len() == MAX_DEPTH {
            self.print_token();
            self.report.print(": ");
            return Err(self.report.overflow("auxiliary file depth ", MAX_DEPTH));
        }
        if !self.line.token().ends_with(EXTENSION) {
            self.print_token();
            return Err(self.aux_error(" has a wrong extension"));
        }
        let name = self.table.find_or_insert(&mut self.pool, &mut self.report, self.line.token(), Ilk::AuxFile)?;
        let text = self.table.text(name.at);
        if name.found {
            self.report.print("Already encountered file ");
            self.print_string(text);
            return Err(self.aux_error("\n"));
        }
        let Some(contents) = self.open_included_aux_file() else {
            self.report.print("I couldn't open auxiliary file ");
            self.print_string(text);
            return Err(self.aux_error("\n"));
        };
        self.report.log(format!("A level-{} auxiliary file: ", self.aux.len()));
        self.report.log(self.pool.get(text));
        self.report.log("\n");
        self.aux.push(AuxFile { name: text, input: Input::new(contents), line: 0 });
        Ok(())
    }

    /// Looks for the file as named, then in the directory of the top-level one.
    fn open_included_aux_file(&self) -> Option<Cow<'a, [u8]>> {
        let name = self.line.token();
        (self.files)(name, FileKind::Auxiliary).or_else(|| {
            let directory = &self.top_level_name[..memchr::memrchr(b'/', &self.top_level_name)?];
            (self.files)(&[directory, b"/", name].concat(), FileKind::Auxiliary)
        })
    }

    fn check_aux_commands(&mut self) {
        self.cites_from_aux = self.cite_count;
        self.cites_reported = self.cite_count;
        if !self.citation_seen {
            self.report_nothing_found("\\citation commands");
        } else if self.cite_count == 0 && !self.all_entries {
            self.report_nothing_found("cite keys");
        }
        if !self.bibdata_seen {
            self.report_nothing_found("\\bibdata command");
        } else if self.databases.is_empty() {
            self.report_nothing_found("database files");
        }
        if !self.bibstyle_seen {
            self.report_nothing_found("\\bibstyle command");
        } else if self.style.is_none() {
            self.report_nothing_found("style file");
        }
    }

    fn report_nothing_found(&mut self, what: &str) {
        self.report.print(format!("I found no {what}"));
        let name = self.aux.first().map_or(0, |f| f.name);
        self.report.set_file(self.pool.get(name));
        self.report.print("---while reading file ");
        self.print_aux_name();
        self.report.print("\n");
        self.report.mark_error();
    }
}
