//! The maths of the C library that PrusaSlicer is linked with: glibc's, or in the browser the same functions in Rust. Those of other
//! libraries may differ in the last digit.

#[cfg(target_os = "unknown")]
pub use crate::glibc::{acos, asin, asinf, atan, atan2, cos, cosf, hypot, sin, sinf, tan, tanf};

#[cfg(not(target_os = "unknown"))]
mod c {
    extern "C" {
        pub fn sin(x: f64) -> f64;
        pub fn cos(x: f64) -> f64;
        pub fn tan(x: f64) -> f64;
        pub fn asin(x: f64) -> f64;
        pub fn acos(x: f64) -> f64;
        pub fn atan(x: f64) -> f64;
        pub fn atan2(y: f64, x: f64) -> f64;
        pub fn hypot(x: f64, y: f64) -> f64;
        pub fn sinf(x: f32) -> f32;
        pub fn cosf(x: f32) -> f32;
        pub fn tanf(x: f32) -> f32;
        pub fn asinf(x: f32) -> f32;
    }
}
#[cfg(not(target_os = "unknown"))]
macro_rules! of_c {
    ($t:ty: $($name:ident($($x:ident),*)),*) => {
        $(pub fn $name($($x: $t),*) -> $t {
            // SAFETY: plain numbers in and out
            unsafe { c::$name($($x),*) }
        })*
    };
}
#[cfg(not(target_os = "unknown"))]
of_c!(f64: sin(x), cos(x), tan(x), asin(x), acos(x), atan(x), atan2(y, x), hypot(x, y));
#[cfg(not(target_os = "unknown"))]
of_c!(f32: sinf(x), cosf(x), tanf(x), asinf(x));
