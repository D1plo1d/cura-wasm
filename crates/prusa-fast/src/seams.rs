//! Where walls begin and end: PrusaSlicer's `SeamPlacer`, with `SeamShells`, `SeamAligned`, `SeamRear` and `SeamRandom`

use std::sync::Arc;

use crate::clipper::{self, Pt};
use crate::fine::{foot, outlines, Fine, V2};
use crate::fuzzy::Random;
use crate::memo::{self, Maker};
use crate::near::Tree;
use crate::par;
use crate::plastic::role;
use crate::seam_points::*;
use crate::sight::{Faces, Sight, Volume};
use crate::walls::Shape;

/// `seam_position`
#[derive(Clone, Copy, PartialEq)]
pub enum Where {
    Random,
    Nearest,
    Aligned,
    Rear,
}
/// `SeamChoice`: a point on an outline, between two of its points or on one
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Spot {
    pub from: usize,
    pub to: usize,
    pub at: V2,
}
impl Spot {
    fn on(o: &Outline, i: usize) -> Spot {
        Spot { from: i, to: i, at: o.points[i] }
    }
}
/// `SeamPerimeterChoice`
pub struct Chosen {
    pub spot: Spot,
    pub outline: Outline,
    pub frame: Frame,
}
impl Chosen {
    fn new(spot: Spot, mut outline: Outline) -> Chosen {
        outline.forget_trees();
        Chosen { spot, frame: frame(outline.points.iter().map(|p| scaled(*p))), outline }
    }
}
pub struct Object {
    pub place: Where,
    pub turn: crate::slices::Place,
    pub volumes: Vec<Volume>,
    pub painted: Painted,
    pub layers: Vec<Layer>,
    /// How many walls there are in each layer, inner ones too
    pub counts: Vec<u32>,
    /// `elefant_foot_compensation`
    pub foot: f64,
    pub staggered: bool,
    pub thick_bridges: bool,
}
/// What is known of all outer walls before the first line is written
pub enum Seams {
    Chosen(Vec<Vec<Chosen>>),
    /// For seams that are near to where the nozzle is
    Open(Vec<Vec<(Outline, Frame)>>),
}
const DETOUR: f64 = 1.0;
/// An object with its seams
pub struct Placed {
    object: Object,
    seams: Arc<Seams>,
}
impl Placed {
    pub fn new(object: Object) -> Placed {
        let seams = object.seams();
        // What they were made from
        let object = Object { layers: vec![], volumes: vec![], painted: Painted::default(), ..object };
        Placed { object, seams }
    }
    pub fn place(&self, layer: usize, l: &Loop, how: &ScarfHow, last: Pt) -> Seam {
        self.object.place(&self.seams, layer, l, how, last)
    }
    /// What was chosen for a layer, to compare
    pub fn told(&self, layer: usize) -> Vec<Vec<f64>> {
        let give = |spot: Option<&Spot>, o: &Outline| {
            let mut v = spot.map_or(vec![], |s| vec![s.from as f64, s.to as f64, s.at.0, s.at.1]);
            v.push(o.hole as i32 as f64);
            for i in 0..o.points.len() {
                let kinds = o.worth(i) as f64 * 3.0 + o.bends[i] as i32 as f64;
                v.extend([o.points[i].0, o.points[i].1, o.angles[i], kinds]);
            }
            v
        };
        // Layers above the last wall may not be there.
        match &*self.seams {
            Seams::Chosen(all) => {
                all.get(layer).into_iter().flatten().map(|c| give(Some(&c.spot), &c.outline)).collect()
            }
            Seams::Open(all) => all.get(layer).into_iter().flatten().map(|o| give(None, &o.0)).collect(),
        }
    }
    pub fn how(&self) -> (f64, bool, bool, &[u32]) {
        let o = &self.object;
        (o.foot, o.staggered, o.thick_bridges, &o.counts)
    }
}

