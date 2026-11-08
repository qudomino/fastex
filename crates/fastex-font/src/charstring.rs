//! Type 1 charstring interpreter (Adobe Type 1 Font Format, chapter 6), producing
//! unhinted outlines. Flex and hint replacement follow the OtherSubrs conventions
//! of chapter 8; `seac` positions the accent as FreeType does.

use fastex_display::{Outline, PathCommand};
use thiserror::Error;

use crate::standard_encoding::STANDARD_ENCODING;
use crate::type1::Type1Font;

#[derive(Debug, Error, PartialEq)]
pub enum CharstringError {
    #[error("glyph {0} does not exist")]
    NoSuchGlyph(u32),
    #[error("operand stack underflow at operator {0}")]
    StackUnderflow(&'static str),
    #[error("call to undefined subroutine {0}")]
    NoSuchSubr(i64),
    #[error("subroutine calls nested deeper than {MAX_CALL_DEPTH}")]
    TooDeep,
    #[error("seac refers to StandardEncoding code {0}, which this font lacks")]
    SeacComponentMissing(i64),
    #[error("seac nested inside seac")]
    NestedSeac,
    #[error("flex ended with {0} points instead of 7")]
    BadFlex(usize),
    #[error("charstring ended without endchar")]
    MissingEndchar,
}

const MAX_CALL_DEPTH: usize = 16;

pub fn interpret(font: &Type1Font, glyph: u32) -> Result<Outline, CharstringError> {
    let mut machine = Machine::new(font);
    machine.run_glyph(glyph, (0.0, 0.0), false)?;
    machine.finish_contour();
    Ok(Outline {
        commands: machine.commands,
        advance: machine.advance.unwrap_or(0.0) as f32,
    })
}

struct Machine<'a> {
    font: &'a Type1Font,
    stack: Vec<f64>,
    ps_stack: Vec<f64>,
    x: f64,
    y: f64,
    origin: (f64, f64),
    sbx: f64,
    advance: Option<f64>,
    commands: Vec<PathCommand>,
    contour_open: bool,
    pending_move: Option<(f64, f64)>,
    flex: Option<Flex>,
    flex_just_ended: bool,
    seac: Option<Seac>,
}

struct Flex {
    start: (f64, f64),
    points: Vec<(f64, f64)>,
}

struct Seac {
    asb: f64,
    adx: f64,
    ady: f64,
    base: i64,
    accent: i64,
}

enum Flow {
    Continue,
    Return,
    End,
}

impl<'a> Machine<'a> {
    fn new(font: &'a Type1Font) -> Self {
        Machine {
            font,
            stack: Vec::with_capacity(24),
            ps_stack: Vec::new(),
            x: 0.0,
            y: 0.0,
            origin: (0.0, 0.0),
            sbx: 0.0,
            advance: None,
            commands: Vec::new(),
            contour_open: false,
            pending_move: None,
            flex: None,
            flex_just_ended: false,
            seac: None,
        }
    }

    fn run_glyph(
        &mut self,
        glyph: u32,
        origin: (f64, f64),
        in_seac: bool,
    ) -> Result<(), CharstringError> {
        let code = self
            .font
            .charstring(glyph)
            .ok_or(CharstringError::NoSuchGlyph(glyph))?;
        self.origin = origin;
        self.stack.clear();
        match self.execute(code, 0)? {
            Flow::End => {}
            Flow::Continue | Flow::Return => return Err(CharstringError::MissingEndchar),
        }
        if let Some(seac) = self.seac.take() {
            if in_seac {
                return Err(CharstringError::NestedSeac);
            }
            let component = |code: i64| -> Result<u32, CharstringError> {
                usize::try_from(code)
                    .ok()
                    .and_then(|c| STANDARD_ENCODING.get(c).copied().flatten())
                    .and_then(|name| self.font.glyph_by_name(name))
                    .ok_or(CharstringError::SeacComponentMissing(code))
            };
            let base = component(seac.base)?;
            let accent = component(seac.accent)?;
            let composite_sbx = self.sbx;
            self.finish_contour();
            self.run_glyph(base, (0.0, 0.0), true)?;
            self.finish_contour();
            self.run_glyph(
                accent,
                (composite_sbx + seac.adx - seac.asb, seac.ady),
                true,
            )?;
        }
        Ok(())
    }

