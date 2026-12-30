//! The parts of PrusaSlicer that take the most time, in Rust. `prusa/patches/faster.patch` has its C++ call them.
//! All of them give the same results as the code that they stand in for, to the bit.

pub mod arachne;
pub mod beading;
pub mod clipper;
pub mod cubes;
pub mod deep;
pub mod diagram;
pub mod edges;
pub mod elephant;
pub mod ensure;
pub mod external;
mod ffi;
mod geo;
pub mod grow;
pub mod inside;
pub mod join;
pub mod lightning;
pub mod lines;
mod math;
pub mod medial;
pub mod memo;
pub mod near;
pub mod offset;
pub mod ops;
pub mod order;
pub mod over;
pub mod par;
pub mod patterns;
pub mod rows;
pub mod rstar;
pub mod slices;
pub mod surfaces;
pub mod walls;
