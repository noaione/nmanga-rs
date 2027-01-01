//! The runs of workflows, one after another.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, TryRecvError};
use std::time::Duration;

use eframe::egui::{
    Align, Button, CentralPanel, CollapsingHeader, Context, Frame, Id, Label, Layout, Margin,
    Modal, Panel, ProgressBar, RichText, ScrollArea, Ui, UserAttentionType, ViewportCommand, vec2,
};
use nmanga_orchestra::Saved;
use serde::{Deserialize, Serialize};

use super::canvas::bar;
use super::run::{Board, Job, Order, Told, clock};
use crate::crash::GONE;
use crate::look::{self, palette};
use crate::parts::{Level, file_name, level_color, say_in, show_folder};
use crate::plan::count;

/// How often a run is looked at.
const FRAME: Duration = Duration::from_millis(100);

/// A run as it was asked for. Later changes of the workflow are not in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub name: String,
    pub order: Order,
    pub threads: u32,
    pub force: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Waiting,
    Running,
    Done,
    Stopped,
    Failed,
}

pub struct Entry {
    pub id: u64,
    pub request: Request,
    /// It was added to the queue, and not run right away.
    is_queued: bool,
    pub stage: Stage,
    pub board: Option<Board>,
    pub messages: Vec<(Level, String)>,
    /// Where it saved to.
    pub folder: Option<PathBuf>,
    is_open: bool,
}

/// The nodes of a run below each other, as the graph can be too small to read.
pub fn nodes(ui: &mut Ui, board: &Board) {
    /// How wide the name, the pages and the speed are. The rest is for the bar.
    const WIDTHS: [f32; 3] = [130.0, 190.0, 165.0];
    const ROW: f32 = 18.0;

    ui.spacing_mut().item_spacing.y = 2.0;
    let left = Layout::left_to_right(Align::Center);
    for (name, status) in board.rows() {
        let name = match status.is_working {
            true => look::bold(name),
            false => RichText::new(name),
        };
        let text = RichText::new(status.text).color(level_color(ui, status.level));
        let speed = RichText::new(status.speed).weak();
        let row = vec2(ui.available_width(), ROW);
        ui.allocate_ui_with_layout(row, left, |ui| {
            ui.spacing_mut().interact_size.y = ROW;
            for (width, text) in WIDTHS.into_iter().zip([name, text, speed]) {
                ui.allocate_ui_with_layout(vec2(width, ROW), left, |ui| {
                    ui.set_min_width(width);
                    ui.add(Label::new(text).truncate());
                });
            }
            if let Some(part) = status.part {
                // The bar for scrolling would be over it.
                let width = (ui.available_width() - 10.0).clamp(0.0, 320.0);
                bar(ui, vec2(width, 4.0), part);
            }
        });
    }
}

/// What a button of an entry does.
enum Act {
    Up,
    Down,
    Again,
    Remove,
}

#[derive(Default)]
pub struct Queue {
    /// Those that ended, the one that runs, and those that wait.
    pub entries: Vec<Entry>,
    next_id: u64,
    /// Whether the next one starts when one ends.
    is_going: bool,
    job: Option<(u64, Job)>,
    /// A `confirm` node asks this.
    pub question: Option<(String, Sender<bool>)>,
}

impl Request {
    /// What tells it from others of the same workflow. With whole paths if `is_long`.
    fn summary(&self, is_long: bool) -> String {
        let short = |text: &str| match is_long {
            true => text.to_owned(),
            false => file_name(Path::new(text)),
        };
        let values = self.order.values.iter();
        let mut parts: Vec<String> = values
            .map(|(name, value)| format!("{name}: {}", short(value)))
            .collect();
        if let Some(book) = &self.order.book {
            parts.push(format!("book: {}", short(&book.display().to_string())));
            if !self.order.volumes.trim().is_empty() {
                parts.push(format!("volumes {}", self.order.volumes.trim()));
            }
        } else if self.order.is_recursive {
            parts.push("each volume inside".to_owned());
        }
        if self.force {
            parts.push("replaces files".to_owned());
        }
        parts.join(if is_long { "\n" } else { " · " })
    }
}

