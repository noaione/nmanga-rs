//! The parts of nmanga that need no image code.
//!
//! Nothing in here prints, asks questions or reads the config file, so the command line and a
//! GUI can both use it.

#![forbid(unsafe_code)]

pub mod archive;
pub mod export;
pub mod naming;
pub mod number;
pub mod rename;
