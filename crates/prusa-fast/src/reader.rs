//! `GCodeReader`: reads the moves in G-code, and knows where the nozzle is

use crate::text::{find, real};

pub const X: usize = 0;
pub const Y: usize = 1;
pub const Z: usize = 2;
pub const E: usize = 3;
pub const F: usize = 4;
/// Another letter with a number
pub const OTHER: usize = 5;

#[derive(Clone)]
pub struct Reader {
    /// Where it is, how much filament it has used, and how fast it goes
    pub at: [f32; 5],
    /// The letter for filament, or 0
    pub filament: u8,
    pub relative: bool,
}
#[derive(Clone)]
pub struct Line {
    pub raw: Vec<u8>,
    pub to: [f32; 5],
    /// Which of these it has: a bit for each
    pub has: u32,
}

fn blank(c: u8) -> bool {
    c == b' ' || c == b'\t'
}
fn ends(c: u8) -> bool {
    matches!(c, 0 | b'\r' | b'\n')
}
fn word_ends(c: u8) -> bool {
    blank(c) || c == b';' || ends(c)
}
fn skip(s: &[u8], from: usize, what: impl Fn(u8) -> bool) -> usize {
    from + s[from..].iter().take_while(|c| what(**c)).count()
}
fn at(s: &[u8], k: usize) -> u8 {
    s.get(k).copied().unwrap_or(0)
}
/// The first word of a line, such as G1
pub fn command(s: &[u8]) -> &[u8] {
    let from = skip(s, 0, blank);
    &s[from..skip(s, from, |c| !word_ends(c))]
}

impl Line {
    pub fn is(&self, what: &str) -> bool {
        command(&self.raw) == what.as_bytes()
    }
    pub fn has(&self, axis: usize) -> bool {
        self.has >> axis & 1 != 0
    }
    /// How far it goes in one direction
    pub fn way(&self, r: &Reader, axis: usize) -> f32 {
        if self.has(axis) {
            self.to[axis] - r.at[axis]
        } else {
            0.0
        }
    }
    pub fn flat(&self, r: &Reader) -> f32 {
        let (x, y) = (self.way(r, X), self.way(r, Y));
        (x * x + y * y).sqrt()
    }
    pub fn prints(&self, r: &Reader) -> bool {
        self.is("G1") && self.way(r, E) > 0.0
    }
    /// Another number for one letter, in the text too
    pub fn set(&mut self, r: &Reader, axis: usize, v: f32, digits: usize) {
        let letter = [b'X', b'Y', b'Z', r.filament, b'F'][axis] as char;
        let number = format!("{:.digits$}", v as f64);
        let word = format!(" {letter}");
        if self.has(axis) {
            let from = find(&self.raw, &word).map_or(1, |k| k + 2).min(self.raw.len());
            let after = (from + 1).min(self.raw.len());
            let to = self.raw[after..].iter().position(|c| *c == b' ').map_or(self.raw.len(), |n| after + n);
            self.raw.splice(from..to, number.bytes());
        } else {
            let at = self.raw.iter().position(|c| *c == b' ').unwrap_or(self.raw.len());
            self.raw.splice(at..at, word.bytes().chain(number.bytes()));
        }
        self.to[axis] = v;
        self.has |= 1 << axis;
    }
}

impl Reader {
    /// `f` gets each line, and where the nozzle is before it.
    pub fn each(&mut self, text: &[u8], mut f: impl FnMut(&Reader, &Line)) {
        let mut line = Line { raw: vec![], to: [0.0; 5], has: 0 };
        let mut next = 0;
        while at(text, next) != 0 {
            next = self.line(text, next, &mut line);
            f(self, &line);
            let moves = matches!(command(&line.raw), b"G0" | b"G1" | b"G92");
            for k in (0..5).filter(|k| moves && line.has(*k)) {
                self.at[k] = line.to[k];
            }
        }
    }
    /// Reads one, and gives where the next begins
    fn line(&mut self, text: &[u8], start: usize, line: &mut Line) -> usize {
        line.raw.clear();
        line.to = [0.0; 5];
        line.has = 0;
        let mut c = skip(text, skip(text, start, blank), |c| !word_ends(c));
        loop {
            c = skip(text, c, blank);
            let letter = at(text, c);
            if letter == b';' || ends(letter) {
                break;
            }
            let axis = match letter {
                b'X'..=b'Z' => (letter - b'X') as usize,
                b'F' => F,
                _ if letter == self.filament => E,
                b'A'..=b'Z' => OTHER,
                _ => OTHER + 1,
            };
            if axis <= OTHER {
                c = skip(text, c + 1, blank);
                if let Some((v, n)) = real::<f64>(&text[c..]).filter(|r| word_ends(at(text, c + r.1))) {
                    if axis < OTHER {
                        line.to[axis] = v as f32;
                    }
                    line.has |= 1 << axis;
                    c += n;
                    continue;
                }
            }
            c = skip(text, c, |c| !word_ends(c));
        }
        if self.relative && line.has(E) {
            self.at[E] = 0.0;
        }
        c = skip(text, c, |c| !ends(c));
        line.raw.extend_from_slice(&text[start..c]);
        c += (at(text, c) == b'\r') as usize;
        c + (at(text, c) == b'\n') as usize
    }
}
