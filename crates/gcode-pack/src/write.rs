//! Writing.

use crate::coder::Writer;
use crate::read::strokes;
use crate::*;
use std::collections::HashMap;
use std::string::ToString;

#[cfg(feature = "threads")]
use rayon::prelude::*;

/// Goes through a list, on all cores if that is wanted.
macro_rules! each {
    ($list:expr) => {{
        #[cfg(feature = "threads")]
        let each = $list.par_iter();
        #[cfg(not(feature = "threads"))]
        let each = $list.iter();
        each
    }};
}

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
const PART: usize = 128 << 10;

/// Puts them into one file.
pub fn pack(files: &[File]) -> Vec<u8> {
    let cuts = files.first().map_or(Vec::new(), |f| cuts(f.gcode));
    let read: Vec<Vec<Read>> = each!(files).map(|f| pieces(f, &cuts)).collect();
    let mut out = Pack::default();
    out.files.extend(files.iter().map(|f| Info {
        name: f.name.to_string(),
        about: f.about.to_string(),
        size: f.gcode.len() as u64,
        areas: f.areas.to_vec(),
    }));
    let parts: Vec<Vec<&Read>> = (0..=cuts.len()).map(|k| read.iter().map(|r| &r[k]).collect()).collect();
    let made: Vec<(Vec<u8>, Vec<Vec<u8>>)> = each!(parts).map(|p| part(p)).collect();
    let mut body = Vec::new();
    for ((all, own), some) in made.into_iter().zip(&parts) {
        let mut put = |b: Vec<u8>| {
            body.extend_from_slice(&b);
            body.len() - b.len()..body.len()
        };
        let all = put(all);
        out.parts.push(Part { all, own: own.into_iter().zip(some).map(|(b, p)| (put(b), p.from as u64)).collect() });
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
struct Read {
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

fn pieces(f: &File, cuts: &[&[u8]]) -> Vec<Read> {
    let mut out = Vec::new();
    let mut s = State::default();
    let mut piece = Read { from: 0, state: s, ops: Vec::new() };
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
                    let next = Read { from: at, state: s, ops: Vec::new() };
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
        let next = Read { from: f.gcode.len(), state: s, ops: Vec::new() };
        out.push(core::mem::replace(&mut piece, next));
    }
    out.push(piece);
    out
}

/// One line of a stroke
type Line = (P, P, Option<u64>);
fn lines(s: &Stroke) -> impl Iterator<Item = Line> + '_ {
    s.to.iter().enumerate().map(|(k, p)| (if k > 0 { s.to[k - 1] } else { s.from }, *p, s.flow.get(k).copied()))
}

/// Writes one part: the lines that several of them have, and the rest of each.
fn part(all: &[&Read]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let strokes_of = |r: &'_ Read| -> Vec<Stroke> {
        r.ops.iter().filter_map(|o| if let Op::Stroke { own, .. } = o { Some(own.clone()) } else { None }).collect()
    };
    // For each line the first printer that has it, and whether a second one has it too
    let mut seen: HashMap<Line, (usize, bool)> = HashMap::new();
    let own: Vec<Vec<Stroke>> = all.iter().map(|r| strokes_of(r)).collect();
    if all.len() > 1 {
        for (k, l) in own.iter().enumerate().flat_map(|(k, s)| s.iter().flat_map(lines).map(move |l| (k, l))) {
            let e = seen.entry(l).or_insert((k, false));
            e.1 |= e.0 != k;
        }
    }
    let mut place: HashMap<Line, (u32, u32)> = HashMap::new();
    let mut shared: Vec<Stroke> = Vec::new();
    for s in own.iter().flatten() {
        let mut goes_on = false;
        for l in lines(s) {
            if !seen.get(&l).is_some_and(|s| s.1) || place.contains_key(&l) {
                goes_on = false;
                continue;
            }
            if !goes_on {
                shared.push(Stroke { from: l.0, ..Default::default() });
            }
            goes_on = true;
            let n = shared.len() - 1;
            place.insert(l, (n as u32, shared[n].to.len() as u32));
            shared[n].to.push(l.1);
            shared[n].flow.extend(l.2);
        }
    }
    let mut c = Writer::default();
    strokes(&mut c, &shared);
    let counts: Vec<usize> = shared.iter().map(|s| s.to.len()).collect();
    let each = all.iter().map(|r| {
        let mut c = Writer::default();
        let mut s = r.state.code(&mut c);
        let (mut m, mut next) = (Model::default(), Piece::default());
        for op in &r.ops {
            let Op::Stroke { own, speeds, off, .. } = op else {
                m.op(&mut c, &s, &mut next, &counts, op);
                if let Op::Move { to, z, .. } = op {
                    (s.at, s.z) = (to.unwrap_or(s.at), z.unwrap_or(s.z));
                }
                continue;
            };
            // Cut into what goes on in a stroke for all, and what is only here
            let on: Vec<Option<(u32, u32)>> = lines(own).map(|l| place.get(&l).copied()).collect();
            let mut k = 0;
            while k < on.len() {
                let follows = |j: usize| match (on[j - 1], on[j]) {
                    (Some(a), Some(b)) => b == (a.0, a.1 + 1),
                    (None, None) => true,
                    _ => false,
                };
                let end = (k + 1..on.len()).find(|j| !follows(*j)).unwrap_or(on.len());
                let some = |l: &u32| (k as u32..end as u32).contains(l);
                let all = on[k].map(|(stroke, from)| Piece { stroke, from, count: (end - k) as u32 });
                let mut mine = Stroke::default();
                if all.is_none() {
                    mine.from = s.at;
                    mine.to = own.to[k..end].to_vec();
                    mine.flow = own.flow.get(k..end).unwrap_or(&[]).to_vec();
                }
                let speeds = speeds.iter().filter(|v| some(&v.0)).map(|v| (v.0 - k as u32, v.1)).collect();
                let off = off.iter().filter(|v| some(&v.0)).map(|v| (v.0 - k as u32, v.1)).collect();
                m.op(&mut c, &s, &mut next, &counts, &Op::Stroke { all, own: mine, speeds, off });
                s.at = own.to[end - 1];
                k = end;
            }
        }
        m.op(&mut c, &s, &mut next, &counts, &Op::End);
        c.finish()
    });
    let each = each.collect();
    (c.finish(), each)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;
    use std::string::String;

    /// Some printer's file, not all of it as Cura writes it
    fn file(kind: usize) -> String {
        let mut s = String::from("G28\nG1 X5 Y20 Z0.3 F5000.0 ; Move\nM82\nG92 E0\n");
        let (mut e, mut r) = (0.0, 7u64);
        for layer in 0..400 {
            s += &format!(";LAYER:{layer}\nG0 F6000 X{} Y0.1 Z{}\n", kind, layer as f64 / 5.0);
            if kind == 1 {
                s += "M204 S500\n";
            }
            let mut at = (kind as i64 * 1000, 100);
            for k in 0..40 {
                r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let to = ((r >> 40) as i64 % 90000 - 30000, (r >> 20) as i64 % 90000);
                let d = ((to.0 - at.0) as f64 / 1000.0, (to.1 - at.1) as f64 / 1000.0);
                e += d.0.hypot(d.1) * 0.0333 + if k == 30 { 0.001 } else { 0.0 };
                at = to;
                let mut line = String::from("G1");
                if k % (7 + kind) == 0 {
                    line += &format!(" F{}", 1200 + k);
                }
                s += &format!(
                    "{line} X{} Y{} E{}\n",
                    to.0 as f64 / 1000.0,
                    to.1 as f64 / 1000.0,
                    (e * 1e5).round() / 1e5
                );
            }
            if layer % 100 == 50 {
                s += "G92 E0\n;MESH:some, or more\nG1 F1500 E-6.5\n";
                e = -6.5;
            }
        }
        s
    }

    #[test]
    fn comes_back() {
        let g = [file(0), file(1), file(2), String::new(), "M84".into(), "\n\nT1\nM83\nG1 F3 E-1.5\n".into()];
        let files: Vec<File> =
            g.iter().map(|g| File { name: "a", about: "{}", gcode: g.as_bytes(), flow: &[], areas: &[] }).collect();
        let p = pack(&files);
        let read = Pack::new(&p).unwrap();
        assert!(read.parts.len() > 2 && p.len() * 5 < g.iter().map(String::len).sum(), "{}", p.len());
        for (k, g) in g.iter().enumerate() {
            assert!(read.unpack(&p, k).unwrap() == g.as_bytes(), "{k}");
            // Any part can be read alone.
            let part = &read.parts[2.min(read.parts.len() - 1)];
            let mut out = Vec::new();
            let mut u = Unpacker::new(&p[part.all.clone()], &p[part.own[k].0.clone()], &read.files[k]);
            while u.next(&mut out) {}
            assert!(g.as_bytes()[part.own[k].1 as usize..].starts_with(out.strip_suffix(b"\n").unwrap_or(&out)));
        }
        let one = pack(&files[..1]);
        assert_eq!(Pack::new(&one).unwrap().unpack(&one, 0).unwrap(), g[0].as_bytes());
    }

    #[test]
    fn broken_files_do_no_harm() {
        let g = [file(0), file(1)];
        let files = g.each_ref().map(|g| File { name: "a", about: "", gcode: g.as_bytes(), flow: &[], areas: &[2.4] });
        let p = pack(&files);
        let mut r = 1u32;
        for k in 0..60 {
            let mut p = p.clone();
            for _ in 0..1 + k % 5 {
                r = r.wrapping_mul(1664525).wrapping_add(1013904223);
                // Mostly in the table and the first part
                let at = 8 + (r >> 8) as usize % if k % 2 == 0 { 60 } else { p.len() - 8 };
                p[at] ^= 1 << (r >> 29);
            }
            if let Some(read) = Pack::new(&p) {
                (0..read.files.len()).for_each(|k| drop(read.unpack(&p, k)));
            }
        }
        assert!(Pack::new(b"GCS1").is_none() && Pack::new(&[255; 90]).is_none());
        assert!(Pack::new(b"GCS1\xff\xff\xff\xff\0\0").is_none());
    }
}
