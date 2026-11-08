//! Axial and radial PDF shadings, read from a resource dictionary and flattened into
//! colour stops so renderers can paint them as gradients.

use crate::Color;
use crate::PathCommand;
use serde::Serialize;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum GradientKind {
    /// Shading type 2: colour varies along the segment from `(x0, y0)` to `(x1, y1)`.
    Axial,
    /// Shading type 3: colour varies between the circle `(x0, y0, r0)` and `(x1, y1, r1)`.
    Radial,
}

/// A shading in the user units of the shape it fills.
#[derive(Clone, Debug, Serialize)]
pub struct Gradient {
    pub kind: GradientKind,
    /// `[x0, y0, x1, y1, 0, 0]` for axial, `[x0, y0, r0, x1, y1, r1]` for radial.
    pub coords: [f32; 6],
    /// Whether colour continues beyond the start and the end.
    pub extend: [bool; 2],
    /// Offsets in 0..=1 from start to end, non-decreasing; equal offsets make hard steps.
    pub stops: Vec<(f32, Color)>,
}

impl Gradient {
    pub fn start(&self) -> (f32, f32) {
        (self.coords[0], self.coords[1])
    }

    pub fn end(&self) -> (f32, f32) {
        match self.kind {
            GradientKind::Axial => (self.coords[2], self.coords[3]),
            GradientKind::Radial => (self.coords[3], self.coords[4]),
        }
    }

    /// Stops of a radial gradient measured from a zero-radius start circle, as
    /// two-point conical renderers expect.
    pub fn focal_stops(&self) -> Vec<(f32, Color)> {
        let (r0, r1) = (self.coords[2], self.coords[5]);
        if self.kind == GradientKind::Axial || r0 == 0.0 || r1 <= 0.0 {
            return self.stops.clone();
        }
        let mut stops: Vec<(f32, Color)> =
            self.stops.iter().map(|&(t, c)| (((r0 + t * (r1 - r0)) / r1).clamp(0.0, 1.0), c)).collect();
        if let Some(&(first, color)) = stops.first()
            && first > 0.0
        {
            let inner = if self.extend[0] { color } else { Color::Gray(1.0) };
            stops.insert(0, (first, inner));
            stops.insert(0, (0.0, inner));
        }
        stops
    }

    /// The region the shading paints, as a closed path in user units.
    pub fn region(&self) -> Vec<PathCommand> {
        const FAR: f32 = 1.0e4;
        match self.kind {
            GradientKind::Axial => {
                let (x0, y0) = self.start();
                let (x1, y1) = self.end();
                let length = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
                if length == 0.0 {
                    return Vec::new();
                }
                let (ux, uy) = ((x1 - x0) / length, (y1 - y0) / length);
                let (nx, ny) = (-uy * FAR, ux * FAR);
                let back = if self.extend[0] { FAR } else { 0.0 };
                let ahead = if self.extend[1] { FAR } else { 0.0 };
                let (ax, ay) = (x0 - ux * back, y0 - uy * back);
                let (bx, by) = (x1 + ux * ahead, y1 + uy * ahead);
                vec![
                    PathCommand::MoveTo(ax + nx, ay + ny),
                    PathCommand::LineTo(bx + nx, by + ny),
                    PathCommand::LineTo(bx - nx, by - ny),
                    PathCommand::LineTo(ax - nx, ay - ny),
                    PathCommand::Close,
                ]
            }
            GradientKind::Radial if self.extend[1] => {
                let (cx, cy) = self.end();
                vec![
                    PathCommand::MoveTo(cx - FAR, cy - FAR),
                    PathCommand::LineTo(cx + FAR, cy - FAR),
                    PathCommand::LineTo(cx + FAR, cy + FAR),
                    PathCommand::LineTo(cx - FAR, cy + FAR),
                    PathCommand::Close,
                ]
            }
            GradientKind::Radial => {
                let (cx, cy) = self.end();
                circle(cx, cy, self.coords[5])
            }
        }
    }
}

fn circle(cx: f32, cy: f32, r: f32) -> Vec<PathCommand> {
    let k = 0.552_284_8 * r;
    vec![
        PathCommand::MoveTo(cx + r, cy),
        PathCommand::CurveTo(cx + r, cy + k, cx + k, cy + r, cx, cy + r),
        PathCommand::CurveTo(cx - k, cy + r, cx - r, cy + k, cx - r, cy),
        PathCommand::CurveTo(cx - r, cy - k, cx - k, cy - r, cx, cy - r),
        PathCommand::CurveTo(cx + k, cy - r, cx + r, cy - k, cx + r, cy),
        PathCommand::Close,
    ]
}