    fn pop(&mut self, op: &'static str) -> Result<f64, CharstringError> {
        self.stack.pop().ok_or(CharstringError::StackUnderflow(op))
    }

    fn args<const N: usize>(&mut self, op: &'static str) -> Result<[f64; N], CharstringError> {
        if self.stack.len() < N {
            return Err(CharstringError::StackUnderflow(op));
        }
        let start = self.stack.len() - N;
        let mut out = [0.0; N];
        out.copy_from_slice(&self.stack[start..]);
        self.stack.clear();
        Ok(out)
    }

    fn finish_contour(&mut self) {
        if self.contour_open {
            self.commands.push(PathCommand::Close);
            self.contour_open = false;
        }
        self.pending_move = None;
    }

    fn move_to(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        if self.flex.is_some() {
            return;
        }
        self.finish_contour();
        self.pending_move = Some((self.x, self.y));
    }

    fn begin_drawing(&mut self) {
        if let Some((x, y)) = self.pending_move.take() {
            self.commands.push(PathCommand::MoveTo(x as f32, y as f32));
            self.contour_open = true;
        } else if !self.contour_open {
            self.commands
                .push(PathCommand::MoveTo(self.x as f32, self.y as f32));
            self.contour_open = true;
        }
    }

    fn line_to(&mut self, dx: f64, dy: f64) {
        self.begin_drawing();
        self.x += dx;
        self.y += dy;
        self.commands
            .push(PathCommand::LineTo(self.x as f32, self.y as f32));
    }

    fn curve_to(&mut self, d: [f64; 6]) {
        self.begin_drawing();
        let (x1, y1) = (self.x + d[0], self.y + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        let (x3, y3) = (x2 + d[4], y2 + d[5]);
        self.commands.push(PathCommand::CurveTo(
            x1 as f32, y1 as f32, x2 as f32, y2 as f32, x3 as f32, y3 as f32,
        ));
        self.x = x3;
        self.y = y3;
    }

    fn execute(&mut self, code: &[u8], depth: usize) -> Result<Flow, CharstringError> {
        if depth > MAX_CALL_DEPTH {
            return Err(CharstringError::TooDeep);
        }
        let mut pos = 0;
        while pos < code.len() {
            let v = code[pos];
            pos += 1;
            if v >= 32 {
                let value = match v {
                    32..=246 => v as i64 - 139,
                    247..=250 => {
                        let w = *code.get(pos).unwrap_or(&0) as i64;
                        pos += 1;
                        (v as i64 - 247) * 256 + w + 108
                    }
                    251..=254 => {
                        let w = *code.get(pos).unwrap_or(&0) as i64;
                        pos += 1;
                        -(v as i64 - 251) * 256 - w - 108
                    }
                    255 => {
                        let bytes = code.get(pos..pos + 4).unwrap_or(&[0, 0, 0, 0]);
                        pos += 4;
                        i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as i64
                    }
                    _ => unreachable!(),
                };
                self.stack.push(value as f64);
                continue;
            }
            let op = if v == 12 {
                let escaped = *code.get(pos).unwrap_or(&0);
                pos += 1;
                1200 + escaped as u16
            } else {
                v as u16
            };
            match self.operator(op, depth)? {
                Flow::Continue => {}
                flow => return Ok(flow),
            }
        }
        Ok(Flow::Continue)
    }

    fn operator(&mut self, op: u16, depth: usize) -> Result<Flow, CharstringError> {
        if op != 1233 {
            self.flex_just_ended = false;
        }
        match op {
            13 => {
                let [sbx, wx] = self.args("hsbw")?;
                self.sbx = sbx;
                self.advance.get_or_insert(wx);
                self.x = self.origin.0 + sbx;
                self.y = self.origin.1;
            }
            1207 => {
                let [sbx, sby, wx, _wy] = self.args("sbw")?;
                self.sbx = sbx;
                self.advance.get_or_insert(wx);
                self.x = self.origin.0 + sbx;
                self.y = self.origin.1 + sby;
            }
            21 => {
                let [dx, dy] = self.args("rmoveto")?;
                self.move_to(dx, dy);
            }
            22 => {
                let [dx] = self.args("hmoveto")?;
                self.move_to(dx, 0.0);
            }
            4 => {
                let [dy] = self.args("vmoveto")?;
                self.move_to(0.0, dy);
            }
            5 => {
                let [dx, dy] = self.args("rlineto")?;
                self.line_to(dx, dy);
            }
            6 => {
                let [dx] = self.args("hlineto")?;
                self.line_to(dx, 0.0);
            }
            7 => {
                let [dy] = self.args("vlineto")?;
                self.line_to(0.0, dy);
            }
            8 => {
                let d = self.args::<6>("rrcurveto")?;
                self.curve_to(d);
            }
            30 => {
                let [dy1, dx2, dy2, dx3] = self.args("vhcurveto")?;
                self.curve_to([0.0, dy1, dx2, dy2, dx3, 0.0]);
            }
            31 => {
                let [dx1, dx2, dy2, dy3] = self.args("hvcurveto")?;
                self.curve_to([dx1, 0.0, dx2, dy2, 0.0, dy3]);
            }
            9 => {
                self.stack.clear();
                if self.contour_open {
                    self.commands.push(PathCommand::Close);
                    self.contour_open = false;
                }
            }
            10 => {
                let index = self.pop("callsubr")? as i64;
                let subr = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.font.subrs.get(i))
                    .ok_or(CharstringError::NoSuchSubr(index))?;
                match self.execute(subr, depth + 1)? {
                    Flow::End => return Ok(Flow::End),
                    Flow::Continue | Flow::Return => {}
                }
            }
            11 => return Ok(Flow::Return),
            14 => {
                self.stack.clear();
                self.finish_contour();
                return Ok(Flow::End);
            }
            1206 => {
                let [asb, adx, ady, base, accent] = self.args("seac")?;
                self.seac = Some(Seac {
                    asb,
                    adx,
                    ady,
                    base: base as i64,
                    accent: accent as i64,
                });
                self.finish_contour();
                return Ok(Flow::End);
            }
            1212 => {
                let b = self.pop("div")?;
                let a = self.pop("div")?;
                self.stack.push(if b == 0.0 { 0.0 } else { a / b });
            }
            1216 => self.call_other_subr()?,
            1217 => {
                let value = self.ps_stack.pop().unwrap_or(0.0);
                self.stack.push(value);
            }
            1233 => {
                let [x, y] = self.args("setcurrentpoint")?;
                if !self.flex_just_ended {
                    self.x = self.origin.0 + x;
                    self.y = self.origin.1 + y;
                }
                self.flex_just_ended = false;
            }
            1 | 3 | 1200 | 1201 | 1202 => self.stack.clear(),
            _ => self.stack.clear(),
        }
        Ok(Flow::Continue)
    }