impl Entry {
    fn say(&mut self, level: Level, text: impl Into<String>) {
        self.messages.push((level, text.into()));
    }

    fn end(&mut self, done: Result<Vec<Saved>, (Level, String)>, took: Duration) {
        if let Some(board) = &mut self.board {
            board.end(done.is_ok());
        }
        let saved = match done {
            Ok(saved) => saved,
            Err((level, text)) => {
                self.stage = match level {
                    Level::Error => Stage::Failed,
                    _ => Stage::Stopped,
                };
                return self.say(level, text);
            }
        };
        for target in saved {
            let path = target.path.display();
            if target.pages == 0 {
                self.say(Level::Warning, format!("Nothing to save to {path}"));
                continue;
            }
            let text = format!("Saved {} to {path}", count(target.pages, "page"));
            self.say(Level::Info, text);
            self.folder = match target.path.is_dir() {
                true => Some(target.path),
                false => target.path.parent().map(Path::to_path_buf),
            };
        }
        self.say(Level::Info, format!("Done in {}", clock(took)));
        self.stage = Stage::Done;
    }
}

/// Does nothing if the window is the one in use.
fn call(context: &Context, how: UserAttentionType) {
    context.send_viewport_cmd(ViewportCommand::RequestUserAttention(how));
}

impl Queue {
    /// Those that are not done, for the next window. A run that was not in the queue is not kept.
    pub fn left(&self) -> Vec<Request> {
        let is_left = |entry: &&Entry| {
            entry.is_queued && matches!(entry.stage, Stage::Waiting | Stage::Running)
        };
        let left = self.entries.iter().filter(is_left);
        left.map(|entry| entry.request.clone()).collect()
    }

    pub fn restore(&mut self, requests: Vec<Request>) {
        for request in requests {
            let at = self.entries.len();
            self.insert(at, request, true);
        }
    }

    /// How many run or wait.
    pub fn len(&self) -> usize {
        let stages = self.entries.iter().map(|entry| entry.stage);
        stages
            .filter(|stage| matches!(stage, Stage::Waiting | Stage::Running))
            .count()
    }

