//! Checks and runs a workflow in the background.

use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::Context;
use nmanga_core::cancel::CancelToken;
use nmanga_core::config::{self, Config};
use nmanga_core::number::Volume;
use nmanga_core::times::current_year;
use nmanga_orchestra::{
    Goal, LoadError, NodeProgress, Observer, Options, Progress, RunError, Saved, Setup, Work,
    Workflow, check_file, run,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::crash::{GONE, caught};
use crate::parts::Level;
use crate::plan::count;

/// A workflow with all that a run depends on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Order {
    pub file: Value,
    /// Relative paths in the workflow count from its folder.
    pub path: Option<PathBuf>,
    /// The inputs that have a value.
    pub values: Vec<(String, String)>,
    pub book: Option<PathBuf>,
    /// Those of the book to run, with commas between them. Empty for all of them.
    pub volumes: String,
    pub is_recursive: bool,
}

/// What the messages say to those who use the command line, and what that is in the window.
const WORDS: [(&str, &str); 7] = [
    ("no value for the inputs", "Fill in the inputs"),
    (", give each with `--set NAME=VALUE`", ""),
    (", or a book given with `--book`", ", or a book file"),
    (
        "it needs a book, give one with `--book`",
        "it needs a book file",
    ),
    (", given with `--book`,", ""),
    ("`--recursive`", "\"Once for each volume inside\""),
    ("`-f`", "\"Replace files that exist\""),
];
/// How the only mistake starts that is not one of the workflow.
const NO_VALUE: &str = "Fill in";

pub fn in_window(text: &str) -> String {
    let words = WORDS.iter();
    words.fold(text.to_owned(), |text, (from, to)| text.replace(from, to))
}

impl Order {
    /// For a look at one page. Nothing is saved then, so it does not matter where to. Only a recursive
    /// workflow keeps where it saves to, as that is not one of its volumes.
    pub fn without_targets(mut self) -> Self {
        let nowhere = env::temp_dir().join("nmanga-preview").display().to_string();
        let mut used = Vec::new();
        let is_recursive = self.is_recursive && self.book.is_none();
        let values = &self.values;
        let is_known = |params: &Map<String, Value>| {
            let path = params.get("path").and_then(Value::as_str);
            path.is_some_and(|path| match path.strip_prefix('$') {
                Some(name) => values.iter().any(|(given, _)| given == name),
                None => !path.is_empty(),
            })
        };
        let nodes = self.file.get_mut("nodes").and_then(Value::as_object_mut);
        for node in nodes.into_iter().flat_map(|nodes| nodes.values_mut()) {
            let kind = node.get("type").and_then(Value::as_str);
            if kind.is_some_and(|kind| kind.starts_with("save_"))
                && let Some(node) = node.as_object_mut()
            {
                let params = node.entry("params").or_insert_with(|| Map::new().into());
                if let Some(params) = params.as_object_mut()
                    && !(is_recursive && is_known(params))
                {
                    params.insert("path".into(), nowhere.clone().into());
                }
            }
            let params = node.get("params").and_then(Value::as_object);
            let params = params.into_iter().flat_map(Map::values);
            let inputs = params.filter_map(|value| value.as_str()?.strip_prefix('$'));
            used.extend(inputs.map(str::to_owned));
        }
        let inputs = self.file.get("inputs").and_then(Value::as_object);
        for name in inputs.into_iter().flat_map(Map::keys) {
            if !used.contains(name) && !self.values.iter().any(|(given, _)| given == name) {
                self.values.push((name.clone(), nowhere.clone()));
            }
        }
        self
    }

    pub fn load(&self) -> Result<Workflow, Vec<String>> {
        let one = |text: String| vec![in_window(&text)];
        let volumes = self.volumes.split(',').map(str::trim);
        let volumes: Vec<Volume> = volumes
            .filter(|volume| self.book.is_some() && !volume.is_empty())
            .map(|volume| volume.parse().map_err(|error| one(format!("{error}"))))
            .collect::<Result<_, _>>()?;
        let config = config::default_path().filter(|_| !cfg!(test));
        let config = config.map_or_else(|| Ok(Config::default()), |path| Config::load(&path));
        let setup = Setup {
            book: self.book.as_deref(),
            volumes: &volumes,
            recursive: self.is_recursive && self.book.is_none(),
            defaults: config.map_err(|error| one(error.to_string()))?.defaults,
            year: current_year(),
        };
        let current = env::current_dir().map_err(|error| one(error.to_string()))?;
        let path = self.path.as_deref().unwrap_or(Path::new("workflow.json"));
        check_file(&self.file, path, &self.values, &current, &setup).map_err(|error| match error {
            LoadError::Mistakes { mistakes, .. } => {
                mistakes.iter().map(|text| in_window(text)).collect()
            }
            error => one(error.to_string()),
        })
    }
}

