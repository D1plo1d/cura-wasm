//! Writing.

use crate::check::crc;
use crate::read::Shared;
use crate::wire::{fold, out};
use crate::*;
use lzma_rust2::{LzmaOptions, LzmaWriter};
use std::collections::HashMap;
use std::io::Write as _;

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

/// About how much G-code of a printer is in a part at most
const PART: usize = 256 << 10;

/// Good for numbers that stand in columns
const PROPERTIES: (u32, u32, u32) = (1, 0, 0);

fn squeeze(data: &[u8]) -> Vec<u8> {
    let mut o = LzmaOptions::with_preset(6);
    (o.lc, o.lp, o.pb) = PROPERTIES;
    o.dict_size = (data.len() as u32).max(4096);
    let mut w = LzmaWriter::new_no_header(Vec::new(), &o, false).expect("these options are allowed");
    w.write_all(data).and_then(|_| w.finish()).expect("memory does not fail")
}

/// Puts them into one file.
pub fn pack(files: &[File]) -> Vec<u8> {
    let cuts = cuts(files);
    let read: Vec<Vec<Read>> = each!(files).map(|f| pieces(f, &cuts)).collect();
    let mut index = Vec::new();
    out::field(&mut index, 1, VERSION);
    let (lc, lp, pb) = PROPERTIES;
    out::field(&mut index, 2, ((pb * 5 + lp) * 9 + lc) as u64);
    for f in files {
        let mut m = Vec::new();
        out::bytes(&mut m, 1, f.name.as_bytes());
        out::bytes(&mut m, 2, f.about.as_bytes());
        out::field(&mut m, 3, f.gcode.len() as u64);
        out::column(&mut m, 4, &f.areas.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>());
        out::bytes(&mut index, 3, &m);
    }
    let parts: Vec<Vec<&Read>> = (0..=cuts.len()).map(|k| read.iter().map(|r| &r[k]).collect()).collect();
    let made: Vec<Vec<Vec<u8>>> = each!(parts).map(|p| part(p)).collect();
    // The shared one of each part, then those of the files
    let plain: Vec<&Vec<u8>> = made.iter().flatten().collect();
    let small: Vec<Vec<u8>> = each!(plain).map(|b| if b.is_empty() { Vec::new() } else { squeeze(b) }).collect();
    let mut blocks = Vec::new();
    let mut at = 0;
    for p in &parts {
        let mut block = |m: &mut Vec<u8>, tag: u32| {
            let (plain, small) = (plain[at], &small[at]);
            at += 1;
            if plain.is_empty() {
                return;
            }
            let mut b = Vec::new();
            out::field(&mut b, 1, small.len() as u64);
            out::field(&mut b, 2, plain.len() as u64);
            out::fixed(&mut b, 3, crc(small));
            out::bytes(m, tag, &b);
            out::bytes(&mut blocks, 4, small);
        };
        let mut m = Vec::new();
        block(&mut m, 1);
        for (r, f) in p.iter().zip(files) {
            let mut o = Vec::new();
            block(&mut o, 1);
            let g = &f.gcode[r.from..r.to];
            out::field(&mut o, 2, g.len() as u64);
            if !g.is_empty() {
                out::fixed(&mut o, 3, crc(g));
            }
            out::bytes(&mut m, 2, &o);
        }
        out::bytes(&mut index, 4, &m);
    }
    let mut file = Vec::new();
    out::bytes(&mut file, 1, FORMAT.as_bytes());
    out::fixed(&mut file, 2, crc(&index));
    out::bytes(&mut file, 3, &index);
    file.append(&mut blocks);
    file
}

/// Which layer begins with a line. Cura numbers them. PrusaSlicer does not, so they are counted.
struct Layers(i64);
impl Layers {
    fn begins(&mut self, line: &[u8]) -> Option<i64> {
        if line == b";LAYER_CHANGE" {
            self.0 += 1;
            return Some(self.0 - 1);
        }
        core::str::from_utf8(line.strip_prefix(b";LAYER:")?).ok()?.parse().ok()
    }
}

