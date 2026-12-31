//! Projects: 3MF files, read as PrusaSlicer does it

use std::collections::BTreeMap;

use crate::files::{volume, Raw};
use crate::model::{after, put, sizes, Shape, HERE};
use crate::options::Settings;
use crate::slices::{Face, Place, V3};
use crate::text::real;
use crate::xml::{plain, read, Attributes, Event};
use crate::zip::{entries, Entry};

/// The file and the number that something has in it
type Name = (String, i32);
struct Object {
    copies: Vec<Place>,
    volumes: Vec<(Shape, Place, bool)>,
}
#[derive(Default)]
struct Mesh {
    corners: Vec<V3>,
    faces: Vec<Face>,
}
/// What the settings of a project say about an object: triangles of its parts, and whether each is printed
#[derive(Default)]
struct About {
    volumes: Vec<(u32, u32, bool)>,
}
#[derive(Default)]
struct Reader {
    /// Which file this is, or nothing for the first one
    path: String,
    objects: Vec<Object>,
    known: BTreeMap<Name, usize>,
    meshes: BTreeMap<Name, Mesh>,
    /// What each is made of. One that is only itself has a mesh.
    made_of: BTreeMap<Name, Vec<(Name, Place)>>,
    unit: f32,
    version: u32,
    /// From a version of PrusaSlicer that also wrote corners which are not used
    odd: bool,
    // The object and the remark that come now
    now: Option<(i32, usize)>,
    mesh: Mesh,
    parts: Vec<(Name, Place)>,
    remark: String,
    text: String,
}

