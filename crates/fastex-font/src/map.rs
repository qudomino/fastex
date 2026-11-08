//! pdfTeX font map files. The full `pdftex.map` is several megabytes, so it is
//! never parsed as a whole: each lookup searches the raw bytes for its line.

use memchr::memmem;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapEntry {
    pub tfm_name: String,
    pub ps_name: Option<String>,
    pub flags: Option<u32>,
    pub slant: f64,
    pub extend: f64,
    pub encoding_file: Option<String>,
    pub font_file: Option<String>,
    /// Whether the font file is embedded whole (`<<`) rather than subset (`<`).
    pub font_file_full: bool,
}

pub struct MapFile {
    data: Vec<u8>,
}

impl MapFile {
    pub fn new(data: Vec<u8>) -> MapFile {
        MapFile { data }
    }

    /// The first entry for `tfm_name`, as pdfTeX ignores later duplicates.
    pub fn lookup(&self, tfm_name: &str) -> Option<MapEntry> {
        let mut needle = Vec::with_capacity(tfm_name.len() + 1);
        needle.push(b'\n');
        needle.extend_from_slice(tfm_name.as_bytes());
        let starts = std::iter::once(0usize)
            .filter(|_| self.data.starts_with(tfm_name.as_bytes()))
            .chain(memmem::find_iter(&self.data, &needle).map(|i| i + 1));
        for start in starts {
            let after = start + tfm_name.len();
            match self.data.get(after) {
                Some(b' ' | b'\t') => {}
                _ => continue,
            }
            let end =
                memchr::memchr(b'\n', &self.data[start..]).map_or(self.data.len(), |i| start + i);
            let line = String::from_utf8_lossy(&self.data[start..end]);
            if let Some(entry) = parse_map_line(&line)
                && entry.tfm_name == tfm_name
            {
                return Some(entry);
            }
        }
        None
    }
}

impl MapFile {
    /// Every entry whose PostScript name is `ps_name`, in file order.
    pub fn lookup_ps_name(&self, ps_name: &str) -> Vec<MapEntry> {
        let mut out = Vec::new();
        for at in memmem::find_iter(&self.data, ps_name.as_bytes()) {
            let start = self.data[..at].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
            let end = memchr::memchr(b'\n', &self.data[at..]).map_or(self.data.len(), |i| at + i);
            let line = String::from_utf8_lossy(&self.data[start..end]);
            if let Some(entry) = parse_map_line(&line)
                && entry.ps_name.as_deref() == Some(ps_name)
                && !out.contains(&entry)
            {
                out.push(entry);
            }
        }
        out
    }
}

fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut quoted = String::from("\"");
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                quoted.push(c);
            }
            tokens.push(quoted);
        } else {
            let mut token = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == '"' {
                    break;
                }
                token.push(c);
                chars.next();
            }
            tokens.push(token);
        }
    }
    tokens
}

pub fn parse_map_line(line: &str) -> Option<MapEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(['%', '#', ';', '*']) {
        return None;
    }
    let mut tokens = tokenize(trimmed).into_iter();
    let mut entry = MapEntry {
        tfm_name: tokens.next()?,
        slant: 0.0,
        extend: 1.0,
        ..MapEntry::default()
    };
    let mut pending_file = false;
    let mut full = false;
    for token in tokens {
        if let Some(special) = token.strip_prefix('"') {
            let words: Vec<&str> = special.split_whitespace().collect();
            for pair in words.windows(2) {
                if let Ok(value) = pair[0].parse::<f64>() {
                    match pair[1] {
                        "SlantFont" => entry.slant = value,
                        "ExtendFont" => entry.extend = value,
                        _ => {}
                    }
                }
            }
            continue;
        }
        let file = if pending_file {
            pending_file = false;
            Some(token.as_str())
        } else if let Some(rest) = token.strip_prefix('<') {
            full = rest.starts_with('<');
            let rest = rest.trim_start_matches(['<', '[']);
            if rest.is_empty() {
                pending_file = true;
                continue;
            }
            Some(rest)
        } else {
            None
        };
        if let Some(file) = file {
            let lower = file.to_ascii_lowercase();
            if lower.ends_with(".enc") {
                entry.encoding_file = Some(file.to_string());
            } else {
                entry.font_file = Some(file.to_string());
                entry.font_file_full = full;
            }
        } else if entry.flags.is_none() && entry.ps_name.is_some() && token.parse::<u32>().is_ok() {
            entry.flags = token.parse().ok();
        } else if entry.ps_name.is_none() && token.parse::<u32>().is_err() {
            entry.ps_name = Some(token);
        } else if entry.flags.is_none() {
            entry.flags = token.parse().ok();
        }
    }
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_reencoded_entry() {
        let e = parse_map_line(
            r#"ptmr8r NimbusRomNo9L-Regu " TeXBase1Encoding ReEncodeFont " <8r.enc <utmr8a.pfb"#,
        )
        .unwrap();
        assert_eq!(e.tfm_name, "ptmr8r");
        assert_eq!(e.ps_name.as_deref(), Some("NimbusRomNo9L-Regu"));
        assert_eq!(e.encoding_file.as_deref(), Some("8r.enc"));
        assert_eq!(e.font_file.as_deref(), Some("utmr8a.pfb"));
        assert_eq!(e.slant, 0.0);
        assert_eq!(e.extend, 1.0);
    }

    #[test]
    fn parses_slant_extend_and_variants() {
        let e = parse_map_line(
            r#"ptmro8r NimbusRomNo9L-Regu 4 " .167 SlantFont TeXBase1Encoding ReEncodeFont .9 ExtendFont " <[8r.enc << utmr8a.pfb"#,
        )
        .unwrap();
        assert_eq!(e.flags, Some(4));
        assert_eq!(e.slant, 0.167);
        assert_eq!(e.extend, 0.9);
        assert_eq!(e.encoding_file.as_deref(), Some("8r.enc"));
        assert_eq!(e.font_file.as_deref(), Some("utmr8a.pfb"));
    }

    #[test]
    fn lookup_matches_whole_names_only() {
        let map = MapFile::new(
            b"cmr10x X <x.pfb\ncmr10 CMR10 <cmr10.pfb\n% cmr12 bogus\ncmr12 CMR12 <cmr12.pfb\ncmr10 Dup <dup.pfb\n"
                .to_vec(),
        );
        assert_eq!(
            map.lookup("cmr10").unwrap().font_file.as_deref(),
            Some("cmr10.pfb")
        );
        assert_eq!(
            map.lookup("cmr12").unwrap().ps_name.as_deref(),
            Some("CMR12")
        );
        assert_eq!(
            map.lookup("cmr10x").unwrap().font_file.as_deref(),
            Some("x.pfb")
        );
        assert!(map.lookup("cmr1").is_none());
    }
}
