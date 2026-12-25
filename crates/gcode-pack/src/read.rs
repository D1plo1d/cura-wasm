//! Reading: which printers a file is for, and the G-code of one of them.

use crate::check::{crc, Crc};
use crate::text::{decimal, microns, number};
use crate::wire::{fields, long as length, unfold, Span, Value};
use crate::*;
use alloc::string::String;
use core::ops::Range;

/// The file of one printer
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub name: String,
    pub about: String,
    /// How large its G-code is
    pub size: u64,
    pub(crate) areas: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    /// Where it is in the file
    pub at: Range<usize>,
    /// How large it is once unpacked, which is what reading it needs in memory
    pub unpacked: usize,
    pub(crate) crc: u32,
}

/// Some layers of all files
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    /// The strokes that several of them draw
    pub shared: Block,
    /// What each printer has for itself
    pub own: Vec<Own>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Own {
    pub block: Block,
    /// Where this begins in its G-code, and how much of that it is
    pub from: u64,
    pub gcode: usize,
    pub(crate) crc: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pack {
    pub files: Vec<Info>,
    pub parts: Vec<Part>,
    properties: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotAPack,
    /// Made by something newer than this can read
    TooNew,
    /// It is not as it was written.
    Damaged,
}

/// How much of the beginning says how large the index is
pub const START: usize = 22;

impl Pack {
    /// Where the index is, and what its checksum is
    fn index(start: &[u8]) -> Result<(Range<usize>, u32), Error> {
        let rest = start.strip_prefix(&[0x0a, FORMAT.len() as u8]).and_then(|r| r.strip_prefix(FORMAT.as_bytes()));
        let rest = rest.ok_or(Error::NotAPack)?;
        let (0x15, Some(sum), Some(0x1a)) = (rest[0], rest.get(1..5), rest.get(5)) else { return Err(Error::Damaged) };
        let mut at = Span(start.len() - rest.len() + 6, start.len());
        let n = at.number(start).and_then(|n| u32::try_from(n).ok()).ok_or(Error::Damaged)? as usize;
        Ok((at.0..at.0 + n, u32::from_le_bytes(sum.try_into().unwrap())))
    }
    /// How many bytes `new` needs to have, told by the first `START` of them
    pub fn needs(start: &[u8]) -> Result<usize, Error> {
        Pack::index(start.get(..START).ok_or(Error::NotAPack)?).map(|i| i.0.end)
    }

    /// Reads the index.
    pub fn new(data: &[u8]) -> Result<Pack, Error> {
        Pack::needs(data)?;
        let (at, sum) = Pack::index(data)?;
        let index = data.get(at.clone()).filter(|i| crc(i) == sum).ok_or(Error::Damaged)?;
        let mut p = Pack::default();
        let mut version = 0;
        fields(index, Span(0, index.len()), |tag, v| {
            match tag {
                1 => version = v.number()?,
                2 => p.properties = v.number()? as u8,
                3 => p.files.push(info(index, v.bytes()?)?),
                4 => p.parts.push(part(index, v.bytes()?)?),
                _ => {}
            }
            Some(())
        })
        .ok_or(Error::Damaged)?;
        if version > VERSION {
            return Err(Error::TooNew);
        }
        // They follow each other.
        let (mut at, mut from) = (at.end, alloc::vec![0; p.files.len()]);
        for part in &mut p.parts {
            if part.own.len() != p.files.len() {
                return Err(Error::Damaged);
            }
            let all = core::iter::once(&mut part.shared).chain(part.own.iter_mut().map(|o| &mut o.block));
            for b in all.filter(|b| !b.at.is_empty()) {
                let n = b.at.len();
                let begin = at + 1 + length(n as u64);
                at = begin.checked_add(n).ok_or(Error::Damaged)?;
                b.at = begin..at;
            }
            for (o, from) in part.own.iter_mut().zip(&mut from) {
                o.from = *from;
                *from += o.gcode as u64;
            }
        }
        if from.iter().zip(&p.files).any(|(n, f)| *n != f.size) {
            return Err(Error::Damaged);
        }
        Ok(p)
    }

    /// Begins with one printer's G-code of one part. `shared` and `own`: the bytes that the part says
    pub fn read(&self, part: usize, file: usize, shared: &[u8], own: &[u8]) -> Result<Unpacker<'_>, Error> {
        let (p, info) = (&self.parts[part], &self.files[file]);
        let o = &p.own[file];
        let open = |b: &Block, data: &[u8]| {
            if b.at.is_empty() {
                return Ok(Lines::default());
            }
            let good = data.len() == b.at.len() && crc(data) == b.crc;
            let data = good.then(|| lzma::unpack(data, self.properties, b.unpacked)).flatten();
            data.and_then(Lines::new).ok_or(Error::Damaged)
        };
        // One after the other, so that only one of them is there as it is stored.
        let shared = open(&p.shared, shared)?.strokes().ok_or(Error::Damaged)?;
        let own = open(&o.block, own)?;
        let state = own.state;
        let (next, end) = (Piece::default(), (o.gcode, o.crc));
        Ok(Unpacker {
            shared,
            own,
            state,
            next,
            areas: &info.areas,
            left: o.gcode,
            crc: Crc::default(),
            end,
            bad: false,
        })
    }

    /// The whole G-code of a printer
    pub fn unpack(&self, data: &[u8], file: usize) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        for (k, p) in self.parts.iter().enumerate() {
            let bytes = |b: &Block| data.get(b.at.clone()).ok_or(Error::Damaged);
            let mut u = self.read(k, file, bytes(&p.shared)?, bytes(&p.own[file].block)?)?;
            while u.next(&mut out) {}
            u.right()?;
        }
        Ok(out)
    }
}