/// What is wrong with a workflow, or could be.
#[derive(Default)]
pub struct Findings {
    pub mistakes: Vec<String>,
    pub warnings: Vec<String>,
}

impl Findings {
    /// Whether only the values of inputs are missing.
    pub fn level(mistake: &str) -> Level {
        match mistake.starts_with(NO_VALUE) {
            true => Level::Info,
            false => Level::Error,
        }
    }
}

/// Checks a workflow whenever it changes. That reads files, so it is not done while drawing.
#[derive(Default)]
pub struct Checker {
    order: Option<Order>,
    pub(super) checking: Option<Receiver<Findings>>,
    /// `None` until the first check is done.
    pub findings: Option<Findings>,
}

impl Checker {
    /// For when files may have changed.
    pub fn check_again(&mut self) {
        self.order = None;
    }

    pub fn follow(&mut self, order: Order, context: &Context) {
        if let Some(checking) = &self.checking {
            match checking.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(findings) => self.findings = Some(findings),
                Err(TryRecvError::Disconnected) => {
                    let mistakes = vec![GONE.to_owned()];
                    self.findings = Some(Findings {
                        mistakes,
                        ..Findings::default()
                    });
                }
            }
            self.checking = None;
        }
        if self.order.as_ref() == Some(&order) {
            return;
        }
        let (sender, receiver) = channel();
        let (context, checked) = (context.clone(), order.clone());
        thread::spawn(move || {
            let loaded = caught(|| Ok(checked.load()));
            let findings = match loaded.unwrap_or_else(|crash| Err(vec![crash])) {
                Ok(workflow) => Findings {
                    warnings: workflow.warnings,
                    mistakes: Vec::new(),
                },
                Err(mistakes) => Findings {
                    mistakes,
                    warnings: Vec::new(),
                },
            };
            let _ = sender.send(findings);
            context.request_repaint();
        });
        (self.order, self.checking) = (Some(order), Some(receiver));
    }
}

pub enum Told {
    /// It is fine, and starts now.
    Started(Board),
    Say(Level, String),
    /// A `confirm` node waits for the answer. Without one it is a no.
    Ask(String, Sender<bool>),
    Done(Result<Vec<Saved>, (Level, String)>),
}

/// A run in the background.
pub struct Job {
    pub told: Receiver<Told>,
    pub cancel: CancelToken,
    pub start: Instant,
}

/// Tells the window about a run.
struct Teller {
    sender: Sender<Told>,
    context: Context,
    progress: Arc<Mutex<Progress>>,
}

impl Teller {
    fn tell(&self, what: Told) {
        // Without a window there is nobody to tell.
        let _ = self.sender.send(what);
        self.context.request_repaint();
    }

    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where models keep what they made for the GPU.
pub fn cache_dir() -> Option<PathBuf> {
    config::local_folder().map(|folder| folder.join("pgrt"))
}

/// The window looks at the progress itself from time to time, so that is not told.
impl Observer for Teller {
    fn volume_started(&self, volume: &str, at: usize, of: usize) {
        self.progress().next_volume();
        let text = format!("Starting {volume} ({at} of {of})");
        self.tell(Told::Say(Level::Info, text));
    }

    fn confirm(&self, _: &str, text: &str) -> Result<bool, String> {
        let (reply, answer) = channel();
        self.tell(Told::Ask(text.to_owned(), reply));
        Ok(answer.recv().unwrap_or(false))
    }

    fn note(&self, node: &str, text: &str) {
        self.tell(Told::Say(Level::Info, format!("`{node}`: {text}")));
    }

    fn warning(&self, text: &str) {
        self.tell(Told::Say(Level::Warning, in_window(text)));
    }

    fn pages_due(&self, step: usize, pages: usize) {
        self.progress().due(step, pages);
    }

    fn node_started(&self, step: usize) {
        self.progress().started(step);
    }

    fn node_stopped(&self, step: usize, took: Duration) {
        self.progress().stopped(step, took);
    }

    fn pixels_done(&self, step: usize, pixels: u64, gpu: Option<Duration>) {
        self.progress().pixels(step, pixels, gpu);
    }

    fn page_passed(&self, step: usize, output: usize) {
        self.progress().passed(step, output);
    }

