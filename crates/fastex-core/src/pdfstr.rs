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
