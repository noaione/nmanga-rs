//! The parts of nmanga that work on EPUB and PDF files.
//!
//! Like `nmanga-core`, nothing in here prints, asks questions or reads the config file.

#![forbid(unsafe_code)]

pub mod epub;
pub mod pdf;
