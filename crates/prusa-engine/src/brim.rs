//! Lines around what is printed, on the first layer: brims (`make_brim`) and skirts (`Print::_make_skirt`)

use crate::clipper::{Clipper, Fill, Kind, Op, Outlines, Pt};
use crate::edges::Grid;
use crate::geo::whole32;
use crate::grow::Bounds;
use crate::offset::{Corner, End};
use crate::ops::{douglas_peucker, Islands};
use crate::order;
use crate::par;
use crate::perimeters::hull;
use crate::plastic::{chain, gap2, How, Path, Plastic};
use crate::rows::scale;
use crate::surfaces::with;
use crate::walls::{Shape, Tools};

/// `SCALED_EPSILON`
const NEAR: f64 = 1e-4 / 0.000001;

/// `BrimType`
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Where {
    None,
    Outside,
    Inside,
    Both,
}
impl Where {
    pub fn of(v: i32) -> Where {
        [Where::None, Where::Outside, Where::Inside, Where::Both][v.clamp(0, 3) as usize]
    }
    fn outside(self) -> bool {
        matches!(self, Where::Outside | Where::Both)
    }
}
pub struct Object {
    pub place: Where,
    /// How wide the brim is, and how far away from the object, in mm
    pub width: f64,
    pub apart: f64,
    /// Whether it gets one, also outside
    pub some: bool,
    /// Where each copy is
    pub at: Vec<Pt>,
    /// What it has on the first layer
    pub layer: Islands,
}
pub struct Brim {
    /// How far apart its lines are: in mm, and in nm
    pub spacing: f32,
    pub spacing_nm: i32,
    pub resolution: f64,
    /// The innermost and the outermost line of the skirt, and how far apart its lines are, if it can be in the way
    pub skirt: Option<([Vec<Pt>; 2], f32)>,
}
#[derive(Default)]
pub struct Lines {
    pub lines: Shape,
    /// Which of them are rings
    pub rings: Vec<u8>,
    /// Where the brim is
    pub area: Shape,
}

/// The first layer of an object, from what each of its regions has there: `get_print_object_bottom_layer_expolygons`
pub fn bottom(regions: &[Shape]) -> Islands {
    let mut all = Islands::default();
    with(|t| {
        for r in regions {
            let raw = t.each_offset(r, NEAR as f32, true);
            let wide = t.fill(&raw, Fill::NonZero);
            all.append(&t.shrink_ex(&wide, -NEAR as f32));
        }
    });
    all
}
fn one(p: &[Pt]) -> Shape {
    let mut s = Shape::default();
    s.push(p);
    s
}
fn join(a: &mut Shape, b: &Shape) {
    b.iter().for_each(|p| a.push(p));
}
fn shifted(p: &[Pt], by: Pt) -> Vec<Pt> {
    p.iter().map(|p| Pt::new(p.x.wrapping_add(by.x), p.y.wrapping_add(by.y))).collect()
}
fn join_at(a: &mut Shape, b: &Shape, at: Pt) {
    b.iter().for_each(|p| a.push(&shifted(p, at)));
}
fn append_at(a: &mut Islands, b: &Islands, at: Pt) {
    b.shape.iter().zip(&b.hole).for_each(|(p, h)| a.push(&shifted(p, at), *h));
}
/// `Polygon::douglas_peucker`
fn simple(s: &Shape, tolerance: f64) -> Shape {
    let mut out = Shape::default();
    for p in s.iter() {
        let mut p = p.to_vec();
        p.push(p[0]);
        let mut p = douglas_peucker(&p, tolerance);
        p.pop();
        out.push(&p);
    }
    out
}
fn nm(v: f64) -> f32 {
    scale(v) as f32
}

