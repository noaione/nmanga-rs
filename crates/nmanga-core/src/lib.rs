//! The parts of nmanga that need no image code.
//!
//! Nothing in here prints or asks questions, and only [`config`] knows about the config file, so
//! the command line and a GUI can both use it.

#![forbid(unsafe_code)]

pub mod archive;
pub mod cancel;
pub mod chapters;
pub mod config;
pub mod contents;
pub mod export;
pub mod naming;
pub mod number;
pub mod release;
pub mod rename;
pub mod times;
