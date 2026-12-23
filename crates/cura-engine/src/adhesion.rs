//! What goes around and under the first layer: CuraEngine's `SkirtBrim`, `Raft` and the draft shield, step for step.

use crate::areas::{border, Layer};
use crate::cfg::Cfg;
use crate::dump;
use crate::geo::*;
use crate::support::{cut_loose, rings, Ends, Loose, SupportLayer, SupportPart};

#[derive(Default)]
pub struct Adhesion {
    /// The lines of a skirt or brim, by how far out they are
    pub skirt: Vec<Vec<Loose>>,
    /// Lines on the bed that hold supports to it
    pub support_brim: Vec<Loose>,
    /// Base, middle and top
    pub raft: [Shape; 3],
    /// A wall around the print
    pub shield: Shape,
}

/// Lines shorter than this are left out of a brim.
const LEAST: C = 3000;

/// How many layers the draft shield is high
pub fn shield_layers(c: &Cfg, n: usize) -> usize {
    if !c.draft_shield_enabled {
        return 0;
    }
    if c.draft_shield_height_limitation == "limited" {
        return ((c.draft_shield_height - c.layer_height_0) / c.layer_height + 1).max(0) as usize;
    }
    n
}

/// `processDraftShield`
fn shield(all: &[Shape], supports: &[SupportLayer], c: &Cfg) -> Shape {
    let n = shield_layers(c, all.len()).min(all.len());
    if n == 0 {
        return Shape::new();
    }
    let mut s = Shape::new();
    for i in (0..n).step_by((500 / c.layer_height + 1) as usize) {
        s = s.union(&outlines(all, supports, i, true));
    }
    let max = Simplify {
        resolution: c.meshfix_maximum_resolution.max(0),
        deviation: c.meshfix_maximum_deviation,
        area_deviation: 0,
    };
    convex(&s).offset(c.draft_shield_dist).simplify(&max)
}

/// `getLayerOutlines` with supports
fn outlines(all: &[Shape], supports: &[SupportLayer], i: usize, base: bool) -> Shape {
    let mut s = all[i].clone();
    s.push_all(&supports[i].outlines(base));
    s
}

/// `makeConvex`
pub fn convex(s: &Shape) -> Shape {
    if s.is_empty() {
        return Shape::new();
    }
    let mut points: Vec<Pt> = s.iter().flatten().copied().collect();
    points.sort_by_key(|p| (p.x, p.y));
    let mut hull: Vec<Pt> = vec![];
    for _ in 0..2 {
        hull.push(points[0]);
        for w in points.windows(2) {
            let (here, after) = (w[0], w[1]);
            if left_of(here, hull[hull.len() - 1], after) < 0 {
                while hull.len() >= 2 {
                    let (last, before) = (hull[hull.len() - 1], hull[hull.len() - 2]);
                    if left_of(last, before, here) >= 0 || left_of(last, before, hull[0]) > 0 {
                        hull.pop();
                    } else {
                        break;
                    }
                }
                hull.push(here);
            }
        }
        let end = points[points.len() - 1];
        while hull.len() >= 2 && left_of(hull[hull.len() - 1], hull[hull.len() - 2], end) >= 0 {
            hull.pop();
        }
        points.reverse();
    }
    Shape(vec![hull])
}

/// `processDraftShield` and `processPlatformAdhesion`. May take a bite out of the supports on the bed.
pub fn generate(layers: &[Vec<Layer>], all: &[Shape], supports: &mut [SupportLayer], c: &Cfg) -> Adhesion {
    let mut out = Adhesion { shield: shield(all, supports, c), ..Default::default() };
    if all.is_empty() || (all[0].is_empty() && supports[0].is_empty()) {
        return out;
    }
    if c.adhesion_type == "raft" {
        out.raft = raft(all, supports, c, &out.shield);
        out.raft.iter().for_each(|s| dump::shape("raft", 0, s));
        return out;
    }
    if c.adhesion_type != "none" {
        Around::new(c, all).generate(layers, supports, &mut out);
    }
    support_brim(all, supports, c, &mut out);
    for (i, l) in out.skirt.iter().enumerate() {
        l.iter().for_each(|l| dump::text_line("skirt", i, &l.p));
    }
    out.support_brim.iter().for_each(|l| dump::text_line("supbrim", 0, &l.p));
    out
}

