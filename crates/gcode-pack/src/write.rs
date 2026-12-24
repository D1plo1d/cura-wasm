//! Writing.

use crate::coder::Writer;
use crate::read::strokes;
use crate::*;
use std::collections::HashMap;
use std::string::ToString;

/// The G-code of one printer
pub struct File<'a> {
    pub name: &'a str,
    pub about: &'a str,
    pub gcode: &'a [u8],
    /// How many cubic millimetres of filament go into each millimetre from there, by the place in the G-code. Without
    /// it all is still right, but not as small.
    pub flow: &'a [(usize, f64)],
    /// What the extruder's numbers are divided by to get from volumes to them, for each nozzle
    pub areas: &'a [f64],
}

/// About how much of the first printer's G-code is in a part
const PART: usize = 192 << 10;

/// Puts them into one file.
pub fn pack(files: &[File]) -> Vec<u8> {
    let cuts = files.first().map_or(Vec::new(), |f| cuts(f.gcode));
    let read: Vec<Vec<Piece>> = files.iter().map(|f| pieces(f, &cuts)).collect();
    let mut out = Pack::default();
    out.files.extend(files.iter().map(|f| Info {
        name: f.name.to_string(),
        about: f.about.to_string(),
        size: f.gcode.len() as u64,
        areas: f.areas.to_vec(),
    }));
    let mut body = Vec::new();
    for k in 0..=cuts.len() {
        let some: Vec<&Piece> = read.iter().map(|r| &r[k]).collect();
        let (all, own) = part(&some);
        let mut put = |b: Vec<u8>| {
            body.extend_from_slice(&b);
            body.len() - b.len()..body.len()
        };
        let all = put(all);
        out.parts.push(Part { all, own: own.into_iter().zip(&some).map(|(b, p)| (put(b), p.from as u64)).collect() });
    }
    let mut c = Writer::default();
    out.code(&mut c, 0);
    let table = c.finish();
    let mut file = MAGIC.to_vec();
    file.extend_from_slice(&(table.len() as u32).to_le_bytes());
    file.extend_from_slice(&table);
    file.append(&mut body);
    file
}

const LAYER: &[u8] = b";LAYER:";

/// The layers that begin a new part
fn cuts(g: &[u8]) -> Vec<&[u8]> {
    let (mut out, mut last, mut at) = (Vec::new(), 0, 0);
    for line in g.split(|b| *b == b'\n') {
        if at - last > PART && line.starts_with(LAYER) {
            out.push(line);
            last = at;
        }
        at += line.len() + 1;
    }
    out
}

/// What is in a part for one printer
struct Piece {
    from: usize,
    state: State,
    ops: Vec<Op>,
}

/// A line as numbers, if it is one that can be written back from them
fn read(line: &[u8]) -> Option<(bool, Option<u32>, Option<P>, Option<i32>, Option<f64>)> {
    let draws = match line.get(..3)? {
        b"G0 " => false,
        b"G1 " => true,
        _ => return None,
    };
    let (mut f, mut x, mut y, mut z, mut e) = (None, None, None, None, None);
    let mut last = 0;
    for w in line[3..].split(|b| *b == b' ') {
        let (letter, rest) = w.split_first()?;
        let fixed = |most: usize| -> Option<i64> {
            let (minus, digits) = rest.strip_prefix(b"-").map_or((false, rest), |r| (true, r));
            let mut v = 0i64;
            let mut after = None;
            for &b in digits {
                match b {
                    b'.' if after.is_none() => after = Some(0),
                    b'0'..=b'9' if v < i64::MAX / 100 => {
                        v = v * 10 + (b - b'0') as i64;
                        after = after.map(|a: usize| a + 1);
                    }
                    _ => return None,
                }
            }
            let after = after.unwrap_or(0);
            (after <= most).then(|| v * 10i64.pow((most - after) as u32) * if minus { -1 } else { 1 })
        };
        // They have to come in this order.
        let n = b"FXYZE".iter().position(|l| l == letter)? + 1;
        if n <= last {
            return None;
        }
        last = n;
        match letter {
            b'F' => f = Some(u32::try_from(fixed(1)?).ok()?),
            b'X' => x = Some(i32::try_from(fixed(3)?).ok()?),
            b'Y' => y = Some(i32::try_from(fixed(3)?).ok()?),
            b'Z' => z = Some(i32::try_from(fixed(3)?).ok()?),
            _ => e = Some(fixed(5)? as f64 / 100_000.0),
        }
    }
    let to = match (x, y) {
        (Some(x), Some(y)) => Some(P { x, y }),
        (None, None) => None,
        _ => return None,
    };
    Some((draws, f, to, z, e))
}

