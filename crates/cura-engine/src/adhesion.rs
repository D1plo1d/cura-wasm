//! What goes around and under the first layer: CuraEngine's `SkirtBrim`, `Raft` and the shields, step for step.

use crate::areas::{border, Layer};
use crate::cfg::{Cfg, Cfgs};
use crate::dump;
use crate::geo::*;
use crate::support::{cut_loose, rings, Ends, Loose, SupportLayer, SupportPart};
use crate::tower::Tower;
use rayon::prelude::*;

#[derive(Default)]
pub struct Adhesion {
    /// The lines of a skirt or brim, by nozzle and by how far out they are
    pub skirt: Vec<Vec<Vec<Loose>>>,
    /// Lines on the bed that hold supports to it
    pub support_brim: Vec<Loose>,
    /// Base, middle and top
    pub raft: [Shape; 3],
    /// A wall around the print, and one that follows it on each layer to catch what drips
    pub shield: Shape,
    pub ooze: Vec<Shape>,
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

/// All that is printed, as far as it is known: what `SliceDataStorage` is asked about
#[derive(Clone, Copy)]
pub struct Print<'a> {
    pub cs: &'a Cfgs,
    /// By model and layer
    pub layers: &'a [Vec<Layer>],
    /// The outlines of all models on each layer
    pub all: &'a [Shape],
    pub tower: Option<&'a Tower>,
}

/// The outlines of the models on a layer, or of those whose outer walls a nozzle prints
pub fn outlines_of(cs: &Cfgs, layers: &[Vec<Layer>], i: usize, nozzle: Option<usize>) -> Shape {
    let mut s = Shape::new();
    for (m, c) in layers.iter().zip(&cs.models) {
        if !c.is_model() || nozzle.is_some_and(|n| n != c.by.wall_0) {
            continue;
        }
        let Some(l) = m.get(i) else { continue };
        s.push_all(&l.outlines());
        if c.has_surfaces() {
            s = s.union(&offset_lines(&l.open, 100, MITER));
        }
    }
    s
}

/// `getExtrudersUsed`: which nozzles print anything at all. `skirt` as in `Adhesion`
pub fn used(cs: &Cfgs, skirt: &[Vec<Vec<Loose>>]) -> Vec<bool> {
    let c = &cs.all;
    let mut out = vec![false; cs.nozzles.len()];
    match c.adhesion_type.as_str() {
        "skirt" | "brim" => {
            skirt.iter().zip(&mut out).for_each(|(s, u)| *u = !s.is_empty());
            if let Some(n) = c.by.skirt {
                out[n] = true;
            }
        }
        "raft" => {
            out[c.by.raft_base] = true;
            if cs.nozzles[c.by.raft_middle].raft_interface_layers > 0 {
                out[c.by.raft_middle] = true;
            }
            if cs.nozzles[c.by.raft_top].raft_surface_layers > 0 {
                out[c.by.raft_top] = true;
            }
        }
        _ => {}
    }
    if cs.models.iter().any(|m| m.support_enable || m.support_mesh || cs.painted_support) {
        out[c.by.support_0] = true;
        out[c.by.support_infill] = true;
        if c.support_roof_enable {
            out[c.by.support_roof] = true;
        }
        if c.support_bottom_enable {
            out[c.by.support_bottom] = true;
        }
    }
    for m in &cs.models {
        out.iter_mut().enumerate().for_each(|(n, u)| *u |= prints(m, n));
    }
    out
}

/// `getExtruderIsUsed`: whether a nozzle prints any of a model
pub fn prints(c: &Cfg, n: usize) -> bool {
    if !c.printed() || c.support_mesh {
        return false;
    }
    if c.magic_spiralize {
        return c.by.wall_0 == n;
    }
    (c.by.wall_0 == n && (c.has_surfaces() || c.wall_line_count > 0))
        || (c.by.wall_x == n && (c.wall_line_count > 1 || c.alternate_extra_perimeter))
        || (c.by.infill == n && c.infill_line_distance > 0)
        || (c.by.skin == n && (c.top_layers > 0 || c.bottom_layers > 0))
        || (c.by.roofing == n && c.roofing_layer_count.min(c.top_layers) > 0)
        || (c.by.flooring == n && c.flooring_layer_count.min(c.bottom_layers) > 0)
}

