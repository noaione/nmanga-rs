//! Workflows of nodes that process manga pages, as described in `docs/orchestra.md`.
//!
//! Like `nmanga-core`, nothing in here prints, asks questions or reads the config file.

#![forbid(unsafe_code)]

mod book;
mod graph;
#[cfg(feature = "pgrt")]
mod infer;
mod nodes;
mod open;
mod progress;
mod run;
mod save;

pub use book::check_book;
pub use graph::{Link, LoadError, Setup, Step, Workflow, check_file, load, read};
pub use nodes::{DefaultValue, Gives, Kind, NODES, NodeType, Param, ParamKind, Takes};
pub use progress::{Goal, NodeProgress, Progress, Work};
pub use run::{Observer, Options, RunError, run, volumes_done};
pub use save::Saved;