/// The layers that begin a new part: before one of the files has too much in it. Those with thinner layers have more.
fn cuts(files: &[File]) -> Vec<i64> {
    let layers = |f: &File| -> Vec<(i64, usize)> {
        let (mut out, mut at, mut layers) = (Vec::new(), 0, Layers(0));
        for line in f.gcode.split(|b| *b == b'\n') {
            out.extend(layers.begins(line).map(|n| (n, at)));
            at += line.len() + 1;
        }
        out
    };
    let all: Vec<_> = files.iter().map(layers).collect();
    let where_: Vec<HashMap<i64, usize>> = all.iter().map(|l| l.iter().rev().copied().collect()).collect();
    let mut last = std::vec![0; files.len()];
    let mut out = Vec::new();
    for (layer, _) in all.iter().max_by_key(|l| l.len()).into_iter().flatten() {
        let here: Vec<Option<usize>> = where_.iter().map(|w| w.get(layer).copied()).collect();
        if here.iter().zip(&last).any(|(h, l)| h.is_some_and(|h| h > l + PART)) {
            here.iter().zip(&mut last).for_each(|(h, l)| *l = h.unwrap_or(*l));
            out.push(*layer);
        }
    }
    out
}

/// What is in a part for one printer
struct Read {
    /// Where it is in the G-code
    from: usize,
    to: usize,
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

fn pieces(f: &File, cuts: &[i64]) -> Vec<Read> {
    let mut out = Vec::new();
    let mut s = State::default();
    let mut piece = Read { from: 0, to: 0, state: s, ops: Vec::new() };
    let mut flows = f.flow.iter().peekable();
    let mut flow = 0.0f64;
    let mut at = 0;
    let mut text = Vec::new();
    let mut layers = Layers(0);
    // What the lines have no numbers for goes out as it is. A last line without an end cannot be told from one with it.
    let whole = f.gcode.strip_suffix(b"\n").unwrap_or(f.gcode);
    for line in whole.split(|b| *b == b'\n') {
        while let Some(next) = flows.next_if(|n| n.0 <= at) {
            flow = next.1;
        }
        // Parts that do not exist for this printer stay empty.
        if let Some(n) = layers.begins(line) {
            if let Some(k) = cuts.iter().skip(out.len()).position(|c| *c == n) {
                for _ in 0..=k {
                    piece.to = at;
                    let next = Read { from: at, to: at, state: s, ops: Vec::new() };
                    out.push(core::mem::replace(&mut piece, next));
                }
            }
        }
        at += line.len() + 1;
        let was = s;
        if let Some((draws, speed, to, z, e)) = read(line) {
            let mut same = |s: &mut State, op: &Op| {
                text.clear();
                s.write(op, &Shared::default(), f.areas, &mut text);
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
    piece.to = f.gcode.len();
    while out.len() < cuts.len() {
        let next = Read { from: f.gcode.len(), to: f.gcode.len(), state: s, ops: Vec::new() };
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

/// The columns of a block while it is written
struct Columns {
    state: Vec<u8>,
    all: [Vec<u8>; col::ALL],
    flows: HashMap<u64, u64>,
    values: Vec<u8>,
    texts: HashMap<Vec<u8>, u64>,
    lines: Vec<u8>,
    /// The flow of the last lines, and for how many
    flow: Option<(u64, u64)>,
}

impl Columns {
    fn new(s: Option<&State>) -> Columns {
        let mut state = Vec::new();
        if let Some(s) = s {
            [s.at.x, s.at.y, s.z].into_iter().zip(1..).for_each(|(v, k)| out::field(&mut state, k, fold(v as i64)));
            out::double(&mut state, 4, s.e);
            out::field(&mut state, 5, s.nozzle as u64);
            out::field(&mut state, 6, s.relative as u64);
        }
        Columns {
            state,
            all: Default::default(),
            flows: HashMap::new(),
            values: Vec::new(),
            texts: HashMap::new(),
            lines: Vec::new(),
            flow: None,
        }
    }
    fn put(&mut self, k: usize, v: u64) {
        out::number(&mut self.all[k], v);
    }
    fn signed(&mut self, k: usize, v: i64) {
        self.put(k, fold(v));
    }
    fn way(&mut self, from: P, to: P) {
        self.signed(col::X, to.x.wrapping_sub(from.x) as i64);
        self.signed(col::Y, to.y.wrapping_sub(from.y) as i64);
    }
    fn end_flow(&mut self) {
        if let Some((k, n)) = self.flow.take() {
            self.put(col::FLOW, k);
            self.put(col::FLOW_LINES, n);
        }
    }
    fn stroke(&mut self, s: &Stroke) {
        self.put(col::COUNT, (s.to.len() as u64) << 1 | !s.flow.is_empty() as u64);
        let mut at = s.from;
        for p in &s.to {
            self.way(at, *p);
            at = *p;
        }
        for v in &s.flow {
            let n = self.flows.len() as u64;
            let k = *self.flows.entry(*v).or_insert_with(|| {
                self.values.extend_from_slice(&v.to_le_bytes());
                n
            });
            match &mut self.flow {
                Some(f) if f.0 == k => f.1 += 1,
                _ => {
                    self.end_flow();
                    self.flow = Some((k, 1));
                }
            }
        }
    }
    /// `at`: where the printer is. `lines`: how many the shared strokes have
    fn op(&mut self, at: &State, next: &mut Piece, lines: &[usize], op: &Op) {
        match op {
            Op::End => {}
            Op::Text(t) => {
                self.put(col::STEPS, step::TEXT);
                let n = self.texts.len() as u64;
                let k = *self.texts.entry(t.clone()).or_insert_with(|| {
                    out::bytes(&mut self.lines, TEXTS as u32, t);
                    n
                });
                self.put(col::TEXT, k);
            }
            Op::Move { draws, speed, to, z, turn } => {
                let has = |is: bool, bit: u64| if is { bit } else { 0 };
                let has = has(*draws, step::DRAWS)
                    | has(speed.is_some(), step::SPEED)
                    | has(to.is_some(), step::PLACE)
                    | has(z.is_some(), step::HEIGHT)
                    | has(turn.is_some(), step::TURN);
                self.put(col::STEPS, step::MOVE | has);
                speed.iter().for_each(|v| self.put(col::SPEED, *v as u64));
                to.iter().for_each(|p| self.way(at.at, *p));
                z.iter().for_each(|z| self.signed(col::Z, z.wrapping_sub(at.z) as i64));
                turn.iter().for_each(|v| self.signed(col::TURN, *v));
            }
            Op::Stroke { all, own, speeds, off } => {
                let kind = if all.is_some() { step::SHARED } else { step::OWN };
                let changes = if speeds.is_empty() { 0 } else { step::CHANGES };
                self.put(col::STEPS, kind | changes | if off.is_empty() { 0 } else { step::CORRECTED });
                if let Some(p) = all {
                    let left = lines[p.stroke as usize] as u32 - p.from;
                    self.signed(col::STROKE, p.stroke as i64 - next.stroke as i64);
                    self.put(col::FROM, p.from as u64);
                    self.put(col::LINES, if p.count == left { 0 } else { p.count as u64 });
                    *next = p.next(left);
                } else {
                    self.stroke(own);
                }
                let mut line = 0;
                if !speeds.is_empty() {
                    self.put(col::CHANGES, speeds.len() as u64);
                }
                for (k, v) in speeds {
                    self.put(col::CHANGES, (k - line) as u64);
                    self.put(col::SPEED, *v as u64);
                    line = *k;
                }
                line = 0;
                if !off.is_empty() {
                    self.signed(col::CORRECTIONS, off.len() as i64);
                }
                for (k, v) in off {
                    self.signed(col::CORRECTIONS, (k - line) as i64);
                    self.signed(col::CORRECTIONS, *v);
                    line = *k;
                }
            }
        }
    }
    fn finish(mut self) -> Vec<u8> {
        self.end_flow();
        let mut o = Vec::new();
        out::column(&mut o, 1, &self.state);
        self.all.iter().zip(0..).for_each(|(c, k)| out::column(&mut o, k, c));
        out::column(&mut o, FLOWS as u32, &self.values);
        o.append(&mut self.lines);
        o
    }
}

/// Writes one part: the lines that several of them have, and the rest of each.
fn part(all: &[&Read]) -> Vec<Vec<u8>> {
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
    let mut c = Columns::new(None);
    let mut at = P::default();
    for s in &shared {
        c.signed(col::BEGIN, s.from.x.wrapping_sub(at.x) as i64);
        c.signed(col::BEGIN, s.from.y.wrapping_sub(at.y) as i64);
        c.stroke(s);
        at = s.to[s.to.len() - 1];
    }
    let mut out = std::vec![c.finish()];
    let counts: Vec<usize> = shared.iter().map(|s| s.to.len()).collect();
    out.extend(all.iter().map(|r| {
        if r.ops.is_empty() {
            return Vec::new();
        }
        let mut s = r.state;
        let mut c = Columns::new(Some(&s));
        let mut next = Piece::default();
        for op in &r.ops {
            let Op::Stroke { own, speeds, off, .. } = op else {
                c.op(&s, &mut next, &counts, op);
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
                c.op(&s, &mut next, &counts, &Op::Stroke { all, own: mine, speeds, off });
                s.at = own.to[end - 1];
                k = end;
            }
        }
        c.finish()
    }));
    out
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
        for layer in 0..900 {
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

    fn some() -> [String; 6] {
        [file(0), file(1), file(2), String::new(), "M84".into(), "\n\nT1\nM83\nG1 F3 E-1.5\n".into()]
    }
    fn files(g: &[String]) -> Vec<File<'_>> {
        g.iter().map(|g| File { name: "a", about: "{}", gcode: g.as_bytes(), flow: &[], areas: &[2.4, 1.0] }).collect()
    }

    #[test]
    fn comes_back() {
        let g = some();
        let p = pack(&files(&g));
        let read = Pack::new(&p).unwrap();
        assert!(read.parts.len() > 2 && p.len() * 5 < g.iter().map(String::len).sum(), "{}", p.len());
        for (k, g) in g.iter().enumerate() {
            assert!(read.unpack(&p, k).unwrap() == g.as_bytes(), "{k}");
            // Any part can be read alone.
            for (n, part) in read.parts.iter().enumerate() {
                let own = &part.own[k];
                let mut out = Vec::new();
                let mut u = read.read(n, k, &p[part.shared.at.clone()], &p[own.block.at.clone()]).unwrap();
                while u.next(&mut out) {}
                u.right().unwrap();
                assert!(g.as_bytes()[own.from as usize..][..own.gcode] == out);
            }
        }
        // What has to be read first is told by the beginning.
        let n = Pack::needs(&p[..START]).unwrap();
        assert_eq!(Pack::new(&p[..n]).unwrap(), read);
        let one = pack(&files(&g[..1]));
        assert_eq!(Pack::new(&one).unwrap().unpack(&one, 0).unwrap(), g[0].as_bytes());
        assert!(Pack::new(&pack(&[])).unwrap().files.is_empty());
    }

    /// Someone with thinner layers has more of them.
    #[test]
    fn parts_stay_small() {
        let layers = |n: usize| -> String {
            let line = |k: usize| format!("G1 X{k} Y{} E1\n", k * k % 91);
            (0..n).map(|l| format!(";LAYER:{l}\n") + &(0..500).map(line).collect::<String>()).collect()
        };
        let g = [layers(20), layers(200)];
        let p = pack(&files(&g));
        for part in &Pack::new(&p).unwrap().parts {
            assert!(part.own.iter().all(|o| o.gcode < PART + 20_000));
        }
    }

    /// PrusaSlicer's files say otherwise where a layer begins. They go together with Cura's.
    #[test]
    fn of_several_slicers() {
        let line = |k: usize| format!("G1 X{k} Y{}.5 E.0{}\n", k * k % 91, 100 + k % 37);
        let layer =
            |l: usize| format!(";LAYER_CHANGE\n;Z:{}\nG1 Z{} F720\n", l, l) + &(0..900).map(line).collect::<String>();
        let g = [file(0), (0..60).map(layer).collect(), file(1)];
        let p = pack(&files(&g));
        let read = Pack::new(&p).unwrap();
        for (k, g) in g.iter().enumerate() {
            assert!(read.unpack(&p, k).unwrap() == g.as_bytes(), "{k}");
            let parts: Vec<usize> = read.parts.iter().map(|p| p.own[k].gcode).collect();
            assert!(
                parts.iter().filter(|n| **n > 0).count() > 2 && parts.iter().all(|n| *n < PART + 60_000),
                "{parts:?}"
            );
        }
    }

    #[test]
    fn damage_shows() {
        let g = [file(0), file(1)];
        let p = pack(&files(&g));
        let all = |p: &[u8]| -> Result<(), Error> {
            let read = Pack::new(p)?;
            (0..read.files.len()).try_for_each(|k| read.unpack(p, k).map(drop))
        };
        assert!(all(&p).is_ok());
        let mut r = 1u32;
        let blocks = Pack::needs(&p).unwrap();
        for k in 0..900 {
            let mut p = p.clone();
            r = r.wrapping_mul(1664525).wrapping_add(1013904223);
            // The first ones everywhere in what comes before the blocks
            let at = if k < blocks { k } else { (r >> 3) as usize % p.len() };
            p[at] ^= 1 << (r >> 29);
            // Between blocks are only their field's number and size, which the index has too.
            if all(&p).is_ok() {
                let read = Pack::new(&p).unwrap();
                let mut blocks = read.parts.iter().flat_map(|p| p.own.iter().map(|o| &o.block).chain([&p.shared]));
                assert!(at >= read.parts[0].shared.at.start - 4 && !blocks.any(|b| b.at.contains(&at)), "{at}");
            }
        }
        for n in [0, 1, 21, 22, 100, blocks, p.len() / 2, p.len() - 1] {
            assert!(all(&p[..n]).is_err());
        }
        assert_eq!(Pack::new(b"GCS1 and much more than that"), Err(Error::NotAPack));
    }

    /// Even with the right checksums nothing that is nonsense may stop the reader.
    #[test]
    fn nonsense_does_no_harm() {
        let g = [file(1)];
        let mut plain = part(&[&pieces(&files(&g)[0], &[])[0]]).pop().unwrap();
        plain.truncate(60_000);
        let mut r = 7u32;
        for _ in 0..400 {
            let mut b = plain.clone();
            for _ in 0..3 {
                r = r.wrapping_mul(1664525).wrapping_add(1013904223);
                let at = (r >> 4) as usize % if r & 8 > 0 { 200 } else { b.len() };
                b[at] = (r >> 20) as u8;
            }
            crate::read::try_out(b);
        }
        for _ in 0..300 {
            let mut s = squeeze(&plain[..5000]);
            for _ in 0..2 {
                r = r.wrapping_mul(1664525).wrapping_add(1013904223);
                let at = (r >> 4) as usize % s.len();
                s[at] = (r >> 20) as u8;
            }
            crate::lzma::unpack(&s, (r >> 8) as u8 % if r & 1 > 0 { 255 } else { 45 }, 5000);
        }
    }

    #[test]
    fn unpacks_as_xz_packs() {
        let g = file(2);
        for (lc, lp, pb) in [(3, 0, 2), (1, 0, 0), (0, 2, 4), (4, 0, 0), (0, 0, 0)] {
            for data in [&g.as_bytes()[..90_000], b"", b"a", &[0; 5000], &[1, 2, 3].repeat(900)] {
                let mut o = LzmaOptions::with_preset(6);
                (o.lc, o.lp, o.pb) = (lc, lp, pb);
                let mut w = LzmaWriter::new_no_header(Vec::new(), &o, false).unwrap();
                w.write_all(data).unwrap();
                let small = w.finish().unwrap();
                assert!(crate::lzma::unpack(&small, o.get_props(), data.len()).unwrap() == data);
            }
        }
    }

    /// Another implementation of Protocol Buffers understands it by the description alone.
    #[test]
    fn is_as_described() {
        use prost_reflect::{DescriptorPool, DynamicMessage, Value};
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/proto");
        let set = protox::compile(["printpack.proto"], [dir]).unwrap();
        let pool = DescriptorPool::from_file_descriptor_set(set).unwrap();
        let read = |name: &str, data: &[u8]| -> DynamicMessage {
            let m = pool.get_message_by_name(&format!("printpack.{name}")).unwrap();
            let m = DynamicMessage::decode(m, data).unwrap();
            assert_eq!(m.unknown_fields().count(), 0);
            // Nothing is there twice, and everything is in order.
            assert!(prost_reflect::prost::Message::encode_to_vec(&m) == data, "{name}");
            m
        };
        let number = |m: &DynamicMessage, f: &str| m.get_field_by_name(f).unwrap().as_u32().unwrap();
        let list = |m: &DynamicMessage, f: &str| m.get_field_by_name(f).unwrap().as_list().unwrap().to_vec();
        let g = some();
        let p = pack(&files(&g));
        let file = read("Printpack", &p);
        assert_eq!(file.get_field_by_name("format").unwrap().as_str(), Some("printpack"));
        let index = file.get_field_by_name("index").unwrap().as_message().unwrap().clone();
        let blocks = list(&file, "blocks");
        let mut blocks = blocks.iter().map(|b| b.as_bytes().unwrap());
        let properties = number(&index, "lzma_properties") as u8;
        let mut lines = 0;
        for part in list(&index, "parts") {
            let part = part.as_message().unwrap();
            let own = list(part, "own").into_iter().map(|o| o.as_message().unwrap().clone());
            for (m, f) in std::iter::once((part.clone(), "shared")).chain(own.map(|o| (o, "block"))) {
                if !m.has_field_by_name(f) {
                    continue;
                }
                let b = m.get_field_by_name(f).unwrap().as_message().unwrap().clone();
                let data = blocks.next().unwrap();
                assert_eq!((data.len() as u32, crc(data)), (number(&b, "size"), number(&b, "crc")));
                let plain = crate::lzma::unpack(data, properties, number(&b, "unpacked") as usize).unwrap();
                let l = read("Lines", &plain);
                assert_eq!(list(&l, "x").len(), list(&l, "y").len());
                lines +=
                    list(&l, "texts").iter().filter(|t| matches!(t, Value::Bytes(b) if &b[..] == b"M204 S500")).count();
            }
        }
        assert!(blocks.next().is_none() && lines > 3);
    }
}