impl Print<'_> {
    /// `getLayerOutlines` with supports, if there are any, for a layer of the model
    fn outlines(&self, supports: &[SupportLayer], i: usize, base: bool, tower: bool) -> Shape {
        let mut s = self.all[i].clone();
        s.push_all(&supports[i].outlines(base));
        if let Some(t) = self.tower.filter(|_| tower) {
            s.0.push(t.outline(i as C).clone());
        }
        s
    }
    /// The width of the widest skirt line
    fn widest(&self) -> C {
        let used = used(self.cs, &[]);
        let widths = self.cs.nozzles.iter().zip(used).filter(|n| n.1).map(|n| n.0.skirt_brim_line_width);
        widths.max().unwrap_or(0)
    }

    /// `processDraftShield`
    fn shield(&self, supports: &[SupportLayer]) -> Shape {
        let c = &self.cs.all;
        let n = shield_layers(c, self.all.len()).min(self.all.len());
        if n == 0 {
            return Shape::new();
        }
        let mut s = Shape::new();
        for i in (0..n).step_by((500 / c.layer_height + 1) as usize) {
            s = s.union(&self.outlines(supports, i, true, false));
        }
        let each = || self.cs.nozzles.iter();
        let max = Simplify {
            resolution: each().map(|c| c.meshfix_maximum_resolution).max().unwrap_or(0).max(0),
            deviation: each().map(|c| c.meshfix_maximum_deviation).min().unwrap_or(0),
            area_deviation: 0,
        };
        let s = convex(&s).offset(c.draft_shield_dist).simplify(&max);
        match self.tower {
            Some(t) => s.difference(&Shape(vec![t.outline(0).clone()]).offset(self.widest() / 2)),
            None => s,
        }
    }

    /// `processOozeShield`. `top`: the highest layer that needs one
    fn ooze(&self, supports: &[SupportLayer], top: C) -> Vec<Shape> {
        let c = &self.cs.all;
        if !c.ooze_shield_enabled || top < 0 {
            return vec![];
        }
        let n = (top as usize + 1).min(self.all.len());
        let one = |i| outside(&self.outlines(supports, i, true, false).offset_with(c.ooze_shield_dist, ROUND));
        let mut out: Vec<Shape> = (0..n).into_par_iter().map(one).collect();
        if c.ooze_shield_angle <= 89.0 {
            let slope = (crate::walls::radians(c.ooze_shield_angle).tan() * c.layer_height as f64) as C;
            for i in 1..n {
                out[i] = out[i].union(&out[i - 1].offset(-slope));
            }
            for i in (1..n).rev() {
                out[i - 1] = out[i - 1].union(&out[i].offset(-slope));
            }
        }
        out.iter_mut().for_each(|s| s.remove_small(1.0, false));
        if let Some(t) = self.tower {
            let wide = self.widest() / 2;
            for (i, s) in out.iter_mut().enumerate() {
                *s = s.difference(&Shape(vec![t.outline(i as C).clone()]).offset(wide));
            }
        }
        out
    }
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

/// `processOozeShield`, `processDraftShield` and `processPlatformAdhesion`. May take a bite out of the supports on the
/// bed. `top` as in `ooze`.
pub fn generate(p: Print, supports: &mut [SupportLayer], top: C) -> Adhesion {
    let cs = p.cs;
    let mut out = Adhesion { ooze: p.ooze(supports, top), shield: p.shield(supports), ..Default::default() };
    if p.all.is_empty() || (p.all[0].is_empty() && supports[0].is_empty() && p.tower.is_none()) {
        return out;
    }
    if cs.all.adhesion_type == "raft" {
        out.raft = raft(&p, supports, &out);
        out.raft.iter().for_each(|s| dump::shape("raft", 0, s));
        return out;
    }
    if cs.all.adhesion_type != "none" {
        Around::new(p).generate(supports, &mut out);
    }
    support_brim(&p, supports, &mut out);
    for (i, l) in out.skirt.iter().flat_map(|s| s.iter().enumerate()) {
        l.iter().for_each(|l| dump::text_line("skirt", i, &l.p));
    }
    out.support_brim.iter().for_each(|l| dump::text_line("supbrim", 0, &l.p));
    out
}

