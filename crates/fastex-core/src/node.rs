use crate::hash::{H128, Stream};
use crate::state::Glue;
use std::rc::Rc;

pub type BoxRef = Option<Rc<BoxNode>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BoxKind {
    H,
    V,
}

#[derive(Clone, Debug)]
pub enum Node {
    Char { font: u32, c: u32 },
    Rule { width: i32, height: i32, depth: i32 },
    Glue { glue: Glue, subtype: u16 },
    Kern { width: i32, subtype: u8 },
    Penalty(i32),
    Box(Rc<BoxNode>),
}

pub const RUNNING: i32 = -0x4000_0000;

#[derive(Debug)]
pub struct BoxNode {
    pub kind: BoxKind,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    pub shift: i32,
    pub glue_set: f64,
    pub glue_sign: u8,
    pub glue_order: u8,
    pub list: Vec<Node>,
    pub hash: H128,
}

impl BoxNode {
    pub fn new(kind: BoxKind, width: i32, height: i32, depth: i32, list: Vec<Node>) -> BoxNode {
        let mut b = BoxNode {
            kind,
            width,
            height,
            depth,
            shift: 0,
            glue_set: 0.0,
            glue_sign: 0,
            glue_order: 0,
            list,
            hash: H128::default(),
        };
        b.rehash();
        b
    }

    pub fn rehash(&mut self) {
        let mut s = Stream::new(0x626f78 + self.kind as u64);
        for x in [self.width, self.height, self.depth, self.shift] {
            s.push(x as u32 as u64);
        }
        s.push(self.glue_set.to_bits());
        s.push(((self.glue_sign as u64) << 8) | self.glue_order as u64);
        for n in &self.list {
            s.push(node_hash(n));
        }
        self.hash = s.finish();
    }
}

fn node_hash(n: &Node) -> u64 {
    let mut s = Stream::new(0x6e6f6465);
    match n {
        Node::Char { font, c } => {
            s.push(1);
            s.push(((*font as u64) << 32) | *c as u64);
        }
        Node::Rule { width, height, depth } => {
            s.push(2);
            for x in [width, height, depth] {
                s.push(*x as u32 as u64);
            }
        }
        Node::Glue { glue, subtype } => {
            s.push(3);
            s.push(glue.hash64());
            s.push(*subtype as u64);
        }
        Node::Kern { width, subtype } => {
            s.push(4);
            s.push(((*subtype as u64) << 32) | *width as u32 as u64);
        }
        Node::Penalty(p) => {
            s.push(5);
            s.push(*p as u32 as u64);
        }
        Node::Box(b) => {
            s.push(6);
            s.push(b.hash.0 ^ b.hash.1);
        }
    }
    s.finish().0
}
