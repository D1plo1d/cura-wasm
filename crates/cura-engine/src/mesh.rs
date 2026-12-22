//! Models: STL, OBJ and 3MF files as triangles with shared corners.

use crate::geo::{FxMap, C};
use std::collections::HashMap;

/// A point in millimetres, as read from a file.
pub type P3 = [f32; 3];
/// A 3x3 matrix, by rows, and a shift.
pub type Transform = [f64; 12];

pub const IDENTITY: Transform = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

pub fn apply(m: &Transform, p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| m[r * 3] * p[0] + m[r * 3 + 1] * p[1] + m[r * 3 + 2] * p[2] + m[9 + r])
}

/// First `a`, then `b`.
pub fn compose(a: &Transform, b: &Transform) -> Transform {
    let mut m = [0.0; 12];
    for r in 0..3 {
        for c in 0..3 {
            m[r * 3 + c] = (0..3).map(|k| b[r * 3 + k] * a[k * 3 + c]).sum();
        }
    }
    let t = apply(b, [a[9], a[10], a[11]]);
    m[9..].copy_from_slice(&t);
    m
}

/// Triangles as they came: three corners each.
#[derive(Clone, Default, Debug)]
pub struct Model {
    pub corners: Vec<P3>,
}

impl Model {
    pub fn load(name: &str, data: &[u8]) -> Result<Model, String> {
        let end = name.rsplit('.').next().unwrap_or("").to_lowercase();
        let m = match end.as_str() {
            "obj" => obj(data)?,
            "3mf" => threemf(data)?,
            _ => stl(data)?,
        };
        if m.corners.is_empty() {
            return Err("There is no solid in this file.".into());
        }
        if m.corners.iter().flatten().any(|c| !c.is_finite()) {
            return Err("This file is damaged.".into());
        }
        Ok(m)
    }
    pub fn bounds(&self) -> (P3, P3) {
        let mut b = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &self.corners {
            for i in 0..3 {
                b.0[i] = b.0[i].min(p[i]);
                b.1[i] = b.1[i].max(p[i]);
            }
        }
        b
    }
}

fn stl(d: &[u8]) -> Result<Model, String> {
    let f = |i: usize| f32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    if d.len() >= 84 {
        let n = u32::from_le_bytes([d[80], d[81], d[82], d[83]]) as usize;
        // Some programs start binary files with "solid" too, so the size decides.
        if n > 0 && d.len() >= 84 + n * 50 && (!d.starts_with(b"solid") || d.len() < 84 + n * 50 + 512) {
            let mut corners = Vec::with_capacity(n * 3);
            for t in 0..n {
                let o = 84 + t * 50 + 12;
                for c in 0..3 {
                    corners.push(std::array::from_fn(|k| f(o + c * 12 + k * 4)));
                }
            }
            return Ok(Model { corners });
        }
    }
    let text = std::str::from_utf8(d).map_err(|_| "This is not an STL file.")?;
    let mut corners = vec![];
    let mut words = text.split_ascii_whitespace();
    while let Some(w) = words.next() {
        if w.eq_ignore_ascii_case("vertex") {
            let mut p = [0f32; 3];
            for v in &mut p {
                *v = words.next().and_then(|w| w.parse().ok()).ok_or("This STL file is damaged.")?;
            }
            corners.push(p);
        }
    }
    corners.truncate(corners.len() / 3 * 3);
    Ok(Model { corners })
}

fn obj(d: &[u8]) -> Result<Model, String> {
    let text = String::from_utf8_lossy(d);
    let mut v: Vec<P3> = vec![];
    let mut corners = vec![];
    for line in text.lines() {
        let mut w = line.split_ascii_whitespace();
        match w.next() {
            Some("v") => {
                let mut p = [0f32; 3];
                for c in &mut p {
                    *c = w.next().and_then(|w| w.parse().ok()).ok_or("This OBJ file is damaged.")?;
                }
                v.push(p);
            }
            Some("f") => {
                let face: Vec<P3> = w
                    .map(|w| {
                        let i: i64 = w.split('/').next().and_then(|i| i.parse().ok()).ok_or("bad face")?;
                        let i = if i < 0 { v.len() as i64 + i } else { i - 1 };
                        v.get(i as usize).copied().ok_or("bad face")
                    })
                    .collect::<Result<_, &str>>()
                    .map_err(|_| "This OBJ file is damaged.")?;
                for k in 1..face.len().saturating_sub(1) {
                    corners.extend([face[0], face[k], face[k + 1]]);
                }
            }
            _ => {}
        }
    }
    Ok(Model { corners })
}