fn pieces(f: &File, cuts: &[&[u8]]) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut s = State::default();
    let mut piece = Piece { from: 0, state: s, ops: Vec::new() };
    let mut flows = f.flow.iter().peekable();
    let mut flow = 0.0f64;
    let mut at = 0;
    let mut text = Vec::new();
    // What the lines have no numbers for goes out as it is. A last line without an end cannot be told from one with it.
    let whole = f.gcode.strip_suffix(b"\n").unwrap_or(f.gcode);
    for line in whole.split(|b| *b == b'\n') {
        while let Some(next) = flows.next_if(|n| n.0 <= at) {
            flow = next.1;
        }
        // Parts that do not exist for this printer stay empty.
        if line.starts_with(LAYER) {
            if let Some(k) = cuts.iter().skip(out.len()).position(|c| *c == line) {
                for _ in 0..=k {
                    let next = Piece { from: at, state: s, ops: Vec::new() };
                    out.push(core::mem::replace(&mut piece, next));
                }
            }
        }
        at += line.len() + 1;
        let was = s;
        if let Some((draws, speed, to, z, e)) = read(line) {
            let mut same = |s: &mut State, op: &Op| {
                text.clear();
                s.write(op, &[], f.areas, &mut text);
                text[..text.len() - 1] == *line
            };
            if let (Some(p), None, true) = (to, z, e.is_some() == draws) {
                let mut own = Stroke { from: s.at, to: alloc::vec![p], flow: Vec::new() };
                if let Some(e) = e {
                    let area = f.areas.get(s.nozzle as usize).copied().unwrap_or(1.0);
                    if f.flow.is_empty() {
                        let by = if s.relative { e } else { e - s.e };
                        let long = long(s.at, p, 0);
                        // As good a guess as the last one, or a new one
                        let guess = |v: f64| (v / area * long - by).abs() < 1.5e-5;
                        if !guess(flow) && long > 0.0 {
                            flow = by / long * area;
                        }
                    }
                    own.flow.push(flow.to_bits());
                }
                let mut speeds: Vec<(u32, u32)> = speed.map(|f| (0, f)).into_iter().collect();
                let mut op = Op::Stroke { all: None, own, speeds: speeds.clone(), off: Vec::new() };
                let mut good = same(&mut s, &op);
                if let (false, Some(e), Op::Stroke { off, .. }) = (good, e, &mut op) {
                    let made = if was.relative { s.e - was.e } else { s.e };
                    s = was;
                    off.push((0, ((e - made) * 100_000.0).round() as i64));
                    good = same(&mut s, &op);
                }
                if good {
                    let Op::Stroke { own, off, .. } = op else { unreachable!() };
                    if let Some(Op::Stroke { own: last, speeds: all, off: wrong, .. }) = piece.ops.last_mut() {
                        if last.flow.is_empty() != draws {
                            let n = last.to.len() as u32;
                            speeds.iter_mut().for_each(|s| s.0 = n);
                            all.append(&mut speeds);
                            wrong.extend(off.iter().map(|o| (n, o.1)));
                            last.to.push(p);
                            last.flow.extend(own.flow);
                            continue;
                        }
                    }
                    piece.ops.push(Op::Stroke { all: None, own, speeds, off });
                    continue;
                }
                s = was;
            }
            let turn = e.map(|e| ((if s.relative { e } else { e - s.e }) * 100_000.0).round() as i64);
            let op = Op::Move { draws, speed, to, z, turn };
            if same(&mut s, &op) {
                piece.ops.push(op);
                continue;
            }
            s = was;
        }
        s.heed(line);
        piece.ops.push(Op::Text(line.to_vec()));
    }
    while out.len() < cuts.len() {
        let next = Piece { from: f.gcode.len(), state: s, ops: Vec::new() };
        out.push(core::mem::replace(&mut piece, next));
    }
    out.push(piece);
    out
}

/// Writes one part: the strokes that several of them have, and the rest of each.
fn part(all: &[&Piece]) -> (Vec<u8>, Vec<Vec<u8>>) {
    // For each stroke the first printer that has it, and its number once a second one has it too
    let mut seen: HashMap<&Stroke, (usize, Option<u32>)> = HashMap::new();
    for (k, p) in all.iter().enumerate() {
        for op in &p.ops {
            if let Op::Stroke { own, .. } = op {
                let e = seen.entry(own).or_insert((k, None));
                if e.0 != k {
                    e.1 = Some(0);
                }
            }
        }
    }
    let mut shared: Vec<&Stroke> = Vec::new();
    for op in all.iter().flat_map(|p| &p.ops) {
        if let Op::Stroke { own, .. } = op {
            let e = seen.get_mut(own).unwrap();
            if e.0 != usize::MAX && e.1.is_some() {
                *e = (usize::MAX, Some(shared.len() as u32));
                shared.push(own);
            }
        }
    }
    let mut c = Writer::default();
    strokes(&mut c, &shared);
    let lines = |k: u32| shared[k as usize].to.len();
    let each = all.iter().map(|p| {
        let mut c = Writer::default();
        let mut s = p.state.code(&mut c);
        let (mut m, mut next) = (Model::default(), 0);
        for op in &p.ops {
            let mut op = op.clone();
            let mut end = (s.at, s.z);
            match &mut op {
                Op::Stroke { all, own, .. } => {
                    *all = seen[&*own].1;
                    end.0 = *own.to.last().unwrap();
                }
                Op::Move { to, z, .. } => end = (to.unwrap_or(s.at), z.unwrap_or(s.z)),
                _ => {}
            }
            m.op(&mut c, &s, &mut next, &lines, &op);
            (s.at, s.z) = end;
        }
        m.op(&mut c, &s, &mut next, &lines, &Op::End);
        c.finish()
    });
    let each = each.collect();
    (c.finish(), each)
}
