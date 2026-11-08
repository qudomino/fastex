use crate::codes;
use crate::input::FileSystem;
use md5::{Digest, Md5};

fn bytes(s: &[u32]) -> Vec<u8> {
    s.iter().map(|&c| c as u8).collect()
}

fn chars(b: &[u8]) -> Vec<u32> {
    b.iter().map(|&c| c as u32).collect()
}

fn hex_upper(b: &[u8]) -> Vec<u32> {
    b.iter().flat_map(|x| format!("{x:02X}").into_bytes()).map(|c| c as u32).collect()
}

fn escape_string(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for &c in s {
        if !(b'!'..=b'~').contains(&c) {
            out.extend_from_slice(format!("\\{c:03o}").as_bytes());
        } else if matches!(c, b'(' | b')' | b'\\') {
            out.push(b'\\');
            out.push(c);
        } else {
            out.push(c);
        }
    }
    out
}

fn escape_name(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for &c in s {
        if c == 0 {
            continue;
        }
        if !(b'!'..=b'~').contains(&c) || b"#%()/<>[]{}".contains(&c) {
            out.extend_from_slice(format!("#{c:02X}").as_bytes());
        } else {
            out.push(c);
        }
    }
    out
}

fn unescape_hex(s: &[u8]) -> Vec<u8> {
    let digits: Vec<u8> = s.iter().filter_map(|&c| (c as char).to_digit(16).map(|d| d as u8)).collect();
    digits.chunks(2).map(|p| (p[0] << 4) | p.get(1).copied().unwrap_or(0)).collect()
}

pub fn convert(code: u32, arg: &[u32], file: bool, fs: &FileSystem) -> Vec<u32> {
    let a = bytes(arg);
    let name = String::from_utf8_lossy(&a).into_owned();
    let read = || fs.find(&name).and_then(|f| fs.read(&f));
    match code {
        codes::PDF_ESCAPE_STRING_CODE => chars(&escape_string(&a)),
        codes::PDF_ESCAPE_NAME_CODE => chars(&escape_name(&a)),
        codes::PDF_ESCAPE_HEX_CODE => hex_upper(&a),
        codes::PDF_UNESCAPE_HEX_CODE => chars(&unescape_hex(&a)),
        codes::PDF_MDFIVE_SUM_CODE => {
            let data = if file { read().map(|d| d.to_vec()) } else { Some(a.clone()) };
            match data {
                Some(d) => hex_upper(&Md5::digest(&d)),
                None => Vec::new(),
            }
        }
        codes::PDF_FILE_SIZE_CODE => read().map(|d| chars(d.len().to_string().as_bytes())).unwrap_or_default(),
        _ => Vec::new(),
    }
}

const DEFAULT_SUB_MATCH_COUNT: i32 = 10;

/// What `\pdflastmatch` reports on: the outcome of the last `\pdfmatch` whose
/// pattern compiled.
#[derive(Clone, Debug)]
pub struct LastMatch {
    pub sub_match_count: i32,
    pub spans: Vec<(isize, isize)>,
    pub subject: Option<Vec<u8>>,
    pub succeeded: bool,
}

impl Default for LastMatch {
    fn default() -> LastMatch {
        LastMatch { sub_match_count: DEFAULT_SUB_MATCH_COUNT, spans: Vec::new(), subject: None, succeeded: false }
    }
}

fn c_string(s: &[u32]) -> std::ffi::CString {
    let bytes: Vec<u8> = s.iter().map(|&c| c as u8).take_while(|&b| b != 0).collect();
    std::ffi::CString::new(bytes).expect("the bytes stop before the first NUL")
}

/// pdfTeX's `matchstrings`, with the POSIX extended regular expressions of the C
/// library, which pdfTeX itself calls. Returns what `\pdfmatch` expands to, and the
/// warning to give when the pattern does not compile.
pub fn match_strings(
    last: &mut LastMatch,
    pattern: &[u32],
    subject: &[u32],
    subcount: i32,
    icase: bool,
) -> (&'static str, Option<String>) {
    let mut cflags = libc::REG_EXTENDED;
    if icase {
        cflags |= libc::REG_ICASE;
    }
    let pattern = c_string(pattern);
    let mut preg: libc::regex_t = unsafe { std::mem::zeroed() };
    let ret = unsafe { libc::regcomp(&mut preg, pattern.as_ptr(), cflags) };
    if ret != 0 {
        let mut buf = vec![0u8; 512];
        let size = unsafe { libc::regerror(ret, &preg, buf.as_mut_ptr().cast(), buf.len()) };
        buf.truncate(size.saturating_sub(1).min(buf.len()));
        unsafe { libc::regfree(&mut preg) };
        return ("-1", Some(format!("\\pdfmatch: {}", String::from_utf8_lossy(&buf))));
    }
    let subject = c_string(subject);
    last.sub_match_count = if subcount < 0 { DEFAULT_SUB_MATCH_COUNT } else { subcount };
    let n = last.sub_match_count.max(0) as usize;
    let mut pmatch: Vec<libc::regmatch_t> = vec![unsafe { std::mem::zeroed() }; n];
    let ret = unsafe { libc::regexec(&preg, subject.as_ptr(), n, pmatch.as_mut_ptr(), 0) };
    unsafe { libc::regfree(&mut preg) };
    last.spans = pmatch.iter().map(|m| (m.rm_so as isize, m.rm_eo as isize)).collect();
    last.subject = Some(subject.into_bytes());
    last.succeeded = ret == 0;
    (if ret == 0 { "1" } else { "0" }, None)
}

/// pdfTeX's `getmatch`: `<offset>-><text>` for subexpression `i`, or `-1->`.
pub fn get_match(last: &LastMatch, i: i32) -> Vec<u32> {
    let span = (i >= 0 && i < last.sub_match_count && last.succeeded).then(|| last.spans.get(i as usize)).flatten();
    match (span, &last.subject) {
        (Some(&(so, eo)), Some(subject)) if so >= 0 && eo >= so => {
            let mut out = chars(format!("{so}->").as_bytes());
            out.extend(chars(&subject[so as usize..eo as usize]));
            out
        }
        _ => chars(b"-1->"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_like_pdftex() {
        assert_eq!(escape_string(b"a (b)\\"), b"a\\040\\(b\\)\\\\".to_vec());
        assert_eq!(escape_name(b"a b/c#"), b"a#20b#2Fc#23".to_vec());
        assert_eq!(unescape_hex(b"4a4B"), b"JK".to_vec());
    }
}