fn info(data: &[u8], at: Span) -> Option<Info> {
    let mut f = Info::default();
    let text = |v: Value| {
        let s = v.bytes()?;
        Some(core::str::from_utf8(&data[s.0..s.1]).ok()?.into())
    };
    fields(data, at, |tag, v| {
        match tag {
            1 => f.name = text(v)?,
            2 => f.about = text(v)?,
            3 => f.size = v.number()?,
            4 => {
                let mut s = v.bytes()?;
                while !s.is_empty() {
                    f.areas.push(s.double(data)?);
                }
            }
            _ => {}
        }
        Some(())
    })?;
    Some(f)
}

fn part(data: &[u8], at: Span) -> Option<Part> {
    let mut p = Part::default();
    let block = |at: Span| {
        let mut b = Block::default();
        fields(data, at, |tag, v| {
            match tag {
                1 => b.at = 0..v.number()?.try_into().ok()?,
                2 => b.unpacked = v.number()?.try_into().ok()?,
                3 => b.crc = v.number()? as u32,
                _ => {}
            }
            Some(())
        })?;
        Some(b)
    };
    fields(data, at, |tag, v| {
        match tag {
            1 => p.shared = block(v.bytes()?)?,
            2 => {
                let mut o = Own::default();
                fields(data, v.bytes()?, |tag, v| {
                    match tag {
                        1 => o.block = block(v.bytes()?)?,
                        2 => o.gcode = v.number()?.try_into().ok()?,
                        3 => o.crc = v.number()? as u32,
                        _ => {}
                    }
                    Some(())
                })?;
                p.own.push(o);
            }
            _ => {}
        }
        Some(())
    })?;
    Some(p)
}

/// An unpacked block, and how far each of its columns has been read
#[derive(Default)]
struct Lines {
    data: Vec<u8>,
    state: State,
    at: [Span; col::ALL],
    flows: Span,
    texts: Vec<Span>,
    /// Which flow the lines that come next have, and how many of them
    flow: (u64, u64),
}

