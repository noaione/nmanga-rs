//! Which page a worker takes next.
//!
//! Work that other nodes wait for comes first. If a worker kept a page until it is saved, a slow
//! branch would hold up the pages that `infer` or a node like `join_spreads` waits for, and the GPU
//! would have nothing to do until that branch is done.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Condvar, Mutex};

use nmanga_core::cancel::CancelToken;

use super::{Job, Page, RunError, lock, needs_all};
use crate::graph::Workflow;
use crate::nodes::Node;

/// The step that loaded a page, and its place there. That is the source order.
type Id = (usize, usize);

/// How soon a job is taken, the lowest first.
type Rank = usize;

/// What pages have waited for.
const RESOLVED: Rank = 0;
/// A page that is not in a file, which takes memory as long as it waits.
const IN_MEMORY: Rank = 1;
/// The first one of those that go by how many nodes wait after them.
const FIRST: Rank = 2;
/// Asks somebody, which has to wait until nothing else runs.
const ALONE: Rank = usize::MAX;

pub(super) struct Schedule {
    state: Mutex<State>,
    changed: Condvar,
    /// For each step, those that need every page and that a page can get to from there. With itself,
    /// and only after it.
    reach: Vec<BTreeSet<usize>>,
    after: Vec<BTreeSet<usize>>,
    /// The rank of a page that arrives at a step, and of one that leaves it.
    arriving: Vec<Rank>,
    leaving: Vec<Rank>,
    /// The steps that ask somebody.
    asks: BTreeSet<usize>,
}

#[derive(Default)]
struct State {
    jobs: BTreeMap<(Rank, Id, u64), Job>,
    /// The pages for each step that uses the GPU.
    gpu: BTreeMap<(usize, Id, u64), Page>,
    /// Tells apart the jobs of one page.
    next: u64,
    /// For each step that needs every page, how many can still get there.
    due: BTreeMap<usize, usize>,
    /// How many jobs are being done.
    running: usize,
    /// The first page that failed.
    failed: Option<(Id, RunError)>,
    /// Whether a worker has panicked.
    is_broken: bool,
}

/// Which jobs a worker takes.
pub(super) enum Lane {
    Cpu,
    /// The step of the last page, as changing the model for each page takes time.
    Gpu(usize),
}

/// A job that is being done, until this is dropped.
pub(super) struct Running<'a>(&'a Schedule);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.running -= 1;
        state.is_broken |= std::thread::panicking();
        self.0.changed.notify_all();
    }
}

