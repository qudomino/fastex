//! dvips colour specials.

use std::collections::HashMap;

use fastex_display::Color;

/// Named colours from `dvipsnam.def`, loaded only when a special uses a name.
#[derive(Default)]
pub struct NamedColors {
    table: Option<HashMap<String, Color>>,
}

impl NamedColors {
    fn table(&mut self) -> &HashMap<String, Color> {
        self.table.get_or_insert_with(|| {
            let mut table = HashMap::new();
            let path = std::process::Command::new("kpsewhich")
                .arg("dvipsnam.def")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
            if let Some(text) = path
                .filter(|p| !p.is_empty())
                .and_then(|p| std::fs::read_to_string(p).ok())
            {
                for line in text.lines() {
                    let Some(rest) = line.trim().strip_prefix("\\DefineNamedColor{named}{") else {
                        continue;
                    };
                    let fields: Vec<&str> = rest
                        .split(['{', '}'])
                        .map(str::trim)
                        .filter(|f| !f.is_empty())
                        .collect();
                    if let [name, model, values, ..] = fields[..] {
                        let spec = format!("{model} {}", values.replace(',', " "));
                        if let Some(color) = parse_explicit(&spec) {
                            table.insert(name.to_string(), color);
                        }
                    }
                }
            }
            table
        })
    }

    pub fn lookup(&mut self, name: &str) -> Option<Color> {
        self.table().get(name).copied()
    }
}

fn parse_explicit(spec: &str) -> Option<Color> {
    let mut words = spec.split_whitespace();
    let model = words.next()?;
    let values: Vec<f32> = words
        .map(|w| w.parse::<f32>())
        .collect::<Result<_, _>>()
        .ok()?;
    match (model, values.as_slice()) {
        ("gray", [g]) => Some(Color::Gray(*g)),
        ("rgb", [r, g, b]) => Some(Color::Rgb(*r, *g, *b)),
        ("cmyk", [c, m, y, k]) => Some(Color::Cmyk(*c, *m, *y, *k)),
        ("hsb", [h, s, b]) => Some(hsb_to_rgb(*h, *s, *b)),
        _ => None,
    }
}

fn hsb_to_rgb(h: f32, s: f32, v: f32) -> Color {
    let h6 = (h.rem_euclid(1.0)) * 6.0;
    let i = h6.floor();
    let f = h6 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i as i32 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    Color::Rgb(r, g, b)
}

/// Parses a dvips colour specification such as `rgb 1 0 0`, `cmyk 0 1 1 0`,
/// `gray 0.5` or a named colour such as `Red`.
pub fn parse_color(spec: &str, named: &mut NamedColors) -> Option<Color> {
    let spec = spec.trim();
    parse_explicit(spec).or_else(|| {
        let name = spec.split_whitespace().next()?;
        named.lookup(name)
    })
}

#[derive(Debug, PartialEq)]
pub enum ColorSpecial {
    Push(Color),
    Pop,
    Set(Color),
    Background(Color),
}

pub fn parse_color_special(
    text: &str,
    named: &mut NamedColors,
) -> Option<Result<ColorSpecial, String>> {
    let text = text.trim_start();
    let (keyword, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let parse = |spec: &str, named: &mut NamedColors| {
        parse_color(spec, named).ok_or_else(|| format!("unrecognised colour `{}`", spec.trim()))
    };
    match keyword {
        "color" => {
            let rest = rest.trim_start();
            let (sub, spec) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            Some(match sub {
                "push" => parse(spec, named).map(ColorSpecial::Push),
                "pop" => Ok(ColorSpecial::Pop),
                _ => parse(rest, named).map(ColorSpecial::Set),
            })
        }
        "background" => Some(parse(rest, named).map(ColorSpecial::Background)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dvips_color_specials() {
        let mut named = NamedColors::default();
        assert_eq!(
            parse_color_special("color push rgb 1 0 0", &mut named),
            Some(Ok(ColorSpecial::Push(Color::Rgb(1.0, 0.0, 0.0))))
        );
        assert_eq!(
            parse_color_special("color pop", &mut named),
            Some(Ok(ColorSpecial::Pop))
        );
        assert_eq!(
            parse_color_special("color push  gray 0", &mut named),
            Some(Ok(ColorSpecial::Push(Color::Gray(0.0))))
        );
        assert_eq!(
            parse_color_special("color cmyk 0 1 1 0", &mut named),
            Some(Ok(ColorSpecial::Set(Color::Cmyk(0.0, 1.0, 1.0, 0.0))))
        );
        assert_eq!(
            parse_color_special("background gray .5", &mut named),
            Some(Ok(ColorSpecial::Background(Color::Gray(0.5))))
        );
        assert_eq!(parse_color_special("papersize=1pt,2pt", &mut named), None);
        assert!(matches!(
            parse_color_special("color push bogus 1", &mut named),
            Some(Err(_))
        ));
    }

    #[test]
    fn resolves_dvips_named_colors() {
        let mut named = NamedColors::default();
        assert_eq!(
            parse_color("Red", &mut named),
            Some(Color::Cmyk(0.0, 1.0, 1.0, 0.0))
        );
    }
}