impl Lines {
    fn new(data: Vec<u8>) -> Option<Lines> {
        let mut l = Lines::default();
        fields(&data, Span(0, data.len()), |tag, v| {
            match tag as usize {
                1 => l.state = state(&data, v.bytes()?)?,
                // Columns come in one piece.
                k @ col::STEPS..col::ALL if l.at[k].1 == 0 => l.at[k] = v.bytes()?,
                FLOWS if l.flows.1 == 0 => l.flows = v.bytes()?,
                TEXTS => l.texts.push(v.bytes()?),
                col::STEPS..=FLOWS => return None,
                _ => {}
            }
            Some(())
        })?;
        l.data = data;
        Some(l)
    }
    fn get(&mut self, k: usize) -> Option<u64> {
        self.at[k].number(&self.data)
    }
    fn signed(&mut self, k: usize) -> Option<i64> {
        self.get(k).map(unfold)
    }
    fn small(&mut self, k: usize) -> Option<u32> {
        self.get(k)?.try_into().ok()
    }
    /// The next place after `p`
    fn place(&mut self, p: P) -> Option<P> {
        let (x, y) = (self.signed(col::X)?, self.signed(col::Y)?);
        Some(P { x: p.x.wrapping_add(x as i32), y: p.y.wrapping_add(y as i32) })
    }
    fn stroke(&mut self, from: P) -> Option<Stroke> {
        let n = self.get(col::COUNT)?;
        let (draws, n) = (n & 1 == 1, (n >> 1) as usize);
        // Each has at least a byte in both columns, so more are not true.
        if n > self.data.len() {
            return None;
        }
        let mut s = Stroke { from, to: Vec::with_capacity(n), flow: Vec::with_capacity(if draws { n } else { 0 }) };
        let mut at = from;
        for _ in 0..n {
            at = self.place(at)?;
            s.to.push(at);
            if draws {
                let k = self.flows.0.checked_add(self.flow()?.checked_mul(8)?)?;
                s.flow.push(Span(k, self.flows.1).double(&self.data)?.to_bits());
            }
        }
        Some(s)
    }
    /// All there are in a shared block
    fn strokes(mut self) -> Option<Shared> {
        // How much room they need is told first, so that no more is taken.
        let (mut counts, mut strokes, mut lines) = (self.at[col::COUNT], 0, 0usize);
        while !counts.is_empty() {
            lines = lines.checked_add((counts.number(&self.data)? >> 1) as usize)?;
            strokes += 1;
        }
        if lines > self.data.len() {
            return None;
        }
        let mut s = Shared {
            begin: Vec::with_capacity(strokes + 1),
            points: Vec::with_capacity(strokes + lines),
            flow: Vec::with_capacity(strokes + lines),
            flows: Vec::with_capacity((self.flows.1 - self.flows.0) / 8),
        };
        while !self.flows.is_empty() {
            s.flows.push(self.flows.double(&self.data)?);
        }
        let mut at = P::default();
        for _ in 0..strokes {
            let n = self.get(col::COUNT)?;
            let (x, y) = (self.signed(col::BEGIN)?, self.signed(col::BEGIN)?);
            at = P { x: at.x.wrapping_add(x as i32), y: at.y.wrapping_add(y as i32) };
            s.begin.push(s.points.len() as u32);
            s.points.push(at);
            s.flow.push(TRAVEL);
            for _ in 0..n >> 1 {
                at = self.place(at)?;
                s.points.push(at);
                s.flow.push(if n & 1 == 1 { self.flow().filter(|k| *k < s.flows.len())? as u32 } else { TRAVEL });
            }
        }
        s.begin.push(s.points.len() as u32);
        Some(s)
    }
    /// Which one the next line has
    fn flow(&mut self) -> Option<usize> {
        while self.flow.1 == 0 {
            self.flow = (self.get(col::FLOW)?, self.get(col::FLOW_LINES)?);
        }
        self.flow.1 -= 1;
        self.flow.0.try_into().ok()
    }