impl Object {
    /// `Placer::init`
    pub fn seams(&self) -> Arc<Seams> {
        let size = |s: &Seams| match s {
            Seams::Chosen(all) => all.iter().flatten().map(|c| c.outline.bytes() + 48).sum::<usize>(),
            Seams::Open(all) => all.iter().flatten().map(|o| o.0.bytes() + 16).sum(),
        };
        if self.painted.wanted.is_some() || self.painted.unwanted.is_some() {
            return Arc::new(self.make());
        }
        memo::known(|| self.key(), size, || self.make())
    }
    fn key(&self) -> memo::Key {
        let mut k = Maker::new(18);
        k.word(self.place as u64);
        k.word(self.foot.to_bits());
        if self.place == Where::Aligned {
            self.turn.iter().flatten().for_each(|v| k.word(v.to_bits()));
            for v in &self.volumes {
                k.word(v.cuts as u64);
                v.place.iter().flatten().for_each(|v| k.word(v.to_bits()));
                k.word(v.body.corners.len() as u64);
                v.body.corners.iter().flatten().for_each(|v| k.float(*v));
                k.word(v.body.faces.len() as u64);
                v.body.faces.iter().flatten().for_each(|v| k.word(*v as u64));
            }
        }
        for l in &self.layers {
            k.word(l.height.to_bits());
            k.word(l.z.to_bits());
            match &l.below {
                Below::Nothing => k.word(0),
                Below::Last => k.word(1),
                Below::Other(s) => {
                    k.word(2);
                    k.shape(s);
                }
            }
            k.shape(&l.slices);
            k.islands(&l.islands);
            k.word(l.walls.len() as u64);
            for w in &l.walls {
                k.word(w.island as u64);
                k.word(w.width.to_bits());
                k.points(&w.points);
                k.word(w.over.len() as u64);
                w.over.iter().for_each(|o| k.points(o.as_ref().map_or(&[], |o| &o[..])));
            }
        }
        k.done()
    }
    fn make(&self) -> Seams {
        let trees = matches!(self.place, Where::Nearest | Where::Aligned);
        let all = outlines_of(&self.layers, &self.painted, self.foot, trees);
        match self.place {
            Where::Nearest => Seams::Open(all),
            Where::Aligned => Seams::Chosen(aligned(all, &Sight::of(&self.volumes, &self.turn))),
            Where::Rear => Seams::Chosen(one_by_one(all, |o| choose(o, |paint, place| rear(o, paint, place)))),
            Where::Random => {
                let mut random = Random::new(1653710332);
                Seams::Chosen(one_by_one(all, |o| choose(o, |paint, place| any(o, paint, place, &mut random))))
            }
        }
    }
}
fn one_by_one(all: Vec<Vec<(Outline, Frame)>>, mut f: impl FnMut(&Outline) -> Spot) -> Vec<Vec<Chosen>> {
    let mut each = |o: Outline| Chosen::new(if o.tiny { first(&o) } else { f(&o) }, o);
    all.into_iter().map(|l| l.into_iter().map(|o| each(o.0)).collect()).collect()
}
/// `choose_degenerate_seam_point`
fn first(o: &Outline) -> Spot {
    if o.points.is_empty() {
        Spot::default()
    } else {
        Spot::on(o, 0)
    }
}
/// `maybe_choose_seam_point`: what `pick` finds among the best points that there are
fn maybe(o: &Outline, mut pick: impl FnMut(Paint, Place) -> Option<Spot>) -> Option<Spot> {
    for paint in PAINTS {
        for place in PLACES {
            let found = pick(paint, place);
            if found.is_some() {
                return found;
            }
        }
        if o.paints.contains(&paint) {
            return None;
        }
    }
    None
}
/// `choose_seam_point`
fn choose(o: &Outline, pick: impl FnMut(Paint, Place) -> Option<Spot>) -> Spot {
    maybe(o, pick).unwrap_or_else(|| first(o))
}

