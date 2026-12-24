//! In which order files with one model each can be printed while the finished ones stay on the bed.

use crate::Object;
use serde_json::{Map, Value as Json};

type Box2 = [f64; 4];

/// The order, and whether the bed has to be cleared after each. Boxes stand for the models, so it is sooner said that
/// it has to than in the original (`OneAtATimeIterator`).
pub fn order(objects: &[Object], groups: &[Vec<usize>], s: &Map<String, Json>) -> (Vec<usize>, bool) {
    let v = |k: &str| s.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(0.0);
    let on = |k: &str| s.get(k).is_some_and(|b| *b == true || *b == "True");
    let models = |g: &[usize]| -> Vec<usize> { g.iter().copied().filter(|&k| objects[k].role.is_none()).collect() };
    let all: Vec<(Box2, f64)> = groups
        .iter()
        .map(|g| {
            let mut b = ([f64::MAX, f64::MAX, f64::MIN, f64::MIN], 0f64);
            // Supports can stand beside the model.
            let wide = if on("support_enable") { 5.0 } else { 0.0 };
            for o in models(g).into_iter().map(|k| &objects[k]) {
                for k in 0..2 {
                    b.0[k] = b.0[k].min(o.reach[0][k] - wide);
                    b.0[k + 2] = b.0[k + 2].max(o.reach[1][k] + wide);
                }
                b.1 = b.1.max(o.reach[1][2]);
            }
            b
        })
        .collect();
    let same: Vec<usize> = (0..groups.len()).collect();
    if groups.len() < 2 {
        return (same, false);
    }
    // How far the first layer reaches around a model
    let line = v("skirt_brim_line_width");
    let edge = match s.get("adhesion_type").and_then(Json::as_str) {
        Some("brim") => v("brim_width"),
        Some("raft") => v("raft_margin"),
        Some("skirt") => v("skirt_gap") + v("skirt_line_count") * line,
        _ => 0.0,
    };
    // How far the head reaches around the nozzle
    let mut head: Box2 = [0.0; 4];
    let shape = s.get("machine_head_with_fans_polygon").cloned().unwrap_or(Json::Null);
    let shape = shape.as_str().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(shape);
    for p in shape.as_array().into_iter().flatten() {
        for k in 0..2 {
            let c = p[k].as_f64().unwrap_or(0.0);
            head[k] = head[k].min(c);
            head[k + 2] = head[k + 2].max(c);
        }
    }
    let known = head != [0.0; 4] && v("gantry_height") > 0.0 && !on("machine_belt");
    // Whether `b` can be printed while `a` is still there. Nothing passes under the gantry that is higher.
    let after = |a: usize, b: usize| {
        let (done, now) = (&all[a], &all[b]);
        let apart = |k: usize| {
            let room = [2.0 * edge, edge + head[k + 2]].into_iter().fold(0.0, f64::max);
            let back = [2.0 * edge, edge - head[k]].into_iter().fold(0.0, f64::max);
            now.0[k + 2] + room < done.0[k] || now.0[k] - back > done.0[k + 2]
        };
        done.1 <= v("gantry_height") && (apart(0) || apart(1))
    };
    let mut left = same.clone();
    // Low ones first
    left.sort_by(|a, b| all[*a].1.total_cmp(&all[*b].1));
    let mut out = vec![];
    while known && !left.is_empty() {
        let Some(k) = left.iter().position(|&a| left.iter().all(|&b| a == b || after(a, b))) else { break };
        out.push(left.remove(k));
    }
    if out.len() == groups.len() {
        (out, false)
    } else {
        (same, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_ones_first_and_far_apart() {
        let object = |x: f64, high: f64| Object {
            index: 0,
            thing: 0,
            place: cura_engine::mesh::IDENTITY,
            name: String::new(),
            nozzle: 0,
            own: Map::new(),
            role: None,
            reach: [[x, -10.0, 0.0], [x + 20.0, 10.0, high]],
        };
        let s = serde_json::json!({ "machine_head_with_fans_polygon": [[-26, 34], [-26, -32], [32, -32], [32, 34]],
            "gantry_height": 25, "adhesion_type": "skirt", "skirt_gap": 3, "skirt_line_count": 1, "skirt_brim_line_width": 0.4 });
        let s = s.as_object().unwrap();
        let of = |list: &[Object]| order(list, &(0..list.len()).map(|k| vec![k]).collect::<Vec<_>>(), s);
        assert_eq!(of(&[object(-80.0, 40.0), object(0.0, 20.0)]), (vec![1, 0], false));
        assert_eq!(of(&[object(-80.0, 40.0), object(0.0, 30.0)]), (vec![0, 1], true));
        assert_eq!(of(&[object(-40.0, 10.0), object(0.0, 10.0)]), (vec![0, 1], true));
        // The nozzle is not in the middle of the head.
        assert_eq!(of(&[object(0.0, 10.0), object(52.0, 11.0)]), (vec![0, 1], false));
        assert_eq!(of(&[object(0.0, 10.0)]), (vec![0], false));
    }
}
