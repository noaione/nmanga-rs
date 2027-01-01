//! The settings: what `nmanga config` has too, and what is only for the window.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;
use std::time::Duration;

use eframe::egui::{
    Button, CentralPanel, ComboBox, Context, DragValue, Frame, Id, Margin, ProgressBar, Response,
    RichText, Role, ScrollArea, TextEdit, ThemePreference, Ui, WidgetInfo,
};
use nmanga_core::cancel::CancelToken;
use nmanga_core::config::{self, Config, Defaults};
use nmanga_core::naming::MANGA_PUBLICATION_TYPES;

use crate::crash::caught;
use crate::drops::dropped_on;
use crate::fetch::{Fetch, Host};
use crate::ocr::{Ocr, READER_MODEL_BYTES, READER_MODEL_NAME};
use crate::parts::{Level, field, file_name, name_field, named, say_in, show_folder, steady};
use crate::state::{REST, SettingsState, Theme};
use rfd::FileDialog;

/// How wide the names on the left are.
const NAMES: f32 = 150.0;
/// How wide fields and menus are.
const FIELDS: f32 = 340.0;
const ZOOMS: [f32; 7] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.4, 1.5];
const MISSING: &str = "needed";

#[derive(Default)]
enum ReaderDownload {
    #[default]
    Idle,
    Running {
        done: Arc<AtomicU64>,
        cancel: CancelToken,
        told: Receiver<Result<PathBuf, String>>,
    },
    Done(PathBuf),
    Failed(String),
}

#[derive(Default)]
pub struct SettingsView {
    kept: SettingsState,
    /// `None` without a home folder.
    path: Option<PathBuf>,
    config: Config,
    /// Like in `config`, until it is changed here.
    defaults: Defaults,
    changed_since: Option<f64>,
    /// Why the config cannot be read. It is not written then.
    broken: Option<String>,
    /// Why the last thing did not work.
    error: Option<String>,
    host: Host,
    update: Fetch,
    /// The model that was loaded for the chosen reader file.
    ocr: Option<Result<Arc<Ocr>, String>>,
    /// Which file `ocr` was loaded for.
    ocr_path: Option<PathBuf>,
    /// Where the downloaded reader model is kept. `None` without a cache folder.
    cache: Option<PathBuf>,
    reader_download: ReaderDownload,
}

/// What the rest of the window has to do.
#[derive(Default, PartialEq, Eq)]
pub enum Wish {
    #[default]
    Nothing,
    Restart,
}

impl SettingsView {
    pub fn new(kept: SettingsState, host: Host, path: Option<PathBuf>, context: &Context) -> Self {
        context.set_theme(match kept.theme {
            Theme::System => ThemePreference::System,
            Theme::Dark => ThemePreference::Dark,
            Theme::Light => ThemePreference::Light,
        });
        context.set_zoom_factor(kept.zoom.clamp(0.5, 3.0));
        let mut view = Self {
            kept,
            host,
            path,
            cache: config::local_folder(),
            ..Self::default()
        };
        view.sync_ocr();
        if let Some(look) = view.host.update.filter(|_| view.kept.looks_for_updates) {
            view.update.look(look, true, context);
        }
        view
    }

    pub fn state(&self) -> SettingsState {
        self.kept.clone()
    }

    /// The loaded OCR models for the chosen reader, or why they are not there.
    pub fn ocr(&self) -> Option<Result<Arc<Ocr>, String>> {
        self.ocr.clone()
    }

    /// Loads the reader once when the setting points to another file.
    fn sync_ocr(&mut self) {
        if self.ocr_path == self.kept.reader {
            return;
        }
        self.ocr_path = self.kept.reader.clone();
        self.ocr = self
            .ocr_path
            .as_deref()
            .map(|path| Ocr::load(path).map(Arc::new));
    }

