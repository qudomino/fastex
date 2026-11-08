use std::collections::HashMap;

use crate::db::split_lines;
use crate::path::is_space;

/// The environment as kpathsea sees it, plus the variables of every texmf.cnf read.
pub(crate) struct Vars {
    env: HashMap<String, String>,
    cnf: Option<HashMap<String, String>>,
    progname: String,
}

impl Vars {
    pub(crate) fn new(env: HashMap<String, String>, progname: &str) -> Vars {
        Vars {
            env,
            cnf: None,
            progname: progname.to_string(),
        }
    }

    pub(crate) fn set_cnf(&mut self, cnf: HashMap<String, String>) {
        self.cnf = Some(cnf);
    }

    pub(crate) fn raw_env(&self, name: &str) -> Option<&str> {
        self.env.get(name).map(String::as_str)
    }

    pub(crate) fn getenv(&self, name: &str) -> Option<&str> {
        self.raw_env(name).filter(|v| !v.is_empty())
    }

    pub(crate) fn cnf_get(&self, name: &str) -> Option<&str> {
        let cnf = self.cnf.as_ref()?;
        cnf.get(&format!("{name}.{}", self.progname))
            .or_else(|| cnf.get(name))
            .map(String::as_str)
    }

    /// The first of `NAME.progname`, `NAME_progname` and `NAME` set in the environment.
    pub(crate) fn env_override(&self, name: &str) -> Option<(String, &str)> {
        [
            format!("{name}.{}", self.progname),
            format!("{name}_{}", self.progname),
            name.to_string(),
        ]
        .into_iter()
        .find_map(|var| self.getenv(&var).map(|value| (var.clone(), value)))
    }

    pub(crate) fn value(&self, var: &str) -> Option<String> {
        let raw = self
            .env_override(var)
            .map(|(_, v)| v)
            .or_else(|| self.cnf_get(var))?;
        Some(self.expand(raw))
    }

    pub(crate) fn flag(&self, var: &str) -> bool {
        self.value(var)
            .is_some_and(|v| !v.is_empty() && !v.starts_with('f') && !v.starts_with('0'))
    }

    pub(crate) fn expand(&self, s: &str) -> String {
        self.expand_guarded(s, &mut Vec::new())
    }

    fn expand_guarded(&self, s: &str, expanding: &mut Vec<String>) -> String {
        let expanded = self.var_expand_guarded(s, expanding);
        self.tilde_expand(&expanded)
    }

    pub(crate) fn var_expand(&self, s: &str) -> String {
        self.var_expand_guarded(s, &mut Vec::new())
    }

    fn var_expand_guarded(&self, src: &str, expanding: &mut Vec<String>) -> String {
        let b = src.as_bytes();
        let mut out = String::with_capacity(src.len());
        let mut s = 0;
        let is_var_char = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        while s < b.len() {
            if b[s] != b'$' {
                let next = b[s..]
                    .iter()
                    .position(|&c| c == b'$')
                    .map_or(b.len(), |i| s + i);
                out.push_str(&src[s..next]);
                s = next;
                continue;
            }
            s += 1;
            if s < b.len() && is_var_char(b[s]) {
                let mut end = s;
                while end < b.len() && is_var_char(b[end]) {
                    end += 1;
                }
                let name = &src[s..end];
                if !self.expand_var(name, &mut out, expanding) {
                    out.push('$');
                    out.push_str(name);
                }
                s = end;
            } else if s < b.len() && b[s] == b'{' {
                let start = s + 1;
                match b[start..].iter().position(|&c| c == b'}') {
                    None => s = b.len(),
                    Some(len) => {
                        self.expand_var(&src[start..start + len], &mut out, expanding);
                        s = start + len + 1;
                    }
                }
            } else {
                out.push('$');
                if let Some(c) = src[s..].chars().next() {
                    out.push(c);
                    s += c.len_utf8();
                }
            }
        }
        out
    }

