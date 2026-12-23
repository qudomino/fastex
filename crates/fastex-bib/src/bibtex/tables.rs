#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lex {
    Illegal,
    White,
    Alpha,
    Numeric,
    Separator,
    Other,
}

pub(super) const END_OF_STRING: u8 = 0o177;
const CARRIAGE_RETURN: u8 = 13;

const LEX: [Lex; 256] = {
    let mut t = [Lex::Other; 256];
    let mut c = 0;
    while c < 256 {
        t[c] = match c as u8 {
            b'\t' | CARRIAGE_RETURN | b' ' => Lex::White,
            0..=31 | END_OF_STRING => Lex::Illegal,
            b'~' | b'-' => Lex::Separator,
            b'0'..=b'9' => Lex::Numeric,
            b'A'..=b'Z' | b'a'..=b'z' | 128..=255 => Lex::Alpha,
            _ => Lex::Other,
        };
        c += 1;
    }
    t
};

const IDENTIFIER: [bool; 256] = {
    let mut t = [true; 256];
    let mut c = 0;
    while c < 256 {
        t[c] = !matches!(c as u8, 0..=31 | b' ' | b'"' | b'#' | b'%' | b'\'' | b'(' | b')' | b',' | b'=' | b'{' | b'}');
        c += 1;
    }
    t
};

const WIDTHS_FROM_SPACE: [i32; 95] = [
    278, 278, 500, 833, 500, 833, 778, 278, 389, 389, 500, 778, 278, 333, 278, 500, 500, 500, 500, 500, 500, 500, 500,
    500, 500, 500, 278, 278, 278, 778, 472, 472, 778, 750, 708, 722, 764, 681, 653, 785, 750, 361, 514, 778, 625, 917,
    750, 778, 681, 778, 736, 556, 722, 750, 750, 1028, 750, 750, 611, 278, 500, 278, 500, 278, 278, 500, 556, 444, 556,
    444, 306, 500, 556, 278, 306, 528, 278, 833, 556, 500, 556, 528, 392, 394, 389, 556, 528, 722, 528, 528, 444, 500,
    1000, 500, 500,
];

pub(super) fn lex(c: u8) -> Lex {
    LEX[c as usize]
}

pub(super) fn is_white(c: u8) -> bool {
    lex(c) == Lex::White
}

pub(super) fn is_alpha(c: u8) -> bool {
    lex(c) == Lex::Alpha
}

pub(super) fn is_identifier(c: u8) -> bool {
    IDENTIFIER[c as usize]
}

/// The width of a character in `cmr10`, in hundredths of a point.
pub(super) fn width(c: u8) -> i32 {
    (c as usize).checked_sub(b' ' as usize).and_then(|i| WIDTHS_FROM_SPACE.get(i)).copied().unwrap_or(0)
}

/// The control sequences that stand for a letter.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Foreign {
    DotlessI,
    DotlessJ,
    Oe,
    UpperOe,
    Ae,
    UpperAe,
    Aa,
    UpperAa,
    O,
    UpperO,
    L,
    UpperL,
    Ss,
}

impl Foreign {
    pub(super) fn named(name: &[u8]) -> Option<Self> {
        Some(match name {
            b"i" => Self::DotlessI,
            b"j" => Self::DotlessJ,
            b"oe" => Self::Oe,
            b"OE" => Self::UpperOe,
            b"ae" => Self::Ae,
            b"AE" => Self::UpperAe,
            b"aa" => Self::Aa,
            b"AA" => Self::UpperAa,
            b"o" => Self::O,
            b"O" => Self::UpperO,
            b"l" => Self::L,
            b"L" => Self::UpperL,
            b"ss" => Self::Ss,
            _ => return None,
        })
    }

    pub(super) fn is_upper(self) -> bool {
        matches!(self, Self::UpperOe | Self::UpperAe | Self::UpperAa | Self::UpperO | Self::UpperL)
    }

    pub(super) fn is_two_letters_when_purified(self) -> bool {
        matches!(self, Self::Oe | Self::UpperOe | Self::Ae | Self::UpperAe | Self::Ss)
    }

    pub(super) fn width(self, first_letter: u8) -> i32 {
        match self {
            Self::Ss => 500,
            Self::Ae => 722,
            Self::Oe => 778,
            Self::UpperAe => 903,
            Self::UpperOe => 1014,
            _ => width(first_letter),
        }
    }
}