    /// Starts downloading the reader model to the cache folder.
    fn start_reader_download(&mut self, context: &Context) {
        let Some(download) = self.host.reader else {
            return;
        };
        let Some(folder) = self.cache.clone().map(|folder| folder.join("models")) else {
            self.reader_download =
                ReaderDownload::Failed("cannot find a cache folder for the model".to_owned());
            return;
        };
        if let Err(error) = fs::create_dir_all(&folder) {
            self.reader_download = ReaderDownload::Failed(format!(
                "cannot make the folder {}: {error}",
                folder.display()
            ));
            return;
        }
        let dest = folder.join(READER_MODEL_NAME);
        let (sender, told) = channel();
        let (done, cancel) = (Arc::new(AtomicU64::new(0)), CancelToken::default());
        let (context, count, stop) = (context.clone(), done.clone(), cancel.clone());
        thread::spawn(move || {
            let mut progress = |now| count.store(now, Ordering::Relaxed);
            let result = caught(|| download(&dest, &stop, &mut progress)).map(|()| dest);
            let _ = sender.send(result);
            context.request_repaint();
        });
        self.reader_download = ReaderDownload::Running { done, cancel, told };
    }

    /// Takes what the download thread has done since the last frame.
    fn follow_reader_download(&mut self, context: &Context) {
        let next = match &self.reader_download {
            ReaderDownload::Running { told, cancel, .. } => match told.try_recv() {
                Err(TryRecvError::Empty) => {
                    context.request_repaint_after(Duration::from_millis(100));
                    return;
                }
                Ok(result) => Some((result, cancel.is_cancelled())),
                Err(TryRecvError::Disconnected) => Some((
                    Err("the download stopped by itself".to_owned()),
                    cancel.is_cancelled(),
                )),
            },
            _ => None,
        };
        let Some((result, cancelled)) = next else {
            return;
        };
        match result {
            Ok(path) => {
                self.kept.reader = Some(path.clone());
                self.sync_ocr();
                self.reader_download = ReaderDownload::Done(path);
            }
            Err(_) if cancelled => self.reader_download = ReaderDownload::Idle,
            Err(error) => self.reader_download = ReaderDownload::Failed(error),
        }
    }

    fn stop_reader_download(&self) {
        if let ReaderDownload::Running { cancel, .. } = &self.reader_download {
            cancel.cancel();
        }
    }

    /// When the tab is opened, as `nmanga config` may have changed the file.
    pub fn read(&mut self) {
        let config = self.path.as_deref().map_or_else(
            || Err("cannot find your home folder, so there is no config".to_owned()),
            |path| Config::load(path).map_err(|error| error.to_string()),
        );
        self.broken = config.as_ref().err().cloned();
        self.config = config.unwrap_or_default();
        self.defaults = self.config.defaults.clone();
        (self.error, self.changed_since) = (None, None);
    }

    /// Belongs into every frame, also while another tab is shown. Returns the defaults if they were saved.
    pub fn follow(&mut self, context: &Context) -> Option<Defaults> {
        self.sync_ocr();
        self.follow_reader_download(context);
        self.kept.zoom = context.zoom_factor();
        self.update.update(context);
        if self.defaults == self.config.defaults {
            self.changed_since = None;
            return None;
        }
        let time = context.input(|input| input.time);
        if time - *self.changed_since.get_or_insert(time) >= REST {
            return self.save();
        }
        context.request_repaint_after(Duration::from_secs_f64(REST));
        None
    }

    /// Writes what was changed, if all of it is fine. Returns it then.
    pub fn save(&mut self) -> Option<Defaults> {
        let path = self.path.as_deref()?;
        let is_missing = |text: &str| text.trim().is_empty();
        if self.defaults == self.config.defaults
            || self.broken.is_some()
            || is_missing(&self.defaults.ripper_credit)
            || is_missing(&self.defaults.ripper_email)
        {
            return None;
        }
        // Read again, or what another program has written since would be lost.
        let saved = Config::load(path).and_then(|mut config| {
            config.defaults = self.defaults.clone();
            config.is_first_time = false;
            config.save(path).map(|()| config)
        });
        match saved {
            Ok(config) => {
                (self.config, self.error) = (config, None);
                Some(self.defaults.clone())
            }
            Err(error) => {
                self.error = Some(error.to_string());
                // Or it would be tried again right away.
                self.changed_since = None;
                None
            }
        }
    }

    /// Puts the defaults in the place of a config that cannot be read, and keeps that one.
    fn start_over(&mut self, path: &Path) {
        let mut config = Config::default();
        config.is_first_time = false;
        let done = fs::copy(path, path.with_extension("json.broken"))
            .map_err(|error| format!("cannot keep a copy of the old config: {error}"))
            .and_then(|_| config.save(path).map_err(|error| error.to_string()));
        self.read();
        self.error = done.err();
    }