    pub fn entry(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn running(&self) -> Option<(&Entry, &Job)> {
        let (id, job) = self.job.as_ref()?;
        Some((self.entry(*id)?, job))
    }

    pub fn is_running(&self) -> bool {
        self.job.is_some()
    }

    /// How far the run is, for the title of the window.
    pub fn title(&self) -> Option<String> {
        let (entry, _) = self.running()?;
        let name = &entry.request.name;
        if self.question.is_some() {
            return Some(format!("Waiting · {name}"));
        }
        let part = entry.board.as_ref().map_or(0.0, Board::part);
        // It is not at 100% before it is done.
        Some(format!("{}% · {name}", (part * 100.0) as u32))
    }

    fn is_stopping(&self) -> bool {
        let job = self.job.as_ref();
        job.is_some_and(|(_, job)| job.cancel.is_cancelled())
    }

    fn insert(&mut self, at: usize, request: Request, is_queued: bool) {
        let id = self.next_id;
        self.next_id += 1;
        let entry = Entry {
            id,
            request,
            is_queued,
            stage: Stage::Waiting,
            board: None,
            messages: Vec::new(),
            folder: None,
            is_open: false,
        };
        self.entries.insert(at, entry);
    }

    fn first_waiting(&self) -> Option<usize> {
        let mut entries = self.entries.iter();
        entries.position(|entry| entry.stage == Stage::Waiting)
    }

    /// Runs it now, before all that wait. Those stay where they are.
    pub fn run(&mut self, request: Request, context: &Context) {
        if self.job.is_none() {
            let at = self.first_waiting().unwrap_or(self.entries.len());
            self.insert(at, request, false);
            self.begin(at, context);
        }
    }

    /// Adds it to the end. `false` if the same is in there already. While something runs, it starts by itself
    /// after that.
    pub fn add(&mut self, request: Request) -> bool {
        let is_left = |entry: &Entry| matches!(entry.stage, Stage::Waiting | Stage::Running);
        let mut entries = self.entries.iter();
        if entries.any(|entry| is_left(entry) && entry.request == request) {
            return false;
        }
        self.insert(self.entries.len(), request, true);
        self.is_going |= self.is_running() && !self.is_stopping();
        true
    }

    /// Runs all that wait.
    pub fn start(&mut self, context: &Context) {
        self.is_going = true;
        self.go_on(context);
    }

    fn go_on(&mut self, context: &Context) {
        if !self.is_going || self.job.is_some() {
            return;
        }
        match self.first_waiting() {
            Some(at) => self.begin(at, context),
            None => self.is_going = false,
        }
    }

    fn begin(&mut self, at: usize, context: &Context) {
        let entry = &mut self.entries[at];
        entry.stage = Stage::Running;
        entry.messages.clear();
        (entry.board, entry.folder) = (None, None);
        let Request {
            order,
            threads,
            force,
            ..
        } = entry.request.clone();
        self.job = Some((entry.id, Job::start(order, threads, force, context)));
    }

    /// Asks the run to stop, and starts no other one.
    pub fn stop(&mut self) {
        self.is_going = false;
        if let Some((_, job)) = &self.job {
            job.cancel.cancel();
            // Without an answer the run goes on to where it sees that.
            self.question = None;
        }
    }

    /// Takes over what the run has done since the last frame, and starts the next one at its end.
    pub fn follow(&mut self, context: &Context) {
        while let Some((id, job)) = &self.job {
            // One that runs cannot be removed.
            let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == *id) else {
                return;
            };
            let done = match job.told.try_recv() {
                Err(TryRecvError::Empty) => break,
                Ok(Told::Started(board)) => {
                    entry.board = Some(board);
                    continue;
                }
                Ok(Told::Say(level, text)) => {
                    entry.say(level, text);
                    continue;
                }
                Ok(Told::Ask(text, reply)) => {
                    if !job.cancel.is_cancelled() {
                        self.question = Some((text, reply));
                        // It stands still until somebody looks.
                        call(context, UserAttentionType::Critical);
                    }
                    continue;
                }
                Ok(Told::Done(done)) => done,
                Err(TryRecvError::Disconnected) => Err((Level::Error, GONE.to_owned())),
            };
            entry.end(done, job.start.elapsed());
            if entry.stage == Stage::Stopped && entry.is_queued && job.cancel.is_cancelled() {
                // Only the queue was stopped, and it goes on with this one.
                entry.stage = Stage::Waiting;
            }
            let stage = entry.stage;
            (self.job, self.question) = (None, None);
            self.go_on(context);
            // One that somebody stopped is no news, nor is one that is done while others wait.
            if stage == Stage::Failed || stage == Stage::Done && self.job.is_none() {
                call(context, UserAttentionType::Informational);
            }
        }
        if self.job.is_some() {
            context.request_repaint_after(FRAME);
        }
    }

