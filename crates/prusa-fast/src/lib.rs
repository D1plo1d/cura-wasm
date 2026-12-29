//! The parts of PrusaSlicer that take the most time, in Rust. `prusa/patches/faster.patch` has its C++ call them.
//! All of them give the same results as the code that they stand in for, to the bit.

pub mod clipper;
mod ffi;
mod math;
pub mod offset;
mod sort;