    /// A version that can be installed.
    pub fn newer_version(&self) -> Option<&str> {
        self.update.found()
    }

    pub fn is_installing(&self) -> bool {
        self.update.is_installing()
            || matches!(self.reader_download, ReaderDownload::Running { .. })
    }

    /// Stops the download.
    pub fn stop(&self) {
        self.update.stop();
        self.stop_reader_download();
    }

    /// `is_busy` is whether a restart would stop something.
    pub fn show(&mut self, ui: &mut Ui, is_busy: bool) -> Wish {
        self.sync_ocr();
        self.follow_reader_download(ui.ctx());
        let mut wish = Wish::Nothing;
        let frame = Frame::new().fill(ui.visuals().panel_fill);
        CentralPanel::default()
            .frame(frame.inner_margin(Margin::symmetric(24, 16)))
            .show(ui, |ui| {
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    ui.heading("Releases");
                    self.releases(ui);
                    ui.add_space(18.0);
                    ui.heading("Window");
                    self.window(ui);
                    ui.add_space(18.0);
                    ui.heading("Text");
                    self.text(ui);
                    ui.add_space(18.0);
                    ui.heading("Downloads");
                    wish = self.downloads(ui, is_busy);
                });
            });
        wish
    }

    fn releases(&mut self, ui: &mut Ui) {
        if let Some(broken) = self.broken.clone() {
            say_in(ui, Level::Error, &broken);
            if let Some(path) = self.path.clone().filter(|path| path.is_file())
                && ui
                    .button("Start over with the defaults")
                    .on_hover_text("The old file is kept as config.json.broken")
                    .clicked()
            {
                self.start_over(&path);
            }
            return;
        }
        // Messages above it come and go.
        steady(ui, Id::unique("settings of releases"), |ui| {
            let defaults = &mut self.defaults;
            text(ui, "Credit", &mut defaults.ripper_credit);
            text(ui, "Email", &mut defaults.ripper_email);
            let brackets = [("round", "(nao)"), ("square", "[nao]"), ("curly", "{nao}")];
            menu(ui, "Brackets", &mut defaults.bracket_type, &brackets);
            named(ui, NAMES, "Chapter numbers", |ui| {
                let with_c = &mut defaults.chapter_add_c_prefix;
                ui.checkbox(with_c, "With a c, such as c001");
            });
            // The font makes a × of an x between two digits, so there is no example.
            let specials = [("x", "With an x"), ("#", "With a #")];
            menu(
                ui,
                "Special chapters",
                &mut defaults.chapter_special_tag,
                &specials,
            );
            let types = MANGA_PUBLICATION_TYPES.map(|kind| (kind.name, kind.description));
            for (name, kind) in [
                ("Type of volumes", &mut defaults.release_publication_type),
                (
                    "Type of chapters",
                    &mut defaults.release_chapter_publication_type,
                ),
            ] {
                menu(ui, name, kind, &types);
            }
            for (name, height) in [
                ("LQ up to", &mut defaults.lq_threshold),
                ("HQ from", &mut defaults.hq_threshold),
            ] {
                named(ui, NAMES, name, |ui| {
                    let drag = DragValue::new(height).range(1..=100_000).suffix(" px");
                    ui.add(drag)
                        .on_hover_text("The height of the pages in pixels");
                });
            }
        });
        if let Some(error) = &self.error {
            say_in(ui, Level::Error, error);
        }
    }

    fn window(&mut self, ui: &mut Ui) {
        let themes = [
            (Theme::System, ThemePreference::System, "As the system"),
            (Theme::Dark, ThemePreference::Dark, "Dark"),
            (Theme::Light, ThemePreference::Light, "Light"),
        ];
        named(ui, NAMES, "Colors", |ui| {
            for (theme, preference, name) in themes {
                if ui
                    .selectable_label(self.kept.theme == theme, name)
                    .clicked()
                {
                    self.kept.theme = theme;
                    ui.ctx().set_theme(preference);
                }
            }
        });
        let percent = |zoom: f32| format!("{:.0}%", zoom * 100.0);
        let sizes = ZOOMS.map(percent);
        let sizes = sizes.iter().map(String::as_str);
        if let Some(at) = pick(ui, "Size", &percent(self.kept.zoom), sizes) {
            ui.ctx().set_zoom_factor(ZOOMS[at]);
        }
        named(ui, NAMES, "Folders", |ui| {
            let config = self.path.as_deref().and_then(Path::parent);
            let cache = config::local_folder();
            for (name, folder) in [("Config", config), ("Cache", cache.as_deref())] {
                let folder = folder.filter(|folder| folder.is_dir());
                if ui
                    .add_enabled(folder.is_some(), Button::new(name))
                    .clicked()
                    && let Some(folder) = folder
                    && let Err(error) = show_folder(folder)
                {
                    self.error = Some(format!("cannot open {}: {error}", folder.display()));
                }
            }
        });
    }

    fn text(&mut self, ui: &mut Ui) {
        let (mut start_download, mut stop_download) = (false, false);
        named(ui, NAMES, "Reader model", |ui| {
            let area = ui
                .scope(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if ui.button("Choose…").clicked() {
                                let mut dialog =
                                    FileDialog::new().add_filter("ONNX model", &["onnx"]);
                                if let Some(folder) =
                                    self.kept.reader.as_deref().and_then(Path::parent)
                                {
                                    dialog = dialog.set_directory(folder);
                                }
                                if let Some(path) = dialog.pick_file() {
                                    self.kept.reader = Some(path);
                                    self.sync_ocr();
                                }
                            }
                            if self.kept.reader.is_some() && ui.button("Clear").clicked() {
                                self.kept.reader = None;
                                self.sync_ocr();
                            }
                            if self.host.reader.is_some()
                                && !matches!(
                                    self.reader_download,
                                    ReaderDownload::Running { .. }
                                )
                                && ui
                                    .button("Download model")
                                    .on_hover_text(
                                        "PP-OCRv6 small ONNX file from Hugging Face, about 21 MB",
                                    )
                                    .clicked()
                            {
                                start_download = true;
                            }
                            let shown = self
                                .kept
                                .reader
                                .as_deref()
                                .map_or_else(|| "Not chosen".to_owned(), file_name);
                            ui.label(RichText::new(shown).weak());
                        });
                        let download = if self.host.reader.is_some() {
                            " Drop it here, choose it, or download it."
                        } else {
                            " It is not downloaded in this build."
                        };
                        ui.weak(format!(
                            "PP-OCRv6 small ONNX file, for reading text from the pages of a book.{download}"
                        ));
                        match &self.reader_download {
                            ReaderDownload::Running { done, .. } => {
                                let fraction = done.load(Ordering::Relaxed) as f32
                                    / READER_MODEL_BYTES as f32;
                                ui.horizontal(|ui| {
                                    ui.add(
                                        ProgressBar::new(fraction)
                                            .desired_width(240.0)
                                            .show_percentage(),
                                    );
                                    if ui.button("Stop").clicked() {
                                        stop_download = true;
                                    }
                                });
                            }
                            ReaderDownload::Done(path) => {
                                ui.weak(format!("Downloaded to {}", path.display()));
                            }
                            ReaderDownload::Failed(error) => {
                                say_in(ui, Level::Error, error);
                            }
                            ReaderDownload::Idle => {}
                        }
                        if let Some(Err(error)) = &self.ocr {
                            say_in(
                                ui,
                                Level::Error,
                                &format!("Cannot use the reader model: {error}"),
                            );
                        }
                    });
                })
                .response
                .rect
                .expand(4.0);
            let is_model = |path: &Path| {
                path.extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("onnx"))
            };
            if let Some(path) = dropped_on(ui, area, is_model) {
                self.kept.reader = Some(path);
                self.sync_ocr();
            }
        });
        if start_download {
            self.start_reader_download(ui.ctx());
        }
        if stop_download {
            self.stop_reader_download();
        }
    }

    fn downloads(&mut self, ui: &mut Ui, is_busy: bool) -> Wish {
        let mut wish = Wish::Nothing;
        named(ui, NAMES, "nmanga", |ui| {
            ui.vertical(|ui| {
                let version = env!("CARGO_PKG_VERSION");
                let Some(look) = self.host.update else {
                    // A build from source.
                    line(ui, &format!("{version}, which is updated with Cargo"));
                    return;
                };
                line(ui, version);
                self.update.show(ui, look, "Look for updates");
                if self.update.is_installed()
                    && ui
                        .add_enabled(!is_busy, Button::new("Restart nmanga"))
                        .on_disabled_hover_text("Something still runs")
                        .clicked()
                {
                    wish = Wish::Restart;
                }
                let looks = &mut self.kept.looks_for_updates;
                ui.checkbox(looks, "Look for updates when the window opens");
            });
        });
        wish
    }
}

