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
pub use nodes::{DefaultValue, Gives, Group, Kind, NODES, NodeType, Param, ParamKind, Takes};
pub use progress::{Goal, NodeProgress, Progress, Work, rate};
pub use run::{Observer, Options, Picture, Preview, Previewer, RunError, Shown, run, volumes_done};
pub use save::Saved;