    /// The next step
    fn op(&mut self, at: &State, next: &mut Piece, shared: &Shared) -> Option<Op> {
        if self.at[col::STEPS].is_empty() {
            return Some(Op::End);
        }
        let what = self.get(col::STEPS)?;
        let has = |bit: u64| what & bit > 0;
        Some(match what & 3 {
            step::TEXT => {
                let k = self.get(col::TEXT)? as usize;
                let t = self.texts.get(k)?;
                Op::Text(self.data[t.0..t.1].to_vec())
            }
            step::MOVE => Op::Move {
                draws: has(step::DRAWS),
                speed: if has(step::SPEED) { Some(self.small(col::SPEED)?) } else { None },
                to: if has(step::PLACE) { Some(self.place(at.at)?) } else { None },
                z: if has(step::HEIGHT) { Some(at.z.wrapping_add(self.signed(col::Z)? as i32)) } else { None },
                turn: if has(step::TURN) { Some(self.signed(col::TURN)?) } else { None },
            },
            kind => {
                let (mut all, mut own) = (None, Stroke::default());
                if kind == step::SHARED {
                    let skip = self.signed(col::STROKE)?;
                    let stroke = (next.stroke as i64).checked_add(skip)?.try_into().ok()?;
                    let mut p = Piece { stroke, from: self.small(col::FROM)?, count: self.small(col::LINES)? };
                    let left = shared.lines(stroke as usize)?.checked_sub(p.from)?;
                    if p.count == 0 {
                        p.count = left;
                    }
                    if p.count > left {
                        return None;
                    }
                    *next = p.next(left);
                    all = Some(p);
                } else {
                    own = self.stroke(at.at)?;
                }
                let (mut speeds, mut off, mut line) = (Vec::new(), Vec::new(), 0u32);
                if has(step::CHANGES) {
                    for _ in 0..self.get(col::CHANGES)? {
                        line = line.checked_add(self.small(col::CHANGES)?)?;
                        speeds.push((line, self.small(col::SPEED)?));
                    }
                }
                line = 0;
                if has(step::CORRECTED) {
                    for _ in 0..self.signed(col::CORRECTIONS)? {
                        line = line.checked_add_signed(self.signed(col::CORRECTIONS)?.try_into().ok()?)?;
                        off.push((line, self.signed(col::CORRECTIONS)?));
                    }
                }
                Op::Stroke { all, own, speeds, off }
            }
        })
    }
}

fn state(data: &[u8], at: Span) -> Option<State> {
    let mut s = State::default();
    fields(data, at, |tag, v| {
        let v = v.number()?;
        match tag {
            1 => s.at.x = unfold(v) as i32,
            2 => s.at.y = unfold(v) as i32,
            3 => s.z = unfold(v) as i32,
            4 => s.e = f64::from_bits(v),
            5 => s.nozzle = v as u8,
            6 => s.relative = v != 0,
            _ => {}
        }
        Some(())
    })?;
    Some(s)
}

const TRAVEL: u32 = u32::MAX;

/// The strokes that several files draw
#[derive(Default)]
pub(crate) struct Shared {
    /// Where each one begins in the next two, and where the last one ends
    begin: Vec<u32>,
    /// Where it begins, then the ends of its lines
    points: Vec<P>,
    /// Which flow the line to a point has
    flow: Vec<u32>,
    flows: Vec<f64>,
}
impl Shared {
    fn lines(&self, stroke: usize) -> Option<u32> {
        Some(self.begin.get(stroke + 1)? - self.begin[stroke] - 1)
    }
    /// Line `k` of a piece: to where, and how much flows
    fn line(&self, p: &Piece, k: usize) -> (P, Option<f64>) {
        let at = self.begin[p.stroke as usize] as usize + 1 + p.from as usize + k;
        (self.points[at], self.flows.get(self.flow[at] as usize).copied())
    }
}

/// Gives the G-code of a part line by line.
pub struct Unpacker<'a> {
    shared: Shared,
    own: Lines,
    state: State,
    next: Piece,
    areas: &'a [f64],
    left: usize,
    crc: Crc,
    /// How much there is, and its checksum
    end: (usize, u32),
    bad: bool,
}