/// Text as high as a field, so that it is next to its name.
fn line(ui: &mut Ui, text: &str) -> Response {
    ui.horizontal(|ui| ui.label(text)).inner
}

fn text(ui: &mut Ui, name: &str, value: &mut String) {
    named(ui, NAMES, name, |ui| {
        let mistake = value.trim().is_empty().then_some("this cannot be empty");
        let edit = TextEdit::singleline(value)
            .desired_width(FIELDS)
            .hint_text(MISSING);
        let response = field(ui, edit, mistake);
        name_field(ui, &response, name, value);
    });
}

/// One of `choices`, which are words of the config and what stands for them here.
fn menu(ui: &mut Ui, name: &str, value: &mut String, choices: &[(&str, &str)]) {
    let now = choices.iter().find(|(word, _)| word == value);
    let shown = now.map_or(value.as_str(), |(_, shown)| shown).to_owned();
    let words = choices.iter().map(|(_, shown)| *shown);
    if let Some(at) = pick(ui, name, &shown, words) {
        *value = choices[at].0.to_owned();
    }
}

/// Gives the place of the one that was picked just now.
fn pick<'a>(
    ui: &mut Ui,
    name: &str,
    now: &str,
    choices: impl Iterator<Item = &'a str>,
) -> Option<usize> {
    let mut picked = None;
    named(ui, NAMES, name, |ui| {
        let menu = ComboBox::from_id_salt(name)
            .selected_text(now)
            .width(FIELDS);
        let menu = menu.show_ui(ui, |ui| {
            for (at, choice) in choices.enumerate() {
                if ui.selectable_label(choice == now, choice).clicked() {
                    picked = Some(at);
                }
            }
        });
        menu.response.widget_info(|| WidgetInfo {
            current_text_value: Some(now.to_owned()),
            ..WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), name)
        });
    });
    picked
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;
    use crate::fetch::Offer;
    use crate::look;

    fn window(path: &Path, host: Host) -> Harness<'static, SettingsView> {
        window_with_cache(path, host, None)
    }

    fn window_with_cache(
        path: &Path,
        host: Host,
        cache: Option<PathBuf>,
    ) -> Harness<'static, SettingsView> {
        let context = Context::default();
        let mut view =
            SettingsView::new(SettingsState::default(), host, Some(path.into()), &context);
        view.cache = cache;
        view.read();
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .with_step_dt(0.1)
            .with_context_setup(look::apply)
            .build_ui_state(
                |ui, view: &mut SettingsView| {
                    view.follow(ui.ctx());
                    view.show(ui, false);
                },
                view,
            );
        harness.run_steps(3);
        harness
    }

    fn written(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn a_change_is_written_and_the_rest_is_kept() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nmanga").join("config.json");
        let mut harness = window(&path, Host::default());
        // Looking at it writes nothing.
        harness.run_steps(20);
        assert!(!path.exists());

        fs::create_dir(path.parent().unwrap()).unwrap();
        let old = json!({"defaults": {"ripper_credit": "me", "mine": 1}, "executables": {"a": 2}});
        fs::write(&path, old.to_string()).unwrap();
        harness.state_mut().read();
        harness.run_steps(3);
        let credit = harness.get_by_role_and_label(Role::TextInput, "Credit");
        assert_eq!(credit.value().as_deref(), Some("me"));
        credit.focus();
        harness.run_steps(2);
        let credit = harness.get_by_role_and_label(Role::TextInput, "Credit");
        credit.type_text("too");
        harness.run_steps(3);
        harness.get_by_label("With a c, such as c001").click();
        harness.run_steps(20);
        let new = written(&path);
        assert_eq!(new["defaults"]["ripper_credit"], "metoo");
        assert_eq!(new["defaults"]["chapter_add_c_prefix"], true);
        assert_eq!(
            (&new["defaults"]["mine"], &new["executables"]["a"]),
            (&json!(1), &json!(2))
        );

        // Nothing is no credit.
        harness.state_mut().defaults.ripper_credit.clear();
        harness.run_steps(20);
        assert_eq!(written(&path), new);
    }

    #[test]
    fn a_broken_config_is_kept_until_it_is_replaced() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, "{").unwrap();
        let mut harness = window(&path, Host::default());
        harness.get_by_label_contains("is not valid JSON");
        assert!(harness.query_by_label("Credit").is_none());
        harness.state_mut().defaults.ripper_credit = "me".to_owned();
        harness.run_steps(20);
        assert_eq!(fs::read(&path).unwrap(), b"{");

        harness.get_by_label("Start over with the defaults").click();
        harness.run_steps(3);
        assert_eq!(fs::read(path.with_extension("json.broken")).unwrap(), b"{");
        assert_eq!(written(&path)["defaults"]["ripper_credit"], "nao");
        harness.get_by_role_and_label(Role::TextInput, "Credit");
    }

    #[test]
    fn an_update_can_be_stopped_and_fail() {
        fn offer(install: crate::fetch::Install) -> Result<Option<Offer>, String> {
            Ok(Some(Offer {
                name: "nmanga 9.9.9".to_owned(),
                notes: "https://example.com/".to_owned(),
                size: 2_000_000,
                install,
            }))
        }
        let dir = TempDir::new().unwrap();
        let wait = |harness: &mut Harness<'static, SettingsView>, label: &str| {
            let start = std::time::Instant::now();
            while harness.query_by_label(label).is_none() {
                assert!(start.elapsed().as_secs() < 20, "no {label}");
                harness.step();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let host = |look| Host {
            update: Some(look),
            ..Host::default()
        };
        let path = dir.path().join("config.json");
        let mut harness = window(
            &path,
            host(|| {
                offer(Box::new(|cancel, progress| {
                    progress(1_000_000);
                    while !cancel.is_cancelled() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err("stopped".to_owned())
                }))
            }),
        );
        // It looks by itself.
        wait(&mut harness, "nmanga 9.9.9 is out.");
        harness.get_by_label("Download and install (2 MB)").click();
        wait(&mut harness, "Stop");
        assert!(harness.state().is_installing());
        harness.get_by_label("Stop").click();
        wait(&mut harness, "Look for updates");

        let mut harness = window(
            &path,
            host(|| offer(Box::new(|_, _| Err("it is not what was signed".to_owned())))),
        );
        wait(&mut harness, "nmanga 9.9.9 is out.");
        harness.get_by_label("Download and install (2 MB)").click();
        wait(&mut harness, "it is not what was signed");
        assert!(harness.query_by_label("Restart nmanga").is_none());

        // Without the network nobody is told, unless they asked for it.
        let mut harness = window(&path, host(|| Err("no network".to_owned())));
        harness.run_steps(5);
        wait(&mut harness, "Look for updates");
        assert!(harness.query_by_label("no network").is_none());
        harness.get_by_label("Look for updates").click();
        wait(&mut harness, "no network");
    }
    #[test]
    fn a_reader_model_can_be_downloaded() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("config.json");
        let cache = dir.path().join("cache");
        let host = Host {
            reader: Some(|dest, _, progress| {
                progress(READER_MODEL_BYTES);
                fs::write(dest, b"not a model").map_err(|error| error.to_string())
            }),
            ..Host::default()
        };
        let mut harness = window_with_cache(&config, host, Some(cache.clone()));
        harness.get_by_label("Download model").click();
        let expected = cache.join("models").join(READER_MODEL_NAME);
        let start = std::time::Instant::now();
        while harness.state().state().reader.as_ref() != Some(&expected) {
            assert!(start.elapsed().as_secs() < 20, "the model was not chosen");
            harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        harness.run_steps(3);
        assert_eq!(fs::read(&expected).unwrap(), b"not a model");
        harness.get_by_label_contains("Cannot use the reader model");
    }

    #[test]
    fn an_onnx_file_can_be_dropped_on_the_reader_field() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("config.json");
        let model = dir.path().join("reader.ONNX");
        fs::write(&model, b"not a model").unwrap();
        let mut harness = window(&config, Host::default());
        let at = harness.get_by_label("Choose…").rect().center();
        harness.hover_at(at);
        harness.step();
        crate::drops::offer(&harness.ctx, vec![model.clone()]);
        harness.run_steps(3);
        assert_eq!(harness.state().state().reader.as_ref(), Some(&model));
        harness.get_by_label_contains("Cannot use the reader model");
    }
}