/// `Random`: anywhere on the parts that are so
fn any(o: &Outline, paint: Paint, place: Place, random: &mut Random) -> Option<Spot> {
    let p = &o.points;
    // From where to where, and the number of its first point
    let mut parts: Vec<(f64, f64, usize)> = vec![];
    let mut open: Option<(f64, usize)> = None;
    let mut far = 0.0;
    let mut last = p[0];
    for i in (0..p.len()).chain([0]) {
        let before = far;
        far += len(less(p[i], last));
        last = p[i];
        if o.is(i, paint, place) {
            open.get_or_insert((far, i));
        } else if let Some((from, k)) = open.take() {
            parts.push((from, before, k));
        }
    }
    parts.extend(open.map(|(from, k)| (from, far, k)));
    if parts.is_empty() {
        return None;
    }
    // `std::uniform_real_distribution` of GNU's library
    let mut within = |most: f64| {
        let (a, b) = (random.next() as f64, random.next() as f64);
        let v = (a + b * 4294967296.0) / 18446744073709551616.0;
        (if v >= 1.0 { 1.0f64.next_down() } else { v }) * most
    };
    let whole = parts.iter().fold(0.0, |a, p| a + (p.1 - p.0));
    let to = within(whole);
    let mut far = 0.0;
    let part = parts.iter().find(|p| {
        let next = far + (p.1 - p.0);
        let is = to >= far && to <= next;
        if !is {
            far = next;
        }
        is
    });
    let part = part.unwrap_or(&parts[parts.len() - 1]);
    let (long, start) = (part.1 - part.0, part.2);
    if long < f64::EPSILON {
        return Some(Spot::on(o, start));
    }
    let to = within(long);
    let mut far = 0.0;
    let mut from = start;
    for i in (start + 1..p.len()).chain([0]) {
        let edge = less(p[i], p[from]);
        let l = len(edge);
        if far + l >= to {
            let mut here = i;
            if (to - far).abs() < f64::EPSILON {
                here = from;
            } else if (far + l - to).abs() < f64::EPSILON {
                from = i;
            }
            return Some(Spot { from, to: here, at: along(p[from], to - far, unit(edge)) });
        }
        far += l;
        from = i;
    }
    Some(Spot::on(o, start))
}

/// `RearestPointCalculator`: as far to the back as there is
fn rear(o: &Outline, paint: Paint, place: Place) -> Option<Spot> {
    const BEHIND: f64 = 20.0;
    const TOLERANCE: f64 = 1.0;
    let p = &o.points;
    let so = |i: usize| o.is(i, paint, place);
    let pairs: Vec<[usize; 2]> = (0..p.len()).map(|i| [i, o.after(i)]).filter(|l| so(l[0]) && so(l[1])).collect();
    let mut most = pairs.first()?[0];
    for i in pairs.iter().flatten() {
        if p[*i].1 > p[most].1 {
            most = *i;
        }
    }
    let top = Spot::on(o, most);
    // Whether another corner is about as far to the back
    let rival = |i: usize| {
        const SAME: f64 = 1e-2;
        i != most && o.bends[i] == Bend::Concave && top.at.1 < p[i].1 + SAME && len(less(top.at, p[i])) > SAME
    };
    if o.bends[most] == Bend::Concave && !pairs.iter().flatten().any(|i| rival(*i)) {
        return Some(top);
    }
    let (mut low, mut high) = (p[0], p[0]);
    for q in p {
        low = (q.0.min(low.0), q.1.min(low.1));
        high = (q.0.max(high.0), q.1.max(high.1));
    }
    let lines = Fine::new(pairs.iter().map(|[a, b]| [p[*a].0, p[*a].1, p[*b].0, p[*b].1]).collect());
    let nearest = |q: V2| {
        let (_, at, i) = lines.near(q);
        Spot { from: pairs[i][0], to: pairs[i][1], at }
    };
    let middle = (high.0 + low.0) / 2.0;
    let mut out = nearest((middle, high.1 + BEHIND));
    let edge = nearest((middle, high.1)).at;
    let off = out.at.1 - edge.1;
    if off < 0.0 {
        out = nearest(edge);
    } else if off <= TOLERANCE {
        let k = off / TOLERANCE;
        out = nearest((k * out.at.0 + (1.0 - k) * edge.0, k * out.at.1 + (1.0 - k) * edge.1));
    }
    Some(if high.1 - out.at.1 > TOLERANCE { top } else { out })
}

