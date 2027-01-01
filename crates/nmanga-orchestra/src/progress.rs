//! How far each node of a run is, from what an [`Observer`](crate::Observer) is told.

use std::time::{Duration, Instant};

use crate::graph::{Link, Workflow};

/// Speeds are left out for less, as they say nothing.
const SHORT: Duration = Duration::from_millis(100);

/// Such as `52.0 MPx/s` or `142 MPx/s`.
pub fn rate(speed: f64, unit: &str) -> String {
    let digits = usize::from(speed < 100.0);
    format!("{speed:.digits$} {unit}")
}

/// One for each step. The numbers are those of the volume that runs.
pub struct Progress(pub Vec<NodeProgress>);

pub struct NodeProgress {
    pub outputs: &'static [&'static str],
    from: Vec<Link>,
    /// Whether it starts only when all of its pages have arrived.
    pub waits: bool,
    /// Whether it packs what it took at the end.
    packs: bool,
    /// On how many pages it works now.
    pub working: usize,
    /// How often it was done with a page. More than have left while it waits for all of them.
    pub looked: usize,
    /// How many pages will leave, if it says so itself.
    pub due: Option<usize>,
    pub packed: usize,
    /// Since when it works, if it does right now. That time is not in `now` yet.
    since: Option<Instant>,
    pub now: Work,
    /// Of the volumes before this one.
    pub earlier: Work,
}

/// What a node has done.
#[derive(Clone, Default)]
pub struct Work {
    /// The pages that left each output.
    pub passed: Vec<usize>,
    /// Its part of the run.
    pub took: Duration,
    /// How long it worked on the pages that leave, without the time it had none.
    pub worked: Duration,
    /// Those of the pages, as they came to it.
    pub pixels: u64,
    /// How long the GPU worked, for a node that uses one.
    pub gpu: Duration,
}

impl Work {
    fn new(outputs: usize) -> Self {
        Self {
            passed: vec![0; outputs.max(1)],
            ..Self::default()
        }
    }

    fn add(&mut self, other: &Self) {
        for (all, pages) in self.passed.iter_mut().zip(&other.passed) {
            *all += pages;
        }
        self.took += other.took;
        self.worked += other.worked;
        self.pixels += other.pixels;
        self.gpu += other.gpu;
    }

    pub fn sum(&self) -> usize {
        self.passed.iter().sum()
    }

    /// Such as `52.0 MPx/s` and `3.3 img/s`, each empty if it is not known. On the GPU only its own
    /// time counts, not that of opening the model or of waiting for another node.
    pub fn speeds(&self) -> [String; 2] {
        let time = if self.gpu.is_zero() {
            self.worked
        } else {
            self.gpu
        };
        let speed = |amount: f64, unit: &str| {
            if amount == 0.0 || time < SHORT {
                String::new()
            } else {
                rate(amount / time.as_secs_f64(), unit)
            }
        };
        [
            speed(self.pixels as f64 / 1e6, "MPx/s"),
            speed(self.sum() as f64, "img/s"),
        ]
    }
}

/// How many pages will leave a node, and whether they all have.
#[derive(Clone, Copy)]
pub struct Goal {
    pub pages: Option<usize>,
    pub reached: bool,
    /// Whether all of its pages are there. If not, its speed is that of the nodes before it.
    pub fed: bool,
}

impl NodeProgress {
    pub fn new(
        outputs: &'static [&'static str],
        from: Vec<Link>,
        waits: bool,
        packs: bool,
    ) -> Self {
        let work = Work::new(outputs.len());
        Self {
            outputs,
            from,
            waits,
            packs,
            working: 0,
            looked: 0,
            due: None,
            packed: 0,
            since: None,
            now: work.clone(),
            earlier: work,
        }
    }

    /// How long it has worked. It stands still while there is no page to work on.
    pub fn time(&self, now: Instant) -> Duration {
        self.now.worked + self.since.map_or(Duration::ZERO, |since| now - since)
    }

    /// What it has done until `now`, with the time of the page that it is at.
    pub fn so_far(&self, now: Instant) -> Work {
        Work {
            worked: self.time(now),
            ..self.now.clone()
        }
    }

    /// How long the other pages will take, if that can be told. Packing them has a speed of its own.
    pub fn left(&self, goal: Goal, now: Instant) -> Option<Duration> {
        let (at, pages) = (self.sum(), goal.pages?);
        let is_known = goal.fed && self.packed == 0 && (1..=pages).contains(&at);
        is_known.then(|| self.time(now).mul_f64((pages - at) as f64 / at as f64))
    }

    pub fn sum(&self) -> usize {
        self.now.sum()
    }
}

impl Progress {
    pub fn new(workflow: &Workflow) -> Self {
        let nodes = workflow.steps.iter().map(|step| {
            let packs = step.kind.name == "save_archive";
            NodeProgress::new(step.kind.outputs, step.from.clone(), step.waits(), packs)
        });
        Self(nodes.collect())
    }

    /// Starts again with the pages of another volume.
    pub fn next_volume(&mut self) {
        for node in &mut self.0 {
            let work = Work::new(node.outputs.len());
            node.earlier.add(&std::mem::replace(&mut node.now, work));
            (node.looked, node.packed) = (0, 0);
            (node.due, node.since) = (None, None);
        }
    }

    pub fn due(&mut self, step: usize, pages: usize) {
        let node = &mut self.0[step];
        node.due = Some(pages);
        // It has only looked at them until now. One that loads can be in the middle of that.
        node.since = (node.working > 0).then(Instant::now);
        node.now.worked = Duration::ZERO;
    }

    pub fn started(&mut self, step: usize) {
        let node = &mut self.0[step];
        node.working += 1;
        node.since.get_or_insert_with(Instant::now);
    }

    pub fn stopped(&mut self, step: usize, took: Duration) {
        let node = &mut self.0[step];
        node.working -= 1;
        if node.working == 0 {
            node.now.worked = node.time(Instant::now());
            node.since = None;
        }
        node.looked += 1;
        node.now.took += took;
    }

    /// The node was done with so many pixels, after so long on the GPU if it uses one.
    pub fn pixels(&mut self, step: usize, pixels: u64, gpu: Option<Duration>) {
        let work = &mut self.0[step].now;
        work.pixels += pixels;
        work.gpu += gpu.unwrap_or_default();
    }

    pub fn passed(&mut self, step: usize, output: usize) {
        self.0[step].now.passed[output] += 1;
    }

    pub fn packed(&mut self, step: usize) {
        self.0[step].packed += 1;
    }

    /// A step comes after those it reads.
    pub fn goals(&self) -> Vec<Goal> {
        let mut goals: Vec<Goal> = Vec::with_capacity(self.0.len());
        for node in &self.0 {
            let arrive = || {
                let links = node.from.iter().map(|link| {
                    let (from, goal) = (&self.0[link.step], goals[link.step]);
                    match from.outputs {
                        [] => goal.pages,
                        // Nobody knows where a page goes before it was looked at.
                        _ => goal.reached.then(|| from.now.passed[link.output]),
                    }
                });
                links.sum::<Option<usize>>()
            };
            let pages = match (node.due, &node.from[..]) {
                (None, []) => None,
                (due, _) => due.or_else(arrive),
            };
            let reached = pages == Some(node.sum())
                && node.working == 0
                && !(node.packs && node.packed < node.sum());
            let fed = node.due.is_some() || node.from.iter().all(|link| goals[link.step].reached);
            goals.push(Goal {
                pages,
                reached,
                fed,
            });
        }
        goals
    }
}