    fn page_packed(&self, step: usize) {
        self.progress().packed(step);
    }
}

impl Job {
    pub fn start(order: Order, threads: u32, force: bool, context: &Context) -> Self {
        let cancel = CancelToken::default();
        let options = Options {
            threads,
            force,
            cache_dir: cache_dir(),
            cancel: cancel.clone(),
        };
        let (sender, told) = channel();
        let context = context.clone();
        thread::spawn(move || {
            let loaded = caught(|| Ok(order.load()));
            let workflow = loaded.unwrap_or_else(|crash| Err(vec![crash]));
            let progress = match &workflow {
                Ok(workflow) => Progress::new(workflow),
                Err(_) => Progress(Vec::new()),
            };
            let teller = Teller {
                sender,
                context,
                progress: Arc::new(Mutex::new(progress)),
            };
            let done = match workflow {
                Err(mistakes) => Err((Level::Error, mistakes.join("\n"))),
                Ok(workflow) => {
                    teller.tell(Told::Started(Board {
                        names: workflow
                            .steps
                            .iter()
                            .map(|step| step.name.clone())
                            .collect(),
                        progress: teller.progress.clone(),
                        end: None,
                    }));
                    let done = caught(|| Ok(run(&workflow, &options, &teller).map_err(failed)));
                    done.unwrap_or_else(|crash| Err((Level::Error, crash)))
                }
            };
            teller.tell(Told::Done(done));
        });
        Self {
            told,
            cancel,
            start: Instant::now(),
        }
    }
}

/// What to say of a run that did not finish.
fn failed(error: RunError) -> (Level, String) {
    let inner = match &error {
        RunError::Volume { error, .. } => error,
        error => error,
    };
    let level = match inner {
        RunError::Cancelled(_) | RunError::Stopped { .. } => Level::Warning,
        _ => Level::Error,
    };
    let text = match &error {
        // They say themselves what was saved.
        RunError::Volume { .. } | RunError::Stuck { .. } => error.to_string(),
        RunError::Cancelled(_) => "Stopped, nothing was saved.".to_owned(),
        error => format!("{error}\nNothing was saved."),
    };
    (level, in_window(&text))
}

/// How far each node of a run is, or was at its end.
pub struct Board {
    names: Vec<String>,
    progress: Arc<Mutex<Progress>>,
    /// Whether all of it was done.
    end: Option<bool>,
}

/// What a node shows of a run.
pub struct Status {
    pub text: String,
    /// On a line of its own, as nodes are narrow. Empty if it is not known.
    pub speed: String,
    /// From 0 to 1, while it works.
    pub part: Option<f32>,
    pub level: Level,
    /// It has a page right now.
    pub is_working: bool,
}

/// `4 color, 161 gray`, or `165 pages`.
fn pages(node: &NodeProgress, passed: &[usize]) -> String {
    if node.outputs.is_empty() {
        return count(passed.iter().sum(), "page");
    }
    let each = passed.iter().zip(node.outputs);
    let each = each.map(|(pages, output)| format!("{pages} {output}"));
    each.collect::<Vec<_>>().join(", ")
}

/// `6.2s`, or `1:02:03` from a minute on.
pub fn clock(time: Duration) -> String {
    match time.as_secs() {
        0..60 => format!("{:.1}s", time.as_secs_f64()),
        seconds => minutes(seconds),
    }
}

/// `0:42`, or `1:02:03` from an hour on.
fn minutes(seconds: u64) -> String {
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    match hours {
        0 => format!("{minutes}:{:02}", seconds % 60),
        _ => format!("{hours}:{minutes:02}:{:02}", seconds % 60),
    }
}

/// `52.0 MPx/s · 3.3 img/s`
fn speed(work: &Work) -> String {
    let speeds = work.speeds().into_iter();
    let known: Vec<_> = speeds.filter(|speed| !speed.is_empty()).collect();
    known.join(" · ")
}

fn status(node: &NodeProgress, goal: Goal, end: Option<bool>) -> Status {
    let quiet = |text: String| Status {
        text,
        speed: String::new(),
        part: None,
        level: Level::Info,
        is_working: false,
    };
    let work = match end {
        Some(true) => Some(&node.earlier),
        _ => goal.reached.then_some(&node.now),
    };
    if let Some(work) = work {
        let (text, took) = (pages(node, &work.passed), clock(work.took));
        return Status {
            speed: speed(work),
            ..quiet(format!("{text} · {took}"))
        };
    }
    let (at, word) = match node.packed {
        0 => (node.sum(), ""),
        packed => (packed, " packed"),
    };
    let text = match goal.pages {
        Some(goal) => format!("{at} of {goal}{word}"),
        None => format!("{}{word}", count(at, "page")),
    };
    if end.is_some() {
        return Status {
            level: Level::Error,
            ..quiet(format!("not done, {text}"))
        };
    }
    if node.waits && node.due.is_none() {
        return quiet(match goal.pages {
            Some(goal) => format!("waits for all, {} of {goal}", node.looked.min(goal)),
            None => format!("waits for all, {} here", node.looked),
        });
    }
    let now = Instant::now();
    let text = match node.left(goal, now) {
        Some(left) => format!("{text} · eta {}", minutes(left.as_secs())),
        None => text,
    };
    Status {
        // Packing has a speed of its own.
        speed: match node.packed {
            0 => speed(&node.so_far(now)),
            _ => String::new(),
        },
        part: goal.pages.map(|goal| at as f32 / goal.max(1) as f32),
        ..quiet(text)
    }
}

impl Board {
    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `is_done` if nothing went wrong. The numbers are then those of all volumes.
    pub fn end(&mut self, is_done: bool) {
        self.end = Some(is_done);
        if is_done {
            self.progress().next_volume();
        }
    }

