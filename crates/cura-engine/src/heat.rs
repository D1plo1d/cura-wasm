//! When which nozzle gets how hot: the temperature half of CuraEngine's `LayerPlanBuffer`, and its `Preheat`.

use crate::cfg::Cfg;
use crate::gcode::{Insert, Planned, Tool};
use crate::layer_plan::Trip;

/// `buffer_size_` and the layer that is added to them: how many layers can be looked back
const WINDOW: usize = 6;
/// `extra_preheat_time_`
const EXTRA: f64 = 1.0;

/// `Duration` counts time spans below zero as none.
fn span(t: f64) -> f64 {
    if t > 0.0 {
        t
    } else {
        0.0
    }
}

/// How long one degree takes: down and up
fn paces(c: &Cfg, printing: bool) -> (f64, f64) {
    let more = if printing { c.material_extrusion_cool_down_speed } else { 0.0 };
    (span(1.0 / (c.machine_nozzle_cool_down_speed + more)), span(1.0 / (c.machine_nozzle_heat_up_speed - more)))
}

/// `getTimeToGoFromTempToTemp`
fn time_between(c: &Cfg, from: f64, to: f64, printing: bool) -> f64 {
    let more = if printing { c.material_extrusion_cool_down_speed } else { 0.0 };
    span(if to > from {
        (to - from) / (c.machine_nozzle_heat_up_speed - more)
    } else {
        (from - to) / (c.machine_nozzle_cool_down_speed + more)
    })
}

/// `getWarmUpPointAfterCoolDown`: how long to heat up again, and from which temperature
fn warm_up(c: &Cfg, window: f64, start: f64, middle: f64, end: f64) -> (f64, f64) {
    let (down, up) = paces(c, false);
    let (mut time, left, outer);
    if start < end {
        let more = (end - start) * up;
        time = span(more);
        left = window - more;
        outer = start;
    } else {
        time = 0.0;
        left = window - (start - end) * down;
        outer = end;
    }
    if left < 0.0 {
        return (0.0, start.min(end));
    }
    let ratio = down / up;
    let heat = time_between(c, middle, outer, false);
    if heat * (1.0 + ratio) < left {
        (span(time + heat), middle)
    } else {
        time = span(time + left * up / (down + up));
        (time, middle.max(end - time / up))
    }
}

/// `getCoolDownPointAfterWarmUp`: how long before the end to start cooling down
fn cool_down(c: &Cfg, window: f64, start: f64, middle: f64, end: f64) -> f64 {
    let (down, up) = paces(c, true);
    let (time, left, outer);
    if start < end {
        time = 0.0;
        left = window - (end - start) * up;
        outer = end;
    } else {
        let more = (start - end) * down;
        time = span(more);
        left = window - more;
        outer = start;
    }
    if left < 0.0 {
        return 0.0;
    }
    let ratio = down / up;
    let cool = time_between(c, middle, outer, true);
    if cool * (1.0 + ratio) < left {
        span(time + cool)
    } else {
        span(time + left * up / (down + up))
    }
}

/// `insertPreheatCommand`: heats a nozzle some time before a tool is done
fn ahead(t: &mut Tool, trips: &[Trip], before_end: f64, nozzle: usize, heat: f64) {
    let mut seen = 0.0;
    for (k, p) in trips.iter().enumerate().rev() {
        seen = span(seen + p.times.total());
        if seen >= before_end {
            t.insert(Insert { path: k, after: seen - before_end, nozzle, heat, id: 0 });
            return;
        }
    }
    t.insert(Insert { path: 0, after: 0.0, nozzle, heat, id: 0 });
}

/// The tools of the layers in the buffer: which layer, and which one there
struct Window<'b, 'a> {
    layers: &'b mut [Planned<'a>],
    all: Vec<(usize, usize)>,
}

impl Window<'_, '_> {
    fn tool(&mut self, k: usize) -> &mut Tool {
        let (l, t) = self.all[k];
        &mut self.layers[l].tools[t]
    }
    fn both(&mut self, k: usize) -> (&mut Tool, &[Trip]) {
        let (l, t) = self.all[k];
        let p = &mut self.layers[l];
        (&mut p.tools[t], p.plan.trips_of(t))
    }

    /// `insertPreheatCommand_singleExtrusion`
    fn same_nozzle(&mut self, before: usize, c: &Cfg, nozzle: usize, to: f64) {
        if !c.machine_nozzle_temp_enabled {
            return;
        }
        let (t, trips) = self.both(before);
        let was = t.heat.unwrap_or(t.start_heat);
        let time = t.total().min(0.5 * time_between(c, was, to, true));
        ahead(t, trips, time, nozzle, to);
    }