impl Schedule {
    /// With one page to look at, no node waits for others.
    pub(super) fn new(workflow: &Workflow, readers: &[Vec<Vec<usize>>], waits: bool) -> Self {
        let steps = &workflow.steps;
        let nothing = vec![BTreeSet::new(); steps.len()];
        let (mut reach, mut after) = (nothing.clone(), nothing.clone());
        // The same with the steps that use the GPU.
        let (mut held, mut held_after) = (nothing.clone(), nothing);
        // A step comes after those it reads.
        for (at, step) in steps.iter().enumerate().rev() {
            for &reader in readers[at].iter().flatten() {
                let (more, more_held) = (reach[reader].clone(), held[reader].clone());
                after[at].extend(more);
                held_after[at].extend(more_held);
            }
            (reach[at], held[at]) = (after[at].clone(), held_after[at].clone());
            if waits && needs_all(&step.node) {
                reach[at].insert(at);
                held[at].insert(at);
            }
            if matches!(step.node, Node::Infer(_)) {
                held[at].insert(at);
            }
        }
        let rank = |held: &BTreeSet<usize>| FIRST + steps.len() - held.len();
        let steps = steps.iter().enumerate();
        Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            arriving: held.iter().map(rank).collect(),
            leaving: held_after.iter().map(rank).collect(),
            reach,
            after,
            asks: steps
                .filter(|(_, step)| matches!(step.node, Node::Confirm(_)))
                .map(|(at, _)| at)
                .collect(),
        }
    }

    /// Adds the first jobs. A node that no page can get to is resolved right away.
    pub(super) fn start(&self, jobs: Vec<Job>) {
        let mut state = lock(&self.state);
        for job in jobs {
            self.add_leaving(&mut state, job);
        }
        let steps = (0..self.reach.len()).filter(|&at| self.reach[at].contains(&at));
        let steps: Vec<usize> = steps.collect();
        for &at in &steps {
            // What a node holds back can still get to those after it.
            state.due.entry(at).or_default();
            for &next in &self.after[at] {
                *state.due.entry(next).or_default() += 1;
            }
        }
        for at in steps {
            self.resolve_if_due(&mut state, at);
        }
    }

    /// Adds what became of the pages that waited at a step.
    pub(super) fn resolved(&self, at: usize, jobs: Vec<Job>) {
        let mut state = lock(&self.state);
        for job in jobs {
            self.add_leaving(&mut state, job);
        }
        self.release(&mut state, &self.after[at]);
        self.changed.notify_all();
    }

    /// The page of a job has left that step for others.
    pub(super) fn left(&self, at: usize, next: &[(usize, Page)]) {
        self.moved(&self.after[at], next);
    }

    /// A page that has arrived at a step went on to others, or stays there.
    pub(super) fn passed(&self, at: usize, next: &[(usize, Page)]) {
        self.moved(&self.reach[at], next);
    }

    fn moved(&self, from: &BTreeSet<usize>, next: &[(usize, Page)]) {
        let mut state = lock(&self.state);
        for (at, _) in next {
            Self::hold(&mut state, &self.reach[*at]);
        }
        self.release(&mut state, from);
    }

    fn hold(state: &mut State, steps: &BTreeSet<usize>) {
        for &at in steps {
            *state.due.entry(at).or_default() += 1;
        }
    }

    fn release(&self, state: &mut State, steps: &BTreeSet<usize>) {
        for &at in steps {
            if let Some(due) = state.due.get_mut(&at) {
                *due -= 1;
            }
            self.resolve_if_due(state, at);
        }
    }

    fn resolve_if_due(&self, state: &mut State, at: usize) {
        if state.due.get(&at) == Some(&0) {
            // Only once.
            state.due.remove(&at);
            let rank = match self.asks.contains(&at) {
                true => ALONE,
                false => RESOLVED,
            };
            self.add(state, rank, Job::Resolve(at));
        }
    }

    fn add_leaving(&self, state: &mut State, job: Job) {
        let at = job.step();
        Self::hold(state, &self.after[at]);
        self.add(state, self.leaving[at], job);
    }

    fn add(&self, state: &mut State, rank: Rank, job: Job) {
        state.next += 1;
        let key = (rank, job.id(), state.next);
        state.jobs.insert(key, job);
        self.changed.notify_all();
    }

    /// Leaves a page that has arrived at a step to another worker.
    pub(super) fn push(&self, at: usize, page: Page) {
        let mut state = lock(&self.state);
        let rank = match page.is_in_memory() {
            true => IN_MEMORY,
            false => self.arriving[at],
        };
        self.add(&mut state, rank, Job::Enter(page, at));
    }

    /// The same for a step that uses the GPU.
    pub(super) fn push_gpu(&self, at: usize, page: Page) {
        let mut state = lock(&self.state);
        state.next += 1;
        let key = (at, page.id, state.next);
        state.gpu.insert(key, page);
        self.changed.notify_all();
    }

    /// Whether a job that nobody does yet should come before this page, which is at this step.
    pub(super) fn has_better_than(&self, at: usize, page: &Page) -> bool {
        let state = lock(&self.state);
        // One in memory is not made a file only to do another one like it.
        let from = match page.is_in_memory() {
            true => FIRST,
            false => RESOLVED,
        };
        let mut better = state.jobs.range((from, (0, 0), 0)..);
        better
            .next()
            .is_some_and(|((rank, ..), _)| *rank < self.arriving[at])
    }

    /// How many pages wait in memory.
    pub(super) fn in_memory(&self) -> usize {
        let state = lock(&self.state);
        let pages = state.jobs.range((IN_MEMORY, (0, 0), 0)..(FIRST, (0, 0), 0));
        pages.count()
    }

    /// The next job, once there is one. None if there will be no more.
    pub(super) fn take(&self, lane: &mut Lane, cancel: &CancelToken) -> Option<(Job, Running<'_>)> {
        let mut state = lock(&self.state);
        loop {
            if cancel.is_cancelled() || state.failed.is_some() || state.is_broken {
                return None;
            }
            let is_quiet = state.running == 0 && state.gpu.is_empty();
            let job = match lane {
                Lane::Cpu => match state.jobs.first_entry() {
                    Some(job) if job.key().0 != ALONE || is_quiet => Some(job.remove()),
                    _ => None,
                },
                Lane::Gpu(last) => {
                    let same = state.gpu.range((*last, (0, 0), 0)..).next();
                    let same = same.filter(|((at, ..), _)| at == last);
                    let key = same
                        .or_else(|| state.gpu.iter().next())
                        .map(|(&key, _)| key);
                    key.and_then(|key| Some((key.0, state.gpu.remove(&key)?)))
                        .map(|(at, page)| {
                            *last = at;
                            Job::Enter(page, at)
                        })
                }
            };
            if let Some(job) = job {
                state.running += 1;
                return Some((job, Running(self)));
            }
            if is_quiet && state.jobs.is_empty() {
                return None;
            }
            // Whoever is running tells when it is done, also after it was cancelled.
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// No more jobs are started. Of several pages the first one is told, whatever failed first.
    pub(super) fn fail(&self, id: Id, error: RunError) {
        let mut state = lock(&self.state);
        if state.failed.as_ref().is_none_or(|(first, _)| id < *first) {
            state.failed = Some((id, error));
        }
    }

    pub(super) fn end(self) -> Result<(), RunError> {
        let state = self.state.into_inner();
        let state = state.unwrap_or_else(std::sync::PoisonError::into_inner);
        state.failed.map_or(Ok(()), |(_, error)| Err(error))
    }
}