    fn act(&mut self, at: usize, act: Act) {
        match act {
            // Those that wait are next to each other, at the end.
            Act::Up => self.entries.swap(at, at - 1),
            Act::Down => self.entries.swap(at, at + 1),
            Act::Remove => {
                self.entries.remove(at);
            }
            Act::Again => {
                let mut entry = self.entries.remove(at);
                (entry.stage, entry.is_queued) = (Stage::Waiting, true);
                self.entries.push(entry);
                self.is_going |= self.is_running() && !self.is_stopping();
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let frame = Frame::new().fill(ui.visuals().panel_fill);
        Panel::top("queue")
            .frame(frame.inner_margin(Margin::symmetric(16, 12)))
            .show(ui, |ui| ui.horizontal(|ui| self.toolbar(ui)));
        CentralPanel::default()
            .frame(frame.inner_margin(Margin::same(16)))
            .show(ui, |ui| {
                if self.entries.is_empty() {
                    ui.centered_and_justified(|ui| ui.weak("The queue is empty"));
                    return;
                }
                let first = self.first_waiting();
                let last = self.entries.len() - 1;
                let mut wish = None;
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for (at, entry) in self.entries.iter_mut().enumerate() {
                        let job = self.job.as_ref().filter(|(id, _)| *id == entry.id);
                        let can_move = (first.is_some_and(|first| at > first), at < last);
                        let row = ui.push_id(entry.id, |ui| {
                            Frame::new()
                                .fill(palette(ui).field)
                                .inner_margin(Margin::symmetric(14, 10))
                                .corner_radius(3)
                                .show(ui, |ui| entry.show(ui, job.map(|(_, job)| job), can_move))
                                .inner
                        });
                        wish = row.inner.map(|act| (at, act)).or(wish.take());
                    }
                });
                if let Some((at, act)) = wish {
                    self.act(at, act);
                }
            });
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let size = vec2(96.0, 0.0);
        if self.is_going || self.is_stopping() {
            let text = if self.is_stopping() {
                "Stopping…"
            } else {
                "Stop"
            };
            let stop = Button::new(text).min_size(size);
            if ui.add_enabled(!self.is_stopping(), stop).clicked() {
                self.stop();
            }
        } else if look::primary(ui, self.first_waiting().is_some(), size, "Start").clicked() {
            self.start(ui.ctx());
        }
        let is_left = |entry: &Entry| matches!(entry.stage, Stage::Waiting | Stage::Running);
        let has_ended = !self.entries.iter().all(is_left);
        let clear = ui.add_enabled(has_ended, Button::new("Clear finished"));
        if clear.clicked() {
            self.entries.retain(is_left);
        }
    }

    /// Shows what a run asks, over any tab.
    pub fn ask(&mut self, context: &Context) {
        let Some((text, _)) = &self.question else {
            return;
        };
        let frame = Frame::window(&context.global_style()).inner_margin(20);
        let modal = Modal::new(Id::unique("workflow question")).frame(frame);
        // A click next to it is no answer for a run.
        let (yes, no) = modal
            .show(context, |ui| {
                ui.set_width(460.0);
                ui.heading("Go on?");
                if let Some((entry, _)) = self.running() {
                    ui.weak(&entry.request.name);
                }
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| ui.label(text));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let size = vec2(0.0, ui.spacing().interact_size.y);
                    let yes = look::primary(ui, true, size, "Go on").clicked();
                    (yes, ui.button("Stop").clicked())
                })
                .inner
            })
            .inner;
        if (yes || no)
            && let Some((_, reply)) = self.question.take()
        {
            // The run may have ended meanwhile.
            let _ = reply.send(yes);
        }
    }
}

