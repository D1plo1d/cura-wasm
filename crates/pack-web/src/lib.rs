//! `gcode-pack` with plain numbers for its arguments, so that JavaScript needs no glue: see web/src/prusa.glue.js.

use std::cell::RefCell;

#[derive(Default)]
struct State {
    /// Name, what is known of it, G-code, flow and areas, for each file
    given: Vec<Vec<u8>>,
    made: Vec<u8>,
}
thread_local!(static STATE: RefCell<State> = RefCell::default());

/// Where to write the next `size` bytes: a file's name, then what is known of it, then its G-code, then its flow as pairs
/// of numbers and its areas, both of which can be empty (see `gcode_pack::File`), then the next file
#[no_mangle]
pub extern "C" fn give(size: usize) -> *mut u8 {
    STATE.with_borrow_mut(|s| {
        s.given.push(vec![0; size]);
        s.given.last_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr())
    })
}

/// Packs all that was given, and says how large it came out.
#[no_mangle]
pub extern "C" fn pack() -> usize {
    STATE.with_borrow_mut(|s| {
        let given = std::mem::take(&mut s.given);
        let text = |v: &[u8]| String::from_utf8_lossy(v).into_owned();
        let numbers = |v: &[u8]| -> Vec<f64> { v.as_chunks().0.iter().map(|b| f64::from_le_bytes(*b)).collect() };
        struct Rest {
            name: String,
            about: String,
            flow: Vec<(usize, f64)>,
            areas: Vec<f64>,
        }
        let given = given.as_chunks::<5>().0;
        let rest: Vec<Rest> = given
            .iter()
            .map(|[name, about, _, flow, areas]| Rest {
                name: text(name),
                about: text(about),
                flow: numbers(flow).as_chunks().0.iter().map(|[at, v]| (*at as usize, *v)).collect(),
                areas: numbers(areas),
            })
            .collect();
        let files: Vec<gcode_pack::File> = given
            .iter()
            .zip(&rest)
            .map(|(f, r)| gcode_pack::File {
                name: &r.name,
                about: &r.about,
                gcode: &f[2],
                flow: &r.flow,
                areas: &r.areas,
            })
            .collect();
        s.made = gcode_pack::pack(&files);
        s.made.len()
    })
}

/// Where what `pack` made is
#[no_mangle]
pub extern "C" fn made() -> *const u8 {
    STATE.with_borrow(|s| s.made.as_ptr())
}
