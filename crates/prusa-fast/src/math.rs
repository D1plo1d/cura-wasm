//! The maths of the C library that PrusaSlicer is linked with: glibc's, or in the browser its functions from `prusa/libm`. Those
//! of Rust may differ in the last digit.

mod c {
    extern "C" {
        pub fn sin(x: f64) -> f64;
        pub fn cos(x: f64) -> f64;
        pub fn tan(x: f64) -> f64;
        pub fn asin(x: f64) -> f64;
        pub fn acos(x: f64) -> f64;
        pub fn atan(x: f64) -> f64;
        pub fn atan2(y: f64, x: f64) -> f64;
    }
}
macro_rules! of_c {
    ($($name:ident($($x:ident),*)),*) => {
        $(pub fn $name($($x: f64),*) -> f64 {
            // SAFETY: plain numbers in and out
            unsafe { c::$name($($x),*) }
        })*
    };
}
of_c!(sin(x), cos(x), tan(x), asin(x), acos(x), atan(x), atan2(y, x));