fn whole(s: &str) -> i32 {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    let n = digits.bytes().take_while(u8::is_ascii_digit).count();
    let v = digits[..n].bytes().try_fold(0i64, |v, c| v.checked_mul(10)?.checked_add((c - b'0') as i64));
    let v = v.map(|v| if s.starts_with('-') { -v } else { v });
    v.and_then(|v| i32::try_from(v).ok()).unwrap_or(0)
}
/// `atoi`
fn first_whole(s: &str) -> i32 {
    whole(s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\u{b}'))
}
/// `get_transform_from_3mf_specs_string`
fn place(s: &str) -> Place {
    let mut words: Vec<&str> = s.split(' ').collect();
    let mut k = 0;
    // Only the blanks at both ends count.
    words.retain(|w| {
        k += 1;
        !w.is_empty() || k == 1
    });
    if s.ends_with(' ') {
        words.push("");
    }
    if words.len() != 12 {
        return HERE;
    }
    let num = |w: &str| {
        let w = w.trim_start_matches(|c: char| c.is_ascii_whitespace());
        real::<f64>(w.strip_prefix('+').unwrap_or(w).as_bytes()).map_or(0.0, |v| v.0)
    };
    std::array::from_fn(|r| std::array::from_fn(|c| num(words[c * 3 + r])))
}

impl Reader {
    fn path_of(&self, a: &Attributes) -> String {
        let p = a.text("p:path");
        if p.is_empty() {
            self.path.clone()
        } else {
            p
        }
    }
    fn start(&mut self, name: &str, a: &Attributes) -> Option<()> {
        let int = |key: &str| whole(a.raw(key));
        match name {
            "model" => {
                self.unit = match a.raw("unit") {
                    "micron" => 0.001,
                    "centimeter" => 10.0,
                    "inch" => 25.4,
                    "foot" => 304.8,
                    "meter" => 1000.0,
                    _ => 1.0,
                }
            }
            "object" => {
                self.mesh = Mesh::default();
                self.parts.clear();
                self.now = None;
                if ["", "model"].contains(&a.raw("type")) {
                    self.now = Some((int("id"), self.objects.len()));
                    self.objects.push(Object { copies: vec![], volumes: vec![] });
                }
            }
            "mesh" => self.mesh = Mesh::default(),
            "vertices" => self.mesh.corners.clear(),
            "vertex" => {
                let num = |key: &str| self.unit * real::<f32>(a.raw(key).as_bytes()).map_or(0.0, |v| v.0);
                self.mesh.corners.push([num("x"), num("y"), num("z")]);
            }
            "triangles" => self.mesh.faces.clear(),
            "triangle" => self.mesh.faces.push([int("v1"), int("v2"), int("v3")]),
            "components" => self.parts.clear(),
            "component" => {
                let of = (self.path_of(a), int("objectid"));
                if !self.known.contains_key(&of) && !self.made_of.contains_key(&of) {
                    return None;
                }
                self.parts.push((of, place(&a.text("transform"))));
            }
            "item" => {
                let of = (self.path_of(a), int("objectid"));
                self.copy(&of, &place(&a.text("transform")), 1)?;
            }
            "metadata" => {
                self.text.clear();
                let name = a.text("name");
                if !name.is_empty() {
                    self.remark = name;
                }
            }
            _ => {}
        }
        Some(())
    }
    fn end(&mut self, name: &str) -> Option<()> {
        match name {
            "object" => {
                let Some((id, index)) = self.now else { return Some(()) };
                let name = (self.path.clone(), id);
                if self.mesh.corners.is_empty() || self.mesh.faces.is_empty() {
                    self.objects.remove(index);
                    if self.parts.is_empty() {
                        self.known.remove(&name);
                        self.made_of.remove(&name);
                    } else {
                        self.made_of.entry(name).or_insert_with(|| self.parts.clone());
                    }
                } else {
                    let mesh = std::mem::take(&mut self.mesh);
                    self.meshes.entry(name.clone()).or_insert(mesh);
                    if self.known.contains_key(&name) {
                        return None;
                    }
                    self.known.insert(name.clone(), index);
                    self.made_of.entry(name.clone()).or_insert(vec![(name, HERE)]);
                }
            }
            "model" if self.path.is_empty() => {
                for &i in self.known.values() {
                    // The original does not count anew once one is gone.
                    if self.objects.get(i)?.copies.is_empty() {
                        self.objects.remove(i);
                    }
                }
                for p in self.objects.iter_mut().flat_map(|o| &mut o.copies) {
                    if sizes(p).contains(&0.0) {
                        *p = HERE;
                    }
                }
            }
            "metadata" => {
                let text = plain(&self.text, false)?;
                match &self.remark[..] {
                    "slic3rpe:Version3mf" => self.version = first_whole(&text) as u32,
                    "Application" => {
                        let versions = ["2.4.0-alpha1", "2.4.0-alpha2"];
                        self.odd = text.strip_prefix("PrusaSlicer-").is_some_and(|v| versions.contains(&v));
                    }
                    "slic3rpe:FdmSupportsPaintingVersion"
                    | "slic3rpe:SeamPaintingVersion"
                    | "slic3rpe:FuzzySkinPaintingVersion"
                    | "slic3rpe:MmPaintingVersion"
                        if first_whole(&text) as u32 > 2 =>
                    {
                        return None
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Some(())
    }
    /// `_create_object_instance`
    fn copy(&mut self, of: &Name, at: &Place, deep: usize) -> Option<()> {
        let parts = self.made_of.get(of).filter(|_| deep <= 10)?.clone();
        if parts.len() == 1 && parts[0].0 == *of {
            let i = *self.known.get(of)?;
            self.objects.get_mut(i)?.copies.push(*at);
        } else {
            for (part, own) in parts {
                self.copy(&part, &after(at, &own), deep + 1)?;
            }
        }
        Some(())
    }
    fn model(&mut self, e: &Entry, path: &str) -> Option<()> {
        self.path = path.into();
        read(&e.read().filter(|d| !d.is_empty())?, |e| {
            match e {
                Event::Start(name, a) => self.start(name, &a)?,
                Event::End(name) => self.end(name)?,
                Event::Text(t) => self.text.push_str(t),
            }
            Some(())
        })
    }
    /// `_generate_volumes`
    fn volumes(&mut self, object: usize, mesh: &Name, all: &[(u32, u32, bool)]) -> Option<()> {
        let mesh = self.meshes.get(mesh)?;
        let count = mesh.faces.len() as u32;
        let object = &mut self.objects[object];
        for &(first, last, printed) in all {
            if count <= first || count <= last || last < first {
                return None;
            }
            let mut faces = mesh.faces[first as usize..=last as usize].to_vec();
            let all = || faces.iter().flatten().copied();
            let (low, high) = (all().min()?, all().max()?);
            if low < 0 || high as usize >= mesh.corners.len() {
                return None;
            }
            let mut corners = mesh.corners[low as usize..=high as usize].to_vec();
            faces.iter_mut().flatten().for_each(|c| *c -= low);
            if self.odd {
                compact(&mut corners, &mut faces);
            }
            let mut size = volume(&corners, &faces);
            if self.version == 0 && object.copies.len() == 1 {
                let p = object.copies[0];
                corners.iter_mut().for_each(|c| *c = put(&p, *c).map(|v| v as f32));
                let part = |a: usize, b: usize, c: usize| p[0][a] * (p[1][b] * p[2][c] - p[1][c] * p[2][b]);
                size = (size as f64 * (part(0, 1, 2) - part(1, 0, 2) + part(2, 0, 1))) as f32;
                object.copies[0] = HERE;
            }
            if size < 0.0 {
                faces.iter_mut().for_each(|f| f.swap(1, 2));
            }
            let shape = Shape::new(String::new(), corners, faces);
            let at = shape.place();
            object.volumes.push((shape, at, printed));
        }
        Some(())
    }
}
/// `its_compactify_vertices`
fn compact(corners: &mut Vec<V3>, faces: &mut [Face]) {
    let mut used = vec![false; corners.len()];
    faces.iter().flatten().for_each(|c| used[*c as usize] = true);
    let mut new = vec![0; corners.len()];
    let kept = new.iter_mut().zip(&used).filter(|u| *u.1);
    kept.zip(0..).for_each(|((to, _), k)| *to = k);
    let mut k = 0;
    corners.retain(|_| {
        k += 1;
        used[k - 1]
    });
    faces.iter_mut().flatten().for_each(|c| *c = new[*c as usize]);
}

/// `_extract_model_config_from_archive`
fn about(d: &[u8]) -> Option<BTreeMap<i32, About>> {
    let mut out: BTreeMap<i32, About> = BTreeMap::new();
    let (mut now, mut volume) = (-1, None::<usize>);
    let mut settings = Settings::default();
    read(d, |e| {
        let Event::Start(name, a) = e else { return Some(()) };
        match name {
            "object" => {
                now = whole(a.raw("id"));
                if out.contains_key(&now) {
                    return None;
                }
                out.insert(now, About::default());
            }
            "volume" => {
                let all = &mut out.get_mut(&now)?.volumes;
                volume = Some(all.len());
                all.push((whole(a.raw("firstid")) as u32, whole(a.raw("lastid")) as u32, true));
            }
            "mesh" => return out.get(&now).filter(|o| !o.volumes.is_empty()).map(|_| ()),
            "metadata" => {
                let to = out.get_mut(&now)?;
                let (key, v) = (a.text("key"), a.text("value"));
                match a.raw("type") {
                    "object" if key == "name" => {}
                    "object" => drop(settings.read(&key, &v)),
                    "volume" => {
                        let Some(to) = volume.and_then(|i| to.volumes.get_mut(i)) else { return Some(()) };
                        match &key[..] {
                            "modifier" if v == "1" => to.2 = false,
                            "volume_type" => {
                                let others =
                                    ["1", "NegativeVolume", "ParameterModifier", "SupportEnforcer", "SupportBlocker"];
                                to.2 = !others.contains(&&v[..]);
                            }
                            "name" | "matrix" => {}
                            k if k.starts_with("source_") => {}
                            _ => drop(settings.read(&key, &v)),
                        }
                    }
                    _ => return None,
                }
            }
            _ => {}
        }
        Some(())
    })?;
    Some(out)
}

/// All that is printed in one, as one mesh
pub fn mesh(d: &[u8]) -> Option<Raw> {
    let files = entries(d)?;
    let same = |e: &&Entry, name: &str| e.name.eq_ignore_ascii_case(name);
    let links = files.iter().find(|e| same(e, "_rels/.rels"))?.read().unwrap_or_default();
    let mut first = String::new();
    // Nobody asks whether that can be read.
    let _ = read(&links, |e| {
        if let Event::Start("Relationship", a) = e {
            if a.text("Type") == "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel" {
                first = a.text("Target");
            }
        }
        Some(())
    });
    let mut r = Reader { unit: 1.0, ..Reader::default() };
    let is_model = |e: &&Entry| e.name.len() >= 6 && e.name.to_ascii_lowercase().ends_with(".model");
    let mut main = None;
    let mut some = false;
    for e in files.iter().filter(is_model) {
        let path = format!("/{}", e.name);
        if path == first {
            main = Some(e);
        } else {
            r.model(e, &path)?;
            some = true;
        }
    }
    if let Some(e) = main {
        r.model(e, "")?;
    } else if !some {
        return None;
    } else {
        // Their places are only set at the end of the first file.
        r.objects.iter_mut().flat_map(|o| &mut o.copies).for_each(|p| *p = HERE);
    }
    let settings = files.iter().filter(|e| same(e, "Metadata/Slic3r_PE_model.config"));
    let mut abouts = BTreeMap::new();
    for e in settings {
        for (id, one) in about(&e.read().filter(|d| !d.is_empty())?)? {
            if abouts.insert(id, one).is_some() {
                return None;
            }
        }
    }
    if r.version == 0 {
        for i in 0..r.objects.len() {
            while r.objects[i].copies.len() > 1 {
                let name = r.known.iter().find(|k| *k.1 == i)?.0.clone();
                let last = r.objects[i].copies.pop()?;
                r.objects.push(Object { copies: vec![last], volumes: vec![] });
                let count = r.meshes.get(&name)?.faces.len() as u32;
                r.volumes(r.objects.len() - 1, &name, &[(0, count.wrapping_sub(1), true)])?;
            }
        }
    }
    for (name, i) in r.known.clone() {
        r.objects.get(i)?;
        let count = r.meshes.get(&name)?.faces.len() as u32;
        let whole = [(0, count.wrapping_sub(1), true)];
        let all = abouts.get(&name.1).map_or(whole.to_vec(), |a| a.volumes.clone());
        if !r.objects[i].volumes.is_empty() {
            return None;
        }
        r.volumes(i, &name, &all)?;
    }
    if r.objects.is_empty() {
        return None;
    }
    let mut corners: Vec<V3> = vec![];
    let mut faces: Vec<Face> = vec![];
    for o in &mut r.objects {
        if let [(_, own, _)] = &mut o.volumes[..] {
            // A thing of one part is where that part is.
            let moved = |p: &Place| after(p, own);
            if let Some(p) = o.copies.first() {
                let at = |p: &Place| [p[0][3], p[1][3], p[2][3]];
                let (a, b) = (at(&moved(p)), at(p));
                let long = |v: [f64; 3]| v[0] * v[0] + (v[1] * v[1] + v[2] * v[2]);
                let far = long(std::array::from_fn(|k| a[k] - b[k]));
                if far > 1e-12 * 1e-12 * long(a).min(long(b)) {
                    for p in &mut o.copies {
                        let new = moved(p);
                        (0..3).for_each(|k| p[k][3] = new[k][3]);
                    }
                    (0..3).for_each(|k| own[k][3] = 0.0);
                }
            }
        }
        if o.copies.is_empty() {
            o.copies.push(HERE);
        }
        let mut one: Raw = (vec![], vec![]);
        let add = |to: &mut Raw, corners: &[V3], faces: &[Face]| {
            let n = to.0.len() as i32;
            to.0.extend_from_slice(corners);
            to.1.extend(faces.iter().map(|f| f.map(|c| c + n)));
        };
        let turn = |p: &Place, l: &[V3]| l.iter().map(|c| put(p, *c).map(|v| v as f32)).collect::<Vec<_>>();
        for (shape, own, _) in o.volumes.iter().filter(|v| v.2) {
            add(&mut one, &turn(own, &shape.corners), &shape.faces);
        }
        for p in &o.copies {
            let mut all = (std::mem::take(&mut corners), std::mem::take(&mut faces));
            add(&mut all, &turn(p, &one.0), &one.1);
            (corners, faces) = all;
        }
    }
    Some((corners, faces))
}