/// `SkirtBrim` for one nozzle
struct Around<'a> {
    c: &'a Cfg,
    all: &'a [Shape],
    skirt: bool,
    outside: bool,
    inside: bool,
    width: C,
    count: i64,
    gap: C,
    covered: Shape,
    allowed: Shape,
    simplify: Simplify,
}

/// What the first line keeps a distance from, and what it touches
struct Start {
    gapped: Shape,
    touching: Shape,
}

const ROUND: Join = Join::Round;

impl Around<'_> {
    fn new<'a>(c: &'a Cfg, all: &'a [Shape]) -> Around<'a> {
        let skirt = c.adhesion_type == "skirt";
        Around {
            c,
            all,
            skirt,
            outside: skirt || c.brim_location != "inside",
            inside: !skirt && c.brim_location != "outside",
            width: (c.skirt_brim_line_width as f64 * c.initial_layer_line_width_factor) as C,
            count: if skirt { c.skirt_line_count } else { c.brim_line_count },
            gap: if skirt { c.skirt_gap } else { c.brim_gap },
            covered: Shape::new(),
            allowed: Shape::new(),
            simplify: c.simplify(),
        }
    }

    fn generate(mut self, layers: &[Vec<Layer>], supports: &mut [SupportLayer], out: &mut Adhesion) {
        let start = self.start(layers, supports, &out.shield);
        self.allowed = self.allow(&start, supports);
        self.covered = outlines(self.all, supports, 0, false);
        if self.skirt {
            self.covered = convex(&self.covered);
        }
        let mut length = 0;
        let mut count = if start.gapped.is_empty() && start.touching.is_empty() { 0 } else { self.count };
        let mut k = 0;
        while k < count {
            let edge = if k == 0 {
                let d = self.width / 2;
                self.edges(&start.gapped, d + self.gap, &start.touching, d)
            } else {
                next(&out.skirt[k as usize - 1], self.width)
            };
            let (lines, added) = self.line(edge);
            out.skirt.push(lines);
            length += added;
            k += 1;
            // More lines until there is enough to get the nozzle going
            if k == count && added > 0 && length < self.c.skirt_brim_minimal_length {
                count += 1;
            }
        }
        self.shield_brim(supports, out);
        self.covered = outside(&self.covered);
        self.allowed = self.allowed.difference(&self.covered);
        let mut first = true;
        while length < self.c.skirt_brim_minimal_length {
            let edge = if first {
                let covered = self.covered.clone();
                self.edges(&Shape::new(), 0, &covered, self.width / 2)
            } else {
                next(&out.skirt[out.skirt.len() - 1], self.width)
            };
            let (lines, added) = self.line(edge);
            out.skirt.push(lines);
            if added == 0 {
                break;
            }
            length += added;
            first = false;
        }
        let plain = self.c.simplify_plain();
        for l in out.skirt.iter_mut().flatten() {
            l.p = plain.run(&l.p, l.ends == Ends::Shut).unwrap_or_default();
        }
        out.skirt.iter_mut().for_each(|l| l.retain(|l| !l.p.is_empty()));
    }

    /// The outlines moved out, and holes in
    fn edges(&self, gapped: &Shape, d: C, touching: &Shape, e: C) -> Shape {
        let mut s = Shape::new();
        for (p, d) in gapped.iter().map(|p| (p, d)).chain(touching.iter().map(|p| (p, e))) {
            let a = area(p);
            if a > 0.0 && self.outside {
                s.push_all(&offset_poly(p, d, ROUND));
            } else if a < 0.0 && self.inside {
                s.push_all(&offset_poly(p, -d, ROUND));
            }
        }
        s
    }

    /// `generateOffset`: the parts of a line that have room, and how long they are together
    fn line(&mut self, edge: Shape) -> (Vec<Loose>, C) {
        let edge = edge.simplify(&self.simplify);
        let shut: Vec<Poly> = edge.0.into_iter().map(|p| p.iter().chain(&p[..1]).copied().collect()).collect();
        let lines = self.allowed.cut_lines(&shut, true);
        let long: C = lines.iter().map(|l| length(l, false)).sum();
        let covered = offset_lines(&lines, self.width / 2 + 10, ROUND);
        let (open, closed) = stitch_lines(&lines, self.width, 10);
        let open = open.into_iter().filter(|l| length(l, false) >= LEAST).map(|p| Loose { p, ends: Ends::Open });
        let lines = open.chain(closed.into_iter().map(|p| Loose { p, ends: Ends::Shut })).collect();
        self.covered = self.covered.union(&covered.merged());
        self.allowed = self.allowed.difference(&self.covered);
        (lines, long)
    }

    /// `getFirstLayerOutline`
    fn start(&self, layers: &[Vec<Layer>], supports: &mut [SupportLayer], shield: &Shape) -> Start {
        let c = self.c;
        let mut gapped = Shape::new();
        let mut touching = Shape::new();
        if self.skirt {
            for i in 0..(c.skirt_height.max(0) as usize).min(self.all.len()) {
                let mut s = Shape::new();
                for p in layers.iter().flat_map(|l| &l[i].parts) {
                    s.0.extend(p.outline.0.first().cloned());
                }
                s.push_all(&supports[i].outlines(true));
                gapped = gapped.union(&s);
            }
            let shields = Shape::new().union(shield);
            gapped = convex(&gapped.union(&shields.offset(self.width / 2 - self.gap)));
        } else {
            gapped = self.all[0].merged();
            if self.count > 0 && supports.iter().any(|s| !s.is_empty()) {
                let s = &mut supports[0];
                if c.brim_replaces_support {
                    let mut taken = Shape::new();
                    let d = self.width * (self.count + self.count % 2);
                    for p in gapped.iter() {
                        let a = area(p);
                        let (mut out, mut inner) = (Shape::new(), Shape::new());
                        if a > 0.0 && self.outside {
                            out = offset_poly(p, d, ROUND);
                            inner = Shape(vec![p.clone()]);
                        } else if a < 0.0 && self.inside {
                            out = Shape(vec![p.clone()]);
                            inner = offset_poly(p, -d, ROUND);
                        }
                        taken = taken.union(&out.difference(&inner));
                    }
                    exclude(s, &taken);
                    s.roof = s.roof.difference(&taken);
                }
                s.parts.iter().for_each(|p| touching.push_all(&p.outline));
                touching.push_all(&s.bottom);
                touching.push_all(&s.roof);
            }
        }
        // The original goes on to smooth these, but only copies of them.
        Start { gapped, touching }
    }

    /// `generateAllowedAreas`
    fn allow(&self, start: &Start, supports: &[SupportLayer]) -> Shape {
        let mut s = border(self.c);
        if !self.skirt {
            let d = self.width / 2;
            for p in self.all[0].iter() {
                let a = area(p);
                let d = if (a > 0.0 && self.outside) || (a < 0.0 && self.inside) {
                    d + self.gap - 50
                } else {
                    d + self.c.brim_inside_margin
                };
                if a < 0.0 {
                    s.push_all(&offset_poly(p, -d, ROUND));
                } else {
                    s = s.difference(&offset_poly(p, d, ROUND));
                }
            }
            s = s.difference(&supports[0].outlines(false).offset(d - 50));
        }
        s = s.difference(&start.gapped.offset_with(self.gap - 50, ROUND));
        s.difference(&start.touching.offset_with(-50, ROUND))
    }

    /// `generateShieldBrim`
    fn shield_brim(&mut self, _: &[SupportLayer], out: &mut Adhesion) {
        let s = &out.shield;
        if s.is_empty() {
            return;
        }
        let w = self.width;
        if self.skirt {
            let covered = s.offset(w / 2);
            self.covered = self.covered.union(&covered);
            self.allowed = self.allowed.difference(&covered);
            return;
        }
        let wide = (self.count + self.count % 2) * w;
        let mut brim = Shape::new().union(&s.difference(&s.offset(-wide - w)));
        brim = brim.intersection(&self.allowed.offset(w / 2));
        brim = brim.difference(&outside(&self.all[0]));
        let covered = brim.offset(w / 2);
        self.covered = self.covered.union(&covered);
        self.allowed = self.allowed.difference(&covered);
        let mut lines = vec![];
        while !brim.is_empty() {
            lines.extend(brim.0.iter().cloned().map(|p| Loose { p, ends: Ends::Polygon }));
            brim = brim.offset(-w);
        }
        out.skirt.push(lines);
    }
}

