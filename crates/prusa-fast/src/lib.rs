//! The parts of PrusaSlicer that take the most time, in Rust. `prusa/patches/faster.patch` has its C++ call them.
//! All of them give the same results as the code that they stand in for, to the bit.

pub mod arachne;
pub mod beading;
pub mod clipper;
pub mod deep;
pub mod diagram;
mod ffi;
mod geo;
mod math;
pub mod offset;
pub mod ops;
pub mod par;
pub mod slices;
pub mod walls;