/// The outlines of all copies, with the number of each, from 1, for a height, and what `fill` makes of those where they cross
fn tree(all: &Shape, fill: impl Fn([i32; 4]) -> i32 + 'static) -> Outlines<i32> {
    let mut c = Clipper::<i32>::new();
    c.fill = Some(Box::new(move |_, e, at| at.z = fill(e.map(|p| p.z))));
    for (i, p) in all.iter().enumerate() {
        let p: Vec<_> = p.iter().map(|p| p.at(i as i32 + 1)).collect();
        c.add_path(&p, Kind::Subject, true);
    }
    let mut found = Outlines::default();
    c.execute_tree(Op::Union, Fill::EvenOdd, Fill::EvenOdd, &mut found);
    found
}
/// `get_top_level_objects_with_brim`: those that are not within others
fn outermost(all: &[Object]) -> Vec<usize> {
    let (mut islands, mut of) = (Shape::default(), vec![]);
    for (k, o) in all.iter().enumerate() {
        for at in &o.at {
            for r in o.layer.each() {
                islands.push(&shifted(o.layer.shape.get(r.start), *at));
                of.push(k);
            }
        }
    }
    let mut out: Vec<usize> = vec![];
    for (h, p) in tree(&islands, |z| z.into_iter().max().unwrap_or(0)).iter() {
        if h.parent == -1 {
            for p in p.iter().filter(|p| p.z != 0) {
                let k = of[p.z as usize - 1];
                if !out.contains(&k) {
                    out.push(k);
                }
            }
        }
    }
    out
}
/// `has_polygons_nothing_inside`: for each outline of all copies whether there is nothing within it
fn empty(all: &[Object]) -> Vec<bool> {
    let mut islands = Shape::default();
    for o in all {
        o.at.iter().for_each(|at| join_at(&mut islands, &o.layer.shape, *at));
    }
    let mut out = vec![false; islands.ends.len()];
    let found = tree(&islands, |_| 0);
    let mut has = vec![false; found.heads.len()];
    found.heads.iter().filter(|h| h.parent >= 0).for_each(|h| has[h.parent as usize] = true);
    for ((_, p), has) in found.iter().zip(has) {
        if let (false, Some(z)) = (has, p.first().map(|p| p.z)) {
            if z != 0 && p.iter().all(|p| p.z == z) {
                out[z as usize - 1] = true;
            }
        }
    }
    out
}