    fn call_other_subr(&mut self) -> Result<(), CharstringError> {
        let number = self.pop("callothersubr")? as i64;
        let count = self.pop("callothersubr")?.max(0.0) as usize;
        if self.stack.len() < count {
            return Err(CharstringError::StackUnderflow("callothersubr"));
        }
        let args: Vec<f64> = self.stack.split_off(self.stack.len() - count);
        match number {
            1 => {
                self.flex = Some(Flex {
                    start: (self.x, self.y),
                    points: Vec::with_capacity(7),
                });
            }
            2 => {
                if let Some(Flex { points, .. }) = self.flex.as_mut() {
                    points.push((self.x, self.y));
                }
            }
            0 => {
                let Some(Flex {
                    start: (sx, sy),
                    points,
                }) = self.flex.take()
                else {
                    return Err(CharstringError::BadFlex(0));
                };
                if points.len() != 7 {
                    return Err(CharstringError::BadFlex(points.len()));
                }
                self.x = sx;
                self.y = sy;
                for curve in [&points[1..4], &points[4..7]] {
                    let mut deltas = [0.0; 6];
                    let (mut px, mut py) = (self.x, self.y);
                    for (i, &(qx, qy)) in curve.iter().enumerate() {
                        deltas[2 * i] = qx - px;
                        deltas[2 * i + 1] = qy - py;
                        (px, py) = (qx, qy);
                    }
                    self.curve_to(deltas);
                }
                self.flex_just_ended = true;
                self.ps_stack.clear();
                self.ps_stack.push(args.get(2).copied().unwrap_or(self.y));
                self.ps_stack.push(args.get(1).copied().unwrap_or(self.x));
            }
            _ => {
                self.ps_stack.clear();
                self.ps_stack.extend(args.into_iter().rev());
            }
        }
        Ok(())
    }
}