/// The files in a zip archive whose names `want` accepts.
fn unzip(d: &[u8], want: impl Fn(&str) -> bool) -> Result<HashMap<String, Vec<u8>>, String> {
    let bad = || "This 3MF file is damaged.".to_string();
    let u16_at = |i: usize| d.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(bad);
    let u32_at =
        |i: usize| d.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(bad);
    let end = (0..d.len().saturating_sub(21)).rev().take(70_000).find(|&i| d[i..].starts_with(b"PK\x05\x06"));
    let end = end.ok_or_else(bad)?;
    let (n, mut at) = (u16_at(end + 10)?, u32_at(end + 16)?);
    let mut out = HashMap::new();
    for _ in 0..n {
        let (method, packed, size) = (u16_at(at + 10)?, u32_at(at + 20)?, u32_at(at + 24)?);
        let (a, b, c) = (u16_at(at + 28)?, u16_at(at + 30)?, u16_at(at + 32)?);
        let local = u32_at(at + 42)?;
        let name = String::from_utf8_lossy(d.get(at + 46..at + 46 + a).ok_or_else(bad)?).into_owned();
        at += 46 + a + b + c;
        if !want(&name) {
            continue;
        }
        let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let data = d.get(start..start + packed).ok_or_else(bad)?;
        let data = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, size.clamp(1, 1 << 30)).map_err(|_| bad())?,
            _ => return Err(bad()),
        };
        out.insert(name.trim_start_matches('/').to_string(), data);
    }
    Ok(out)
}

fn matrix(s: Option<&str>) -> Transform {
    let v: Vec<f64> = s.unwrap_or("").split_ascii_whitespace().filter_map(|w| w.parse().ok()).collect();
    if v.len() != 12 {
        return IDENTITY;
    }
    // 3MF writes points as rows, so the matrix is the other way round.
    [v[0], v[3], v[6], v[1], v[4], v[7], v[2], v[5], v[8], v[9], v[10], v[11]]
}