/// What each object does to the area of the brim
struct Around {
    apart: f32,
    width: f32,
    top: bool,
}
fn around(all: &[Object], top: &[usize]) -> Vec<Around> {
    let of = |(k, o): (usize, &Object)| Around { apart: nm(o.apart), width: nm(o.width), top: top.contains(&k) };
    all.iter().enumerate().map(of).collect()
}
impl Tools {
    /// Between two distances from an outline
    fn ring(&mut self, p: &[Pt], a: &Around) -> Islands {
        let p = one(p);
        let (far, near) = (self.each_offset(&p, a.width + a.apart, true), self.each_offset(&p, a.apart, true));
        self.cut_ex(Op::Difference, &far, &near, Fill::NonZero)
    }
    /// The way around an outline, without its holes, where another brim must not be
    fn free(&mut self, p: &[Pt], holes: &Shape, by: f32) -> Islands {
        let wide = self.each_offset(&one(p), by, true);
        self.cut_ex(Op::Difference, &wide, holes, Fill::NonZero)
    }
}
/// The holes of an island, turned to go the same way as outlines
fn holes(s: &Islands, r: &std::ops::Range<usize>) -> Shape {
    let mut out = Shape::default();
    for k in r.clone().skip(1) {
        let mut p = s.shape.get(k).to_vec();
        p.reverse();
        out.push(&p);
    }
    out
}
/// `top_level_outer_brim_area`
fn outside(t: &mut Tools, all: &[Object], top: &[usize], by: f32) -> Islands {
    let (mut brim, mut none) = (Islands::default(), Islands::default());
    for (o, a) in all.iter().zip(around(all, top)) {
        let (mut own, mut not) = (Islands::default(), Islands::default());
        for r in o.layer.each() {
            let outline = o.layer.shape.get(r.start);
            if o.place.outside() && a.top {
                own.append(&t.ring(outline, &a));
            }
            let holes = holes(&o.layer, &r);
            if matches!(o.place, Where::Outside | Where::None) {
                not.append(&t.shrink_ex(&holes, -by));
            }
            if matches!(o.place, Where::Inside | Where::None) {
                not.append(&t.free(outline, &holes, by));
            }
            if o.place != Where::None {
                let mut p = Islands::default();
                p.push(outline, 0);
                let raw = t.offset_islands(&p, a.apart);
                not.append(&t.union_tree(&raw, Fill::EvenOdd));
            }
            not.push(outline, 0);
        }
        for at in &o.at {
            append_at(&mut brim, &own, *at);
            append_at(&mut none, &not, *at);
        }
    }
    t.cut_ex(Op::Difference, &brim.shape, &none.shape, Fill::NonZero)
}
/// `inner_brim_area`: the areas, and for those that have nothing within them how many lines go in at most
fn inside(t: &mut Tools, all: &[Object], top: &[usize], b: &Brim) -> Vec<(Islands, Option<usize>)> {
    let by = b.spacing_nm as f32;
    let empty = empty(all);
    let mut out: Vec<(Islands, Option<usize>)> = vec![];
    let (mut brim, mut none) = (Islands::default(), Islands::default());
    let (mut all_holes, mut innermost) = (Shape::default(), Shape::default());
    let mut at = 0;
    for (o, a) in all.iter().zip(around(all, top)) {
        let (mut inner, mut own, mut not) = (Islands::default(), Islands::default(), Islands::default());
        let mut own_holes = Shape::default();
        for r in o.layer.each() {
            let outline = o.layer.shape.get(r.start);
            if o.place.outside() {
                if a.top {
                    not.append(&o.layer.some(r.clone()));
                } else {
                    own.append(&t.ring(outline, &a));
                }
            }
            let holes = holes(&o.layer, &r);
            for _ in &o.at {
                at += 1;
                if matches!(o.place, Where::Inside | Where::Both) {
                    for (k, h) in holes.iter().enumerate() {
                        let h = one(h);
                        let near = t.shrink_ex(&h, -a.apart);
                        // With several copies these are not always the same outlines, just as in the original.
                        if empty.get(at + k).copied().unwrap_or(false) {
                            inner.append(&near);
                        } else {
                            let far = t.shrink_ex(&h, -(a.width + a.apart));
                            own.append(&t.cut_ex(Op::Difference, &near.shape, &far.shape, Fill::NonZero));
                        }
                    }
                }
                at += holes.ends.len();
            }
            if matches!(o.place, Where::Inside | Where::None) {
                not.append(&t.free(outline, &holes, by));
            }
            if matches!(o.place, Where::Outside | Where::None) {
                let less = t.shrink_ex(&holes, -by);
                not.append(&t.cut_ex(Op::Difference, &one(outline), &less.shape, Fill::NonZero));
            }
            join(&mut own_holes, &holes);
        }
        not.append(&t.offset_ex(&o.layer, a.apart));
        let mut all_inner = Islands::default();
        for at in &o.at {
            append_at(&mut all_inner, &inner, *at);
            append_at(&mut brim, &own, *at);
            append_at(&mut none, &not, *at);
            join_at(&mut all_holes, &own_holes, *at);
        }
        if !all_inner.is_empty() {
            join(&mut innermost, &all_inner.shape);
            out.push((all_inner, Some((o.width / b.spacing as f64).floor() as usize)));
        }
    }
    let rest = t.cut_ex(Op::Intersection, &brim.shape, &all_holes, Fill::NonZero);
    let rest = t.cut_ex(Op::Difference, &rest.shape, &none.shape, Fill::NonZero);
    out.push((t.cut_ex(Op::Difference, &rest.shape, &innermost, Fill::NonZero), None));
    out
}

