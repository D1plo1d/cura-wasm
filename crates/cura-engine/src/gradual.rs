//! Lets the flow of plastic grow and shrink no faster than the nozzle can follow, as `gradual_flow` in CuraEngine

use crate::{
    geo::Pt,
    layer_plan::{Trip, P3},
};
use std::collections::VecDeque;

/// `std::hypot` as the C library works it out, which `sqrt(x² + y²)` can miss by the last bit
pub fn hypot(x: f64, y: f64) -> f64 {
    let (x, y) = (x.abs(), y.abs());
    let (a, b) = if x < y { (y, x) } else { (x, y) };
    if b <= a * f64::EPSILON {
        return a + b;
    }
    let h = (a * a + b * b).sqrt();
    let (one, two) = if h <= 2.0 * b {
        let d = h - b;
        (a * (2.0 * d - a), (d - 2.0 * (a - b)) * d)
    } else {
        let d = h - a;
        (2.0 * d * (a - 2.0 * b), (4.0 * d - b) * b + d * d)
    };
    h - (one + two) / (2.0 * h)
}

/// A piece of a trip, in micrometres and seconds
#[derive(Clone)]
struct Piece {
    trip: usize,
    points: Vec<P3>,
    speed: f64,
    long: f64,
    /// Plastic per length
    volume: f64,
}

impl Piece {
    fn new(trip: usize, points: Vec<P3>, speed: f64, volume: f64) -> Piece {
        let long = points.windows(2).map(|w| span(w[0], w[1])).fold(0.0, |a, b| a + b);
        Piece { trip, points, speed, long, volume }
    }
    fn with(&self, points: Vec<P3>, speed: f64) -> Piece {
        Piece::new(self.trip, points, speed, self.volume)
    }
    fn time(&self) -> f64 {
        self.long / self.speed
    }
    /// The first (or last) piece that takes `time` at `speed`, what is left of the rest, and how much time is
    fn cut(&self, time: f64, speed: f64, ahead: bool) -> (Piece, Option<Piece>, f64) {
        let all = self.long / speed;
        if time >= all {
            return (self.with(self.points.clone(), speed), None, time - all);
        }
        let p = &self.points;
        let mut at = if ahead { 0 } else { p.len() - 1 };
        let mut passed = 0.0;
        loop {
            let next = if ahead { at + 1 } else { at - 1 };
            let (a, b) = (p[at], p[next]);
            let t = span(a, b) / speed;
            if passed + t < time {
                passed += t;
                at = next;
                continue;
            }
            let part = (time - passed) / t;
            let cut = P3 {
                p: Pt {
                    x: a.p.x + ((b.p.x - a.p.x) as f64 * part) as i32,
                    y: a.p.y + ((b.p.y - a.p.y) as f64 * part) as i32,
                },
                z: a.z + ((b.z - a.z) as f64 * part) as i32,
            };
            let k = at.max(next);
            let left: Vec<P3> = p[..k].iter().copied().chain([cut]).collect();
            let right: Vec<P3> = [cut].into_iter().chain(p[k..].iter().copied()).collect();
            let (first, rest) = if ahead { (left, right) } else { (right, left) };
            return (self.with(first, speed), Some(self.with(rest, self.speed)), 0.0);
        }
    }
}

fn span(a: P3, b: P3) -> f64 {
    hypot((b.p.x - a.p.x) as f64, (b.p.y - a.p.y) as f64)
}

struct State<'a> {
    trips: &'a [Trip],
    flow: f64,
    /// By how much the flow may change from one step to the next
    change: f64,
    step: f64,
    left: f64,
    reset: f64,
    /// Whether the flow in the nozzle is known
    known: bool,
}

impl State<'_> {
    /// `processGcodePath`
    fn piece(&mut self, p: Piece, ahead: bool, mut add: impl FnMut(Piece)) {
        let t = &self.trips[p.trip];
        let aim = p.volume * (t.config.speed * t.speed * 1e3);
        if aim <= 0.0 {
            if t.retract || p.time() > self.reset {
                self.known = false;
            }
            return add(p);
        }
        if !self.known && ahead {
            self.flow = aim;
        }
        let to = p.volume * p.speed;
        if to <= self.flow {
            self.flow = to;
            self.left = 0.0;
            self.known = true;
            return add(p);
        }
        self.known = true;
        let mut rest = p;
        if self.left > 0.0 {
            let (first, more, left) = rest.cut(self.left, self.flow / rest.volume, ahead);
            self.left = (self.left - left).max(0.0);
            add(first);
            match more {
                Some(m) => rest = m,
                None => return,
            }
        }
        while self.flow < to {
            self.flow = to.min(self.flow + self.change);
            let speed = self.flow / rest.volume;
            if self.flow == to {
                rest.speed = speed;
                self.left = (self.left - rest.time()).max(0.0);
                break;
            }
            let (first, more, left) = rest.cut(self.step, speed, ahead);
            add(first);
            match more {
                Some(m) => rest = m,
                None => {
                    self.left = left;
                    return;
                }
            }
        }
        add(rest);
    }
}

/// `gradual_flow::Processor::process`. `most`: how fast the flow may change, in mm³/s²
pub fn limit(trips: &mut Vec<Trip>, most: f64, step: f64, reset: f64) {
    let mut last = None;
    let pieces: Vec<Piece> = trips
        .iter()
        .enumerate()
        .map(|(k, t)| {
            let points: Vec<P3> = last.into_iter().chain(t.points.iter().copied()).collect();
            last = points.last().copied();
            let c = &t.config;
            let volume = t.flow * c.width as f64 * c.thickness as f64 * c.flow;
            Piece::new(k, points, c.speed * t.speed * 1e3, volume)
        })
        .collect();
    let first = pieces.iter().map(|p| p.volume * p.speed).find(|f| *f != 0.0).unwrap_or(0.0);
    let mut s =
        State { trips, flow: first, change: most * 1e9 * step, step, left: 0.0, reset, known: false };
    let mut there = vec![];
    for p in pieces {
        s.piece(p, true, |p| there.push(p));
    }
    s.left = 0.0;
    s.flow = s.flow.min(first);
    let mut back = VecDeque::new();
    for p in there.into_iter().rev() {
        s.piece(p, false, |p| back.push_front(p));
    }
    let new = back.into_iter().enumerate().map(|(k, p)| {
        let mut t = trips[p.trip].clone();
        t.points = p.points.into_iter().skip((k > 0) as usize).collect();
        t.config.speed = p.speed / 1e3 / t.speed;
        t
    });
    *trips = new.collect();
}
