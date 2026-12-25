//! Files that are out there have to stay readable. `v1.printpack` was made by the first version; it is not to be made
//! again when something changes.

use gcode_pack::{check::crc, Pack};

const NAMES: [(&str, u64); 3] = [("creality_ender3", 102573), ("prusa_i3_mk3", 116168), ("sovol_sv06", 81922)];
const SUMS: [u32; 3] = [0xbe58ec42, 0x17633bdc, 0x45988877];

#[test]
fn first_version() {
    let data = include_bytes!("v1.printpack");
    let p = Pack::new(data).unwrap();
    let found: Vec<_> = (0..p.files.len()).map(|k| crc(&p.unpack(data, k).unwrap())).collect();
    let names: Vec<_> = p.files.iter().map(|f| (f.name.as_str(), f.size)).collect();
    assert_eq!(names, NAMES);
    assert_eq!(found, SUMS);
}