/// `union_pt_chained_outside_in`: outlines within others come after them.
fn outside_in(t: &mut Tools, s: &Shape) -> Shape {
    t.clipper.clear();
    s.iter().for_each(|p| {
        t.clipper.add_path(p, Kind::Subject, true);
    });
    t.clipper.execute_tree(Op::Union, Fill::EvenOdd, Fill::EvenOdd, &mut t.out);
    let all = Shape::of(&t.out);
    let mut within = vec![vec![]; t.out.heads.len() + 1];
    t.out.heads.iter().enumerate().for_each(|(k, h)| within[(h.parent + 1) as usize].push(k));
    let mut out = Shape::default();
    let mut todo = vec![];
    let put = |k: usize, hole: bool, todo: &mut Vec<(usize, bool)>| {
        let first: Vec<Pt> = within[k].iter().map(|k| all.get(*k)[0]).collect();
        todo.extend(order::points(&first, None).into_iter().rev().map(|i| (within[k][i as usize], hole)));
    };
    put(0, false, &mut todo);
    while let Some((k, hole)) = todo.pop() {
        let at = out.points.len();
        out.push(all.get(k));
        if hole {
            out.points[at..].reverse();
        }
        put(k + 1, !hole, &mut todo);
    }
    out
}
fn closed(p: &[Pt]) -> bool {
    p[0] == p[p.len() - 1]
}
fn cross_of(a: Pt, b: Pt, c: Pt) -> i64 {
    let v = |a: Pt, b: Pt| (b.x.wrapping_sub(a.x) as i64, b.y.wrapping_sub(a.y) as i64);
    let (v, w) = (v(a, b), v(a, c));
    v.0 * w.1 - v.1 * w.0
}
/// `Geometry::segments_intersect`
pub fn cross([a, b]: [Pt; 2], [c, d]: [Pt; 2]) -> bool {
    let sides = |a: Pt, b: Pt, c: Pt, d: Pt| (cross_of(a, b, c).signum(), cross_of(a, b, d).signum());
    let (s, u) = (sides(a, b, c, d), sides(c, d, a, b));
    let (one, two) = (s.0 * s.1, u.0 * u.1);
    if one > 0 || two > 0 {
        return false;
    }
    if one != 0 || two != 0 {
        return true;
    }
    if s != (0, 0) {
        return false;
    }
    let wide = b.x.wrapping_sub(a.x).wrapping_abs() > b.y.wrapping_sub(a.y).wrapping_abs();
    let along = |p: Pt| if wide { p.x } else { p.y };
    let (i, j) = (along(a).min(along(b)), along(a).max(along(b)));
    let (k, l) = (along(c).min(along(d)), along(c).max(along(d)));
    k >= i && k <= j || i >= k && i <= l
}
/// `connect_brim_lines`: joins lines with the next ones where that is not far, and nothing is in between
fn connected(lines: Shape, area: &Shape, most: f32) -> Vec<Vec<Pt>> {
    if lines.ends.is_empty() {
        return vec![];
    }
    // First come lines, and then rings.
    let (mut all, mut rings) = (Shape::default(), Shape::default());
    for l in lines.iter().filter(|l| l.len() > 1) {
        if closed(l) {
            rings.push(&l[..l.len() - 1]);
        } else {
            all.push(l);
        }
    }
    let open = all.ends.len();
    join(&mut all, &rings);
    area.iter().filter(|p| p.len() > 1).for_each(|p| all.push(p));
    let grid = Grid::with_lines(
        &all,
        open,
        Bounds::of(lines.points.iter().chain(&area.points)).wider(NEAR),
        whole32(scale(10.0)),
    );
    let free = |a: Pt, b: Pt| {
        let (x, y) = (b.x.wrapping_sub(a.x) as f64, b.y.wrapping_sub(a.y) as f64);
        let far = (x * x + y * y).sqrt();
        let (x, y) = if far > 0.0 { (x / far, y / far) } else { (x, y) };
        let by = Pt::new(whole32(-NEAR * x), whole32(-NEAR * y));
        let a = Pt::new(a.x.wrapping_sub(by.x), a.y.wrapping_sub(by.y));
        let b = Pt::new(b.x.wrapping_add(by.x), b.y.wrapping_add(by.y));
        let mut free = true;
        grid.along(a, b, |cell| {
            free = free
                && grid.cell(cell).iter().all(|&(i, j)| {
                    let p = all.get(i as usize);
                    !cross([p[j as usize], p[(j as usize + 1) % p.len()]], [a, b])
                });
        });
        free
    };
    let most = (most * most) as f64;
    let mut out: Vec<Vec<Pt>> = vec![];
    for next in lines.iter() {
        if let Some(l) = out.last_mut().filter(|l| !closed(l) && !closed(next)) {
            let end = l[l.len() - 1];
            if gap2(end, next[0]) <= most && free(end, next[0]) {
                l.extend(next);
                continue;
            }
        }
        out.push(next.to_vec());
    }
    out
}