fn threemf(d: &[u8]) -> Result<Model, String> {
    let files = unzip(d, |n| n.ends_with(".model"))?;
    let mut docs = HashMap::new();
    for (name, data) in &files {
        let text = std::str::from_utf8(data).map_err(|_| "This 3MF file is damaged.")?;
        let options = roxmltree::ParsingOptions { nodes_limit: u32::MAX, ..Default::default() };
        let doc = roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())?;
        docs.insert(name.clone(), doc);
    }
    let main = docs.keys().find(|n| n.starts_with("3D/") && n.matches('/').count() == 1).cloned();
    let main = main.or_else(|| docs.keys().next().cloned()).ok_or("This 3MF file holds no model.")?;
    let mut corners = vec![];
    let unit = match docs[&main].root_element().attribute("unit") {
        Some("inch") => 25.4,
        Some("centimeter") => 10.0,
        Some("meter") => 1000.0,
        Some("micron") => 0.001,
        Some("foot") => 304.8,
        _ => 1.0,
    };
    fn path(n: roxmltree::Node) -> Option<String> {
        n.attributes().find(|a| a.name() == "path").map(|a| a.value().trim_start_matches('/').to_string())
    }
    fn object(
        docs: &HashMap<String, roxmltree::Document>,
        file: &str,
        id: &str,
        t: &Transform,
        depth: usize,
        out: &mut Vec<P3>,
    ) {
        let Some(doc) = docs.get(file).filter(|_| depth < 20) else {
            return;
        };
        let found = doc.descendants().find(|n| n.tag_name().name() == "object" && n.attribute("id") == Some(id));
        let Some(o) = found.filter(|o| o.attribute("type").unwrap_or("model") == "model") else {
            return;
        };
        for part in o.children() {
            match part.tag_name().name() {
                "mesh" => {
                    let kids = |n: &'static str| part.children().filter(move |c| c.tag_name().name() == n);
                    let num = |n: &roxmltree::Node, k: &str| n.attribute(k).and_then(|v| v.parse::<f64>().ok());
                    let v: Vec<P3> = kids("vertices")
                        .flat_map(|v| v.children().filter(|c| c.is_element()))
                        .map(|v| {
                            let p = ["x", "y", "z"].map(|k| num(&v, k).unwrap_or(0.0));
                            apply(t, p).map(|c| c as f32)
                        })
                        .collect();
                    for f in kids("triangles").flat_map(|v| v.children().filter(|c| c.is_element())) {
                        let i = ["v1", "v2", "v3"].map(|k| num(&f, k).unwrap_or(-1.0) as usize);
                        if i.iter().all(|&i| i < v.len()) {
                            out.extend(i.map(|i| v[i]));
                        }
                    }
                }
                "components" => {
                    for c in part.children().filter(|c| c.is_element()) {
                        let t = compose(&matrix(c.attribute("transform")), t);
                        let file = path(c).unwrap_or_else(|| file.to_string());
                        object(docs, &file, c.attribute("objectid").unwrap_or(""), &t, depth + 1, out);
                    }
                }
                _ => {}
            }
        }
    }
    let scale: Transform = [unit, 0.0, 0.0, 0.0, unit, 0.0, 0.0, 0.0, unit, 0.0, 0.0, 0.0];
    for item in docs[&main].descendants().filter(|n| n.tag_name().name() == "item") {
        let t = compose(&matrix(item.attribute("transform")), &scale);
        let file = path(item).unwrap_or_else(|| main.clone());
        object(&docs, &file, item.attribute("objectid").unwrap_or(""), &t, 0, &mut corners);
    }
    Ok(Model { corners })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point3 {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// Triangles that know which edges they share, ready to be sliced.
pub struct Mesh {
    pub v: Vec<Point3>,
    pub f: Vec<[u32; 3]>,
    /// Each triangle's edges: from corner k to the next
    pub e: Vec<[u32; 3]>,
    pub edges: usize,
    pub min: Point3,
    pub max: Point3,
}

impl Mesh {
    /// Corners within 30 microns of each other become one, as in CuraEngine.
    pub fn new(corners: impl Iterator<Item = [f64; 3]>) -> Mesh {
        const MELD: C = 30;
        let mut v: Vec<Point3> = vec![];
        let mut cells: FxMap<(i32, i32, i32), smallvec::SmallVec<[u32; 2]>> = FxMap::default();
        let mut ids: Vec<u32> = vec![];
        for p in corners {
            let [x, y, z] = p.map(|c| (c * 1000.0).round().clamp(-1e9, 1e9) as i32);
            let cell = [x, y, z].map(|c| (c as C + MELD / 2).div_euclid(MELD) as i32);
            let list = cells.entry((cell[0], cell[1], cell[2])).or_default();
            let near = |q: &Point3| {
                let d = [(q.x - x) as C, (q.y - y) as C, (q.z - z) as C];
                d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= MELD * MELD
            };
            ids.push(match list.iter().find(|&&i| near(&v[i as usize])) {
                Some(&i) => i,
                None => {
                    v.push(Point3 { x, y, z });
                    list.push(v.len() as u32 - 1);
                    v.len() as u32 - 1
                }
            });
        }
        let f: Vec<[u32; 3]> = ids
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .filter(|c| c[0] != c[1] && c[1] != c[2] && c[2] != c[0])
            .collect();
        let mut known: FxMap<(u32, u32), u32> = FxMap::default();
        known.reserve(f.len() * 3 / 2);
        let e = f
            .iter()
            .map(|c| {
                std::array::from_fn(|k| {
                    let (a, b) = (c[k], c[(k + 1) % 3]);
                    let n = known.len() as u32;
                    *known.entry((a.min(b), a.max(b))).or_insert(n)
                })
            })
            .collect();
        let edges = known.len();
        let fold = |g: fn(i32, i32) -> i32, s: i32| {
            v.iter().fold(Point3 { x: s, y: s, z: s }, |a, p| Point3 { x: g(a.x, p.x), y: g(a.y, p.y), z: g(a.z, p.z) })
        };
        let (min, max) = (fold(i32::min, i32::MAX), fold(i32::max, i32::MIN));
        Mesh { v, f, e, edges, min, max }
    }
}