impl Unpacker<'_> {
    /// Adds the next lines, or says that there are no more.
    pub fn next(&mut self, out: &mut Vec<u8>) -> bool {
        let op = self.own.op(&self.state, &mut self.next, &self.shared);
        let Some(op) = op.filter(|_| !self.bad) else {
            self.bad = true;
            return false;
        };
        if op == Op::End {
            return false;
        }
        let from = out.len();
        self.state.write(&op, &self.shared, self.areas, out);
        // The very last line may be without an end.
        if out.len() - from == self.left + 1 {
            out.pop();
        }
        let made = out.len() - from;
        self.bad = made > self.left;
        self.left = self.left.saturating_sub(made);
        self.crc.add(&out[from..]);
        !self.bad
    }
    /// Once there are no more: whether it was all, and as it was written
    pub fn right(&self) -> Result<(), Error> {
        let good = !self.bad && self.left == 0 && (self.end.0 == 0 || self.crc.end() == self.end.1);
        if good {
            Ok(())
        } else {
            Err(Error::Damaged)
        }
    }
}

const FINE: f64 = 100_000.0;

impl State {
    /// Writes the lines, and is then where the printer is after them.
    pub(crate) fn write(&mut self, op: &Op, shared: &Shared, areas: &[f64], out: &mut Vec<u8>) {
        let start = |draws: bool| if draws { b"G1" } else { b"G0" };
        let place = |out: &mut Vec<u8>, p: P| {
            out.extend_from_slice(b" X");
            microns(out, p.x as i64);
            out.extend_from_slice(b" Y");
            microns(out, p.y as i64);
        };
        let speed = |out: &mut Vec<u8>, v: u32| {
            out.extend_from_slice(b" F");
            decimal(out, v as u64, 1);
        };
        match op {
            Op::End => {}
            Op::Text(t) => {
                out.extend_from_slice(t);
                out.push(b'\n');
                self.heed(t);
            }
            Op::Move { draws, speed: f, to, z, turn } => {
                out.extend_from_slice(start(*draws));
                if let Some(f) = f {
                    speed(out, *f);
                }
                if let Some(p) = to {
                    place(out, *p);
                    self.at = *p;
                }
                if let Some(z) = z {
                    out.extend_from_slice(b" Z");
                    microns(out, *z as i64);
                    self.z = *z;
                }
                if let Some(n) = turn {
                    out.extend_from_slice(b" E");
                    let by = *n as f64 / FINE;
                    self.e += by;
                    number(out, if self.relative { by } else { self.e }, 5);
                }
                out.push(b'\n');
            }
            Op::Stroke { all: k, own, speeds, off } => {
                let n = k.map_or(own.to.len(), |p| p.count as usize);
                let line = |i: usize| match k {
                    Some(p) => shared.line(p, i),
                    None => (own.to[i], own.flow.get(i).map(|f| f64::from_bits(*f))),
                };
                let area = areas.get(self.nozzle as usize).copied().unwrap_or(1.0);
                let (mut speeds, mut off) = (speeds.iter().peekable(), off.iter().peekable());
                for k in 0..n {
                    let (p, flow) = line(k);
                    out.extend_from_slice(start(flow.is_some()));
                    if let Some(f) = speeds.next_if(|f| f.0 as usize == k) {
                        speed(out, f.1);
                    }
                    place(out, p);
                    if let Some(flow) = flow {
                        out.extend_from_slice(b" E");
                        let mut v = self.turned(flow / area * long(self.at, p, 0));
                        if let Some(o) = off.next_if(|o| o.0 as usize == k) {
                            v += o.1 as f64 / FINE;
                            self.e += o.1 as f64 / FINE;
                        }
                        number(out, v, 5);
                    }
                    out.push(b'\n');
                    self.at = p;
                }
            }
        }
    }
}

/// Reads a block as if its checksum were right.
#[cfg(all(test, feature = "write"))]
pub(crate) fn try_out(data: Vec<u8>) {
    let Some(mut l) = Lines::new(data) else { return };
    let (mut s, mut next, mut out) = (l.state, Piece::default(), Vec::new());
    while let Some(op) = l.op(&s, &mut next, &Shared::default()).filter(|o| *o != Op::End) {
        s.write(&op, &Shared::default(), &[], &mut out);
        out.clear();
    }
    l.at[col::COUNT].0 = 0;
    l.strokes();
}
