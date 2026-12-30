//! The wipe tower among the lines of objects: PrusaSlicer's `WipeTowerIntegration`

use crate::arcs::{rounded_up, Seg};
use crate::clipper::Pt;
use crate::geo::whole32;
use crate::math::{cosf, sinf};
use crate::print::{Change, Tower, MIXED};
use crate::rows::scale;
use crate::writer::{near, EPSILON};
use crate::writing::{nm, Gen, OnTower};

type P = [f32; 2];
fn turned(p: P, angle: f32) -> P {
    let (s, c) = (sinf(angle), cosf(angle));
    [c * p[0] + -s * p[1], s * p[0] + c * p[1]]
}
impl Tower {
    fn angle(&self) -> f32 {
        self.turn as f32 / 180.0 * std::f64::consts::PI as f32
    }
    /// `transform_wt_pt`
    fn place(&self, p: P) -> P {
        let p = turned(p, self.angle());
        [p[0] + self.at[0] as f32, p[1] + self.at[1] as f32]
    }
}
impl Gen<'_> {
    pub fn start_tower(&mut self) {
        self.tower = Some(OnTower { layer: -1, change: 0, z: self.fixed.z_offset });
    }
    pub fn next_tower_layer(&mut self) {
        if let Some(t) = &mut self.tower {
            t.layer += 1;
            t.change = 0;
        }
    }
    fn tower_layer(&self) -> Option<&'_ [Change]> {
        let k = usize::try_from(self.tower.as_ref()?.layer).ok()?;
        self.print.tower.as_ref()?.changes.get(k).map(Vec::as_slice)
    }
    /// Whether nothing happens on the tower in this layer
    fn idle(&self, all: &[Change]) -> bool {
        self.fixed.wipe_tower_no_sparse_layers
            && all.len() == 1
            && all[0].from as i32 == all[0].to
            && self.tower.as_ref().is_some_and(|t| t.layer != 0)
    }
    /// `get_toolchange`
    pub fn tower_change(&self, i: usize) -> Option<&Change> {
        let all = self.tower_layer()?;
        if self.idle(all) {
            return None;
        }
        all.get(i)
    }
    /// A place on the tower
    pub fn on_tower(&self, p: P) -> Pt {
        let Some(t) = &self.print.tower else { return Pt::new(0, 0) };
        let p = t.place(p);
        Pt::new(nm(p[0] as f64), nm(p[1] as f64))
    }
    /// `wipe_tower_point_to_object_point`
    fn to_object(&self, p: P) -> Pt {
        let one = |i: usize| whole32(scale(p[i] as f64 - self.origin[i]).round());
        Pt::new(one(0), one(1))
    }
    /// `append_tcr`. `to`: the nozzle that comes next, or none
    fn put_change(&mut self, c: &Change, to: Option<usize>, z: f64, out: &mut String) -> Result<(), String> {
        if to.is_some_and(|t| t as i32 != c.to) {
            return Err("Error: WipeTowerIntegration::append_tcr was asked to do a toolchange it didn't expect.".into());
        }
        let Some(t) = &self.print.tower else { return Ok(()) };
        let (start, end) = if c.priming { (c.start, c.end) } else { (t.place(c.start), t.place(c.end)) };
        let text = self.moves(c, t);
        let f = self.fixed.clone();
        let now = self.w.at[2];
        let z = if z == -1.0 { now } else { z };
        let changes = to.is_none_or(|t| self.w.needs_change(t));
        let down = !near(z, now);
        let rams = f.single_extruder_multi_material || *f.filament_multitool_ramming.at(c.from);
        if !c.priming && (c.forced || !changes || rams || down) {
            let p = self.to_object(start);
            let to = [p.x, p.y, nm(z)];
            self.stop(out);
            self.retract_and_wipe(false, out);
            self.outside_once = true;
            const REMARK: &str = "Travel to a Wipe Tower";
            if !self.moved {
                self.first_travel(to, now, MIXED, false, out);
            } else if let Some(l) = self.last {
                self.travel([l.x, l.y, nm(now)], to, MIXED, REMARK, false, false, out);
            } else {
                self.w.to_xy(self.place(p), REMARK, out);
                self.w.to_z_always(z, REMARK, out);
            }
            self.w.unretract(out);
        }
        if down {
            self.w.retract(false, false, out);
            self.w.to_z(z, "Travel down to the last wipe tower layer.", out);
            self.w.unretract(out);
        }
        let (mut change, mut after) = (String::new(), String::new());
        if let Some(to) = to.filter(|_| c.priming || changes) {
            if rams {
                self.wipe.forget();
            }
            self.change(to, c.z as f64, &mut change);
            if f.wipe_tower {
                self.w.to_z_always(z, "restore layer Z", &mut after);
                self.w.unretract(&mut after);
            }
        }
        let text = text.replacen(CHANGE, &change, 1).replacen("[deretraction_from_wipe_tower_generator]", &after, 1);
        if f.default_acceleration > 0.0 {
            self.w.accelerate(false, rounded_up(f.wipe_tower_acceleration) as u32, out);
        }
        unescape(&text, out);
        self.w.accelerate(false, rounded_up(f.default_acceleration) as u32, out);
        self.w.to_xy([end[0] as f64, end[1] as f64], "", &mut String::new());
        self.last = Some(self.to_object(end));
        if down {
            self.w.retract(false, false, out);
            self.w.to_z(now, "Travel back up to the topmost object layer.", out);
            self.w.unretract(out);
        } else {
            self.wipe.set(c.wipe.iter().map(|p| Seg::to(self.to_object(t.place(*p)))).collect());
        }
        self.outside_once = true;
        Ok(())
    }
    /// `post_process_wipe_tower_moves`: the tower's G-code turned and moved to where it stands
    fn moves(&self, c: &Change, t: &Tower) -> String {
        let (by, angle) = if c.priming { ([0.0; 2], 0.0) } else { (t.at.map(|v| v as f32), t.angle()) };
        let nozzle = |i: usize| self.fixed.extruder_offset.at(i).map(|v| v as f32);
        let mut offset = nozzle(c.from);
        let place = |p: P| {
            let p = turned(p, angle);
            [p[0] + by[0], p[1] + by[1]]
        };
        let mut at = c.start;
        let mut now = place(at);
        let mut old = [-1000.1f32; 2];
        let mut out = String::new();
        // One more line than there are: an empty one, or without an end of line the last one again
        let mut lines: Vec<&str> = c.text.split('\n').collect();
        if !c.text.ends_with('\n') && !c.text.is_empty() {
            lines.push("\0");
        }
        let mut line = String::new();
        for l in lines {
            if l != "\0" {
                line = l.to_string();
            }
            if line.starts_with("G1 ") {
                const TAG: &str = "_GCODE_WIPE_TOWER_NEVER_SKIP_TAG";
                let tag = line.find(TAG);
                if let Some(k) = tag {
                    let end = line.len().min(k + k + TAG.len());
                    line.replace_range(k..end, "");
                }
                let mut rest = &line[2..];
                let mut other = String::new();
                while let Some(ch) = rest.chars().next() {
                    rest = &rest[ch.len_utf8()..];
                    if ch == 'X' || ch == 'Y' {
                        let Some((v, n)) = crate::text::real::<f32>(rest.as_bytes()) else { break };
                        at[(ch == 'Y') as usize] = v;
                        rest = &rest[n..];
                    } else {
                        other.push(ch);
                    }
                }
                let other = other.trim();
                now = place(at);
                let mut new = String::new();
                if now != old || tag.is_some() || !other.is_empty() {
                    new.push_str("G1");
                    for (i, c) in ['X', 'Y'].into_iter().enumerate() {
                        if now[i] != old[i] || tag.is_some() {
                            new += &format!(" {c}{:.3}", now[i] - offset[i]);
                        }
                    }
                    if !other.is_empty() {
                        new.push(' ');
                        new.push_str(other);
                    }
                    old = now;
                }
                line = new;
            }
            out.push_str(&line);
            out.push('\n');
            if line == CHANGE {
                offset = nozzle(c.to as usize);
                if offset != nozzle(c.from) {
                    out += &format!("G1 X{:.3} Y{:.3}\n", now[0] - offset[0], now[1] - offset[1]);
                }
            }
        }
        out
    }
    pub fn prime(&mut self, out: &mut String) -> Result<(), String> {
        let Some(t) = &self.print.tower else { return Ok(()) };
        for c in t.priming.iter().filter(|c| !c.lines.is_empty()) {
            self.put_change(c, Some(c.to as usize), -1.0, out)?;
        }
        Ok(())
    }
    /// `WipeTowerIntegration::tool_change`. `last`: no other nozzle comes in this layer
    pub fn change_on_tower(&mut self, to: usize, last: bool, out: &mut String) -> Result<(), String> {
        if !self.w.needs_change(to) && !last {
            return Ok(());
        }
        let Some(tower) = &self.print.tower else { return Ok(()) };
        let Some(at) = &self.tower else { return Ok(()) };
        let Some(all) = usize::try_from(at.layer).ok().and_then(|k| tower.changes.get(k)) else { return Ok(()) };
        let Some(c) = all.get(at.change) else {
            return Err("Wipe tower generation failed, possibly due to empty first layer.".into());
        };
        let mut z = -1.0;
        if self.fixed.wipe_tower_no_sparse_layers {
            z = at.z;
            if self.idle(all) {
                return Ok(());
            }
            if at.change == 0 {
                z = at.z + all[0].height as f64;
            }
        }
        if let Some(t) = &mut self.tower {
            t.change += 1;
        }
        self.put_change(c, Some(to), z, out)?;
        if let Some(t) = &mut self.tower {
            t.z = z;
        }
        Ok(())
    }
    /// `finalize`
    pub fn end_tower(&mut self, out: &mut String) -> Result<(), String> {
        let Some(t) = &self.print.tower else { return Ok(()) };
        let z = t.last.z as f64 + self.fixed.z_offset;
        if (self.w.at[2] - z).abs() > EPSILON {
            if let Some(l) = self.last {
                self.go(&[[l.x, l.y, nm(z)]], "move to safe place for purging", false, false, false, out);
            }
        }
        self.put_change(&t.last, None, -1.0, out)
    }
}
const CHANGE: &str = "[toolchange_gcode_from_wipe_tower_generator]";
/// `unescape_string_cstyle`: nothing at all if it ends with a backslash
fn unescape(s: &str, out: &mut String) {
    let mut own = String::with_capacity(s.len());
    let mut all = s.chars();
    while let Some(c) = all.next() {
        own.push(match c {
            '\\' => match all.next() {
                Some('r') => '\r',
                Some('n') => '\n',
                Some(c) => c,
                None => return,
            },
            c => c,
        });
    }
    out.push_str(&own);
}