/// `create_shells`: walls that stand on one another, from the bottom up
fn shells(all: Vec<Vec<(Outline, Frame)>>) -> Vec<Vec<Outline>> {
    const FAR: f64 = 5.0;
    let mut out: Vec<Vec<Outline>> = vec![];
    let mut last: Vec<(usize, Frame)> = vec![];
    for layer in all {
        let mut links: Vec<Option<(usize, f64)>> = vec![None; layer.len()];
        if !layer.is_empty() {
            for (shell, f) in &last {
                let (i, d) = closest(f, layer.iter().map(|o| o.1));
                let weight = 1.0 / d;
                if d <= FAR && links[i].is_none_or(|l| l.1 < weight) {
                    links[i] = Some((*shell, weight));
                }
            }
        }
        last.clear();
        for (link, (o, f)) in links.into_iter().zip(layer) {
            let shell = link.map_or(out.len(), |l| l.0);
            if shell == out.len() {
                out.push(vec![]);
            }
            out[shell].push(o);
            last.push((shell, f));
        }
    }
    out
}
/// `VisibilityCalculator`
fn seen(sight: &Sight, o: &Outline, spot: &Spot) -> f64 {
    let v = sight.seen([spot.at.0 as f32, spot.at.1 as f32, o.z as f32]) as f64;
    let angle = if spot.from == spot.to { o.angles[spot.from] } else { 0.0 };
    let most = if angle > 0.0 { 1.1 } else { 0.9 };
    let angle = angle.abs();
    const RIGHT: f64 = std::f64::consts::PI / 2.0;
    if angle > RIGHT {
        return v + -most;
    }
    let linear = angle / RIGHT;
    v + -(angle / RIGHT * most + (RIGHT - angle) / RIGHT * linear)
}
/// `Nearest`: near to a point, or on a corner that is not much farther
fn near(o: &Outline, p: V2, paint: Paint, place: Place) -> Option<Spot> {
    let i = o.nearest(p, paint, place)?;
    let (before, after) = (o.before(i), o.after(i));
    let line = |a: usize, b: usize| foot([o.points[a].0, o.points[a].1, o.points[b].0, o.points[b].1], p);
    let (back, on) = (line(before, i), line(i, after));
    let ahead = on.0 < back.0;
    let at = if ahead { on.1 } else { back.1 };
    let other = if ahead { after } else { before };
    if let Some(corner) = corner(o, at, i).filter(|c| o.worth(*c) >= o.worth(i)) {
        return Some(Spot::on(o, corner));
    }
    if o.worth(other) < o.worth(i) {
        return Some(Spot::on(o, i));
    }
    Some(if ahead { Spot { from: i, to: other, at } } else { Spot { from: other, to: i, at } })
}
/// `snap_to_angle`
fn corner(o: &Outline, p: V2, from: usize) -> Option<usize> {
    let n = o.points.len();
    [Bend::Convex, Bend::Concave].into_iter().find_map(|bend| {
        let mut best = (f64::INFINITY, None);
        let mut look = |i: usize| {
            let d = len(less(o.points[i], p));
            if d > DETOUR {
                return true;
            }
            let better = o.bends[i] == bend && d < best.0;
            if better {
                best = (d, Some(i));
            }
            better
        };
        backward(from, n, &mut look);
        forward(from, n, &mut look);
        best.1
    })
}
/// `Aligned::get_object_seams`
fn aligned(all: Vec<Vec<(Outline, Frame)>>, sight: &Sight) -> Vec<Vec<Chosen>> {
    const JUMP: f64 = 0.6;
    const CONTINUED: f64 = 2.0;
    let shells = shells(all);
    let places = nested(shells.iter().map(Vec::len));
    // For each outline how well its points are seen, and which is seen least
    let least = par::map(places.len(), |k| {
        let o = &shells[places[k].0][places[k].1];
        let each: Vec<f64> = (0..o.points.len()).map(|i| seen(sight, o, &Spot::on(o, i))).collect();
        let spot = choose(o, |paint, place| {
            let mut best = (f64::INFINITY, None);
            for (i, v) in each.iter().enumerate() {
                if o.is(i, paint, place) && *v < best.0 {
                    best = (*v, Some(i));
                }
            }
            best.1.map(|i| Spot::on(o, i))
        });
        let most = each.get(spot.from).copied().unwrap_or(0.0) + JUMP;
        (each, spot, most)
    });
    let mut begin = vec![0];
    shells.iter().for_each(|s| begin.push(begin[begin.len() - 1] + s.len()));
    let starts: Vec<Vec<V2>> = shells
        .iter()
        .map(|s| {
            let o = &s[0];
            let of = |paint: Paint| -> Vec<V2> {
                o.points.iter().zip(&o.paints).filter(|p| *p.1 == paint).map(|p| *p.0).collect()
            };
            let some = [Paint::Enforced, Paint::Common].into_iter().map(of).find(|p| !p.is_empty());
            some.unwrap_or_else(|| o.points.clone())
        })
        .collect();
    let tries = nested(starts.iter().map(Vec::len));
    // `get_seam_candidate`: from each point of the lowest outline to the top
    let tried = par::map(tries.len(), |k| {
        let (s, i) = tries[k];
        let mut last = starts[s][i];
        let mut sum = vec![];
        let mut spots = vec![];
        for (o, (each, least, most)) in shells[s].iter().zip(&least[begin[s]..]) {
            if o.tiny {
                sum.push(1.0);
                spots.push(first(o));
                continue;
            }
            let mut spot = choose(o, |paint, place| near(o, last, paint, place));
            let far = len(less(spot.at, last)) > DETOUR;
            let on_corner = spot.from == spot.to && o.bends[spot.to] != Bend::Smooth;
            let v = if on_corner { each[spot.from] } else { seen(sight, o, &spot) };
            sum.push(v);
            if far || o.bends[least.to] != Bend::Smooth && v > *most {
                spot = *least;
            }
            last = spot.at;
            spots.push(spot);
        }
        (spots, sum)
    });
    let mut out: Vec<Vec<Chosen>> = vec![];
    let mut tried = tried.into_iter();
    for (s, shell) in shells.into_iter().enumerate() {
        let from = shell[0].layer;
        let previous = from.checked_sub(1).and_then(|l| out.get(l)).map_or(&[][..], |l| l);
        let tree = Tree::new(previous.iter().map(|c| c.spot.at.into()).collect());
        let mut best = (f64::INFINITY, vec![]);
        for (spots, sums) in tried.by_ref().take(starts[s].len()) {
            let p = spots[0].at;
            let mut v = 0.0;
            if let Some(i) = tree.nearest(p.into(), |_| true) {
                let d = len(less(tree.point(i).into(), p));
                if d < DETOUR {
                    v = -CONTINUED * (DETOUR - d) / DETOUR;
                }
            }
            let v = sums.iter().fold(v, |a, b| a + b);
            if v < best.0 {
                best = (v, spots);
            }
        }
        for (i, o) in shell.into_iter().enumerate() {
            if out.len() <= o.layer {
                out.resize_with(o.layer + 1, Vec::new);
            }
            let spot = best.1.get(i).copied().unwrap_or_else(|| first(&o));
            out[o.layer].push(Chosen::new(spot, o));
        }
    }
    out
}

