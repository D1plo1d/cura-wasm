//! Rayon on web workers: each worker runs one of its threads.

use std::sync::{Condvar, Mutex};
use wasm_bindgen::prelude::*;

static WAITING: Mutex<Vec<rayon::ThreadBuilder>> = Mutex::new(vec![]);
static CAME: Condvar = Condvar::new();

/// Runs in a worker of its own until the page closes.
#[wasm_bindgen]
pub fn run_thread() {
    let mut list = WAITING.lock().unwrap();
    let thread = loop {
        match list.pop() {
            Some(t) => break t,
            None => list = CAME.wait(list).unwrap(),
        }
    };
    drop(list);
    thread.run();
}

/// Call this once the workers are up. It waits for them, so never on the page's own thread.
#[wasm_bindgen]
pub fn start_threads(count: usize) -> Result<(), JsError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(count)
        .spawn_handler(|t| {
            WAITING.lock().unwrap().push(t);
            CAME.notify_one();
            Ok(())
        })
        .build_global()
        .map_err(|e| JsError::new(&e.to_string()))
}
