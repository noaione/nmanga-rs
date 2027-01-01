//! The window, with a tab for each view.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use eframe::egui::{
    Align, CentralPanel, Context, Frame, Layout, Margin, Panel, Rect, Response, Role, Sense,
    TextStyle, Ui, ViewportCommand, WidgetInfo, WidgetText, vec2,
};
use nmanga_core::config::{self, Defaults};
use serde::{Deserialize, Serialize};

use crate::book::{BookView, is_book};
use crate::crash::Crashes;
use crate::drops;
use crate::fetch::Host;
use crate::look::{self, palette};
use crate::settings::{SettingsView, Wish};
use crate::split::SplitView;
use crate::state::{Keeper, State, WindowState};
use crate::workflow::WorkflowView;

/// How many seconds to wait for the place of a drop.
const LONGEST: f64 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tab {
    #[default]
    Workflow,
    Book,
    Split,
    Queue,
    Settings,
}

/// How far the window is on the way to being closed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closing {
    /// Until nothing is being written.
    Waiting,
    /// Until this tab may lose what it has.
    Leaving(Tab),
    Ready,
}

#[derive(Default)]
pub struct App {
    tab: Tab,
    workflow: WorkflowView,
    book: BookView,
    pub split: SplitView,
    settings: SettingsView,
    /// Files that were dropped at this time, until it is known where.
    dropped: Option<(Vec<PathBuf>, f64)>,
    closing: Option<Closing>,
    /// Whether the next close is for a restart.
    restarts: bool,
    /// Set when it is closed for a restart, for whoever opened the window.
    pub starts_again: Arc<AtomicBool>,
    pub crashes: Crashes,
    title: String,
    window: WindowState,
    keeper: Keeper,
}

impl App {
    /// As it was when it was closed, but with `source` if there is one.
    pub fn restored(
        keeper: Keeper,
        source: Option<PathBuf>,
        host: Host,
        context: &Context,
    ) -> Self {
        let mut state = keeper.state().clone();
        if let Some(path) = &source
            && !is_json(path)
            && state.split.source.as_ref() != Some(path)
        {
            // The other one would still be read when this one is opened.
            (state.split.source, state.split.chapters) = (Some(path.clone()), Vec::new());
        }
        let mut app = Self {
            settings: SettingsView::new(
                state.settings,
                host,
                config::default_path().filter(|_| !cfg!(test)),
                context,
            ),
            window: state.window,
            keeper,
            ..Self::default()
        };
        app.show_tab(state.tab);
        app.workflow.restore_state(state.workflow);
        app.book.restore_state(state.book);
        app.book.use_ocr(app.settings.ocr());
        app.split.restore_state(state.split, context);
        match source {
            Some(path) if is_json(&path) => app.open(path, context),
            Some(_) => app.show_tab(Tab::Split),
            None => {}
        }
        app
    }

    fn state(&self) -> State {
        State {
            window: self.window.clone(),
            tab: self.tab,
            workflow: self.workflow.state(),
            book: self.book.state(),
            split: self.split.state(),
            settings: self.settings.state(),
        }
    }

    fn show_tab(&mut self, tab: Tab) {
        if self.tab == Tab::Settings {
            self.save_settings();
        }
        if tab == Tab::Settings {
            self.settings.read();
        }
        self.tab = tab;
    }

    fn save_settings(&mut self) {
        if let Some(defaults) = self.settings.save() {
            self.use_defaults(defaults);
        }
    }

    fn use_defaults(&mut self, defaults: Defaults) {
        self.book.use_defaults(defaults);
        self.workflow.check_again();
    }

    /// Writes down what is open now.
    pub fn keep(&mut self) {
        self.save_settings();
        self.keeper.write(self.state());
    }

    /// Shows a workflow, a book, a folder or an archive in the view that is for it.
    pub fn open(&mut self, path: PathBuf, context: &Context) {
        if is_json(&path) {
            if holds_book(&path) {
                self.show_tab(Tab::Book);
                return self.book.open(path);
            }
            self.show_tab(Tab::Workflow);
            return self.workflow.open(path);
        }
        self.show_tab(Tab::Split);
        self.split.open(path, context);
    }

