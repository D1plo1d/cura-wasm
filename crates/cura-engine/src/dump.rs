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

pub fn text(s: &str) {
    if let Some(f) = file() {
        _ = f.lock().unwrap().write_all(s.as_bytes());
    }
}

pub fn points(p: &[Pt]) -> String {
    let xy: String = p.iter().map(|p| format!(" {} {}", p.x, p.y)).collect();
    format!("{}{xy}", p.len())
}

pub fn shape(stage: &str, layer: usize, s: &Shape) {
    if on() {
        let all: String = s.0.iter().map(|p| format!("{stage} {layer} {}\n", points(p))).collect();
        text(&format!("{all}{stage} {layer} -\n"));
    }
}