    fn expand_var(&self, name: &str, out: &mut String, expanding: &mut Vec<String>) -> bool {
        if expanding.iter().any(|v| v == name) {
            return false;
        }
        let value = self
            .getenv(&format!("{name}_{}", self.progname))
            .or_else(|| self.getenv(name))
            .or_else(|| self.cnf_get(name));
        let Some(value) = value else {
            return false;
        };
        expanding.push(name.to_string());
        let expanded = self.expand_guarded(value, expanding);
        expanding.pop();
        out.push_str(&expanded);
        true
    }

    pub(crate) fn tilde_expand(&self, name: &str) -> String {
        let (prefix, rest) = match name.strip_prefix("!!") {
            Some(rest) => ("!!", rest),
            None => ("", name),
        };
        let Some(after_tilde) = rest.strip_prefix('~') else {
            return name.to_string();
        };
        let (home, mut tail) = if !after_tilde.is_empty() && !after_tilde.starts_with('/') {
            let user_len = after_tilde.find('/').unwrap_or(after_tilde.len());
            let home = home_of_user(&after_tilde[..user_len]).unwrap_or_else(|| ".".to_string());
            (home, &after_tilde[user_len..])
        } else {
            let home = self.raw_env("HOME").unwrap_or(".").to_string();
            (home, after_tilde)
        };
        let home = if home.starts_with("//") {
            &home[1..]
        } else {
            &home[..]
        };
        if !tail.is_empty() && home.ends_with('/') {
            tail = &tail[1..];
        }
        format!("{prefix}{home}{tail}")
    }

    /// kpathsea's `kpathsea_brace_expand`: variables first, then braces element by element.
    pub(crate) fn brace_expand_path(&self, path: &str) -> String {
        let xpath = self.var_expand(path);
        let expanded: Vec<String> = path_elements(&xpath)
            .into_iter()
            .map(|elt| self.brace_expand_element(elt))
            .collect();
        let joined = expanded.join(":");
        match self.getenv("KPSE_DOT") {
            Some(dot) => expand_kpse_dot(&joined, dot),
            None => joined,
        }
    }

    fn brace_expand_element(&self, elt: &str) -> String {
        let mut pos = 0;
        let expansions = brace_expand(elt.as_bytes(), &mut pos);
        let mut parts = Vec::with_capacity(expansions.len());
        for x in expansions {
            let x = String::from_utf8(x).expect("brace expansion splits only at ASCII bytes");
            let y = self.expand(&x);
            parts.push(if y != x {
                self.brace_expand_element(&y)
            } else {
                y
            });
        }
        parts.join(":")
    }
}

fn expand_kpse_dot(path: &str, dot: &str) -> String {
    let mut parts = Vec::new();
    for elt in path_elements(path) {
        if elt.starts_with('/') || elt.starts_with("!!") {
            parts.push(elt.to_string());
        } else if elt == "." {
            parts.push(dot.to_string());
        } else if let Some(rest) = elt.strip_prefix("./") {
            parts.push(format!("{dot}/{rest}"));
        } else if !elt.is_empty() {
            parts.push(format!("{dot}/{elt}"));
        }
    }
    parts.join(":")
}