impl Entry {
    /// `can_move` is up and down.
    fn show(&mut self, ui: &mut Ui, job: Option<&Job>, can_move: (bool, bool)) -> Option<Act> {
        let mut act = None;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.stage != Stage::Running && ui.button("Remove").clicked() {
                    act = Some(Act::Remove);
                }
                if self.stage == Stage::Waiting {
                    if ui.add_enabled(can_move.1, Button::new("Down")).clicked() {
                        act = Some(Act::Down);
                    }
                    if ui.add_enabled(can_move.0, Button::new("Up")).clicked() {
                        act = Some(Act::Up);
                    }
                }
                if matches!(self.stage, Stage::Failed | Stage::Stopped)
                    && ui.button("Run again").clicked()
                {
                    act = Some(Act::Again);
                }
                if let Some(folder) = self.folder.clone()
                    && ui.button("Show the folder").clicked()
                    && let Err(error) = show_folder(&folder)
                {
                    self.say(Level::Error, format!("cannot show the folder: {error}"));
                }
                if self.messages.len() > 1 {
                    let details = Button::new("Details").selected(self.is_open);
                    if ui.add(details).clicked() {
                        self.is_open = !self.is_open;
                    }
                }
                // The rest of the row is for the name, which can be long.
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(look::bold(&self.request.name)).truncate());
                });
            });
        });
        let summary = self.request.summary(false);
        if !summary.is_empty() {
            ui.add(Label::new(RichText::new(summary).weak()).truncate())
                .on_hover_text(self.request.summary(true));
        }
        if let Some(job) = job {
            let text = format!("Running for {}", clock(job.start.elapsed()));
            ui.label(text);
            let part = self.board.as_ref().map_or(0.0, Board::part);
            ui.scope(|ui| {
                // Its track has the color of the row otherwise.
                ui.visuals_mut().extreme_bg_color = ui.visuals().widgets.inactive.weak_bg_fill;
                ui.add(ProgressBar::new(part).corner_radius(3).show_percentage());
            });
            if let Some(board) = &self.board {
                let header = CollapsingHeader::new("Nodes").default_open(true);
                header.show(ui, |ui| nodes(ui, board));
            }
        } else if self.stage == Stage::Waiting {
            ui.weak("Waiting");
        }
        if self.is_open && self.messages.len() > 1 {
            if let Some(board) = self.board.as_ref().filter(|_| job.is_none()) {
                nodes(ui, board);
            }
            ScrollArea::vertical()
                .max_height(220.0)
                .auto_shrink([false, true])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for (level, text) in &self.messages {
                        say_in(ui, *level, text);
                    }
                });
            return act;
        }
        if let Some((level, text)) = self.messages.last() {
            say_in(ui, *level, text);
        }
        let earlier = self.messages.split_last().map_or(&[][..], |(_, all)| all);
        let warnings = earlier.iter().filter(|(level, _)| *level != Level::Info);
        let warnings = warnings.count();
        if warnings > 0 {
            let color = level_color(ui, Level::Warning);
            ui.colored_label(color, count(warnings, "warning"));
        }
        act
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::thread;
    use std::time::Instant;

    use eframe::egui::RawInput;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use nmanga_image::codec::white_png;
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    type Window = Harness<'static, Queue>;

    /// Its page goes from `in` to the folder of its name. A `confirm` keeps it from being done.
    fn request(dir: &TempDir, name: &str, asks: bool) -> Request {
        let mut nodes = json!({
            "load": {"type": "load_folder", "params": {"path": "in"}},
            "save": {"type": "save_folder", "from": "load", "params": {"path": "$output"}},
        });
        if asks {
            nodes["ask"] = json!({"type": "confirm", "from": "load"});
            nodes["save"]["from"] = "ask".into();
        }
        Request {
            name: name.to_owned(),
            order: Order {
                file: json!({"version": 1, "inputs": {"output": {"type": "folder"}}, "nodes": nodes}),
                path: Some(dir.path().join("flow.json")),
                values: vec![("output".into(), dir.path().join(name).display().to_string())],
                book: None,
                volumes: String::new(),
                is_recursive: false,
            },
            threads: 1,
            force: false,
        }
    }

    fn pages() -> TempDir {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("in")).unwrap();
        fs::write(dir.path().join("in/001.png"), white_png((8, 8)).unwrap()).unwrap();
        dir
    }

    fn window(queue: Queue) -> Window {
        let mut harness = Harness::builder()
            .with_size([900.0, 700.0])
            .with_context_setup(look::apply)
            .build_ui_state(
                |ui, queue: &mut Queue| {
                    queue.follow(ui.ctx());
                    queue.ask(ui.ctx());
                    queue.show(ui);
                },
                queue,
            );
        harness.run_steps(3);
        harness
    }

    #[track_caller]
    fn wait(harness: &mut Window, is_done: impl Fn(&Queue) -> bool) {
        let start = Instant::now();
        while !is_done(harness.state()) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "it takes too long"
            );
            harness.step();
            thread::sleep(Duration::from_millis(5));
        }
        harness.run_steps(3);
    }

    fn click(harness: &mut Window, label: &str, at: usize) {
        harness.get_all_by_label(label).nth(at).unwrap().click();
        harness.run_steps(3);
    }

    fn stages(harness: &Window) -> Vec<(&str, Stage)> {
        let entries = harness.state().entries.iter();
        let stages = entries.map(|entry| (entry.request.name.as_str(), entry.stage));
        stages.collect()
    }

    #[test]
    fn a_failure_does_not_hold_up_the_others() {
        let dir = pages();
        // There is something in it already.
        fs::create_dir(dir.path().join("full")).unwrap();
        fs::write(dir.path().join("full/old.png"), "old").unwrap();
        let mut queue = Queue::default();
        for name in ["full", "late", "gone", "last"] {
            assert!(queue.add(request(&dir, name, false)));
        }
        let mut harness = window(queue);
        click(&mut harness, "Up", 3);
        click(&mut harness, "Down", 1);
        click(&mut harness, "Remove", 3);
        let waiting = Stage::Waiting;
        assert_eq!(
            stages(&harness),
            [("full", waiting), ("last", waiting), ("late", waiting)]
        );
        // Nothing starts by itself.
        assert!(!harness.state().is_running());
        click(&mut harness, "Start", 0);
        wait(&mut harness, |queue| queue.len() == 0);
        assert_eq!(
            stages(&harness),
            [
                ("full", Stage::Failed),
                ("last", Stage::Done),
                ("late", Stage::Done)
            ]
        );
        assert!(dir.path().join("late/001.png").is_file());
        assert!(!dir.path().join("full/001.png").exists());
        assert_eq!(fs::read(dir.path().join("full/old.png")).unwrap(), b"old");
        harness.get_by_label_contains("Replace files that exist");

        fs::remove_file(dir.path().join("full/old.png")).unwrap();
        click(&mut harness, "Run again", 0);
        assert_eq!(stages(&harness)[2], ("full", waiting));
        click(&mut harness, "Start", 0);
        wait(&mut harness, |queue| queue.len() == 0);
        assert!(dir.path().join("full/001.png").is_file());
        click(&mut harness, "Clear finished", 0);
        harness.get_by_label("The queue is empty");
    }

    #[test]
    fn a_queue_goes_on_and_calls_without_being_seen() {
        let dir = pages();
        let mut queue = Queue::default();
        queue.add(request(&dir, "one", false));
        queue.add(request(&dir, "two", true));
        let context = Context::default();
        queue.start(&context);
        let until = |queue: &mut Queue, is_done: fn(&Queue) -> bool| {
            let (start, mut calls) = (Instant::now(), Vec::new());
            while !is_done(queue) {
                assert!(start.elapsed() < Duration::from_secs(20));
                let output = context.run_logic(&RawInput::default(), |context| {
                    queue.follow(context);
                });
                calls.extend(output.viewport_commands.into_values().flatten());
                thread::sleep(Duration::from_millis(5));
            }
            calls
        };
        let call = ViewportCommand::RequestUserAttention;
        // The end of the first one is no reason to look.
        let calls = until(&mut queue, |queue| queue.question.is_some());
        assert_eq!(calls, [call(UserAttentionType::Critical)]);
        assert_eq!(queue.title().unwrap(), "Waiting · two");
        let (_, reply) = queue.question.take().unwrap();
        assert!(queue.title().unwrap().ends_with("% · two"));
        reply.send(true).unwrap();
        let calls = until(&mut queue, |queue| !queue.is_running());
        assert_eq!(calls, [call(UserAttentionType::Informational)]);
        assert_eq!(queue.title(), None);
        assert!(dir.path().join("two/001.png").is_file());
    }

    #[test]
    fn a_queue_that_is_stopped_goes_on_later() {
        let dir = pages();
        let mut queue = Queue::default();
        for name in ["one", "two"] {
            queue.add(request(&dir, name, true));
        }
        let all = queue.left();
        let mut harness = window(queue);
        click(&mut harness, "Start", 0);
        wait(&mut harness, |queue| queue.question.is_some());
        harness.state_mut().stop();
        wait(&mut harness, |queue| !queue.is_running());
        assert_eq!(harness.state().left(), all);
        assert_eq!(harness.state().len(), 2);

        // As the next window has it, after a look into the file.
        let kept = serde_json::to_string(&all).unwrap();
        let mut queue = Queue::default();
        queue.restore(serde_json::from_str(&kept).unwrap());
        let mut harness = window(queue);
        assert!(!harness.state().is_running());
        click(&mut harness, "Start", 0);
        for name in ["one", "two"] {
            wait(&mut harness, |queue| queue.question.is_some());
            click(&mut harness, "Go on", 0);
            let page = dir.path().join(name).join("001.png");
            wait(&mut harness, |_| page.is_file());
        }
        wait(&mut harness, |queue| !queue.is_running());
        assert_eq!(harness.state().len(), 0);
    }
}
