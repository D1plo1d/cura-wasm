//! Reading: which printers a file is for, and the G-code of one of them.

use crate::coder::{Coder, Num, Reader};
use crate::text::{decimal, microns, number};
use crate::*;
use alloc::boxed::Box;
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

/// Some layers of all files
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    /// Where the strokes for all of them are
    pub all: Range<usize>,
    /// For each printer where its own is, and where that begins in its G-code
    pub own: Vec<(Range<usize>, u64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pack {
    pub files: Vec<Info>,
    pub parts: Vec<Part>,
}

/// How much of the beginning there is to a pack
pub const START: usize = 8;

impl Pack {
    /// How many bytes `new` needs to have, told by the first `START` of them. Nothing if this is no pack
    pub fn table(start: &[u8]) -> Option<usize> {
        let size = start.strip_prefix(MAGIC)?.first_chunk::<4>()?;
        Some(START + u32::from_le_bytes(*size) as usize)
    }

    /// Reads the table.
    pub fn new(data: &[u8]) -> Option<Pack> {
        let size = Pack::table(data)?;
        let mut c = Reader::new(data.get(START..size)?);
        let p = Pack::default().code(&mut c, size);
        (!c.over() && !p.files.is_empty()).then_some(p)
    }

    /// The whole G-code of a printer
    pub fn unpack(&self, data: &[u8], file: usize) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        for p in &self.parts {
            let mut u =
                Unpacker::new(data.get(p.all.clone())?, data.get(p.own.get(file)?.0.clone())?, &self.files[file]);
            while u.next(&mut out) {}
        }
        // The last line may be without an end.
        let size = self.files[file].size as usize;
        (out.len() == size || out.len() == size + 1).then(|| {
            out.truncate(size);
            out
        })
    }

    pub(crate) fn code<C: Coder>(&self, c: &mut C, mut at: usize) -> Pack {
        let (mut n, mut size, mut words) =
            (Num::default(), [Num::default(), Num::default(), Num::default()], Words::default());
        let mut out = Pack::default();
        let none = Info::default();
        for k in 0..n.code(c, self.files.len() as u64) as usize {
            if c.over() {
                return out;
            }
            let f = self.files.get(k).unwrap_or(&none);
            let mut text = |c: &mut C, t: &str| String::from_utf8(words.code(c, t.as_bytes())).unwrap_or_default();
            let (name, about) = (text(c, &f.name), text(c, &f.about));
            let areas = (0..n.code(c, f.areas.len() as u64) as usize).map_while(|k| {
                let v = f.areas.get(k).copied().unwrap_or(0.0).to_bits();
                let v = (c.raw(32, (v >> 32) as u32) as u64) << 32 | c.raw(32, v as u32) as u64;
                (!c.over()).then_some(f64::from_bits(v))
            });
            let areas = areas.collect();
            out.files.push(Info { name, about, size: 0, areas });
        }
        let empty = Part::default();
        for k in 0..n.code(c, self.parts.len() as u64) as usize {
            if c.over() {
                return out;
            }
            let p = self.parts.get(k).unwrap_or(&empty);
            let mut range = |c: &mut C, s: &mut Num, r: &Range<usize>| {
                let from = at;
                at = at.saturating_add(s.code(c, r.len() as u64) as usize);
                from..at
            };
            let mut part = Part { all: range(c, &mut size[0], &p.all), own: Vec::new() };
            for f in 0..out.files.len() {
                let own = p.own.get(f).cloned().unwrap_or_default();
                let place = range(c, &mut size[1], &own.0);
                let from = out.files[f].size;
                part.own.push((place, from));
                // `size` tells where the next part begins until all are through.
                let next = self.parts.get(k + 1).map_or(self.files.get(f).map_or(0, |f| f.size), |p| p.own[f].1);
                out.files[f].size = from + size[2].code(c, next.saturating_sub(own.1));
            }
            out.parts.push(part);
        }
        out
    }
}

/// Gives the G-code of a part line by line.
pub struct Unpacker<'a> {
    all: Vec<Stroke>,
    /// How many lines each of them has
    lines: Vec<usize>,
    c: Reader<'a>,
    model: Box<Model>,
    state: State,
    next: Piece,
    areas: &'a [f64],
}

impl<'a> Unpacker<'a> {
    pub fn new(all: &[u8], own: &'a [u8], info: &'a Info) -> Unpacker<'a> {
        let mut c = Reader::new(all);
        let all = strokes(&mut c, &[]);
        let mut c = Reader::new(own);
        let state = State::default().code(&mut c);
        let lines = all.iter().map(|s| s.to.len()).collect();
        Unpacker { all, lines, c, model: Box::default(), state, next: Piece::default(), areas: &info.areas }
    }

    /// Adds the next lines, or says that there are no more.
    pub fn next(&mut self, out: &mut Vec<u8>) -> bool {
        let op = self.model.op(&mut self.c, &self.state, &mut self.next, &self.lines, &Op::End);
        if self.c.over() || op == Op::End {
            return false;
        }
        self.state.write(&op, &self.all, self.areas, out);
        true
    }
}

/// The strokes that are there for all printers
pub(crate) fn strokes<C: Coder>(c: &mut C, all: &[Stroke]) -> Vec<Stroke> {
    // It is large for a small device's stack.
    let (mut m, mut n, mut at) = (Box::<Model>::default(), Num::default(), P::default());
    let mut out = Vec::new();
    let none = Stroke::default();
    for k in 0..n.code(c, all.len() as u64) as usize {
        if c.over() {
            break;
        }
        let s = all.get(k).unwrap_or(&none);
        let from = m.point(c, &mut Way::default(), at, s.from);
        let mut s = m.stroke(c, from, s);
        at = s.to.last().copied().unwrap_or(from);
        s.to.shrink_to_fit();
        s.flow.shrink_to_fit();
        out.push(s);
    }
    out
}

const FINE: f64 = 100_000.0;

impl State {
    /// Writes the lines, and is then where the printer is after them.
    pub(crate) fn write(&mut self, op: &Op, all: &[Stroke], areas: &[f64], out: &mut Vec<u8>) {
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
                let (s, some) = match k.and_then(|k| Some((all.get(k.stroke as usize)?, k))) {
                    Some((s, k)) => (s, k.from as usize..k.from.saturating_add(k.count) as usize),
                    None => (own, 0..own.to.len()),
                };
                let area = areas.get(self.nozzle as usize).copied().unwrap_or(1.0);
                let (mut speeds, mut off) = (speeds.iter().peekable(), off.iter().peekable());
                for (k, (n, p)) in s.to.iter().enumerate().skip(some.start).take(some.len()).enumerate() {
                    out.extend_from_slice(start(!s.flow.is_empty()));
                    if let Some(f) = speeds.next_if(|f| f.0 as usize == k) {
                        speed(out, f.1);
                    }
                    place(out, *p);
                    if let Some(flow) = s.flow.get(n) {
                        out.extend_from_slice(b" E");
                        let mut v = self.turned(f64::from_bits(*flow) / area * long(self.at, *p, 0));
                        if let Some(o) = off.next_if(|o| o.0 as usize == k) {
                            v += o.1 as f64 / FINE;
                            self.e += o.1 as f64 / FINE;
                        }
                        number(out, v, 5);
                    }
                    out.push(b'\n');
                    self.at = *p;
                }
            }
        }
    }
}