/// `MixedLinesSet::offset` for lines that are open or closed. The original takes both for open, because closed ones
/// have their first point again at the end.
fn next(lines: &[Loose], d: C) -> Shape {
    let mut o = crate::clipper::Offset::new(1.2, ARC);
    for l in lines {
        o.add_path(&l.p, crate::clipper::Corner::Round, crate::clipper::End::OpenRound);
    }
    Shape(o.execute(d as f64))
}

/// `getOutsidePolygons`
fn outside(s: &Shape) -> Shape {
    if s.0.len() <= 1 {
        return s.clone();
    }
    s.outside()
}

/// `excludeAreasFromSupportInfillAreas`
fn exclude(l: &mut SupportLayer, off: &Shape) {
    let bounds = off.bounds();
    let mut gone = vec![];
    for i in 0..l.parts.len() {
        if !bounds.hit(&l.parts[i].bounds) {
            continue;
        }
        let mut left = l.parts[i].outline.difference(off).parts(false).into_iter();
        let Some(first) = left.next() else {
            gone.push(i);
            continue;
        };
        // It keeps the bounds it had.
        l.parts[i].outline = first;
        let SupportPart { line_width, inset, fractional, .. } = l.parts[i];
        for outline in left {
            let bounds = outline.bounds();
            l.parts.push(SupportPart { outline, bounds, line_width, inset, fractional, ..Default::default() });
        }
    }
    for i in gone.into_iter().rev() {
        l.parts.swap_remove(i);
    }
}