pub fn brim(all: &[Object], b: &Brim) -> Lines {
    let top = outermost(all);
    let spacing = b.spacing_nm as f32;
    let widest =
        all.iter().fold(0.0, |w: f64, o| if o.place != Where::None && w < o.width { o.width } else { w }) as f32;
    let (area, loops, inner) = with(|t| {
        t.corner = Corner::Square;
        // `top_level_outer_brim_islands`
        let mut islands = Shape::default();
        for o in top.iter().map(|k| &all[*k]).filter(|o| o.some) {
            let mut own = Shape::default();
            for r in o.layer.each() {
                let wide = t.each_offset(&one(o.layer.shape.get(r.start)), nm(o.apart), true);
                join(&mut own, &simple(&wide, b.resolution));
            }
            o.at.iter().for_each(|at| join_at(&mut islands, &own, *at));
        }
        let area = outside(t, all, &top, spacing);
        let mut loops = Shape::default();
        for _ in 0..(widest / b.spacing).floor() as usize {
            let wide = t.offset(&islands, spacing);
            islands = simple(&wide, b.resolution);
            t.corner = Corner::Miter;
            join(&mut loops, &t.offset(&islands, -(0.5 * spacing)));
            t.corner = Corner::Square;
        }
        let inner = inside(t, all, &top, b);
        t.corner = Corner::Miter;
        (area, outside_in(t, &loops), inner)
    });
    let parts = par::map(loops.ends.len(), |k| {
        let mut l = loops.get(k).to_vec();
        l.push(l[0]);
        order::lines(&with(|t| t.cut_open(Op::Intersection, &one(&l), &area.shape)))
    });
    let mut lines = Shape::default();
    for l in parts.iter().flat_map(Shape::iter) {
        let turned = lines
            .points
            .last()
            .is_some_and(|&end| !closed(l) && gap2(l[l.len() - 1], end).sqrt() < gap2(l[0], end).sqrt());
        let at = lines.points.len();
        lines.push(l);
        if turned {
            lines.points[at..].reverse();
        }
    }
    let wide = with(|t| t.offset_islands(&area, NEAR as f32));
    let lines = connected(lines, &wide, spacing * 2.0);

    let mut out = Lines { area: area.shape, ..Lines::default() };
    match &b.skirt {
        Some((skirt, wide)) => beside(&lines, skirt, *wide, &mut out),
        None => {
            for l in lines.iter().filter(|l| l.len() >= 2) {
                out.lines.push(l);
                out.rings.push(closed(l) as u8);
            }
        }
    }

    // `make_inner_brim`
    let parts = par::map(inner.len(), |k| {
        with(|t| {
            t.corner = Corner::Square;
            let (area, count) = &inner[k];
            let mut own = Shape::default();
            let mut left = t.offset_ex(area, -0.5 * spacing);
            let mut i = 0;
            while count.map_or(!left.is_empty(), |n| i < n) {
                left.shape = simple(&left.shape, b.resolution);
                join(&mut own, &left.shape);
                left = t.offset_ex(&left, -spacing);
                i += 1;
            }
            t.corner = Corner::Miter;
            own
        })
    });
    let mut loops = Shape::default();
    parts.iter().for_each(|p| join(&mut loops, p));
    let loops = with(|t| outside_in(t, &loops));
    for k in (0..loops.ends.len()).rev() {
        let p = loops.get(k);
        if p.len() >= 3 {
            out.lines.points.extend(p);
            out.lines.push(&p[..1]);
            out.rings.push(1);
        }
    }
    out
}