    /// `handleStandbyTemp`
    fn stand_by(&mut self, k: usize, heat: f64) {
        let nozzle = self.tool(k).nozzle;
        for before in (0..k.saturating_sub(1)).rev() {
            if self.tool(before).nozzle == nozzle {
                self.tool(before + 1).standby = Some(heat);
                return;
            }
        }
        self.tool(0).insert(Insert { path: 0, after: 0.0, nozzle, heat, id: 0 });
    }

    /// `computeStandbyTempPlan`: the time since the nozzle was in use, how much of it is for heating up, and from what
    fn plan(&mut self, k: usize, c: &Cfg) -> (f64, f64, f64) {
        let Tool { nozzle, start_heat: to, .. } = *self.tool(k);
        let mut window = 0.0;
        for before in (0..k).rev() {
            let t = self.tool(before);
            if t.nozzle == nozzle {
                let from = match c.material_final_print_temperature {
                    0.0 => t.heat.unwrap_or(to),
                    t => t,
                };
                let (time, low) = warm_up(c, window, from, c.material_standby_temperature, to);
                return (window, window.min(span(time + EXTRA)), low);
            }
            window += span(t.total());
        }
        let mut low = c.material_standby_temperature;
        let mut time = time_between(c, low, to, false);
        if time > window {
            time = window;
            low = to - window * c.machine_nozzle_heat_up_speed;
        }
        (window, time + EXTRA, low)
    }

    /// `insertPreheatCommand_multiExtrusion`
    fn other_nozzle(&mut self, k: usize, c: &Cfg) {
        if !c.machine_nozzle_temp_enabled {
            return;
        }
        let Tool { nozzle, start_heat: heat, .. } = *self.tool(k);
        let (window, time, low) = self.plan(k, c);
        if window < span(c.machine_min_cool_heat_time_window) {
            return self.stand_by(k, heat);
        }
        if time < window {
            self.stand_by(k, low);
        }
        let mut left = time;
        for before in (0..k).rev() {
            let (t, trips) = self.both(before);
            let here = t.total();
            if here >= left {
                return ahead(t, trips, left, nozzle, heat);
            }
            left -= here;
        }
        self.tool(0).insert(Insert { path: 0, after: 0.0, nozzle, heat, id: 0 });
    }

    /// `insertPrintTempCommand`: from the temperature it starts with to that it prints with
    fn print(&mut self, k: usize, c: &Cfg) {
        let (l, n) = self.all[k];
        let own = if n == self.layers[l].plan.done.len() { self.layers[l].own } else { usize::MAX };
        let (t, trips) = self.both(k);
        let trips = &trips[..trips.len().min(own)];
        let Some(heat) = t.heat.filter(|_| c.machine_nozzle_temp_enabled) else { return };
        let mut lead = 0.0;
        if c.material_initial_print_temperature != 0.0 {
            let mut path = trips.len();
            for (i, p) in trips.iter().enumerate() {
                lead += p.times.total();
                if !p.travels() {
                    path = i;
                    break;
                }
            }
            t.insert(Insert { path, after: 0.0, nozzle: t.nozzle, heat, id: 0 });
        }
        t.lead = lead;
    }

    /// `insertFinalPrintTempCommand`: cools down already while still printing
    fn done(&mut self, last: usize, c: &Cfg) {
        let end = c.material_final_print_temperature;
        if !c.machine_nozzle_temp_enabled || end == 0.0 {
            return;
        }
        let (t, trips) = self.both(last);
        let nozzle = t.nozzle;
        let after: f64 =
            trips.iter().rev().take_while(|p| p.travels()).map(|p| p.times.total()).fold(0.0, |a, b| a + b);
        let (mut window, mut sum, mut start, mut lead) = (0.0, 0.0, None, -1.0);
        for k in (0..=last).rev() {
            let t = self.tool(k);
            if t.nozzle != nozzle {
                break;
            }
            let time = t.total();
            window += time;
            lead = t.lead;
            if t.busy() > 0.0 {
                sum += t.heat.unwrap_or(t.start_heat) * time;
                start = Some(t.start_heat);
            }
        }
        if window <= 0.0 {
            return;
        }
        let average = sum / window;
        window -= lead + after;
        let Some(start) = start else { return };
        let mut time = cool_down(c, window, start, average, end);
        let mut k = last;
        loop {
            let t = self.tool(k);
            // What was to come instead
            if let Some(id) = t.command {
                t.inserts.retain(|i| i.id != id);
            }
            let here = t.total();
            if time < here {
                break;
            }
            time -= here;
            if k == 0 {
                break;
            }
            k -= 1;
        }
        let (t, trips) = self.both(k);
        let mut seen = 0.0;
        let mut path = usize::MAX;
        for (i, p) in trips.iter().enumerate().rev() {
            seen += p.times.total();
            if seen >= time {
                path = i;
                break;
            }
        }
        t.insert(Insert { path, after: seen - time, nozzle, heat: end, id: 0 });
    }