/// `SkirtBrim::ExtruderConfig`
#[derive(Default)]
struct Lines {
    used: bool,
    outside: bool,
    inside: bool,
    width: C,
    least: C,
    count: i64,
    gap: C,
}

/// `SkirtBrim`
struct Around<'a> {
    p: Print<'a>,
    skirt: bool,
    each: Vec<Lines>,
    first: usize,
    /// The nozzle for all of it, if it is one
    only: Option<usize>,
    covered: Shape,
    /// By nozzle
    allowed: Vec<Shape>,
}

/// What the first line keeps a distance from, and what it touches
#[derive(Default)]
struct Start {
    gapped: Shape,
    touching: Shape,
}

/// `SkirtBrim::Offset`: a line that is still to come
#[derive(Clone, Copy)]
struct Next {
    nozzle: usize,
    line: usize,
    last: bool,
    /// How far out it is from what it goes around
    total: C,
}

const ROUND: Join = Join::Round;

impl Around<'_> {
    fn new(p: Print) -> Around {
        let c = &p.cs.all;
        let skirt = c.adhesion_type == "skirt";
        let used = used(p.cs, &[]);
        let first = used.iter().position(|u| *u).unwrap_or(0);
        let one = |(c, used): (&Cfg, &bool)| {
            if !used {
                return Lines::default();
            }
            Lines {
                used: true,
                outside: skirt || c.brim_location != "inside",
                inside: !skirt && c.brim_location != "outside",
                width: (c.skirt_brim_line_width as f64 * c.initial_layer_line_width_factor) as C,
                least: c.skirt_brim_minimal_length,
                count: if skirt { c.skirt_line_count } else { c.brim_line_count },
                gap: if skirt { c.skirt_gap } else { c.brim_gap },
            }
        };
        Around {
            p,
            skirt,
            each: p.cs.nozzles.iter().zip(&used).map(one).collect(),
            first,
            only: c.by.skirt.or(skirt.then_some(first)),
            covered: Shape::new(),
            allowed: vec![],
        }
    }

    fn generate(mut self, supports: &mut [SupportLayer], out: &mut Adhesion) {
        let count = self.each.len();
        // `generateBrimOffsetPlan`
        let mut starts: Vec<Start> = (0..count).map(|_| Start::default()).collect();
        match self.only {
            Some(n) => starts[n] = self.start(None, supports, out),
            None => {
                for n in (0..count).filter(|&n| self.each[n].used) {
                    starts[n] = self.start(Some(n), supports, out);
                }
            }
        }
        let mut plan: Vec<Next> = vec![];
        for (n, (e, s)) in self.each.iter().zip(&starts).enumerate() {
            if e.used && self.only.is_none_or(|o| o == n) && !(s.gapped.is_empty() && s.touching.is_empty()) {
                plan.extend((0..e.count.max(0)).map(|k| Next {
                    nozzle: n,
                    line: k as usize,
                    last: k == e.count - 1,
                    total: e.width / 2 + e.width * k + e.gap,
                }));
            }
        }
        // `OffsetSorter`: from the inside out, and what is needed first comes first.
        let sort = |p: &mut [Next]| p.sort_by_key(|n| (n.total, n.nozzle));
        sort(&mut plan);
        self.allow(&starts, supports);
        self.covered = self.p.outlines(supports, 0, false, self.skirt);
        if self.skirt {
            self.covered = convex(&self.covered);
        }
        // `generatePrimaryBrim`
        out.skirt = vec![vec![]; count];
        let mut length = vec![0; count];
        let mut k = 0;
        while k < plan.len() {
            let Next { nozzle: n, line, last, total } = plan[k];
            let (width, gap) = (self.each[n].width, self.each[n].gap);
            let edge = if line == 0 {
                let d = width / 2;
                self.edges(n, &starts[n].gapped, d + gap, &starts[n].touching, d)
            } else {
                next(&out.skirt[n][line - 1], width)
            };
            let (lines, added) = self.line(n, edge);
            if out.skirt[n].len() <= line {
                out.skirt[n].resize(line + 1, vec![]);
            }
            out.skirt[n][line] = lines;
            length[n] += added;
            k += 1;
            // More lines until there is enough to get the nozzle going
            if last && added > 0 && length[n] < self.each[n].least {
                plan.push(Next { nozzle: n, line: line + 1, last: true, total: total + width });
                sort(&mut plan[k..]);
            }
        }
        self.shield_brim(out);
        self.covered = outside(&self.covered);
        for a in &mut self.allowed {
            *a = a.difference(&self.covered);
        }
        // `generateSecondarySkirtBrim`: what the other nozzles need to get going goes around it all.
        for (n, length) in length.iter_mut().enumerate() {
            let covered = self.covered.clone();
            let mut first = true;
            while *length < self.each[n].least {
                let edge = if first {
                    self.edges(n, &Shape::new(), 0, &covered, self.each[n].width / 2)
                } else {
                    next(&out.skirt[n][out.skirt[n].len() - 1], self.each[n].width)
                };
                let (lines, added) = self.line(n, edge);
                out.skirt[n].push(lines);
                if added == 0 {
                    break;
                }
                *length += added;
                first = false;
            }
        }
        let plain = self.p.cs.all.simplify_plain();
        for l in out.skirt.iter_mut().flatten() {
            for l in l.iter_mut() {
                let (shut, n) = (l.ends == Ends::Shut, l.p.len());
                l.p = plain.run(&l.p, shut).unwrap_or_default();
                if shut && n != 3 {
                    // Smoothing forgets that the last point is there twice.
                    l.ends = Ends::Polygon;
                }
            }
            l.retain(|l| !l.p.is_empty());
        }
    }

    /// The outlines moved out, and holes in
    fn edges(&self, n: usize, gapped: &Shape, d: C, touching: &Shape, e: C) -> Shape {
        let mut s = Shape::new();
        for (p, d) in gapped.iter().map(|p| (p, d)).chain(touching.iter().map(|p| (p, e))) {
            let a = area(p);
            if a > 0.0 && self.each[n].outside {
                s.push_all(&offset_poly(p, d, ROUND));
            } else if a < 0.0 && self.each[n].inside {
                s.push_all(&offset_poly(p, -d, ROUND));
            }
        }
        s
    }

    /// `generateOffset`: the parts of a line that have room, and how long they are together
    fn line(&mut self, n: usize, edge: Shape) -> (Vec<Loose>, C) {
        let width = self.each[n].width;
        let edge = edge.simplify(&self.p.cs.nozzles[n].simplify());
        let shut: Vec<Poly> = edge.0.into_iter().map(|p| p.iter().chain(&p[..1]).copied().collect()).collect();
        let lines = self.allowed[n].cut_lines(&shut, true);
        let long: C = lines.iter().map(|l| length(l, false)).sum();
        let covered = offset_lines(&lines, width / 2 + 10, ROUND);
        let (open, closed) = stitch_lines(&lines, width, 10);
        let open = open.into_iter().filter(|l| length(l, false) >= LEAST).map(|p| Loose { p, ends: Ends::Open });
        let lines = open.chain(closed.into_iter().map(|p| Loose { p, ends: Ends::Shut })).collect();
        self.covered = self.covered.union(&covered.merged());
        for (a, e) in self.allowed.iter_mut().zip(&self.each) {
            if e.used {
                *a = a.difference(&self.covered);
            }
        }
        (lines, long)
    }

    /// `getFirstLayerOutline`, of all or of what a nozzle prints
    fn start(&self, nozzle: Option<usize>, supports: &mut [SupportLayer], made: &Adhesion) -> Start {
        let cs = self.p.cs;
        let e = &self.each[self.only.or(nozzle).unwrap()];
        let mut gapped = Shape::new();
        let mut touching = Shape::new();
        if self.skirt {
            let heights = cs.nozzles.iter().map(|c| c.skirt_height);
            let high = match nozzle {
                Some(n) => cs.nozzles[n].skirt_height,
                None => heights.max().unwrap_or(0),
            };
            for i in 0..(high.max(0) as usize).min(self.p.all.len()) {
                let mut s = Shape::new();
                for (m, _) in self.p.layers.iter().zip(&cs.models).filter(|m| m.1.is_model()) {
                    s.0.extend(m[i].parts.iter().flat_map(|p| p.outline.0.first().cloned()));
                }
                s.push_all(&supports[i].outlines(true));
                if let Some(t) = self.p.tower {
                    s.0.push(t.outline(i as C).clone());
                }
                gapped = gapped.union(&s);
            }
            let mut shields = made.ooze.first().cloned().unwrap_or_default();
            if !made.shield.is_empty() {
                shields = shields.union(&made.shield);
            }
            gapped = convex(&gapped.union(&shields.offset(e.width / 2 - e.gap)));
        } else {
            gapped = outlines_of(cs, self.p.layers, 0, nozzle).merged();
            let own = nozzle.is_none_or(|n| n == cs.all.by.support_0);
            if own && e.count > 0 && supports.iter().any(|s| !s.is_empty()) {
                let s = &mut supports[0];
                if cs.nozzles[cs.all.by.support_0].brim_replaces_support {
                    let mut taken = Shape::new();
                    let d = e.width * (e.count + e.count % 2);
                    for p in gapped.iter() {
                        let a = area(p);
                        let (mut out, mut inner) = (Shape::new(), Shape::new());
                        if a > 0.0 && e.outside {
                            out = offset_poly(p, d, ROUND);
                            inner = Shape(vec![p.clone()]);
                        } else if a < 0.0 && e.inside {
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
    fn allow(&mut self, starts: &[Start], supports: &[SupportLayer]) {
        let cs = self.p.cs;
        let on = used(cs, &[]);
        let count = self.each.len();
        // What each nozzle prints on the bed: models, and the rest
        let mut taken: Vec<(Shape, Shape)> = vec![];
        if !self.skirt {
            taken = (0..count)
                .map(|n| {
                    if !self.each[n].used {
                        return Default::default();
                    }
                    let mut rest = Shape::new();
                    if n == cs.all.by.support_infill {
                        rest = supports[0].outlines(false);
                    }
                    if let Some(t) = self.p.tower {
                        rest.0.push(t.outline(0).clone());
                    }
                    (outlines_of(cs, self.p.layers, 0, Some(n)), rest)
                })
                .collect();
        }
        let one = |n: usize| {
            let e = &self.each[n];
            if !e.used {
                return Shape::new();
            }
            let mut s = border(cs, Some(n), &on);
            for (other, (models, rest)) in taken.iter().enumerate() {
                let d = e.width / 2;
                for p in models.iter() {
                    let a = area(p);
                    let own = other == n || self.only == Some(n);
                    let d = if own && ((a > 0.0 && e.outside) || (a < 0.0 && e.inside)) {
                        d + e.gap - 50
                    } else {
                        d + cs.nozzles[n].brim_inside_margin
                    };
                    if a < 0.0 {
                        s.push_all(&offset_poly(p, -d, ROUND));
                    } else {
                        s = s.difference(&offset_poly(p, d, ROUND));
                    }
                }
                s = s.difference(&rest.offset(d - 50));
            }
            s = s.difference(&starts[n].gapped.offset_with(e.gap - 50, ROUND));
            s.difference(&starts[n].touching.offset_with(-50, ROUND))
        };
        self.allowed = (0..count).map(one).collect();
    }

    /// `generateShieldBrim`
    fn shield_brim(&mut self, out: &mut Adhesion) {
        let n = self.only.unwrap_or(self.first);
        let w = self.each[n].width;
        let ooze = out.ooze.first().filter(|s| !s.is_empty());
        let shield = Some(&out.shield).filter(|s| !s.is_empty());
        if self.skirt {
            for s in ooze.into_iter().chain(shield) {
                let covered = s.offset(w / 2);
                self.covered = self.covered.union(&covered);
                self.allowed[n] = self.allowed[n].difference(&covered);
            }
            return;
        }
        if ooze.is_none() && shield.is_none() {
            return;
        }
        let count = self.each[n].count;
        let wide = (count + count % 2) * w;
        let edge = |s: &Shape| s.difference(&s.offset(-wide - w));
        let mut brim = ooze.map(edge).unwrap_or_default();
        if let Some(s) = shield {
            brim = brim.union(&edge(s));
        }
        brim = brim.intersection(&self.allowed[n].offset(w / 2));
        let mut all = self.p.all[0].clone();
        if let Some(t) = self.p.tower {
            all.0.push(t.outline(0).clone());
        }
        brim = brim.difference(&outside(&all));
        let covered = brim.offset(w / 2);
        self.covered = self.covered.union(&covered);
        self.allowed[n] = self.allowed[n].difference(&covered);
        let mut lines = vec![];
        while !brim.is_empty() {
            lines.extend(brim.0.iter().cloned().map(|p| Loose { p, ends: Ends::Polygon }));
            brim = brim.offset(-w);
        }
        out.skirt[n].push(lines);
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
pub fn exclude(l: &mut SupportLayer, off: &Shape) {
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
fn support_brim(p: &Print, supports: &mut [SupportLayer], out: &mut Adhesion) {
    let cs = p.cs;
    let c = &cs.nozzles[cs.all.by.support_0];
    let w = (c.skirt_brim_line_width as f64 * c.initial_layer_line_width_factor) as C;
    let count = if c.support_brim_enable { c.support_brim_line_count.max(0) } else { 0 };
    let foot = c.support_outer_brim_enable
        && c.support_base_outside_width > 0
        && c.support_outside_base_height >= c.layer_height;
    let outer = if cs.all.adhesion_type != "brim" && foot && w > 0 { c.support_base_outside_width / w } else { 0 };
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
        let off = p.all[0].offset_with(c.support_xy_distance, ROUND);
        let lines = rings(&own, c.support_base_outside_width, w).0;
        let lines = lines.into_iter().flat_map(|s| s.0).map(|p| Loose { p, ends: Ends::Polygon }).collect();
        let bed = border(cs, None, &used(cs, &out.skirt));
        out.support_brim.extend(cut_loose(cut_loose(lines, &off, false), &bed, true));
    }
}

/// `Raft::generate`
fn raft(p: &Print, supports: &[SupportLayer], made: &Adhesion) -> [Shape; 3] {
    let c = &p.cs.nozzles[p.cs.all.by.raft_base];
    let own = p.outlines(supports, 0, true, false);
    let w = c.skirt_brim_line_width;
    let most = c.raft_base_margin.max(c.raft_interface_margin).max(c.raft_surface_margin);
    let shields: Vec<&Shape> = [Some(&made.shield), made.ooze.first()].into_iter().flatten().collect();
    [
        (c.raft_base_margin, c.raft_base_remove_inside_corners, c.raft_base_smoothing),
        (c.raft_interface_margin, c.raft_interface_remove_inside_corners, c.raft_interface_smoothing),
        (c.raft_surface_margin, c.raft_surface_remove_inside_corners, c.raft_surface_smoothing),
    ]
    .map(|(margin, hull, smooth)| {
        let mut s = own.offset_with(margin, ROUND);
        for shield in shields.iter().filter(|s| !s.is_empty()) {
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
