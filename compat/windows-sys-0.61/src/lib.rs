//! Re-exports the latest `windows-sys` as 0.61, so crates that accept 0.61 build
//! against the same bindings as the ones that ask for the latest directly.
#![no_std]

pub use windows_sys_101::*;