    /// `insertTempCommands` for one tool
    fn change(&mut self, k: usize, nozzles: &[Cfg]) {
        let Tool { nozzle, start_heat: heat, .. } = *self.tool(k);
        let c = &nozzles[nozzle];
        let before = self.tool(k - 1).nozzle;
        if before == nozzle {
            self.same_nozzle(k - 1, c, nozzle, heat);
            let t = self.tool(k - 1);
            t.command = t.inserts.last().map(|i| i.id);
            return;
        }
        self.tool(k).standby = Some(nozzles[before].material_standby_temperature);
        if c.machine_extruders_share_heater {
            self.same_nozzle(k - 1, &nozzles[before], before, heat);
        } else {
            self.other_nozzle(k, c);
            self.done(k - 1, &nozzles[before]);
            self.print(k, c);
        }
    }
}

/// `insertTempCommands` for all layers. Gives what each nozzle has to start with, if there is anything to print.
pub fn heat(layers: &mut [Planned]) -> Option<Vec<f64>> {
    let nozzles = &layers.first()?.plan.cs.nozzles[..];
    let mut first = None;
    let mut used = vec![false; nozzles.len()];
    let count = layers.len();
    // The last layer has its turn twice, as in the original.
    for i in (0..count).chain([count - 1]) {
        // The travel to the next layer came later in the original.
        if layers[i].plan.done.iter().all(|d| d.1.is_empty()) && layers[i].own == 0 {
            continue;
        }
        let from = (i + 1).saturating_sub(WINDOW);
        let all: Vec<(usize, usize)> =
            (from..=i).flat_map(|l| (0..layers[l].tools.len()).map(move |t| (l, t))).collect();
        let own = layers[i].tools.len();
        let ahead = all.len() - own;
        let mut w = Window { layers, all };
        for n in 0..own {
            let k = ahead + n;
            let nozzle = w.tool(k).nozzle;
            let c = &nozzles[nozzle];
            let mut print = if i == 0 && c.material_print_temperature_layer_0 != 0.0 {
                c.material_print_temperature_layer_0
            } else {
                c.material_print_temperature
            };
            let mut start = c.material_initial_print_temperature;
            let f = w.tool(k).timing.heat_factor;
            if f > 0.0 {
                print = print * (1.0 - f) + f * c.cool_min_temperature;
                start = start.min(print);
            }
            let going = k > 0 && {
                let t = w.tool(k - 1);
                t.nozzle == nozzle && t.busy() > 0.0
            };
            let warm =
                start == 0.0 || c.machine_extruders_share_heater || (!used[nozzle] && c.prime_blob_enable) || going;
            let t = w.tool(k);
            if warm {
                t.start_heat = print;
                used[nozzle] = true;
            } else {
                t.start_heat = start;
                t.heat = Some(print);
            }
            if i == 0 && n == 0 {
                let own = t.heat.unwrap_or(t.start_heat);
                let heat = |(e, c): (usize, &Cfg)| if e == nozzle { own } else { c.material_standby_temperature };
                first = Some(nozzles.iter().enumerate().map(heat).collect());
                continue;
            }
            w.change(k, nozzles);
        }
        // `insertInLayerTempCommands`
        for k in ahead..ahead + own {
            let (t, trips) = w.both(k);
            let normal = t.heat.unwrap_or(t.start_heat);
            let mut now = normal;
            for (path, p) in trips.iter().enumerate().filter(|(_, p)| !p.travels()) {
                let heat = normal + p.config.heat;
                if (heat - now).abs() > 0.1 {
                    t.insert(Insert { path, after: 0.0, nozzle: t.nozzle, heat, id: 0 });
                    now = heat;
                }
            }
        }
    }
    for t in layers.iter_mut().flat_map(|l| &mut l.tools).filter(|t| t.inserts.len() > 1) {
        t.inserts.sort_by(|a, b| a.path.cmp(&b.path).then(a.after.total_cmp(&b.after)));
    }
    first
}