    /// What has to go on while nobody can see the window. Belongs before every [`Self::show`].
    pub fn follow(&mut self, context: &Context) {
        self.split.follow_job();
        self.workflow.follow(context);
        self.close_safely(context);
        let title = self.workflow.queue.title();
        let title = title.unwrap_or_else(|| "nmanga".to_owned());
        if title != self.title {
            context.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    #[cfg(test)]
    pub fn frame(&mut self, ui: &mut Ui) {
        self.follow(ui.ctx());
        self.show(ui);
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        self.split.update(&context);
        self.workflow.update(&context);
        self.book.use_ocr(self.settings.ocr());
        self.book.update(&context);
        if let Some(defaults) = self.settings.follow(&context) {
            self.use_defaults(defaults);
        }
        let dropped: Vec<PathBuf> = context.input(|input| {
            let files = input.raw.dropped_files.iter();
            files.map(|file| file.path().to_path_buf()).collect()
        });
        if !dropped.is_empty() {
            self.dropped = Some((dropped, context.input(|input| input.time)));
        }
        self.pass_on_dropped(&context);

        let frame = Frame::new().fill(palette(ui).canvas);
        Panel::top("tabs")
            .frame(frame.inner_margin(Margin::symmetric(8, 0)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let queue = match self.workflow.queue.len() {
                        0 => "Queue".to_owned(),
                        left => format!("Queue ({left})"),
                    };
                    for (tab, name) in [
                        (Tab::Workflow, "Workflow"),
                        (Tab::Book, "Book"),
                        (Tab::Split, "Manual split"),
                        (Tab::Queue, queue.as_str()),
                    ] {
                        if tab_button(ui, name, self.tab == tab).clicked() {
                            self.show_tab(tab);
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let is_open = self.tab == Tab::Settings;
                        let mut opens = tab_button(ui, "Settings", is_open).clicked();
                        if let Some(version) = self.settings.newer_version().filter(|_| !is_open) {
                            opens |= ui.link(format!("{version} is out")).clicked();
                        }
                        if opens && !is_open {
                            self.show_tab(Tab::Settings);
                        }
                    });
                });
            });
        self.crashes.show(ui);
        // Each view has its own panels, which must not share their state.
        let mut wish = Wish::Nothing;
        let is_busy = self.is_busy();
        CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| match self.tab {
                Tab::Workflow => self.workflow.show(ui),
                Tab::Book => self.book.show(ui),
                Tab::Split => self.split.show(ui),
                Tab::Queue => self.workflow.queue.show(ui),
                Tab::Settings => wish = self.settings.show(ui, is_busy),
            });
        if wish == Wish::Restart {
            self.restarts = true;
            context.send_viewport_cmd(ViewportCommand::Close);
        }
        if let Some(files) = drops::left(&context) {
            if self.tab != Tab::Settings {
                match files.iter().find(|path| is_json(path)) {
                    Some(path) => self.open(path.clone(), &context),
                    None => self.workflow.fill_input(&files),
                }
            }
            context.request_repaint();
        }
        self.window.follow(&context);
        self.keeper.follow(self.state(), &context);
    }

    fn pass_on_dropped(&mut self, context: &Context) {
        let Some((files, since)) = &self.dropped else {
            return;
        };
        if self.tab == Tab::Book {
            self.book.drop_files(files);
            self.dropped = None;
            return;
        }
        if self.tab == Tab::Queue {
            if let Some(path) = files.first().cloned() {
                self.open(path, context);
            }
            self.dropped = None;
            return;
        }
        if self.tab == Tab::Split {
            match files.iter().find(|path| is_json(path)) {
                Some(path) => self.open(path.clone(), context),
                None => self.split.drop_files(files, context),
            }
            self.dropped = None;
            return;
        }
        // Some systems tell where the pointer is only after the drop.
        let (is_known, now) =
            context.input(|input| (input.pointer.latest_pos().is_some(), input.time));
        if !is_known && now - since < LONGEST {
            return context.request_repaint_after(Duration::from_millis(50));
        }
        if let Some((files, _)) = self.dropped.take() {
            drops::offer(context, files);
        }
    }

    fn is_busy(&self) -> bool {
        self.split.is_splitting() || self.workflow.is_running() || self.settings.is_installing()
    }

    fn close_safely(&mut self, context: &Context) {
        let is_busy = self.is_busy();
        if context.input(|input| input.viewport().close_requested()) {
            if self.closing == Some(Closing::Ready) {
                return;
            }
            // Going back, and closing it later, is no restart any more.
            let restarts = std::mem::take(&mut self.restarts);
            self.starts_again.store(restarts, Ordering::Relaxed);
            self.settings.stop();
            self.split.stop();
            self.workflow.stop();
            (self.workflow.file.may_close, self.book.file.may_close) = (false, false);
            self.closing = Some(Closing::Waiting);
            context.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        if self.closing == Some(Closing::Waiting) && !is_busy {
            if self.workflow.is_changed() {
                self.show_tab(Tab::Workflow);
            }
            self.workflow.close();
            raise_to_ask(context, self.workflow.file.is_asking());
            self.closing = Some(Closing::Leaving(Tab::Workflow));
        }
        if self.closing == Some(Closing::Leaving(Tab::Workflow)) && self.workflow.file.may_close {
            if self.book.is_changed() {
                self.show_tab(Tab::Book);
            }
            self.book.close();
            raise_to_ask(context, self.book.file.is_asking());
            self.closing = Some(Closing::Leaving(Tab::Book));
        }
        if self.closing == Some(Closing::Leaving(Tab::Book)) && self.book.file.may_close {
            self.closing = Some(Closing::Ready);
            context.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

/// Nobody can answer a question in a window that is minimized or covered.
fn raise_to_ask(context: &Context, is_asking: bool) {
    if is_asking {
        context.send_viewport_cmd(ViewportCommand::Minimized(false));
        context.send_viewport_cmd(ViewportCommand::Focus);
    }
}

/// A file that cannot be read is no book, and the workflow then tells why.
fn holds_book(path: &Path) -> bool {
    let file = fs::read(path).ok();
    let file = file.and_then(|text| serde_json::from_slice(&text).ok());
    file.is_some_and(|file| is_book(&file))
}

fn is_json(path: &Path) -> bool {
    let extension = path.extension();
    extension.is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
}

fn tab_button(ui: &mut Ui, name: &str, is_open: bool) -> Response {
    let palette = palette(ui);
    let text = WidgetText::from(look::bold(name));
    let text = text.into_galley(ui, None, f32::INFINITY, TextStyle::Button);
    let size = vec2(text.size().x + 28.0, 38.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, ui.is_enabled(), is_open, name));
    let is_hovered = response.hovered() || response.has_focus();
    let color = match is_open || is_hovered {
        true => ui.visuals().text_color(),
        false => palette.weak,
    };
    if is_open {
        // The open tab goes over into the view below it.
        ui.painter().rect_filled(rect, 0.0, ui.visuals().panel_fill);
        let line = Rect::from_min_size(rect.min, vec2(rect.width(), 2.0));
        ui.painter().rect_filled(line, 0.0, palette.accent);
    }
    let at = rect.center() - text.size() / 2.0;
    ui.painter().galley(at, text, color);
    response
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use eframe::egui::{DroppedFile, RawInput, ViewportEvent, ViewportId};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use tempfile::TempDir;

    use super::*;
    use crate::files::Recent;
    use crate::plan::Row;
    use crate::state::{BookState, SplitState, WorkflowState};

    #[derive(Debug)]
    struct File(PathBuf);

    impl DroppedFile for File {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("nobody reads it here".to_owned())
        }
    }

    #[test]
    fn a_folder_is_dropped_on_an_input() {
        let dir = TempDir::new().unwrap();
        let path = |name: &str| {
            let path = dir.path().join(name);
            fs::create_dir(&path).unwrap();
            path
        };
        let [first, second, third] = ["first", "second", "third"].map(path);
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_step_dt(1.0 / 60.0)
            .with_context_setup(look::apply)
            .build_ui_state(|ui, app: &mut App| app.frame(ui), App::default());
        harness.run_steps(3);
        type Window<'a> = Harness<'a, App>;
        let drop = |harness: &mut Window<'_>, path: &Path| {
            let file = Arc::new(File(path.to_path_buf()));
            harness.input_mut().dropped_files.push(file);
            harness.step();
        };
        let value = |harness: &Window<'_>, name: &str| {
            let field = harness.get_by_role_and_label(Role::TextInput, name);
            field.value().unwrap_or_default()
        };

        // The place is only known after the drop.
        drop(&mut harness, &first);
        assert_eq!(value(&harness, "output"), "");
        let output = harness.get_by_role_and_label(Role::TextInput, "output");
        harness.hover_at(output.rect().center());
        harness.run_steps(3);
        assert_eq!(value(&harness, "output"), first.display().to_string());
        assert_eq!(value(&harness, "folder"), "");

        // Next to the fields, the one that is empty gets it.
        harness.hover_at([600.0, 600.0].into());
        harness.step();
        drop(&mut harness, &second);
        harness.run_steps(3);
        assert_eq!(value(&harness, "folder"), second.display().to_string());
        assert_eq!(value(&harness, "output"), first.display().to_string());
        drop(&mut harness, &third);
        harness.run_steps(3);
        harness.get_by_label_contains("no input is waiting for the folder third");

        // One that has a value takes another.
        let folder = harness.get_by_role_and_label(Role::TextInput, "folder");
        harness.hover_at(folder.rect().center());
        harness.step();
        drop(&mut harness, &third);
        harness.run_steps(3);
        assert_eq!(value(&harness, "folder"), third.display().to_string());

        // In the other tab it is the book to split.
        harness.get_by_label("Manual split").click();
        harness.run_steps(3);
        drop(&mut harness, &second);
        harness.run_steps(3);
        harness.get_by_label("second");
    }

    #[test]
    fn the_next_window_goes_on_where_this_one_ended() {
        let dir = TempDir::new().unwrap();
        let folder = dir.path().join("volume");
        fs::create_dir(&folder).unwrap();
        for page in ["001.png", "002.png"] {
            let page = folder.join(page);
            fs::write(page, nmanga_image::codec::white_png((20, 30)).unwrap()).unwrap();
        }
        let book = dir.path().join("book.json");
        let text = r#"{"volumes": [{"number": 1, "folder": "a"}, {"number": 2, "folder": "b"}]}"#;
        fs::write(&book, text).unwrap();
        let workflow = dir.path().join("flow.json");
        let text = r#"{"version": 1, "inputs": {"folder": {"type": "folder"}}, "nodes": {}}"#;
        fs::write(&workflow, text).unwrap();
        // Its folder is not there yet.
        let path = dir.path().join("data").join("gui.json");
        let window = |source: Option<PathBuf>| {
            let mut source = source;
            let mut keeper = Some(Keeper::open(Some(path.clone())));
            let mut app = None;
            Harness::builder()
                .with_size([1280.0, 860.0])
                .with_step_dt(0.1)
                .with_context_setup(look::apply)
                .build_ui(move |ui| {
                    let restored = || {
                        App::restored(
                            keeper.take().unwrap(),
                            source.take(),
                            Host::default(),
                            ui.ctx(),
                        )
                    };
                    app.get_or_insert_with(restored).frame(ui);
                })
        };
        let gone = dir.path().join("gone.json");
        let recent = |paths: &[&Path]| {
            let mut recent = Recent::default();
            paths.iter().rev().for_each(|path| recent.add(path));
            recent
        };
        let state = State {
            tab: Tab::Split,
            workflow: WorkflowState {
                recent: recent(&[&workflow, &gone]),
                file: Some(workflow),
                inputs: [("folder".to_owned(), "somewhere".to_owned())].into(),
                volumes: "1-2".to_owned(),
                threads: Some(3),
                ..WorkflowState::default()
            },
            book: BookState {
                recent: recent(&[&book]),
                file: Some(book),
                volume: 1,
            },
            split: SplitState {
                recent: recent(&[&folder]),
                source: Some(folder.clone()),
                output: Some("own".to_owned()),
                chapters: vec![Row {
                    number: "4".to_owned(),
                    title: "Home".to_owned(),
                    pages: "1-2".to_owned(),
                    volume: String::new(),
                }],
                ..SplitState::default()
            },
            ..State::default()
        };
        Keeper::open(Some(path.clone())).write(state.clone());

        // Nothing of it gets lost by opening it, and a change is written after a moment.
        let mut harness = window(None);
        harness.run_steps(5);
        let start = std::time::Instant::now();
        while harness
            .query_by_label_contains("page 001, chapter 4")
            .is_none()
        {
            assert!(start.elapsed().as_secs() < 20, "it takes too long");
            harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        harness.run_steps(20);
        let kept = || Keeper::open(Some(path.clone())).state().clone();
        let now = kept();
        assert_eq!((&now.workflow, &now.book), (&state.workflow, &state.book));
        assert_eq!((now.tab, &now.split), (Tab::Split, &state.split));
        harness.get_by_label("Book").click();
        harness.run_steps(20);
        assert_eq!(kept().tab, Tab::Book);

        // What the window is started with comes before what it had.
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        window(Some(other.clone())).run_steps(20);
        let now = kept();
        assert_eq!(now.split.recent, recent(&[&other, &folder]));
        assert_eq!((now.tab, now.split.source), (Tab::Split, Some(other)));
        assert!(now.split.chapters.is_empty());
        assert_eq!(now.workflow, state.workflow);
        Keeper::open(Some(path.clone())).write(state);

        // What is gone or broken does not keep the window from opening.
        fs::remove_dir_all(&folder).unwrap();
        window(None).run_steps(5);
        fs::write(&path, "{").unwrap();
        window(None).run_steps(5);
    }

    #[test]
    fn a_book_has_its_own_tab_and_is_not_lost() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("some.json");
        fs::write(&path, r#"{"title": "Some Manga", "volumes": []}"#).unwrap();
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_context_setup(look::apply)
            .build_ui_state(|ui, app: &mut App| app.frame(ui), App::default());
        let context = harness.ctx.clone();
        harness.state_mut().open(path, &context);
        harness.run_steps(3);
        assert!(harness.state().tab == Tab::Book);
        harness.get_by_label("some.json");

        // A folder that is dropped here is a volume of it.
        let folder = dir.path().join("v07");
        fs::create_dir(&folder).unwrap();
        harness
            .input_mut()
            .dropped_files
            .push(Arc::new(File(folder)));
        harness.run_steps(3);
        harness.get_by_label_contains("Volume 7");

        // The window asks about it, from any tab, and stays open without an answer.
        let close = |harness: &mut Harness<'_, App>| {
            let viewports = &mut harness.input_mut().viewports;
            let viewport = viewports.get_mut(&ViewportId::ROOT).unwrap();
            viewport.events.push(ViewportEvent::Close);
            harness.run_steps(3);
        };
        harness.get_by_label("Workflow").click();
        harness.run_steps(3);
        for _ in 0..2 {
            close(&mut harness);
            assert!(harness.state().tab == Tab::Book);
            harness.get_by_label("Save the changes to the book?");
            harness.get_by_label("Go back").click();
            harness.run_steps(3);
        }
        assert!(harness.state().closing != Some(Closing::Ready));
        close(&mut harness);
        harness.get_by_label("Do not save").click();
        harness.run_steps(3);
        assert!(harness.state().closing == Some(Closing::Ready));
    }

    #[test]
    fn a_hidden_window_asks_before_it_closes() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("some.json");
        fs::write(&path, r#"{"title": "Some Manga", "volumes": []}"#).unwrap();
        let context = Context::default();
        let mut app = App::default();
        app.open(path, &context);
        let close = |app: &mut App| {
            let mut input = RawInput::default();
            let window = input.viewports.entry(ViewportId::ROOT).or_default();
            window.minimized = Some(true);
            window.events.push(ViewportEvent::Close);
            let output = context.run_logic(&input, |context| app.follow(context));
            output.viewport_commands[&ViewportId::ROOT].clone()
        };
        app.book.drop_files(&[dir.path().join("v07")]);
        let commands = close(&mut app);
        assert!(commands.contains(&ViewportCommand::CancelClose));
        assert!(commands.contains(&ViewportCommand::Minimized(false)));
        assert!(!commands.contains(&ViewportCommand::Close));

        // Without changes there is nothing to ask.
        let commands = close(&mut App::default());
        assert!(commands.contains(&ViewportCommand::Close));
        assert!(!commands.contains(&ViewportCommand::Minimized(false)));
    }

    #[test]
    fn a_new_version_is_installed_and_started() {
        let host = Host {
            update: Some(|| {
                Ok(Some(crate::fetch::Offer {
                    name: "nmanga 9.9.9".to_owned(),
                    notes: String::new(),
                    size: 1,
                    install: Box::new(|_, _| Ok(())),
                }))
            }),
            ..Host::default()
        };
        let mut app = None;
        let starts_again = Arc::new(AtomicBool::new(false));
        let asked = starts_again.clone();
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_context_setup(look::apply)
            .build_ui(move |ui| {
                let app = app.get_or_insert_with(|| {
                    let mut app = App::restored(Keeper::default(), None, host, ui.ctx());
                    app.starts_again = asked.clone();
                    app
                });
                app.frame(ui);
            });
        let wait = |harness: &mut Harness<'_>, label: &str| {
            let start = std::time::Instant::now();
            while harness.query_by_label(label).is_none() {
                assert!(start.elapsed().as_secs() < 20, "no {label}");
                harness.step();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // It is told of in every tab.
        wait(&mut harness, "nmanga 9.9.9 is out");
        harness.get_by_label("nmanga 9.9.9 is out").click();
        wait(&mut harness, "Download and install (1 MB)");
        harness.get_by_label("Download and install (1 MB)").click();
        wait(&mut harness, "Restart nmanga");
        harness.get_by_label("Restart nmanga").click();
        harness.run_steps(2);
        // The window system does this.
        let viewports = &mut harness.input_mut().viewports;
        let viewport = viewports.get_mut(&ViewportId::ROOT).unwrap();
        viewport.events.push(ViewportEvent::Close);
        harness.run_steps(3);
        assert!(starts_again.load(Ordering::Relaxed));
    }

    #[test]
    fn tabs_keep_what_they_have() {
        let dir = TempDir::new().unwrap();
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_context_setup(look::apply)
            .build_ui_state(|ui, app: &mut App| app.frame(ui), App::default());
        // Workflows come first.
        harness.get_by_label("Run");
        assert!(harness.query_by_label("Split into chapters").is_none());

        // A folder is for the other one.
        let context = harness.ctx.clone();
        let folder = dir.path().to_path_buf();
        harness.state_mut().open(folder, &context);
        harness.step();
        harness.get_by_label("Split into chapters");
        let output = dir.path().parent().unwrap().display().to_string();
        for (tab, has_output) in [("Workflow", false), ("Manual split", true)] {
            harness.get_by_label(tab).click();
            harness.run_steps(3);
            assert_eq!(
                harness.query_all_by_value(&output).next().is_some(),
                has_output
            );
        }
    }
}
