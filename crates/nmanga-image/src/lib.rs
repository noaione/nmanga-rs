//! The parts of nmanga that work on images.
//!
//! Like `nmanga-core`, nothing in here prints, asks questions or reads the config file.

#![forbid(unsafe_code)]

pub mod codec;
pub mod color;
pub mod deblur;
pub mod levels;
pub mod light;
pub mod optimize;
pub mod original_size;
pub mod png;
pub mod posterize;
pub mod quality;
pub mod resize;
pub mod spreads;
pub mod tag;
pub mod threads;
