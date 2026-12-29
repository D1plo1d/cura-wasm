//! `gcode-pack` with plain numbers for its arguments, so that JavaScript needs no glue: see web/src/prusa.glue.js.

use std::cell::RefCell;

#[derive(Default)]
struct State {
    /// Name, what is known of it, and G-code, for each file
    given: Vec<Vec<u8>>,
    made: Vec<u8>,
}
thread_local!(static STATE: RefCell<State> = RefCell::default());

/// Where to write the next `size` bytes: a file's name, then what is known of it, then its G-code, then the next file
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
        let about: Vec<[String; 2]> = given.chunks_exact(3).map(|f| [text(&f[0]), text(&f[1])]).collect();
        let files: Vec<gcode_pack::File> = given
            .chunks_exact(3)
            .zip(&about)
            .map(|(f, [name, about])| gcode_pack::File { name, about, gcode: &f[2], flow: &[], areas: &[] })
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
