//! Threads are web workers that the page starts: each calls `run_thread` and stays in it.

use prusa_engine::par;
use wasm_bindgen::prelude::*;

/// Runs in a worker of its own until the page closes.
#[wasm_bindgen]
pub fn run_thread() {
    par::work();
}
/// Says how many there are besides the slicer's own worker, which slices too.
#[wasm_bindgen]
pub fn start_threads(count: usize) {
    par::expect(count);
}
