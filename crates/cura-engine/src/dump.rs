//! Writes down what each stage makes, one line per outline, to hold against CuraEngine's own.
//! Only when `CURA_DUMP` names a file.

use crate::geo::{Pt, Shape};
use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

fn file() -> Option<&'static Mutex<File>> {
    static FILE: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    if cfg!(target_arch = "wasm32") {
        return None;
    }
    FILE.get_or_init(|| Some(Mutex::new(File::create(std::env::var_os("CURA_DUMP")?).ok()?))).as_ref()
}

pub fn on() -> bool {
    file().is_some()
}

/// Whether to write down the skeletons as well, which are large
pub fn nodes() -> bool {
    static NODES: OnceLock<bool> = OnceLock::new();
    on() && *NODES.get_or_init(|| std::env::var_os("CURA_NODES").is_some())
}

pub fn text(s: &str) {
    if let Some(f) = file() {
        _ = f.lock().unwrap().write_all(s.as_bytes());
    }
}

pub fn points(p: &[Pt]) -> String {
    let xy: String = p.iter().map(|p| format!(" {} {}", p.x, p.y)).collect();
    format!("{}{xy}", p.len())
}

pub fn text_line(stage: &str, layer: usize, p: &[Pt]) {
    if on() {
        text(&format!("{stage} {layer} {}\n", points(p)));
    }
}

pub fn shape(stage: &str, layer: usize, s: &Shape) {
    if on() {
        let all: String = s.0.iter().map(|p| format!("{stage} {layer} {}\n", points(p))).collect();
        text(&format!("{all}{stage} {layer} -\n"));
    }
}

pub fn lines(stage: &str, layer: usize, all: &[Vec<crate::arachne::Line>]) {
    if on() {
        let mut t = String::new();
        for l in all.iter().flatten() {
            let (o, c) = (if l.odd { "o" } else { "" }, if l.closed { "c" } else { "" });
            t += &format!("{stage} {layer} {} i{}{o}{c}", l.j.len(), l.inset);
            l.j.iter().for_each(|j| t += &format!(" {} {} {}", j.p.x, j.p.y, j.w));
            t.push('\n');
        }
        text(&format!("{t}{stage} {layer} -\n"));
    }
}

thread_local! {
    static AT: std::cell::Cell<(usize, u8)> = const { std::cell::Cell::new((0, 1)) };
}
/// Which layer this thread is at work on, and on what, by CuraEngine's `SectionType`
pub fn at(layer: usize, section: u8) {
    AT.with(|l| l.set((layer, section)));
}
pub fn section(section: u8) {
    AT.with(|l| l.set((l.get().0, section)));
}
pub fn here(stage: &str) -> (String, usize) {
    let (layer, section) = AT.with(|l| l.get());
    (format!("{stage}{section}"), layer)
}
/// The same for lines and shapes made anywhere
pub fn shape_here(stage: &str, s: &Shape) {
    if on() {
        let (stage, layer) = here(stage);
        shape(&stage, layer, s);
    }
}
pub fn lines_here(stage: &str, all: &[Vec<crate::arachne::Line>]) {
    if on() {
        let (stage, layer) = here(stage);
        lines(&stage, layer, all);
    }
}