/// `generateSupportBrim`
fn support_brim(all: &[Shape], supports: &mut [SupportLayer], c: &Cfg, out: &mut Adhesion) {
    let w = (c.skirt_brim_line_width as f64 * c.initial_layer_line_width_factor) as C;
    let count = if c.support_brim_enable { c.support_brim_line_count.max(0) } else { 0 };
    let foot = c.support_outer_brim_enable
        && c.support_base_outside_width > 0
        && c.support_outside_base_height >= c.layer_height;
    let outer = if c.adhesion_type != "brim" && foot && w > 0 { c.support_base_outside_width / w } else { 0 };
    if (count == 0 && outer == 0) || supports.iter().all(SupportLayer::is_empty) {
        return;
    }
    let mut own = Shape::new();
    supports[0].parts.iter().for_each(|p| own.push_all(&p.outline));
    if count > 0 {
        let wide = w * count;
        exclude(&mut supports[0], &own.difference(&own.offset(-wide)));
        let least = crate::mesh::micron(c.support_brim_minimum_hole_area * 1000.0) as f64;
        for mut s in rings(&own, -wide, w).0 {
            s.0.retain(|p| !(area(p) < 0.0 && area(p) > -least));
            if s.length() > 0 {
                out.support_brim.extend(s.0.into_iter().map(|p| Loose { p, ends: Ends::Polygon }));
            }
        }
    }
    if outer > 0 {
        let off = all[0].offset_with(c.support_xy_distance, ROUND);
        let lines = rings(&own, c.support_base_outside_width, w).0;
        let lines = lines.into_iter().flat_map(|s| s.0).map(|p| Loose { p, ends: Ends::Polygon }).collect();
        let lines = cut_loose(cut_loose(lines, &off, false), &border(c), true);
        out.support_brim.extend(lines);
    }
}

/// `Raft::generate`
fn raft(all: &[Shape], supports: &[SupportLayer], c: &Cfg, shield: &Shape) -> [Shape; 3] {
    let own = outlines(all, supports, 0, true);
    let w = c.skirt_brim_line_width;
    let most = c.raft_base_margin.max(c.raft_interface_margin).max(c.raft_surface_margin);
    [
        (c.raft_base_margin, c.raft_base_remove_inside_corners, c.raft_base_smoothing),
        (c.raft_interface_margin, c.raft_interface_remove_inside_corners, c.raft_interface_smoothing),
        (c.raft_surface_margin, c.raft_surface_remove_inside_corners, c.raft_surface_smoothing),
    ]
    .map(|(margin, hull, smooth)| {
        let mut s = own.offset_with(margin, ROUND);
        if !shield.is_empty() {
            s = s.union(&shield.offset(w).difference(&shield.offset_with(-most - w / 2, ROUND)));
        }
        if !hull {
            s = s.offset_with(smooth, ROUND).offset_with(-smooth, ROUND);
            return s.offset_with(-w, ROUND).offset_with(w, ROUND);
        }
        s = s.merged();
        let mut parts = s.merged().parts(false);
        loop {
            let mut all = Shape::new();
            parts.iter().for_each(|p| all.push_all(&convex(p)));
            s = all.merged();
            let n = parts.len();
            parts = s.parts(false);
            if parts.len() >= n {
                return s;
            }
        }
    })
}