/// A loop whose seam is to be placed
pub struct Loop<'a> {
    pub paths: Vec<&'a [Pt]>,
    pub role: u16,
    pub width: f32,
    pub flipped: bool,
}
/// `scarf_seam_…`
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ScarfHow {
    pub length: f64,
    pub longest_piece: f64,
    pub start_height: f64,
    /// 0 nowhere, 1 on contours, 2 everywhere
    pub place: i32,
    pub only_smooth: i32,
    pub whole_loop: i32,
    pub inner: i32,
    pub outer_first: i32,
}
/// A seam, or a scarf: a loop that begins and ends with less and less plastic
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Seam {
    At(Pt),
    Scarf { from: Pt, to: Pt, before_to: usize },
}
impl Object {
    /// `Placer::place_seam`. `last`: where the nozzle is
    pub fn place(&self, seams: &Seams, layer: usize, l: &Loop, how: &ScarfHow, last: Pt) -> Seam {
        let all = || l.paths.iter().flat_map(|p| p.iter().copied());
        let nowhere = || Seam::At(all().next().unwrap_or(last));
        let own = || frame(all());
        match seams {
            Seams::Open(layers) => {
                let Some(some) = layers.get(layer).filter(|l| !l.is_empty()) else { return nowhere() };
                let o = &some[closest(&own(), some.iter().map(|o| o.1)).0].0;
                let last = unscaled(last);
                // `NearestCorner`
                let corner = maybe(o, |paint, place| {
                    let mut best: Option<(f64, usize)> = None;
                    for i in 0..o.points.len() {
                        if o.is(i, paint, place) && o.bends[i] != Bend::Smooth {
                            let d = len(less(last, o.points[i]));
                            if best.is_none_or(|b| d < b.0) {
                                best = Some((d, i));
                            }
                        }
                    }
                    best.map(|b| Spot::on(o, b.1))
                });
                let spot = corner.unwrap_or_else(|| choose(o, |paint, place| near(o, last, paint, place)));
                self.finish(l, how, spot, o)
            }
            Seams::Chosen(layers) => {
                let Some(some) = layers.get(layer).filter(|l| !l.is_empty()) else { return nowhere() };
                if let ([a, b], 2 | 3) = (&some[..], self.counts[layer]) {
                    if a.outline.hole != b.outline.hole {
                        let c = if a.outline.hole { b } else { a };
                        return self.finish(l, how, c.spot, &c.outline);
                    }
                }
                let c = &some[closest(&own(), some.iter().map(|c| c.frame)).0];
                self.finish(l, how, c.spot, &c.outline)
            }
        }
    }
    /// `finalize_seam_position`
    fn finish(&self, l: &Loop, how: &ScarfHow, mut spot: Spot, o: &Outline) -> Seam {
        if o.points.is_empty() {
            return Seam::At(l.paths.first().and_then(|p| p.first()).copied().unwrap_or(Pt::new(0, 0)));
        }
        let inner = l.role == role::PERIMETER;
        let mut whole = Shape::default();
        whole.push(&l.paths.concat());
        let lines = Fine::new(outlines(&whole));
        let (mut to, mut before_to) = onto(&spot, o, &lines);
        let outline: Vec<Pt> = o.points.iter().map(|p| scaled(*p)).collect();
        let each = l.paths.iter().flat_map(|p| p.windows(2));
        let turn = |w: &[Pt]| w[0].x as f64 * w[1].y as f64 - w[0].y as f64 * w[1].x as f64;
        let area = each.fold(0.0, |a, w| a + turn(w)) * 0.5;
        let ahead = l.flipped == ((clipper::area(&outline) < 0.0) == (area < 0.0));
        let value = o.worth(spot.from).max(o.worth(spot.to));
        let step = |spot: &Spot, by: f64, ahead: bool| shifted(spot, o, by, ahead, value);
        if self.staggered && inner {
            let depth = len(less(to, spot.at)) - l.width as f64 / 2.0;
            if let Some(s) = step(&Spot { at: to, ..spot }, depth, ahead) {
                spot = s;
                (to, before_to) = onto(&spot, o, &lines);
            }
        }
        let smooth = spot.from != spot.to || o.bends[spot.from] == Bend::Smooth;
        let over = [spot.from, spot.to].iter().any(|i| o.places[*i] == Place::Overhang);
        let scarf = (how.place == 2 || how.place == 1 && !o.hole)
            && o.layer != 0
            && (how.only_smooth == 0 || smooth)
            && how.length > f64::EPSILON
            && !(self.thick_bridges && over);
        let plain = Seam::At(scaled(to));
        if !scarf {
            return plain;
        }
        const FAR: f64 = 5.0;
        let by = if how.whole_loop != 0 { 0.0 } else { how.length };
        let Some(start) = step(&spot, by, ahead) else { return plain };
        if !inner {
            let from = onto(&start, o, &lines).0;
            if len(less(from, start.at)) > FAR {
                return plain;
            }
            return Seam::Scarf { from: scaled(from), to: scaled(to), before_to };
        }
        let mut end = start;
        if how.outer_first != 0 {
            match step(&spot, by, !ahead) {
                Some(s) => end = s,
                None => return Seam::At(scaled(spot.at)),
            }
        }
        if how.inner == 0 {
            return Seam::At(scaled(end.at));
        }
        let Some(start) = step(&end, by, ahead) else { return Seam::At(scaled(end.at)) };
        let from = onto(&start, o, &lines).0;
        if len(less(from, start.at)) > FAR {
            return plain;
        }
        let (at, before_to) = onto(&end, o, &lines);
        if len(less(at, end.at)) > FAR {
            return plain;
        }
        Seam::Scarf { from: scaled(from), to: scaled(at), before_to }
    }
}
/// `project_to_extrusion_loop`: where on the loop a spot is, and on which of its lines
fn onto(spot: &Spot, o: &Outline, lines: &Fine) -> (V2, usize) {
    // `get_normal`
    let right = |v: V2| unit((v.1, -v.0));
    let p = &o.points;
    let normal = if spot.from != spot.to {
        right(less(p[spot.to], p[spot.from]))
    } else if let Some((a, b)) = arms(p, spot.from, 0.1) {
        let (a, b) = (right(less(p[spot.from], p[a])), right(less(p[b], p[spot.from])));
        unit((a.0 + b.0, a.1 + b.1))
    } else {
        (0.0, 0.0)
    };
    let depth = lines.near(spot.at).0;
    let (_, at, i) = lines.near((spot.at.0 - normal.0 * depth, spot.at.1 - normal.1 * depth));
    (at, i)
}
/// `offset_along_perimeter`: goes on along an outline, but not to where a seam would be worse than `value`
fn shifted(spot: &Spot, o: &Outline, by: f64, ahead: bool, value: u8) -> Option<Spot> {
    let p = &o.points;
    let (a, b) = (p[spot.from], p[spot.to]);
    let mut far = if ahead { len(less(b, spot.at)) } else { len(less(spot.at, a)) };
    if far >= by {
        let way = unit(less(b, a));
        let at = if ahead { along(spot.at, by, way) } else { (spot.at.0 - by * way.0, spot.at.1 - by * way.1) };
        return Some(Spot { at, ..*spot });
    }
    let mut out = None;
    let mut skip = ahead;
    let mut go = |i: usize| {
        if std::mem::take(&mut skip) {
            return false;
        }
        let last = if ahead { o.before(i) } else { o.after(i) };
        if o.worth(i) < value && (o.paints[i] == Paint::Blocked || o.places[i] == Place::Overhang) {
            out = Some(Spot::on(o, last));
            return true;
        }
        let edge = less(p[i], p[last]);
        let l = len(edge);
        if far + l > by {
            let at = along(p[last], by - far, unit(edge));
            out = Some(if ahead { Spot { from: last, to: i, at } } else { Spot { from: i, to: last, at } });
            return true;
        }
        far += l;
        false
    };
    if ahead {
        forward(spot.to, p.len(), &mut go);
    } else {
        backward(spot.from, p.len(), &mut go);
    }
    out
}

/// Makes a body that is painted on into something to look things up in
pub fn paint(bodies: Vec<crate::sight::Body>) -> Option<Faces> {
    let mut all = crate::sight::Body::default();
    bodies.iter().for_each(|b| all.add(b));
    (!all.faces.is_empty()).then(|| Faces::new(all))
}
