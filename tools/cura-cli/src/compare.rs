//! Compares two G-code files of the same print: where every line lies, how wide it is and how fast it is printed.

use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy)]
struct Seg {
    a: [f64; 2],
    b: [f64; 2],
    /// Filament for each mm of the way
    flow: f64,
    speed: f64,
}
type Kinds = BTreeMap<String, Vec<Seg>>;

#[derive(Default)]
struct File {
    layers: Vec<Kinds>,
    /// Where each stretch of extrusion begins, in order
    starts: Vec<Vec<[f64; 2]>>,
    /// Lines that are neither moves nor comments, by layer
    commands: Vec<Vec<String>>,
    travel: f64,
    retractions: usize,
}

fn word(l: &str, c: char) -> Option<f64> {
    l.split_ascii_whitespace().skip(1).find(|w| w.starts_with(c)).and_then(|w| w[1..].parse().ok())
}

fn load(text: &str) -> File {
    let mut f = File::default();
    let (mut at, mut e, mut speed, mut kind, mut on) = ([0.0; 2], 0.0, 0.0, String::new(), false);
    for l in text.lines() {
        if l.starts_with(";LAYER:") {
            f.layers.push(Kinds::new());
            f.starts.push(vec![]);
            f.commands.push(vec![]);
            on = false;
        } else if let Some(k) = l.strip_prefix(";TYPE:") {
            kind = k.into();
        } else if l.starts_with("G92") {
            e = word(l, 'E').unwrap_or(e);
        } else if l.starts_with("G0 ") || l.starts_with("G1 ") {
            speed = word(l, 'F').unwrap_or(speed);
            let to = [word(l, 'X').unwrap_or(at[0]), word(l, 'Y').unwrap_or(at[1])];
            let far = (to[0] - at[0]).hypot(to[1] - at[1]);
            let push = word(l, 'E').map_or(0.0, |v| v - std::mem::replace(&mut e, v));
            if let Some(layer) = f.layers.last_mut() {
                if push > 0.0 && far > 0.0 {
                    if !on {
                        f.starts.last_mut().unwrap().push(at);
                    }
                    on = true;
                    let s = Seg { a: at, b: to, flow: push / far, speed };
                    match layer.get_mut(&kind) {
                        Some(v) => v.push(s),
                        None => drop(layer.insert(kind.clone(), vec![s])),
                    }
                } else {
                    on = false;
                    f.travel += far;
                    f.retractions += (push < 0.0) as usize;
                }
            }
            at = to;
        } else if !l.starts_with(';') && !l.is_empty() {
            if let Some(c) = f.commands.last_mut() {
                c.push(l.into());
            }
        }
    }
    f
}

const CELL: f64 = 1.0;
struct Near<'a> {
    cells: HashMap<(i32, i32), Vec<u32>>,
    all: &'a [Seg],
}
impl<'a> Near<'a> {
    fn new(all: &'a [Seg]) -> Self {
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (k, s) in all.iter().enumerate() {
            let n = ((s.a[0] - s.b[0]).hypot(s.a[1] - s.b[1]) / CELL * 2.0) as usize + 1;
            let mut last = None;
            for i in 0..=n {
                let t = i as f64 / n as f64;
                let c = [0, 1].map(|d| ((s.a[d] + (s.b[d] - s.a[d]) * t) / CELL).floor() as i32);
                if last != Some(c) {
                    cells.entry((c[0], c[1])).or_default().push(k as u32);
                    last = Some(c);
                }
            }
        }
        Near { cells, all }
    }
    /// How far the nearest line is, at most one cell, and that line: the most alike of those equally near
    fn find(&self, p: [f64; 2], like: &Seg) -> (f64, Option<Seg>) {
        let c = p.map(|v| (v / CELL).floor() as i32);
        let mut best = (CELL, None, f64::MAX);
        for x in c[0] - 1..=c[0] + 1 {
            for y in c[1] - 1..=c[1] + 1 {
                for &k in self.cells.get(&(x, y)).map_or(&[][..], |v| v) {
                    let s = self.all[k as usize];
                    let d = [s.b[0] - s.a[0], s.b[1] - s.a[1]];
                    let t = (((p[0] - s.a[0]) * d[0] + (p[1] - s.a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]))
                        .clamp(0.0, 1.0);
                    let far = (s.a[0] + d[0] * t - p[0]).hypot(s.a[1] + d[1] * t - p[1]);
                    let odd = (s.flow - like.flow).abs();
                    if far < best.0 - 1e-4 || (far < best.0 + 1e-4 && odd < best.2) {
                        best = (far.min(best.0), Some(s), odd);
                    }
                }
            }
        }
        (best.0, best.1)
    }
}

#[derive(Default, Clone)]
struct Score {
    /// Length in all, and of that further away than allowed, of another width, of another speed
    all: f64,
    off: f64,
    wide: f64,
    speed: f64,
    /// By how far away: up to 0.5, 1.5, 3, 10, 50 µm, and more
    far: [f64; 6],
}

