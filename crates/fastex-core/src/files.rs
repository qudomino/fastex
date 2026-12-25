use crate::codes;
use crate::engine::Engine;
use crate::print::Selector;
use crate::segments::StreamChange;
use crate::state::{LEVEL_ONE, Loc};
use std::time::{SystemTime, UNIX_EPOCH};

const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];

#[derive(Clone, Copy, Debug)]
pub struct DateTime {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub minutes: i32,
    pub seconds: i32,
}

fn source_date_epoch() -> Option<i64> {
    std::env::var("SOURCE_DATE_EPOCH").ok().and_then(|s| s.parse::<i64>().ok())
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl DateTime {
    pub fn from_unix(secs: i64) -> DateTime {
        let days = secs.div_euclid(86400);
        let rem = secs.rem_euclid(86400);
        let (y, m, d) = civil_from_days(days);
        DateTime { year: y, month: m, day: d, minutes: (rem / 60) as i32, seconds: (rem % 60) as i32 }
    }

    pub fn now() -> DateTime {
        let forced = std::env::var("FORCE_SOURCE_DATE").is_ok_and(|v| v == "1");
        let secs = if forced { source_date_epoch() } else { None };
        DateTime::from_unix(secs.unwrap_or_else(unix_now))
    }

    pub fn start_time() -> DateTime {
        DateTime::from_unix(source_date_epoch().unwrap_or_else(unix_now))
    }
}

fn civil_from_days(z: i64) -> (i32, i32, i32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((if m <= 2 { y + 1 } else { y }) as i32, m as i32, d as i32)
}

impl Engine {
    pub fn fix_date_and_time(&mut self) {
        let dt = self.date;
        let journaling = self.st.journaling;
        self.st.journaling = false;
        self.st.write(Loc::IntPar(codes::TIME_CODE as u16), dt.minutes, LEVEL_ONE);
        self.st.write(Loc::IntPar(codes::DAY_CODE as u16), dt.day, LEVEL_ONE);
        self.st.write(Loc::IntPar(codes::MONTH_CODE as u16), dt.month, LEVEL_ONE);
        self.st.write(Loc::IntPar(codes::YEAR_CODE as u16), dt.year, LEVEL_ONE);
        self.st.journaling = journaling;
    }

    /// Makes the run believe that it was started at `date`, and draw its random numbers
    /// from `seed`.
    pub fn set_clock_and_seed(&mut self, date: DateTime, seed: i32) {
        self.date = date;
        self.start_date = date;
        self.fix_date_and_time();
        self.set_random_seed(seed);
    }

    pub fn banner(&self) -> String {
        format!("This is fastex, Version {}", env!("CARGO_PKG_VERSION"))
    }

    fn print_two(&mut self, n: i32) {
        let n = n.abs() % 100;
        self.print_char(b'0' as u32 + (n / 10) as u32);
        self.print_char(b'0' as u32 + (n % 10) as u32);
    }

    pub fn open_log_file(&mut self) {
        let old = self.out.selector;
        if self.job_name.is_none() {
            self.job_name = Some("texput".into());
        }
        let log_name = format!("{}.log", self.job_name.as_deref().unwrap().replace('"', ""));
        self.create_empty_file(&log_name);
        self.log_name = Some(log_name);
        self.out.selector = Selector::LOG_ONLY;
        self.log_opened = true;
        let banner = self.banner();
        self.print_raw(&banner);
        self.print_raw(" (INITEX)  ");
        let dt = self.date;
        self.print_int(dt.day);
        self.print_char(b' ' as u32);
        self.print_raw(MONTHS[(dt.month - 1).clamp(0, 11) as usize]);
        self.print_char(b' ' as u32);
        self.print_int(dt.year);
        self.print_char(b' ' as u32);
        self.print_two(dt.minutes / 60);
        self.print_char(b':' as u32);
        self.print_two(dt.minutes % 60);
        if self.etex_ex {
            self.out.ln();
            self.print_raw("entering extended mode");
        }
        self.print_nl("**");
        let first: Vec<u32> = self.first_line.chars().map(|c| c as u32).collect();
        for c in first {
            self.print(c);
        }
        self.print_ln();
        self.out.selector = Selector(old.0 + 2);
    }

    pub fn open_write(&mut self, j: usize, name: &str) {
        self.close_write(j);
        if j >= 16 {
            return;
        }
        let file =
            if std::path::Path::new(name).extension().is_some() { name.to_string() } else { format!("{name}.tex") };
        self.open_stream(j, &file);
        if self.log_opened && self.out.log_openout {
            let old = self.out.selector;
            self.out.selector =
                if self.int_par(codes::TRACING_ONLINE_CODE) <= 0 { Selector::LOG_ONLY } else { Selector::TERM_AND_LOG };
            self.print_nl("\\openout");
            self.print_int(j as i32);
            self.print_raw(" = `");
            self.print_file_name(&file, "");
            self.print_raw("'.");
            self.print_nl("");
            self.print_ln();
            self.out.selector = old;
        }
    }

    /// Opens the file for the stream `j`, which must be closed.
    pub(crate) fn open_stream(&mut self, j: usize, file: &str) {
        self.note_stream_change(j, StreamChange::Opened { stream: j, file: file.into() });
        self.create_empty_file(file);
        self.out.writes[j] = Some(Vec::new());
        self.write_names[j] = Some(file.to_string());
        self.write_generations[j] += 1;
    }

    /// Lets the document find a file that it is writing. What is in it so far cannot be read.
    pub(crate) fn create_empty_file(&mut self, name: &str) {
        self.fs.add_written(self.fs.written_name(&name.replace('"', "")), std::rc::Rc::from([]));
    }

    pub fn close_write(&mut self, j: usize) {
        if j >= 16 || self.out.writes[j].is_none() {
            return;
        }
        self.note_stream_change(j, StreamChange::Closed { stream: j });
        if let (Some(data), Some(name)) = (self.out.writes[j].take(), self.write_names[j].take()) {
            let data: std::rc::Rc<[u8]> = data.into();
            self.fs.add_written(self.fs.written_name(&name), data.clone());
            self.written_streams.push((self.written.len(), j, self.write_generations[j]));
            self.written.push((name, data));
        }
    }

    pub fn elapsed_time(&self) -> i32 {
        let d = self.start_time.elapsed();
        let v = d.as_secs_f64() * 65536.0;
        if v > i32::MAX as f64 { i32::MAX } else { v as i32 }
    }

    pub fn creation_date(&self) -> String {
        let dt = self.start_date;
        let seconds = dt.seconds.min(59);
        format!(
            "D:{:04}{:02}{:02}{:02}{:02}{:02}Z",
            dt.year,
            dt.month,
            dt.day,
            dt.minutes / 60,
            dt.minutes % 60,
            seconds
        )
    }

    pub fn unif_rand(&mut self, x: i32) -> i32 {
        self.randoms.unif_rand(&mut self.ar, x)
    }

    pub fn norm_rand(&mut self) -> i32 {
        self.randoms.norm_rand(&mut self.ar)
    }

    pub fn set_random_seed(&mut self, seed: i32) {
        self.random_seed = seed;
        self.randoms.init(seed);
    }
}