impl PartialEq for Gradient {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.coords.map(f32::to_bits) == other.coords.map(f32::to_bits)
            && self.extend == other.extend
            && self.stops.len() == other.stops.len()
            && self.stops.iter().zip(&other.stops).all(|(a, b)| a.0.to_bits() == b.0.to_bits() && a.1 == b.1)
    }
}

impl Eq for Gradient {}

impl Hash for Gradient {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
        self.coords.map(f32::to_bits).hash(state);
        self.extend.hash(state);
        for (t, c) in &self.stops {
            t.to_bits().hash(state);
            c.hash(state);
        }
    }
}

/// The shadings named in a resource dictionary's `/Shading` entry. A name maps to
/// `Err` with the reason when its shading cannot be drawn.
pub fn shadings_in(resources: &[u8]) -> HashMap<Vec<u8>, Result<Gradient, &'static str>> {
    let mut parser = Parser { data: resources, pos: 0 };
    let mut out = HashMap::new();
    while parser.pos < resources.len() {
        let Some(object) = parser.object() else { break };
        let Object::Name(key) = object else { continue };
        if key != b"Shading" {
            continue;
        }
        if let Some(Object::Dict(entries)) = parser.object() {
            for (name, value) in entries {
                out.insert(name, gradient(&value));
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
enum Object {
    Number(f64),
    Bool(bool),
    Name(Vec<u8>),
    Array(Vec<Object>),
    Dict(Vec<(Vec<u8>, Object)>),
    Reference,
    Other,
}

impl Object {
    fn get(&self, key: &[u8]) -> Option<&Object> {
        match self {
            Object::Dict(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn numbers(&self) -> Option<Vec<f32>> {
        match self {
            Object::Array(items) => items
                .iter()
                .map(|o| match o {
                    Object::Number(n) => Some(*n as f32),
                    _ => None,
                })
                .collect(),
            Object::Number(n) => Some(vec![*n as f32]),
            _ => None,
        }
    }

    fn number(&self) -> Option<f32> {
        match self {
            Object::Number(n) => Some(*n as f32),
            _ => None,
        }
    }
}

fn gradient(shading: &Object) -> Result<Gradient, &'static str> {
    if matches!(shading, Object::Reference) {
        return Err("shading given by an indirect reference");
    }
    let kind = match shading.get(b"ShadingType").and_then(Object::number) {
        Some(2.0) => GradientKind::Axial,
        Some(3.0) => GradientKind::Radial,
        _ => return Err("shading type other than axial or radial"),
    };
    let components = match shading.get(b"ColorSpace") {
        Some(Object::Name(n)) if n == b"DeviceGray" => 1,
        Some(Object::Name(n)) if n == b"DeviceRGB" => 3,
        Some(Object::Name(n)) if n == b"DeviceCMYK" => 4,
        _ => return Err("shading colour space other than a device space"),
    };
    let raw = shading.get(b"Coords").and_then(Object::numbers).ok_or("shading without coordinates")?;
    let mut coords = [0.0f32; 6];
    match (kind, raw.len()) {
        (GradientKind::Axial, 4) | (GradientKind::Radial, 6) => coords[..raw.len()].copy_from_slice(&raw),
        _ => return Err("shading with malformed coordinates"),
    }
    let domain = shading.get(b"Domain").and_then(Object::numbers).filter(|d| d.len() == 2).unwrap_or(vec![0.0, 1.0]);
    let extend = match shading.get(b"Extend") {
        Some(Object::Array(e)) => {
            [matches!(e.first(), Some(Object::Bool(true))), matches!(e.get(1), Some(Object::Bool(true)))]
        }
        _ => [false, false],
    };
    let function = Function::read(shading.get(b"Function").ok_or("shading without a function")?)?;
    let (t0, t1) = (domain[0], domain[1]);
    if t1 == t0 {
        return Err("shading with an empty domain");
    }
    let mut samples = Vec::new();
    function.samples(t0, t1, &mut samples);
    let stops = samples
        .into_iter()
        .map(|t| {
            let c = function.eval(t);
            let at = |i: usize| c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
            let color = match components {
                1 => Color::Gray(at(0)),
                3 => Color::Rgb(at(0), at(1), at(2)),
                _ => Color::Cmyk(at(0), at(1), at(2), at(3)),
            };
            (((t - t0) / (t1 - t0)).clamp(0.0, 1.0), color)
        })
        .collect();
    Ok(Gradient { kind, coords, extend, stops })
}

enum Function {
    Exponential { c0: Vec<f32>, c1: Vec<f32>, n: f32 },
    Stitching { domain: [f32; 2], functions: Vec<Function>, bounds: Vec<f32>, encode: Vec<f32> },
}

impl Function {
    fn read(object: &Object) -> Result<Function, &'static str> {
        match object.get(b"FunctionType").and_then(Object::number) {
            Some(2.0) => Ok(Function::Exponential {
                c0: object.get(b"C0").and_then(Object::numbers).unwrap_or(vec![0.0]),
                c1: object.get(b"C1").and_then(Object::numbers).unwrap_or(vec![1.0]),
                n: object.get(b"N").and_then(Object::number).ok_or("exponential function without N")?,
            }),
            Some(3.0) => {
                let domain = object.get(b"Domain").and_then(Object::numbers).filter(|d| d.len() == 2);
                let domain = domain.ok_or("stitching function without a domain")?;
                let Some(Object::Array(parts)) = object.get(b"Functions") else {
                    return Err("stitching function without functions");
                };
                let functions = parts.iter().map(Function::read).collect::<Result<Vec<_>, _>>()?;
                let bounds = object.get(b"Bounds").and_then(Object::numbers).unwrap_or_default();
                let encode = object.get(b"Encode").and_then(Object::numbers).unwrap_or_default();
                if functions.is_empty() || bounds.len() + 1 != functions.len() || encode.len() != 2 * functions.len() {
                    return Err("malformed stitching function");
                }
                Ok(Function::Stitching { domain: [domain[0], domain[1]], functions, bounds, encode })
            }
            Some(_) => Err("shading function other than exponential or stitching"),
            None if matches!(object, Object::Reference) => Err("shading function given by an indirect reference"),
            None => Err("malformed shading function"),
        }
    }

    fn piece(&self, t: f32) -> Option<(usize, f32, f32)> {
        let Function::Stitching { domain, bounds, .. } = self else { return None };
        let t = t.clamp(domain[0], domain[1]);
        let i = bounds.iter().position(|&b| t < b).unwrap_or(bounds.len());
        let low = if i == 0 { domain[0] } else { bounds[i - 1] };
        let high = if i == bounds.len() { domain[1] } else { bounds[i] };
        Some((i, low, high))
    }

    fn eval(&self, t: f32) -> Vec<f32> {
        match self {
            Function::Exponential { c0, c1, n } => {
                let x = t.clamp(0.0, 1.0).powf(*n);
                c0.iter().zip(c1).map(|(a, b)| a + x * (b - a)).collect()
            }
            Function::Stitching { functions, encode, .. } => {
                let (i, low, high) = self.piece(t).unwrap_or((0, 0.0, 1.0));
                let (e0, e1) = (encode[2 * i], encode[2 * i + 1]);
                let u = if high == low { e0 } else { e0 + (t.clamp(low, high) - low) * (e1 - e0) / (high - low) };
                functions[i].eval(u)
            }
        }
    }

    fn samples(&self, t0: f32, t1: f32, out: &mut Vec<f32>) {
        match self {
            Function::Exponential { n, .. } => {
                let steps = if *n == 1.0 { 1 } else { 16 };
                out.extend((0..=steps).map(|k| t0 + (t1 - t0) * k as f32 / steps as f32));
            }
            Function::Stitching { domain, bounds, functions, .. } => {
                let (low, high) = (t0.min(t1), t0.max(t1));
                let mut edges = vec![domain[0]];
                edges.extend(bounds);
                edges.push(domain[1]);
                let start = out.len();
                for (i, pair) in edges.windows(2).enumerate() {
                    let (a, b) = (pair[0].max(low), pair[1].min(high));
                    if a > b {
                        continue;
                    }
                    let steps = match &functions[i] {
                        Function::Exponential { n, .. } if *n == 1.0 => 1,
                        _ => 16,
                    };
                    out.extend((0..steps).map(|k| a + (b - a) * k as f32 / steps as f32));
                    out.push(if b < high { b - (b - a) * 1.0e-6 } else { b });
                }
                if t1 < t0 {
                    out[start..].reverse();
                }
            }
        }
    }
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while let Some(&b) = self.data.get(self.pos) {
            if b == b'%' {
                while self.data.get(self.pos).is_some_and(|&b| b != b'\n' && b != b'\r') {
                    self.pos += 1;
                }
            } else if b.is_ascii_whitespace() || b == 0 {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn regular(b: u8) -> bool {
        !(b.is_ascii_whitespace() || b"()<>[]{}/%".contains(&b))
    }

    fn word(&mut self) -> &[u8] {
        let start = self.pos;
        while self.data.get(self.pos).is_some_and(|&b| Self::regular(b)) {
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    fn object(&mut self) -> Option<Object> {
        self.skip_space();
        let b = *self.data.get(self.pos)?;
        match b {
            b'/' => {
                self.pos += 1;
                Some(Object::Name(self.word().to_vec()))
            }
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                let mut entries = Vec::new();
                loop {
                    self.skip_space();
                    if self.data[self.pos..].starts_with(b">>") {
                        self.pos += 2;
                        return Some(Object::Dict(entries));
                    }
                    match self.object()? {
                        Object::Name(key) => {
                            let value = self.object()?;
                            entries.push((key, value));
                        }
                        _ => continue,
                    }
                }
            }
            b'<' => {
                while self.data.get(self.pos).is_some_and(|&b| b != b'>') {
                    self.pos += 1;
                }
                self.pos += 1;
                Some(Object::Other)
            }
            b'(' => {
                let mut depth = 0usize;
                while let Some(&b) = self.data.get(self.pos) {
                    self.pos += 1;
                    match b {
                        b'\\' => self.pos += 1,
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                Some(Object::Other)
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    match self.data.get(self.pos) {
                        None => return Some(Object::Array(items)),
                        Some(b']') => {
                            self.pos += 1;
                            return Some(Object::Array(items));
                        }
                        _ => items.push(self.object()?),
                    }
                }
            }
            b']' | b'>' | b')' | b'{' | b'}' => {
                self.pos += 1;
                Some(Object::Other)
            }
            _ => {
                let word = self.word().to_vec();
                if word.is_empty() {
                    self.pos += 1;
                    return Some(Object::Other);
                }
                match &word[..] {
                    b"true" => Some(Object::Bool(true)),
                    b"false" => Some(Object::Bool(false)),
                    _ => match std::str::from_utf8(&word).ok().and_then(|s| s.parse::<f64>().ok()) {
                        Some(n) => {
                            let save = self.pos;
                            if self.reference_follows() {
                                return Some(Object::Reference);
                            }
                            self.pos = save;
                            Some(Object::Number(n))
                        }
                        None => Some(Object::Other),
                    },
                }
            }
        }
    }

    fn reference_follows(&mut self) -> bool {
        self.skip_space();
        let generation = self.word();
        if generation.is_empty() || !generation.iter().all(u8::is_ascii_digit) {
            return false;
        }
        self.skip_space();
        self.word() == b"R"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pgf_horizontal_shading() {
        let resources = b"/Shading << /Sh << /ShadingType 2 /ColorSpace /DeviceRGB /Domain [0.0 100.0] \
            /Coords [0 0.0 100.0 0.0] /Function <</FunctionType 3 /Domain [0.0 100.0] /Functions \
            [<</FunctionType 2 /Domain [0.0 100.0] /C0 [0 0 1] /C1 [1 0 0] /N 1>>] /Bounds [] \
            /Encode [0 1]>> /Extend [false false] >> >>";
        let shadings = shadings_in(resources);
        let g = shadings[&b"Sh".to_vec()].as_ref().unwrap();
        assert_eq!(g.kind, GradientKind::Axial);
        assert_eq!(g.coords[2], 100.0);
        assert_eq!(g.stops.first().unwrap().1, Color::Rgb(0.0, 0.0, 1.0));
        let last = g.stops.last().unwrap();
        assert!(last.0 > 0.999);
        assert!(matches!(last.1, Color::Rgb(r, _, b) if r > 0.99 && b < 0.01));
    }

    #[test]
    fn stitching_keeps_hard_steps() {
        let resources = b"/Shading << /S << /ShadingType 3 /ColorSpace /DeviceGray /Domain [0 2] \
            /Coords [0 0 0 0 0 2] /Function << /FunctionType 3 /Domain [0 2] /Functions \
            [<< /FunctionType 2 /C0 [0] /C1 [0] /N 1 >> << /FunctionType 2 /C0 [1] /C1 [1] /N 1 >>] \
            /Bounds [1] /Encode [0 1 0 1] >> /Extend [true false] >> >>";
        let g = shadings_in(resources)[&b"S".to_vec()].clone().unwrap();
        let around = |t: f32| g.stops.iter().filter(|s| (s.0 - t).abs() < 1e-4).map(|s| s.1).collect::<Vec<_>>();
        assert_eq!(around(0.5), vec![Color::Gray(0.0), Color::Gray(1.0)]);
    }

    #[test]
    fn indirect_shadings_are_reported() {
        let shadings = shadings_in(b"/Shading << /A 12 0 R >> /ExtGState << >>");
        assert!(shadings[&b"A".to_vec()].is_err());
    }
}