    /// From 0 to 1, how much of the volume that runs is done. Each node counts the same.
    pub fn part(&self) -> f32 {
        let progress = self.progress();
        let parts = progress.0.iter().zip(progress.goals());
        let parts = parts.map(|(node, goal)| match goal.pages {
            _ if goal.reached => 1.0,
            Some(pages) => (node.sum() as f32 / pages.max(1) as f32).min(1.0),
            None => 0.0,
        });
        parts.sum::<f32>() / progress.0.len().max(1) as f32
    }

    /// By the names of the nodes.
    pub fn statuses(&self) -> HashMap<String, Status> {
        self.rows().into_iter().collect()
    }

    /// The names of the nodes with what they show, each after those that it reads.
    pub fn rows(&self) -> Vec<(String, Status)> {
        let progress = self.progress();
        let nodes = progress.0.iter().zip(progress.goals());
        let nodes = nodes.map(|(node, goal)| Status {
            is_working: self.end.is_none() && node.working > 0,
            ..status(node, goal, self.end)
        });
        self.names.iter().cloned().zip(nodes).collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_node_tells_its_speed_and_what_is_left() {
        let node = || NodeProgress::new(&[], Vec::new(), false, false);
        let mut board = Board {
            names: vec!["clean".to_owned()],
            progress: Arc::new(Mutex::new(Progress(vec![node()]))),
            end: None,
        };
        let status = |board: &Board| board.statuses().remove("clean").unwrap();
        board.progress().due(0, 4);
        assert_eq!(status(&board).text, "0 of 4");
        assert_eq!(status(&board).speed, "");
        for _ in 0..2 {
            let mut progress = board.progress();
            progress.started(0);
            progress.stopped(0, Duration::from_millis(500));
            progress.pixels(0, 26_000_000, None);
            progress.passed(0, 0);
        }
        board.progress().0[0].now.worked = Duration::from_secs(100);
        assert_eq!(status(&board).text, "2 of 4 · eta 1:40");
        assert_eq!(status(&board).speed, "0.5 MPx/s · 0.0 img/s");
        // Only the time of the GPU counts if it is known.
        let gpu = Some(Duration::from_secs(1));
        board.progress().pixels(0, 0, gpu);
        assert_eq!(status(&board).speed, "52.0 MPx/s · 2.0 img/s");

        (0..2).for_each(|_| board.progress().passed(0, 0));
        assert_eq!(status(&board).text, "4 pages · 1.0s");
        board.end(true);
        assert_eq!(status(&board).text, "4 pages · 1.0s");
        assert_eq!(status(&board).speed, "52.0 MPx/s · 4.0 img/s");
    }

    #[test]
    fn messages_do_not_speak_of_options() {
        let order = |nodes: Value, is_recursive| Order {
            file: json!({"version": 1, "inputs": {"folder": {"type": "folder"}}, "nodes": nodes}),
            path: None,
            values: Vec::new(),
            book: None,
            volumes: String::new(),
            is_recursive,
        };
        let load = json!({"type": "load_folder"});
        let nodes = json!({
            "load": load,
            "other": load,
            "tag": {"type": "tag", "from": "load"},
            "spreads": {"type": "join_spreads", "from": "load"},
        });
        let load = json!({"type": "load_folder", "params": {"path": "."}});
        let two = json!({"load": load, "other": load});
        let mut mistakes = Vec::new();
        for order in [order(nodes, false), order(two, true)] {
            mistakes.extend(order.load().err().unwrap());
        }
        mistakes.push(failed(RunError::NotEmpty(Vec::new())).1);
        let text = mistakes.join("\n");
        for part in [
            "Fill in the inputs `folder`",
            "or a book file",
            "it needs a book file",
            "it needs a book with the spreads or `detect`",
            "\"Once for each volume inside\"",
            "\"Replace files that exist\"",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(!text.contains("`-"), "{text}");
        let first = Findings::level(text.lines().find(|line| line.contains("Fill in")).unwrap());
        assert_eq!(first, Level::Info);
    }
}
