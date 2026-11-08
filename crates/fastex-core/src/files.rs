use crate::codes;
use crate::engine::Engine;
use crate::print::Selector;
use crate::state::{LEVEL_ONE, Loc};
use std::time::{SystemTime, UNIX_EPOCH};

const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];

#[derive(Clone, Copy, Debug)]
pub struct DateTime {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub minutes: i32,
}

impl DateTime {
    pub fn from_unix(secs: i64) -> DateTime {
        let days = secs.div_euclid(86400);
        let rem = secs.rem_euclid(86400);
        let (y, m, d) = civil_from_days(days);
        DateTime { year: y, month: m, day: d, minutes: (rem / 60) as i32 }
    }

    pub fn now() -> DateTime {
        let secs = std::env::var("SOURCE_DATE_EPOCH")
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or_else(|| SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0));
        DateTime::from_unix(secs)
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
        self.out.ln();
        self.print_raw("entering extended mode");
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
        let file = if std::path::Path::new(name).extension().is_some() { name.to_string() } else { format!("{name}.tex") };
        self.out.writes[j] = Some(Vec::new());
        self.write_names[j] = Some(file.clone());
        if self.log_opened {
            let old = self.out.selector;
            self.out.selector = if self.int_par(codes::TRACING_ONLINE_CODE) <= 0 { Selector::LOG_ONLY } else { Selector::TERM_AND_LOG };
            self.print_nl("\\openout");
            self.print_int(j as i32);
            self.print_raw(" = `");
            self.slow_print(&file);
            self.print_raw("'.");
            self.print_nl("");
            self.print_ln();
            self.out.selector = old;
        }
    }

    pub fn close_write(&mut self, j: usize) {
        if j >= 16 {
            return;
        }
        if let (Some(data), Some(name)) = (self.out.writes[j].take(), self.write_names[j].take()) {
            let data: std::rc::Rc<[u8]> = data.into();
            self.fs.overlay.insert(format!("./{name}"), data.clone());
            self.written.push((name, data));
        }
    }

    pub fn elapsed_time(&self) -> i32 {
        let d = self.start_time.elapsed();
        let v = d.as_secs_f64() * 65536.0;
        if v > i32::MAX as f64 { i32::MAX } else { v as i32 }
    }

    pub fn creation_date(&self) -> String {
        let dt = self.date;
        format!("D:{:04}{:02}{:02}{:02}{:02}00Z", dt.year, dt.month, dt.day, dt.minutes / 60, dt.minutes % 60)
    }

    pub fn unif_rand(&mut self, x: i32) -> i32 {
        let r = self.next_random();
        let y = ((x.unsigned_abs() as u64 * r as u64) >> 28) as i32;
        if x < 0 { -y } else { y }
    }

    pub fn norm_rand(&mut self) -> i32 {
        let a = self.next_random() as i64 - (1 << 27);
        let b = self.next_random() as i64 - (1 << 27);
        ((a + b) >> 12) as i32
    }

    fn next_random(&mut self) -> u32 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        (x >> 36) as u32 & 0x0fff_ffff
    }
}