fn score(a: &[Seg], b: &[Seg], tolerance: f64) -> Score {
    let near = Near::new(b);
    let mut s = Score::default();
    for l in a {
        let long = (l.a[0] - l.b[0]).hypot(l.a[1] - l.b[1]);
        let n = (long / 0.2).ceil().max(1.0) as usize;
        let each = long / n as f64;
        for i in 0..n {
            let t = (i as f64 + 0.5) / n as f64;
            let (d, o) = near.find([0, 1].map(|k| l.a[k] + (l.b[k] - l.a[k]) * t), l);
            s.all += each;
            s.far[[0.0005, 0.0015, 0.003, 0.01, 0.05].iter().position(|m| d <= *m).unwrap_or(5)] += each;
            match o.filter(|_| d <= tolerance) {
                None => s.off += each,
                Some(o) => {
                    s.wide += if (o.flow / l.flow - 1.0).abs() > 0.02 { each } else { 0.0 };
                    s.speed += if (o.speed - l.speed).abs() > 1.0 { each } else { 0.0 };
                }
            }
        }
    }
    s
}

/// Prints how far `b` is from `a`. The answer is the share of the print that is not where it should be, in percent.
pub fn compare(a: &str, b: &str, tolerance: f64, layers: bool) -> f64 {
    let (fa, fb) = (load(a), load(b));
    let mut sums: BTreeMap<String, [Score; 2]> = BTreeMap::new();
    let none = Kinds::new();
    let mut worst = vec![];
    for i in 0..fa.layers.len().max(fb.layers.len()) {
        let (x, y) = (fa.layers.get(i).unwrap_or(&none), fb.layers.get(i).unwrap_or(&none));
        let kinds: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
        for k in kinds {
            let (p, q) = (x.get(k).map_or(&[][..], |v| v), y.get(k).map_or(&[][..], |v| v));
            let to = sums.entry(k.clone()).or_default();
            let two = [score(p, q, tolerance), score(q, p, tolerance)];
            worst.push((two[0].off + two[1].off, i, k.clone()));
            for (t, s) in to.iter_mut().zip(two) {
                t.all += s.all;
                t.off += s.off;
                t.wide += s.wide;
                t.speed += s.speed;
                t.far.iter_mut().zip(s.far).for_each(|(a, b)| *a += b);
            }
        }
    }
    println!("layers {} {}", fa.layers.len(), fb.layers.len());
    println!(
        "{:18}{:>9}{:>9}{:>9}{:>8}{:>8}   of the first file, % within 0.5  1.5  3  10  50 um",
        "", "mm", "missing%", "extra%", "width%", "speed%"
    );
    let mut total = [0.0; 2];
    for (k, [p, q]) in &sums {
        let pc = |v: f64, all: f64| if all > 0.0 { v / all * 100.0 } else { 0.0 };
        let mut sum = 0.0;
        let far: String = p.far[..5]
            .iter()
            .map(|v| {
                sum += v;
                format!("{:6.1}", pc(sum, p.all))
            })
            .collect();
        println!(
            "{k:18}{:9.0}{:9.2}{:9.2}{:8.2}{:8.2}   {far}",
            p.all,
            pc(p.off, p.all),
            pc(q.off, q.all),
            pc(p.wide, p.all),
            pc(p.speed, p.all)
        );
        total[0] += p.off + q.off;
        total[1] += p.all + q.all;
    }
    // Seams and order: the same starts, and in the same order
    let (mut found, mut starts, mut follow) = (0, 0, 0);
    let same = |p: &[f64; 2], q: &[f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) <= tolerance.max(0.0011);
    for (x, y) in fa.starts.iter().zip(&fb.starts) {
        starts += x.len();
        let mut last = None;
        for p in x {
            let hit = y.iter().position(|q| same(p, q));
            found += hit.is_some() as usize;
            follow += (hit.is_some() && hit == last.map_or(Some(0), |l: usize| Some(l + 1))) as usize;
            last = hit;
        }
    }
    let commands = fa.commands.iter().zip(&fb.commands).filter(|(x, y)| x != y).count();
    println!("starts of paths: {starts} and {}, {found} the same, {follow} also in order; layers with other commands: {commands}", fb.starts.iter().map(Vec::len).sum::<usize>());
    println!("travel {:.0} {:.0} mm; retractions {} {}", fa.travel, fb.travel, fa.retractions, fb.retractions);
    if layers {
        worst.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!(
            "worst: {}",
            worst[..worst.len().min(12)]
                .iter()
                .map(|w| format!("{} {} {:.1} mm", w.1, w.2, w.0))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let share = total[0] / total[1].max(1e-9) * 100.0;
    println!("not within {tolerance} mm: {share:.3}%");
    share
}
