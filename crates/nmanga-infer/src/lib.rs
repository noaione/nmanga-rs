//! Upscaling and denoising with `.ummodel` packages, on top of `pemulih-gambar-rt`.
//!
//! Like `nmanga-core`, nothing in here prints, asks questions or reads the config file.

#![forbid(unsafe_code)]

pub mod backends;
mod fit;
pub mod package;
pub mod session;
