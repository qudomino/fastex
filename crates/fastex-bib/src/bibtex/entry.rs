use super::strings::{HashLocation, Ilk, StrNumber};
use super::{EntryType, Run, Step};

pub(super) const CROSSREF: usize = 0;
pub(super) const PREDEFINED_FIELDS: usize = 1;
pub(super) const SORT_KEY: usize = 0;
pub(super) const MISSING: StrNumber = 0;
const FIELDS_INCREMENT: usize = 5000;

/// The places of a citation key, as written and in lower case.
struct KeyLocations {
    cite: HashLocation,
    cite_found: bool,
    lower: HashLocation,
    lower_found: bool,
}

impl Run<'_> {
    pub(super) fn make_room_for_fields(&mut self, needed: usize) {
        let from = self.fields.len();
        if needed > from {
            self.report.reallocated("field_info", 4, from, needed + FIELDS_INCREMENT);
            self.fields.resize(needed + FIELDS_INCREMENT, MISSING);
        }
    }

    fn locate_key(&self, key: StrNumber) -> KeyLocations {
        let key = self.pool.get(key);
        let cite = self.table.find(&self.pool, key, Ilk::Cite);
        let lower = self.table.find(&self.pool, &key.to_ascii_lowercase(), Ilk::LowerCaseCite);
        KeyLocations { cite: cite.at, cite_found: cite.found, lower: lower.at, lower_found: lower.found }
    }

    pub(super) fn complete_entries(&mut self) -> Step {
        self.cites_reported = self.cite_count;
        self.inherit_fields();
        self.check_cross_references()?;
        self.remove_unwanted_entries()?;
        self.cites_reported = self.cite_count;
        self.entry_integers = vec![0; self.integers_per_entry * self.cite_count];
        self.entry_strings = vec![Vec::new(); self.strings_per_entry * self.cite_count];
        self.order = (0..self.cite_count).collect();
        Ok(())
    }

    fn inherit_fields(&mut self) {
        for index in 0..self.cite_count {
            let first = index * self.fields_per_entry;
            if self.fields[first + CROSSREF] == MISSING {
                continue;
            }
            let key = self.locate_key(self.fields[first + CROSSREF]);
            if !key.lower_found {
                continue;
            }
            let cite = self.table.info(key.lower) as usize;
            self.fields[first + CROSSREF] = self.table.text(cite);
            let parent = self.table.info(cite) as usize * self.fields_per_entry;
            for number in PREDEFINED_FIELDS..self.fields_per_entry {
                if self.fields[first + number] == MISSING {
                    self.fields[first + number] = self.fields[parent + number];
                }
            }
        }
    }

    fn check_cross_references(&mut self) -> Step {
        for index in 0..self.cite_count {
            let field = index * self.fields_per_entry + CROSSREF;
            if self.fields[field] == MISSING {
                continue;
            }
            let key = self.locate_key(self.fields[field]);
            if !key.lower_found {
                if key.cite_found {
                    return Err(self.report.confusion("Cite hash error"));
                }
                self.report_missing_parent(index, field);
                continue;
            }
            if key.cite != self.table.info(key.lower) as usize {
                return Err(self.report.confusion("Cite hash error"));
            }
            let parent = self.table.info(key.cite) as usize;
            if self.cites[parent].entry_type == EntryType::Absent {
                self.report_missing_parent(index, field);
                continue;
            }
            if self.fields[parent * self.fields_per_entry + CROSSREF] != MISSING {
                self.report.print("Warning--you've nested cross references");
                self.print_cross_reference(index, self.cites[parent].key);
                self.report.print("\", which also refers to something\n");
                self.report.mark_warning();
            }
            if !self.all_entries && parent >= self.cites_from_aux && self.has_too_few_references(parent) {
                self.fields[field] = MISSING;
            }
        }
        Ok(())
    }

    fn has_too_few_references(&self, index: usize) -> bool {
        (self.cites[index].info as i64) < i64::from(self.options.min_crossrefs)
    }

    fn report_missing_parent(&mut self, index: usize, field: usize) {
        self.report.print("A bad cross reference-");
        self.print_cross_reference(index, self.fields[field]);
        self.report.print("\", which doesn't exist\n");
        self.report.mark_error();
        self.fields[field] = MISSING;
    }

    fn print_cross_reference(&mut self, index: usize, parent: StrNumber) {
        let key = self.cites[index].key;
        self.report.set_entry(self.pool.get(key));
        self.report.print("--entry \"");
        self.print_string(key);
        self.report.print("\"\nrefers to entry \"");
        self.print_string(parent);
    }

    fn remove_unwanted_entries(&mut self) -> Step {
        let mut kept = 0;
        for index in 0..self.cite_count {
            if self.cites[index].entry_type == EntryType::Absent {
                self.report_missing_entry(self.cites[index].key);
            } else if self.all_entries || index < self.cites_from_aux || !self.has_too_few_references(index) {
                if index > kept {
                    self.move_entry(index, kept)?;
                }
                kept += 1;
            }
        }
        self.cite_count = kept;
        if self.all_entries {
            for index in self.all_marker..self.cites_from_aux {
                if !self.cites[index].exists {
                    self.report_missing_entry(self.cites[index].info);
                }
            }
        }
        Ok(())
    }

    fn report_missing_entry(&mut self, key: StrNumber) {
        self.report.set_entry(self.pool.get(key));
        self.report.print("Warning--I didn't find a database entry for \"");
        self.print_string(key);
        self.report.print("\"\n");
        self.report.mark_warning();
    }

    fn move_entry(&mut self, from: usize, to: usize) -> Step {
        self.cites[to].key = self.cites[from].key;
        self.cites[to].entry_type = self.cites[from].entry_type;
        let key = self.locate_key(self.cites[from].key);
        if !key.lower_found {
            return Err(self.report.confusion("A cite key disappeared"));
        }
        if !key.cite_found || key.cite != self.table.info(key.lower) as usize {
            return Err(self.report.confusion("Cite hash error"));
        }
        self.table.set_info(key.cite, to as i32);
        let n = self.fields_per_entry;
        self.fields.copy_within(from * n..(from + 1) * n, to * n);
        Ok(())
    }

    /// Orders the entries by `sort.key$`, and those with equal keys by number.
    pub(super) fn sort_entries(&mut self) {
        let (keys, n) = (&self.entry_strings, self.strings_per_entry);
        let key = |index: usize| keys.get(index * n + SORT_KEY).map_or(&[][..], Vec::as_slice);
        self.order.sort_unstable_by(|&a, &b| key(a).cmp(key(b)).then(a.cmp(&b)));
    }
}