#[cfg(unix)]
fn home_of_user(user: &str) -> Option<String> {
    use std::ffi::{CStr, CString};
    let user = CString::new(user).ok()?;
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 16384];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let status = unsafe {
        libc::getpwnam_r(
            user.as_ptr(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if status != 0 || result.is_null() || pwd.pw_dir.is_null() {
        return None;
    }
    let dir = unsafe { CStr::from_ptr(pwd.pw_dir) };
    Some(dir.to_string_lossy().into_owned())
}

/// Splits at `:` or `;` outside braces.
pub(crate) fn path_elements(path: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut level = 0i32;
    let mut start = 0;
    for (i, c) in path.bytes().enumerate() {
        match c {
            b'{' => level += 1,
            b'}' => level -= 1,
            b':' | b';' if level == 0 => {
                out.push(&path[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&path[start..]);
    out
}

fn append_each(partial: &mut Vec<Vec<u8>>, text: &[u8]) {
    if partial.is_empty() {
        partial.push(text.to_vec());
    } else {
        for p in partial.iter_mut() {
            p.extend_from_slice(text);
        }
    }
}

fn concat_elements(target: &mut Vec<Vec<u8>>, more: Vec<Vec<u8>>) {
    if more.is_empty() {
        return;
    }
    if target.is_empty() {
        *target = more;
        return;
    }
    let mut product = Vec::with_capacity(target.len() * more.len());
    for m in &more {
        for t in target.iter() {
            let mut joined = t.clone();
            joined.extend_from_slice(m);
            product.push(joined);
        }
    }
    *target = product;
}

/// kpathsea's csh-style brace expansion; `:` separates alternatives like `,`.
fn brace_expand(text: &[u8], pos: &mut usize) -> Vec<Vec<u8>> {
    let mut result = Vec::new();
    let mut partial = Vec::new();
    let mut start = *pos;
    let mut p = *pos;
    while p < text.len() && text[p] != b'}' {
        match text[p] {
            b':' | b',' => {
                append_each(&mut partial, &text[start..p]);
                result.append(&mut partial);
                start = p + 1;
            }
            b'{' => {
                append_each(&mut partial, &text[start..p]);
                p += 1;
                let inner = brace_expand(text, &mut p);
                concat_elements(&mut partial, inner);
                if p >= text.len() {
                    p -= 1;
                }
                start = p + 1;
            }
            b'$' if text.get(p + 1) == Some(&b'{') => {
                p += 2;
                while p < text.len() && text[p] != b'}' {
                    p += 1;
                }
                if p >= text.len() {
                    break;
                }
            }
            _ => {}
        }
        p += 1;
    }
    let p = p.min(text.len());
    append_each(&mut partial, &text[start.min(p)..p]);
    result.append(&mut partial);
    *pos = p;
    result
}

/// kpathsea's `kpathsea_expand_default`: an extra `:` at either end, or a `::`, stands for `fallback`.
pub(crate) fn expand_default(path: &str, fallback: &str) -> String {
    if path.starts_with(':') {
        if path.len() == 1 {
            fallback.to_string()
        } else {
            format!("{fallback}{path}")
        }
    } else if path.ends_with(':') {
        format!("{path}{fallback}")
    } else if let Some(i) = path.find("::") {
        format!("{}{}{}", &path[..i + 1], fallback, &path[i + 1..])
    } else {
        path.to_string()
    }
}

/// Parses one texmf.cnf the way kpathsea's `read_all_cnf` and `do_line` do; earlier
/// definitions win, so `cnf` is only added to.
pub(crate) fn parse_cnf(
    text: &[u8],
    file: &str,
    cnf: &mut HashMap<String, String>,
    warnings: &mut Vec<String>,
) {
    let mut lines = split_lines(text);
    let mut lineno = 0;
    while let Some(first) = lines.next() {
        lineno += 1;
        let mut line = first.to_vec();
        while line.last().is_some_and(|&b| is_space(b)) {
            line.pop();
        }
        while line.last() == Some(&b'\\') {
            line.pop();
            match lines.next() {
                Some(next) => {
                    lineno += 1;
                    line.extend_from_slice(next);
                }
                None => {
                    warnings.push(format!(
                        "{file}:{lineno}: (kpathsea) Last line of file ends with \\"
                    ));
                    break;
                }
            }
        }
        if let Err(message) = do_line(&line, cnf) {
            warnings.push(format!(
                "{file}:{lineno}: (kpathsea) {message} on line: {}",
                String::from_utf8_lossy(&line)
            ));
        }
    }
}

fn do_line(raw: &[u8], cnf: &mut HashMap<String, String>) -> Result<(), String> {
    let lead = raw.iter().take_while(|&&b| is_space(b)).count();
    let mut line = raw[lead..].to_vec();
    if line.is_empty() || line[0] == b'%' || line[0] == b'#' {
        return Ok(());
    }
    let mut v = line.len() - 1;
    while v > 0 {
        if line[v] == b'%' || line[v] == b'#' {
            v -= 1;
            while is_space(line[v]) {
                line[v] = 0;
                if v == 0 {
                    break;
                }
                v -= 1;
            }
        }
        if v == 0 {
            break;
        }
        v -= 1;
    }
    if let Some(nul) = line.iter().position(|&b| b == 0) {
        line.truncate(nul);
    }
    let mut i = 0;
    while i < line.len() && !is_space(line[i]) && line[i] != b'=' && line[i] != b'.' {
        i += 1;
    }
    if i == 0 {
        return Err("No cnf variable name".into());
    }
    let var = String::from_utf8_lossy(&line[..i]).into_owned();
    while i < line.len() && is_space(line[i]) {
        i += 1;
    }
    let mut prog = None;
    if i < line.len() && line[i] == b'.' {
        i += 1;
        while i < line.len() && is_space(line[i]) {
            i += 1;
        }
        let start = i;
        while i < line.len() && !is_space(line[i]) && line[i] != b'=' {
            i += 1;
        }
        let name = &line[start..i];
        if name.is_empty() {
            return Err("Empty program name qualifier".into());
        }
        if let Some(&c) = name
            .iter()
            .find(|&&c| matches!(c, b'$' | b'{' | b'}' | b':' | b';'))
        {
            return Err(format!("Unlikely character {} in program name", c as char));
        }
        prog = Some(String::from_utf8_lossy(name).into_owned());
    }
    while i < line.len() && is_space(line[i]) {
        i += 1;
    }
    if i < line.len() && line[i] == b'=' {
        i += 1;
        while i < line.len() && is_space(line[i]) {
            i += 1;
        }
    }
    let mut value = &line[i..];
    while value.last().is_some_and(|&b| is_space(b)) {
        value = &value[..value.len() - 1];
    }
    if value.is_empty() {
        return Err("No cnf value".into());
    }
    let value = String::from_utf8_lossy(value).replace(';', ":");
    let key = match prog {
        Some(prog) => format!("{var}.{prog}"),
        None => var,
    };
    cnf.entry(key).or_insert(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(env: &[(&str, &str)], cnf: &str) -> Vars {
        let mut v = Vars::new(
            env.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            "pdflatex",
        );
        let mut table = HashMap::new();
        let mut warnings = Vec::new();
        parse_cnf(cnf.as_bytes(), "test.cnf", &mut table, &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        v.set_cnf(table);
        v
    }

    #[test]
    fn cnf_lines() {
        let v = vars(
            &[],
            "% comment\nA = a#b  %something\nB=1\nB=2\nC.pdflatex = c\nC = plain\nD = x\\\n  y\nE = p;q\n",
        );
        assert_eq!(v.cnf_get("A"), Some("a#b"));
        assert_eq!(v.cnf_get("B"), Some("1"));
        assert_eq!(v.cnf_get("C"), Some("c"));
        assert_eq!(v.cnf_get("D"), Some("x  y"));
        assert_eq!(v.cnf_get("E"), Some("p:q"));
    }

    #[test]
    fn variables_and_tildes() {
        let v = vars(
            &[
                ("HOME", "/home/k"),
                ("T", "env"),
                ("U_pdflatex", "qualified"),
            ],
            "R = $R/x\nS = ${T}s\nW = ~/w\nU = cnf\n",
        );
        assert_eq!(v.value("S").as_deref(), Some("envs"));
        assert_eq!(v.value("W").as_deref(), Some("/home/k/w"));
        assert_eq!(v.var_expand("$U"), "qualified");
        assert_eq!(v.var_expand("a$NOPE b"), "a$NOPE b");
        assert_eq!(v.var_expand("a${NOPE}b"), "ab");
        assert_eq!(v.var_expand("$R"), "$R/x");
    }

    #[test]
    fn braces() {
        let v = vars(&[], "TEXMF = {/a,!!/b}\n");
        assert_eq!(
            v.brace_expand_path(".:$TEXMF/tex/{latex,generic,}//"),
            ".:/a/tex/latex//:!!/b/tex/latex//:/a/tex/generic//:!!/b/tex/generic//:/a/tex///:!!/b/tex///"
        );
        assert_eq!(v.brace_expand_path("{{}/x,/y}/z"), "/x/z:/y/z");
        assert_eq!(expand_default(":a", "F"), "F:a");
        assert_eq!(expand_default("a:", "F"), "a:F");
        assert_eq!(expand_default("a::b", "F"), "a:F:b");
    }
}