/// Lines without what is on the skirt. A ring that is cut open becomes several lines, which are put in order.
fn beside(lines: &[Vec<Pt>], skirt: &[Vec<Pt>; 2], spacing: f32, out: &mut Lines) {
    let by = nm(spacing as f64) / 2.0;
    let ring = with(|t| {
        let (inner, outer) = (rounded(t, &skirt[0], -by), rounded(t, &skirt[1], by));
        t.cut(Op::Difference, &outer, &inner, Fill::NonZero)
    });
    let mut c = Clipper::<i32>::new();
    c.fill = Some(Box::new(|_, e, at| at.z = e.iter().map(|p| p.z).max().unwrap_or(0)));
    for (i, l) in lines.iter().enumerate() {
        let l: Vec<_> = l.iter().map(|p| p.at(i as i32 + 1)).collect();
        c.add_path(&l, Kind::Subject, false);
    }
    for p in ring.iter() {
        let p: Vec<_> = p.iter().map(|p| p.at(0)).collect();
        c.add_path(&p, Kind::Clip, true);
    }
    let mut found = Outlines::default();
    c.execute_tree(Op::Difference, Fill::NonZero, Fill::NonZero, &mut found);
    let of = |p: &[crate::clipper::Pz]| p.iter().find(|p| p.z > 0).map_or(0, |p| p.z);
    let mut all: Vec<(i32, Vec<Pt>)> =
        found.iter().map(|(_, p)| (of(p), p.iter().map(|p| p.flat()).collect())).collect();
    all.sort_by_key(|p| p.0);
    let mut last = Pt::new(0, 0);
    for same in all.chunk_by(|a, b| a.0 == b.0) {
        if let [(_, p)] = same {
            if p.len() > 3 && closed(p) {
                out.lines.push(p);
                out.rings.push(1);
                last = p[0];
                continue;
            }
        }
        let how = How { volume: 0.0, width: 0.0, height: 0.0, role: 0, crossing: 0, wall: -1 };
        let parts: Vec<Plastic> =
            same.iter().map(|(_, p)| Plastic::Path(Path { points: p.clone(), how }, true)).collect();
        for (k, turned) in chain(&parts, last) {
            let mut p = same[k as usize].1.clone();
            if turned {
                p.reverse();
            }
            out.lines.push(&p);
            out.rings.push(0);
        }
        last = out.lines.points.last().copied().unwrap_or(last);
    }
}
/// `offset` with round corners that are a tenth of a millimetre off at most
pub fn rounded(t: &mut Tools, p: &[Pt], by: f32) -> Shape {
    let forward = crate::clipper::area(p) >= 0.0;
    let delta = if forward { by } else { -by } as f64;
    t.widen(p, Corner::Round, End::Polygon, delta, nm(0.1) as f64, (by as f64 * 0.005).abs());
    let mut s = Shape::default();
    for (_, p) in t.out.iter() {
        let at = s.points.len();
        s.push(p);
        if !forward {
            s.points[at..].reverse();
        }
    }
    s
}

pub struct Skirt<'a> {
    pub count: usize,
    pub apart: f64,
    pub spacing: f32,
    /// How long it has to be for each nozzle, in mm of filament
    pub least: f64,
    /// How much filament each nozzle takes for a mm
    pub flow: &'a [f64],
}
/// The rings around some points, from the outermost one, and the outline of all of them
pub fn skirt(points: &[Pt], s: &Skirt) -> (Shape, Shape) {
    let hull = hull(&Shape { points: points.to_vec(), ..one(points) });
    let hull = if hull.ends.is_empty() { &[][..] } else { hull.get(0) };
    let mut far = scale(s.apart - s.spacing as f64 / 2.0) as f32;
    let wide = nm(s.spacing as f64);
    let mut rings: Vec<Vec<Pt>> = vec![];
    let (mut i, mut nozzle) = (s.count, 0);
    let mut done = vec![0.0; s.flow.len()];
    while i > 0 {
        far += wide;
        let ring = with(|t| {
            let raw = rounded(t, hull, far);
            // `simplify_polygons`
            let mut few = Shape::default();
            for p in raw.iter() {
                let mut p = p.to_vec();
                p.push(p[0]);
                let mut p = douglas_peucker(&p, scale(0.05));
                if p.len() > 3 {
                    p.pop();
                    few.push(&p);
                }
            }
            t.clipper.clear();
            few.iter().for_each(|p| {
                t.clipper.add_path(p, Kind::Subject, true);
            });
            t.clipper.strict = true;
            t.clipper.execute(Op::Union, Fill::NonZero, Fill::NonZero, &mut t.out);
            Shape::of(&t.out)
        });
        if ring.ends.is_empty() {
            break;
        }
        let ring = ring.get(0);
        if s.least > 0.0 {
            let long = |a: Pt, b: Pt| gap2(a, b).sqrt();
            let first = if ring.len() > 1 { long(ring[ring.len() - 1], ring[0]) } else { 0.0 };
            let length = ring.windows(2).fold(first, |l, w| l + long(w[1], w[0]));
            done[nozzle] += length * 0.000001 * s.flow[nozzle];
            if done[nozzle] < s.least {
                i += (i == 1) as usize;
            } else if nozzle + 1 < s.flow.len() {
                nozzle += 1;
            }
        }
        rings.push(ring.to_vec());
        i -= 1;
    }
    let mut out = Shape::default();
    rings.iter().rev().for_each(|r| out.push(r));
    (out, with(|t| rounded(t, hull, far + 0.5 * wide)))
}
