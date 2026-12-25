//! The G-code of one print for several printers, in one small file (`.printpack`).
//!
//! Printers that need different G-code still draw mostly the same lines: they differ in where the seams and travels
//! are, in speeds, temperatures and start code. So the lines that several of them draw are stored once, as whole
//! strokes, and each printer's own part says in which order it draws them, and how fast. How far the extruder turns
//! follows from a line's length and how much of it flows per millimetre, worked out with the same arithmetic as the
//! slicer. What comes out is the same file as before to the byte.
//!
//! The file is one Protocol Buffers message, `proto/printpack.proto`, with its large parts packed with LZMA and
//! everything under checksums; `docs/printpack.md` in the repository says how to read it. It is cut into parts of some
//! layers each. A printer reads its own file from the parts for all and the ones for itself, one after the other;
//! nothing of the other printers' has to be read, and it can begin at any part.
//!
//! See `Pack` for reading, and `pack` for writing.

#![cfg_attr(not(feature = "write"), no_std)]
#![forbid(unsafe_code)]
extern crate alloc;

pub mod check;
mod lzma;
mod read;
pub mod text;
mod wire;
#[cfg(feature = "write")]
mod write;

use alloc::vec::Vec;
pub use read::{Block, Error, Info, Own, Pack, Part, Unpacker, START};
#[cfg(feature = "write")]
pub use write::{pack, File};

const FORMAT: &str = "printpack";
/// The newest that this can read
const VERSION: u64 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
struct P {
    x: i32,
    y: i32,
}

/// Lines drawn, or travelled, without a stop
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
struct Stroke {
    from: P,
    to: Vec<P>,
    /// How much flows on each line, as the bits of an `f64`. Nothing at all if it is a travel
    flow: Vec<u64>,
}

/// Where the printer is before a line: what the next one is told against
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct State {
    at: P,
    z: i32,
    e: f64,
    nozzle: u8,
    relative: bool,
}

/// Some lines of a stroke that is there for all
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Piece {
    stroke: u32,
    from: u32,
    count: u32,
}

/// One line of G-code, or several in the case of a stroke
#[derive(Clone, Debug, PartialEq)]
enum Op {
    End,
    Text(Vec<u8>),
    /// `G0` or `G1`, then the speed, the place, the height and how far the extruder turns in 0.01 microns, if there
    Move {
        draws: bool,
        speed: Option<u32>,
        to: Option<P>,
        z: Option<i32>,
        turn: Option<i64>,
    },
    /// One of its own, or some lines of one that is stored for all. Then at which of its lines the speed changes, and
    /// where the extruder's number is not what it should be
    Stroke {
        all: Option<Piece>,
        own: Stroke,
        speeds: Vec<(u32, u32)>,
        off: Vec<(u32, i64)>,
    },
}

/// The columns of `Lines`: the number of each one's field
mod col {
    pub const STEPS: usize = 2;
    pub const TEXT: usize = 3;
    pub const SPEED: usize = 4;
    pub const X: usize = 5;
    pub const Y: usize = 6;
    pub const Z: usize = 7;
    pub const TURN: usize = 8;
    pub const BEGIN: usize = 9;
    pub const COUNT: usize = 10;
    pub const FLOW: usize = 11;
    pub const FLOW_LINES: usize = 12;
    pub const STROKE: usize = 13;
    pub const FROM: usize = 14;
    pub const LINES: usize = 15;
    pub const CHANGES: usize = 16;
    pub const CORRECTIONS: usize = 17;
    pub const ALL: usize = 18;
}
const FLOWS: usize = 18;
const TEXTS: usize = 19;

/// What a step says in its lowest two bits, and then with others
mod step {
    pub const TEXT: u64 = 0;
    pub const MOVE: u64 = 1;
    #[cfg(feature = "write")]
    pub const OWN: u64 = 2;
    pub const SHARED: u64 = 3;
    pub const DRAWS: u64 = 4;
    pub const SPEED: u64 = 8;
    pub const PLACE: u64 = 16;
    pub const HEIGHT: u64 = 32;
    pub const TURN: u64 = 64;
    pub const CHANGES: u64 = 4;
    pub const CORRECTED: u64 = 8;
}

/// How far it is, in millimetres, as the slicer works it out
fn long(a: P, b: P, up: i32) -> f64 {
    let mm = |v: i64| v as f64 / 1000.0;
    let (x, y, z) = (mm(b.x as i64 - a.x as i64), mm(b.y as i64 - a.y as i64), mm(up as i64));
    libm::sqrt(x * x + y * y + z * z)
}

impl State {
    /// How the extruder's number changes, and what is written for it
    fn turned(&mut self, by: f64) -> f64 {
        let before = self.e;
        self.e += by;
        if self.relative {
            self.e - before
        } else {
            self.e
        }
    }
    /// Lines that are no moves can still change what the next ones mean.
    fn heed(&mut self, line: &[u8]) {
        match line {
            b"G92 E0" => self.e = 0.0,
            [b'M', b'8', b'2', ..] => self.relative = false,
            [b'M', b'8', b'3', ..] => self.relative = true,
            [b'T', n @ b'0'..=b'9'] => self.nozzle = n - b'0',
            [b'T', a @ b'1'..=b'9', b @ b'0'..=b'9'] => self.nozzle = (a - b'0') * 10 + b - b'0',
            _ => {}
        }
    }
}

impl Piece {
    /// What comes next if nothing else is said. `left`: how many lines the stroke has from `from` on
    fn next(&self, left: u32) -> Piece {
        if self.count >= left {
            return Piece { stroke: self.stroke.wrapping_add(1), ..Default::default() };
        }
        Piece { stroke: self.stroke, from: self.from + self.count, count: 0 }
    }
}
